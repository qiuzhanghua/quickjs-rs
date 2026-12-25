//! The bytecode representation of a function.
//!
//! Compilation happens in two phases, exactly as in the reference implementation:
//!
//! * **Unresolved** ([`FunctionBuilder`]): jump targets are label ids and every
//!   variable is still described by its declaration, not its storage class.
//! * **Resolved** ([`Function`]): jump targets are byte offsets and every
//!   variable reference names its storage class (`arg`, `loc`, `var_ref` or
//!   `var`), so the bytecode can be executed and serialised.
//!
//! The split matters for testing: each phase can be compared against the
//! corresponding pass of the reference compiler.

use crate::opcode::Opcode;
use js_parse::Wtf8;
use std::fmt;

/// One entry of a function's atom table.
///
/// The reference keeps two kinds of atom in one namespace, and the distinction is
/// visible in the bytecode: an *array-index* atom is not a string at all but a
/// tagged `uint32`, which is why `{ 2: x }` disassembles as `define_field 2` while
/// `{ "1.5": x }` prints `define_field "1.5"`. Collapsing the two would make the
/// disassembly wrong and lose information on the way back in, so the kind is
/// carried here.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Atom {
    /// An interned string.
    ///
    /// A [`Wtf8`], because a string *literal* is interned as an atom and may hold an
    /// unpaired surrogate (`"\uD800"`). Every other atom is an identifier or a property
    /// name taken from source text, which is valid UTF-8 by construction.
    Str(Wtf8),
    /// A canonical array index, held as a number rather than a string.
    Index(u32),
    /// The reference's `JS_ATOM_NULL`: no name at all.
    ///
    /// Only a handful of opcodes take one — `throw_error` with the generic message, and
    /// `delete super.x` — and the dump prints it as `<null>` rather than as an empty string,
    /// which is why it is a variant instead of `Str(String::new())`.
    Null,
}

impl Atom {
    /// The atom the reference's `JS_NewAtomStr` would make of `text`.
    ///
    /// A canonical array index no greater than `2^31 - 1` is never interned as a
    /// string: the reference returns a tagged integer instead. Anything else —
    /// `"007"`, `"1e2"`, `"-0"`, or an index past the tag range — stays a string.
    pub fn from_text(text: &str) -> Atom {
        match canonical_array_index(text) {
            Some(index) => Atom::Index(index),
            None => Atom::Str(Wtf8::new(text)),
        }
    }

    /// The same, for a string that may hold an unpaired surrogate.
    ///
    /// The index rule still applies, and only to text that has a `&str` form at all: a
    /// surrogate-containing string cannot be a canonical array index, so it keeps its
    /// bytes and is interned as a string.
    pub fn from_wtf8(text: &Wtf8) -> Atom {
        match text.as_str() {
            Some(plain) => Atom::from_text(plain),
            None => Atom::Str(text.clone()),
        }
    }

    /// The text form, for callers that only care about the name.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Atom::Str(text) => text.as_str(),
            Atom::Index(_) | Atom::Null => None,
        }
    }

    /// The text form even when it holds an unpaired surrogate.
    pub fn as_wtf8(&self) -> Option<&Wtf8> {
        match self {
            Atom::Str(text) => Some(text),
            Atom::Index(_) | Atom::Null => None,
        }
    }
}

impl fmt::Display for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Atom::Str(text) => write!(f, "{}", text.to_string_lossy()),
            Atom::Index(index) => write!(f, "{index}"),
            Atom::Null => write!(f, "null"),
        }
    }
}

/// `is_num_string` from the reference: the canonical decimal spelling of an index
/// small enough to be tagged (at most `2^31 - 1`).
///
/// Canonical means no sign, no leading zeros and no other characters, so `"10"`
/// qualifies while `"007"`, `"-0"` and `"1e2"` do not.
pub(crate) fn canonical_array_index(text: &str) -> Option<u32> {
    // `2^31 - 1` has ten digits, which bounds how long a canonical index can be.
    if text.is_empty() || text.len() > 10 {
        return None;
    }
    let bytes = text.as_bytes();
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() != 1 {
        return None;
    }
    let value: u32 = text.parse().ok()?;
    (value <= 0x7fff_ffff).then_some(value)
}

