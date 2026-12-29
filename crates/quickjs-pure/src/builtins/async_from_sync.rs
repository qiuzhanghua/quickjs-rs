//! `%AsyncFromSyncIteratorPrototype%` — the wrapper `for await` and `yield*` put around a
//! synchronous iterator.
//!
//! §27.1.4 `CreateAsyncFromSyncIterator` is not an optimisation: it changes what a script
//! observes. Every `next`/`return`/`throw` result's `value` goes through
//! `PromiseResolve(%Promise%, value)`, which reads `value.constructor` — so a poisoned
//! getter there has to reject the promise the caller is holding — and a rejection closes the
//! underlying synchronous iterator before the caller sees it. Handing the raw synchronous
//! iterator over (which is what the fallback in `GetIterator(obj, async)` used to do) skips
//! both, and every `AsyncFromSyncIteratorPrototype` case in the suite is about one of them.
//!
//! As with `Array.fromAsync`, the algorithm is written in JavaScript (`async_from_sync.js`)
//! and compiled once at **build** time. The state machine it needs — a promise capability that settles from a
//! `then` callback, a synchronous `IteratorClose` folded into a rejection — is exactly the
//! machinery the engine's own async functions run on, so writing it here instead of threading
//! it through Rust natives reuses that machinery rather than duplicating it.

use crate::builtins::builtin_bytecode;
use crate::interp::{Interp, JsResult, Signal};
use crate::value::Value;

/// Evaluate the precompiled [`builtin_bytecode::ASYNC_FROM_SYNC`] blob and answer the
/// factory function.
///
/// `createAsyncFromSyncIterator(syncIteratorRecord)` answers the wrapper object. The record is
/// `{ iterator, next }` — the pair `GetIterator` captured, so a `next` that is later replaced
/// on the iterator is not re-read (the spec's `[[SyncIteratorRecord]]` holds the method).
///
/// The source lives in `async_from_sync.js` and is compiled at **build** time by
/// `scripts/gen-builtin-bytecode.py`; compiling it during `install` was part of the 79% of
/// `qjs -e '1+1'`'s instructions that process start was spending on a lexer.
pub fn build(interp: &mut Interp<'_>) -> JsResult<Value> {
    // `$performThen` exists only while the prelude runs: it captures the helper into a
    // closure variable, and the global is gone afterwards so no script can see it.
    let helper = interp.box_alloc(interp.try_new_native("$performThen", 3, perform_then_helper))?;
    let global = interp.realm.global.clone();
    global.define_data("$performThen", Value::Object(helper));
    let evaluated = interp.eval_builtin_bytecode(builtin_bytecode::ASYNC_FROM_SYNC);
    let _ = interp.delete_property(&global, "$performThen");
    let value = evaluated?;
    let Value::Object(function) = &value else {
        return Err(Signal::Throw(interp.make_error(
            "InternalError",
            "async-from-sync source did not produce a function",
        )));
    };
    if !function.is_callable() {
        return Err(Signal::Throw(interp.make_error(
            "InternalError",
            "async-from-sync source is not callable",
        )));
    }
    Ok(value)
}

/// `PerformPromiseThen`, for the prelude above.
fn perform_then_helper(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(Value::Object(promise)) = args.first() else {
        return Err(interp.type_error("performThen needs a promise"));
    };
    interp.perform_then(promise, args.get(1).cloned(), args.get(2).cloned())?;
    Ok(Value::Undefined)
}

/// Install the factory under a hidden name so `GetIterator(obj, async)` can reach it.
///
/// A failure is fatal for the same reason `Array.fromAsync`'s is: the source is this crate's
/// own, so a syntax error is a bug here rather than a script's. A heap over its limit is the
/// host's setting talking, and is left as a missing wrapper rather than a panic.
pub fn install(interp: &mut Interp<'_>) {
    let factory = match build(interp) {
        Ok(value) => value,
        Err(Signal::Throw(reason)) => {
            if interp.heap.over_limit() {
                return;
            }
            let text = interp.describe_exception(&reason);
            panic!("async-from-sync source failed: {text}");
        }
        Err(_) => return,
    };
    interp.realm.async_from_sync = Some(factory);
}
