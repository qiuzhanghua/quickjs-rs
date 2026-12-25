//! The parser: tokens to [`crate::ast`].
//!
//! A recursive-descent parser with precedence climbing for expressions. It
//! follows the specification's grammar productions closely, which keeps the
//! early errors next to the code that can detect them.
//!
//! Two productions need backtracking / reinterpretation, exactly as in an
//! engine:
//!
//! * **arrow functions** use the cover grammar. `(` starts either a
//!   parenthesized expression or a parameter list; the parser speculatively
//!   parses a parameter list and commits only if `=>` follows, otherwise it
//!   restores the lexer and parses an expression.
//! * **`let`** at statement start is a declaration keyword when followed by a
//!   binding, otherwise an identifier.
//!
//! Automatic semicolon insertion is implemented where the grammar allows it
//! (`Stmt` terminators, `do…while`, `return`/`throw` restricted productions,
//! postfix `++`/`--`, `async` before arrow parameters, `yield`/`await`).
//!
//! Early errors implemented here (not at run time):
//!
//! * `with`, legacy octal literals/escapes, `delete identifier`,
//!   `eval`/`arguments` as binding or assignment target — strict mode only;
//! * `super` outside a method, `super()` outside a derived constructor,
//!   `new.target` outside a function;
//! * `await`/`yield` used as identifiers where they are reserved;
//! * duplicate `__proto__` in an object literal, duplicate private names;
//! * `break`/`continue` target validity, `return` outside a function;
//! * `??` mixed with `&&`/`||` without parentheses, `-x ** y`, assignment to a
//!   non-assignable target, `new` on an optional chain;
//! * duplicate parameter names (always for arrows/methods/non-simple lists).
//!
//! Not implemented yet (tracked for M1b.2): scope-analysis early errors such as
//! `let x; let x;` in the same block, and parameter/`var` conflicts.

use crate::ast::*;
pub use crate::error::{PResult, ParseFail};
use crate::error::{Result, SyntaxError, TryClone as _, tfmt};
use crate::lexer::Lexer;
use crate::token::{Keyword, NumberLiteral, Position, Punct, Span, TemplateKind, Token, TokenKind};
use crate::wtf8::Wtf8;

/// Everything that has to be saved to backtrack.
struct Snapshot<'a> {
    lexer: Lexer<'a>,
    current: Token,
    prev_end: Position,
    strict: bool,
    allow_in: bool,
    private_in_min_prec: u8,
    ctx: FnCtx,
    loop_depth: u32,
    switch_depth: u32,
    labels: Vec<Label>,
    private: Vec<PrivateEnv>,
    top_level: bool,
    cover_inits: Vec<Span>,
    /// Spans of object literals whose `__proto__` property appears more than once.
    ///
    /// Annex B.3.1's early error is about **ObjectLiteral** only: the same brace form
    /// standing in for an `ObjectAssignmentPattern` may repeat `__proto__` freely
    /// (`destructuring/obj-prop-__proto__dup`). The two are the same production until the
    /// `=` is reached, so the count cannot be rejected where it is seen — it is recorded
    /// here and consulted by `expr_to_pattern`, exactly like `cover_inits`
    /// and `spread_trailing_comma`.
    duplicate_protos: Vec<Span>,
    /// Spans of array and object literals whose **last** element is a spread followed by
    /// a trailing comma — `[...x,]`, `{...rest,}`.
    ///
    /// Both are valid *literals*, so the parser cannot reject them where they are written;
    /// both are early errors once the literal turns out to be a destructuring pattern
    /// (`[ AssignmentElementList , ]` has no room for a rest element, and
    /// `{[AssignmentRestProperty]}` has none either). Recorded here and consulted by
    /// `expr_to_pattern`, the same way `cover_inits` records `{a = 1}`.
    spread_trailing_comma: Vec<Span>,
    pending_exports: Vec<(String, Span)>,
    current_legacy_octal: bool,
    scopes: Vec<Scope>,
    /// Whether the function body being parsed has called `eval` directly.
    ///
    /// Saved and restored around every nested function, because a nested `eval` declares its
    /// `var`s in the *nested* variable environment and so says nothing about this one. Read
    /// into [`ast::Function::has_direct_eval`] when the body finishes.
    saw_direct_eval: bool,
}

/// Context of the function currently being parsed.
#[derive(Debug, Clone, Copy)]
struct FnCtx {
    in_function: bool,
    /// Whether `new.target` may appear here.
    ///
    /// Not the same question as [`Self::in_function`], which is about `return`: an arrow
    /// body *is* a place a `return` can appear, but an arrow creates no function code of
    /// its own, so `new.target` inside one means the enclosing function's — and at the top
    /// level there is none. Sharing one flag made `(0, eval)("() => new.target")` parse,
    /// where the reference reports a `SyntaxError`
    /// (`elements/arrow-body-indirect-eval-err-contains-newtarget`).
    new_target_allowed: bool,
    in_generator: bool,
    in_async: bool,
    /// Inside a method (or a nested arrow in one): `super.x` is legal.
    in_method: bool,
    /// Inside a derived class constructor: `super()` is legal.
    in_derived_constructor: bool,
    /// Inside a class static block's own body. Two rules hang off it: `return` is an
    /// early error, and `await` is a reserved word even though the block is not async.
    ///
    /// Deliberately *not* inherited by anything nested: a function declared in a static
    /// block has its own `return`, and the reference stops looking for an enclosing async
    /// function at the first frame that is not an arrow's parameter list — so `await` is
    /// an ordinary name again one level in.
    in_static_block: bool,
    /// Whether the `arguments` identifier may be referenced here. False in a class field
    /// initialiser and in a static block, and inherited by arrows, which have no
    /// `arguments` of their own to offer.
    arguments_allowed: bool,
}

impl Default for FnCtx {
    fn default() -> FnCtx {
        FnCtx {
            in_function: false,
            new_target_allowed: false,
            in_generator: false,
            in_async: false,
            in_method: false,
            in_derived_constructor: false,
            in_static_block: false,
            // Outside a class body `arguments` is never the parser's business; the
            // enclosing function decides what it means.
            arguments_allowed: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelKind {
    /// Labels a loop.
    Iteration,
    /// Labels any other statement.
    Other,
}

#[derive(Debug, Clone)]
struct Label {
    name: String,
    kind: LabelKind,
}

impl crate::error::TryClone for Label {
    fn try_clone(&self) -> PResult<Label> {
        Ok(Label {
            name: crate::error::try_string(&self.name)?,
            kind: self.kind,
        })
    }
}

/// Private names declared by the class currently being parsed.
#[derive(Debug, Clone, Default)]
struct PrivateEnv {
    names: Vec<PrivateName>,
    /// `#name` uses whose declaration has not been seen yet, with the use's span.
    ///
    /// Private names are visible throughout the class body, in **either order**:
    /// `class D { f() { return this.#m() } #m() {} }` is legal (§15.10.2 validates
    /// `AllPrivateIdentifiersValid` over the finished body). A one-pass parser cannot answer
    /// at the use site, so an unresolved name is parked here and settled when the class body
    /// closes.
    pending: Vec<(String, Span)>,
}

#[derive(Debug, Clone)]
struct PrivateName {
    name: String,
    has_get: bool,
    has_set: bool,
    /// Whether the first declaration of this name was an accessor.
    ///
    /// A field or a plain method may not be followed by anything: the pair is "one getter,
    /// one setter and in no other entries", so `#m; get #m() {}` is a duplicate just as much
    /// as `#m() {} #m() {}` is.
    is_accessor: bool,
    /// Whether the accessor half that exists is `static`.
    ///
    /// A getter and a setter of one name must agree on `static`; the reference rejects
    /// `static get #x` with `set #x` (and the other three orders) with the same
    /// "already defined" message it uses for any other duplicate.
    accessor_is_static: bool,
}

impl crate::error::TryClone for PrivateName {
    fn try_clone(&self) -> PResult<PrivateName> {
        Ok(PrivateName {
            name: crate::error::try_string(&self.name)?,
            has_get: self.has_get,
            has_set: self.has_set,
            is_accessor: self.is_accessor,
            accessor_is_static: self.accessor_is_static,
        })
    }
}

impl crate::error::TryClone for PrivateEnv {
    fn try_clone(&self) -> PResult<PrivateEnv> {
        let mut names: Vec<PrivateName> = Vec::new();
        names
            .try_reserve_exact(self.names.len())
            .map_err(|_| ParseFail::OutOfMemory)?;
        for name in &self.names {
            names.push(crate::error::TryClone::try_clone(name)?);
        }
        let mut pending: Vec<(String, Span)> = Vec::new();
        pending
            .try_reserve_exact(self.pending.len())
            .map_err(|_| ParseFail::OutOfMemory)?;
        for (name, span) in &self.pending {
            pending.push((crate::error::try_string(name)?, *span));
        }
        Ok(PrivateEnv { names, pending })
    }
}

impl PrivateEnv {
    /// Register a private name. `get #x` + `set #x` with matching `static` is the only legal
    /// pair; every other duplicate is an early error.
    ///
    /// `accessor` is `None` for a field or a plain method, which is why those can never be
    /// followed by anything: the reference's `js_parse_class` reports
    /// `private_field_already_defined` when the existing kind is a field or a method, and
    /// when it is the same accessor half, and when the two halves disagree on `static`.
    fn declare(
        &mut self,
        name: &str,
        accessor: Option<MethodKind>,
        is_static: bool,
    ) -> PResult<bool> {
        if let Some(existing) = self.names.iter_mut().find(|n| n.name == name) {
            return Ok(match accessor {
                Some(MethodKind::Get)
                    if existing.is_accessor
                        && !existing.has_get
                        && existing.accessor_is_static == is_static =>
                {
                    existing.has_get = true;
                    true
                }
                Some(MethodKind::Set)
                    if existing.is_accessor
                        && !existing.has_set
                        && existing.accessor_is_static == is_static =>
                {
                    existing.has_set = true;
                    true
                }
                _ => false,
            });
        }
        let name = crate::error::try_string(name)?;
        let mut entry = PrivateName {
            name,
            has_get: false,
            has_set: false,
            is_accessor: accessor.is_some(),
            accessor_is_static: is_static,
        };
        match accessor {
            Some(MethodKind::Get) => entry.has_get = true,
            Some(MethodKind::Set) => entry.has_set = true,
            _ => {}
        }
        crate::error::try_push(&mut self.names, entry)?;
        Ok(true)
    }

    fn contains(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.name == name)
    }

    /// An environment built from names alone — for an `eval` that inherits them.
    ///
    /// Only [`PrivateEnv::contains`] is ever asked of this one. Whether a name is a field or
    /// an accessor decides how it *compiles*, and that is the compiler's copy of the same
    /// information; the parser's job is the early error, which needs nothing but the set.
    ///
    /// The names arrive as *bindings* (`#m`), because that is what the compiler stores; this
    /// table is keyed on the identifier alone (`m`), because that is what `#m` parses to.
    fn from_names(names: &[String]) -> PResult<PrivateEnv> {
        let mut entries: Vec<PrivateName> = Vec::new();
        for name in names {
            let text = crate::error::try_string(name.strip_prefix('#').unwrap_or(name))?;
            crate::error::try_push(
                &mut entries,
                PrivateName {
                    name: text,
                    has_get: true,
                    has_set: true,
                    is_accessor: true,
                    accessor_is_static: false,
                },
            )?;
        }
        Ok(PrivateEnv {
            names: entries,
            pending: Vec::new(),
        })
    }
}

/// One lexical scope, used for the declaration-conflict early errors.
/// Which of the reference's four "redefinition" messages a clash produces.
///
/// The reference picks between them in `js_parse_error_redecl` (`quickjs.c:25055` onward)
/// from *where* the colliding binding lives, and the distinction is visible to a script
/// author, so it is reproduced rather than collapsed into one message:
///
/// | colliding binding | message |
/// |---|---|
/// | lexical, same scope | `invalid redefinition of lexical identifier` |
/// | `var` in the top-level scope | `invalid redefinition of global identifier` |
/// | `var`/function inside a function | `invalid redefinition of a variable` |
/// | a simple parameter of the same body | `invalid redefinition of parameter name` |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Redefinition {
    Lexical,
    Global,
    Variable,
    Parameter,
}

impl Redefinition {
    fn message(self) -> &'static str {
        match self {
            Redefinition::Lexical => "invalid redefinition of lexical identifier",
            Redefinition::Global => "invalid redefinition of global identifier",
            Redefinition::Variable => "invalid redefinition of a variable",
            Redefinition::Parameter => "invalid redefinition of parameter name",
        }
    }
}

#[derive(Debug, Clone)]
struct Scope {
    /// Whether this is a function/module scope (where `var` lands).
    is_var_scope: bool,
    /// `var`-declared names, including ones hoisted through this scope from a block.
    var_names: Vec<String>,
    /// `var`-declared names written *at this scope level*.
    ///
    /// `var_names` is the transitive set (`{ var a; }` puts `a` in the block *and* in the
    /// enclosing function), which is what the lexical-conflict checks want. This one is
    /// not transitive, because a module's function-declaration check compares scope *levels*:
    /// a `var` written inside a block only clashes with a function in that same block, not
    /// with one at the module's top level.
    var_names_here: Vec<String>,
    /// `let`/`const`/`class`/`import` names declared directly in this scope.
    lex_names: Vec<String>,
    /// Function-declaration names declared directly in this scope.
    ///
    /// Tracked apart from `var_names` because engines treat them differently:
    /// two function declarations may share a name, a function at the top level
    /// does not clash with an earlier `let`, and a function inside a block is
    /// scoped to that block instead of hoisting.
    fn_names: Vec<String>,
    /// Names bound by the parameters, if this is a function body.
    params: Vec<String>,
    /// Names bound by a `catch` parameter, as a simple identifier.
    ///
    /// Kept apart from `params` because the two clash differently: a `let` colliding with a
    /// function parameter is `invalid redefinition of parameter name`, while one colliding
    /// with a catch binding is `invalid redefinition of lexical identifier`. Both are exempt
    /// from the `var` check (`catch (e) { var e; }` is legal, and so is `function f(a){ var
    /// a; }`), which is why `declare_var` looks at neither.
    catch_names: Vec<String>,
    /// Function-declaration names whose function is a *plain* one — not `async`, not a
    /// generator.
    ///
    /// The sloppy-mode allowance for two function declarations in one block
    /// (Annex B.3.3.4) covers only the plain kind: the reference requires
    /// `var_def_type == JS_VAR_DEF_FUNCTION_DECL`, which an `async function` or a generator
    /// does not use. So `{ function f(){} function f(){} }` is accepted in a sloppy script
    /// while `{ function f(){} function* f(){} }` is not.
    plain_fn_names: Vec<String>,
    /// `import`-declared names.
    ///
    /// Recorded in `lex_names` as well, because an import *is* a lexical binding of the
    /// module. Kept apart because a module-level function declaration conflicting with an
    /// import is not an error in the reference — its `find_global_var` lookup does not see
    /// imports — so the module-code check has to be able to tell the two apart.
    import_names: Vec<String>,
}

impl crate::error::TryClone for Scope {
    fn try_clone(&self) -> PResult<Scope> {
        fn copy(names: &[String]) -> PResult<Vec<String>> {
            let mut out: Vec<String> = Vec::new();
            out.try_reserve_exact(names.len())
                .map_err(|_| ParseFail::OutOfMemory)?;
            for name in names {
                out.push(crate::error::try_string(name)?);
            }
            Ok(out)
        }
        Ok(Scope {
            is_var_scope: self.is_var_scope,
            var_names: copy(&self.var_names)?,
            var_names_here: copy(&self.var_names_here)?,
            lex_names: copy(&self.lex_names)?,
            fn_names: copy(&self.fn_names)?,
            params: copy(&self.params)?,
            catch_names: copy(&self.catch_names)?,
            plain_fn_names: copy(&self.plain_fn_names)?,
            import_names: copy(&self.import_names)?,
        })
    }
}

impl Scope {
    fn block() -> Scope {
        Scope {
            is_var_scope: false,
            var_names: Vec::new(),
            var_names_here: Vec::new(),
            lex_names: Vec::new(),
            fn_names: Vec::new(),
            params: Vec::new(),
            catch_names: Vec::new(),
            plain_fn_names: Vec::new(),
            import_names: Vec::new(),
        }
    }

    fn function(params: Vec<String>) -> Scope {
        Scope {
            is_var_scope: true,
            var_names: Vec::new(),
            var_names_here: Vec::new(),
            lex_names: Vec::new(),
            fn_names: Vec::new(),
            params,
            catch_names: Vec::new(),
            plain_fn_names: Vec::new(),
            import_names: Vec::new(),
        }
    }
}

/// Clone an identifier, reporting an allocation refusal.
fn try_clone_ident(ident: &Ident) -> PResult<Ident> {
    Ok(Ident {
        name: crate::error::try_string(&ident.name)?,
        span: ident.span,
    })
}

/// Which kind of target a pattern is being built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    /// `let x = 1`, `function f(x)`, `catch (x)` — binds new names.
    Binding,
    /// `x = 1`, `[a, b] = c` — assigns to existing bindings.
    Assignment,
}

/// The arrow head produced by a successful speculative parse.
struct ArrowHead {
    params: Vec<Pattern>,
    is_async: bool,
    span: Span,
    params_span: Span,
}

/// Default nesting limit.
///
/// QuickJS stops at roughly 700 nested parentheses, because it compares the real
/// stack pointer against `--stack-size` (1 MiB by default). This port cannot do
/// that portably, so it counts recursion depth instead; the depth a given stack
/// can hold depends on the frame size, which differs a lot between build
/// profiles (measured on an 8 MiB stack: ~220 levels in debug, ~1500 in release).
/// The limit is therefore profile-dependent and deliberately leaves headroom, so
/// that over-deep input produces a `SyntaxError: stack overflow` — exactly what
/// QuickJS reports — instead of aborting the process.
///
/// [`Parser::set_max_depth`] raises it for callers that know they have a bigger
/// stack (or a release build).
pub const DEFAULT_MAX_DEPTH: u32 = if cfg!(debug_assertions) { 120 } else { 600 };

/// ECMAScript 2025 parser.
pub struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token,
    prev_end: Position,
    strict: bool,
    module: bool,
    allow_in: bool,
    /// The `min_prec` of the binary loop currently parsing an operand.
    ///
    /// `PrivateIdentifier in ShiftExpression` is a relational expression, so it may only
    /// appear where a relational expression is allowed. Without this, `#x` was accepted as
    /// an operand of a tighter operator, and `1 + #x in o` parsed as `1 + (#x in o)`.
    private_in_min_prec: u8,
    ctx: FnCtx,
    loop_depth: u32,
    switch_depth: u32,
    labels: Vec<Label>,
    private: Vec<PrivateEnv>,
    top_level: bool,
    /// Whether the token currently held by the parser contains an Annex B octal
    /// literal or escape (checked again when strictness is switched on).
    current_legacy_octal: bool,
    /// Whether the function body being parsed has called `eval` directly.
    ///
    /// Saved and restored around every nested function, because a nested `eval` declares its
    /// `var`s in the *nested* variable environment and so says nothing about this one. Read
    /// into [`ast::Function::has_direct_eval`] when the body finishes.
    saw_direct_eval: bool,
    /// Whether the statement list being parsed is a `case`/`default` clause body.
    ///
    /// `using` is allowed in a block, a `for` head, a function body or a class static
    /// block, and nowhere else — in particular not *directly* in a clause's
    /// `StatementList`, which is what this flag distinguishes from an ordinary block.
    in_case_clause: bool,
    /// Current recursion depth, and the limit that turns it into a
    /// `SyntaxError` instead of a stack overflow.
    depth: u32,
    max_depth: u32,

    /// Spans of `{a = 1}` object-literal shorthands. They are only legal when
    /// the object is converted to a destructuring pattern, so any entry left
    /// over at the end of a statement is a syntax error.
    cover_inits: Vec<Span>,
    /// Spans of object literals whose `__proto__` property appears more than once.
    ///
    /// Annex B.3.1's early error is about **ObjectLiteral** only: the same brace form
    /// standing in for an `ObjectAssignmentPattern` may repeat `__proto__` freely
    /// (`destructuring/obj-prop-__proto__dup`). The two are the same production until the
    /// `=` is reached, so the count cannot be checked where it is seen — it is recorded
    /// here and consulted by `expr_to_pattern`, exactly like `cover_inits`
    /// and `spread_trailing_comma`.
    duplicate_protos: Vec<Span>,
    /// The same idea for `[...x,]` / `{...rest,}`; see [`Parser::spread_trailing_comma`].
    spread_trailing_comma: Vec<Span>,
    /// `export {name}` clauses whose local binding still has to be checked
    /// against the module's declared names (forward references are legal).
    pending_exports: Vec<(String, Span)>,
    /// Whether the tokens being consumed are a function's *formal parameters*.
    ///
    /// Two early errors hang off it, and both are invisible until a generator or async
    /// function puts a `yield`/`await` there: `FormalParameters Contains YieldExpression`
    /// is a `SyntaxError` for a generator (§15.5.1) and the same for `AwaitExpression` in
    /// an async function (§15.8.1). The context flags `in_generator`/`in_async` are already
    /// set by the time the parameter list is parsed — that is what makes `yield` a
    /// reserved word there — so without this flag the expressions parse *successfully*
    /// and `new GeneratorFunction("x = yield", "")` quietly built a function.
    in_formal_parameters: bool,
    /// Set once an arrow head has consumed its `=>`, so a later error is final.
    ///
    /// An arrow head is speculative: anything before `=>` may still turn out to be a
    /// parenthesised expression, and the caller restores the position and tries that
    /// instead. After `=>` there is nothing else it can be, so the error must not be
    /// thrown away — the parameter checks run at that point and their message is the one a
    /// reader needs (`eval => 1` in strict code said "expecting ';'" at the `=`).
    arrow_head_committed: bool,
    /// Open lexical scopes, innermost last.
    scopes: Vec<Scope>,
    /// Byte spans of regular expression literals whose flags make the pattern use a
    /// code-point grammar (`u` or `v`). The caller that converts a lone-surrogate source
    /// string uses these to keep a *raw* surrogate distinguishable from an escape.
    regex_literal_spans: Vec<(u32, u32)>,
}

/// Parse `src` as a `Script`.
pub fn parse_script(src: &str) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_script_fallible(src))
}

/// Parse `src` as a `Script`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_script_fallible(src: &str) -> PResult<Program> {
    Parser::new_fallible(src, false)?.parse_program_fallible()
}

/// Byte spans of the `u`/`v` regular expression literals in a script.
///
/// This is a scanner for callers that have to rewrite a source string containing lone
/// surrogates: inside such a literal a raw surrogate must not become an ordinary
/// `\uXXXX` escape, because that changes how it pairs with a neighbouring escape. The full
/// parse still happens afterwards; a parse failure here simply means there is no valid
/// script to rewrite.
pub fn regex_literal_spans(src: &str) -> Result<Vec<(u32, u32)>> {
    crate::error::abort_on_alloc_failure(regex_literal_spans_fallible(src))
}

/// `regex_literal_spans`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn regex_literal_spans_fallible(src: &str) -> PResult<Vec<(u32, u32)>> {
    let mut parser = Parser::new_fallible(src, false)?;
    parser.parse_program_fallible()?;
    Ok(parser.regex_literal_spans)
}

/// Parse `src` as a `Module`.
pub fn parse_module(src: &str) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_module_fallible(src))
}

/// Parse `src` as a `Module`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_module_fallible(src: &str) -> PResult<Program> {
    Parser::new_fallible(src, true)?.parse_program_fallible()
}

/// Parse `src` as a `Script` whose top level is the body of an `async` function.
///
/// This is the reference's `JS_EVAL_FLAG_ASYNC`, which `std.evalScript` sets from
/// `{async: true}`. The flag buys exactly one thing: top-level `await` becomes an
/// operator, because the program's own function is an `async` one. It does *not* make the
/// top level a function — `return` stays an error and `new.target` stays unavailable — so
/// the compiled body still reports its completion value the way a script does, wrapped in
/// `{value}` so that a promise is not adopted on the way out.
pub fn parse_suspensible_script(src: &str) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_suspensible_script_fallible(src))
}

/// `parse_suspensible_script`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_suspensible_script_fallible(src: &str) -> PResult<Program> {
    Parser::new_suspensible_fallible(src)?.parse_program_fallible()
}

/// Parse `src` as a `Script` whose code is strict from the first token.
///
/// This is what a *direct* `eval` needs: the eval'd code inherits strictness from the
/// code that called it, so `eval("x = 1")` inside a strict function is a
/// `ReferenceError` rather than an implicit global. Prepending a `"use strict"`
/// directive instead would shift every column on the first line, and the positions are
/// exactly what a stack trace has to report.
pub fn parse_script_strict(src: &str) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_script_strict_fallible(src))
}

/// `parse_script_strict`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_script_strict_fallible(src: &str) -> PResult<Program> {
    let mut parser = Parser::new_fallible(src, false)?;
    parser.enter_strict()?;
    parser.parse_program_fallible()
}

/// Parse `src` as a direct `eval` body, inheriting `new.target` from the caller.
///
/// `eval("new.target")` is legal inside a function because the eval'd code runs in the
/// caller's function context, even though the source being parsed is a bare script with
/// no function of its own. `strict` is the caller's mode, which a sloppy eval does not
/// derive from its own text.
pub fn parse_eval_script(src: &str, strict: bool) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_eval_script_fallible(src, strict))
}

/// `parse_eval_script`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_eval_script_fallible(src: &str, strict: bool) -> PResult<Program> {
    parse_eval_script_in_fallible(src, strict, EvalContext::default())
}

/// What the code that called a direct `eval` allows its body to use.
#[derive(Debug, Clone, Default)]
pub struct EvalContext {
    /// The caller is a method (or a nested arrow in one), so `super.x` is legal — the
    /// eval'd code runs with the caller's `[[HomeObject]]`.
    pub in_method: bool,
    /// The caller is a derived class constructor, so `super()` is legal too.
    pub in_derived_constructor: bool,
    /// The private names the calling code can see.
    ///
    /// Private names are **lexically scoped** (§15.10.2 `AllPrivateIdentifiersValid`), and a
    /// direct `eval` runs inside the scope of its caller, so
    /// `class C { #m = 44; f() { return eval("this.#m") } }` is legal and answers `44`. The
    /// source text alone cannot know that — the names come from the class surrounding the
    /// *call site*, a different compilation unit — so the caller says which ones are live.
    /// An indirect `eval` sees none of them, which is why this belongs to the direct-only
    /// context rather than to the parser.
    pub private_names: Vec<String>,
    /// Whether `arguments` is a binding at the call site.
    ///
    /// A class field initializer and a static block have none (§15.7 puts them outside any
    /// function's `arguments`), so `eval('arguments')` there is a `SyntaxError` rather than
    /// the caller's arguments object.
    pub arguments_allowed: bool,
    /// Whether `new.target` is reachable from the call site.
    ///
    /// Legal in a direct `eval` inside any function (§15.8.1 makes it a *syntactic* form
    /// whose target is the enclosing function's), and a `SyntaxError` in an indirect one:
    /// there is no enclosing function to ask.
    pub new_target_allowed: bool,
}

/// Parse `src` as a direct `eval` body with the caller's privileges.
///
/// An eval'd body is not a function of its own, but it runs *inside* one: `eval("super.f()")`
/// is legal in a method, and `eval("new.target")` is legal in any function. The parser has
/// to be told, because the source text alone has no way to know.
pub fn parse_eval_script_in(src: &str, strict: bool, context: EvalContext) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_eval_script_in_fallible(src, strict, context))
}

/// `parse_eval_script_in`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_eval_script_in_fallible(
    src: &str,
    strict: bool,
    context: EvalContext,
) -> PResult<Program> {
    let mut parser = Parser::new_fallible(src, false)?;
    // `new_target_allowed` is what makes `new.target` parse: a direct eval inside a function
    // inherits the form, an indirect one has no enclosing function and must reject it.
    //
    // `in_function` is a *different* question — it is what lets a `return` through — and
    // eval code is parsed with the **Script** goal, whose `StatementList` has no
    // `ReturnStatement` at all. Setting it here made `eval("return;")` legal inside a
    // function, where the reference answers `SyntaxError`
    // (`eval-code/direct/parse-failure-5`).
    parser.ctx.new_target_allowed = context.new_target_allowed;
    parser.ctx.in_method = context.in_method;
    parser.ctx.in_derived_constructor = context.in_derived_constructor;
    parser.ctx.arguments_allowed = context.arguments_allowed;
    // Seeded as one environment *outside* any class the eval itself declares, so a class
    // inside the eval body shadows an outer name of the same spelling — exactly what a
    // nested class does in ordinary code.
    if !context.private_names.is_empty() {
        crate::error::try_push(
            &mut parser.private,
            PrivateEnv::from_names(&context.private_names)?,
        )?;
    }
    if strict {
        parser.enter_strict()?;
    }
    parser.parse_program_fallible()
}

/// Parse `src` as the suspensible (async) form of a *global* eval body.
///
/// Two differences from [`parse_eval_script_in`], both from the same place in the
/// reference: a global eval is not a function body (`new_target_allowed`,
/// `super_allowed` and `super_call_allowed` are all false), and `JS_EVAL_FLAG_ASYNC`
/// makes the body `async`. So `new.target` and `super` stay out of reach while `await`
/// does not.
pub fn parse_suspensible_global_eval(src: &str, strict: bool) -> Result<Program> {
    crate::error::abort_on_alloc_failure(parse_suspensible_global_eval_fallible(src, strict))
}

/// `parse_suspensible_global_eval`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_suspensible_global_eval_fallible(src: &str, strict: bool) -> PResult<Program> {
    let mut parser = Parser::new_suspensible_fallible(src)?;
    if strict {
        parser.enter_strict()?;
    }
    parser.parse_program_fallible()
}

/// Parse `src` as a single `Expression` (used by tests and by `eval`-like entry
/// points that need the expression grammar only).
pub fn parse_expression(src: &str) -> Result<Expr> {
    crate::error::abort_on_alloc_failure(parse_expression_fallible(src))
}

/// `parse_expression`, reporting an allocation refusal instead of aborting.
#[doc(hidden)]
pub fn parse_expression_fallible(src: &str) -> PResult<Expr> {
    let mut parser = Parser::new_fallible(src, false)?;
    let expr = parser.parse_expression(true)?;
    if !parser.current.is_eof() {
        return Err(parser.unexpected());
    }
    Ok(expr)
}