/// How a function was declared. Determines the calling convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionKind {
    /// A plain function.
    Normal,
    /// `function*`
    Generator,
    /// `async function`
    Async,
    /// `async function*`
    AsyncGenerator,
}

impl FunctionKind {
    /// Whether the function is a generator (plain or async).
    pub fn is_generator(self) -> bool {
        matches!(self, FunctionKind::Generator | FunctionKind::AsyncGenerator)
    }

    /// Whether the function is async (plain or generator).
    pub fn is_async(self) -> bool {
        matches!(self, FunctionKind::Async | FunctionKind::AsyncGenerator)
    }
}

/// What a declared name is used for, which decides how it is displayed and how
/// the function prologue initialises it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VarKind {
    /// An ordinary binding.
    Normal,
    /// A lexical binding holding a hoisted function declaration.
    FunctionDecl,
    /// A lexical binding holding a hoisted async/generator function declaration.
    NewFunctionDecl,
    /// A `catch` parameter.
    Catch,
    /// A name bound by a *destructuring* `catch` parameter.
    ///
    /// It is a `let` in every way that decides scope — the reference's dump prints
    /// `0: let e` for `catch ({e})` — except that it is initialised as the handler is
    /// entered, so neither a read nor a write needs the dead-zone check that an ordinary
    /// `let` does.
    LexicalCatch,
    /// The name bound to a named function expression, visible inside itself.
    FunctionName,
    /// A private class field.
    PrivateField,
    /// A private class method.
    PrivateMethod,
    /// A private class getter.
    PrivateGetter,
    /// A private class setter.
    PrivateSetter,
    /// A private class accessor pair (`get` and `set` sharing one name).
    PrivateGetterSetter,
    /// A global function declaration.
    GlobalFunctionDecl,
    /// A `using` declaration's binding.
    Using,
    /// The hidden local holding a `using` declaration's cached dispose method.
    UsingMethod,
    /// The hidden local holding a `with` statement's boxed object.
    ///
    /// Marked rather than merely named so the runtime can find the active ones without
    /// guessing from a name prefix: an `eval` inside a `with` has to resolve names
    /// against these objects before it reaches the realm.
    With,
}

impl VarKind {
    /// The word the disassembler prints for this kind.
    pub fn label(self) -> &'static str {
        match self {
            VarKind::Catch => "catch",
            VarKind::LexicalCatch => "let",
            VarKind::FunctionDecl | VarKind::NewFunctionDecl | VarKind::GlobalFunctionDecl => {
                "function"
            }
            _ => "",
        }
    }

    /// Whether the binding is initialised when the function is entered.
    pub fn is_hoisted_declaration(self) -> bool {
        matches!(self, VarKind::FunctionDecl | VarKind::NewFunctionDecl)
    }
}

/// The name of a binding the source never named.
///
/// A pattern parameter occupies one argument slot but binds several names, so the slot
/// itself has no name; the reference gives it `JS_ATOM_NULL`, which its dump prints as
/// `<null>`. Keeping the same spelling here keeps the dump byte-identical and makes the
/// anonymous slots easy to spot.
pub const ANONYMOUS_BINDING: &str = "<null>";

/// A declared variable: an argument or a local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarDef {
    /// The name, as written.
    pub name: String,
    /// Whether the binding is immutable.
    pub is_const: bool,
    /// Whether the binding is block-scoped (`let`/`const`/`class`).
    pub is_lexical: bool,
    /// What the binding is used for.
    pub kind: VarKind,
    /// Whether a closure captures this variable, which forces it into a
    /// heap-allocated reference cell.
    pub is_captured: bool,
    /// The lexical scope the binding belongs to.
    ///
    /// Scope 0 is the function scope, where `var` and hoisted function
    /// declarations live; the body and every block introduce a child scope. A
    /// binding only exists between its scope's entry and exit, which is what the
    /// runtime uses to swap `let`/`const` bindings in and out.
    pub scope_level: u32,
    /// Index of the next block-scoped variable in the enclosing scope chain, or
    /// `None` for a `var` (which is visible in the whole function).
    ///
    /// The reference stores this in `JSVarDef::scope_next` and only fills it in
    /// when `scope_level != 0`; the interpreter walks the chain to instantiate
    /// and close the `let`/`const` bindings that are live at a given point.
    pub scope_next: Option<i32>,
}

