//! `Promise`, its prototype, and the combinator statics.
//!
//! Most of the machinery lives in the interpreter: the state is an
//! `ObjectKind::Promise`, and settling, `then` and the microtask queue are internal
//! operations `await` needs too. What is here is the surface a script touches — the
//! constructor, `then`/`catch`/`finally`, and the combinators, all of which are
//! arrangements of `perform_then` and the capability pair.
//!
//! Two things here are `Callable` variants rather than `Native`s. A `NativeFn` is a
//! function pointer and cannot capture, and both the per-element callbacks a combinator
//! installs and the shims `finally` installs have to remember state — so they carry it in
//! the callable itself, the same way `Proxy.revocable`'s `revoke` does.

use crate::builtins::{arg, define_method, install_species_accessor};
use crate::interp::{Interp, JsResult, Signal};
use crate::object::{Callable, CombinatorKind, JsObject, ObjectKind, Property};
use crate::value::Value;
use js_gc::Gc;

/// The `this` of a prototype method, which must be a promise.
fn this_promise(interp: &Interp<'_>, this: &Value) -> Result<Gc<JsObject>, Signal> {
    match this {
        Value::Object(object)
            if object.with(|data| matches!(data.kind, ObjectKind::Promise(_))) =>
        {
            Ok(object.clone())
        }
        _ => Err(interp.type_error("not a promise")),
    }
}

/// An argument as a callable, or `None` when it is not one.
///
/// A non-callable handler is not an error: it is dropped and the settlement passes
/// through, which is what makes `p.then(null, f)` behave as a `catch`.
fn callable(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(value @ Value::Object(object)) if object.is_callable() => Some(value.clone()),
        _ => None,
    }
}

/// `new Promise(executor)`.
///
/// The executor runs **synchronously** — a `resolve` inside it settles the promise before
/// the constructor returns, and only the reactions are deferred.
fn constructor(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let executor = arg(args, 0);
    if !matches!(&executor, Value::Object(object) if object.is_callable()) {
        return Err(interp.type_error("Promise executor is not a function"));
    }
    let (promise, resolve, reject) = interp.new_promise_capability();
    // A throw from the executor rejects the promise rather than escaping. This is the
    // documented way to build a rejected promise: `new Promise(() => { throw e })`.
    if let Err(Signal::Throw(reason)) =
        interp.call_value(executor, Value::Undefined, vec![resolve, reject])
    {
        interp.reject_promise(&promise, reason);
    }
    Ok(Value::Object(promise))
}

/// `Promise.prototype.then(onFulfilled, onRejected)`.
fn then(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let promise = this_promise(interp, &this)?;
    interp.perform_then(&promise, callable(args.first()), callable(args.get(1)))
}

/// `Promise.prototype.catch(onRejected)`.
fn catch(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let promise = this_promise(interp, &this)?;
    interp.perform_then(&promise, None, callable(args.first()))
}

/// `Promise.prototype.finally(onFinally)`.
///
/// Not `then(onFinally, onFinally)`: the callback runs for both outcomes, its return
/// value is *ignored* unless it is a thenable, and the original value or reason continues
/// down the chain. Passing the callback straight to `then` would turn
/// `p.finally(() => 1)` into a promise of `1`.
fn finally(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let promise = this_promise(interp, &this)?;
    let callback = callable(args.first());
    let on_fulfilled = JsObject::function(
        interp.heap,
        Some(interp.realm.function_proto.clone()),
        Callable::FinallyShim {
            callback: callback.clone(),
            fulfilled: true,
        },
    );
    let on_rejected = JsObject::function(
        interp.heap,
        Some(interp.realm.function_proto.clone()),
        Callable::FinallyShim {
            callback,
            fulfilled: false,
        },
    );
    interp.perform_then(
        &promise,
        Some(Value::Object(on_fulfilled)),
        Some(Value::Object(on_rejected)),
    )
}

/// `Promise.resolve(value)`.
fn resolve(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let value = arg(args, 0);
    // A promise is returned as-is, so `Promise.resolve(p) === p`. Only promises of *this*
    // realm can be recognised, which is the only kind this runtime can hold.
    if let Value::Object(object) = &value
        && interp.promise_state(object).is_some()
    {
        return Ok(value);
    }
    interp.promise_resolve_value(value)
}

/// `Promise.reject(reason)`.
fn reject(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let reason = arg(args, 0);
    let promise = interp.new_promise();
    interp.reject_promise(&promise, reason);
    Ok(Value::Object(promise))
}

fn all(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    combinator(interp, this, args, CombinatorKind::All)
}

fn all_settled(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    combinator(interp, this, args, CombinatorKind::AllSettled)
}

fn any(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    combinator(interp, this, args, CombinatorKind::Any)
}

