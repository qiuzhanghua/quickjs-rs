//! `Iterator` and its helpers (ES2025 §27.1.4 plus the sequencing additions).
//!
//! Every helper is *lazy*: `xs.map(f)` does no work until something calls `next`. That is
//! the whole point of the API — `(function*(){ while (true) yield 1 })().take(3).toArray()`
//! has to terminate — so the state a helper needs between calls lives on the returned
//! object and one shared `next` implementation drives all of them.
//!
//! The state is ordinary non-enumerable properties rather than a dedicated interior slot
//! because a `NativeFn` is a plain function pointer and cannot capture. Hidden properties
//! are also what keeps the collector honest: everything a helper holds is a `Value` in the
//! property table, so a suspended helper keeps its source iterator and callback alive.
//!
//! Two semantics are easy to get wrong and are called out where they matter:
//!
//! * **No eager brand check.** `Iterator.prototype.map.call({}, f)` does *not* throw: the
//!   receiver only has to be an object. The failure comes later, when `next` reads `this`
//!   as an iterator record and finds no callable `next`.
//! * **`return` propagates.** Closing a helper closes the iterator underneath it, exactly
//!   once, which is what makes `using` and `for…of` cleanup visible through a chain.

use crate::builtins::{arg, define_method};
use crate::interp::{Interp, JsResult, Signal};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// Which helper a returned object implements.
///
/// Stored as an `int` property so it survives in the property table; the order is private
/// to this module.
const KIND_MAP: i32 = 1;
const KIND_FILTER: i32 = 2;
const KIND_TAKE: i32 = 3;
const KIND_DROP: i32 = 4;
const KIND_FLAT_MAP: i32 = 5;
const KIND_CHUNKS: i32 = 6;
const KIND_WINDOWS: i32 = 7;
const KIND_WRAP: i32 = 8;
const KIND_CONCAT: i32 = 9;
const KIND_ZIP: i32 = 10;
const KIND_ZIP_KEYED: i32 = 11;

/// The hidden properties of a helper object.
const SOURCE: &str = "_source";
const SOURCE_NEXT: &str = "_sourceNext";
const CALLBACK: &str = "_callback";
const KIND: &str = "_kind";
const REMAINING: &str = "_remaining";
const INNER: &str = "_inner";
const BUFFER: &str = "_buffer";
const LIST: &str = "_list";
const CURSOR: &str = "_cursor";
const CURSOR_INNER: &str = "_cursorInner";
/// The iterator methods `concat` captured, in the same order as [`LIST`].
const LIST_METHODS: &str = "_listMethods";
const MODE: &str = "_mode";
const KEYS: &str = "_keys";
const COUNTER: &str = "_counter";
const PADDING: &str = "_padding";
/// Per-source `open`/`closed`/`exhausted` state, as a JS array of ints.
const ZIP_STATES: &str = "_zipStates";
const DONE: &str = "_done";

/// Set while a helper's `next` is executing, so a re-entrant call is a `TypeError`.
const RUNNING: &str = "_running";
/// Whether the helper has yielded at least once, i.e. its generator state is
/// `suspended-yield` rather than `suspended-start`.
const STARTED: &str = "_started";

/// `windows(size, undersized)`: whether the last, short window is yielded.
///
/// §24.5.4.9's `undersized` defaults to `"only-full"`; `"allow-partial"` yields whatever is
/// left when the source runs out.
const ALLOW_PARTIAL: &str = "_allow_partial";