impl VarDef {
    /// A plain `var` binding.
    pub fn var(name: impl Into<String>) -> VarDef {
        VarDef {
            name: name.into(),
            is_const: false,
            is_lexical: false,
            kind: VarKind::Normal,
            is_captured: false,
            scope_level: 0,
            scope_next: None,
        }
    }

    /// Whether reading this binding can hit the temporal dead zone, i.e. it is
    /// `let`/`const`/`class` and therefore starts out uninitialised.
    pub fn needs_check(&self) -> bool {
        self.is_lexical && self.kind != VarKind::LexicalCatch
    }

    /// A `let` binding.
    pub fn lexical(name: impl Into<String>) -> VarDef {
        VarDef {
            is_lexical: true,
            ..VarDef::var(name)
        }
    }

    /// A `const` binding.
    pub fn constant(name: impl Into<String>) -> VarDef {
        VarDef {
            is_lexical: true,
            is_const: true,
            ..VarDef::var(name)
        }
    }

    /// The word the disassembler prints for this definition.
    pub fn label(&self) -> &'static str {
        let kind = self.kind.label();
        if !kind.is_empty() {
            return kind;
        }
        if self.is_const {
            "const"
        } else if self.is_lexical {
            "let"
        } else {
            "var"
        }
    }
}

/// Where a captured variable actually lives, and therefore how a closure
/// reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClosureType {
    /// A local of the parent function (`[loc<n>]`).
    Local,
    /// An argument of the parent function (`[arg<n>]`).
    Arg,
    /// A reference cell in the parent function (`[ref<n>]`).
    Ref,
    /// A global, reached through the reference table by index.
    GlobalRef,
    /// A global declared in this script.
    GlobalDecl,
    /// A global reached by name.
    Global,
    /// A module-level declaration.
    ModuleDecl,
    /// A module import binding.
    ModuleImport,
}

impl ClosureType {
    /// The suffix the disassembler prints.
    pub fn describe(self) -> &'static str {
        match self {
            ClosureType::Local => "loc",
            ClosureType::Arg => "arg",
            ClosureType::Ref => "ref",
            ClosureType::GlobalDecl => "global_decl",
            ClosureType::Global => "global",
            ClosureType::ModuleDecl => "module_decl",
            ClosureType::ModuleImport => "module_import",
            ClosureType::GlobalRef => "global_ref",
        }
    }
}

/// One captured variable of a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureVar {
    /// The name, as written in the enclosing function.
    pub name: String,
    /// Whether the captured binding is immutable.
    pub is_const: bool,
    /// Whether the captured binding is block-scoped.
    pub is_lexical: bool,
    /// Whether the captured binding is a hoisted **function declaration**.
    ///
    /// Only the *global* case needs to know: an `eval` that declares a function
    /// establishes it with `CanDeclareGlobalFunction`, which refuses a non-configurable
    /// property unless it is a writable, enumerable data property. `CanDeclareGlobalVar`
    /// — the `var` rule — accepts anything that merely exists. `eval("function NaN(){}")`
    /// is therefore a `TypeError` while `eval("var NaN")` is fine
    /// (`eval-code/direct/non-definable-global-function`).
    pub is_function_decl: bool,
    /// How the closure reaches it.
    pub closure_type: ClosureType,
    /// Index into the parent's locals, arguments or reference cells.
    pub var_idx: u16,
}