fn race(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    combinator(interp, this, args, CombinatorKind::Race)
}

/// The shared body of `all`/`allSettled`/`any`/`race`.
///
/// Three things about the order are load-bearing and each one is a test:
///
/// * the capability comes **first**, built from `this` — `Promise.all.call(eval, …)` is a
///   `TypeError`, and `Promise.all.call(Sub, …)` has to let `Sub` build the result;
/// * `C.resolve` is read **once**, before the iterator — `invoke-resolve-get-error` counts
///   the reads;
/// * any abrupt completion along the way **rejects** the returned promise rather than
///   throwing, after closing the iterator — that is `IfAbruptRejectPromise`, and without it
///   `Promise.all(false).catch(…)` never runs.
fn combinator(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    kind: CombinatorKind,
) -> JsResult<Value> {
    let (promise, resolve, reject) = interp.new_promise_capability_for(&this)?;
    match perform_combinator(
        interp,
        &this,
        &arg(args, 0),
        kind,
        &promise,
        &resolve,
        &reject,
    ) {
        Ok(()) => Ok(promise),
        // §27.2.4.1.1 step 12: a throw from the loop rejects. A throw from `reject` itself
        // is not caught here — it propagates, which is what the spec's `?` does.
        Err(Signal::Throw(reason)) => {
            interp.call_value(reject, Value::Undefined, vec![reason])?;
            Ok(promise)
        }
        Err(signal) => Err(signal),
    }
}

/// The iteration itself: `PerformPromiseAll` and its three siblings, sharing one shape.
///
/// The per-element callbacks are `Callable::CombinatorSettle` objects holding the `state`
/// object plus the element's index; a `NativeFn` is a plain function pointer and cannot
/// carry either.
#[allow(clippy::too_many_arguments)]
fn perform_combinator(
    interp: &mut Interp<'_>,
    constructor: &Value,
    iterable: &Value,
    kind: CombinatorKind,
    _promise: &Value,
    resolve: &Value,
    reject: &Value,
) -> JsResult<()> {
    // `GetPromiseResolve(C)`: one read, and it must be callable. Read before the iterator
    // because a throwing getter here must still leave the iterable untouched.
    let resolve_method = match constructor.as_object() {
        Some(object) => interp.get_property(object, "resolve")?,
        None => None,
    };
    let resolve_method = match resolve_method {
        Some(Value::Object(object)) if object.is_callable() => Value::Object(object),
        _ => return Err(interp.type_error("constructor has no resolve method")),
    };
    let iterator = interp.get_iterator(iterable)?;
    // The results array is `ArrayCreate(0)` grown per element, not a species array: the
    // spec builds it with the intrinsic, so a species override cannot change it.
    let results = interp.new_array(Vec::new());
    let state = interp.new_object(Some(interp.realm.object_proto.clone()));
    state.define_data("remaining", Value::Int(0));
    state.define_data("results", Value::Object(results.clone()));
    state.define_data("resolve", resolve.clone());
    state.define_data("reject", reject.clone());
    state.define_data("settled", Value::Bool(false));
    let kind_value = match kind {
        CombinatorKind::All => 0,
        CombinatorKind::AllSettled => 1,
        CombinatorKind::Any => 2,
        CombinatorKind::Race => 3,
    };
    state.define_data("kind", Value::Int(kind_value));
    let mut index = 0usize;
    loop {
        // `IteratorStepValue`: an abrupt completion here closes nothing (the iterator is
        // already exhausted or broken), it just propagates to the caller.
        let (element, done) = interp.iterator_step(&iterator)?;
        if done {
            break;
        }
        // Everything from here to the `then` call is inside the spec's try/catch, so a
        // throw has to close the iterator first. Doing it in one place keeps `?` usable.
        // `remaining` grows *before* the attach: a thenable whose `then` runs inline can
        // settle during this call, and a callback that saw `remaining === 0` would settle
        // the outer promise too early.
        state.define_data("remaining", Value::Int(index as i32 + 1));
        let step = (|interp: &mut Interp<'_>| -> JsResult<()> {
            // `Call(resolve, C, «element»)`, then `Invoke(nextPromise, "then", …)`.
            let next_promise =
                interp.call_value(resolve_method.clone(), constructor.clone(), vec![element])?;
            let fulfilled = JsObject::function(
                interp.heap,
                Some(interp.realm.function_proto.clone()),
                Callable::CombinatorSettle {
                    state: state.clone(),
                    index,
                    fulfilled: true,
                },
            );
            let rejected = JsObject::function(
                interp.heap,
                Some(interp.realm.function_proto.clone()),
                Callable::CombinatorSettle {
                    state: state.clone(),
                    index,
                    fulfilled: false,
                },
            );
            interp.invoke_then(
                next_promise,
                Value::Object(fulfilled),
                Value::Object(rejected),
            )
        })(interp);
        if let Err(signal) = step {
            // §7.4.11: only on the throw path, and a failure from `return` is swallowed.
            let _ = close_iterator(interp, &iterator);
            return Err(signal);
        }
        index += 1;
    }
    state.define_data("remaining", Value::Int(index as i32));
    if index == 0 {
        // Inside the loop this is step "if remaining is 0"; with an empty iteration the
        // spec settles from the same place, and `race([])` stays pending forever.
        settle_combinator_empty(interp, &state, &results, kind)?;
    }
    Ok(())
}