impl<'a> Parser<'a> {
    /// Create a parser over `src`. A module is always strict.
    ///
    /// The program's own function is an `async` one for a module, so its top level may
    /// `await`. That is set here rather than at each `await` site: [`Parser::ctx`]
    /// describes the function currently being parsed, and the reference keys every
    /// `await` rule off the same thing (`fd->func_kind & JS_FUNC_ASYNC`).
    pub fn new(src: &'a str, module: bool) -> Result<Parser<'a>> {
        crate::error::abort_on_alloc_failure(Parser::with_modes(src, module, false))
    }

    /// Create a parser, reporting an allocation refusal instead of aborting.
    #[doc(hidden)]
    pub(crate) fn new_fallible(src: &'a str, module: bool) -> PResult<Parser<'a>> {
        Parser::with_modes(src, module, false)
    }

    /// Create a parser whose program *is* the body of an `async` function.
    ///
    /// This is the reference's `JS_EVAL_FLAG_ASYNC`: a script compiled with it may use
    /// top-level `await`, exactly as a module body may. It is not the same as being inside
    /// a function — `return` is still an error, `new.target` is still unavailable — so
    /// `in_function` stays false.
    pub fn new_suspensible(src: &'a str) -> Result<Parser<'a>> {
        crate::error::abort_on_alloc_failure(Parser::with_modes(src, false, true))
    }

    /// `new_suspensible`, reporting an allocation refusal instead of aborting.
    #[doc(hidden)]
    pub(crate) fn new_suspensible_fallible(src: &'a str) -> PResult<Parser<'a>> {
        Parser::with_modes(src, false, true)
    }

    fn with_modes(src: &'a str, module: bool, async_body: bool) -> PResult<Parser<'a>> {
        let mut lexer = Lexer::new(src);
        lexer.set_strict(module);
        let current = lexer.try_next_token()?;
        let current_legacy_octal = lexer.had_legacy_octal();
        if module && current_legacy_octal {
            return Err(SyntaxError::new(
                "octal literals and octal escape sequences are not allowed in strict mode",
                current.span,
            )
            .into());
        }
        Ok(Parser {
            lexer,
            current,
            prev_end: Position::START,
            strict: module,
            module,
            allow_in: true,
            private_in_min_prec: 0,
            ctx: FnCtx {
                in_async: module || async_body,
                ..FnCtx::default()
            },
            loop_depth: 0,
            switch_depth: 0,
            labels: Vec::new(),
            private: Vec::new(),
            top_level: true,
            current_legacy_octal,
            in_case_clause: false,
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,

            cover_inits: Vec::new(),
            duplicate_protos: Vec::new(),
            spread_trailing_comma: Vec::new(),
            pending_exports: Vec::new(),
            in_formal_parameters: false,
            arrow_head_committed: false,
            scopes: crate::error::try_vec1(Scope::function(Vec::new()))?,
            saw_direct_eval: false,
            regex_literal_spans: Vec::new(),
        })
    }

    /// Raise or lower the nesting limit.
    pub fn set_max_depth(&mut self, depth: u32) {
        self.max_depth = depth;
    }

    /// Enter one level of recursion.
    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(SyntaxError::new("stack overflow", self.current.span).into());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Append a statement to a list, bounding a run of plain empty blocks in a
    /// pathologically large list.
    ///
    /// A `{}` has no bindings and no completion value, so a script made of
    /// millions of them only costs memory (test262's `regress-610026` builds a
    /// statement list that grows to four million blocks). Small lists are left
    /// exactly as written, so the parser's usual shape and its tests are
    /// untouched; once a list is already long, further consecutive empty blocks
    /// add nothing a compiler can observe, because the first one already ended
    /// any directive prologue.
    fn push_statement(body: &mut Vec<Stmt>, stmt: Stmt) -> PResult<()> {
        const EMPTY_BLOCK_RUN_LIMIT: usize = 1024;
        fn is_empty_block(stmt: &Stmt) -> bool {
            matches!(&stmt.kind, StmtKind::Block(inner) if inner.is_empty())
        }
        if is_empty_block(&stmt)
            && body.len() >= EMPTY_BLOCK_RUN_LIMIT
            && body.last().is_some_and(is_empty_block)
        {
            return Ok(());
        }
        crate::error::try_push(body, stmt)
    }

    /// Parse the whole source.
    pub fn parse_program(&mut self) -> Result<Program> {
        crate::error::abort_on_alloc_failure(self.parse_program_fallible())
    }

    /// Parse the whole source, reporting an allocation refusal instead of aborting.
    #[doc(hidden)]
    pub(crate) fn parse_program_fallible(&mut self) -> PResult<Program> {
        let start = self.current.span.start;
        let mut body = Vec::new();
        let mut prologue = true;
        while !self.current.is_eof() {
            let stmt = self.parse_statement_list_item()?;
            if prologue {
                match self.directive_value(&stmt)? {
                    Some(directive) if directive == "use strict" => self.enter_strict()?,
                    Some(_) => {}
                    None => prologue = false,
                }
            }
            Self::push_statement(&mut body, stmt)?;
        }
        if self.module {
            self.check_module_exports(&body)?;
        }
        // Annex B B.1.2: an octal escape anywhere in a body that also has a `"use strict"`
        // directive is an early error, however far apart the two are. Function bodies check
        // this after their prologue; the program itself needs the same check for
        // `'\145'; 'use strict';`.
        if self.strict && self.lexer.legacy_octal_count() > 0 {
            return Err(self.error_at(
                "octal escape sequences are not allowed in strict mode",
                Span::new(start, start),
            ));
        }
        Ok(Program {
            kind: if self.module {
                ProgramKind::Module
            } else {
                ProgramKind::Script
            },
            body,
            span: Span::new(start, self.prev_end),
            strict: self.strict,
        })
    }

    /// `export {a}` requires `a` to be declared somewhere in the module (forward
    /// references are legal, so this can only run once the whole body is known).
    fn check_module_exports(&mut self, body: &[Stmt]) -> PResult<()> {
        self.check_duplicate_exports(body)?;
        if self.pending_exports.is_empty() {
            return Ok(());
        }
        let mut declared: Vec<String> = Vec::new();
        for stmt in body {
            collect_module_binding(stmt, &mut declared)?;
        }
        let pending = std::mem::take(&mut self.pending_exports);
        for (name, span) in pending {
            if !declared.contains(&name) {
                // The reference makes this check in `js_resolve_module`, after parsing, so
                // it prints no position. See `SyntaxError::positionless`.
                return Err(self.error_at_positionless(
                    tfmt!("exported variable '{name}' does not exist"),
                    span,
                ));
            }
        }
        Ok(())
    }

    /// §16.2.3.1 step 5.c.i / 6.a: `ExportedNames` holds no duplicates.
    ///
    /// Every `export` clause contributes its exported names, and one name twice is a
    /// `SyntaxError` however it is spelled — `export { x }; export { x }`,
    /// `export { x as z }; export { y as z }`, `export default x; export { y as default }`.
    /// The two clauses can be far apart, so this is a whole-body pass rather than a check
    /// at each clause.
    ///
    /// **`export * from "m"` is the exception and it is not special-cased: it contributes
    /// nothing here.** Its `ExportEntry` is `[[ModuleRequest]]: none`, so §16.2.1.1 starts
    /// its `[[ExportName]]` as `null` and only `BoundNames` calls fill it in — a star
    /// re-export is added to `ExportedNames` at *instantiation* from the resolved module,
    /// and resolving a name that a star also provides is explicitly not a conflict
    /// (`export { x } from "m"; export * from "m"` is legal). `export * as z` is a
    /// different production and does contribute `z`.
    fn check_duplicate_exports(&mut self, body: &[Stmt]) -> PResult<()> {
        // `(name, span)` per contributed name, in source order so the error blames the
        // later clause — which is where the reference points too.
        let mut seen: Vec<(String, Span)> = Vec::new();
        for stmt in body {
            let StmtKind::Export(decl) = &stmt.kind else {
                continue;
            };
            match &decl.kind {
                // No `UnicodeEscape` is allowed in a module export name, so a lone
                // surrogate cannot be written here; `escape` is the right spelling for
                // the rest and keeps the key comparable to the `export { x }` form.
                ExportKind::Default(_) => crate::error::try_push(
                    &mut seen,
                    (crate::error::try_string("default")?, decl.span),
                )?,
                ExportKind::Declaration(inner) => {
                    let mut names = Vec::new();
                    collect_module_binding(inner, &mut names)?;
                    for name in names {
                        crate::error::try_push(&mut seen, (name, decl.span))?;
                    }
                }
                ExportKind::Named {
                    specifiers,
                    source: _,
                    attributes: _,
                } => {
                    for specifier in specifiers {
                        crate::error::try_push(
                            &mut seen,
                            (
                                crate::error::try_string(specifier.exported.as_str())?,
                                specifier.span,
                            ),
                        )?;
                    }
                }
                ExportKind::All {
                    exported: Some(name),
                    ..
                } => crate::error::try_push(
                    &mut seen,
                    (crate::error::try_string(name.as_str())?, decl.span),
                )?,
                // `export * from "m"` — contributes nothing, per the doc comment.
                ExportKind::All { exported: None, .. } => {}
            }
        }
        let mut reported: Vec<&str> = Vec::new();
        for (index, (name, span)) in seen.iter().enumerate() {
            if seen[..index].iter().any(|(earlier, _)| earlier == name) {
                if reported.contains(&name.as_str()) {
                    continue;
                }
                crate::error::try_push(&mut reported, name)?;
                return Err(self.error_at_positionless(tfmt!("duplicate export '{name}'"), *span));
            }
        }
        Ok(())
    }

    // -- declaration tracking (early errors) -------------------------------

    fn push_scope(&mut self, scope: Scope) -> PResult<()> {
        crate::error::try_push(&mut self.scopes, scope)
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// Declare a `let`/`const`/`class`/`import` name in the current scope.
    ///
    /// Conflicts are per scope: a lexical declaration clashes with another
    /// lexical declaration, a `var`/function declaration or a simple parameter
    /// *of the same scope*. `var a; { let a; }` is legal, `{ let a; { var a; } }`
    /// is not (the `var` hoists past the `let`, which `declare_var` checks).
    fn declare_lexical(&mut self, name: &str) -> PResult<()> {
        let Some(scope) = self.scopes.last() else {
            return Ok(());
        };
        // Ordered so the most specific reason wins, matching the reference's check order:
        // the parameter test comes before the var walk, and a lexical name before both.
        let reason = if scope.lex_names.iter().any(|n| n == name)
            || scope.catch_names.iter().any(|n| n == name)
        {
            Some(Redefinition::Lexical)
        } else if scope.params.iter().any(|n| n == name) {
            Some(Redefinition::Parameter)
        } else if scope.fn_names.iter().any(|n| n == name)
            || scope.var_names.iter().any(|n| n == name)
        {
            // A body-scope function declaration is recorded in both lists, and the
            // message for either depends on whether the clash is at the global level:
            // `function a(){} let a;` at the top of a script says "global identifier",
            // the same two inside a function say "a variable".
            Some(if self.at_top_level_scope() {
                Redefinition::Global
            } else {
                Redefinition::Variable
            })
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(self.duplicate_declaration(reason));
        }
        if let Some(scope) = self.scopes.last_mut() {
            crate::error::try_push(&mut scope.lex_names, crate::error::try_string(name)?)?;
        }
        Ok(())
    }

    /// Declare a `var` or function-declaration name: it hoists to the nearest
    /// function scope, but may not collide with a lexical name on the way up.
    fn declare_var(&mut self, name: &str) -> PResult<()> {
        for scope in self.scopes.iter().rev() {
            if scope.lex_names.iter().any(|n| n == name) {
                return Err(self.duplicate_declaration(Redefinition::Lexical));
            }
            if scope.is_var_scope {
                break;
            }
        }
        let Some(index) = self.scopes.iter().rposition(|s| s.is_var_scope) else {
            return Ok(());
        };
        // Record it in every scope it passes through: `{ var a; let a; }` is an
        // early error because the block's VarDeclaredNames contain `a`.
        for scope in &mut self.scopes[index..] {
            if !scope.var_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.var_names, crate::error::try_string(name)?)?;
            }
        }
        if let Some(scope) = self.scopes.last_mut()
            && !scope.var_names_here.iter().any(|n| n == name)
        {
            crate::error::try_push(&mut scope.var_names_here, crate::error::try_string(name)?)?;
        }
        Ok(())
    }

    /// Reject a parameter list that binds the same name twice.
    ///
    /// Two questions, answered separately and in the reference's order:
    ///
    /// * *Which* duplicate is reported. A name bound inside a destructuring pattern is
    ///   checked as soon as it is read (`js_parse_destructuring_var`), and so is a plain
    ///   name once the list is known to contain an `=`; a plain name in a list without one
    ///   waits for the end. So `function f([a], a, [a])` reports the *third* parameter, not
    ///   the second — the second is not checked yet when the third is.
    /// * *Which message*. The early check says `duplicate parameter names`; the final one
    ///   says `duplicate argument names`, and carries no name.
    /// * *Where it points*. Both checks use `s->token.ptr`, so the position follows from
    ///   when they run: the early one fires on the offending name itself, the final one
    ///   only once the body has been entered, so it points at the body's **first token**
    ///   (`}` for `function f([a], a, a){}`, `return` for `{ return 1 }`, the expression
    ///   for `(a, a) => x`). That is what `deferred_at` is.
    ///
    /// `plain_is_illegal` is the caller's answer to "are duplicates illegal here at all":
    /// a sloppy `function f(a, a){}` accepts them (last wins), while a strict or
    /// non-simple list, an arrow, or a method does not.
    fn check_duplicate_parameters(
        &self,
        params: &[Pattern],
        plain_is_illegal: bool,
        deferred_at: Span,
    ) -> PResult<()> {
        let has_default = params.iter().any(pattern_has_default);
        let mut seen: Vec<String> = Vec::new();
        let mut deferred = false;
        for param in params {
            for (name, span, in_pattern) in parameter_bindings(param)? {
                if seen.iter().any(|seen| seen == &name) {
                    if has_default || in_pattern {
                        return Err(self.error_at(
                            "duplicate parameter names not allowed in this context",
                            span,
                        ));
                    }
                    deferred = true;
                }
                crate::error::try_push(&mut seen, name)?;
            }
        }
        if deferred && plain_is_illegal {
            return Err(self.error_at(
                "duplicate argument names not allowed in this context",
                deferred_at,
            ));
        }
        Ok(())
    }

    /// Declare a function declaration name in the scope that holds it.
    ///
    /// Split in two because the reference checks the two cases in different places, and
    /// the reported position follows from where the check is: a block-level declaration is
    /// checked at its *name* (`js_parse_function_decl2` calls `define_var` with the name
    /// just consumed, before the parameters), a body-level one only once the whole function
    /// has been parsed. So the block half runs from [`Parser::parse_function`] and this one
    /// from the call site afterwards, and only one of the two does anything — which one
    /// depends on the scope the declaration lands in.
    ///
    /// A function declaration in a function/script/module *body* behaves like a `var`:
    /// `function a(){} var a;` and `var a; function a(){}` are both accepted, in either
    /// mode. It is not quite a `var` though — a later `let a` reports it as "a variable"
    /// (or "global identifier" at the top level), which is what `fn_names` records:
    /// `find_var_in_child_scope` in the reference, consulted after the lexical check.
    fn declare_function(&mut self, name: &str) -> PResult<()> {
        if !self.scopes.last().is_none_or(|scope| scope.is_var_scope) {
            return Ok(());
        }
        // The lexical check is skipped at the top level of a script or module, which is
        // the reference's "avoid creating a lexical variable in the global scope" branch —
        // so `let a; function a(){}` there is *accepted*, while the same two inside a
        // function body are a lexical redefinition. The other order still errors, because
        // then it is the `let` that does the checking.
        if !self.at_top_level_scope()
            && self
                .scopes
                .last()
                .is_some_and(|scope| scope.lex_names.iter().any(|n| n == name))
        {
            return Err(self.duplicate_declaration(Redefinition::Lexical));
        }
        if let Some(scope) = self.scopes.last_mut() {
            if !scope.var_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.var_names, crate::error::try_string(name)?)?;
            }
            if !scope.fn_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.fn_names, crate::error::try_string(name)?)?;
            }
        }
        Ok(())
    }