/// A constant in the pool.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Constant {
    /// A number.
    Number(f64),
    /// A string.
    ///
    /// A [`Wtf8`] for the same reason an atom is one: the literal may hold an unpaired
    /// surrogate, and the constant is the literal.
    String(Wtf8),
    /// A BigInt literal: digits and radix.
    BigInt {
        /// Digits, without prefix or separators.
        digits: String,
        /// 2, 8, 10 or 16.
        radix: u32,
    },
    /// A nested function, referenced by `fclosure`.
    Function(Box<Function>),
    /// A template object: one call site's chunks.
    ///
    /// The *raw* text is carried as well as the cooked text because `String.raw` reads
    /// it back verbatim, and a tagged template may legally contain an invalid escape
    /// sequence whose cooked form is `undefined`.
    Template {
        /// A realm-wide identity for this source location.
        ///
        /// §13.2.8.1 keys the template registry by *parse node*, and the runtime needs
        /// something equally stable: two closures made from one function body must share
        /// the template object, while two `eval` calls of the same text must not. A closure
        /// gets a freshly built `CompiledCode` in this engine, so the code object cannot be
        /// the key; a counter taken at compile time is stable for every closure of the site
        /// and fresh for every compilation unit.
        site: u32,
        /// Cooked text; `None` for a chunk with an invalid escape sequence.
        cooked: Vec<Option<Wtf8>>,
        /// Source text of each chunk, verbatim.
        raw: Vec<String>,
    },
}

impl Constant {
    /// A short description for disassembly, matching the reference's
    /// `JS_PrintValue` for the cases the compiler can produce.
    pub fn describe(&self) -> String {
        match self {
            Constant::Number(n) => format_number(*n),
            Constant::String(s) => format!("\"{}\"", escape_js_string(&s.to_string_lossy())),
            // The reference prints BigInts in decimal, whatever the source radix.
            Constant::BigInt { digits, .. } => format!("{digits}n"),
            Constant::Function(f) => {
                // The reference prints the function's name atom, which is `<null>`
                // for an anonymous function expression.
                if f.name.is_empty() {
                    "[bytecode <null>]".to_string()
                } else {
                    format!("[bytecode {}]", f.name)
                }
            }
            Constant::Template { cooked, .. } => {
                let parts: Vec<String> = cooked
                    .iter()
                    .map(|q| {
                        q.clone()
                            .map(|text| text.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "undefined".to_string())
                    })
                    .collect();
                format!("template object [{}]", parts.join(", "))
            }
        }
    }
}

/// Format a number the way the reference implementation prints it.
fn format_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    if value == value.trunc() && value.abs() < 1e21 {
        return format!("{}", value as i64);
    }
    format!("{value}")
}

/// Escape a string for the double-quoted form the disassembler prints.
fn escape_js_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// An operand of an instruction during compilation, before addresses are known.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operand {
    /// No operand.
    None,
    /// A label, resolved to a byte offset.
    Label(u32),
    /// A local slot index.
    Loc(u32),
    /// An argument slot index.
    Arg(u32),
    /// A closure variable index.
    VarRef(u32),
    /// A constant pool index.
    Const(u32),
    /// An atom (an interned name), stored as its UTF-8 text before interning.
    Atom(String),
    /// A small unsigned immediate.
    U8(u8),
    /// A small signed immediate.
    I8(i8),
    /// A medium unsigned immediate.
    U16(u16),
    /// A medium signed immediate.
    I16(i16),
    /// A signed 32-bit immediate.
    I32(i32),
    /// An unsigned 32-bit immediate.
    U32(u32),
}

/// A resolved instruction: opcode plus the operands encoded in its payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Instruction {
    /// The instruction.
    pub op: Opcode,
    /// Operands in the order the encoding stores them.
    pub operands: Vec<Operand>,
}

impl Instruction {
    /// An instruction with no operands.
    pub fn new(op: Opcode) -> Instruction {
        Instruction {
            op,
            operands: Vec::new(),
        }
    }

    /// An instruction with one operand.
    pub fn with(op: Opcode, operand: Operand) -> Instruction {
        Instruction {
            op,
            operands: vec![operand],
        }
    }
}

/// Where a variable lives in the resolved function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Storage {
    /// Argument slot.
    Arg(u32),
    /// Local slot.
    Loc(u32),
    /// Closure reference.
    VarRef(u32),
    /// Global, by atom.
    Global,
}