/// `2^53 - 1`, the upper bound `ToIntegerOrInfinity`'s callers impose on a count
/// (§7.1.5 gives the range, and `Iterator.prototype.take` refuses past it).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Install `Iterator`.
pub fn install(interp: &mut Interp<'_>, object_proto: &js_gc::Gc<JsObject>) {
    let iterator_proto = interp.new_object(Some(object_proto.clone()));
    let iterator = interp.new_native("Iterator", 0, iterator_constructor);
    // `Iterator.prototype.constructor`'s getter is a bare `fn` pointer and cannot capture
    // this, so the realm holds it (`realm.iterator_ctor`).
    interp.realm.iterator_ctor = Some(iterator.clone());
    // `Iterator` is an abstract class: `new` is refused, and calling it says so with a
    // different message, which is how the reference distinguishes the two mistakes.
    iterator.set_constructible(true);
    iterator.set_class_constructor(true);
    iterator.define(
        "prototype",
        Property::with_attributes(Value::Object(iterator_proto.clone()), false, false),
    );
    iterator.define("name", Property::name_or_length(interp.string("Iterator")));
    iterator.define("length", Property::name_or_length(Value::Int(0)));

    define_method(&iterator_proto, "map", 1, map, interp);
    define_method(&iterator_proto, "filter", 1, filter, interp);
    define_method(&iterator_proto, "take", 1, take, interp);
    define_method(&iterator_proto, "drop", 1, drop, interp);
    define_method(&iterator_proto, "flatMap", 1, flat_map, interp);
    define_method(&iterator_proto, "reduce", 1, reduce, interp);
    define_method(&iterator_proto, "toArray", 0, to_array, interp);
    define_method(&iterator_proto, "forEach", 1, for_each, interp);
    define_method(&iterator_proto, "some", 1, some, interp);
    define_method(&iterator_proto, "every", 1, every, interp);
    define_method(&iterator_proto, "find", 1, find, interp);
    define_method(&iterator_proto, "join", 1, join, interp);
    define_method(&iterator_proto, "includes", 1, includes, interp);
    define_method(&iterator_proto, "chunks", 1, chunks, interp);
    define_method(&iterator_proto, "windows", 1, windows, interp);

    // `Iterator.prototype[Symbol.iterator]` answers `this`, so an iterator is iterable
    // and `for (x of it)` consumes it in place rather than copying.
    let iterator_key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Iterator);
    let identity = interp.new_native("[Symbol.iterator]", 0, identity_iterator);
    iterator_proto.define_key(
        &iterator_key,
        Property::with_attributes(Value::Object(identity), true, false),
    );
    // §27.1.4.1: `Iterator.prototype[@@dispose]` closes the iterator, which is what lets
    // `using it = xs.values()` clean up.
    let dispose_key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Disposable);
    let dispose = interp.new_native("[Symbol.dispose]", 0, dispose_self);
    iterator_proto.define_key(
        &dispose_key,
        Property::with_attributes(Value::Object(dispose), true, false),
    );
    // §27.1.3.1: `Iterator.prototype[@@toStringTag]` is an **accessor** pair, not a data
    // property — the getter answers `"Iterator"` for any receiver (including none), and the
    // setter is `SetterThatIgnoresPrototypeProperties`, so assigning to it from an ordinary
    // object shadows the accessor while assigning on the home object throws
    // (`Symbol.toStringTag/prop-desc`, `…/weird-setter`).
    let tag_getter = interp.new_native("get [Symbol.toStringTag]", 0, iterator_tag_getter);
    let tag_setter = interp.new_native("set [Symbol.toStringTag]", 1, iterator_tag_setter);
    let tag_key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::ToStringTag);
    iterator_proto.define_key(
        &tag_key,
        Property {
            getter: Some(Value::Object(tag_getter)),
            setter: Some(Value::Object(tag_setter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );

    // `Iterator.prototype.constructor` is an **accessor**, not a data property
    // (`sec-set-iteratorprototype-constructor`). Both halves are §7.3.40
    // `SetterThatIgnoresPrototypeProperties`, the same mechanism `Error.prototype.stack`
    // needs — so the setter here is one call into it, and the point is the same: assigning
    // to `Iterator.prototype.constructor` throws instead of shadowing the accessor.
    //
    // The getter answers `Iterator` for any object, including `get.call()` with no
    // receiver at all (`weird-setter` asserts exactly that), which is why it does not read
    // `this`.
    let ctor_getter = interp.new_native("get constructor", 0, iterator_constructor_getter);
    let ctor_setter = interp.new_native("set constructor", 1, iterator_constructor_setter);
    iterator_proto.define(
        "constructor",
        Property {
            getter: Some(Value::Object(ctor_getter)),
            setter: Some(Value::Object(ctor_setter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );

    // The helper prototype sits between a helper object and `Iterator.prototype`, so a
    // helper *is* an `Iterator` while still being recognisable as one.
    let helper_proto = interp.new_object(Some(iterator_proto.clone()));
    define_method(&helper_proto, "next", 0, helper_next, interp);
    define_method(&helper_proto, "return", 0, helper_return, interp);
    helper_proto.define_key(
        &interp
            .realm
            .well_known_key(crate::interp::WellKnown::ToStringTag),
        Property::with_attributes(interp.string("Iterator Helper"), false, false),
    );
    interp.realm.iterator_helper_proto = Some(helper_proto);

    // `Iterator.from` wraps an object that is iterable but is not itself an `Iterator`.
    // Its prototype forwards `next`/`return` verbatim and deliberately does not override
    // `@@toStringTag`, so such a wrapper still prints `[object Iterator]`.
    let wrap_proto = interp.new_object(Some(iterator_proto.clone()));
    define_method(&wrap_proto, "next", 0, wrap_next, interp);
    define_method(&wrap_proto, "return", 0, wrap_return, interp);
    interp.realm.iterator_wrap_proto = Some(wrap_proto);

    define_method(&iterator, "from", 1, from, interp);
    define_method(&iterator, "concat", 0, concat, interp);
    define_method(&iterator, "zip", 1, zip, interp);
    define_method(&iterator, "zipKeyed", 1, zip_keyed, interp);

    interp.realm.iterator_proto = Some(iterator_proto);
    let global = interp.realm.global.clone();
    global.define(
        "Iterator",
        Property::with_attributes(Value::Object(iterator), true, false),
    );
}

// ---------------------------------------------------------------------------
// The abstract constructor
// ---------------------------------------------------------------------------

fn iterator_constructor(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // §27.1.3.1: `Iterator` may be *subclassed* but not instantiated. `new Sub()` where
    // `class Sub extends Iterator {}` has to succeed and build a `Sub` — 171 test262 cases
    // subclass it — while `new Iterator()` itself throws.
    //
    // `NewTarget` is what separates the two, and `this` already answers for it: the
    // runtime pre-created this object from `NewTarget.prototype`, so its prototype is
    // exactly `Iterator.prototype` when and only when NewTarget was `Iterator` itself.
    if matches!(this, Value::Undefined) {
        return Err(Signal::Throw(
            interp.make_error("TypeError", "constructor requires 'new'"),
        ));
    }
    let own_proto = this
        .as_object()
        .and_then(|object| object.proto())
        .is_some_and(|proto| {
            interp
                .realm
                .iterator_proto
                .as_ref()
                .is_some_and(|target| proto.ptr_eq(target))
        });
    if own_proto {
        return Err(Signal::Throw(
            interp.make_error("TypeError", "abstract class not constructable"),
        ));
    }
    // A subclass: the instance the runtime made is the answer.
    Ok(this)
}

fn identity_iterator(_interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(this)
}

/// `Iterator.prototype.constructor`'s getter: always `Iterator`, whatever `this` is.
///
/// `weird-setter` calls `get.call()` with no receiver at all and expects `Iterator` back,
/// so this deliberately does not validate `this`.
fn iterator_constructor_getter(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    match interp.realm.iterator_ctor.clone() {
        Some(ctor) => Ok(Value::Object(ctor)),
        None => Ok(Value::Undefined),
    }
}

/// `Iterator.prototype.constructor`'s setter: §7.3.40 with `home = Iterator.prototype`.
fn iterator_constructor_setter(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let Some(home) = interp.realm.iterator_proto.clone() else {
        return Err(interp.type_error("Iterator.prototype is not installed"));
    };
    interp.setter_that_ignores_prototype_properties(this, &home, "constructor", args)
}

fn dispose_self(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let record = iterator_record(interp, &this)?;
    close(interp, &record)?;
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------------------
// Iterator records
// ---------------------------------------------------------------------------

/// `GetIteratorDirect(obj)`: a snapshot of `obj.next`.
///
/// Taking `next` once, here, is observable: an iterable whose `next` is a getter sees one
/// read, not one per step, and replacing `next` after the helper is created has no effect.
fn iterator_record(interp: &mut Interp<'_>, value: &Value) -> JsResult<crate::interp::Iterator> {
    let Some(object) = value.as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    // `Get(obj, "next")` and nothing more: §7.3.11 `GetIteratorDirect` does **not** check
    // that `next` is callable. That check happens when the method is called, which is why
    // `Iterator.from({return(){}})` — an object with no `next` at all — succeeds, while
    // `Iterator.prototype.find.call({next: 0}, f)` still throws, just one step later. See
    // [`step`] for where it happens.
    let next = interp
        .get_property(&object, "next")?
        .unwrap_or(Value::Undefined);
    Ok(crate::interp::Iterator {
        object: Value::Object(object),
        next,
    })
}

/// `IteratorStep`: one value, or `None` when the iterator is exhausted.
///
/// The callability check lives here rather than in [`iterator_record`], because that is
/// where the spec puts it: `[[NextMethod]]` is whatever `next` was at record-creation time,
/// and calling a non-callable is a `TypeError`. `iterator_step` treats a non-callable as
/// "already exhausted", which is the right reading for a `for…of` over a finished iterator
/// but not for a helper that was handed garbage.
fn step(interp: &mut Interp<'_>, record: &crate::interp::Iterator) -> JsResult<Option<Value>> {
    if !matches!(&record.next, Value::Object(function) if function.is_callable()) {
        return Err(interp.type_error("not a function"));
    }
    let (value, done) = interp.iterator_step(record)?;
    Ok(if done { None } else { Some(value) })
}

/// [`step`], on a helper whose source this is: a throw out of the source's own `next`
/// **completes the helper** without forwarding `return` to the source.
///
/// The distinction is `§`27.1.4.4's: an iterator helper's body is a generator, so an
/// abrupt completion from `next` runs the generator's own completion — which for these
/// helpers includes `IteratorClose` only for the *steps inside the body*, not for the step
/// that failed. `take/completed-after-abrupt-completion` asserts `retCalls === 0` after a
/// throwing source `next`, while `map/mapper-throws` asserts `returnCalls === 1` for a
/// throwing *callback*. Both are correct; the difference is where the throw came from.
fn step_source(
    interp: &mut Interp<'_>,
    helper: &JsObject,
    record: &crate::interp::Iterator,
) -> JsResult<Option<Value>> {
    match step(interp, record) {
        Err(signal) => {
            // Mark done so a later `next()` answers `{done: true}` and a later `return()`
            // is not forwarded (`helper_return` reads this flag).
            write_hidden(helper, DONE, Value::Bool(true));
            Err(signal)
        }
        ok => ok,
    }
}

/// `IteratorClose`: tell the iterator it will not be read again.
///
/// Used when a consumer stops early. Errors from the iterator's own `return` are swallowed
/// on the "we were already leaving" path, which is what §7.4.11 asks for.
fn close(interp: &mut Interp<'_>, record: &crate::interp::Iterator) -> JsResult<()> {
    let Some(source) = record.object.as_object().cloned() else {
        return Ok(());
    };
    let method = interp.get_property(&source, "return")?;
    match method {
        // §7.4.11 `IteratorClose` steps 4–6: a missing `return` is a no-op, but a
        // **non-callable** one is a `TypeError`, and a non-object result is one too. Both
        // are checked and neither was before, so `concat`'s three close tests saw a clean
        // exit instead of the error the spec asks for
        // (`return-method-not-callable`, `return-method-returns-non-object`).
        None | Some(Value::Undefined) | Some(Value::Null) => Ok(()),
        Some(Value::Object(function)) if function.is_callable() => {
            let result =
                interp.call_value(Value::Object(function), record.object.clone(), Vec::new())?;
            if !matches!(result, Value::Object(_)) {
                return Err(interp.type_error("iterator return did not answer an object"));
            }
            Ok(())
        }
        Some(_) => Err(interp.type_error("iterator return is not a function")),
    }
}

// ---------------------------------------------------------------------------
// Building a helper
// ---------------------------------------------------------------------------

/// `IfAbruptCloseIterator(this, …)` for a helper whose argument was rejected.
///
/// The receiver is closed *without* reading `next`: validation happens before
/// `GetIteratorDirect`, so a `next` getter that throws must never run — but `return` must,
/// which is what `argument-validation-failure-closes-underlying` checks.
fn close_receiver(interp: &mut Interp<'_>, this: &Value) -> JsResult<()> {
    let Some(object) = this.as_object().cloned() else {
        return Ok(());
    };
    match interp.get_property(&object, "return")? {
        Some(Value::Object(function)) if function.is_callable() => {
            interp.call_value(Value::Object(function), this.clone(), Vec::new())?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `ToIntegerOrInfinity` for a helper's count argument.
///
/// `ToNumber` comes first and is *observable*, so it cannot be folded into this: a limit
/// object's `valueOf` runs before `next` is read, and a test records exactly that order.
fn count_argument(
    interp: &mut Interp<'_>,
    this: &Value,
    value: &Value,
    message: &str,
) -> JsResult<f64> {
    // §7.2.9: a non-object receiver is a `TypeError` *before* the argument is examined —
    // `windows.call(null, 0)` must not report the bad count.
    if !matches!(this, Value::Object(_)) {
        return Err(interp.type_error("not an object"));
    }
    let number = match interp.to_js_number(value) {
        Ok(number) => number,
        Err(signal) => {
            // A close that *itself* throws must not mask the original error: `IteratorClose`
            // returns the incoming throw completion whatever the `return` call did
            // (`chunks/argument-validation-failure-close-throws`).
            let _ = close_receiver(interp, this);
            return Err(signal);
        }
    };
    // The count is `ToNumber` → truncate, and then **`≥ 0` and `≤ 2^53 - 1`**. Note what
    // is *not* `ToIntegerOrInfinity`: `NaN` must stay a `RangeError` rather than becoming
    // `0`, and `undefined` (which `ToNumber`s to `NaN`) is refused for the same reason.
    // `take/limit-rangeerror` lists all of it, including `Infinity` being *accepted*.
    let integer = number.trunc();
    // `Infinity` is accepted (it means "no limit"); only a *finite* value past the bound is
    // refused, which is what `take/limit-rangeerror` distinguishes by listing both
    // `Infinity` (ok) and `MAX_SAFE_INTEGER + 1` (`RangeError`).
    let out_of_range =
        integer.is_nan() || integer < 0.0 || (integer.is_finite() && integer > MAX_SAFE_INTEGER);
    if out_of_range {
        // A close that *itself* throws must not mask the original error: `IteratorClose`
        // returns the incoming throw completion whatever the `return` call did
        // (`chunks/argument-validation-failure-close-throws`).
        let _ = close_receiver(interp, this);
        return Err(interp.range_error(message));
    }
    Ok(integer)
}

/// The `chunkSize`/`windowSize` argument: it must already be an integral Number.
///
/// Unlike `take`/`drop`, these two do **not** run `ToNumber`. `chunks("2")` is a
/// `TypeError`, not `chunks(2)` — a string that looks like a count is a mistake worth
/// reporting rather than guessing at. `NaN`, `0.5`, `Infinity` and objects are all
/// refused for the same reason.
fn integral_count(
    interp: &mut Interp<'_>,
    this: &Value,
    value: &Value,
    name: &str,
) -> JsResult<f64> {
    if !matches!(this, Value::Object(_)) {
        return Err(interp.type_error("not an object"));
    }
    let rejected = interp.type_error(format!("{name} is not an integral number"));
    let number = match value {
        Value::Int(number) => *number as f64,
        Value::Float(number) if number.is_finite() && number.trunc() == *number => *number,
        _ => {
            // A close that *itself* throws must not mask the original error: `IteratorClose`
            // returns the incoming throw completion whatever the `return` call did
            // (`chunks/argument-validation-failure-close-throws`).
            let _ = close_receiver(interp, this);
            return Err(rejected);
        }
    };
    // §24.5.4.6 step 8 / §24.5.4.9 step 8: `chunkSize < 1 or chunkSize > 2**32 - 1` is a
    // `RangeError`. The upper bound is `ToUint32`'s, not `MAX_SAFE_INTEGER`'s, which is why
    // `chunks/chunkSize-out-of-range` accepts `2**32 - 1` and refuses `2**32`.
    if !(1.0..=MAX_CHUNK_SIZE).contains(&number) {
        // A close that *itself* throws must not mask the original error: `IteratorClose`
        // returns the incoming throw completion whatever the `return` call did
        // (`chunks/argument-validation-failure-close-throws`).
        let _ = close_receiver(interp, this);
        return Err(interp.range_error(format!("{name} out of range")));
    }
    Ok(number)
}

/// The largest `chunkSize`/`windowSize` the helpers accept: `2**32 - 1`.
const MAX_CHUNK_SIZE: f64 = 4_294_967_295.0;

/// Allocate a helper object over `source` with the given `kind`.
fn helper(
    interp: &mut Interp<'_>,
    source: crate::interp::Iterator,
    kind: i32,
    callback: Option<Value>,
) -> JsResult<Value> {
    let proto = interp
        .realm
        .iterator_helper_proto
        .clone()
        .ok_or_else(|| interp.type_error("iterator helpers are not installed"))?;
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    let hidden = |value: Value| Property::with_attributes(value, true, false);
    object.define(SOURCE, hidden(source.object));
    object.define(SOURCE_NEXT, hidden(source.next));
    object.define(KIND, hidden(Value::Int(kind)));
    object.define(DONE, hidden(Value::Bool(false)));
    object.define(COUNTER, hidden(Value::Int(0)));
    if let Some(callback) = callback {
        object.define(CALLBACK, hidden(callback));
    }
    Ok(Value::Object(object))
}

fn read_hidden(_interp: &mut Interp<'_>, object: &JsObject, name: &str) -> JsResult<Value> {
    // A hidden property is always an own data property written by `write_hidden`, so the
    // own-property read is both correct and immune to a script putting a getter named
    // `_source` on `Object.prototype`.
    Ok(object
        .own_property(name)
        .and_then(|property| property.value)
        .unwrap_or(Value::Undefined))
}

fn write_hidden(object: &JsObject, name: &str, value: Value) {
    object.define(name, Property::with_attributes(value, true, false));
}

/// `RequireInternalSlot` for the iterator-helper methods.
///
/// These methods are shared by every helper kind, but a generator is an iterator too and
/// inherits nothing that would stop `helperProto.next.call(gen())` from writing helper
/// fields onto it. Check the `_kind` brand before touching any state, so a foreign iterator
/// is a `TypeError` rather than a silently corrupted helper
/// (`iterator-helper-methods-throw-on-generators`).
fn require_helper(interp: &mut Interp<'_>, this: &Value) -> JsResult<js_gc::Gc<JsObject>> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("not an iterator helper"));
    };
    let valid = matches!(
        read_hidden(interp, &object, KIND)?,
        Value::Int(kind)
            if matches!(
                kind,
                KIND_MAP
                    | KIND_FILTER
                    | KIND_TAKE
                    | KIND_DROP
                    | KIND_FLAT_MAP
                    | KIND_CHUNKS
                    | KIND_WINDOWS
                    | KIND_CONCAT
                    | KIND_ZIP
                    | KIND_ZIP_KEYED
            )
    );
    if valid {
        Ok(object)
    } else {
        Err(interp.type_error("not an iterator helper"))
    }
}

/// The receiver as an iterator record, or the `TypeError` a non-object gets.
fn source_of(interp: &mut Interp<'_>, this: &Value) -> JsResult<crate::interp::Iterator> {
    iterator_record(interp, this)
}

/// The callback argument, which must be callable.
/// The callback argument, which must be callable.
///
/// The receiver is closed on refusal: §7.4.11 applies to a failed *validation* as much as
/// to a throwing callback, and `argument-validation-failure-closes-underlying` checks it.
fn require_callback(interp: &mut Interp<'_>, this: &Value, value: &Value) -> JsResult<Value> {
    match value {
        Value::Object(object) if object.is_callable() => Ok(value.clone()),
        _ => {
            let _ = close_receiver(interp, this);
            Err(interp.type_error("not a function"))
        }
    }
}

// ---------------------------------------------------------------------------
// The shared `next`
// ---------------------------------------------------------------------------

fn helper_next(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = require_helper(interp, &this)?;
    // §27.1.4.4 step 1: a helper is a generator, and stepping a generator that is already
    // running is a `TypeError`. The case that notices is a source `next` which calls back
    // into the helper: `TestIterator.next` does `iter.next()` on the helper it is feeding
    // (`throws-typeerror-when-generator-is-running`, every helper).
    //
    // Tracked with a plain flag on the helper object rather than by reusing the generator
    // machinery, because these helpers are native functions with hidden slots, not real
    // generator frames.
    {
        // A helper that is already **completed** may be re-entered: `return` on a
        // suspended-start helper completes it *before* closing its sources, so a source's
        // `return` that calls back into the helper gets `{done: true}`
        // (`zip/suspended-start-iterator-close-calls-next`).
        if read_hidden(interp, &object, RUNNING)?.to_boolean()
            && !read_hidden(interp, &object, DONE)?.to_boolean()
        {
            return Err(interp.type_error("iterator helper is already running"));
        }
        write_hidden(&object, RUNNING, Value::Bool(true));
        let outcome = helper_step(interp, &this, args);
        write_hidden(&object, RUNNING, Value::Bool(false));
        // Track `[[GeneratorState]]`: a value handed out means `suspended-yield`, and that
        // is what tells `return` whether it is resuming abruptly (state `executing` while the
        // sources are closed) or completing a helper that never started.
        if let Ok(value) = &outcome
            && let Some(result) = value.as_object().cloned()
            && !interp
                .get_property(&result, "done")?
                .is_some_and(|done| done.to_boolean())
        {
            write_hidden(&object, STARTED, Value::Bool(true));
        }
        // A throw from a *callback* closes the source (§7.4.11): `map/mapper-throws`
        // counts exactly one `return` call. A throw from the source's own `next` does not
        // — `step_source` has already marked the helper done in that case, which is what
        // `completed-after-abrupt-completion` relies on (`retCalls === 0`).
        if outcome.is_err() && !read_hidden(interp, &object, DONE)?.to_boolean() {
            // `close_helper` sets `DONE` itself; setting it here first made the helper look
            // already-closed and the source was never told (`mapper-throws` counts zero
            // `return` calls instead of one).
            let _ = close_helper(interp, &object);
        }
        outcome
    }
}

fn helper_step(interp: &mut Interp<'_>, this: &Value, _args: &[Value]) -> JsResult<Value> {
    let this = this.clone();
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    if read_hidden(interp, &object, DONE)?.to_boolean() {
        return Ok(done_result(interp));
    }
    let kind = read_hidden(interp, &object, KIND)?.to_number() as i32;
    match kind {
        KIND_MAP => {
            let source = stored_source(&object, interp)?;
            let Some(value) = step_source(interp, &object, &source)? else {
                write_hidden(&object, DONE, Value::Bool(true));
                return Ok(done_result(interp));
            };
            let callback = read_hidden(interp, &object, CALLBACK)?;
            let counter = read_hidden(interp, &object, COUNTER)?.to_number();
            write_hidden(&object, COUNTER, Value::Float(counter + 1.0));
            // The mapper gets `(value, counter)`: the second argument is a running index,
            // and a test checks it counts 0,1,2,… across a generator.
            let mapped = interp.call_value(
                callback,
                Value::Undefined,
                vec![value, Value::Int(counter as i32)],
            )?;
            Ok(value_result(interp, mapped))
        }
        KIND_FILTER => {
            let source = stored_source(&object, interp)?;
            let callback = read_hidden(interp, &object, CALLBACK)?;
            // Keep pulling until the predicate says yes; an exhausted source is the only
            // other way out, so an always-false predicate terminates instead of spinning.
            loop {
                let Some(value) = step_source(interp, &object, &source)? else {
                    write_hidden(&object, DONE, Value::Bool(true));
                    return Ok(done_result(interp));
                };
                let counter = read_hidden(interp, &object, COUNTER)?.to_number();
                write_hidden(&object, COUNTER, Value::Float(counter + 1.0));
                let keep = interp.call_value(
                    callback.clone(),
                    Value::Undefined,
                    vec![value.clone(), Value::Int(counter as i32)],
                )?;
                if keep.to_boolean() {
                    return Ok(value_result(interp, value));
                }
            }
        }
        KIND_TAKE => {
            let remaining = read_hidden(interp, &object, REMAINING)?.to_number();
            if remaining <= 0.0 {
                // `take(0)` never touches the source, and the spec still wants it closed.
                write_hidden(&object, DONE, Value::Bool(true));
                let source = stored_source(&object, interp)?;
                close(interp, &source)?;
                return Ok(done_result(interp));
            }
            let source = stored_source(&object, interp)?;
            let Some(value) = step_source(interp, &object, &source)? else {
                write_hidden(&object, DONE, Value::Bool(true));
                return Ok(done_result(interp));
            };
            // The close happens on the call **after** the last value, not during it.
            // `take` is a generator whose loop re-checks `remaining <= 0` on the next
            // resume, so `take(1)` yields one value and only the *second* `next` calls
            // `return` — and if that `return` throws, it is the second call that reports
            // it (`take/exhaustion-calls-return` asserts the throw and then two quiet
            // `done` results). Closing eagerly made the first `next` throw instead.
            write_hidden(&object, REMAINING, Value::Float(remaining - 1.0));
            Ok(value_result(interp, value))
        }
        KIND_DROP => {
            let source = stored_source(&object, interp)?;
            let mut left = read_hidden(interp, &object, REMAINING)?.to_number();
            while left > 0.0 {
                // §27.1.5.2 step 11.b: the dropped results go through `IteratorStep`, not
                // `IteratorStepValue` — `value` is never read off them. A throwing `next`
                // still propagates untouched, which `step_source` does by marking the
                // helper done when the *iterator itself* fails.
                if !matches!(&source.next, Value::Object(function) if function.is_callable()) {
                    write_hidden(&object, DONE, Value::Bool(true));
                    return Err(interp.type_error("not a function"));
                }
                match interp.iterator_step_without_value(&source) {
                    Ok(true) => {
                        write_hidden(&object, DONE, Value::Bool(true));
                        return Ok(done_result(interp));
                    }
                    Ok(false) => {}
                    Err(signal) => {
                        write_hidden(&object, DONE, Value::Bool(true));
                        return Err(signal);
                    }
                }
                left -= 1.0;
            }
            write_hidden(&object, REMAINING, Value::Float(0.0));
            match step_source(interp, &object, &source)? {
                Some(value) => Ok(value_result(interp, value)),
                None => {
                    write_hidden(&object, DONE, Value::Bool(true));
                    Ok(done_result(interp))
                }
            }
        }
        KIND_FLAT_MAP => {
            let callback = read_hidden(interp, &object, CALLBACK)?;
            loop {
                // Drain the inner iterator first: `flatMap` flattens one level, so the
                // outer step only happens once the current inner one is exhausted.
                let inner = read_hidden(interp, &object, INNER)?;
                if let Value::Object(_) = &inner {
                    let inner_record = iterator_record(interp, &inner)?;
                    // §27.1.4.3 step 2.f.ii: `IfAbruptCloseIterator(innerValue, iterated)` —
                    // the **outer** iterator is closed, the inner one is not. Marking the
                    // helper done afterwards is what stops `helper_next`'s own error path
                    // from closing the inner one on the way out
                    // (`flatMap/inner-iterator-not-closed-when-inner-step-throws`).
                    let stepped = match step(interp, &inner_record) {
                        Ok(stepped) => stepped,
                        Err(signal) => {
                            write_hidden(&object, DONE, Value::Bool(true));
                            let source = stored_source(&object, interp)?;
                            let _ = close(interp, &source);
                            return Err(signal);
                        }
                    };
                    if let Some(value) = stepped {
                        return Ok(value_result(interp, value));
                    }
                    write_hidden(&object, INNER, Value::Undefined);
                }
                let source = stored_source(&object, interp)?;
                let Some(value) = step_source(interp, &object, &source)? else {
                    write_hidden(&object, DONE, Value::Bool(true));
                    return Ok(done_result(interp));
                };
                let counter = read_hidden(interp, &object, COUNTER)?.to_number();
                write_hidden(&object, COUNTER, Value::Float(counter + 1.0));
                let produced = interp.call_value(
                    callback.clone(),
                    Value::Undefined,
                    vec![value, Value::Int(counter as i32)],
                )?;
                // `flatMap` iterates what the callback returned, and that may be any
                // iterable — an array is the common case — so it goes through the same
                // wrapping `Iterator.from` does.
                // §27.1.4.3 `GetIteratorFlattenable(…, reject-primitives)`: a **string
                // primitive** is refused, because otherwise every character would be a
                // separate element — a `String` *wrapper* is a normal iterable and does
                // flatten (`flatMap/strings-are-not-flattened` checks both halves).
                if matches!(produced, Value::String(_)) {
                    let signal = interp.type_error("flatMap callback returned a string");
                    write_hidden(&object, DONE, Value::Bool(true));
                    close_helper(interp, &object)?;
                    return Err(signal);
                }
                let wrapped = into_iterator(interp, produced)?;
                write_hidden(&object, INNER, wrapped);
            }
        }
        KIND_CHUNKS => {
            let size = read_hidden(interp, &object, REMAINING)?.to_number();
            let source = stored_source(&object, interp)?;
            let mut items = Vec::new();
            while (items.len() as f64) < size {
                match step_source(interp, &object, &source)? {
                    Some(value) => interp.try_push(&mut items, value)?,
                    None => break,
                }
            }
            if items.is_empty() {
                write_hidden(&object, DONE, Value::Bool(true));
                return Ok(done_result(interp));
            }
            let array = interp.box_alloc(interp.try_new_array(items))?;
            Ok(value_result(interp, Value::Object(array)))
        }
        KIND_WINDOWS => {
            let size = read_hidden(interp, &object, REMAINING)?.to_number() as usize;
            let source = stored_source(&object, interp)?;
            let buffer = read_hidden(interp, &object, BUFFER)?;
            let mut items: Vec<Value> = match &buffer {
                Value::Object(array) => interp.try_array_elements(array)?.unwrap_or_default(),
                _ => Vec::new(),
            };
            let allow_partial = read_hidden(interp, &object, ALLOW_PARTIAL)?.to_boolean();
            // Both arms end up here when the source runs out: `"only-full"` stops, and
            // `"allow-partial"` yields whatever is left — one short window, once — which
            // is what `windows/windows-allow-partial` and `windows/undersized-default`
            // differ on. An empty buffer is `done` either way
            // (`windows/iterator-already-exhausted`).
            let mut exhausted = false;
            if items.is_empty() {
                // Prime the window, then yield the first one.
                while items.len() < size {
                    match step_source(interp, &object, &source)? {
                        Some(value) => interp.try_push(&mut items, value)?,
                        None => {
                            exhausted = true;
                            break;
                        }
                    }
                }
            } else {
                // Slide: drop the oldest, take the next.
                items.remove(0);
                match step_source(interp, &object, &source)? {
                    Some(value) => interp.try_push(&mut items, value)?,
                    None => exhausted = true,
                }
            }
            if exhausted {
                write_hidden(&object, DONE, Value::Bool(true));
                if !allow_partial || items.is_empty() {
                    return Ok(done_result(interp));
                }
            }
            let buffer = interp.try_clone_slice(&items)?;
            let stored = interp.box_alloc(interp.try_new_array(buffer))?;
            write_hidden(&object, BUFFER, Value::Object(stored));
            let window = interp.box_alloc(interp.try_new_array(items))?;
            Ok(value_result(interp, Value::Object(window)))
        }
        KIND_CONCAT => zip_next_concat(interp, &object),
        KIND_ZIP => zip_next(interp, &object, false),
        KIND_ZIP_KEYED => zip_next(interp, &object, true),
        _ => Err(interp.type_error("not a valid iterator helper")),
    }
}

/// `Iterator.concat(...).next()`: drain the current source, then move to the next one.
fn zip_next_concat(interp: &mut Interp<'_>, object: &JsObject) -> JsResult<Value> {
    loop {
        let inner = read_hidden(interp, object, CURSOR_INNER)?;
        if let Value::Object(_) = &inner {
            let record = iterator_record(interp, &inner)?;
            // `Iterator.concat`'s only `IteratorClose` is the one a *yield* completing
            // abruptly runs, so a step that throws propagates **without** closing the
            // iterator it came from. Marking the helper done is what keeps the error path in
            // `helper_next` from closing it on the way out
            // (`underlying-iterator-not-closed-when-step-throws`).
            let stepped = match step(interp, &record) {
                Ok(stepped) => stepped,
                Err(signal) => {
                    write_hidden(object, DONE, Value::Bool(true));
                    return Err(signal);
                }
            };
            if let Some(value) = stepped {
                return Ok(value_result(interp, value));
            }
            write_hidden(object, CURSOR_INNER, Value::Undefined);
        }
        let cursor = read_hidden(interp, object, CURSOR)?.to_number() as usize;
        let list = read_hidden(interp, object, LIST)?;
        let Some(array) = list.as_object().cloned() else {
            write_hidden(object, DONE, Value::Bool(true));
            return Ok(done_result(interp));
        };
        let items = interp.try_array_elements(&array)?;
        let items = items.unwrap_or_default();
        if cursor >= items.len() {
            write_hidden(object, DONE, Value::Bool(true));
            return Ok(done_result(interp));
        }
        // Each source's `@@iterator` was read at construction; here the stored method is
        // *called*, which is the one call `get-iterator-method-only-once` counts.
        let methods = read_hidden(interp, object, LIST_METHODS)?;
        let Some(methods) = methods.as_object() else {
            write_hidden(object, DONE, Value::Bool(true));
            return Ok(done_result(interp));
        };
        let Some(method) = methods.array_get(cursor) else {
            write_hidden(object, DONE, Value::Bool(true));
            return Ok(done_result(interp));
        };
        let produced = interp.call_value(method, items[cursor].clone(), Vec::new())?;
        if !matches!(produced, Value::Object(_)) {
            return Err(interp.type_error("iterator is not an object"));
        }
        let record = iterator_record(interp, &produced)?;
        write_hidden(object, CURSOR, Value::Int(cursor as i32 + 1));
        write_hidden(object, CURSOR_INNER, record.object.clone());
        // Only the object is kept: the next loop turn re-derives the record from it, so
        // one canonical `next` is used for every source.
    }
}

/// `Iterator.zip(...).next()` / `Iterator.zipKeyed(...).next()`.
/// `Iterator.zip(...).next()` / `Iterator.zipKeyed(...).next()`.
///
/// Follows `IteratorZip`'s closure step by step, because every branch of it is a test: which
/// source is closed when one finishes early, whether the source that threw is closed (it is
/// not — it is the one whose completion is already abrupt), and whether a mismatched length
/// in `strict` mode closes the sources *before* or *after* the remaining ones are stepped.
///
/// Per-source state is the reference's three values: open, closed, and **exhausted** — the
/// last one meaning "this source finished, but `longest` mode keeps yielding its padding
/// value in that position".
fn zip_next(interp: &mut Interp<'_>, object: &JsObject, keyed: bool) -> JsResult<Value> {
    const OPEN: i32 = 0;
    const CLOSED: i32 = 1;
    const EXHAUSTED: i32 = 2;
    let mode = read_hidden(interp, object, MODE)?.to_number() as i32;
    let records = unpack_records(interp, object)?;
    if records.is_empty() {
        // Zero sources: nothing to zip. Answering `done` immediately also keeps the
        // "all exhausted" test below from being vacuously true forever.
        write_hidden(object, DONE, Value::Bool(true));
        return Ok(done_result(interp));
    }
    let mut states = zip_states(interp, object, records.len())?;
    let pads = {
        let stored = read_hidden(interp, object, PADDING)?;
        match stored.as_object() {
            Some(array) => interp.try_array_elements(array)?.unwrap_or_default(),
            None => Vec::new(),
        }
    };
    let count = records.len();
    let mut values: Vec<Value> = interp.try_vec_with_capacity(count)?;
    for index in 0..count {
        if states[index] == EXHAUSTED {
            let pad = pads.get(index).cloned().unwrap_or(Value::Undefined);
            interp.try_push(&mut values, pad)?;
            continue;
        }
        let stepped = match step(interp, &records[index]) {
            Ok(stepped) => stepped,
            Err(signal) => {
                // The source that threw is *not* closed — it is the one whose completion is
                // already abrupt — but everything still open behind it is, in reverse, and
                // errors raised while closing are swallowed because the original wins.
                states[index] = CLOSED;
                write_hidden(object, DONE, Value::Bool(true));
                zip_close_open(interp, object, &records, &mut states, true);
                return Err(signal);
            }
        };
        match stepped {
            Some(value) => {
                interp.try_push(&mut values, value)?;
                continue;
            }
            None => {
                states[index] = CLOSED;
                match mode {
                    0 => {
                        // `shortest`: the first source to finish ends the zip, and every
                        // other open source is closed. Here the close runs with a *normal*
                        // completion, so a throwing `return` is reported.
                        write_hidden(object, DONE, Value::Bool(true));
                        if let Some(signal) =
                            zip_close_open(interp, object, &records, &mut states, false)
                        {
                            return Err(signal);
                        }
                        return Ok(done_result(interp));
                    }
                    2 => {
                        // `strict`: a source finishing at position 0 means every *other*
                        // source must have finished too, and that is checked by stepping
                        // them. Finishing anywhere else is a length mismatch.
                        if index != 0 {
                            let signal = interp.type_error("iterators have different lengths");
                            write_hidden(object, DONE, Value::Bool(true));
                            zip_close_open(interp, object, &records, &mut states, true);
                            return Err(signal);
                        }
                        for later in 1..count {
                            match step(interp, &records[later]) {
                                Ok(None) => states[later] = CLOSED,
                                Ok(Some(_)) => {
                                    let signal =
                                        interp.type_error("iterators have different lengths");
                                    write_hidden(object, DONE, Value::Bool(true));
                                    zip_close_open(interp, object, &records, &mut states, true);
                                    return Err(signal);
                                }
                                Err(signal) => {
                                    states[later] = CLOSED;
                                    write_hidden(object, DONE, Value::Bool(true));
                                    zip_close_open(interp, object, &records, &mut states, true);
                                    return Err(signal);
                                }
                            }
                        }
                        write_hidden(object, DONE, Value::Bool(true));
                        return Ok(done_result(interp));
                    }
                    _ => {
                        // `longest`: keep going while at least one source is still open;
                        // this position now reads its padding value from here on.
                        if !states.contains(&OPEN) {
                            write_hidden(object, DONE, Value::Bool(true));
                            return Ok(done_result(interp));
                        }
                        states[index] = EXHAUSTED;
                        let pad = pads.get(index).cloned().unwrap_or(Value::Undefined);
                        interp.try_push(&mut values, pad)?;
                        continue;
                    }
                }
            }
        }
    }
    write_zip_states(interp, object, &states)?;
    let result = if keyed {
        let keys = read_hidden(interp, object, KEYS)?;
        let names = match keys.as_object() {
            Some(array) => interp.try_array_elements(array)?.unwrap_or_default(),
            None => Vec::new(),
        };
        // A **null** prototype, not `Object.prototype`: the result is a plain record whose
        // keys come from script data, so inheriting anything would let a key like
        // `toString` collide with a method.
        let entry = interp.box_alloc(interp.try_new_object(None))?;
        for (index, value) in values.into_iter().enumerate() {
            let Some(name) = names.get(index).cloned() else {
                continue;
            };
            let key = match &name {
                Value::Symbol(symbol) => crate::object::PropertyKey::Symbol(symbol.clone()),
                Value::String(text) => crate::object::PropertyKey::String(text.wtf8().clone()),
                other => crate::object::PropertyKey::from(other.to_js_string()),
            };
            interp.prop_alloc(entry.try_define_key(
                interp.heap,
                &key,
                Property::with_attributes(value, true, true),
            ))?;
        }
        Value::Object(entry)
    } else {
        let array = interp.box_alloc(interp.try_new_array(values))?;
        Value::Object(array)
    };
    Ok(value_result(interp, result))
}

/// The source record a helper was built over.
fn stored_source(object: &JsObject, interp: &mut Interp<'_>) -> JsResult<crate::interp::Iterator> {
    Ok(crate::interp::Iterator {
        object: read_hidden(interp, object, SOURCE)?,
        next: read_hidden(interp, object, SOURCE_NEXT)?,
    })
}

fn helper_return(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = require_helper(interp, &this)?;
    // §27.1.4.4 step 1 applies to `return` as much as to `next`: a helper is a generator,
    // and re-entering one that is running is a `TypeError`. The case that notices is a
    // source `return` that calls back into the helper it belongs to
    // (`concat/throws-typeerror-when-generator-is-running-return`).
    let guard = Some(object);
    if let Some(object) = &guard {
        // A helper that is already **completed** may be re-entered: a `return` on a
        // suspended-start helper sets the state to completed *before* closing the sources, so
        // a source's `return` that calls back into the helper gets `{done: true}`
        // (`zip/suspended-start-iterator-close-calls-next`).
        if read_hidden(interp, object, RUNNING)?.to_boolean()
            && !read_hidden(interp, object, DONE)?.to_boolean()
        {
            return Err(interp.type_error("iterator helper is already running"));
        }
        write_hidden(object, RUNNING, Value::Bool(true));
    }
    let outcome = helper_return_body(interp, this, args);
    if let Some(object) = &guard {
        write_hidden(object, RUNNING, Value::Bool(false));
    }
    outcome
}

/// [`helper_return`] without the re-entrancy guard.
fn helper_return_body(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // Closing a helper closes what is underneath it, once. Without the propagation a
    // `for…of` over `xs.map(f)` that breaks early would leave `xs` open.
    //
    // A helper that is *already* completed does **not** forward: an iterator helper's body
    // is a generator, so an abrupt completion from it completes the generator, and a later
    // `return()` on a completed generator answers `{done: true}` without running the body's
    // `finally`-equivalent — here, the `IteratorClose` of the source.
    //
    // `completed-after-abrupt-completion` counts exactly that: after a `next()` whose
    // source throws, `return()` must not call the source's `return` (`retCalls` stays 0,
    // while the source is still closed by the abrupt path itself). `close_helper` already
    // short-circuits on `DONE`; the read here is what makes the *intent* explicit and keeps
    // the two paths from sharing one flag by accident.
    if let Some(object) = this.as_object().cloned() {
        if read_hidden(interp, &object, DONE)?.to_boolean() {
            return Ok(done_result(interp));
        }
        // §27.1.4.4 step 4 splits on `[[GeneratorState]]`:
        //
        // * `suspended-start` sets the state to `completed` **before** `IteratorCloseAll`, so
        //   a source's `return` that calls back into the helper gets `{done: true}`
        //   (`zip/suspended-start-iterator-close-calls-next`);
        // * `suspended-yield` is a `GeneratorResumeAbrupt`, so the state is `executing` while
        //   the sources close and the same callback is a `TypeError`
        //   (`zip/suspended-yield-iterator-close-calls-return`).
        if read_hidden(interp, &object, STARTED)?.to_boolean() {
            // The helper is completed either way — a source whose `return` throws must not
            // leave it steppable (`concat/return-method-throws` checks the next two calls).
            let outcome = close_underlying(interp, &object);
            write_hidden(&object, DONE, Value::Bool(true));
            outcome?;
        } else {
            write_hidden(&object, DONE, Value::Bool(true));
            close_underlying(interp, &object)?;
        }
    }
    Ok(done_result(interp))
}

/// Close whatever the helper is currently reading, and mark it done.
///
/// Which source is "underneath" depends on the kind: `flatMap` has a per-element inner
/// iterator, `concat` a per-source one, and the rest a single fixed source. All three are
/// checked, because each is the live one for some helper. The `DONE` flag makes the second
/// close a no-op — a `return` followed by an abrupt completion must not close twice.
fn close_helper(interp: &mut Interp<'_>, object: &JsObject) -> JsResult<()> {
    if read_hidden(interp, object, DONE)?.to_boolean() {
        return Ok(());
    }
    write_hidden(object, DONE, Value::Bool(true));
    close_underlying(interp, object)
}

/// [`close_helper`] without the `DONE` bookkeeping, for the caller that has already set it.
fn close_underlying(interp: &mut Interp<'_>, object: &JsObject) -> JsResult<()> {
    for slot in [INNER, CURSOR_INNER] {
        let inner = read_hidden(interp, object, slot)?;
        if let Value::Object(_) = &inner {
            let record = iterator_record(interp, &inner)?;
            close(interp, &record)?;
        }
    }
    let source = read_hidden(interp, object, SOURCE)?;
    if let Value::Object(_) = &source {
        let record = stored_source(object, interp)?;
        close(interp, &record)?;
    }
    // `Iterator.zip`/`zipKeyed` keep their sources as a flat list rather than a single
    // `_source`, so neither of the slots above is one of them. `return()` on a zip closes
    // **every** underlying iterator, in reverse order — that is the `IteratorClose` its
    // generator body runs when it is returned from
    // (`zip/suspended-start-iterator-close-calls-next` and the nine beside it).
    let kind = read_hidden(interp, object, KIND)?.to_number() as i32;
    if kind == KIND_ZIP || kind == KIND_ZIP_KEYED {
        let records = unpack_records(interp, object)?;
        // Only the sources still **open** are closed: one that already finished, or that is
        // being padded, has nothing left to release (`longest-…-close-abrupt-completion`
        // expects the finished fourth source to be left alone).
        let mut states = zip_states(interp, object, records.len())?;
        // `DONE` is deliberately **not** set here: while a `suspended-yield` helper closes its
        // sources its generator state is `executing`, so a source's `return` that calls back
        // into the helper must be a `TypeError` (`suspended-yield-iterator-close-calls-return`).
        // The caller sets it once the close finishes.
        // The first failure is the completion, and the rest of the unwind still happens.
        if let Some(signal) = zip_close_open(interp, object, &records, &mut states, false) {
            return Err(signal);
        }
        return Ok(());
    }
    Ok(())
}

fn done_result(interp: &Interp<'_>) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    object.define(
        "value",
        Property::with_attributes(Value::Undefined, true, true),
    );
    object.define(
        "done",
        Property::with_attributes(Value::Bool(true), true, true),
    );
    Value::Object(object)
}

fn value_result(interp: &Interp<'_>, value: Value) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    object.define("value", Property::with_attributes(value, true, true));
    object.define(
        "done",
        Property::with_attributes(Value::Bool(false), true, true),
    );
    Value::Object(object)
}

// ---------------------------------------------------------------------------
// The prototype methods
// ---------------------------------------------------------------------------

/// Close the receiver after a *validation* failure.
///
/// Only validation closes this way. Once iteration has started, the rule is narrower: a
/// throwing callback closes the iterator, a throwing `next`/`done`/`value` does not. The
/// first is `IfAbruptCloseIterator`; the second is the iterator failing on its own and is
/// propagated untouched.
fn rejected(interp: &mut Interp<'_>, this: &Value, signal: Signal) -> Signal {
    let _ = close_receiver(interp, this);
    signal
}

fn map(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let source = source_of(interp, &this)?;
    helper(interp, source, KIND_MAP, Some(callback))
}

fn filter(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let source = source_of(interp, &this)?;
    helper(interp, source, KIND_FILTER, Some(callback))
}

fn take(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let remaining = count_argument(interp, &this, &arg(args, 0), "must be positive")?;
    let source = source_of(interp, &this)?;
    let value = helper(interp, source, KIND_TAKE, None)?;
    if let Value::Object(object) = &value {
        write_hidden(object, REMAINING, Value::Float(remaining));
    }
    Ok(value)
}

fn drop(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let remaining = count_argument(interp, &this, &arg(args, 0), "must be positive")?;
    let source = source_of(interp, &this)?;
    let value = helper(interp, source, KIND_DROP, None)?;
    if let Value::Object(object) = &value {
        write_hidden(object, REMAINING, Value::Float(remaining));
    }
    Ok(value)
}

fn flat_map(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let source = source_of(interp, &this)?;
    helper(interp, source, KIND_FLAT_MAP, Some(callback))
}

fn chunks(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let size = integral_count(interp, &this, &arg(args, 0), "chunkSize")?;
    let source = source_of(interp, &this)?;
    let value = helper(interp, source, KIND_CHUNKS, None)?;
    if let Value::Object(object) = &value {
        write_hidden(object, REMAINING, Value::Float(size));
    }
    Ok(value)
}

fn windows(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // The order is `windowSize` then `undersized`, and both come before `next` is read
    // (`windows/argument-effect-order`). Checking `undersized` first reported a `TypeError`
    // where the spec asks for the `RangeError` an out-of-range `windowSize` produces.
    let size = integral_count(interp, &this, &arg(args, 0), "windowSize")?;
    // §24.5.4.9 steps 9–12: `undersized` is a String, defaulting to `"only-full"`. Anything
    // else is a `TypeError` — checked before `next` is read, which is what
    // `windows/argument-effect-order` records.
    let allow_partial = match args.get(1) {
        None | Some(Value::Undefined) => false,
        Some(Value::String(text)) => match text.as_str() {
            Some("only-full") => false,
            Some("allow-partial") => true,
            _ => {
                let signal = interp.type_error("bad undersized option");
                return Err(rejected(interp, &this, signal));
            }
        },
        Some(_) => {
            let signal = interp.type_error("bad undersized option");
            return Err(rejected(interp, &this, signal));
        }
    };
    let source = source_of(interp, &this)?;
    let value = helper(interp, source, KIND_WINDOWS, None)?;
    if let Value::Object(object) = &value {
        write_hidden(object, REMAINING, Value::Float(size));
        write_hidden(object, ALLOW_PARTIAL, Value::Bool(allow_partial));
    }
    Ok(value)
}

/// What a consumer does with one element: `Some` stops the walk with that answer.
type Consumer<'a> = dyn FnMut(&mut Interp<'_>, usize, Value) -> JsResult<Option<Value>> + 'a;

/// Drain the receiver through `f`, passing the index as the second argument.
///
/// The three ways out are deliberately different. A *natural* end leaves the iterator
/// alone: it is already done, and closing it would run a `return` the spec does not ask
/// for. An *early* stop closes it and lets a throwing `return` surface. An abrupt
/// completion **from the callback** closes it. An abrupt completion from the iterator's
/// own `next`/`done`/`value` does *not* — `IfAbruptCloseIterator` only covers the
/// callback, which is what all the `underlying-iterator-not-closed-when-step-throws`
/// tests check.
fn iterate(interp: &mut Interp<'_>, this: &Value, f: &mut Consumer<'_>) -> JsResult<Value> {
    let record = source_of(interp, this)?;
    let mut index = 0usize;
    loop {
        // `?` here is the "do not close" path: the iterator itself failed.
        let Some(value) = step(interp, &record)? else {
            return Ok(Value::Undefined);
        };
        match f(interp, index, value) {
            Ok(Some(result)) => {
                close(interp, &record)?;
                return Ok(result);
            }
            Ok(None) => index += 1,
            Err(signal) => {
                // The callback threw: close, but keep the original error.
                let _ = close(interp, &record);
                return Err(signal);
            }
        }
    }
}

fn to_array(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // No `closing` wrapper: `toArray` has no callback, so every way it can fail comes from
    // the iterator itself and must propagate without closing it.
    let record = source_of(interp, &this)?;
    let mut items = Vec::new();
    while let Some(value) = step(interp, &record)? {
        interp.try_push(&mut items, value)?;
    }
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(items))?,
    ))
}

fn for_each(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    iterate(interp, &this, &mut |interp, index, value| {
        interp.call_value(
            callback.clone(),
            Value::Undefined,
            vec![value, Value::Int(index as i32)],
        )?;
        Ok(None)
    })?;
    Ok(Value::Undefined)
}

fn some(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let found = iterate(interp, &this, &mut |interp, index, value| {
        let answer = interp.call_value(
            callback.clone(),
            Value::Undefined,
            vec![value, Value::Int(index as i32)],
        )?;
        Ok(answer.to_boolean().then_some(Value::Bool(true)))
    })?;
    Ok(Value::Bool(matches!(found, Value::Bool(true))))
}

fn every(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let stopped = iterate(interp, &this, &mut |interp, index, value| {
        let answer = interp.call_value(
            callback.clone(),
            Value::Undefined,
            vec![value, Value::Int(index as i32)],
        )?;
        Ok((!answer.to_boolean()).then_some(Value::Bool(false)))
    })?;
    Ok(Value::Bool(!matches!(stopped, Value::Bool(false))))
}

fn find(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    iterate(interp, &this, &mut |interp, index, value| {
        let answer = interp.call_value(
            callback.clone(),
            Value::Undefined,
            vec![value.clone(), Value::Int(index as i32)],
        )?;
        Ok(answer.to_boolean().then_some(value))
    })
}

fn reduce(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let callback = require_callback(interp, &this, &arg(args, 0))?;
    let record = source_of(interp, &this)?;
    (|| -> JsResult<Value> {
        let mut accumulator = if args.len() > 1 {
            arg(args, 1)
        } else {
            // No initial value: the first element becomes the accumulator, and an
            // empty iterator is a `TypeError` rather than `undefined`.
            match step(interp, &record)? {
                Some(value) => value,
                None => {
                    return Err(interp.type_error("reduce of empty iterator with no initial value"));
                }
            }
        };
        // The index is the element's position in the *iterator*, so with no initial value
        // the first element (already taken as the accumulator) was index 0 and the
        // callback's first call is on index 1 (`reduce/reducer-args-no-initial-value`).
        let mut index = if args.len() > 1 { 0 } else { 1 };
        while let Some(value) = step(interp, &record)? {
            // §27.1.4.8 step 6 wraps the reducer call in `IfAbruptCloseIterator`: a throw
            // from the callback closes the source (`reduce/reducer-throws` counts one
            // `return`), and if that close also throws the **original** error wins
            // (`reducer-throws-then-closing-iterator-also-throws`).
            match interp.call_value(
                callback.clone(),
                Value::Undefined,
                vec![accumulator, value, Value::Int(index)],
            ) {
                Ok(next) => accumulator = next,
                Err(signal) => {
                    let _ = close(interp, &record);
                    return Err(signal);
                }
            }
            index += 1;
        }
        Ok(accumulator)
    })()
}

fn join(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Like `toArray`, no callback means nothing to close for: `does-not-close-on-*`
    // covers a throwing `next`, a protocol violation and a throwing `next` getter.
    // §27.1.4.7 step 3: `ToString(separator)` runs **before** `GetIteratorDirect`, and a
    // throw from it still closes the receiver — but without ever reading `next`
    // (`join/closes-on-separator-coercion-exception` checks both halves).
    let separator = match args.first() {
        None | Some(Value::Undefined) => ",".to_string(),
        Some(value) => match interp.to_js_string(value) {
            Ok(text) => text,
            // The receiver is closed *without* `next` ever being read — `close_receiver`
            // only touches `return`, which is what lets the separator's error win
            // (`join/closes-on-separator-coercion-exception` asserts `gotNext === false`)
            // and keeps the order `toString` then `get next`
            // (`join/next-lookup-after-separator-tostring`).
            Err(signal) => {
                let _ = close_receiver(interp, &this);
                return Err(signal);
            }
        },
    };
    let record = source_of(interp, &this)?;
    let mut parts = Vec::new();
    while let Some(value) = step(interp, &record)? {
        // A nullish element joins as the empty string rather than "undefined".
        if matches!(value, Value::Undefined | Value::Null) {
            interp.try_push(&mut parts, String::new())?;
        } else {
            match interp.to_js_string(&value) {
                Ok(text) => interp.try_push(&mut parts, text)?,
                // `IfAbruptCloseIterator` around the element's `ToString`
                // (`join/closes-on-contents-coercion-exception`).
                Err(signal) => {
                    let _ = close(interp, &record);
                    return Err(signal);
                }
            }
        }
    }
    interp.box_alloc(interp.try_string(parts.join(&separator)))
}

fn includes(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // `includes(searchElement, skippedElements)`: the second argument counts elements
    // to pass over first. It must be an integral Number — a string is a `TypeError`
    // rather than a coercion, and `1.5`/`NaN` are refused too.
    let mut skipped = match args.get(1) {
        None | Some(Value::Undefined) => 0.0,
        Some(value) => {
            let number = match value {
                Value::Int(number) => *number as f64,
                Value::Float(number) => *number,
                _ => {
                    // Validation failures close the receiver, and do it without reading
                    // `next` — the count is checked before `GetIteratorDirect`.
                    let signal = interp.type_error("not a number");
                    return Err(rejected(interp, &this, signal));
                }
            };
            // `Infinity` is allowed and simply skips everything.
            if number.is_nan() || (number.is_finite() && number.trunc() != number) {
                let signal = interp.type_error("not an integral number");
                return Err(rejected(interp, &this, signal));
            }
            if number < 0.0 {
                let signal = interp.range_error("must be positive");
                return Err(rejected(interp, &this, signal));
            }
            // Step 8: "if toSkip is finite and toSkip > 2**53 - 1, throw a RangeError" —
            // and `IteratorClose` runs first, without reading `next`
            // (`includes/skipped-elements-too-large-rangeerror`).
            if number.is_finite() && number > MAX_SAFE_INTEGER {
                let signal = interp.range_error("skippedElements is too large");
                return Err(rejected(interp, &this, signal));
            }
            number
        }
    };
    let needle = arg(args, 0);
    let record = source_of(interp, &this)?;
    let outcome = (|| -> JsResult<bool> {
        while let Some(value) = step(interp, &record)? {
            if skipped > 0.0 {
                skipped -= 1.0;
                continue;
            }
            // `SameValueZero`: `NaN` finds `NaN`, and `-0` finds `0`.
            if same_value_zero(&value, &needle) {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    let found = outcome?;
    if found {
        close(interp, &record)?;
    }
    Ok(Value::Bool(found))
}

/// `SameValueZero`, which is `===` except that `NaN` matches itself.
fn same_value_zero(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan() => true,
        (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
        (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
        _ => left.strict_equals(right),
    }
}

// ---------------------------------------------------------------------------
// The static helpers
// ---------------------------------------------------------------------------

fn from(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    into_iterator(interp, arg(args, 0))
}

/// `GetIteratorFlattenable(value, iterateStrings)`.
///
/// The subtle part is step 3: when the object has **no** `@@iterator`, it is used as the
/// iterator record *itself*. That is what makes `Iterator.from({next(){...}})` work — a
/// bare iterator with no `Symbol.iterator` — and it is also why such an object has to be
/// *wrapped* rather than returned: it is not an `Iterator`, so it has no helper methods.
///
/// `iterate_strings` is `true` for `Iterator.from`, where a string primitive iterates its
/// characters, and `false` for `concat`/`zip`, where `Iterator.concat("ab")` is a
/// `TypeError`.
fn iterator_flattenable(
    interp: &mut Interp<'_>,
    value: &Value,
    iterate_strings: bool,
) -> JsResult<crate::interp::Iterator> {
    let allowed_primitive = iterate_strings && matches!(value, Value::String(_));
    if !matches!(value, Value::Object(_)) && !allowed_primitive {
        return Err(interp.type_error("not an object"));
    }
    let key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Iterator);
    // `read_field_key` boxes a primitive receiver, which is how a string primitive finds
    // `String.prototype[Symbol.iterator]`.
    let method = interp.read_field_key(value, &key)?;
    match method {
        Value::Undefined | Value::Null => iterator_record(interp, value),
        callable if matches!(&callable, Value::Object(object) if object.is_callable()) => {
            let produced = interp.call_value(callable, value.clone(), Vec::new())?;
            if !matches!(produced, Value::Object(_)) {
                return Err(interp.type_error("iterator is not an object"));
            }
            iterator_record(interp, &produced)
        }
        _ => Err(interp.type_error("not a function")),
    }
}

/// `Iterator.from(value)`, which `flatMap` also needs.
///
/// `flatMap` maps each element through the callback and then iterates the *result*, so a
/// callback returning a plain array has to work: `[[1,2],[3]].values().flatMap(x => x)`
/// is the canonical example. Without wrapping, the array has no `next` and the helper
/// died with "not a function".
fn into_iterator(interp: &mut Interp<'_>, value: Value) -> JsResult<Value> {
    let record = iterator_flattenable(interp, &value, true)?;
    // §27.1.3.1: only *after* `GetIteratorFlattenable` has read `@@iterator` and `next` is
    // the iterator's prototype chain inspected. `IteratorHasPrototype` starts at
    // `iterator.[[GetPrototypeOf]]()`, and each step is an observable `[[GetPrototypeOf]]`
    // — so a proxy's trap must run, and the test expects exactly one `getPrototypeOf`
    // entry after the two property reads (`from/proxy-not-wrapped`).
    if iterator_has_prototype(interp, &record)? {
        return Ok(record.object);
    }
    let proto = interp
        .realm
        .iterator_wrap_proto
        .clone()
        .ok_or_else(|| interp.type_error("iterator helpers are not installed"))?;
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    object.define(
        SOURCE,
        Property::with_attributes(record.object, true, false),
    );
    object.define(
        SOURCE_NEXT,
        Property::with_attributes(record.next, true, false),
    );
    object.define(
        KIND,
        Property::with_attributes(Value::Int(KIND_WRAP), true, false),
    );
    Ok(Value::Object(object))
}

/// `IteratorHasPrototype(iterator)`: whether the prototype chain above `value` reaches the
/// current realm's `%Iterator.prototype%`.
///
/// The walk deliberately starts at the object's prototype, not at the object itself:
/// `Iterator.prototype` is not an iterator, and a proxy's `[[GetPrototypeOf]]` is part of
/// the algorithm rather than an implementation detail.
fn iterator_has_prototype(
    interp: &mut Interp<'_>,
    record: &crate::interp::Iterator,
) -> JsResult<bool> {
    let Some(target) = interp.realm.iterator_proto.clone() else {
        return Ok(false);
    };
    let Some(object) = record.object.as_object().cloned() else {
        return Ok(false);
    };
    let mut current = interp.object_prototype_of(&object)?;
    // Bounded walk: a proxy could answer with a cycle, and `instanceof` has the same
    // problem, so this stops rather than hangs.
    for _ in 0..10_000 {
        match current {
            Some(object) => {
                if object.ptr_eq(&target) {
                    return Ok(true);
                }
                current = interp.object_prototype_of(&object)?;
            }
            None => return Ok(false),
        }
    }
    Ok(false)
}

/// `%WrapForValidIteratorPrototype%.next`: forward to the wrapped iterator untouched.
///
/// The result object is returned *as the underlying `next` produced it*, not normalised:
/// the wrapper is transparent, so a `next` that answers `{value, done}` with extra
/// properties keeps them.
fn wrap_next(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    let next = read_hidden(interp, &object, SOURCE_NEXT)?;
    let source = read_hidden(interp, &object, SOURCE)?;
    interp.call_value(next, source, Vec::new())
}

fn wrap_return(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    // §27.1.4.2.2 step 2 is `RequireInternalSlot(O, [[Iterated]])`: only a wrapper this
    // function built may answer. Testing for the hidden slot rather than for "not an object"
    // is what makes `%WrapForValidIteratorPrototype%.return.call({})` a `TypeError` **and**
    // leaves a property-bag observer with no reads at all
    // (`from/return-method-throws-for-invalid-this`).
    if !matches!(
        read_hidden(interp, &object, KIND)?,
        Value::Int(kind) if kind == KIND_WRAP
    ) {
        return Err(interp.type_error("receiver is not a wrapped iterator"));
    }
    let source = read_hidden(interp, &object, SOURCE)?;
    let Value::Object(iterator) = &source else {
        return Err(interp.type_error("receiver is not a wrapped iterator"));
    };
    // §27.1.4.2.2 step 3: `GetMethod(iterator, "return")`, then `Call` it and hand its answer
    // back **unchanged** — the wrapper is transparent, so the caller sees the object the
    // underlying iterator made (`from/return-method-calls-base-return-method`), and nothing
    // happens at all when the method is absent.
    let key = crate::object::PropertyKey::from("return");
    let Some(method) = interp.get_property_key(iterator, &key)? else {
        return Ok(done_result(interp));
    };
    if matches!(method, Value::Undefined | Value::Null) {
        return Ok(done_result(interp));
    }
    if !matches!(&method, Value::Object(function) if function.is_callable()) {
        return Err(interp.type_error("return is not a function"));
    }
    interp.call_value(method, source, Vec::new())
}

fn concat(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // §27.1.3.1 `Iterator.concat(...items)` validates **every** item up front, in order,
    // and that is two separate observations:
    //
    // * a non-object item is a `TypeError` at the call (`Iterator.concat([1], 5)`);
    // * `GetIteratorDirect`'s method read — `Get(item, @@iterator)` — happens now too, so a
    //   *throwing getter* throws here, and a missing or non-callable method is a
    //   `TypeError` here. `arguments-checked-in-order` pins the order: `iterable1`'s getter
    //   runs once, then `null` is refused, and `iterable2`'s getter never runs.
    //
    // The method itself is **not called** until iteration reaches the item
    // (`get-iterator-method-only-once` counts one property read and zero calls), so what is
    // stored is the iterable, not an iterator.
    let mut items = interp.try_vec_with_capacity(args.len())?;
    let mut methods = interp.try_vec_with_capacity(args.len())?;
    let key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Iterator);
    for item in args {
        if !matches!(item, Value::Object(_)) {
            return Err(interp.type_error("not an object"));
        }
        let method = interp.read_field_key(item, &key)?;
        if !matches!(&method, Value::Object(function) if function.is_callable()) {
            return Err(interp.type_error("iterable has no iterator method"));
        }
        interp.try_push(&mut items, item.clone())?;
        // The *method* is kept, not just the iterable: `GetIteratorDirect(iterable)` is
        // `Call(method, iterable)`, and re-reading `@@iterator` at step time is a second
        // property read (`get-iterator-method-only-once` counts one read in total).
        interp.try_push(&mut methods, method)?;
    }
    let helper = iterator_object(interp, KIND_CONCAT)?;
    if let Value::Object(object) = &helper {
        let list = interp.box_alloc(interp.try_new_array(items))?;
        write_hidden(object, LIST, Value::Object(list));
        let method_list = interp.box_alloc(interp.try_new_array(methods))?;
        write_hidden(object, LIST_METHODS, Value::Object(method_list));
        write_hidden(object, CURSOR, Value::Int(0));
        write_hidden(object, CURSOR_INNER, Value::Undefined);
    }
    Ok(helper)
}

/// An empty helper object with the given kind and no source.
///
/// `concat`/`zip` have a *list* of sources rather than one, so they cannot go through
/// [`helper`] and fill the single-source slots in.
fn iterator_object(interp: &mut Interp<'_>, kind: i32) -> JsResult<Value> {
    let proto = interp
        .realm
        .iterator_helper_proto
        .clone()
        .ok_or_else(|| interp.type_error("iterator helpers are not installed"))?;
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    write_hidden(&object, KIND, Value::Int(kind));
    write_hidden(&object, DONE, Value::Bool(false));
    Ok(Value::Object(object))
}

/// `Iterator.zip(iterables, options)`.
///
/// Three orderings are observable and all three are tested: `mode` is read first, then
/// `padding` — but *only* when the mode is `longest`, so a `padding` getter must not fire
/// for `shortest` — and only then is the iterables argument opened. Every source is opened
/// at call time rather than on the first `next`.
///
/// `padding` is itself an **iterable**, pulled one value per source position; that is what
/// lets `padding: { *[Symbol.iterator]() { while (true) yield 100 + i++ } }` pad an
/// unbounded number of sources.
fn zip(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(iterables) = arg(args, 0).as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    let mode = zip_mode(interp, args.get(1))?;
    // §27.1.3.1 step 4: `padding` is only **read** in `longest` mode — a getter here must not
    // fire for `shortest` — and only the value is taken; its iterator is opened *after* the
    // sources, which is why a poisoned `padding[@@iterator]` closes them
    // (`padding-iteration-get-iterator-abrupt-completion`).
    let pad_option = if mode == 1 {
        zip_padding_option(interp, args.get(1))?
    } else {
        None
    };
    let outer = interp.get_iterator(&Value::Object(iterables))?;
    let mut records = Vec::new();
    // Collect first, then commit: the sources that were already opened have to be closed
    // if a later one fails, and they are closed in reverse order (the most recently opened
    // first), which `iterables-iteration-get-iterator-flattenable-abrupt-completion` counts.
    loop {
        let item = match step(interp, &outer) {
            Ok(Some(item)) => item,
            Ok(None) => break,
            Err(signal) => {
                // The outer iterator is **not** closed: it is the one whose completion is
                // already abrupt (`iterables-iteration-iterator-step-value-abrupt-completion`
                // counts no `return` on it).
                zip_close_collected(interp, &records);
                return Err(signal);
            }
        };
        let record = match iterator_flattenable(interp, &item, false) {
            Ok(record) => record,
            Err(signal) => {
                zip_close_collected(interp, &records);
                let _ = close(interp, &outer);
                return Err(signal);
            }
        };
        interp.try_push(&mut records, record)?;
    }
    let count = records.len();
    let mut pads = interp.try_vec_filled(Value::Undefined, count)?;
    if let Some(option) = pad_option {
        // §27.1.3.1 step 6: pull one padding value per position, then close the padding
        // iterator — its `return` is called even when it never ran out
        // (`padding-iteration` records `padding::return`).
        let source = match interp.get_iterator(&option) {
            Ok(source) => source,
            Err(signal) => {
                zip_close_collected(interp, &records);
                return Err(signal);
            }
        };
        let mut pulled = 0usize;
        while pulled < count {
            match step(interp, &source) {
                Ok(Some(value)) => {
                    pads[pulled] = value;
                    pulled += 1;
                }
                Ok(None) => break,
                Err(signal) => {
                    zip_close_collected(interp, &records);
                    return Err(signal);
                }
            }
        }
        // Still open means the pull stopped at `count` rather than at `done`, and closing it
        // is part of the specification — a throwing `return` here is reported.
        if pulled == count
            && let Err(signal) = close(interp, &source)
        {
            zip_close_collected(interp, &records);
            return Err(signal);
        }
    }
    finish_zip(interp, KIND_ZIP, mode, records, pads, None)
}

/// Close a partially-built source list, in reverse, ignoring every failure.
fn zip_close_collected(interp: &mut Interp<'_>, records: &[crate::interp::Iterator]) {
    for record in records.iter().rev() {
        let _ = close(interp, record);
    }
}

/// `Iterator.zipKeyed(iterables, options)`.
///
/// Keyed padding is a plain object read by key, not an iterable: `padding: {a: "pad"}`
/// gives `{a: "pad", b: …}`.
fn zip_keyed(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(source) = arg(args, 0).as_object().cloned() else {
        return Err(interp.type_error("not an object"));
    };
    let mode = zip_mode(interp, args.get(1))?;
    let padding = if mode == 1 {
        match arg(args, 1) {
            Value::Object(options) => match interp.get_property(&options, "padding")? {
                None | Some(Value::Undefined) => None,
                Some(Value::Object(map)) => Some(map),
                Some(_) => return Err(interp.type_error("padding must be an object")),
            },
            _ => None,
        }
    } else {
        None
    };
    let mut keys = Vec::new();
    let mut records = Vec::new();
    let mut pads = Vec::new();
    let mut pad_keys = Vec::new();
    // The key list is snapshotted once, but each key's *enumerability* is re-read at the
    // moment it is reached. That is observable and tested: `iterables-iteration-enumerable`
    // makes `c` non-enumerable from inside `b`'s getter and expects `c` to be skipped, then
    // makes `e` enumerable from inside `d`'s getter and expects `e` to be included.
    // Through the `[[OwnPropertyKeys]]` / `[[GetOwnProperty]]` internal methods, not the
    // object's own tables: a Proxy has to see its traps, and the tests build exactly such
    // a proxy to check the read order.
    // Collect first, commit second: a key whose `[[Get]]` or `GetIteratorFlattenable`
    // throws must leave the already-opened iterators closed, in reverse order — the most
    // recently opened one first, which `iterables-iteration-get-abrupt-completion` records.
    let source_keys = interp.object_own_property_keys(&source)?;
    let source_snapshot = interp.object_own_property_snapshot(&source, &source_keys);
    let outcome = (|| -> JsResult<()> {
        for (source_index, key) in source_keys.iter().enumerate() {
            let Some(property) = interp.object_snapshot_own_property(
                &source,
                &source_snapshot,
                source_index,
                key,
            )?
            else {
                continue;
            };
            if !property.enumerable {
                continue;
            }
            // `[[GetOwnProperty]]` decides enumerability; the *value* comes from a separate
            // `[[Get]]`, which is what runs a getter — readings a `Property` directly would
            // miss accessor properties entirely, and they are the common case here.
            let item = match interp.object_snapshot_get_property(
                &source,
                &source_snapshot,
                source_index,
                key,
            )? {
                // `undefined` is skipped rather than refused, so `{a: undefined, b: xs}` zips
                // only `b`. Anything else that is not an object is a `TypeError`.
                None | Some(Value::Undefined) => continue,
                Some(value) => value,
            };
            if !matches!(item, Value::Object(_)) {
                return Err(interp.type_error("not an object"));
            }
            let record = iterator_flattenable(interp, &item, false)?;
            interp.try_push(&mut records, record)?;
            // The padding value is read **after** every source is collected (§27.1.3.2
            // step 6), so a throwing getter still closes all of them
            // (`zipKeyed/padding-iteration-get-abrupt-completion` expects `third return`
            // too). The key is remembered here and resolved below.
            interp.try_push(&mut pads, Value::Undefined)?;
            interp.try_push(&mut pad_keys, key.clone())?;
            // Kept as a `Value` so a symbol key stays a symbol in the result object.
            let key_value = match key {
                crate::object::PropertyKey::Symbol(symbol) => Value::Symbol(symbol.clone()),
                crate::object::PropertyKey::String(text) => {
                    interp.box_alloc(interp.try_string_wtf8(text.clone()))?
                }
            };
            interp.try_push(&mut keys, key_value)?;
        }
        Ok(())
    })();
    if let Err(signal) = outcome {
        // Errors from a closing `return` are ignored: the completion is already abrupt.
        let _ = close_all_except(interp, &records, usize::MAX);
        return Err(signal);
    }
    if let Some(map) = &padding {
        for (index, key) in pad_keys.iter().enumerate() {
            match interp.get_property_key(map, key) {
                Ok(value) => pads[index] = value.unwrap_or(Value::Undefined),
                Err(signal) => {
                    let _ = close_all_except(interp, &records, usize::MAX);
                    return Err(signal);
                }
            }
        }
    }
    finish_zip(interp, KIND_ZIP_KEYED, mode, records, pads, Some(keys))
}

/// The per-source state array, created open on first use.
fn zip_states(interp: &mut Interp<'_>, object: &JsObject, count: usize) -> JsResult<Vec<i32>> {
    let stored = read_hidden(interp, object, ZIP_STATES)?;
    if let Some(array) = stored.as_object() {
        let elements = interp.try_array_elements(array)?.unwrap_or_default();
        let mut states = interp.try_vec_with_capacity(elements.len())?;
        for value in &elements {
            interp.try_push(&mut states, value.to_number() as i32)?;
        }
        if states.len() == count {
            return Ok(states);
        }
    }
    // A fresh zip starts with every source open.
    interp.try_vec_filled(0i32, count)
}

/// Persist the states, so the next `next()` sees which sources finished.
fn write_zip_states(interp: &mut Interp<'_>, object: &JsObject, states: &[i32]) -> JsResult<()> {
    let mut values = interp.try_vec_with_capacity(states.len())?;
    for state in states {
        interp.try_push(&mut values, Value::Int(*state))?;
    }
    let array = interp.box_alloc(interp.try_new_array(values))?;
    write_hidden(object, ZIP_STATES, Value::Object(array));
    Ok(())
}

/// Close every still-open source, in reverse order.
///
/// `pending` is `true` when an exception is already on its way out: §7.4.11 step 6 then
/// keeps that first exception and ignores whatever `return` raises, which is why
/// `iterator-zip-iteration-iterator-close-abrupt-completion` sees `ExpectedError` even though
/// a later `return` threw `Test262Error`.
fn zip_close_open(
    interp: &mut Interp<'_>,
    object: &JsObject,
    records: &[crate::interp::Iterator],
    states: &mut [i32],
    pending: bool,
) -> Option<crate::interp::Signal> {
    let mut failure = None;
    for index in (0..records.len()).rev() {
        if states[index] != 0 {
            continue;
        }
        states[index] = 1;
        if let Err(signal) = close(interp, &records[index])
            && failure.is_none()
            && !pending
        {
            failure = Some(signal);
        }
    }
    // Persisting the state is the last thing the close does, so a refusal here is reported
    // like any other close failure: the first abrupt completion wins, and a pending one is
    // kept.
    if let Err(signal) = write_zip_states(interp, object, states)
        && failure.is_none()
        && !pending
    {
        failure = Some(signal);
    }
    failure
}

/// `IteratorClose` for every source except `skip`, in reverse order.
///
/// Returns the first error raised by a `return`, after finishing the unwind: one source
/// refusing to close must not leave the others open.
fn close_all_except(
    interp: &mut Interp<'_>,
    records: &[crate::interp::Iterator],
    skip: usize,
) -> Option<Signal> {
    let mut first_error = None;
    for (index, record) in records.iter().enumerate().rev() {
        if index == skip {
            continue;
        }
        if let Err(signal) = close(interp, record)
            && first_error.is_none()
        {
            first_error = Some(signal);
        }
    }
    first_error
}

fn finish_zip(
    interp: &mut Interp<'_>,
    kind: i32,
    mode: i32,
    records: Vec<crate::interp::Iterator>,
    pads: Vec<Value>,
    keys: Option<Vec<Value>>,
) -> JsResult<Value> {
    let helper = iterator_object(interp, kind)?;
    if let Value::Object(object) = &helper {
        let flat = pack_records(interp, &records)?;
        let list = interp.box_alloc(interp.try_new_array(flat))?;
        write_hidden(object, LIST, Value::Object(list));
        write_hidden(object, MODE, Value::Int(mode));
        let pads = interp.box_alloc(interp.try_new_array(pads))?;
        write_hidden(object, PADDING, Value::Object(pads));
        if let Some(keys) = keys {
            let keys = interp.box_alloc(interp.try_new_array(keys))?;
            write_hidden(object, KEYS, Value::Object(keys));
        }
    }
    Ok(helper)
}

/// `options.mode`, read before anything else and validated on the spot.
fn zip_mode(interp: &mut Interp<'_>, options: Option<&Value>) -> JsResult<i32> {
    let Some(options) = options else {
        return Ok(0);
    };
    if matches!(options, Value::Undefined) {
        return Ok(0);
    }
    let Some(object) = options.as_object().cloned() else {
        return Err(interp.type_error("options must be an object"));
    };
    match interp.get_property(&object, "mode")? {
        None | Some(Value::Undefined) => Ok(0),
        Some(Value::String(text)) => match text.to_string_lossy().as_ref() {
            "shortest" => Ok(0),
            "longest" => Ok(1),
            "strict" => Ok(2),
            _ => Err(interp.type_error("invalid mode")),
        },
        Some(_) => Err(interp.type_error("invalid mode")),
    }
}

/// `options.padding`, read only in `longest` mode.
fn zip_padding_option(interp: &mut Interp<'_>, options: Option<&Value>) -> JsResult<Option<Value>> {
    let Some(Value::Object(object)) = options else {
        return Ok(None);
    };
    match interp.get_property(object, "padding")? {
        None | Some(Value::Undefined) => Ok(None),
        Some(value @ Value::Object(_)) => Ok(Some(value)),
        Some(_) => Err(interp.type_error("padding must be an object")),
    }
}

/// Flatten iterator records into a value list so they can live in one array.
///
/// Each record becomes two adjacent entries, `[object, next]`, which
/// [`unpack_records`] reads back.
fn pack_records(
    interp: &mut Interp<'_>,
    records: &[crate::interp::Iterator],
) -> JsResult<Vec<Value>> {
    let mut flat = interp.try_vec_with_capacity(records.len().saturating_mul(2))?;
    for record in records {
        interp.try_push(&mut flat, record.object.clone())?;
        interp.try_push(&mut flat, record.next.clone())?;
    }
    Ok(flat)
}

fn unpack_records(
    interp: &mut Interp<'_>,
    object: &JsObject,
) -> JsResult<Vec<crate::interp::Iterator>> {
    let list = read_hidden(interp, object, LIST)?;
    let Some(array) = list.as_object().cloned() else {
        return Ok(Vec::new());
    };
    let elements = interp.try_array_elements(&array)?.unwrap_or_default();
    let mut records = interp.try_vec_with_capacity(elements.len() / 2)?;
    for pair in elements.chunks(2) {
        if let [object, next] = pair {
            interp.try_push(
                &mut records,
                crate::interp::Iterator {
                    object: object.clone(),
                    next: next.clone(),
                },
            )?;
        }
    }
    Ok(records)
}

/// §27.1.3.1's getter: `"Iterator"`, whatever the receiver is.
fn iterator_tag_getter(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    interp.box_alloc(interp.try_string("Iterator"))
}

/// §27.1.3.1's setter: `SetterThatIgnoresPrototypeProperties`.
fn iterator_tag_setter(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(home) = interp.realm.iterator_proto.clone() else {
        return Err(interp.type_error("Iterator.prototype is not installed"));
    };
    let key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::ToStringTag);
    interp.setter_that_ignores_prototype_properties_key(this, &home, &key, args)
}