    /// The at-the-name half of a function declaration: the block-scope check and the
    /// module-code one.
    ///
    /// In a *block* a function declaration is a lexical binding of that block, which is why
    /// `{ function f(){} var f }` is an early error (test262's
    /// `block-scope/syntax/redeclaration`) while the same two declarations in a body are
    /// not. The reference gets there by way of `define_var(JS_VAR_DEF_FUNCTION_DECL)`,
    /// which sets `is_lexical`.
    fn declare_block_function(&mut self, name: &str, is_plain: bool) -> PResult<()> {
        // A module is stricter about a function declaration sharing a name with anything
        // already declared at the same level, and says so with its own message. The
        // reference has this as a separate check (`js_parse_function_decl2`, "invalid
        // redefinition of global identifier in module code") that runs at the name, before
        // everything else, and matches on the *scope level* — so a `var` inside one block
        // clashes with a function in that same block, and one at the module's top level
        // does not.
        if self.module
            && self.at_top_level_scope()
            && let Some(scope) = self.scopes.last()
        {
            // What can clash is only what the reference keeps in its *global* var table: a
            // `var` written at this level (wherever that is), and — at the module's own
            // body — the lexical declarations, which are module variables too. A `let`
            // inside a block is not, so `{ let a; function a(){} }` in a module reports the
            // ordinary lexical error instead.
            let mut taken = scope.var_names_here.iter().any(|existing| existing == name);
            if scope.is_var_scope {
                let module_bindings = scope
                    .lex_names
                    .iter()
                    .filter(|existing| !scope.import_names.contains(existing))
                    .chain(&scope.fn_names);
                taken |= module_bindings.into_iter().any(|existing| existing == name);
            }
            if taken {
                return Err(self.error_at(
                    "invalid redefinition of global identifier in module code",
                    self.current.span,
                ));
            }
        }
        if self.scopes.last().is_none_or(|scope| scope.is_var_scope) {
            return Ok(());
        }
        let Some(scope) = self.scopes.last() else {
            return Ok(());
        };
        if scope.lex_names.iter().any(|n| n == name) || scope.catch_names.iter().any(|n| n == name)
        {
            // Annex B.3.3.4 lets a block re-declare a *function* in sloppy mode, and says
            // nothing about a lexical binding of any other kind. A second function
            // declaration is therefore accepted only where the first came from one too.
            let from_plain_function = scope.plain_fn_names.iter().any(|n| n == name);
            if !(from_plain_function && is_plain && !self.strict) {
                return Err(self.duplicate_declaration(Redefinition::Lexical));
            }
        } else if scope.var_names.iter().any(|n| n == name) {
            // A `var` in the same block clashes, and which message is right depends on
            // where that `var` landed: at the top level it became a global var, and the
            // reference checks globals separately.
            let reason = if self.at_top_level_scope() {
                Redefinition::Global
            } else {
                Redefinition::Variable
            };
            return Err(self.duplicate_declaration(reason));
        }
        if let Some(scope) = self.scopes.last_mut() {
            if !scope.lex_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.lex_names, crate::error::try_string(name)?)?;
            }
            if !scope.fn_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.fn_names, crate::error::try_string(name)?)?;
            }
            if is_plain && !scope.plain_fn_names.iter().any(|n| n == name) {
                crate::error::try_push(&mut scope.plain_fn_names, crate::error::try_string(name)?)?;
            }
        }
        Ok(())
    }

    /// A redefinition error, positioned the way the reference positions one.
    ///
    /// `js_parse_error` always uses `s->token.ptr` — the *current* token — so a
    /// redeclaration points at whatever follows the offending name, not at the name
    /// itself: `{ let a; let a = 1; }` reports the `=`, and `{ let a; let a; }` reports
    /// the `;`. Every call site is placed at the point the reference makes the check, so
    /// the current token here is the same one it would be there.
    ///
    /// Known gap: for a destructuring target the reference reports the token after the
    /// *inner* binding identifier (`let [a] = []` points at the `]`), while our check
    /// runs once the whole pattern is parsed.
    fn duplicate_declaration(&self, reason: Redefinition) -> ParseFail {
        self.error_at(reason.message(), self.current.span)
    }

    /// Whether declarations here belong to the script/module's own top-level scope.
    ///
    /// This is what splits the reference's `global identifier` message from
    /// `a variable`: a `var` recorded in the outermost var scope is a global var, and one
    /// inside a function is an ordinary variable.
    fn at_top_level_scope(&self) -> bool {
        self.scopes.iter().rposition(|scope| scope.is_var_scope) == Some(0)
    }

    /// Declare every name bound by a pattern.
    fn declare_pattern(&mut self, pattern: &Pattern, is_var: bool) -> PResult<()> {
        let mut names = Vec::new();
        pattern.try_bound_names(&mut names)?;
        for name in names {
            if is_var {
                self.declare_var(&name.name)?;
            } else {
                self.declare_lexical(&name.name)?;
            }
        }
        Ok(())
    }

    // -- token helpers -----------------------------------------------------

    fn snapshot(&self) -> PResult<Snapshot<'a>> {
        Ok(Snapshot {
            lexer: self.lexer.clone(),
            current: self.current.try_clone()?,
            prev_end: self.prev_end,
            strict: self.strict,
            allow_in: self.allow_in,
            private_in_min_prec: self.private_in_min_prec,
            ctx: self.ctx,
            loop_depth: self.loop_depth,
            switch_depth: self.switch_depth,
            labels: crate::error::TryClone::try_clone(&self.labels)?,
            private: crate::error::TryClone::try_clone(&self.private)?,
            top_level: self.top_level,
            cover_inits: crate::error::try_copy_slice(&self.cover_inits)?,
            duplicate_protos: crate::error::try_copy_slice(&self.duplicate_protos)?,
            spread_trailing_comma: crate::error::try_copy_slice(&self.spread_trailing_comma)?,
            pending_exports: crate::error::TryClone::try_clone(&self.pending_exports)?,
            current_legacy_octal: self.current_legacy_octal,
            scopes: crate::error::TryClone::try_clone(&self.scopes)?,
            saw_direct_eval: self.saw_direct_eval,
        })
    }

    fn restore(&mut self, snap: Snapshot<'a>) {
        self.lexer = snap.lexer;
        self.current = snap.current;
        self.prev_end = snap.prev_end;
        self.strict = snap.strict;
        self.allow_in = snap.allow_in;
        self.private_in_min_prec = snap.private_in_min_prec;
        self.ctx = snap.ctx;
        self.loop_depth = snap.loop_depth;
        self.switch_depth = snap.switch_depth;
        self.labels = snap.labels;
        self.private = snap.private;
        self.top_level = snap.top_level;
        self.cover_inits = snap.cover_inits;
        self.duplicate_protos = snap.duplicate_protos;
        self.spread_trailing_comma = snap.spread_trailing_comma;
        self.pending_exports = snap.pending_exports;
        self.current_legacy_octal = snap.current_legacy_octal;
        self.scopes = snap.scopes;
        self.saw_direct_eval = snap.saw_direct_eval;
    }

    fn bump(&mut self) -> PResult<()> {
        self.prev_end = self.current.span.end;
        self.current = self.lexer.try_next_token()?;
        self.current_legacy_octal = self.lexer.had_legacy_octal();
        if self.strict && self.current_legacy_octal {
            return Err(SyntaxError::new(
                "octal literals and octal escape sequences are not allowed in strict mode",
                self.current.span,
            )
            .into());
        }
        Ok(())
    }

    fn peek(&self) -> PResult<Token> {
        let mut lexer = self.lexer.clone();
        lexer.try_next_token()
    }

    fn enter_strict(&mut self) -> PResult<()> {
        self.strict = true;
        self.lexer.set_strict(true);
        // The token after the `"use strict"` directive has already been scanned
        // with the old (sloppy) rules.
        if self.current_legacy_octal {
            return Err(SyntaxError::new(
                "octal literals and octal escape sequences are not allowed in strict mode",
                self.current.span,
            )
            .into());
        }
        Ok(())
    }

    fn at_punct(&self, p: Punct) -> bool {
        matches!(&self.current.kind, TokenKind::Punct(q) if *q == p)
    }

    fn at_keyword(&self, k: Keyword) -> bool {
        matches!(&self.current.kind, TokenKind::Keyword(q) if *q == k)
    }

    fn at_contextual(&self, name: &str) -> bool {
        self.at_ident(name)
    }

    /// Whether the current token is the identifier `name` written without escapes.
    ///
    /// Every caller asks about a *contextual keyword* — `get`, `async`, `static`, `let`,
    /// and the literal `target`/`meta` of `new.target` and `import.meta`. Those words are
    /// only special as their own spelling, so `\u0067et` must not match here; it is an
    /// ordinary identifier that happens to read the same.
    fn at_ident(&self, name: &str) -> bool {
        !self.current.escaped && matches!(&self.current.kind, TokenKind::Ident(n) if n == name)
    }

    fn eat_punct(&mut self, p: Punct) -> PResult<bool> {
        if self.at_punct(p) {
            self.bump()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn expect_punct(&mut self, p: Punct) -> PResult<()> {
        if self.eat_punct(p)? {
            Ok(())
        } else {
            // `expecting ';'`, the reference's `js_parse_expect`. It formats the expected
            // token with `%c`, so only single-character punctuators can be named this way —
            // and every call site here passes one, which is why this is the reference's set
            // exactly: `( ) { } [ ] ; :`.
            Err(self.error(tfmt!("expecting '{}'", p.as_str())))
        }
    }

    fn eat_keyword(&mut self, k: Keyword) -> PResult<bool> {
        if self.at_keyword(k) {
            self.bump()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn eat_contextual(&mut self, name: &str) -> PResult<bool> {
        if self.at_ident(name) {
            self.bump()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `unexpected token in expression: '<token text>'` — the reference's message when a
    /// primary expression was expected and the token cannot start one.
    ///
    /// The token's text is its **raw source slice**, not a description: `js_parse_error(s,
    /// "unexpected token in expression: '%.*s'", s->buf_ptr - s->token.ptr, s->token.ptr)`.
    /// That is why end of input prints as `''` and a string literal prints with its quotes.
    fn unexpected(&self) -> ParseFail {
        let source = self.lexer.source();
        let start = self.current.span.start.offset as usize;
        let end = self.current.span.end.offset as usize;
        let text = source.get(start..end).unwrap_or("");
        let mut message = String::new();
        if crate::error::try_push_str(&mut message, "unexpected token in expression: '").is_err()
            || crate::error::try_push_str(&mut message, text).is_err()
            || crate::error::try_push_str(&mut message, "'").is_err()
        {
            return ParseFail::OutOfMemory;
        }
        self.error_at(message, self.current.span)
    }

    fn error(&self, message: impl Into<String>) -> ParseFail {
        SyntaxError::new(message, self.current.span).into()
    }

    fn error_at(&self, message: impl Into<String>, span: Span) -> ParseFail {
        SyntaxError::new(message, span).into()
    }

    /// Like `error_at`, for an error the reference reports without a position.
    fn error_at_positionless(&self, message: impl Into<String>, span: Span) -> ParseFail {
        SyntaxError::new(message, span).positionless().into()
    }

    fn span_from(&self, start: Position) -> Span {
        Span::new(start, self.prev_end)
    }

    /// Read an identifier that *binds* a name, applying the binding rules
    /// (`eval`/`arguments`/`let` are restricted in strict mode).
    fn expect_binding_ident(&mut self) -> PResult<Ident> {
        let ident = self.expect_ident()?;
        self.check_binding_name(&ident.name, ident.span)?;
        Ok(ident)
    }

    /// Read an identifier, rejecting reserved words.
    fn expect_ident(&mut self) -> PResult<Ident> {
        match self.current.kind.try_clone()? {
            TokenKind::Ident(name) => {
                // A *name* position: `await` is a token there, not an identifier, so the
                // reference never gets as far as complaining about it by name.
                if name == "await" && self.await_is_reserved() {
                    return Err(self.error("variable name expected"));
                }
                let span = self.current.span;
                self.check_identifier(&name, span)?;
                self.bump()?;
                Ok(Ident { name, span })
            }
            // The reference has no "got X" suffix: `js_parse_error(s, "variable name
            // expected")`. The token is already the error position.
            _ => Err(self.error("variable name expected")),
        }
    }

    /// Whether the current token can begin a formal parameter.
    ///
    /// A token that cannot is a *missing* parameter rather than a malformed one, which is
    /// the reference's `missing formal parameter`. `await` counts as missing where it is
    /// reserved: the reference never sees it as an identifier, so it never gets to the
    /// name check that would say `variable name expected`.
    fn at_formal_parameter(&self) -> bool {
        if self.at_punct(Punct::LBracket) || self.at_punct(Punct::LBrace) {
            return true;
        }
        match &self.current.kind {
            TokenKind::Ident(name) => !(name == "await" && self.await_is_reserved()),
            _ => false,
        }
    }

    /// Whether `await` cannot be written as a name here.
    ///
    /// Two separate reasons, and the reference reaches them from two different places:
    ///
    /// * the enclosing function is `async`, where `await` is a keyword rather than an
    ///   identifier (`fd->func_kind & JS_FUNC_ASYNC`);
    /// * the code is module code, where `await` is reserved at *every* depth — not just
    ///   the module's own top level — so `function f(){ var await = 1 }` in a module is
    ///   an error while the same function in a script is not.
    fn await_is_reserved(&self) -> bool {
        // A static block is not async, but `await` is still not an identifier there —
        // the reference spells the rule out by name (`func_has_ancestor_kind`).
        self.ctx.in_async || self.module || self.ctx.in_static_block
    }

    /// Reject words that may not appear as an `IdentifierReference` here.
    fn check_identifier(&self, name: &str, span: Span) -> PResult<()> {
        if Keyword::lookup(name).is_some() {
            return Err(self.error_at(tfmt!("unexpected keyword '{name}'"), span));
        }
        if self.strict && Keyword::is_strict_reserved(name) {
            return Err(self.error_at(
                tfmt!("invalid use of strict mode reserved word '{name}'"),
                span,
            ));
        }
        if self.ctx.in_generator && name == "yield" {
            return Err(self.error_at(
                "invalid use of 'yield' identifier in a generator function",
                span,
            ));
        }
        if name == "await" && self.await_is_reserved() {
            // `await` never reaches the identifier path where it is a keyword: in an async
            // function it is an operator, and in module code at *any* depth it is reserved
            // even inside a plain function, which is where this message comes from —
            // `function f(){ await 1 }` in a module is a keyword used as a name.
            return Err(self.error_at("unexpected 'await' keyword", span));
        }
        Ok(())
    }

    /// `arguments` is not a name a class field initialiser or a static block may use.
    ///
    /// Both run in a function whose `arguments` the class never defined, so the reference
    /// bans the reference outright rather than letting it resolve to the enclosing one —
    /// `class C { x = arguments }` is a `SyntaxError`, not the caller's arguments. Only a
    /// *reference* is affected: a function written inside either still has its own.
    fn check_arguments_reference(&self, name: &str, span: Span) -> PResult<()> {
        if name == "arguments" && !self.ctx.arguments_allowed {
            return Err(self.error_at(
                "'arguments' identifier is not allowed in class field initializer",
                span,
            ));
        }
        Ok(())
    }

    /// A declarative name (`let`, `class`, `function`, parameter): stricter than
    /// an identifier reference because `let` is reserved in strict mode.
    fn check_binding_name(&self, name: &str, span: Span) -> PResult<()> {
        self.check_identifier(name, span)?;
        if self.strict && (name == "eval" || name == "arguments") {
            // One message for both, and it names neither. Which of the two the reference
            // uses depends on where the name sits: `js_parse_destructuring_var` covers
            // every formal parameter and says "argument", while a `var`/`let`/function name
            // says "variable".
            let message = if self.in_formal_parameters {
                "invalid argument name in strict code"
            } else {
                "invalid variable name in strict mode"
            };
            return Err(self.error_at(message, span));
        }
        if self.strict && name == "let" {
            return Err(self.error_at(
                "invalid use of 'let' as a variable name in strict mode",
                span,
            ));
        }
        Ok(())
    }

    /// The value of an expression statement that is a string literal with no
    /// escape sequences (a directive prologue candidate).
    fn directive_value(&self, stmt: &Stmt) -> PResult<Option<String>> {
        let StmtKind::Expr(expr) = &stmt.kind else {
            return Ok(None);
        };
        let ExprKind::String(value) = &expr.unparen().kind else {
            return Ok(None);
        };
        let raw = self.slice(expr.span);
        if !raw.starts_with('"') && !raw.starts_with('\'') {
            return Ok(None);
        }
        // A raw `StringLiteral` is *any* literal without an escape sequence — and this
        // test is what decides whether a prologue ends, so it must not be confused with
        // "is this `use strict`". `function f(){ "\\1"; "use strict" }` is a function whose
        // body starts with an **OctalEscapeSequence** directive followed by the strict one,
        // and the second is therefore an early error; rejecting the first outright ended the
        // prologue instead, so the body parsed sloppy and the illegal escape was never
        // reported (`literals/string/legacy-*-strict-explicit-pragma`).
        if raw.trim_matches(|c| c == '"' || c == '\'').contains('\\') {
            // Still a directive — it just cannot *be* `use strict`: `UseStrictDirective`
            // requires the SV to be exactly `"use strict"`, so `"use\\u0020strict"` is an
            // ordinary directive. Reporting the raw text keeps the prologue going (which is
            // what makes a later `use strict` an early error) while making the comparison
            // fail for the right reason rather than by accident.
            return Ok(Some(crate::error::try_string(raw)?));
        }
        // A directive is ASCII by construction (`"use strict"` and friends), so the lossy
        // conversion cannot be lossy here.
        Ok(Some(crate::error::try_lossy(value)?))
    }

    fn slice(&self, span: Span) -> &'a str {
        let src = self.lexer.source();
        let start = span.start.offset as usize;
        let end = (span.end.offset as usize).min(src.len());
        src.get(start..end).unwrap_or("")
    }

    // -- automatic semicolon insertion ------------------------------------

    fn can_insert_semicolon(&self) -> bool {
        self.current.is_eof() || self.at_punct(Punct::RBrace) || self.current.newline_before
    }

    fn semicolon(&mut self) -> PResult<()> {
        if self.eat_punct(Punct::Semicolon)? {
            return Ok(());
        }
        if self.can_insert_semicolon() {
            return Ok(());
        }
        // Not `unexpected()`: the reference's `js_parse_expect_semi` names what it wanted
        // (`expecting ';'`), which is why `1 2` says so rather than describing the `2`.
        Err(self.error("expecting ';'"))
    }

    // -- statements --------------------------------------------------------

    fn parse_statement_list_item(&mut self) -> PResult<Stmt> {
        self.enter()?;
        let result = self.parse_statement_list_item_guarded();
        self.leave();
        result
    }

    fn parse_statement_list_item_guarded(&mut self) -> PResult<Stmt> {
        let cover_mark = self.cover_inits.len();
        let proto_mark = self.duplicate_protos.len();
        let stmt = self.parse_statement_list_item_inner()?;
        if self.cover_inits.len() > cover_mark {
            let span = self.cover_inits[cover_mark];
            self.cover_inits.truncate(cover_mark);
            return Err(self.error_at("expecting '}'", span));
        }
        // A `__proto__` that was still counted at the end of a statement belongs to a real
        // object literal, so Annex B.3.1 applies: `({__proto__: a, __proto__: b})`.
        if self.duplicate_protos.len() > proto_mark {
            let span = self.duplicate_protos[proto_mark];
            self.duplicate_protos.truncate(proto_mark);
            return Err(self.error_at("duplicate __proto__ property name", span));
        }
        Ok(stmt)
    }

    fn parse_statement_list_item_inner(&mut self) -> PResult<Stmt> {
        if self.at_keyword(Keyword::Function) {
            let start = self.current.span.start;
            let func = self.parse_function(FunctionForm::Declaration, false, None)?;
            if let Some(name) = &func.name {
                self.declare_function(&name.name)?;
            }
            return Ok(Stmt::new(
                StmtKind::FuncDecl(node(func)?),
                self.span_from(start),
            ));
        }
        if self.at_ident("async") {
            let peek = self.peek()?;
            if matches!(peek.kind, TokenKind::Keyword(Keyword::Function)) && !peek.newline_before {
                let start = self.current.span.start;
                self.bump()?; // async
                let func = self.parse_function(FunctionForm::Declaration, true, Some(start))?;
                if let Some(name) = &func.name {
                    self.declare_function(&name.name)?;
                }
                return Ok(Stmt::new(
                    StmtKind::FuncDecl(node(func)?),
                    self.span_from(start),
                ));
            }
        }
        if self.at_keyword(Keyword::Class) {
            let start = self.current.span.start;
            let class = self.parse_class(false)?;
            if let Some(name) = &class.name {
                self.declare_lexical(&name.name)?;
            }
            return Ok(Stmt::new(
                StmtKind::ClassDecl(node(class)?),
                self.span_from(start),
            ));
        }
        if self.at_keyword(Keyword::Var) {
            let start = self.current.span.start;
            let decl = self.parse_var_decl(VarDeclKind::Var, false, true)?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        if self.at_keyword(Keyword::Const) {
            let start = self.current.span.start;
            let decl = self.parse_var_decl(VarDeclKind::Const, false, true)?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        if self.at_ident("let") && self.let_starts_declaration()? {
            let start = self.current.span.start;
            let decl = self.parse_var_decl(VarDeclKind::Let, false, true)?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        // `await using x = …` is one declaration; `await` is only a keyword here when the
        // enclosing code may await at all, which is the same rule `await` expressions use.
        if self.at_ident("await") && self.ctx.in_async && self.await_using_follows()? {
            let start = self.current.span.start;
            // No top-level rejection here, unlike a plain `using`: the reference's check
            // lives on the `using` path only (`fd->is_eval && scope_level == body_scope`),
            // while `await using` reaches a branch that does not ask.
            //
            // The `case`-clause ban *does* apply, and for the same reason it applies to a
            // plain `using`: a clause is a statement list with nothing to terminate it, so
            // there is no point at which the resource could be disposed
            // (`await-using/syntax/await-using-invalid-switchstatement-caseclause`).
            if self.in_case_clause {
                return Err(self.error_at(
                    "using declaration is not allowed in this context",
                    self.span_from(start),
                ));
            }
            self.bump()?; // await
            let decl = self.parse_var_decl_with_keyword(VarDeclKind::AwaitUsing, "using")?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        if self.at_ident("using") && self.using_starts_declaration()? {
            let start = self.current.span.start;
            // A script's *own* scope has no block to end, so there would be nowhere to
            // dispose. The reference asks `scope_level == body_scope`: the program's scope
            // itself, not a block nested inside it — `{ using y = 1 }` is legal there and
            // disposes at the closing brace. A module's top level *is* a scope, so it does
            // not ask at all.
            if self.scopes.len() == 1 && !self.module {
                return Err(self.error_at(
                    "using declaration is not allowed at the top level of a script",
                    self.span_from(start),
                ));
            }
            // A `case`/`default` clause is a statement list with nothing to end it, so a
            // `using` there has no disposal point either. This is a separate early error
            // from the one above: it applies inside a function too, where the scope depth
            // is not 1.
            if self.in_case_clause {
                return Err(self.error_at(
                    "using declaration is not allowed in this context",
                    self.span_from(start),
                ));
            }
            let decl = self.parse_var_decl(VarDeclKind::Using, false, true)?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        // `import`/`export` declarations belong to the module's own statement list and
        // nowhere else: not inside a function, not inside a block. The scope depth is what
        // tells the two apart — the program's scope is the only one at depth 1 — and asking
        // it here is what turns `class C { m() { export default 1 } }` into the parse error
        // the reference reports instead of letting the compiler run into an `export` with
        // no module tables behind it.
        let at_module_top_level = self.module && self.scopes.len() == 1;
        if at_module_top_level && self.at_keyword(Keyword::Import) {
            let peek = self.peek()?;
            // `import(` and `import.meta` are expressions, not declarations.
            if !matches!(
                peek.kind,
                TokenKind::Punct(Punct::LParen) | TokenKind::Punct(Punct::Dot)
            ) {
                return self.parse_import_decl();
            }
        }
        if at_module_top_level && self.at_keyword(Keyword::Export) {
            return self.parse_export_decl();
        }
        self.parse_statement()
    }

    /// `let` is a declaration keyword when followed by a binding or a pattern.
    fn let_starts_declaration(&self) -> PResult<bool> {
        let peek = self.peek()?;
        Ok(matches!(
            peek.kind,
            TokenKind::Ident(_)
                | TokenKind::Punct(Punct::LBracket)
                | TokenKind::Punct(Punct::LBrace)
        ))
    }

    /// The token after a `using` declaration head's binding name, if a head starts here.
    ///
    /// `skip` is how many words come before `using` — `1` for `await using`. Returns `None`
    /// when the shape is not a declaration head at all: the binding must be a plain
    /// identifier with no line terminator before it.
    fn using_head_tail(&self, skip: usize) -> PResult<Option<Token>> {
        let mut lexer = self.lexer.clone();
        // The lexer is already positioned after the current token, so the first
        // `next_token` yields the token that follows it. `using` itself is `skip` words in,
        // and the binding is the token after it.
        //
        // The words being skipped are checked, not assumed: with only one word before
        // `using` — `await using …` — a bare skip made `for (await new Promise(…); …)`
        // look like an `await using` head, because `new` stood in for `using` and `Promise`
        // for the binding (`top-level-await/syntax/for-await-expr-new-expr`).
        let mut binding = None;
        for word in 0..=skip {
            let token = lexer.try_next_token()?;
            if word == 0
                && skip > 0
                && !matches!(&token.kind, TokenKind::Ident(name) if name == "using")
            {
                return Ok(None);
            }
            binding = Some(token);
        }
        let Some(binding) = binding else {
            return Ok(None);
        };
        if binding.newline_before || !matches!(binding.kind, TokenKind::Ident(_)) {
            return Ok(None);
        }
        let tail = lexer.try_next_token()?;
        // `ForDeclaration : using [no LineTerminator here] [lookahead ≠ of] ForBinding`, which
        // only bites in a `for-of`/`for-in` head: `for (using of of [0, 1, 2])` assigns to a
        // variable named `using` and iterates `of[2]`
        // (`statements/using/syntax/using-for-using-of-of`), while `for (using of = null;;)`
        // is an ordinary classic `for` and *does* declare `of`
        // (`using-for-statement`). `is_of_followed_by_head` tells the two apart.
        let binding_is_of = matches!(&binding.kind, TokenKind::Ident(name) if name == "of");
        let head_follows = match &tail.kind {
            TokenKind::Keyword(Keyword::In) => true,
            TokenKind::Ident(name) => name == "of",
            _ => false,
        };
        // Only the plain `using` form carries that lookahead. `await using of of []` is a
        // `for-of` whose declaration binds `of` — the proposal spells the restriction on the
        // `using` production alone (`await-using-valid-for-await-using-of-of`, whose title
        // says exactly this: "interpreted as 'await using'").
        if skip == 0 && binding_is_of && head_follows {
            return Ok(None);
        }
        Ok(Some(tail))
    }

    /// Whether `await using` starts a declaration here.
    ///
    /// `await` is followed by `using`, which is in turn followed by a binding name and `=`.
    /// Anything else — `await using(x)` where `using` is a function — is an `await`
    /// expression over an ordinary call.
    fn await_using_follows(&self) -> PResult<bool> {
        Ok(matches!(
            self.using_head_tail(1)?.map(|token| token.kind),
            Some(TokenKind::Punct(Punct::Eq))
        ))
    }

    /// Whether the `using` at the current token begins a declaration.
    ///
    /// `using` is a contextual keyword, not a reserved word: `using = 1`, `using(x)` and
    /// `using.f` are all ordinary expressions over a variable named `using`. The spec's
    /// rule is `using [no LineTerminator] BindingIdentifier =`, so the binding name has to
    /// be followed by `=`.
    ///
    /// Patterns are excluded on purpose: `using {a} = …` is not a using declaration, and
    /// the grammar forbids it, so it stays an expression statement that fails to parse as
    /// one.
    fn using_starts_declaration(&self) -> PResult<bool> {
        Ok(matches!(
            self.using_head_tail(0)?.map(|token| token.kind),
            Some(TokenKind::Punct(Punct::Eq))
        ))
    }

    /// Whether `using …` starts a `for` head here.
    ///
    /// The head is `ForDeclaration : using ForBinding`, and it may be either of the two
    /// shapes a `for` head has — `for (using x = y;;)` and `for (using x of y)`. So the test
    /// is the same one `let` uses: a binding starts right after the keyword.
    ///
    /// Asking instead whether the token *after the binding* is `of`/`in` was exactly the
    /// case the spec's lookahead restriction forbids, and it made every classic head a
    /// `SyntaxError` (`using/syntax/using-for-statement`).
    fn using_starts_for_head(&self) -> PResult<bool> {
        Ok(self.using_head_tail(0)?.is_some())
    }

    /// Whether `await using …` starts a `for` head here.
    fn await_using_starts_for_head(&self) -> PResult<bool> {
        Ok(self.using_head_tail(1)?.is_some())
    }

    fn parse_statement(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        if self.at_punct(Punct::Semicolon) {
            self.bump()?;
            return Ok(Stmt::new(StmtKind::Empty, self.span_from(start)));
        }
        if self.at_punct(Punct::LBrace) {
            let body = self.parse_block()?;
            return Ok(Stmt::new(StmtKind::Block(body), self.span_from(start)));
        }
        if self.at_keyword(Keyword::If) {
            return self.parse_if();
        }
        if self.at_keyword(Keyword::Do) {
            return self.parse_do_while();
        }
        if self.at_keyword(Keyword::While) {
            return self.parse_while();
        }
        if self.at_keyword(Keyword::For) {
            return self.parse_for();
        }
        if self.at_keyword(Keyword::Switch) {
            return self.parse_switch();
        }
        if self.at_keyword(Keyword::Try) {
            return self.parse_try();
        }
        if self.at_keyword(Keyword::Return) {
            return self.parse_return();
        }
        if self.at_keyword(Keyword::Throw) {
            return self.parse_throw();
        }
        if self.at_keyword(Keyword::Break) {
            return self.parse_break_continue(true);
        }
        if self.at_keyword(Keyword::Continue) {
            return self.parse_break_continue(false);
        }
        // `VariableStatement` is a `Statement`, not a `Declaration`: `if (x) var y = 1;`
        // and `with ({}) var y = 1;` are both legal. Only `let`, `const`, `function` and
        // `class` are restricted to a statement *list*. Recognising `var` only in
        // `parse_statement_list_item` made every single-statement position reject it.
        if self.at_keyword(Keyword::Var) {
            let decl = self.parse_var_decl(VarDeclKind::Var, false, true)?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::VarDecl(decl), self.span_from(start)));
        }
        if self.at_keyword(Keyword::With) {
            return self.parse_with();
        }
        if self.at_keyword(Keyword::Debugger) {
            self.bump()?;
            self.semicolon()?;
            return Ok(Stmt::new(StmtKind::Debugger, self.span_from(start)));
        }
        // `async function f(){}` is a declaration too, and Annex B never extended the
        // single-statement positions to cover it — only the plain form, and only in sloppy
        // mode. Left unhandled here it split into two statements (`async;` by ASI, then the
        // declaration in the enclosing list), so `with ({}) async function f(){}` was
        // accepted (`statements/with/decl-async-fun`).
        if self.at_ident("async") {
            let peek = self.peek()?;
            if matches!(peek.kind, TokenKind::Keyword(Keyword::Function)) && !peek.newline_before {
                return Err(self
                    .error("invalid 'async function' declaration in a single statement context"));
            }
        }
        if self.at_keyword(Keyword::Function) {
            // Annex B: function declarations in statement position are legal in
            // sloppy mode (`if (x) function f() {}`).
            if self.strict {
                return Err(
                    self.error("invalid 'function' declaration in a single statement context")
                );
            }
            // Only the *plain* form is extended. `B.3.2` rewrites `IfStatement` to accept a
            // `FunctionDeclaration`, and a `GeneratorDeclaration` is a different production
            // — so `if (1) function* g(){}` stays a `SyntaxError`, as does the same thing
            // behind a label (`LabelledItem : FunctionDeclaration` has no generator form
            // either). `async function` is rejected just above for the same reason.
            if matches!(self.peek()?.kind, TokenKind::Punct(Punct::Star)) {
                return Err(
                    self.error("invalid generator declaration in a single statement context")
                );
            }
            let func = self.parse_function(FunctionForm::Declaration, false, None)?;
            if let Some(name) = &func.name {
                self.declare_function(&name.name)?;
            }
            return Ok(Stmt::new(
                StmtKind::FuncDecl(node(func)?),
                self.span_from(start),
            ));
        }
        if self.at_keyword(Keyword::Class) {
            return Err(self.error("invalid 'class' declaration in a single statement context"));
        }
        if self.at_keyword(Keyword::Import) {
            // `import(...)` and `import.meta` are *expressions*, so they are an ordinary
            // expression statement here. Only a declaration is restricted to the top
            // level of a module.
            let peek = self.peek()?;
            let expression = matches!(
                peek.kind,
                TokenKind::Punct(Punct::LParen) | TokenKind::Punct(Punct::Dot)
            );
            if !expression {
                return Err(self.error("'import' can only appear at the top level of a module"));
            }
        }
        if self.at_keyword(Keyword::Export) {
            return Err(self.error("'export' can only appear at the top level of a module"));
        }
        // Labelled statement.
        if let TokenKind::Ident(name) = &self.current.kind {
            // `await` is not a `LabelIdentifier` in module code, and where it is an
            // operator it is not an identifier at all — `await: 1` in a suspensible body
            // is an `await` expression whose operand is missing, not a label.
            if name == "await" && self.await_is_reserved() {
                if !self.ctx.in_async {
                    // Reserved because this is module code, but not an operator: the
                    // reference has a message for exactly this case.
                    let peek = self.peek()?;
                    if matches!(peek.kind, TokenKind::Punct(Punct::Colon)) {
                        return Err(self.error("unexpected 'await' keyword"));
                    }
                }
                // Where `await` *is* an operator it is not an identifier at all, so
                // `await: 1` is an `await` expression with a missing operand. Falling
                // through leaves that to the expression parser, which says so.
            } else {
                let peek = self.peek()?;
                if matches!(peek.kind, TokenKind::Punct(Punct::Colon)) {
                    return self.parse_labeled();
                }
            }
        }
        // `ExpressionStatement` carries `[lookahead ∉ { let [ }]`: a statement may not
        // *begin* with `let`, so `let\n[0] = 0` is a `SyntaxError` and not a member
        // expression on an identifier called `let`. The newline changes nothing — the
        // restriction is on the first two tokens.
        if self.at_ident("let") {
            let peek = self.peek()?;
            if matches!(peek.kind, TokenKind::Punct(Punct::LBracket)) {
                return Err(self.error("unexpected 'let [' in a statement"));
            }
        }
        self.parse_expression_statement()
    }

    fn parse_block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_punct(Punct::LBrace)?;
        self.push_scope(Scope::block())?;
        // A block *inside* a `case` clause is a block, so `using` is legal there: the
        // early error is about a `using` sitting directly in the clause's statement list.
        let saved_in_case = self.in_case_clause;
        self.in_case_clause = false;
        let result = self.parse_block_body();
        self.in_case_clause = saved_in_case;
        self.pop_scope();
        let body = result?;
        self.bump()?; // }
        Ok(body)
    }

    /// `{ … }` of a `catch` clause: parsed in the scope holding its parameter.
    fn parse_catch_body(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_punct(Punct::LBrace)?;
        let body = self.parse_block_body()?;
        self.bump()?; // }
        Ok(body)
    }

    fn parse_block_body(&mut self) -> PResult<Vec<Stmt>> {
        let mut body = Vec::new();
        while !self.at_punct(Punct::RBrace) {
            if self.current.is_eof() {
                return Err(self.unexpected());
            }
            let stmt = self.parse_statement_list_item()?;
            Self::push_statement(&mut body, stmt)?;
        }
        Ok(body)
    }

    fn parse_expression_statement(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        let expr = self.parse_expression(true)?;
        self.semicolon()?;
        Ok(Stmt::new(
            StmtKind::Expr(node(expr)?),
            self.span_from(start),
        ))
    }

    fn parse_if(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // if
        self.expect_punct(Punct::LParen)?;
        let test = self.parse_expression(true)?;
        self.expect_punct(Punct::RParen)?;
        // §14.6.1: `if (E) Statement` is a Syntax Error if `IsLabelledFunction(Statement)`.
        // A *bare* function declaration is the Annex B.3.3 exception this grammar keeps
        // (`if (x) function f(){}` is legal sloppy code), but one behind a label is not:
        // B.3.3 only replaces the `FunctionDeclaration` production, and `label: function
        // f(){}` reaches the `if` as a `LabelledStatement` whose body is one.
        //
        // `parse_single_statement` enforces the general rule; the `if` position needs the
        // narrower one, so the label is checked separately here.
        let cons = self.parse_if_clause()?;
        let alt = if self.eat_keyword(Keyword::Else)? {
            Some(node(self.parse_if_clause()?)?)
        } else {
            None
        };
        Ok(Stmt::new(
            StmtKind::If {
                test: node(test)?,
                cons: node(cons)?,
                alt,
            },
            self.span_from(start),
        ))
    }

    /// One clause of an `if`: any statement, except a labelled function declaration.
    fn parse_if_clause(&mut self) -> PResult<Stmt> {
        let stmt = self.parse_statement()?;
        let mut innermost = &stmt;
        while let StmtKind::Labeled { body, .. } = &innermost.kind {
            innermost = body;
        }
        // `innermost != &stmt` means at least one label was unwrapped.
        if !std::ptr::eq(innermost, &stmt) && matches!(innermost.kind, StmtKind::FuncDecl(_)) {
            return Err(self.error_at(
                "function declarations can't appear in single-statement context",
                stmt.span,
            ));
        }
        // Annex B.3.3 gives a bare function declaration in an `if` clause the
        // semantics of a one-statement block, without actually requiring braces.
        // Materialising that block here lets hoisting and statement compilation use
        // the ordinary block-function path: a lexical binding inside the clause and,
        // in sloppy mode, the copy-out `var` in the enclosing variable environment.
        // The synthetic block has the declaration's own span, so its scope key and
        // source positions stay the declaration's.
        let span = stmt.span;
        if matches!(stmt.kind, StmtKind::FuncDecl(_)) {
            let block = crate::error::try_vec1(stmt)?;
            return Ok(Stmt::new(StmtKind::Block(block), span));
        }
        Ok(stmt)
    }

    fn parse_do_while(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // do
        self.loop_depth += 1;
        let body = self.parse_single_statement();
        self.loop_depth -= 1;
        let body = body?;
        if !self.eat_keyword(Keyword::While)? {
            return Err(self.unexpected());
        }
        self.expect_punct(Punct::LParen)?;
        let test = self.parse_expression(true)?;
        self.expect_punct(Punct::RParen)?;
        // `do … while (x)` allows a missing semicolon even without a newline.
        let _ = self.eat_punct(Punct::Semicolon)?;
        Ok(Stmt::new(
            StmtKind::DoWhile {
                body: node(body)?,
                test: node(test)?,
            },
            self.span_from(start),
        ))
    }

    fn parse_while(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // while
        self.expect_punct(Punct::LParen)?;
        let test = self.parse_expression(true)?;
        self.expect_punct(Punct::RParen)?;
        self.loop_depth += 1;
        let body = self.parse_single_statement();
        self.loop_depth -= 1;
        Ok(Stmt::new(
            StmtKind::While {
                test: node(test)?,
                body: node(body?)?,
            },
            self.span_from(start),
        ))
    }

    /// The right-hand side of a `for`-`in`/`for`-`of` head.
    ///
    /// The two differ, and the difference is observable: the grammar says
    /// `for ( x in Expression )` but `for ( x of AssignmentExpression )`. So
    /// `for (x in {a:1}, {})` is legal (a sequence) while `for (x of [], [])` is a
    /// `SyntaxError` at the `)` (`for-of/head-expr-no-expr`, `for-in/head-expr-expr`).
    fn parse_for_in_of_right(&mut self, is_of: bool) -> PResult<Expr> {
        if is_of {
            self.parse_assignment(true)
        } else {
            self.parse_expression(true)
        }
    }

    fn parse_for(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // for
        self.push_scope(Scope::block())?;
        let result = self.parse_for_inner(start);
        self.pop_scope();
        result
    }

    fn parse_for_inner(&mut self, start: Position) -> PResult<Stmt> {
        let mut is_await = false;
        if self.at_ident("await") && self.ctx.in_async {
            let peek = self.peek()?;
            if matches!(peek.kind, TokenKind::Punct(Punct::LParen)) && !peek.newline_before {
                is_await = true;
                self.bump()?;
            }
        }
        self.expect_punct(Punct::LParen)?;

        // `for (;;)`
        if self.at_punct(Punct::Semicolon) {
            if is_await {
                return Err(self.error("expected 'of' or 'in' in for await"));
            }
            self.bump()?;
            return self.parse_for_classic(start, None);
        }

        // Declaration head.
        let decl_kind = if self.at_keyword(Keyword::Var) {
            Some(VarDeclKind::Var)
        } else if self.at_keyword(Keyword::Const) {
            Some(VarDeclKind::Const)
        } else if self.at_ident("let") && self.let_starts_declaration()? {
            Some(VarDeclKind::Let)
        } else if self.at_ident("using") && self.using_starts_for_head()? {
            Some(VarDeclKind::Using)
        } else if self.at_ident("await")
            && self.ctx.in_async
            && self.await_using_starts_for_head()?
        {
            self.bump()?; // await, leaving `using` as the keyword
            Some(VarDeclKind::AwaitUsing)
        } else {
            None
        };
        if let Some(kind) = decl_kind {
            let decl_start = self.current.span.start;
            let decl = self.parse_var_decl(kind, true, false)?;
            if self.at_for_head_keyword() {
                let is_of = self.at_contextual("of");
                if !is_of && decl.declarators.len() != 1 {
                    return Err(self.error_at(
                        "only one binding allowed in a for-in loop",
                        self.span_from(decl_start),
                    ));
                }
                if is_of && decl.declarators.len() != 1 {
                    return Err(self.error_at(
                        "only one binding allowed in a for-of loop",
                        self.span_from(decl_start),
                    ));
                }
                if let Some(declarator) = decl.declarators.first()
                    && declarator.init.is_some()
                {
                    // `for (var x = 1 in y)` is legacy in sloppy mode only.
                    if is_of || kind.is_lexical() || self.strict {
                        return Err(self.error_at(
                                if is_of {
                                    // The reference formats `%s` with the loop kind.
                                    "a declaration in the head of a for-of loop can't have an initializer"
                                } else {
                                    "a declaration in the head of a for-in loop can't have an initializer"
                                },
                                declarator.span,
                            ));
                    }
                    // The legacy production allows only a plain binding after `var`;
                    // a destructuring pattern with an initializer is not covered.
                    if !matches!(declarator.target.unparen_kind(), PatternKind::Ident(_)) {
                        return Err(self.error_at(
                            "a declaration in the head of a for-in loop can't have an initializer",
                            declarator.span,
                        ));
                    }
                }
                if is_await && !is_of {
                    return Err(self.error("for await is only valid with 'of'"));
                }
                // `for (using x in y)` has no disposal point — the loop is the resource's
                // scope and it never ends — so the spec forbids `using` in a for-in
                // outright. The reference says so by name.
                if kind.is_using() && !is_of {
                    return Err(self.error_at(
                        "using declaration not allowed in for-in",
                        self.span_from(decl_start),
                    ));
                }
                self.bump()?; // in / of
                let right = self.parse_for_in_of_right(is_of)?;
                self.expect_punct(Punct::RParen)?;
                self.loop_depth += 1;
                let body = self.parse_single_statement();
                self.loop_depth -= 1;
                let head = node(ForHead::VarDecl(decl))?;
                let span = self.span_from(start);
                return Ok(Stmt::new(
                    if is_of {
                        StmtKind::ForOf {
                            is_await,
                            left: head,
                            right: node(right)?,
                            body: node(body?)?,
                        }
                    } else {
                        StmtKind::ForIn {
                            left: head,
                            right: node(right)?,
                            body: node(body?)?,
                        }
                    },
                    span,
                ));
            }
            if is_await {
                return Err(self.error("expected 'of' or 'in' in for await"));
            }
            // A classic `for` head may not omit an initializer that its declaration kind
            // requires; `for (const x;;)` and `for (let [x];;)` were accepted because the
            // declarators were parsed with `require_init` off to allow `for (x of y)`.
            for declarator in &decl.declarators {
                if declarator.init.is_some() {
                    continue;
                }
                if kind == VarDeclKind::Const {
                    return Err(
                        self.error_at("missing initializer for const variable", declarator.span)
                    );
                }
                if kind.is_using() {
                    return Err(
                        self.error_at("missing initializer in using declaration", declarator.span)
                    );
                }
                if !matches!(declarator.target.unparen_kind(), PatternKind::Ident(_)) {
                    return Err(self.error_at(
                        "missing initializer in destructuring declaration",
                        declarator.span,
                    ));
                }
            }
            self.expect_punct(Punct::Semicolon)?;
            return self.parse_for_classic(start, Some(node(ForInit::VarDecl(decl))?));
        }

        // Expression head.
        let expr_start = self.current.span.start;
        let expr = self.parse_expression(false)?;
        if self.at_for_head_keyword() {
            let is_of = self.at_contextual("of");
            if is_await && !is_of {
                return Err(self.error("for await is only valid with 'of'"));
            }
            // §14.7.5: the head's AssignmentExpression production carries a
            // `[lookahead ∉ { let, async of }]` restriction, so a *bare* `async` before
            // `of` is a syntax error — `for (async of [1]) ;` must not parse at all.
            // `for await (async of …)` is a different production, whose restriction covers
            // only `let` (`head-lhs-async` in `for-await-of` uses that licence).
            // The restriction is on the token's text, so `for (\u0061sync of [7])` stays
            // legal (`head-lhs-async-escaped`); a token written with an escape is longer
            // than the five characters the literal spelling takes. Parentheses lift the
            // restriction too, which is why only the bare identifier form is rejected.
            if is_of
                && !is_await
                && matches!(&expr.kind, ExprKind::Ident(ident) if ident.name == "async")
                && expr.span.end.offset - expr.span.start.offset == 5
            {
                return Err(
                    self.error_at("'for of' expression cannot start with 'async'", expr.span)
                );
            }
            let target = self.expr_to_pattern(expr, TargetKind::Assignment)?;
            self.bump()?; // in / of
            let right = self.parse_for_in_of_right(is_of)?;
            self.expect_punct(Punct::RParen)?;
            self.loop_depth += 1;
            let body = self.parse_single_statement();
            self.loop_depth -= 1;
            let head = node(ForHead::Assign(node(target)?))?;
            let span = self.span_from(start);
            return Ok(Stmt::new(
                if is_of {
                    StmtKind::ForOf {
                        is_await,
                        left: head,
                        right: node(right)?,
                        body: node(body?)?,
                    }
                } else {
                    StmtKind::ForIn {
                        left: head,
                        right: node(right)?,
                        body: node(body?)?,
                    }
                },
                span,
            ));
        }
        let _ = expr_start;
        if is_await {
            return Err(self.error("expected 'of' or 'in' in for await"));
        }
        self.expect_punct(Punct::Semicolon)?;
        self.parse_for_classic(start, Some(node(ForInit::Expr(node(expr)?))?))
    }

    /// Whether the `for` head continues with `in` (a keyword) or `of` (a
    /// contextual keyword).
    fn at_for_head_keyword(&self) -> bool {
        self.at_keyword(Keyword::In) || self.at_contextual("of")
    }

    fn parse_for_classic(&mut self, start: Position, init: Option<Node<ForInit>>) -> PResult<Stmt> {
        let test = if self.at_punct(Punct::Semicolon) {
            None
        } else {
            Some(node(self.parse_expression(true)?)?)
        };
        self.expect_punct(Punct::Semicolon)?;
        let update = if self.at_punct(Punct::RParen) {
            None
        } else {
            Some(node(self.parse_expression(true)?)?)
        };
        self.expect_punct(Punct::RParen)?;
        self.loop_depth += 1;
        let body = self.parse_single_statement();
        self.loop_depth -= 1;
        Ok(Stmt::new(
            StmtKind::For {
                init,
                test,
                update,
                body: node(body?)?,
            },
            self.span_from(start),
        ))
    }

    fn parse_switch(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // switch
        self.expect_punct(Punct::LParen)?;
        let discriminant = self.parse_expression(true)?;
        self.expect_punct(Punct::RParen)?;
        self.expect_punct(Punct::LBrace)?;
        self.switch_depth += 1;
        self.push_scope(Scope::block())?;
        let mut cases = Vec::new();
        let mut seen_default = false;
        while !self.at_punct(Punct::RBrace) {
            if self.current.is_eof() {
                self.switch_depth -= 1;
                return Err(self.unexpected());
            }
            let case_start = self.current.span.start;
            let test = if self.eat_keyword(Keyword::Case)? {
                Some(node(self.parse_expression(true)?)?)
            } else if self.eat_keyword(Keyword::Default)? {
                if seen_default {
                    self.switch_depth -= 1;
                    return Err(self.error("duplicate 'default' clause in switch statement"));
                }
                seen_default = true;
                None
            } else {
                self.switch_depth -= 1;
                return Err(self.unexpected());
            };
            self.expect_punct(Punct::Colon)?;
            let mut body = Vec::new();
            let saved_in_case = self.in_case_clause;
            self.in_case_clause = true;
            while !self.at_punct(Punct::RBrace)
                && !self.at_keyword(Keyword::Case)
                && !self.at_keyword(Keyword::Default)
            {
                if self.current.is_eof() {
                    self.in_case_clause = saved_in_case;
                    self.switch_depth -= 1;
                    return Err(self.unexpected());
                }
                match self.parse_statement_list_item() {
                    Ok(stmt) => Self::push_statement(&mut body, stmt)?,
                    Err(error) => {
                        self.in_case_clause = saved_in_case;
                        self.switch_depth -= 1;
                        return Err(error);
                    }
                }
            }
            self.in_case_clause = saved_in_case;
            crate::error::try_push(
                &mut cases,
                SwitchCase {
                    test,
                    body,
                    span: self.span_from(case_start),
                },
            )?;
        }
        self.switch_depth -= 1;
        self.bump()?; // }
        // The switch body's block scope has to be popped here. Leaving it pushed leaked one
        // scope per `switch` for the rest of the file, so everything after a switch was
        // declared into a *stale* scope: `function f(value){ switch(value){} } let value=9`
        // was rejected as "identifier 'value' has already been declared", and the `value`
        // it clashed with was the function's own parameter. That made the parser refuse
        // valid programs — and it never showed up on its own, only when a top-level `let`
        // happened to reuse a name used inside an earlier switch.
        self.pop_scope();
        Ok(Stmt::new(
            StmtKind::Switch {
                discriminant: node(discriminant)?,
                cases,
            },
            self.span_from(start),
        ))
    }

    fn parse_try(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // try
        let block = self.parse_block()?;
        let mut handler = None;
        let mut finalizer = None;
        if self.at_keyword(Keyword::Catch) {
            let catch_start = self.current.span.start;
            self.bump()?;
            // The catch parameter and the body share one scope, so `catch (e) {
            // let e; }` is an early error. A *simple* parameter is exempt from
            // the `var` check (`catch (e) { var e; }` is legal), a destructured
            // one is not (`catch ({e}) { var e; }` is rejected) — this matches
            // the reference engine.
            let param = if self.eat_punct(Punct::LParen)? {
                let pattern = self.parse_binding_target()?;
                self.expect_punct(Punct::RParen)?;
                Some(pattern)
            } else {
                None
            };
            self.push_scope(Scope::block())?;
            let body = match &param {
                // A simple parameter shares the body's scope: `catch (e) { let e;
                // }` is an error, `catch (e) { var e; }` is not.
                Some(Pattern {
                    kind: PatternKind::Ident(id),
                    ..
                }) => {
                    if let Some(scope) = self.scopes.last_mut() {
                        crate::error::try_push(
                            &mut scope.catch_names,
                            crate::error::try_string(&id.name)?,
                        )?;
                    }
                    self.parse_catch_body()
                }
                // A destructuring parameter is declared lexically in the clause's
                // own scope, with the body nested inside it: `catch ({e}) { var
                // e; }` is an error (the `var` hoists past the binding) while
                // `catch ({e}) { let e; }` is not.
                Some(pattern) => {
                    self.declare_pattern(pattern, false)?;
                    self.parse_block()
                }
                None => self.parse_catch_body(),
            };
            self.pop_scope();
            let body = body?;
            handler = Some(node(CatchClause {
                param,
                body,
                span: self.span_from(catch_start),
            })?);
        }
        if self.eat_keyword(Keyword::Finally)? {
            finalizer = Some(self.parse_block()?);
        }
        if handler.is_none() && finalizer.is_none() {
            return Err(self.error("expecting catch or finally"));
        }
        Ok(Stmt::new(
            StmtKind::Try {
                block,
                handler,
                finalizer,
            },
            self.span_from(start),
        ))
    }

    fn parse_return(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        let span = self.current.span;
        if !self.ctx.in_function {
            return Err(self.error_at("return not in a function", span));
        }
        if self.ctx.in_static_block {
            // A static block is written as a block, not a function: `return` has nowhere
            // to go. The reference checks this before it consumes the keyword, so the
            // error sits on `return` itself.
            return Err(self.error_at("return in a static initializer block", span));
        }
        self.bump()?;
        let argument = if self.at_punct(Punct::Semicolon)
            || self.at_punct(Punct::RBrace)
            || self.current.is_eof()
            || self.current.newline_before
        {
            None
        } else {
            Some(node(self.parse_expression(true)?)?)
        };
        self.semicolon()?;
        Ok(Stmt::new(StmtKind::Return(argument), self.span_from(start)))
    }

    fn parse_throw(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // throw
        if self.current.newline_before {
            return Err(self.error("line terminator not allowed after 'throw'"));
        }
        let argument = self.parse_expression(true)?;
        self.semicolon()?;
        Ok(Stmt::new(
            StmtKind::Throw(node(argument)?),
            self.span_from(start),
        ))
    }

    fn parse_break_continue(&mut self, is_break: bool) -> PResult<Stmt> {
        let start = self.current.span.start;
        let keyword_span = self.current.span;
        self.bump()?;
        let label = if matches!(self.current.kind, TokenKind::Ident(_))
            && !self.current.newline_before
        {
            let ident = self.expect_ident()?;
            let found = self.labels.iter().rev().find(|l| l.name == ident.name);
            match found {
                None => {
                    return Err(
                        self.error_at(tfmt!("label '{}' not found", ident.name), ident.span)
                    );
                }
                Some(label) => {
                    if !is_break && label.kind != LabelKind::Iteration {
                        return Err(self.error_at(
                            tfmt!("continue must be inside loop (label '{}')", ident.name),
                            ident.span,
                        ));
                    }
                }
            }
            Some(ident)
        } else {
            if !is_break && self.loop_depth == 0 {
                return Err(self.error_at("continue must be inside loop", keyword_span));
            }
            if is_break && self.loop_depth == 0 && self.switch_depth == 0 && self.labels.is_empty()
            {
                return Err(self.error_at("break must be inside loop or switch", keyword_span));
            }
            None
        };
        self.semicolon()?;
        Ok(Stmt::new(
            if is_break {
                StmtKind::Break(label)
            } else {
                StmtKind::Continue(label)
            },
            self.span_from(start),
        ))
    }

    /// A statement in a position that holds exactly one, where the grammar allows no
    /// declaration.
    ///
    /// `if (x) function f(){}` is the Annex B exception (`IfStatement` was extended to
    /// accept one) and is handled at the `if`. Everywhere else — the bodies of `with`,
    /// `while`, `do`, `for` — a function declaration is a `SyntaxError`, and so is one
    /// behind any number of labels: `with({}) label: function f(){}` is the same mistake
    /// spelled longer.
    fn parse_single_statement(&mut self) -> PResult<Stmt> {
        let stmt = self.parse_statement()?;
        // A labelled function declaration is a `LabelledFunctionStatement`, which the
        // statement *list* accepts in sloppy mode; here it is still a declaration in a
        // single-statement position.
        let mut innermost = &stmt;
        while let StmtKind::Labeled { body, .. } = &innermost.kind {
            innermost = body;
        }
        if matches!(innermost.kind, StmtKind::FuncDecl(_)) {
            return Err(self.error_at(
                "function declarations can't appear in single-statement context",
                stmt.span,
            ));
        }
        Ok(stmt)
    }

    fn parse_with(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        let span = self.current.span;
        if self.strict {
            return Err(self.error_at("invalid keyword: with", span));
        }
        self.bump()?; // with
        self.expect_punct(Punct::LParen)?;
        let object = self.parse_expression(true)?;
        self.expect_punct(Punct::RParen)?;
        let body = self.parse_single_statement()?;
        Ok(Stmt::new(
            StmtKind::With {
                object: node(object)?,
                body: node(body)?,
            },
            self.span_from(start),
        ))
    }

    fn parse_labeled(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        let label = self.expect_ident()?;
        self.expect_punct(Punct::Colon)?;
        if self.labels.iter().any(|l| l.name == label.name) {
            return Err(self.error_at(tfmt!("label '{}' already declared", label.name), label.span));
        }
        let kind = if self.at_keyword(Keyword::For)
            || self.at_keyword(Keyword::While)
            || self.at_keyword(Keyword::Do)
        {
            LabelKind::Iteration
        } else {
            LabelKind::Other
        };
        crate::error::try_push(
            &mut self.labels,
            Label {
                name: crate::error::try_string(&label.name)?,
                kind,
            },
        )?;
        let body = self.parse_statement();
        self.labels.pop();
        Ok(Stmt::new(
            StmtKind::Labeled {
                label,
                body: node(body?)?,
            },
            self.span_from(start),
        ))
    }

    // -- declarations ------------------------------------------------------

    fn parse_var_decl(
        &mut self,
        kind: VarDeclKind,
        in_for_head: bool,
        require_init: bool,
    ) -> PResult<VarDecl> {
        let start = self.current.span.start;
        self.bump()?; // var / let / const / using
        self.parse_var_declarators(kind, in_for_head, require_init, start)
    }

    /// A declaration whose leading keyword has already been consumed by the caller.
    ///
    /// `await using x = …` is written with two words, so the `await` is read first and only
    /// the `using` is left here.
    fn parse_var_decl_with_keyword(
        &mut self,
        kind: VarDeclKind,
        keyword: &str,
    ) -> PResult<VarDecl> {
        let start = self.current.span.start;
        if !self.at_ident(keyword) {
            return Err(self.error(tfmt!("expected '{keyword}'")));
        }
        self.bump()?;
        self.parse_var_declarators(kind, false, true, start)
    }

    fn parse_var_declarators(
        &mut self,
        kind: VarDeclKind,
        in_for_head: bool,
        require_init: bool,
        start: Position,
    ) -> PResult<VarDecl> {
        let mut declarators = Vec::new();
        loop {
            let declarator_start = self.current.span.start;
            let target = self.parse_binding_target()?;
            // Declared here, before the initialiser: the reference calls `js_define_var`
            // from `js_parse_var`'s `set_val`, which is reached with the name just
            // consumed, so a redeclaration points at the `=` (or whatever follows)
            // rather than at the end of the statement.
            self.declare_pattern(&target, !kind.is_lexical())?;
            // `using` disposes a value, so it binds a name and nothing else: a pattern has
            // no single resource to dispose.
            if kind.is_using() && !matches!(target.unparen_kind(), PatternKind::Ident(_)) {
                return Err(self.error_at(
                    "binding patterns are not allowed in using declarations",
                    target.span,
                ));
            }
            let init = if self.eat_punct(Punct::Eq)? {
                // `for (var x = a in b;;)` must not parse `a in b` as the
                // initialiser: the head uses AssignmentExpression[~In].
                Some(node(self.parse_assignment(!in_for_head)?)?)
            } else {
                None
            };
            if init.is_none() && require_init {
                if kind == VarDeclKind::Const {
                    return Err(self.error("missing initializer for const variable"));
                }
                if kind.is_using() {
                    return Err(self.error("missing initializer in using declaration"));
                }
                if !matches!(target.unparen_kind(), PatternKind::Ident(_)) && !in_for_head {
                    return Err(self.error_at(
                        "missing initializer in destructuring declaration",
                        target.span,
                    ));
                }
            }
            if kind.is_lexical() {
                let mut names = Vec::new();
                target.try_bound_names(&mut names)?;
                if let Some(name) = names.iter().find(|n| n.name == "let") {
                    return Err(self.error_at("'let' is not a valid lexical identifier", name.span));
                }
            }
            crate::error::try_push(
                &mut declarators,
                Declarator {
                    target,
                    init,
                    span: self.span_from(declarator_start),
                },
            )?;
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        Ok(VarDecl {
            kind,
            declarators,
            span: self.span_from(start),
        })
    }

    /// A binding element: `target` or `target = default`. Used for parameters and
    /// for elements of array/object patterns.
    fn parse_binding_element(&mut self) -> PResult<Pattern> {
        let pattern = self.parse_binding_target()?;
        if self.eat_punct(Punct::Eq)? {
            let start = pattern.span.start;
            let default = self.parse_assignment(self.allow_in)?;
            return Ok(Pattern::new(
                PatternKind::Assign {
                    target: node(pattern)?,
                    default: node(default)?,
                },
                self.span_from(start),
            ));
        }
        Ok(pattern)
    }

    /// A binding target: `Ident`, `[ … ]` or `{ … }`, with no default value.
    /// Used for declarators, `catch` parameters, rest elements and `for` heads.
    fn parse_binding_target(&mut self) -> PResult<Pattern> {
        self.enter()?;
        let result = self.parse_binding_target_unguarded();
        self.leave();
        result
    }

    fn parse_binding_target_unguarded(&mut self) -> PResult<Pattern> {
        let start = self.current.span.start;
        if self.at_punct(Punct::LBracket) {
            return self.parse_array_pattern(start);
        }
        if self.at_punct(Punct::LBrace) {
            return self.parse_object_pattern(start);
        }
        let ident = self.expect_binding_ident()?;
        Ok(Pattern::new(
            PatternKind::Ident(ident),
            self.span_from(start),
        ))
    }

    fn parse_array_pattern(&mut self, start: Position) -> PResult<Pattern> {
        self.expect_punct(Punct::LBracket)?;
        let mut elements = Vec::new();
        let mut rest = None;
        loop {
            if self.at_punct(Punct::RBracket) {
                break;
            }
            if self.at_punct(Punct::Comma) {
                self.bump()?;
                crate::error::try_push(&mut elements, None)?;
                continue;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let target = self.parse_binding_target()?;
                if self.at_punct(Punct::Comma) {
                    return Err(self.error("rest element must be the last one"));
                }
                rest = Some(node(RestElement::Pattern(target))?);
                break;
            }
            let element_start = self.current.span.start;
            let element = self.parse_binding_element()?;
            let span = self.span_from(element_start);
            crate::error::try_push(&mut elements, Some(PatternElement::Pattern(element)))?;
            let _ = span;
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        self.expect_punct(Punct::RBracket)?;
        Ok(Pattern::new(
            PatternKind::Array { elements, rest },
            self.span_from(start),
        ))
    }

    fn parse_object_pattern(&mut self, start: Position) -> PResult<Pattern> {
        self.expect_punct(Punct::LBrace)?;
        let mut properties = Vec::new();
        let mut rest = None;
        loop {
            if self.at_punct(Punct::RBrace) {
                break;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let target = self.parse_binding_target()?;
                rest = Some(node(RestElement::Pattern(target))?);
                if self.at_punct(Punct::Comma) {
                    return Err(self.error("rest element must be the last one"));
                }
                break;
            }
            let property_start = self.current.span.start;
            let key_token = self.current.kind.try_clone()?;
            let key = self.parse_property_key()?;
            if self.eat_punct(Punct::Colon)? {
                let value = self.parse_binding_element()?;
                crate::error::try_push(
                    &mut properties,
                    Some(PatternElement::Property {
                        key,
                        value,
                        shorthand: false,
                        span: self.span_from(property_start),
                    }),
                )?;
            } else {
                // Only an identifier can be shorthand: `{ "a" }` and `{ 1 }` are not
                // property definitions, and a string key here would otherwise invent an
                // identifier named `a` that never appeared in the source.
                if !matches!(key_token, TokenKind::Ident(_)) {
                    return Err(self.error_at(
                        "expecting ':' after a property name",
                        self.span_from(property_start),
                    ));
                }
                let PropName::Literal(PropKey::Str(name)) = &key else {
                    return Err(
                        self.error("expecting ':' after a computed or numeric property key")
                    );
                };
                let span = self.span_from(property_start);
                let ident = Ident {
                    name: crate::error::try_lossy(name)?,
                    span,
                };
                self.check_binding_name(&ident.name, ident.span)?;
                let mut value = Pattern::new(PatternKind::Ident(ident), span);
                if self.eat_punct(Punct::Eq)? {
                    let default = self.parse_assignment(self.allow_in)?;
                    value = Pattern::new(
                        PatternKind::Assign {
                            target: node(value)?,
                            default: node(default)?,
                        },
                        span,
                    );
                }
                crate::error::try_push(
                    &mut properties,
                    Some(PatternElement::Property {
                        key,
                        value,
                        shorthand: true,
                        span,
                    }),
                )?;
            }
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        self.expect_punct(Punct::RBrace)?;
        Ok(Pattern::new(
            PatternKind::Object { properties, rest },
            self.span_from(start),
        ))
    }

    /// A property key: identifier, string, number, computed or `#private`.
    fn parse_property_key(&mut self) -> PResult<PropName> {
        match self.current.kind.try_clone()? {
            TokenKind::Ident(name) => {
                self.bump()?;
                Ok(PropName::Literal(PropKey::Str(Wtf8::new(name))))
            }
            TokenKind::Keyword(kw) => {
                // Reserved words are valid property names (`{ if: 1 }`).
                self.bump()?;
                Ok(PropName::Literal(PropKey::Str(Wtf8::new(kw.as_str()))))
            }
            TokenKind::String(value) => {
                self.bump()?;
                Ok(PropName::Literal(PropKey::Str(value)))
            }
            TokenKind::Number(NumberLiteral::Int(v)) => {
                self.bump()?;
                Ok(PropName::Literal(PropKey::Num(v as f64)))
            }
            TokenKind::Number(NumberLiteral::Float(v)) => {
                self.bump()?;
                Ok(PropName::Literal(PropKey::Num(v)))
            }
            // §12.9.7: a `BigIntLiteral` is a valid `PropertyName`, and its name is the
            // **numeric value** in decimal — `{ 0x10n: 1 }` has the key `"16"`. Going
            // through `f64` would round `999999999999999999n`, which is exactly the value
            // `literal-property-name-bigint` picks, so the conversion is done in decimal
            // digits.
            TokenKind::BigInt(big) => {
                self.bump()?;
                Ok(PropName::Literal(PropKey::Str(Wtf8::new(bigint_key_text(
                    &big.digits,
                    big.radix,
                )?))))
            }
            TokenKind::Punct(Punct::LBracket) => {
                self.bump()?;
                let expr = self.parse_assignment(true)?;
                self.expect_punct(Punct::RBracket)?;
                Ok(PropName::Computed(node(expr)?))
            }
            TokenKind::Punct(Punct::Hash) => {
                let ident = self.parse_private_name()?;
                Ok(PropName::Private(ident))
            }
            // `js_parse_property_name` in the reference: an object literal or a class
            // member whose name is not an identifier, string, number or computed key.
            _ => Err(self.error("invalid property name")),
        }
    }

    // -- functions ---------------------------------------------------------

    /// `function`, `function*`, `async function` or `async function*`.
    ///
    /// `start` is where the *whole* form begins, which is not where `parse_function` is
    /// entered for the async ones: the caller has already consumed `async`, and the
    /// reference keeps the position it captured before doing so
    /// (`js_parse_expr`'s `source_ptr`). Passing `None` means "the `function` keyword is
    /// the start", which is right for the synchronous forms.
    fn parse_function(
        &mut self,
        form: FunctionForm,
        is_async: bool,
        start: Option<Position>,
    ) -> PResult<Function> {
        let start = start.unwrap_or(self.current.span.start);
        self.bump()?; // function
        let is_generator = self.eat_punct(Punct::Star)?;
        let saved = self.ctx;
        // A function **expression**'s name is read with `yield`/`await` unreserved: the
        // name belongs to the function being written, not to the body it appears in, which
        // is what makes `function* g() { (function yield() {}) }` and
        // `class C { static { (function * await(await){}) } }` legal
        // (`yield-as-function-expression-binding-identifier`, `static-init-await-binding`).
        //
        // A **declaration** is different: its name is a binding of the enclosing code, and
        // the nesting early error is about exactly that — `async function f() { function
        // await() {} }` and `class C { static { function await() {} } }` are `SyntaxError`s
        // while their parenthesised expression twins are not, and
        // `function* g() { function yield() {} }` is rejected while
        // `function* g() { (function yield() {}) }` is not
        // (`await-BindingIdentifier-nested`, `static-init-await-binding-invalid`).
        // Whether the *enclosing* code treats `await` as reserved decides the name check
        // below: at the top level of a script it is an ordinary identifier, which is why
        // `async function await(){}` is legal there
        // (`expressions/await/await-BindingIdentifier-in-global`).
        let await_reserved_here = self.await_is_reserved();
        let mut name_ctx = saved;
        if form != FunctionForm::Declaration {
            name_ctx.in_generator = false;
            name_ctx.in_async = false;
            name_ctx.in_static_block = false;
        }
        self.ctx = name_ctx;
        let name = if matches!(self.current.kind, TokenKind::Ident(_)) {
            let ident = if form == FunctionForm::Declaration {
                self.expect_binding_ident()?
            } else {
                self.expect_ident()?
            };
            // The reference rejects `yield` as a generator **expression**'s name and
            // accepts it as a declaration's, which is the asymmetry test262 pins down:
            // the declaration form has a case that requires `function* yield(){}` to
            // parse, and the reference refuses the expression form.
            if is_generator && ident.name == "yield" && form == FunctionForm::Expression {
                return Err(self.error_at("invalid use of 'yield' as a function name", ident.span));
            }
            // An **expression** never may: `(async function await(){})` and
            // `(async function* await(){})` are `SyntaxError`s while the declarations are
            // legal at the top level of a script
            // (`expressions/async-generator/early-errors-expression-await-as-function-
            // binding-identifier` against `expressions/await/await-BindingIdentifier-in-
            // global`). A declaration is only refused where the *enclosing* code reserves
            // the word.
            if is_async
                && ident.name == "await"
                && (form == FunctionForm::Expression || await_reserved_here)
            {
                return Err(self.error_at("invalid use of 'await' as a function name", ident.span));
            }
            // §15.2.1: a `BindingIdentifier` may not be `eval` or `arguments` in strict
            // code — the same rule `check_binding_name` applies to a `var`/`let`, with the
            // function-specific wording the reference uses. A *declaration* reaches it
            // through `expect_binding_ident`; an expression name is read with plain
            // `expect_ident`, so the check has to be made here for the two to agree.
            // Sloppy code keeps `(function eval(){})`, which is legal.
            if self.strict && (ident.name == "eval" || ident.name == "arguments") {
                return Err(self.error_at("invalid function name in strict code", ident.span));
            }
            Some(ident)
        } else {
            if form == FunctionForm::Declaration {
                return Err(self.error("function name expected"));
            }
            None
        };
        // A function declaration in a *block* is a lexical binding of that block, and the
        // reference checks it right here: `js_parse_function_decl2` calls
        // `define_var(JS_VAR_DEF_FUNCTION_DECL)` with the name just consumed, so the
        // reported position is the token that follows it — `(` for `function a(`. The
        // body-scope case is a different check and happens after the whole function, which
        // is why it is made at the call site instead.
        //
        // Doing it here also means a block-level conflict is found before the body is
        // parsed, so the body's own errors cannot mask it.
        if form == FunctionForm::Declaration
            && let Some(ident) = &name
        {
            self.declare_block_function(&ident.name, !is_async && !is_generator)?;
        }
        let saved_top = self.top_level;
        self.top_level = false;
        // The parameters and body are the new function's own: `yield` is reserved exactly
        // when this is a generator, `await` exactly when it is async.
        self.ctx = FnCtx {
            in_function: true,
            new_target_allowed: true,
            in_generator: is_generator,
            in_async: is_async,
            in_method: false,
            in_derived_constructor: false,
            in_static_block: false,
            arguments_allowed: true,
        };
        // Strictness is per function: `function f(){ "use strict"; }` must leave the
        // code *after* it sloppy. Without this save the directive leaked outwards, the
        // enclosing script was compiled as strict, and a later `function g(){}` lost its
        // declaration status — `typeof g` then raised instead of answering, because an
        // implicit global is not a declaration.
        let saved_eval = std::mem::replace(&mut self.saw_direct_eval, false);
        let params_result = self.parse_formal_parameters();
        let result = match params_result {
            Ok(params) => self.parse_function_body(params, false),
            Err(err) => Err(err),
        };
        let has_direct_eval = std::mem::replace(&mut self.saw_direct_eval, saved_eval);
        self.ctx = saved;
        self.top_level = saved_top;
        let (params, params_span, body, strict) = result?;
        // §15.2.1, the *other half* of the function-name rule: a name that was legal when
        // it was read becomes illegal if the body turns out to be strict. The check in the
        // `name` block above can only see the enclosing mode — `function eval(){ "use
        // strict" }` is read while the function is still sloppy — so the body's own mode has
        // to be applied afterwards. The reference makes exactly this second check
        // (`js_parse_function_decl2`, after the body); without it the four `name-*-strict-body`
        // cases in `expressions/function` accepted the declaration.
        if strict
            && let Some(ident) = &name
            && (ident.name == "eval"
                || ident.name == "arguments"
                || Keyword::is_strict_reserved(&ident.name))
        {
            let span = ident.span;
            return Err(self.error_at("invalid function name in strict code", span));
        }
        Ok(Function {
            name,
            params,
            body,
            is_async,
            is_generator,
            strict,
            is_arrow: false,
            has_direct_eval,
            span: self.span_from(start),
            params_span,
            source_span: None,
        })
    }

    fn parse_formal_parameters(&mut self) -> PResult<Vec<Pattern>> {
        // Every parameter list, from every entry point (function declaration/expression,
        // method, arrow, dynamic `new Function`): the flag makes `yield`/`await` an early
        // error there, and is restored on the way out so a *nested* function's body — which
        // is also reached from inside a default expression — is unaffected.
        let saved = self.in_formal_parameters;
        self.in_formal_parameters = true;
        let result = self.parse_formal_parameters_inner();
        self.in_formal_parameters = saved;
        result
    }

    fn parse_formal_parameters_inner(&mut self) -> PResult<Vec<Pattern>> {
        self.expect_punct(Punct::LParen)?;
        let mut params = Vec::new();
        loop {
            if self.at_punct(Punct::RParen) {
                break;
            }
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                // The rest parameter's own binding needs the same check: `function f(...)`
                // is a missing parameter, not a malformed one.
                if !self.at_formal_parameter() {
                    return Err(self.error("missing formal parameter"));
                }
                let target = self.parse_binding_target()?;
                if matches!(target.unparen_kind(), PatternKind::Assign { .. }) {
                    return Err(
                        self.error_at("rest element cannot have a default value", target.span)
                    );
                }
                let target_span = target.span;
                crate::error::try_push(
                    &mut params,
                    Pattern::new(PatternKind::Rest(node(target)?), target_span),
                )?;
                // A rest parameter ends the list, so the only thing that may follow is
                // `)`. The reference simply asks for it: `js_parse_expect(s, ')')`.
                if self.at_punct(Punct::Comma) {
                    return Err(self.error("expecting ')'"));
                }
                break;
            }
            if !self.at_formal_parameter() {
                return Err(self.error("missing formal parameter"));
            }
            let param = self.parse_binding_element()?;
            self.check_parameter(&param)?;
            crate::error::try_push(&mut params, param)?;
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        self.expect_punct(Punct::RParen)?;
        Ok(params)
    }

    fn check_parameter(&self, param: &Pattern) -> PResult<()> {
        match &param.kind {
            PatternKind::Ident(ident) => self.check_binding_name(&ident.name, ident.span),
            PatternKind::Assign { target, .. } => self.check_parameter(target),
            _ => Ok(()),
        }
    }

    fn parse_function_body(
        &mut self,
        params: Vec<Pattern>,
        is_method: bool,
    ) -> PResult<(Vec<Pattern>, Span, FunctionBody, bool)> {
        let params_span = self.prev_end;
        // The body is not part of the formal parameter list. A function nested inside
        // another function's default expression starts with the outer flag still set, and
        // without clearing it here its own `await`/`yield` operators were mistaken for uses
        // in the outer parameters.
        let saved_in_formal_parameters = self.in_formal_parameters;
        self.in_formal_parameters = false;
        // Strictness is per function, so the body saves and restores it itself rather
        // than trusting every caller to do so: `function f(){ "use strict" }` must
        // leave the code after it sloppy, and the enclosing scope may well have been
        // strict too. The returned flag is the body's own mode.
        let saved_strict = self.strict;
        if !self.at_punct(Punct::LBrace) {
            return Err(self.unexpected());
        }
        // A function body is one of the places a `using` may live, so a function defined
        // inside a `case` clause starts with a clean slate for that check.
        let saved_in_case = self.in_case_clause;
        self.in_case_clause = false;
        let param_names = simple_parameter_names(&params);
        let simple_params = params
            .iter()
            .all(|p| matches!(p.unparen_kind(), PatternKind::Ident(_)));
        let mut body = Vec::new();
        let mut prologue = true;
        let mut strict_seen = false;
        // Any Annex B octal escape in this body makes a later `"use strict"` directive an
        // early error, however many tokens separate them: `function f() { "\1"; "use
        // strict" }` is a `SyntaxError` (Annex B B.1.2 makes the ban cover the whole
        // function body, not just the token after the directive). The lexer counts them so
        // the question can be asked once the body ends.
        self.lexer.reset_legacy_octal_count();
        self.bump()?; // {
        // Where the final duplicate-parameter check points: the reference runs it with the
        // body's first token as `s->token`, so an empty body reports the `}` and
        // `{ return 1 }` reports the `return`.
        let body_start = self.current.span;
        self.push_scope(Scope::function(param_names?))?;
        while !self.at_punct(Punct::RBrace) {
            if self.current.is_eof() {
                return Err(self.unexpected());
            }
            let stmt = self.parse_statement_list_item()?;
            if prologue {
                match self.directive_value(&stmt)? {
                    Some(directive) if directive == "use strict" => {
                        strict_seen = true;
                        self.enter_strict()?;
                    }
                    Some(_) => {}
                    None => prologue = false,
                }
            }
            Self::push_statement(&mut body, stmt)?;
        }
        self.pop_scope();
        self.bump()?; // }
        // The body's own mode, still in force while the early errors below are
        // checked; the enclosing mode is restored once they are done.
        let body_strict = self.strict;
        if strict_seen && self.lexer.legacy_octal_count() > 0 {
            return Err(self.error_at(
                "octal escape sequences are not allowed in strict mode",
                Span::new(params_span, params_span),
            ));
        }
        if strict_seen && !simple_params {
            return Err(self.error_at(
                // The reference spells the directive with double quotes inside the message.
                "\"use strict\" not allowed in function with default or destructuring parameter",
                Span::new(params_span, params_span),
            ));
        }
        // Duplicate parameter names. Where they are illegal at all is the reference's
        // condition in `js_parse_function_args`: strict mode, a non-simple list, an arrow,
        // or a method. A plain sloppy `function f(a, a){}` is legal (last wins), and so is
        // a sloppy generator or `async function` — only an async *method* is covered.
        //
        // Which of the two messages is used depends on how the duplicate was reached, and
        // that is a different question: at *parameter-parse* time the reference checks each
        // name with `duplicate parameter names`, and it only gets there when the list holds
        // an `=` anywhere or the name sits inside a destructuring pattern. Everything else
        // waits for the check above, which says `duplicate argument names`.
        self.check_duplicate_parameters(
            &params,
            body_strict || !simple_params || is_method,
            body_start,
        )?;
        // A `"use strict"` directive retroactively makes the parameter list strict, and
        // `eval`/`arguments`/`let` may not be binding names there — the list was parsed
        // before the directive was seen, so the names have to be re-checked now.
        // `function(eval){"use strict"}` is a `SyntaxError`, and so is
        // `Function("eval", ""use strict";")` (`15.3.2.1-11-3-s`).
        if body_strict && !saved_strict {
            for param in &params {
                let mut names = Vec::new();
                param.try_bound_names(&mut names)?;
                for name in names {
                    if name.name == "eval"
                        || name.name == "arguments"
                        || Keyword::is_strict_reserved(&name.name)
                    {
                        return Err(
                            self.error_at("invalid variable name in strict mode", name.span)
                        );
                    }
                }
            }
        }
        let params_span_value = Span::new(params_span, params_span);
        self.strict = saved_strict;
        self.lexer.set_strict(saved_strict);
        self.in_case_clause = saved_in_case;
        self.in_formal_parameters = saved_in_formal_parameters;
        Ok((
            params,
            params_span_value,
            FunctionBody::Block(body),
            body_strict,
        ))
    }

    // -- classes -----------------------------------------------------------

    fn parse_class(&mut self, is_expression: bool) -> PResult<Class> {
        // "classes are parsed and executed in strict mode" — `js_parse_class` says so by
        // setting `JS_MODE_STRICT` before it consumes the `class` token, which makes the
        // *name*, the heritage and every member strict, not just the method bodies.
        //
        // Without this, a method body was parsed sloppy: `class C { m() { x = 1 } }` created
        // a global instead of throwing, and every method's `mode:` line in the disassembly
        // disagreed with the reference.
        let saved_strict = self.strict;
        let enter = self.enter_strict();
        let result = match enter {
            Ok(()) => self.parse_class_body(is_expression),
            Err(error) => Err(error),
        };
        self.strict = saved_strict;
        self.lexer.set_strict(saved_strict);
        result
    }

    fn parse_class_body(&mut self, is_expression: bool) -> PResult<Class> {
        let start = self.current.span.start;
        self.bump()?; // class
        let name = if matches!(self.current.kind, TokenKind::Ident(_)) {
            if is_expression {
                Some(self.expect_ident()?)
            } else {
                Some(self.expect_binding_ident()?)
            }
        } else {
            if !is_expression {
                return Err(self.error("class statement requires a name"));
            }
            None
        };
        let super_class = if self.eat_keyword(Keyword::Extends)? {
            Some(node(self.parse_lhs_expression()?)?)
        } else {
            None
        };
        let has_super = super_class.is_some();
        crate::error::try_push(&mut self.private, PrivateEnv::default())?;
        self.expect_punct(Punct::LBrace)?;
        let mut elements = Vec::new();
        let mut seen_constructor = false;
        let result = (|| -> PResult<()> {
            while !self.at_punct(Punct::RBrace) {
                // No end-of-input guard here: `class A {` must report `invalid property
                // name`, which is what falls out of asking for the element's name. An
                // early `unexpected()` would pre-empt that with a vaguer message.
                if self.eat_punct(Punct::Semicolon)? {
                    continue;
                }
                crate::error::try_push(
                    &mut elements,
                    self.parse_class_element(has_super, &mut seen_constructor)?,
                )?;
            }
            Ok(())
        })();
        // Settle the forward references now that the body is complete, bubbling any the
        // body did not declare outward: an inner class body may name an outer class's
        // private field, and only the outermost body knows the full set.
        let settled = match self.private.pop() {
            Some(mut env) => {
                let mut carried = Vec::new();
                for (name, span) in std::mem::take(&mut env.pending) {
                    if env.contains(&name) {
                        continue;
                    }
                    match self.private.last_mut() {
                        Some(outer) => crate::error::try_push(&mut outer.pending, (name, span))?,
                        None => crate::error::try_push(&mut carried, (name, span))?,
                    }
                }
                carried
            }
            None => Vec::new(),
        };
        if let Some((name, span)) = settled
            .into_iter()
            .min_by_key(|(_, span)| span.start.offset)
        {
            return Err(self.error_at(tfmt!("undefined private field '#{name}'"), span));
        }
        result?;
        // The `}` itself, before it is consumed: a class with no written constructor gets
        // a synthetic one created *at* this token (see [`Class::body_end`]).
        let body_end = self.current.span.start;
        self.bump()?; // }
        // A class is the *constructor function object*, so `A.toString()` reports the whole
        // class definition, not just the `constructor(){}` member — the two are the same
        // object, and `Function.prototype.toString` answers with the class's own source
        // range (`class-declaration-explicit-ctor`). The span is widened after the body so
        // the closing `}` is included, while `params_span` and the line table keep pointing
        // at the member itself.
        let class_span = self.span_from(start);
        for element in &mut elements {
            if let ClassElement::Method {
                kind: MethodKind::Constructor,
                func,
                ..
            } = element
            {
                func.source_span = Some(class_span);
            }
        }
        Ok(Class {
            name,
            super_class,
            elements,
            span: class_span,
            body_end,
        })
    }

    /// `static { … }`, with `static` already consumed and `{` the current token.
    ///
    /// The body is parsed in a context of its own. It is written as a block, but the
    /// reference compiles it as a function, and every early error below follows from
    /// that: `this` is the class, `super.x` resolves against the class's home object, but
    /// `super()` is not a thing a static block can do and `return` has no function to
    /// return from.
    fn parse_static_block(&mut self, start: Position) -> PResult<ClassElement> {
        let saved = self.ctx;
        let saved_top = self.top_level;
        self.ctx = FnCtx {
            in_function: true,
            new_target_allowed: true,
            in_generator: false,
            in_async: false,
            // `super.x` is legal in a static block: its home object is the class.
            in_method: true,
            in_derived_constructor: false,
            in_static_block: true,
            arguments_allowed: false,
        };
        self.top_level = false;
        // A class body is strict, so everything in it is — including a static block. The
        // restore is unconditional, unlike a `"use strict"` directive's, because the block
        // cannot opt out of what the class already decided. `enter_strict` cannot fail
        // here (it only objects to an octal literal, and nothing has been scanned yet), but
        // it is spelled as a saved result so the context is restored either way.
        let saved_strict = self.strict;
        let enter = self.enter_strict();
        // A `break` or `continue` cannot escape a static block, so the label and loop
        // counters start empty.
        let saved_loop = self.loop_depth;
        let saved_switch = self.switch_depth;
        let saved_labels = std::mem::take(&mut self.labels);
        self.loop_depth = 0;
        self.switch_depth = 0;
        let body_start = self.current.span.start;
        let body = match enter {
            Ok(()) => self.parse_block(),
            Err(error) => Err(error),
        };
        self.strict = saved_strict;
        self.lexer.set_strict(saved_strict);
        self.ctx = saved;
        self.top_level = saved_top;
        self.loop_depth = saved_loop;
        self.switch_depth = saved_switch;
        self.labels = saved_labels;
        let body = body?;
        Ok(ClassElement::StaticBlock {
            body,
            body_start,
            span: self.span_from(start),
        })
    }

    fn parse_class_element(
        &mut self,
        has_super: bool,
        seen_constructor: &mut bool,
    ) -> PResult<ClassElement> {
        let start = self.current.span.start;
        let mut is_static = false;
        if self.at_ident("static") {
            let peek = self.peek()?;
            let is_modifier = !matches!(
                peek.kind,
                TokenKind::Punct(Punct::LParen)
                    | TokenKind::Punct(Punct::Eq)
                    | TokenKind::Punct(Punct::Semicolon)
                    | TokenKind::Punct(Punct::RBrace)
            );
            if is_modifier {
                self.bump()?; // static
                if self.at_punct(Punct::LBrace) {
                    return self.parse_static_block(start);
                }
                is_static = true;
            }
        }
        // `Function.prototype.toString` reports a method without its `static` modifier but
        // *with* `async`/`*`/`get`/`set`, so the recorded span starts here — the spec's
        // `MethodDefinition` grammar excludes exactly `static`.
        let reported_start = self.current.span.start;

        // Modifiers: async, get, set, *
        let mut is_async = false;
        let mut is_generator = false;
        let mut accessor: Option<MethodKind> = None;
        if self.at_ident("async") {
            let peek = self.peek()?;
            let is_modifier = !matches!(
                peek.kind,
                TokenKind::Punct(Punct::LParen)
                    | TokenKind::Punct(Punct::Eq)
                    | TokenKind::Punct(Punct::Semicolon)
                    | TokenKind::Punct(Punct::RBrace)
            ) && !peek.newline_before;
            if is_modifier {
                self.bump()?;
                is_async = true;
            }
        }
        if self.at_punct(Punct::Star) {
            self.bump()?;
            is_generator = true;
        }
        if accessor.is_none() && (self.at_ident("get") || self.at_ident("set")) {
            let is_get = self.at_ident("get");
            let peek = self.peek()?;
            if is_property_key_start(&peek.kind) {
                self.bump()?;
                accessor = Some(if is_get {
                    MethodKind::Get
                } else {
                    MethodKind::Set
                });
            }
        }
        let key = self.parse_property_key()?;

        // `#constructor` is not a name a private member may have, in any of its forms — a
        // method, an accessor or a field. Reported at the token after the name (`(`, `=`, `;`),
        // which is where the reference's `js_parse_error` points.
        if matches!(&key, PropName::Private(ident) if ident.name == "constructor") {
            return Err(self.error("invalid method name"));
        }
        // Nor may `constructor` carry a method modifier: `constructor` is the one member name
        // that has its own production, so a generator, an async method or an accessor called
        // `constructor` is `invalid method name`. A `static constructor` is an ordinary
        // method, and a field named `constructor` is rejected further down with its own
        // message.
        if !is_static
            && (is_generator || is_async || accessor.is_some())
            && matches!(&key, PropName::Literal(PropKey::Str(name)) if name.as_str() == Some("constructor"))
        {
            return Err(self.error("invalid method name"));
        }

        // Private names must be registered (duplicates are early errors).
        if let PropName::Private(ident) = &key
            && let Some(env) = self.private.last_mut()
            && !env.declare(&ident.name, accessor, is_static)?
        {
            return Err(self.error_at(
                // The reference words this without the name:
                // `js_parse_error(s, "private class field is already defined")`.
                "private class field is already defined",
                ident.span,
            ));
        }

        if self.at_punct(Punct::LParen) {
            let kind = match accessor {
                Some(kind) => kind,
                None => {
                    let is_constructor = !is_static
                        && !is_generator
                        && !is_async
                        && matches!(&key, PropName::Literal(PropKey::Str(s)) if s.as_str() == Some("constructor"));
                    if is_constructor {
                        if *seen_constructor {
                            return Err(self.error_at(
                                "property constructor appears more than once",
                                self.span_from(start),
                            ));
                        }
                        *seen_constructor = true;
                        MethodKind::Constructor
                    } else {
                        MethodKind::Method
                    }
                }
            };
            if kind == MethodKind::Constructor && (is_generator || is_async) {
                return Err(self.error("a constructor may not be a generator or async"));
            }
            let saved = self.ctx;
            self.ctx = FnCtx {
                in_function: true,
                new_target_allowed: true,
                in_generator: is_generator,
                in_async: is_async,
                in_method: true,
                in_derived_constructor: kind == MethodKind::Constructor && has_super,
                in_static_block: false,
                arguments_allowed: true,
            };
            let saved_top = self.top_level;
            self.top_level = false;
            let saved_eval = std::mem::replace(&mut self.saw_direct_eval, false);
            let result = (|| -> PResult<Function> {
                let params = self.parse_formal_parameters()?;
                let (params, params_span, body, strict) = self.parse_function_body(params, true)?;
                Ok(Function {
                    name: None,
                    params,
                    body,
                    is_async,
                    is_generator,
                    strict,
                    is_arrow: false,
                    has_direct_eval: false,
                    span: Span::new(reported_start, self.prev_end),
                    params_span,
                    source_span: None,
                })
            })();
            let has_direct_eval = std::mem::replace(&mut self.saw_direct_eval, saved_eval);
            self.ctx = saved;
            self.top_level = saved_top;
            let mut func = result?;
            func.has_direct_eval = has_direct_eval;
            if is_static
                && let PropName::Literal(PropKey::Str(name)) = &key
                && name == "prototype"
            {
                return Err(self.error_at("invalid method name", func.span));
            }
            if kind == MethodKind::Get && !func.params.is_empty() {
                return Err(self.error_at(
                    "invalid number of arguments for getter or setter",
                    func.span,
                ));
            }
            if kind == MethodKind::Set
                && (func.params.len() != 1
                    || matches!(func.params[0].unparen_kind(), PatternKind::Rest(_)))
            {
                return Err(self.error_at(
                    "invalid number of arguments for getter or setter",
                    func.span,
                ));
            }
            return Ok(ClassElement::Method {
                key,
                is_static,
                kind,
                func: node(func)?,
                span: self.span_from(start),
            });
        }

        // Field definition.
        if accessor.is_some() {
            return Err(self.error("expecting '(' after an accessor name"));
        }
        if let PropName::Literal(PropKey::Str(name)) = &key {
            // §15.7.1: a `FieldDefinition` may not be named `constructor`, and `static`
            // does not exempt it — `class C { static constructor; }` is as much an early
            // error as the instance form. Only a *method* named `constructor` is special
            // (the constructor), and a computed `["constructor"]` is an ordinary name.
            // Reading the rule as "the instance constructor's name" let the static form
            // through (`fields-literal-name-static-propname-constructor`).
            if name == "constructor" {
                return Err(self.error("classes may not have a field named 'constructor'"));
            }
            if name == "prototype" && is_static {
                return Err(self.error("classes may not have a static property named 'prototype'"));
            }
        }
        // The initialiser is its own function — it runs per instance, or once for a
        // static field, with the class's home object — so it gets its own context. That
        // is what makes `super.x` legal in a field but `arguments` and `super()` not.
        let saved = self.ctx;
        let saved_top = self.top_level;
        self.ctx = FnCtx {
            in_function: true,
            new_target_allowed: true,
            in_generator: false,
            in_async: false,
            in_method: true,
            in_derived_constructor: false,
            in_static_block: false,
            arguments_allowed: false,
        };
        self.top_level = false;
        let value = self
            .eat_punct(Punct::Eq)?
            .then(|| self.parse_assignment(true));
        self.ctx = saved;
        self.top_level = saved_top;
        let value = match value {
            Some(value) => Some(node(value?)?),
            None => None,
        };
        // Fields are terminated by `;`, `}` or a line break.
        self.semicolon()?;
        Ok(ClassElement::Field {
            key,
            is_static,
            value,
            span: self.span_from(start),
        })
    }

    // -- modules -----------------------------------------------------------

    fn parse_import_decl(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // import
        let mut specifiers = Vec::new();
        if let TokenKind::String(source) = self.current.kind.try_clone()? {
            let source = as_specifier(&source)?;
            self.bump()?;
            let attributes = self.parse_import_attributes()?;
            self.semicolon()?;
            return Ok(Stmt::new(
                StmtKind::Import(node(ImportDecl {
                    phase: ImportPhase::Evaluation,
                    specifiers,
                    source,
                    attributes,
                    span: self.span_from(start),
                })?),
                self.span_from(start),
            ));
        }
        // `import defer * as ns from "m"` — the whole of the defer proposal's grammar.
        //
        // `defer` stays an ordinary identifier everywhere else, so the decision is made on
        // the token *after* it: `import defer from "m"` is a default import of a binding
        // called `defer`, while `import defer x from "m"` and `import defer as ns from "m"`
        // are errors about a clause the grammar does not have. Consuming the name only when
        // a `*` follows keeps all three honest with no separate lookahead rule.
        if self.at_ident("defer") && matches!(self.peek()?.kind, TokenKind::Punct(Punct::Star)) {
            self.bump()?; // defer
            self.bump()?; // *
            if !self.eat_contextual("as")? {
                return Err(self.unexpected());
            }
            let local = self.expect_ident()?;
            crate::error::try_push(&mut specifiers, ImportSpecifier::Namespace(local))?;
            return self.finish_import(start, specifiers, ImportPhase::Defer);
        }
        // Default import.
        //
        // `from` is an ordinary identifier here: `import from from "m"` imports the default
        // binding *named* `from` (`source-phase-import/import-source`'s
        // `binding-name_FIXTURE.js` is built on exactly that). An ``import from "m"`` with a
        // single `from` is the empty clause followed by the source, so the name is only
        // taken when another `from` follows it.
        if self.at_contextual("from") && !matches!(self.peek()?.kind, TokenKind::Ident(_)) {
            return self.finish_import(start, specifiers, ImportPhase::Evaluation);
        }
        if matches!(self.current.kind, TokenKind::Ident(_)) {
            let local = self.expect_ident()?;
            crate::error::try_push(&mut specifiers, ImportSpecifier::Default(local))?;
            if !self.eat_punct(Punct::Comma)? {
                return self.finish_import(start, specifiers, ImportPhase::Evaluation);
            }
        }
        if self.at_punct(Punct::Star) {
            self.bump()?;
            if !self.eat_contextual("as")? {
                return Err(self.unexpected());
            }
            let local = self.expect_ident()?;
            crate::error::try_push(&mut specifiers, ImportSpecifier::Namespace(local))?;
            return self.finish_import(start, specifiers, ImportPhase::Evaluation);
        }
        if self.at_punct(Punct::LBrace) {
            self.bump()?;
            while !self.at_punct(Punct::RBrace) {
                let imported = self.parse_module_name()?;
                let local = if self.eat_contextual("as")? {
                    self.expect_ident()?
                } else {
                    match &imported {
                        ModuleName::Ident(id) => try_clone_ident(id)?,
                        ModuleName::Str(_) => {
                            return Err(self.error_at(
                                "a string module name must be followed by 'as'",
                                self.current.span,
                            ));
                        }
                    }
                };
                crate::error::try_push(
                    &mut specifiers,
                    ImportSpecifier::Named { imported, local },
                )?;
                if !self.eat_punct(Punct::Comma)? {
                    break;
                }
            }
            self.expect_punct(Punct::RBrace)?;
        } else if !specifiers.is_empty() {
            return Err(self.unexpected());
        } else if self.at_punct(Punct::LBrace) {
            unreachable!("handled above");
        } else {
            return Err(self.unexpected());
        }
        self.finish_import(start, specifiers, ImportPhase::Evaluation)
    }

    fn finish_import(
        &mut self,
        start: Position,
        specifiers: Vec<ImportSpecifier>,
        phase: ImportPhase,
    ) -> PResult<Stmt> {
        if !self.eat_contextual("from")? {
            return Err(self.unexpected());
        }
        let TokenKind::String(source) = self.current.kind.try_clone()? else {
            return Err(self.error("string expected"));
        };
        let source = as_specifier(&source)?;
        self.bump()?;
        let attributes = self.parse_import_attributes()?;
        self.semicolon()?;
        let span = self.span_from(start);
        for specifier in &specifiers {
            let local = match specifier {
                ImportSpecifier::Default(id) => id,
                ImportSpecifier::Namespace(id) => id,
                ImportSpecifier::Named { local, .. } => local,
            };
            // An `ImportedBinding` is a `BindingIdentifier`, and module code is always
            // strict, so `import { x as eval }` and `import { arguments } from "m"` are
            // early errors (§16.2.1.1). Only `declare_lexical` ran here, which checks for
            // duplicates and nothing about the name — so `as eval` was accepted outright and
            // the bare form failed later with "Could not find export 'eval'", a *resolution*
            // error where the test wants a parse-time one
            // (`module-code/early-import-{eval,arguments}` and the `-as-` pair).
            self.check_binding_name(&local.name, local.span)?;
            self.declare_lexical(&local.name)?;
            if let Some(scope) = self.scopes.last_mut()
                && !scope.import_names.iter().any(|n| n == &local.name)
            {
                crate::error::try_push(
                    &mut scope.import_names,
                    crate::error::try_string(&local.name)?,
                )?;
            }
        }
        Ok(Stmt::new(
            StmtKind::Import(node(ImportDecl {
                phase,
                specifiers,
                source,
                attributes,
                span,
            })?),
            span,
        ))
    }

    fn parse_import_attributes(&mut self) -> PResult<Vec<ImportAttribute>> {
        let mut attributes = Vec::new();
        let has_with = self.at_keyword(Keyword::With) || self.at_ident("assert");
        if !has_with {
            return Ok(attributes);
        }
        let peek = self.peek()?;
        if !matches!(peek.kind, TokenKind::Punct(Punct::LBrace)) {
            return Ok(attributes);
        }
        self.bump()?; // with / assert
        self.expect_punct(Punct::LBrace)?;
        while !self.at_punct(Punct::RBrace) {
            let attr_start = self.current.span.start;
            let key = match self.current.kind.try_clone()? {
                TokenKind::Ident(name) => name,
                TokenKind::String(value) => as_specifier(&value)?,
                _ => return Err(self.error("expecting an import attribute name")),
            };
            self.bump()?;
            self.expect_punct(Punct::Colon)?;
            let TokenKind::String(value) = self.current.kind.try_clone()? else {
                return Err(self.error("expecting an import attribute value string"));
            };
            let value = as_specifier(&value)?;
            self.bump()?;
            crate::error::try_push(
                &mut attributes,
                ImportAttribute {
                    key,
                    value,
                    span: self.span_from(attr_start),
                },
            )?;
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        self.expect_punct(Punct::RBrace)?;
        Ok(attributes)
    }

    fn parse_module_name(&mut self) -> PResult<ModuleName> {
        match self.current.kind.try_clone()? {
            TokenKind::String(value) => {
                let span = self.current.span;
                // `ModuleExportName : StringLiteral` carries an early error:
                // `IsStringWellFormedUnicode(the SV of ModuleExportName)` must be true, so a
                // *lone surrogate* in the literal is a `SyntaxError` —
                // `export { Foo as "\uD83D" }` and `export { "☿" as "\uD83D" } from "m"`
                // both are (`export-expname{,-from-as}-unpaired-surrogate`). Any other
                // string is a legal export name, including ones that are not identifiers.
                if !value.is_valid() {
                    return Err(
                        self.error_at("module export name contains an unpaired surrogate", span)
                    );
                }
                self.bump()?;
                Ok(ModuleName::Str(as_specifier(&value)?))
            }
            // `ModuleExportName : IdentifierName | StringLiteral` — an *IdentifierName*, so
            // every reserved word is allowed here and none of the name-position checks
            // apply (`export { _await as await }`, `import { if as if_ }`). Going through
            // `expect_ident` rejected `await`: the lexer hands it back as an identifier and
            // `expect_ident` refuses it in a module, which is the right answer for a
            // *binding* and the wrong one for a module export name
            // (`module-code/instn-named-id-name`).
            TokenKind::Ident(name) => {
                let span = self.current.span;
                self.bump()?;
                Ok(ModuleName::Ident(Ident { name, span }))
            }
            TokenKind::Keyword(kw) => {
                let span = self.current.span;
                self.bump()?;
                Ok(ModuleName::Ident(Ident {
                    name: crate::error::try_string(kw.as_str())?,
                    span,
                }))
            }
            // `export {a as}`: the alias may be an identifier or a string, and the
            // reference names both (`js_parse_error(s, "identifier or string expected")`).
            _ => Err(self.error("identifier or string expected")),
        }
    }

    fn parse_export_decl(&mut self) -> PResult<Stmt> {
        let start = self.current.span.start;
        self.bump()?; // export
        if self.at_punct(Punct::Star) {
            self.bump()?;
            let mut exported = None;
            if self.eat_contextual("as")? {
                exported = Some(self.parse_module_name()?);
            }
            if !self.eat_contextual("from")? {
                return Err(self.error("expecting 'from' after 'export *'"));
            }
            let TokenKind::String(source) = self.current.kind.try_clone()? else {
                return Err(self.error("string expected"));
            };
            let source = as_specifier(&source)?;
            self.bump()?;
            let attributes = self.parse_import_attributes()?;
            self.semicolon()?;
            let span = self.span_from(start);
            return Ok(Stmt::new(
                StmtKind::Export(node(ExportDecl {
                    kind: ExportKind::All {
                        source,
                        exported,
                        attributes,
                    },
                    span,
                })?),
                span,
            ));
        }
        if self.eat_keyword(Keyword::Default)? {
            let value = if self.at_keyword(Keyword::Function) {
                let func = self.parse_function(FunctionForm::Expression, false, None)?;
                // `export default function F(){}` declares `F` — the export is anonymous but
                // the *name* is a binding of the module scope, so a second `F` is a
                // `SyntaxError` (`export-default-*-declaration-binding-exists`). It is a
                // lexical binding and not a hoisted function declaration: §16.2.3.1 puts a
                // `HoistableDeclaration` in `VarDeclaredNames` only under `export
                // HoistableDeclaration`, and this production is not that one.
                if let Some(name) = &func.name {
                    self.check_binding_name(&name.name, name.span)?;
                    self.declare_lexical(&name.name)?;
                }
                Expr::new(ExprKind::Function(node(func)?), self.span_from(start))
            } else if self.at_ident("async") {
                let peek = self.peek()?;
                if matches!(peek.kind, TokenKind::Keyword(Keyword::Function)) {
                    self.bump()?;
                    let func = self.parse_function(FunctionForm::Expression, true, Some(start))?;
                    if let Some(name) = &func.name {
                        self.check_binding_name(&name.name, name.span)?;
                        self.declare_lexical(&name.name)?;
                    }
                    Expr::new(ExprKind::Function(node(func)?), self.span_from(start))
                } else {
                    self.parse_assignment(true)?
                }
            } else if self.at_keyword(Keyword::Class) {
                let class = self.parse_class(true)?;
                if let Some(name) = &class.name {
                    self.check_binding_name(&name.name, name.span)?;
                    self.declare_lexical(&name.name)?;
                }
                Expr::new(ExprKind::Class(node(class)?), self.span_from(start))
            } else {
                let expr = self.parse_assignment(true)?;
                self.semicolon()?;
                expr
            };
            let span = self.span_from(start);
            return Ok(Stmt::new(
                StmtKind::Export(node(ExportDecl {
                    kind: ExportKind::Default(node(value)?),
                    span,
                })?),
                span,
            ));
        }
        if self.at_keyword(Keyword::Var)
            || self.at_keyword(Keyword::Const)
            || self.at_keyword(Keyword::Function)
            || self.at_keyword(Keyword::Class)
            || (self.at_ident("let") && self.let_starts_declaration()?)
        {
            let decl = self.parse_statement_list_item()?;
            let span = self.span_from(start);
            return Ok(Stmt::new(
                StmtKind::Export(node(ExportDecl {
                    kind: ExportKind::Declaration(node(decl)?),
                    span,
                })?),
                span,
            ));
        }
        if self.at_ident("async") {
            let peek = self.peek()?;
            if matches!(peek.kind, TokenKind::Keyword(Keyword::Function)) && !peek.newline_before {
                let decl = self.parse_statement_list_item()?;
                let span = self.span_from(start);
                return Ok(Stmt::new(
                    StmtKind::Export(node(ExportDecl {
                        kind: ExportKind::Declaration(node(decl)?),
                        span,
                    })?),
                    span,
                ));
            }
        }
        if self.at_punct(Punct::LBrace) {
            self.bump()?;
            let mut specifiers = Vec::new();
            let mut candidates: Vec<(String, Span)> = Vec::new();
            let mut source = None;
            while !self.at_punct(Punct::RBrace) {
                let spec_start = self.current.span.start;
                let local = self.parse_module_name()?;
                let exported = if self.eat_contextual("as")? {
                    self.parse_module_name()?
                } else {
                    local.try_clone()?
                };
                // Deferred: whether these name *local* bindings (and so have to be
                // checked against the module's declarations) depends on whether a
                // `from` follows, which is not known until the closing brace.
                if let ModuleName::Ident(id) = &local {
                    crate::error::try_push(
                        &mut candidates,
                        (crate::error::try_string(&id.name)?, id.span),
                    )?;
                }
                crate::error::try_push(
                    &mut specifiers,
                    ExportSpecifier {
                        local,
                        exported,
                        span: self.span_from(spec_start),
                    },
                )?;
                if !self.eat_punct(Punct::Comma)? {
                    break;
                }
            }
            self.expect_punct(Punct::RBrace)?;
            let mut attributes = Vec::new();
            let has_from = self.eat_contextual("from")?;
            if !has_from {
                // `export { a }` re-exports a binding of this module and must name one;
                // `export { a } from "m"` names an export of `m` and is checked when the
                // module is linked, not here.
                //
                // A **string** in the local position has no binding to name at all:
                // §16.2.3.1 makes `ReferencedBindings of ExportClause contains any
                // StringLiterals` an early error, which is how `export { "foo" as "bar" }`
                // is rejected while `export { "foo" as "bar" } from "m"` is fine
                // (`export-expname-string-binding`, `…-unpaired-surrogate`).
                for specifier in &specifiers {
                    if matches!(specifier.local, ModuleName::Str(_)) {
                        return Err(self.error_at_positionless(
                            "a string export name must be followed by 'from'",
                            specifier.span,
                        ));
                    }
                }
                for candidate in candidates {
                    crate::error::try_push(&mut self.pending_exports, candidate)?;
                }
            }
            if has_from {
                let TokenKind::String(value) = self.current.kind.try_clone()? else {
                    return Err(self.error("string expected"));
                };
                let value = as_specifier(&value)?;
                self.bump()?;
                source = Some(value);
                attributes = self.parse_import_attributes()?;
            }
            self.semicolon()?;
            let span = self.span_from(start);
            return Ok(Stmt::new(
                StmtKind::Export(node(ExportDecl {
                    kind: ExportKind::Named {
                        specifiers,
                        source,
                        attributes,
                    },
                    span,
                })?),
                span,
            ));
        }
        Err(self.unexpected())
    }

    // -- patterns from expressions ----------------------------------------

    fn expr_to_pattern(&mut self, expr: Expr, kind: TargetKind) -> PResult<Pattern> {
        // Whatever brace form this pattern came from, it is a pattern and not an
        // `ObjectLiteral`, so any duplicate `__proto__` inside it is legal
        // (Annex B.3.1's early error is about the literal). The record is dropped here
        // rather than matched by span because the nested literals of a destructuring
        // target are all converted in this one call.
        self.duplicate_protos.clear();
        self.expr_to_pattern_inner(expr, kind, false)
    }

    fn expr_to_pattern_inner(
        &mut self,
        expr: Expr,
        kind: TargetKind,
        nested: bool,
    ) -> PResult<Pattern> {
        let span = expr.span;
        match expr.kind {
            ExprKind::Ident(ident) => {
                if kind == TargetKind::Binding {
                    self.check_binding_name(&ident.name, ident.span)?;
                } else {
                    self.check_identifier(&ident.name, ident.span)?;
                    if self.strict && (ident.name == "eval" || ident.name == "arguments") {
                        return Err(self.error_at(
                            tfmt!("invalid assignment to '{}' in strict mode", ident.name),
                            ident.span,
                        ));
                    }
                }
                Ok(Pattern::new(PatternKind::Ident(ident), span))
            }
            // `(a) = 1` and `(a.b) = 1` are fine — parens do not change a simple target —
            // but `({}) = 1` is not: `AssignmentTargetType` of a *ParenthesizedExpression*
            // is `simple` only when what it wraps is, and an object or array literal
            // becomes a pattern only where the grammar says so, which never sits behind a
            // parenthesis. `({} = 1)` is still valid, because there the parens wrap the
            // whole assignment and the literal is the direct left-hand side.
            ExprKind::Paren(inner) => {
                let pattern = self.expr_to_pattern_inner(inner.into_inner(), kind, nested)?;
                if matches!(
                    pattern.unparen_kind(),
                    PatternKind::Object { .. }
                        | PatternKind::Array { .. }
                        | PatternKind::Assign { .. }
                ) {
                    return Err(self.error_at("invalid assignment target", span));
                }
                // The parentheses are *kept*, as a span that is wider than the pattern's
                // own. §13.15.1's `IsIdentifierRef` is a static property of the
                // production, and `(fn)` is a `ParenthesizedExpression`, not an
                // `IdentifierReference` — so `(fn) = function(){}` does **not** name the
                // function (`expressions/assignment/fn-name-lhs-cover`), while `fn = …`
                // does. The flag rides on the span because that is the only thing the
                // pattern carries that the inner form does not.
                Ok(Pattern::new(pattern.kind, span))
            }
            ExprKind::Array { elements } => {
                self.check_spread_trailing_comma(span, "rest element must be the last one")?;
                let mut out = Vec::new();
                let mut rest = None;
                let count = elements.len();
                for (index, element) in elements.into_iter().enumerate() {
                    match element {
                        None => crate::error::try_push(&mut out, None)?,
                        Some(ArrayElement::Expr(expr)) => {
                            let pattern =
                                self.expr_to_pattern_inner(expr.into_inner(), kind, true)?;
                            crate::error::try_push(
                                &mut out,
                                Some(PatternElement::Pattern(pattern)),
                            )?;
                        }
                        Some(ArrayElement::Spread(expr)) => {
                            if index + 1 != count {
                                return Err(
                                    self.error_at("rest element must be the last one", expr.span)
                                );
                            }
                            rest = Some(node(self.expr_to_rest(expr.into_inner(), kind)?)?);
                        }
                    }
                }
                Ok(Pattern::new(
                    PatternKind::Array {
                        elements: out,
                        rest,
                    },
                    span,
                ))
            }
            ExprKind::Object(properties) => {
                self.check_spread_trailing_comma(span, "assignment rest property must be last")?;
                let mut out = Vec::new();
                let mut rest = None;
                let count = properties.len();
                for (index, property) in properties.into_iter().enumerate() {
                    match property {
                        ObjectProperty::Spread(expr) => {
                            if index + 1 != count {
                                return Err(
                                    self.error_at("rest element must be the last one", expr.span)
                                );
                            }
                            rest = Some(node(self.expr_to_rest(expr.into_inner(), kind)?)?);
                        }
                        ObjectProperty::Property {
                            key,
                            value,
                            kind: _,
                            shorthand,
                            span,
                        } => {
                            let pattern =
                                self.expr_to_pattern_inner(value.into_inner(), kind, true)?;
                            crate::error::try_push(
                                &mut out,
                                Some(PatternElement::Property {
                                    key,
                                    value: pattern,
                                    shorthand,
                                    span,
                                }),
                            )?;
                        }
                    }
                }
                Ok(Pattern::new(
                    PatternKind::Object {
                        properties: out,
                        rest,
                    },
                    span,
                ))
            }
            ExprKind::Assign { op, target, value } if op.is_simple() => {
                // `{a = 1}` inside a pattern: the target must itself be a pattern.
                // The shorthand is no longer a cover initializer now that it has become
                // a real assignment element. Remove only this exact span: an object or
                // array literal nested behind a member expression is still an ordinary
                // expression, and its own cover initializers must remain for the
                // end-of-statement check.
                self.cover_inits.retain(|cover| *cover != span);
                let target_span = target.span;
                let target = match target.into_inner().kind {
                    PatternKind::Ident(ident) => {
                        // The name checks the bare-identifier arm below runs have to run
                        // here too, because this arm copies the identifier straight into a
                        // pattern instead of recursing. `{ eval = 0 } = {}` is a
                        // `SyntaxError` in strict mode for exactly that reason
                        // (`obj-id-init-simple-strict`), and a shorthand with a default is
                        // the only way to reach a pattern target without passing through
                        // the other arm.
                        self.check_target_name(&ident.name, ident.span, kind)?;
                        Pattern::new(PatternKind::Ident(ident), target_span)
                    }
                    other => {
                        let expr = pattern_to_expr(Pattern::new(other, target_span), target_span)?;
                        self.expr_to_pattern_inner(expr, kind, nested)?
                    }
                };
                Ok(Pattern::new(
                    PatternKind::Assign {
                        target: node(target)?,
                        default: value,
                    },
                    span,
                ))
            }
            ExprKind::Member {
                object,
                property,
                optional,
            } => {
                if kind == TargetKind::Binding {
                    return Err(self.error_at("invalid binding pattern", span));
                }
                if optional {
                    return Err(self.error_at("invalid assignment target", span));
                }
                let op_pos = expr.op_pos;
                Ok(Pattern::new(
                    PatternKind::Member(node(MemberPattern {
                        object,
                        property,
                        span,
                        op_pos,
                    })?),
                    span,
                ))
            }
            ExprKind::OptionalChain(_) => {
                Err(self.error_at("invalid assignment left-hand side", span))
            }
            // QuickJS reports `a() = 1` at run time (it evaluates the callee
            // first, then rejects the reference) but rejects the same thing
            // inside a destructuring pattern at parse time. Every other
            // non-assignable expression is rejected here.
            other @ ExprKind::Call { .. } if !nested && kind == TargetKind::Assignment => Ok(
                Pattern::new(PatternKind::Invalid(node(Expr::new(other, span))?), span),
            ),
            _ if kind == TargetKind::Binding => Err(self.error_at("invalid binding pattern", span)),
            // Inside an object or array literal being reinterpreted as a pattern the
            // reference says `invalid destructuring target`; a non-reference at the top
            // level of an assignment says `invalid assignment left-hand side`. `nested` is
            // exactly that distinction — `[1] = 2` is the first, `1 = 2` the second.
            _ if nested => Err(self.error_at("invalid destructuring target", span)),
            _ => Err(self.error_at("invalid assignment left-hand side", span)),
        }
    }

    /// Reject a literal recorded as `[…spread,]` now that it has turned out to be a
    /// destructuring pattern.
    fn check_spread_trailing_comma(&mut self, span: Span, message: &str) -> PResult<()> {
        if let Some(position) = self.spread_trailing_comma.iter().position(|s| *s == span) {
            self.spread_trailing_comma.remove(position);
            return Err(self.error_at(message, span));
        }
        // Anything nested inside is consumed by its own conversion, so a leftover can only
        // belong to a literal that never became a pattern; dropping those keeps the table
        // from growing across a whole script.
        self.spread_trailing_comma
            .retain(|candidate| !span_contains(span, *candidate));
        Ok(())
    }

    /// The early errors on a name used as an assignment or binding target.
    ///
    /// Shared by the two paths that turn an identifier into a pattern: a bare one, and the
    /// target of a shorthand default (`{a = 1}`), which does not recurse.
    fn check_target_name(&mut self, name: &str, span: Span, kind: TargetKind) -> PResult<()> {
        if kind == TargetKind::Binding {
            self.check_binding_name(name, span)?;
        } else {
            self.check_identifier(name, span)?;
            if self.strict && (name == "eval" || name == "arguments") {
                return Err(
                    self.error_at(tfmt!("invalid assignment to '{name}' in strict mode"), span)
                );
            }
        }
        Ok(())
    }

    fn expr_to_rest(&mut self, expr: Expr, kind: TargetKind) -> PResult<RestElement> {
        // Array and object literals wrap their spread elements, so the target is
        // one level in.
        let expr = match expr.kind {
            ExprKind::Spread(inner) => inner.into_inner(),
            other => Expr::new(other, expr.span),
        };
        // `[...x = 1] = []`. The literal form is a *spread of an assignment*, which is
        // legal, so this is where the pattern reading has to refuse it: §14.3's
        // `RestElement : ... BindingIdentifier` has no room for an initializer, and the
        // reference says the same in `js_parse_destructuring_element`.
        if let ExprKind::Assign { op, .. } = &expr.unparen().kind
            && op.is_simple()
        {
            return Err(self.error_at("rest element cannot have a default value", expr.span));
        }
        if kind == TargetKind::Binding {
            return Ok(RestElement::Pattern(
                self.expr_to_pattern_inner(expr, kind, true)?,
            ));
        }
        match &expr.kind {
            ExprKind::Member { optional, .. } => {
                if *optional {
                    return Err(self.error_at("invalid assignment target", expr.span));
                }
                match self.expr_to_pattern_inner(expr, kind, true)?.kind {
                    PatternKind::Member(member) => Ok(RestElement::Member(member)),
                    _ => unreachable!("member expressions convert to member patterns"),
                }
            }
            _ => Ok(RestElement::Pattern(
                self.expr_to_pattern_inner(expr, kind, true)?,
            )),
        }
    }

    // -- expressions -------------------------------------------------------

    /// `Expression` (comma separated).
    ///
    /// `parse_assignment` below is the actual recursion guard: `parse_expression`
    /// always reaches it, and every nested construct (parentheses, array/object
    /// literal elements, arguments, template substitutions) reaches the next one
    /// through it. Counting here *and* there made a nested parenthesis cost two
    /// levels and rejected programs the old limit accepted.
    fn parse_expression(&mut self, allow_in: bool) -> PResult<Expr> {
        self.parse_expression_unguarded(allow_in)
    }

    fn parse_expression_unguarded(&mut self, allow_in: bool) -> PResult<Expr> {
        // The flag is threaded down as an argument, but a few decisions in `parse_primary`
        // have no argument to read it from — `#x in o` is one. Mirroring it into the field
        // keeps those decisions able to see it, which is what makes `for (#f in v;;)` fail on
        // the `#f` instead of somewhere further along.
        let saved_allow_in = self.allow_in;
        self.allow_in = allow_in;
        let result = self.parse_expression_in(allow_in);
        self.allow_in = saved_allow_in;
        result
    }

    fn parse_expression_in(&mut self, allow_in: bool) -> PResult<Expr> {
        let start = self.current.span.start;
        let first = self.parse_assignment(allow_in)?;
        if !self.at_punct(Punct::Comma) {
            return Ok(first);
        }
        let mut items = crate::error::try_vec1(first)?;
        while self.eat_punct(Punct::Comma)? {
            crate::error::try_push(&mut items, self.parse_assignment(allow_in)?)?;
        }
        Ok(Expr::new(ExprKind::Sequence(items), self.span_from(start)))
    }

    fn parse_assignment(&mut self, allow_in: bool) -> PResult<Expr> {
        self.enter()?;
        let result = self.parse_assignment_guarded(allow_in);
        self.leave();
        result
    }

    fn parse_assignment_guarded(&mut self, allow_in: bool) -> PResult<Expr> {
        let start = self.current.span.start;

        // `yield` in a generator — but never in its own formal parameters
        // (§15.5.1: `FormalParameters Contains YieldExpression` is a `SyntaxError`).
        if self.ctx.in_generator && self.at_ident("yield") {
            if self.in_formal_parameters {
                return Err(self.error_at("yield in default expression", self.current.span));
            }
            return self.parse_yield(allow_in);
        }

        let lhs = match self.try_parse_arrow(allow_in)? {
            Some(arrow) => return Ok(arrow),
            None => self.parse_conditional(allow_in)?,
        };

        if let Some(op) = self.current.kind.as_punct().and_then(AssignOp::from_punct) {
            let op_pos = self.current.span.start;
            let target = self.expr_to_pattern(lhs, TargetKind::Assignment)?;
            self.bump()?;
            let value = self.parse_assignment(allow_in)?;
            return Ok(Expr::at_operator(
                ExprKind::Assign {
                    op,
                    target: node(target)?,
                    value: node(value)?,
                },
                self.span_from(start),
                op_pos,
            ));
        }
        let _ = start;
        Ok(lhs)
    }

    fn parse_yield(&mut self, allow_in: bool) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // yield
        let delegate = if self.at_punct(Punct::Star) && !self.current.newline_before {
            self.bump()?;
            true
        } else {
            false
        };
        let argument = if delegate {
            Some(node(self.parse_assignment(allow_in)?)?)
        } else if self.current.newline_before
            || self.at_punct(Punct::RParen)
            || self.at_punct(Punct::RBracket)
            || self.at_punct(Punct::RBrace)
            || self.at_punct(Punct::Comma)
            || self.at_punct(Punct::Semicolon)
            || self.at_punct(Punct::Colon)
            || self.current.is_eof()
        {
            None
        } else {
            Some(node(self.parse_assignment(allow_in)?)?)
        };
        Ok(Expr::new(
            ExprKind::Yield { argument, delegate },
            self.span_from(start),
        ))
    }

    fn try_parse_arrow(&mut self, allow_in: bool) -> PResult<Option<Expr>> {
        let starts_paren = self.at_punct(Punct::LParen);
        let starts_ident = matches!(self.current.kind, TokenKind::Ident(_));
        if !starts_paren && !starts_ident {
            return Ok(None);
        }
        // `(` could be a parenthesised expression instead of a parameter list.
        // Scanning ahead for the matching `)` and looking for `=>` avoids the
        // speculative parse (and its stack cost) in the common case.
        if starts_paren && !self.arrow_follows_paren()? {
            return Ok(None);
        }
        let snapshot = self.snapshot()?;
        let head = match self.parse_arrow_head() {
            Ok(head) => head,
            Err(error) => {
                // `arrow_follows_paren` already saw the `=>` for the parenthesised form, and
                // `arrow_head_committed` says the same for both forms; either way this *is*
                // an arrow and the error is the real one. Restoring and reporting whatever
                // the expression interpretation tripped over instead gave "expecting ';'"
                // for `(eval) => 1` and for `eval => 1` under `"use strict"`.
                self.restore(snapshot);
                if starts_paren || self.arrow_head_committed {
                    return Err(error);
                }
                return Ok(None);
            }
        };
        let Some(head) = head else {
            self.restore(snapshot);
            return Ok(None);
        };
        // Committed: `=>` has been consumed, so errors from here on are real.
        // Arrow parameter lists may never repeat a name, in any mode. The message is the
        // same one `js_parse_function_args` uses, with no name appended — an earlier
        // version added ` ('a')`, which the reference does not print. The position is the
        // body's first token: `(a, a) => x` points at the `x`, and `(a, a) => {}` at the
        // `}`, because the reference has already consumed the `{` by then.
        let body_start = if self.at_punct(Punct::LBrace) {
            self.peek()?.span
        } else {
            self.current.span
        };
        self.check_duplicate_parameters(&head.params, true, body_start)?;
        let saved_ctx = self.ctx;
        let saved_loop = self.loop_depth;
        let saved_switch = self.switch_depth;
        let saved_labels = std::mem::take(&mut self.labels);
        let saved_top = self.top_level;
        self.ctx = FnCtx {
            in_function: true,
            // An arrow has no `new.target` of its own; the enclosing one is what a use
            // inside it means, and there may be none.
            new_target_allowed: saved_ctx.new_target_allowed,
            in_generator: false,
            in_async: head.is_async,
            in_method: saved_ctx.in_method,
            in_derived_constructor: saved_ctx.in_derived_constructor,
            // An arrow is not a static block, so it gets its own `return` and `await` is
            // an ordinary name again — but it has no `arguments` of its own, so the ban
            // travels with it.
            in_static_block: false,
            arguments_allowed: saved_ctx.arguments_allowed,
        };
        self.loop_depth = 0;
        self.switch_depth = 0;
        self.top_level = false;
        // An arrow is its own function code, so a direct `eval` in it declares into *its*
        // variable environment, not the enclosing one — save and restore, exactly as for a
        // written function.
        let saved_eval = std::mem::replace(&mut self.saw_direct_eval, false);
        let saved_in_formal_parameters = self.in_formal_parameters;
        self.in_formal_parameters = false;
        let body_start = self.current.span.start;
        let (body, strict) = if self.at_punct(Punct::LBrace) {
            let (block, strict) = self.parse_arrow_block(&head.params)?;
            (block, (self.prev_end, strict))
        } else {
            let expr = self.parse_assignment(allow_in)?;
            let end = expr.span.end;
            // An expression body has no directive prologue, so it inherits.
            let strict = self.strict;
            (FunctionBody::Expr(node(expr)?), (end, strict))
        };
        let has_direct_eval = std::mem::replace(&mut self.saw_direct_eval, saved_eval);
        self.in_formal_parameters = saved_in_formal_parameters;
        self.ctx = saved_ctx;
        self.loop_depth = saved_loop;
        self.switch_depth = saved_switch;
        self.labels = saved_labels;
        self.top_level = saved_top;
        let _ = body_start;
        let (body, (end, strict)) = (body, strict);
        let span = Span::new(head.span.start, end);
        Ok(Some(Expr::new(
            ExprKind::Arrow(node(Function {
                name: None,
                params: head.params,
                body,
                is_async: head.is_async,
                is_generator: false,
                strict,
                is_arrow: true,
                has_direct_eval,
                span,
                params_span: head.params_span,
                source_span: None,
            })?),
            span,
        )))
    }

    /// Parse the `{ … }` body of an arrow, honouring a `"use strict"` prologue.
    fn parse_arrow_block(&mut self, params: &[Pattern]) -> PResult<(FunctionBody, bool)> {
        // Like a function body: the arrow's own directive governs the arrow, and the
        // enclosing scope's mode is restored afterwards.
        let saved_strict = self.strict;
        let params_span = self.prev_end;
        // §15.3.1: `"use strict"` may not appear in a function whose parameter list is not
        // a `SimpleParameterList`, because a non-simple list is evaluated *before* the
        // directive could take effect — `[a] = a` in the parameters of a strict function
        // would be evaluated in the wrong mode. This is the same rule
        // `parse_function_body` applies, and an arrow body reaches it through this
        // function instead, which is why `(a, ...rest) => { "use strict"; }` used to be
        // accepted.
        let simple_params = params
            .iter()
            .all(|pattern| matches!(pattern.unparen_kind(), PatternKind::Ident(_)));
        self.expect_punct(Punct::LBrace)?;
        self.push_scope(Scope::function(simple_parameter_names(params)?))?;
        let mut strict_seen = false;
        let result = (|| -> PResult<Vec<Stmt>> {
            let mut body = Vec::new();
            let mut prologue = true;
            while !self.at_punct(Punct::RBrace) {
                if self.current.is_eof() {
                    return Err(self.unexpected());
                }
                let stmt = self.parse_statement_list_item()?;
                if prologue {
                    match self.directive_value(&stmt)? {
                        Some(directive) if directive == "use strict" => {
                            strict_seen = true;
                            self.enter_strict()?;
                        }
                        Some(_) => {}
                        None => prologue = false,
                    }
                }
                Self::push_statement(&mut body, stmt)?;
            }
            Ok(body)
        })();
        self.pop_scope();
        let body_strict = self.strict;
        self.strict = saved_strict;
        self.lexer.set_strict(saved_strict);
        let body = result?;
        if strict_seen && !simple_params {
            return Err(self.error_at(
                "\"use strict\" not allowed in function with default or destructuring parameter",
                Span::new(params_span, params_span),
            ));
        }
        self.bump()?;
        Ok((FunctionBody::Block(body), body_strict))
    }

    /// Whether the parenthesis at the current token is the parameter list of an
    /// arrow function, i.e. the matching `)` is followed by `=>`.
    ///
    /// This is a plain token walk with a bracket counter: no recursion, so it
    /// costs a clone of the lexer and nothing else.
    fn arrow_follows_paren(&self) -> PResult<bool> {
        let mut lexer = self.lexer.clone();
        // The opening `(` was already consumed by the caller.
        let mut depth = 1usize;
        // How many template-literal substitutions the walk is inside.
        let mut template_depth = 0usize;
        loop {
            let token = lexer.try_next_token()?;
            match token.kind {
                TokenKind::Eof => return Ok(false),
                // A `/` may open a regular expression literal, and this scan has to agree
                // with the parser about which it is. A pattern can contain `(`, `)` and `[`
                // without balancing them, and lexing one as division also made the
                // pattern's characters into tokens — `(/😀/)` was a `SyntaxError` about an
                // identifier, because `😀` is not one. Re-scan from the slash; if no pattern
                // terminates on this line there is none, and the scan carries on after the
                // `/` exactly as division did.
                TokenKind::Punct(Punct::Slash) | TokenKind::Punct(Punct::SlashEq) => {
                    if lexer.try_re_scan_regex(token.span.start).is_err() {
                        lexer.reset_to(token.span.end);
                    }
                }
                // A template literal is **not** a single token to this walk: a head chunk
                // ends at `${`, so the substitution's tokens follow as ordinary ones and
                // the `}` that closes it has to resume the template rather than close a
                // brace. Without this, `(function(){ let s = \`${1}\`; })` — any template
                // with a substitution inside a parenthesised expression — made the walk
                // lex the tail of the template as code and fail with
                // `unexpected end of string` before the caller ever got an answer.
                TokenKind::Template(chunk) => match chunk.kind {
                    // `` `text` `` — one token, nothing follows it.
                    crate::token::TemplateKind::NoSubstitution => {}
                    // `` `text${ `` — open a substitution level.
                    crate::token::TemplateKind::Head => template_depth += 1,
                    // `}text${` — the `}` closed one level and opened another: no change.
                    crate::token::TemplateKind::Middle => {}
                    // ``}text` `` — the substitution level is closed.
                    crate::token::TemplateKind::Tail => {
                        template_depth = template_depth.saturating_sub(1);
                    }
                },
                TokenKind::Punct(Punct::LParen)
                | TokenKind::Punct(Punct::LBracket)
                | TokenKind::Punct(Punct::LBrace) => depth += 1,
                TokenKind::Punct(Punct::RBrace) if template_depth > 0 => {
                    // This `}` ends a substitution: re-scan it as a template continuation,
                    // which is what the parser itself does.
                    template_depth -= 1;
                    let token = lexer.try_re_scan_template_continue(token.span.start)?;
                    if matches!(
                        token.kind,
                        TokenKind::Template(crate::token::TemplateToken {
                            kind: crate::token::TemplateKind::Head
                                | crate::token::TemplateKind::Middle,
                            ..
                        })
                    ) {
                        template_depth += 1;
                    }
                }
                TokenKind::Punct(Punct::RParen)
                | TokenKind::Punct(Punct::RBracket)
                | TokenKind::Punct(Punct::RBrace) => {
                    if depth == 0 {
                        // Unbalanced input: the caller reports it.
                        return Ok(false);
                    }
                    depth -= 1;
                    if depth == 0 {
                        // The current token is the opening `(`, so the matching
                        // `)` is the token that brought us back to zero.
                        let next = lexer.try_next_token()?;
                        return Ok(matches!(next.kind, TokenKind::Punct(Punct::Arrow))
                            && !next.newline_before);
                    }
                }
                _ => {}
            }
        }
    }

    /// Speculatively parse an arrow head, consuming `=>` on success.
    fn parse_arrow_head(&mut self) -> PResult<Option<ArrowHead>> {
        let start = self.current.span.start;
        self.arrow_head_committed = false;
        let mut is_async = false;
        if self.at_ident("async") {
            let peek = self.peek()?;
            if peek.newline_before {
                return Ok(None);
            }
            let plausible =
                matches!(peek.kind, TokenKind::Punct(Punct::LParen)) || peek.kind.is_identifier();
            if !plausible {
                return Ok(None);
            }
            self.bump()?;
            is_async = true;
        }
        let params_start = self.current.span.start;
        // An async arrow's parameter list is parsed **in async mode**, which is what makes
        // `await` an operator there rather than a name. The reference reaches the same
        // place from the other direction — it detects `async (…) =>` before parsing the
        // parenthesis and starts a whole async function — so `async(await) => {}` and
        // `async(x = await) => {}` are early errors on both engines. Without the flag the
        // cover grammar accepted every one of them (`expressions/async-arrow-function`).
        //
        // Only the parameter list: the body's own context is built by the caller, which is
        // where a non-async nested arrow gets `in_async: false` again — so the `await` in
        // `async(a = () => await) => {}` stays an ordinary identifier.
        let saved_ctx = self.ctx;
        if is_async {
            self.ctx.in_async = true;
            self.ctx.in_generator = false;
        }
        let params = if self.at_punct(Punct::LParen) {
            self.parse_formal_parameters()
        } else if matches!(self.current.kind, TokenKind::Ident(_)) {
            self.expect_ident().and_then(|ident| {
                crate::error::try_vec1(Pattern::new(
                    PatternKind::Ident(ident),
                    self.span_from(params_start),
                ))
            })
        } else {
            self.ctx = saved_ctx;
            return Ok(None);
        };
        self.ctx = saved_ctx;
        let params = params?;
        let params_span = self.span_from(params_start);
        if !self.at_punct(Punct::Arrow) || self.current.newline_before {
            return Ok(None);
        }
        self.bump()?; // =>
        self.arrow_head_committed = true;
        // `eval => 1` is a one-parameter list, so the parameter rules apply to it exactly
        // as they do to `(eval) => 1`. The parenthesised form is checked inside
        // `parse_formal_parameters`; this covers the bare identifier, which used to skip
        // the check entirely (`arrowparameters-bindingidentifier-no-eval`). Done after the
        // `=>` because only then is the head known to be an arrow, and an error is final.
        //
        // `in_formal_parameters` again while checking, so the message is the parameter
        // wording ("invalid argument name in strict code") rather than the variable one.
        let saved_formals = self.in_formal_parameters;
        self.in_formal_parameters = true;
        let checked = params
            .iter()
            .try_for_each(|param| self.check_parameter(param));
        self.in_formal_parameters = saved_formals;
        checked?;
        Ok(Some(ArrowHead {
            params,
            is_async,
            span: self.span_from(start),
            params_span,
        }))
    }

    fn parse_conditional(&mut self, allow_in: bool) -> PResult<Expr> {
        let start = self.current.span.start;
        let test = self.parse_binary(allow_in, 0)?;
        if !self.at_punct(Punct::Question) {
            return Ok(test);
        }
        self.bump()?;
        let consequent = self.parse_assignment(true)?;
        self.expect_punct(Punct::Colon)?;
        let alternate = self.parse_assignment(allow_in)?;
        Ok(Expr::new(
            ExprKind::Conditional {
                test: node(test)?,
                cons: node(consequent)?,
                alt: node(alternate)?,
            },
            self.span_from(start),
        ))
    }

    fn parse_binary(&mut self, allow_in: bool, min_prec: u8) -> PResult<Expr> {
        let start = self.current.span.start;
        let saved_private_in_min_prec = self.private_in_min_prec;
        self.private_in_min_prec = min_prec;
        let mut lhs = self.parse_unary()?;
        while let Some((prec, op)) = binary_operator(&self.current.kind, allow_in) {
            if prec < min_prec {
                break;
            }
            let op_pos = self.current.span.start;
            self.bump()?;
            let next_min = if op.is_right_associative() {
                prec
            } else {
                prec + 1
            };
            // Only a recursive call can deepen the host stack here. The recursive call is
            // guarded rather than the whole function so an ordinary expression still costs
            // one depth level (the `parse_assignment` guard), not one per precedence layer.
            self.enter()?;
            let rhs = self.parse_binary(allow_in, next_min);
            self.leave();
            let rhs = rhs?;
            lhs = build_binary(op, lhs, rhs, self.span_from(start), op_pos)?;
        }
        self.private_in_min_prec = saved_private_in_min_prec;
        Ok(lhs)
    }

    /// Unary and postfix operators. `in` is handled by the binary layer, so no
    /// `allow_in` flag is needed here.
    fn parse_unary(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        // Unary operators.
        let unary = match &self.current.kind {
            TokenKind::Keyword(Keyword::Delete) => Some(UnaryOp::Delete),
            TokenKind::Keyword(Keyword::Void) => Some(UnaryOp::Void),
            TokenKind::Keyword(Keyword::Typeof) => Some(UnaryOp::Typeof),
            TokenKind::Punct(Punct::Plus) => Some(UnaryOp::Plus),
            TokenKind::Punct(Punct::Minus) => Some(UnaryOp::Minus),
            TokenKind::Punct(Punct::Bang) => Some(UnaryOp::Not),
            TokenKind::Punct(Punct::Tilde) => Some(UnaryOp::BitNot),
            _ => None,
        };
        if let Some(op) = unary {
            let op_pos = self.current.span.start;
            self.bump()?;
            // As in `parse_binary`, guard the recursive call, not every ordinary operand.
            self.enter()?;
            let argument = self.parse_unary();
            self.leave();
            let argument = argument?;
            if op == UnaryOp::Delete
                && self.strict
                && let ExprKind::Ident(ident) = &argument.unparen().kind
            {
                return Err(self.error_at(
                    "cannot delete a direct reference in strict mode",
                    ident.span,
                ));
            }
            // `delete obj.#x` is an early error in *any* mode, and so is the "covered" form:
            // the spec rule applies to the derived expression through any number of
            // parentheses, through the last element of a sequence, and to the callee of a
            // call. Missing the covered forms let those programs run, and `$DONOTEVALUATE()`
            // is what the test suite then reported instead of a `SyntaxError`.
            if op == UnaryOp::Delete && deletes_a_private_member(&argument) {
                // Reported at the token *after* the operand, which is where the reference
                // reports it: `js_parse_delete` finishes parsing the expression and then calls
                // `js_parse_error`, whose position is `s->token`.
                return Err(self.error("cannot delete a private class field"));
            }
            let expr = Expr::at_operator(
                ExprKind::Unary {
                    op,
                    argument: node(argument)?,
                },
                self.span_from(start),
                op_pos,
            );
            if self.at_punct(Punct::StarStar) {
                return Err(self.error(
                    // The reference's wording, from `js_parse_error` in the `**` check.
                    "unparenthesized unary expression can't appear on the left-hand side of '**'",
                ));
            }
            return Ok(expr);
        }
        // Prefix increment/decrement.
        if self.at_punct(Punct::PlusPlus) || self.at_punct(Punct::MinusMinus) {
            let op_pos = self.current.span.start;
            let op = if self.at_punct(Punct::PlusPlus) {
                UpdateOp::Increment
            } else {
                UpdateOp::Decrement
            };
            self.bump()?;
            let argument = self.parse_unary()?;
            self.check_simple_target(&argument)?;
            return Ok(Expr::at_operator(
                ExprKind::Update {
                    op,
                    argument: node(argument)?,
                    prefix: true,
                },
                self.span_from(start),
                op_pos,
            ));
        }
        // `await` wherever the enclosing function is `async`, operator or not.
        //
        // There is no "unless the next token rules it out" case: the reference reaches
        // `TOK_AWAIT` and consumes it unconditionally, so `await;` and `f(await)` report
        // the *operand* as unexpected rather than treating `await` as an identifier. That
        // is why this asks nothing about what follows.
        if self.at_ident("await") && self.ctx.in_async {
            // §15.8.1: `async` functions may not have an `AwaitExpression` in their own
            // formal parameters, so `new AsyncFunction("x = await 1", "")` is an error.
            if self.in_formal_parameters {
                return Err(self.error_at("await in default expression", self.current.span));
            }
            self.bump()?;
            let argument = self.parse_unary()?;
            if self.at_punct(Punct::StarStar) {
                return Err(self.error(
                    "unparenthesized unary expression can't appear on the left-hand side of '**'",
                ));
            }
            return Ok(Expr::new(
                ExprKind::Await(node(argument)?),
                self.span_from(start),
            ));
        }
        let expr = self.parse_lhs_expression()?;
        // Postfix increment/decrement (no line break allowed before the operator).
        let result = if (self.at_punct(Punct::PlusPlus) || self.at_punct(Punct::MinusMinus))
            && !self.current.newline_before
        {
            let op_pos = self.current.span.start;
            let op = if self.at_punct(Punct::PlusPlus) {
                UpdateOp::Increment
            } else {
                UpdateOp::Decrement
            };
            self.check_simple_target(&expr)?;
            self.bump()?;
            Expr::at_operator(
                ExprKind::Update {
                    op,
                    argument: node(expr)?,
                    prefix: false,
                },
                self.span_from(start),
                op_pos,
            )
        } else {
            expr
        };
        Ok(result)
    }

    /// The operand of `++`/`--`, which must be a plain reference.
    ///
    /// Its own message, not the assignment one: the reference rejects `++1` and `1++` with
    /// `js_parse_error(s, "invalid increment/decrement operand")`.
    fn check_simple_target(&self, expr: &Expr) -> PResult<()> {
        match &expr.unparen().kind {
            // `eval++` is the same early error as `eval = 1`: §13.4 and §13.15 both fold
            // the operand through `AssignmentTargetType`, so the strict-mode ban covers
            // increment and decrement as well as assignment. Only the assignment path
            // checked it, which is why `"use strict"; eval++` was accepted
            // (`expressions/postfix-increment/eval`).
            ExprKind::Ident(ident) => {
                if self.strict && (ident.name == "eval" || ident.name == "arguments") {
                    return Err(self.error_at(
                        tfmt!("invalid assignment to '{}' in strict mode", ident.name),
                        ident.span,
                    ));
                }
                Ok(())
            }
            ExprKind::Member {
                optional: false, ..
            } => Ok(()),
            _ => Err(self.error_at("invalid increment/decrement operand", expr.span)),
        }
    }

    fn parse_lhs_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        let mut expr = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()?
        } else {
            self.parse_primary()?
        };
        let mut saw_optional = false;
        loop {
            // The position of the punctuator that follows the base expression: a
            // failed `.`, `[` or `(` is blamed on that token, not on the base.
            let op_pos = self.current.span.start;
            match self.current.kind.try_clone()? {
                TokenKind::Punct(Punct::Dot) => {
                    self.bump()?;
                    let property = self.parse_member_property()?;
                    expr = Expr::at_operator(
                        ExprKind::Member {
                            object: node(expr)?,
                            property,
                            optional: false,
                        },
                        self.span_from(start),
                        op_pos,
                    );
                }
                TokenKind::Punct(Punct::QuestionDot) => {
                    // `super?.x` and `super?.[x]` are not optional chains: the grammar's
                    // `OptionalChain` starts from a MemberExpression, and `super` only
                    // forms one through an ordinary `.`/`[]` access. A `super()` call is a
                    // CallExpression, though, so `super()?.x` is a valid optional chain on
                    // its result. Allowing the `?.` on bare `super` produced a SuperProp
                    // base the compiler later read as an ordinary property access.
                    if matches!(expr.unparen().kind, ExprKind::SuperProp) {
                        return Err(self.error_at(
                            "optional chaining cannot be used on 'super'",
                            self.current.span,
                        ));
                    }
                    saw_optional = true;
                    self.bump()?;
                    if self.at_punct(Punct::LParen) {
                        let arguments = self.parse_arguments()?;
                        expr = Expr::at_operator(
                            ExprKind::Call {
                                callee: node(expr)?,
                                arguments,
                                optional: true,
                            },
                            self.span_from(start),
                            op_pos,
                        );
                    } else if self.at_punct(Punct::LBracket) {
                        self.bump()?;
                        let index = self.parse_expression(true)?;
                        self.expect_punct(Punct::RBracket)?;
                        expr = Expr::at_operator(
                            ExprKind::Member {
                                object: node(expr)?,
                                property: MemberProp::Computed(node(index)?),
                                optional: true,
                            },
                            self.span_from(start),
                            op_pos,
                        );
                    } else {
                        let property = self.parse_member_property()?;
                        expr = Expr::at_operator(
                            ExprKind::Member {
                                object: node(expr)?,
                                property,
                                optional: true,
                            },
                            self.span_from(start),
                            op_pos,
                        );
                    }
                }
                TokenKind::Punct(Punct::LBracket) => {
                    self.bump()?;
                    let index = self.parse_expression(true)?;
                    self.expect_punct(Punct::RBracket)?;
                    expr = Expr::at_operator(
                        ExprKind::Member {
                            object: node(expr)?,
                            property: MemberProp::Computed(node(index)?),
                            optional: false,
                        },
                        self.span_from(start),
                        op_pos,
                    );
                }
                TokenKind::Punct(Punct::LParen) => {
                    // `eval(...)` — and `(eval)(...)`, which §13.3.6.1 counts as direct
                    // too, because the parentheses wrap an `IdentifierReference` — may
                    // declare `var`s in the enclosing function's variable environment.
                    // Recorded for the whole function body: see
                    // [`ast::Function::has_direct_eval`].
                    if matches!(
                        &expr.unparen().kind,
                        ExprKind::Ident(ident) if ident.name == "eval"
                    ) {
                        self.saw_direct_eval = true;
                    }
                    let arguments = self.parse_arguments()?;
                    expr = Expr::at_operator(
                        ExprKind::Call {
                            callee: node(expr)?,
                            arguments,
                            optional: false,
                        },
                        self.span_from(start),
                        op_pos,
                    );
                }
                TokenKind::Template(_) => {
                    if saw_optional || matches!(expr.unparen().kind, ExprKind::OptionalChain(_)) {
                        return Err(
                            self.error("tagged template cannot be used in an optional chain")
                        );
                    }
                    let quasi = self.parse_template(true)?;
                    expr = Expr::new(
                        ExprKind::TaggedTemplate {
                            tag: node(expr)?,
                            quasi: node(quasi)?,
                        },
                        self.span_from(start),
                    );
                }
                _ => break,
            }
        }
        if saw_optional {
            expr = Expr::new(ExprKind::OptionalChain(node(expr)?), self.span_from(start));
        }
        Ok(expr)
    }

    /// `#name`, with `#` the current token.
    ///
    /// The `#` and the name may not be separated: `class C { # x = 1 }` is
    /// `invalid first character of private name`, not a field called `x`. The reference checks
    /// it in the lexer (`parse_ident` with `is_private`, which requires an identifier-start
    /// character immediately after the `#`), so the error is reported at the `#`.
    fn parse_private_name(&mut self) -> PResult<Ident> {
        let hash = self.current.span;
        self.bump()?;
        let ident = self.expect_ident()?;
        if ident.span.start.offset != hash.end.offset {
            return Err(self.error_at("invalid first character of private name", hash));
        }
        Ok(ident)
    }

    fn parse_member_property(&mut self) -> PResult<MemberProp> {
        if self.at_punct(Punct::Hash) {
            let ident = self.parse_private_name()?;
            if !self.private.iter().any(|env| env.contains(&ident.name)) {
                // Private names are valid throughout the class body in either order, so an
                // unresolved one may simply be a forward reference. Park it and settle when
                // the body closes; with no class body at all there is nothing to defer to,
                // and the reference's message is used verbatim
                // (`js_parse_error(s, "undefined private field '#%s'")`).
                let Some(innermost) = self.private.last_mut() else {
                    return Err(self.error_at(
                        tfmt!("undefined private field '#{}'", ident.name),
                        ident.span,
                    ));
                };
                // Deferred to the *innermost* class, whose body is the one still being
                // parsed. If its own body never declares the name it bubbles outward — an
                // inner class body may legally name an outer class's private field.
                crate::error::try_push(
                    &mut innermost.pending,
                    (crate::error::try_string(&ident.name)?, ident.span),
                )?;
            }
            return Ok(MemberProp::Private(ident));
        }
        match self.current.kind.try_clone()? {
            TokenKind::Ident(name) => {
                let span = self.current.span;
                self.bump()?;
                Ok(MemberProp::Ident(Ident { name, span }))
            }
            TokenKind::Keyword(kw) => {
                let span = self.current.span;
                self.bump()?;
                Ok(MemberProp::Ident(Ident {
                    name: crate::error::try_string(kw.as_str())?,
                    span,
                }))
            }
            // After `.` or `?.` the reference says "expecting field name", not
            // "invalid property name" — it is `js_parse_error(s, "expecting field name")`
            // at the member-access site.
            _ => Err(self.error("expecting field name")),
        }
    }

    fn parse_new_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // new
        if self.at_punct(Punct::Dot) {
            self.bump()?;
            if !self.at_ident("target") {
                return Err(self.error("expecting target"));
            }
            if !self.ctx.new_target_allowed {
                return Err(self.error("new.target only allowed within functions"));
            }
            self.bump()?;
            return Ok(Expr::new(ExprKind::NewTarget, self.span_from(start)));
        }
        let mut callee = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()?
        } else {
            self.parse_primary()?
        };
        // Member accesses bind tighter than `new`, calls do not.
        loop {
            let op_pos = self.current.span.start;
            match self.current.kind.try_clone()? {
                TokenKind::Punct(Punct::Dot) => {
                    self.bump()?;
                    let property = self.parse_member_property()?;
                    callee = Expr::at_operator(
                        ExprKind::Member {
                            object: node(callee)?,
                            property,
                            optional: false,
                        },
                        self.span_from(start),
                        op_pos,
                    );
                }
                TokenKind::Punct(Punct::LBracket) => {
                    self.bump()?;
                    let index = self.parse_expression(true)?;
                    self.expect_punct(Punct::RBracket)?;
                    callee = Expr::at_operator(
                        ExprKind::Member {
                            object: node(callee)?,
                            property: MemberProp::Computed(node(index)?),
                            optional: false,
                        },
                        self.span_from(start),
                        op_pos,
                    );
                }
                TokenKind::Punct(Punct::QuestionDot) => {
                    return Err(self.error("new keyword cannot be used with an optional chain"));
                }
                // `MemberExpression : MemberExpression TemplateLiteral` binds **inside**
                // `new`: `new tag\`x\`` is `new (tag\`x\`)` — the tag runs first and the
                // constructor is whatever it returned
                // (`expressions/tagged-template/constructor-invocation`). Without this the
                // loop stopped at the backtick, `new tag` was constructed on its own, and the
                // template then tagged *that*.
                TokenKind::Template(_) => {
                    let quasi = self.parse_template(true)?;
                    callee = Expr::new(
                        ExprKind::TaggedTemplate {
                            tag: node(callee)?,
                            quasi: node(quasi)?,
                        },
                        self.span_from(start),
                    );
                }
                _ => break,
            }
        }
        if matches!(callee.unparen().kind, ExprKind::OptionalChain(_)) {
            return Err(self.error_at("cannot use 'new' with an optional chain", callee.span));
        }
        // `ImportCall` is a *CallExpression*, and `new` only reaches a `MemberExpression`
        // (`MemberExpression : new MemberExpression Arguments`), so `new import(x)` is a
        // SyntaxError. `import.meta`, by contrast, *is* a `MemberExpression`, so
        // `new import.meta()` parses and fails at run time for not being a constructor.
        //
        // The whole member chain has to be checked, not just its root: `new import('').p`
        // reaches `new` through `Member { object: ImportCall, property: p }`, and the grammar
        // cannot build that either — `. IdentifierName` needs a CallExpression on its left,
        // and a CallExpression is not a MemberExpression, so there is nothing for `new` to
        // take. Parentheses do change it: `new (import('')).p` is legal and throws at run
        // time, because a parenthesised expression *is* a PrimaryExpression.
        if let Some(import_call) = member_chain_import_call(&callee) {
            return Err(self.error_at("invalid use of 'import()'", import_call.span));
        }
        // The root check is on the callee as written, *not* through parentheses:
        // `new (import(''))` is legal because a parenthesised expression is a
        // PrimaryExpression and therefore a MemberExpression, and it fails at run time for
        // not being a constructor (`syntax/valid/new-covered-expression-is-valid`). The
        // member-chain walk above stops at a `Paren` for the same reason.
        if matches!(&callee.kind, ExprKind::ImportCall(..)) {
            return Err(self.error_at("invalid use of 'import()'", callee.span));
        }
        let arguments = if self.at_punct(Punct::LParen) {
            // `new C(...)`: a failure in the constructor call is blamed on the `(`.
            let op_pos = self.current.span.start;
            let arguments = Some(self.parse_arguments()?);
            return Ok(Expr::at_operator(
                ExprKind::New {
                    callee: node(callee)?,
                    arguments,
                },
                self.span_from(start),
                op_pos,
            ));
        } else {
            None
        };
        // `new C` with no argument list: the reference emits its position at the token
        // *after* the constructor (`emit_source_pos(s, s->token.ptr)` for "new operator on
        // an object"), not at the `new`.
        Ok(Expr::at_operator(
            ExprKind::New {
                callee: node(callee)?,
                arguments,
            },
            self.span_from(start),
            self.current.span.start,
        ))
    }

    fn parse_arguments(&mut self) -> PResult<Vec<Expr>> {
        self.expect_punct(Punct::LParen)?;
        let mut arguments = Vec::new();
        while !self.at_punct(Punct::RParen) {
            if self.at_punct(Punct::Ellipsis) {
                let start = self.current.span.start;
                self.bump()?;
                let argument = self.parse_assignment(true)?;
                crate::error::try_push(
                    &mut arguments,
                    Expr::new(ExprKind::Spread(node(argument)?), self.span_from(start)),
                )?;
            } else {
                crate::error::try_push(&mut arguments, self.parse_assignment(true)?)?;
            }
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
        }
        self.expect_punct(Punct::RParen)?;
        Ok(arguments)
    }

    /// Primary expressions.
    ///
    /// The rarely used forms are dispatched to [`Parser::parse_primary_complex`]
    /// so that this function — which sits on every nesting level — keeps a small
    /// stack frame. That directly raises how deeply a program may nest before
    /// the stack limit is hit (debug builds get ~4x more depth out of it).
    fn parse_primary(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        match self.current.kind.try_clone()? {
            TokenKind::Number(NumberLiteral::Int(value)) => {
                self.bump()?;
                Ok(Expr::new(
                    ExprKind::Number(value as f64),
                    self.span_from(start),
                ))
            }
            TokenKind::Number(NumberLiteral::Float(value)) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::Number(value), self.span_from(start)))
            }
            TokenKind::String(value) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::String(value), self.span_from(start)))
            }
            // A *contextual* keyword, so only its own spelling counts: `\u0061sync
            // function(){}` is an identifier followed by a declaration, which is a syntax
            // error rather than an async function expression.
            TokenKind::Ident(name) if name == "async" && !self.current.escaped => {
                let peek = self.peek()?;
                if matches!(peek.kind, TokenKind::Keyword(Keyword::Function))
                    && !peek.newline_before
                {
                    self.bump()?; // async
                    let func = self.parse_function(FunctionForm::Expression, true, Some(start))?;
                    return Ok(Expr::new(
                        ExprKind::Function(node(func)?),
                        self.span_from(start),
                    ));
                }
                let span = self.current.span;
                self.bump()?;
                Ok(Expr::new(ExprKind::Ident(Ident { name, span }), span))
            }
            TokenKind::Ident(name) => {
                let span = self.current.span;
                self.check_identifier(&name, span)?;
                self.check_arguments_reference(&name, span)?;
                self.bump()?;
                Ok(Expr::new(ExprKind::Ident(Ident { name, span }), span))
            }
            TokenKind::Keyword(Keyword::This) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::This, self.span_from(start)))
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::Null, self.span_from(start)))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::Bool(true), self.span_from(start)))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.bump()?;
                Ok(Expr::new(ExprKind::Bool(false), self.span_from(start)))
            }
            TokenKind::Punct(Punct::LParen) => {
                self.bump()?;
                let inner = self.parse_expression(true)?;
                self.expect_punct(Punct::RParen)?;
                Ok(Expr::new(
                    ExprKind::Paren(node(inner)?),
                    self.span_from(start),
                ))
            }
            TokenKind::Punct(Punct::Slash) | TokenKind::Punct(Punct::SlashEq) => {
                self.parse_regex_literal(start)
            }
            _ => self.parse_primary_complex(start),
        }
    }

    /// The primary expressions that need a lot of code: literals with structure,
    /// functions, classes, `import`, `super`, `#x in y`.
    #[inline(never)]
    fn parse_primary_complex(&mut self, start: Position) -> PResult<Expr> {
        match self.current.kind.try_clone()? {
            TokenKind::BigInt(literal) => {
                self.bump()?;
                Ok(Expr::new(
                    ExprKind::BigInt {
                        digits: literal.digits,
                        radix: literal.radix,
                    },
                    self.span_from(start),
                ))
            }
            TokenKind::Template(_) => {
                let template = self.parse_template(false)?;
                Ok(Expr::new(
                    ExprKind::Template(node(template)?),
                    self.span_from(start),
                ))
            }
            TokenKind::Keyword(Keyword::Function) => {
                let func = self.parse_function(FunctionForm::Expression, false, None)?;
                Ok(Expr::new(
                    ExprKind::Function(node(func)?),
                    self.span_from(start),
                ))
            }
            TokenKind::Keyword(Keyword::Class) => {
                let class = self.parse_class(true)?;
                Ok(Expr::new(
                    ExprKind::Class(node(class)?),
                    self.span_from(start),
                ))
            }
            TokenKind::Keyword(Keyword::Import) => self.parse_import_expression(),
            TokenKind::Keyword(Keyword::Super) => self.parse_super(),
            TokenKind::Punct(Punct::LBracket) => self.parse_array_literal(),
            TokenKind::Punct(Punct::LBrace) => self.parse_object_literal(),
            // `#x` is only an expression as `#x in obj`, and `in` is not available where the
            // grammar forbids it — a `for` head, for instance. The reference parses the head
            // with the `[~In]` production, so `for (#f in v;;)` fails on the `#f` itself with
            // "unexpected token in expression: '#f'" rather than somewhere later.
            TokenKind::Punct(Punct::Hash) if self.allow_in && self.private_in_min_prec <= 8 => {
                self.parse_private_in(start)
            }
            // Reached only when `in` is unavailable, so `#f` cannot start an expression here.
            // The message is the reference's, which quotes the whole private name rather than
            // the lone `#` that the token stream holds.
            TokenKind::Punct(Punct::Hash) => {
                let hash = self.current.span;
                let name = match self.peek()?.kind.try_clone()? {
                    TokenKind::Ident(name) => tfmt!("#{name}"),
                    _ => crate::error::try_string("#")?,
                };
                Err(
                    SyntaxError::new(tfmt!("unexpected token in expression: '{name}'"), hash)
                        .into(),
                )
            }
            _ => Err(self.unexpected()),
        }
    }

    /// `super` or `super(...)`.
    #[inline(never)]
    fn parse_super(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?;
        // Every error below is reported at the token *after* `super`, because the reference
        // consumes the keyword before it looks at what follows (`case TOK_SUPER:
        // next_token(s); …`) and `js_parse_error` always points at the current token. So
        // `super.x` reports the `.`, `super()` the `(`, and a bare `super` the token that
        // ends the expression.
        let after = self.current.span;
        if self.at_punct(Punct::LParen) {
            if !self.ctx.in_derived_constructor {
                return Err(self.error_at(
                    "super() is only valid in a derived class constructor",
                    after,
                ));
            }
            // A `super()` call is positioned on its `(` like any other call: the reference
            // reaches the same `emit_source_pos(op_token_ptr)` on the way to `apply`.
            let arguments = self.parse_arguments()?;
            return Ok(Expr::at_operator(
                ExprKind::SuperCall(arguments),
                self.span_from(start),
                after.start,
            ));
        }
        if !self.ctx.in_method {
            // Three messages, told apart by what follows `super`:
            //   `super` alone        -> invalid use of 'super'
            //   `super.x`, `super[x]` -> 'super' is only valid in a method
            //   `super()`            -> handled above
            // A bare `super` never reaches the member-access code, so the reference names
            // it on its own.
            let message = if self.at_punct(Punct::Dot) || self.at_punct(Punct::LBracket) {
                "'super' is only valid in a method"
            } else {
                "invalid use of 'super'"
            };
            return Err(self.error_at(message, after));
        }
        Ok(Expr::new(ExprKind::SuperProp, self.span_from(start)))
    }

    /// `#name in object`.
    #[inline(never)]
    fn parse_private_in(&mut self, start: Position) -> PResult<Expr> {
        self.bump()?;
        let ident = self.expect_ident()?;
        if !self.private.iter().any(|env| env.contains(&ident.name)) {
            return Err(self.error_at(
                tfmt!(
                    "private field '#{}' must be declared in an enclosing class",
                    ident.name
                ),
                ident.span,
            ));
        }
        if !self.at_keyword(Keyword::In) {
            return Err(self.error("expecting 'in' after a private name"));
        }
        self.bump()?;
        // `RelationalExpression : PrivateIdentifier in ShiftExpression` — the right operand is
        // a *shift* expression, so a second private-in cannot nest inside it. The reference
        // says so by rejecting `#f in #f in this` at the inner `#f`.
        if self.at_punct(Punct::Hash) {
            let hash = self.current.span;
            let name = match self.peek()?.kind.try_clone()? {
                TokenKind::Ident(name) => tfmt!("#{name}"),
                _ => crate::error::try_string("#")?,
            };
            return Err(
                SyntaxError::new(tfmt!("unexpected token in expression: '{name}'"), hash).into(),
            );
        }
        // `ShiftExpression`, exactly as the grammar says — so `#f in {} << 0` is
        // `#f in ({} << 0)`, and the object handed to the runtime is the *number* `0`,
        // which is a `TypeError` (`expressions/in/private-field-rhs-non-object`). Parsing
        // only a unary expression left the `<< 0` for the enclosing binary loop, which
        // read it as `(#f in {}) << 0` and answered `0` instead of throwing. Level 9 is
        // `<<`/`>>`/`>>>` in `binary_operator`, so 9 is where the shift group starts.
        let object = self.parse_binary(true, 9)?;
        Ok(Expr::new(
            ExprKind::PrivateIn {
                name: ident,
                object: node(object)?,
            },
            self.span_from(start),
        ))
    }

    /// A regular expression literal: the lexer produced `/` (or `/=`), so the
    /// token has to be re-scanned from that position.
    #[inline(never)]
    fn parse_regex_literal(&mut self, start: Position) -> PResult<Expr> {
        let token = self.lexer.try_re_scan_regex(self.current.span.start)?;
        self.current = token;
        let TokenKind::RegExp { pattern, flags } = self.current.kind.try_clone()? else {
            unreachable!("re_scan_regex returns a RegExp token")
        };
        // The flags are validated **here**, at parse time, not when the opcode first runs:
        // a negative test262 case calls `$DONOTEVALUATE()` and then writes `/./uv`, and an
        // engine that compiles the literal lazily reports that `Test262Error` instead of the
        // `SyntaxError` the file is about (`RegExp/prototype/unicodeSets/uv-flags`).
        //
        // Only the flags are checked here. The pattern body is the regexp crate's grammar, and
        // the parser has no dependency on it; a malformed body still throws when the literal
        // is first evaluated, which is what `/a{/u` and friends rely on.
        let mut seen = 0u8;
        for flag in flags.chars() {
            let bit = match flag {
                'g' => 1 << 0,
                'i' => 1 << 1,
                'm' => 1 << 2,
                's' => 1 << 3,
                'y' => 1 << 4,
                'u' => 1 << 5,
                'd' => 1 << 6,
                'v' => 1 << 7,
                _ => {
                    return Err(SyntaxError::new(
                        "invalid regular expression flags",
                        self.current.span,
                    )
                    .into());
                }
            };
            if seen & bit != 0 {
                return Err(SyntaxError::new(
                    "duplicate regular expression flag",
                    self.current.span,
                )
                .into());
            }
            seen |= bit;
        }
        // `u` and `v` are two dialects of one strict grammar, so a pattern cannot ask for both.
        if seen & (1 << 5) != 0 && seen & (1 << 7) != 0 {
            return Err(
                SyntaxError::new("invalid regular expression flags", self.current.span).into(),
            );
        }
        if seen & ((1 << 5) | (1 << 7)) != 0 {
            crate::error::try_push(
                &mut self.regex_literal_spans,
                (self.current.span.start.offset, self.current.span.end.offset),
            )?;
        }
        self.bump()?;
        Ok(Expr::new(
            ExprKind::RegExp { pattern, flags },
            self.span_from(start),
        ))
    }

    fn parse_import_expression(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.bump()?; // import
        if self.at_punct(Punct::Dot) {
            self.bump()?;
            // `import.meta`, and the proposal-only `import.defer(…)` / `import.source(…)`.
            //
            // The two proposals spell theirs as a *call*, so the name is followed by `(`
            // and nothing else: `typeof import.defer` and `import.source.UNKNOWN` are
            // SyntaxErrors, and the paren below is what produces that message rather than
            // silently parsing a property read on a value that does not exist.
            //
            // They are expressions, not `import.meta`, so script code may use them — the
            // module-only restriction is on `meta` alone and is checked below.
            let phase = if self.at_ident("defer") {
                Some(ImportPhase::Defer)
            } else if self.at_ident("source") {
                Some(ImportPhase::Source)
            } else {
                None
            };
            if let Some(phase) = phase {
                self.bump()?;
                if !self.at_punct(Punct::LParen) {
                    return Err(self.unexpected());
                }
                self.bump()?;
                // `import.defer ( AssignmentExpression )` — exactly one argument, so the
                // parenthesised form takes no comma and no spread. A spread is rejected by
                // naming it, because `bump`ping past `...` would parse the array as the
                // specifier and accept a form the grammar does not have.
                if self.at_punct(Punct::Ellipsis) {
                    return Err(self.error("import.defer takes no spread argument"));
                }
                let specifier = self.parse_assignment(true)?;
                self.expect_punct(Punct::RParen)?;
                return Ok(Expr::new(
                    ExprKind::ImportCall(node(specifier)?, None, phase),
                    self.span_from(start),
                ));
            }
            if !self.module {
                return Err(self.error_at(
                    "import.meta only valid in module code",
                    self.span_from(start),
                ));
            }
            if !self.at_ident("meta") {
                return Err(self.error("expecting 'meta' after 'import.'"));
            }
            self.bump()?;
            return Ok(Expr::new(ExprKind::ImportMeta, self.span_from(start)));
        }
        if self.at_punct(Punct::LParen) {
            self.bump()?;
            let specifier = self.parse_assignment(true)?;
            // The grammar has two forms and both allow a trailing comma:
            //
            //     ImportCall : import ( AssignmentExpression ,opt )
            //                  import ( AssignmentExpression , AssignmentExpression ,opt )
            //
            // The second argument is the import-attributes bag (`import(x, { with: … })`).
            // It stays in the tree: §13.3.10.1 step 4 says the options expression is
            // evaluated and its value read, so its side effects are observable even though
            // this loader reads no attributes. Rejecting the syntax outright is what turned
            // a legal `import(x,)` into a SyntaxError.
            let mut options = None;
            if self.at_punct(Punct::Comma) {
                self.bump()?;
                if !self.at_punct(Punct::RParen) {
                    options = Some(node(self.parse_assignment(true)?)?);
                    if self.at_punct(Punct::Comma) {
                        self.bump()?;
                    }
                }
            }
            self.expect_punct(Punct::RParen)?;
            return Ok(Expr::new(
                ExprKind::ImportCall(node(specifier)?, options, ImportPhase::Evaluation),
                self.span_from(start),
            ));
        }
        Err(self.unexpected())
    }

    fn parse_array_literal(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBracket)?;
        let mut elements = Vec::new();
        // Whether the comma just consumed came after a spread *and* closed the literal,
        // which is `[...x,]` — legal as a literal, an early error as a pattern.
        let mut spread_comma_closed = false;
        while !self.at_punct(Punct::RBracket) {
            if self.at_punct(Punct::Comma) {
                self.bump()?;
                crate::error::try_push(&mut elements, None)?;
                spread_comma_closed = false;
                continue;
            }
            let spread = self.at_punct(Punct::Ellipsis);
            if spread {
                let spread_start = self.current.span.start;
                self.bump()?;
                let argument = self.parse_assignment(true)?;
                crate::error::try_push(
                    &mut elements,
                    Some(ArrayElement::Spread(node(Expr::new(
                        ExprKind::Spread(node(argument)?),
                        self.span_from(spread_start),
                    ))?)),
                )?;
            } else {
                let expr = self.parse_assignment(true)?;
                crate::error::try_push(&mut elements, Some(ArrayElement::Expr(node(expr)?)))?;
            }
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
            spread_comma_closed = spread && self.at_punct(Punct::RBracket);
        }
        self.expect_punct(Punct::RBracket)?;
        let span = self.span_from(start);
        if spread_comma_closed {
            crate::error::try_push(&mut self.spread_trailing_comma, span)?;
        }
        Ok(Expr::new(ExprKind::Array { elements }, span))
    }

    fn parse_object_literal(&mut self) -> PResult<Expr> {
        let start = self.current.span.start;
        self.expect_punct(Punct::LBrace)?;
        let mut properties: Vec<ObjectProperty> = Vec::new();
        let mut proto_count = 0;
        let mut spread_comma_closed = false;
        while !self.at_punct(Punct::RBrace) {
            let property_start = self.current.span.start;
            if self.at_punct(Punct::Ellipsis) {
                self.bump()?;
                let argument = self.parse_assignment(true)?;
                crate::error::try_push(&mut properties, ObjectProperty::Spread(node(argument)?))?;
            } else {
                let mut is_async = false;
                let mut is_generator = false;
                let mut accessor: Option<MethodKind> = None;
                if self.at_ident("async") {
                    let peek = self.peek()?;
                    let is_modifier = !matches!(
                        peek.kind,
                        TokenKind::Punct(Punct::LParen)
                            | TokenKind::Punct(Punct::Colon)
                            | TokenKind::Punct(Punct::Comma)
                            | TokenKind::Punct(Punct::RBrace)
                            | TokenKind::Punct(Punct::Eq)
                    ) && !peek.newline_before;
                    if is_modifier {
                        self.bump()?;
                        is_async = true;
                    }
                }
                if self.at_punct(Punct::Star) {
                    self.bump()?;
                    is_generator = true;
                }
                if accessor.is_none() && (self.at_ident("get") || self.at_ident("set")) {
                    let is_get = self.at_ident("get");
                    let peek = self.peek()?;
                    if is_property_key_start(&peek.kind) {
                        self.bump()?;
                        accessor = Some(if is_get {
                            MethodKind::Get
                        } else {
                            MethodKind::Set
                        });
                    }
                }
                let key_token = self.current.kind.try_clone()?;
                let key = self.parse_property_key()?;
                let is_computed = matches!(key, PropName::Computed(_));
                if self.at_punct(Punct::LParen) {
                    let saved = self.ctx;
                    self.ctx = FnCtx {
                        in_function: true,
                        new_target_allowed: true,
                        in_generator: is_generator,
                        in_async: is_async,
                        in_method: true,
                        in_derived_constructor: false,
                        in_static_block: false,
                        arguments_allowed: true,
                    };
                    let saved_top = self.top_level;
                    self.top_level = false;
                    let saved_eval = std::mem::replace(&mut self.saw_direct_eval, false);
                    let func_result = (|| -> PResult<Function> {
                        let params = self.parse_formal_parameters()?;
                        let (params, params_span, body, strict) =
                            self.parse_function_body(params, true)?;
                        Ok(Function {
                            name: None,
                            params,
                            body,
                            is_async,
                            is_generator,
                            strict,
                            is_arrow: false,
                            has_direct_eval: false,
                            span: self.span_from(property_start),
                            params_span,
                            source_span: None,
                        })
                    })();
                    let has_direct_eval = std::mem::replace(&mut self.saw_direct_eval, saved_eval);
                    self.ctx = saved;
                    self.top_level = saved_top;
                    let mut func = func_result?;
                    func.has_direct_eval = has_direct_eval;
                    let kind = match accessor {
                        Some(kind) => {
                            if is_generator || is_async {
                                return Err(self.error_at(
                                    "accessors may not be generators or async",
                                    func.span,
                                ));
                            }
                            if kind == MethodKind::Get && !func.params.is_empty() {
                                return Err(self.error_at(
                                    "invalid number of arguments for getter or setter",
                                    func.span,
                                ));
                            }
                            if kind == MethodKind::Set
                                && (func.params.len() != 1
                                    || matches!(
                                        func.params[0].unparen_kind(),
                                        PatternKind::Rest(_)
                                    ))
                            {
                                return Err(self.error_at(
                                    "invalid number of arguments for getter or setter",
                                    func.span,
                                ));
                            }
                            match kind {
                                MethodKind::Get => PropertyKind::Get,
                                MethodKind::Set => PropertyKind::Set,
                                MethodKind::Method | MethodKind::Constructor => {
                                    PropertyKind::Method
                                }
                            }
                        }
                        None => PropertyKind::Method,
                    };
                    let span = self.span_from(property_start);
                    crate::error::try_push(
                        &mut properties,
                        ObjectProperty::Property {
                            key,
                            value: node(Expr::new(ExprKind::Function(node(func)?), span))?,
                            kind,
                            shorthand: false,
                            span,
                        },
                    )?;
                } else if is_async || is_generator || accessor.is_some() {
                    // `{* foo}`, `{async foo}`, `{get foo}`, `{set foo}`: the modifier was
                    // consumed but no `( … ) { … }` followed, so this is not a property
                    // definition at all. Without this they parsed as an ordinary shorthand
                    // and then failed at run time as an undefined name, where the spec makes
                    // them early errors (`prop-def-invalid-star-prefix`,
                    // `prop-def-invalid-async-prefix`).
                    return Err(
                        self.error_at("invalid property name", self.span_from(property_start))
                    );
                } else if self.eat_punct(Punct::Colon)? {
                    let value = self.parse_assignment(true)?;
                    if !is_computed
                        && let Some(PropKeyRef::Str(name)) = key.static_name()
                        && name == "__proto__"
                    {
                        proto_count += 1;
                        if proto_count > 1 {
                            // Not decided here: this brace form may still turn out to be
                            // an `ObjectAssignmentPattern`, where the Annex B early error
                            // does not apply. `expr_to_pattern` reports it if the literal
                            // stays a literal.
                            let proto_span = self.span_from(property_start);
                            crate::error::try_push(&mut self.duplicate_protos, proto_span)?;
                        }
                    }
                    crate::error::try_push(
                        &mut properties,
                        ObjectProperty::Property {
                            key,
                            value: node(value)?,
                            kind: PropertyKind::Value,
                            shorthand: false,
                            span: self.span_from(property_start),
                        },
                    )?;
                } else {
                    // Shorthand `{a}` / `{a = 1}` (the latter only inside a
                    // destructuring pattern).
                    if !matches!(key_token, TokenKind::Ident(_)) {
                        return Err(self.error_at(
                            "expecting ':' after a property name",
                            self.span_from(property_start),
                        ));
                    }
                    let PropName::Literal(PropKey::Str(name)) = &key else {
                        return Err(self.error("expecting ':' after a property name"));
                    };
                    let ident_span = self.span_from(property_start);
                    let ident = Ident {
                        // A shorthand `{"\uD800" as a name}` is not a thing: a binding name
                        // is an identifier, so this path is only reached for text that is
                        // already valid; the lossy conversion cannot lose anything here.
                        name: crate::error::try_lossy(name)?,
                        span: ident_span,
                    };
                    self.check_identifier(&ident.name, ident.span)?;
                    let mut value =
                        Expr::new(ExprKind::Ident(try_clone_ident(&ident)?), ident_span);
                    if self.at_punct(Punct::Eq) {
                        // CoverInitializedName: only legal once the object turns
                        // out to be a destructuring pattern.
                        crate::error::try_push(&mut self.cover_inits, ident_span)?;
                        self.bump()?;
                        let default = self.parse_assignment(true)?;
                        let target = Pattern::new(PatternKind::Ident(ident), ident_span);
                        value = Expr::new(
                            ExprKind::Assign {
                                op: AssignOp::Assign,
                                target: node(target)?,
                                value: node(default)?,
                            },
                            ident_span,
                        );
                    }
                    crate::error::try_push(
                        &mut properties,
                        ObjectProperty::Property {
                            key,
                            value: node(value)?,
                            kind: PropertyKind::Value,
                            shorthand: true,
                            span: ident_span,
                        },
                    )?;
                }
            }
            // `{…, …}` — whether the property just pushed was a spread is what decides
            // whether the comma that closed the literal is the illegal one.
            let spread = matches!(properties.last(), Some(ObjectProperty::Spread(_)));
            if !self.eat_punct(Punct::Comma)? {
                break;
            }
            spread_comma_closed = spread && self.at_punct(Punct::RBrace);
        }
        self.expect_punct(Punct::RBrace)?;
        let span = self.span_from(start);
        if spread_comma_closed {
            crate::error::try_push(&mut self.spread_trailing_comma, span)?;
        }
        Ok(Expr::new(ExprKind::Object(properties), span))
    }

    /// A template literal, tagged or not.
    ///
    /// The difference is the whole of the escape rules. §12.9.6.1 `TemplateCharacters`
    /// admits a `NotEscapeSequence`, whose `TV` is **empty** and whose `TRV` is the source
    /// text — so a tagged template may contain `\01`, `\8` or `\u{110000}` and reports
    /// `cooked` as `undefined`. Untagged, `TemplateCharacters` has no such production and
    /// those are `SyntaxError`s. The lexer already records `cooked: None` for exactly this
    /// case (it cannot know which it is scanning), so the judgement belongs here.
    fn parse_template(&mut self, tagged: bool) -> PResult<TemplateLiteral> {
        let mut quasis = Vec::new();
        let mut expressions = Vec::new();
        loop {
            let (cooked, raw, kind) = match self.current.kind.try_clone()? {
                TokenKind::Template(chunk) => (chunk.cooked, chunk.raw, chunk.kind),
                _ => return Err(self.error("expecting a template literal")),
            };
            let tail = matches!(kind, TemplateKind::NoSubstitution | TemplateKind::Tail);
            if cooked.is_none() && !tagged {
                return Err(self.error("malformed escape sequence in template literal"));
            }
            crate::error::try_push(&mut quasis, TemplateChunk { cooked, raw, tail })?;
            if tail {
                self.bump()?;
                break;
            }
            self.bump()?; // move to the first token of the substitution
            let expr = self.parse_expression(true)?;
            crate::error::try_push(&mut expressions, expr)?;
            if !self.at_punct(Punct::RBrace) {
                return Err(self.error("expecting '}' in a template substitution"));
            }
            let brace = self.current.span.start;
            let token = self.lexer.try_re_scan_template_continue(brace)?;
            self.current = token;
        }
        Ok(TemplateLiteral {
            quasis,
            expressions,
        })
    }
}