/// A stretch of bytecode and the source position it came from.
///
/// One entry per run of instructions that share a position, ordered by `pc`, which is
/// what [`Function::position_at`] binary searches. This is the port of the reference's
/// `pc2line` table: it is how a stack trace says `file:line:col` for a frame that is
/// deep inside a function rather than at its first statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    /// Byte offset in [`Function::code`] where this position takes over.
    pub pc: u32,
    /// 1-based line.
    pub line: u32,
    /// 1-based column, in UTF-16 code units like every other position here.
    pub column: u32,
}

/// A compiled function.
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    /// The function's name; `<eval>` for a script body.
    pub name: String,
    /// The declaration form.
    pub kind: FunctionKind,
    /// Whether the body is strict.
    pub strict: bool,
    /// Whether this is a **derived** class constructor (`class D extends B`).
    ///
    /// §15.7.1 step 12: a derived constructor that returns a non-object is a `TypeError`,
    /// where a base one silently keeps `this`. The runtime cannot tell the two apart from
    /// the bytecode alone, so the flag rides along.
    pub is_derived_constructor: bool,
    /// Whether this is a **script**, `eval` or module body rather than a function.
    ///
    /// The distinction is observable to an `eval` inside it: §19.2.1.1 asks the *caller's*
    /// function for `new.target`, and a script body has none — `eval('new.target')` at the
    /// top level is a `SyntaxError`, not `undefined`.
    pub is_script_body: bool,
    /// Whether this came from an arrow function.
    ///
    /// An arrow has no `this` and no `new.target` of its own, so the runtime has to know
    /// to look outward for both — an `eval` inside an arrow sees the enclosing function's
    /// receiver, not the arrow's.
    pub is_arrow: bool,
    /// Whether `new.target` may be written directly in this body.
    ///
    /// §15.8.1 makes `new.target` a syntactic form whose target is the enclosing function,
    /// so it is legal in a function body and an arrow inside one, and nowhere else. A
    /// direct `eval` inherits the answer from its call site — which is *lexical*, not
    /// dynamic: `function f(){ (function(){ eval("new.target") })() }` is legal because `f`
    /// is a function, even though the dynamically enclosing frame at the call is one too
    /// and an eval at the top level is not. Recording it on the compiled function is what
    /// lets `eval` answer that without scanning the run-time stack
    /// (`eval-code/direct/new.target`, `staging/sm/class/newTargetEval`).
    pub new_target_allowed: bool,
    /// Whether `super.x` may be written directly in this body.
    ///
    /// A method, an accessor, a class field initialiser and a static block have a
    /// `[[HomeObject]]`; an ordinary function does not, and neither does an arrow — but an
    /// arrow *inherits* one from the method it was written in, and so does a direct `eval`
    /// there. This is the `has_home_object` half of the reference's function flags.
    pub super_allowed: bool,
    /// Whether `super()` may be written directly in this body.
    ///
    /// Only a derived class constructor has it, and an arrow inherits it lexically for the
    /// same reason. A direct `eval` does too: `eval("super()")` inside such a constructor
    /// builds the caller's `this` (`eval-code/direct/super-call-arrow`).
    pub super_call_allowed: bool,
    /// Whether the parameter list contains a default expression, and so gets a variable
    /// environment of its own (`PARAM_SCOPE` in the compiler).
    ///
    /// The runtime needs this for two things a direct `eval` can observe: where a `var`
    /// it declares belongs (the parameter environment, while the defaults are still being
    /// evaluated), and which bindings a closure created there may see.
    pub has_parameter_expressions: bool,
    /// Whether the parameter list is *simple* in the spec's sense
    /// (`IsSimpleParameterList`): every parameter is a plain binding identifier, with no
    /// default, no rest and no destructuring.
    ///
    /// This is what decides whether a sloppy-mode `arguments` is *mapped*. It is not the
    /// same question as `has_parameter_expressions`, which is about the separate
    /// parameter environment: `function f([a])` has no default expression yet is still a
    /// non-simple list, and its `arguments` must not alias the parameter.
    pub simple_parameter_list: bool,
    /// Where the body begins in source order, as `(line, column)`.
    ///
    /// A closure whose creation site is before this was created by a default expression,
    /// so it sees the parameter environment and not the body's. Recorded as a position
    /// rather than a bytecode offset because the instruction stream is rebuilt (frame
    /// prologues are prepended) after the point where the compiler knows the boundary.
    /// `(0, 0)` means "unknown", which is read as "the whole function is its body".
    pub body_start: (u32, u32),
    /// Parameters.
    pub args: Vec<VarDef>,
    /// How many parameters count towards `Function.prototype.length`.
    ///
    /// A parameter with a default or a rest parameter ends the count, because `.length`
    /// is the arity the function can be called with before anything is substituted.
    pub defined_args: u32,
    /// Locals, including the implicit return-value slot named `<ret>`.
    pub vars: Vec<VarDef>,
    /// Captured variables of enclosing functions.
    pub closure_vars: Vec<ClosureVar>,
    /// Constant pool.
    pub cpool: Vec<Constant>,
    /// Atom table: the names this function mentions. The runtime shares one
    /// interned table across the whole program; indexing it per function keeps
    /// the bytecode self-contained and makes disassembly readable.
    pub atoms: Vec<Atom>,
    /// Resolved bytecode.
    pub code: Vec<u8>,
    /// Maximum value-stack depth.
    pub stack_size: u32,
    /// Source positions, ordered by bytecode offset.
    pub positions: Vec<LineCol>,
    /// Number of reference cells allocated on entry.
    pub var_ref_count: u32,
    /// Source text, kept for `Function.prototype.toString` and stack traces.
    pub source: Option<String>,
    /// Line of the function's declaration.
    pub line: u32,
    /// Column of the function's declaration.
    pub column: u32,
    /// File name, if known.
    pub filename: Option<String>,
    /// What each direct `eval(...)` call in this function can see.
    ///
    /// Slot resolution for ordinary code happens at compile time, but a direct `eval`
    /// resolves names at *run* time, from a string the compiler never reads. Without
    /// this table the runtime has to guess by name across the whole frame, which picks
    /// the wrong binding when a name is declared twice in sibling scopes:
    ///
    /// ```text
    /// for (let i = 0; i < 3; i++) f(eval);   // this `i`
    /// for (let i = 0; i < 3; i++) f(eval);   // and this one
    /// ```
    ///
    /// The compiler knows exactly which of them is in scope at each call, so it records
    /// the answer here. It is data, not an instruction, so the bytecode stays identical
    /// to the reference's.
    pub eval_sites: Vec<EvalSite>,
    /// The module this body is, when it is one.
    ///
    /// `None` for a script and for every nested function. A module's *requests*,
    /// *imports* and *exports* are data rather than instructions — the body itself reads
    /// its bindings through ordinary closure-variable opcodes, and this is what the host
    /// needs in order to wire those cells up before the body runs.
    pub module: Option<Box<ModuleMeta>>,
}

