//! The bytecode compiler.
//!
//! Compilation is a single walk over the AST that emits *symbolic* instructions
//! (jump targets are label ids, variable references are names), followed by a
//! resolution pass that turns them into final bytecode. Splitting it this way
//! keeps the emitter readable: nothing has to know slot indices or byte offsets
//! while it is still discovering them.
//!
//! Variable resolution follows the reference implementation's model:
//!
//! * every function has a flat table of arguments and locals;
//! * block scopes form a chain through [`VarDef::scope_next`], which is what makes
//!   `let`/`const` bindings visible only inside their block and lets the runtime
//!   put them back into the temporal dead zone on entry;
//! * a name that is not in the current function is looked up in the enclosing
//!   ones; if found, the variable is marked captured and reached through a
//!   closure reference;
//! * a name found nowhere is a global, reached through a closure entry as well.
//!
//! Emission order and instruction choice deliberately mirror `quickjs.c`: the
//! differential test compares disassembly with the reference opcode by opcode, so
//! an unnecessary `dup` or a differently chosen short form shows up immediately.

use crate::alloc::TryClone;
use crate::bytecode::LineCol;
use crate::bytecode::{
    ANONYMOUS_BINDING, Atom, ClosureType, ClosureVar, Constant, EvalPrivate, EvalPrivateKind,
    EvalSite, EvalVisible, ExportEntry, Function as CompiledFunction, FunctionKind, ImportEntry,
    ModuleMeta, ModuleRequest, VarDef, VarKind,
};
use crate::disasm;
use crate::opcode::Opcode;
use js_parse::Position;
use js_parse::Span;
use js_parse::SyntaxError;
use js_parse::Wtf8;
use js_parse::ast::{self, *};
use js_parse::{PResult, ParseFail};
use std::collections::{HashMap, HashSet};

/// A compile-time `SyntaxError` in the fallible path.
#[inline(never)]
fn fail(message: &str, span: Span) -> ParseFail {
    ParseFail::Syntax(Box::new(SyntaxError::new(message, span)))
}

/// Abort the way a raw `Vec::push` / `Box::new` would have, for the total public API.
///
/// The promised entry points (`compile_script`, `compile_module`, `Compiler::compile`, …)
/// keep their `Result<_, SyntaxError>` signatures, so a refusal from the internal fallible
/// path turns into the historical `handle_alloc_error`; the hidden `*_fallible` entry points
/// report `ParseFail::OutOfMemory` so the engine can raise its catchable `InternalError`.
pub(crate) fn abort_on_alloc_failure<T>(result: PResult<T>) -> Result<T, SyntaxError> {
    match result {
        Ok(value) => Ok(value),
        Err(ParseFail::Syntax(error)) => Err(*error),
        Err(ParseFail::OutOfMemory) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<u64>())
        }
    }
}

/// A label id, local to the function being compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label(u32);

/// The name of the hidden local that carries a function's `[[HomeObject]]` for `super`.
///
/// The reference calls the variable `home_object` and prints it as `"<home_object>"`, which
/// is why the brackets are part of the name; nothing a program writes can collide with it.
const HOME_OBJECT: &str = "<home_object>";

/// The local holding the function `super()` constructs from.
///
/// The reference's `JS_ATOM_this_active_func`. Unlike `<home_object>` this one is printed
/// with its dots, because that is the atom's text: its dump shows `1: var this.active_func`.
const ACTIVE_FUNC: &str = "this.active_func";

/// The local holding `new.target`, likewise spelled the way the reference's dump shows it.
const NEW_TARGET: &str = "new.target";

/// Stand-in for a constant-pool index that is only known later in the instruction stream.
///
/// One user: the class constructor's `fclosure`, whose slot the reference assigns after the
/// members have taken theirs. `u32::MAX` is not a reachable pool index — a class with four
/// billion members is not a thing — and the compiler patches it before resolution runs, so a
/// missed patch is a panic-free compiler error rather than a wrong jump.
const CTOR_INDEX_PLACEHOLDER: u32 = u32::MAX;

/// One step of a class's initialisation, in source order.
///
/// A static block is not a member the class keeps — it is a run of statements that executes
/// at the point the class definition reaches it — so it belongs *inside* the initialiser
/// function rather than alongside the fields as a separate pass. Merging the two is what
/// makes `static a = 1; static {}` and `static {}; static a = 1` order-sensitive in the
/// same way the reference is.
enum StaticInitItem<'a> {
    /// `static x = value`, or `x = value` for the instance half.
    Field(FieldKey<'a>, Option<&'a Expr>),
    /// `static { … }`
    Block {
        body: &'a [Stmt],
        /// Position of the `{`, which is where the reference puts the function.
        body_start: Position,
    },
}

/// The next template-site identity, process-wide.
///
/// A counter rather than something derived from the unit: two compilation units that both
/// number their sites from zero would collide in the realm's registry, and a collision
/// there is observable — it would hand the *same* template object to two unrelated sites.
fn next_template_site() -> u32 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// How one field names its property.
///
/// A computed key is *not* re-evaluated per instance: the reference evaluates it once at
/// class definition and stores it in a `<computed_field>N` binding, because the key of a field
/// is fixed when the class is created. Keeping the expression here instead made
/// `class C { [k] = 1 }` re-read `k` on every `new`, which is a different program when `k`
/// changes — and worse, the operand order was wrong, so `class C { ["a"] = 1 }` produced
/// `{1: "a"}`.
enum FieldKey<'a> {
    /// `x`, `"x"`, `0` — the property name is static text.
    Literal(&'a PropKey),
    /// `#x`: the class-scope binding that holds the private symbol.
    Private(String),
    /// `[expr]`: the class-scope binding that holds the evaluated key.
    Computed(String),
}

/// The `var_block` sentinel for a binding that lives at function scope.
///
/// It has to be a value a *real* block key can never take. Block keys are source
/// offsets, so `0` is a perfectly ordinary key — the first block statement of a file
/// gets it — and using `0` as the sentinel made `{ let y = 2 }` at offset zero look
/// like a function-scoped `var`, which is how a top-level block's `let` leaked out of
/// its block. The body block already uses `u64::MAX` to stay clear of offsets, so the
/// sentinel takes the slot below it.
const FUNCTION_SCOPE: u64 = u64::MAX - 3;

/// The `var_block` sentinel for a binding of the parameter list.
///
/// A function whose parameter list contains a default expression gets *two* variable
/// environments: one for the parameters and one for the body, so a `var` in the body
/// that shares a name with a parameter is a different binding. The parameter bindings
/// therefore need a scope key of their own: reachable while the defaults are
/// evaluated, invisible to the body, and never merged with a body `var` of the same
/// name.
///
/// Without this, `function f(a = 1, p = () => a) { var a = 2 }` made `p()` return 2:
/// the closure and the body shared one slot, when only the parameters were in scope
/// when it was created.
const PARAM_SCOPE: u64 = u64::MAX - 4;

/// The name of the hidden local a `using` declaration caches its dispose method in.
///
/// It has to be a name no source can produce, because a script may declare anything: the
/// angle brackets keep it out of the identifier grammar, exactly like `<ret>`.
fn using_method_name(name: &str) -> PResult<String> {
    crate::alloc::try_format(format_args!("<using.method {name}>"))
}

/// The `blocks` parent sentinel for "this block has no enclosing block".
///
/// Same reasoning as [`FUNCTION_SCOPE`]: `0` is a legal block key, and when it was
/// also the terminator the chain walk from the script body reached the file's
/// offset-zero block and treated it as an *enclosing* block — so that block's `let`
/// leaked into the body scope.
const NO_PARENT: u64 = u64::MAX - 2;

/// The block key for a script body. Distinct from both sentinels and unreachable from
/// any source offset.
const SCRIPT_BODY: u64 = u64::MAX - 1;

/// An operand of a symbolic instruction.
#[derive(Debug, Clone, PartialEq)]
enum Op {
    /// An immediate integer.
    Int(i32),
    /// A jump target.
    Label(Label),
    /// A constant pool index.
    Const(u32),
    /// An atom, before interning.
    Atom(Atom),
    /// An interned atom, as an index into [`Function::atoms`].
    AtomId(u32),
    /// A resolved slot.
    Slot(Slot),
}

impl crate::alloc::TryClone for Op {
    fn try_clone(&self) -> PResult<Op> {
        Ok(match self {
            Op::Int(value) => Op::Int(*value),
            Op::Label(label) => Op::Label(*label),
            Op::Const(index) => Op::Const(*index),
            Op::Atom(atom) => Op::Atom(atom.try_clone()?),
            Op::AtomId(index) => Op::AtomId(*index),
            Op::Slot(slot) => Op::Slot(*slot),
        })
    }
}

impl crate::alloc::TryClone for JumpTarget {
    fn try_clone(&self) -> PResult<JumpTarget> {
        Ok(JumpTarget {
            names: self.names.try_clone()?,
            break_label: self.break_label,
            continue_label: self.continue_label,
            drop_count: self.drop_count,
            finally_label: self.finally_label,
            is_regular_stmt: self.is_regular_stmt,
            has_iterator: self.has_iterator,
            is_async_iterator: self.is_async_iterator,
        })
    }
}

/// Where a resolved variable lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Arg(u32),
    Loc(u32),
    VarRef(u32),
    /// A global, by closure-var index.
    Global(u32),
    /// A global *declared* in this script. The reference keeps these bindings in
    /// reference cells so that the script and any closure share one variable, so
    /// a store goes through `put_var_ref` while a read uses `get_var`.
    GlobalDecl(u32),
}

/// What a symbolic variable access does, which decides the final opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarAction {
    /// Read the value.
    Get,
    /// Read the value, yielding `undefined` for an undeclared global.
    GetUndef,
    /// Write, leaving nothing on the stack.
    Put,
    /// Write and initialise, leaving the value on the stack.
    PutInit,
    /// Write, leaving the value on the stack.
    Set,
    /// Initialise a binding that may only be initialised once, such as a derived
    /// constructor's `this`.
    PutInitChecked,
    /// Initialise, leaving the value on the stack and without the `const` check.
    ///
    /// A class's own scope binding is a `const` that has to be initialised in the middle
    /// of the definition — after the constructor exists but before the static fields run
    /// — and the value has to survive for the outer store to use.
    SetInit,
    /// Write a binding that lives in a reference cell.
    PutRef,
    /// Read through a reference the caller already pushed: `[ref] -> [ref, value]`.
    GetRef,
    /// Push a **Reference** (§6.2.5) to the binding, so the same lvalue can be read and
    /// written without resolving the name twice.
    ///
    /// Only emitted where a direct `eval` may run in between: `x *= (eval("var x = 2"), 4)`
    /// must read the `x` of §13.15.3 step 2 and store to *that* one at step 7, and by then
    /// the eval has declared a shadowing binding with the same name.
    MakeRef,
}

#[derive(Debug, Clone)]
enum Insn {
    /// A fully determined instruction.
    Fixed { op: Opcode, operands: Vec<Op> },
    /// A variable access, resolved in the second pass.
    ///
    /// `block` is the lexical block the access appears in, which is what makes
    /// shadowing work: two bindings can share a name, and the one that wins is
    /// whichever scope encloses the access.
    Var {
        action: VarAction,
        name: String,
        block: u64,
        /// Whether the access was written in the parameter list; see
        /// [`FnState::in_params`].
        in_params: bool,
    },
    /// Close a binding *if* it turned out to be captured.
    ///
    /// Whether a `for (let i ...)` loop variable needs a fresh per-iteration cell is
    /// only known once the body has been compiled — a closure created there is the
    /// thing that makes it necessary. The reference emits `close_loc` exactly in that
    /// case and nothing otherwise, so the decision is deferred to [`resolve`] instead
    /// of emitted blind.
    CloseCaptured { name: String, block: u64 },
    /// `delete name`, which can only answer `false` once the binding is known.
    ///
    /// It is not a `Var` action because `delete_var` carries an *atom*: the runtime
    /// looks the name up on the global object, which is what distinguishes an implicit
    /// global (configurable, deletable) from a declared one (a binding, always `false`).
    DeleteVar {
        name: String,
        /// The block the `delete` was written in, so the name resolves against the scope
        /// it is actually in — a `catch` parameter, for instance, lives in the handler's
        /// block and is not reachable from block `0`.
        block: u64,
    },
    /// An instruction that dead-code elimination removed. It keeps its slot so
    /// that label indices stay valid, and resolves to no bytecode.
    Dead,
}

/// Where `break` and `continue` jump to.
///
/// Targets are stacked as the compiler enters loops and labelled statements, so a
/// bare `break` needs no analysis: it is simply the innermost target. A labelled
/// one searches outward by name.
#[derive(Debug, Clone)]
struct JumpTarget {
    /// The labels attached to this target. `l: for(;;)` gives one name; a bare
    /// loop gives none; `a: b: for(;;)` gives two, because both labels name the
    /// same statement and `break a` must reach the same place as `break b`.
    names: Vec<String>,
    /// Where `break` lands. `None` for a construct `break` may only leave, not
    /// target — a `try`, whose entry exists purely to unwind.
    break_label: Option<Label>,
    /// Where `continue` lands. `None` for anything that is not a loop.
    continue_label: Option<Label>,
    /// Stack slots to discard when control leaves this construct by a jump.
    ///
    /// Both `switch` and `try` leave something on the value stack for the duration
    /// of the construct — the discriminant, or the `catch` offset — and a jump out
    /// has to take it with it. A loop leaves nothing.
    drop_count: u32,
    /// The finalizer to run when control leaves this construct.
    ///
    /// Set on a `try` even when it has no `finally`: the label is always emitted and
    /// the empty-subroutine removal cleans up afterwards, so the code that unwinds
    /// does not have to know whether a finalizer exists.
    finally_label: Option<Label>,
    /// Whether this is a labelled non-loop statement, which an unlabelled `break`
    /// does not reach.
    is_regular_stmt: bool,
    /// Whether leaving this construct has to close an iterator.
    ///
    /// A `for`/`of` loop keeps an iterator on the value stack, and leaving early has
    /// to run its `return` method. `for`/`in` keeps only an enumeration object, which
    /// is dropped rather than closed.
    has_iterator: bool,
    /// Whether that iterator speaks the *async* protocol.
    ///
    /// An async close has to `await` the inner `return`, so it is an inline instruction
    /// sequence rather than one opcode — the reference's `emit_iterator_close`.
    is_async_iterator: bool,
}

/// Whether a named property read should be `get_field2` rather than `dup; get_field`.
///
/// Both leave `source value` on the stack, so this is purely which spelling the reference
/// picked, and it picked it by whether it had to build a *reference* for the target:
///
/// * a target that is itself a pattern starts by boxing the value, so the copy is what it
///   consumes — `get_field2` (and a default does not change that: `{a: {b} = {}}` still
///   destructures);
/// * a `let`/`const` binding needs no reference, so the reference takes the short form;
/// * a `var`, and any assignment target, go through `dup; get_field`, because the
///   reference builds a reference for them — which is what `with` needs.
fn reads_with_get_field2(decl: Option<VarDeclKind>, value: &Pattern) -> bool {
    nests_a_pattern(value) || matches!(decl, Some(VarDeclKind::Let) | Some(VarDeclKind::Const))
}

/// Whether binding this pattern starts by boxing the value it was handed.
fn nests_a_pattern(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Array { .. } | PatternKind::Object { .. } => true,
        PatternKind::Assign { target, .. } => nests_a_pattern(target),
        _ => false,
    }
}

/// The hidden module binding that holds a module's `import.meta` object.
///
/// No program can spell it: the name starts with `*` and ends with `*`, which is not an
/// identifier. The host fills it when the module record is built.
pub const IMPORT_META_BINDING: &str = "*import.meta*";

/// `copy_data_properties` flags for an object-literal spread.
///
/// The byte packs three fields: the low bits are the stack offset of the source,
/// the next three the offset of the exclusion list, and bit 2 asks for symbol keys
/// as well as string keys. A spread passes a literal `null` exclusion list right
/// below the source, so that field stays zero and only the source offset and the
/// symbol bit are set — hence `{...v}` copies symbols, which the flag name says.
const COPY_ALL_PROPERTIES: i32 = 2 | (1 << 2);

/// The expression a `...` introduces.
///
/// The parser marks the spread in two places — the element/property variant and an
/// [`ExprKind::Spread`] wrapper around the argument — so the wrapper has to be
/// stepped through before the argument can be compiled.
fn spread_argument(spread: &Expr) -> &Expr {
    match &spread.kind {
        ExprKind::Spread(inner) => inner,
        _ => spread,
    }
}

/// The flag byte `define_method` takes.
///
/// The low two bits pick value/getter/setter; bit 2 marks the property
/// enumerable, which every object-literal method is.
/// What kind of class constructor a function is being compiled as.
///
/// A constructor is not an ordinary method: a base one materialises `this` and refuses
/// to run without `new`, and a derived one starts with `this` in the dead zone until
/// `super()` produces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CtorKind {
    /// Not a class constructor.
    None,
    /// A constructor of a class without `extends`.
    Base,
    /// A constructor of a class with `extends`.
    Derived,
}

/// The flag byte `define_method` takes for a class member.
///
/// The low two bits pick value/getter/setter; bit 2 marks the property enumerable, which
/// a class method is *not* — that is the whole difference from an object-literal method,
/// and the reason `Object.keys(C.prototype)` stays empty.
fn class_method_flags(kind: MethodKind) -> i32 {
    match kind {
        MethodKind::Constructor | MethodKind::Method => 0,
        MethodKind::Get => 1,
        MethodKind::Set => 2,
    }
}

fn define_method_flags(kind: PropertyKind) -> i32 {
    let base = match kind {
        PropertyKind::Value | PropertyKind::Method => 0,
        PropertyKind::Get => 1,
        PropertyKind::Set => 2,
    };
    base | 4
}

/// Convert a numeric property key to the text an atom would be made from.
///
/// `PropertyKey` of a number is `ToString(number)`, the same conversion every other place
/// uses — so this goes through [`crate::number::number_to_string`] rather than formatting
/// the value here. It used to accept only `[1e-6, 1e21)` and reject the rest, on the
/// theory that Rust's `{}` and JavaScript's spelling diverge at the extremes; they do, and
/// that is exactly why the spec's own algorithm is the thing to call. `get 0.0000001() {}`
/// binds the key `"1e-7"`, and the rejection made it a `SyntaxError` instead.
///
/// The `Result` is kept because the call sites are in a `?` chain, and a key conversion
/// that could still fail (a non-finite value from a source literal, which the lexer does
/// not produce) belongs on the same path as the rest of a property name's errors.
fn numeric_key_text(value: f64, _span: Span) -> PResult<String> {
    Ok(crate::number::number_to_string(value))
}

/// Collect the operands of a same-operator logical run, in source order.
///
/// Recurses down the left spine only: `((a || b) || c)` contributes `a`, `b`, then
/// the caller appends `c`. A node with a different operator is one operand.
fn collect_same_operator<'a>(
    op: LogicalOp,
    expr: &'a Expr,
    out: &mut Vec<&'a Expr>,
) -> PResult<()> {
    if let ExprKind::Logical {
        op: inner_op,
        left,
        right,
    } = &expr.kind
        && *inner_op == op
    {
        collect_same_operator(op, left, out)?;
        crate::alloc::try_push(out, right)?;
        return Ok(());
    }
    crate::alloc::try_push(out, expr)?;
    Ok(())
}

/// The jump a logical assignment or `??` takes when the value is kept.
///
/// `||` and `&&` branch on truthiness, so the same opcode serves both the operator
/// and `??` once [`Compiler::emit_logical_test`] has pushed a boolean. `??` keeps
/// the value when it is *not* null-ish, so it is the `if_false` side.
fn logical_jump(op: AssignOp) -> Opcode {
    match op {
        AssignOp::Or => Opcode::IfTrue,
        AssignOp::And | AssignOp::Coalesce => Opcode::IfFalse,
        _ => Opcode::IfFalse,
    }
}

/// Whether a loop enumerates keys or values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForLoopKind {
    /// `for (x in o)` — the keys of an object.
    In,
    /// `for (x of o)` — the values of an iterable.
    Of,
    /// `for await (x of o)` — the values of an async iterable, or of a sync one.
    AwaitOf,
}

/// Which part of a `try` statement a block key refers to.
#[derive(Debug, Clone, Copy)]
enum TryPart {
    /// The guarded block.
    Block = 0,
    /// The handler body, excluding the catch parameter.
    Catch = 1,
    /// The finalizer block.
    Finally = 2,
    /// The catch parameter's own scope.
    Param = 3,
}

/// A lexical scope, identified while hoisting and numbered at the end.
///
/// Scope identity is needed in two passes that must agree: declarations are
/// hoisted in source order (so slots come out in source order, as in the
/// reference), but a binding belongs to the block it was written in, which is only
/// entered later. Blocks are therefore keyed by the source position of their
/// opening brace, which is stable across both walks.
#[derive(Debug, Clone, Copy)]
struct Block {
    /// Source position of the block.
    key: u64,
    /// The block this one is nested in; `0` for the function scope.
    parent: u64,
}

/// One function under construction.
struct FnState {
    /// The function's own source range, used to record its text for
    /// `Function.prototype.toString`.
    span: Option<(usize, usize)>,
    name: String,
    kind: FunctionKind,
    strict: bool,
    args: Vec<VarDef>,
    vars: Vec<VarDef>,
    closure_vars: Vec<ClosureVar>,
    cpool: Vec<Constant>,
    atoms: Vec<Atom>,
    /// Index into `atoms`, so interning a literal is a hash lookup rather than a scan.
    /// A large string-literal table (the Unicode case-mapping conformance test has
    /// over 130k of them) otherwise made compilation quadratic in the number of atoms.
    atom_indices: HashMap<Atom, u32>,
    /// Every lexical scope, in creation order.
    blocks: Vec<Block>,
    /// The keys already in `blocks`, so registering a scope is constant time.
    ///
    /// Scopes are registered once while hoisting and again when the same block
    /// is compiled. Scanning `blocks` for an existing key made a flat list of
    /// two million empty blocks quadratic (staging `regress-610026`).
    block_keys: HashSet<u64>,
    /// The block currently being parsed or compiled.
    current_block: u64,
    /// The block a *nested* function was created in, so a capture made from here can be
    /// resolved against the enclosing function's lexical scopes rather than against a
    /// flat name table. Without it, `function f(){ class S{} }` capturing `S` found the
    /// function's own `let S` instead of the class body's `const S`.
    created_in_block: u64,
    /// The block each local was declared in, parallel to `vars`. `0` means the
    /// function scope, where `var` bindings live.
    var_block: Vec<u64>,
    /// Lexical names written directly in each block, recorded before the block is
    /// hoisted.
    ///
    /// Annex B's scope check looks at the whole lexical scope, not just the
    /// declarations already visited in source order. A `let` that follows a block
    /// function still occupies the same lexical scope and still suppresses the
    /// Annex B `var`, so the name has to be visible before that `let` is hoisted.
    /// The final flag distinguishes function declarations, which share the current
    /// block's function binding and therefore must not suppress its own copy-out.
    block_lexicals: Vec<(u64, String, bool)>,
    /// Set when the expression just compiled left no value on the stack.
    ///
    /// Only a store can do that: `put_field` consumes the object and the value, so
    /// an assignment whose result is unused emits nothing extra. The expression
    /// statement then has nothing to drop.
    no_value: bool,
    /// Whether a label was placed since the last instruction was emitted.
    ///
    /// The `put`/`get` fold is only valid when the two are adjacent in the final
    /// stream; a label in between means a jump can land on the read, so the store has
    /// to keep consuming its value. A flag is enough and avoids having to reason about
    /// which index a label recorded.
    label_since_insn: bool,
    /// Whether the value of the expression being compiled is thrown away.
    ///
    /// Only an expression *statement* discards its value, and only the outermost
    /// assignment in it may act on that: in `x = (o.a = 1)` the inner assignment
    /// still has to produce a value. Consumed by [`Compiler::assign`], which is
    /// the one construct whose bytecode depends on it.
    discard_value: bool,
    /// The block that holds the function body.
    body_block: u64,
    /// Head of each scope's binding chain, indexed by level. Filled in by
    /// [`rebuild_scope_chain`]; the scope chain is only needed at run time.
    block_heads: Vec<i32>,
    /// Enclosing `break`/`continue` targets, innermost last.
    jump_targets: Vec<JumpTarget>,
    insns: Vec<Insn>,
    labels: Vec<Option<usize>>,
    /// Captured locals, which need a reference cell.
    var_ref_count: u32,
    line: u32,
    column: u32,
    /// Whether this is a script body. A script's top-level declarations create
    /// global properties rather than locals, which is why they show up as
    /// closure variables with `[global_decl]`.
    is_script: bool,
    /// Whether this is a module body.
    ///
    /// A module body is a script in every respect that matters here — no `arguments`,
    /// no `this` of its own — but its top-level declarations are *module*-scoped
    /// instead of global, which is what this flag changes.
    is_module: bool,
    /// Whether this frame is an `eval` body; see [`Compiler::eval_body`].
    is_eval_body: bool,
    /// Whether the function is an arrow, which never gets its own `arguments`.
    is_arrow: bool,
    /// The name a *named function expression* binds inside its own body.
    /// How many parameters count towards `.length`.
    defined_args: u32,
    /// Parameters that are not a plain name, with the argument slot each came from.
    param_prologue: Vec<(usize, Pattern)>,
    /// What kind of class constructor this function is, if any.
    ctor_kind: CtorKind,
    /// Whether the class has instance fields, so the constructor has to run their
    /// initialiser before it returns.
    /// What the nested function about to be compiled should be told about its class.
    class_ctor_pending: Option<CtorKind>,
    /// Whether the nested function about to be compiled is a **method**, so it gets a
    /// `[[HomeObject]]` and may write `super.x`.
    ///
    /// The AST has no `is_method` marker — a method is a `Function` reached through a
    /// property definition — so the compile site has to say so. It matters because
    /// `super.x` is legal in an `eval` inside a method and a `SyntaxError` in one inside a
    /// plain function, and that is decided lexically (`Function::super_allowed`) rather
    /// than by scanning the run-time stack, which cannot tell the two apart once an arrow
    /// or an escaped closure is involved.
    method_pending: bool,
    /// Whether this function needs the hidden `this` local, because an arrow inside it
    /// refers to `this`.
    ///
    /// An arrow has no `this` of its own, so the reference materialises the enclosing
    /// function's receiver into a local and lets the arrow capture it as an ordinary
    /// closure variable. Declaring the local is not enough on its own: the store that
    /// fills it has to be prepended to the body, which is what this flag arranges.
    needs_this_local: bool,
    /// The same, for `arguments`.
    needs_arguments_local: bool,
    /// The same, for `new.target`.
    needs_new_target_local: bool,
    /// Whether the body already opens by filling a `this` local, which
    /// [`Compiler::begin_this_local`] does for a constructor and a field initialiser.
    has_this_prologue: bool,
    /// The same, for `<home_object>`: the object `super` resolves against.
    ///
    /// An arrow and a static block have no home object of their own — only the method or
    /// initialiser they were written in does — so `super.x` inside one is a read of the
    /// enclosing function's `[[HomeObject]]`. The value is materialised into a local there
    /// by `special_object 4`, the same way `this` is.
    needs_home_object_local: bool,
    /// Whether `new.target` may be written in this body; see
    /// [`Function::new_target_allowed`].
    ///
    /// Lexical, like `this`: inherited by an arrow, given to every function, and false for
    /// a script, a module and a **global** eval body — an eval in a function *is* allowed,
    /// and that is the call site's answer rather than the eval body's own.
    new_target_allowed: bool,
    /// Whether `super.x` may be written in this body; see [`Function::super_allowed`].
    super_allowed: bool,
    /// Whether `super()` may be written in this body; see
    /// [`Function::super_call_allowed`].
    super_call_allowed: bool,
    /// Whether this function has an `arguments` binding of its own.
    ///
    /// False for a class field initialiser and a static block: §15.7 puts them outside any
    /// function, so `arguments` does not exist there and `eval('arguments')` inside one is a
    /// `SyntaxError` rather than the caller's arguments object. The parser already enforces
    /// that for written code; this carries the same fact to the `eval` call site, which has
    /// to compile the eval'd source under the caller's restriction.
    no_arguments_binding: bool,
    /// The same, for `this.active_func`: the function `super()` constructs from.
    ///
    /// An arrow has no `super` of its own, so it reads the enclosing function's — and that
    /// is a *lexical* relationship, not a stack one. The reference keeps `this_active_func`
    /// as a local of the enclosing function; an arrow that escaped the constructor
    /// (`iter.return = () => super()`) then finds it in its closure even with the
    /// constructor nowhere on the call stack.
    needs_active_func_local: bool,
    /// Hidden locals of the `with` blocks currently open, innermost last.
    with_names: Vec<String>,
    /// How many of [`FnState::with_names`] were already open when this function was
    /// created, i.e. belong to an *enclosing* function.
    ///
    /// The distinction decides shadowing, and it is positional rather than lexical. A
    /// `with` opened **inside** this function's body sits nearer than the function's own
    /// environment, so it shadows even a `var` of this function:
    /// `function f(){ with(o){ var v = 1 } }` writes `o.v`. A `with` opened **outside**
    /// does not: `with(o){ function f(){ var v = 1 } }` writes `f`'s local `v`, because
    /// `f`'s environment is the inner one. Treating both alike broke one family or the
    /// other — `S12.10_A1.2` and `S12.10_A1.7` are these two cases.
    inherited_with_names: usize,
    /// Set while a with-guard is being emitted, so the guard's own accesses are not
    /// wrapped in another guard.
    emitting_with_guard: bool,
    self_name: Option<String>,
    /// Where the function body starts, in source order; see [`Function::body_start`].
    body_start: (u32, u32),
    /// Whether the body contains a *direct* `eval(...)` call.
    ///
    /// A direct eval sees every binding of the function that called it, including ones
    /// no other code mentions. It also hands those bindings to any closure it creates,
    /// which can outlive the function. Both need the bindings to live in cells, so this
    /// flag makes the function treat all of them as captured.
    has_direct_eval: bool,
    /// Whether this function's body contains a direct `eval` **anywhere**, known before any
    /// of it is compiled.
    ///
    /// [`Self::has_direct_eval`] is learned as the eval call is compiled, which is too late
    /// for an lvalue that must be resolved *before* the right-hand side that contains the
    /// eval. This one is seeded from the AST, so `x *= (eval("var x = 2"), 4)` knows to pin
    /// the reference before it emits the read.
    eval_can_declare: bool,
    /// Whether the parameter list contains a default expression, which is what gives
    /// the function a second variable environment (see [`PARAM_SCOPE`]).
    has_parameter_expressions: bool,
    /// `IsSimpleParameterList`: every parameter is a plain binding identifier.
    simple_parameter_list: bool,
    /// Every parameter name that occupies an argument slot.
    ///
    /// Annex B's block-function rule does not copy a function declaration to the
    /// enclosing variable environment when that name is already a parameter; the
    /// variable would be the same binding and the copy would overwrite the argument.
    /// Only a name that directly names an argument slot counts: the reference checks
    /// for `ARGUMENT_VAR_OFFSET`, so a defaulted or rest identifier is protected but
    /// a name destructured from an object is not — that name lives in a local, and
    /// the reference's Annex B copy does overwrite it. Defaulted and destructured
    /// names cannot be recovered from `args` alone.
    parameter_names: Vec<String>,
    /// Whether the instructions being emitted belong to the parameter list.
    ///
    /// References made here must not see the body's `var`s: the body has not run yet,
    /// and the reference's own model keeps the two scopes apart.
    in_params: bool,
    /// Whether an arrow created in this function's parameter list needs the parameter
    /// scope's `arguments` binding.
    needs_param_arguments: bool,
    /// Whether this function was *created* inside a parameter list.
    ///
    /// Inherited, so `f(a = () => () => c)` hides `f`'s body bindings from the inner
    /// arrow too. The name reference is the arrow's, but the scope it must not see
    /// belongs to the function the arrow was born in.
    created_in_params: bool,
    /// What each direct `eval(...)` in this function can see; see [`EvalSite`].
    ///
    /// Only filled in by [`Compiler::materialize_eval_sites`], because the answer is not
    /// final while the body is still being compiled: a named function expression declares
    /// its own name binding *after* the body, and that binding is exactly what
    /// `eval("myfunc = 1")` has to find.
    eval_sites: Vec<EvalSite>,
    /// Direct `eval` call sites seen so far: where, and the block that was current.
    pending_eval_sites: Vec<(Span, u64, bool, Vec<EvalPrivate>, bool)>,
    /// Whether this body contains `await`.
    ///
    /// For a *module* this decides whether its body is an async function: top-level
    /// `await` makes the whole graph's evaluation asynchronous, which is why the flag has
    /// to survive to the compiled function rather than being a local of the compiler.
    has_await: bool,
    /// The module tables, when this body is a module.
    ///
    /// Only the top-level state ever has one: `export` and `import` are top-level
    /// statements, so nothing nested can add to these tables.
    module: Option<ModuleMeta>,
    /// Whether the self-name prologue (`special_object 2` then the store) has been
    /// emitted for this function.
    ///
    /// A *nested* function's lookup declares the binding early (see
    /// [`resolve_slot`]), so `provide_self_name` cannot decide on its own whether the
    /// prologue is still needed — the binding existing is not the same as it being
    /// initialised.
    self_name_initialized: bool,
    /// Whether the code emitted so far leaves the program's result on the stack.
    /// The reference tracks this for the hidden `<ret>` local of an eval script.
    leaves_value: bool,
    /// Statement nesting depth, used to tell top-level statements apart.
    stmt_depth: u32,
    /// Function declarations waiting to be instantiated at scope entry, as
    /// (target slot, constant pool index). The reference emits these from
    /// `instantiate_hoisted_definitions` rather than at the statement, because a
    /// declaration is visible before it is reached.
    hoisted: Vec<(u64, HoistTarget, u32)>,
    /// Function declarations whose bodies are compiled only once the enclosing scope
    /// has finished hoisting, as (owning block, declaration).
    ///
    /// Compiling a body at the declaration makes the result depend on source order: in
    /// `function f(){ return t } var t`, `t` is not declared yet when `f` is compiled,
    /// so the read resolved to a *global* instead of the enclosing `var`. Hoisting the
    /// names first and the bodies second is what removes that dependence.
    deferred_funcs: Vec<(u64, Node<ast::Function>, Vec<String>, bool)>,
    /// Constant-pool indices of Annex B block functions that own the copy-out at
    /// their declaration, keyed by the declaration's source position.
    ///
    /// Reference QuickJS creates the function object at the declaration and copies
    /// *that* object to the variable environment. With duplicate declarations in
    /// one block, only the first declaration has `create_func_var` set, so only it
    /// copies; the later declaration still updates the shared lexical binding at
    /// block entry. Copying the lexical slot instead would give the outer binding
    /// the last function object rather than the first.
    annex_b_copies: Vec<(u64, u32)>,
    /// The source position of the node being compiled. Every instruction emitted
    /// takes it, which is how the position table that feeds stack traces is built.
    cur_pos: Option<Position>,
    /// One position per entry in `insns`, index-aligned.
    insn_pos: Vec<Option<Position>>,
}

/// Where a hoisted function declaration is stored.
#[derive(Debug, Clone)]
enum HoistTarget {
    Arg(u32),
    Loc(u32),
    /// A global, which the resolver looks up by name.
    Global(String),
}

impl FnState {
    /// Whether this function suspends: a generator or an async function.
    ///
    /// A suspending function's `return` is a `return_async` and its body starts with an
    /// `initial_yield`, so almost every statement that touches control flow asks this.
    fn is_suspending(&self) -> bool {
        self.kind.is_generator() || self.kind.is_async()
    }

    fn new(name: impl Into<String>, kind: FunctionKind) -> FnState {
        FnState {
            span: None,
            name: name.into(),
            kind,
            strict: false,
            args: Vec::new(),
            vars: Vec::new(),
            closure_vars: Vec::new(),
            cpool: Vec::new(),
            atoms: Vec::new(),
            atom_indices: HashMap::new(),
            blocks: Vec::new(),
            block_keys: HashSet::new(),
            current_block: 0,
            created_in_block: NO_PARENT,
            var_block: Vec::new(),
            block_lexicals: Vec::new(),
            no_value: false,
            label_since_insn: false,
            discard_value: false,
            body_block: 0,
            block_heads: Vec::new(),
            jump_targets: Vec::new(),
            insns: Vec::new(),
            labels: Vec::new(),
            var_ref_count: 0,
            line: 1,
            column: 1,
            is_script: false,
            is_eval_body: false,
            is_module: false,
            is_arrow: false,
            defined_args: 0,
            param_prologue: Vec::new(),
            ctor_kind: CtorKind::None,
            class_ctor_pending: None,
            method_pending: false,
            needs_this_local: false,
            needs_arguments_local: false,
            needs_new_target_local: false,
            has_this_prologue: false,
            needs_home_object_local: false,
            no_arguments_binding: false,
            new_target_allowed: false,
            super_allowed: false,
            super_call_allowed: false,
            needs_active_func_local: false,
            with_names: Vec::new(),
            inherited_with_names: 0,
            emitting_with_guard: false,
            self_name: None,
            has_direct_eval: false,
            eval_can_declare: false,
            body_start: (0, 0),
            has_parameter_expressions: false,
            simple_parameter_list: true,
            parameter_names: Vec::new(),
            in_params: false,
            needs_param_arguments: false,
            created_in_params: false,
            eval_sites: Vec::new(),
            pending_eval_sites: Vec::new(),
            has_await: false,
            module: None,
            self_name_initialized: false,
            leaves_value: false,
            stmt_depth: 0,
            hoisted: Vec::new(),
            deferred_funcs: Vec::new(),
            annex_b_copies: Vec::new(),
            cur_pos: None,
            insn_pos: Vec::new(),
        }
    }

    /// The scope a declaration lands in: a script's top-level declarations are
    /// globals, everything else gets a slot.
    /// Whether a binding declared *now* becomes a property of the global object.
    ///
    /// For a script, a top-level `var` and the top-level `let`/`const` are globals.
    /// The `var` case is decided by the keyword rather than by the cursor position:
    /// `var` is function-scoped, so a `var i` in a `for` head is still the same
    /// binding as a `var i` in the body, even though the head has its own block.
    fn declares_globally(&self, def: &VarDef) -> bool {
        // A module's top-level declarations are *module*-scoped: they live in the module
        // record, never on the global object. Two modules can both declare `var x`
        // without seeing each other, which is the whole point.
        if self.is_module {
            return false;
        }
        // An `eval` body's lexical declarations belong to the environment §19.2.1.3 creates
        // for that one evaluation, so they stay locals of the eval's own frame. Its `var`s
        // do declare globally here — the runtime moves them into the caller's variable
        // environment — because the compiler cannot tell whether the caller has a function.
        if self.is_eval_body && def.is_lexical {
            return false;
        }
        self.is_script && (!def.is_lexical || self.current_block == self.body_block)
    }
}

/// The compiler's entry point.
pub struct Compiler {
    /// The text being compiled, kept so each function can record its own slice for
    /// `Function.prototype.toString`.
    source: Option<String>,
    module: bool,
    /// Whether the program is an **`eval` body** rather than a script.
    ///
    /// §19.2.1.3 declares an eval's `let`/`const`/`class` in a fresh declarative environment
    /// created for that one evaluation, so they must not reach the realm's global lexical
    /// table: `eval("let x = 3")` leaves `x` unbound afterwards, and judging by
    /// `typeof xNonStrict` is exactly what `eval-code/direct/lex-env-distinct-let` does.
    /// The `var`s are a separate matter — those belong to the caller's variable environment,
    /// which the *runtime* resolves.
    eval_body: bool,
    /// Whether the program itself is the body of an `async` function.
    ///
    /// This is the reference's `JS_EVAL_FLAG_ASYNC`: the body may `await`, and its
    /// completion value is wrapped so a returned promise is not adopted.
    async_body: bool,
    /// The three lexical capabilities a **direct eval body** inherits from its call site;
    /// see [`Function::new_target_allowed`] and friends.
    ///
    /// They are decided by the run time, which is the only place that can tell a direct eval
    /// from an indirect one and remember which function the call site sat in, and then handed
    /// over through [`compile_eval_with_private`]. Recording them on the eval body's own
    /// [`Function`] is what makes a *nested* eval inherit them again: the second-level eval
    /// asks its caller — the first eval body — which has no source position to consult, only
    /// these flags. Leaving them off made `eval('eval("new.target")')` a `SyntaxError`
    /// inside a plain function, where the spec lets it answer `undefined`
    /// (`staging/sm/class/newTargetEval`).
    eval_new_target_allowed: bool,
    /// `super.x` in the eval body; see [`Compiler::eval_new_target_allowed`].
    eval_super_allowed: bool,
    /// `super()` in the eval body; see [`Compiler::eval_new_target_allowed`].
    eval_super_call_allowed: bool,
    /// Enclosing functions, outermost first. The last entry is the current one.
    stack: Vec<FnState>,
    /// The private names visible at this point, innermost class body last.
    ///
    /// A stack rather than a field of `FnState` because a private name is *lexically* scoped
    /// to the class body: a method, an arrow inside it and a class nested inside that arrow
    /// all resolve against the same entries, and the parser accepts exactly that set
    /// (`self.private` in `parser.rs`). `FnState` is per-function, so it would lose the outer
    /// class's names the moment a method started.
    private_scopes: Vec<std::collections::HashMap<String, PrivateUse>>,
    /// Whether the expression [`Compiler::expr`] is about to compile is the one its
    /// statement asked to discard.
    ///
    /// `FnState::discard_value` says "the statement's value is thrown away", which is only
    /// ever true of the statement's own expression — an assignment nested inside it, as in
    /// `f(x = 1)`, has a value that is very much used. Clearing the flag on the way in and
    /// keeping the answer here is what tells the two apart; without it the nested store
    /// consumed its value, `call` took the callee as its argument, and `f(x = 1)` inside a
    /// function threw `undefined is not a function`.
    discard_root: bool,
    /// A name whose **next** store must not be wrapped in a `with` guard.
    ///
    /// The fallback branch of [`Compiler::with_reference`] runs only after every guard has
    /// answered "not here", so the reference it stores through has already been resolved
    /// and must not be resolved a second time: `with (o) { x = (o.x = 2, 1) }` stores into
    /// the binding `x` had *before* `o.x` existed (`expressions/assignment/S11.13.1_A6_T3`).
    /// The right-hand side's own references to the same name are still guarded, which is
    /// why this exempts one store rather than the whole name.
    exempt_put: Option<String>,
    /// How many `with` blocks the program has compiled, for their hidden locals' names.
    ///
    /// One counter for the whole compilation, not one per function: a name in a nested
    /// function must not collide with a `with` local it inherited as a closure variable.
    with_seq: u32,
}

/// How a use site of a private name compiles.
///
/// The four cases come straight from the reference's `JSVarKindEnum`: the binding holds a
/// symbol for a field, a function for a method or getter, and nothing at all for the `#a` half
/// of a setter-only accessor pair.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrivateKind {
    /// `#x = 1`: an own property keyed by the symbol in the binding.
    Field,
    /// `#m() {}`: the binding holds the function; a use site brand-checks the receiver.
    Method,
    /// `get #a() {}`: the binding holds the getter, and a read calls it.
    Getter,
    /// `set #a(v) {}` with no getter: `#a` is declared but never filled, and reading it is
    /// the same `TypeError` as reading an uninitialised `const`.
    Setter,
}

/// What the compiler knows about one `#name` where it is used.
#[derive(Clone)]
struct PrivateUse {
    kind: PrivateKind,
    /// `#a<set>` when the class defines a setter for this name.
    ///
    /// A second binding, not a second field of the first: the reference stores the setter
    /// closure under `#a<set>` (`get_private_setter_name`) and reads it back by that name.
    setter: Option<String>,
}

/// The class-scope bindings one class body needs, in declaration order.
#[derive(Default)]
struct ClassPlan {
    /// `#x`, `#m`, `#a`, `#a<set>`, `<computed_field>0`, … — everything declared in a `const`
    /// at class entry, in member order.
    bindings: Vec<String>,
    /// The private names, for the use sites inside the body.
    uses: std::collections::HashMap<String, PrivateUse>,
    /// Computed field keys, by element index, so the emission pass does not have to redo the
    /// per-half counter that names them.
    computed: std::collections::HashMap<usize, String>,
    /// Whether the instance initialiser has to add the brand to `this`.
    instance_brand: bool,
    /// Whether the constructor itself has to carry the brand.
    static_brand: bool,
}

impl ClassPlan {
    /// Walk a class body once and decide every class-scope binding it needs.
    ///
    /// Order is the reference's: a member's binding is created when the member is parsed, so
    /// `class C { #m(){} #x = 1 }` declares `#m` before `#x`, and a setter adds `#a<set>`
    /// immediately after `#a`. Getting this order wrong renumbers every slot in the class and
    /// the disassembly stops matching even when every instruction is right.
    fn build(class: &Class) -> PResult<ClassPlan> {
        let mut plan = ClassPlan::default();
        let mut instance_keys = 0usize;
        let mut static_keys = 0usize;
        for (index, element) in class.elements.iter().enumerate() {
            match element {
                ClassElement::Method {
                    key: PropName::Private(ident),
                    kind,
                    is_static,
                    ..
                } => {
                    let name = crate::alloc::try_format(format_args!("#{}", ident.name))?;
                    let first = !plan.uses.contains_key(&name);
                    if first {
                        crate::alloc::try_push(
                            &mut plan.bindings,
                            crate::alloc::try_string(&name)?,
                        )?;
                        crate::alloc::try_map_insert(
                            &mut plan.uses,
                            crate::alloc::try_string(&name)?,
                            PrivateUse {
                                kind: match kind {
                                    MethodKind::Get => PrivateKind::Getter,
                                    MethodKind::Set => PrivateKind::Setter,
                                    _ => PrivateKind::Method,
                                },
                                setter: None,
                            },
                        )?;
                    }
                    match kind {
                        MethodKind::Set => {
                            let binding = crate::alloc::try_format(format_args!("{name}<set>"))?;
                            crate::alloc::try_push(
                                &mut plan.bindings,
                                crate::alloc::try_string(&binding)?,
                            )?;
                            if let Some(use_) = plan.uses.get_mut(&name) {
                                use_.setter = Some(binding);
                            }
                        }
                        // A getter is what makes the name readable, so a pair that started
                        // as a setter becomes readable once the getter arrives.
                        MethodKind::Get => {
                            if let Some(use_) = plan.uses.get_mut(&name) {
                                use_.kind = PrivateKind::Getter;
                            }
                        }
                        _ => {}
                    }
                    if *is_static {
                        plan.static_brand = true;
                    } else {
                        plan.instance_brand = true;
                    }
                }
                ClassElement::Method {
                    key: PropName::Computed(_),
                    ..
                } => {}
                ClassElement::Method { .. } => {}
                ClassElement::Field {
                    key: PropName::Private(ident),
                    ..
                } => {
                    let name = crate::alloc::try_format(format_args!("#{}", ident.name))?;
                    if !plan.uses.contains_key(&name) {
                        crate::alloc::try_push(
                            &mut plan.bindings,
                            crate::alloc::try_string(&name)?,
                        )?;
                        crate::alloc::try_map_insert(
                            &mut plan.uses,
                            name,
                            PrivateUse {
                                kind: PrivateKind::Field,
                                setter: None,
                            },
                        )?;
                    }
                }
                ClassElement::Field {
                    key: PropName::Computed(_),
                    is_static,
                    ..
                } => {
                    let index_in_half = if *is_static {
                        static_keys += 1;
                        static_keys - 1
                    } else {
                        instance_keys += 1;
                        instance_keys - 1
                    };
                    let binding = computed_field_binding(index_in_half, *is_static);
                    crate::alloc::try_push(
                        &mut plan.bindings,
                        crate::alloc::try_string(&binding)?,
                    )?;
                    crate::alloc::try_map_insert(&mut plan.computed, index, binding)?;
                }
                ClassElement::Field { .. } | ClassElement::StaticBlock { .. } => {}
            }
        }
        Ok(plan)
    }

    /// How a private name used inside the body compiles, or `None` if no enclosing class
    /// declares it.
    fn find<'a>(compiler: &'a Compiler, name: &str) -> Option<&'a PrivateUse> {
        compiler
            .private_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
    }
}

impl Compiler {
    /// The exact source text of a function, for `Function.prototype.toString`.
    ///
    /// §20.2.3.5 requires the *original* text: a function must stringify back to what
    /// was written, comments and odd spacing included. Slicing the recorded span out of
    /// the whole source is the only way to get that — rebuilding it from the AST would
    /// normalise the text, and answering `[native code]` for a script function (which is
    /// what this engine used to do) makes the result useless for feature detection and
    /// for libraries that read their own source.
    ///
    /// Top-level bodies have no single expression span, so their `source` stays `None`
    /// and `toString` falls back to the calling convention the spec allows.
    fn function_source(
        &self,
        span: Option<(usize, usize)>,
        line: u32,
        column: u32,
    ) -> PResult<Option<String>> {
        let Some(source) = self.source.as_ref() else {
            return Ok(None);
        };
        let Some(span) = span else {
            return Ok(None);
        };
        let bytes = source.as_bytes();
        let start = span.0;
        let end = span.1;
        if start >= bytes.len() || end > bytes.len() || start >= end {
            let _ = (line, column);
            return Ok(None);
        }
        let Some(text) = source.get(start..end) else {
            return Ok(None);
        };
        Ok(Some(crate::alloc::try_string(text)?))
    }
}

/// Compile a script.
pub fn compile_script(program: &Program) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_script_fallible(program))
}

/// Compile a script, reporting an allocation refusal as [`ParseFail::OutOfMemory`].
#[doc(hidden)]
pub fn compile_script_fallible(program: &Program) -> PResult<CompiledFunction> {
    Compiler::new(false).compile_fallible(program)
}

/// Compile a script, keeping its text so `Function.prototype.toString` can answer with
/// the original source.
///
/// The separate entry point rather than a parameter on [`compile_script`] because the
/// tests and the disassembler compile from an AST they built themselves and have no
/// source to give; they keep the `None` behaviour they already relied on.
pub fn compile_script_with_source(
    program: &Program,
    source: &str,
) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_script_with_source_fallible(program, source))
}

/// [`compile_script_with_source`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_script_with_source_fallible(
    program: &Program,
    source: &str,
) -> PResult<CompiledFunction> {
    let mut compiler = Compiler::new(false);
    compiler.source = Some(crate::alloc::try_string(source)?);
    compiler.compile_fallible(program)
}

/// [`compile_script_with_source`] for a module.
pub fn compile_module_with_source(
    program: &Program,
    source: &str,
) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_module_with_source_fallible(program, source))
}

/// [`compile_module_with_source`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_module_with_source_fallible(
    program: &Program,
    source: &str,
) -> PResult<CompiledFunction> {
    let mut compiler = Compiler::new(true);
    compiler.source = Some(crate::alloc::try_string(source)?);
    compiler.compile_fallible(program)
}

/// Compile a script whose top level is the body of an `async` function.
/// The body is an ordinary script in every other way — it still reports a completion value
/// — but the value is wrapped in `{value}` and the function's kind is `Async`, so running
/// it answers a promise instead of a value. The wrapper is what keeps that promise from
/// being *adopted*: `await 1` completes with `1`, and the reference resolves to
/// `{value: 1}` rather than to `1` — the same shape `std.evalScript(…, {async: true})`
/// documents.
pub fn compile_script_suspensible(program: &Program) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_script_suspensible_fallible(program))
}

/// [`compile_script_suspensible`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_script_suspensible_fallible(program: &Program) -> PResult<CompiledFunction> {
    Compiler::for_suspensible_script().compile_fallible(program)
}

/// Compile a module.
pub fn compile_module(program: &Program) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_module_fallible(program))
}

/// [`compile_module`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_module_fallible(program: &Program) -> PResult<CompiledFunction> {
    Compiler::new(true).compile_fallible(program)
}

/// Compile a direct `eval` body that inherits private names from its caller.
///
/// `class C { #m = 44; f() { return eval("this.#m") } }` is legal — private names are
/// lexically scoped and the eval runs inside the caller's scope — but the names live in the
/// *call site's* compilation unit, so they have to be handed over. Seeding them as the
/// outermost private scope is what lets the eval resolve `#m` to the caller's binding: the
/// read compiles as an ordinary name lookup of `#m`, which at run time finds the caller's
/// slot through the same `eval`-scope machinery every other inherited name uses.
///
/// `suspensible` selects the `{async: true}` form (`std.evalScript(s, {async: true})`), whose
/// body may `await`.
/// The three lexical capabilities a direct `eval` body inherits from its call site.
///
/// See [`Function::new_target_allowed`] and friends. The run time decides them, because only
/// it can tell a direct `eval` from an indirect one and remember which function the call site
/// sat in; the compiler only records them on the eval body's own [`Function`].
#[derive(Debug, Clone, Copy, Default)]
pub struct EvalCapabilities {
    /// `new.target` may appear.
    pub new_target_allowed: bool,
    /// `super.x` may appear.
    pub super_allowed: bool,
    /// `super()` may appear.
    pub super_call_allowed: bool,
}

impl EvalCapabilities {
    /// Nothing inherited: a global eval, an indirect one, or the `{async: true}` form.
    pub const NONE: EvalCapabilities = EvalCapabilities {
        new_target_allowed: false,
        super_allowed: false,
        super_call_allowed: false,
    };
}

pub fn compile_eval_with_private(
    program: &Program,
    private: &[EvalPrivate],
    suspensible: bool,
    eval_body: bool,
    capabilities: EvalCapabilities,
) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_eval_with_private_fallible(
        program,
        private,
        suspensible,
        eval_body,
        capabilities,
    ))
}

/// [`compile_eval_with_private`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_eval_with_private_fallible(
    program: &Program,
    private: &[EvalPrivate],
    suspensible: bool,
    eval_body: bool,
    capabilities: EvalCapabilities,
) -> PResult<CompiledFunction> {
    compile_eval_with_private_source_fallible(
        program,
        private,
        suspensible,
        eval_body,
        capabilities,
        None,
    )
}

/// [`compile_eval_with_private`] with the original eval source, so functions created by
/// the evaluated code can answer `Function.prototype.toString` with their own text.
pub fn compile_eval_with_private_source(
    program: &Program,
    private: &[EvalPrivate],
    suspensible: bool,
    eval_body: bool,
    capabilities: EvalCapabilities,
    source: Option<&str>,
) -> Result<CompiledFunction, SyntaxError> {
    abort_on_alloc_failure(compile_eval_with_private_source_fallible(
        program,
        private,
        suspensible,
        eval_body,
        capabilities,
        source,
    ))
}

/// [`compile_eval_with_private_source`], reporting an allocation refusal.
#[doc(hidden)]
pub fn compile_eval_with_private_source_fallible(
    program: &Program,
    private: &[EvalPrivate],
    suspensible: bool,
    eval_body: bool,
    capabilities: EvalCapabilities,
    source: Option<&str>,
) -> PResult<CompiledFunction> {
    let mut compiler = if suspensible {
        let mut compiler = Compiler::new(false);
        compiler.async_body = true;
        compiler
    } else {
        Compiler::new(false)
    };
    // A suspensible body is a *global* eval's, which inherits nothing regardless of where the
    // call sat: `js_parse::parse_suspensible_global_eval` already rejects all three forms, and
    // these flags agree with that rather than contradicting it.
    let capabilities = if suspensible {
        EvalCapabilities::NONE
    } else {
        capabilities
    };
    compiler.eval_new_target_allowed = capabilities.new_target_allowed;
    compiler.eval_super_allowed = capabilities.super_allowed;
    compiler.eval_super_call_allowed = capabilities.super_call_allowed;
    // `evalScript` reaches this same function but evaluates a *global script*, whose
    // top-level `let` is a global lexical binding; only a real `eval` gets the
    // per-evaluation environment §19.2.1.3 creates.
    compiler.eval_body = eval_body;
    compiler.source = match source {
        Some(text) => Some(crate::alloc::try_string(text)?),
        None => None,
    };
    if !private.is_empty() {
        let mut scope: HashMap<String, PrivateUse> = HashMap::new();
        scope
            .try_reserve(private.len())
            .map_err(|_| ParseFail::OutOfMemory)?;
        for entry in private {
            let name = crate::alloc::try_clone(entry.name.as_str())?;
            let setter = match &entry.setter {
                Some(text) => Some(crate::alloc::try_clone(text.as_str())?),
                None => None,
            };
            crate::alloc::try_map_insert(
                &mut scope,
                name,
                PrivateUse {
                    kind: match entry.kind {
                        EvalPrivateKind::Field => PrivateKind::Field,
                        EvalPrivateKind::Method => PrivateKind::Method,
                        EvalPrivateKind::Getter => PrivateKind::Getter,
                        EvalPrivateKind::Setter => PrivateKind::Setter,
                    },
                    setter,
                },
            )?;
        }
        crate::alloc::try_push(&mut compiler.private_scopes, scope)?;
    }
    compiler.compile_fallible(program)
}

impl Compiler {
    /// Create a compiler.
    pub fn new(module: bool) -> Compiler {
        Compiler {
            source: None,
            module,
            eval_body: false,
            async_body: false,
            eval_new_target_allowed: false,
            eval_super_allowed: false,
            eval_super_call_allowed: false,
            stack: Vec::new(),
            private_scopes: Vec::new(),
            discard_root: false,
            exempt_put: None,
            with_seq: 0,
        }
    }

    /// Create a compiler for an `eval` body.
    /// Create a compiler for a script whose top level is an `async` function body.
    fn for_suspensible_script() -> Compiler {
        Compiler {
            source: None,
            module: false,
            eval_body: false,
            async_body: true,
            eval_new_target_allowed: false,
            eval_super_allowed: false,
            eval_super_call_allowed: false,
            stack: Vec::new(),
            private_scopes: Vec::new(),
            discard_root: false,
            exempt_put: None,
            with_seq: 0,
        }
    }

    /// Compile a whole program into its top-level function.
    pub fn compile(self, program: &Program) -> Result<CompiledFunction, SyntaxError> {
        abort_on_alloc_failure(self.compile_fallible(program))
    }

    /// [`Compiler::compile`], reporting an allocation refusal.
    ///
    /// Crate-private rather than hidden-public: the promised surface keeps
    /// `Compiler::compile`, and only the free `*_fallible` entry points above expose the
    /// fallible path outside the crate.
    pub(crate) fn compile_fallible(mut self, program: &Program) -> PResult<CompiledFunction> {
        let mut state = FnState::new("<eval>", FunctionKind::Normal);
        // A module body is *not* a script: it has no completion value, so no hidden
        // `<ret>` local and no `put_loc0` before each statement. What it shares with one
        // is having no `arguments` of its own and no receiver — see `is_module`.
        state.is_script = !self.module;
        state.is_module = self.module;
        state.is_eval_body = self.eval_body;
        // A direct eval body carries what its call site may write, so a *nested* eval can
        // inherit it again; see [`Compiler::eval_new_target_allowed`]. Every other program
        // shape starts from the false the field is born with.
        state.new_target_allowed = self.eval_new_target_allowed;
        state.super_allowed = self.eval_super_allowed;
        state.super_call_allowed = self.eval_super_call_allowed;
        if self.module {
            state.module = Some(ModuleMeta::default());
        }
        state.strict = program.strict || self.module;
        state.line = program.span.start.line;
        state.column = program.span.start.column;
        // Locals are numbered in declaration order; `<ret>` is always slot 0.
        //
        // `var_block` has to grow in step with `vars`: it is indexed by slot, so a
        // slot that only appears in one of the two arrays shifts every later
        // binding's block and silently loses the temporal-dead-zone marking for
        // the script's own blocks. A function frame has no `<ret>`, which is why
        // the misalignment only showed up at the top level.
        if !self.module {
            crate::alloc::try_push(&mut state.vars, VarDef::var("<ret>"))?;
            crate::alloc::try_push(&mut state.var_block, FUNCTION_SCOPE)?;
        }
        crate::alloc::try_push(&mut self.stack, state)?;
        // The body is its own scope, keyed by the position of the program.
        // The script body needs a key no statement can produce. Statement keys are
        // source offsets, and the program's own start offset is `0` — which is also
        // the offset of the first statement, so a top-level `{ let x }` or
        // `for (let i …)` used to share the body's block and lose its scope.
        let body_key = SCRIPT_BODY;
        self.push_block(body_key, NO_PARENT)?;
        self.state().body_block = body_key;
        // A module body opens with a re-entry guard. The host evaluates a module exactly
        // once, so the guard never fires in practice — but the reference emits it, and a
        // module function called a second time (through `eval` of its own source, say)
        // must not run its body again.
        let module_guard = if self.module {
            Some(self.new_label()?)
        } else {
            None
        };
        if let Some(body) = module_guard {
            // The guard wraps the *hoisting* too: a second evaluation of the same module
            // body must not even re-create its function declarations.
            self.emit(Opcode::PushThis, &[])?;
            self.emit_jump(Opcode::IfFalse, body, &[])?;
        }
        self.hoist(&program.body, body_key)?;
        // The scope entry is what emits the hoisted `fclosure`/store pairs, so it has to
        // come before the guard's `return_undef`: the reference's jump target sits past
        // both, and a second evaluation therefore re-creates nothing.
        self.emit_scope_enter(body_key)?;
        if let Some(body) = module_guard {
            self.emit(Opcode::ReturnUndef, &[])?;
            self.place_label(body);
        }
        // Through `stmts` rather than the loop, so a `using` region at the top level of an
        // eval'd body or a module gets its disposal epilogue like any other block.
        self.stmts(&program.body)?;
        if self.module {
            // A module has no completion value; its body simply ends.
            self.emit(Opcode::Undefined, &[])?;
            self.emit(Opcode::ReturnAsync, &[])?;
            // Top-level `await` makes the body an async function, so the host runs it as
            // a coroutine and waits. Without this the `await` opcode would suspend in a
            // body that nothing knows how to resume — which is what "a generator body ran
            // as an ordinary call" was reporting.
            if self.cur().has_await {
                self.state().kind = FunctionKind::Async;
            }
        } else if self.async_body {
            // An async body reports its completion value the same way, but through an
            // object: the function answers a promise, and resolving that promise *with*
            // the completion value would adopt a promise completion instead of reporting
            // it. `{value}` is what makes `evalScript("Promise.resolve(7)", {async:true})`
            // resolve to `{value: <promise>}` rather than to `7`.
            //
            // The shape is the reference's, byte for byte (`quickjs.c`: "wrap the return
            // value in an object so that promises can be safely returned").
            self.emit(Opcode::Object, &[])?;
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::GetLoc, &[Op::Slot(Slot::Loc(0))])?;
            self.emit(
                Opcode::PutField,
                &[Op::Atom(crate::alloc::try_atom_from_text("value")?)],
            )?;
            self.emit(Opcode::Return, &[])?;
            self.state().kind = FunctionKind::Async;
        } else {
            // The program's value is whatever the last expression statement stored in
            // the hidden `<ret>` local; `put_loc0`/`get_loc0` folding turns the common
            // case into a single `set_loc0`.
            self.emit(Opcode::GetLoc, &[Op::Slot(Slot::Loc(0))])?;
            self.emit(Opcode::Return, &[])?;
        }
        self.finish_current()
    }

    // -- emitting ----------------------------------------------------------

    fn state(&mut self) -> &mut FnState {
        self.stack.last_mut().expect("a function is being compiled")
    }

    fn cur(&self) -> &FnState {
        self.stack.last().expect("a function is being compiled")
    }

    fn emit(&mut self, op: Opcode, operands: &[Op]) -> PResult<()> {
        self.state().label_since_insn = false;
        let pos = self.cur().cur_pos;
        crate::alloc::try_push(
            &mut self.state().insns,
            Insn::Fixed {
                op,
                operands: crate::alloc::try_clone_slice(operands)?,
            },
        )?;
        crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        Ok(())
    }

    /// Reset the script's hidden return value to `undefined`.
    ///
    /// Called at the start of every statement that does not itself produce the
    /// program's value, which is how the reference keeps `if`/loop results from
    /// leaking into an eval result.
    fn reset_value(&mut self) -> PResult<()> {
        if !self.cur().is_script {
            return Ok(());
        }
        self.emit(Opcode::Undefined, &[])?;
        self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(0))])?;
        self.state().leaves_value = false;
        Ok(())
    }

    /// Whether `name` is a local or argument slot rather than a global.
    fn is_slot(&self, name: &str) -> bool {
        self.cur().vars.iter().any(|v| v.name == name)
            || self.cur().args.iter().any(|a| a.name == name)
    }

    /// `with (object) body`
    ///
    /// The boxed object lives in a hidden local marked [`VarKind::With`]. A local is
    /// what makes the object reachable from a closure created inside the block, and it
    /// is also what lets an `eval` find it: the runtime collects the active `With`
    /// locals of every frame and resolves names against them before the realm.
    ///
    /// Inside the block every name reference is spelled as "look in the with objects
    /// first", innermost outwards, and falls through to the ordinary access. The test is
    /// `in`, which is `HasProperty` — the same question the spec's Object Environment
    /// Record asks.
    fn with_stmt(&mut self, offset: u64, object: &Expr, body: &Stmt) -> PResult<()> {
        // `with (e) s` completes with `UpdateEmpty(s, undefined)` — an *empty* body still
        // produces `undefined`, it does not inherit the previous statement's value. So
        // `eval("1; with({}){}")` is `undefined` while `eval("1; with({}){2;}")` is `2`.
        // Without this the sticky `<ret>` local leaked the `1` through, the same way it
        // would for an `if` or a loop.
        self.reset_value()?;
        let name = with_local_name(offset)?;
        // The object expression is evaluated *outside* the scope this statement
        // introduces — but **inside** every enclosing one. `with (a) { with (b) {} }`
        // resolves `b` through `a` first, so taking the enclosing guards away here made
        // the inner object the literal `b` instead of `a.b`: `with (__obj) { with (__obj) }`
        // bound the inner block to `__obj` rather than to `__obj.__obj`
        // (`S13.2.2_A19_T4`).
        self.expr(object)?;
        self.emit(Opcode::ToObject, &[])?;
        self.declare_hidden_local(&name, VarKind::With)?;
        // Pushed before the store so the store itself is not guarded by an *outer*
        // `with` — the object being stored is the new one, not something to look up.
        crate::alloc::try_push(
            &mut self.state().with_names,
            crate::alloc::try_string(&name)?,
        )?;
        self.emit_var(VarAction::Put, &name)?;
        let result = self.stmt(body);
        self.state().with_names.pop();
        result
    }

    /// A hidden-local name for a pinned with-guard reference.
    ///
    /// The `with` blocks themselves name theirs from their source offset (see
    /// [`with_local_name`]), because a hoisted function declaration inside the block is
    /// compiled before the block's code is emitted and still has to find the local. A pin
    /// is a compiler-internal temporary of one expression, so a plain sequence number is
    /// enough — but it must not collide with a `with` local, which it cannot because of the
    /// distinct `<pin…>` spelling.
    fn next_with_name(&mut self) -> PResult<String> {
        self.with_seq += 1;
        crate::alloc::try_format(format_args!("<pin{}>", self.with_seq))
    }

    /// Resolve a `with`-guarded binding **now**, into a hidden local, for a store later.
    ///
    /// The hidden local holds the with object that claims `name`, or `undefined` when none
    /// does. §8.6.1 `SingleNameBinding` steps 2–4 resolve the target before the property is
    /// read and before the initialiser runs, so the `HasBinding` probe is observable at that
    /// point and only there —
    /// `destructuring/binding/keyed-destructuring-property-reference-target-evaluation-order-
    /// with-bindings` counts the order of `has` against `get`. A store that probes at the end
    /// instead puts that `has` after both.
    fn pin_with_binding(&mut self, name: &str) -> PResult<String> {
        let targets = self.visible_with_names(name)?;
        let slot = self.next_with_name()?;
        self.declare_hidden_local(&slot, VarKind::Normal)?;
        if targets.is_empty() {
            self.emit(Opcode::Undefined, &[])?;
            self.emit_var(VarAction::Put, &slot)?;
            return Ok(slot);
        }
        let done = self.new_label()?;
        let saved = std::mem::replace(&mut self.state().emitting_with_guard, true);
        // Innermost object first, exactly like every other `with` guard.
        for with_local in targets.iter().rev() {
            let next = self.new_label()?;
            self.emit_var(VarAction::Get, with_local)?;
            self.emit(
                Opcode::WithHasVar,
                &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
            )?;
            self.emit_jump(Opcode::IfFalse, next, &[])?;
            self.emit_var(VarAction::Get, with_local)?;
            self.emit_var(VarAction::Put, &slot)?;
            self.emit_jump(Opcode::Goto, done, &[])?;
            self.place_label(next);
        }
        self.emit(Opcode::Undefined, &[])?;
        self.emit_var(VarAction::Put, &slot)?;
        self.place_label(done);
        self.state().emitting_with_guard = saved;
        Ok(slot)
    }

    /// Store the value on top of the stack through a reference [`Self::pin_with_binding`]
    /// resolved: `value ->`.
    fn store_pinned_binding(&mut self, name: &str, slot: &str) -> PResult<()> {
        let plain = self.new_label()?;
        let done = self.new_label()?;
        self.emit_var(VarAction::Get, slot)?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefined, &[])?;
        self.emit_jump(Opcode::IfTrue, plain, &[])?;
        // `value obj -> obj value`, which is the operand order `with_put_var` takes.
        self.emit(Opcode::Swap, &[])?;
        self.emit(
            Opcode::WithPutVar,
            &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
        )?;
        self.emit_jump(Opcode::Goto, done, &[])?;
        self.place_label(plain);
        self.emit(Opcode::Drop, &[])?;
        let saved = std::mem::replace(&mut self.state().emitting_with_guard, true);
        self.emit_var(VarAction::Put, name)?;
        self.state().emitting_with_guard = saved;
        self.place_label(done);
        Ok(())
    }

    /// Declare a hidden local that must stay a *local* even in a script.
    ///
    /// A script's `var` is a property of the global object, but the `with` object is not
    /// part of the source program's name space at all — it only exists for the compiler
    /// and the runtime — so it goes straight into the frame's slot list.
    fn declare_hidden_local(&mut self, name: &str, kind: VarKind) -> PResult<()> {
        let state = self.state();
        if state.vars.iter().any(|v| v.name == name) {
            return Ok(());
        }
        crate::alloc::try_push(&mut state.var_block, FUNCTION_SCOPE)?;
        crate::alloc::try_push(
            &mut state.vars,
            VarDef {
                kind,
                ..VarDef::var(name)
            },
        )?;
        Ok(())
    }

    /// Emit a name access, guarded by every active `with` object.
    ///
    /// Each guard is `get_loc <with>; push_atom_value name; in; if_false <next>` and then
    /// the read itself; the outer guards and the plain access are what the `if_false`
    /// jumps to, so the innermost object wins.
    fn emit_with_guarded(&mut self, action: VarAction, name: &str) -> PResult<()> {
        let names = self.visible_with_names(name)?;
        let done = self.new_label()?;
        let mut starts = Vec::new();
        // Innermost object first: the last `with` opened is the one that shadows the
        // others, so its guard has to be the first chance to satisfy the name.
        for with_name in names.iter().rev() {
            let next = self.new_label()?;
            // `with_has_var` takes the object and carries the name as an atom. It is not
            // `in`: an Object Environment Record also consults `Symbol.unscopables`, so
            // `globalThis[Symbol.unscopables] = {v: true}` leaves `v` to the outer scope.
            self.emit_var(VarAction::Get, with_name)?;
            self.emit(
                Opcode::WithHasVar,
                &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
            )?;
            self.emit_jump(Opcode::IfFalse, next, &[])?;
            crate::alloc::try_push(&mut starts, next)?;
            // The operation is `with_get_var`/`with_put_var`, not a plain property access:
            // `GetBindingValue`/`SetMutableBinding` ask `HasProperty` **again** before
            // getting or setting. That second question is observable — a proxy's `has`
            // trap runs one more time (`get-binding-value-call-with-proxy-env` logs
            // `has, get unscopables, has, get`) and an `unscopables` getter that deletes
            // the property leaves a binding that has gone, which strict code must report
            // as a `ReferenceError` rather than write to.
            match action {
                // A store already has its value on the stack, and `with_put_var` takes the
                // pair in `put_field`'s order: object first, then the value.
                VarAction::Put | VarAction::PutInit => {
                    self.emit_var(VarAction::Get, with_name)?;
                    self.emit(Opcode::Swap, &[])?;
                    self.emit(
                        Opcode::WithPutVar,
                        &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
                    )?;
                }
                _ => {
                    self.emit_var(VarAction::Get, with_name)?;
                    self.emit(
                        Opcode::WithGetVar,
                        &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
                    )?;
                }
            }
            self.emit_jump(Opcode::Goto, done, &[])?;
            self.place_label(next);
        }
        self.emit_var(action, name)?;
        self.place_label(done);
        Ok(())
    }

    /// The `with` blocks that can shadow `name`, innermost last.
    ///
    /// A parameter or a local of this function is *inside* every `with` this function
    /// opened, so those shadow it; a `with` that was already open when this function was
    /// created is outside the function's own environment, so the local wins and that
    /// block is skipped. See [`FnState::inherited_with_names`].
    fn visible_with_names(&self, name: &str) -> PResult<Vec<String>> {
        let state = self.cur();
        // The hidden `<with…>` locals are how the guard reaches its own objects, so they
        // must never be guarded themselves — not by their own block (which would recurse)
        // and not by an enclosing one (which would ask a `with` object whether it has a
        // property called `<with>`, always answer no, and waste the chain). Source can
        // never spell these names, so exempting all of them changes nothing else.
        if state.with_names.iter().any(|hidden| hidden == name) {
            return Ok(Vec::new());
        }
        // Every compiler-generated local is named `<…>`, which no program can spell, so a
        // `with` object can never legitimately own one. Guarding them was a wasted
        // `HasProperty` per access — and for a *store* it was visibly wrong: the pinned
        // reference a destructuring binding keeps (`<with2>` and friends) is written right
        // after a guard already ran, so the extra probe showed up in
        // `…-target-evaluation-order-with-bindings`'s log as `binding::<with2>`.
        if name.starts_with('<') && name.ends_with('>') {
            return Ok(Vec::new());
        }
        let start = if self.is_slot(name) {
            state.inherited_with_names
        } else {
            0
        };
        let mut out = Vec::new();
        for hidden in state.with_names[start..].iter() {
            if hidden.as_str() != name {
                crate::alloc::try_push(&mut out, crate::alloc::try_string(hidden)?)?;
            }
        }
        Ok(out)
    }

    /// Compile `x` as a **reference** to the with object's property, resolving the object
    /// once for the whole read-modify-write.
    ///
    /// `x += 1`, `x++` and `x ||= v` read and then write the same name. Two independent
    /// guards get that wrong the moment the read changes the answer: with
    /// `{ get x(){ delete this.x; return 2 } }`, `with (o) { x++ }` reads through the
    /// getter — which removes the property — and then the write's own guard no longer
    /// finds it, so the store landed on the *global* `x` and `o.x` stayed `undefined`. The
    /// reference resolves the base once (`with_make_ref`) and reuses it for both halves.
    ///
    /// The same shape comes out of compiling the name as a **member** of the with object:
    /// `get_field2`/`put_field` already evaluate their receiver once, and the hidden
    /// `<with>` local holds exactly the object the guard just tested. So each candidate
    /// object gets `if the name is bound here, compile as `this.name`; otherwise fall
    /// through to the next object`, and the last fallback is the ordinary name.
    fn with_reference(
        &mut self,
        name: &str,
        guarded: &mut dyn FnMut(&mut Self, &str) -> PResult<()>,
        plain: &mut dyn FnMut(&mut Self) -> PResult<()>,
    ) -> PResult<()> {
        let targets = self.visible_with_names(name)?;
        if targets.is_empty() {
            return plain(self);
        }
        let done = self.new_label()?;
        // The fallback branch runs after every guard has answered "not here", so the name
        // is definitely **not** a property of any with object. Its own accesses must not
        // be guarded again: the guard would run *after* the right-hand side and would now
        // succeed, which is exactly the `with (scope) { x = (scope.x = 2, 1) }` case —
        // §6.2.3.2 resolves `x` once, before the assignment expression runs, and the store
        // must land on the binding that resolution found
        // (`expressions/assignment/S11.13.1_A6_T3`).
        let saved_exempt = self.exempt_put.replace(crate::alloc::try_string(name)?);
        let result = self.with_reference_inner(name, &targets, guarded, plain, done);
        self.exempt_put = saved_exempt;
        self.place_label(done);
        result
    }

    fn with_reference_inner(
        &mut self,
        name: &str,
        targets: &[String],
        guarded: &mut dyn FnMut(&mut Self, &str) -> PResult<()>,
        plain: &mut dyn FnMut(&mut Self) -> PResult<()>,
        done: Label,
    ) -> PResult<()> {
        let Some((innermost, outer)) = targets.split_last() else {
            return plain(self);
        };
        let next = self.new_label()?;
        self.emit_var(VarAction::Get, innermost)?;
        self.emit(
            Opcode::WithHasVar,
            &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
        )?;
        self.emit_jump(Opcode::IfFalse, next, &[])?;
        guarded(self, innermost)?;
        self.emit_jump(Opcode::Goto, done, &[])?;
        self.place_label(next);
        self.with_reference_inner(name, outer, guarded, plain, done)
    }

    /// `delete name`, honouring any enclosing `with`.
    ///
    /// Inside a `with` the name may be a property of the with object, and then `delete`
    /// removes *that* property instead of touching the outer binding —
    /// `with (o) { delete p }` answers `true` and leaves `o` without `p` even when a
    /// global `p` exists. Left to the resolver it deleted the global instead, so the
    /// `statements/with/S12.10_A1.*` family then saw a `ReferenceError` on every later
    /// `p`.
    ///
    /// Emitted as a sequence here rather than during resolution because a resolution slot
    /// holds one instruction, and this is a loop over the with objects plus a fallback.
    fn delete_ident(&mut self, name: &str) -> PResult<()> {
        let names = (self.cur().with_names).try_clone()?;
        let done = self.new_label()?;
        let mut starts = Vec::new();
        if !names.is_empty() {
            self.state().emitting_with_guard = true;
            // Innermost object first, like the read/write guard: the last `with` opened is
            // the one that shadows the others.
            for with_name in names.iter().rev() {
                let next = self.new_label()?;
                self.emit_var(VarAction::Get, with_name)?;
                self.emit(
                    Opcode::WithHasVar,
                    &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
                )?;
                self.emit_jump(Opcode::IfFalse, next, &[])?;
                // `delete` takes the receiver then the key.
                self.emit_var(VarAction::Get, with_name)?;
                self.emit(
                    Opcode::PushAtomValue,
                    &[Op::Atom(crate::alloc::try_atom_from_text(name)?)],
                )?;
                self.emit(Opcode::Delete, &[])?;
                self.emit_jump(Opcode::Goto, done, &[])?;
                self.place_label(next);
                crate::alloc::try_push(&mut starts, next)?;
            }
            self.state().emitting_with_guard = false;
        }
        // The fallback: not a property of any with object, so the ordinary rule applies.
        let pos = self.cur().cur_pos;
        let block = self.cur().current_block;
        crate::alloc::try_push(
            &mut self.state().insns,
            Insn::DeleteVar {
                name: crate::alloc::try_string(name)?,
                block,
            },
        )?;
        crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        if !names.is_empty() {
            self.place_label(done);
        }
        Ok(())
    }

    fn emit_var(&mut self, action: VarAction, name: &str) -> PResult<()> {
        // Peephole: `put_x v` followed by `get_x v` becomes `set_x v`, which
        // stores and keeps the value in one instruction. The reference does this
        // in a post-pass; folding it at emit time keeps instruction indices
        // stable, which matters because labels are recorded as indices.
        //
        // Only slots have a `set_` form: a global is stored with `put_var` and
        // read with `get_var`, and the reference does not fold those.
        //
        // A label between the two cancels the fold. `set_x v` leaves the value on
        // the stack, which is only equivalent when the read immediately follows the
        // store; when a jump target sits in between, the store must *consume* the
        // value and the read must fetch it afresh. A loop head is exactly that
        // case — `for (var i = 0; i < 3; i++)` stores the initialiser, then the
        // condition re-reads it — and folding across the label would make the
        // condition compare whatever the previous iteration left on the stack.
        if action == VarAction::Get {
            let is_slot = self.is_slot(name);
            let at_label = std::mem::take(&mut self.state().label_since_insn);
            //
            // `arguments` is excluded because the reference treats it as a special
            // binding: it is initialised once and read many times, and folding its
            // initialisation into a `set_` would leave the object on the stack where
            // the reference leaves nothing.
            if is_slot
                && name != "arguments"
                && !at_label
                && let Some(Insn::Var {
                    action: previous,
                    name: previous_name,
                    ..
                }) = self.state().insns.last_mut()
                && *previous == VarAction::Put
                && previous_name == name
            {
                *previous = VarAction::Set;
                return Ok(());
            }
        }
        // Inside a `with`, every name lookup consults the with objects first. Two names
        // are exempt:
        //
        // * the hidden `<with…>` locals themselves, or the guard would recurse;
        // * a name this function **declares** — a parameter, a `var`, or a `let` of the
        //   current body. `with` sits *outside* the function's own environment, so a
        //   function declared inside a `with` still resolves its own bindings first:
        //   `with (o) { function f(){ var value = "x" } }` writes `f`'s local `value`, not
        //   `o.value`. Guarding it anyway wrote through to the with object whenever it
        //   happened to have the name, which is why
        //   `statements/with/S12.10_A1.7` saw `myObj.value` change. The runtime's
        //   `eval_binding_value` already models the same order.
        // A store whose reference was already resolved (see `exempt_put`).
        let exempt = matches!(
            action,
            VarAction::Put | VarAction::PutInit | VarAction::PutRef
        ) && self.exempt_put.as_deref() == Some(name);
        if exempt {
            self.exempt_put = None;
        }
        let guarded = !exempt
            && !self.visible_with_names(name)?.is_empty()
            && matches!(action, VarAction::Get | VarAction::Put | VarAction::PutInit)
            && !self.state().emitting_with_guard;
        if guarded {
            self.state().emitting_with_guard = true;
            self.emit_with_guarded(action, name)?;
            self.state().emitting_with_guard = false;
            return Ok(());
        }
        let block = self.cur().current_block;
        self.state().label_since_insn = false;
        let pos = self.cur().cur_pos;
        let in_params = self.cur().in_params;
        crate::alloc::try_push(
            &mut self.state().insns,
            Insn::Var {
                action,
                name: crate::alloc::try_string(name)?,
                block,
                in_params,
            },
        )?;
        crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        Ok(())
    }

    fn new_label(&mut self) -> PResult<Label> {
        let state = self.state();
        crate::alloc::try_push(&mut state.labels, None)?;
        Ok(Label(state.labels.len() as u32 - 1))
    }

    fn place_label(&mut self, label: Label) {
        let index = self.cur().insns.len();
        self.state().label_since_insn = true;
        self.state().labels[label.0 as usize] = Some(index);
    }

    fn emit_jump(&mut self, op: Opcode, label: Label, extra: &[Op]) -> PResult<()> {
        let mut operands = crate::alloc::tvec![Op::Label(label)];
        crate::alloc::try_extend_slice(&mut operands, extra)?;
        self.emit(op, &operands)?;
        Ok(())
    }

    // -- scopes ------------------------------------------------------------

    /// Start a new lexical scope inside `parent`.
    fn push_block(&mut self, key: u64, parent: u64) -> PResult<()> {
        let state = self.state();
        if crate::alloc::try_set_insert(&mut state.block_keys, key)? {
            crate::alloc::try_push(&mut state.blocks, Block { key, parent })?;
        }
        state.current_block = key;
        Ok(())
    }

    /// Emit the code that runs when a lexical scope is entered.
    ///
    /// Every `let`/`const`/`class` binding starts out in the temporal dead zone,
    /// so entering its block marks it uninitialised. Hoisted function
    /// declarations are created here instead, which is why a call before the
    /// declaration still works.
    ///
    /// The order is not obvious: bindings are emitted in *reverse* declaration
    /// order, because the reference walks its scope chain, which is built by
    /// prepending.
    fn emit_scope_enter(&mut self, block: u64) -> PResult<()> {
        // Only *this* scope's hoisted declarations are consumed here; the rest stay in the
        // list for the scope that owns them. `std::mem::take` used to empty the whole list,
        // so entering an outer scope threw away every nested block's function
        // declarations: `function h(){ { function k(){} } return k; }` answered
        // `undefined`, and `{ function g(){} }` was `undefined` even *inside* the block.
        // That is one Annex B rule the engine otherwise implements (a sloppy-mode function
        // in a block is also a `var` of the enclosing function), and it is what makes the
        // `for (const ctor of ctors) { function f(){} … }` shape in test262 work.
        let mut hoisted = std::mem::take(&mut self.state().hoisted);
        let mut rest = crate::alloc::try_vec_with_capacity(hoisted.len())?;
        let mut mine: Vec<(HoistTarget, u32)> = Vec::new();
        for (owner, target, pool_index) in hoisted.drain(..) {
            if owner == block {
                crate::alloc::try_push(&mut mine, (target, pool_index))?;
            } else {
                crate::alloc::try_push(&mut rest, (owner, target, pool_index))?;
            }
        }
        self.state().hoisted = rest;
        mine.sort_by_key(|(target, _)| match target {
            HoistTarget::Arg(index) | HoistTarget::Loc(index) => *index,
            HoistTarget::Global(_) => u32::MAX,
        });
        for (target, pool_index) in mine {
            self.emit(Opcode::Fclosure, &[Op::Const(pool_index)])?;
            match target {
                HoistTarget::Arg(index) => {
                    self.emit(Opcode::PutArg, &[Op::Slot(Slot::Arg(index))])?
                }
                HoistTarget::Loc(index) => {
                    self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(index))])?
                }
                HoistTarget::Global(name) => {
                    // A global binding lives in a reference cell, so the store
                    // goes through `put_var_ref` while reads use `get_var`.
                    let block = self.cur().current_block;
                    let pos = self.cur().cur_pos;
                    let in_params = self.cur().in_params;
                    crate::alloc::try_push(
                        &mut self.state().insns,
                        Insn::Var {
                            action: VarAction::PutRef,
                            name,
                            block,
                            in_params,
                        },
                    )?;
                    crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
                }
            }
        }
        for index in self.block_vars_reversed(block)? {
            self.emit(
                Opcode::SetLocUninitialized,
                &[Op::Slot(Slot::Loc(index as u32))],
            )?;
        }
        Ok(())
    }

    /// Emit the code that runs when a lexical scope is exited.
    ///
    /// A captured binding has to be closed: detaching its reference cell freezes
    /// the value the binding had when the block ended, which is what a closure
    /// created inside the block must keep seeing.
    fn emit_scope_leave(&mut self, block: u64) -> PResult<()> {
        for index in self.block_vars_reversed(block)? {
            if self.cur().vars[index].is_captured {
                self.emit(Opcode::CloseLoc, &[Op::Slot(Slot::Loc(index as u32))])?;
            }
        }
        Ok(())
    }

    /// Locals declared in `block`, in reverse declaration order.
    fn block_vars_reversed(&self, block: u64) -> PResult<Vec<usize>> {
        let state = self.cur();
        let mut out: Vec<usize> = Vec::new();
        for index in 0..state.vars.len() {
            if state.var_block.get(index).copied() != Some(block)
                || !state.vars[index].is_lexical
                // A derived constructor's `this` is lexical but is not initialised by
                // entering the scope: `check_ctor` proves it, so its dead-zone marker
                // was emitted with the constructor's own prologue.
                || state.vars[index].name == "this"
                // A strict-mode block function declaration is lexical, but it is
                // initialised *by* the scope entry (`Fclosure` `PutLoc` above), so it
                // must not be overwritten with a dead-zone marker afterwards — that
                // made `{ function f(){} f() }` throw inside its own block.
                || state.vars[index].kind.is_hoisted_declaration()
            {
                continue;
            }
            crate::alloc::try_push(&mut out, index)?;
        }
        out.reverse();
        Ok(out)
    }

    /// Declare a local, even at the top level of a script.
    ///
    /// A `catch` parameter is always a local: the reference puts it in the
    /// function's own variable list (`1: catch e`), never in the global object,
    /// because it only exists while the handler runs.
    fn declare_local(&mut self, _name: &str, def: VarDef) -> PResult<u32> {
        let state = self.state();
        let index = state.vars.len() as u32;
        // A `catch` parameter belongs to a scope even though it is not lexical: the
        // runtime instantiates it per handler entry, but it never sits in the
        // temporal dead zone.
        let block = if def.is_lexical || def.kind == crate::bytecode::VarKind::Catch {
            state.current_block
        } else {
            0
        };
        crate::alloc::try_push(&mut state.var_block, block)?;
        crate::alloc::try_push(&mut state.vars, def)?;
        Ok(index)
    }

    fn declare(&mut self, name: &str, def: VarDef) -> PResult<u32> {
        if self.cur().is_module
            && self.cur().current_block == self.cur().body_block
            && !matches!(def.kind, VarKind::Using | VarKind::UsingMethod)
        {
            // Only the body's own block: a `let` inside a module-level `{}` is still an
            // ordinary local of that block, not a module variable.
            //
            // A `using` binding is excluded on purpose, and the reference excludes it in
            // the same place (`var_def_type != JS_VAR_DEF_USING`, with the comment
            // "'using' variables are currently not exported in modules"): a module-level
            // `using` is an ordinary *local* of the module body function, not a module
            // cell. Two things follow, and both are what the reference does — `export {a}`
            // of a `using` binding is "exported variable 'a' does not exist", and
            // disposal works, because the disposal epilogue addresses locals by slot.
            //
            // The hidden dispose-method variable is excluded for a stronger reason: it is
            // *always* a local (`add_scope_var` in the reference), and it must sit
            // immediately after its value so `using_dispose` can find it at `slot + 1`.
            return self.declare_module(name, &def);
        }
        if self.cur().declares_globally(&def) {
            self.declare_global(name, &def)?;
            return Ok(0);
        }
        let state = self.state();
        let index = state.vars.len() as u32;
        let block = if def.is_lexical {
            state.current_block
        } else {
            0
        };
        crate::alloc::try_push(&mut state.var_block, block)?;
        crate::alloc::try_push(&mut state.vars, def)?;
        Ok(index)
    }

    /// Declare a `using` binding and its cached dispose method, returning both slots.
    ///
    /// The two are adjacent by construction, because `using_dispose` addresses the pair as
    /// `(value, value + 1)` — the reference does the same and documents the constraint.
    fn declare_using(&mut self, name: &str) -> PResult<(u32, u32)> {
        let mut def = VarDef::lexical(name);
        def.kind = VarKind::Using;
        // A `using` binding is immutable, exactly like a `const`: assigning to one is a
        // `TypeError` at run time, which is what `using-invalid-assignment-*-for` assert.
        // `VarDef::lexical` leaves `is_const` false, so the store would have landed.
        def.is_const = true;
        let value = self.declare(name, def)?;
        let mut method = VarDef::lexical(using_method_name(name)?);
        method.kind = VarKind::UsingMethod;
        let method_slot = self.declare(&using_method_name(name)?, method)?;
        Ok((value, method_slot))
    }

    /// The slot a `using` binding's dispose method lives in.
    fn using_method_slot(&self, name: &str) -> PResult<Option<u32>> {
        let hidden = using_method_name(name)?;
        Ok(self
            .cur()
            .vars
            .iter()
            .position(|var| var.name == hidden)
            .map(|index| index as u32))
    }

    // -- statements --------------------------------------------------------

    fn stmt(&mut self, stmt: &Stmt) -> PResult<()> {
        self.stmt_labelled(stmt, &[])
    }

    /// Compile a statement that a chain of labels names.
    ///
    /// Only a loop consumes `labels`; every other statement ignores them (the
    /// parser has already rejected a label on a statement that cannot use it).
    fn stmt_labelled(&mut self, stmt: &Stmt, labels: &[String]) -> PResult<()> {
        // Only a *top-level* expression statement supplies the program's value.
        let saved = self.cur().leaves_value;
        self.state().leaves_value =
            matches!(stmt.kind, StmtKind::Expr(_)) && self.cur().stmt_depth == 0;
        self.state().stmt_depth += 1;
        let result = self.stmt_inner(stmt, labels);
        self.state().stmt_depth -= 1;
        // A nested statement never contributes the program's value, so the flag
        // the wrapper set above is what survives.
        let produced = self.cur().leaves_value && self.cur().stmt_depth == 0;
        self.state().leaves_value = produced;
        let _ = saved;
        result
    }

    fn stmt_inner(&mut self, stmt: &Stmt, labels: &[String]) -> PResult<()> {
        match &stmt.kind {
            StmtKind::Empty | StmtKind::Debugger => {}
            StmtKind::Expr(expr) => {
                // The statement's first token is a position the reference records: an
                // expression statement is the `hasexpr:` arm of `js_parse_statement`,
                // which calls `emit_source_pos(s, s->token.ptr)` before parsing it. That
                // is why an error from a construct with no position of its own (`[...it]`
                // with a throwing iterator, `` `${x}` ``) reports the statement's start.
                let saved = self.cur().cur_pos;
                self.state().cur_pos = Some(expr.span.start);
                // An expression statement's value is thrown away — except in a
                // script, where it becomes the program's result. `assign` reads this
                // and clears it, so a nested assignment still produces a value.
                self.state().discard_value = !self.cur().is_script;
                let result = self.expr(expr);
                self.state().discard_value = false;
                result?;
                if std::mem::take(&mut self.state().no_value) {
                    // A store whose value was discarded left nothing to drop.
                } else if self.cur().is_script {
                    // The program's value lands in the hidden `<ret>` local.
                    self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(0))])?;
                } else {
                    self.emit(Opcode::Drop, &[])?;
                }
                // Restored last: the trailing `drop` is part of the statement, and in the
                // reference it simply inherits whatever the expression last recorded.
                self.state().cur_pos = saved;
            }
            StmtKind::Block(body) => {
                if body.is_empty() {
                    // An empty block has no bindings and emits no instructions: entering
                    // its scope is a no-op, so keeping it out of the block tables keeps
                    // deeply repetitive scripts from paying for scopes nobody can observe.
                    // (The parser still records the statement; only compilation skips it.)
                    return Ok(());
                }
                // The block's declarations were hoisted with its enclosing
                // statement list, so there is nothing left to declare here.
                let key = stmt.span.start.offset as u64;
                let parent = self.cur().current_block;
                self.push_block(key, parent)?;
                self.emit_scope_enter(key)?;
                // A block is where a `using` region lives, so its statements have to go
                // through `stmts`: that is what emits the disposal epilogue.
                self.stmts(body)?;
                self.emit_scope_leave(key)?;
                self.state().current_block = parent;
            }
            StmtKind::VarDecl(decl) => self.var_decl(decl)?,
            // A function declaration was already instantiated when its scope was
            // entered. Only Annex B's block functions do anything here: evaluating
            // the declaration copies the block's current lexical value out to the
            // enclosing variable environment. Doing that at block entry instead made
            // `with` see the copy too early and let a parameter be overwritten.
            StmtKind::FuncDecl(func) => self.copy_annex_b_function(func)?,
            StmtKind::If { test, cons, alt } => {
                self.reset_value()?;
                let else_label = self.new_label()?;
                let end_label = self.new_label()?;
                self.expr(test)?;
                self.emit_jump(Opcode::IfFalse, else_label, &[])?;
                self.stmt(cons)?;
                if alt.is_some() {
                    self.emit_jump(Opcode::Goto, end_label, &[])?;
                }
                self.place_label(else_label);
                if let Some(alt) = alt {
                    self.stmt(alt)?;
                    self.place_label(end_label);
                }
            }
            StmtKind::While { test, body } => {
                self.reset_value()?;
                let top = self.new_label()?;
                let end = self.new_label()?;
                self.place_label(top);
                self.expr(test)?;
                // The condition's false branch and `break` share one target,
                // which is why a `while` loop needs only one end label.
                self.emit_jump(Opcode::IfFalse, end, &[])?;
                self.loop_body(body, labels, top, end)?;
                self.emit_jump(Opcode::Goto, top, &[])?;
                self.place_label(end);
            }
            StmtKind::DoWhile { body, test } => {
                self.reset_value()?;
                let top = self.new_label()?;
                let cont = self.new_label()?;
                let end = self.new_label()?;
                self.place_label(top);
                // `continue` in a `do…while` runs the test, so it lands on `cont`
                // rather than on the loop head.
                self.loop_body(body, labels, cont, end)?;
                self.place_label(cont);
                self.expr(test)?;
                self.emit_jump(Opcode::IfTrue, top, &[])?;
                self.place_label(end);
            }
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => {
                self.reset_value()?;
                let for_key = stmt.span.start.offset as u64;
                let for_parent = self.cur().current_block;
                self.push_block(for_key, for_parent)?;
                self.emit_scope_enter(for_key)?;
                let mut using_head = None;
                if let Some(init) = init {
                    match &**init {
                        ForInit::VarDecl(decl) if decl.kind.is_using() => {
                            // A `using` resource declared in the head lives until the whole
                            // statement ends, not one iteration, so the disposal region has
                            // to wrap the loop — and there may be several of them, each
                            // needing its own region so that a later initialiser that
                            // throws still disposes the earlier resources
                            // (`initializer-disposed-if-subsequent-initializer-throws-in-forstatement-head`).
                            using_head = Some(decl);
                        }
                        ForInit::VarDecl(decl) => {
                            self.var_decl(decl)?;
                        }
                        ForInit::Expr(expr) => {
                            // The head's value is discarded. Saying so lets an
                            // assignment store with `put` instead of `dup`+`put`, which
                            // is what the reference emits — and the difference matters:
                            // a `dup`/`drop` pair around the store gives the peephole a
                            // chance to fold the store into the *condition's* read.
                            self.state().discard_value = true;
                            let result = self.expr(expr);
                            self.state().discard_value = false;
                            result?;
                            if !std::mem::take(&mut self.state().no_value) {
                                self.emit(Opcode::Drop, &[])?;
                            }
                        }
                    }
                }
                // A `using` head's resource is disposed when the statement ends, on every
                // way out: `break`, `return`, an exception, and reaching the end.
                let flow = match using_head {
                    Some(decl) => self.for_using_head(
                        decl, 0, init, test, update, body, labels, for_key, for_parent,
                    ),
                    None => {
                        self.for_loop_tail(init, test, update, body, labels, for_key, for_parent)
                    }
                };
                flow?;
            }
            StmtKind::Return(value) => self.return_stmt(value.as_deref())?,
            StmtKind::Throw(expr) => {
                self.expr(expr)?;
                self.emit(Opcode::Throw, &[])?;
            }
            StmtKind::Break(_) | StmtKind::Continue(_) => {
                // Labels and loops are wired up in a later milestone; a bare
                // break/continue jumps to the innermost enclosing target, which
                // the loop helpers register.
                self.control_transfer(stmt)?;
            }
            StmtKind::Labeled { label, body } => {
                self.labeled(label, body, stmt)?;
            }
            StmtKind::Switch {
                discriminant,
                cases,
            } => {
                self.switch(discriminant, cases, stmt)?;
            }
            StmtKind::Try {
                block,
                handler,
                finalizer,
            } => {
                self.try_stmt(stmt, block, handler.as_deref(), finalizer.as_deref())?;
            }
            StmtKind::ForIn { left, right, body } => {
                self.for_in_of(stmt, left.as_ref(), right, body, ForLoopKind::In, labels)?;
            }
            StmtKind::ForOf {
                left,
                right,
                body,
                is_await,
            } => {
                let kind = if *is_await {
                    ForLoopKind::AwaitOf
                } else {
                    ForLoopKind::Of
                };
                self.for_in_of(stmt, left.as_ref(), right, body, kind, labels)?;
            }
            StmtKind::With { object, body } => {
                self.with_stmt(stmt.span.start.offset as u64, object, body)?
            }
            StmtKind::ClassDecl(class) => self.class_definition(class, false)?,
            // `import` emits nothing: hoisting already bound its names, and the host
            // fills their cells before the body runs.
            StmtKind::Import(_) => {}
            StmtKind::Export(decl) => self.export_stmt(decl)?,
        }
        Ok(())
    }

    /// Compile `return`, running every enclosing finalizer on the way out.
    ///
    /// `nip_catch` is what makes this possible: it discards everything on the stack
    /// down to and including the `catch` offset while keeping the return value on
    /// top, so the frame the finalizer sees has the same shape as on the normal
    /// path.
    fn return_stmt(&mut self, value: Option<&Expr>) -> PResult<()> {
        let mut has_value = value.is_some();
        if let Some(expr) = value {
            // `return f(x)` is a tail call *only* when nothing has to happen to the
            // value afterwards. A `finally` or an open iterator in scope forces the
            // normal path, because the cleanup has to run after the call returns —
            // which is exactly what a tail call refuses to do.
            //
            // A **generator or async function** never tail-calls either: its `return` is
            // not a return to the caller but `return_async`, which reads the value off the
            // stack and finishes the coroutine. A tail call replaces the frame and hands
            // the callee's result straight to whoever resumed us, so the value vanished and
            // `it.next(42)` answered `{done: true, value: undefined}` for
            // `function* g(){ return f(yield) }`. The reference emits `call1` plus
            // `return_async` there and has no tail form for a suspending body at all.
            let plain = !self.cur().is_suspending()
                // A derived constructor's return is not just the value: a non-object answer
                // becomes `this`, so the frame has to survive to run that.
                && self.cur().ctor_kind != CtorKind::Derived
                && self
                    .cur()
                    .jump_targets
                    .iter()
                    .all(|target| target.finally_label.is_none() && !target.has_iterator);
            if plain && self.expr_if_tail_call(expr)? {
                // A tail call never reaches `expr`, so the direct-eval bookkeeping has to
                // happen here as well.
                self.note_direct_eval(expr)?;
                return Ok(());
            }
            self.expr(expr)?;
        }
        // `return v` in an *async generator* awaits `v` before anything else happens —
        // `AsyncGeneratorYield`/`AsyncGeneratorReturn` settle the value first, and the
        // reference's `emit_return` puts the `await` ahead of the `finally` unwinding for
        // exactly that reason ("the await must be done before handling the finally in case
        // it raises an exception").
        if has_value && self.cur().kind == FunctionKind::AsyncGenerator {
            self.emit(Opcode::Await, &[])?;
            self.state().has_await = true;
        }
        has_value = self.emit_unwind_for_return(has_value)?;
        // A generator or async function does not return to its caller: it either
        // finishes, and the value becomes `{value, done: true}`, or it suspends.
        // `return_async` is the "finished" half, and it reads the value off the stack
        // rather than carrying it, which is what the resume machinery expects.
        if self.cur().is_suspending() {
            if !has_value {
                self.emit(Opcode::Undefined, &[])?;
            }
            self.emit(Opcode::ReturnAsync, &[])?;
            return Ok(());
        }
        // A derived constructor's result is `this` whenever the body does not answer an
        // object, and `this` is a local in the dead zone until `super()` returns — which is
        // why reading it here is also what turns `constructor(){ return; }` into the
        // ReferenceError the reference reports. The interpreter could not do this on its
        // own: by the time it sees `undefined` come back, the frame that held `this` is
        // gone, and `construct`'s own idea of `this` is the placeholder it made before the
        // body ran (`derived-class-return-override-with-{undefined,empty}`).
        if self.cur().ctor_kind == CtorKind::Derived {
            if !has_value {
                self.emit_var(VarAction::Get, "this")?;
                self.emit(Opcode::Return, &[])?;
                return Ok(());
            }
            // `return <expr>` is only *sometimes* `this`: `undefined` is, any other
            // primitive is a `TypeError` (raised by `construct`), and an object replaces
            // `this` outright. Which one it is can only be known at run time.
            let keep = self.new_label()?;
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::IsUndefined, &[])?;
            self.emit_jump(Opcode::IfFalse, keep, &[])?;
            self.emit(Opcode::Drop, &[])?;
            self.emit_var(VarAction::Get, "this")?;
            self.place_label(keep);
            self.emit(Opcode::Return, &[])?;
            return Ok(());
        }
        if has_value {
            self.emit(Opcode::Return, &[])?;
        } else {
            self.emit(Opcode::ReturnUndef, &[])?;
        }
        Ok(())
    }

    /// Close an iterator: the reference's `emit_iterator_close`.
    ///
    /// The synchronous form is one opcode. The asynchronous one has to *await* the inner
    /// `return` — §7.4.6 calls the method and then `Await`s its result — so it is an inline
    /// sequence, and three details in it are load-bearing:
    ///
    /// * the iterator object is compared against `undefined` first, because a loop that
    ///   ran to completion clears that slot rather than closing an exhausted iterator;
    /// * a missing `return` method is not an error, so it is tested for `undefined`/`null`;
    /// * `preserve_completion` keeps whatever was underneath (the return value of the
    ///   function being left), which is why one branch ends on `nip` and the other on `drop`.
    fn emit_iterator_close(&mut self, is_async: bool, preserve_completion: bool) -> PResult<()> {
        if !is_async {
            if preserve_completion {
                self.emit(Opcode::Rot3r, &[])?;
                self.emit(Opcode::Undefined, &[])?;
            }
            self.emit(Opcode::IteratorClose, &[])?;
            return Ok(());
        }
        if preserve_completion {
            // `iter next completion -> completion iter`
            self.emit(Opcode::Nip, &[])?;
            self.emit(Opcode::Swap, &[])?;
        } else {
            // `iter next catch_offset -> iter`
            self.emit(Opcode::Drop, &[])?;
            self.emit(Opcode::Drop, &[])?;
        }
        let done = self.new_label()?;
        let no_return = self.new_label()?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefined, &[])?;
        self.emit_jump(Opcode::IfTrue, done, &[])?;
        self.emit(
            Opcode::GetField2,
            &[Op::Atom(crate::alloc::try_atom_from_text("return")?)],
        )?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefinedOrNull, &[])?;
        self.emit_jump(Opcode::IfTrue, no_return, &[])?;
        self.emit(Opcode::CallMethod, &[Op::Int(0)])?;
        self.emit(Opcode::Await, &[])?;
        self.state().has_await = true;
        self.emit_jump(Opcode::Goto, done, &[])?;
        self.place_label(no_return);
        self.emit(Opcode::Drop, &[])?;
        self.place_label(done);
        self.emit(Opcode::Drop, &[])?;
        Ok(())
    }

    /// Emit the finalizer/iterator cleanup for leaving the current position with a
    /// return, and report whether a value is now on the stack for it to carry.
    ///
    /// Shared by `return` and by the `return(v)` half of a `yield`: both abandon every
    /// enclosing `finally` at once, and the two used to be separate — the `yield` path
    /// simply emitted `return_async`, so `it.return()` ended the generator without ever
    /// running `finally` blocks the body was sitting inside.
    fn emit_unwind_for_return(&mut self, mut has_value: bool) -> PResult<bool> {
        let targets = (self.cur().jump_targets).try_clone()?;
        for target in targets.iter().rev() {
            if target.finally_label.is_none() && !target.has_iterator {
                continue;
            }
            if !has_value {
                // The cleanup expects a value to pass through; with nothing to
                // return, `undefined` stands in.
                self.emit(Opcode::Undefined, &[])?;
                has_value = true;
            }
            self.emit(Opcode::NipCatch, &[])?;
            if target.has_iterator {
                // Rewind to the loop's own slots and hand the close a dummy catch offset:
                // the loop is being abandoned, so there is nothing left to catch.
                self.emit_iterator_close(target.is_async_iterator, true)?;
            } else if let Some(finally) = target.finally_label {
                self.emit_jump(Opcode::Gosub, finally, &[])?;
            }
        }
        Ok(has_value)
    }

    /// Compile a statement list, stopping at the first statement that cannot
    /// fall through.
    fn stmts(&mut self, body: &[Stmt]) -> PResult<()> {
        for (index, stmt) in body.iter().enumerate() {
            // A `using` declaration is not just a binding: everything after it, to the end
            // of the list, runs inside its disposal region. Compiling the rest of the list
            // recursively is what gives nested regions their innermost-first order.
            if Self::using_declaration(stmt).is_some() {
                return self.using_region(stmt, &body[index + 1..]);
            }
            self.stmt(stmt)?;
            if Self::terminates(stmt) {
                break;
            }
        }
        Ok(())
    }

    /// The declaration a `using` statement carries, if it is one.
    fn using_declaration(stmt: &Stmt) -> Option<&VarDecl> {
        match &stmt.kind {
            StmtKind::VarDecl(decl) if decl.kind.is_using() => Some(decl),
            _ => None,
        }
    }

    /// Compile `decl` and then the rest of its block, disposing when the block ends.
    ///
    /// The shape mirrors a `try`/`finally`, and deliberately so: the disposal has to run on
    /// every way out of the block — reaching its end, `return`, `break`, `continue`, and an
    /// exception — and this engine already funnels all of those through `catch` plus
    /// `gosub`. Registering the region as a jump target with a `finally_label` is what makes
    /// `return` and `break` dispose without knowing anything about `using`.
    ///
    /// ```text
    ///   <declaration>              value -> x, method -> x+1
    ///   catch CATCH                <- an exception in the rest lands here
    /// REST:
    ///   <the rest of the block>
    ///   drop                       <- the catch offset, on the fall-through path
    ///   undefined; gosub DISPOSE; drop
    ///   goto END
    /// CATCH:
    ///   using_dispose x            <- merges the failure into the pending exception
    ///   throw
    /// DISPOSE:
    ///   using_dispose_init
    ///   using_dispose x
    ///   using_dispose_end          <- rethrows if a dispose failed
    ///   ret
    /// END:
    /// ```
    fn using_region(&mut self, stmt: &Stmt, rest: &[Stmt]) -> PResult<()> {
        let Some(decl) = Self::using_declaration(stmt) else {
            unreachable!("using_region is only called for a using declaration");
        };
        self.using_declarator(stmt, decl, 0, rest)
    }

    /// One declarator of a `using` declaration, plus the region around everything after it.
    ///
    /// A `using` may list several resources — `using a = x, b = y;` — and each one is
    /// disposed when the block ends, in **reverse** order: §14.3.1.4 pushes them onto
    /// `DisposableResourceStack` in source order and §9.5.5 disposes from the top. Nesting
    /// one region per declarator gives exactly that, because the inner region ends first
    /// (`multiple-resources-disposed-in-reverse-order`). Compiling only the first left the
    /// rest undisposed.
    fn using_declarator(
        &mut self,
        stmt: &Stmt,
        decl: &VarDecl,
        index: usize,
        rest: &[Stmt],
    ) -> PResult<()> {
        let Some(declarator) = decl.declarators.get(index) else {
            return self.stmts(rest);
        };
        // `using` binds a plain identifier and has no pattern form, which the parser
        // enforces; the region still has to know *which* slot to dispose.
        let name = match &declarator.target.kind {
            PatternKind::Ident(ident) => Some(crate::alloc::try_string(&ident.name)?),
            _ => None,
        };
        let single = Stmt {
            kind: StmtKind::VarDecl(VarDecl {
                kind: decl.kind,
                declarators: crate::alloc::tvec![(declarator).try_clone()?],
                span: declarator.span,
            }),
            span: declarator.span,
        };
        self.stmt(&single)?;
        let Some(name) = name else {
            // Unreachable for a well-formed `using`, but a bare `using` with no declarator
            // must not make the compiler panic.
            return self.using_declarator(stmt, decl, index + 1, rest);
        };
        let Some(value_slot) = self.using_value_slot(&name) else {
            // Declared globally, which the parser rules out for a script; a module's
            // top level is a scope, and there the disposal stays a known gap.
            return self.using_declarator(stmt, decl, index + 1, rest);
        };
        // A block that ends in a `return` or a `throw` never reaches its own epilogue; the
        // exit path already disposed.
        let live = !rest.last().is_some_and(Self::terminates);
        let _ = stmt;
        self.using_region_around(
            value_slot,
            live,
            decl.kind == VarDeclKind::AwaitUsing,
            |compiler| compiler.using_declarator(stmt, decl, index + 1, rest),
        )
    }

    /// One `using` declarator of a `for` head, wrapped in its disposal region, and then the
    /// next — so the resources nest inside-out and dispose in reverse order.
    #[allow(clippy::too_many_arguments)]
    fn for_using_head(
        &mut self,
        decl: &VarDecl,
        index: usize,
        init: &Option<Node<ForInit>>,
        test: &Option<Node<Expr>>,
        update: &Option<Node<Expr>>,
        body: &Stmt,
        labels: &[String],
        for_key: u64,
        for_parent: u64,
    ) -> PResult<()> {
        let Some(declarator) = decl.declarators.get(index) else {
            return self.for_loop_tail(init, test, update, body, labels, for_key, for_parent);
        };
        let name = match &declarator.target.kind {
            PatternKind::Ident(ident) => Some(crate::alloc::try_string(&ident.name)?),
            _ => None,
        };
        self.var_decl(&VarDecl {
            kind: decl.kind,
            declarators: crate::alloc::tvec![(declarator).try_clone()?],
            span: declarator.span,
        })?;
        let Some(slot) = name.and_then(|name| self.using_value_slot(&name)) else {
            return self.for_using_head(
                decl,
                index + 1,
                init,
                test,
                update,
                body,
                labels,
                for_key,
                for_parent,
            );
        };
        self.using_region_around(
            slot,
            true,
            decl.kind == VarDeclKind::AwaitUsing,
            |compiler| {
                compiler.for_using_head(
                    decl,
                    index + 1,
                    init,
                    test,
                    update,
                    body,
                    labels,
                    for_key,
                    for_parent,
                )
            },
        )
    }

    /// The half of a `for` statement that runs inside its head's disposal region: the
    /// per-iteration bindings, the test, the body and the update.
    ///
    /// Split out so that a `using` head can wrap exactly this much — see the
    /// `StmtKind::For` arm — because the resource lives as long as the statement.
    #[allow(clippy::too_many_arguments)]
    fn for_loop_tail(
        &mut self,
        init: &Option<Node<ForInit>>,
        test: &Option<Node<Expr>>,
        update: &Option<Node<Expr>>,
        body: &Stmt,
        labels: &[String],
        for_key: u64,
        for_parent: u64,
    ) -> PResult<()> {
        // A `let`/`const` in the head gets a *fresh binding per iteration*,
        // so a closure made in the body captures that iteration's value
        // instead of sharing one. The reference expresses this with
        // `close_loc`, which swaps in a new reference cell holding the
        // current value; the three points below are the ones it uses — after
        // the initialiser, before the update, and after the loop.
        let loop_bindings = match init.as_deref() {
            Some(ForInit::VarDecl(decl)) if decl.kind != VarDeclKind::Var => {
                let mut names: Vec<String> = Vec::new();
                for declarator in &decl.declarators {
                    let mut idents = Vec::new();
                    declarator.target.bound_names(&mut idents);
                    for ident in idents {
                        crate::alloc::try_push(&mut names, ident.name)?;
                    }
                }
                names
            }
            _ => Vec::new(),
        };
        // The reference also closes right after the initialiser, so the first
        // iteration's closures get their own cell rather than sharing the one
        // the initialiser wrote into.
        for name in &loop_bindings {
            let pos = self.cur().cur_pos;
            crate::alloc::try_push(
                &mut self.state().insns,
                Insn::CloseCaptured {
                    name: crate::alloc::try_string(name)?,
                    block: for_key,
                },
            )?;
            crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        }
        let top = self.new_label()?;
        let cont = self.new_label()?;
        let end = self.new_label()?;
        self.place_label(top);
        if let Some(test) = test {
            self.expr(test)?;
            self.emit_jump(Opcode::IfFalse, end, &[])?;
        }
        // `continue` runs the update expression first, so it lands on
        // `cont`, which sits just before the update.
        self.loop_body(body, labels, cont, end)?;
        self.place_label(cont);
        // Each iteration ends with a fresh cell, so the closures the body just
        // created keep the cell they captured and the update writes to a new
        // one. Without this every closure in the loop shares one binding.
        let binding_block = for_key;
        for name in &loop_bindings {
            let pos = self.cur().cur_pos;
            crate::alloc::try_push(
                &mut self.state().insns,
                Insn::CloseCaptured {
                    name: crate::alloc::try_string(name)?,
                    block: binding_block,
                },
            )?;
            crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        }
        if let Some(update) = update {
            self.state().discard_value = true;
            let result = self.expr(update);
            self.state().discard_value = false;
            result?;
            if !std::mem::take(&mut self.state().no_value) {
                self.emit(Opcode::Drop, &[])?;
            }
        }
        self.emit_jump(Opcode::Goto, top, &[])?;
        self.place_label(end);
        self.emit_scope_leave(for_key)?;
        self.state().current_block = for_parent;
        Ok(())
    }

    /// The slot a `using` binding's value lives in.
    fn using_value_slot(&self, name: &str) -> Option<u32> {
        self.cur()
            .vars
            .iter()
            .position(|var| var.name == name && var.kind == VarKind::Using)
            .map(|index| index as u32)
    }

    /// Wrap `inside` in a disposal region for the resource in `value_slot`.
    ///
    /// Shared between a `using` statement — which owns the rest of its block — and a
    /// `for (using x of …)` body, which owns only one iteration. The shape mirrors a
    /// `try`/`finally`, deliberately: the disposal has to run on every way out — reaching
    /// the end, `return`, `break`, `continue`, and an exception — and this engine already
    /// funnels all of those through `catch` plus `gosub`. Registering the region as a jump
    /// target with a `finally_label` is what makes `return` and `break` dispose without
    /// knowing anything about `using`.
    ///
    /// ```text
    ///   catch CATCH                <- an exception inside lands here
    ///   <inside>
    ///   drop                       <- the catch offset, on the fall-through path
    ///   undefined; gosub DISPOSE; drop
    ///   goto END
    /// CATCH:
    ///   using_dispose slot         <- merges the failure into the pending exception
    ///   throw
    /// DISPOSE:
    ///   using_dispose_init
    ///   using_dispose slot
    ///   using_dispose_end          <- rethrows if a dispose failed
    ///   ret
    /// END:
    /// ```
    fn using_region_around(
        &mut self,
        value_slot: u32,
        live: bool,
        is_await_using: bool,
        inside: impl FnOnce(&mut Self) -> PResult<()>,
    ) -> PResult<()> {
        let catch_label = self.new_label()?;
        let end_label = self.new_label()?;
        let dispose_label = self.new_label()?;
        // Entry point shared by both completions: the normal one falls into it after
        // `using_dispose_init`, the abrupt one `gosub`s straight to it with its state ready.
        let body_label = self.new_label()?;
        // Where the abrupt completion enters the disposal subroutine: the state is on the
        // stack, one slot below the return address `gosub` pushes.
        let abrupt_label = self.new_label()?;

        self.emit_jump(Opcode::Catch, catch_label, &[])?;
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: None,
            continue_label: None,
            // The catch offset is the one thing on the stack that leaving has to remove.
            drop_count: 1,
            finally_label: Some(dispose_label),
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;
        inside(self)?;
        self.pop_jump_target();

        if live {
            self.emit(Opcode::Drop, &[])?;
            self.emit(Opcode::Undefined, &[])?;
            self.emit_jump(Opcode::Gosub, dispose_label, &[])?;
            self.emit(Opcode::Drop, &[])?;
            self.emit_jump(Opcode::Goto, end_label, &[])?;
        }

        // An exception unwinds to here with the thrown value on the stack, which is exactly
        // the shape `using_dispose` expects as its error state.
        //
        // For an `await using` binding the abrupt path has to run the **same awaited**
        // epilogue as the normal one — `Dispose(resource, hint, method)` awaits the
        // disposal whatever the completion was — and it enters it with the thrown value as
        // the error state. Calling the plain `using_dispose` here instead left the async
        // disposer's promise unhandled and lost its failure entirely: the body's own error
        // came out unmerged and the rejection was reported as an unhandled promise
        // (`await-using/throws-suppressederror-if-multiple-errors-during-disposal`).
        self.place_label(catch_label);
        if is_await_using {
            // `[thrown] -> [completion, state]`, the shape the epilogue expects on entry.
            self.emit(Opcode::Undefined, &[])?;
            self.emit(Opcode::Swap, &[])?;
            self.emit_jump(Opcode::Gosub, abrupt_label, &[])?;
            // Unreachable: `using_dispose_end` throws the (possibly merged) error.
            self.emit(Opcode::Throw, &[])?;
        } else {
            self.emit(Opcode::UsingDispose, &[Op::Slot(Slot::Loc(value_slot))])?;
            self.emit(Opcode::Throw, &[])?;
        }

        self.place_label(dispose_label);
        // Inside the subroutine the return value and the `gosub` return address are both
        // live, and neither an outer finalizer nor another region may run before this one
        // has finished.
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: None,
            continue_label: None,
            drop_count: 2,
            finally_label: None,
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;
        self.emit(Opcode::UsingDisposeInit, &[])?;
        // The normal path falls through; the abrupt one arrives here and puts its state
        // above the return address `gosub` just pushed, which is the order the body
        // expects (the state is what `using_dispose_end` pops, the address is what `ret`
        // pops).
        self.emit_jump(Opcode::Goto, body_label, &[])?;
        self.place_label(abrupt_label);
        self.emit(Opcode::Swap, &[])?;
        self.place_label(body_label);
        if is_await_using {
            // `AsyncDisposableStack`'s order: call the method, **await** its result, and
            // fold a rejection into the error state. The catch is what turns that
            // rejection — which arrives as an exception from `await` — into the merged
            // error, so one failure is rethrown as itself and two become a
            // `SuppressedError` (§27.1.3.3's `DisposeResources` steps 5–6).
            //
            // The shape is the reference's `js_emit_dispose_scope`, adapted to this
            // engine's error-state protocol: `using_dispose_init` pushed the state and
            // `using_dispose_end` will consume it, so both arms have to leave it in place.
            let catch_label = self.new_label()?;
            let merged_label = self.new_label()?;
            self.emit_jump(Opcode::Catch, catch_label, &[])?;
            self.emit(
                Opcode::UsingDisposeAsync,
                &[Op::Slot(Slot::Loc(value_slot))],
            )?;
            self.emit(Opcode::Await, &[])?;
            // The awaited value, and the catch offset the successful path still holds.
            self.emit(Opcode::Drop, &[])?;
            self.emit(Opcode::Drop, &[])?;
            self.emit_jump(Opcode::Goto, merged_label, &[])?;
            self.place_label(catch_label);
            self.emit(Opcode::UsingDisposeMerge, &[])?;
            self.place_label(merged_label);
            self.state().has_await = true;
        } else {
            self.emit(Opcode::UsingDispose, &[Op::Slot(Slot::Loc(value_slot))])?;
        }
        self.emit(Opcode::UsingDisposeEnd, &[])?;
        self.pop_jump_target();
        self.emit(Opcode::Ret, &[])?;
        self.place_label(end_label);
        Ok(())
    }

    /// Declare every name a statement list introduces, before compiling any of
    /// it, so a reference that appears textually before a declaration still
    /// resolves.
    ///
    /// Declarations are walked in source order because that is the order the
    /// reference numbers its slots in: `let a; var b;` gives `a` slot 0 and `b`
    /// slot 1, while `var b; let a;` gives the opposite. `var` and function
    /// declarations hoist out to the function scope; lexical names belong to the
    /// block they were written in, which `block` records.
    fn hoist(&mut self, body: &[Stmt], block: u64) -> PResult<()> {
        let saved = self.cur().current_block;
        self.state().current_block = block;
        self.record_block_lexicals(block, body)?;
        let result = self.hoist_list(body);
        // Only now is every binding of this scope known, so the deferred function
        // bodies can be compiled against the finished list. Compiled at its own
        // declaration instead, a body that names a `var` written further down would
        // have resolved that name as a global.
        if result.is_ok() {
            let deferred = std::mem::take(&mut self.state().deferred_funcs);
            let mut outcome = Ok(());
            for (owner, func, with_names, annex_b_copy) in deferred {
                let previous = self.cur().current_block;
                let saved_with = std::mem::replace(&mut self.state().with_names, with_names);
                self.state().current_block = owner;
                outcome = self.func_decl(&func, annex_b_copy);
                self.state().current_block = previous;
                self.state().with_names = saved_with;
                if outcome.is_err() {
                    break;
                }
            }
            self.state().current_block = saved;
            return outcome;
        }
        // `current_block` is restored by the caller for a block statement, since
        // it needs it set while compiling; only clean up on the hoist path.
        self.state().current_block = saved;
        result
    }

    fn hoist_list(&mut self, body: &[Stmt]) -> PResult<()> {
        for stmt in body {
            self.hoist_stmt(stmt)?;
        }
        Ok(())
    }

    /// Whether a statement always transfers control away, making everything after
    /// it in the same list unreachable.
    ///
    /// The reference drops such statements in `skip_dead_code`, so `return 1;
    /// let x = 2;` compiles to the same bytecode as `return 1;`.
    fn terminates(stmt: &Stmt) -> bool {
        matches!(
            stmt.kind,
            StmtKind::Return(_) | StmtKind::Throw(_) | StmtKind::Break(_) | StmtKind::Continue(_)
        )
    }

    fn hoist_stmt(&mut self, stmt: &Stmt) -> PResult<()> {
        match &stmt.kind {
            StmtKind::VarDecl(decl) => {
                for declarator in &decl.declarators {
                    let mut names = Vec::new();
                    declarator.target.bound_names(&mut names);
                    for name in names {
                        let text = crate::alloc::try_string(&name.name)?;
                        if decl.kind == VarDeclKind::Var {
                            let def = VarDef::var((text).try_clone()?);
                            self.declare_var(&text, def)?;
                        } else if decl.kind.is_using() {
                            // Two adjacent slots: the resource, then the dispose method
                            // snapshotted at declaration. `using_dispose` reads them as a
                            // pair `(slot, slot + 1)`, so nothing may be declared between
                            // them — which is why both are declared here, in one step,
                            // rather than the method being added at emission time.
                            self.declare_using(&text)?;
                        } else {
                            let def = if decl.kind == VarDeclKind::Const {
                                VarDef::constant((text).try_clone()?)
                            } else {
                                VarDef::lexical((text).try_clone()?)
                            };
                            self.declare(&text, def)?;
                        }
                    }
                }
            }
            StmtKind::FuncDecl(func) => {
                // §14.1.2 / B.3.3: where a function declaration binds depends on
                // **where it is written** and **whether the code is strict**.
                //
                // * At the top level of a function body, a script or a module — always a
                //   `var` binding of that scope.
                // * Inside a block (or `switch` case) in **sloppy** code — Annex B
                //   B.3.3.1 makes it *also* a `var` of the enclosing function, and the
                //   value is copied out to that `var` when the declaration is evaluated.
                // * Inside a block in **strict** code — a block-scoped lexical binding
                //   and nothing else. `{ function f(){} } f` is a `ReferenceError`
                //   (`function-code/block-decl-onlystrict` and its `switch` siblings,
                //   plus `global-code/{block,switch-*}-decl-strict`).
                //
                // Binding it as a `var` unconditionally made the strict case leak `f`
                // into the enclosing function, so both the leading and trailing `f`
                // reference in the test resolved instead of throwing.
                let nested = self.cur().current_block != self.cur().body_block;
                // B.3.3.1's `var`-hoisting covers **plain** function declarations only. An
                // `async function` or a generator in a block is block-scoped in sloppy
                // code too — `switch (0) { default: function* x(){} } x` is a
                // `ReferenceError` where `function x(){}` would have created a `var`
                // (the parser makes the same distinction: see `plain_fn_names`).
                let block_scoped = nested;
                let mut annex_b_copy = false;
                if let Some(name) = &func.name {
                    if block_scoped {
                        // Lexical: lives in the block and is invisible outside it, but —
                        // unlike `let` — it is *initialised* by the block's entry
                        // (`VarKind::FunctionDecl` is what `is_hoisted_declaration`
                        // answers true for, which keeps `emit_scope_enter` from writing a
                        // dead-zone marker over the function it just created).
                        let mut def = VarDef::lexical(crate::alloc::try_string(&name.name)?);
                        def.is_const = false;
                        // A generator or `async` function declaration is a different
                        // kind in the reference's dumps, so keep the distinction.
                        def.kind = if func.is_async || func.is_generator {
                            crate::bytecode::VarKind::NewFunctionDecl
                        } else {
                            crate::bytecode::VarKind::FunctionDecl
                        };
                        // Duplicate plain function declarations in one block share a
                        // single lexical binding. Adding a second slot makes reads
                        // keep seeing the first (uninitialised) slot while the
                        // hoisted `Fclosure` writes the second, and the reference
                        // gives duplicate declarations one binding too.
                        let has_same_block_lexical =
                            self.cur().vars.iter().enumerate().any(|(index, var)| {
                                var.name == name.name
                                    && var.is_lexical
                                    && self.cur().var_block.get(index).copied()
                                        == Some(self.cur().current_block)
                            });
                        // This test must see the scopes before this declaration adds its
                        // own lexical binding. After `declare` the block always contains
                        // one, which would incorrectly suppress the Annex B `var` and its
                        // copy for every ordinary block function.
                        let has_lexical_before = self.has_lexical_in_scope_chain(&name.name);
                        if !has_same_block_lexical {
                            self.declare(&crate::alloc::try_string(&name.name)?, def)?;
                        }
                        // Sloppy plain block functions are *also* Annex B functions:
                        // the enclosing variable environment gets a `var` binding,
                        // which starts out undefined (the block's lexical binding is
                        // the function from block entry onwards) and is filled only
                        // when the declaration statement is evaluated. See
                        // `stmt_inner`'s `FuncDecl` arm for that copy.
                        //
                        // A parameter of the same name owns the variable-environment
                        // binding; B.3.3.1 does not instantiate another one, and the
                        // argument value must survive. `eval('var f')` and other early
                        // errors have already been decided by the parser.
                        if self.annex_b_function_has_var(func) && !has_lexical_before {
                            let mut def = VarDef::var(crate::alloc::try_string(&name.name)?);
                            if self.cur().declares_globally(&def) {
                                def.kind = crate::bytecode::VarKind::GlobalFunctionDecl;
                            }
                            self.declare_var(&crate::alloc::try_string(&name.name)?, def)?;
                            annex_b_copy = true;
                        }
                    } else {
                        // A function declaration is a `var` binding that happens to
                        // hold a function, not a lexical one.
                        let mut def = VarDef::var(crate::alloc::try_string(&name.name)?);
                        // Marked so that an `eval` establishing it can apply
                        // `CanDeclareGlobalFunction` rather than the laxer `var` rule. Only
                        // the *global* form is marked: the kind is printed by the
                        // disassembler, and a local function declaration is `var g` there,
                        // exactly like the reference.
                        if self.cur().declares_globally(&def) {
                            def.kind = crate::bytecode::VarKind::GlobalFunctionDecl;
                        }
                        self.declare_var(&crate::alloc::try_string(&name.name)?, def)?;
                    }
                }
                // The function object is created when the scope is entered, so it
                // exists before the declaration is reached. Its body is compiled
                // *after* this scope's hoisting finishes, so a name it uses resolves
                // even when the `var` that declares it comes later in the source.
                let owner = self.cur().current_block;
                // The `with` blocks open at the declaration, carried along because the body
                // is compiled *after* the enclosing scope finished hoisting — by then
                // `with_names` has been popped, and a body that lost them resolved the
                // shadowed name as a global (`staging/sm/Function/10.2.1.1.6.js`).
                let with_names = (self.cur().with_names).try_clone()?;
                let pair = (owner, (func).try_clone()?, with_names, annex_b_copy);
                let state = self.state();
                crate::alloc::try_push(&mut state.deferred_funcs, pair)?;
            }
            StmtKind::ClassDecl(class) => {
                if let Some(name) = &class.name {
                    self.declare(
                        &crate::alloc::try_string(&name.name)?,
                        VarDef::lexical(crate::alloc::try_string(&name.name)?),
                    )?;
                }
            }
            // A module's imports are bound before any of its code runs, and its exports
            // declare the very bindings they export — so both hoist the declarations
            // their `StmtKind` arm will later emit code for.
            StmtKind::Import(decl) => self.hoist_import(decl)?,
            StmtKind::Export(decl) => self.hoist_export(decl)?,
            StmtKind::Block(inner) => self.hoist_block(stmt.span.start.offset as u64, inner)?,
            StmtKind::If { cons, alt, .. } => {
                self.hoist_stmt(cons)?;
                if let Some(alt) = alt {
                    self.hoist_stmt(alt)?;
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::DoWhile { body, .. }
            | StmtKind::Labeled { body, .. } => self.hoist_stmt(body)?,
            // A `with` body is hoisted **inside** the block's scope, because a function
            // declaration in it is compiled after hoisting finishes and its body has to
            // see the with object — `with (o) { function f(){ return o_property } }` is a
            // closure over the object, and a body compiled outside the scope resolved the
            // name as a global (`staging/sm/Function/10.2.1.1.6.js`).
            StmtKind::With { body, .. } => {
                let name = with_local_name(stmt.span.start.offset as u64)?;
                self.declare_hidden_local(&name, VarKind::With)?;
                crate::alloc::try_push(&mut self.state().with_names, name)?;
                let result = self.hoist_stmt(body);
                self.state().with_names.pop();
                result?
            }
            StmtKind::For { init, body, .. } => {
                // A `for` head gets its own scope even when it declares nothing,
                // because `let` in the head is scoped to the loop.
                let key = stmt.span.start.offset as u64;
                let parent = self.cur().current_block;
                self.push_block(key, parent)?;
                if let Some(init) = init
                    && let ForInit::VarDecl(decl) = &**init
                {
                    self.hoist_stmt(&Stmt::new(
                        StmtKind::VarDecl((decl).try_clone()?),
                        stmt.span,
                    ))?;
                }
                self.hoist_stmt(body)?;
                self.state().current_block = parent;
            }
            StmtKind::ForIn { left, body, .. } | StmtKind::ForOf { left, body, .. } => {
                let key = stmt.span.start.offset as u64;
                let parent = self.cur().current_block;
                self.push_block(key, parent)?;
                if let ForHead::VarDecl(decl) = &**left {
                    self.hoist_stmt(&Stmt::new(
                        StmtKind::VarDecl((decl).try_clone()?),
                        stmt.span,
                    ))?;
                }
                self.hoist_stmt(body)?;
                self.state().current_block = parent;
            }
            StmtKind::Try {
                block,
                handler,
                finalizer,
            } => {
                self.hoist_block(Self::try_block_key(stmt, TryPart::Block), block)?;
                let try_parent = self.cur().current_block;
                if let Some(handler) = handler {
                    // The catch parameter belongs to the function scope, not to a
                    // block: it is a `catch` binding rather than a `let`, so it is
                    // never in the temporal dead zone and `emit_scope_enter` must
                    // not mark it uninitialised. It still has to be declared before
                    // the handler body is hoisted, so it takes the slot the
                    // reference gives it (bindings are numbered in source order).
                    if let Some(pattern) = &handler.param {
                        // The parameter gets its own scope, so entering the handler
                        // does not have to re-declare it. It is not lexical, so it
                        // is never marked uninitialised.
                        let key = Self::try_block_key(stmt, TryPart::Param);
                        let parent = self.cur().current_block;
                        self.push_block(key, parent)?;
                        // A destructuring parameter binds several names, one slot each,
                        // in the order they are written. The reference declares those as
                        // `let`s rather than as one `catch` binding — its dump prints
                        // `0: let e` for `catch ({e})` but `0: catch e` for `catch (e)` —
                        // so the kind follows the shape of the parameter.
                        //
                        // Neither form is in the dead zone: the stores run as the handler
                        // is entered, so both use the unchecked `put_loc`.
                        let destructures = !matches!(pattern.kind, PatternKind::Ident(_));
                        let mut names = Vec::new();
                        pattern.bound_names(&mut names);
                        for name in names {
                            let def = VarDef {
                                name: crate::alloc::try_string(&name.name)?,
                                is_const: false,
                                is_lexical: destructures,
                                kind: if destructures {
                                    crate::bytecode::VarKind::LexicalCatch
                                } else {
                                    crate::bytecode::VarKind::Catch
                                },
                                is_captured: false,
                                scope_level: 0,
                                scope_next: None,
                            };
                            self.declare_local(&crate::alloc::try_string(&name.name)?, def)?;
                        }
                        // The handler body nests inside the parameter's scope, so the
                        // body's bindings chain on to the parameter (the reference
                        // prints `let y [next:1]`, pointing at `e`).
                        self.state().current_block = key;
                    }
                    self.hoist_block(Self::try_block_key(stmt, TryPart::Catch), &handler.body)?;
                    // Back to the block the `try` itself lives in, so the finalizer
                    // is a sibling of the handler rather than nested in it.
                    self.state().current_block = try_parent;
                }
                if let Some(finalizer) = finalizer {
                    self.hoist_block(Self::try_block_key(stmt, TryPart::Finally), finalizer)?;
                }
            }
            StmtKind::Switch { cases, .. } => {
                let key = stmt.span.start.offset as u64;
                let parent = self.cur().current_block;
                self.push_block(key, parent)?;
                for case in cases {
                    self.record_block_lexicals(key, &case.body)?;
                    self.hoist_list(&case.body)?;
                }
                self.state().current_block = parent;
            }
            _ => {}
        }
        Ok(())
    }

    /// Hoist a nested statement list, which is its own lexical scope.
    fn hoist_block(&mut self, key: u64, body: &[Stmt]) -> PResult<()> {
        if body.is_empty() {
            return Ok(());
        }
        let parent = self.cur().current_block;
        self.push_block(key, parent)?;
        self.record_block_lexicals(key, body)?;
        self.hoist_list(body)?;
        self.state().current_block = parent;
        Ok(())
    }

    /// Remember the lexical names a statement list declares directly, before the
    /// statements are walked. Only bindings belonging to this statement list are
    /// recorded; nested blocks record their own when they are hoisted.
    fn record_block_lexicals(&mut self, block: u64, body: &[Stmt]) -> PResult<()> {
        for stmt in body {
            match &stmt.kind {
                StmtKind::VarDecl(decl) if decl.kind != VarDeclKind::Var => {
                    for declarator in &decl.declarators {
                        let mut names = Vec::new();
                        declarator.target.bound_names(&mut names);
                        for name in names {
                            crate::alloc::try_push(
                                &mut self.state().block_lexicals,
                                (block, name.name, false),
                            )?;
                        }
                    }
                }
                StmtKind::ClassDecl(class) => {
                    if let Some(name) = &class.name {
                        let entry = (block, crate::alloc::try_string(&name.name)?, false);
                        let state = self.state();
                        crate::alloc::try_push(&mut state.block_lexicals, entry)?;
                    }
                }
                StmtKind::FuncDecl(func) if block != self.cur().body_block => {
                    if let Some(name) = &func.name {
                        let entry = (block, crate::alloc::try_string(&name.name)?, true);
                        let state = self.state();
                        crate::alloc::try_push(&mut state.block_lexicals, entry)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A block key for one part of a `try` statement.
    ///
    /// The three parts are three separate scopes, so they cannot share the key a
    /// statement's own offset would give them: the try block, the handler body and
    /// the finalizer would then look like one scope, and their `let` bindings would
    /// be marked uninitialised only on entering the first of them.
    fn try_block_key(stmt: &Stmt, part: TryPart) -> u64 {
        (stmt.span.start.offset as u64) * 4 + part as u64
    }

    /// Declare a `var`: it lives in the function's own scope, not the block's.
    fn declare_var(&mut self, name: &str, def: VarDef) -> PResult<()> {
        if self.cur().is_module {
            self.declare_module(name, &def)?;
            return Ok(());
        }
        if self.cur().declares_globally(&def) {
            self.declare_global(name, &def)?;
            return Ok(());
        }
        let state = self.state();
        // Only a binding of *this* function scope counts as "already declared". A
        // parameter or a block-scoped `let` of the same name is a different binding that
        // the new `var` shadows, and needs a slot of its own.
        //
        // Counting them made a named function expression's own name vanish:
        // `function n() { let n = 1 }` found the `let` and returned early, so no
        // function-scope slot was ever pushed. The prologue that initialises the name then
        // resolved `n` at block 0, skipped the block-scoped binding (a different block) and
        // walked out through the closure table — writing the function into the *global*
        // `n`. That is `scope-lex-open` under `expressions/call` and three siblings.
        if state.vars.iter().enumerate().any(|(index, v)| {
            v.name == name
                && state.var_block.get(index).copied() == Some(FUNCTION_SCOPE)
                && !v.is_lexical
        }) {
            return Ok(());
        }
        // A `var` belongs to the function scope, never to the enclosing block.
        crate::alloc::try_push(&mut state.var_block, FUNCTION_SCOPE)?;
        crate::alloc::try_push(&mut state.vars, def)?;
        Ok(())
    }

    /// Declare `name` as a binding of the parameter scope, returning its slot.
    fn declare_param_var(&mut self, name: &str) -> PResult<u32> {
        declare_param_var_at(self.state(), name)
    }

    /// Declare one of the parameter list's own bindings: a `let` of the parameter scope.
    ///
    /// The `scope_next` chain is the reference's. Bindings are prepended to their scope,
    /// so each points at the one declared before it and the oldest ends the chain with
    /// `-2` (`ARG_SCOPE_END`); the dump prints exactly that, and the chain is what the
    /// runtime walks when it instantiates them.
    fn declare_param_binding(&mut self, name: &str) -> PResult<u32> {
        let state = self.state();
        let previous = state
            .vars
            .iter()
            .enumerate()
            .rev()
            .find(|(index, var)| {
                state.var_block.get(*index).copied() == Some(PARAM_SCOPE) && var.is_lexical
            })
            .map(|(index, _)| index as i32);
        let index = state.vars.len() as u32;
        crate::alloc::try_push(&mut state.var_block, PARAM_SCOPE)?;
        let mut def = VarDef::lexical(name);
        // A scope of its own, so the dump prints `[next:…]`. The parameter scope is not
        // the function's, and its bindings are initialised one by one rather than all at
        // once — which is exactly what the dead zone needs.
        def.scope_level = 1;
        def.scope_next = Some(previous.unwrap_or(-2));
        crate::alloc::try_push(&mut state.vars, def)?;
        Ok(index)
    }

    /// The slot of a parameter-list binding, if the list has one by that name.
    fn param_binding_slot(&self, name: &str) -> Option<u32> {
        let state = self.cur();
        state
            .vars
            .iter()
            .enumerate()
            .position(|(index, var)| {
                var.name == name
                    && var.is_lexical
                    && state.var_block.get(index).copied() == Some(PARAM_SCOPE)
            })
            .map(|index| index as u32)
    }

    /// Every parameter-list binding, in declaration order.
    fn param_binding_names(&self) -> PResult<Vec<String>> {
        let state = self.cur();
        let mut names = Vec::new();
        for (index, var) in state.vars.iter().enumerate() {
            if !var.is_lexical || state.var_block.get(index).copied() != Some(PARAM_SCOPE) {
                continue;
            }
            crate::alloc::try_push(&mut names, crate::alloc::try_string(&var.name)?)?;
        }
        Ok(names)
    }

    /// The body's own binding for `name`, as opposed to the parameter's copy of it.
    fn body_var_slot(&self, name: &str) -> Option<u32> {
        let state = self.cur();
        state
            .vars
            .iter()
            .enumerate()
            .find(|(index, var)| {
                var.name == name && state.var_block.get(*index).copied() == Some(FUNCTION_SCOPE)
            })
            .map(|(index, _)| index as u32)
    }

    /// Give the *parameter* scope an `arguments` binding if the parameter list mentions
    /// one.
    ///
    /// With parameter expressions the reference creates two: an unmapped one in the
    /// argument scope, for the defaults and anything they close over, and the body's own.
    /// They are separate bindings, which is what makes
    /// `(a = eval("var arguments = 1"), p = () => arguments) => { var arguments = 2 }`
    /// report 1 from `p` and 2 from the body.
    fn provide_param_arguments(&mut self) -> PResult<()> {
        if !self.cur().has_parameter_expressions {
            return Ok(());
        }
        let mentioned = self.cur().needs_param_arguments
            || self
                .cur()
                .insns
                .iter()
                .any(|insn| matches!(insn, Insn::Var { name, in_params: true, .. } if name == "arguments"));
        if !mentioned {
            return Ok(());
        }
        let slot = self.declare_param_var("arguments")?;
        let magic = if self.cur().strict || !self.cur().simple_parameter_list {
            0
        } else {
            1
        };
        self.prepend_initialiser_to(
            slot,
            Insn::Fixed {
                op: Opcode::SpecialObject,
                operands: crate::alloc::tvec![Op::Int(magic)],
            },
        )?;
        Ok(())
    }

    /// [`Compiler::prepend_initialiser`] for a slot rather than a name.
    fn prepend_initialiser_to(&mut self, slot: u32, producer: Insn) -> PResult<()> {
        let current = self.stack.len() - 1;
        let init = [
            producer,
            Insn::Fixed {
                op: Opcode::PutLoc,
                operands: crate::alloc::tvec![Op::Slot(Slot::Loc(slot))],
            },
        ];
        let inserted = init.len();
        for (index, instruction) in init.into_iter().enumerate() {
            crate::alloc::try_insert(&mut self.stack[current].insns, index, instruction)?;
        }
        // `insn_pos` is index-aligned with `insns`, so the prologue needs one entry per
        // instruction inserted or every position after it shifts. That is not cosmetic: the
        // position table is what identifies a **direct eval call site** at run time
        // (`run_eval_script` matches the current position against `eval_sites`), so a
        // shifted entry made an eval resolve as *indirect* — `eval("arguments")` then
        // answered `'arguments' is not defined` instead of the caller's object.
        self.stack[current]
            .insn_pos
            .splice(0..0, std::iter::repeat_n(None, inserted));
        for placed in self.stack[current].labels.iter_mut().flatten() {
            *placed += inserted;
        }
        self.state().label_since_insn = false;
        Ok(())
    }

    /// Give the function an `arguments` binding if its body mentions one.
    ///
    /// The check runs on the *instruction* stream rather than the AST: by this point
    /// every reference has become an `Insn::Var`, so scanning is exact and needs no
    /// AST walker. Declaring lazily matters for more than tidiness — always declaring
    /// would renumber every later local slot and stop the bytecode matching the
    /// reference, which only adds the binding when the body uses it.
    ///
    /// `arguments` is a local, initialised at the top of the body by
    /// `special_object`; that is the reference's shape, so the disassembly agrees.
    fn provide_arguments(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if self.stack[current].is_script || self.stack[current].is_module {
            // A module has no `arguments` binding; referring to it is a ReferenceError,
            // which is exactly what an unbound name produces.
            return Ok(());
        }
        // An arrow has no `arguments` of its own: the binding belongs to the enclosing
        // function, which is why `() => arguments` sees the caller's arguments.
        if self.stack[current].is_arrow {
            if self.mentions("arguments") {
                self.ensure_enclosing_arguments()?;
            }
            return Ok(());
        }
        // §10.2.1.3 step 24: `argumentsObjectNeeded` is false when the parameter list
        // itself binds `arguments`. `function f(arguments) { return arguments }` answers
        // the *argument* (`S13_A15_T1`); declaring the implicit binding anyway made its
        // prologue `put` resolve to the parameter's slot — a parameter is looked up before
        // the function scope — and overwrite it with the arguments object.
        if self.stack[current]
            .args
            .iter()
            .any(|arg| arg.name == "arguments")
        {
            return Ok(());
        }
        // Only a *body* mention needs the body's binding: the parameter list has one of
        // its own (see [`Compiler::provide_param_arguments`]).
        //
        // `delete arguments` counts too: it compiles to `DeleteVar`, which is not a
        // `Var`, so without this the body got no binding at all — the name resolved to
        // the global object and `delete` answered `true` for a binding that cannot be
        // deleted. The reference answers `false`.
        let mentioned = self.cur().insns.iter().any(|insn| match insn {
            Insn::Var {
                name, in_params, ..
            } => name == "arguments" && !*in_params,
            Insn::DeleteVar { name, .. } => name == "arguments",
            _ => false,
        });
        // A mention that resolves to the body's *own* lexical `arguments` is not a request
        // for the implicit one — `function f(p = 1) { let arguments; }` shadows it, and the
        // implicit binding is not created at all. Providing it anyway was worse than useless:
        // its prologue store resolved past the shadowing `let` and landed on the **global**,
        // so `function f(p = eval("var arguments")) { let arguments; }` defined
        // `globalThis.arguments` as a side effect (`globalThis.arguments unchanged` in
        // test262's `fn-body-cntns-arguments-lex-bind` family).
        //
        // Lexical only. `var arguments = 1` in the body is a different thing entirely: the
        // var *is* the binding, and the implicit arguments object is initialised into it at
        // entry, which is why `function f(){ return typeof arguments; var arguments = 1 }`
        // answers `"object"` (`S13_A15_T4`). Suppressing the prologue for those two made
        // `typeof arguments` `"undefined"`.
        if self.cur().vars.iter().enumerate().any(|(index, var)| {
            var.name == "arguments"
                && var.needs_check()
                && self.cur().var_block.get(index).copied() == Some(self.cur().body_block)
        }) {
            return Ok(());
        }
        // A direct `eval` can name `arguments` without the source ever mentioning the word,
        // and what it must then see is the caller's **own** object rather than a fresh
        // array — `eval("arguments") === arguments` and `[object Arguments]` both depend on
        // the binding existing (`staging/sm/Function/strict-arguments.js`).
        //
        // Not everywhere, though: an eval inside a class field initialiser or a static
        // block is a `SyntaxError` if it so much as *contains* `arguments`, and those
        // synthetic functions deliberately have no binding of the name
        // (`no_arguments_binding`, §19.2.1.1 step 3).
        let eval_needs_arguments = self.cur().has_direct_eval && !self.cur().no_arguments_binding;
        if !mentioned && !self.cur().needs_arguments_local && !eval_needs_arguments {
            return Ok(());
        }
        // The request may have come only from a parameter-list arrow, in which case the
        // parameter scope's binding already answers for it and the body needs none.
        //
        // A direct `eval` is the exception: it can name `arguments` without the source
        // mentioning the word, and what it must then see is the *body's* object.
        if !mentioned
            && self.cur().has_parameter_expressions
            && !self.body_mentions_arguments()
            && !self.cur().has_direct_eval
        {
            return Ok(());
        }
        // 0 is strict `arguments`, 1 is sloppy (mapped) `arguments`.
        //
        // With parameter expressions the list and the body are separate environments, so
        // an assignment to a parameter cannot be reflected into `arguments` at all — the
        // arguments object is unmapped whatever the mode, which is why the reference emits
        // `special_object 0` here even in sloppy code.
        // A non-simple parameter list (`[a]`, `...rest`, `a = 1`) makes the arguments
        // object unmapped whatever the mode — §10.4.4 keys the decision on
        // `IsSimpleParameterList`, not on strictness alone.
        let magic = if self.stack[current].strict || !self.stack[current].simple_parameter_list {
            0
        } else {
            1
        };
        // A mapped `arguments` shares storage with the parameters: `arguments[0] = 2`
        // has to be visible as `a`, and assigning `a` has to be visible as `arguments[0]`.
        // The only storage both sides can see is a reference cell, so every parameter the
        // object maps gets one — even a parameter no closure captured. Without this the
        // slot holds a plain copy and the mapping has nothing to write through.
        if magic == 1 {
            for arg in &mut self.stack[current].args {
                arg.is_captured = true;
            }
        }
        self.prepend_binding("arguments", magic)?;
        Ok(())
    }

    /// Whether a *body* instruction refers to `arguments`.
    fn body_mentions_arguments(&self) -> bool {
        self.cur()
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Var { name, in_params, .. } if name == "arguments" && !*in_params))
    }

    /// Whether the function body's instruction stream refers to `name`.
    fn mentions(&self, name: &str) -> bool {
        let current = self.stack.len() - 1;
        // A binding of the parameter scope does not answer for the body: the body's own
        // `arguments` (or self-name) still has to be provided for it.
        if self.stack[current]
            .vars
            .iter()
            .enumerate()
            .any(|(index, v)| {
                v.name == name
                    && self.stack[current].var_block.get(index).copied() != Some(PARAM_SCOPE)
            })
        {
            return false;
        }
        self.stack[current]
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Var { name: used, .. } if used == name))
    }

    /// Bind the name a named function expression uses to refer to itself.
    ///
    /// The value is `special_object 2`, the function currently running, so the binding
    /// is the closure itself and not a copy. It is a local of this function, which is
    /// what keeps `g` out of the enclosing scope.
    /// Give the function a local `this`, for an arrow inside it to capture.
    fn provide_this_local(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if !self.stack[current].needs_this_local || self.stack[current].has_this_prologue {
            return Ok(());
        }
        // A *derived constructor* already has `this` as a lexical local of its body block:
        // it sits in the dead zone until `super()` fills it. Nothing may be prepended
        // there — `push_this; put_loc this` would hand the arrow a receiver before
        // `super()` ran, and because the initialiser carries block `0` while the binding
        // lives in the body block, the store did not even find it and was compiled as a
        // *global* write: `ReferenceError: 'this' is not defined`
        // (`lexical-super-property-from-within-constructor`). The arrow reads the same slot
        // through a reference cell, which is what the closure already does.
        //
        // An *ordinary* local named `this` is a different matter: `declare_at` created it
        // for exactly this arrow, and the prologue below is what fills it
        // (`arrow/lexical-this`, `private-field-access-on-inner-arrow-function`).
        if self.stack[current]
            .vars
            .iter()
            .any(|var| var.name == "this" && var.is_lexical)
        {
            return Ok(());
        }
        self.declare_hidden_local("this", VarKind::Normal)?;
        self.prepend_initialiser(
            "this",
            Insn::Fixed {
                op: Opcode::PushThis,
                operands: crate::alloc::tvec![],
            },
        )?;
        Ok(())
    }

    /// Give the function a local `<home_object>`, for an arrow or a static block inside it
    /// to read through `super`.
    fn provide_home_object_local(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if !self.stack[current].needs_home_object_local {
            return Ok(());
        }
        if !self.stack[current]
            .vars
            .iter()
            .any(|var| var.name == HOME_OBJECT)
        {
            self.declare_hidden_local(HOME_OBJECT, VarKind::Normal)?;
        }
        self.prepend_initialiser(
            HOME_OBJECT,
            Insn::Fixed {
                op: Opcode::SpecialObject,
                operands: crate::alloc::tvec![Op::Int(4)],
            },
        )?;
        Ok(())
    }

    fn provide_self_name(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        let Some(name) = (self.stack[current].self_name).try_clone()? else {
            return Ok(());
        };
        if self.stack[current].self_name_initialized {
            return Ok(());
        }
        // Either the body refers to the name, or a nested function already forced the
        // binding into existence while being resolved. A direct `eval` can name it
        // without mentioning it, so its presence is a third reason: in strict mode
        // `eval("f = 1")` has to raise a `TypeError` rather than a `ReferenceError`, and
        // that only happens if the binding exists.
        // Only a *function-scope* declaration can already hold the name. A block-scoped
        // `let` of the same name shadows it without replacing it, so the binding still has
        // to be created — see `declare_var`.
        // A *shadowing* `var`/function declaration of the same name is a different binding
        // in a different environment: `var f = function n(){ var n; return n }` answers
        // `undefined`, because the body's own `var n` is nearer than the function
        // expression's name (§15.2.1 creates that name in a wrapper environment). Storing
        // the closure into the var's slot made it answer the function, so the prologue is
        // skipped then — every reference in the body resolves to the `var`.
        //
        // A `FunctionName` entry is the opposite case: resolution already created the
        // self-name slot lazily (a nested function mentioned it), and that slot is exactly
        // what the prologue has to fill.
        let shadowed = self.stack[current]
            .vars
            .iter()
            .any(|v| v.name == name && !v.is_lexical && v.kind != VarKind::FunctionName);
        if shadowed {
            return Ok(());
        }
        let created_lazily = self.stack[current]
            .vars
            .iter()
            .any(|v| v.name == name && v.kind == VarKind::FunctionName);
        if !created_lazily && !self.mentions(&name) && !self.stack[current].has_direct_eval {
            return Ok(());
        }
        self.stack[current].self_name_initialized = true;
        self.prepend_binding_with(&name, 2, VarKind::FunctionName)?;
        Ok(())
    }

    /// Insert `special_object magic` plus the store to `name` at the top of the body.
    ///
    /// Prepending shifts every label that has been placed, so they are all moved by
    /// the number of instructions inserted.
    fn prepend_binding(&mut self, name: &str, magic: i32) -> PResult<()> {
        self.prepend_binding_with(name, magic, VarKind::Normal)?;
        Ok(())
    }

    /// [`Compiler::prepend_binding`] for a binding that is more than a plain local.
    fn prepend_binding_with(&mut self, name: &str, magic: i32, kind: VarKind) -> PResult<()> {
        let current = self.stack.len() - 1;
        // A function-expression's own name is immutable in strict mode, which is what
        // makes `f = 1` inside a strict body throw instead of being dropped.
        let is_const = kind == VarKind::FunctionName && self.stack[current].strict;
        self.declare_var(
            name,
            VarDef {
                kind,
                is_const,
                ..VarDef::var(name)
            },
        )?;
        let init = [
            Insn::Fixed {
                op: Opcode::SpecialObject,
                operands: crate::alloc::tvec![Op::Int(magic)],
            },
            Insn::Var {
                // An initialisation, not an assignment: sloppy mode drops stores to a
                // function-expression's own name, and the prologue is what puts the
                // value there in the first place.
                action: if kind == VarKind::FunctionName {
                    VarAction::PutInit
                } else {
                    VarAction::Put
                },
                name: crate::alloc::try_string(name)?,
                block: 0,
                in_params: false,
            },
        ];
        let inserted = init.len();
        for (index, instruction) in init.into_iter().enumerate() {
            crate::alloc::try_insert(&mut self.stack[current].insns, index, instruction)?;
        }
        // `insn_pos` is index-aligned with `insns`, so the prologue needs one entry per
        // instruction inserted or every position after it shifts. That is not cosmetic: the
        // position table is what identifies a **direct eval call site** at run time
        // (`run_eval_script` matches the current position against `eval_sites`), so a
        // shifted entry made an eval resolve as *indirect* — `eval("arguments")` then
        // answered `'arguments' is not defined` instead of the caller's object.
        self.stack[current]
            .insn_pos
            .splice(0..0, std::iter::repeat_n(None, inserted));
        for placed in self.stack[current].labels.iter_mut().flatten() {
            *placed += inserted;
        }
        // A store sits at the insertion point now, so the `put`/`get` fold must not
        // reach across it.
        self.stack[current].label_since_insn = true;
        Ok(())
    }

    /// Record a top-level script declaration as a global.
    ///
    /// A script's top-level `var`/`let`/`function` create properties of the
    /// global object, not slots in the script's frame, so they show up as closure
    /// variables instead.
    fn declare_global(&mut self, name: &str, def: &VarDef) -> PResult<()> {
        let state = self.state();
        if let Some(existing) = state.closure_vars.iter_mut().find(|c| c.name == name) {
            // The name was already referenced, from a function compiled before this
            // declaration was reached — `function a(){ b() } function b(){}` resolves
            // `b` while `b` is still unknown, and that guess has to be corrected here.
            // Leaving it as a plain global meant the declaration was never registered,
            // so the binding did not exist at run time and `a()` threw
            // `b is not defined`.
            if matches!(existing.closure_type, ClosureType::Global) {
                existing.closure_type = ClosureType::GlobalDecl;
                existing.is_const = def.is_const;
                existing.is_lexical = def.is_lexical;
                existing.is_function_decl =
                    def.kind == crate::bytecode::VarKind::GlobalFunctionDecl;
            }
            return Ok(());
        }
        crate::alloc::try_push(
            &mut state.closure_vars,
            ClosureVar {
                name: crate::alloc::try_string(name)?,
                is_const: def.is_const,
                is_lexical: def.is_lexical,
                is_function_decl: def.kind == crate::bytecode::VarKind::GlobalFunctionDecl,
                closure_type: ClosureType::GlobalDecl,
                var_idx: 0,
            },
        )?;
        Ok(())
    }

    /// Record a module-level declaration as a module variable.
    ///
    /// The binding is a closure variable of the module body, so reads and writes are
    /// ordinary `var_ref` opcodes — the same shape a captured local has. What differs is
    /// *who fills the cell*: the module record does, before the body runs, and an import
    /// points its cell at the exporting module's, which is what makes bindings live and
    /// cycles work.
    fn declare_module(&mut self, name: &str, def: &VarDef) -> PResult<u32> {
        let state = self.state();
        if let Some(existing) = state.closure_vars.iter_mut().find(|c| c.name == name) {
            // The name may have been referenced before this declaration was hoisted,
            // which resolved it as a plain global. Correct that here, the way
            // `declare_global` does.
            if matches!(existing.closure_type, ClosureType::Global) {
                existing.closure_type = ClosureType::ModuleDecl;
                existing.is_const = def.is_const;
                existing.is_lexical = def.is_lexical;
            }
            return Ok(0);
        }
        crate::alloc::try_push(
            &mut state.closure_vars,
            ClosureVar {
                name: crate::alloc::try_string(name)?,
                is_const: def.is_const,
                is_lexical: def.is_lexical,
                is_function_decl: false,
                closure_type: ClosureType::ModuleDecl,
                var_idx: 0,
            },
        )?;
        Ok(0)
    }

    /// Declare a module variable and answer its closure-variable index.
    ///
    /// [`Compiler::declare_module`] answers `0` because its callers want a *slot*, and a
    /// module variable is not one. The import table needs the real index instead, because
    /// that is the position the host writes the cell into.
    fn declare_module_var(&mut self, name: &str, def: &VarDef) -> PResult<u32> {
        self.declare_module(name, def)?;
        Ok(self
            .cur()
            .closure_vars
            .iter()
            .position(|c| c.name == name)
            .map(|index| index as u32)
            .unwrap_or(0))
    }

    /// Declare one imported binding as a module variable.
    ///
    /// Returns the closure-variable index, which is what the import table records: the
    /// host writes the exporter's cell into that slot before the body runs.
    fn declare_import(&mut self, name: &str, is_const: bool) -> PResult<u32> {
        let state = self.state();
        if let Some(index) = state.closure_vars.iter().position(|c| c.name == name) {
            // Keep the slot, fix the kind: the name may already have been referenced.
            state.closure_vars[index].closure_type = ClosureType::ModuleImport;
            state.closure_vars[index].is_const = is_const;
            return Ok(index as u32);
        }
        crate::alloc::try_push(
            &mut state.closure_vars,
            ClosureVar {
                name: crate::alloc::try_string(name)?,
                // An imported binding cannot be assigned: `x = 1` on an import is a
                // `TypeError` at run time, which the const flag is what produces.
                is_const: true,
                // Lexical, so reads go through `get_var_ref_check`: before linking has filled
                // the cell an import is in its dead zone, and reading it there must say so
                // rather than answer `undefined`.
                is_lexical: true,
                is_function_decl: false,
                closure_type: ClosureType::ModuleImport,
                var_idx: 0,
            },
        )?;
        Ok(state.closure_vars.len() as u32 - 1)
    }

    /// Emit the code an `export` needs.
    ///
    /// Only `export default <expr>` has any: everything else is a table entry whose
    /// binding is declared elsewhere. The expression is stored into the hidden
    /// `*default*` variable rather than returned, because the module body has no value
    /// to speak of.
    fn export_stmt(&mut self, decl: &ExportDecl) -> PResult<()> {
        match &decl.kind {
            ExportKind::Declaration(stmt) => self.stmt(stmt),
            ExportKind::Default(expr) => {
                // `export default class Foo {}`: evaluate the declaration (which binds
                // `Foo`), then copy its value into the hidden `*default*` binding, because a
                // class declaration is a *statement* and `expr` cannot be compiled as one.
                if let ExprKind::Class(class) = &expr.kind
                    && class.name.is_some()
                {
                    self.stmt(&Stmt {
                        kind: StmtKind::ClassDecl((class).try_clone()?),
                        span: expr.span,
                    })?;
                    let Some(name) = &class.name else {
                        return Ok(());
                    };
                    self.emit_var(VarAction::Get, &name.name)?;
                    let index = self.declare_export_default()?;
                    self.emit(Opcode::PutVarRef, &[Op::Slot(Slot::VarRef(index))])?;
                    return Ok(());
                }
                // A named default function/class is already a module binding; the export
                // points at it and there is nothing to evaluate.
                if matches!(&expr.kind, ExprKind::Function(func) if func.name.is_some()) {
                    return Ok(());
                }
                // An *anonymous* default function was hoisted into `*default*` already —
                // see `hoist_export` — so there is nothing left to evaluate.
                if matches!(&expr.kind, ExprKind::Function(_)) {
                    return Ok(());
                }
                self.expr(expr)?;
                // §16.2.1.10 step 1.b: an *anonymous* default export is named `"default"`
                // by `SetFunctionName`, exactly as `var f = function(){}` is named `f`. The
                // name is observable — `imported.default.name` — and without this an
                // anonymous `export default class {}` arrived with the empty name.
                self.set_name_if_anonymous(expr, &Wtf8::new("default"))?;
                let index = self.declare_export_default()?;
                self.emit(Opcode::PutVarRef, &[Op::Slot(Slot::VarRef(index))])?;
                Ok(())
            }
            ExportKind::Named { .. } | ExportKind::All { .. } => Ok(()),
        }
    }

    /// The hidden module binding `import.meta` reads.
    ///
    /// Declared on the **module body**, which is the bottom frame — not on whichever
    /// function the expression appears in. A method is compiled as a separate
    /// `CompiledFunction`, and declaring the binding there would give it a closure variable
    /// of its own that the host never fills (every module function would then see a
    /// different `import.meta`). The nested function reaches the body's binding through the
    /// ordinary closure chain.
    fn declare_import_meta_binding(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        let state = &mut self.stack[0];
        if !state
            .closure_vars
            .iter()
            .any(|var| var.name == IMPORT_META_BINDING)
        {
            crate::alloc::try_push(
                &mut state.closure_vars,
                ClosureVar {
                    name: crate::alloc::try_string(IMPORT_META_BINDING)?,
                    is_const: true,
                    is_lexical: true,
                    is_function_decl: false,
                    closure_type: ClosureType::ModuleDecl,
                    var_idx: 0,
                },
            )?;
        }
        // The read itself is an ordinary closure read: `resolve_slot` walks out to the
        // body and produces a `Ref` entry, which is what links a nested function to it.
        let _ = current;
        Ok(())
    }

    /// A module name as the string it denotes.
    fn module_name_text(name: &ModuleName) -> &str {
        match name {
            ModuleName::Ident(ident) => &ident.name,
            ModuleName::Str(text) => text,
        }
    }

    /// Bind `import`'s local names and record where each one comes from.
    ///
    /// Nothing is emitted: an import is not an instruction, it is a promise that the
    /// binding's cell will be filled before the body runs. The cell lands in the module's
    /// environment at a fixed index, and the host fills it from the exporter's cell —
    /// which is why a cyclic import can bind before the other module has evaluated.
    fn hoist_import(&mut self, decl: &ImportDecl) -> PResult<()> {
        let request = self.module_request(&decl.source, &decl.attributes, decl.phase)?;
        for specifier in &decl.specifiers {
            let (local, name, is_star) = match specifier {
                ImportSpecifier::Default(ident) => (
                    crate::alloc::try_string(&ident.name)?,
                    crate::alloc::try_string("default")?,
                    false,
                ),
                ImportSpecifier::Namespace(ident) => {
                    (crate::alloc::try_string(&ident.name)?, String::new(), true)
                }
                ImportSpecifier::Named { imported, local } => (
                    (local.name).try_clone()?,
                    crate::alloc::try_string(Self::module_name_text(imported))?,
                    false,
                ),
            };
            // `import * as ns` is *not* a live binding of another module's variable —
            // it is a value of its own, which is why the reference declares it like a
            // module variable and the host stores the namespace object in that cell.
            let var_idx = if is_star {
                // `const`: a namespace object is a value, and the binding is immutable.
                self.declare_module_var(
                    &local,
                    &VarDef::constant(crate::alloc::try_string(&local)?),
                )?
            } else {
                self.declare_import(&local, true)?
            };
            crate::alloc::try_push(
                &mut self.module_meta().imports,
                ImportEntry {
                    module: request,
                    name,
                    var_idx,
                    is_star,
                    phase: decl.phase,
                },
            )?;
        }
        Ok(())
    }

    /// Record what an `export` offers, declaring the binding it exports.
    ///
    /// `export var x = 1` is a declaration like any other; only the table entry is extra.
    fn hoist_export(&mut self, decl: &ExportDecl) -> PResult<()> {
        match &decl.kind {
            ExportKind::Declaration(stmt) => {
                // The inner declaration keeps its own hoisting, then every name it binds
                // becomes an export of the same name.
                self.hoist_stmt(stmt)?;
                let mut names = Vec::new();
                Self::declared_names(stmt, &mut names)?;
                for name in names {
                    let var_idx = self.module_binding_index(&name)?;
                    self.exports_local(&name, var_idx)?;
                }
            }
            ExportKind::Default(expr) => {
                // The reference puts a default export in a hidden `*default*` variable,
                // so `export default function f(){}` can export a *value* while `f` stays
                // a binding of the module.
                if let ExprKind::Function(func) = &expr.kind
                    && let Some(name) = &func.name
                {
                    let text = crate::alloc::try_string(&name.name)?;
                    self.hoist_stmt(&Stmt {
                        kind: StmtKind::FuncDecl((func).try_clone()?),
                        span: expr.span,
                    })?;
                    let var_idx = self.module_binding_index(&text)?;
                    crate::alloc::try_push(
                        &mut self.module_meta().exports,
                        ExportEntry::Local {
                            export_name: crate::alloc::try_string("default")?,
                            var_idx,
                        },
                    )?;
                    return Ok(());
                }
                if let ExprKind::Class(class) = &expr.kind
                    && class.name.is_some()
                {
                    // `export default class Foo {}` binds `Foo` in the module scope **and**
                    // stores the class into the hidden `*default*` binding — it is a
                    // declaration *and* a value, unlike `export default class {}` which is
                    // only a value.
                    //
                    // Pointing the `default` export straight at `Foo` looked simpler and was
                    // wrong twice over: `module_binding_index` did not find the lexical
                    // binding the hoist had just made, so it declared a second one that
                    // nothing ever wrote, and `export_stmt` then had no code to emit for the
                    // declaration either. `imported.default` came out `undefined` and `Foo`
                    // was not in scope inside its own module.
                    self.hoist_stmt(&Stmt {
                        kind: StmtKind::ClassDecl((class).try_clone()?),
                        span: expr.span,
                    })?;
                    let var_idx = self.declare_export_default()?;
                    self.exports_local("default", var_idx)?;
                    return Ok(());
                }
                // An **anonymous** `export default function(){}` (or generator, async
                // function, async generator) is a `HoistableDeclaration`, so the function
                // object is created while the module is *instantiated*: §16.2.1.6 runs
                // `InstantiateFunctionObject` for every function declaration, and this
                // production counts. `import f from "./this-very-module.js"; f()` must work
                // before the export statement runs, which compiling it as an expression in
                // statement order did not (`instn-named-bndng-dflt-{fun,gen}-anon`).
                //
                // The binding is the hidden `*default*`. The name `"default"` is
                // §16.2.1.10 step 1.b's `SetFunctionName`, spelled here as the function's
                // *name* because the prologue's `fclosure` builds it with no creation site
                // to name it from. `Function.prototype.toString` still reports the source
                // text, which is a separate span.
                if let ExprKind::Function(func) = &expr.kind
                    && func.name.is_none()
                {
                    let var_idx = self.declare_export_default()?;
                    let mut named = (**func).try_clone()?;
                    named.name = Some(Ident::new("default"));
                    let function = self.compile_function(&named)?;
                    let pool_index = self.push_constant(Constant::Function(Box::new(function)))?;
                    let target = self.hoist_target("*default*")?;
                    let block = self.cur().current_block;
                    crate::alloc::try_push(&mut self.state().hoisted, (block, target, pool_index))?;
                    crate::alloc::try_push(
                        &mut self.module_meta().exports,
                        ExportEntry::Local {
                            export_name: crate::alloc::try_string("default")?,
                            var_idx,
                        },
                    )?;
                    return Ok(());
                }
                let var_idx = self.declare_export_default()?;
                crate::alloc::try_push(
                    &mut self.module_meta().exports,
                    ExportEntry::Local {
                        export_name: crate::alloc::try_string("default")?,
                        var_idx,
                    },
                )?;
            }
            ExportKind::Named {
                specifiers,
                source,
                attributes,
            } => match source {
                Some(source) => {
                    let request =
                        self.module_request(source, attributes, ImportPhase::Evaluation)?;
                    for specifier in specifiers {
                        crate::alloc::try_push(
                            &mut self.module_meta().exports,
                            ExportEntry::Indirect {
                                export_name: crate::alloc::try_string(Self::module_name_text(
                                    &specifier.exported,
                                ))?,
                                module: request,
                                import_name: crate::alloc::try_string(Self::module_name_text(
                                    &specifier.local,
                                ))?,
                            },
                        )?;
                    }
                }
                None => {
                    for specifier in specifiers {
                        let local =
                            crate::alloc::try_string(Self::module_name_text(&specifier.local))?;
                        let export_name =
                            crate::alloc::try_string(Self::module_name_text(&specifier.exported))?;
                        // `export { x }` where `x` is itself an **import** re-exports the
                        // binding the import names, not a binding of this module
                        // (§16.2.1.6.3: a local export whose local name is imported resolves
                        // through the imported module). Recording it as a local made two
                        // modules that both forward one import look like two different
                        // bindings, and the name was reported ambiguous
                        // (`import-and-export-propagates-binding`;
                        // `namespace-unambiguous-if-import-star-as-and-export`).
                        let mut closure_names: Vec<String> = Vec::new();
                        for var in self.cur().closure_vars.iter() {
                            crate::alloc::try_push(
                                &mut closure_names,
                                crate::alloc::try_string(&var.name)?,
                            )?;
                        }
                        let forwarded = self
                            .module_meta()
                            .imports
                            .iter()
                            .filter(|entry| {
                                closure_names
                                    .get(entry.var_idx as usize)
                                    .is_some_and(|name| *name == local)
                            })
                            .map(|entry| {
                                Ok((
                                    entry.module,
                                    crate::alloc::try_string(&entry.name)?,
                                    entry.is_star,
                                ))
                            });
                        let forwarded = crate::alloc::try_collect_result(forwarded)?
                            .into_iter()
                            .find(|(_, name, is_star)| !is_star || name.is_empty());
                        if let Some((request, name, is_star)) = forwarded {
                            // A namespace import has no export *name* of its own; the
                            // resolution is `{ [[Module]]: m, [[BindingName]]: namespace }`,
                            // which is what the marker below records.
                            let import_name = if is_star {
                                crate::alloc::try_string("*namespace*")?
                            } else {
                                name
                            };
                            crate::alloc::try_push(
                                &mut self.module_meta().exports,
                                ExportEntry::Indirect {
                                    export_name,
                                    module: request,
                                    import_name,
                                },
                            )?;
                            continue;
                        }
                        let var_idx = self.module_binding_index(&local)?;
                        crate::alloc::try_push(
                            &mut self.module_meta().exports,
                            ExportEntry::Local {
                                export_name,
                                var_idx,
                            },
                        )?;
                    }
                }
            },
            ExportKind::All {
                source,
                exported,
                attributes,
            } => {
                let request = self.module_request(source, attributes, ImportPhase::Evaluation)?;
                match exported {
                    Some(name) => {
                        crate::alloc::try_push(
                            &mut self.module_meta().exports,
                            ExportEntry::StarAs {
                                export_name: crate::alloc::try_string(Self::module_name_text(
                                    name,
                                ))?,
                                module: request,
                            },
                        )?;
                    }
                    None => {
                        let meta = self.module_meta();
                        crate::alloc::try_push(
                            &mut meta.exports,
                            ExportEntry::Star { module: request },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The names a declaration binds, which is what `export <decl>` exports.
    fn declared_names(stmt: &Stmt, out: &mut Vec<String>) -> PResult<()> {
        match &stmt.kind {
            StmtKind::VarDecl(decl) => {
                for declarator in &decl.declarators {
                    let mut names = Vec::new();
                    declarator.target.bound_names(&mut names);
                    for name in names {
                        crate::alloc::try_push(out, name.name)?;
                    }
                }
            }
            StmtKind::FuncDecl(func) => {
                if let Some(name) = &func.name {
                    crate::alloc::try_push(out, crate::alloc::try_string(&name.name)?)?;
                }
            }
            StmtKind::ClassDecl(class) => {
                if let Some(name) = &class.name {
                    crate::alloc::try_push(out, crate::alloc::try_string(&name.name)?)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The closure-variable index of a module binding, declaring it if the name was
    /// exported without being declared here.
    ///
    /// `export { x }` where `x` is not declared in the module is a link-time
    /// `SyntaxError`, not a compile-time one, so the slot still has to exist.
    fn module_binding_index(&mut self, name: &str) -> PResult<u32> {
        if let Some(index) = self.cur().closure_vars.iter().position(|c| c.name == name) {
            return Ok(index as u32);
        }
        self.declare_module_var(name, &VarDef::lexical(crate::alloc::try_string(name)?))
    }

    fn exports_local(&mut self, export_name: &str, var_idx: u32) -> PResult<()> {
        crate::alloc::try_push(
            &mut self.module_meta().exports,
            ExportEntry::Local {
                export_name: crate::alloc::try_string(export_name)?,
                var_idx,
            },
        )?;
        Ok(())
    }

    /// The hidden `*default*` binding `export default <expr>` stores into.
    fn declare_export_default(&mut self) -> PResult<u32> {
        const DEFAULT: &str = "*default*";
        if let Some(index) = self
            .cur()
            .closure_vars
            .iter()
            .position(|c| c.name == DEFAULT)
        {
            return Ok(index as u32);
        }
        self.declare_module_var(
            DEFAULT,
            &VarDef::lexical(crate::alloc::try_string(DEFAULT)?),
        )
    }

    /// The module tables, which only the top-level state has.
    fn module_meta(&mut self) -> &mut ModuleMeta {
        self.state()
            .module
            .as_mut()
            .expect("module tables are only touched while compiling a module")
    }

    /// The index of `specifier`'s request, adding it if it is new.
    ///
    /// Deduplicated on the specifier *and* its attributes: the same file imported once as
    /// JSON and once as text is two modules with two different contents, which is exactly
    /// what `hello_module.js` does.
    fn module_request(
        &mut self,
        specifier: &str,
        attributes: &[ImportAttribute],
        phase: ImportPhase,
    ) -> PResult<u32> {
        let mut attributes_out: Vec<(String, String)> = Vec::new();
        for attribute in attributes.iter() {
            let pair = ((attribute.key).try_clone()?, (attribute.value).try_clone()?);
            crate::alloc::try_push(&mut attributes_out, pair)?;
        }
        let attributes = attributes_out;
        let meta = self.module_meta();
        // De-duplicated on the specifier *and* the phase: one module can be asked for twice,
        // once eagerly and once deferred, and the two answers are different objects.
        if let Some(index) = meta.requests.iter().position(|request| {
            request.specifier == specifier
                && request.attributes == attributes
                && request.phase == phase
        }) {
            return Ok(index as u32);
        }
        crate::alloc::try_push(
            &mut meta.requests,
            ModuleRequest {
                specifier: crate::alloc::try_string(specifier)?,
                attributes,
                phase,
            },
        )?;
        Ok(meta.requests.len() as u32 - 1)
    }

    /// Compile a loop body with a `break`/`continue` target pushed for it.
    fn loop_body(
        &mut self,
        body: &Stmt,
        labels: &[String],
        continue_label: Label,
        break_label: Label,
    ) -> PResult<()> {
        self.push_jump_target(JumpTarget {
            names: crate::alloc::try_copy_slice(labels)?,
            break_label: Some(break_label),
            continue_label: Some(continue_label),
            // A loop leaves nothing of its own on the value stack.
            drop_count: 0,
            finally_label: None,
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;
        let result = self.stmt(body);
        self.pop_jump_target();
        result
    }

    fn push_jump_target(&mut self, target: JumpTarget) -> PResult<()> {
        crate::alloc::try_push(&mut self.state().jump_targets, target)?;
        Ok(())
    }

    fn pop_jump_target(&mut self) {
        self.state().jump_targets.pop();
    }

    fn control_transfer(&mut self, stmt: &Stmt) -> PResult<()> {
        let (label, is_break) = match &stmt.kind {
            StmtKind::Break(label) => (label.as_ref(), true),
            StmtKind::Continue(label) => (label.as_ref(), false),
            _ => unreachable!("control_transfer is only called for break and continue"),
        };

        // Walk outward from the innermost construct. Everything considered before
        // the match is a construct control is leaving, and leaving it has a cost:
        // its stack slots go, and its finalizer runs.
        let targets = (self.cur().jump_targets).try_clone()?;
        for target in targets.iter().rev() {
            let destination = match (label, is_break) {
                // An unlabelled `break` skips a labelled non-loop statement: `break`
                // may name one, but the bare form only means "leave the loop".
                (None, true) => target.break_label.filter(|_| !target.is_regular_stmt),
                (None, false) => target.continue_label,
                (Some(name), true) => target
                    .break_label
                    .filter(|_| target.names.contains(&name.name)),
                (Some(name), false) => target
                    .continue_label
                    .filter(|_| target.names.contains(&name.name)),
            };

            if let Some(destination) = destination {
                self.emit_jump(Opcode::Goto, destination, &[])?;
                return Ok(());
            }

            // Closing the iterator consumes the three slots the loop keeps on the
            // stack (iterator, next method, catch offset), so those are not dropped
            // again below.
            let mut remaining = target.drop_count;
            if target.has_iterator {
                self.emit_iterator_close(target.is_async_iterator, false)?;
                remaining = remaining.saturating_sub(3);
            }
            for _ in 0..remaining {
                self.emit(Opcode::Drop, &[])?;
            }
            if let Some(finally) = target.finally_label {
                // The finalizer runs as a subroutine and is handed a dummy return
                // value, which is dropped afterwards to keep the stack the depth it
                // had before.
                self.emit(Opcode::Undefined, &[])?;
                self.emit_jump(Opcode::Gosub, finally, &[])?;
                self.emit(Opcode::Drop, &[])?;
            }
        }

        // The parser rejects a break/continue with no target, so reaching here
        // means the compiler's own bookkeeping is wrong.
        Err(fail(
            if is_break {
                "break has no enclosing loop or switch"
            } else {
                "continue has no enclosing loop"
            },
            stmt.span,
        ))
    }

    /// Compile a labelled statement.
    ///
    /// `a: b: for(…)` is a chain of labels on one loop; every name has to reach
    /// that loop's targets, so the chain is collected and handed to the loop. A
    /// label on a non-loop statement only provides a `break` target, because
    /// `continue` may not target it.
    fn labeled(&mut self, label: &Ident, body: &Stmt, stmt: &Stmt) -> PResult<()> {
        let mut names = crate::alloc::tvec![crate::alloc::try_string(&label.name)?];
        let mut inner = body;
        while let StmtKind::Labeled {
            label: next,
            body: deeper,
        } = &inner.kind
        {
            crate::alloc::try_push(&mut names, crate::alloc::try_string(&next.name)?)?;
            inner = deeper;
        }
        if Self::is_loop(inner) {
            return self.stmt_labelled(inner, &names);
        }
        let end = self.new_label()?;
        self.push_jump_target(JumpTarget {
            names,
            break_label: Some(end),
            continue_label: None,
            drop_count: 0,
            finally_label: None,
            is_regular_stmt: true,
            has_iterator: false,
            is_async_iterator: false,
        })?;
        let result = self.stmt(inner);
        self.pop_jump_target();
        result?;
        self.place_label(end);
        let _ = stmt;
        Ok(())
    }

    /// Whether a statement is a loop, i.e. a valid target for `continue`.
    fn is_loop(stmt: &Stmt) -> bool {
        matches!(
            stmt.kind,
            StmtKind::While { .. }
                | StmtKind::DoWhile { .. }
                | StmtKind::For { .. }
                | StmtKind::ForIn { .. }
                | StmtKind::ForOf { .. }
        )
    }

    /// Compile `switch`.
    ///
    /// The discriminant is evaluated once and stays on the value stack while the
    /// clauses compare against copies of it, so it is dropped at the end — which is
    /// why `switch (x) { }` still leaves `x` behind. Fallthrough is real: a
    /// clause's body jumps over the *next* clause's tests straight into its body.
    ///
    /// The tests form a chain: each `case` run compares and, on a miss, hands over to
    /// the next run's tests. Only the last run's miss reaches the `default` body, or
    /// the end of the switch when there is no `default`. That failure path can point
    /// backwards (`default` written first), so the runs and their labels are worked
    /// out before any code is emitted.
    fn switch(&mut self, discriminant: &Expr, cases: &[SwitchCase], stmt: &Stmt) -> PResult<()> {
        self.reset_value()?;
        // The discriminant is evaluated outside the switch's block scope, before
        // any `case` clause exists.
        self.expr(discriminant)?;

        let switch_key = stmt.span.start.offset as u64;
        let switch_parent = self.cur().current_block;
        self.push_block(switch_key, switch_parent)?;
        self.emit_scope_enter(switch_key)?;

        let break_label = self.new_label()?;
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: Some(break_label),
            // `switch` is a valid `break` target but not a `continue` target.
            continue_label: None,
            // The discriminant stays on the value stack for the whole statement, so
            // a `break` aimed further out has to discard it.
            drop_count: 1,
            finally_label: None,
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;

        // Runs of tests. `case 1: case 2: body` is one run: the empty clause hands
        // its label to the clause after it, so both tests reach the same body.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut scan = 0;
        while scan < cases.len() {
            if cases[scan].test.is_some() {
                let mut last = scan;
                while last + 1 < cases.len()
                    && cases[last].test.is_some()
                    && cases[last].body.is_empty()
                    && cases[last + 1].test.is_some()
                {
                    last += 1;
                }
                crate::alloc::try_push(&mut runs, (scan, last))?;
                scan = last + 1;
            } else {
                scan += 1;
            }
        }

        let mut body_labels: Vec<Label> = Vec::new();
        for _ in cases.iter() {
            crate::alloc::try_push(&mut body_labels, self.new_label()?)?;
        }
        let mut run_labels: Vec<Label> = Vec::new();
        for _ in runs.iter() {
            crate::alloc::try_push(&mut run_labels, self.new_label()?)?;
        }
        let default_at = cases.iter().position(|case| case.test.is_none());
        // Where the last run sends control when nothing matched.
        let miss_target = match default_at {
            Some(index) => body_labels[index],
            None => break_label,
        };

        // When `default` comes first, control has to jump over it to reach the
        // tests. It only needs to when some clause actually has a test; otherwise
        // the default body is the entry point.
        let mut entry = None;
        if default_at == Some(0) && !runs.is_empty() {
            self.emit_jump(Opcode::Goto, run_labels[0], &[])?;
            entry = Some(run_labels[0]);
        }

        let mut index = 0;
        let mut run = 0;
        let result = (|| -> PResult<()> {
            while index < cases.len() {
                if cases[index].test.is_some() {
                    let (first, last) = runs[run];
                    // Reaching these tests from the preceding body is a
                    // fallthrough, which continues inside the body and skips them.
                    if index > 0 {
                        self.emit_jump(Opcode::Goto, body_labels[index], &[])?;
                    }
                    if let Some(label) = entry.take() {
                        self.place_label(label);
                    }
                    self.place_label(run_labels[run]);

                    for (offset, case) in cases[first..=last].iter().enumerate() {
                        let test = case.test.as_ref().unwrap();
                        self.emit(Opcode::Dup, &[])?;
                        self.expr(test)?;
                        self.emit(Opcode::StrictEq, &[])?;
                        if first + offset < last {
                            self.emit_jump(Opcode::IfTrue, body_labels[index], &[])?;
                        } else {
                            // Hand over to the next run's tests, or give up.
                            let next = match runs.get(run + 1) {
                                Some(_) => run_labels[run + 1],
                                None => miss_target,
                            };
                            self.emit_jump(Opcode::IfFalse, next, &[])?;
                        }
                    }

                    self.place_label(body_labels[index]);
                    for case in &cases[first..=last] {
                        self.stmts(&case.body)?;
                    }
                    index = last + 1;
                    run += 1;
                } else {
                    // `default`: control arrives here either by falling through or
                    // because every test missed.
                    self.place_label(body_labels[index]);
                    self.stmts(&cases[index].body)?;
                    index += 1;
                }
            }
            Ok(())
        })();

        if result.is_ok() {
            self.place_label(break_label);
            // Discard the discriminant now that no test needs it.
            self.emit(Opcode::Drop, &[])?;
        }

        self.pop_jump_target();
        self.emit_scope_leave(switch_key)?;
        self.state().current_block = switch_parent;
        result
    }

    /// Compile `try`/`catch`/`finally`.
    ///
    /// The shape is an exception table built out of `catch` instructions, each of
    /// which records where control goes if the instructions that follow raise:
    ///
    /// ```text
    /// catch HANDLER            <- if the guarded block throws, jump to HANDLER
    ///   <guarded block>
    ///   drop                   <- discard the catch offset
    ///   undefined; gosub FINALLY; drop
    ///   goto END
    /// HANDLER:
    ///   <bind the catch parameter>
    ///   catch CATCH2           <- if the handler itself throws, go to CATCH2
    ///   <handler body>
    ///   drop; undefined; gosub FINALLY; drop; goto END
    /// CATCH2:
    ///   gosub FINALLY; throw   <- run the finalizer, then let the error out
    /// FINALLY:
    ///   <finalizer>
    ///   ret                    <- return to the `gosub`
    /// END:
    /// ```
    ///
    /// `gosub` is a subroutine call and `ret` returns to it, which is how one copy
    /// of the finalizer serves the normal path, the handler path and the
    /// propagating-exception path.
    ///
    /// The `undefined` before each `gosub` is a dummy return value: the finalizer
    /// runs with `ret_value` on the stack, and the normal path has no value to
    /// keep, so it pushes one to keep the stack depth identical on every path.
    fn try_stmt(
        &mut self,
        stmt: &Stmt,
        block: &[Stmt],
        handler: Option<&CatchClause>,
        finalizer: Option<&[Stmt]>,
    ) -> PResult<()> {
        let catch_label = self.new_label()?;
        let catch2_label = self.new_label()?;
        let finally_label = self.new_label()?;
        let end_label = self.new_label()?;

        self.emit_jump(Opcode::Catch, catch_label, &[])?;
        // `set_eval_ret_undefined` in the reference, and in the reference's *order*: after
        // the handler edge, before the body. Both forms are unobservable here (`undefined`
        // cannot throw), but the dump is compared byte for byte against `qjsc-dump`, so the
        // order is part of the contract (`crates/quickjs-compile/tests/disasm_diff.rs`).
        self.reset_value()?;

        // The guarded block. `break` may not target it, so its entry exists purely
        // to unwind: a jump out has to discard the catch offset and run the
        // finalizer.
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: None,
            continue_label: None,
            drop_count: 1,
            finally_label: Some(finally_label),
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;

        let block_key = Self::try_block_key(stmt, TryPart::Block);
        let block_parent = self.cur().current_block;
        self.push_block(block_key, block_parent)?;
        self.emit_scope_enter(block_key)?;
        self.stmts(block)?;
        self.emit_scope_leave(block_key)?;
        self.state().current_block = block_parent;
        // A guarded block that ends in a `return`/`throw` never reaches the
        // epilogue, so the reference does not emit one.
        self.pop_jump_target();
        let block_live = !block.last().is_some_and(Self::terminates);

        if block_live {
            self.emit(Opcode::Drop, &[])?;
            self.emit(Opcode::Undefined, &[])?;
            self.emit_jump(Opcode::Gosub, finally_label, &[])?;
            self.emit(Opcode::Drop, &[])?;
            self.emit_jump(Opcode::Goto, end_label, &[])?;
        }

        if let Some(handler) = handler {
            self.place_label(catch_label);
            // The thrown value is on top of the stack: bind it, or discard it for
            // `catch { }`.
            match &handler.param {
                Some(pattern) => {
                    // The stores resolve the names, so they have to run inside the
                    // parameter's own scope; otherwise a same-named `catch` further out
                    // could win. A `catch` binding is never in the dead zone, so the store
                    // is the unchecked `put_loc` — the same one a plain `catch (e)` uses.
                    let param_key = Self::try_block_key(stmt, TryPart::Param);
                    let param_parent = self.cur().current_block;
                    self.push_block(param_key, param_parent)?;
                    self.destructure(pattern, Some(VarDeclKind::Var))?;
                    self.state().current_block = param_parent;
                }
                None => self.emit(Opcode::Drop, &[])?,
            }
            self.emit_jump(Opcode::Catch, catch2_label, &[])?;
            // §14.15.3: the catch block's completion starts from **empty**, so an exception
            // thrown by the `try` block must not leave its own completion behind. Without
            // this reset `eval("try { 1; throw 2 } catch (e) { }")` answered `1` where the
            // spec — and the reference — answer `undefined`, and the same leak made
            // `f(){ return eval("try { 1; throw 2 } catch (e) { }") }` answer `1`.
            //
            // The reference's `set_eval_ret_undefined` for the catch block, in its place:
            // after the catch-block handler edge, before the body. Its bytecode has these
            // two instructions and ours did not, which is how the bug was noticed — the
            // dump tool that ships with this CLI compared the two.
            self.reset_value()?;

            self.push_jump_target(JumpTarget {
                names: Vec::new(),
                break_label: None,
                continue_label: None,
                drop_count: 1,
                finally_label: Some(finally_label),
                is_regular_stmt: false,
                has_iterator: false,
                is_async_iterator: false,
            })?;
            let catch_key = Self::try_block_key(stmt, TryPart::Catch);
            let catch_parent = self.cur().current_block;
            self.push_block(catch_key, catch_parent)?;
            self.emit_scope_enter(catch_key)?;
            self.stmts(&handler.body)?;
            self.emit_scope_leave(catch_key)?;
            self.state().current_block = catch_parent;
            self.pop_jump_target();
            let handler_live = !handler.body.last().is_some_and(Self::terminates);

            if handler_live {
                self.emit(Opcode::Drop, &[])?;
                self.emit(Opcode::Undefined, &[])?;
                self.emit_jump(Opcode::Gosub, finally_label, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.emit_jump(Opcode::Goto, end_label, &[])?;
            }

            // An error raised inside the handler still has to run the finalizer.
            self.place_label(catch2_label);
            self.emit_jump(Opcode::Gosub, finally_label, &[])?;
            self.emit(Opcode::Throw, &[])?;
        } else {
            // `try`/`finally` with no handler: the finalizer runs, then the error
            // keeps propagating.
            self.place_label(catch_label);
            self.emit_jump(Opcode::Gosub, finally_label, &[])?;
            self.emit(Opcode::Throw, &[])?;
        }

        self.place_label(finally_label);
        // Inside the finalizer, leaving has a different cost: the return value and
        // the `gosub` return address are both on the stack, and neither finalizer nor
        // any outer one may run before the block has finished.
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: None,
            continue_label: None,
            drop_count: 2,
            finally_label: None,
            is_regular_stmt: false,
            has_iterator: false,
            is_async_iterator: false,
        })?;
        // §14.15.3 step 7: a finalizer that completes **normally** is discarded — the
        // `try` block's completion is what the statement answers. Only an abrupt exit from
        // the finalizer (`break`, `return`, a throw) replaces it, and that path jumps out
        // before the restore below.
        //
        // Without this the finalizer's last expression statement won: `eval('4; try { }
        // catch { } finally { 5; }')` answered `5` where the spec says `undefined`
        // (`cptn-finally-skip-catch`, `completion-values`).
        let saved_completion = if finalizer.is_some() && self.completion_slot().is_some() {
            self.declare_hidden_local("<finally.ret>", VarKind::Normal)?;
            self.emit_var(VarAction::Get, "<ret>")?;
            self.emit_var(VarAction::Put, "<finally.ret>")?;
            // And the body starts from *empty*, because an abrupt exit from the finalizer
            // keeps whatever the finalizer itself produced: `finally { break; }` answers
            // `undefined`, not the `try` block's value, while `finally { 42; break; }`
            // answers `42`. §14.15.3's `UpdateEmpty(F, undefined)` is what fills the empty
            // one in.
            self.emit(Opcode::Undefined, &[])?;
            self.emit_var(VarAction::Put, "<ret>")?;
            true
        } else {
            false
        };
        if let Some(finalizer) = finalizer {
            let finally_key = Self::try_block_key(stmt, TryPart::Finally);
            let finally_parent = self.cur().current_block;
            self.push_block(finally_key, finally_parent)?;
            self.emit_scope_enter(finally_key)?;
            self.stmts(finalizer)?;
            self.emit_scope_leave(finally_key)?;
            self.state().current_block = finally_parent;
        }
        if saved_completion {
            // The finalizer's own statements have already run, so restoring now is what
            // discards a normal completion.
            self.emit_var(VarAction::Get, "<finally.ret>")?;
            self.emit_var(VarAction::Put, "<ret>")?;
        }
        self.pop_jump_target();
        self.emit(Opcode::Ret, &[])?;
        self.place_label(end_label);
        Ok(())
    }

    /// The slot of the completion-value local, when this body has one.
    ///
    /// Only a script or `eval` body has `<ret>`: a function's completion value is not
    /// observable, so there is nothing to keep.
    fn completion_slot(&self) -> Option<u32> {
        self.cur()
            .vars
            .iter()
            .position(|var| var.name == "<ret>")
            .map(|index| index as u32)
    }

    /// Compile `for`/`in` and `for`/`of`.
    ///
    /// Both keep an enumeration record on the value stack for the whole loop, which
    /// is what makes leaving early expensive: the record has to be dropped, or the
    /// iterator closed. The layout is
    ///
    /// ```text
    ///   <iterated expression>
    ///   for_in_start | for_of_start      <- pushes the record
    ///   goto TEST
    /// NEXT:
    ///   <bind the loop variable>
    ///   <body>
    /// TEST:
    ///   for_in_next | for_of_next 0
    ///   if_false NEXT                    <- not finished: next iteration
    ///   drop                             <- finished: discard the leftover value
    /// BREAK:
    ///   drop | iterator_close            <- the one cleanup `break` also uses
    /// ```
    ///
    /// `BREAK` sits *on* the cleanup rather than after it, so an early exit and the
    /// normal exit share one copy — which is why `break` inside the loop emits nothing
    /// of its own, and only a jump that passes *through* the loop pays for its record.
    fn for_in_of(
        &mut self,
        stmt: &Stmt,
        left: &ForHead,
        right: &Expr,
        body: &Stmt,
        kind: ForLoopKind,
        labels: &[String],
    ) -> PResult<()> {
        self.reset_value()?;

        let loop_key = stmt.span.start.offset as u64;
        let loop_parent = self.cur().current_block;
        self.push_block(loop_key, loop_parent)?;
        self.emit_scope_enter(loop_key)?;

        // Annex B.3.5's legacy `for (var x = init in obj)` evaluates the initializer
        // once, before the iterated expression. The binding itself is already hoisted;
        // this only runs the initializer and stores it.
        if let ForHead::VarDecl(decl) = left
            && decl.kind == VarDeclKind::Var
            && decl
                .declarators
                .first()
                .is_some_and(|declarator| declarator.init.is_some())
        {
            self.var_decl(decl)?;
        }

        // The iterated expression is evaluated inside the loop's scope, after the
        // bindings exist in the temporal dead zone.
        self.expr(right)?;
        // §14.7.5.10 `ForIn/OfHeadEvaluation` step 2: the head expression runs in a **TDZ
        // environment** of its own — one that is never initialised, because the first
        // iteration gets a fresh binding — so a closure created there reads the dead zone
        // for ever: `for (let x in { i: probe = () => typeof x }) ; probe()` throws a
        // `ReferenceError` (`for-in/scope-head-lex-{open,close}`, and the `for-of` twins).
        // Handing the *iteration* a fresh cell is what separates the two, and it is the
        // same `CloseLoc` the end of every body already emits.
        for name in Self::loop_binding_names(left)? {
            let pos = self.cur().cur_pos;
            crate::alloc::try_push(
                &mut self.state().insns,
                Insn::CloseCaptured {
                    name,
                    block: loop_key,
                },
            )?;
            crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        }

        let next = self.new_label()?;
        let test = self.new_label()?;
        let break_target = self.new_label()?;

        let has_iterator = matches!(kind, ForLoopKind::Of | ForLoopKind::AwaitOf);
        match kind {
            ForLoopKind::In => self.emit(Opcode::ForInStart, &[])?,
            ForLoopKind::Of => self.emit(Opcode::ForOfStart, &[])?,
            ForLoopKind::AwaitOf => self.emit(Opcode::ForAwaitOfStart, &[])?,
        }
        self.emit_jump(Opcode::Goto, test, &[])?;

        self.push_jump_target(JumpTarget {
            // `outer: for (x of xs) … break outer` needs the name here. Without it the
            // loop had no label to break to, and the compiler reported "break has no
            // enclosing loop" for a loop that was plainly enclosing it.
            names: crate::alloc::try_copy_slice(labels)?,
            break_label: Some(break_target),
            continue_label: Some(test),
            // Passing through the loop has to dispose of its record. A `for`/`of`
            // record is three slots, and closing the iterator consumes all of them.
            drop_count: if has_iterator { 3 } else { 1 },
            finally_label: None,
            is_regular_stmt: false,
            has_iterator,
            is_async_iterator: matches!(kind, ForLoopKind::AwaitOf),
        })?;

        self.place_label(next);
        self.bind_loop_variable(left)?;

        // The reference marks the body with its own label here. Nothing jumps to it
        // once the loop is laid out, but it is not decoration: a label between the
        // store and the body is why `put_loc v; get_loc v` does *not* fold into
        // `set_loc v` when the body starts by reading the loop variable.
        let body_label = self.new_label()?;
        self.place_label(body_label);
        // `for (using x of …)` disposes once per iteration, so the body is a disposal
        // region rather than the whole loop: the resource is the element that this
        // iteration produced.
        let using_head = match left {
            ForHead::VarDecl(decl) if decl.kind.is_using() => {
                let slot =
                    decl.declarators
                        .first()
                        .and_then(|declarator| match &declarator.target.kind {
                            PatternKind::Ident(ident) => self.using_value_slot(&ident.name),
                            _ => None,
                        });
                slot.map(|slot| (slot, decl.kind == VarDeclKind::AwaitUsing))
            }
            _ => None,
        };
        match using_head {
            Some((slot, awaited)) => {
                let live = !Self::terminates(body);
                self.using_region_around(slot, live, awaited, |compiler| compiler.stmt(body))?;
            }
            None => self.stmt(body)?,
        }

        // §14.7.5.6 `ForIn/OfBodyEvaluation` step 6: a `let`/`const` head gets a **fresh
        // binding each iteration**, so a closure the body creates keeps that iteration's
        // value. `CloseCaptured` is the same instruction the C-style `for` uses: it swaps in
        // a new reference cell holding the current value.
        //
        // The position is the *end* of the body, not the start: closing before the body
        // would leave the closures pointing at the cell the next `put_loc` overwrites, and
        // `for (const x of [1,2,3]) fs.push(() => x)` answered `2,3,3` instead of `1,2,3`.
        for name in Self::loop_binding_names(left)? {
            let pos = self.cur().cur_pos;
            crate::alloc::try_push(
                &mut self.state().insns,
                Insn::CloseCaptured {
                    name,
                    block: loop_key,
                },
            )?;
            crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        }
        self.place_label(test);
        match kind {
            ForLoopKind::In => self.emit(Opcode::ForInNext, &[])?,
            ForLoopKind::Of => self.emit(Opcode::ForOfNext, &[Op::Int(0)])?,
            ForLoopKind::AwaitOf => {
                // The reference's shape: step, `await` the result, then unpack it.
                self.emit(Opcode::ForAwaitOfNext, &[Op::Int(0)])?;
                self.emit(Opcode::Await, &[])?;
                self.state().has_await = true;
                self.emit(Opcode::IteratorGetValueDone, &[])?;
            }
        }
        self.emit_jump(Opcode::IfFalse, next, &[])?;
        // The loop is finished; `for_xx_next` left an `undefined` behind.
        self.emit(Opcode::Drop, &[])?;

        self.pop_jump_target();
        self.place_label(break_target);
        if has_iterator {
            // A loop that ran to completion finds its iterator slot already cleared (see
            // `iterator_get_value_done`), so this closes only an iterator abandoned by a
            // `break` that jumped here.
            self.emit_iterator_close(matches!(kind, ForLoopKind::AwaitOf), false)?;
        } else {
            self.emit(Opcode::Drop, &[])?;
        }

        self.emit_scope_leave(loop_key)?;
        self.state().current_block = loop_parent;
        Ok(())
    }

    /// The names a `for (let … of/in …)` head declares, which need a fresh cell per
    /// iteration. An assignment head (`for (x of …)`) declares nothing, so it is empty.
    fn loop_binding_names(left: &ForHead) -> PResult<Vec<String>> {
        let ForHead::VarDecl(decl) = left else {
            return Ok(Vec::new());
        };
        if decl.kind == VarDeclKind::Var {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for declarator in &decl.declarators {
            let mut idents = Vec::new();
            declarator.target.bound_names(&mut idents);
            for ident in idents {
                crate::alloc::try_push(&mut names, ident.name)?;
            }
        }
        Ok(names)
    }

    /// Store the value `for_xx_next` left on the stack into the loop variable.
    fn bind_loop_variable(&mut self, left: &ForHead) -> PResult<()> {
        // A declaration *initialises* the binding, which is what takes a `let` out of
        // the temporal dead zone, so the store is the unchecked form. Assigning to a
        // binding declared elsewhere is an ordinary write and keeps its check.
        let (pattern, action) = match left {
            ForHead::VarDecl(decl) => (&decl.declarators[0].target, VarAction::PutInit),
            ForHead::Assign(pattern) => (pattern.as_ref(), VarAction::Put),
        };
        match &pattern.kind {
            PatternKind::Ident(name) => {
                // `for (using x of …)` validates and snapshots each iteration's value
                // before the body runs, which is what makes a non-disposable element fail
                // on the iteration that produced it rather than at the end of the loop.
                if let ForHead::VarDecl(decl) = left
                    && decl.kind.is_using()
                {
                    let method_slot = self
                        .using_method_slot(&name.name)?
                        .expect("a using binding was declared during hoisting");
                    self.emit(
                        Opcode::UsingCheck,
                        &[Op::Int(if decl.kind.is_await_using() { 1 } else { 0 })],
                    )?;
                    self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(method_slot))])?;
                }
                self.emit_var(action, &name.name)?;
                Ok(())
            }
            // Every other target stores through the same path an assignment pattern
            // uses, which is what makes `for (a[0] in obj)` write each key into the
            // property instead of refusing the loop outright.
            _ => self.destructure(
                pattern,
                match left {
                    ForHead::VarDecl(decl) => Some(decl.kind),
                    ForHead::Assign(_) => None,
                },
            ),
        }
    }

    fn var_decl(&mut self, decl: &VarDecl) -> PResult<()> {
        for declarator in &decl.declarators {
            let Some(init) = &declarator.init else {
                // `var x;` stays `undefined`. A lexical binding is different: it
                // has to be *initialised* to leave the temporal dead zone, so the
                // compiler supplies an explicit `undefined`.
                if decl.kind.is_lexical() {
                    // A lexical binding has to be *initialised* to leave the temporal
                    // dead zone, and a destructuring one is no different — `let {a}`
                    // with no initialiser is a syntax error, but `let [a] = []` still
                    // needs `a` to be initialised from an empty source, which the
                    // pattern does on its own.
                    self.emit(Opcode::Undefined, &[])?;
                    self.destructure(&declarator.target, Some(decl.kind))?;
                }
                continue;
            };
            match &declarator.target.kind {
                PatternKind::Ident(name) => {
                    // A `var` whose name an enclosing `with` object carries resolves its
                    // **binding** before the initialiser runs: §14.3.2.1 resolves the
                    // identifier, then evaluates the initialiser, then stores. The order is
                    // observable exactly once — `with (o) { var y = (delete o.y, 7) }` must
                    // write `7` into `o`, because `y` still resolved to the with object
                    // before `o.y` was deleted (`statements/variable/binding-resolution`).
                    // A `let`/`const` inside the same block is a lexical binding of the
                    // block, which the object environment never captures, so it keeps the
                    // plain path.
                    if decl.kind == VarDeclKind::Var
                        && !self.visible_with_names(&name.name)?.is_empty()
                    {
                        let plain_name = crate::alloc::try_string(&name.name)?;
                        self.with_reference(
                            &plain_name,
                            &mut |compiler, with_local| {
                                compiler.with_assign(
                                    with_local,
                                    name,
                                    AssignOp::Assign,
                                    init,
                                    false,
                                    true,
                                )
                            },
                            &mut |compiler| {
                                compiler.expr(init)?;
                                compiler.set_name_if_anonymous(init, &Wtf8::new(&name.name))?;
                                compiler.emit_var(VarAction::Put, &name.name)?;
                                Ok(())
                            },
                        )?;
                        continue;
                    }
                    self.expr(init)?;
                    self.set_name_if_anonymous(init, &Wtf8::new(&name.name))?;
                    if decl.kind.is_using() {
                        // `using_check` validates the value and snapshots its dispose
                        // method: `value -> value, method`. The snapshot is what makes a
                        // later change to `Symbol.dispose` irrelevant, and validating here
                        // is what keeps the body from running at all when the value is not
                        // disposable.
                        let method_slot = self
                            .using_method_slot(&name.name)?
                            .expect("a using binding was declared during hoisting");
                        self.emit(
                            Opcode::UsingCheck,
                            &[Op::Int(if decl.kind.is_await_using() { 1 } else { 0 })],
                        )?;
                        self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(method_slot))])?;
                        self.emit_var(VarAction::PutInit, &name.name)?;
                        continue;
                    }
                    // A declaration statement produces no value, so nothing is
                    // duplicated onto the stack.
                    match decl.kind {
                        VarDeclKind::Var => self.emit_var(VarAction::Put, &name.name)?,
                        _ => self.emit_var(VarAction::PutInit, &name.name)?,
                    }
                }
                _ => {
                    // A destructuring declaration keeps nothing on the stack: the
                    // pattern consumes the initialiser.
                    self.expr(init)?;
                    self.destructure(&declarator.target, Some(decl.kind))?;
                }
            }
        }
        Ok(())
    }

    /// Bind a destructuring pattern from the value on top of the stack.
    ///
    /// `decl` picks the mode. `Some(kind)` is a *declaration*: every target is an
    /// identifier and the store is a binding write, `put_*` for `var` and `put_*_init`
    /// for `let`/`const` so the binding leaves its dead zone. `None` is a destructuring
    /// *assignment*, where a member expression is a legal target and the store is an
    /// ordinary property write.
    ///
    /// The value is consumed. An assignment expression's own result is the right-hand
    /// side, which the caller keeps separately — the spec does not make the pattern's
    /// last store produce it.
    fn destructure(&mut self, pattern: &Pattern, decl: Option<VarDeclKind>) -> PResult<()> {
        match &pattern.kind {
            PatternKind::Ident(name) => {
                match decl {
                    Some(VarDeclKind::Var) | None => {
                        self.emit_var(VarAction::Put, &name.name)?;
                    }
                    Some(_) => self.emit_var(VarAction::PutInit, &name.name)?,
                }
                Ok(())
            }
            PatternKind::Assign { target, default } => {
                // A default only applies to `undefined`, not to `null`: `[a = 1] = [null]`
                // keeps `null`.
                //
                // The shape is the reference's: test for `undefined`, and when the value is
                // present fall **through** to a single store both paths share. The
                // alternatives — branching to the store on each side — need a second store
                // and a jump between them, which is what the dump used to show.
                let has_value = self.new_label()?;
                self.emit(Opcode::Dup, &[])?;
                self.emit(Opcode::IsUndefined, &[])?;
                self.emit_jump(Opcode::IfFalse, has_value, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.expr(default)?;
                // `var {f = function(){}} = {}` names the function `f`, like a plain
                // `var f = function(){}` does. Both pattern forms do it:
                // `BindingInitialization` names the value for a *binding* target, and since
                // ES2018 `DestructuringAssignmentEvaluation` does the same, so
                // `[f = () => {}] = []` also leaves `f.name === "f"`. A member target has
                // no name to give, which is why only an identifier qualifies.
                if let PatternKind::Ident(name) = &target.kind {
                    self.set_name_if_anonymous(default, &Wtf8::new(&name.name))?;
                }
                self.place_label(has_value);
                self.destructure(target, decl)
            }
            PatternKind::Array { elements, rest } => self.destructure_array(elements, rest, decl),
            PatternKind::Object { properties, rest } => {
                self.destructure_object(properties, rest, decl, pattern)
            }
            PatternKind::Member(member) if decl.is_none() => {
                // `[super.x] = it` stores through `put_super_value`, not `put_field`: the
                // base is the home object's prototype but the receiver is `this`. The value
                // is already on the stack, so the base and key go above it and `insert4`
                // lifts the value over them — the same order `assign_super` uses, only
                // without a right-hand side to evaluate.
                if matches!(member.object.unparen().kind, ExprKind::SuperProp) {
                    self.super_base()?;
                    match &member.property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::PushAtomValue,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => self.expr(index)?,
                        MemberProp::Private(_) => {
                            return Err(fail(
                                "private fields are not supported by the compiler yet",
                                member.span,
                            ));
                        }
                    }
                    // `val recv proto key` -> `recv proto key val`. `rot4l`, not `insert4`:
                    // a pattern element's value is consumed by its own store and nothing is
                    // kept, and there are only four values on the stack so `insert4` would
                    // read one below them.
                    self.emit(Opcode::Rot4l, &[])?;
                    self.emit(Opcode::PutSuperValue, &[])?;
                    return Ok(());
                }
                // An assignment pattern may store into a property. The value is on the
                // stack, so the receiver and the key go above it and `rot3l`/`swap2`
                // put the three in the order `put_array_el`/`put_field` expect.
                self.expr(&member.object)?;
                match &member.property {
                    MemberProp::Ident(name) => {
                        // `value obj` -> `obj value`, the order `put_field` takes.
                        // Nothing needs to be left behind: a pattern element's value is
                        // consumed by its own store.
                        self.emit(Opcode::Swap, &[])?;
                        self.emit(
                            Opcode::PutField,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?;
                    }
                    MemberProp::Computed(index) => {
                        self.expr(index)?;
                        // `value obj key` -> `obj key value`.
                        self.emit(Opcode::Rot3l, &[])?;
                        self.emit(Opcode::PutArrayEl, &[])?;
                    }
                    MemberProp::Private(name) => {
                        // `value obj` -> `obj value`, and the store half of the assignment is
                        // the same one `obj.#x = value` uses — only without `insert2`,
                        // because a pattern element's value is not wanted back.
                        let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                        let (kind, setter) = self.private_use(&binding, member.span)?;
                        self.emit(Opcode::Swap, &[])?;
                        self.private_store(&binding, kind, setter.as_deref())?;
                    }
                }
                Ok(())
            }
            PatternKind::Rest(inner) => self.destructure(inner, decl),
            PatternKind::Invalid(expr) => Err(fail("invalid assignment target", expr.span)),
            _ => Err(fail(
                "this destructuring target is not supported by the compiler yet",
                pattern.span,
            )),
        }
    }

    /// `[…]` on the left: drain an iterator, binding one target per element.
    ///
    /// A target that stores into a **property** — `[o.p] = it` — has its reference worked
    /// out *before* the value is pulled. That ordering is observable twice over
    /// (`array-elem-iter-thrw-close`):
    ///
    /// * `next` must not have been called yet when the reference throws, so
    ///   `[ {}[thrower()] ] = iterable` reports `nextCount === 0`;
    /// * the iterator must still be closed, because the throw happens while the record is
    ///   live — which is `catch_here`'s `catch_offset 0` doing its work.
    ///
    /// Doing it the other way round — pull the value, then evaluate the reference — got
    /// both wrong: an extra `next` call, and, when the reference threw, an iterator that had
    /// already been drained past.
    fn destructure_array(
        &mut self,
        elements: &[Option<PatternElement>],
        rest: &Option<Node<RestElement>>,
        decl: Option<VarDeclKind>,
    ) -> PResult<()> {
        // The iterator protocol is the same one `for (… of …)` uses, so a destructuring
        // pattern accepts any iterable and closes the iterator when the pattern ends
        // early. `for_of_next` pushes the value and a `done` flag; the flag comes off
        // first because it is on top.
        //
        // It also counts as an open iterator for `return` and `break`: a pattern is not a
        // loop, but the record is live across everything the pattern evaluates, so
        // `function* g(){ [ {} = yield ] = it }` resumed with `return()` has to close it
        // (`array-elem-iter-rtrn-close`). `emit_unwind_for_return` finds it by this entry
        // and `nip_catch` uncovers exactly the `iter next` pairs it left behind.
        //
        // A `break`/`continue` cannot occur inside a pattern, so `names` and both labels
        // are empty and `drop_count` — read only by that unreachable path — keeps the
        // reference's 2.
        self.push_jump_target(JumpTarget {
            names: Vec::new(),
            break_label: None,
            continue_label: None,
            drop_count: 2,
            finally_label: None,
            is_regular_stmt: false,
            has_iterator: true,
            is_async_iterator: false,
        })?;
        self.emit(Opcode::ForOfStart, &[])?;
        for element in elements {
            match element {
                Some(PatternElement::Pattern(pattern)) => {
                    match Self::member_element_target(pattern, decl) {
                        // A prepared reference sits above the record, so `for_of_next` is
                        // told how many values are in the way.
                        Some(member) => {
                            let extra = self.prepare_member_target(member)?;
                            self.emit(Opcode::ForOfNext, &[Op::Int(extra)])?;
                            self.emit(Opcode::Drop, &[])?;
                            self.destructure_prepared(pattern, member)?;
                        }
                        None => {
                            self.emit(Opcode::ForOfNext, &[Op::Int(0)])?;
                            self.emit(Opcode::Drop, &[])?;
                            self.destructure(pattern, decl)?;
                        }
                    }
                }
                Some(PatternElement::Property { span, .. }) => {
                    return Err(fail(
                        "a property pattern is not a valid array element",
                        *span,
                    ));
                }
                // An elision skips the value, which is already on the stack.
                None => {
                    self.emit(Opcode::ForOfNext, &[Op::Int(0)])?;
                    self.emit(Opcode::Drop, &[])?;
                    self.emit(Opcode::Drop, &[])?;
                }
            }
        }
        if let Some(rest) = rest {
            // The remaining values go into a fresh array. The target and its running
            // index stay on the stack above the iterator, which is what the operand of
            // `for_of_next` accounts for: two values sit above the iterator triple.
            let prepared = match decl {
                None => Self::member_rest_target(rest),
                // A binding pattern cannot store into a property.
                Some(_) => None,
            };
            let extra = match prepared {
                Some(member) => 2 + self.prepare_member_target(member)?,
                None => 2,
            };
            self.emit(Opcode::ArrayFrom, &[Op::Int(0)])?;
            self.emit(Opcode::Push0, &[])?;
            let top = self.new_label()?;
            self.place_label(top);
            self.emit(Opcode::ForOfNext, &[Op::Int(extra)])?;
            let done = self.new_label()?;
            self.emit_jump(Opcode::IfTrue, done, &[])?;
            self.emit(Opcode::DefineArrayEl, &[])?;
            self.emit(Opcode::Inc, &[])?;
            self.emit_jump(Opcode::Goto, top, &[])?;
            self.place_label(done);
            self.emit(Opcode::Drop, &[])?;
            self.emit(Opcode::Drop, &[])?;
            match prepared {
                Some(member) => self.store_member_value(member)?,
                None => self.destructure_rest(rest, decl)?,
            }
        }
        self.emit(Opcode::IteratorClose, &[])?;
        self.pop_jump_target();
        Ok(())
    }

    /// The property an array element stores into, when it stores into one at all.
    ///
    /// `Assign` is peeled because `[o.p = d] = it` evaluates `o.p`'s reference at the same
    /// point `[o.p] = it` does; the default value is applied afterwards, on the pulled
    /// value. Nothing deeper is: a nested pattern's own targets are reached by recursing
    /// into `destructure`, and those never straddle a `for_of_next`.
    fn member_element_target(
        pattern: &Pattern,
        decl: Option<VarDeclKind>,
    ) -> Option<&ast::MemberPattern> {
        if decl.is_some() {
            return None;
        }
        match &pattern.kind {
            PatternKind::Member(member) => Some(member),
            PatternKind::Assign { target, .. } => Self::member_element_target(target, decl),
            _ => None,
        }
    }

    /// The same, for a rest element.
    fn member_rest_target(rest: &RestElement) -> Option<&ast::MemberPattern> {
        match rest {
            RestElement::Member(member) => Some(member),
            RestElement::Pattern(pattern) => match &pattern.kind {
                PatternKind::Member(member) => Some(member),
                _ => None,
            },
        }
    }

    /// Push a member target's reference — the object, and the key when the property is
    /// computed — and answer how many values that put above the iterator record.
    fn prepare_member_target(&mut self, member: &ast::MemberPattern) -> PResult<i32> {
        // `[super.x] = it`: the base is the home object's prototype, so it is pushed the
        // same way `assign_super` pushes it and `put_super_value` consumes it.
        if matches!(member.object.unparen().kind, ExprKind::SuperProp) {
            self.super_base()?;
            // `put_super_value` takes `receiver proto key value`, and the key is a stack
            // value there rather than an operand — so unlike the ordinary forms, a named
            // property pushes its key too. Three values go above the iterator record.
            match &member.property {
                MemberProp::Ident(name) => self.emit(
                    Opcode::PushAtomValue,
                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                )?,
                MemberProp::Computed(index) => self.expr(index)?,
                MemberProp::Private(_) => {
                    return Err(fail(
                        "private fields are not supported by the compiler yet",
                        member.span,
                    ));
                }
            }
            return Ok(3);
        }
        self.expr(&member.object)?;
        match &member.property {
            MemberProp::Ident(_) | MemberProp::Private(_) => Ok(1),
            MemberProp::Computed(index) => {
                self.expr(index)?;
                Ok(2)
            }
        }
    }

    /// Store the value on top of the stack through a prepared member reference.
    ///
    /// `obj value` for a named property, `obj key value` for a computed one — the orders
    /// `put_field` and `put_array_el` take, so no reordering is needed here. The `swap` and
    /// `rot3l` in [`Compiler::destructure`]'s member case exist only because *it* starts
    /// with the value already on the stack.
    fn store_member_value(&mut self, member: &ast::MemberPattern) -> PResult<()> {
        // `proto key value` is the order `put_super_value` takes, and it is the same order
        // `prepare_member_target` left for the ordinary forms — so no reordering here.
        if matches!(member.object.unparen().kind, ExprKind::SuperProp) {
            return match &member.property {
                MemberProp::Private(_) => Err(fail(
                    "private fields are not supported by the compiler yet",
                    member.span,
                )),
                _ => {
                    self.emit(Opcode::PutSuperValue, &[])?;
                    Ok(())
                }
            };
        }
        match &member.property {
            MemberProp::Ident(name) => {
                self.emit(
                    Opcode::PutField,
                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                )?;
            }
            MemberProp::Computed(_) => self.emit(Opcode::PutArrayEl, &[])?,
            MemberProp::Private(name) => {
                let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                let (kind, setter) = self.private_use(&binding, member.span)?;
                self.private_store(&binding, kind, setter.as_deref())?;
            }
        }
        Ok(())
    }

    /// The value of an array element whose member reference is already prepared.
    ///
    /// Only the default-value test differs from [`Compiler::destructure`]: the reference
    /// and the value are both on the stack while the test runs, which is why the object is
    /// evaluated before the default rather than after it.
    fn destructure_prepared(
        &mut self,
        pattern: &Pattern,
        member: &ast::MemberPattern,
    ) -> PResult<()> {
        if let PatternKind::Assign { default, .. } = &pattern.kind {
            let has_value = self.new_label()?;
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::IsUndefined, &[])?;
            self.emit_jump(Opcode::IfFalse, has_value, &[])?;
            self.emit(Opcode::Drop, &[])?;
            self.expr(default)?;
            self.place_label(has_value);
        }
        self.store_member_value(member)
    }

    /// `{…}` on the left: read properties off one boxed source object.
    fn destructure_object(
        &mut self,
        properties: &[Option<PatternElement>],
        rest: &Option<Node<RestElement>>,
        decl: Option<VarDeclKind>,
        pattern: &Pattern,
    ) -> PResult<()> {
        // `ToObject` is what refuses `null`/`undefined`, and it also puts the source
        // aside for the rest element below.
        self.emit(Opcode::ToObject, &[])?;
        let mut taken: Vec<Wtf8> = Vec::new();
        // A computed key's *value* is only known at run time, so with a rest element the
        // exclusion list cannot be an `ArrayFrom` over literal atoms. It becomes a hidden
        // local array that every key is written into as the pattern is walked — literal
        // keys by name, computed ones by the value the expression produced. Without this,
        // `let { [k]: a, ...rest } = o` was refused outright.
        let needs_key_log = rest.is_some() && computed_key_count(properties) > 0;
        let key_log = if needs_key_log {
            let name = "<rest_exclude>";
            self.declare_hidden_local(name, VarKind::Normal)?;
            self.emit(Opcode::ArrayFrom, &[Op::Int(0)])?;
            self.emit_var(VarAction::Put, name)?;
            Some(name)
        } else {
            None
        };
        for property in properties {
            let Some(PatternElement::Property {
                key, value, span, ..
            }) = property
            else {
                return Err(fail(
                    "a bare pattern is not a valid object property",
                    properties
                        .iter()
                        .flatten()
                        .map(|element| match element {
                            PatternElement::Pattern(pattern) => pattern.span,
                            PatternElement::Property { span, .. } => *span,
                        })
                        .next()
                        .unwrap_or(pattern.span),
                ));
            };
            // A **member** target — `{a: o.p} = src` — has its reference evaluated
            // *before* the property is read (§13.15.5.6 runs step 1, the target, before
            // step 2, `GetV`), and both halves of that order are observable: a source
            // getter must not run when the target throws
            // (`privatefieldset-evaluation-order-1`), and the target's computed key is
            // only stringified by the final `PutValue`
            // (`keyed-destructuring-property-reference-target-evaluation-order`).
            //
            // So the reference is built first and the source is read through it: the
            // source is duplicated, the reference's object and key are pushed on top, and
            // one rotation brings the source back up so `get_field`/`get_array_el` can
            // consume it without disturbing the reference below.
            //
            //   named target     `src -> src src obj -> src obj src` (rot3l)
            //   computed target  `src -> src src obj key -> src obj key src` (rot3l)
            //   computed name    `src name src obj -> src obj name src` (rot3r)
            //   both computed    `src name src obj key -> src obj key name src` (swap2)
            //
            // `src` is only ever a *copy* in the top half, so the source survives for the
            // next property and for the rest element.
            if let Some(member) = Self::member_element_target(value, decl) {
                let slot = taken.len();
                let computed = match &member.property {
                    MemberProp::Computed(index) => Some(index.as_ref()),
                    _ => None,
                };
                let is_super = matches!(member.object.unparen().kind, ExprKind::SuperProp);
                match key {
                    PropName::Literal(literal) => {
                        let name = self.property_key_text(literal, *span)?;
                        crate::alloc::try_push(&mut taken, crate::alloc::try_wtf8(&name)?)?;
                        if let Some(log) = &key_log {
                            self.emit_var(VarAction::Get, log)?;
                            self.push_number(slot as f64)?;
                            self.emit(
                                Opcode::PushAtomValue,
                                &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                            )?;
                            self.emit(Opcode::PutArrayEl, &[])?;
                        }
                        if is_super {
                            // `super` needs the receiver, prototype and target key below
                            // the source property's value for `put_super_value`. Keep the
                            // source on the stack and lift it over the three reference
                            // values before reading, exactly like the ordinary member
                            // target does with its object and key.
                            self.emit(Opcode::Dup, &[])?;
                            self.super_base()?;
                            match &member.property {
                                MemberProp::Ident(name) => self.emit(
                                    Opcode::PushAtomValue,
                                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                                )?,
                                MemberProp::Computed(index) => self.expr(index)?,
                                MemberProp::Private(_) => {
                                    return Err(fail(
                                        "private fields are not supported by the compiler yet",
                                        member.span,
                                    ));
                                }
                            }
                            self.emit(Opcode::Rot4l, &[])?;
                            self.emit(
                                Opcode::GetField,
                                &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                            )?;
                        } else {
                            self.emit(Opcode::Dup, &[])?;
                            self.expr(&member.object)?;
                            if let Some(index) = computed {
                                self.expr(index)?;
                            }
                            self.emit(Opcode::Rot3l, &[])?;
                            match computed {
                                // The name is a string atom already, so `get_array_el`'s
                                // `ToPropertyKey` is a no-op — but it stringifies in the *read*,
                                // and a literal name has nothing observable to evaluate.
                                Some(_) => {
                                    self.emit(
                                        Opcode::PushAtomValue,
                                        &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                                    )?;
                                    self.emit(Opcode::GetArrayEl, &[])?;
                                }
                                None => self.emit(
                                    Opcode::GetField,
                                    &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                                )?,
                            }
                        }
                    }
                    PropName::Computed(index) => {
                        // The name is stringified **here**, not at the read: `ToPropertyKey`
                        // belongs to `PropertyName`, which the spec evaluates first
                        // (`…-evaluation-order` logs "source-key-tostring" before
                        // "target"). The source is copied before the name so that the copy
                        // lands *under* it, ready to be rotated up under the reference.
                        self.emit(Opcode::Dup, &[])?;
                        self.expr(index)?;
                        self.emit(Opcode::ToPropkey, &[])?;
                        if let Some(log) = &key_log {
                            crate::alloc::try_push(&mut taken, Wtf8::default())?;
                            // Logging consumes a copy of the source key; keep the one the
                            // property read below still needs.
                            self.emit(Opcode::Dup, &[])?;
                            self.emit_var(VarAction::Get, log)?;
                            self.push_number(slot as f64)?;
                            self.emit(Opcode::Rot3l, &[])?;
                            self.emit(Opcode::PutArrayEl, &[])?;
                        }
                        if is_super {
                            self.super_base()?;
                            match &member.property {
                                MemberProp::Ident(name) => self.emit(
                                    Opcode::PushAtomValue,
                                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                                )?,
                                MemberProp::Computed(index) => self.expr(index)?,
                                MemberProp::Private(_) => {
                                    return Err(fail(
                                        "private fields are not supported by the compiler yet",
                                        member.span,
                                    ));
                                }
                            }
                            // The five values above the saved source are `source` (the
                            // duplicate), source key, and the three super reference
                            // values. Two left rotations bring `source key` back to the
                            // top for `get_array_el`, leaving the reference underneath.
                            self.emit(Opcode::Rot5l, &[])?;
                            self.emit(Opcode::Rot5l, &[])?;
                            self.emit(Opcode::GetArrayEl, &[])?;
                        } else {
                            self.expr(&member.object)?;
                            match computed {
                                Some(index) => {
                                    self.expr(index)?;
                                    self.emit(Opcode::Swap2, &[])?;
                                }
                                None => self.emit(Opcode::Rot3r, &[])?,
                            }
                            self.emit(Opcode::GetArrayEl, &[])?;
                        }
                    }
                    PropName::Private(_) => {
                        return Err(fail(
                            "private fields are not supported by the compiler yet",
                            value.span,
                        ));
                    }
                }
                self.destructure_prepared(value, member)?;
                continue;
            }
            // A `var` binding of the form `{k: name = default}` resolves `name`'s reference
            // **after** the property name and **before** the property is read (§8.6.1
            // `SingleNameBinding` steps 2–4), which is why the pin is emitted inside each
            // key arm below rather than here: the key's own evaluation comes first
            // (`…-target-evaluation-order-with-bindings` logs `source-key-tostring`,
            // `binding::target`, `get source`, `binding::default`).
            let mut pinned: Option<(String, String)> = match (decl, &value.kind) {
                (Some(VarDeclKind::Var), PatternKind::Assign { target, .. }) => {
                    match &target.kind {
                        PatternKind::Ident(name) => {
                            Some((crate::alloc::try_string(&name.name)?, String::new()))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            // Every read needs the source twice: to read from, and to keep for the next
            // property. `get_field2` is that duplicate-and-read in one instruction, but it
            // leaves the copy *under* the value, so it is only usable when whatever
            // consumes the value tolerates that. See [`reads_with_get_field2`].
            let nested = reads_with_get_field2(decl, value);
            if !nested {
                self.emit(Opcode::Dup, &[])?;
            }
            let slot = taken.len();
            match key {
                PropName::Literal(literal) => {
                    let name = self.property_key_text(literal, *span)?;
                    crate::alloc::try_push(&mut taken, crate::alloc::try_wtf8(&name)?)?;
                    if let Some(log) = &key_log {
                        // `arr index key -> arr`: the key is written into the log before
                        // the read, so the order of observable operations is unchanged.
                        self.emit_var(VarAction::Get, log)?;
                        self.push_number(slot as f64)?;
                        self.emit(
                            Opcode::PushAtomValue,
                            &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                        )?;
                        self.emit(Opcode::PutArrayEl, &[])?;
                    }
                    self.pin_pending_binding(&mut pinned)?;
                    self.emit(
                        if nested {
                            Opcode::GetField2
                        } else {
                            Opcode::GetField
                        },
                        &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                    )?;
                }
                PropName::Computed(index) => {
                    self.expr(index)?;
                    // `key key`: one stays on the stack for the read, the other goes into
                    // the exclusion log. The index is a compile-time constant, so no counter
                    // local is needed.
                    if let Some(log) = &key_log {
                        crate::alloc::try_push(&mut taken, Wtf8::default())?;
                        self.emit(Opcode::Dup, &[])?;
                        self.emit_var(VarAction::Get, log)?;
                        self.emit(Opcode::Swap, &[])?;
                        self.push_number(slot as f64)?;
                        self.emit(Opcode::Swap, &[])?;
                        self.emit(Opcode::PutArrayEl, &[])?;
                    }
                    // `ToPropertyKey` belongs to `PropertyName`, which the spec evaluates
                    // *before* the target's reference — so the coercion is done here when a
                    // binding has to be pinned between the two. `get_array_el`'s own
                    // `ToPropertyKey` on an already-converted key is the identity.
                    if pinned.is_some() {
                        self.emit(Opcode::ToPropkey, &[])?;
                    }
                    self.pin_pending_binding(&mut pinned)?;
                    // `get_array_el2`, not `get_array_el`, when `nested`: the source has to
                    // survive for the pattern's *next* property, and `nested` is exactly the
                    // case where the `dup` above was skipped because the read was expected to
                    // keep its own copy. The literal-key arm honours that with
                    // `get_field2`; this one did not, so every property after a computed key
                    // read from `undefined` — `let {[k]: v, b} = {a:1,b:2}` gave
                    // `b === undefined`, and `{b: b2}` threw "cannot read property 'b' of
                    // undefined" (`staging/sm/object/values-entries-lazy-props.js` uses
                    // `for (let {object, [method]: expected} of …)`).
                    self.emit(
                        if nested {
                            Opcode::GetArrayEl2
                        } else {
                            Opcode::GetArrayEl
                        },
                        &[],
                    )?;
                }
                PropName::Private(_) => {
                    return Err(fail(
                        "private fields are not supported by the compiler yet",
                        value.span,
                    ));
                }
            }
            match pinned {
                Some((name, slot)) => {
                    let target = match &value.kind {
                        PatternKind::Assign { target, .. } => target.as_ref(),
                        _ => value,
                    };
                    self.destructure_pinned_default(value, target, &name, &slot)?;
                }
                None => self.destructure(value, decl)?,
            }
        }
        match rest {
            Some(rest) => {
                // `target src exclude`: the exclusion list is an array of the keys the
                // literal part already took, so the rest object gets only the others.
                self.emit(Opcode::Object, &[])?;
                self.emit(Opcode::Swap, &[])?;
                match &key_log {
                    // Built while walking the pattern; see `needs_key_log`.
                    Some(log) => {
                        self.emit_var(VarAction::Get, log)?;
                    }
                    None => {
                        for name in &taken {
                            self.emit(
                                Opcode::PushAtomValue,
                                &[Op::Atom(crate::alloc::try_atom_from_wtf8(name)?)],
                            )?;
                        }
                        self.emit(Opcode::ArrayFrom, &[Op::Int(taken.len() as i32)])?;
                    }
                }
                self.emit(Opcode::CopyDataProperties, &[Op::Int(COPY_ALL_PROPERTIES)])?;
                self.emit(Opcode::Drop, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.destructure_rest(rest, decl)?;
            }
            // The source was only kept for a rest element.
            None => self.emit(Opcode::Drop, &[])?,
        }
        Ok(())
    }

    /// Resolve the pending `with`-guarded binding, if the pattern element has one.
    fn pin_pending_binding(&mut self, pinned: &mut Option<(String, String)>) -> PResult<()> {
        if let Some((name, slot)) = pinned {
            *slot = self.pin_with_binding(name)?;
        }
        Ok(())
    }

    /// `target = default` where the target's reference is already pinned: the default test
    /// runs on the value on the stack, and the store goes through `slot`.
    fn destructure_pinned_default(
        &mut self,
        value: &Pattern,
        target: &Pattern,
        name: &str,
        slot: &str,
    ) -> PResult<()> {
        let PatternKind::Assign { default, .. } = &value.kind else {
            self.store_pinned_binding(name, slot)?;
            return Ok(());
        };
        let has_value = self.new_label()?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefined, &[])?;
        self.emit_jump(Opcode::IfFalse, has_value, &[])?;
        self.emit(Opcode::Drop, &[])?;
        self.expr(default)?;
        if let PatternKind::Ident(bound) = &target.kind {
            self.set_name_if_anonymous(default, &Wtf8::new(&bound.name))?;
        }
        self.place_label(has_value);
        self.store_pinned_binding(name, slot)?;
        Ok(())
    }

    /// The pattern a rest element binds, as a target [`Self::destructure`] takes.
    fn destructure_rest(&mut self, rest: &RestElement, decl: Option<VarDeclKind>) -> PResult<()> {
        match rest {
            RestElement::Pattern(pattern) => self.destructure(pattern, decl),
            // `[...a.b] = c` stores into a property.
            RestElement::Member(member) => {
                let pattern = Pattern {
                    kind: PatternKind::Member((member).try_clone()?),
                    span: member.span,
                };
                self.destructure(&pattern, decl)
            }
        }
    }

    /// Compile a function declaration and queue it for instantiation at scope
    /// entry.
    ///
    /// A declaration is visible before the statement that declares it, so the
    /// code that creates the function object belongs at the top of the enclosing
    /// scope, not at the declaration.
    fn func_decl(&mut self, func: &ast::Function, annex_b_copy: bool) -> PResult<()> {
        let name = func.name.as_ref().expect("a declaration has a name");
        let function = self.compile_function(func)?;
        let pool_index = self.push_constant(Constant::Function(Box::new(function)))?;
        let target = self.hoist_target(&name.name)?;
        let block = self.cur().current_block;
        crate::alloc::try_push(&mut self.state().hoisted, (block, target, pool_index))?;
        if annex_b_copy {
            let entry = (func.span.start.offset as u64, pool_index);
            let state = self.state();
            crate::alloc::try_push(&mut state.annex_b_copies, entry)?;
        }
        Ok(())
    }

    /// Whether a function declaration has Annex B.3.3 block-function semantics in
    /// the current sloppy function or script body.
    fn is_annex_b_function(&self, func: &ast::Function) -> bool {
        let state = self.cur();
        state.current_block != state.body_block
            && !state.strict
            && !func.is_async
            && !func.is_generator
    }

    /// Whether this Annex B block function also gets a binding in the enclosing
    /// variable environment.
    ///
    /// A parameter of the same name already owns that binding, and B.3.3.1 does not
    /// instantiate another one. Copying into it would overwrite the argument.
    fn annex_b_function_has_var(&self, func: &ast::Function) -> bool {
        if !self.is_annex_b_function(func) {
            return false;
        }
        func.name.as_ref().is_some_and(|name| {
            !self
                .cur()
                .parameter_names
                .iter()
                .any(|parameter| parameter == &name.name)
        })
    }

    /// Whether a lexical declaration of `name` exists in the current block or
    /// any block that encloses it.
    ///
    /// B.3.3.1 refuses the Annex B `var` when substituting it for the function
    /// would collide with a lexical declaration. The collision can sit in an
    /// enclosing block: in `{ let x; { function x(){} } }` the inner declaration
    /// is block-scoped only and must not copy out to the function.
    fn has_lexical_in_scope_chain(&self, name: &str) -> bool {
        let state = self.cur();
        let mut block = state.current_block;
        while block != 0 {
            let found = state.vars.iter().enumerate().any(|(index, var)| {
                var.name == name
                    && var.is_lexical
                    && state.var_block.get(index).copied() == Some(block)
            });
            if found {
                return true;
            }
            let predeclared = state
                .block_lexicals
                .iter()
                .any(|(owner, lexical, function)| {
                    *owner == block
                    && lexical == name
                    // A function declaration in the current block shares the binding
                    // this declaration creates; future duplicates must not suppress
                    // its own Annex B copy. In an enclosing block the function is a
                    // different lexical binding and does count as a collision.
                    && !(*function && block == state.current_block)
                });
            if predeclared {
                return true;
            }
            block = state
                .blocks
                .iter()
                .find(|entry| entry.key == block)
                .map_or(0, |entry| entry.parent);
        }
        false
    }

    /// Apply B.3.3.1's copy-out at the point the declaration statement is evaluated.
    ///
    /// The block has its own lexical function binding, instantiated at block entry.
    /// The outer `var` binding exists from the start but is undefined until this copy
    /// runs, and the copy bypasses any enclosing `with`.
    fn copy_annex_b_function(&mut self, func: &ast::Function) -> PResult<()> {
        let Some(name) = func.name.as_ref() else {
            return Ok(());
        };
        let Some(pool_index) = self
            .cur()
            .annex_b_copies
            .iter()
            .find(|(offset, _)| *offset == func.span.start.offset as u64)
            .map(|(_, pool_index)| *pool_index)
        else {
            return Ok(());
        };
        let owner = self.cur().current_block;
        let duplicate = self
            .cur()
            .block_lexicals
            .iter()
            .filter(|(block, lexical, function)| {
                *block == owner && *function && lexical == &name.name
            })
            .count()
            > 1;
        if duplicate {
            // With duplicate declarations the shared lexical binding may already
            // hold the later function, while the reference copies the first
            // declaration's own object. Create that object again for the copy.
            self.emit(Opcode::Fclosure, &[Op::Const(pool_index)])?;
        } else if let Some(index) = local_slot_index(self.cur(), &name.name, owner)? {
            // A single declaration is copied by reading the block's lexical binding.
            // It holds the very object the declaration just produced, so a reference
            // taken inside the block (`outerX = x`) and the copied outer binding are
            // the same function object, as the Annex B tests require.
            self.emit(Opcode::GetLocCheck, &[Op::Slot(Slot::Loc(index as u32))])?;
        } else {
            self.emit(Opcode::Fclosure, &[Op::Const(pool_index)])?;
        }
        // The variable-environment binding is either a function-scope local (the
        // usual case) or a script global. Resolving from the body block skips the
        // block's lexical binding, which is deliberately *not* the destination.
        let body_block = self.cur().body_block;
        let target = self
            .cur()
            .vars
            .iter()
            .enumerate()
            .rev()
            .find(|(index, var)| {
                var.name == name.name
                    && !var.is_lexical
                    && self.cur().var_block.get(*index).copied() == Some(FUNCTION_SCOPE)
            })
            .map(|(index, _)| index as u32);
        if let Some(index) = target {
            self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(index))])?;
            return Ok(());
        }
        let pos = self.cur().cur_pos;
        crate::alloc::try_push(
            &mut self.state().insns,
            Insn::Var {
                action: VarAction::PutRef,
                name: crate::alloc::try_string(&name.name)?,
                block: body_block,
                in_params: false,
            },
        )?;
        crate::alloc::try_push(&mut self.state().insn_pos, pos)?;
        Ok(())
    }

    /// Where a name lives, for a hoisted declaration.
    ///
    /// The search is scoped to the *declaring block*, never by name alone: two sibling
    /// `for` loops that each hold `function Coll(){}` declare two different bindings, and
    /// a name-only scan gives both the first one's slot — so the second loop's `Fclosure`
    /// overwrote the first loop's cell and the *first* occurrence of the name answered
    /// whatever the last `Fclosure` wrote. That is what turned
    /// `resizable-buffer-shrink-mid-iteration` into "callback is not a function" once
    /// strict-mode block functions became lexical bindings (before that they were `var`s,
    /// which are deliberately one per function).
    ///
    /// The same mistake was made in `resolve_slot` and in `declare_var` (see handoff
    /// §6.5b (3)); "find a binding by name" always needs the scope in the answer.
    fn hoist_target(&self, name: &str) -> PResult<HoistTarget> {
        let state = self.cur();
        let block = state.current_block;
        // The innermost binding of this name that belongs to the block being hoisted.
        // Falling back to a name-only search would reach a same-named binding in a sibling
        // scope, so a miss here means the declaration is global, not "look elsewhere".
        //
        // A block's own lexical binding shadows a parameter of the same name. Annex B
        // deliberately gives a block function with a parameter's name no outer `var`,
        // but the block still has its own lexical function binding, and it is the one
        // the Fclosure must initialise. Checking `args` first overwrote the argument
        // and left the block binding uninitialised.
        if let Some(index) = state
            .vars
            .iter()
            .enumerate()
            .rev()
            .find(|(index, var)| {
                var.name == name && state.var_block.get(*index).copied() == Some(block)
            })
            .map(|(index, _)| index)
        {
            return Ok(HoistTarget::Loc(index as u32));
        }
        if let Some(index) = state.args.iter().position(|a| a.name == name) {
            return Ok(HoistTarget::Arg(index as u32));
        }
        // A global function declaration is not a slot at all.
        Ok(HoistTarget::Global(crate::alloc::try_string(name)?))
    }

    // -- expressions -------------------------------------------------------

    /// Compile one expression, recording where its instructions sit.
    ///
    /// The position is the node's operator when it has one and its first token
    /// otherwise, and it is restored on the way out so a parent's own instructions —
    /// which are emitted *after* its children — are blamed on the parent. Without the
    /// restore the `add` in `a + b` would inherit `b`'s position instead of the `+`.
    fn expr(&mut self, expr: &Expr) -> PResult<()> {
        // `discard_value` belongs to the *statement* that is about to be compiled, so it
        // may only be honoured by that statement's own top-level expression. Taking it here
        // is what enforces that: `f(x = 1)` sets it for the call, and the assignment inside
        // the argument list is a different expression — it must still leave its value on the
        // stack. Without this the argument vanished, and `call` then consumed the callee as
        // its argument (`TypeError: undefined is not a function` from `f(x = 1)` inside any
        // function).
        self.discard_root = std::mem::take(&mut self.state().discard_value);
        let saved = self.cur().cur_pos;
        // Only the node kinds the reference calls `emit_source_pos` for record a position:
        // the operator a node exists for, and a variable *read*, which the reference
        // positions at the identifier itself (`case TOK_IDENT: … do_get_var:
        // emit_source_pos(s, source_ptr)`). Everything else — a literal, an object or array
        // start, a parenthesised group, an anonymous function expression — leaves the
        // previous position in place, because a table entry the reference never writes is
        // one we must not write either: the instruction that inherits a position (the
        // `using` epilogue, a template's `to_propkey`, a `super()` call) would otherwise
        // report a more recent token than the reference does.
        let pos = expr.op_pos.or(match &expr.kind {
            ExprKind::Ident(ident) => Some(ident.span.start),
            _ => None,
        });
        match pos {
            Some(pos) => self.state().cur_pos = Some(pos),
            // A node the reference records nothing for: its own instructions stay
            // unpositioned, so they inherit whatever was written last — which is what an
            // `emit_source_pos`-less stretch of the reference's bytecode does. Keeping the
            // enclosing position instead would blame them on a token the reference has not
            // reached yet: a spread's `iterator_open` reports the expression it follows, and
            // a template's `to_propkey` the interpolation.
            None => self.state().cur_pos = None,
        }
        // Note a direct `eval` call before compiling it, because the *whole* function
        // is affected: an eval can name any binding the function declares, so every one
        // of them has to live in a cell for a closure it creates to capture it.
        self.note_direct_eval(expr)?;
        let result = self.expr_inner(expr);
        self.discard_root = false;
        self.state().cur_pos = saved;
        result
    }

    /// Record which bindings are in scope at a direct `eval` call.
    ///
    /// Ordinary name lookup happens at compile time; a direct `eval` bypasses that and
    /// resolves names from a string at run time, so the only chance to pin down *which*
    /// slot a name means is here. Visibility is the lexical rule: a binding counts when
    /// its block is the current block, an enclosing one, or the function scope.
    fn materialize_eval_sites(&mut self) -> PResult<()> {
        let pending = std::mem::take(&mut self.state().pending_eval_sites);
        for (span, site_block, in_params, private, arguments_allowed) in pending {
            self.resolve_eval_site(span, site_block, in_params, private, arguments_allowed)?;
        }
        Ok(())
    }

    /// Resolve the bindings visible at one `eval` call.
    fn resolve_eval_site(
        &mut self,
        span: Span,
        site_block: u64,
        site_in_params: bool,
        private_names: Vec<EvalPrivate>,
        arguments_allowed: bool,
    ) -> PResult<()> {
        /// How near a binding is: function distance first, then block depth, then the
        /// later declaration (which shadows the earlier one in the same block).
        type ScopePriority = (usize, usize, std::cmp::Reverse<u32>);

        let deepest = self.stack.len() - 1;
        // A named function expression's own name is not declared up front: nothing hoists
        // it, and [`Compiler::resolve_slot`] only creates the binding on the first lookup
        // that walks out to that function. A direct `eval` names things from a string, so
        // no lookup happens — and an eval inside a *nested* function then found no `n` at
        // all. That is why
        // `var f = function n(){ return function(){ eval("n = 1") } }` raised a
        // `ReferenceError` instead of silently dropping the sloppy store. Materialising the
        // binding here, before the walk below, puts it in the site's table like any other
        // variable; `provide_self_name` then sees it as created lazily and still emits the
        // prologue that initialises it.
        //
        // Only enclosing functions need this: the innermost one has not run
        // `provide_self_name` yet, and that call already declares the name when the body
        // holds a direct eval.
        for state in self.stack.iter_mut().take(deepest) {
            let Some(self_name) = (state.self_name).try_clone()? else {
                continue;
            };
            // A function-scope `var`/function declaration of the same name is a *different*
            // binding that shadows the name (`provide_self_name` skips the prologue then),
            // and an existing entry covers a lazily created one too, so this also keeps two
            // eval sites in the same function from pushing the name twice.
            let present = state.vars.iter().enumerate().any(|(index, var)| {
                var.name == self_name
                    && state.var_block.get(index).copied() == Some(FUNCTION_SCOPE)
                    && !var.is_lexical
            });
            if present {
                continue;
            }
            let is_const = state.strict;
            crate::alloc::try_push(&mut state.var_block, FUNCTION_SCOPE)?;
            crate::alloc::try_push(
                &mut state.vars,
                VarDef {
                    kind: VarKind::FunctionName,
                    // In strict mode the name is immutable, so a store raises; sloppy mode
                    // drops the store instead (see `variable_instruction`).
                    is_const,
                    ..VarDef::var(&self_name)
                },
            )?;
        }

        // `(sort key, binding)`, where a smaller key wins. The whole scope chain is
        // walked, innermost function first: a direct `eval` sees every enclosing
        // function's bindings, and none of them can be resolved at run time because the
        // runtime only has names to go on.
        let mut bindings: Vec<(ScopePriority, EvalVisible)> = Vec::new();
        for (level, state) in self.stack.iter().enumerate().rev() {
            let owner = (deepest - level) as u32;
            // The innermost function's block is the one the call sat in, which is not
            // the block the compiler is in now; the enclosing functions are still at
            // the point where this one was created.
            let here = if level == deepest {
                site_block
            } else {
                state.current_block
            };
            // Whether this frame's *body* block is in the environment the site sits in.
            // A call inside a parameter list is compiled after the body block has been
            // opened, so `current_block` disagrees with what the environment really holds
            // — nothing of the body exists while the defaults run.
            let params_only = if level == deepest {
                site_in_params
            } else {
                state.created_in_params
            };
            // The chain of live blocks, innermost first, with a depth for each. The walk
            // stops at `NO_PARENT`, which is a sentinel rather than `0` because a real
            // block can start at source offset zero.
            let mut live: Vec<(u64, usize)> = Vec::new();
            if !params_only {
                crate::alloc::try_push(&mut live, (here, 0))?;
            }
            let mut block = here;
            while !params_only
                && let Some(parent) = state
                    .blocks
                    .iter()
                    .find(|candidate| candidate.key == block)
                    .map(|candidate| candidate.parent)
                    .filter(|parent| *parent != NO_PARENT)
                    .filter(|parent| parent != &block)
            {
                let index = live.len();
                crate::alloc::try_push(&mut live, (parent, index))?;
                block = parent;
            }
            let depth_of = |key: u64| {
                live.iter()
                    .find(|(candidate, _)| *candidate == key)
                    .map(|(_, depth)| *depth)
                    // The function scope is the outermost depth there is. A binding of a
                    // block this site is not inside lands here too, which pushes it
                    // behind every live one — the right answer: it is out of scope.
                    .unwrap_or(live.len())
            };
            for (index, arg) in state.args.iter().enumerate() {
                crate::alloc::try_push(
                    &mut bindings,
                    (
                        (owner as usize, live.len(), std::cmp::Reverse(index as u32)),
                        EvalVisible {
                            name: crate::alloc::try_string(&arg.name)?,
                            is_arg: true,
                            index: index as u32,
                            owner,
                            captured: false,
                            read_only: 0,
                        },
                    ),
                )?;
            }
            // A parameter list cannot see the body, so a body `var` is not a binding the
            // eval can name: `(a = eval("var c = 1"), p = () => c) => { var c = 2 }` must
            // not let that eval write the body's `c`.
            let hides_body = params_only;
            for (index, var) in state.vars.iter().enumerate() {
                let block = state
                    .var_block
                    .get(index)
                    .copied()
                    .unwrap_or(FUNCTION_SCOPE);
                if hides_body && block == FUNCTION_SCOPE && !visible_in_params(var) {
                    continue;
                }
                // A binding of a block the site is **not inside** is not in scope at all,
                // so the eval can neither see nor write it. The two sentinels are the
                // exceptions: `FUNCTION_SCOPE` is reachable from anywhere in the function
                // and `PARAM_SCOPE` is the parameter list's own environment. Keeping the
                // out-of-scope ones put the *body's* `let arguments` in the table for an
                // eval written in the parameter list, which then made that eval's
                // `var arguments` look like a re-declaration and silently vanish
                // (`eval-code/direct/arrow-fn-body-cntns-arguments-…`).
                if block != FUNCTION_SCOPE
                    && block != PARAM_SCOPE
                    && !live.iter().any(|(key, _)| *key == block)
                {
                    continue;
                }
                crate::alloc::try_push(
                    &mut bindings,
                    (
                        (
                            owner as usize,
                            depth_of(block),
                            std::cmp::Reverse(index as u32),
                        ),
                        EvalVisible {
                            name: crate::alloc::try_string(&var.name)?,
                            is_arg: false,
                            index: index as u32,
                            owner,
                            captured: false,
                            read_only: 0,
                        },
                    ),
                )?;
            }
        }
        // Innermost function first, then innermost block, then the later declaration
        // (which shadows the earlier one within a block).
        bindings.sort_by_key(|(priority, _)| *priority);
        let mut visible_bindings = Vec::new();
        for (_, visible) in bindings {
            crate::alloc::try_push(&mut visible_bindings, visible)?;
        }
        let bindings = visible_bindings;
        crate::alloc::try_push(
            &mut self.state().eval_sites,
            EvalSite {
                line: span.start.line,
                column: span.start.column,
                end_line: span.end.line,
                end_column: span.end.column,
                bindings,
                private_names,
                arguments_allowed,
            },
        )?;
        Ok(())
    }

    /// The private names visible from the compiler's current position, innermost last.
    ///
    /// A direct `eval` inherits these because private names are lexically scoped
    /// (§15.10.2). Flattened with the **first** occurrence winning as the scopes are walked
    /// outermost-first, so a nested class's `#x` shadows an outer class's — the same
    /// shadowing `ClassPlan::find` gives a use site inside the body.
    fn visible_private_names(&self) -> PResult<Vec<EvalPrivate>> {
        let mut out: Vec<EvalPrivate> = Vec::new();
        for scope in &self.private_scopes {
            for (name, use_) in scope {
                if out.iter().any(|entry| &entry.name == name) {
                    continue;
                }
                crate::alloc::try_push(
                    &mut out,
                    EvalPrivate {
                        name: crate::alloc::try_string(name)?,
                        kind: match use_.kind {
                            PrivateKind::Field => EvalPrivateKind::Field,
                            PrivateKind::Method => EvalPrivateKind::Method,
                            PrivateKind::Getter => EvalPrivateKind::Getter,
                            PrivateKind::Setter => EvalPrivateKind::Setter,
                        },
                        setter: (use_.setter).try_clone()?,
                    },
                )?;
            }
        }
        Ok(out)
    }

    /// Whether `expr` is `eval(...)` — the direct form, which sees the caller's scope.
    ///
    /// `(0, eval)(…)` and `f.call(null, …)` are *indirect* and get no caller scope; only
    /// a bare identifier callee counts.
    /// Record everything a direct `eval` call site has to tell the runtime.
    ///
    /// Called from both places a call can be compiled: [`Compiler::expr`] for an ordinary
    /// one, and [`Compiler::expr_if_tail_call`] for a `return eval(…)`, which skips `expr`
    /// entirely. Missing the tail-call path is not hypothetical — it is why
    /// `class C { #m; f() { return eval("this.#m") } }` still failed after the private
    /// names were otherwise wired through.
    fn note_direct_eval(&mut self, expr: &Expr) -> PResult<()> {
        if !Self::is_direct_eval(expr) {
            return Ok(());
        }
        // Every enclosing function is affected too: the eval sees the whole scope chain,
        // and a closure it creates can capture a binding of any of them.
        // `for (let i …) { f() }` where `f` contains the eval still needs `i` in a cell,
        // because the closure the eval builds outlives the loop iteration.
        for state in &mut self.stack {
            state.has_direct_eval = true;
        }
        let block = self.cur().current_block;
        let in_params = self.cur().in_params;
        // The private names are snapshotted **here**, at the call site, not when the sites
        // are materialised: materialisation happens once the whole function is compiled, by
        // which point every class scope has been popped and the answer would always be
        // empty.
        let private = self.visible_private_names()?;
        // An arrow has no `arguments` of its own and inherits the restriction from the
        // nearest real function: `x = () => { () => eval('arguments') }` is still a
        // class field initializer's arrow, and still has no `arguments` to see.
        let arguments_allowed = !self
            .stack
            .iter()
            .rev()
            .find(|state| !state.is_arrow)
            .is_some_and(|state| state.no_arguments_binding);
        // An arrow has no `[[HomeObject]]` of its own, so `eval("super.x")` inside one has
        // to reach the enclosing method's — and by the time the eval runs, the arrow may
        // have escaped and the method returned. Materialising it into a `<home_object>`
        // local *here* is what makes that reachable: the eval'd source cannot ask for it,
        // since it is only a string. The same rule `super` written in the arrow follows,
        // applied one level of indirection early
        // (`staging/sm/class/superPropEvalInsideArrow.js`).
        if self.cur().is_arrow
            && let Some(target) = self.enclosing_function()
        {
            self.state_at(target).needs_home_object_local = true;
            // Declared **now**, not at `finish_current`: the arrow materialises its own
            // eval site while it is being compiled, which is before the enclosing method
            // gets its locals, so the binding would otherwise be missing from the site's
            // table. Same two steps `home_object` takes for a written `super`.
            self.declare_at(target, HOME_OBJECT)?;
        }
        crate::alloc::try_push(
            &mut self.state().pending_eval_sites,
            (expr.span, block, in_params, private, arguments_allowed),
        )?;
        Ok(())
    }

    fn is_direct_eval(expr: &Expr) -> bool {
        matches!(
            &expr.kind,
            // `eval?.(x)` is an **indirect** eval: §13.3.6.1 `ChainEvaluation` for
            // `OptionalChain : ?. Arguments` steps through `EvaluateCall` with the eval
            // function's *reference* dropped, and PerformEval gets `direct = false`. So
            // `(function(){ const a = "local"; return eval?.("a") })()` answers the global
            // `a` (`expressions/optional-chaining/eval-optional-call`). Treating it as
            // direct made the whole chain see the caller's bindings.
            ExprKind::Call {
                callee,
                optional: false,
                ..
            } if matches!(&callee.unparen().kind, ExprKind::Ident(name) if name.name == "eval")
        )
    }

    fn expr_inner(&mut self, expr: &Expr) -> PResult<()> {
        match &expr.kind {
            ExprKind::Number(value) => self.push_number(*value)?,
            ExprKind::Bool(true) => self.emit(Opcode::PushTrue, &[])?,
            ExprKind::Bool(false) => self.emit(Opcode::PushFalse, &[])?,
            ExprKind::Null => self.emit(Opcode::Null, &[])?,
            ExprKind::String(text) => self.push_string(text)?,
            ExprKind::BigInt { digits, radix } => self.push_bigint(digits, *radix)?,
            ExprKind::Ident(name) => self.emit_var(VarAction::Get, &name.name)?,
            ExprKind::This => self.this_expression()?,
            ExprKind::NewTarget => self.new_target_expression()?,
            ExprKind::Paren(inner) => self.expr(inner)?,
            ExprKind::Binary { op, left, right } => {
                self.expr(left)?;
                self.expr(right)?;
                self.emit(binary_opcode(*op), &[])?;
            }
            ExprKind::Logical { op, left, right } => self.logical(*op, left, right)?,
            ExprKind::Unary {
                op: UnaryOp::Minus,
                argument,
            } if matches!(argument.unparen().kind, ExprKind::Number(_)) => {
                let ExprKind::Number(value) = argument.unparen().kind else {
                    unreachable!("matched above")
                };
                // The reference folds a negative literal only when the negation is
                // exact in the integer range: `-1` becomes `push_minus1` and
                // `-1.5e3` becomes `push_i16 -1500`, but `-0` and `-2.5` keep a
                // runtime `neg`. Folding `-0` would lose the sign — `1/-0` is
                // `-Infinity`, not `Infinity` — and folding a fraction would change
                // which instruction the reference emits.
                let negated = -value;
                // `-2147483648` is deliberately excluded: its magnitude is one past
                // `i32::MAX`, so the reference sends it through the constant pool and
                // negates at run time instead.
                if value > 0.0
                    && negated == negated.trunc()
                    && negated >= -(i32::MAX as f64)
                    && negated < 0.0
                {
                    self.push_number(negated)?;
                } else {
                    self.push_number(value)?;
                    self.emit(Opcode::Neg, &[])?;
                }
            }
            ExprKind::Unary { op, argument } => self.unary(*op, argument)?,
            ExprKind::Conditional { test, cons, alt } => {
                let else_label = self.new_label()?;
                let end_label = self.new_label()?;
                self.expr(test)?;
                self.emit_jump(Opcode::IfFalse, else_label, &[])?;
                self.expr(cons)?;
                self.emit_jump(Opcode::Goto, end_label, &[])?;
                self.place_label(else_label);
                self.expr(alt)?;
                self.place_label(end_label);
            }
            ExprKind::Assign { op, target, value } => {
                let discard = std::mem::take(&mut self.discard_root);
                self.assign(*op, target, value, discard)?
            }
            ExprKind::Update {
                op,
                argument,
                prefix,
            } => self.update(*op, argument, *prefix)?,
            ExprKind::Sequence(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.expr(item)?;
                    if index + 1 != items.len() {
                        self.emit(Opcode::Drop, &[])?;
                    }
                }
            }
            ExprKind::Call { .. } => self.chain_link_top(expr)?,
            ExprKind::Member { .. } => self.chain_link_top(expr)?,
            ExprKind::OptionalChain(inner) => self.optional_chain(inner)?,
            ExprKind::Array { elements } => self.array_literal(elements, expr.span)?,
            ExprKind::Object(properties) => self.object_literal(properties, expr.span)?,
            ExprKind::Template(template) => self.template_literal(template)?,
            ExprKind::TaggedTemplate { tag, quasi } => self.tagged_template(tag, quasi)?,
            ExprKind::New { callee, arguments } => {
                // `new C(args)` compiles to `C; dup; args…; call_constructor n`.
                // The `dup` is not redundant: `call_constructor` takes the
                // constructor twice, once as the target and once as `new.target`,
                // which is what makes `new.target === C` inside the body.
                self.expr(callee)?;
                self.emit(Opcode::Dup, &[])?;
                let args = arguments.as_deref().unwrap_or(&[]);
                if Self::has_spread(args) {
                    // `C C array`: the duplicated callee is already both the target
                    // and `new.target`, so no reordering is needed before `apply 1`.
                    self.argument_array(args)?;
                    self.emit(Opcode::Apply, &[Op::Int(1)])?;
                    return Ok(());
                }
                for argument in args {
                    self.expr(argument)?;
                }
                self.emit(Opcode::CallConstructor, &[Op::Int(args.len() as i32)])?;
            }
            ExprKind::Class(class) => self.class_definition(class, true)?,
            ExprKind::SuperCall(arguments) => self.super_call(arguments)?,
            ExprKind::Yield { argument, delegate } => {
                self.yield_expression(argument.as_deref(), *delegate)?
            }
            ExprKind::Await(argument) => self.await_expression(argument)?,
            ExprKind::RegExp { pattern, flags } => {
                // A literal is compiled *here*, at parse time, not when the line runs. The
                // spec is explicit that an invalid pattern is an early error (§12.9.4:
                // "/ RegularExpressionLiteral /u — it is a Syntax Error if … the pattern does
                // not conform"), so `print(1); /\p{Nope}/u;` must not print anything. This
                // also validates `\p{…}` names: 163 conformance cases are patterns that have
                // to be rejected before any code runs.
                //
                // This is the whole reason the engine lives in its own crate rather than
                // inside `quickjs-pure`: the compiler could not depend on the interpreter
                // (`pure` depends on `compile`), but both need this.
                // The lexer already rejected an unknown or repeated flag, so an unparsable
                // flag string here would be a bug in the lexer rather than in the script;
                // fall back to the default flags instead of inventing a second message.
                let flags_parsed = quickjs_regexp::Flags::parse(flags).unwrap_or_default();
                let parsed = quickjs_regexp::parse(pattern, flags_parsed).map_err(|error| {
                    fail(
                        &crate::alloc::try_format(format_args!(
                            "invalid regular expression: {}",
                            error.message
                        ))
                        .unwrap_or_default(),
                        expr.span,
                    )
                })?;
                // The tree is thrown away and rebuilt when the literal first runs: keeping it
                // would mean serialising the syntax tree into the function's constant pool,
                // and a literal is created once per evaluation of its expression anyway.
                let _ = parsed;
                // The pattern and its flags travel as two string constants; `regexp` builds
                // the object. A dedicated opcode (rather than a call to the constructor) is
                // what the reference does too, so that a literal never goes through the
                // public `RegExp` function and its string-coercion rules.
                self.push_string(&Wtf8::new(pattern))?;
                self.push_string(&Wtf8::new(flags))?;
                self.emit(Opcode::Regexp, &[])?;
            }
            ExprKind::Arrow(func) => {
                let function = self.compile_function(func)?;
                let index = self.push_constant(Constant::Function(Box::new(function)))?;
                self.emit(Opcode::Fclosure, &[Op::Const(index)])?;
            }
            ExprKind::Function(func) => {
                let function = self.compile_function_with_name(func, true)?;
                let index = self.push_constant(Constant::Function(Box::new(function)))?;
                self.emit(Opcode::Fclosure, &[Op::Const(index)])?;
            }
            // `import.meta`: the host fills a per-module object at link time.
            ExprKind::ImportMeta => {
                // `import.meta` is one object per **module**, not one per call: the host
                // creates it when the record is built and stores it in this hidden module
                // binding, so a function defined in one module and called from another still
                // reports *its own* `import.meta`
                // (`expressions/import.meta/distinct-for-each-module`). Reading it through
                // `special_object 6` consulted the dynamically innermost module instead,
                // which is the caller's.
                self.declare_import_meta_binding()?;
                self.emit_var(VarAction::Get, IMPORT_META_BINDING)?;
            }
            // `import("x")` compiles to a two-slot push followed by one opcode: the
            // specifier, then the options object. Both are evaluated, in that order, because
            // §13.3.10.1 numbers them that way and their side effects are observable — the
            // absent second argument is a literal `undefined`, which evaluates to nothing.
            ExprKind::ImportCall(specifier, options, phase) => {
                self.expr(specifier)?;
                match options {
                    Some(options) => self.expr(options)?,
                    None => {
                        self.emit(Opcode::Undefined, &[])?;
                    }
                }
                // The phase is the opcode, not an operand: `import(x)` and `import.defer(x)`
                // have the same stack shape, and a separate instruction keeps the ordinary
                // form byte-identical to the reference's.
                match phase {
                    ImportPhase::Evaluation => self.emit(Opcode::Import, &[])?,
                    ImportPhase::Defer => self.emit(Opcode::ImportDefer, &[])?,
                    ImportPhase::Source => self.emit(Opcode::ImportSource, &[])?,
                }
            }
            ExprKind::PrivateIn { name, object } => {
                // `#x in o`: the object, then the binding, then one opcode which decides what
                // to do with the second operand. A field's binding holds a symbol and the
                // answer is an own-property test; a method's holds a function and the answer
                // is a brand check — both live in `private_in`, so the compiler emits the
                // same instruction for either.
                self.expr(object)?;
                self.emit_var(
                    VarAction::Get,
                    &crate::alloc::try_format(format_args!("#{}", name.name))?,
                )?;
                self.emit(Opcode::PrivateIn, &[])?;
            }
            _ => {
                return Err(fail(
                    "this expression form is not supported by the compiler yet",
                    expr.span,
                ));
            }
        }
        Ok(())
    }

    /// Build one array holding the evaluated call arguments, which is how a call
    /// containing a spread is compiled: the reference does the same, building the
    /// list on the stack and handing it to `apply`.
    fn argument_array(&mut self, arguments: &[Expr]) -> PResult<()> {
        let elements: Vec<Option<ArrayElement>> =
            crate::alloc::try_collect_result(arguments.iter().map(|argument| {
                match &argument.unparen().kind {
                    ExprKind::Spread(inner) => Ok(Some(ArrayElement::Spread((inner).try_clone()?))),
                    _ => Ok(Some(ArrayElement::Expr(node((argument).try_clone()?)?))),
                }
            }))?;
        self.array_literal(&elements, Span::default())
    }

    /// Whether any argument is a spread, which is what selects the `apply` form.
    fn has_spread(arguments: &[Expr]) -> bool {
        arguments
            .iter()
            .any(|argument| matches!(argument.unparen().kind, ExprKind::Spread(_)))
    }

    /// Compile `a${x}b`.
    ///
    /// A template is a `+` chain built left to right: the leading chunk (or an empty
    /// string when the template starts with a substitution), then for each
    /// substitution its value, `to_propkey` and `add`, then the following chunk when
    /// it is not empty. `to_propkey` is what makes a number or object substitute the
    /// way `ToString` would while leaving the result a string for `add` to
    /// concatenate.
    ///
    /// The chunk is an atom rather than a constant-pool string, because a non-empty
    /// chunk always lands where a value is pushed and `push_atom_value` is the
    /// instruction the reference uses for it; the empty first chunk has its own
    /// zero-byte form.
    fn template_literal(&mut self, template: &TemplateLiteral) -> PResult<()> {
        let first = template.quasis.first();
        let first_cooked = match first {
            Some(quasi) => (quasi.cooked).try_clone()?,
            None => None,
        };
        match first_cooked {
            Some(text) if !text.is_empty() => {
                self.emit(
                    Opcode::PushAtomValue,
                    &[Op::Atom(crate::alloc::try_atom_from_wtf8(&text)?)],
                )?;
            }
            // Either the template begins with a substitution, or the chunk is
            // empty — in both cases the chain needs a string to start from.
            _ => self.emit(Opcode::PushEmptyString, &[])?,
        }
        for (index, expression) in template.expressions.iter().enumerate() {
            self.expr(expression)?;
            self.emit(Opcode::ToPropkey, &[])?;
            self.emit(Opcode::Add, &[])?;
            let chunk_cooked = match template.quasis.get(index + 1) {
                Some(quasi) => (quasi.cooked).try_clone()?,
                None => None,
            };
            if let Some(text) = chunk_cooked
                && !text.is_empty()
            {
                self.emit(
                    Opcode::PushAtomValue,
                    &[Op::Atom(crate::alloc::try_atom_from_wtf8(&text)?)],
                )?;
                self.emit(Opcode::Add, &[])?;
            }
        }
        Ok(())
    }

    /// Compile an object literal.
    ///
    /// The object is built in place: `object` pushes it, and each property leaves it
    /// on the stack with one field more, so no temporary is needed and later
    /// properties can overwrite earlier ones.
    ///
    /// The instruction depends on *how* the property was written, not on what kind
    /// of value it holds:
    ///
    /// | source | instruction |
    /// |---|---|
    /// | `{ a: v }` | `define_field a` |
    /// | `{ __proto__: v }` | `set_proto` |
    /// | `{ [k]: v }` | `to_propkey` … `define_array_el` + `drop` |
    /// | `{ m() {} }` | `define_method m,4` |
    /// | `{ get m() {} }` / `{ set m(v) {} }` | `define_method m,5` / `,6` |
    /// | `{ [k]() {} }` | `define_method_computed 4` |
    /// | `{ ...v }` | `null` … `copy_data_properties 6` + two `drop`s |
    ///
    /// A computed *method* skips `to_propkey`: `define_method_computed` converts the
    /// key itself, which is why the trailing `drop` is absent there too.
    /// `tag`…``: a call whose first argument is the call site's template object.
    ///
    /// The template object is a frozen array of the cooked chunks with a frozen `raw`
    /// array beside it, so `String.raw` can read the source text back. It is a constant
    /// because its contents never change; the reference builds one per call site and
    /// reuses it, while this builds one per evaluation, which only `tag` code that
    /// compares template objects across calls could tell apart.
    /// A fresh template site id. See [`Constant::Template`].
    fn tagged_template(&mut self, tag: &Expr, quasi: &TemplateLiteral) -> PResult<()> {
        let cooked = crate::alloc::try_collect_result(
            quasi.quasis.iter().map(|chunk| (chunk.cooked).try_clone()),
        )?;
        let raw = crate::alloc::try_collect_result(
            quasi.quasis.iter().map(|chunk| (chunk.raw).try_clone()),
        )?;
        let index = self.push_constant(Constant::Template {
            site: next_template_site(),
            cooked,
            raw,
        })?;
        let count = quasi.expressions.len() + 1;
        // `o.m`…`` passes `o` as `this`, exactly as `o.m(…)` does.
        if let ExprKind::Member {
            object, property, ..
        } = &tag.unparen().kind
        {
            self.expr(object)?;
            match property {
                MemberProp::Ident(name) => {
                    self.emit(
                        Opcode::GetField2,
                        &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                    )?;
                }
                MemberProp::Computed(key) => {
                    self.expr(key)?;
                    self.emit(Opcode::GetArrayEl2, &[])?;
                }
                MemberProp::Private(name) => {
                    let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                    let (kind, _) = self.private_use(&binding, tag.span)?;
                    self.private_callee(&binding, kind)?;
                }
            }
            self.emit(Opcode::PushConst, &[Op::Const(index)])?;
            for expression in &quasi.expressions {
                self.expr(expression)?;
            }
            self.emit(Opcode::CallMethod, &[Op::Int(count as i32)])?;
            return Ok(());
        }
        self.expr(tag)?;
        self.emit(Opcode::PushConst, &[Op::Const(index)])?;
        for expression in &quasi.expressions {
            self.expr(expression)?;
        }
        self.emit(Opcode::Call, &[Op::Int(count as i32)])?;
        Ok(())
    }

    fn object_literal(&mut self, properties: &[ObjectProperty], span: Span) -> PResult<()> {
        self.emit(Opcode::Object, &[])?;
        for property in properties {
            match property {
                ObjectProperty::Spread(value) => {
                    // `copy_data_properties` takes the target, the source and an
                    // exclusion list; a literal `null` means "exclude nothing".
                    // Flag bit 1 copies symbols, bits 2/5 pick the source and the
                    // exclusion list by stack offset.
                    self.expr(spread_argument(value))?;
                    self.emit(Opcode::Null, &[])?;
                    self.emit(Opcode::CopyDataProperties, &[Op::Int(COPY_ALL_PROPERTIES)])?;
                    self.emit(Opcode::Drop, &[])?;
                    self.emit(Opcode::Drop, &[])?;
                }
                ObjectProperty::Property {
                    key,
                    value,
                    kind,
                    shorthand,
                    span: property_span,
                } => match key {
                    PropName::Computed(key_expr) => {
                        self.expr(key_expr)?;
                        match kind {
                            PropertyKind::Value => {
                                self.emit(Opcode::ToPropkey, &[])?;
                                self.expr(value)?;
                                self.set_name_if_anonymous_computed(value)?;
                                self.emit(Opcode::DefineArrayEl, &[])?;
                                // `define_array_el` leaves the object and the key;
                                // the key is no longer needed.
                                self.emit(Opcode::Drop, &[])?;
                            }
                            PropertyKind::Method | PropertyKind::Get | PropertyKind::Set => {
                                self.emit_method_function(value)?;
                                self.emit(
                                    Opcode::DefineMethodComputed,
                                    &[Op::Int(define_method_flags(*kind))],
                                )?;
                            }
                        }
                    }
                    PropName::Literal(key) => {
                        let name = self.property_key_text(key, *property_span)?;
                        match kind {
                            PropertyKind::Method | PropertyKind::Get | PropertyKind::Set => {
                                self.emit_method_function(value)?;
                                self.emit(
                                    Opcode::DefineMethod,
                                    &[
                                        Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?),
                                        Op::Int(define_method_flags(*kind)),
                                    ],
                                )?;
                            }
                            PropertyKind::Value => {
                                self.expr(value)?;
                                // `{__proto__: x}` sets the prototype instead of
                                // creating a property; the shorthand `{__proto__}`
                                // is an ordinary property and does not.
                                if name == "__proto__" && !shorthand {
                                    self.emit(Opcode::SetProto, &[])?;
                                } else {
                                    self.set_name_if_anonymous(value, &name)?;
                                    self.emit(
                                        Opcode::DefineField,
                                        &[Op::Atom(crate::alloc::try_atom_from_wtf8(&name)?)],
                                    )?;
                                }
                            }
                        }
                    }
                    PropName::Private(_) => {
                        return Err(fail(
                            "private names are not valid in object literals",
                            *property_span,
                        ));
                    }
                },
            }
        }
        let _ = span;
        Ok(())
    }

    /// Emit the function a method/accessor property defines.
    ///
    /// A method of an object literal has a `[[HomeObject]]` — the literal — so `super.x` is
    /// legal in its body and in an `eval` inside it, exactly as in a class method. Marking
    /// it here is what carries that to [`Function::super_allowed`], which is a *lexical*
    /// property of the function rather than something the run-time stack can answer.
    fn emit_method_function(&mut self, value: &Expr) -> PResult<()> {
        let saved = self.state().method_pending;
        self.state().method_pending = true;
        let result = self.expr(value);
        self.state().method_pending = saved;
        result
    }

    /// The name a literal property key contributes.
    ///
    /// String keys are used as written. A numeric key is converted the way
    /// `ToString` would convert it, because the atom is made from that spelling:
    /// `{ 1e2: x }` and `{ 0x10: x }` both become `define_field 100` / `16`.
    fn property_key_text(&self, key: &PropKey, span: Span) -> PResult<Wtf8> {
        match key {
            PropKey::Str(text) => Ok((text).try_clone()?),
            PropKey::Num(value) => numeric_key_text(*value, span).map(Wtf8::new),
        }
    }

    /// Compile an optional chain.
    ///
    /// `?.` short-circuits the *whole remaining spine*, not just its own link:
    /// `a?.b.c` yields `undefined` when `a` is null, it does not read `.c` of
    /// `undefined`. So the chain is compiled with one end label and every guard
    /// jumps to it. The parser hands us the extent of that spine as an
    /// [`ExprKind::OptionalChain`] wrapper around the outermost link, which is
    /// exactly the scope the label has to cover.
    fn optional_chain(&mut self, inner: &Expr) -> PResult<()> {
        let end = self.new_label()?;
        self.chain_link(inner, end)?;
        self.place_label(end);
        Ok(())
    }

    /// A member access or call reached from outside any optional chain.
    ///
    /// Such a link cannot contain a `?.` — if it did, the parser would have wrapped
    /// it in [`ExprKind::OptionalChain`] — so there is no guard and no label; one is
    /// still created because [`Self::chain_link`] takes it, and placing it at the
    /// end is a no-op that keeps a single code path.
    fn chain_link_top(&mut self, expr: &Expr) -> PResult<()> {
        let end = self.new_label()?;
        self.chain_link(expr, end)?;
        self.place_label(end);
        Ok(())
    }

    /// One link of a chain, where `end` is the label a `?.` guard jumps to.
    fn chain_link(&mut self, expr: &Expr, end: Label) -> PResult<()> {
        // A call in the middle of a chain never reaches [`Compiler::expr`]: `expr` hands
        // the outermost `Member` to `chain_link_top`, which walks the links itself. A
        // direct `eval` there is still a direct call — `eval("x").length` sees the
        // caller's `x` — so its site has to be recorded here as well. Missing this
        // silently downgraded it to an *indirect* one: the eval got the global
        // environment, no bindings were in scope, and `eval("x").length` on a local
        // raised `ReferenceError: 'x' is not defined` while `(eval("x")).length` worked.
        self.note_direct_eval(expr)?;
        match &expr.kind {
            ExprKind::Member {
                object,
                property,
                optional,
            } => {
                // `super.x` is not a lookup on a value: it starts at the home object's
                // prototype and keeps `this` as the receiver, so it cannot go through
                // `chain_link` and the ordinary field read.
                if matches!(object.unparen().kind, ExprKind::SuperProp) {
                    self.super_base()?;
                    match property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::PushAtomValue,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => self.expr(index)?,
                        MemberProp::Private(_) => {
                            return Err(fail(
                                "private fields are not supported by the compiler yet",
                                expr.span,
                            ));
                        }
                    }
                    self.emit(Opcode::GetSuperValue, &[])?;
                    return Ok(());
                }
                self.chain_link(object, end)?;
                if *optional {
                    self.optional_guard(end)?;
                }
                match property {
                    // `.length` has its own opcode. The reference emits it for every
                    // object, not just arrays, so a name-based rule is right and
                    // cheaper than the generic field read.
                    MemberProp::Ident(name) if name.name == "length" => {
                        self.emit(Opcode::GetLength, &[])?;
                    }
                    MemberProp::Ident(name) => {
                        self.emit(
                            Opcode::GetField,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?;
                    }
                    MemberProp::Computed(index) => {
                        self.expr(index)?;
                        self.emit(Opcode::GetArrayEl, &[])?;
                    }
                    MemberProp::Private(name) => {
                        // The binding comes from the class scope, so a read from outside the
                        // class cannot name it at all. `?.` checks the object, not the field:
                        // `o?.#x` guards on `o` being nullish.
                        let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                        let (kind, _) = self.private_use(&binding, expr.span)?;
                        self.private_load(&binding, kind, expr.span)?;
                    }
                }
                Ok(())
            }
            ExprKind::Call {
                callee,
                arguments,
                optional,
            } => {
                // `o.m(args)` has to pass `o` as `this`, which a plain `call`
                // cannot: it reads the function and then calls it with no
                // receiver at all. The reference's answer is to keep the object
                // under the function value — `get_field2` reads a field and leaves
                // its base in place — and to use `call_method`, which takes the
                // receiver from the stack. Missing this does not just cost an
                // instruction, it loses the `this` binding.
                if let ExprKind::Member {
                    object,
                    property,
                    optional: member_optional,
                } = &callee.unparen().kind
                {
                    // `super.m()` reads the method off the home object's prototype but
                    // calls it with `this`, so the receiver goes under the read instead of
                    // being replaced by it.
                    if matches!(object.unparen().kind, ExprKind::SuperProp) {
                        self.super_base()?;
                        match property {
                            MemberProp::Ident(name) => self.emit(
                                Opcode::PushAtomValue,
                                &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                            )?,
                            MemberProp::Computed(index) => self.expr(index)?,
                            MemberProp::Private(_) => {
                                return Err(fail(
                                    "private fields are not supported by the compiler yet",
                                    expr.span,
                                ));
                            }
                        }
                        // The two-output form would drop the receiver; this one replaces
                        // the prototype and the key, leaving `this` underneath.
                        self.emit(Opcode::GetArrayEl, &[])?;
                        if Self::has_spread(arguments) {
                            self.argument_array(arguments)?;
                            self.emit(Opcode::Perm3, &[])?;
                            self.emit(Opcode::Apply, &[Op::Int(0)])?;
                            return Ok(());
                        }
                        for argument in arguments {
                            self.expr(argument)?;
                        }
                        self.emit(Opcode::CallMethod, &[Op::Int(arguments.len() as i32)])?;
                        return Ok(());
                    }
                    self.chain_link(object, end)?;
                    if *member_optional {
                        self.optional_guard(end)?;
                    }
                    match property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::GetField2,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => {
                            self.expr(index)?;
                            // The key is not needed after the read, so this is the
                            // two-output form: object, value.
                            self.emit(Opcode::GetArrayEl2, &[])?;
                        }
                        MemberProp::Private(name) => {
                            // The receiver is already under the callee, which is exactly the
                            // shape `call_method` and `apply` want — so nothing is dropped.
                            let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                            let (kind, _) = self.private_use(&binding, expr.span)?;
                            self.private_callee(&binding, kind)?;
                        }
                    }
                    if *optional {
                        // The receiver was already loaded under the callee; a missing
                        // method short-circuits the whole chain, so both slots leave the
                        // stack and one `undefined` takes their place. This has to happen
                        // before the arguments, which a short-circuited call must not
                        // evaluate.
                        self.optional_call_guard(end)?;
                    }
                    if Self::has_spread(arguments) {
                        // Stack is `obj func`; the array goes on top, then `perm3`
                        // reorders to the `func this array` that `apply` wants.
                        self.argument_array(arguments)?;
                        self.emit(Opcode::Perm3, &[])?;
                        self.emit(Opcode::Apply, &[Op::Int(0)])?;
                        return Ok(());
                    }
                    for argument in arguments {
                        self.expr(argument)?;
                    }
                    self.emit(Opcode::CallMethod, &[Op::Int(arguments.len() as i32)])?;
                    return Ok(());
                }
                // `(a?.b)()` keeps `a` as the receiver: the reference reads the method
                // with `get_field2` so the base stays under it, and on the short-circuit
                // path pushes an extra `undefined` as a placeholder receiver — the call
                // then throws, which is what calling a missing optional chain should do.
                if let ExprKind::OptionalChain(inner) = &callee.unparen().kind
                    && let ExprKind::Member {
                        object,
                        property,
                        optional: member_optional,
                    } = &inner.unparen().kind
                {
                    let call = self.new_label()?;
                    // A guard target of its own: the outer `end` skips the whole
                    // expression, and a short-circuited receiver still has to reach the
                    // call so that calling it throws.
                    let short = self.new_label()?;
                    self.chain_link(object, end)?;
                    if *member_optional {
                        self.optional_guard(short)?;
                    }
                    match property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::GetField2,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => {
                            self.expr(index)?;
                            self.emit(Opcode::GetArrayEl2, &[])?;
                        }
                        MemberProp::Private(name) => {
                            let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                            let (kind, _) = self.private_use(&binding, expr.span)?;
                            self.private_callee(&binding, kind)?;
                        }
                    }
                    self.emit_jump(Opcode::Goto, call, &[])?;
                    self.place_label(short);
                    self.emit(Opcode::Undefined, &[])?;
                    self.place_label(call);
                    if *optional {
                        // Without this, `(a?.b)?.()` calls the `undefined` placeholder
                        // instead of short-circuiting, while the non-optional `(a?.b)()`
                        // deliberately keeps the throw.
                        self.optional_call_guard(end)?;
                    }
                    if Self::has_spread(arguments) {
                        self.argument_array(arguments)?;
                        self.emit(Opcode::Perm3, &[])?;
                        self.emit(Opcode::Apply, &[Op::Int(0)])?;
                        return Ok(());
                    }
                    for argument in arguments {
                        self.expr(argument)?;
                    }
                    self.emit(Opcode::CallMethod, &[Op::Int(arguments.len() as i32)])?;
                    return Ok(());
                }
                // `with (o) { f() }` calls `o.f` **with `o` as `this`**: §13.3.6.1 asks the
                // caller's reference for `WithBaseObject`, and an object environment record
                // answers its binding object. Reading the callee and then `call`ing it lost
                // the receiver, so `with (obj) { method() }` ran the method with `undefined`
                // (`expressions/call/with-base-obj`).
                if let ExprKind::Ident(name) = &callee.unparen().kind
                    && !Self::has_spread(arguments)
                    && !self.visible_with_names(&name.name)?.is_empty()
                {
                    let plain_name = crate::alloc::try_string(&name.name)?;
                    let callee_name = crate::alloc::try_string(&name.name)?;
                    self.with_reference(
                        &plain_name,
                        &mut |compiler, with_local| {
                            // `obj obj -> obj value`: the first copy is the callee's
                            // receiver and the second is `with_get_var`'s base, which it
                            // consumes. One copy is not enough — `call_method` reads the
                            // receiver from under the function, and without it the method
                            // ran with `undefined` (sloppy mode then substituted the global
                            // object, which is why the bug showed up as `this` being
                            // `globalThis`).
                            compiler.emit_var(VarAction::Get, with_local)?;
                            compiler.emit_var(VarAction::Get, with_local)?;
                            compiler.emit(
                                Opcode::WithGetVar,
                                &[Op::Atom(crate::alloc::try_atom_from_text(&callee_name)?)],
                            )?;
                            for argument in arguments {
                                compiler.expr(argument)?;
                            }
                            compiler
                                .emit(Opcode::CallMethod, &[Op::Int(arguments.len() as i32)])?;
                            Ok(())
                        },
                        &mut |compiler| {
                            // The guard above already answered "not a with object", so the
                            // read must not be re-guarded — the property could have appeared
                            // in between, and the reference was resolved before that.
                            let saved =
                                std::mem::replace(&mut compiler.state().emitting_with_guard, true);
                            compiler.emit_var(VarAction::Get, &callee_name)?;
                            compiler.state().emitting_with_guard = saved;
                            for argument in arguments {
                                compiler.expr(argument)?;
                            }
                            compiler.emit(Opcode::Call, &[Op::Int(arguments.len() as i32)])?;
                            Ok(())
                        },
                    )?;
                    return Ok(());
                }
                self.chain_link(callee, end)?;
                if *optional {
                    self.optional_guard(end)?;
                }
                if Self::has_spread(arguments) {
                    // `func array -> func undefined array`, which is the plain-call
                    // form of `apply`: the receiver is `undefined`.
                    self.argument_array(arguments)?;
                    self.emit(Opcode::Undefined, &[])?;
                    self.emit(Opcode::Swap, &[])?;
                    self.emit(Opcode::Apply, &[Op::Int(0)])?;
                    return Ok(());
                }
                for argument in arguments {
                    self.expr(argument)?;
                }
                if Self::is_direct_eval(expr) {
                    self.state().cur_pos = expr.op_pos.or(Some(expr.span.start));
                }
                self.emit(Opcode::Call, &[Op::Int(arguments.len() as i32)])?;
                Ok(())
            }
            _ => self.expr(expr),
        }
    }

    /// Compile `expr` as a tail call when it is one, reporting whether it was.
    ///
    /// `tail_call` reuses the current frame instead of pushing a new one, so a
    /// tail-recursive function runs in constant stack space. It also has to be the
    /// *last* thing the function does, which is why only a `return` reaches here.
    fn expr_if_tail_call(&mut self, expr: &Expr) -> PResult<bool> {
        let ExprKind::Call {
            callee,
            arguments,
            optional: false,
        } = &expr.unparen().kind
        else {
            return Ok(false);
        };
        // A spread call has no tail form: `tail_call` takes its arguments one at a time off
        // the stack, while `f(...xs)` builds an array and goes through `apply`. Compiling it
        // as an ordinary call costs the one frame the optimisation was saving and keeps the
        // semantics — the alternative was reaching the spread expression below and failing
        // with "this expression form is not supported", which is how `return super.m(...a)`
        // stopped compiling. Checked before anything is emitted, because the decision cannot
        // be taken back once `super_base` or a `get_field2` is on the stack.
        if Self::has_spread(arguments) {
            return Ok(false);
        }
        let end = self.new_label()?;
        if let ExprKind::Member {
            object,
            property,
            optional: false,
        } = &callee.unparen().kind
        {
            // `super.m()` in tail position is still an ordinary method call with `this`
            // as the receiver; only the read of the method differs.
            if matches!(object.unparen().kind, ExprKind::SuperProp) {
                self.super_base()?;
                match property {
                    MemberProp::Ident(name) => self.emit(
                        Opcode::PushAtomValue,
                        &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                    )?,
                    MemberProp::Computed(index) => self.expr(index)?,
                    MemberProp::Private(_) => return Ok(false),
                }
                self.emit(Opcode::GetArrayEl, &[])?;
                for argument in arguments {
                    self.expr(argument)?;
                }
                self.emit(Opcode::TailCallMethod, &[Op::Int(arguments.len() as i32)])?;
                self.place_label(end);
                return Ok(true);
            }
            self.chain_link(object, end)?;
            match property {
                MemberProp::Ident(name) => self.emit(
                    Opcode::GetField2,
                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                )?,
                MemberProp::Computed(index) => {
                    self.expr(index)?;
                    self.emit(Opcode::GetArrayEl2, &[])?;
                }
                MemberProp::Private(_) => return Ok(false),
            }
            for argument in arguments {
                self.expr(argument)?;
            }
            self.emit(Opcode::TailCallMethod, &[Op::Int(arguments.len() as i32)])?;
            self.place_label(end);
            return Ok(true);
        }
        self.chain_link(callee, end)?;
        // A bare `g()` in a `with` block where the object has `g` is a method call with the
        // object as `this`, so it cannot take the tail form — `TailCall` passes `undefined`
        // as the receiver. `return g()` inside `with (o) { function h(){…} }` ran `g` with
        // the global object (`staging/sm/Function/10.2.1.1.6.js`). Bailing out here hands
        // the call back to the ordinary path, which builds the `with_reference` receiver.
        if let ExprKind::Ident(name) = &callee.unparen().kind
            && !self.visible_with_names(&name.name)?.is_empty()
        {
            return Ok(false);
        }
        for argument in arguments {
            self.expr(argument)?;
        }
        self.emit(Opcode::TailCall, &[Op::Int(arguments.len() as i32)])?;
        self.place_label(end);
        Ok(true)
    }

    /// The `?.` guard: keep the value if it is neither null nor undefined,
    /// otherwise replace it with `undefined` and leave the whole chain.
    fn optional_guard(&mut self, end: Label) -> PResult<()> {
        let cont = self.new_label()?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefinedOrNull, &[])?;
        self.emit_jump(Opcode::IfFalse, cont, &[])?;
        self.emit(Opcode::Drop, &[])?;
        self.emit(Opcode::Undefined, &[])?;
        self.emit_jump(Opcode::Goto, end, &[])?;
        self.place_label(cont);
        Ok(())
    }

    /// Optional call guard for a method call, whose stack already holds `receiver callee`.
    ///
    /// The receiver has to disappear on the short-circuit path too: otherwise the chain
    /// result would sit on top of a stale base and every later instruction would see the
    /// wrong stack shape.
    fn optional_call_guard(&mut self, end: Label) -> PResult<()> {
        let cont = self.new_label()?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::IsUndefinedOrNull, &[])?;
        self.emit_jump(Opcode::IfFalse, cont, &[])?;
        self.emit(Opcode::Drop, &[])?;
        self.emit(Opcode::Drop, &[])?;
        self.emit(Opcode::Undefined, &[])?;
        self.emit_jump(Opcode::Goto, end, &[])?;
        self.place_label(cont);
        Ok(())
    }

    fn push_number(&mut self, value: f64) -> PResult<()> {
        // `push_N` / `push_i8` / `push_i32` cover small integers; everything else
        // goes into the constant pool.
        if value == value.trunc() && value.abs() <= i32::MAX as f64 {
            let int = value as i32;
            if (-1..=7).contains(&int) {
                self.emit(Opcode::PushI32, &[Op::Int(int)])?;
                return Ok(());
            }
            if (-128..=127).contains(&int) {
                self.emit(Opcode::PushI8, &[Op::Int(int)])?;
                return Ok(());
            }
            if (-32768..=32767).contains(&int) {
                self.emit(Opcode::PushI16, &[Op::Int(int)])?;
                return Ok(());
            }
            self.emit(Opcode::PushI32, &[Op::Int(int)])?;
            return Ok(());
        }
        let index = self.push_constant(Constant::Number(value))?;
        self.emit(Opcode::PushConst, &[Op::Const(index)])?;
        Ok(())
    }

    /// Push a `BigInt` literal.
    ///
    /// A value that fits an `i32` uses the immediate form, which is what the reference
    /// emits too; anything larger goes into the constant pool, because the operand of
    /// `push_bigint` is only four bytes wide.
    fn push_bigint(&mut self, digits: &str, radix: u32) -> PResult<()> {
        if radix == 10
            && let Ok(value) = digits.parse::<i64>()
            && (i32::MIN as i64..=i32::MAX as i64).contains(&value)
        {
            self.emit(Opcode::PushBigintI32, &[Op::Int(value as i32)])?;
            return Ok(());
        }
        let index = self.push_constant(Constant::BigInt {
            digits: crate::alloc::try_string(digits)?,
            radix,
        })?;
        self.emit(Opcode::PushConst, &[Op::Const(index)])?;
        Ok(())
    }

    fn push_string(&mut self, text: &Wtf8) -> PResult<()> {
        if text.is_empty() {
            self.emit(Opcode::PushEmptyString, &[])?;
            return Ok(());
        }
        self.emit(
            Opcode::PushAtomValue,
            &[Op::Atom(crate::alloc::try_atom_from_wtf8(text)?)],
        )?;
        Ok(())
    }

    /// Name an anonymous function from the binding it is assigned to.
    ///
    /// `var f = function(){}` produces a function whose `name` is `f`, which the
    /// runtime cannot know without being told: the function object is created
    /// before the store. `set_name` carries the name across.
    fn set_name_if_anonymous(&mut self, value: &Expr, name: &Wtf8) -> PResult<()> {
        if !value.is_anonymous_function_definition() {
            return Ok(());
        }
        // A class cannot use `set_name`, because its static field initialisers have already
        // run by the time the store happens and they can see `this.name`:
        // `var E = class { static f = this.name }` has to answer `"E"`. The reference patches
        // the `define_class` instruction's name operand instead, which is why
        // `set_class_name` is a compile-time marker with no runtime effect
        // (`class-name-static-initializer-anonymous`).
        if matches!(value.unparen().kind, ExprKind::Class(_)) {
            if let Some(index) = self.last_define_class() {
                let atom = crate::alloc::try_atom_from_wtf8(name)?;
                if let Some(Insn::Fixed { operands, .. }) = self.state().insns.get_mut(index) {
                    // `define_class <atom> <flags>`: the name is operand 0.
                    operands[0] = Op::Atom(atom);
                }
            }
            return Ok(());
        }
        self.emit(
            Opcode::SetName,
            &[Op::Atom(crate::alloc::try_atom_from_wtf8(name)?)],
        )?;
        Ok(())
    }

    /// The index of the most recent `define_class` in this function's instruction stream.
    ///
    /// A backwards scan, because everything the class body emitted for the *enclosing*
    /// function is still there after it — the static initialiser's call, the class
    /// binding's store, `leave_scope` — and only the `define_class` carries the name.
    fn last_define_class(&self) -> Option<usize> {
        self.cur().insns.iter().rposition(|insn| {
            matches!(
                insn,
                Insn::Fixed {
                    op: Opcode::DefineClass,
                    ..
                }
            )
        })
    }

    /// The same, for a computed key: the name comes from the value on the stack
    /// rather than from an atom, so a different instruction carries it.
    fn set_name_if_anonymous_computed(&mut self, value: &Expr) -> PResult<()> {
        if value.is_anonymous_function_definition() {
            self.emit(Opcode::SetNameComputed, &[])?;
        }
        Ok(())
    }

    /// Compile a function body that exists only in the compiler's head — a class's
    /// implicit constructor or its field initialiser.
    ///
    /// Everything structural is the same as a written function: a fresh `FnState`, its
    /// own body block, and resolution while the frame is still on the stack. Only the
    /// statements differ.
    fn compile_synthetic_function(
        &mut self,
        name: &str,
        strict: bool,
        span: Span,
        body: impl FnOnce(&mut Self) -> PResult<()>,
    ) -> PResult<CompiledFunction> {
        self.compile_synthetic_function_reporting(name, strict, span, None, body)
    }

    /// [`Compiler::compile_synthetic_function`] with a reported text that is not `span`.
    ///
    /// The two are different questions and conflating them cost a disassembly difference:
    /// `span` is where the function *is* (its line/column, what a stack trace and the dump
    /// header show), while `reported` is the source slice
    /// `Function.prototype.toString` answers with. A class's implicit constructor is at the
    /// end of the class body but *reports* the whole class definition.
    fn compile_synthetic_function_reporting(
        &mut self,
        name: &str,
        strict: bool,
        span: Span,
        reported: Option<Span>,
        body: impl FnOnce(&mut Self) -> PResult<()>,
    ) -> PResult<CompiledFunction> {
        let mut state = FnState::new(crate::alloc::try_string(name)?, FunctionKind::Normal);
        let reported = reported.unwrap_or(span);
        state.span = Some((reported.start.offset as usize, reported.end.offset as usize));
        state.strict = strict;
        state.created_in_block = self.cur().current_block;
        state.with_names = (self.cur().with_names).try_clone()?;
        state.line = span.start.line;
        state.column = span.start.column;
        let depth = self.stack.len();
        crate::alloc::try_push(&mut self.stack, state)?;
        let body_key = span.start.offset as u64;
        self.push_block(body_key, NO_PARENT)?;
        self.state().body_block = body_key;
        let result = (|| {
            self.emit_scope_enter(body_key)?;
            body(self)?;
            if self.end_is_reachable()? {
                self.emit(Opcode::ReturnUndef, &[])?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.stack.truncate(depth);
            return result.map(|()| unreachable!());
        }
        self.finish_current()
    }

    /// The implicit return of a class constructor.
    ///
    /// A constructor that falls off the end initialises its instance fields first, and a
    /// derived one returns `this` — which is what makes `new D()` the object `super()`
    /// built rather than `undefined`.
    fn emit_class_constructor_tail(&mut self) -> PResult<()> {
        match self.cur().ctor_kind {
            CtorKind::None => self.emit(Opcode::ReturnUndef, &[])?,
            // Nothing to install: a base constructor did it in its prologue and a derived
            // one at each `super()` site, which is where `this` first exists.
            CtorKind::Base => self.emit(Opcode::ReturnUndef, &[])?,
            CtorKind::Derived => {
                // `get_loc_check` rather than `get_loc`: reaching the end without ever
                // running `super()` is a ReferenceError, not `undefined`.
                self.emit_var(VarAction::Get, "this")?;
                self.emit(Opcode::Return, &[])?;
            }
        }
        Ok(())
    }

    /// `yield expr` / `yield* expr`.
    ///
    /// The suspension itself is one instruction: the value is on the stack, `yield` hands
    /// it to the caller and parks the frame. On resume the stack holds the value the
    /// caller passed *and* a "magic" number saying which method resumed it — `next`
    /// passes `0`, `return` passes `1`, `throw` passes `2` — so the emitted
    /// `if_false <continue>` asks whether this was an ordinary `next`:
    ///
    /// * `next(v)` → the magic is falsy, jump over the `return_async` and `drop` `v`.
    /// * `return(v)`/`throw(e)` → fall into `return_async`, which finishes the generator
    ///   and uses the value sitting under the magic number.
    ///
    /// A `throw` never reaches here: the interpreter unwinds instead (see
    /// `Interp::resume_generator`), so the `return_async` arm only ever carries `return`.
    fn yield_expression(&mut self, argument: Option<&Expr>, delegate: bool) -> PResult<()> {
        if delegate {
            return self.yield_star(argument);
        }
        // `AsyncGeneratorYield` settles the value *before* suspending, and `AsyncGenerator`
        // does the same for the `return(v)` that can resume it — which is why an async
        // generator's `yield` is `await; yield; (…); await; return_async` and a synchronous
        // generator's is just `yield`.
        let is_async = self.cur().kind == FunctionKind::AsyncGenerator;
        match argument {
            Some(value) => self.expr(value)?,
            None => self.emit(Opcode::Undefined, &[])?,
        }
        if is_async {
            self.emit(Opcode::Await, &[])?;
            self.state().has_await = true;
        }
        self.emit(Opcode::Yield, &[])?;
        let resume = self.new_label()?;
        self.emit_jump(Opcode::IfFalse, resume, &[])?;
        // `return(v)` resumed us. It is a `return` from the *body's* point of view, so it
        // runs the same cleanup chain: without it, `it.return()` inside `try { yield }`
        // finished the generator and never ran the `finally`.
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.emit_unwind_for_return(true)?;
        self.emit(Opcode::ReturnAsync, &[])?;
        self.place_label(resume);
        // Nothing is emitted here: the value the caller passed to `next` *is* the value
        // of the `yield` expression, so `var x = yield 1` stores it and `yield 1;` drops
        // it through the ordinary expression-statement discard.
        Ok(())
    }

    /// `yield* iterable`.
    ///
    /// The shape is the reference's, and it is a fall-through chain rather than a
    /// decision tree: drive the inner iterator, forward each value with `yield_star`, and
    /// on resume decide what the caller asked for — `next` keeps looping, `return` closes
    /// the inner iterator and finishes, `throw` forwards the exception into it and
    /// continues only if it has a `throw` method.
    ///
    /// The stack is `iter next catch value` throughout, `catch` being the offset
    /// `for_of_start` pushed; the `nip`s at the end uncover the value that is returned.
    fn yield_star(&mut self, argument: Option<&Expr>) -> PResult<()> {
        match argument {
            Some(value) => self.expr(value)?,
            // The parser rejects a bare `yield*`, so this is unreachable in practice.
            None => return Err(fail("yield* needs an operand", Span::default())),
        }
        // `for await of` is the same protocol as `for of` with two differences that matter
        // here: the iterator comes from `@@asyncIterator` with a `@@iterator` fallback, and
        // every `next()` result is a promise the delegate has to await.
        let is_async = self.cur().kind.is_async();
        self.emit(
            if is_async {
                Opcode::ForAwaitOfStart
            } else {
                Opcode::ForOfStart
            },
            &[],
        )?;
        self.emit(Opcode::Drop, &[])?;
        self.emit(Opcode::Undefined, &[])?;
        self.emit(Opcode::Undefined, &[])?;
        let next = self.new_label()?;
        let resume = self.new_label()?;
        let finished = self.new_label()?;
        let rethrow = self.new_label()?;
        let throw_no_method = self.new_label()?;
        let done = self.new_label()?;
        self.place_label(next);
        self.emit(Opcode::IteratorNext, &[])?;
        if is_async {
            self.emit(Opcode::Await, &[])?;
            self.state().has_await = true;
        }
        self.emit(Opcode::IteratorCheckObject, &[])?;
        self.emit(
            Opcode::GetField2,
            &[Op::Atom(crate::alloc::try_atom_from_text("done")?)],
        )?;
        self.emit_jump(Opcode::IfTrue, done, &[])?;
        // The suspension. `resume` is both the label the return path jumps back to in order
        // to yield one more value and where the caller's answer arrives, as the value
        // followed by the magic number.
        //
        // The two forms differ in what they hand the suspension: `yield_star` takes the
        // result object itself, `async_yield_star` takes `.value`, because an async
        // generator awaits and re-wraps whatever it yields.
        self.place_label(resume);
        if is_async {
            self.emit(
                Opcode::GetField,
                &[Op::Atom(crate::alloc::try_atom_from_text("value")?)],
            )?;
            self.emit(Opcode::AsyncYieldStar, &[])?;
        } else {
            self.emit(Opcode::YieldStar, &[])?;
        }
        self.emit(Opcode::Dup, &[])?;
        self.emit_jump(Opcode::IfTrue, rethrow, &[])?;
        self.emit(Opcode::Drop, &[])?;
        self.emit_jump(Opcode::Goto, next, &[])?;

        // `return(v)` / `throw(e)`: `2 === magic` tells them apart.
        self.place_label(rethrow);
        self.emit(Opcode::PushI32, &[Op::Int(2)])?;
        self.emit(Opcode::StrictEq, &[])?;
        self.emit_jump(Opcode::IfTrue, throw_no_method, &[])?;
        // A `return` closes the inner iterator; if it had none, the delegate simply
        // finishes with the requested value. In an async generator both the call and its
        // result are awaited, because the inner `return` may itself be async.
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.emit(Opcode::IteratorCall, &[Op::Int(0)])?;
        self.emit_jump(Opcode::IfTrue, finished, &[])?;
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.emit(Opcode::IteratorCheckObject, &[])?;
        self.emit(
            Opcode::GetField2,
            &[Op::Atom(crate::alloc::try_atom_from_text("done")?)],
        )?;
        self.emit_jump(Opcode::IfFalse, resume, &[])?;
        self.emit(
            Opcode::GetField,
            &[Op::Atom(crate::alloc::try_atom_from_text("value")?)],
        )?;
        self.place_label(finished);
        self.emit(Opcode::Nip, &[])?;
        self.emit(Opcode::Nip, &[])?;
        self.emit(Opcode::Nip, &[])?;
        // This is the delegate finishing on the caller's `return(v)`, so it is a `return`
        // from the body's point of view: `emit_return(s, TRUE)` in the reference, which
        // awaits the value in an async generator and then runs the same `finally`/iterator
        // unwinding a written `return` would. Skipping the unwinding made
        // `try { yield* xs } finally { … }` return early and leave the `finally` unrun.
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.emit_unwind_for_return(true)?;
        self.emit(Opcode::ReturnAsync, &[])?;

        // `throw(e)`: forward it into the inner iterator.
        self.place_label(throw_no_method);
        self.emit(Opcode::IteratorCall, &[Op::Int(1)])?;
        let no_throw = self.new_label()?;
        self.emit_jump(Opcode::IfTrue, no_throw, &[])?;
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.emit(Opcode::IteratorCheckObject, &[])?;
        self.emit(
            Opcode::GetField2,
            &[Op::Atom(crate::alloc::try_atom_from_text("done")?)],
        )?;
        self.emit_jump(Opcode::IfFalse, resume, &[])?;
        self.emit_jump(Opcode::Goto, done, &[])?;
        // No `throw` method: close the iterator, then report the spec's TypeError. The
        // `if_true` before the `await` is the reference's shape — the flag it consumes is
        // what `iterator_call` leaves behind, and a close that *did* find no `return`
        // method has nothing to await.
        self.place_label(no_throw);
        self.emit(Opcode::IteratorCall, &[Op::Int(2)])?;
        let no_close = self.new_label()?;
        self.emit_jump(Opcode::IfTrue, no_close, &[])?;
        if is_async {
            self.emit(Opcode::Await, &[])?;
        }
        self.place_label(no_close);
        self.emit(Opcode::ThrowError, &[Op::Atom(Atom::Null), Op::Int(4)])?;

        // The inner iterator finished: the delegate's value is the `yield*` expression's
        // value, so it is left on the stack for whatever consumes it.
        self.place_label(done);
        self.emit(
            Opcode::GetField,
            &[Op::Atom(crate::alloc::try_atom_from_text("value")?)],
        )?;
        self.emit(Opcode::Nip, &[])?;
        self.emit(Opcode::Nip, &[])?;
        self.emit(Opcode::Nip, &[])?;
        Ok(())
    }

    /// `await expr`: exactly one instruction.
    ///
    /// No resume-magic branch follows it. The reference's `await` leaves a single value
    /// on the stack and completion is signalled by the `return_async` at the end of the
    /// body; an `if_false`/`return_async` pair here would be an instruction sequence the
    /// reference never emits, and a `for await` loop — which reaches `await` through the
    /// same opcode — would then spill a value the loop's unpacking does not expect.
    fn await_expression(&mut self, argument: &Expr) -> PResult<()> {
        self.expr(argument)?;
        self.emit(Opcode::Await, &[])?;
        self.state().has_await = true;
        Ok(())
    }

    /// The `super` base: the receiver followed by the home object's prototype.
    ///
    /// Everything `super` does needs both. A *read* starts at the prototype but reports
    /// to the receiver (so a getter sees `this`), and a *call* reads the method off the
    /// prototype but calls it with the receiver.
    fn super_base(&mut self) -> PResult<()> {
        self.this_expression()?;
        self.home_object()?;
        self.emit(Opcode::GetSuper, &[])?;
        Ok(())
    }

    /// `[[HomeObject]]` as `super` sees it.
    ///
    /// A method, a constructor and a field initialiser each carry one — `set_home_object`
    /// put it there — so for them the special object *is* the answer. An arrow and a
    /// static block have none: they read the enclosing function's, which has to be
    /// materialised into a local, exactly as `this` is for an arrow.
    ///
    /// The name matches what the reference stores, so the disassembly agrees; it is not a
    /// name any program can write.
    fn home_object(&mut self) -> PResult<()> {
        if !self.cur().is_arrow {
            self.emit(Opcode::SpecialObject, &[Op::Int(4)])?;
            return Ok(());
        }
        if let Some(target) = self.enclosing_function() {
            self.state_at(target).needs_home_object_local = true;
            self.declare_at(target, HOME_OBJECT)?;
        }
        self.emit_var(VarAction::Get, HOME_OBJECT)?;
        Ok(())
    }

    /// `super(args)`: construct the parent class and adopt the result as `this`.
    ///
    /// The parent is the prototype of the constructor that is running, which is exactly
    /// what `extends` set up. `new.target` is passed through unchanged so that
    /// `new.target` inside the parent is the class actually being constructed.
    fn super_call(&mut self, arguments: &[Expr]) -> PResult<()> {
        self.active_func_expression()?;
        self.emit(Opcode::GetSuper, &[])?;
        self.new_target_expression()?;
        if Self::has_spread(arguments) {
            self.argument_array(arguments)?;
            self.emit(Opcode::Apply, &[Op::Int(1)])?;
        } else {
            for argument in arguments {
                self.expr(argument)?;
            }
            self.emit(Opcode::CallConstructor, &[Op::Int(arguments.len() as i32)])?;
        }
        // The value stays on the stack: `super()` is an expression, and a derived
        // constructor's `this` may only be initialised once.
        self.emit(Opcode::Dup, &[])?;
        self.emit_var(VarAction::PutInitChecked, "this")?;
        // Instance fields are installed here, not at the top of the body: a derived
        // constructor has no `this` to install them on until `super()` returns. The
        // reference emits the same call at every `super()` site.
        self.call_field_initialiser()?;
        Ok(())
    }

    /// `this` as a local, which every class constructor and field initialiser needs.
    ///
    /// The reference materialises the receiver into a local rather than reading
    /// `push_this` inline, because `super()` in a derived constructor *replaces* `this`
    /// and a field initialiser has to see the final value.
    fn begin_this_local(&mut self) -> PResult<()> {
        self.declare_hidden_local("this", VarKind::Normal)?;
        self.emit(Opcode::PushThis, &[])?;
        self.emit_var(VarAction::Put, "this")?;
        // The store is already at the top of the body, so `provide_this_local` has
        // nothing left to prepend. Without this the initialiser ended up with
        // `push_this; put_loc0 this` twice whenever the class also held a field
        // initialiser whose body read `this` through an arrow.
        self.state().has_this_prologue = true;
        Ok(())
    }

    /// Compile a constructor the class wrote.
    ///
    /// The flags have to be in place before the body is compiled, but
    /// `compile_function_with_name` creates its own state — so the caller's state is
    /// marked instead and the new one inherits it. That is the same trick the parameter
    /// prologue uses, and it keeps one code path for both.
    fn compile_class_constructor(
        &mut self,
        func: &ast::Function,
        has_heritage: bool,
    ) -> PResult<CompiledFunction> {
        let saved = self.cur().ctor_kind;
        self.state().class_ctor_pending = Some(if has_heritage {
            CtorKind::Derived
        } else {
            CtorKind::Base
        });
        let result = self.compile_function_with_name(func, false);
        self.state().ctor_kind = saved;
        self.state().class_ctor_pending = None;
        result
    }

    /// The constructor a class gets when it does not declare one.
    ///
    /// A base class's is empty; a derived class's forwards every argument to the parent
    /// and is expressed by `init_ctor`, which also keeps `new.target`. Both run the
    /// instance field initialiser afterwards when the class has fields, which is why the
    /// initialiser is captured rather than inlined.
    fn compile_implicit_constructor(
        &mut self,
        class: &Class,
        has_heritage: bool,
    ) -> PResult<CompiledFunction> {
        self.compile_synthetic_function_reporting(
            "",
            true,
            Span::new(class.body_end, class.body_end),
            // The implicit constructor *is* the class's function object, so
            // `Function.prototype.toString` must answer the whole class definition —
            // `class B { m(){} }` — and not the `[native code]` fallback. An explicit
            // constructor gets that same range from the parser (`source_span`); the
            // synthetic one has no written text of its own, so the class supplies its own.
            Some(class.span),
            |compiler| {
                if has_heritage {
                    // A derived constructor's `this` does not exist until `super()` returns,
                    // so it starts in the dead zone and `init_ctor` fills it.
                    compiler.declare("this", VarDef::lexical("this"))?;
                    compiler.emit(
                        Opcode::SetLocUninitialized,
                        &[Op::Slot(Slot::Loc(compiler.cur().vars.len() as u32 - 1))],
                    )?;
                    compiler.emit(Opcode::InitCtor, &[])?;
                    compiler.emit(
                        Opcode::PutLocCheckInit,
                        &[Op::Slot(Slot::Loc(compiler.cur().vars.len() as u32 - 1))],
                    )?;
                } else {
                    compiler.begin_this_local()?;
                    compiler.emit(Opcode::CheckCtor, &[])?;
                }
                compiler.call_field_initialiser()?;
                // A derived constructor returns `this`, the object `super()` built. Without
                // this the implicit constructor fell through to `return_undef`, and `new B()`
                // handed back the empty object `construct` had made instead of the one the
                // parent constructor initialised.
                if has_heritage {
                    compiler.emit_var(VarAction::Get, "this")?;
                    compiler.emit(Opcode::Return, &[])?;
                }
                Ok(())
            },
        )
    }

    /// Emit the call to `<class_fields_init>`, guarded by an `undefined` test.
    ///
    /// A class with no instance fields leaves the binding `undefined`, and calling it
    /// would throw; the reference emits the same guard rather than branching at compile
    /// time because a class can be extended by a subclass whose fields still have to run.
    fn call_field_initialiser(&mut self) -> PResult<()> {
        let skip = self.new_label()?;
        self.emit_var(VarAction::Get, "<class_fields_init>")?;
        self.emit(Opcode::Dup, &[])?;
        self.emit_jump(Opcode::IfFalse, skip, &[])?;
        self.emit_var(VarAction::Get, "this")?;
        self.emit(Opcode::Swap, &[])?;
        self.emit(Opcode::CallMethod, &[Op::Int(0)])?;
        self.place_label(skip);
        self.emit(Opcode::Drop, &[])?;
        Ok(())
    }

    /// The function that defines one class's fields on `this`, and runs its static blocks.
    ///
    /// `define_field` rather than `put_field`: a field is an own property created
    /// without consulting a setter on the prototype, so `class C { set x(v){} }` with an
    /// `x = 1` field must not call the setter.
    ///
    /// One function serves the whole class: it is called once per instance (or once, for
    /// the static half) and walks the members in source order. Static blocks are compiled
    /// into the same function because they *are* part of the same sequence — `static a =
    /// 1; static { }` and `static { this.a = 1 }; static a = 2` leave `a` holding
    /// different values, so the two kinds cannot be split apart.
    fn compile_field_initialiser(
        &mut self,
        items: &[StaticInitItem<'_>],
        span: Span,
        instance: bool,
        add_brand: bool,
    ) -> PResult<CompiledFunction> {
        self.compile_synthetic_function("", true, span, |compiler| {
            // A field initialiser and a static block are not functions, so neither has an
            // `arguments` of its own; see `FnState::no_arguments_binding`.
            let current = compiler.stack.len() - 1;
            compiler.stack[current].no_arguments_binding = true;
            // Neither is an ordinary function body: both run with the class's
            // `[[HomeObject]]`, which is why `super.x` is legal in a field and in an
            // `eval` inside one, and why `super()` is not (a field is not a constructor).
            //
            // `new.target` *is* allowed, and answers `undefined`: a field initialiser and a
            // static block are functions as far as the eval early-error rules are
            // concerned — §19.2.1.1's "eval inside initializer" case says the remaining
            // rules apply "outside a constructor, inside a method, **and inside a
            // function**", so only the *outside functions* rule forbids `NewTarget`, and
            // that one does not reach here. There is no enclosing constructor to name, so
            // the special object answers `undefined`
            // (`statements/class/static-init-expr-new-target`). Marking it disallowed made
            // every `eval('new.target')` inside a field a `SyntaxError`, taking the twelve
            // `class/elements/*direct-eval-err-contains-newtarget*` cases with it — they
            // assert the opposite: the eval runs and sees `undefined`.
            compiler.stack[current].super_allowed = true;
            compiler.stack[current].new_target_allowed = true;
            if instance {
                // An instance initialiser always carries a `<home_object>` local, because the
                // brand block below reads it — even when that block turns out to be dead. The
                // reference has the same artefact, and the store is visible in its dump.
                let current = compiler.stack.len() - 1;
                compiler.stack[current].needs_home_object_local = true;
            }
            compiler.begin_this_local()?;
            if instance {
                // `this` gets the brand the prototype created, before any field is defined —
                // which is what makes `#m()` usable from inside a field initialiser.
                //
                // The reference always emits `push_false; if_false L; this; home; add_brand;
                // L:` and patches the `push_false` to `push_true` from the class parse when
                // the class has private methods; either way the branch folds, but the *mark*
                // it leaves (a `goto`) is what keeps the `put_loc`/`get_loc` pair around the
                // `this` local from being fused into a `set_loc`.
                let skip = compiler.new_label()?;
                if add_brand {
                    compiler.emit(Opcode::PushTrue, &[])?;
                } else {
                    compiler.emit(Opcode::PushFalse, &[])?;
                }
                compiler.emit_jump(Opcode::IfFalse, skip, &[])?;
                compiler.emit_var(VarAction::Get, "this")?;
                compiler.emit_var(VarAction::Get, HOME_OBJECT)?;
                compiler.emit(Opcode::AddBrand, &[])?;
                compiler.place_label(skip);
            }
            for item in items {
                match item {
                    StaticInitItem::Field(key, value) => {
                        // A private field is *defined*, not assigned: `define_private_field`
                        // reads `obj symbol value`, and its point is that it fails on a
                        // receiver that is not this class's — which `put_field` would not.
                        //
                        // The three shapes are the reference's: `define_field <atom>` for a
                        // static name, `define_array_el` for a key that is only known at run
                        // time (`obj key value`), `define_private_field` for `#x`, and a
                        // computed key is read from its binding rather than recomputed.
                        compiler.emit_var(VarAction::Get, "this")?;
                        match key {
                            FieldKey::Private(binding) | FieldKey::Computed(binding) => {
                                compiler.emit_var(VarAction::Get, binding)?;
                            }
                            FieldKey::Literal(_) => {}
                        }
                        match value {
                            Some(value) => {
                                compiler.expr(value)?;
                                // A field initialiser is a `NamedEvaluation` target:
                                // `x = function(){}` names the function `"x"`, and a private
                                // field keeps its `#` (`static #f = () => 1` is named
                                // `"#f"` (elements/static-field-anonymous-function-name).
                                match key {
                                    FieldKey::Literal(literal) => {
                                        let text = compiler.property_key_text(literal, span)?;
                                        compiler.set_name_if_anonymous(value, &text)?;
                                    }
                                    FieldKey::Private(binding) => {
                                        compiler
                                            .set_name_if_anonymous(value, &Wtf8::new(binding))?;
                                    }
                                    // The key is a value on the stack, and `set_name_computed`
                                    // is exactly the instruction for that.
                                    FieldKey::Computed(_) => {
                                        compiler.set_name_if_anonymous_computed(value)?;
                                    }
                                }
                            }
                            None => compiler.emit(Opcode::Undefined, &[])?,
                        }
                        match key {
                            FieldKey::Literal(literal) => {
                                let text = compiler.property_key_text(literal, span)?;
                                compiler.emit(
                                    Opcode::DefineField,
                                    &[Op::Atom(crate::alloc::try_atom_from_wtf8(&text)?)],
                                )?;
                            }
                            FieldKey::Computed(_) => {
                                compiler.emit(Opcode::DefineArrayEl, &[])?;
                                // `define_array_el` leaves `obj key`; the key is consumed by
                                // the copy the pattern machinery wants, so both go.
                                compiler.emit(Opcode::Drop, &[])?;
                            }
                            FieldKey::Private(_) => {
                                compiler.emit(Opcode::DefinePrivateField, &[])?;
                            }
                        }
                        compiler.emit(Opcode::Drop, &[])?;
                    }
                    StaticInitItem::Block { body, body_start } => {
                        let block = compiler.compile_static_block(body, *body_start)?;
                        let index = compiler.push_constant(Constant::Function(Box::new(block)))?;
                        // `this fclosure`, so `call_method` finds the receiver below the
                        // callee: the block runs with `this` bound to the class.
                        compiler.emit(Opcode::Fclosure, &[Op::Const(index)])?;
                        compiler.emit_var(VarAction::Get, "this")?;
                        compiler.emit(Opcode::Swap, &[])?;
                        compiler.emit(Opcode::CallMethod, &[Op::Int(0)])?;
                        // Nothing the block evaluates is wanted; its effects are the point.
                        compiler.emit(Opcode::Drop, &[])?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Compile a `static { … }` body into the function the class calls for it.
    ///
    /// Shaped like an arrow, because that is the one function form with no `this`,
    /// `new.target` or `arguments` of its own: all three reach the enclosing static
    /// initialiser, and through it the class. `arguments` never gets that far — the parser
    /// rejects the reference — but `this` and `super` both depend on it.
    ///
    /// The body is hoisted like a function body's, because the reference parses it as one:
    /// `var` inside a block is a local of the block's function, not of whatever encloses
    /// the class.
    fn compile_static_block(
        &mut self,
        body: &[Stmt],
        body_start: Position,
    ) -> PResult<CompiledFunction> {
        let mut state = FnState::new(String::new(), FunctionKind::Normal);
        // Class bodies are strict, so a static block is too.
        state.strict = true;
        // The one property that makes this an arrow: nothing of its own to bind `this` to,
        // so `this` and `super` come from the initialiser that calls it.
        state.is_arrow = true;
        state.created_in_block = self.cur().current_block;
        state.with_names = (self.cur().with_names).try_clone()?;
        state.line = body_start.line;
        state.column = body_start.column;
        let depth = self.stack.len();
        crate::alloc::try_push(&mut self.stack, state)?;
        let body_key = body_start.offset as u64;
        self.push_block(body_key, NO_PARENT)?;
        self.state().body_block = body_key;
        let result = (|| {
            self.hoist(body, body_key)?;
            self.emit_scope_enter(body_key)?;
            // A static block is a statement list like any other, so `using` declarations
            // inside it need the same disposal regions as a normal block (`call-dispose-
            // methods.js` covers one).
            self.stmts(body)?;
            if self.end_is_reachable()? {
                self.emit(Opcode::ReturnUndef, &[])?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.stack.truncate(depth);
            return result.map(|()| unreachable!());
        }
        self.finish_current()
    }

    /// Compile a class, leaving the constructor on the stack when `keep`.
    ///
    /// The shape follows the reference: the class body is its own scope holding the
    /// class's *inner* name as a `const` — which is what lets a method refer to the
    /// class by name — plus a `<class_fields_init>` binding for the initialiser function.
    /// `define_class` turns `parent ctor` into `ctor proto`, then the members are defined
    /// on the top of the stack: the prototype for instance members, the constructor
    /// itself for `static` ones, which is why a static member costs an extra `swap`.
    fn class_definition(&mut self, class: &Class, keep: bool) -> PResult<()> {
        // "classes are parsed and executed in strict mode" — and *everything* a class
        // definition evaluates is part of that, not just the method bodies: the heritage
        // clause and every computed key run in strict code even when the class sits in
        // sloppy code. The parser already flips its own mode (`Parser::parse_class`), which
        // is what makes a method body strict, but the instructions *this* function emits for
        // the heritage and the computed keys were still compiled under the enclosing
        // function's sloppy mode — so `class b { [Object.preventExtensions({}).prop = 4]()
        // {} }` silently created a property where the spec requires a `TypeError`
        // (`staging/sm/class/strictExecution`). The reference sets `fd->js_mode |=
        // JS_MODE_STRICT` on the *enclosing* function for exactly this reason.
        let saved_strict = self.cur().strict;
        self.state().strict = true;
        let result = self.class_definition_inner(class, keep);
        self.state().strict = saved_strict;
        result
    }

    /// [`Compiler::class_definition`], with the enclosing function already in strict mode.
    fn class_definition_inner(&mut self, class: &Class, keep: bool) -> PResult<()> {
        let parent_block = self.cur().current_block;
        let key = class.span.start.offset as u64;
        self.push_block(key, parent_block)?;
        let name = match class.name.as_ref() {
            Some(ident) => Some(crate::alloc::try_string(&ident.name)?),
            None => None,
        };
        // The class's own name is bound inside the body, so `class E { static F(){ return E } }`
        // resolves `E` without a global lookup. An *unnamed* class expression has no such
        // binding, and `define_class` is handed the empty name.
        if let Some(name) = &name {
            self.declare(name, VarDef::constant(crate::alloc::try_string(name)?))?;
        }
        self.emit_scope_enter(key)?;

        // The heritage clause is evaluated **inside** the class's own scope.
        //
        // §15.7.14 `ClassDefinitionEvaluation` steps 2–5: the class binding is created in
        // `classEnv` first, then "Set the running execution context's LexicalEnvironment to
        // classEnv" and *only then* evaluate `ClassHeritage`. The binding is still in its
        // dead zone at that point, so reading it from the heritage is a `ReferenceError` —
        // but a function *created* there closes over it and sees the class once the binding
        // is filled. That is what
        // `statements/class/scope-name-lex-open-heritage` checks: `probeHeritage()` returns
        // the class itself, `setHeritage` throws `TypeError` because the binding is
        // immutable, and the outer `C` is untouched.
        //
        // Reverting to the enclosing block here made the heritage's nested functions
        // capture the *outer* `C` instead, and the two tests only passed while the
        // enclosing-scope search was unscoped enough to reach the class binding by accident.
        let _ = parent_block;
        match &class.super_class {
            Some(parent) => self.expr(parent)?,
            None => self.emit(Opcode::Undefined, &[])?,
        }
        let has_heritage = class.super_class.is_some();

        // `<class_fields_init>` is declared *after* the heritage, so its dead-zone mark
        // lands after the heritage's code — which is where the reference puts it, because it
        // calls `define_var(..., JS_VAR_DEF_CONST)` at that point rather than at class entry.
        // Declaring it before `emit_scope_enter` instead put both marks at the class entry,
        // and `block_vars_reversed` prints a block's bindings backwards, so the two lines
        // came out in the opposite order from the reference's.
        //
        // `const`, as in `define_var(..., JS_VAR_DEF_CONST)`: the binding is filled exactly
        // once, through `put_var_init`/`scope_put_var_init` — the *initialising* store, which
        // a const accepts — so the old comment's worry ("a const would refuse the second
        // store") did not apply: there is no second store.
        // Every `#name` the class declares gets a `const` binding in the class scope, and so
        // does every computed field key. That is how the reference does it
        // (`add_private_class_field` → `add_scope_var` with `is_lexical`/`is_const`), and it is
        // what makes a private name resolve like any other class-scope variable — including
        // through a nested function's closure — while remaining invisible outside.
        //
        // All of them are declared *before* `<class_fields_init>`, in member order, because
        // that is when the reference's parser creates them.
        let plan = ClassPlan::build(class)?;
        // The body's private names are visible from here to the end of the class, and shadow
        // any outer class's of the same spelling. Pushed *before* the constructor is compiled
        // — it is compiled first because `define_class` consumes it, but its body can name
        // `#x` like any other member's.
        let mut uses = HashMap::new();
        for (key, value) in &plan.uses {
            let key = crate::alloc::try_string(key)?;
            let value = PrivateUse {
                kind: value.kind,
                setter: value.setter.try_clone()?,
            };
            crate::alloc::try_map_insert(&mut uses, key, value)?;
        }
        crate::alloc::try_push(&mut self.private_scopes, uses)?;
        let mut class_slots: Vec<u32> = crate::alloc::try_vec_with_capacity(plan.bindings.len())?;
        for binding in &plan.bindings {
            crate::alloc::try_push(
                &mut class_slots,
                self.declare(
                    binding.as_str(),
                    VarDef::constant(crate::alloc::try_string(binding.as_str())?),
                )?,
            )?;
        }
        let fci = self.declare(
            "<class_fields_init>",
            VarDef::constant("<class_fields_init>"),
        )?;
        // Dead-zone marks in reverse slot order, which is how `enter_scope` emits a scope's
        // lexical bindings — so `<class_fields_init>` (the highest) is marked first and the
        // members' bindings follow in reverse.
        self.emit(Opcode::SetLocUninitialized, &[Op::Slot(Slot::Loc(fci))])?;
        for slot in class_slots.iter().rev() {
            self.emit(Opcode::SetLocUninitialized, &[Op::Slot(Slot::Loc(*slot))])?;
        }

        // Every private **field** gets its symbol here, before a single element is
        // evaluated — but only when the body also has a computed key, because that is the
        // only thing that can observe the order. §15.7.14 step 8 binds all of
        // `PrivateBoundIdentifiers` up front (`CreateImmutableBinding` +
        // `InitializeBinding(dn, dn)`), so a computed key may name a private field declared
        // *later* in the body, and the answer is whatever `PrivateFieldGet` says about the
        // receiver, not a dead-zone `ReferenceError`:
        // `class C { [self.#f] = 1; #f = 2 }` is a `TypeError` because `self` has no such
        // field (`private-field-is-visible-in-computed-properties`). Creating each symbol
        // at its own element instead left the earlier key reading an uninitialised
        // binding.
        //
        // The guard is what keeps the bytecode identical to the reference's for every
        // class without a computed key: there the symbol is created in member order, and
        // the disassembly diff pins that down.
        //
        // Methods and accessors keep filling their bindings in element order either way:
        // theirs hold the *closure*, which the class only creates when that element is
        // reached.
        let has_computed_key = class.elements.iter().any(|element| {
            let key = match element {
                ClassElement::Method { key, .. } | ClassElement::Field { key, .. } => key,
                ClassElement::StaticBlock { .. } => return false,
            };
            matches!(key, PropName::Computed(_))
        });
        if has_computed_key {
            for element in &class.elements {
                if let ClassElement::Field {
                    key: PropName::Private(ident),
                    ..
                } = element
                {
                    let binding = crate::alloc::try_format(format_args!("#{}", ident.name))?;
                    self.emit(
                        Opcode::PrivateSymbol,
                        &[Op::Atom(crate::alloc::try_atom_from_text(&binding)?)],
                    )?;
                    self.emit_var(VarAction::PutInit, &binding)?;
                }
            }
        }

        // The constructor is compiled before `define_class` because that instruction
        // consumes it; a class without one gets the implicit version.
        let constructor = class.elements.iter().find_map(|element| match element {
            ClassElement::Method {
                kind: MethodKind::Constructor,
                func,
                ..
            } => Some(&**func),
            _ => None,
        });
        // A constructor is compiled differently from a method: it owns `this`. The flags
        // go on the *enclosing* state because a constructor is a nested function and
        // `compile_function_with_name` starts a fresh one.
        let ctor = match constructor {
            Some(func) => self.compile_class_constructor(func, has_heritage)?,
            None => self.compile_implicit_constructor(class, has_heritage)?,
        };
        // A closure, not the bare constant: the constructor captures
        // `<class_fields_init>`, which is only filled after `define_class` has run, so it
        // has to hold the cell rather than a copy of its value.
        //
        // The pool slot is left unassigned for now, because the reference gives the
        // constructor the *last* index of the members' range: `js_parse_class` emits a
        // `push_const` whose operand is patched at the end of the class parse, after every
        // method has taken a slot. Emitting the members first and the constant second is how
        // the numbering comes out the same; the instruction itself stays where it is.
        let ctor_insn = self.cur().insns.len();
        self.emit(Opcode::Fclosure, &[Op::Const(CTOR_INDEX_PLACEHOLDER)])?;
        let flags = if has_heritage { 1 } else { 0 };
        self.emit(
            Opcode::DefineClass,
            &[
                Op::Atom(crate::alloc::try_atom_from_text(
                    name.as_deref().unwrap_or(""),
                )?),
                Op::Int(flags),
            ],
        )?;

        // Instance fields and static fields are two different functions: the first runs
        // per instance from the constructor, the second runs once, here.
        let mut instance_fields: Vec<StaticInitItem<'_>> = Vec::new();
        let mut static_items: Vec<StaticInitItem<'_>> = Vec::new();
        for (index, element) in class.elements.iter().enumerate() {
            match element {
                ClassElement::Method {
                    key: member_key,
                    is_static,
                    kind,
                    func,
                    span,
                } => {
                    if *kind == MethodKind::Constructor {
                        continue;
                    }
                    // `static(x)` is a *method* named `static`, not a static method; the
                    // parser already decided which by putting it in `kind`.
                    if *is_static {
                        self.emit(Opcode::Swap, &[])?;
                    }
                    // A computed key is evaluated *here*, before the method's closure
                    // exists, and stays under it: `define_method_computed` pops
                    // `function, key, object`, so the stack has to read
                    // `[class, prototype, key, function]`. Evaluating the key after the
                    // `fclosure` and swapping the two put the prototype *below* the
                    // closure, which defined the method on the function and lost the
                    // prototype: `class C { [k]() {} }` left `C` undefined. The order is
                    // also the spec's — a class body evaluates every element's name before
                    // that element's function.
                    if let PropName::Computed(key) = member_key {
                        self.expr(key)?;
                    }
                    // A class member is a method (or accessor) unless it is the
                    // constructor, which `class_ctor_pending` already described: it has a
                    // `[[HomeObject]]`, so `super.x` is legal inside it and inside an
                    // `eval` there.
                    let saved_method = self.state().method_pending;
                    self.state().method_pending = true;
                    let function = self.compile_function_with_name(func, true)?;
                    self.state().method_pending = saved_method;
                    let index = self.push_constant(Constant::Function(Box::new(function)))?;
                    self.emit(Opcode::Fclosure, &[Op::Const(index)])?;
                    match member_key {
                        // A private method is not a property of the prototype: it is a
                        // closure in the class scope, which is why nothing outside can reach
                        // it and why a use site has to brand-check. `set_name` gives the
                        // function its `name` (`#m`), which an accessor does not get — the
                        // reference leaves that commented out.
                        PropName::Private(ident) => {
                            let name = crate::alloc::try_format(format_args!("#{}", ident.name))?;
                            // `set_home_object` first: the brand check reads the function's
                            // home object, and for a method that is the prototype.
                            self.emit(Opcode::SetHomeObject, &[])?;
                            let binding = if *kind == MethodKind::Set {
                                crate::alloc::try_format(format_args!("{name}<set>"))?
                            } else {
                                crate::alloc::try_string(&name)?
                            };
                            if *kind == MethodKind::Method {
                                self.emit(
                                    Opcode::SetName,
                                    &[Op::Atom(crate::alloc::try_atom_from_text(&name)?)],
                                )?;
                            }
                            self.emit_var(VarAction::PutInit, &binding)?;
                        }
                        PropName::Computed(_) => {
                            self.emit(
                                Opcode::DefineMethodComputed,
                                &[Op::Int(class_method_flags(*kind))],
                            )?;
                        }
                        PropName::Literal(literal) => {
                            let text = self.property_key_text(literal, *span)?;
                            self.emit(
                                Opcode::DefineMethod,
                                &[
                                    Op::Atom(crate::alloc::try_atom_from_wtf8(&text)?),
                                    Op::Int(class_method_flags(*kind)),
                                ],
                            )?;
                        }
                    }
                    if *is_static {
                        self.emit(Opcode::Swap, &[])?;
                    }
                }
                ClassElement::Field {
                    key: field_key,
                    is_static,
                    value,
                    ..
                } => {
                    // A private field's symbol may have been created at the top of the
                    // class body — see `has_computed_key` — and here it is created in
                    // member order, which is the shape the reference emits.
                    //
                    // A computed key is evaluated once, here, and `to_propkey`'d once — a key
                    // whose `toString` has a side effect must not run again per instance.
                    let key = match field_key {
                        PropName::Private(ident) => {
                            let binding =
                                crate::alloc::try_format(format_args!("#{}", ident.name))?;
                            if !has_computed_key {
                                if *is_static {
                                    self.emit(Opcode::Swap, &[])?;
                                }
                                self.emit(
                                    Opcode::PrivateSymbol,
                                    &[Op::Atom(crate::alloc::try_atom_from_text(&binding)?)],
                                )?;
                                self.emit_var(VarAction::PutInit, &binding)?;
                                if *is_static {
                                    self.emit(Opcode::Swap, &[])?;
                                }
                            }
                            FieldKey::Private(binding)
                        }
                        PropName::Computed(expression) => {
                            let binding = plan
                                .computed
                                .get(&index)
                                .cloned()
                                .expect("every computed key got a binding");
                            if *is_static {
                                self.emit(Opcode::Swap, &[])?;
                            }
                            self.expr(expression)?;
                            self.emit(Opcode::ToPropkey, &[])?;
                            self.emit_var(VarAction::PutInit, &binding)?;
                            if *is_static {
                                self.emit(Opcode::Swap, &[])?;
                            }
                            FieldKey::Computed(binding)
                        }
                        PropName::Literal(literal) => FieldKey::Literal(literal),
                    };
                    if *is_static {
                        crate::alloc::try_push(
                            &mut static_items,
                            StaticInitItem::Field(key, value.as_deref()),
                        )?;
                    } else {
                        crate::alloc::try_push(
                            &mut instance_fields,
                            StaticInitItem::Field(key, value.as_deref()),
                        )?;
                    }
                }
                ClassElement::StaticBlock {
                    body, body_start, ..
                } => crate::alloc::try_push(
                    &mut static_items,
                    StaticInitItem::Block {
                        body,
                        body_start: *body_start,
                    },
                )?,
            }
        }

        // Now that every member has its slot, the constructor can have the next one and the
        // `fclosure` above can name it.
        let ctor_index = self.push_constant(Constant::Function(Box::new(ctor)))?;
        match self.state().insns.get_mut(ctor_insn) {
            Some(Insn::Fixed { operands, .. }) => {
                operands[0] = Op::Const(ctor_index);
            }
            // `emit` always pushes exactly one `Insn::Fixed`, so this cannot happen; failing
            // loudly beats emitting a `fclosure` of slot 4294967295.
            _ => {
                return Err(fail(
                    "the class constructor's fclosure went missing",
                    class.span,
                ));
            }
        }

        // The instance brand: a symbol created once on the prototype, which every instance
        // then carries. `add_brand(obj, home)` reads `home` for the symbol (creating it the
        // first time) and adds it to `obj` — here `obj` is `null`, so only the prototype's
        // copy is created. The prototype is on top of the stack at this point.
        if plan.instance_brand {
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::Null, &[])?;
            self.emit(Opcode::Swap, &[])?;
            self.emit(Opcode::AddBrand, &[])?;
        }

        // `<class_fields_init>` holds the instance initialiser, or `undefined` when the
        // class has no instance fields. The constructor calls it only when it is defined.
        //
        // A class with private *methods* but no fields still needs one, because adding the
        // brand to each new instance is the initialiser's job.
        if instance_fields.is_empty() && !plan.instance_brand {
            self.emit(Opcode::Undefined, &[])?;
        } else {
            let initialiser = self.compile_field_initialiser(
                &instance_fields,
                class.span,
                true,
                plan.instance_brand,
            )?;
            let index = self.push_constant(Constant::Function(Box::new(initialiser)))?;
            self.emit(Opcode::Fclosure, &[Op::Const(index)])?;
            // `set_home_object` reads `obj func`, so the prototype stays where it is.
            self.emit(Opcode::SetHomeObject, &[])?;
        }
        self.emit_var(VarAction::PutInit, "<class_fields_init>")?;
        // The prototype has done its job: every instance member is defined on it. What
        // is left under it is the constructor.
        self.emit(Opcode::Drop, &[])?;

        // The static brand, for `static #m() {}`: same opcode, but the home object is the
        // constructor itself, so the symbol lands on the class and the class carries it.
        if plan.static_brand {
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::AddBrand, &[])?;
        }

        // The class binding is initialised *before* static fields run, so a static field
        // can refer to the class by name (`static y = S.x`).
        // `set_loc` leaves the constructor on the stack, which is what the static field
        // call and the outer store both consume.
        //
        // Only when there *is* such a binding: an anonymous class expression declares no
        // class-scope name, and asking for one by the empty string resolved to nothing —
        // which made `var x = class {}` assign `undefined` and put a bogus global store in
        // the instruction stream.
        if let Some(name) = &name {
            self.emit_var(VarAction::SetInit, name)?;
        }
        if !static_items.is_empty() {
            // The static half has no brand prologue of its own: the constructor got its
            // brand above, before this runs.
            let initialiser =
                self.compile_field_initialiser(&static_items, class.span, false, false)?;
            let index = self.push_constant(Constant::Function(Box::new(initialiser)))?;
            self.emit(Opcode::Dup, &[])?;
            self.emit(Opcode::Fclosure, &[Op::Const(index)])?;
            self.emit(Opcode::SetHomeObject, &[])?;
            self.emit(Opcode::CallMethod, &[Op::Int(0)])?;
            self.emit(Opcode::Drop, &[])?;
        }
        // The body is over, and with it this class's private names.
        let _ = self.private_scopes.pop();
        self.emit_scope_leave(key)?;
        self.state().current_block = parent_block;
        if keep {
            // A class *expression* is its own value; the class-scope binding was only
            // ever an alias for it.
            return Ok(());
        }
        // A declaration stores into the binding the enclosing statement declared.
        self.emit_var(VarAction::PutInit, &name.unwrap_or_default())?;
        Ok(())
    }

    fn push_this(&mut self) -> PResult<()> {
        self.emit(Opcode::PushThis, &[])?;
        Ok(())
    }

    /// `this`, which an arrow does not have of its own.
    ///
    /// The reference gives the enclosing function a local named `this`, initialised from
    /// `push_this` at the top of its body, and the arrow then reads it as a captured
    /// variable. That is why `(() => this)()` inside `f` yields `f`'s receiver even when
    /// the arrow is called with none.
    fn this_expression(&mut self) -> PResult<()> {
        // In a direct `eval` body `this` is a *name* rather than a value of the frame:
        // §19.2.1 runs the eval'd code with the caller's environments, so `this` resolves
        // through them and is re-read every time it is mentioned. Compiling it to
        // `push_this` froze the value at the moment the body started, which is wrong on
        // both sides of a `super()` call — before it the caller's binding is in the dead
        // zone, after it the object exists and did not a moment ago. The name lookup goes
        // through `get_global` → `eval_binding_value` → the caller's live cell instead,
        // and an arrow written in the eval body captures that reference rather than the
        // value, which is what makes `let a = eval("()=>this"); super(); a()` work
        // (`staging/sm/class/derivedConstructorArrowEvalSuperCall.js`).
        if self.cur().is_eval_body {
            self.emit_var(VarAction::Get, "this")?;
            return Ok(());
        }
        // In a class constructor `this` is a local: a derived constructor only gets one
        // when `super()` returns, and reading the raw receiver would give the *outer*
        // one instead.
        if self.cur().ctor_kind != CtorKind::None {
            self.emit_var(VarAction::Get, "this")?;
            return Ok(());
        }
        if !self.cur().is_arrow {
            self.push_this()?;
            return Ok(());
        }
        // An arrow at the **top level** of a script or module has no enclosing function,
        // but it still inherits `this` — the script's or module's own. Falling through to
        // `emit_var(Get, "this")` without a target made that a *global* lookup, so
        // `var f = () => typeof this` at top level reported
        // `ReferenceError: 'this' is not defined` instead of `"object"`
        // (`Set/prototype/forEach/this-arg-explicit-cannot-override-lexical-this-arrow`
        // is the test262 case that reaches it, through a native `forEach`).
        //
        // The script state is the bottom of the stack, so it is the fallback target. Its
        // own `provide_this_local` then prepends the `push_this` the arrow reads.
        let target = self.enclosing_function().unwrap_or(0);
        // An arrow inside an eval body is the same case as the eval body itself: the name
        // lookup is what stays live, and a local here would capture the value instead.
        if self.state_at(target).is_eval_body {
            self.emit_var(VarAction::Get, "this")?;
            return Ok(());
        }
        self.state_at(target).needs_this_local = true;
        self.declare_at(target, "this")?;
        self.emit_var(VarAction::Get, "this")?;
        Ok(())
    }

    /// `new.target`, which an arrow likewise does not own.
    fn new_target_expression(&mut self) -> PResult<()> {
        if !self.cur().is_arrow {
            self.emit(Opcode::SpecialObject, &[Op::Int(3)])?;
            return Ok(());
        }
        if let Some(target) = self.enclosing_function() {
            self.state_at(target).needs_new_target_local = true;
            self.declare_at(target, NEW_TARGET)?;
        }
        self.emit_var(VarAction::Get, NEW_TARGET)?;
        Ok(())
    }

    /// `this.active_func`: the function `super()` resolves against.
    ///
    /// In a constructor or a method that is the function being run, so the special object
    /// answers directly. In an arrow it is whatever the enclosing function saw, read out of
    /// a closure variable — see [`FnState::needs_active_func_local`].
    fn active_func_expression(&mut self) -> PResult<()> {
        if !self.cur().is_arrow {
            self.emit(Opcode::SpecialObject, &[Op::Int(2)])?;
            return Ok(());
        }
        if let Some(target) = self.enclosing_function() {
            self.state_at(target).needs_active_func_local = true;
            self.declare_at(target, ACTIVE_FUNC)?;
        }
        self.emit_var(VarAction::Get, ACTIVE_FUNC)?;
        Ok(())
    }

    /// Give the function a local `<active_func>`, for an arrow inside it to capture.
    fn provide_active_func_local(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if !self.stack[current].needs_active_func_local {
            return Ok(());
        }
        if !self.stack[current]
            .vars
            .iter()
            .any(|var| var.name == ACTIVE_FUNC)
        {
            self.declare_hidden_local(ACTIVE_FUNC, VarKind::Normal)?;
        }
        self.prepend_initialiser(
            ACTIVE_FUNC,
            Insn::Fixed {
                op: Opcode::SpecialObject,
                operands: crate::alloc::tvec![Op::Int(2)],
            },
        )?;
        Ok(())
    }

    /// Give the function a local `new.target`, for an arrow inside it to capture.
    fn provide_new_target_local(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if !self.stack[current].needs_new_target_local {
            return Ok(());
        }
        if !self.stack[current]
            .vars
            .iter()
            .any(|var| var.name == NEW_TARGET)
        {
            self.declare_hidden_local(NEW_TARGET, VarKind::Normal)?;
        }
        self.prepend_initialiser(
            NEW_TARGET,
            Insn::Fixed {
                op: Opcode::SpecialObject,
                operands: crate::alloc::tvec![Op::Int(3)],
            },
        )?;
        Ok(())
    }

    /// `arguments` reached from an arrow, which likewise belongs to the enclosing
    /// function.
    fn ensure_enclosing_arguments(&mut self) -> PResult<()> {
        // An arrow created in a parameter list needs the *parameter* scope's
        // `arguments`, not the body's: the two are separate bindings and the arrow was
        // born before the body existed.
        let from_params = self.cur().created_in_params;
        if let Some(target) = self.enclosing_function() {
            // A **script** (or module) binds no `arguments`: `var f = () => arguments`
            // at the top level reads a *global* name, which is a `ReferenceError` unless
            // something defined one. Declaring a local here made that read answer the
            // frame's `undefined` instead of throwing, and — worse — a `typeof arguments`
            // anywhere in the file left a `var arguments` on the global object
            // (`eval-code/direct/arrow-fn-body-cntns-arguments-…` asserts
            // `globalThis.arguments` is unchanged).
            if self.stack[target].is_script || self.stack[target].is_module {
                return Ok(());
            }
            self.state_at(target).needs_arguments_local = true;
            if from_params {
                self.state_at(target).needs_param_arguments = true;
                // Declare it now, not at the enclosing function's `finish_current`: the
                // arrow resolves its own `arguments` before that runs, and a binding that
                // does not exist yet resolves as a global.
                declare_param_var_at(&mut self.stack[target], "arguments")?;
            }
            self.declare_at(target, "arguments")?;
        }
        Ok(())
    }

    /// The innermost enclosing frame that is a real function — an arrow inherits from it
    /// rather than starting a scope of its own.
    /// The innermost enclosing frame that can own a lexical binding an arrow reads —
    /// a real function, or a **script** top level.
    ///
    /// A script is in the list because an `eval` body is compiled as one and an arrow
    /// written in eval'd code still has to find the caller's `new.target`, `this.active_func`
    /// and `[[HomeObject]]`. Excluding it made `eval("() => new.target")` compile the read as
    /// a *global* lookup of `new.target`, which no frame provides — so it raised
    /// `ReferenceError` instead of answering the caller's value
    /// (`arrow-body-direct-eval-err-contains-newtarget`).
    fn enclosing_function(&self) -> Option<usize> {
        (0..self.stack.len())
            .rev()
            .find(|index| !self.stack[*index].is_arrow)
    }

    fn state_at(&mut self, index: usize) -> &mut FnState {
        &mut self.stack[index]
    }

    /// Declare a `var` binding directly in a specific frame.
    fn declare_at(&mut self, index: usize, name: &str) -> PResult<()> {
        let state = &mut self.stack[index];
        if state.vars.iter().any(|var| var.name == name) {
            return Ok(());
        }
        crate::alloc::try_push(&mut state.var_block, FUNCTION_SCOPE)?;
        crate::alloc::try_push(&mut state.vars, VarDef::var(name))?;
        Ok(())
    }

    /// Prepend `<value-producing insn>; put <name>` to the body, which is how a binding
    /// the reference calls a `special_object` gets initialised on entry.
    fn prepend_initialiser(&mut self, name: &str, producer: Insn) -> PResult<()> {
        let current = self.stack.len() - 1;
        let init = [
            producer,
            Insn::Var {
                action: VarAction::Put,
                name: crate::alloc::try_string(name)?,
                block: 0,
                // A prologue initialiser runs before the body proper, but it is body
                // code: `this` and `arguments` are provided for it, not by it.
                in_params: false,
            },
        ];
        let inserted = init.len();
        for (index, instruction) in init.into_iter().enumerate() {
            crate::alloc::try_insert(&mut self.stack[current].insns, index, instruction)?;
        }
        // `insn_pos` is index-aligned with `insns`, so the prologue needs one entry per
        // instruction inserted or every position after it shifts. That is not cosmetic: the
        // position table is what identifies a **direct eval call site** at run time
        // (`run_eval_script` matches the current position against `eval_sites`), so a
        // shifted entry made an eval resolve as *indirect* — `eval("arguments")` then
        // answered `'arguments' is not defined` instead of the caller's object.
        self.stack[current]
            .insn_pos
            .splice(0..0, std::iter::repeat_n(None, inserted));
        for placed in self.stack[current].labels.iter_mut().flatten() {
            *placed += inserted;
        }
        self.stack[current].label_since_insn = true;
        Ok(())
    }

    fn push_constant(&mut self, constant: Constant) -> PResult<u32> {
        let state = self.state();
        let index = state.cpool.len() as u32;
        crate::alloc::try_push(&mut state.cpool, constant)?;
        Ok(index)
    }

    /// Compile `a && b`, `a || b`, `a ?? b`.
    ///
    /// A run of the *same* operator shares one end label, so `a || b || c` tests
    /// `a` once and jumps past everything when it is truthy, instead of falling
    /// into `b`'s test. The parser builds such a run left-associated —
    /// `((a || b) || c)` — so the operands are collected off the left spine.
    ///
    /// A *different* operator starts its own chain: `(a || b) && c` keeps the inner
    /// `||`'s label, because the inner chain really does end before `&&` begins.
    fn logical(&mut self, op: LogicalOp, left: &Expr, right: &Expr) -> PResult<()> {
        let mut operands = Vec::new();
        collect_same_operator(op, left, &mut operands)?;
        crate::alloc::try_push(&mut operands, right)?;

        let end = self.new_label()?;
        // Every operand but the last decides whether the chain stops here.
        let last = operands.pop().expect("the right operand is always present");
        for operand in operands {
            self.expr(operand)?;
            self.emit(Opcode::Dup, &[])?;
            match op {
                LogicalOp::And => self.emit_jump(Opcode::IfFalse, end, &[])?,
                LogicalOp::Or => self.emit_jump(Opcode::IfTrue, end, &[])?,
                // `??` cannot reuse the truthiness jumps: `0 ?? b` is `0` while
                // `0 || b` is `b`. The dedicated test keeps the value unless it is
                // null-ish, so the jump is taken on `false`.
                LogicalOp::Coalesce => {
                    self.emit(Opcode::IsUndefinedOrNull, &[])?;
                    self.emit_jump(Opcode::IfFalse, end, &[])?;
                }
            }
            self.emit(Opcode::Drop, &[])?;
        }
        self.expr(last)?;
        self.place_label(end);
        Ok(())
    }

    fn unary(&mut self, op: UnaryOp, argument: &Expr) -> PResult<()> {
        match op {
            UnaryOp::Typeof => {
                // `typeof x` must not throw on an undeclared name — and parentheses do not
                // change that, because `(x)` is still an *identifier reference* (§13.5.3
                // evaluates the operand as a Reference and only then reads it). Looking at
                // the unparenthesised form is what makes `typeof (nope)` answer
                // `"undefined"` instead of throwing
                // (`eval-code/direct/var-env-func-strict-caller` is where it showed up).
                if let ExprKind::Ident(name) = &argument.unparen().kind {
                    self.emit_var(VarAction::GetUndef, &name.name)?;
                } else {
                    self.expr(argument)?;
                }
                self.emit(Opcode::Typeof, &[])?;
            }
            UnaryOp::Delete => {
                // `delete obj.prop` really deletes, and answers whether it could.
                // Deleting a *binding* is always `false`: a local, an argument and a
                // declared global are all non-configurable, which the reference encodes
                // as a constant `push_false` rather than a runtime check. Only a
                // property access has anything to do at run time.
                // `delete super.x` is not a delete at all: the spec refuses it, and the
                // reference encodes the refusal as a `throw_error`. The receiver and the
                // key are still evaluated first, which is what keeps the evaluation order
                // of the operand intact.
                // `delete z?.b.c` answers `true` when the chain short-circuits: there is
                // nothing to delete, and a failed delete is not the same as a skipped
                // one. The reference emits the guards so they land on a `drop; push_true`
                // tail, which is what this reproduces.
                if let ExprKind::OptionalChain(inner) = &argument.unparen().kind
                    && let ExprKind::Member {
                        object,
                        property,
                        optional,
                    } = &inner.unparen().kind
                {
                    let end = self.new_label()?;
                    let done = self.new_label()?;
                    self.chain_link(object, end)?;
                    if *optional {
                        self.optional_guard(end)?;
                    }
                    match property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::PushAtomValue,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => self.expr(index)?,
                        MemberProp::Private(_) => {
                            return Err(fail(
                                "deleting a private field is not allowed",
                                argument.span,
                            ));
                        }
                    }
                    self.emit(Opcode::Delete, &[])?;
                    self.emit_jump(Opcode::Goto, done, &[])?;
                    self.place_label(end);
                    self.emit(Opcode::Drop, &[])?;
                    self.emit(Opcode::PushTrue, &[])?;
                    self.place_label(done);
                    return Ok(());
                }
                if let ExprKind::Member {
                    object, property, ..
                } = &argument.unparen().kind
                    && matches!(object.unparen().kind, ExprKind::SuperProp)
                {
                    // The refusal happens *after* the operand is evaluated: `delete
                    // super[sideEffect = 1]` still performs the assignment before it
                    // throws (`staging/sm/class/superPropDelete.js` asserts exactly
                    // that), so the key cannot be skipped just because the result is
                    // known to be an error.
                    self.super_base()?;
                    match property {
                        MemberProp::Ident(name) => self.emit(
                            Opcode::PushAtomValue,
                            &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                        )?,
                        MemberProp::Computed(index) => self.expr(index)?,
                        MemberProp::Private(_) => {
                            return Err(fail(
                                "deleting a private field is not allowed",
                                argument.span,
                            ));
                        }
                    }
                    self.emit(Opcode::ThrowError, &[Op::Atom(Atom::Null), Op::Int(3)])?;
                    return Ok(());
                }
                // Parentheses are transparent to `delete`: `(x)` is still a Reference to
                // the binding `x`, so `delete (x)` answers `false` exactly as `delete x`
                // does, and `delete (a().b)` still evaluates `a()`. Matching on the
                // unparenthesised operand is what keeps both — matching on `argument.kind`
                // sent every parenthesised form to the "not a Reference" arm, which cost
                // `delete(__variable) === false` in test262's `S12.2_A2`.
                match &argument.unparen().kind {
                    ExprKind::Member {
                        object, property, ..
                    } => {
                        self.expr(object)?;
                        match property {
                            MemberProp::Ident(name) => {
                                self.emit(
                                    Opcode::PushAtomValue,
                                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                                )?;
                            }
                            MemberProp::Computed(index) => self.expr(index)?,
                            MemberProp::Private(_) => {
                                return Err(fail(
                                    "deleting a private field is not allowed",
                                    argument.span,
                                ));
                            }
                        }
                        self.emit(Opcode::Delete, &[])?;
                    }
                    ExprKind::Ident(name) => {
                        self.delete_ident(&name.name)?;
                    }
                    // §13.5.1.2 step 2: an operand that is **not** a Reference Record
                    // answers `true` — there is nothing to delete, and "nothing needed
                    // deleting" is success. `delete !0`, `delete (1 + 2)` and
                    // `delete typeof 0` are all `true`, and the operand is still evaluated
                    // (which is why it is `Drop`ed rather than skipped:
                    // `delete f()` must call `f`).
                    //
                    // Answering `false` here is the C reference's old behaviour and was
                    // wrong in an observable way: test262's
                    // `dynamic-import/assignment-expression/logical-and-expr` builds a
                    // specifier out of `delete void typeof +-~! 0 && b`, and a `false` left
                    // half turned the whole `&&` into `false`, so the import asked for a
                    // module named "false".
                    _ => {
                        self.expr(argument)?;
                        self.emit(Opcode::Drop, &[])?;
                        self.emit(Opcode::PushTrue, &[])?;
                    }
                }
            }
            UnaryOp::Void => {
                self.expr(argument)?;
                self.emit(Opcode::Drop, &[])?;
                self.emit(Opcode::Undefined, &[])?;
            }
            UnaryOp::Minus => {
                self.expr(argument)?;
                self.emit(Opcode::Neg, &[])?;
            }
            UnaryOp::Plus => {
                self.expr(argument)?;
                self.emit(Opcode::Plus, &[])?;
            }
            UnaryOp::Not => {
                self.expr(argument)?;
                self.emit(Opcode::Lnot, &[])?;
            }
            UnaryOp::BitNot => {
                self.expr(argument)?;
                self.emit(Opcode::Not, &[])?;
            }
        }
        Ok(())
    }

    /// A store to `name` while a `with` may capture it.
    ///
    /// The reference is resolved **first**, before the right-hand side runs. That order is
    /// the whole point: in `x = (delete env.x, 0)` the resolution has already decided that
    /// `x` is `env`'s property, so `PutValue` then finds it gone and strict code throws
    /// `ReferenceError` (`set-mutable-binding-binding-deleted-with-typed-array-in-
    /// proto-chain-strict-mode`). The ordinary path evaluates the right-hand side before
    /// the guard runs, which put the guard *after* the mutation.
    ///
    /// Shapes mirror [`Compiler::assign_ident_plain`] and the member arms of
    /// [`Compiler::assign`], with `dup; with_get_var` in place of `get_field2` and
    /// `with_put_var` in place of `put_field` — the same stack effects, but each half also
    /// asks the `HasProperty` that `GetBindingValue`/`SetMutableBinding` require.
    fn with_assign(
        &mut self,
        with_local: &str,
        name: &Ident,
        op: AssignOp,
        value: &Expr,
        keep: bool,
        names_it: bool,
    ) -> PResult<()> {
        let atom = crate::alloc::try_atom_from_text(&name.name)?;
        self.state().cur_pos = Some(name.span.start);
        match op {
            AssignOp::Assign => {
                self.expr(value)?;
                if names_it {
                    self.set_name_if_anonymous(value, &Wtf8::new(&name.name))?;
                }
                if keep {
                    self.emit(Opcode::Dup, &[])?;
                }
                self.state().no_value = !keep;
                self.emit_var(VarAction::Get, with_local)?;
                self.emit(Opcode::Swap, &[])?;
                self.emit(Opcode::WithPutVar, &[Op::Atom(atom)])?;
            }
            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                self.emit_var(VarAction::Get, with_local)?;
                self.emit(Opcode::Dup, &[])?;
                self.emit(Opcode::WithGetVar, &[Op::Atom((atom).try_clone()?)])?;
                // `obj value` — the object stays underneath for the store.
                self.emit(Opcode::Dup, &[])?;
                self.emit_logical_test(op)?;
                self.emit_jump(logical_jump(op), keep_label, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.expr(value)?;
                self.emit(Opcode::Insert2, &[])?;
                self.emit(Opcode::WithPutVar, &[Op::Atom(atom)])?;
                self.emit_jump(Opcode::Goto, end, &[])?;
                self.place_label(keep_label);
                self.emit(Opcode::Nip, &[])?;
                self.place_label(end);
            }
            _ => {
                self.emit_var(VarAction::Get, with_local)?;
                self.emit(Opcode::Dup, &[])?;
                self.emit(Opcode::WithGetVar, &[Op::Atom((atom).try_clone()?)])?;
                self.expr(value)?;
                self.state().cur_pos = Some(name.span.start);
                self.emit(compound_opcode(op), &[])?;
                self.state().no_value = !keep;
                if keep {
                    self.emit(Opcode::Insert2, &[])?;
                }
                self.emit(Opcode::WithPutVar, &[Op::Atom(atom)])?;
            }
        }
        Ok(())
    }

    /// `x++` / `++x` while a `with` may capture `x`, with one resolution for both halves.
    fn with_update(
        &mut self,
        with_local: &str,
        name: &Ident,
        op: UpdateOp,
        prefix: bool,
    ) -> PResult<()> {
        let instruction = match (op, prefix) {
            (UpdateOp::Increment, true) => Opcode::Inc,
            (UpdateOp::Increment, false) => Opcode::PostInc,
            (UpdateOp::Decrement, true) => Opcode::Dec,
            (UpdateOp::Decrement, false) => Opcode::PostDec,
        };
        let atom = crate::alloc::try_atom_from_text(&name.name)?;
        self.state().cur_pos = Some(name.span.start);
        self.emit_var(VarAction::Get, with_local)?;
        self.emit(Opcode::Dup, &[])?;
        self.emit(Opcode::WithGetVar, &[Op::Atom((atom).try_clone()?)])?;
        self.emit(instruction, &[])?;
        self.emit(
            if prefix {
                Opcode::Insert2
            } else {
                Opcode::Perm3
            },
            &[],
        )?;
        self.emit(Opcode::WithPutVar, &[Op::Atom(atom)])?;
        Ok(())
    }

    /// A store to a plain identifier, with no `with` in the way.
    fn assign_ident_plain(
        &mut self,
        op: AssignOp,
        name: &Ident,
        value: &Expr,
        discard: bool,
        names_it: bool,
    ) -> PResult<()> {
        // `discard` was taken by [`Compiler::expr`] for the expression the statement asked
        // about, so it is set only when this assignment *is* that expression.
        let keep = !discard;
        // A *simple* store is blamed on the identifier, not on the `=`: a
        // strict-mode `not_def = 1` raises when the name is written, which the
        // reference reports at the name's column. A compound store is blamed on
        // the operator instead (`a += poisoned` raises inside `ToPrimitive`,
        // which the reference reports at the `+=`), so only the simple case
        // moves the position.
        let saved = self.cur().cur_pos;
        let name_pos = Some(name.span.start);
        if matches!(op, AssignOp::Assign) {
            self.state().cur_pos = name_pos;
        }
        // A *compound* store reads the binding before it combines, and that read
        // is blamed on the identifier: `not_def += 2` fails while reading
        // `not_def`, so the position is the name's, not the `+=`'s. The
        // combination that follows is blamed on the operator, which is why
        // `cur_pos` is put back to the operator position before it is emitted.
        self.state().cur_pos = name_pos;
        // A direct `eval` in the right-hand side can declare a `var` with this name in the
        // *caller's* variable environment, and from then on the name means that binding.
        // §13.15.3 resolves the lvalue once, at step 1, and stores through it at step 7 —
        // so the binding has to be pinned before the right-hand side runs.
        // `compound-assignment/S11.13.2_A6.*` and `assignment/S11.13.1_A6_*` are entirely
        // about this. One `__proto__`-shaped corner costs a reference object; every other
        // assignment is byte-for-byte what it was.
        // §13.15.3 evaluates the **left-hand side** first, so an undeclared name is known
        // to be unresolvable *before* the right-hand side runs, and `PutValue` on an
        // unresolvable reference throws in strict mode. Resolving at the store instead let
        // the right-hand side create the global — `"use strict"; undeclared = (this.
        // undeclared = 5)` must throw `ReferenceError`, and did not
        // (`identifier-resolution/assign-to-global-undefined`). Sloppy mode is unaffected
        // either way, so only strict code pays for the reference object.
        let pinned =
            self.cur().eval_can_declare || (self.cur().strict && !self.is_slot(&name.name));
        if pinned {
            self.emit_var(VarAction::MakeRef, &name.name)?;
        }
        match op {
            AssignOp::Assign => {
                self.expr(value)?;
                if names_it {
                    self.set_name_if_anonymous(value, &Wtf8::new(&name.name))?;
                }
                if pinned {
                    // `[ref, v] -> [v, ref, v] -> [v]`, the same `insert2` fold the
                    // member stores use.
                    if keep {
                        self.emit(Opcode::Insert2, &[])?;
                    }
                    self.emit(Opcode::PutRefValue, &[])?;
                    self.state().no_value = !keep;
                    self.state().cur_pos = saved;
                    return Ok(());
                }
                // A discarded store to a *slot* consumes its value, so no copy
                // is needed. A global store goes through `put_var`, which the
                // reference always pairs with a `dup` — matching it keeps the
                // bytecode identical. Getting this wrong is not only an extra
                // instruction: a stray copy gives the peephole a chance to fold
                // the store into an unrelated later read.
                let slot = self.is_slot(&name.name);
                if keep || !slot {
                    self.emit(Opcode::Dup, &[])?;
                }
                self.state().no_value = !keep && slot;
                self.emit_var(VarAction::Put, &name.name)?;
            }
            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                // The pinned read leaves `[ref, v]`, so the branch that skips the store has
                // to `nip` the reference away; the branch that *stores* has already consumed
                // it, so the two cannot share one `nip` at the join point — a shared one ate
                // the object-literal value (`{ [x ??= 1]: 2 }` compiled to `undefined`).
                self.emit_var(
                    if pinned {
                        VarAction::GetRef
                    } else {
                        VarAction::Get
                    },
                    &name.name,
                )?;
                self.state().cur_pos = saved;
                self.emit(Opcode::Dup, &[])?;
                self.emit_logical_test(op)?;
                self.emit_jump(logical_jump(op), keep_label, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.expr(value)?;
                // `x ||= function(){}` is a `NamedEvaluation` of the right-hand side, so the
                // function is named `x` — the same rule plain assignment follows
                // (`lgcl-*-namedevaluation-function`).
                if names_it {
                    self.set_name_if_anonymous(value, &Wtf8::new(&name.name))?;
                }
                if pinned {
                    self.emit(Opcode::Insert2, &[])?;
                    self.emit(Opcode::PutRefValue, &[])?;
                } else {
                    self.emit(Opcode::Dup, &[])?;
                    self.emit_var(VarAction::Put, &name.name)?;
                }
                self.emit_jump(Opcode::Goto, end, &[])?;
                self.place_label(keep_label);
                if pinned {
                    self.emit(Opcode::Nip, &[])?;
                }
                self.place_label(end);
            }
            _ => {
                self.emit_var(
                    if pinned {
                        VarAction::GetRef
                    } else {
                        VarAction::Get
                    },
                    &name.name,
                )?;
                self.expr(value)?;
                self.state().cur_pos = saved;
                self.emit(compound_opcode(op), &[])?;
                if pinned {
                    self.emit(Opcode::Insert2, &[])?;
                    self.emit(Opcode::PutRefValue, &[])?;
                } else {
                    self.emit(Opcode::Dup, &[])?;
                    self.emit_var(VarAction::Put, &name.name)?;
                }
            }
        }
        self.state().cur_pos = saved;
        Ok(())
    }

    /// Compile an assignment.
    ///
    /// Three operator families, three shapes:
    ///
    /// * **plain** `=` — evaluate, store. A member needs `insert2`/`insert3` when
    ///   the value is kept, because `put_field`/`put_array_el` consume both the
    ///   object and the value: `insert2` is `obj a -> a obj a`, so the store sees
    ///   the pair it wants and leaves a copy on top.
    /// * **compound** `+=` … — read the place, apply the operator, store. A member
    ///   reads through `get_field2`/`get_array_el3`, which leave the object (and
    ///   index) underneath the value precisely so the store can follow.
    /// * **logical** `||=`, `&&=`, `??=` — read, test, and only then evaluate the
    ///   right-hand side. The test *keeps* the current value and skips the store
    ///   entirely, which is the whole point: `a ||= b` must not evaluate `b` when
    ///   `a` is already truthy.
    fn assign(
        &mut self,
        op: AssignOp,
        target: &Pattern,
        value: &Expr,
        discard: bool,
    ) -> PResult<()> {
        // `discard` was taken by [`Compiler::expr`] for the expression the statement asked
        // about, so it is set only when this assignment *is* that expression.
        let keep = !discard;
        match &target.kind {
            PatternKind::Ident(name) => {
                // `(fn) = function(){}` does not name the function: a parenthesised target is
                // not an `IdentifierReference`, which is what §13.15.1's `IsIdentifierRef`
                // asks (`expressions/assignment/fn-name-lhs-cover`). The parser keeps the
                // parentheses as a wider span — see `expr_to_pattern`'s `Paren` arm.
                let names_it = target.span == name.span;
                // Any store to a name a `with` may capture resolves the reference first and
                // keeps that resolution for both halves — see [`Compiler::with_assign`].
                // Plain `=` needs it just as much as `+=`: `x = (delete env.x, 0)` must
                // resolve `x` before the right-hand side deletes it.
                let plain_name = crate::alloc::try_string(&name.name)?;
                if !self.visible_with_names(&plain_name)?.is_empty() {
                    return self.with_reference(
                        &plain_name,
                        &mut |compiler, with_local| {
                            compiler.with_assign(with_local, name, op, value, !discard, names_it)
                        },
                        &mut |compiler| {
                            compiler.assign_ident_plain(op, name, value, discard, names_it)
                        },
                    );
                }
                self.assign_ident_plain(op, name, value, discard, names_it)
            }
            PatternKind::Member(member) => {
                // `super.x = v` is not a store through a value: it starts at the home
                // object's prototype but writes to `this`, so it goes through
                // `put_super_value` rather than `put_field`. The receiver, prototype, key
                // and value are handed over together.
                if matches!(member.object.unparen().kind, ExprKind::SuperProp) {
                    return self.assign_super(member, op, value);
                }
                // A store is blamed on the selector punctuator (`.` or `[`), the same
                // token a load is blamed on — the reference records `put_field obj.a`
                // at the `.`, so a setter that throws reports that column and not the
                // `=` of the assignment it sits in. The inner expressions restore their
                // own positions, so the selector's sticks for the store instructions.
                let saved = self.cur().cur_pos;
                self.state().cur_pos = member.op_pos.or(Some(member.span.start));
                self.expr(&member.object)?;
                match &member.property {
                    MemberProp::Ident(property) => {
                        let atom = crate::alloc::try_atom_from_text(&property.name)?;
                        match op {
                            AssignOp::Assign => {
                                self.expr(value)?;
                                // `put_field` consumes the object and the value, so
                                // without `insert2` nothing is left over for the
                                // statement to drop.
                                self.state().no_value = !keep;
                                if keep {
                                    self.emit(Opcode::Insert2, &[])?;
                                }
                                self.emit(Opcode::PutField, &[Op::Atom((atom).try_clone()?)])?;
                            }
                            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                                // `get_field2` leaves the object under the value, so
                                // the keep path has an object to dispose of. The store
                                // path must jump *over* that cleanup: falling into it
                                // would `nip` a stack that only holds the value.
                                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                                self.emit(Opcode::GetField2, &[Op::Atom((atom).try_clone()?)])?;
                                self.emit(Opcode::Dup, &[])?;
                                self.emit_logical_test(op)?;
                                self.emit_jump(logical_jump(op), keep_label, &[])?;
                                self.emit(Opcode::Drop, &[])?;
                                self.expr(value)?;
                                self.emit(Opcode::Insert2, &[])?;
                                self.emit(Opcode::PutField, &[Op::Atom((atom).try_clone()?)])?;
                                self.emit_jump(Opcode::Goto, end, &[])?;
                                self.place_label(keep_label);
                                self.emit(Opcode::Nip, &[])?;
                                self.place_label(end);
                            }
                            _ => {
                                self.emit(Opcode::GetField2, &[Op::Atom((atom).try_clone()?)])?;
                                self.expr(value)?;
                                self.emit(compound_opcode(op), &[])?;
                                self.state().no_value = !keep;
                                if keep {
                                    self.emit(Opcode::Insert2, &[])?;
                                }
                                self.emit(Opcode::PutField, &[Op::Atom((atom).try_clone()?)])?;
                            }
                        }
                    }
                    MemberProp::Computed(index) => {
                        self.expr(index)?;
                        match op {
                            AssignOp::Assign => {
                                self.expr(value)?;
                                self.state().no_value = !keep;
                                if keep {
                                    self.emit(Opcode::Insert3, &[])?;
                                }
                                self.emit(Opcode::PutArrayEl, &[])?;
                            }
                            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                                self.emit(Opcode::GetArrayEl3, &[])?;
                                self.emit(Opcode::Dup, &[])?;
                                self.emit_logical_test(op)?;
                                self.emit_jump(logical_jump(op), keep_label, &[])?;
                                self.emit(Opcode::Drop, &[])?;
                                self.expr(value)?;
                                self.emit(Opcode::Insert3, &[])?;
                                self.emit(Opcode::PutArrayEl, &[])?;
                                self.emit_jump(Opcode::Goto, end, &[])?;
                                self.place_label(keep_label);
                                // Both the object and the index are left over.
                                self.emit(Opcode::Nip, &[])?;
                                self.emit(Opcode::Nip, &[])?;
                                self.place_label(end);
                            }
                            _ => {
                                self.emit(Opcode::GetArrayEl3, &[])?;
                                self.expr(value)?;
                                self.emit(compound_opcode(op), &[])?;
                                self.state().no_value = !keep;
                                if keep {
                                    self.emit(Opcode::Insert3, &[])?;
                                }
                                self.emit(Opcode::PutArrayEl, &[])?;
                            }
                        }
                    }
                    MemberProp::Private(name) => {
                        // `obj value` is on the stack, and every private store wants exactly
                        // that. A top-level private name cannot be assigned (the parser rejects
                        // `#x = 1`), so the only way here is `this.#x = …` inside the class.
                        //
                        // The reference emits `insert2` whether or not the value is wanted,
                        // so this does too: the copy left behind is the assignment expression's
                        // value, and a discarded one is simply never read.
                        let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                        let (kind, setter) = self.private_use(&binding, member.span)?;
                        match op {
                            AssignOp::Assign => {
                                self.expr(value)?;
                                if keep {
                                    self.emit(Opcode::Insert2, &[])?;
                                }
                                self.private_store(&binding, kind, setter.as_deref())?;
                                self.state().no_value = !keep;
                            }
                            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                                self.emit(Opcode::Dup, &[])?;
                                self.private_load(&binding, kind, member.span)?;
                                self.emit(Opcode::Dup, &[])?;
                                self.emit_logical_test(op)?;
                                self.emit_jump(logical_jump(op), keep_label, &[])?;
                                self.emit(Opcode::Drop, &[])?;
                                self.expr(value)?;
                                self.emit(Opcode::Insert2, &[])?;
                                self.private_store(&binding, kind, setter.as_deref())?;
                                self.emit_jump(Opcode::Goto, end, &[])?;
                                self.place_label(keep_label);
                                self.emit(Opcode::Nip, &[])?;
                                self.place_label(end);
                            }
                            _ => {
                                self.emit(Opcode::Dup, &[])?;
                                self.private_load(&binding, kind, member.span)?;
                                self.expr(value)?;
                                self.emit(compound_opcode(op), &[])?;
                                self.emit(Opcode::Insert2, &[])?;
                                self.private_store(&binding, kind, setter.as_deref())?;
                            }
                        }
                    }
                }
                self.state().cur_pos = saved;
                Ok(())
            }
            // A destructuring assignment: the right-hand side is the expression's own
            // value, so it is evaluated once and kept under the pattern's stores.
            PatternKind::Array { .. } | PatternKind::Object { .. } => {
                self.expr(value)?;
                if keep {
                    self.emit(Opcode::Dup, &[])?;
                }
                self.destructure(target, None)?;
                self.state().no_value = !keep;
                Ok(())
            }
            _ => Err(fail(
                "this assignment target is not supported by the compiler yet",
                target.span,
            )),
        }
    }

    /// `super.x = v`, `super[k] = v`, and their compound and logical forms.
    ///
    /// The stack has to carry four values — receiver, prototype, key, value — because
    /// `put_super_value` takes them together; the receiver is what makes a setter found on
    /// the prototype run with `this`, and the key has to survive until the store, which is
    /// why a compound form converts it to a property key once and `dup3`s rather than
    /// evaluating it twice.
    fn assign_super(&mut self, member: &MemberPattern, op: AssignOp, value: &Expr) -> PResult<()> {
        let saved = self.cur().cur_pos;
        self.state().cur_pos = member.op_pos.or(Some(member.span.start));
        self.super_base()?;
        match &member.property {
            MemberProp::Ident(property) => self.emit(
                Opcode::PushAtomValue,
                &[Op::Atom(crate::alloc::try_atom_from_text(&property.name)?)],
            )?,
            MemberProp::Computed(index) => self.expr(index)?,
            MemberProp::Private(_) => {
                return Err(fail(
                    "private fields are not supported by the compiler yet",
                    member.span,
                ));
            }
        }
        match op {
            AssignOp::Assign => {
                // The key is only converted once, by `put_super_value` itself, so a
                // computed key's `toString` runs exactly once.
                self.expr(value)?;
                self.emit(Opcode::Insert4, &[])?;
                self.emit(Opcode::PutSuperValue, &[])?;
            }
            AssignOp::And | AssignOp::Or | AssignOp::Coalesce => {
                let (keep_label, end) = (self.new_label()?, self.new_label()?);
                self.emit(Opcode::ToPropkey, &[])?;
                self.emit(Opcode::Dup3, &[])?;
                self.emit(Opcode::GetSuperValue, &[])?;
                self.emit(Opcode::Dup, &[])?;
                self.emit_logical_test(op)?;
                self.emit_jump(logical_jump(op), keep_label, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.expr(value)?;
                self.emit(Opcode::Insert4, &[])?;
                self.emit(Opcode::PutSuperValue, &[])?;
                self.emit_jump(Opcode::Goto, end, &[])?;
                self.place_label(keep_label);
                // The prototype and the key are still under the value that was read.
                self.emit(Opcode::Nip, &[])?;
                self.emit(Opcode::Nip, &[])?;
                self.emit(Opcode::Nip, &[])?;
                self.place_label(end);
            }
            _ => {
                self.emit(Opcode::ToPropkey, &[])?;
                self.emit(Opcode::Dup3, &[])?;
                self.emit(Opcode::GetSuperValue, &[])?;
                self.expr(value)?;
                self.emit(compound_opcode(op), &[])?;
                self.emit(Opcode::Insert4, &[])?;
                self.emit(Opcode::PutSuperValue, &[])?;
            }
        }
        // No `drop` here for a discarded value. `insert4` keeps a copy of the value, so it
        // is still on the stack when the store finishes, and the expression statement is
        // what disposes of it — the same arrangement as `put_field`, reached from the other
        // side: there the store consumes the value (`no_value`), here it leaves it
        // (`keep` already false, so nothing tells the statement otherwise).
        self.state().cur_pos = saved;
        Ok(())
    }

    /// The test a logical assignment applies to the current value.
    ///
    /// `??=` needs a real opcode rather than a truthiness jump: `0 ??= b` must
    /// assign, while `0 ||= b` must not.
    fn emit_logical_test(&mut self, op: AssignOp) -> PResult<()> {
        if op == AssignOp::Coalesce {
            self.emit(Opcode::IsUndefinedOrNull, &[])?;
        }
        Ok(())
    }

    /// The private name `#name` this use site resolves against.
    ///
    /// The parser has already rejected a name no enclosing class declares, so a miss here
    /// means the compiler lost track of a class scope — which is worth a real error rather
    /// than an `unwrap`.
    fn private_use(&self, binding: &str, span: Span) -> PResult<(PrivateKind, Option<String>)> {
        let found = match ClassPlan::find(self, binding) {
            Some(use_) => Some((use_.kind, (use_.setter).try_clone()?)),
            None => None,
        };
        found.ok_or_else(|| {
            fail(
                &crate::alloc::try_format(format_args!(
                    "the private name '{binding}' is out of scope here"
                ))
                .unwrap_or_default(),
                span,
            )
        })
    }

    /// `obj.#name` as a value: `obj` is on the stack, the value replaces it.
    ///
    /// The three readable kinds take three different instructions, because a private name
    /// holds three different things — a symbol, a method function, a getter function — and
    /// only the first one is a property read at all.
    fn private_load(&mut self, binding: &str, kind: PrivateKind, span: Span) -> PResult<()> {
        match kind {
            PrivateKind::Field => {
                self.emit_var(VarAction::Get, binding)?;
                self.emit(Opcode::GetPrivateField, &[])?;
            }
            PrivateKind::Method => {
                self.emit_var(VarAction::Get, binding)?;
                self.emit(Opcode::CheckBrand, &[])?;
                // `check_brand` reads `obj func` and leaves both; the method itself is what
                // `this.#m` evaluates to.
                self.emit(Opcode::Nip, &[])?;
            }
            PrivateKind::Getter => {
                self.emit_var(VarAction::Get, binding)?;
                self.emit(Opcode::CheckBrand, &[])?;
                self.emit(Opcode::CallMethod, &[Op::Int(0)])?;
            }
            // `#a` is declared but never filled when only a setter exists, so reading it is
            // the same refusal as assigning to a `const`. The reference reports it with the
            // generic read-only wording and leaves the better message as a `XXX`.
            PrivateKind::Setter => self.emit(
                Opcode::ThrowError,
                &[
                    Op::Atom(crate::alloc::try_atom_from_text(binding)?),
                    Op::Int(0),
                ],
            )?,
        }
        let _ = span;
        Ok(())
    }

    /// `obj.#name(...)`: like [`Self::private_load`], but the receiver stays under the callee.
    fn private_callee(&mut self, binding: &str, kind: PrivateKind) -> PResult<()> {
        match kind {
            // A method *is* the callee, so only the check goes in between.
            PrivateKind::Method => {
                self.emit_var(VarAction::Get, binding)?;
                self.emit(Opcode::CheckBrand, &[])?;
            }
            _ => self.private_load(binding, kind, Span::default())?,
        }
        Ok(())
    }

    /// The store half of `obj.#name = value`, with `obj value` on the stack and nothing
    /// wanted back.
    ///
    /// A getter/setter pair is a *method call*, not a property store: the reference reads
    /// the setter out of its own binding and calls it with the receiver, which is why the
    /// three `rot`/`swap` instructions below are needed. `insert2` at the call site is what
    /// keeps the assignment's value for an expression context.
    fn private_store(
        &mut self,
        binding: &str,
        kind: PrivateKind,
        setter: Option<&str>,
    ) -> PResult<()> {
        match kind {
            PrivateKind::Field => {
                self.emit_var(VarAction::Get, binding)?;
                self.emit(Opcode::PutPrivateField, &[])?;
            }
            PrivateKind::Method | PrivateKind::Getter | PrivateKind::Setter => match setter {
                Some(setter) => {
                    self.emit_var(VarAction::Get, setter)?;
                    // `obj func value` -> `value obj func` for the check, and back again for
                    // the call, which wants `obj func arg`.
                    self.emit(Opcode::Swap, &[])?;
                    self.emit(Opcode::Rot3r, &[])?;
                    self.emit(Opcode::CheckBrand, &[])?;
                    self.emit(Opcode::Rot3l, &[])?;
                    self.emit(Opcode::CallMethod, &[Op::Int(1)])?;
                    // The setter's return value is discarded; the assignment's own value is
                    // whatever the caller left underneath.
                    self.emit(Opcode::Drop, &[])?;
                }
                None => self.emit(
                    Opcode::ThrowError,
                    &[
                        Op::Atom(crate::alloc::try_atom_from_text(binding)?),
                        Op::Int(0),
                    ],
                )?,
            },
        }
        Ok(())
    }

    fn update(&mut self, op: UpdateOp, argument: &Expr, prefix: bool) -> PResult<()> {
        // `x++` inside a `with` is a read-modify-write of a *property*, so the object is
        // resolved once for both halves. See [`Compiler::with_reference`].
        let unparened = argument.unparen();
        if let ExprKind::Ident(ident) = &unparened.kind {
            let name = crate::alloc::try_string(&ident.name)?;
            if !self.visible_with_names(&name)?.is_empty() {
                return self.with_reference(
                    &name,
                    &mut |compiler, with_local| compiler.with_update(with_local, ident, op, prefix),
                    &mut |compiler| compiler.update_plain(op, unparened, prefix),
                );
            }
        }
        self.update_plain(op, argument, prefix)
    }

    fn update_plain(&mut self, op: UpdateOp, argument: &Expr, prefix: bool) -> PResult<()> {
        let instruction = match (op, prefix) {
            (UpdateOp::Increment, true) => Opcode::Inc,
            (UpdateOp::Increment, false) => Opcode::PostInc,
            (UpdateOp::Decrement, true) => Opcode::Dec,
            (UpdateOp::Decrement, false) => Opcode::PostDec,
        };
        // `(y)++` and `((o.x))++` are the same updates as the unparenthesised forms: §13.4
        // evaluates the operand as a `LeftHandSideExpression` and the parentheses around a
        // reference change nothing — they do not copy the value. Reading `argument.kind`
        // directly therefore rejected every parenthesised target with "increment of a
        // non-variable", which is not a thing the language has (`target-cover-id`).
        let argument = argument.unparen();
        // `super[k]++` is a read-modify-write of a `Super Reference`, so the receiver,
        // prototype and key have to survive the read. The stack shape mirrors the
        // `Member`/`Computed` arm below, with `get_super_value` standing in for
        // `get_array_el3` (it consumes what it reads, so `dup3` keeps a copy):
        //
        //   `recv proto key` → `dup3` → `recv proto key recv proto key`
        //   → `to_propkey` → `get_super_value` → `recv proto keyp val`
        //   → `post_inc` → `recv proto keyp old new` → `perm4` → `old recv proto keyp new`
        //   → `put_super_value` → `old`
        //
        // The key is converted **once** (`to_propkey` before the `dup3` chain), which is
        // what `getsuperbase-before-topropertykey-putvalue-increment` counts: the `super`
        // base is fetched before `ToPropertyKey` runs, and the key's `toString` runs once
        // for the whole update rather than once per half.
        if let ExprKind::Member {
            object,
            property,
            optional: _,
        } = &argument.kind
            && matches!(object.unparen().kind, ExprKind::SuperProp)
        {
            let _ = self.cur().leaves_value;
            self.state().cur_pos = Some(argument.span.start);
            self.super_base()?;
            match property {
                MemberProp::Ident(name) => self.emit(
                    Opcode::PushAtomValue,
                    &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                )?,
                MemberProp::Computed(index) => self.expr(index)?,
                MemberProp::Private(_) => {
                    return Err(fail(
                        "private fields are not supported by the compiler yet",
                        argument.span,
                    ));
                }
            }
            self.emit(Opcode::ToPropkey, &[])?;
            self.emit(Opcode::Dup3, &[])?;
            self.emit(Opcode::GetSuperValue, &[])?;
            // `get_super_value` consumed the copy, so the stack is `recv proto keyp val`.
            self.emit(instruction, &[])?;
            // → `recv proto keyp old new`; `perm4` turns that into `old recv proto keyp new`
            // for a postfix update, so the old value survives as the expression's result.
            // A prefix update needs `new` under the store instead (`insert4`), exactly like
            // the `insert2`/`insert3` forms above.
            self.emit(
                if prefix {
                    Opcode::Insert4
                } else {
                    Opcode::Perm5
                },
                &[],
            )?;
            self.emit(Opcode::PutSuperValue, &[])?;
            return Ok(());
        }
        if let ExprKind::Member {
            object,
            property,
            optional: _,
        } = &argument.kind
        {
            // `o.x++` needs the receiver twice, so the last link is read with the
            // `get_*2`/`get_*3` form that keeps it, and the update is written back
            // with `put_field`/`put_array_el`. The reordering in between is what puts
            // the old value below the receiver for a postfix update and the new one
            // above it for a prefix one:
            //
            //   `obj val` → `post_inc` → `obj old new` → `perm3` → `old obj new`
            //   `obj val` → `inc`      → `obj new new` → `insert2` → `new obj new`
            //
            // This mirrors the reference instruction for instruction.
            self.expr(object)?;
            match property {
                MemberProp::Ident(name) => {
                    self.emit(
                        Opcode::GetField2,
                        &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                    )?;
                    self.emit(instruction, &[])?;
                    self.emit(
                        if prefix {
                            Opcode::Insert2
                        } else {
                            Opcode::Perm3
                        },
                        &[],
                    )?;
                    self.emit(
                        Opcode::PutField,
                        &[Op::Atom(crate::alloc::try_atom_from_text(&name.name)?)],
                    )?;
                }
                MemberProp::Computed(index) => {
                    self.expr(index)?;
                    self.emit(Opcode::GetArrayEl3, &[])?;
                    self.emit(instruction, &[])?;
                    self.emit(
                        if prefix {
                            Opcode::Insert3
                        } else {
                            Opcode::Perm4
                        },
                        &[],
                    )?;
                    self.emit(Opcode::PutArrayEl, &[])?;
                }
                MemberProp::Private(name) => {
                    // The receiver is duplicated and the read keeps it, exactly as `get_field2`
                    // does for a public field: `obj val` -> `post_inc` -> `obj old new` ->
                    // `perm3` -> `old obj new` -> store.
                    let binding = crate::alloc::try_format(format_args!("#{}", name.name))?;
                    let (kind, setter) = self.private_use(&binding, argument.span)?;
                    self.emit(Opcode::Dup, &[])?;
                    self.private_load(&binding, kind, argument.span)?;
                    self.emit(instruction, &[])?;
                    self.emit(
                        if prefix {
                            Opcode::Insert2
                        } else {
                            Opcode::Perm3
                        },
                        &[],
                    )?;
                    self.private_store(&binding, kind, setter.as_deref())?;
                }
            }
            return Ok(());
        }
        let ExprKind::Ident(name) = &argument.kind else {
            return Err(fail(
                "increment of a non-variable is not supported by the compiler yet",
                argument.span,
            ));
        };
        // A discarded `i++` keeps the plain `get`/`post_inc`/`put` shape. The
        // reference's `inc_loc` folds those three into one, but it does so only in some
        // positions (a `for` update and not a bare statement, and never for a lexical
        // binding), so emitting it unconditionally would move *away* from its output.
        // The instruction is equivalent either way; matching the reference matters more
        // than saving two instructions.
        let _ = !std::mem::take(&mut self.state().discard_value);
        self.emit_var(VarAction::Get, &name.name)?;
        self.emit(instruction, &[])?;
        if prefix {
            self.emit(Opcode::Dup, &[])?;
        }
        self.emit_var(VarAction::Put, &name.name)?;
        Ok(())
    }

    /// Compile an array literal.
    ///
    /// The reference splits this into three phases, and the split is load-bearing
    /// rather than an optimisation detail:
    ///
    /// 1. **A leading run of plain elements** becomes `array_from n`, which builds
    ///    the array in one instruction.
    /// 2. **Everything up to the first spread** is appended with explicit indices
    ///    (`define_field <index>`), because a hole has no element to pass to
    ///    `array_from`. A hole here is what makes `length` need fixing up: an
    ///    explicit index does not extend the array the way a pushed element does.
    /// 3. **From the first spread on** the index lives on the stack, so `append` and
    ///    `define_array_el` can consume it and `inc` advances it.
    ///
    /// So `[1,,3]` and `[1,2,3]` are not two spellings of one program: the hole
    /// forces phase 2, and `[...a]` forces phase 3.
    fn array_literal(&mut self, elements: &[Option<ArrayElement>], span: Span) -> PResult<()> {
        let _ = span;
        let mut index: u32 = 0;
        let mut cursor = 0usize;

        // Phase 1: a leading run of plain elements, at most 32 of them.
        while let Some(Some(ArrayElement::Expr(element))) = elements.get(cursor) {
            if index >= 32 {
                break;
            }
            self.expr(element)?;
            index += 1;
            cursor += 1;
        }
        self.emit(Opcode::ArrayFrom, &[Op::Int(index as i32)])?;

        // Phase 2: explicit indices, up to the first spread.
        let mut need_length = false;
        while let Some(element) = elements.get(cursor) {
            if matches!(element, Some(ArrayElement::Spread(_))) {
                break;
            }
            need_length = true;
            if let Some(ArrayElement::Expr(expression)) = element {
                self.expr(expression)?;
                self.emit_define_index(index)?;
                need_length = false;
            }
            index += 1;
            cursor += 1;
        }

        if cursor >= elements.len() {
            if need_length {
                // `define_field` cannot set `length`, which is not configurable.
                self.emit(Opcode::Dup, &[])?;
                self.push_number(index as f64)?;
                self.emit(
                    Opcode::PutField,
                    &[Op::Atom(crate::alloc::try_atom_from_text("length")?)],
                )?;
            }
            return Ok(());
        }

        // Phase 3: the index moves onto the stack for the spreading tail.
        //
        // `need_length` deliberately carries over from phase 2: a hole before the
        // first spread still has to be reflected in `length`, and only the final
        // check can do it because the array is not finished until the tail is
        // appended.
        self.push_number(index as f64)?;
        while let Some(element) = elements.get(cursor) {
            match element {
                Some(ArrayElement::Spread(expression)) => {
                    // `append` copies an iterable and leaves the next index behind,
                    // so no `inc` is needed here.
                    self.expr(spread_argument(expression))?;
                    self.emit(Opcode::Append, &[])?;
                }
                None | Some(ArrayElement::Expr(_)) => {
                    need_length = true;
                    if let Some(ArrayElement::Expr(expression)) = element {
                        self.expr(expression)?;
                        self.emit(Opcode::DefineArrayEl, &[])?;
                        need_length = false;
                    }
                    self.emit(Opcode::Inc, &[])?;
                }
            }
            cursor += 1;
        }
        if need_length {
            self.emit(Opcode::Dup1, &[])?;
            self.emit(
                Opcode::PutField,
                &[Op::Atom(crate::alloc::try_atom_from_text("length")?)],
            )?;
        } else {
            self.emit(Opcode::Drop, &[])?;
        }
        Ok(())
    }

    /// `define_field` with an array-index atom, which is how phase 2 stores elements.
    fn emit_define_index(&mut self, index: u32) -> PResult<()> {
        self.emit(
            Opcode::DefineField,
            &[Op::Atom(crate::alloc::try_atom_from_text(
                &crate::alloc::try_format(format_args!("{index}"))?,
            )?)],
        )?;
        Ok(())
    }

    // -- functions ---------------------------------------------------------

    fn compile_function(&mut self, func: &ast::Function) -> PResult<CompiledFunction> {
        self.compile_function_with_name(func, false)
    }

    /// Compile a function, recording whether it is a *named function expression*.
    ///
    /// `var f = function g(){ return g }` has to see `g` inside its own body, but `g`
    /// must not leak outside. The reference does that by declaring `g` as a local of
    /// the function itself and initialising it with `special_object 2` (the current
    /// function), which is why this has to be known at compile time.
    fn compile_function_with_name(
        &mut self,
        func: &ast::Function,
        is_expression: bool,
    ) -> PResult<CompiledFunction> {
        let kind = match (func.is_generator, func.is_async) {
            (false, false) => FunctionKind::Normal,
            (true, false) => FunctionKind::Generator,
            (false, true) => FunctionKind::Async,
            (true, true) => FunctionKind::AsyncGenerator,
        };
        let mut state = FnState::new(
            match func.name.as_ref() {
                Some(n) => crate::alloc::try_string(&n.name)?,
                None => String::new(),
            },
            kind,
        );
        // The function's own mode, recorded by the parser. Inheriting the enclosing
        // function's instead let a nested `"use strict"` directive be ignored, so the
        // body ran with sloppy `this`, sloppy `arguments` and no const checks.
        state.strict = func.strict;
        // A function defined inside a `with` block keeps seeing that object: the guard
        // chain names the enclosing `<with>` locals, which resolve outward into closure
        // variables exactly like any other captured binding.
        state.inherited_with_names = self.cur().with_names.len();
        state.with_names = (self.cur().with_names).try_clone()?;
        state.is_arrow = func.is_arrow;
        // Known before the body is compiled, so an lvalue can decide whether to pin its
        // reference before emitting the read. See [`FnState::eval_can_declare`].
        state.eval_can_declare = func.has_direct_eval;
        state.created_in_block = self.cur().current_block;
        // A default anywhere in the parameter list is what gives the function two
        // variable environments. The reference decides this the same way: it scans the
        // parenthesis for a top-level `=`, so a destructured name without a default
        // stays a plain function-scope binding.
        state.in_params = false;
        // The reference scans the parenthesis for *any* `=`, including one nested inside
        // a pattern, so `function f({a = 1})` has parameter expressions even though the
        // parameter itself carries no initialiser.
        state.has_parameter_expressions = func.params.iter().any(pattern_has_default);
        // `IsSimpleParameterList`: no default, no rest, no destructuring. Unlike the
        // flag above this looks at the *shape* of each parameter, not just for `=`.
        state.simple_parameter_list = func
            .params
            .iter()
            .all(|pattern| matches!(pattern.kind, PatternKind::Ident(_)));
        for pattern in &func.params {
            // Strip `= default` and `...` wrappers: the reference's argument-slot
            // test reaches the plain identifier underneath those, but not into an
            // array/object destructuring pattern.
            let mut target = pattern;
            while let PatternKind::Assign { target: inner, .. } | PatternKind::Rest(inner) =
                &target.kind
            {
                target = inner;
            }
            if let PatternKind::Ident(name) = &target.kind {
                crate::alloc::try_push(
                    &mut state.parameter_names,
                    crate::alloc::try_string(&name.name)?,
                )?;
            }
        }
        // A function born inside a parameter list inherits the prohibition: it must not
        // see the body bindings of the function it was created in.
        state.created_in_params = self.cur().in_params || self.cur().created_in_params;
        // What the body may write, decided lexically here so that an `eval` inside it can
        // be told at run time without scanning the stack; see
        // [`Function::new_target_allowed`].
        //
        // An arrow has none of the three of its own — it borrows every one from the
        // function it was written in, which is a *lexical* link and survives the arrow
        // escaping its parent. A plain function gets `new.target` and nothing else: a
        // `super` needs a `[[HomeObject]]`, which only a method-like function is given by
        // `Compiler::set_home_object`'s call sites.
        if func.is_arrow {
            state.new_target_allowed = self.cur().new_target_allowed;
            state.super_allowed = self.cur().super_allowed;
            state.super_call_allowed = self.cur().super_call_allowed;
        } else {
            state.new_target_allowed = true;
            // A method is the one shape the AST does not mark: the compile site says so
            // through `method_pending`, because a method gets a `[[HomeObject]]` and a
            // plain function does not.
            state.super_allowed = self.cur().method_pending;
        }
        // A class constructor knows what it is only because the class told it.
        if let Some(kind) = self.cur().class_ctor_pending {
            state.ctor_kind = kind;
            // `super()` is the derived constructor's alone; a base one has no parent to
            // construct. `super.x` is available to both, because both have a
            // `[[HomeObject]]` (the class itself).
            state.super_allowed = true;
            state.super_call_allowed = kind == CtorKind::Derived;
        }
        // A named *expression* binds its own name; a declaration's name is already
        // bound in the enclosing scope.
        state.self_name = if is_expression && !func.is_arrow {
            match func.name.as_ref() {
                Some(n) => Some(crate::alloc::try_string(&n.name)?),
                None => None,
            }
        } else {
            None
        };
        // Keep the written range so `Function.prototype.toString` can answer with the
        // original text rather than `[native code]`.
        //
        // It starts at the *parameter list*, not at the function: §20.2.3.5 removes the
        // accessor and generator prefixes, and for a method it must not include the name
        // or a leading `static`. `params_span` is exactly that boundary.
        // A *method* keeps the old `[native code]` answer: its reported text is defined
        // by the method-definition grammar (no name, no `static`, no `get`/`set`, but
        // the comments in between kept verbatim), and reconstructing that from a byte
        // span got it wrong in more cases than it got right. A plain function and an
        // arrow are the shapes libraries actually introspect, and those are exact.
        // A method's reported text starts at its **key** — `m(){}`, `[expr](){}`,
        // `#f /* a */ ( /* b */ ) {}` — which is exactly where the parser put `span.start`,
        // so the same slice works for every form. (`Params_span` is the boundary that
        // excludes `static`/`async`/`get`, which the spec's method grammar also omits.)
        // `source_span` is set only where the reported text is not the function's own
        // range — a class's constructor reports the whole class definition.
        let reported = func.source_span.unwrap_or(func.span);
        state.span = Some((reported.start.offset as usize, reported.end.offset as usize));
        state.line = func.span.start.line;
        state.column = func.span.start.column;
        // A function body has no hidden `<ret>` local; the value comes back on
        // the stack. Only a script keeps one.
        // Parameters are positional, so even a pattern occupies one argument slot. A
        // simple name is that slot itself; anything else (a pattern, a default, a rest
        // parameter) takes an anonymous slot and is unpicked into locals at the top of
        // the body, which is the only way one argument can bind several names.
        let mut prologue: Vec<(usize, Pattern)> = Vec::new();
        // `.length` stops at the first parameter that can be substituted: a default
        // fills a missing argument in, and a rest parameter absorbs the rest.
        let mut defined_args = func.params.len() as u32;
        for (index, param) in func.params.iter().enumerate() {
            match simple_parameter(param) {
                Some(name) => {
                    // §10.4.4.2 builds `mappedNames` by walking the parameters
                    // **backwards**, so a repeated name belongs to its *last* occurrence:
                    // `function f(x, x) { arguments[0] = 9; return x }` answers the second
                    // argument, and `arguments[1]` is the mapped index
                    // (`function-code/S10.2.1_A2`). The earlier slot keeps its positional
                    // place in `args` — the runtime reads it by index — but loses the name,
                    // exactly as a pattern parameter's slot has none.
                    if let Some(earlier) = state.args.iter_mut().find(|arg| arg.name == name.name) {
                        earlier.name = crate::alloc::try_string(ANONYMOUS_BINDING)?;
                    }
                    crate::alloc::try_push(
                        &mut state.args,
                        VarDef::var(crate::alloc::try_string(&name.name)?),
                    )?;
                }
                None => {
                    crate::alloc::try_push(&mut state.args, VarDef::var(ANONYMOUS_BINDING))?;
                    crate::alloc::try_push(&mut prologue, (index, (param).try_clone()?))?;
                }
            }
        }
        // A default anywhere before the end also ends the count, which the loop above
        // only catches for the parameter that carries it; `(a, b = 1, c)` is arity 1.
        for (position, param) in func.params.iter().enumerate() {
            if matches!(
                param.kind,
                PatternKind::Assign { .. } | PatternKind::Rest(_)
            ) {
                defined_args = position as u32;
                break;
            }
        }
        state.defined_args = defined_args;
        state.param_prologue = prologue;
        let depth = self.stack.len();
        crate::alloc::try_push(&mut self.stack, state)?;
        let result = self.compile_function_body(func);
        if result.is_err() {
            // A failed compile must not leave its `FnState` behind. Every caller
            // reads `self.state()` as "the function being compiled", so a leftover
            // frame silently retargets all later bookkeeping at a dead function.
            self.stack.truncate(depth);
        }
        result
    }

    /// The body of a function, with its frame already pushed.
    fn compile_function_body(&mut self, func: &ast::Function) -> PResult<CompiledFunction> {
        let body_key = func.params_span.end.offset as u64;
        // Where the body begins, in source order. The runtime needs this to tell a
        // closure created by a default expression from one the body creates — the two see
        // different variable environments — and a bytecode offset would not survive the
        // instruction shuffling that building the frame does. Positions are in source
        // order, so a comparison answers it.
        self.state().body_start = (func.params_span.end.line, func.params_span.end.column);
        self.push_block(body_key, NO_PARENT)?;
        self.state().body_block = body_key;
        // An arrow with an expression body has no statements; the expression is
        // its `return`. Building the statement here keeps one code path below, and
        // matters for correctness beyond convenience: returning early with the new
        // `FnState` still on the stack would leave the compiler looking at the
        // wrong function, which surfaces as an unrelated underflow later.
        let concise = match &func.body {
            js_parse::ast::FunctionBody::Expr(value) => Some(Stmt::new(
                StmtKind::Return(Some(Node::from((**value).try_clone()?))),
                value.span,
            )),
            js_parse::ast::FunctionBody::Block(_) => None,
        };
        let body: &[Stmt] = match &concise {
            Some(stmt) => std::slice::from_ref(stmt),
            None => func
                .body
                .statements()
                .ok_or_else(|| fail("unsupported function body", func.span))?,
        };
        let prologue = std::mem::take(&mut self.state().param_prologue);
        let has_param_scope = self.cur().has_parameter_expressions;
        // The parameter scope's own bindings, declared in source order.
        //
        // With parameter expressions the list gets a variable environment of its own, and
        // every name it binds is a `let` there. That is what puts the *list* in the
        // temporal dead zone: `function f(a = a){}` reads an uninitialised `a` and throws,
        // and `function f(x = y, y){}` does the same, where a single shared environment
        // would answer `undefined` to both.
        if has_param_scope {
            let mut declared: Vec<String> = Vec::new();
            for param in &func.params {
                let mut names = Vec::new();
                param.bound_names(&mut names);
                for name in names {
                    if declared.contains(&name.name) {
                        continue;
                    }
                    crate::alloc::try_push(&mut declared, crate::alloc::try_string(&name.name)?)?;
                    self.declare_param_binding(&name.name)?;
                }
            }
        }
        // A pattern parameter binds its names as function-scope locals, so they have to
        // exist — and be unpicked from the argument — before the body runs. With a
        // parameter scope these are the *second* environment: the pattern fills the
        // parameter's copy, and the body's binding is filled from it afterwards.
        for (_, pattern) in &prologue {
            let mut names = Vec::new();
            pattern.bound_names(&mut names);
            for name in names {
                self.declare_var(
                    &crate::alloc::try_string(&name.name)?,
                    VarDef::var(crate::alloc::try_string(&name.name)?),
                )?;
            }
        }
        self.hoist(body, body_key)?;
        // A constructor's prologue is not a parameter unpacking but the `this` binding:
        // a base constructor takes the receiver, a derived one starts in the dead zone
        // because only `super()` may produce it.
        match self.cur().ctor_kind {
            CtorKind::None => {}
            CtorKind::Base => {
                self.begin_this_local()?;
                self.emit(Opcode::CheckCtor, &[])?;
                // Instance fields are installed at the top of a base constructor's body,
                // before any statement — `class C { x = 1; constructor() { this.x } }` sees
                // `1`. This used to be emitted at the *tail*, which made every field read
                // `undefined` inside the constructor that declared it.
                self.call_field_initialiser()?;
            }
            CtorKind::Derived => {
                self.declare("this", VarDef::lexical("this"))?;
                let slot = self.cur().vars.len() as u32 - 1;
                self.emit(Opcode::SetLocUninitialized, &[Op::Slot(Slot::Loc(slot))])?;
                self.emit(Opcode::CheckCtor, &[])?;
            }
        }
        // Entering the parameter list: everything it binds starts in the dead zone.
        // The order is the reference's — it walks the scope chain, which is prepended, so
        // the bindings come out newest first.
        for name in self.param_binding_names()?.into_iter().rev() {
            if let Some(slot) = self.param_binding_slot(&name) {
                self.emit(Opcode::SetLocUninitialized, &[Op::Slot(Slot::Loc(slot))])?;
            }
        }
        // The whole parameter list is one scope, and nothing in the body exists yet, so
        // every name it mentions resolves against the parameter bindings and outward.
        self.state().in_params = has_param_scope;
        for (index, param) in func.params.iter().enumerate() {
            if let Some(pattern) = prologue_pattern(&prologue, index) {
                // A destructuring parameter *initialises* its bindings: with a parameter
                // scope they are the list's own `let`s, which is why the stores skip the
                // dead-zone check, and why the reference reads their properties with
                // `get_field2` — a `let` needs no reference.
                let kind = if has_param_scope {
                    VarDeclKind::Let
                } else {
                    VarDeclKind::Var
                };
                match &pattern.kind {
                    // `...rest` collects what is left rather than reading one slot.
                    PatternKind::Rest(inner) => {
                        self.emit(Opcode::Rest, &[Op::Int(index as i32)])?;
                        self.destructure(inner, Some(kind))?;
                    }
                    _ => {
                        self.emit(Opcode::GetArg, &[Op::Slot(Slot::Arg(index as u32))])?;
                        self.destructure(pattern, Some(kind))?;
                    }
                }
                continue;
            }
            // A plain name binds straight from its argument slot. With a parameter scope
            // the slot is also copied into the parameter binding, which is what a later
            // default (or a closure made among the defaults) reads.
            let Some(name) = simple_parameter(param) else {
                continue;
            };
            let target = self.param_binding_slot(&name.name);
            if matches!(param.kind, PatternKind::Rest(_)) {
                self.emit(Opcode::Rest, &[Op::Int(index as i32)])?;
                if let Some(slot) = target {
                    self.emit(Opcode::SetLoc, &[Op::Slot(Slot::Loc(slot))])?;
                }
                // `put_arg` rather than `set_arg`: the array is the last thing on the
                // stack and nothing keeps it. Named by hand because a name in the
                // parameter list resolves to the parameter binding, and this store has to
                // reach the *argument* — that is what the body reads.
                self.emit(Opcode::PutArg, &[Op::Slot(Slot::Arg(index as u32))])?;
                continue;
            }
            if let PatternKind::Assign { default, .. } = &param.kind {
                self.emit(Opcode::GetArg, &[Op::Slot(Slot::Arg(index as u32))])?;
                let has_value = self.new_label()?;
                self.emit(Opcode::Dup, &[])?;
                self.emit(Opcode::IsUndefined, &[])?;
                self.emit_jump(Opcode::IfFalse, has_value, &[])?;
                self.emit(Opcode::Drop, &[])?;
                self.expr(default)?;
                self.set_name_if_anonymous(default, &Wtf8::new(&name.name))?;
                // The argument slot keeps the substituted value, because the *body* reads
                // the slot rather than the parameter binding — so this store is named
                // explicitly, like the rest parameter's.
                self.emit(Opcode::SetArg, &[Op::Slot(Slot::Arg(index as u32))])?;
                self.place_label(has_value);
                if let Some(slot) = target {
                    self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(slot))])?;
                }
                continue;
            }
            if let Some(slot) = target {
                self.emit(Opcode::GetArg, &[Op::Slot(Slot::Arg(index as u32))])?;
                self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(slot))])?;
            }
        }
        // Copy the parameter scope into the body. A plain parameter needs nothing: the
        // body reads its argument slot, and the list kept the two in step. A name a
        // pattern bound has no argument slot of its own, so the body gets a `var` filled
        // from the parameter's copy — and *that* is why an assignment inside a default
        // does not reach the body.
        if has_param_scope {
            for (_, pattern) in &prologue {
                let mut names = Vec::new();
                pattern.bound_names(&mut names);
                for name in names {
                    let Some(slot) = self.param_binding_slot(&name.name) else {
                        continue;
                    };
                    let Some(body) = self.body_var_slot(&name.name) else {
                        continue;
                    };
                    self.emit(Opcode::GetLocCheck, &[Op::Slot(Slot::Loc(slot))])?;
                    self.emit(Opcode::PutLoc, &[Op::Slot(Slot::Loc(body))])?;
                }
            }
        }
        // The parameter list is over; from here on a direct `eval` belongs to the body.
        self.state().in_params = false;
        // Entering the body's own scope comes *after* the parameter list: the body's
        // `let`s are not in existence while the defaults run, and the reference emits
        // their `set_loc_uninitialized` only once the parameters are bound.
        self.emit_scope_enter(body_key)?;
        // A generator starts suspended: `initial_yield` parks the body so that creating one
        // runs no body code until the first `next()`.
        //
        // It comes *after* the parameter unpacking, not before, because a parameter
        // initialiser is not body code — `function* g(a = sideEffect())` must run
        // `sideEffect()` when `g` is *called*. Emitting `initial_yield` first parked the
        // defaults too, so `function* g(a = (() => { throw new Error })())` did not throw
        // until the first `next()` and 29 test262 cases that check for a synchronous throw
        // saw none at all.
        //
        // An async function does **not** get one. Its body runs synchronously up to the
        // first `await` — `async function f(){ log.push("a"); await 0 }` records `a`
        // before its caller's next statement — so an `initial_yield` here would park the
        // body before it started, which is not fixable at run time: the suspension looks
        // exactly like a real `await`.
        if self.cur().kind.is_generator() {
            self.emit(Opcode::InitialYield, &[])?;
        }
        // Through `stmts`: the body is a block, and a `using` declaration in it is a
        // disposal region.
        self.stmts(body)?;
        // The implicit return only exists if control can actually get here: an
        // infinite loop never falls off the end.
        if self.end_is_reachable()? {
            if self.cur().is_suspending() {
                // Falling off the end finishes the generator with `undefined`, and the
                // value is what tells the resume machinery "completed" rather than
                // "suspended".
                self.emit(Opcode::Undefined, &[])?;
                self.emit(Opcode::ReturnAsync, &[])?;
            } else {
                self.emit_class_constructor_tail()?;
            }
        }
        // Resolution runs while this function is still on the stack: capturing a
        // variable from an enclosing function means reaching into that
        // function's state, which requires the whole chain to be present.
        self.finish_current()
    }

    /// Move the bindings an `eval` can see of *enclosing* functions into this
    /// function's own closure table.
    ///
    /// [`EvalSite`] records where each visible name lives as (owner, table, index), and
    /// the runtime walks that many frames down to find it. That works while the calling
    /// chain is alive and is exactly wrong when it is not: a closure that escapes keeps
    /// its own frame's cells (through `env`), not the frames of its callers. So
    /// `function b(){ let x = 1; return function(){ return eval("x") } }` answered a
    /// `ReferenceError` — the slot the site named belonged to a frame that had returned.
    ///
    /// The fix is to forward the binding the way a *written* reference would be: mark it
    /// captured in the frame that declares it, then add a closure entry to every function
    /// in between so this one holds a `Ref` to it. The runtime then finds the cell in
    /// `env.cells`, which outlives the declaring frame by construction.
    ///
    /// Runs after [`Compiler::materialize_eval_sites`], because the answer needs the
    /// final site tables: a `let` written *after* the eval-containing function in the
    /// enclosing body has to be visible, and its slot is not known before that.
    fn forward_eval_captures(&mut self) -> PResult<()> {
        let current = self.stack.len() - 1;
        if self.stack[current].eval_sites.is_empty() {
            return Ok(());
        }
        /// One binding to forward, with everything phase 2 needs.
        struct Wanted {
            name: String,
            /// The enclosing function's position on the compiler stack.
            owner_level: usize,
            index: u32,
            is_arg: bool,
            is_const: bool,
            is_lexical: bool,
            read_only: u8,
        }
        // Phase 1: collect, leaving `self.stack` alone so the borrows stay simple.
        //
        // `owner` counts frames outward from the eval-containing function, so the level it
        // names is `current - owner`. A binding the function itself declares needs no
        // forwarding — [`Compiler::capture_everything_for_eval`] already puts all of those
        // in cells. The outermost frame (a script, module or eval body) *is* forwarded
        // from: its top-level `var`s and function declarations are globals or module
        // bindings living in `closure_vars` rather than `vars`, so the name match below
        // filters those out on its own — but a `class`/`let`/`const` in a block there is an
        // ordinary local of that frame. Skipping the level lost exactly the binding the
        // eval was meant to see and let the run-time by-name fallback answer with a
        // same-named binding of an outer block
        // (`class-fields/fields-*-class-name-binding-eval`).
        let mut wanted: Vec<Wanted> = Vec::new();
        for site in &self.stack[current].eval_sites {
            for binding in &site.bindings {
                if binding.captured || binding.owner == 0 {
                    continue;
                }
                let Some(owner_level) = current.checked_sub(binding.owner as usize) else {
                    continue;
                };
                if owner_level == current {
                    continue;
                }
                // Every site in one function resolves an enclosing frame's name the same
                // way (the walk over those frames does not depend on where in this
                // function the call sits), so one entry per name is enough.
                if wanted.iter().any(|entry| entry.name == binding.name) {
                    continue;
                }
                let (is_arg, index) = (binding.is_arg, binding.index);
                let slot = &self.stack[owner_level];
                let (is_const, is_lexical, read_only) = if is_arg {
                    if slot.args.get(index as usize).map(|a| &a.name) != Some(&binding.name) {
                        continue;
                    }
                    (false, false, 0)
                } else {
                    let Some(var) = slot.vars.get(index as usize) else {
                        continue;
                    };
                    if var.name != binding.name {
                        continue;
                    }
                    // The runtime can no longer see the declaring frame's variable table,
                    // so the two reasons an assignment fails travel with the entry. A named
                    // function expression's own name is only read-only in strict mode —
                    // `SetMutableBinding` with `S = false` drops a sloppy store silently —
                    // which is a different answer from a `const`'s `TypeError`.
                    let read_only = if var.kind == VarKind::FunctionName {
                        EvalVisible::READ_ONLY_FUNCTION_NAME
                    } else if var.is_const {
                        EvalVisible::READ_ONLY_CONST
                    } else {
                        0
                    };
                    (var.is_const, var.needs_check(), read_only)
                };
                crate::alloc::try_push(
                    &mut wanted,
                    Wanted {
                        name: (binding.name).try_clone()?,
                        owner_level,
                        index,
                        is_arg,
                        is_const,
                        is_lexical,
                        read_only,
                    },
                )?;
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        // Phase 2: capture in the declaring frame, then forward outward. The first step
        // names the slot directly (`arg 0` / `loc 3`); each later one is a `Ref` to the
        // level before, because a function can only reach its own parent's frame.
        let mut forwarded: Vec<(String, u32)> = crate::alloc::try_vec_with_capacity(wanted.len())?;
        for item in &wanted {
            if item.is_arg {
                if let Some(arg) = self.stack[item.owner_level]
                    .args
                    .get_mut(item.index as usize)
                {
                    arg.is_captured = true;
                }
            } else if let Some(var) = self.stack[item.owner_level]
                .vars
                .get_mut(item.index as usize)
            {
                var.is_captured = true;
            }
            let mut previous = (
                if item.is_arg {
                    ClosureType::Arg
                } else {
                    ClosureType::Local
                },
                item.index,
            );
            let mut final_index = item.index;
            for level in item.owner_level + 1..=current {
                let kind = match (previous.0, level) {
                    (ClosureType::Arg | ClosureType::Local, first)
                        if first == item.owner_level + 1 =>
                    {
                        previous.0
                    }
                    _ => ClosureType::Ref,
                };
                final_index = ensure_closure(
                    &mut self.stack,
                    level,
                    &item.name,
                    item.is_const,
                    item.is_lexical,
                    kind,
                    previous.1,
                )?;
                previous = (kind, final_index);
            }
            crate::alloc::try_push(
                &mut forwarded,
                (crate::alloc::try_string(&item.name)?, final_index),
            )?;
        }
        // Retarget every site entry the forwarding covers. `owner` is set to `0` because
        // it no longer means anything: `captured` is what the runtime reads.
        for site in &mut self.stack[current].eval_sites {
            for binding in &mut site.bindings {
                if binding.captured || binding.owner == 0 {
                    continue;
                }
                let Some((_, index)) = forwarded.iter().find(|(name, _)| *name == binding.name)
                else {
                    continue;
                };
                binding.captured = true;
                binding.owner = 0;
                binding.is_arg = false;
                binding.index = *index;
                binding.read_only = wanted
                    .iter()
                    .find(|entry| entry.name == binding.name)
                    .map(|entry| entry.read_only)
                    .unwrap_or(0);
            }
        }
        Ok(())
    }

    /// Put every binding of a function that contains a direct `eval` into a cell.
    ///
    /// A direct eval can name any binding in scope, and any closure it creates has to
    /// keep sharing that binding after the function returns — `for (let i …)
    /// eval("push(() => i)")` collects one closure per iteration and each must read its
    /// own `i`. A copy in a side table would freeze the value, so the binding has to be
    /// a cell. Doing this unconditionally for such functions is the cheap, honest
    /// answer: the alternative is knowing at compile time which names a string will
    /// mention.
    fn capture_everything_for_eval(&mut self) {
        let current = self.stack.len() - 1;
        if !self.stack[current].has_direct_eval {
            return;
        }
        for arg in &mut self.stack[current].args {
            arg.is_captured = true;
        }
        for var in &mut self.stack[current].vars {
            var.is_captured = true;
        }
    }

    /// Whether the current position in the instruction stream can be reached.
    ///
    /// A walk over the control-flow graph, using labels as instruction indices.
    /// The reference does the same thing to decide whether an implicit
    /// `return_undef` is needed.
    fn end_is_reachable(&self) -> PResult<bool> {
        let state = self.cur();
        Ok(reachable_instructions(state, state.insns.len())?[state.insns.len()])
    }

    /// Resolve and assemble the function on top of the compiler stack, then pop
    /// it.
    fn finish_current(&mut self) -> PResult<CompiledFunction> {
        self.provide_param_arguments()?;
        self.provide_arguments()?;
        self.provide_this_local()?;
        self.provide_new_target_local()?;
        self.provide_home_object_local()?;
        self.provide_active_func_local()?;
        self.provide_self_name()?;
        self.materialize_eval_sites()?;
        self.forward_eval_captures()?;
        self.capture_everything_for_eval();
        let (mut resolved, resolved_pos) = resolve(&mut self.stack)?;
        // Captured bindings need a reference cell; the count goes in the header so
        // the runtime knows how many cells to allocate on entry.
        let current = self.stack.len() - 1;
        let captured = self.stack[current]
            .args
            .iter()
            .filter(|a| a.is_captured)
            .count()
            + self.stack[current]
                .vars
                .iter()
                .filter(|v| v.is_captured)
                .count();
        self.stack[current].var_ref_count = captured as u32;
        // The scope chain is only final now that every binding is known.
        rebuild_scope_chain(&mut self.stack[current])?;
        let (code, stack_size, positions) =
            assemble(&mut resolved, &resolved_pos, &mut self.stack[current])?;
        let _ = &mut resolved;
        let mut state = self.stack.pop().expect("a function is being compiled");
        Ok(CompiledFunction {
            name: state.name,
            kind: state.kind,
            strict: state.strict,
            is_derived_constructor: matches!(state.ctor_kind, CtorKind::Derived),
            // `is_script`/`is_module` are set only on the outermost function, which is
            // exactly the "script, eval or module body" the flag names.
            is_script_body: state.is_script || state.is_module,
            is_arrow: state.is_arrow,
            new_target_allowed: state.new_target_allowed,
            super_allowed: state.super_allowed,
            super_call_allowed: state.super_call_allowed,
            has_parameter_expressions: state.has_parameter_expressions,
            simple_parameter_list: state.simple_parameter_list,
            body_start: state.body_start,
            args: state.args,
            defined_args: state.defined_args,
            vars: state.vars,
            closure_vars: state.closure_vars,
            cpool: state.cpool,
            atoms: state.atoms,
            code,
            stack_size,
            var_ref_count: state.var_ref_count,
            positions,
            source: self.function_source(state.span, state.line, state.column)?,
            line: state.line,
            column: state.column,
            filename: None,
            eval_sites: state.eval_sites,
            module: state.module.take().map(Box::new),
        })
    }
}

/// Assign each binding a scope level and rebuild the scope chains.
///
/// Levels are numbered in the order the blocks appear, with 0 reserved for the
/// function scope where `var` and hoisted functions live. Every binding outside
/// level 0 gets a `scope_next` link to the next binding visible from the same
/// point, so walking a block's chain enumerates exactly the bindings live there.
///
/// The links cannot be filled in while hoisting: `{ let a } let b` needs `a` to
/// point at `b`, which is declared later in the source but earlier in the chain.
fn rebuild_scope_chain(state: &mut FnState) -> PResult<()> {
    // Block key -> level. Level 0 is the function scope, keyed by the sentinel so a
    // real block that happens to start at offset zero keeps its own level instead of
    // being merged into the function scope.
    let mut levels: Vec<u64> = crate::alloc::tvec![FUNCTION_SCOPE];
    // Parent keys by level, filled alongside `levels`; the parents are resolved to
    // levels once every block is registered.
    let mut parent_keys: Vec<u64> = crate::alloc::tvec![FUNCTION_SCOPE];
    let mut level_by_key: HashMap<u64, usize> =
        crate::alloc::try_map_with_capacity(state.blocks.len() + 1)?;
    crate::alloc::try_map_insert(&mut level_by_key, FUNCTION_SCOPE, 0)?;
    for block in &state.blocks {
        if !level_by_key.contains_key(&block.key) {
            let level = levels.len();
            crate::alloc::try_map_insert(&mut level_by_key, block.key, level)?;
            crate::alloc::try_push(&mut levels, block.key)?;
            crate::alloc::try_push(&mut parent_keys, block.parent)?;
        }
    }
    let level_of = |key: u64| -> usize { level_by_key.get(&key).copied().unwrap_or(0) };
    let parent_level = |level: usize| -> usize {
        if level == 0 {
            return 0;
        }
        level_of(parent_keys.get(level).copied().unwrap_or(FUNCTION_SCOPE))
    };

    // Own bindings per level, in declaration order.
    let mut own: Vec<Vec<usize>> = crate::alloc::tvec![Vec::new(); levels.len()];
    let mut keys: Vec<u64> = Vec::new();
    for index in 0..state.vars.len() {
        let key = state
            .var_block
            .get(index)
            .copied()
            .unwrap_or(FUNCTION_SCOPE);
        crate::alloc::try_push(&mut keys, key)?;
    }
    for (index, key) in keys.into_iter().enumerate() {
        // The parameter scope is not a block: it is a level of its own with no parent,
        // assigned below. Letting it land in level 0 would chain the body's bindings onto
        // it, which the reference does not do — the two environments are siblings.
        if key == PARAM_SCOPE {
            continue;
        }
        let level = level_of(key);
        state.vars[index].scope_level = level as u32;
        // A `catch` parameter is part of the runtime scope chain even though it is
        // not lexical: the handler's own bindings chain on to it, which is why the
        // reference prints `let y [next:1]` with `e` at 1.
        if state.vars[index].is_lexical || state.vars[index].kind == crate::bytecode::VarKind::Catch
        {
            crate::alloc::try_push(&mut own[level], index)?;
        }
    }

    // A scope's chain is its own bindings in reverse declaration order followed
    // by the enclosing scope's chain.
    let mut head = crate::alloc::tvec![-1i32; levels.len()];
    for level in 0..levels.len() {
        let inherited = if level == 0 {
            -1
        } else {
            head[parent_level(level)]
        };
        let mut chain: Vec<usize> = Vec::new();
        for index in own[level].iter().rev() {
            crate::alloc::try_push(&mut chain, *index)?;
        }
        head[level] = chain.first().map_or(inherited, |first| *first as i32);
        for (position, &index) in chain.iter().enumerate() {
            let next = chain
                .get(position + 1)
                .map_or(inherited, |next| *next as i32);
            state.vars[index].scope_next = if next < 0 { None } else { Some(next) };
        }
    }
    state.block_heads = head;

    // The parameter list is a scope of its own, and it has no parent: the reference pops
    // it before the body exists, so its chain ends in `ARG_SCOPE_END` (`-2`) rather than
    // the `-1` a block uses. A level past every real block keeps it out of the walk above
    // — nothing but the dump reads it — and the links run newest-to-oldest through the
    // bindings themselves, which is the order `set_loc_uninitialized` walks.
    let param_level = levels.len() as u32;
    let mut previous: Option<usize> = None;
    for index in 0..state.vars.len() {
        if state.var_block.get(index).copied() != Some(PARAM_SCOPE) || !state.vars[index].is_lexical
        {
            continue;
        }
        state.vars[index].scope_level = param_level;
        state.vars[index].scope_next = Some(previous.map_or(-2, |previous| previous as i32));
        previous = Some(index);
    }
    Ok(())
}

/// This is where names become slots and where the temporal dead zone shows up in
/// the instruction stream: a read of a `let`/`const` binding compiles to
/// `get_loc_check`, which throws if the binding is still uninitialised.
///
/// The peephole pass from the reference implementation is applied at the end,
/// for the same reason it is applied to resolved bytecode there: the patterns are
/// stated in terms of `put_loc`/`set_loc` pairs, which only exist after
/// resolution. Deleted instructions stay in the list as `None` so that label
/// indices remain valid; [`Assembler`] maps them to byte offsets.
/// A resolved instruction and the source position it came from.
type ResolvedInsn = Option<(Opcode, Vec<Op>)>;

/// A resolved instruction paired with its position, which is what `assemble` consumes.
type PositionedInsn = (Opcode, Vec<Op>);

fn resolve(stack: &mut [FnState]) -> PResult<(Vec<ResolvedInsn>, Vec<Option<Position>>)> {
    let current = stack.len() - 1;
    // Dead-code elimination, on the symbolic form where labels are still
    // instruction indices. A `break` inside a loop leaves the trailing `goto`
    // unreachable, and a `return` leaves everything after it unreachable; the
    // reference drops both. Doing it here means the emitter never has to think
    // about reachability.
    strip_empty_gosubs(stack, current)?;
    eliminate_dead_code(stack, current)?;
    let insns = std::mem::take(&mut stack[current].insns);
    // One entry per instruction, carried alongside: `insn_pos` is index-aligned with
    // `insns`, and every arm below pushes exactly one instruction, so the positions
    // stay aligned with `out`.
    let positions = std::mem::take(&mut stack[current].insn_pos);
    let mut out: Vec<Option<(Opcode, Vec<Op>)>> = crate::alloc::try_vec_with_capacity(insns.len())?;
    let mut out_pos: Vec<Option<Position>> = crate::alloc::try_vec_with_capacity(insns.len())?;
    for (index, insn) in insns.iter().enumerate() {
        let pos = positions.get(index).copied().flatten();
        crate::alloc::try_push(&mut out_pos, pos)?;
        match insn {
            Insn::Fixed { op, operands } => {
                let operands =
                    crate::alloc::try_collect_result(operands.iter().map(
                        |operand| match operand {
                            Op::Atom(atom) => {
                                let atom = atom.try_clone()?;
                                Ok(Op::AtomId(intern_atom_value(&mut stack[current], atom)?))
                            }
                            other => other.try_clone(),
                        },
                    ))?;
                crate::alloc::try_push(&mut out, Some((*op, operands)))?;
            }
            Insn::Var {
                action,
                name,
                block,
                in_params,
            } => {
                // Both reads and writes in the parameter list address the parameter
                // scope. That is what puts the list in the temporal dead zone — a read of
                // a later parameter is `get_loc_check` on an uninitialised slot — and it
                // is also what keeps an assignment made inside a default away from the
                // body, which sees a separate environment.
                let slot = resolve_slot(stack, current, name, *block, *in_params)?;
                // A store to the name of a named function expression is special: the
                // reference drops it in sloppy mode and throws in strict mode, because
                // the binding is immutable but only *checked* when the body is strict.
                // The same rule applies when the name is reached through a closure:
                // `var f = function myfunc() { (() => { myfunc = 1 })() }` has to drop
                // the store in the arrow too, not just in the function that owns the
                // binding. Reaching the owner means walking the chain of closure
                // entries, which is what `self_name_binding` does.
                let self_name = if matches!(action, VarAction::Put | VarAction::Set) {
                    // A local of this function is the common case and needs no
                    // chain walk; only an access that resolves elsewhere can be
                    // pointing at an enclosing function's name binding.
                    if let Slot::Loc(index) = slot {
                        stack[current]
                            .vars
                            .get(index as usize)
                            .filter(|var| var.kind == VarKind::FunctionName)
                            .map(|var| var.is_const)
                    } else {
                        self_name_binding(stack, current, name, *block)?
                    }
                } else {
                    None
                };
                if let Some(is_const) = self_name {
                    crate::alloc::try_push(
                        &mut out,
                        Some(if is_const {
                            (
                                Opcode::ThrowError,
                                crate::alloc::tvec![
                                    Op::AtomId(intern_atom(&mut stack[current], name)?),
                                    Op::Int(0),
                                ],
                            )
                        } else {
                            (Opcode::Drop, Vec::new())
                        }),
                    )?;
                    continue;
                }
                if *action == VarAction::MakeRef {
                    // A reference to a *local* has to keep working after the enclosing
                    // frame is gone, and `get_ref_value` reads a cell — so the binding is
                    // forced into one, exactly as the reference implementation's
                    // `capture_var` does. Only an access that a direct `eval` in the same
                    // function can shadow ever asks for this, so the cost is confined to
                    // functions that contain one.
                    match slot {
                        Slot::Loc(index) => {
                            if let Some(var) = stack[current].vars.get_mut(index as usize) {
                                var.is_captured = true;
                            }
                        }
                        Slot::Arg(index) => {
                            if let Some(arg) = stack[current].args.get_mut(index as usize) {
                                arg.is_captured = true;
                            }
                        }
                        _ => {}
                    }
                }
                let (opcode, mut operands) = variable_instruction(stack, current, *action, slot)?;
                if *action == VarAction::MakeRef {
                    // Operand 0 is the placeholder `variable_instruction` could not fill
                    // in; the name is in hand here, and it has to be *interned* — this arm
                    // bypasses `Insn::Fixed`, which is where `Op::Atom` normally becomes an
                    // `Op::AtomId`.
                    operands[0] = Op::AtomId(intern_atom(&mut stack[current], name)?);
                }
                crate::alloc::try_push(&mut out, Some((opcode, operands)))?;
            }
            Insn::CloseCaptured { name, block } => {
                // The block matters: a loop variable is scoped to the `for` head's own
                // block, so resolving it against block 0 would miss it entirely and
                // silently emit nothing.
                let slot = resolve_slot(stack, current, name, *block, false)?;
                // Only a local with a reference cell has anything to close. A global
                // or a never-captured local resolves to no instruction at all, which
                // keeps the bytecode identical to the reference's.
                if let Slot::Loc(index) = slot
                    && stack[current]
                        .vars
                        .get(index as usize)
                        .is_some_and(|v| v.is_captured)
                {
                    crate::alloc::try_push(
                        &mut out,
                        Some((Opcode::CloseLoc, crate::alloc::tvec![Op::Slot(slot)])),
                    )?;
                } else {
                    crate::alloc::try_push(&mut out, None)?;
                }
            }
            Insn::DeleteVar { name, block } => {
                // A binding — a local, an argument, or a declared global — cannot be
                // deleted, and the reference encodes that as a constant `push_false`.
                // Only an implicit global needs the runtime lookup.
                // `GlobalDecl` counts: a script-level `var` is a property of the global
                // object and the delete is answered there (non-configurable, so `false`),
                // but a `var` an `eval` created lives in the caller's `LocalVars` and *is*
                // deletable (§19.2.1.3 creates it with `deletable = true`). Emitting a
                // constant `false` decided that at compile time and made
                // `eval("var x; delete x")` answer `false`
                // (`eval-code/direct/var-env-var-init-local-new-delete`).
                if matches!(
                    resolve_slot(stack, current, name, *block, false)?,
                    Slot::Global(_) | Slot::GlobalDecl(_)
                ) {
                    let atom = intern_atom(&mut stack[current], name)?;
                    crate::alloc::try_push(
                        &mut out,
                        Some((Opcode::DeleteVar, crate::alloc::tvec![Op::AtomId(atom)])),
                    )?;
                } else {
                    crate::alloc::try_push(&mut out, Some((Opcode::PushFalse, Vec::new())))?;
                }
            }
            Insn::Dead => crate::alloc::try_push(&mut out, None)?,
        }
    }
    // Which label (if any) sits on each instruction, so the jump patterns can
    // tell whether they would cross a jump target.
    let mut label_at: Vec<Option<u32>> = crate::alloc::tvec![None; out.len() + 1];
    for (id, placed) in stack[current].labels.iter().enumerate() {
        if let Some(index) = *placed
            && index < label_at.len()
            && label_at[index].is_none()
        {
            label_at[index] = Some(id as u32);
        }
    }
    if std::env::var_os("QJS_DEBUG").is_some() {
        eprintln!("--- peephole entry ---");
        for (i, e) in out.iter().enumerate() {
            eprintln!("{i}: {e:?}");
        }
        eprintln!("label_at: {label_at:?}");
    }
    peephole(&mut out, &label_at, &stack[current].labels)?;
    Ok((out, out_pos))
}

/// Find where `name` lives, capturing it in an enclosing function when needed.
///
/// The search runs outward through the enclosing functions' states, which are
/// still on the compiler stack while a nested function is resolved. Finding the
/// name in an enclosing function is what creates a closure reference, and every
/// function in between has to forward it — a function can only reach its own
/// parent's frame.
///
/// A name declared nowhere is a global. The reference does *not* look it up by
/// name from the inner function: the top-level function gets one `[global]`
/// entry and every nested function gets a `[global_ref<n>]` pointing at its
/// parent's entry, which is why `function f(){ g(); }` shows `[global_ref0]`
/// rather than `[global]`.
/// The lexical blocks enclosing `block`, innermost first.
fn block_chain(state: &FnState, block: u64) -> PResult<Vec<u64>> {
    let mut chain = Vec::new();
    let mut current = Some(block);
    while let Some(key) = current {
        // `NO_PARENT` is not a block, so the walk ends here. Stopping on the sentinel
        // explicitly (rather than on "no block with this key") is what keeps a block
        // that happens to sit at offset zero from being mistaken for the terminator.
        if key == NO_PARENT || chain.contains(&key) {
            break;
        }
        crate::alloc::try_push(&mut chain, key)?;
        current = state.blocks.iter().find(|b| b.key == key).map(|b| b.parent);
    }
    Ok(chain)
}

/// The `const`-ness of a named function expression's own name, if `name` resolves to one.
///
/// The binding may be several functions away: an arrow nested in `function myfunc`
/// reaches `myfunc` through a chain of closure entries, so finding out *what* it names
/// means following `Ref` entries down and then reading the owning function's var table.
fn self_name_binding(
    stack: &[FnState],
    current: usize,
    name: &str,
    block: u64,
) -> PResult<Option<bool>> {
    let Some(state) = stack.get(current) else {
        return Ok(None);
    };
    // A parameter shadows everything and is never a function-expression name.
    if state.args.iter().any(|arg| arg.name == name) {
        return Ok(None);
    }
    // A local of this very function: the answer is in its var table.
    if let Some(index) = local_slot_index(state, name, block)? {
        let Some(var) = state.vars.get(index) else {
            return Ok(None);
        };
        return Ok((var.kind == VarKind::FunctionName).then_some(var.is_const));
    }
    // Otherwise the name lives further out, and the closure entry says how to get
    // there. `Local` names the owner's slot directly; `Ref` names the next level's
    // closure entry, so the walk continues downwards.
    let mut level = current;
    let Some(mut index) = state
        .closure_vars
        .iter()
        .position(|closure| closure.name == name)
    else {
        return Ok(None);
    };
    loop {
        let Some(state) = stack.get(level) else {
            return Ok(None);
        };
        let Some(closure) = state.closure_vars.get(index) else {
            return Ok(None);
        };
        match closure.closure_type {
            ClosureType::Local => {
                let Some(owner) = level.checked_sub(1).and_then(|level| stack.get(level)) else {
                    return Ok(None);
                };
                let Some(var) = owner.vars.get(closure.var_idx as usize) else {
                    return Ok(None);
                };
                return Ok((var.kind == VarKind::FunctionName).then_some(var.is_const));
            }
            ClosureType::Arg => return Ok(None),
            ClosureType::Ref => {
                level -= 1;
                index = closure.var_idx as usize;
            }
            // A global is never a function-expression name.
            ClosureType::Global
            | ClosureType::GlobalDecl
            | ClosureType::GlobalRef
            | ClosureType::ModuleDecl
            | ClosureType::ModuleImport => return Ok(None),
        }
    }
}

/// The index of `name`'s binding in `state`, looked up the way [`resolve_slot`] does.
fn local_slot_index(state: &FnState, name: &str, block: u64) -> PResult<Option<usize>> {
    Ok(block_chain(state, block)?.into_iter().find_map(|scope| {
        state.vars.iter().enumerate().find_map(|(index, var)| {
            (var.name == name && state.var_block.get(index).copied() == Some(scope))
                .then_some(index)
        })
    }))
}

/// Declare `name` as a binding of `state`'s parameter scope, returning its slot.
fn declare_param_var_at(state: &mut FnState, name: &str) -> PResult<u32> {
    if let Some(index) = state.vars.iter().enumerate().position(|(index, var)| {
        var.name == name && state.var_block.get(index).copied() == Some(PARAM_SCOPE)
    }) {
        return Ok(index as u32);
    }
    crate::alloc::try_push(&mut state.var_block, PARAM_SCOPE)?;
    crate::alloc::try_push(&mut state.vars, VarDef::var(name))?;
    Ok(state.vars.len() as u32 - 1)
}

/// The name a parameter binds straight from its argument slot, if it has one.
///
/// A plain name does — with or without a default, and with or without `...`. Everything
/// else is a pattern, which takes an anonymous slot for the parameter list to unpick; the
/// reference names the argument in the first case and leaves it `<null>` in the second,
/// so both the dump and the closures that capture the argument depend on this.
fn simple_parameter(param: &Pattern) -> Option<&Ident> {
    match &param.kind {
        PatternKind::Ident(name) => Some(name),
        PatternKind::Assign { target, .. } => match &target.kind {
            PatternKind::Ident(name) => Some(name),
            _ => None,
        },
        PatternKind::Rest(inner) => match &inner.kind {
            PatternKind::Ident(name) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

/// The pattern a parameter list has to unpick, if `index` is one of them.
fn prologue_pattern(prologue: &[(usize, Pattern)], index: usize) -> Option<&Pattern> {
    prologue
        .iter()
        .find(|(at, _)| *at == index)
        .map(|(_, pattern)| pattern)
}

fn pattern_has_default(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Assign { .. } => true,
        PatternKind::Rest(inner) => pattern_has_default(inner),
        PatternKind::Array { elements, rest } => {
            elements.iter().flatten().any(element_has_default)
                || rest.as_deref().is_some_and(rest_has_default)
        }
        PatternKind::Object { properties, rest } => {
            properties.iter().flatten().any(element_has_default)
                || rest.as_deref().is_some_and(rest_has_default)
        }
        _ => false,
    }
}

fn element_has_default(element: &PatternElement) -> bool {
    match element {
        PatternElement::Pattern(pattern) => pattern_has_default(pattern),
        PatternElement::Property { value, .. } => pattern_has_default(value),
    }
}

fn rest_has_default(rest: &RestElement) -> bool {
    match rest {
        RestElement::Pattern(pattern) => pattern_has_default(pattern),
        RestElement::Member(_) => false,
    }
}

/// Whether a function-scope binding is visible to the parameter list.
///
/// The parameter list runs before the body, so the body's `var`s and function
/// declarations do not exist yet — a name that only the body declares has to resolve
/// outward instead. What *does* exist by then is the compiler's own prologue: the
/// self-name of a named function expression (bound by `special_object 2` before anything
/// else), `this` and `new.target`. Those stay visible, which is what makes
/// `function f(a = this)` and `var f = function f(a = f)` work.
///
/// `arguments` is handled separately, as a binding of the parameter scope itself: with
/// parameter expressions the reference creates two of them, and the one the parameter
/// list sees is not the one the body sees (`function f(a = eval("var arguments = 1"))`).
fn visible_in_params(var: &VarDef) -> bool {
    var.kind == VarKind::FunctionName || var.name == "this" || var.name == "new.target"
}

fn resolve_slot(
    stack: &mut [FnState],
    current: usize,
    name: &str,
    block: u64,
    in_params: bool,
) -> PResult<Slot> {
    // The parameter list's own bindings. They are consulted first because they shadow
    // the argument slots they were copied from: `function f(a = 1, p = () => a)` keeps
    // `a` in the parameter scope, so a closure made there reads the parameter even after
    // the body assigns to its own `a`.
    if in_params
        && let Some(index) = stack[current]
            .vars
            .iter()
            .enumerate()
            .position(|(index, var)| {
                var.name == name
                    && stack[current].var_block.get(index).copied() == Some(PARAM_SCOPE)
            })
    {
        return Ok(Slot::Loc(index as u32));
    }
    // A name can be bound more than once: two `catch` parameters in nested
    // handlers are two slots. The binding that wins is the one whose scope encloses
    // the access, and among those the innermost — so the blocks are walked outward
    // and the first binding found on the way is the one that counts. A binding in
    // no block (`var`) is reachable from anywhere, which is why the function scope
    // is the end of the walk.
    //
    // The block walk comes *before* the argument slots, because a block may shadow a
    // parameter: `function f(a){ { let a = 2 } }` writes the inner `a`, and the argument
    // slot is only the answer once nothing nearer claims the name.
    let chain = block_chain(&stack[current], block)?;
    for scope in &chain {
        let found = stack[current]
            .vars
            .iter()
            .enumerate()
            .find(|(index, var)| {
                var.name == name && stack[current].var_block.get(*index).copied() == Some(*scope)
            })
            .map(|(index, _)| index);
        if let Some(index) = found {
            return Ok(Slot::Loc(index as u32));
        }
    }
    // A parameter, which is neither block-scoped nor a plain function-scope `var`: it has
    // its own slot, and `var` of the same name in the body is the same binding.
    if let Some(index) = stack[current].args.iter().position(|a| a.name == name) {
        return Ok(Slot::Arg(index as u32));
    }
    // Function-scope bindings — `var` and function declarations — are recorded with
    // the sentinel block `0`, which no real scope uses, so the walk above cannot see
    // them. They are reachable from anywhere in the function, which is exactly what
    // the sentinel means.
    //
    // This pass is *only* for those. A lexical binding has to be found through the
    // chain or not at all, and looking a name up without its block is precisely how
    // `var x = 1; { let x = 2; } x` used to see the inner `x`, and how a `let` in a
    // block leaked out of it.
    let function_scoped = stack[current]
        .vars
        .iter()
        .enumerate()
        .find(|(index, var)| {
            var.name == name
                && stack[current].var_block.get(*index).copied() == Some(FUNCTION_SCOPE)
                && (!in_params || visible_in_params(var))
        })
        .map(|(index, _)| index);
    if let Some(index) = function_scoped {
        return Ok(Slot::Loc(index as u32));
    }
    if let Some(index) = stack[current]
        .closure_vars
        .iter()
        .position(|c| c.name == name)
    {
        return Ok(slot_for_closure(
            &stack[current].closure_vars[index],
            index as u32,
        ));
    }

    for owner in (0..current).rev() {
        // The nested function was created inside one of this frame's blocks, and the
        // outermost visible binding is the innermost block on that chain — not whatever
        // comes first in the variable table. `function f(){ class S{} }` has two `S`
        // bindings: the `let S` inside `f` and the `const S` inside the class body, and
        // the class body is the one a method may see.
        let entry = stack
            .get(owner + 1)
            .map(|s| s.created_in_block)
            .unwrap_or(0);
        // A function born in a parameter list sees that list's bindings and **not** the
        // body's: the body block did not exist when the defaults ran, so its `let`/`const`
        // are not in the environment the closure captured (§10.2.1.3 builds the body's
        // bindings only after the parameters are bound). The chain is cut at the body, so
        // `(p = 0, q = () => arguments) => { let arguments = "local" }` makes `q()` read the
        // parameter environment (`eval-code/direct/arrow-fn-body-cntns-arguments-…`).
        let created_in_params = stack
            .get(owner + 1)
            .is_some_and(|child| child.created_in_params);
        let mut visible_blocks = block_chain(&stack[owner], entry)?;
        if created_in_params {
            let body = stack[owner].body_block;
            visible_blocks.retain(|block| *block != body);
        }
        let lexical = visible_blocks
            .iter()
            .copied()
            .into_iter()
            .find_map(|scope| {
                stack[owner]
                    .vars
                    .iter()
                    .enumerate()
                    .find(|(index, var)| {
                        var.name == name
                            && stack[owner].var_block.get(*index).copied() == Some(scope)
                    })
                    .map(|(index, _)| index)
            });
        // A function born in a parameter list sees that list's bindings, not the body's:
        // the parameter scope is the environment it was created in.
        let in_param_scope = stack
            .get(owner + 1)
            .is_some_and(|child| child.created_in_params)
            .then(|| {
                stack[owner]
                    .vars
                    .iter()
                    .enumerate()
                    .position(|(index, var)| {
                        var.name == name
                            && stack[owner].var_block.get(index).copied() == Some(PARAM_SCOPE)
                    })
            })
            .flatten();
        let found = if let Some(index) = in_param_scope {
            let var = &stack[owner].vars[index];
            Some(Found::Local(
                ClosureType::Local,
                index as u32,
                var.is_const,
                var.needs_check(),
            ))
        } else if let Some(index) = stack[owner].args.iter().position(|a| a.name == name) {
            Some(Found::Local(ClosureType::Arg, index as u32, false, false))
        } else if let Some(index) = lexical {
            let var = &stack[owner].vars[index];
            Some(Found::Local(
                ClosureType::Local,
                index as u32,
                var.is_const,
                var.needs_check(),
            ))
        } else if let Some(index) = stack[owner]
            .vars
            .iter()
            .enumerate()
            .find_map(|(index, var)| {
                // A function created inside a parameter list must not see the body of the
                // function it was born in; see [`FnState::created_in_params`].
                let hidden = stack
                    .get(owner + 1)
                    .is_some_and(|child| child.created_in_params);
                // Only a binding this frame can actually see: the function scope, or a
                // block the creating function was born inside.
                //
                // This pass exists for the `var` and function declarations the block walk
                // above cannot see — they carry the `FUNCTION_SCOPE` sentinel rather than a
                // block key — and for a block whose key is not yet on the chain, which is
                // how a class name is reachable from its own heritage expression. What it
                // must **not** do is match any same-named binding regardless of scope:
                // that made every `let` in an enclosing function visible from outside its
                // block, so `var x; var p = () => x; { let x = 1 } p()` answered the block's
                // value. That is the whole `scope-lex-open` family.
                let visible = match stack[owner].var_block.get(index).copied() {
                    Some(FUNCTION_SCOPE) => true,
                    Some(block) => visible_blocks.contains(&block),
                    None => false,
                };
                (var.name == name && visible && (!hidden || visible_in_params(var)))
                    .then_some(index)
            })
        {
            let var = &stack[owner].vars[index];
            Some(Found::Local(
                ClosureType::Local,
                index as u32,
                var.is_const,
                var.needs_check(),
            ))
        } else if stack[owner].self_name.as_deref() == Some(name) {
            // A named function expression's own name. The reference declares it here,
            // on the first lookup that fails, rather than up front — and that is what
            // makes it reachable from a *nested* function: the nested lookup is what
            // walks out and creates the binding. A direct reference in the body is
            // caught the same way, which is why `provide_self_name` only has to add
            // the prologue.
            let strict = stack[owner].strict;
            crate::alloc::try_push(&mut stack[owner].var_block, FUNCTION_SCOPE)?;
            crate::alloc::try_push(
                &mut stack[owner].vars,
                VarDef {
                    kind: VarKind::FunctionName,
                    // In strict mode the name is immutable, so a store raises; sloppy
                    // mode drops the store instead (see `variable_instruction`).
                    is_const: strict,
                    ..VarDef::var(name)
                },
            )?;
            let index = stack[owner].vars.len() as u32 - 1;
            Some(Found::Local(ClosureType::Local, index, strict, false))
        } else if let Some(index) = stack[owner]
            .closure_vars
            .iter()
            .position(|c| c.name == name)
        {
            let closure = &stack[owner].closure_vars[index];
            Some(match closure.closure_type {
                // `GlobalRef` belongs here too: it is a *global* reached through this
                // frame's reference table, so treating it as a `Ref` to a local cell makes
                // the reader look for a cell no frame ever fills. That is how a second
                // function using `eval` in its parameter list read `undefined` after a
                // sibling had already made `eval` a closure entry.
                ClosureType::Global | ClosureType::GlobalDecl | ClosureType::GlobalRef => {
                    Found::Global(index as u32)
                }
                // A module variable is a cell in the *module's* environment, which is
                // the module body's parent as far as a nested function is concerned — so
                // it is captured as a plain reference, not looked up as a global.
                ClosureType::ModuleDecl | ClosureType::ModuleImport => Found::Local(
                    ClosureType::Ref,
                    index as u32,
                    closure.is_const,
                    closure.is_lexical,
                ),
                _ => Found::Local(
                    ClosureType::Ref,
                    index as u32,
                    closure.is_const,
                    closure.is_lexical,
                ),
            })
        } else {
            None
        };
        let Some(found) = found else { continue };

        let (is_const, is_lexical) = match found {
            Found::Local(_, _, is_const, is_lexical) => (is_const, is_lexical),
            Found::Global(_) => (false, false),
        };
        // Mark the owner's binding as captured so it moves into a reference cell.
        if let Found::Local(ClosureType::Arg | ClosureType::Local, index, _, _) = found {
            let slot = match found {
                Found::Local(ClosureType::Arg, _, _, _) => &mut stack[owner].args[index as usize],
                _ => &mut stack[owner].vars[index as usize],
            };
            slot.is_captured = true;
        }
        // Forward the reference through every function in between.
        let mut previous = match found {
            Found::Local(kind, index, _, _) => (kind, index),
            Found::Global(index) => (ClosureType::Global, index),
        };
        for level in owner + 1..=current {
            let kind = match (previous.0, level) {
                // A global stays a global at *every* level. Without `GlobalRef` in
                // this arm the second nested function over the same global got a
                // `Ref` to a cell no frame ever held, so the innermost closure read
                // `undefined` — which is how a two-deep getter lost its outer
                // variable.
                (ClosureType::Global | ClosureType::GlobalDecl | ClosureType::GlobalRef, _) => {
                    ClosureType::GlobalRef
                }
                (ClosureType::Arg | ClosureType::Local, level) if level == owner + 1 => previous.0,
                _ => ClosureType::Ref,
            };
            let index = ensure_closure(stack, level, name, is_const, is_lexical, kind, previous.1)?;
            previous = (kind, index);
        }
        let index = previous.1;
        return Ok(slot_for_closure(
            &stack[current].closure_vars[index as usize],
            index,
        ));
    }

    // Declared nowhere: a dynamic global lookup, which sloppy mode may satisfy by
    // creating a property. The top-level function holds the entry.
    let mut previous = (
        ClosureType::Global,
        ensure_closure(stack, 0, name, false, false, ClosureType::Global, 0)?,
    );
    for level in 1..=current {
        let index = ensure_closure(
            stack,
            level,
            name,
            false,
            false,
            ClosureType::GlobalRef,
            previous.1,
        )?;
        previous = (ClosureType::GlobalRef, index);
    }
    Ok(Slot::Global(previous.1))
}

/// What an outward search turned up.
#[derive(Debug, Clone, Copy)]
enum Found {
    /// A binding in an enclosing function, reachable through a closure of this
    /// type, with its const/lexical flags.
    Local(ClosureType, u32, bool, bool),
    /// A global, reached through the enclosing function's closure entry.
    Global(u32),
}

/// Add a closure entry to `level` if it is not there yet.
fn ensure_closure(
    stack: &mut [FnState],
    level: usize,
    name: &str,
    is_const: bool,
    is_lexical: bool,
    closure_type: ClosureType,
    var_idx: u32,
) -> PResult<u32> {
    if let Some(index) = stack[level]
        .closure_vars
        .iter()
        .position(|c| c.name == name)
    {
        return Ok(index as u32);
    }
    crate::alloc::try_push(
        &mut stack[level].closure_vars,
        ClosureVar {
            name: crate::alloc::try_string(name)?,
            is_const,
            is_lexical,
            // Only a declaration in the script's own scope can be one, and that path records
            // it directly (`declare_global`); a capture of it forwards the name, not the kind.
            is_function_decl: false,
            closure_type,
            var_idx: var_idx as u16,
        },
    )?;
    Ok(stack[level].closure_vars.len() as u32 - 1)
}

fn slot_for_closure(closure: &ClosureVar, index: u32) -> Slot {
    match closure.closure_type {
        // A `global_ref` only says *how* the binding is found (through the
        // parent's closure table); the access itself is an ordinary global one.
        ClosureType::Global | ClosureType::GlobalRef => Slot::Global(index),
        ClosureType::GlobalDecl => Slot::GlobalDecl(index),
        // A module variable is a real cell in the module's environment, so it is reached
        // exactly like a captured local — the host, not the global object, is what fills
        // the slot.
        ClosureType::ModuleDecl | ClosureType::ModuleImport => Slot::VarRef(index),
        _ => Slot::VarRef(index),
    }
}

/// Pick the opcode for one variable access.
///
/// The `_check` variants are what enforce the temporal dead zone. They are used
/// for every access to a `let`/`const` binding except its own initialisation —
/// which is exactly the operation that takes the binding out of the dead zone.
fn variable_instruction(
    stack: &[FnState],
    current: usize,
    action: VarAction,
    slot: Slot,
) -> PResult<(Opcode, Vec<Op>)> {
    let lexical = match slot {
        Slot::Loc(index) => stack[current]
            .vars
            .get(index as usize)
            .is_some_and(|v| v.needs_check()),
        Slot::VarRef(index) => stack[current]
            .closure_vars
            .get(index as usize)
            .is_some_and(|c| c.is_lexical),
        _ => false,
    };
    let operand = crate::alloc::tvec![Op::Slot(slot)];
    // `make_*_ref` carries the name as well as the slot: the reference's runtime resolution
    // consults the names a direct `eval` has declared in this frame, which is a by-name
    // question, so the atom cannot be dropped. `variable_instruction` never sees the name, so
    // the caller patches operand 0 in (see `Compiler::emit_var`).
    //
    // Operand 1 is a *bare* slot index, not an `Op::Slot`: the opcode already says which
    // table it counts in, and `OpFormat::AtomU16`'s second operand is written by the plain
    // `u16` encoder, which an `Op::Slot` would silently skip — leaving the instruction two
    // bytes short and the whole stream desynchronised.
    let ref_slot = match slot {
        Slot::Arg(index)
        | Slot::Loc(index)
        | Slot::VarRef(index)
        | Slot::Global(index)
        | Slot::GlobalDecl(index) => index,
    };
    let ref_operand = crate::alloc::tvec![Op::AtomId(0), Op::Int(ref_slot as i32)];
    Ok(match (action, slot) {
        (VarAction::Get, Slot::Loc(index)) => (
            if lexical {
                Opcode::GetLocCheck
            } else {
                Opcode::GetLoc
            },
            crate::alloc::tvec![Op::Slot(Slot::Loc(index))],
        ),
        (VarAction::Get, Slot::Arg(index)) => (
            Opcode::GetArg,
            crate::alloc::tvec![Op::Slot(Slot::Arg(index))],
        ),
        (VarAction::Get, Slot::VarRef(index)) => (
            if lexical {
                Opcode::GetVarRefCheck
            } else {
                Opcode::GetVarRef
            },
            crate::alloc::tvec![Op::Slot(Slot::VarRef(index))],
        ),
        (VarAction::Get, Slot::Global(_)) => (Opcode::GetVar, operand),
        (VarAction::Get, Slot::GlobalDecl(_)) => (Opcode::GetVar, operand),
        // `typeof x` is a *reading* of `x` (§13.5.3 evaluates the operand as a Reference and
        // then `GetValue`s it), so a lexical binding still has its dead zone checked. Only
        // the *unresolvable* case is different: `typeof undeclared` answers `"undefined"`
        // instead of throwing, and that is what `GetVarUndef` is for. Skipping the check for
        // every slot made `typeof x; let x;` print `"undefined"` where the spec requires a
        // `ReferenceError`.
        (VarAction::GetUndef, Slot::Loc(index)) => (
            if lexical {
                Opcode::GetLocCheck
            } else {
                Opcode::GetLoc
            },
            crate::alloc::tvec![Op::Slot(Slot::Loc(index))],
        ),
        (VarAction::GetUndef, Slot::Arg(_)) => (Opcode::GetArg, operand),
        (VarAction::GetUndef, Slot::VarRef(index)) => (
            if lexical {
                Opcode::GetVarRefCheck
            } else {
                Opcode::GetVarRef
            },
            crate::alloc::tvec![Op::Slot(Slot::VarRef(index))],
        ),
        (VarAction::GetUndef, Slot::Global(_) | Slot::GlobalDecl(_)) => {
            (Opcode::GetVarUndef, operand)
        }

        (VarAction::Put, Slot::Loc(_)) => (
            if lexical {
                Opcode::PutLocCheck
            } else {
                Opcode::PutLoc
            },
            operand,
        ),
        (VarAction::Put, Slot::Arg(_)) => (Opcode::PutArg, operand),
        (VarAction::Put, Slot::VarRef(_)) => (
            if lexical {
                Opcode::PutVarRefCheck
            } else {
                Opcode::PutVarRef
            },
            operand,
        ),
        (VarAction::Put, Slot::Global(_)) => (Opcode::PutVar, operand),
        (VarAction::Put, Slot::GlobalDecl(_)) => (Opcode::PutVar, operand),
        // Initialisation is what ends the dead zone, so it never checks.
        (VarAction::PutInit, Slot::Loc(_)) => (Opcode::PutLoc, operand),
        (VarAction::PutInitChecked, Slot::Loc(_)) => (Opcode::PutLocCheckInit, operand),
        // `this` in a derived constructor is always a local, so these cannot happen;
        // routing them to the ordinary forms keeps the match total without inventing
        // opcodes the reference does not have.
        (VarAction::PutInitChecked, Slot::Arg(_)) => (Opcode::PutArg, operand),
        // The captured form of `PutLocCheckInit`: `super()` inside an arrow that closes over
        // the constructor's `this` still has to refuse a second initialisation, and the
        // plain store accepted it (`fields-run-once-on-double-super`).
        (VarAction::PutInitChecked, Slot::VarRef(_)) => (Opcode::PutVarRefCheckInit, operand),
        (VarAction::PutInitChecked, Slot::Global(_) | Slot::GlobalDecl(_)) => {
            (Opcode::PutVarInit, operand)
        }
        (VarAction::PutInit, Slot::Arg(_)) => (Opcode::PutArg, operand),
        (VarAction::PutInit, Slot::VarRef(_)) => (Opcode::PutVarRef, operand),
        (VarAction::PutInit, Slot::Global(_) | Slot::GlobalDecl(_)) => {
            (Opcode::PutVarInit, operand)
        }
        (VarAction::Set, Slot::Loc(_)) => (
            if lexical {
                Opcode::SetLocCheck
            } else {
                Opcode::SetLoc
            },
            operand,
        ),
        (VarAction::SetInit, Slot::Loc(_)) => (Opcode::SetLoc, operand),
        (VarAction::SetInit, Slot::Arg(_)) => (Opcode::SetArg, operand),
        (VarAction::SetInit, Slot::VarRef(_)) => (Opcode::SetVarRef, operand),
        (VarAction::SetInit, Slot::Global(_) | Slot::GlobalDecl(_)) => (Opcode::PutVar, operand),
        (VarAction::Set, Slot::Arg(_)) => (Opcode::SetArg, operand),
        (VarAction::Set, Slot::VarRef(_)) => (Opcode::SetVarRef, operand),
        (VarAction::Set, Slot::Global(_)) => (Opcode::PutVar, operand),
        (VarAction::Set, Slot::GlobalDecl(_)) => (Opcode::SetVarRef, operand),
        (VarAction::PutRef, Slot::Loc(_)) => (Opcode::PutLoc, operand),
        (VarAction::PutRef, Slot::Arg(_)) => (Opcode::PutArg, operand),
        (VarAction::PutRef, Slot::VarRef(_)) => (Opcode::PutVarRef, operand),
        (VarAction::PutRef, Slot::Global(_) | Slot::GlobalDecl(_)) => (Opcode::PutVarRef, operand),
        // A reference pins the binding so that one lvalue can be read and stored without
        // resolving the name in between. Which opcode builds it depends on where the
        // binding lives; the atom rides along because the *runtime* resolution can still
        // override the static answer — see `Interp::make_var_ref`.
        (VarAction::MakeRef, Slot::Loc(_)) => (Opcode::MakeLocRef, ref_operand),
        (VarAction::MakeRef, Slot::Arg(_)) => (Opcode::MakeArgRef, ref_operand),
        (VarAction::MakeRef, Slot::VarRef(_)) => (Opcode::MakeVarRefRef, ref_operand),
        (VarAction::MakeRef, Slot::Global(_) | Slot::GlobalDecl(_)) => (
            Opcode::MakeVarRef,
            crate::alloc::tvec![(ref_operand[0]).try_clone()?],
        ),
        // Reading through a reference does not consult the binding at all — the reference
        // already points at it — so the slot plays no part.
        (VarAction::GetRef, _) => (Opcode::GetRefValue, Vec::new()),
    })
}

/// The instruction-rewriting pass.
///
/// These are the reference implementation's patterns, restricted to the ones the
/// constructs this compiler supports can produce. Each entry is a comment on the
/// bytecode it removes, because the whole point is that the result is one
/// instruction shorter than the literal translation of the AST.
fn peephole(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    label_at: &[Option<u32>],
    placed: &[Option<usize>],
) -> PResult<()> {
    fold_dup_patterns(insns, label_at)?;

    // `drop` before `return_undef` is dead: the return discards the whole frame
    // anyway. This runs *after* the `dup` folds, because a `dup; put; drop` there
    // consumes its own `drop`; removing the drop first would leave the `dup` and
    // produce a `set_` where the reference has a `put_`.
    for index in 0..insns.len() {
        if opcode_at(insns, index) != Some(Opcode::Drop) {
            continue;
        }
        // Skip over a run of drops, but stop at a jump target: removing code on
        // one side of a label would silently retarget the jump.
        let mut next = index + 1;
        while opcode_at(insns, next) == Some(Opcode::Drop) && !is_label_at(label_at, next) {
            next += 1;
        }
        if is_label_at(label_at, next) {
            continue;
        }
        if opcode_at(insns, next) == Some(Opcode::ReturnUndef) {
            for entry in &mut insns[index..next] {
                *entry = None;
            }
        }
    }

    // The rewrites below all decide against one fixed snapshot, which is what the
    // reference sees: `code_match` reads the bytecode buffer as it was on entry to
    // the pass, so a rule never observes what an earlier rule removed. Gathering
    // every deletion first and applying them together reproduces that.
    let mut snapshot: Vec<Option<Opcode>> = Vec::new();
    for entry in insns.iter() {
        crate::alloc::try_push(&mut snapshot, entry.as_ref().map(|(op, _)| *op))?;
    }
    // The next instruction that is still there. Holes left by dead-code
    // elimination are not instructions, so a rule looks past them.
    let next_op = |index: usize| -> Option<usize> {
        (index + 1..snapshot.len()).find(|position| snapshot[*position].is_some())
    };

    let mut doomed = crate::alloc::tvec![false; insns.len()];
    for index in 0..insns.len() {
        // A constant pushed only to be dropped does nothing at all. This is what a
        // comma expression with a literal left operand compiles to — `(0, f)()` — and
        // the reference removes the pair rather than making the reader step over it.
        let constant = matches!(
            snapshot[index],
            Some(
                Opcode::Undefined
                    | Opcode::Null
                    | Opcode::PushMinus1
                    | Opcode::Push0
                    | Opcode::Push1
                    | Opcode::Push2
                    | Opcode::Push3
                    | Opcode::Push4
                    | Opcode::Push5
                    | Opcode::Push6
                    | Opcode::Push7
                    | Opcode::PushTrue
                    | Opcode::PushFalse
                    | Opcode::PushI32
            )
        );
        if constant
            && let Some(next) = next_op(index)
            && snapshot[next] == Some(Opcode::Drop)
        {
            doomed[index] = true;
            doomed[next] = true;
        }
    }
    for (index, entry) in insns.iter_mut().enumerate() {
        if doomed[index] {
            *entry = None;
        }
    }

    // A conditional whose destination is the very next instruction just pops its
    // condition, so it becomes a plain `drop`. This is what an empty `case` clause
    // compiles to.
    //
    // Order matters, and it is the reference's order: this runs *before* the
    // folding below, on the instruction the conditional originally had. Folding
    // moves a conditional's destination, and the reference never re-examines it
    // afterwards — which is why `if (c) continue;` at the end of a `do` body stays
    // a conditional even though folding leaves it pointing at the next
    // instruction.
    for (index, entry) in insns.iter_mut().enumerate() {
        let Some((op, operands)) = (entry).try_clone()? else {
            continue;
        };
        if !matches!(op, Opcode::IfTrue | Opcode::IfFalse) {
            continue;
        }
        let Some(id) = label_id(&operands) else {
            continue;
        };
        if placed.get(id as usize).copied().flatten() == Some(index + 1) {
            *entry = Some((Opcode::Drop, Vec::new()));
        }
    }

    // A constant condition is decided here rather than at run time.
    fold_constant_conditions(insns, label_at)?;
    // The conditional folding below is about pairs of *real* branches, so it runs
    // before a jump to the next instruction is dropped: `do { … if (c) continue }
    // while (t)` puts `continue` exactly on the condition, and the reference inverts
    // the branch first and only then notices the jump goes nowhere.
    fold_conditional_jumps(insns, label_at, placed)?;

    // A jump whose destination is the very next instruction does nothing, which is
    // what constant folding leaves behind for `while (1) { … }`.
    remove_jump_to_next(insns, placed)?;

    // `put_x(n) get_x(n)` -> `set_x(n)`, which is what a declaration followed by
    // a use of the same variable boils down to.
    for index in 0..insns.len() {
        let Some((put_op, _)) = (insns[index]).try_clone()? else {
            continue;
        };
        if !is_foldable_put(put_op) {
            continue;
        }
        if is_label_at(label_at, index + 1) {
            continue;
        }
        let Some((get_op, get_operands)) = insns.get(index + 1).cloned().flatten() else {
            continue;
        };
        if get_op != get_form_of(put_op) {
            continue;
        }
        let put_slot = insns[index].as_ref().and_then(|(_, o)| o.first().cloned());
        if put_slot.is_none() || put_slot != get_operands.first().cloned() {
            continue;
        }
        insns[index] = Some((set_form_of(put_op), get_operands));
        insns[index + 1] = None;
    }
    Ok(())
}

/// Drop `gosub`s that call an empty subroutine.
///
/// A `gosub` whose target starts with `ret` returns immediately, so the reference
/// drops the call. This is how `try`/`catch` without a `finally` loses its
/// finalizer plumbing: the finalizer block is empty, its first instruction is
/// `ret`, and every `gosub` to it disappears — leaving the `ret` unreachable, which
/// [`eliminate_dead_code`] then removes.
fn strip_empty_gosubs(stack: &mut [FnState], current: usize) -> PResult<()> {
    let state = &stack[current];
    let mut targets = Vec::new();
    for insn in &state.insns {
        if let Insn::Fixed { op, operands } = insn
            && *op == Opcode::Gosub
            && let Some(id) = label_id(operands)
            && let Some(target) = state.labels.get(id as usize).copied().flatten()
        {
            crate::alloc::try_push(&mut targets, target)?;
        }
    }
    let mut empty: Vec<usize> = Vec::new();
    for target in targets {
        let is_ret = stack[current]
            .insns
            .get(target)
            .map(|insn| {
                matches!(
                    insn,
                    Insn::Fixed {
                        op: Opcode::Ret,
                        ..
                    }
                )
            })
            .unwrap_or(false);
        if is_ret {
            crate::alloc::try_push(&mut empty, target)?;
        }
    }
    if empty.is_empty() {
        return Ok(());
    }
    for insn in stack[current].insns.iter_mut() {
        if let Insn::Fixed { op, operands } = insn
            && *op == Opcode::Gosub
            && let Some(id) = label_id(operands)
            && let Some(target) = stack[current].labels.get(id as usize).copied().flatten()
            && empty.contains(&target)
        {
            *insn = Insn::Dead;
        }
    }
    Ok(())
}

/// Replace unreachable instructions with [`Insn::Dead`].
fn eliminate_dead_code(stack: &mut [FnState], current: usize) -> PResult<()> {
    let reachable = reachable_instructions(&stack[current], stack[current].insns.len())?;
    for (index, insn) in stack[current].insns.iter_mut().enumerate() {
        if !reachable[index] {
            *insn = Insn::Dead;
        }
    }
    Ok(())
}

/// Mark every instruction index reachable from the entry, plus the index one past
/// the last instruction.
///
/// `seen[len]` answers "can control reach the end of this function", and the
/// entries before it identify dead code. Both DCE and the implicit-return decision
/// read the same result, which keeps them from disagreeing.
fn reachable_instructions(state: &FnState, count: usize) -> PResult<Vec<bool>> {
    let mut seen = crate::alloc::tvec![false; count + 1];
    let mut worklist = crate::alloc::tvec![0usize];
    while let Some(index) = worklist.pop() {
        if index > count || seen[index] {
            continue;
        }
        seen[index] = true;
        if index == count {
            continue;
        }
        let (op, operands) = match &state.insns[index] {
            Insn::Fixed { op, operands } => (*op, operands.as_slice()),
            // A variable access never transfers control, and a removed
            // instruction is only reachable if it is already marked.
            Insn::Var { .. } | Insn::CloseCaptured { .. } | Insn::DeleteVar { .. } | Insn::Dead => {
                crate::alloc::try_push(&mut worklist, index + 1)?;
                continue;
            }
        };
        match op {
            // A return, a throw and a `ret` all leave this instruction stream: the
            // first two give control to the caller or the handler, and `ret`
            // returns to a `gosub` elsewhere.
            // A tail call leaves the function too: the callee's result becomes this
            // function's result, so nothing after it runs.
            Opcode::Return
            | Opcode::ReturnUndef
            | Opcode::ReturnAsync
            | Opcode::TailCall
            | Opcode::TailCallMethod
            | Opcode::Throw
            | Opcode::ThrowError
            | Opcode::Ret => {}
            // A `catch` records where exceptions from the code that follows go.
            // That code is not reachable through normal control flow, but it is
            // reachable — through the exception edge — so the walk has to follow
            // it, or dead-code elimination would delete every handler.
            Opcode::Catch => {
                if let Some(target) = placed_label(state, operands) {
                    crate::alloc::try_push(&mut worklist, target)?;
                }
                crate::alloc::try_push(&mut worklist, index + 1)?;
            }
            // A `gosub` calls a subroutine and then continues, so both edges count.
            Opcode::Gosub => {
                if let Some(target) = placed_label(state, operands) {
                    crate::alloc::try_push(&mut worklist, target)?;
                }
                crate::alloc::try_push(&mut worklist, index + 1)?;
            }
            Opcode::Goto => {
                if let Some(target) = placed_label(state, operands) {
                    crate::alloc::try_push(&mut worklist, target)?;
                }
            }
            Opcode::IfTrue | Opcode::IfFalse => {
                if let Some(target) = placed_label(state, operands) {
                    crate::alloc::try_push(&mut worklist, target)?;
                }
                crate::alloc::try_push(&mut worklist, index + 1)?;
            }
            _ => {
                crate::alloc::try_push(&mut worklist, index + 1)?;
            }
        }
    }
    Ok(seen)
}

/// The instruction index a jump operand points at, resolved through the label
/// placement table.
fn placed_label(state: &FnState, operands: &[Op]) -> Option<usize> {
    let id = label_id(operands)?;
    state.labels.get(id as usize).copied().flatten()
}

/// The label an instruction refers to.
fn label_id(operands: &[Op]) -> Option<u32> {
    operands.iter().find_map(|operand| match operand {
        Op::Label(label) => Some(label.0),
        _ => None,
    })
}

/// Turn `if_false L; goto M; L:` into `if_true M`.
///
/// A conditional whose alternate branch is an unconditional jump needs one jump,
/// not two. This is the shape `if (c) break;` produces, so folding it removes an
/// instruction and a label from every conditional `break`.
/// The boolean a constant-push instruction produces, or `None` if it is not one.
///
/// Only the operators whose truthiness is decided by the opcode are covered; a
/// constant that needs the constant pool (a string) is left alone, because reading it
/// would mean threading the pool through the peephole for a case the reference also
/// skips.
fn constant_truth(op: Opcode, operands: &[Op]) -> Option<bool> {
    match op {
        // `push_0` returns -1 for zero, `push_1` 1, and so on.
        Opcode::PushMinus1 => Some(true),
        Opcode::Push0 => Some(false),
        Opcode::Push1
        | Opcode::Push2
        | Opcode::Push3
        | Opcode::Push4
        | Opcode::Push5
        | Opcode::Push6
        | Opcode::Push7 => Some(true),
        Opcode::PushTrue => Some(true),
        Opcode::PushFalse => Some(false),
        Opcode::Undefined | Opcode::Null => Some(false),
        Opcode::PushI32 => match operands.first() {
            Some(Op::Int(value)) => Some(*value != 0),
            _ => None,
        },
        _ => None,
    }
}

/// Fold a branch on a constant condition.
///
/// `if (0) a() else b()` must not test anything at run time, and the reference
/// compiles it to a plain `goto`. Removing the test also removes the unreachable arm,
/// which is why the bytecode for a `while (1)` loop has no condition at all.
///
/// Two instructions become one, so the slot the test occupied is left empty rather
/// than shifting everything after it: labels have already been resolved to indices.
fn fold_constant_conditions(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    label_at: &[Option<u32>],
) -> PResult<()> {
    for index in 0..insns.len() {
        let Some((push_op, push_operands)) = (insns[index]).try_clone()? else {
            continue;
        };
        let Some(truth) = constant_truth(push_op, &push_operands) else {
            continue;
        };
        let Some((branch_op, branch_operands)) = insns.get(index + 1).cloned().flatten() else {
            continue;
        };
        // A label on the branch means something else jumps *here* — the value is on the
        // stack and the conditional is what pops it. Deleting the branch would leave that
        // jump with no instruction, and a label whose slot is empty resolves to the next
        // one that is not, i.e. to the far side of the branch. That is how
        // `if (a && false) then else` jumped to `then`: `&&` ends its chain on a label, and
        // the constant `false` sits directly in front of the statement's own conditional.
        if is_label_at(label_at, index + 1) {
            continue;
        }
        let (destination, taken) = match branch_op {
            Opcode::IfTrue => (branch_operands.first().cloned(), truth),
            Opcode::IfFalse => (branch_operands.first().cloned(), !truth),
            _ => continue,
        };
        let Some(destination) = destination else {
            continue;
        };
        insns[index] = if taken {
            // The branch is always taken, so it becomes an unconditional jump.
            Some((Opcode::Goto, crate::alloc::tvec![destination]))
        } else {
            // The branch never runs: both instructions disappear and control falls
            // through to what came after.
            None
        };
        insns[index + 1] = None;
    }
    Ok(())
}

/// Remove a jump whose destination is the instruction right after it.
///
/// Folding a constant condition leaves these behind often: `while (1) { ... }` turns
/// its test into nothing, and the loop-end jump then points at the following
/// instruction. The reference drops them, so `stack_size` and the listing agree.
fn remove_jump_to_next(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    placed: &[Option<usize>],
) -> PResult<()> {
    for index in 0..insns.len() {
        let Some((op, operands)) = (insns[index]).try_clone()? else {
            continue;
        };
        if !is_goto(op) {
            continue;
        }
        let Some(id) = label_id(&operands) else {
            continue;
        };
        // The next instruction that still exists, which is what "the instruction
        // after this jump" means once earlier folds have punched holes.
        let next = (index + 1..insns.len()).find(|position| insns[*position].is_some());
        if placed.get(id as usize).copied().flatten() == next {
            insns[index] = None;
        }
    }
    Ok(())
}

fn fold_conditional_jumps(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    label_at: &[Option<u32>],
    placed: &[Option<usize>],
) -> PResult<()> {
    for index in 0..insns.len() {
        let Some((op, operands)) = (insns[index]).try_clone()? else {
            continue;
        };
        let inverted = match op {
            Opcode::IfFalse => Opcode::IfTrue,
            Opcode::IfTrue => Opcode::IfFalse,
            _ => continue,
        };
        // Next must be an unconditional jump that is not itself a target, and the
        // instruction after it must be exactly where the conditional goes.
        let Some((next_op, next_operands)) = insns.get(index + 1).cloned().flatten() else {
            continue;
        };
        if !is_goto(next_op) || is_label_at(label_at, index + 1) {
            continue;
        }
        // The conditional must land on the instruction *after* the jump. Several
        // labels can share a position, so this asks where *this* label was put
        // rather than what label happens to sit there.
        let Some(taken) = label_id(&operands) else {
            continue;
        };
        if placed.get(taken as usize).copied().flatten() != Some(index + 2) {
            continue;
        }
        let Some(destination) = next_operands.first().cloned() else {
            continue;
        };
        insns[index] = Some((inverted, crate::alloc::tvec![destination]));
        insns[index + 1] = None;
    }
    Ok(())
}

/// Whether a jump target is placed at this instruction index.
fn is_label_at(label_at: &[Option<u32>], index: usize) -> bool {
    label_at.get(index).copied().flatten().is_some()
}

fn fold_dup_patterns(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    label_at: &[Option<u32>],
) -> PResult<()> {
    // `dup put_x(n)` -> `set_x(n)`
    // `dup put_x(n) drop` -> `put_x(n)`
    // `dup put_x(n) drop get_x(n)` -> `set_x(n)`
    for index in 0..insns.len() {
        if opcode_at(insns, index) != Some(Opcode::Dup) {
            continue;
        }
        if is_label_at(label_at, index + 1) {
            continue;
        }
        let Some((put_op, put_operands)) = (insns[index + 1]).try_clone()? else {
            continue;
        };
        if !is_foldable_put(put_op) {
            continue;
        }
        let Some(Op::Slot(slot)) = put_operands.first().cloned() else {
            continue;
        };
        let mut new_op = set_form_of(put_op);
        let mut end = index + 2;
        if is_label_at(label_at, end) {
            // The `put` has to stay as it is; only the `dup` can be folded.
            insns[index] = Some((set_form_of(put_op), crate::alloc::tvec![Op::Slot(slot)]));
            insns[index + 1] = None;
            continue;
        }
        // A `drop` or a `get` that is the target of a jump must stay exactly where it is.
        // Deleting it moves the label's target onto whatever follows, and the code that
        // jumps there arrives with a different stack than the fall-through path: that is
        // how `p = "x"; if (c) { p = "a"; } return p;` came to return `undefined` — the
        // `get_x` the `if` jumped to was folded away, so the jump landed on `return` with
        // an empty stack. The store had already consumed the value it was supposed to
        // leave behind.
        if opcode_at(insns, end) == Some(Opcode::Drop) && !is_label_at(label_at, end) {
            new_op = put_op;
            end += 1;
            if opcode_at(insns, end) == Some(get_form_of(put_op))
                && !is_label_at(label_at, end)
                && insns[end]
                    .as_ref()
                    .is_some_and(|(_, operands)| operands.first() == Some(&Op::Slot(slot)))
            {
                new_op = set_form_of(put_op);
                end += 1;
            }
        }
        insns[index] = Some((new_op, crate::alloc::tvec![Op::Slot(slot)]));
        for entry in &mut insns[index + 1..end] {
            *entry = None;
        }
    }
    Ok(())
}

fn opcode_at(insns: &[Option<(Opcode, Vec<Op>)>], index: usize) -> Option<Opcode> {
    insns
        .get(index)
        .and_then(|entry| entry.as_ref())
        .map(|(op, _)| *op)
}

/// The four `put_` families that have a `set_` twin. Deliberately not including
/// the global forms or `put_var_ref_check`: the reference's peephole lists exactly
/// these, and folding the others would produce instructions that do not exist.
fn is_foldable_put(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::PutLoc | Opcode::PutLocCheck | Opcode::PutArg | Opcode::PutVarRef
    )
}

fn set_form_of(op: Opcode) -> Opcode {
    match op {
        Opcode::PutLoc => Opcode::SetLoc,
        Opcode::PutLocCheck => Opcode::SetLocCheck,
        Opcode::PutArg => Opcode::SetArg,
        Opcode::PutVarRef => Opcode::SetVarRef,
        other => other,
    }
}

fn get_form_of(op: Opcode) -> Opcode {
    match op {
        Opcode::PutLoc => Opcode::GetLoc,
        Opcode::PutLocCheck => Opcode::GetLocCheck,
        Opcode::PutArg => Opcode::GetArg,
        Opcode::PutVarRef => Opcode::GetVarRef,
        other => other,
    }
}

/// Atom interning, per function.
///
/// Everything the reference interns goes through `JS_NewAtomStr`, including plain
/// identifiers, so the array-index rule applies here rather than at the handful of
/// call sites that build property keys.
fn intern_atom(state: &mut FnState, name: &str) -> PResult<u32> {
    intern_atom_value(state, crate::alloc::try_atom_from_text(name)?)
}

/// [`intern_atom`] for an operand that is already an [`Atom`].
///
/// Separate because `Atom::Null` has no text form: going through `Display` turned it into
/// the *string* `"null"`, which is what `throw_error` printed and what a `delete super.x`
/// would have looked up.
fn intern_atom_value(state: &mut FnState, atom: Atom) -> PResult<u32> {
    if let Some(&index) = state.atom_indices.get(&atom) {
        return Ok(index);
    }
    let index = state.atoms.len() as u32;
    crate::alloc::try_push(&mut state.atoms, (atom).try_clone()?)?;
    crate::alloc::try_map_insert(&mut state.atom_indices, atom, index)?;
    Ok(index)
}

fn binary_opcode(op: BinaryOp) -> Opcode {
    match op {
        BinaryOp::Add => Opcode::Add,
        BinaryOp::Sub => Opcode::Sub,
        BinaryOp::Mul => Opcode::Mul,
        BinaryOp::Div => Opcode::Div,
        BinaryOp::Mod => Opcode::Mod,
        BinaryOp::Pow => Opcode::Pow,
        BinaryOp::BitOr => Opcode::Or,
        BinaryOp::BitXor => Opcode::Xor,
        BinaryOp::BitAnd => Opcode::And,
        BinaryOp::Shl => Opcode::Shl,
        BinaryOp::Shr => Opcode::Sar,
        BinaryOp::UShr => Opcode::Shr,
        BinaryOp::Lt => Opcode::Lt,
        BinaryOp::LtEq => Opcode::Lte,
        BinaryOp::Gt => Opcode::Gt,
        BinaryOp::GtEq => Opcode::Gte,
        BinaryOp::Eq => Opcode::Eq,
        BinaryOp::NotEq => Opcode::Neq,
        BinaryOp::StrictEq => Opcode::StrictEq,
        BinaryOp::StrictNotEq => Opcode::StrictNeq,
        BinaryOp::In => Opcode::In,
        BinaryOp::Instanceof => Opcode::Instanceof,
    }
}

fn compound_opcode(op: AssignOp) -> Opcode {
    match op {
        AssignOp::Add => Opcode::Add,
        AssignOp::Sub => Opcode::Sub,
        AssignOp::Mul => Opcode::Mul,
        AssignOp::Div => Opcode::Div,
        AssignOp::Mod => Opcode::Mod,
        AssignOp::Pow => Opcode::Pow,
        AssignOp::Shl => Opcode::Shl,
        AssignOp::Shr => Opcode::Sar,
        AssignOp::UShr => Opcode::Shr,
        AssignOp::BitOr => Opcode::Or,
        AssignOp::BitXor => Opcode::Xor,
        AssignOp::BitAnd => Opcode::And,
        AssignOp::Assign | AssignOp::And | AssignOp::Or | AssignOp::Coalesce => Opcode::Nop,
    }
}

/// Encode the resolved instruction stream, choosing short forms where possible.
///
/// The peephole pass leaves holes in the instruction list so that label indices
/// stay valid. A label names an *instruction index*, and an index that was
/// deleted has to resolve to the next surviving instruction, which is what
/// [`resolve_label`] does before the byte offsets are known.
fn assemble(
    insns: &mut [Option<(Opcode, Vec<Op>)>],
    insn_pos: &[Option<Position>],
    state: &mut FnState,
) -> PResult<(Vec<u8>, u32, Vec<LineCol>)> {
    // Compaction: surviving instructions in order, plus the index mapping.
    //
    // `spans` runs parallel to `kept` and is compacted in lock step with it, at every
    // point below where instructions are removed — otherwise a stack trace would point
    // at the wrong source line as soon as dead-code elimination kicked in.
    let mut kept: Vec<(Opcode, Vec<Op>)> = crate::alloc::try_vec_with_capacity(insns.len())?;
    let mut spans: Vec<Option<Position>> = crate::alloc::try_vec_with_capacity(insns.len())?;
    let mut original_to_kept: Vec<Option<usize>> = crate::alloc::tvec![None; insns.len()];
    for (original, entry) in insns.iter_mut().enumerate() {
        if let Some((op, operands)) = entry.take() {
            original_to_kept[original] = Some(kept.len());
            crate::alloc::try_push(&mut kept, (op, operands))?;
            crate::alloc::try_push(&mut spans, insn_pos.get(original).copied().flatten())?;
        }
    }

    if std::env::var_os("QJS_DEBUG").is_some() {
        eprintln!("--- assemble entry --- {kept:?}");
    }
    // How many labels are real, as opposed to the per-instruction ones allocated
    // just below. Only a real label marks a spot in the source program.
    let real_labels = state.labels.len();

    // Give every surviving instruction a label of its own. Jump cleanup below
    // redirects jumps to arbitrary instructions, and a jump target has to be a
    // label; pre-allocating one per index means a redirect never has to invent
    // anything.
    let existing = state.labels.len();
    let base = kept.len();
    let mut index_label: Vec<Label> = crate::alloc::try_vec_with_capacity(kept.len() + 1)?;
    for offset in 0..=kept.len() {
        crate::alloc::try_push(&mut state.labels, Some(0))?;
        crate::alloc::try_push(&mut index_label, Label((existing + offset) as u32))?;
    }
    // Point each pre-allocated label at its instruction, reusing the count from
    // `original_to_kept` so the mapping survives compaction.
    let place_index_labels = |state: &mut FnState,
                              original_to_kept: &[Option<usize>],
                              kept_len: usize,
                              index_label: &[Label]| {
        for (original, mapped) in original_to_kept.iter().enumerate() {
            if let Some(kept_index) = mapped {
                let label = index_label[*kept_index].0 as usize;
                state.labels[label] = Some(original);
            }
        }
        state.labels[index_label[kept_len].0 as usize] = Some(usize::MAX);
    };
    place_index_labels(state, &original_to_kept, base, &index_label);

    // Resolve every label to a kept index once; the placement table maps labels
    // to original indices, so a second hop lands in kept space.
    let mut label_kept: Vec<Option<usize>> = crate::alloc::tvec![None; state.labels.len()];
    for (id, placed) in state.labels.iter().enumerate() {
        let Some(original) = placed else { continue };
        label_kept[id] = if *original == usize::MAX {
            Some(base)
        } else {
            (*original..original_to_kept.len()).find_map(|i| original_to_kept[i])
        };
    }

    // Code after an unconditional transfer is unreachable, and the reference drops it
    // as it walks past the transfer — the `skip_dead_code` in its first pass. It
    // scans forward until it finds a label something still jumps to, so a run of
    // dead instructions between a `throw` and the next live target disappears.
    //
    // The scan repeats because dropping a jump lowers the reference count of the
    // label it pointed at, which can strand what follows. Only a real label keeps an
    // instruction alive here; the per-instruction labels allocated above belong to
    // this pass, not to the program.
    loop {
        let mut references = crate::alloc::tvec![false; kept.len() + 1];
        for (_, operands) in &kept {
            if let Some(target) = target_kept_index(operands, &label_kept)
                && target < references.len()
            {
                references[target] = true;
            }
        }
        let mut doomed = crate::alloc::tvec![false; kept.len()];
        let mut any = false;
        for (index, (op, _)) in kept.iter().enumerate() {
            if !is_transfer(*op) {
                continue;
            }
            for next in index + 1..kept.len() {
                if references[next] {
                    break;
                }
                doomed[next] = true;
                any = true;
            }
        }
        if !any {
            break;
        }
        (kept, spans) = drop_instructions(kept, spans, &mut label_kept, &doomed)?;
    }

    // A label that lands on an unconditional jump stands for wherever that jump
    // goes, so retarget it once and every jump to the label follows for free.
    // This is what makes `continue` in a `for` head reach the loop top instead of
    // stopping at the update's trailing jump.
    let mut folded: Vec<Option<usize>> = Vec::new();
    for slot in label_kept.iter() {
        crate::alloc::try_push(
            &mut folded,
            slot.map(|target| follow_jump_chain(&kept, &label_kept, target)),
        )?;
    }
    label_kept = folded;

    // Jump cleanup, in compacted index space. Two rewrites the reference also
    // applies while it resolves labels:
    //   * a jump whose destination is the very next instruction does nothing;
    //   * a jump to a jump is redirected to its final destination.
    // The second can expose the first, so this repeats until it settles.
    loop {
        let mut delete = crate::alloc::tvec![false; kept.len()];
        let mut changed = false;
        for index in 0..kept.len() {
            let (op, operands) = &kept[index];
            if !is_goto(*op) {
                continue;
            }
            let Some(immediate) = target_kept_index(operands, &label_kept) else {
                continue;
            };
            let target = follow_jump_chain(&kept, &label_kept, immediate);
            if target == index + 1 {
                delete[index] = true;
                changed = true;
            } else if matches!(
                kept.get(target).map(|(op, _)| *op),
                Some(Opcode::Return | Opcode::ReturnUndef | Opcode::Throw)
            ) {
                // Jumping straight to a return or throw is the same as doing it
                // here, so the jump becomes that instruction.
                kept[index] = (kept[target].0, Vec::new());
                changed = true;
            } else if target != immediate {
                // Redirect to the end of the chain.
                let label = index_label[target];
                kept[index].1 = crate::alloc::tvec![Op::Label(label)];
                changed = true;
            }
        }
        if !changed {
            break;
        }
        if !delete.iter().any(|deleted| *deleted) {
            break;
        }
        // Drop the deleted instructions and renumber everything.
        let mut next: Vec<(Opcode, Vec<Op>)> = crate::alloc::try_vec_with_capacity(kept.len())?;
        let mut next_spans: Vec<Option<Position>> =
            crate::alloc::try_vec_with_capacity(kept.len())?;
        let mut moved: Vec<Option<usize>> = crate::alloc::tvec![None; kept.len()];
        for (old, entry) in kept.into_iter().enumerate() {
            if delete[old] {
                continue;
            }
            moved[old] = Some(next.len());
            crate::alloc::try_push(&mut next, entry)?;
            crate::alloc::try_push(&mut next_spans, spans[old])?;
        }
        for (id, slot) in label_kept.iter_mut().enumerate() {
            let Some(old) = *slot else { continue };
            *slot = match moved.get(old).copied().flatten() {
                Some(new) => Some(new),
                // The target was deleted: the jump now lands on whatever follows.
                None => (old..moved.len())
                    .find_map(|i| moved[i])
                    .or(Some(next.len())),
            };
            let _ = id;
        }
        kept = next;
        spans = next_spans;
    }

    // The same walk at the end of the function: `try`/`catch`'s `goto end` becomes a
    // jump to the next instruction and is deleted, leaving the label at the end with
    // nothing pointing at it. If that also strands the last instruction, it goes
    // too — which is how a `try` whose body always returns ends on its `ret` rather
    // than an implicit `return_undef`.
    // Which instructions something still jumps to. Reading the surviving jumps is
    // what the reference's reference counts amount to: once a jump has been folded
    // away the label it named is unreferenced, even though the program still has a
    // label there.
    let mut references = crate::alloc::tvec![false; kept.len() + 1];
    let _ = real_labels;
    for (_, operands) in &kept {
        if let Some(target) = target_kept_index(operands, &label_kept)
            && target < references.len()
        {
            references[target] = true;
        }
    }
    let mut end = kept.len();
    while end > 0 {
        let last = end - 1;
        let reachable = references[last] || end < kept.len();
        if reachable {
            break;
        }
        let after_transfer = last
            .checked_sub(1)
            .map(|previous| {
                matches!(
                    kept[previous].0,
                    Opcode::Goto | Opcode::Return | Opcode::ReturnUndef | Opcode::Throw
                )
            })
            .unwrap_or(false);
        if !after_transfer {
            break;
        }
        end = last;
    }
    kept.truncate(end);
    spans.truncate(end);

    // Choose an opcode for each instruction and its size, so label offsets can be
    // computed.
    let chosen = choose_opcodes(&kept, &label_kept)?;
    let offsets = instruction_offsets(&chosen)?;
    let offset = *offsets.last().unwrap_or(&0);

    let mut code = crate::alloc::try_vec_with_capacity(offset)?;
    for (position, (_, operands)) in kept.iter().enumerate() {
        let op = chosen[position];
        crate::alloc::try_push(&mut code, op as u8)?;
        let operands = retarget_labels(operands, &label_kept, kept.len())?;
        encode_operands(&mut code, op, &operands, offsets[position], &offsets)?;
    }
    let stack_size = compute_stack_size(&code)?;
    // Keep only the offsets where the position actually changes: a run of
    // instructions on one line is one table entry, and the runtime binary searches
    // the table for the frame's pc.
    //
    // The table always starts at pc 0 with the *function's own* position, because the
    // reference's `compute_pc2line_info` seeds it that way: `dbuf_put_leb128(&s->pc2line,
    // last_line_num)` from `fd->source_pos`, the token the function definition starts at
    // (`function`, `async`, a method's property name). An instruction before the first
    // recorded operator therefore reports the function's own start, which is what makes a
    // `using` epilogue with a plain initialiser report `1:2` rather than nothing at all.
    let mut positions: Vec<LineCol> = crate::alloc::tvec![LineCol {
        pc: 0,
        line: state.line,
        column: state.column,
    }];
    let mut last: Option<Position> = None;
    for (index, span) in spans.iter().enumerate() {
        let Some(pos) = *span else { continue };
        if last == Some(pos) {
            continue;
        }
        last = Some(pos);
        if pos.line == state.line && pos.column == state.column {
            // Already the seed entry above.
            continue;
        }
        crate::alloc::try_push(
            &mut positions,
            LineCol {
                pc: offsets[index] as u32,
                line: pos.line,
                column: pos.column,
            },
        )?;
    }
    Ok((code, stack_size, positions))
}

/// Whether an instruction always transfers control away, so anything after it in the
/// same stream is unreachable.
fn is_transfer(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::Goto
            | Opcode::Goto8
            | Opcode::Goto16
            | Opcode::Return
            | Opcode::ReturnUndef
            | Opcode::Throw
            | Opcode::ThrowError
            | Opcode::Ret
    )
}

/// Remove the marked instructions and renumber the label table so it keeps pointing
/// at the same instructions. A label whose instruction went away moves to whatever
/// follows it, since a jump is never left with nowhere to land.
fn drop_instructions(
    kept: Vec<(Opcode, Vec<Op>)>,
    spans: Vec<Option<Position>>,
    label_kept: &mut [Option<usize>],
    doomed: &[bool],
) -> PResult<(Vec<PositionedInsn>, Vec<Option<Position>>)> {
    let mut result: Vec<(Opcode, Vec<Op>)> = crate::alloc::try_vec_with_capacity(kept.len())?;
    let mut result_spans: Vec<Option<Position>> = crate::alloc::try_vec_with_capacity(kept.len())?;
    let mut moved: Vec<Option<usize>> = crate::alloc::tvec![None; kept.len()];
    for (old, entry) in kept.into_iter().enumerate() {
        if doomed.get(old).copied().unwrap_or(false) {
            continue;
        }
        moved[old] = Some(result.len());
        crate::alloc::try_push(&mut result, entry)?;
        crate::alloc::try_push(&mut result_spans, spans[old])?;
    }
    for slot in label_kept.iter_mut() {
        let Some(old) = *slot else { continue };
        *slot = match moved.get(old).copied().flatten() {
            Some(new) => Some(new),
            None => (old..moved.len())
                .find_map(|i| moved[i])
                .or(Some(result.len())),
        };
    }
    Ok((result, result_spans))
}

fn is_goto(op: Opcode) -> bool {
    matches!(op, Opcode::Goto | Opcode::Goto8 | Opcode::Goto16)
}

/// The kept index a jump operand points at.
fn target_kept_index(operands: &[Op], label_kept: &[Option<usize>]) -> Option<usize> {
    let id = label_id(operands)?;
    label_kept.get(id as usize).copied().flatten()
}

/// Follow a chain of unconditional jumps to its first real destination.
fn follow_jump_chain(
    kept: &[(Opcode, Vec<Op>)],
    label_kept: &[Option<usize>],
    start: usize,
) -> usize {
    let mut current = start;
    // `for(;;)` jumps to itself, so the walk has to be bounded.
    for _ in 0..kept.len() {
        let Some((op, operands)) = kept.get(current) else {
            return current;
        };
        if !is_goto(*op) {
            return current;
        }
        let Some(next) = target_kept_index(operands, label_kept) else {
            return current;
        };
        if next == current {
            return current;
        }
        current = next;
    }
    current
}

/// Rewrite label operands from label ids to kept instruction indices.
fn retarget_labels(
    operands: &[Op],
    label_kept: &[Option<usize>],
    kept_len: usize,
) -> PResult<Vec<Op>> {
    let mut out: Vec<Op> = Vec::new();
    for operand in operands {
        let op = match operand {
            Op::Label(label) => {
                let target = label_kept
                    .get(label.0 as usize)
                    .copied()
                    .flatten()
                    .unwrap_or(kept_len);
                Op::Label(Label(target as u32))
            }
            other => other.try_clone()?,
        };
        crate::alloc::try_push(&mut out, op)?;
    }
    Ok(out)
}

/// Encode the resolved instruction stream, choosing short forms where possible.
///
/// Compute the maximum value-stack depth by exploring the control-flow graph.
///
/// This is a breadth-first walk from the first instruction, tracking the stack
/// depth on entry to each instruction. Every instruction has at most two
/// successors (fall through, and a jump target), so a worklist over byte offsets
/// is enough. The reference does the same thing in `compute_stack_size`, which is
/// why the resulting numbers match exactly.
///
/// Instructions that pop a variable number of values (`call`, `array_from`, …)
/// encode that count in their operand, which is added to the static `n_pop`.
fn compute_stack_size(code: &[u8]) -> PResult<u32> {
    let mut depth_at = crate::alloc::tvec![u16::MAX; code.len()];
    // Each entry carries the enclosing `catch` levels, innermost last, because
    // `nip_catch` needs them: it rewinds the stack to just above the innermost catch
    // offset and forgets that level.
    let mut worklist: Vec<(usize, u32, Vec<u32>)> = crate::alloc::tvec![(0, 0, Vec::new())];
    let mut max_depth = 0u32;

    while let Some((pc, depth, catch_levels)) = worklist.pop() {
        if pc >= code.len() {
            continue;
        }
        if depth_at[pc] != u16::MAX {
            continue;
        }
        force_depth(&mut depth_at, pc, depth);

        let Some(op) = Opcode::from_u8(code[pc]) else {
            break;
        };
        let info = op.info();
        let next = pc + info.size as usize;
        if next > code.len() {
            break;
        }
        let mut n_pop = info.n_pop as u32;
        let mut n_push = info.n_push as u32;
        // Variable-length forms carry their count in the operand.
        match info.format {
            crate::opcode::OpFormat::Npop | crate::opcode::OpFormat::NpopU16 => {
                n_pop += read_u16(code, pc + 1) as u32;
            }
            crate::opcode::OpFormat::Npopx => {
                n_pop += op.specialised_index().unwrap_or(0).max(0) as u32;
            }
            _ => {}
        }
        // `put_loc`/`put_arg`/`put_var_ref` keep the value on the stack when they
        // are the `set_` variant; the table already records that, so nothing to
        // adjust here.
        let _ = &mut n_push;

        // The depth before this instruction's own push, which is what a `catch`
        // records as its level.
        let depth_before = depth;
        let mut depth = depth.saturating_sub(n_pop) + n_push;
        let mut catch_levels = catch_levels;
        if op == Opcode::NipCatch {
            // Discard everything above the innermost catch offset, keeping the value
            // on top: the frame the code after this sees is the same shape it would
            // have had if the `try` were not there.
            if let Some(base) = catch_levels.pop() {
                depth = base + 1;
            }
        }
        max_depth = max_depth.max(depth);

        // Successors.
        let target = jump_target_of(code, pc, op);
        match op {
            Opcode::Goto | Opcode::Goto8 | Opcode::Goto16 => {
                if let Some(target) = target {
                    crate::alloc::try_push(&mut worklist, (target, depth, catch_levels))?;
                }
            }
            Opcode::IfFalse | Opcode::IfFalse8 | Opcode::IfTrue | Opcode::IfTrue8 => {
                if let Some(target) = target {
                    crate::alloc::try_push(
                        &mut worklist,
                        (target, depth, (catch_levels).try_clone()?),
                    )?;
                }
                crate::alloc::try_push(&mut worklist, (next, depth, catch_levels))?;
            }
            // A `catch` records an exception edge to the handler. The handler is
            // entered with the thrown value on top of the stack, in the slot the
            // catch offset occupies on the normal path — which is why the handler's
            // first instruction can `put_loc` the exception away, and why the depth
            // is the same on both paths.
            Opcode::Catch => {
                if let Some(target) = target {
                    // The handler is protected by the *enclosing* catch, not by this
                    // one: an error raised inside it is what the handler's own
                    // `catch` catches.
                    crate::alloc::try_push(
                        &mut worklist,
                        (target, depth, (catch_levels).try_clone()?),
                    )?;
                }
                crate::alloc::try_push(&mut catch_levels, depth_before)?;
                crate::alloc::try_push(&mut worklist, (next, depth, catch_levels))?;
            }
            // A `for`/`of` loop keeps its own catch offset, and `nip_catch` has to
            // rewind past it too. Its level sits one slot higher than a `catch`'s:
            // the iterator and next-method slots occupy the offset's place.
            Opcode::ForOfStart | Opcode::ForAwaitOfStart => {
                if let Some(target) = target {
                    crate::alloc::try_push(
                        &mut worklist,
                        (target, depth, (catch_levels).try_clone()?),
                    )?;
                }
                crate::alloc::try_push(&mut catch_levels, depth_before + 1)?;
                crate::alloc::try_push(&mut worklist, (next, depth, catch_levels))?;
            }
            // `gosub` calls a subroutine with the return address on top. The opcode
            // table records no push for it — `ret` is what pops the slot — so the
            // extra one is added here, where the depth of the subroutine's first
            // instruction is being computed.
            Opcode::Gosub => {
                if let Some(target) = target {
                    crate::alloc::try_push(
                        &mut worklist,
                        (target, depth + 1, (catch_levels).try_clone()?),
                    )?;
                }
                crate::alloc::try_push(&mut worklist, (next, depth, catch_levels))?;
            }
            // `ret` goes back to a `gosub`; nothing here follows it.
            Opcode::Ret
            | Opcode::Return
            | Opcode::ReturnUndef
            | Opcode::Throw
            | Opcode::ThrowError => {}
            _ => {
                crate::alloc::try_push(&mut worklist, (next, depth, catch_levels))?;
            }
        }
    }
    Ok(max_depth)
}

/// Record the stack depth on entry to `pc`, keeping the deeper value if the
/// instruction is reachable more than once.
fn force_depth(depth_at: &mut [u16], pc: usize, depth: u32) {
    let clamped = depth.min(u16::MAX as u32 - 1) as u16;
    if depth_at[pc] == u16::MAX || depth_at[pc] < clamped {
        depth_at[pc] = clamped;
    }
}

fn read_u16(code: &[u8], at: usize) -> u16 {
    let mut value = 0u16;
    for i in 0..2 {
        value = (value << 8) | code.get(at + i).copied().unwrap_or(0) as u16;
    }
    value
}

/// The absolute target of a jump instruction, if it has one.
fn jump_target_of(code: &[u8], pc: usize, op: Opcode) -> Option<usize> {
    let info = op.info();
    let position = pc + 1;
    match info.format {
        crate::opcode::OpFormat::Label8 => {
            let offset = *code.get(position)? as i8 as i64;
            Some((position as i64 + offset) as usize)
        }
        crate::opcode::OpFormat::Label16 => {
            let offset = read_u16(code, position) as i16 as i64;
            Some((position as i64 + offset) as usize)
        }
        crate::opcode::OpFormat::Label => {
            let mut offset = 0i32;
            for i in 0..4 {
                offset = (offset << 8) | *code.get(position + i).unwrap_or(&0) as i32;
            }
            Some((position as i64 + offset as i64) as usize)
        }
        _ => None,
    }
}

fn choose_short_form(op: Opcode, operands: &[Op]) -> Opcode {
    use Opcode::*;
    match (op, operands.first()) {
        (PushI32, Some(Op::Int(value))) if (-1..=7).contains(value) => {
            op.short_form(*value as u32).unwrap_or(op)
        }
        (PushConst, Some(Op::Const(index))) if *index < 256 => Opcode::PushConst8,
        (Fclosure, Some(Op::Const(index))) if *index < 256 => Opcode::Fclosure8,
        (GetLoc | PutLoc | SetLoc, Some(Op::Slot(Slot::Loc(index))))
        | (GetArg | PutArg | SetArg, Some(Op::Slot(Slot::Arg(index))))
        | (GetVarRef | PutVarRef | SetVarRef, Some(Op::Slot(Slot::VarRef(index))))
        // A declared global is reached through its reference cell, so it shares
        // the `var_ref` encodings, short forms included.
        | (GetVarRef | PutVarRef | SetVarRef, Some(Op::Slot(Slot::GlobalDecl(index)))) => {
            op.short_form(*index).unwrap_or(op)
        }
        (Call, Some(Op::Int(count))) if (0..=3).contains(count) => {
            op.short_form(*count as u32).unwrap_or(op)
        }
        _ => op,
    }
}

/// The byte offset each instruction will start at, plus the total code size.
fn instruction_offsets(chosen: &[Opcode]) -> PResult<Vec<usize>> {
    let mut offsets = crate::alloc::try_vec_with_capacity(chosen.len() + 1)?;
    let mut offset = 0usize;
    for op in chosen {
        crate::alloc::try_push(&mut offsets, offset)?;
        offset += op.size() as usize;
    }
    crate::alloc::try_push(&mut offsets, offset)?;
    Ok(offsets)
}

/// Pick an encoding for every instruction, shrinking a jump to its 8-bit form only when
/// the offset actually fits.
///
/// The choice is circular: an instruction's size decides the offsets of everything after
/// it, and the offsets decide whether a jump may be short. So this starts with every jump
/// in its widest form and shrinks what fits, repeating until a pass changes nothing.
/// Shrinking only ever *shortens* distances, so the loop converges.
///
/// Doing it in one pass instead — which is what this used to do — silently truncated any
/// jump further than 127 bytes: `goto8` with a mangled offset lands in the middle of the
/// bytecode, and the VM treats running off the end as a return. That is how a nested loop
/// with four closures in its body simply stopped, with no error and no output past the
/// first iteration.
fn choose_opcodes(
    kept: &[(Opcode, Vec<Op>)],
    label_kept: &[Option<usize>],
) -> PResult<Vec<Opcode>> {
    let mut chosen: Vec<Opcode> = Vec::new();
    for (op, operands) in kept.iter() {
        crate::alloc::try_push(&mut chosen, choose_short_form(*op, operands))?;
    }
    // A jump the compiler emitted in its widest form, and the forms it may shrink to.
    let candidates = |op: Opcode| match op {
        Opcode::Goto => Some((Opcode::Goto8, Opcode::Goto16, true)),
        Opcode::IfFalse => Some((Opcode::IfFalse8, Opcode::IfFalse, false)),
        Opcode::IfTrue => Some((Opcode::IfTrue8, Opcode::IfTrue, false)),
        _ => None,
    };
    loop {
        let offsets = instruction_offsets(&chosen)?;
        let mut changed = false;
        for index in 0..kept.len() {
            let (op, operands) = &kept[index];
            let Some((short, medium, has_medium)) = candidates(*op) else {
                continue;
            };
            if chosen[index] == short {
                continue;
            }
            let Some(target) = target_kept_index(operands, label_kept) else {
                continue;
            };
            let Some(&target_offset) = offsets.get(target) else {
                continue;
            };
            // A jump is relative to the byte after its opcode, which is the convention
            // `jump_target_of` decodes with.
            let relative = target_offset as i64 - (offsets[index] as i64 + 1);
            if (-128..=127).contains(&relative) {
                chosen[index] = short;
                changed = true;
            } else if has_medium
                && chosen[index] == Opcode::Goto
                && (-32_768..=32_767).contains(&relative)
            {
                // Too far for 8 bits and close enough for 16. Only `goto` has a medium
                // form: `if_false`/`if_true` jump straight from 8 to 32 bits, exactly as
                // the reference encodes them.
                chosen[index] = medium;
                changed = true;
            }
        }
        if !changed {
            return Ok(chosen);
        }
    }
}

fn encode_operands(
    code: &mut Vec<u8>,
    op: Opcode,
    operands: &[Op],
    position: usize,
    offsets: &[usize],
) -> PResult<()> {
    use crate::opcode::OpFormat::*;
    let info = op.info();
    let write_slot = |code: &mut Vec<u8>, slot: Slot| -> PResult<()> {
        let index = match slot {
            Slot::Arg(i)
            | Slot::Loc(i)
            | Slot::VarRef(i)
            | Slot::Global(i)
            | Slot::GlobalDecl(i) => i,
        };
        crate::alloc::try_extend_slice(code, &(index as u16).to_be_bytes())
    };
    match info.format {
        None | NoneInt | NoneLoc | NoneArg | NoneVarRef | Npopx => {}
        U8 | Const8 => {
            if let Some(value) = operands.first().and_then(operand_uint) {
                crate::alloc::try_push(code, value as u8)?;
            }
        }
        // The narrow slot forms (`inc_loc8` and friends) take a slot operand just
        // like their wide counterparts, only one byte wide.
        Loc8 => {
            if let Some(Op::Slot(slot)) = operands.first() {
                let index = match slot {
                    Slot::Arg(i)
                    | Slot::Loc(i)
                    | Slot::VarRef(i)
                    | Slot::Global(i)
                    | Slot::GlobalDecl(i) => *i,
                };
                crate::alloc::try_push(code, index as u8)?;
            }
        }
        I8 => {
            if let Some(value) = operands.first().and_then(operand_int) {
                crate::alloc::try_push(code, value as i8 as u8)?;
            }
        }
        U16 | Npop => {
            if let Some(value) = operands.first().and_then(operand_int) {
                crate::alloc::try_extend_slice(code, &(value as u16).to_be_bytes())?;
            }
        }
        I16 => {
            if let Some(value) = operands.first().and_then(operand_int) {
                crate::alloc::try_extend_slice(code, &(value as i16 as u16).to_be_bytes())?;
            }
        }
        I32 => {
            if let Some(value) = operands.first().and_then(operand_int) {
                crate::alloc::try_extend_slice(code, &value.to_be_bytes())?;
            }
        }
        U32 | Const => {
            if let Some(value) = operands.first().and_then(operand_uint) {
                crate::alloc::try_extend_slice(code, &value.to_be_bytes())?;
            }
        }
        Loc | Arg | VarRef => {
            if let Some(Op::Slot(slot)) = operands.first() {
                write_slot(code, *slot)?;
            }
        }
        Atom | AtomU8 | AtomU16 | AtomLabelU8 | AtomLabelU16 => {
            if let Some(Op::AtomId(index)) = operands.first() {
                crate::alloc::try_extend_slice(code, &index.to_be_bytes())?;
            }
            // The trailing immediate means different things per format, and the
            // atom forms that carry a *label* have to resolve it like any other
            // jump, so they cannot share the `U8`/`U16` arms above.
            match info.format {
                AtomU8 | AtomLabelU8 => {
                    if let Some(value) = operands.get(1).and_then(operand_uint) {
                        crate::alloc::try_push(code, value as u8)?;
                    }
                }
                AtomU16 | AtomLabelU16 => {
                    if let Some(value) = operands.get(1).and_then(operand_uint) {
                        crate::alloc::try_extend_slice(code, &(value as u16).to_be_bytes())?;
                    }
                }
                _ => {}
            }
        }
        NpopU16 => {
            for operand in operands.iter().take(2) {
                if let Some(value) = operand_uint(operand) {
                    crate::alloc::try_extend_slice(code, &(value as u16).to_be_bytes())?;
                }
            }
        }
        Label | Label8 | Label16 | LabelU16 => {
            if let Some(Op::Label(label)) = operands.first() {
                // Labels were already remapped to kept-instruction indices.
                let Some(&target) = offsets.get(label.0 as usize) else {
                    debug_assert!(false, "label {} is past the end", label.0);
                    return Ok(());
                };
                let relative = target as i64 - (position as i64 + 1);
                match info.format {
                    Label8 => crate::alloc::try_push(code, relative as i8 as u8)?,
                    Label16 => {
                        crate::alloc::try_extend_slice(
                            code,
                            &(relative as i16 as u16).to_be_bytes(),
                        )?;
                    }
                    // `label_u16` stores the target followed by an unrelated u16.
                    LabelU16 => {
                        crate::alloc::try_extend_slice(code, &(relative as i32).to_be_bytes())?;
                        if let Some(value) = operands.get(1).and_then(operand_uint) {
                            crate::alloc::try_extend_slice(code, &(value as u16).to_be_bytes())?;
                        }
                    }
                    _ => crate::alloc::try_extend_slice(code, &(relative as i32).to_be_bytes())?,
                }
            }
        }
    }
    Ok(())
}

fn operand_int(op: &Op) -> Option<i32> {
    match op {
        Op::Int(value) => Some(*value),
        _ => None,
    }
}

fn operand_uint(op: &Op) -> Option<u32> {
    match op {
        Op::Const(value) | Op::AtomId(value) => Some(*value),
        Op::Int(value) => Some(*value as u32),
        _ => None,
    }
}

/// Disassemble a compiled function.
pub fn disassemble(function: &CompiledFunction) -> String {
    disasm::disassemble_program(function)
}

/// How many of an object pattern's keys are computed.
///
/// Only the count matters: a rest element needs a run-time key log exactly when at least one
/// key is not a literal, and the log is sized by walking the pattern anyway.
fn computed_key_count(properties: &[Option<PatternElement>]) -> usize {
    properties
        .iter()
        .flatten()
        .filter(|element| {
            matches!(
                element,
                PatternElement::Property {
                    key: PropName::Computed(_),
                    ..
                }
            )
        })
        .count()
}

/// The hidden local that holds a `with` statement's object.
///
/// Derived from the statement's source offset rather than from a counter, so hoisting and
/// emission agree on the name: a function declaration inside the block is compiled during
/// hoisting, which runs before the block's own code is emitted, and its body still has to
/// guard `with`-shadowed names against this local. The reference numbers these in source
/// order, which the offset reproduces.
fn with_local_name(offset: u64) -> PResult<String> {
    crate::alloc::try_format(format_args!("<with{offset}>"))
}
