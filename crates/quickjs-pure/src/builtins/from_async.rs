//! `Array.fromAsync` (ES2024 §23.1.2.2), as a built-in *async function*.
//!
//! The algorithm itself is written in JavaScript, in `from_async.js`, and compiled at
//! **build** time into an ordinary function object's bytecode. That is unusual for this crate — every other
//! builtin is a Rust `NativeFn` — but `fromAsync` is specified as an async function, and
//! the difference is observable:
//!
//! * It must answer a *promise* even when it fails, including when `mapfn` is not
//!   callable: `Array.fromAsync([], null)` rejects rather than throwing to its caller.
//! * It has two `await` points, and the spec's `IfAbruptCloseAsyncIterator` steps mean
//!   the iterator is closed *after* the mapped value rejects, not before. Six tests pin
//!   down exactly how many times a thenable's `then` runs (`…-awaits-once.js`).
//!
//! A native function would have to hand-roll that state machine: thread a promise
//! capability through every step of a loop that parks between iterations, with the
//! `return()` call itself being awaited. The engine already has exactly this machinery —
//! an async function's body runs as a coroutine that parks on `await` — so writing the
//! loop as an async function reuses it instead of duplicating it. The Rust side is then
//! only responsible for compiling the source, checking that it produced the function it
//! expected, and installing it with the right attributes.
//!
//! What is *not* reimplemented in JavaScript: `Symbol.asyncIterator`, `Symbol.iterator`,
//! promises, and `Reflect.construct`. The script is a client of the engine's own
//! intrinsics, so a change to them cannot silently diverge from a copy kept here. It
//! also never reads a global by name except through the intrinsics it captures into
//! module-private consts at compile time, so a script that replaces `Array` or
//! `Promise` afterwards cannot change `fromAsync`'s behaviour.

use crate::builtins::builtin_bytecode;
use crate::interp::{Interp, JsResult, Signal};
use crate::object::Property;
use crate::value::Value;

/// The implementation, as an async function expression, in `from_async.js`.
///
/// Written as `async function fromAsync(...)` so the compiled function has the right name
/// and so the source reads like the spec; every step cites the spec step it implements
/// (the numbered list in §23.1.2.2 is one long `Repeat`). It is compiled at *build* time by
/// `scripts/gen-builtin-bytecode.py` and embedded as [`builtin_bytecode::FROM_ASYNC`] —
/// compiling it here on every start was 79% of `qjs -e '1+1'`'s instructions.
///
/// The `.js` file beside this one is the source of truth; the blob is generated from it and
/// `scripts/gen-builtin-bytecode.py --check` fails the build when the two disagree.
/// Evaluate the precompiled [`builtin_bytecode::FROM_ASYNC`] blob and return the
/// `fromAsync` function object it evaluates to.
///
/// The script is an IIFE that hands the function back, so nothing is left on the global
/// object and no name can collide with a script's own. Compiling it here means a syntax
/// error would be this crate's bug, not a user's, so it is reported as an internal
/// failure rather than as a JavaScript exception.
fn build(interp: &mut Interp<'_>) -> JsResult<Value> {
    let value = interp.eval_builtin_bytecode(builtin_bytecode::FROM_ASYNC)?;
    let Value::Object(function) = &value else {
        return Err(Signal::Throw(interp.make_error(
            "InternalError",
            "fromAsync source did not produce a function",
        )));
    };
    if !function.is_callable() {
        return Err(Signal::Throw(
            interp.make_error("InternalError", "fromAsync source is not callable"),
        ));
    }
    Ok(value)
}

/// Install `Array.fromAsync`.
///
/// The `name`/`length` a script observes come from the function itself: the source
/// declares `async function fromAsync(items, mapper, thisArg)`, which gives the name and
/// a length of 1. `length` is not writable and `name` is not either, matching every
/// other builtin, so both are pinned here rather than left to the declaration.
pub fn install(interp: &mut Interp<'_>) {
    let global = interp.realm.global.clone();
    let Some(Value::Object(constructor)) = global.own_property("Array").and_then(|p| p.value)
    else {
        return;
    };
    let function = match build(interp) {
        Ok(value) => value,
        // A failure with the heap over its limit is the host's setting talking, not a bug: leaving `Array.fromAsync`
        // undefined makes it visible (`typeof Array.fromAsync === "undefined"`) instead of
        // fabricating a half-working method, and the panic is what makes it audible.
        //
        // A realm under a `--memory-limit` too small to hold it is a configuration, and
        // `qjs.c` reports it as `cannot allocate JS context` rather than crashing. Aborting
        // here would turn a supported flag into a core dump, so this returns and lets the
        // caller's own check report the shortage once. Every other failure is an engine bug
        // and deserves the panic.
        Err(Signal::Throw(reason)) => {
            if interp.heap.over_limit() {
                return;
            }
            let text = interp.describe_exception(&reason);
            panic!("fromAsync source failed: {text}");
        }
        Err(_) => return,
    };
    let Value::Object(function) = &function else {
        return;
    };
    let constructor = constructor.clone();
    // The spec makes every builtin function inherit from `Function.prototype`, and says
    // so explicitly for one that is not a constructor. A function created by `async
    // function` inherits from `%AsyncFunction.prototype%` instead, which is observable:
    // `Object.getPrototypeOf(Array.fromAsync) === Function.prototype` has to hold. The
    // prototype is replaced here rather than by building the function another way, and
    // the missing `prototype` property is already right — an async function has none.
    function.set_proto(Some(interp.realm.function_proto.clone()));
    // `length` is not writable and not enumerable, but it *is* configurable, like every
    // other builtin's. The declaration already gives length 1; this pins the attributes.
    function.define(
        "length",
        Property {
            value: Some(Value::Int(1)),
            writable: false,
            enumerable: false,
            configurable: true,
            getter: None,
            setter: None,
            descriptor_fields: None,
        },
    );
    constructor.define(
        "fromAsync",
        Property::with_attributes(Value::Object(function.clone()), true, false),
    );
}