/// The decimal spelling of a BigInt literal's digits, for use as a property name.
///
/// Schoolbook multiply-and-add over a decimal digit string: a literal may be far larger
/// than any integer type here, and exactness is the whole point of the key being a BigInt.
fn bigint_key_text(digits: &str, radix: u32) -> PResult<String> {
    if radix == 10 {
        // `0123n` is not a BigInt literal (leading zeros are refused by the scanner), so
        // the digits are already in their canonical form.
        return crate::error::try_string(digits);
    }
    // Little-endian decimal digits, so that multiplying by the radix is a single pass.
    let mut value: Vec<u8> = Vec::new();
    crate::error::try_push(&mut value, 0u8)?;
    for c in digits.chars() {
        let digit = c.to_digit(radix).expect("the scanner validated the radix");
        let mut carry = digit;
        for slot in value.iter_mut() {
            let product = u32::from(*slot) * radix + carry;
            *slot = (product % 10) as u8;
            carry = product / 10;
        }
        while carry > 0 {
            crate::error::try_push(&mut value, (carry % 10) as u8)?;
            carry /= 10;
        }
    }
    let mut out = String::new();
    out.try_reserve_exact(value.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    for digit in value.iter().rev() {
        out.push(char::from(b'0' + digit));
    }
    Ok(out)
}

/// Which kind of function is being parsed (affects whether a name is required).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FunctionForm {
    Declaration,
    Expression,
}