/// What a module body needs from the host, recorded at compile time.
///
/// The three tables mirror §16.2.1.5's `[[RequestedModules]]`, `[[ImportEntries]]` and
/// `[[LocalExportEntries]]`/`[[IndirectExportEntries]]`/`[[StarExportEntries]]`. They are
/// kept as plain data so linking can be done without looking at bytecode.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModuleMeta {
    /// The modules this one asks for, in source order and de-duplicated by specifier.
    pub requests: Vec<ModuleRequest>,
    /// Where each imported binding lands.
    pub imports: Vec<ImportEntry>,
    /// What this module offers.
    pub exports: Vec<ExportEntry>,
}

/// One `from "…"` of a module.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleRequest {
    /// The specifier as written.
    pub specifier: String,
    /// `with { type: "json" }` and friends, in source order.
    pub attributes: Vec<(String, String)>,
    /// Which phase of the module is wanted.
    ///
    /// §16.2.1.5 de-duplicates `[[RequestedModules]]` on the specifier *and* the phase, so
    /// `import * as a from "m"` next to `import defer * as b from "m"` is two requests for
    /// one module — which is what lets the same module have both an eager and a deferred
    /// namespace.
    pub phase: js_parse::ast::ImportPhase,
}

/// One imported binding.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportEntry {
    /// Index into [`ModuleMeta::requests`].
    pub module: u32,
    /// The name imported from it; ignored when `is_star`.
    pub name: String,
    /// Which module variable holds it — the closure-variable index in the body.
    pub var_idx: u32,
    /// `import * as ns from "m"`: the binding is the module's namespace object.
    pub is_star: bool,
    /// Which phase of the module the binding reads.
    ///
    /// Only `import defer * as ns` is both `is_star` and `Defer`; every other combination
    /// either does not exist in the grammar or is the evaluation phase.
    pub phase: js_parse::ast::ImportPhase,
}

