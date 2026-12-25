//! Bytecode compiler: takes the AST and produces the bytecode of a function.
//!
//! The pipeline matches the reference implementation:
//!
//! 1. [`compile`] walks the AST once and emits *unresolved* bytecode, where
//!    every variable reference is a slot in a flat table of arguments, locals
//!    and closure variables, and every jump is a label rather than an offset.
//! 2. [`Function::resolve`] turns those into the final bytecode: variables become
//!    `get_loc`/`get_arg`/`get_var_ref`/`get_var`, jumps become byte offsets, and
//!    the stack size is computed.
//! 3. [`serialize`] writes the result in a self-describing format with a magic
//!    number and a version.
//!
//! Keeping steps 1 and 2 apart is what makes the compiler testable: step 1 can be
//! compared against the reference's pass-1 dump, and step 2 against its pass-3
//! dump.

/// The compiled representation. `bytecode::Function` is the type the engine embeds
/// (`CompiledCode::code`), so this one is part of the promise by necessity rather than by
/// intent — see the `internal` section of `docs/api-surface.txt` for what is not.
mod alloc;
pub mod bytecode;
pub mod disasm;
pub mod number;
pub mod serialize;

/// The instruction set and the compiler's own state machine. `pub` because the engine
/// dispatches on `Opcode` and evaluates `Compiler`'s output; not promised, because a new
/// opcode is a new variant on an enum nobody outside this workspace names.
#[doc(hidden)]
pub mod compiler;
#[doc(hidden)]
pub mod opcode;

// The names a caller actually writes. These stay promised even though the modules holding
// them are hidden: a `pub use` does not inherit `#[doc(hidden)]`, which is exactly the
// mechanism a curated facade needs.
pub use bytecode::{Function, FunctionKind, LineCol, VarDef, VarKind};
pub use compiler::{
    Compiler, EvalCapabilities, IMPORT_META_BINDING, compile_eval_with_private,
    compile_eval_with_private_source, compile_module, compile_module_with_source, compile_script,
    compile_script_suspensible, compile_script_with_source, disassemble,
};
/// Fallible counterparts of the entry points above, for the engine's allocation-failure
/// boundary. Not part of the promise: the promised signatures keep `SyntaxError` and turn an
/// allocation refusal into the historical abort.
#[doc(hidden)]
pub use compiler::{
    compile_eval_with_private_fallible, compile_eval_with_private_source_fallible,
    compile_module_fallible, compile_module_with_source_fallible, compile_script_fallible,
    compile_script_suspensible_fallible, compile_script_with_source_fallible,
};
pub use number::number_to_string;
pub use opcode::{OpFormat, OpInfo, Opcode};
