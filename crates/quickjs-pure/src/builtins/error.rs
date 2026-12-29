//! The error classes.
//!
//! `Error` and its subclasses are ordinary constructors with one twist that matters
//! to the test suite: `instanceof` has to work, so each class gets its own prototype
//! in a chain, and `Error.prototype` sits on it. A thrown runtime error has to be an
//! instance of the right class — `try { null.x } catch (e) { e instanceof TypeError }`
//! is how scripts tell failures apart.

use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;
use js_gc::Gc;

/// The classes to install, in the order their prototypes have to be chained.
///
/// `Error` is first because every other class's prototype inherits from it.
const CLASSES: [&str; 8] = [
    "Error",
    "TypeError",
    "RangeError",
    "ReferenceError",
    "SyntaxError",
    "EvalError",
    "URIError",
    "InternalError",
];

/// Install `AggregateError` (§20.5.7): the one error class with its own constructor.
///
/// It cannot go through [`CLASSES`]' shared `error_constructor` because it has a *third*
/// parameter and an `errors` own property: `AggregateError(errors, message, options)` runs
/// `IterableToList(errors)` **before** the message conversion, so a bad first argument is a
/// `TypeError` even when the message would have thrown too — and the order is observable.
fn install_aggregate_error(interp: &mut Interp<'_>, error_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(error_proto.clone()));
    proto.define(
        "name",
        Property::with_attributes(interp.string("AggregateError"), true, false),
    );
    proto.define(
        "message",
        Property::with_attributes(interp.string(""), true, false),
    );
    let constructor =
        interp.new_native_constructor("AggregateError", 2, aggregate_error_constructor);
    // §20.5.7.1 / the explicit-resource-management proposal: same rule as the eight
    // classes above — the constructor's [[Prototype]] is `Error`.
    if let Some(base) = interp.realm.errors.get("Error").cloned() {
        constructor.set_proto(Some(base));
    }
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
    interp
        .realm
        .errors
        .insert("AggregateError", constructor.clone());
    let global = interp.realm.global.clone();
    global.define(
        "AggregateError",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// `AggregateError(errors, message, options)`.
fn aggregate_error_constructor(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    // §20.2.1.1: `ToString(message)` is step 3, `InstallErrorCause` step 4 and
    // `IteratorToList(errors)` step 5 — the message is converted **before** the iterable is
    // drained, which `order-of-args-evaluation` checks by recording both. `ToString` also
    // refuses a Symbol (and a `Symbol.toPrimitive` answering one), which the total
    // `to_js_string` did not (`message-tostring-abrupt-symbol`).
    let errors = arg(args, 0);
    let message = match args.get(1) {
        None | Some(Value::Undefined) => None,
        Some(value) => Some(interp.checked_to_string(value)?),
    };
    // The instance, from `new.target` when called with `new` and from the class otherwise.
    let target = match &this {
        Value::Object(object) => object.clone(),
        _ => {
            let proto = interp
                .realm
                .errors
                .get("AggregateError")
                .map(|constructor| interp.prototype_of(constructor))
                .unwrap_or_else(|| interp.realm.error_proto.clone());
            interp.box_alloc(interp.try_new_object(Some(proto)))?
        }
    };
    if let Some(message) = message {
        target.define(
            "message",
            Property::with_attributes(interp.box_alloc(interp.try_string(message))?, true, false),
        );
    }
    if !target.has_own("name") {
        target.define(
            "name",
            Property::with_attributes(
                interp.box_alloc(interp.try_string("AggregateError"))?,
                true,
                false,
            ),
        );
    }
    // `errors` is an own, non-enumerable, writable and configurable data property: it is a
    // real array built from the iterable, so `e.errors` is a fresh array each time.
    let list = interp.collect_iterable(&errors)?;
    let array = interp.box_alloc(interp.try_new_array(list))?;
    target.define(
        "errors",
        Property {
            value: Some(Value::Object(array)),
            enumerable: false,
            configurable: true,
            writable: true,
            ..Property::default()
        },
    );
    install_error_cause(interp, &target, args.get(2))?;
    if interp.internal_get(&target, "_class").is_none() {
        interp.internal_set(
            &target,
            "_class",
            interp.box_alloc(interp.try_string("Error"))?,
        );
    }
    // `[[ErrorData]]`. Kept apart from `_class` because the *constructors* carry
    // `_class` too (it is how one native function serves eight classes), so
    // `Error.isError(Error)` would answer `true` off that marker alone — and
    // `isError/non-error-objects.js` asserts it is `false` for every constructor.
    interp.internal_set(&target, "_error_data", Value::Bool(true));
    interp.add_stack(&target);
    Ok(Value::Object(target))
}

/// `InstallErrorCause(O, options)` (§20.5.8.1): copy `options.cause` when present.
///
/// `in` is deliberately the check, not "is it `undefined`": `{cause: undefined}` installs
/// the property, so `"cause" in e` is `true` while `e.cause` is `undefined`.
fn install_error_cause(
    interp: &mut Interp<'_>,
    target: &Gc<JsObject>,
    options: Option<&Value>,
) -> JsResult<()> {
    let Some(options) = options else {
        return Ok(());
    };
    let Some(options) = options.as_object().cloned() else {
        // A primitive options object installs nothing rather than throwing.
        return Ok(());
    };
    let key = interp.property_key(&interp.box_alloc(interp.try_string("cause"))?)?;
    if !interp.has_own_or_inherited(&options, &key)? {
        return Ok(());
    }
    let cause = interp.get_property_key(&options, &key)?;
    target.define(
        "cause",
        Property {
            value: cause,
            enumerable: false,
            configurable: true,
            writable: true,
            ..Property::default()
        },
    );
    Ok(())
}

/// `Error.prototype.stack`, an accessor rather than a data property.
///
/// The observable difference is not the *value* — both shapes answer the same trace text —
/// it is that a fresh `new Error()` has **no own `stack`**, while the trace still exists.
/// 35 cases in `Error/prototype/stack` assert exactly this shape, and every one of them
/// failed while `stack` was a data property installed at construction:
///
/// * `instance-no-own-stack` — `hasOwnProperty("stack")` is `false`, and
///   `getOwnPropertyDescriptor(err, "stack")` is `undefined`;
/// * `getter-no-error-data` — the getter answers `undefined` for anything without the
///   `[[ErrorData]]` slot, *including* an object that has `Error.prototype` on its chain
///   and one that already carries an own `stack`;
/// * `getter-error-prototype` — `Error.prototype.stack` itself is `undefined`, so the
///   accessor cannot be "read my own slot" either.
///
/// So the trace has to be captured at construction (the frames are gone later) but
/// *materialised* on first read: `add_stack` stores the text in a hidden internal slot, and
/// the getter below turns it into a real own property the first time it runs. After that the
/// own property shadows the accessor, which is what `setter-creates-own-property` then
/// checks from the other direction.
///
/// The setter is not the mirror image: it does **not** consult `[[ErrorData]]` at all
/// (`setter-creates-own-property` runs it on a plain `{}`), it silently ignores a non-String
/// value (`setter-non-string-value`, eleven shapes, none of them coerced through
/// `ToString`), and the property it installs is writable, enumerable and configurable.
fn install_stack_accessor(interp: &mut Interp<'_>, error_proto: &Gc<JsObject>) {
    let getter = interp.new_native("get stack", 0, stack_getter);
    let setter = interp.new_native("set stack", 1, stack_setter);
    error_proto.define(
        "stack",
        Property {
            getter: Some(Value::Object(getter)),
            setter: Some(Value::Object(setter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
}

/// The `stack` getter: materialise the trace captured at construction, or `undefined`.
///
/// `this` must be an object *and* carry `[[ErrorData]]`. Both checks matter and neither is
/// implied by the other — see `install_stack_accessor`.
fn stack_getter(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("stack getter called on a non-object"));
    };
    // A proxy is not an error, even one wrapping an error: it has no `[[ErrorData]]` of its
    // own, and the slot is *not* forwarded through the proxy's target. `getter-receiver-is-
    // proxy` asserts both directions, and it asserts that no trap fires — so this check has
    // to come before anything that would read a property off the object.
    if object.proxy_state().is_some() {
        return Ok(Value::Undefined);
    }
    let is_error = matches!(
        interp.internal_get(&object, "_error_data"),
        Some(Value::Bool(true))
    );
    if !is_error {
        return Ok(Value::Undefined);
    }
    let Some(text) = interp.internal_get(&object, "_stack_trace") else {
        return Ok(Value::Undefined);
    };
    // No materialisation: the getter is a pure read of the captured trace. An earlier
    // version installed an own `stack` property here, on the theory that a lazily computed
    // trace should be cached — but `getter-foreign-new-target` proves the reference does
    // not: after `get.call(e)` the object still has no own `stack`, so property access on an
    // instance whose prototype chain bypasses `Error.prototype` must stay `undefined`.
    // Caching also made the answer depend on the *order* of two reads, which is the worst
    // kind of difference.
    Ok(text)
}

/// The `stack` setter — §7.3.40 `SetterThatIgnoresPrototypeProperties(this, Error.prototype,
/// "stack", v)`, the same abstract operation `Iterator.prototype.constructor` needs.
///
/// It is *not* "define an own property on `this`", and the difference is a dozen cases:
///
/// * **`this === home` is a `TypeError`.** Assigning to `Error.prototype.stack` must fail
///   rather than install an own property that would shadow the accessor for every error
///   (`setter-receiver-is-prototype`).
/// * **`v` must already be a String.** No `ToString` — `stack = 1`, `undefined`, `null`,
///   a `String` wrapper and a `Symbol` all throw (`setter-non-string-value`,
///   `setter-no-argument`, `setter-via-assignment`).
/// * **An existing own property decides the path.** A non-writable own `stack` throws
///   (`setter-non-writable-stack`); an own accessor's setter is *called* instead of being
///   replaced (`setter-own-accessor`).
/// * **Everything goes through `[[DefineOwnProperty]]`**, so a proxy receiver sees its traps
///   (`setter-proxy-trap-rejects`, `-throws`, `-wrapping-prototype`) and a non-extensible
///   receiver throws (`setter-non-extensible-receiver`).
///
/// The property it finally installs is writable and configurable but **not enumerable** —
/// `setter-existing-own-property` checks all three, and an earlier version of this got both
/// flags backwards.
fn stack_setter(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // The String-only rule is `Error.prototype.stack`'s own, not part of §7.3.40 — which is
    // why it lives here rather than in the shared operation (`Iterator.prototype.constructor`
    // accepts any value). No `ToString`: a `String` wrapper, a `Symbol` and a number all
    // throw (`setter-non-string-value`).
    if !matches!(args.first(), Some(Value::String(_))) {
        return Err(interp.type_error("a string is required"));
    }
    let home = interp.realm.error_proto.clone();
    interp.setter_that_ignores_prototype_properties(this, &home, "stack", args)
}

/// Install `Error` and its subclasses.
pub fn install(interp: &mut Interp<'_>) {
    let object_proto = interp.realm.object_proto.clone();
    // `Error.prototype` is the root of the error chain and an ordinary object, not
    // an error instance: `Error.prototype.message` is `""`, not `undefined`.
    let error_proto = interp.new_object(Some(object_proto));
    error_proto.define(
        "name",
        Property::with_attributes(interp.string("Error"), true, false),
    );
    error_proto.define(
        "message",
        Property::with_attributes(interp.string(""), true, false),
    );
    crate::builtins::define_method(&error_proto, "toString", 0, to_string, interp);
    install_stack_accessor(interp, &error_proto);
    interp.realm.error_proto = error_proto.clone();

    for &class in &CLASSES {
        let proto = if class == "Error" {
            error_proto.clone()
        } else {
            let proto = interp.new_object(Some(error_proto.clone()));
            proto.define(
                "name",
                Property::with_attributes(interp.string(class), true, false),
            );
            proto.define(
                "message",
                Property::with_attributes(interp.string(""), true, false),
            );
            proto
        };
        // The constructor is a native function whose identity is what `new` uses;
        // which class it belongs to is carried in `_class`, because a `NativeFn` is
        // a plain function pointer and cannot capture.
        let constructor = interp.new_native_constructor(class, 1, error_constructor);
        let class_text = interp.string(class);
        interp.internal_set(&constructor, "_class", class_text);
        constructor.define(
            "prototype",
            Property::with_attributes(Value::Object(proto.clone()), false, false),
        );
        proto.define(
            "constructor",
            Property::with_attributes(Value::Object(constructor.clone()), true, false),
        );
        // §20.5.2: every native error constructor's [[Prototype]] is `Error`, so
        // `Object.getPrototypeOf(RangeError) === Error` and `TypeError instanceof Error`'s
        // constructor half holds. Ours hung them all off `Function.prototype`, which made
        // every `Error/*/proto.js` test fail (49 cases) and `Error.isError`'s subclass
        // cases look like they needed special handling.
        if class != "Error"
            && let Some(base) = interp.realm.errors.get("Error").cloned()
        {
            constructor.set_proto(Some(base));
        }
        interp
            .realm
            .errors
            .insert(leak_class(class), constructor.clone());
        let global = interp.realm.global.clone();
        global.define(
            class,
            Property::with_attributes(Value::Object(constructor), true, false),
        );
    }

    // `Error.isError` (ES2026): the only reliable way for a script to ask "is this an
    // Error?" without the `Symbol.toStringTag`/prototype forgery the `fake-errors.js` cases
    // use. `[[ErrorData]]` has no other observable trace here, so `_class == "Error"` is
    // the test — it is set by every constructor in this file and never by a plain object.
    if let Some(constructor) = interp.realm.errors.get("Error").cloned() {
        crate::builtins::define_method(&constructor, "isError", 1, is_error, interp);
    }

    install_aggregate_error(interp, &error_proto);
    install_suppressed_error(interp, &error_proto);
}

/// `Error.isError(value)` — true only for objects carrying `[[ErrorData]]`.
///
/// Primitives, plain objects, and objects that merely *look* like errors (prototype set to
/// `Error.prototype`, a forged `Symbol.toStringTag`, a copied `stack`) are all false. Our
/// `_class` marker is set by the constructors and is not a visible property, which is
/// exactly the shape `[[ErrorData]]` needs.
fn is_error(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let is_error = match arg(args, 0) {
        Value::Object(object) => interp
            .internal_get(&object, "_error_data")
            .is_some_and(|marker| marker.to_boolean()),
        _ => false,
    };
    Ok(Value::Bool(is_error))
}

/// `SuppressedError`, the aggregate a failed disposal reports.
///
/// It cannot go through the loop above: every other error class takes `(message)`, while
/// this one takes `(error, suppressed, message)`. Its whole purpose is to carry the two
/// errors `using` has to keep when one disposal throws while another error is already
/// propagating.
fn install_suppressed_error(interp: &mut Interp<'_>, error_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(error_proto.clone()));
    proto.define(
        "name",
        Property::with_attributes(interp.string("SuppressedError"), true, false),
    );
    proto.define(
        "message",
        Property::with_attributes(interp.string(""), true, false),
    );
    let constructor =
        interp.new_native_constructor("SuppressedError", 3, suppressed_error_constructor);
    // §20.5.7.1 / the explicit-resource-management proposal: same rule as the eight
    // classes above — the constructor's [[Prototype]] is `Error`.
    if let Some(base) = interp.realm.errors.get("Error").cloned() {
        constructor.set_proto(Some(base));
    }
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
    interp.realm.suppressed_error_proto = Some(proto);
    interp
        .realm
        .errors
        .insert("SuppressedError", constructor.clone());
    let global = interp.realm.global.clone();
    global.define(
        "SuppressedError",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// `new SuppressedError(error, suppressed, message)`.
fn suppressed_error_constructor(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let error = arg(args, 0);
    let suppressed = arg(args, 1);
    let message = arg(args, 2);
    // `new` has already made the object and passes it as `this`; a plain call behaves like
    // `new`, which is what the reference does for every error class.
    let object = match &this {
        Value::Object(object) => object.clone(),
        _ => {
            let proto = interp
                .realm
                .suppressed_error_proto
                .clone()
                .unwrap_or_else(|| interp.realm.error_proto.clone());
            interp.box_alloc(interp.try_new_object(Some(proto)))?
        }
    };
    // §27.3.1.1 step 3: the message is converted **first** and installed first, so the
    // order of the own properties is `message`, `error`, `suppressed`
    // (`order-of-args-evaluation`). `ToString` also runs `ToPrimitive` and refuses a
    // Symbol, which `to_js_string` answered as text (`message-tostring-abrupt-symbol`).
    // All three are non-enumerable (`message-method-prop`).
    let message = match message {
        Value::Undefined => None,
        other => Some(interp.checked_to_string(&other)?),
    };
    if let Some(text) = message {
        object.define(
            "message",
            Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, false),
        );
    }
    object.define("error", Property::with_attributes(error, true, false));
    object.define(
        "suppressed",
        Property::with_attributes(suppressed, true, false),
    );
    interp.internal_set(
        &object,
        "_class",
        interp.box_alloc(interp.try_string("Error"))?,
    );
    interp.internal_set(&object, "_error_data", Value::Bool(true));
    interp.add_stack(&object);
    Ok(Value::Object(object))
}

/// The `&'static str` keys the realm's error table uses.
fn leak_class(class: &str) -> &'static str {
    CLASSES
        .into_iter()
        .find(|known| *known == class)
        .unwrap_or("Error")
}

/// `new Error(message)`, and the same call without `new`.
fn error_constructor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // `this` is the fresh object `new` made, or `undefined` for a plain call; the
    // class is read off the constructor so one function serves all eight.
    let class = interp
        .current_callee()
        .and_then(|callee| interp.internal_get(&callee, "_class"))
        .map(|value| value.to_js_string())
        .unwrap_or_else(|| "Error".to_string());
    let target = match &this {
        Value::Object(object) => object.clone(),
        // `Error("x")` without `new` has to behave like `new Error("x")`, so the
        // instance is built here and the prototype comes from the class.
        _ => {
            let proto = interp
                .realm
                .errors
                .get(class.as_str())
                .map(|constructor| interp.prototype_of(constructor))
                .unwrap_or_else(|| interp.realm.error_proto.clone());
            interp.box_alloc(interp.try_new_object(Some(proto)))?
        }
    };
    // `InstallErrorCause` (ES2022): when the second argument is an object *with* a
    // `cause` property, that property becomes the error's own non-enumerable `cause`.
    //
    // The `has` test matters: `new Error("m", {})` must not define `cause` at all
    // (`"cause" in e` is false), while `new Error("m", {cause: undefined})` must.
    // It runs before `message` because the spec installs it first.
    // §20.5.1.1 step 3: `ToString(message)`. A Symbol is a `TypeError` and an object whose
    // `toString`/`valueOf` throws propagates, so the total `to_js_string` is wrong here —
    // it turned `new Error(Symbol())` into an error whose message *was* the symbol
    // (`error-message-tostring-symbol`, `error-message-tostring-toprimitive`).
    let message = arg(args, 0);
    if !matches!(message, Value::Undefined) {
        let text = interp.checked_to_string(&message)?;
        target.define(
            "message",
            Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, false),
        );
    }
    // Step 4 is `InstallErrorCause`, which comes *after* the message: `constructor`
    // checks the order by pushing both side effects into one array.
    if let Some(Value::Object(options)) = args.get(1) {
        let options = options.clone();
        // `HasProperty(options, "cause")` — the `in` test, not a read: a proxy's `has`
        // trap has to run, and its abrupt completion propagates (`cause_abrupt`), while
        // `{cause: undefined}` still installs the property.
        let key = interp.property_key(&interp.box_alloc(interp.try_string("cause"))?)?;
        if interp.has_own_or_inherited(&options, &key)? {
            let cause = interp
                .get_property_key(&options, &key)?
                .unwrap_or(Value::Undefined);
            target.define("cause", Property::with_attributes(cause, true, false));
        }
    }
    // An explicit `name` on the instance, so `e.name` survives a prototype change.
    if class != "Error" && !target.has_own("name") {
        target.define(
            "name",
            Property::with_attributes(
                interp.box_alloc(interp.try_string(class.clone()))?,
                true,
                false,
            ),
        );
    }
    // Every error instance shares the class name `Error`, whatever its constructor:
    // `Object.prototype.toString` answers `[object Error]` even for a `TypeError`,
    // and the print formatter uses it to choose `Name: message` + trace.
    if interp.internal_get(&target, "_class").is_none() {
        interp.internal_set(
            &target,
            "_class",
            interp.box_alloc(interp.try_string("Error"))?,
        );
    }
    interp.internal_set(&target, "_error_data", Value::Bool(true));
    // The trace is taken here, in the constructor, exactly as the reference does
    // (`JS_NewError` calls `build_backtrace`): an error object carries its stack from
    // the moment it exists, whether or not it is ever thrown.
    // The reference builds this trace with `JS_BACKTRACE_FLAG_SKIP_FIRST_LEVEL`, so
    // the constructor's own frame is not the first line of every error's stack.
    interp.add_stack_skipping(&target, 1);
    Ok(Value::Object(target))
}

/// `Error.prototype.toString` — `"Name: message"`, omitting the colon when either
/// side is empty.
pub fn to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Value::Object(object) = &this else {
        return Err(interp.type_error("Error.prototype.toString called on a non-object"));
    };
    let name = interp
        .get_property(object, "name")?
        .filter(|value| !matches!(value, Value::Undefined))
        .map_or_else(|| "Error".to_string(), |value| value.to_js_string());
    // §20.5.3.4 steps 5 and 8 are `ToString`, so a Symbol message is a `TypeError` rather
    // than its description (`tostring-message-throws-symbol`).
    let message = match interp.get_property(object, "message")? {
        None | Some(Value::Undefined) => String::new(),
        Some(value) => interp.checked_to_string(&value)?,
    };
    let text = match (name.is_empty(), message.is_empty()) {
        (true, true) => String::new(),
        (true, false) => message,
        (false, true) => name,
        (false, false) => format!("{name}: {message}"),
    };
    interp.box_alloc(interp.try_string(text))
}