/// One exported name.
///
/// The four forms are the ones §16.2.1.5 distinguishes, and they resolve differently:
/// a local export names a variable of this module, an indirect one names a name in
/// another module, a star export forwards everything, and a star-as export forwards the
/// whole namespace under one name.
#[derive(Debug, Clone, PartialEq)]
pub enum ExportEntry {
    /// `export { a }` / `export var a` / `export default …`
    Local {
        /// The name the outside sees.
        export_name: String,
        /// The module variable behind it.
        var_idx: u32,
    },
    /// `export { a as b } from "m"`
    Indirect {
        /// The name the outside sees.
        export_name: String,
        /// Index into [`ModuleMeta::requests`].
        module: u32,
        /// The name to look up in that module.
        import_name: String,
    },
    /// `export * from "m"`
    Star {
        /// Index into [`ModuleMeta::requests`].
        module: u32,
    },
    /// `export * as ns from "m"`
    StarAs {
        /// The name the outside sees.
        export_name: String,
        /// Index into [`ModuleMeta::requests`].
        module: u32,
    },
}

/// One direct `eval(...)` call site and the bindings visible at it.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalSite {
    /// Source position of the start of the call, which is how the runtime finds the site:
    /// it asks for the position of the `call` instruction it is executing.
    pub line: u32,
    /// Column of the start of the call.
    pub column: u32,
    /// Source position just past the end of the call expression.
    ///
    /// The runtime needs the whole range, not just the start: a later indirect call such as
    /// `var foo = eval; foo("a+1")` or `(0, eval)("a+1")` must not be mistaken for an
    /// earlier direct site just because it is textually to its right.
    pub end_line: u32,
    /// Column just past the end of the call expression.
    pub end_column: u32,
    /// Visible bindings, innermost scope first, so the first name match wins.
    pub bindings: Vec<EvalVisible>,
    /// The private names the calling code can see, for an `eval` inside a class body.
    ///
    /// `class C { #m = 44; f() { return eval("this.#m") } }` is legal: private names are
    /// lexically scoped and the eval runs inside the caller's scope. The names come from the
    /// *call site's* class, not from the eval'd source, so they have to travel with the site.
    pub private_names: Vec<EvalPrivate>,
    /// Whether `arguments` is a binding at the call site.
    ///
    /// A class field initializer and a static block have none, so `eval('arguments')` in one
    /// is a `SyntaxError`. The eval'd source cannot know that; the call site can.
    pub arguments_allowed: bool,
}

/// One private name an `eval` at a given site can see.
///
/// The same three facts the compiler needs to compile a use of it: what kind of thing the
/// binding holds, and — for an accessor — the companion setter binding.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalPrivate {
    /// The binding name, `#x`.
    pub name: String,
    /// What the binding holds.
    pub kind: EvalPrivateKind,
    /// `#x<set>`, when the class defines a setter for this name.
    pub setter: Option<String>,
}

/// What a private binding holds — the shape [`EvalPrivate`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EvalPrivateKind {
    /// `#x = 1`: a property key.
    Field,
    /// `#m() {}`: the function.
    Method,
    /// `get #a() {}`: the getter function.
    Getter,
    /// `set #a(v) {}` with no getter: a binding that is declared but never filled.
    Setter,
}