/// The `remaining === 0` settlement for an iteration that produced no elements.
fn settle_combinator_empty(
    interp: &mut Interp<'_>,
    state: &Gc<JsObject>,
    results: &Gc<JsObject>,
    kind: CombinatorKind,
) -> JsResult<()> {
    let resolve = state.own_property("resolve").and_then(|p| p.value);
    let reject = state.own_property("reject").and_then(|p| p.value);
    match kind {
        CombinatorKind::All | CombinatorKind::AllSettled => {
            if let Some(resolve) = resolve {
                interp.call_value(
                    resolve,
                    Value::Undefined,
                    vec![Value::Object(results.clone())],
                )?;
            }
        }
        CombinatorKind::Any => {
            if let Some(reject) = reject {
                let error = interp.make_error("AggregateError", "all promises were rejected");
                interp.call_value(reject, Value::Undefined, vec![error])?;
            }
        }
        CombinatorKind::Race => {}
    }
    Ok(())
}

/// `IteratorClose`, ignoring a failure from `return` itself.
///
/// Only used on the throw path, where the original error is the one worth reporting.
fn close_iterator(interp: &mut Interp<'_>, iterator: &crate::interp::Iterator) -> JsResult<()> {
    let Some(source) = iterator.object.as_object().cloned() else {
        return Ok(());
    };
    match interp.get_property(&source, "return")? {
        Some(Value::Object(function)) if function.is_callable() => {
            interp.call_value(Value::Object(function), iterator.object.clone(), Vec::new())?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `Promise.try(callback, ...args)`.
///
/// Calls the callback and settles with its result, turning a synchronous throw into a
/// rejection — the point of it is that the caller need not write
/// `new Promise(resolve => resolve(callback()))`.
fn try_(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let promise = interp.new_promise();
    let callback = arg(args, 0);
    let rest: Vec<Value> = args.iter().skip(1).cloned().collect();
    match interp.call_value(callback, Value::Undefined, rest) {
        Ok(value) => {
            if let Err(Signal::Throw(error)) = interp.resolve_promise_with(&promise, value) {
                interp.reject_promise(&promise, error);
            }
        }
        Err(Signal::Throw(reason)) => interp.reject_promise(&promise, reason),
        Err(other) => return Err(other),
    }
    Ok(Value::Object(promise))
}

/// `Promise.withResolvers()` → `{promise, resolve, reject}`.
fn with_resolvers(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    let (promise, resolve, reject) = interp.new_promise_capability();
    let result = interp.new_object(Some(interp.realm.object_proto.clone()));
    result.define_data("promise", Value::Object(promise));
    result.define_data("resolve", resolve);
    result.define_data("reject", reject);
    Ok(Value::Object(result))
}

/// Install `Promise` and `%Promise.prototype%`.
pub fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp.realm.promise_proto = Some(proto.clone());
    define_method(&proto, "then", 2, then, interp);
    define_method(&proto, "catch", 1, catch, interp);
    define_method(&proto, "finally", 1, finally, interp);
    // `Object.prototype.toString.call(p)` says `[object Promise]` through this.
    let tag = interp.string("Promise");
    proto.define_key(
        &interp
            .realm
            .well_known_key(crate::interp::WellKnown::ToStringTag),
        Property::with_attributes(tag, false, false),
    );

    let constructor = interp.new_native_ctor("Promise", 1, constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::data(Value::Object(constructor.clone())),
    );
    for (name, length, func) in [
        ("resolve", 1, resolve as crate::object::NativeFn),
        ("reject", 1, reject),
        ("all", 1, all),
        ("allSettled", 1, all_settled),
        ("any", 1, any),
        ("race", 1, race),
        ("try", 1, try_),
        ("withResolvers", 0, with_resolvers),
    ] {
        define_method(&constructor, name, length, func, interp);
    }
    install_species_accessor(&constructor, interp);
    interp.realm.promise_constructor = Some(constructor.clone());
    let global = interp.realm.global.clone();
    global.define(
        "Promise",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}
