//! Compile one JavaScript file to a raw bytecode blob on stdout.
//!
//! This is what `scripts/gen-builtin-bytecode.py` calls: the two builtins that are written
//! in JavaScript (`quickjs-pure/src/builtins/*.js`) are compiled once, here, at *build* time
//! and checked in as a `&[u8]`, instead of being compiled on every process start. It reuses
//! `compile_script_source`, so "how is a script compiled" still has exactly one answer; the
//! only thing this adds is writing the blob raw instead of as Rust source (`qjsc -c`).
//!
//! Not part of any product: it exists so the generator does not have to parse `qjsc -c`'s
//! Rust output back into bytes.

use std::io::Write;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: compile_builtin <file.js>");
        std::process::exit(2);
    };
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("compile_builtin: {path}: {error}");
            std::process::exit(1);
        }
    };
    // `<builtin>` is what a stack frame through this code prints, and it is what makes
    // `Function.prototype.toString` answer `[native code]` (§20.2.3.5 requires that of an
    // intrinsic) — see `quickjs-pure/src/builtins/function.rs`. No source text travels in
    // the blob for the same reason: nothing reads it.
    let bytes = match quickjs_aot::compile_script_source(&source, "<builtin>", false) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("compile_builtin: {error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = std::io::stdout().write_all(&bytes) {
        eprintln!("compile_builtin: {error}");
        std::process::exit(1);
    }
}