/// One binding an `eval` can see.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalVisible {
    /// The name the eval would write.
    pub name: String,
    /// Whether it is a parameter of the function rather than a local.
    pub is_arg: bool,
    /// The slot index within that table.
    pub index: u32,
    /// How many frames up the binding lives: `0` is the function containing the
    /// `eval`, `1` its caller's definition and so on. A direct `eval` sees the whole
    /// chain, and the slot for a name declared in an enclosing function is only known
    /// at compile time.
    ///
    /// Ignored when [`EvalVisible::captured`] is set.
    pub owner: u32,
    /// Whether the binding was forwarded into the `eval`-containing function's own
    /// closure table.
    ///
    /// A name declared in an *enclosing function* has to outlive that function's frame:
    /// `function b(){ let x = 1; return function(){ return eval("x") } }` must still
    /// find `x` after `b` has returned. The `owner` arithmetic above cannot do that —
    /// it reaches into a frame that is gone — so such a binding is captured through the
    /// closure chain instead, exactly as a written reference would be. Then `index` is
    /// an index into the calling function's own `closure_vars` (and its `env.cells`)
    /// rather than into another frame's variable table.
    pub captured: bool,
    /// How an assignment to the binding through the `eval` is answered.
    ///
    /// Only meaningful for a [`EvalVisible::captured`] entry: a local reached through
    /// `owner` still has its declaration in hand, but a forwarded one has only the
    /// closure entry, which keeps `is_const` but not the function-name distinction
    /// below.
    pub read_only: u8,
}

impl EvalVisible {
    /// The binding refuses assignment, and every attempt is a `TypeError`.
    pub const READ_ONLY_CONST: u8 = 1;
    /// The binding is a named function expression's own name: a `TypeError` in strict
    /// mode, silently ignored in sloppy mode (§15.2.5: `SetMutableBinding` with
    /// `S = false` never throws).
    pub const READ_ONLY_FUNCTION_NAME: u8 = 2;
}

impl Function {
    /// Name the script this function belongs to.
    ///
    /// Nested functions inherit it, because a stack trace names every frame with the
    /// file the code came from and the parser does not know file names — the host
    /// does, after the source has already been compiled.
    pub fn set_filename(&mut self, name: &str) {
        self.filename = Some(name.to_string());
        for constant in &mut self.cpool {
            if let Constant::Function(inner) = constant {
                inner.set_filename(name);
            }
        }
    }

    /// The source position of the instruction at `pc`.
    ///
    /// The last entry at or before `pc` wins, so a position applies until the next one
    /// starts. `None` when the function carries no positions at all — a script compiled
    /// without source information.
    pub fn position_at(&self, pc: u32) -> Option<(u32, u32)> {
        let index = match self.positions.binary_search_by_key(&pc, |entry| entry.pc) {
            Ok(index) => index,
            Err(0) => return None,
            Err(index) => index - 1,
        };
        self.positions
            .get(index)
            .map(|entry| (entry.line, entry.column))
    }

    /// Decode the instruction stream back into instructions.
    ///
    /// Labels are already resolved, so a `label` operand is an absolute byte
    /// offset.
    pub fn instructions(&self) -> Vec<(usize, Instruction)> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < self.code.len() {
            let Some(op) = Opcode::from_u8(self.code[pos]) else {
                break;
            };
            let info = op.info();
            let mut operands = Vec::new();
            let payload = &self.code[pos + 1..(pos + info.size as usize).min(self.code.len())];
            crate::disasm::decode_operands(info.format, payload, &mut operands);
            out.push((pos, Instruction { op, operands }));
            pos += info.size as usize;
        }
        out
    }

    /// Byte offsets that are the target of a jump, which the disassembler marks.
    pub fn jump_targets(&self) -> Vec<usize> {
        let mut targets = Vec::new();
        for (pc, instruction) in self.instructions() {
            if instruction.op.info().format.is_label()
                && let Some(target) = instruction.jump_target(pc)
            {
                targets.push(target as usize);
            }
        }
        targets
    }

    /// Total number of variable slots, as the serialiser stores them.
    pub fn slot_count(&self) -> u32 {
        self.args.len() as u32 + self.vars.len() as u32
    }
}

impl fmt::Display for FunctionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            FunctionKind::Normal => "function",
            FunctionKind::Generator => "generator",
            FunctionKind::Async => "async function",
            FunctionKind::AsyncGenerator => "async generator",
        };
        f.write_str(text)
    }
}