/// Names of the parameters that participate in declaration-conflict checks.
///
/// Engines only check *simple* (identifier) parameters against the body's
/// lexical declarations: `function f(a) { let a; }` is an early error, but
/// `function f({a}) { let a; }` is not (QuickJS behaves the same way, so this
/// deliberately follows the reference rather than ES2025 §10.2.1).
/// Whether this parameter is a bare identifier, as opposed to a pattern.
fn is_plain_identifier(param: &Pattern) -> bool {
    matches!(param.unparen_kind(), PatternKind::Ident(_))
}

/// Every name `param` binds, in binding order, tagged with whether it sits inside a
/// destructuring pattern.
///
/// A rest parameter is a pattern only when its target is: `...a` binds like a plain name,
/// while `...[a]` does not.
fn parameter_bindings(param: &Pattern) -> PResult<Vec<(String, Span, bool)>> {
    fn walk(
        pattern: &Pattern,
        in_pattern: bool,
        out: &mut Vec<(String, Span, bool)>,
    ) -> PResult<()> {
        match &pattern.kind {
            PatternKind::Ident(ident) => crate::error::try_push(
                out,
                (
                    crate::error::try_string(&ident.name)?,
                    ident.span,
                    in_pattern,
                ),
            )?,
            PatternKind::Assign { target, default } => {
                walk(target, in_pattern, out)?;
                // A default's own expression can bind nothing, so only the target is walked.
                let _ = default;
            }
            PatternKind::Rest(target) => walk(target, !is_plain_identifier(target), out)?,
            PatternKind::Array { .. } | PatternKind::Object { .. } => {
                let mut names = Vec::new();
                pattern.try_bound_names(&mut names)?;
                for name in names {
                    crate::error::try_push(out, (name.name, name.span, true))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut out = Vec::new();
    let in_pattern = !is_plain_identifier(param);
    walk(param, in_pattern, &mut out)?;
    // A pattern's own walk above already flagged its names; a plain identifier or a
    // defaulted one goes through `walk` directly.
    if out.is_empty() {
        let mut names = Vec::new();
        param.try_bound_names(&mut names)?;
        for name in names {
            crate::error::try_push(&mut out, (name.name, name.span, false))?;
        }
    }
    Ok(out)
}

/// Whether any binding in `pattern` carries a default value.
///
/// This is the closest stand-in we have for the reference's lookahead: it scans the
/// parenthesised parameter text for an `=` (`SKIP_HAS_ASSIGNMENT`) *before* parsing it, and
/// that flag decides which of the two duplicate-name messages a later conflict gets.
fn pattern_has_default(pattern: &Pattern) -> bool {
    let element = |element: &Option<PatternElement>| {
        element.as_ref().is_some_and(|element| match element {
            PatternElement::Pattern(inner) => pattern_has_default(inner),
            PatternElement::Property { value, .. } => pattern_has_default(value),
        })
    };
    let rest = |rest: &Option<Node<RestElement>>| {
        rest.as_ref().is_some_and(|rest| match &**rest {
            RestElement::Pattern(inner) => pattern_has_default(inner),
            RestElement::Member(_) => false,
        })
    };
    match &pattern.kind {
        PatternKind::Assign { .. } => true,
        PatternKind::Array {
            elements,
            rest: tail,
        } => elements.iter().any(element) || rest(tail),
        PatternKind::Object {
            properties,
            rest: tail,
        } => properties.iter().any(element) || rest(tail),
        PatternKind::Rest(target) => pattern_has_default(target),
        _ => false,
    }
}

fn simple_parameter_names(params: &[Pattern]) -> PResult<Vec<String>> {
    // The reference treats a parameter that is a bare identifier, a defaulted
    // identifier (`a = 0`) or a rest identifier (`...a`) as a simple parameter for
    // the body's lexical-redeclaration check, but not names reached through a
    // destructuring pattern. Keeping that shape matters: it rejects
    // `function f(a = 0) { let a; }` while accepting
    // `function f({a}) { let a; }`, which is what the reference does.
    let mut out = Vec::new();
    for param in params {
        let name = match &param.kind {
            PatternKind::Ident(id) => Some(&id.name),
            PatternKind::Assign { target, .. } | PatternKind::Rest(target) => match &target.kind {
                PatternKind::Ident(id) => Some(&id.name),
                _ => None,
            },
            _ => None,
        };
        if let Some(name) = name {
            crate::error::try_push(&mut out, crate::error::try_string(name)?)?;
        }
    }
    Ok(out)
}

/// Collect the names a top-level module item declares, for the exported-name
/// check.
fn collect_module_binding(stmt: &Stmt, out: &mut Vec<String>) -> PResult<()> {
    match &stmt.kind {
        StmtKind::VarDecl(decl) => {
            // A `using` declaration's binding is a lexical binding of the module's own
            // scope, so `export { it }` is legal — §16.2.3.1 asks only that the local name
            // resolve, and nothing excludes `using`.
            //
            // Excluding it made `export { resource }` of a top-level `using` a
            // `SyntaxError` (`using/initializer-disposed-at-end-of-imported-module`). The
            // reference rejects it too — explicit resource management is newer than that
            // build — so this is a case where the spec and the oracle disagree and the
            // spec, which is what test262 measures, wins.
            for declarator in &decl.declarators {
                let mut names = Vec::new();
                declarator.target.try_bound_names(&mut names)?;
                for name in names {
                    crate::error::try_push(out, name.name)?;
                }
            }
        }
        StmtKind::FuncDecl(func) => {
            if let Some(name) = &func.name {
                crate::error::try_push(out, crate::error::try_string(&name.name)?)?;
            }
        }
        StmtKind::ClassDecl(class) => {
            if let Some(name) = &class.name {
                crate::error::try_push(out, crate::error::try_string(&name.name)?)?;
            }
        }
        StmtKind::Import(decl) => {
            for specifier in &decl.specifiers {
                match specifier {
                    ImportSpecifier::Default(id) => {
                        crate::error::try_push(out, crate::error::try_string(&id.name)?)?
                    }
                    ImportSpecifier::Namespace(id) => {
                        crate::error::try_push(out, crate::error::try_string(&id.name)?)?
                    }
                    ImportSpecifier::Named { local, .. } => {
                        crate::error::try_push(out, crate::error::try_string(&local.name)?)?
                    }
                }
            }
        }
        StmtKind::Export(decl) => match &decl.kind {
            ExportKind::Declaration(inner) => collect_module_binding(inner, out)?,
            ExportKind::Default(expr) => match &expr.unparen().kind {
                ExprKind::Function(func) => {
                    if let Some(name) = &func.name {
                        crate::error::try_push(out, crate::error::try_string(&name.name)?)?;
                    }
                }
                ExprKind::Class(class) => {
                    if let Some(name) = &class.name {
                        crate::error::try_push(out, crate::error::try_string(&name.name)?)?;
                    }
                }
                _ => {}
            },
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

/// Whether `inner` is fully inside `outer` (byte offset comparison only).
fn span_contains(outer: Span, inner: Span) -> bool {
    inner.start.offset >= outer.start.offset && inner.end.offset <= outer.end.offset
}

fn is_property_key_start(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::Keyword(_)
            | TokenKind::String(_)
            | TokenKind::Number(_)
            | TokenKind::BigInt(_)
            | TokenKind::Punct(Punct::LBracket)
            | TokenKind::Punct(Punct::Hash)
    )
}

/// A binary operator with its precedence, as consumed by [`Parser::parse_binary`].
#[derive(Debug, Clone, Copy)]
enum BinOp {
    Binary(BinaryOp),
    Logical(LogicalOp),
}

impl BinOp {
    fn is_right_associative(self) -> bool {
        matches!(self, BinOp::Binary(BinaryOp::Pow))
    }
}

fn binary_operator(kind: &TokenKind, allow_in: bool) -> Option<(u8, BinOp)> {
    use BinaryOp as B;
    use LogicalOp as L;
    let result = match kind {
        TokenKind::Punct(Punct::QuestionQuestion) => (1, BinOp::Logical(L::Coalesce)),
        TokenKind::Punct(Punct::PipePipe) => (2, BinOp::Logical(L::Or)),
        TokenKind::Punct(Punct::AmpAmp) => (3, BinOp::Logical(L::And)),
        TokenKind::Punct(Punct::Pipe) => (4, BinOp::Binary(B::BitOr)),
        TokenKind::Punct(Punct::Caret) => (5, BinOp::Binary(B::BitXor)),
        TokenKind::Punct(Punct::Amp) => (6, BinOp::Binary(B::BitAnd)),
        TokenKind::Punct(Punct::EqEq) => (7, BinOp::Binary(B::Eq)),
        TokenKind::Punct(Punct::NotEq) => (7, BinOp::Binary(B::NotEq)),
        TokenKind::Punct(Punct::EqEqEq) => (7, BinOp::Binary(B::StrictEq)),
        TokenKind::Punct(Punct::NotEqEq) => (7, BinOp::Binary(B::StrictNotEq)),
        TokenKind::Punct(Punct::Lt) => (8, BinOp::Binary(B::Lt)),
        TokenKind::Punct(Punct::LtEq) => (8, BinOp::Binary(B::LtEq)),
        TokenKind::Punct(Punct::Gt) => (8, BinOp::Binary(B::Gt)),
        TokenKind::Punct(Punct::GtEq) => (8, BinOp::Binary(B::GtEq)),
        TokenKind::Keyword(Keyword::Instanceof) => (8, BinOp::Binary(B::Instanceof)),
        TokenKind::Keyword(Keyword::In) if allow_in => (8, BinOp::Binary(B::In)),
        TokenKind::Punct(Punct::Shl) => (9, BinOp::Binary(B::Shl)),
        TokenKind::Punct(Punct::Shr) => (9, BinOp::Binary(B::Shr)),
        TokenKind::Punct(Punct::UShr) => (9, BinOp::Binary(B::UShr)),
        TokenKind::Punct(Punct::Plus) => (10, BinOp::Binary(B::Add)),
        TokenKind::Punct(Punct::Minus) => (10, BinOp::Binary(B::Sub)),
        TokenKind::Punct(Punct::Star) => (11, BinOp::Binary(B::Mul)),
        TokenKind::Punct(Punct::Slash) => (11, BinOp::Binary(B::Div)),
        TokenKind::Punct(Punct::Percent) => (11, BinOp::Binary(B::Mod)),
        TokenKind::Punct(Punct::StarStar) => (12, BinOp::Binary(B::Pow)),
        _ => return None,
    };
    Some(result)
}

fn build_binary(op: BinOp, left: Expr, right: Expr, span: Span, op_pos: Position) -> PResult<Expr> {
    match op {
        BinOp::Binary(op) => Ok(Expr::at_operator(
            ExprKind::Binary {
                op,
                left: node(left)?,
                right: node(right)?,
            },
            span,
            op_pos,
        )),
        BinOp::Logical(op) => {
            // `??` may not be mixed with `&&`/`||` without parentheses.
            // A parenthesised operand is visibly a different production, so the
            // check must look at the raw node, not through `Paren`.
            let mixes = |expr: &Expr, op: LogicalOp| {
                matches!(&expr.kind, ExprKind::Logical { op: inner, .. }
                    if (op == LogicalOp::Coalesce) != (*inner == LogicalOp::Coalesce))
            };
            if mixes(&left, op) || mixes(&right, op) {
                return Err(SyntaxError::new(
                    // The reference has no quotes in this one; the parenthesised form is the only
                    // way to write it, which the message states rather than implies.
                    "cannot mix ?? with && or ||",
                    span,
                )
                .into());
            }
            Ok(Expr::at_operator(
                ExprKind::Logical {
                    op,
                    left: node(left)?,
                    right: node(right)?,
                },
                span,
                op_pos,
            ))
        }
    }
}

/// Rebuild an expression from a pattern (used when a pattern has to go back
/// through [`Parser::expr_to_pattern`], e.g. `{a: [b = 1]}`).
fn pattern_to_expr(pattern: Pattern, span: Span) -> PResult<Expr> {
    Ok(match pattern.kind {
        PatternKind::Ident(ident) => Expr::new(ExprKind::Ident(ident), span),
        PatternKind::Assign { target, default } => Expr::new(
            ExprKind::Assign {
                op: AssignOp::Assign,
                target,
                value: default,
            },
            span,
        ),
        // A member target only ever reaches here by way of the cover grammar: `[o.p = 1]`
        // is parsed as an assignment whose target is already a pattern, and re-reading it
        // as an expression has to give the member back rather than a placeholder.
        PatternKind::Member(member) => {
            let MemberPattern {
                object,
                property,
                span,
                op_pos,
            } = member.into_inner();
            Expr {
                kind: ExprKind::Member {
                    object,
                    property,
                    optional: false,
                },
                span,
                op_pos,
            }
        }
        PatternKind::Object { properties, rest } => {
            let mut out = Vec::new();
            for element in properties {
                match element {
                    Some(PatternElement::Property {
                        key,
                        value,
                        shorthand,
                        span: _,
                    }) => {
                        let span = value.span;
                        crate::error::try_push(
                            &mut out,
                            ObjectProperty::Property {
                                key,
                                value: node(pattern_to_expr(value, span)?)?,
                                kind: PropertyKind::Value,
                                shorthand,
                                span,
                            },
                        )?;
                    }
                    // An object pattern's elements are always properties; a bare pattern
                    // here would be a malformed AST, and dropping it is the safe reading.
                    None | Some(PatternElement::Pattern(_)) => {}
                }
            }
            if let Some(rest) = rest
                && let RestElement::Pattern(pattern) = rest.into_inner()
            {
                let span = pattern.span;
                crate::error::try_push(
                    &mut out,
                    ObjectProperty::Spread(node(pattern_to_expr(pattern, span)?)?),
                )?;
            }
            Expr::new(ExprKind::Object(out), span)
        }
        PatternKind::Array { elements, rest } => {
            let mut out = Vec::new();
            for element in elements {
                match element {
                    Some(PatternElement::Pattern(pattern)) => {
                        let span = pattern.span;
                        crate::error::try_push(
                            &mut out,
                            Some(ArrayElement::Expr(node(pattern_to_expr(pattern, span)?)?)),
                        )?;
                    }
                    Some(PatternElement::Property { .. }) | None => {
                        crate::error::try_push(&mut out, None)?
                    }
                }
            }
            if let Some(rest) = rest {
                let RestElement::Pattern(pattern) = rest.into_inner() else {
                    return Ok(Expr::new(ExprKind::Null, span));
                };
                let span = pattern.span;
                crate::error::try_push(
                    &mut out,
                    Some(ArrayElement::Spread(node(pattern_to_expr(pattern, span)?)?)),
                )?;
            }
            Expr::new(ExprKind::Array { elements: out }, span)
        }
        _ => Expr::new(ExprKind::Null, span),
    })
}

impl Pattern {
    /// Pattern kind, ignoring `Paren` wrappers (patterns never have any, but
    /// this keeps call sites uniform with [`Expr::unparen`]).
    fn unparen_kind(&self) -> &PatternKind {
        &self.kind
    }
}

/// Whether this `delete` operand ultimately names a private member.
///
/// Whether this `delete` operand ultimately names a private member.
///
/// §13.5.1.1: `delete` may not be applied to a `MemberExpression : MemberExpression.PrivateName`
/// or a `CallExpression : CallExpression.PrivateName`, and the rule re-applies to a
/// parenthesised phrase. So the walk goes through parentheses and through a call's callee, and
/// stops everywhere else — including a sequence, because `delete (0, o.#x)` parenthesises
/// `0, o.#x`, and that phrase in place of the operand is `delete 0, o.#x`, which is legal. The
/// reference agrees: it accepts that one and rejects `delete (g().#x)`.
/// The `import()` call an unparenthesised member chain bottoms out at, if there is one.
///
/// `new` needs a `MemberExpression`, and `import()` is a `CallExpression`, so every shape
/// where `new` takes an `import()` through member access is a SyntaxError — `new
/// import('').p` and `new import('')['p']` as much as `new import('')`. The walk stops at a
/// `Paren`, because `(import(''))` *is* a PrimaryExpression and therefore a MemberExpression:
/// `new (import('')).p` is legal and throws at run time for not being a constructor.
fn member_chain_import_call(expr: &Expr) -> Option<&Expr> {
    match &expr.kind {
        ExprKind::ImportCall(..) => Some(expr),
        ExprKind::Member { object, .. } => member_chain_import_call(object),
        // A parenthesised expression, a call or anything else is not a member chain.
        _ => None,
    }
}

fn deletes_a_private_member(expr: &Expr) -> bool {
    match &expr.unparen().kind {
        ExprKind::Member { property, .. } => matches!(property, MemberProp::Private(_)),
        ExprKind::Call { callee, .. } => deletes_a_private_member(callee),
        _ => false,
    }
}

/// A string that has to be a `&str` — a module specifier or an import attribute.
///
/// These reach the loader and the filesystem, neither of which can do anything with an
/// unpaired surrogate, so the lossy conversion is the honest one: it is what a path
/// encoding would do anyway. Every *other* cooked string in the tree keeps the surrogate,
/// because the language can observe it there.
fn as_specifier(value: &Wtf8) -> PResult<String> {
    crate::error::try_lossy(value)
}
