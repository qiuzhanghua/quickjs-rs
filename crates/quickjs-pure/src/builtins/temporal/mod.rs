//! The `Temporal` namespace and `Temporal.Instant` — phase A of `docs/m13-plan.md`.
//!
//! # What lives on which side of the boundary
//!
//! `quickjs-intl`'s `temporal` module does the arithmetic and this module does everything a
//! script can observe: the argument conversions, the **order** in which an options bag is
//! read, the internal slots, the property descriptors. The split is not a matter of taste —
//! `Instant/prototype/toString/order-of-operations.js` records the exact sequence of
//! `get`/`toString` calls and compares it to a literal list, so the reading has to happen
//! where `Get` on a `Value` exists.
//!
//! # The internal slot is a hidden symbol, like `Intl`'s
//!
//! `internal_set(obj, SLOT_EPOCH_NS, …)` defines a symbol-keyed own property whose symbol
//! cannot be reached from script, so a `Temporal.Instant` is an ordinary object that happens
//! to have one invisible field. That is enough for every brand check in phase A
//! (`branding.js` in each `prototype/` directory passes `undefined`, `null`, `true`, a
//! string, a symbol, `Temporal.Instant` and `Temporal.Instant.prototype`) and it means
//! `Object.keys` sees nothing.
//!
//! # `epochNanoseconds` is the slot, not a `temporal_rs::Instant`
//!
//! Stored as a `BigInt` because that is exactly what `epochNanoseconds` answers and an
//! `i128` round-trips through it losslessly (`BigInt::to_i64` is not enough — the range is
//! ±8.64e21). Re-deriving the `temporal_rs` value per call is one multiplication; keeping a
//! native pointer alive across GC would need a finalizer, and phase A has no reason to pay
//! for that.

pub mod plain;
pub mod zoned;

use js_gc::Gc;
use quickjs_intl::temporal::{self, Duration, Instant, Now, TemporalError};
use quickjs_intl::temporal::{FractionalSecondDigits, ToStringOptions};

use crate::builtins::{arg, define_method, install_tag};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, NativeFn, Property};
use crate::value::Value;

/// `[[InitializedTemporalInstant]]`'s payload: the epoch nanoseconds as a `BigInt`.
const SLOT_EPOCH_NS: &str = "_temporal_instant_epoch_ns";

/// The epoch nanoseconds behind a `Temporal.Instant`, or `None` for anything else.
///
/// `Intl.DateTimeFormat` needs this because `ToDateTimeFormattable`'s `[[InitializedTemporal-
/// Instant]]` branch formats like a `Date` — through the formatter's own time zone — rather
/// than like a wall clock. Reading the slot (instead of `valueOf`, which `Instant` refuses)
/// is what keeps `format(instant)` from throwing.
pub fn instant_nanoseconds_of(interp: &Interp<'_>, value: &Value) -> Option<i128> {
    let Value::Object(object) = value else {
        return None;
    };
    let Value::BigInt(big) = interp.internal_get(object, SLOT_EPOCH_NS)? else {
        return None;
    };
    big.to_i128()
}
/// `[[InitializedTemporalDuration]]`'s payload: the ten fields, as a plain JS array of
/// `Number`s.
///
/// Not the ISO string. An ISO string cannot carry the *largest unit* a difference was
/// computed in, and that information is not recoverable: `since(x, { largestUnit:
/// "nanoseconds" })` and `since(x, { largestUnit: "seconds" })` are the same instant
/// distance and print the same string, but their field breakdowns differ — the first puts
/// `86400250250250` in `nanoseconds`, the second puts `86400` in `seconds`. Storing the
/// string made every difference answer the `"second"` breakdown, which is why
/// `since/subseconds.js` and `since/largestunit.js` failed.
const SLOT_DURATION_FIELDS: &str = "_temporal_duration_fields";
/// `%Temporal.Instant.prototype%`.
const SLOT_REALM_INSTANT_PROTO: &str = "_temporal_instant_proto";
/// `%Temporal.Duration.prototype%`.
const SLOT_REALM_DURATION_PROTO: &str = "_temporal_duration_proto";
/// `%Temporal.PlainDate.prototype%`.
/// `%Temporal.PlainTime.prototype%`.
/// `%Temporal.PlainDateTime.prototype%`.
/// `%Temporal.PlainYearMonth.prototype%`.
/// `%Temporal.PlainMonthDay.prototype%`.
/// A `ZonedDateTime`'s local ISO fields, as a nine-element `Number` array.
///
/// Only `ZonedDateTime` uses this slot — the five `Plain*` types each have their own
/// (`Kind::slot`), so its presence *is* the `[[InitializedTemporalZonedDateTime]]` brand.
pub(crate) const SLOT_ISO_FIELDS: &str = "_temporal_iso_fields";
/// A `ZonedDateTime`'s `[[TimeZone]]`, as a string.
pub(crate) const SLOT_TIME_ZONE: &str = "_temporal_time_zone";
/// A `ZonedDateTime`'s `[[EpochNanoseconds]]`, as a `BigInt`.
pub(crate) const SLOT_ZONED_EPOCH_NS: &str = "_temporal_zoned_epoch_ns";
/// A `ZonedDateTime`'s `[[Calendar]]`, as the identifier string.
pub(crate) const SLOT_ZONED_CALENDAR: &str = "_temporal_zoned_calendar";

/// Install `Temporal`. Called from `builtins::install` when both the feature and
/// `--experimental` are on.
///
/// The order is the one `Object.getOwnPropertyNames(Temporal)` reports, which
/// `getOwnPropertyNames.js` does not compare as a sequence but `keys.js`'s emptiness and the
/// nine individual `prop-desc` checks together pin down. The reference's own order is
/// `Instant,Duration,PlainTime,Now,PlainDate,PlainDateTime,PlainYearMonth,PlainMonthDay,
/// ZonedDateTime`; the six types phase A does not build are installed as *absent* rather
/// than as empty stubs, because a stub that throws is a promise this phase cannot keep —
/// and `getOwnPropertyNames.js` asserts only that the nine names are *present*, which is
/// why it is skipped until phase B rather than being made to pass with stubs.
pub fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    let temporal = interp.new_object(Some(object_proto.clone()));
    install_tag(&temporal, "Temporal", interp);

    let instant_constructor = install_instant(interp, &temporal, object_proto);
    let duration_constructor = install_duration(interp, &temporal, object_proto);
    let now = install_now(interp, &temporal, object_proto);

    // `Temporal`'s own properties: writable, non-enumerable, configurable — `prop-desc.js`
    // reads all three for `Temporal` on the global and `now/prop-desc.js` does the same for
    // `Now`, so the attribute triple is repeated rather than factored into a helper that
    // would hide which of the three each site chose.
    let plain = plain::install(interp, object_proto);
    let zoned_constructor = zoned::install(interp, object_proto);

    for (name, value) in [
        ("Instant", Value::Object(instant_constructor)),
        ("Duration", Value::Object(duration_constructor)),
        ("PlainDate", Value::Object(plain[0].1.clone())),
        ("PlainTime", Value::Object(plain[1].1.clone())),
        ("PlainDateTime", Value::Object(plain[2].1.clone())),
        ("PlainYearMonth", Value::Object(plain[3].1.clone())),
        ("PlainMonthDay", Value::Object(plain[4].1.clone())),
        ("ZonedDateTime", Value::Object(zoned_constructor)),
        ("Now", Value::Object(now)),
    ] {
        temporal.define(name, Property::with_attributes(value, true, false));
    }

    let global = interp.realm.global.clone();
    global.define(
        "Temporal",
        Property::with_attributes(Value::Object(temporal), true, false),
    );

    // `Date.prototype.toTemporalInstant` belongs to the Temporal feature, not to Date:
    // installing it with Date would leak a Temporal method into default builds. It is
    // added after the namespaces because `new_instant` needs `instant::install` to have
    // installed the realm's Instant prototype.
    crate::builtins::define_method(
        &interp.realm.date_proto,
        "toTemporalInstant",
        0,
        crate::builtins::date::to_temporal_instant,
        interp,
    );
}

// ---------------------------------------------------------------------------
// Temporal.Instant
// ---------------------------------------------------------------------------

/// `Temporal.Instant` plus its prototype.
fn install_instant(
    interp: &mut Interp<'_>,
    temporal: &Gc<JsObject>,
    object_proto: &Gc<JsObject>,
) -> Gc<JsObject> {
    let _ = temporal;
    let function_proto = interp.realm.function_proto.clone();
    let proto = interp.new_object(Some(object_proto.clone()));
    interp
        .realm
        .internal_slots
        .borrow_mut()
        .insert(SLOT_REALM_INSTANT_PROTO, Value::Object(proto.clone()));

    // §5.3.1: `Temporal.Instant` is not callable as a function, and its `length` is 1.
    let constructor = interp.new_native_constructor("Instant", 1, instant_construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // The two accessors come first because that is the order the reference reports, and
    // `epochmilliseconds/prop-desc.js` reads the descriptor shape of each.
    let epoch_ms = interp.new_native("get epochMilliseconds", 0, instant_epoch_milliseconds);
    proto.define(
        "epochMilliseconds",
        Property::accessor_with(Some(Value::Object(epoch_ms)), None, false),
    );
    let epoch_ns = interp.new_native("get epochNanoseconds", 0, instant_epoch_nanoseconds);
    proto.define(
        "epochNanoseconds",
        Property::accessor_with(Some(Value::Object(epoch_ns)), None, false),
    );

    define_method(&proto, "equals", 1, instant_equals, interp);
    define_method(&proto, "toString", 0, instant_to_string, interp);
    define_method(&proto, "toJSON", 0, instant_to_json, interp);
    define_method(
        &proto,
        "toLocaleString",
        0,
        instant_to_locale_string,
        interp,
    );
    define_method(
        &proto,
        "toZonedDateTimeISO",
        1,
        instant_to_zoned_date_time_iso,
        interp,
    );
    define_method(&proto, "add", 1, instant_add, interp);
    define_method(&proto, "subtract", 1, instant_subtract, interp);
    define_method(&proto, "until", 1, instant_until, interp);
    define_method(&proto, "since", 1, instant_since, interp);
    define_method(&proto, "round", 1, instant_round, interp);
    define_method(&proto, "valueOf", 0, instant_value_of, interp);

    define_method(&constructor, "from", 1, instant_from, interp);
    define_method(
        &constructor,
        "fromEpochMilliseconds",
        1,
        instant_from_epoch_milliseconds,
        interp,
    );
    define_method(
        &constructor,
        "fromEpochNanoseconds",
        1,
        instant_from_epoch_nanoseconds,
        interp,
    );
    define_method(&constructor, "compare", 2, instant_compare, interp);

    // `Object.prototype.toString.call(Instant.prototype)` is `[object Temporal.Instant]`:
    // the tag belongs to the *prototype*, not to an instance — instances inherit it, which is
    // why `branding.js` and the two `toStringTag` cases read it there.
    install_tag(&proto, "Temporal.Instant", interp);
    let _ = function_proto;
    constructor
}

/// `new Temporal.Instant(epochNanoseconds)` (§5.3.1).
///
/// The argument goes through `ToBigInt`, **not** through a string parse: the reference
/// answers `217175010123456789` for `"217175010123456789"` and a `SyntaxError` for
/// `"2020-01-01T00:00Z"` (`builtins/Temporal/Instant/basic.js` asserts both). A string
/// holding an ISO date is what `Temporal.Instant.from` accepts, and the two entry points
/// are deliberately different.
fn instant_construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Temporal.Instant is not callable"));
    }
    let nanoseconds = to_bigint_i128(interp, &arg(args, 0))?;
    // §5.3.1 step 4: the value is range-checked here, not at first use. `limits.js` asserts
    // `RangeError` for `8640000000000000000001n`, which fits an `i128` and is *not* an
    // instant — so a constructor that only stored the number would answer `undefined` for
    // `epochNanoseconds` on an object no other engine can make.
    Instant::from_epoch_nanoseconds(nanoseconds).map_err(|error| throw(interp, error))?;
    let proto = prototype_for(interp, SLOT_REALM_INSTANT_PROTO);
    let object = match proto {
        Some(proto) => interp.new_ctor_instance(proto)?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(
        &object,
        SLOT_EPOCH_NS,
        interp.box_alloc(interp.try_bigint_from_i128(nanoseconds))?,
    );
    Ok(Value::Object(object))
}

/// `ToBigInt` followed by the engine's `i128` view of it.
///
/// `ToBigInt` (not `BigInt(value)`) is what the constructor and every `epochNanoseconds`
/// setter use: a Number is a `TypeError` there, and a string is parsed as a BigInt literal
/// — including the `SyntaxError` a malformed one raises.
pub(crate) fn to_bigint_i128(interp: &mut Interp<'_>, value: &Value) -> JsResult<i128> {
    let big = crate::builtins::bigint::to_bigint(interp, value)?;
    big.to_i128()
        .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"))
}

/// `Object.getPrototypeOf`-free access to a realm-held prototype.
pub(crate) fn prototype_for(interp: &Interp<'_>, slot: &'static str) -> Option<Gc<JsObject>> {
    match interp.realm.internal_slots.borrow().get(slot) {
        Some(Value::Object(object)) => Some(object.clone()),
        _ => None,
    }
}

/// Brand check: the receiver's `[[InitializedTemporalInstant]]` slot.
fn this_instant(interp: &Interp<'_>, this: &Value) -> JsResult<i128> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal.Instant"));
    };
    let Some(value) = interp.internal_get(object, SLOT_EPOCH_NS) else {
        return Err(interp.type_error("not a Temporal.Instant"));
    };
    let Value::BigInt(big) = value else {
        return Err(interp.type_error("not a Temporal.Instant"));
    };
    big.to_i128()
        .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"))
}

/// Wrap epoch nanoseconds in a fresh `Temporal.Instant`.
pub(crate) fn new_instant(interp: &mut Interp<'_>, nanoseconds: i128) -> JsResult<Value> {
    let proto = prototype_for(interp, SLOT_REALM_INSTANT_PROTO);
    let object = match proto {
        Some(proto) => interp.box_alloc(interp.try_new_object(Some(proto)))?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(
        &object,
        SLOT_EPOCH_NS,
        interp.box_alloc(interp.try_bigint_from_i128(nanoseconds))?,
    );
    Ok(Value::Object(object))
}

/// Turn a [`TemporalError`] into the matching JS error.
fn throw(interp: &Interp<'_>, error: TemporalError) -> crate::interp::Signal {
    match error.kind_name() {
        "TypeError" => interp.type_error(error.message()),
        "SyntaxError" => {
            crate::interp::Signal::Throw(interp.make_error("SyntaxError", error.message()))
        }
        _ => interp.range_error(error.message()),
    }
}

fn instant_epoch_milliseconds(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let milliseconds = nanoseconds.div_euclid(1_000_000);
    // `Value::Int` is an `i32`: `217175010123` is a perfectly ordinary epoch-millisecond
    // value and does not fit, so this goes out as a double unless it happens to. `Number`
    // is what the getter answers either way — `typeof instant.epochMilliseconds` is
    // `"number"` — and every integer in the ±8.64e15 range is exact in an `f64`.
    Ok(match i32::try_from(milliseconds) {
        Ok(small) => Value::Int(small),
        Err(_) => Value::Float(milliseconds as f64),
    })
}

fn instant_epoch_nanoseconds(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    interp.box_alloc(interp.try_bigint_from_i128(nanoseconds))
}

fn instant_value_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    this_instant(interp, &this)?;
    Err(interp.type_error("Temporal.Instant cannot be converted to a primitive value"))
}

fn instant_equals(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let left = this_instant(interp, &this)?;
    let right = to_temporal_instant(interp, &arg(args, 0))?;
    Ok(Value::Bool(left == right))
}

fn instant_to_json(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let text = instant.to_json().map_err(|error| throw(interp, error))?;
    interp.box_alloc(interp.try_string(text))
}

/// `Temporal.Instant.prototype.toLocaleString(locales, options)`.
///
/// Exactly `Date.prototype.toLocaleString`: `ToDateTimeOptions(options, "any", "all")` and
/// then `FormatDateTime` — `lone-options-accepted.js` compares the two results for every
/// lone component, and the default includes the time but not the zone name.
fn instant_to_locale_string(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    #[cfg_attr(not(feature = "intl"), allow(unused_variables))]
    let nanoseconds = this_instant(interp, &this)?;
    #[cfg(feature = "intl")]
    {
        let millis = instant_millis(nanoseconds);
        let text = crate::builtins::intl::format_for_to_locale_string(
            interp,
            millis,
            arg(args, 0),
            arg(args, 1),
            crate::builtins::intl::Required::Any,
            crate::builtins::intl::Defaults::All,
        )?;
        interp.box_alloc(interp.try_string(text))
    }
    #[cfg(not(feature = "intl"))]
    {
        let _ = args;
        Err(interp.type_error(
            "Temporal.Instant.prototype.toLocaleString needs Intl, which is not installed",
        ))
    }
}

/// Truncating epoch-nanoseconds to epoch-milliseconds, the `Number` a formatter takes.
#[cfg(feature = "intl")]
fn instant_millis(nanoseconds: i128) -> f64 {
    // `Instant` truncates toward the epoch, which for a negative value is a floor of the
    // scaled division — `div_euclid` is the wrong one there.
    (nanoseconds / 1_000_000) as f64
}

fn instant_to_zoned_date_time_iso(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    // §5.3.28 step 2: the argument is required. `timezone-wrong-type.js` covers `undefined`
    // among the primitives that must be a `TypeError`.
    let zone = to_time_zone(interp, &arg(args, 0))?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let zoned = instant
        .to_zoned_iso(zone)
        .map_err(|error| throw(interp, error))?;
    zoned::new_zoned(interp, &zoned)
}

fn instant_from(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = to_temporal_instant(interp, &arg(args, 0))?;
    new_instant(interp, nanoseconds)
}

fn instant_from_epoch_milliseconds(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    // §5.3.3: `NumberToBigInt` — `ToNumber`, then an *integral* check. `1.5` is a
    // `RangeError` rather than a truncation (`fromEpochMilliseconds/non-integer.js`), and so
    // is `undefined` (which reaches here as `NaN`).
    let number = interp.to_js_number(&arg(args, 0))?;
    if !number.is_finite() {
        return Err(interp.range_error("epoch milliseconds must be finite"));
    }
    if number.fract() != 0.0 {
        return Err(interp.range_error("epoch milliseconds must be an integer"));
    }
    let milliseconds = number;
    if milliseconds < -9.2e18 || milliseconds > 9.2e18 {
        return Err(interp.range_error("epoch milliseconds out of range"));
    }
    let instant = Instant::from_epoch_milliseconds(milliseconds as i64)
        .map_err(|error| throw(interp, error))?;
    new_instant(interp, instant.epoch_nanoseconds())
}

fn instant_from_epoch_nanoseconds(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let nanoseconds = to_bigint_i128(interp, &arg(args, 0))?;
    let instant =
        Instant::from_epoch_nanoseconds(nanoseconds).map_err(|error| throw(interp, error))?;
    new_instant(interp, instant.epoch_nanoseconds())
}

fn instant_compare(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let left = to_temporal_instant(interp, &arg(args, 0))?;
    let right = to_temporal_instant(interp, &arg(args, 1))?;
    Ok(Value::Int(match left.cmp(&right) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }))
}

/// `ToTemporalInstant`: a `Temporal.Instant` receiver, or an ISO string.
///
/// It is **not** a general `ToPrimitive`-then-parse: an object that is not an `Instant` goes
/// through `ToString` and then the ISO grammar, and `Temporal.Instant.prototype` (an object
/// with no slot and no `toString` that can run) is a `TypeError` from that conversion. The
/// distinction is what `argument-wrong-type.js` in four directories tests.
fn to_temporal_instant(interp: &mut Interp<'_>, value: &Value) -> JsResult<i128> {
    if let Value::Object(object) = value {
        if let Some(Value::BigInt(big)) = interp.internal_get(object, SLOT_EPOCH_NS) {
            return big
                .to_i128()
                .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"));
        }
        // §8.5.1 step 1.b: a `ZonedDateTime` answers its own `[[Nanoseconds]]` **without**
        // going through `toString`. `checkToTemporalInstantFastPath` installs a throwing
        // `toString` getter to prove it, so routing a `ZonedDateTime` through the string path
        // would fail by observation, not by answer.
        if let Some(Value::BigInt(big)) = interp.internal_get(object, SLOT_ZONED_EPOCH_NS) {
            return big
                .to_i128()
                .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"));
        }
    }
    // §8.5.1 steps 1.c–3: an object is `ToPrimitive`d with the string hint, and then the
    // result must be **a String**. That is stricter than `ToString` and it is the whole
    // difference between the reference's answers: `1`, `true` and `1n` are `TypeError`s,
    // while `{}` converts to `"[object Object]"` — a String — and is a `RangeError` from the
    // parse. `argument-wrong-type.js` in four directories draws exactly that line.
    let primitive = match value {
        Value::Object(_) => interp.to_primitive(value.clone(), crate::interp::Hint::String)?,
        other => other.clone(),
    };
    let Value::String(text) = primitive else {
        return Err(interp.type_error("Temporal.Instant requires a string or an Instant"));
    };
    let instant: Instant = text
        .to_string_lossy()
        .parse()
        .map_err(|error| throw(interp, error))?;
    Ok(instant.epoch_nanoseconds())
}

/// The `temporal_rs` value behind an `i128` slot, for the methods that need one.
fn to_rs_instant(interp: &Interp<'_>, nanoseconds: i128) -> JsResult<Instant> {
    Instant::from_epoch_nanoseconds(nanoseconds).map_err(|error| throw(interp, error))
}

// ---------------------------------------------------------------------------
// Argument and option reading shared by the prototype methods
// ---------------------------------------------------------------------------

/// `GetOptionsObject` (§5.3.4's `GetOptionsObject` is `GetOptionsObject` in `Temporal`):
/// `undefined` stays `undefined`; anything else must be an object, and a primitive other than
/// `undefined` is a `TypeError`.
///
/// `options-wrong-type.js` in every `toString`/`round`/`add` directory asserts exactly this,
/// and `options-may-be-function.js` asserts that a *function* is accepted (it is an object).
pub(crate) fn get_options_object(
    interp: &mut Interp<'_>,
    value: &Value,
) -> JsResult<Option<Gc<JsObject>>> {
    match value {
        Value::Undefined => Ok(None),
        Value::Object(object) => Ok(Some(object.clone())),
        Value::Null => Err(interp.type_error("options must be an object, not null")),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_) | Value::BigInt(_) => {
            Err(interp.type_error("options must be an object"))
        }
        Value::Symbol(_) => Err(interp.type_error("options must be an object")),
        _ => Err(interp.type_error("options must be an object")),
    }
}

/// `Get(holder, name)`, or `undefined` when absent.
pub(crate) fn get_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Value> {
    match holder {
        Some(holder) => Ok(interp
            .get_property(holder, name)?
            .unwrap_or(Value::Undefined)),
        None => Ok(Value::Undefined),
    }
}

/// §5.3.29's read order for `toString`: `fractionalSecondDigits`, `roundingMode`,
/// `smallestUnit`, then `timeZone`.
///
/// The order is the test. `order-of-operations.js` records the sequence including the
/// `toString` calls `GetOption` makes on each value, so a reordering here is a failure even
/// though every individual answer is right.
pub(crate) fn read_to_string_options(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
) -> JsResult<(ToStringOptions, Option<Value>)> {
    // `GetTemporalFractionalSecondDigitsOption`: `"auto"` is its own case, a Number is
    // truncated and range-checked, everything else is `ToString`d and then compared to the
    // literal `"auto"`.
    // `GetStringOrNumberOption`: a **Number** goes through `ToNumber`, and everything else
    // goes through `ToString` and is compared to `"auto"`. The split matters more than it
    // looks: `"2"` (a string) is *not* the number 2 — the reference answers `RangeError` for
    // it — while `2.5` truncates and `true`/`null`/`{}` are the strings `"true"`/`"null"`/
    // `"[object Object]"`, none of which is `"auto"`. A Symbol cannot become either.
    let raw = get_option(interp, holder, "fractionalSecondDigits")?;
    let fractional_second_digits = match &raw {
        Value::Undefined => None,
        Value::Int(_) | Value::Float(_) => {
            let number = interp.to_js_number(&raw)?;
            Some(
                FractionalSecondDigits::from_number(number)
                    .map_err(|error| throw(interp, error))?,
            )
        }
        _ => {
            let text = interp.to_string_strict(&raw)?;
            if text == "auto" {
                Some(FractionalSecondDigits::Auto)
            } else {
                return Err(interp.range_error("invalid fractionalSecondDigits"));
            }
        }
    };

    let rounding_mode = match get_option(interp, holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };

    let smallest_unit = match get_option(interp, holder, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };

    // `timeZone` is read last and handed back unparsed: `get-timezone-throws.js` has a
    // getter that throws, and the throw has to happen *here*, after the other three reads.
    let time_zone = get_option(interp, holder, "timeZone")?;

    // Only now is the unit group checked — `options-read-before-algorithmic-validation.js`
    // gives `smallestUnit: "month"` *and* a `timeZone`, and requires every option to have
    // been read before the `RangeError` about the unit.
    if let Some(unit) = smallest_unit
        && !temporal::options::is_time_unit(unit)
    {
        return Err(interp.range_error("smallestUnit must be a time unit for Temporal.Instant"));
    }

    Ok((
        ToStringOptions {
            fractional_second_digits,
            rounding_mode,
            smallest_unit,
        },
        Some(time_zone).filter(|value| !matches!(value, Value::Undefined)),
    ))
}

/// `GetTemporalShowSettlingPrecisionOption` + `GetTemporalRoundingModeOption` +
/// `GetTemporalUnitValuedOption("smallestUnit")` for the `PlainTime`/`PlainDateTime`
/// `toString`, in that order and with the unit group restricted to the time units.
///
/// Separate from [`read_to_string_options`] because `PlainTime.toString` has **no**
/// `timeZone` field: reading one would show up in `order-of-operations.js` as an extra `get`.
pub(crate) fn read_to_string_rounding(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    type_name: &str,
) -> JsResult<ToStringOptions> {
    let raw = get_option(interp, holder, "fractionalSecondDigits")?;
    let fractional_second_digits = match &raw {
        Value::Undefined => None,
        Value::Int(_) | Value::Float(_) => {
            let number = interp.to_js_number(&raw)?;
            Some(
                FractionalSecondDigits::from_number(number)
                    .map_err(|error| throw(interp, error))?,
            )
        }
        _ => {
            let text = interp.to_string_strict(&raw)?;
            if text == "auto" {
                Some(FractionalSecondDigits::Auto)
            } else {
                return Err(interp.range_error("invalid fractionalSecondDigits"));
            }
        }
    };

    let rounding_mode = match get_option(interp, holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };

    let smallest_unit = match get_option(interp, holder, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };

    // The unit group is checked after every option has been read, and `"hour"` counts as
    // outside it: `smallestunit-valid-units.js` lists `hour`, `day`, `week`, `month`, `year`
    // and `era` as `RangeError`s for a `PlainTime`.
    if let Some(unit) = smallest_unit
        && !matches!(
            unit,
            temporal::types::Unit::Minute
                | temporal::types::Unit::Second
                | temporal::types::Unit::Millisecond
                | temporal::types::Unit::Microsecond
                | temporal::types::Unit::Nanosecond
        )
    {
        return Err(interp.range_error(format!(
            "smallestUnit must be a time unit for Temporal.{type_name}"
        )));
    }

    Ok(ToStringOptions {
        fractional_second_digits,
        rounding_mode,
        smallest_unit,
    })
}

/// `ToTemporalTimeZoneIdentifier` for the subset an `Instant.toString` needs: `undefined`
/// means "UTC", and anything else is a string naming a zone or an offset.
fn read_time_zone(
    interp: &mut Interp<'_>,
    value: Option<Value>,
) -> JsResult<Option<temporal::types::TimeZone>> {
    let Some(value) = value else {
        return Ok(None);
    };
    to_time_zone(interp, &value).map(Some)
}

/// `ToTemporalTimeZoneIdentifier`.
///
/// A **string** naming a zone or offset, or a `ZonedDateTime` whose `[[TimeZone]]` slot is
/// the answer (`ZonedDateTime/from/argument-propertybag-timezone-object.js` is the case that
/// needs the object form). Everything else is a `TypeError`: the reference answers
/// `TypeError: timeZone must be a string` for `null`, `true`, `1`, `1n`, a plain object or a
/// `Duration`, and `RangeError` only for a string that does not parse. `ToString`-then-parse
/// would have accepted `{}` as `"[object Object]"`.
pub(crate) fn to_time_zone(
    interp: &mut Interp<'_>,
    value: &Value,
) -> JsResult<temporal::types::TimeZone> {
    if let Value::Object(object) = value
        && let Some(Value::String(text)) = interp.internal_get(object, SLOT_TIME_ZONE)
    {
        let text = text.to_string_lossy().into_owned();
        return temporal::types::TimeZone::try_from_identifier_str(&text)
            .map_err(|_| interp.range_error(format!("{text:?} is not a valid time zone")));
    }
    if !matches!(value, Value::String(_)) {
        // A Symbol still has to be refused as "cannot convert", not as "wrong type", because
        // `to_string_strict` says so — but both are `TypeError`, so the distinction is only
        // in the message.
        return Err(interp.type_error("timeZone must be a string"));
    }
    let text = interp.to_string_strict(value)?;
    temporal::types::TimeZone::try_from_str(&text)
        .map_err(|_| interp.range_error(format!("{text:?} is not a valid time zone")))
}

/// `ToTemporalTimeZoneIdentifier` for the one caller that takes **only** an identifier:
/// `new Temporal.ZonedDateTime(epochNanoseconds, timeZone)`.
///
/// `ZonedDateTime/timezone-iso-string.js` is the difference: an ISO date-time string is a
/// valid *zone-like* argument everywhere else but a `RangeError` here, because the
/// constructor's step is `ParseTimeZoneIdentifier` and not the permissive
/// `ParseTemporalTimeZoneString`.
pub(crate) fn to_time_zone_identifier(
    interp: &mut Interp<'_>,
    value: &Value,
) -> JsResult<temporal::types::TimeZone> {
    let Value::String(_) = value else {
        return Err(interp.type_error("timeZone must be a string"));
    };
    let text = interp.to_string_strict(value)?;
    temporal::types::TimeZone::try_from_identifier_str(&text)
        .map_err(|_| interp.range_error(format!("{text:?} is not a valid time zone")))
}

fn instant_to_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let options = get_options_object(interp, &arg(args, 0))?;
    let (options, time_zone) = read_to_string_options(interp, &options)?;
    let time_zone = read_time_zone(interp, time_zone)?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let text = instant
        .to_iso_string(time_zone, options)
        .map_err(|error| throw(interp, error))?;
    interp.box_alloc(interp.try_string(text))
}

fn instant_round(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let raw = arg(args, 0);
    // §5.3.24 step 3: `round()` with no argument at all is a `TypeError`, and with a
    // non-object it is a `TypeError` too — but an *empty* options bag is a `RangeError`
    // about the missing `smallestUnit`, which `temporal_rs` raises.
    if matches!(raw, Value::Undefined) {
        return Err(interp.type_error("options is required for round()"));
    }
    // A **string** first argument is a shorthand for `{ smallestUnit: arg }`
    // (`smallestunit-string-shorthand.js`), and it is the one place the specification lets a
    // primitive stand in for the bag. It is turned into a real object here rather than
    // special-cased below, so the option read order stays the same for both spellings —
    // including the `Object.prototype` pollution case
    // (`string-shorthand-no-object-prototype-pollution.js`), which is why the bag is a
    // *fresh* object with only `smallestUnit` on it.
    let options = match &raw {
        Value::String(_) => {
            let text = interp.to_string_strict(&raw)?;
            let unit = temporal::options::parse_unit(&text)
                .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?;
            if !temporal::options::is_time_unit(unit) {
                return Err(
                    interp.range_error("smallestUnit must be a time unit for Temporal.Instant")
                );
            }
            let bag = interp.box_alloc(interp.try_new_object(None))?;
            bag.define(
                "smallestUnit",
                Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, true),
            );
            Some(bag)
        }
        _ => get_options_object(interp, &raw)?,
    };
    let rounding = read_rounding_options(interp, &options)?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let rounded = instant
        .round(rounding)
        .map_err(|error| throw(interp, error))?;
    new_instant(interp, rounded.epoch_nanoseconds())
}

/// `GetRoundingOptions` for `Instant.prototype.round`: `roundingIncrement`,
/// `roundingMode`, `smallestUnit` — in that order (§5.3.24 step 8's table).
pub(crate) fn read_rounding_options(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
) -> JsResult<temporal::types::RoundingOptions> {
    let increment = match get_option(interp, holder, "roundingIncrement")? {
        Value::Undefined => None,
        value => {
            let number = interp.to_js_number(&value)?;
            Some(
                temporal::types::RoundingIncrement::try_from(number)
                    .map_err(|error| throw(interp, error.into()))?,
            )
        }
    };
    let rounding_mode = match get_option(interp, holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };
    let smallest_unit = match get_option(interp, holder, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    // `RoundingOptions` is `#[non_exhaustive]`, so it cannot be built with a struct
    // expression from outside `temporal_rs`. Default first, then assign: the default is
    // `largest_unit: Some(Auto)`, which is what `Instant::round` resolves against.
    let mut options = temporal::types::RoundingOptions::default();
    options.largest_unit = None;
    options.smallest_unit = smallest_unit;
    options.rounding_mode = rounding_mode;
    options.increment = increment;
    Ok(options)
}

fn instant_add(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let duration = to_temporal_duration_with(interp, &arg(args, 0), false)?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let result = instant
        .add(&duration)
        .map_err(|error| throw(interp, error))?;
    new_instant(interp, result.epoch_nanoseconds())
}

fn instant_subtract(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let duration = to_temporal_duration_with(interp, &arg(args, 0), false)?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let result = instant
        .subtract(&duration)
        .map_err(|error| throw(interp, error))?;
    new_instant(interp, result.epoch_nanoseconds())
}

fn instant_until(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let other = to_temporal_instant(interp, &arg(args, 0))?;
    let settings = read_difference_settings(interp, &arg(args, 1))?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let other = to_rs_instant(interp, other)?;
    let duration = instant
        .until(&other, settings)
        .map_err(|error| throw(interp, error))?;
    new_duration(interp, &duration)
}

fn instant_since(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let other = to_temporal_instant(interp, &arg(args, 0))?;
    let settings = read_difference_settings(interp, &arg(args, 1))?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let other = to_rs_instant(interp, other)?;
    let duration = instant
        .since(&other, settings)
        .map_err(|error| throw(interp, error))?;
    new_duration(interp, &duration)
}

/// `GetDifferenceSettings` (§5.3.16) for `Instant`, whose unit group is the time units only.
///
/// The read order is `largestUnit`, `roundingIncrement`, `roundingMode`, `smallestUnit`, and
/// the default `largestUnit` is `"second"` unless `smallestUnit` is larger — which is why
/// the last read can change an answer decided by the first.
fn read_difference_settings(
    interp: &mut Interp<'_>,
    options: &Value,
) -> JsResult<temporal::types::DifferenceSettings> {
    let holder = match options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must be an object, not null")),
        _ => return Err(interp.type_error("options must be an object")),
    };
    let mut largest_unit = match get_option(interp, &holder, "largestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    let increment = match get_option(interp, &holder, "roundingIncrement")? {
        Value::Undefined => None,
        value => {
            let number = interp.to_js_number(&value)?;
            Some(
                temporal::types::RoundingIncrement::try_from(number)
                    .map_err(|error| throw(interp, error.into()))?,
            )
        }
    };
    let rounding_mode = match get_option(interp, &holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };
    let smallest_unit = match get_option(interp, &holder, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    // The unit group is checked once, after all four reads — the read order is what
    // `options-read-before-algorithmic-validation.js` records, and it gives `largestUnit:
    // "week"` alongside three other options.
    for (name, unit) in [
        ("largestUnit", largest_unit),
        ("smallestUnit", smallest_unit),
    ] {
        if let Some(unit) = unit
            && !temporal::options::is_time_unit(unit)
        {
            return Err(
                interp.range_error(format!("{name} must be a time unit for Temporal.Instant"))
            );
        }
    }
    if largest_unit.is_none() {
        largest_unit = Some(Instant::default_largest_unit(smallest_unit));
    }
    // Non-exhaustive like `RoundingOptions`; same default-then-assign shape.
    let mut settings = temporal::types::DifferenceSettings::default();
    settings.largest_unit = largest_unit;
    settings.smallest_unit = smallest_unit;
    settings.rounding_mode = rounding_mode;
    settings.increment = increment;
    Ok(settings)
}

// ---------------------------------------------------------------------------
// Temporal.Duration (the minimal surface `Instant` needs)
// ---------------------------------------------------------------------------

fn install_duration(
    interp: &mut Interp<'_>,
    _temporal: &Gc<JsObject>,
    object_proto: &Gc<JsObject>,
) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp
        .realm
        .internal_slots
        .borrow_mut()
        .insert(SLOT_REALM_DURATION_PROTO, Value::Object(proto.clone()));
    let constructor = interp.new_native_constructor("Duration", 0, duration_construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // One getter per field rather than one that discovers which field it is: a `NativeFn` is
    // a bare `fn` pointer with no captured state, so a shared getter would have to recover
    // the field from the running function's name — an observable property that subclassing
    // or `defineProperty` can change. Ten small functions cost nothing and cannot be fooled.
    const FIELDS: [(&str, &str, NativeFn); 10] = [
        ("years", "get years", duration_years),
        ("months", "get months", duration_months),
        ("weeks", "get weeks", duration_weeks),
        ("days", "get days", duration_days),
        ("hours", "get hours", duration_hours),
        ("minutes", "get minutes", duration_minutes),
        ("seconds", "get seconds", duration_seconds),
        ("milliseconds", "get milliseconds", duration_milliseconds),
        ("microseconds", "get microseconds", duration_microseconds),
        ("nanoseconds", "get nanoseconds", duration_nanoseconds),
    ];
    for (name, getter_name, getter_fn) in FIELDS {
        let getter = interp.new_native(getter_name, 0, getter_fn);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }
    const DURATION_ACCESSORS: [(&str, &str, NativeFn); 2] = [
        ("blank", "get blank", duration_blank),
        ("sign", "get sign", duration_sign),
    ];
    for (name, getter_name, getter_fn) in DURATION_ACCESSORS {
        let getter = interp.new_native(getter_name, 0, getter_fn);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }
    define_method(&proto, "negated", 0, duration_negated, interp);
    define_method(&proto, "abs", 0, duration_abs, interp);
    define_method(&proto, "add", 1, duration_add, interp);
    define_method(&proto, "subtract", 1, duration_subtract, interp);
    define_method(&proto, "total", 1, duration_total, interp);
    define_method(&proto, "round", 1, duration_round, interp);
    define_method(&proto, "with", 1, duration_with, interp);
    define_method(
        &proto,
        "toLocaleString",
        0,
        duration_to_locale_string,
        interp,
    );
    define_method(&proto, "toString", 0, duration_to_string, interp);
    define_method(&proto, "toJSON", 0, duration_to_json, interp);
    define_method(&proto, "valueOf", 0, duration_value_of, interp);
    define_method(&constructor, "from", 1, duration_from, interp);
    define_method(&constructor, "compare", 2, duration_compare, interp);
    install_tag(&proto, "Temporal.Duration", interp);

    constructor
}

/// The ten field getters, each reading one entry of [`Duration::fields`].
///
/// `Duration::fields` returns all ten in specification order, which is what makes these
/// one-liners: the alternative (ten `temporal_rs` accessors) would repeat the sign handling
/// ten times.
macro_rules! duration_getters {
    ($($fn_name:ident => $index:literal, $field:literal;)*) => {
        $(
            #[doc = concat!("`Temporal.Duration.prototype.", $field, "`.")]
            fn $fn_name(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
                let duration = this_duration(interp, &this)?;
                // A **Number**, not a BigInt: `typeof (new Temporal.Duration(1)).years` is
                // `"number"`, and `assertDuration` compares with `assert.sameValue`. Only
                // `epochNanoseconds` is a BigInt, because only it exceeds 2^53.
                Ok(Value::Float(duration.fields()[$index] as f64))
            }
        )*
    };
}

duration_getters! {
    duration_years => 0, "years";
    duration_months => 1, "months";
    duration_weeks => 2, "weeks";
    duration_days => 3, "days";
    duration_hours => 4, "hours";
    duration_minutes => 5, "minutes";
    duration_seconds => 6, "seconds";
    duration_milliseconds => 7, "milliseconds";
    duration_microseconds => 8, "microseconds";
    duration_nanoseconds => 9, "nanoseconds";
}

/// `Temporal.Duration.prototype.blank`.
fn duration_blank(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    Ok(Value::Bool(duration.is_zero()))
}

/// `Temporal.Duration.prototype.sign`.
fn duration_sign(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    Ok(Value::Int(duration.sign()))
}

fn duration_negated(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    new_duration(interp, &duration.negated())
}

fn duration_abs(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    new_duration(interp, &duration.abs())
}

/// The ten fields of a `Temporal.Duration` receiver, in specification order.
fn this_duration_fields(interp: &Interp<'_>, this: &Value) -> JsResult<[i128; 10]> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal.Duration"));
    };
    let Some(Value::Object(array)) = interp.internal_get(object, SLOT_DURATION_FIELDS) else {
        return Err(interp.type_error("not a Temporal.Duration"));
    };
    let Some(elements) = array.array_elements() else {
        return Err(interp.type_error("not a Temporal.Duration"));
    };
    if elements.len() < 10 {
        return Err(interp.type_error("not a Temporal.Duration"));
    }
    let mut fields = [0i128; 10];
    for (slot, value) in fields.iter_mut().zip(elements) {
        *slot = match value {
            Value::Int(small) => i128::from(small),
            Value::Float(large) => large as i128,
            Value::BigInt(big) => big
                .to_i128()
                .ok_or_else(|| interp.type_error("not a Temporal.Duration"))?,
            _ => return Err(interp.type_error("not a Temporal.Duration")),
        };
    }
    Ok(fields)
}

/// Rebuild the `quickjs-intl` value from those fields.
///
/// `Duration::new` re-validates (a mixed-sign bag is a `RangeError`) and recomputes the sign,
/// so the round trip through ten `i128`s is not lossy in any way the JS surface can see.
fn this_duration(interp: &Interp<'_>, this: &Value) -> JsResult<Duration> {
    let fields = this_duration_fields(interp, this)?;
    let narrow =
        |value: i128| -> i64 { value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64 };
    Duration::new(
        narrow(fields[0]),
        narrow(fields[1]),
        narrow(fields[2]),
        narrow(fields[3]),
        narrow(fields[4]),
        narrow(fields[5]),
        narrow(fields[6]),
        narrow(fields[7]),
        fields[8],
        fields[9],
    )
    .map_err(|error| interp.type_error(error.message()))
}

pub(crate) fn new_duration(interp: &mut Interp<'_>, duration: &Duration) -> JsResult<Value> {
    new_duration_from_fields(interp, duration.fields())
}

fn new_duration_from_fields(interp: &mut Interp<'_>, fields: [i128; 10]) -> JsResult<Value> {
    let elements = fields
        .iter()
        .map(|value| {
            // A `Number` per field, exactly like the getters: every field above 2^53 is
            // already imprecise in the specification's own model, and `Duration`'s date
            // fields are bounded by 2^32 anyway.
            match i32::try_from(*value) {
                Ok(small) => Value::Int(small),
                Err(_) => Value::Float(*value as f64),
            }
        })
        .collect();
    let array = interp.box_alloc(interp.try_new_array(elements))?;
    // `new_ctor_instance` honours `new.target.prototype`, which is what makes
    // `class CustomDuration extends Temporal.Duration` an instance of its own class
    // (`subclass.js`); outside a construction it is the intrinsic prototype.
    let proto = prototype_for(interp, SLOT_REALM_DURATION_PROTO);
    let object = match proto {
        Some(proto) => interp.new_ctor_instance(proto)?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(&object, SLOT_DURATION_FIELDS, Value::Object(array));
    Ok(Value::Object(object))
}

fn duration_construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Temporal.Duration is not callable"));
    }
    let years = to_integer_or_zero(interp, &arg(args, 0))?;
    let months = to_integer_or_zero(interp, &arg(args, 1))?;
    let weeks = to_integer_or_zero(interp, &arg(args, 2))?;
    let days = to_integer_or_zero(interp, &arg(args, 3))?;
    let hours = to_integer_or_zero(interp, &arg(args, 4))?;
    let minutes = to_integer_or_zero(interp, &arg(args, 5))?;
    let seconds = to_integer_or_zero(interp, &arg(args, 6))?;
    let milliseconds = to_integer_or_zero(interp, &arg(args, 7))?;
    let microseconds = to_integer_or_zero(interp, &arg(args, 8))?;
    let nanoseconds = to_integer_or_zero(interp, &arg(args, 9))?;
    // §7.5.1: the eight sub-second-or-larger fields are `ToIntegerIfIntegral` and bounded
    // by `2^32` for the date units; `temporal_rs` checks the latter, so the only work here
    // is the narrowing. A value that does not fit an `i64` is far outside every bound and
    // is refused by `Duration::new` anyway, so saturating is enough to keep it total.
    // The eight `i64` fields: an out-of-range value is a `RangeError`, not a saturating
    // clamp — `new Temporal.Duration(2**60)` must throw rather than become `i64::MAX`.
    let narrow = |value: i128| -> JsResult<i64> {
        i64::try_from(value).map_err(|_| interp.range_error("duration field out of range"))
    };
    let duration = Duration::new(
        narrow(years)?,
        narrow(months)?,
        narrow(weeks)?,
        narrow(days)?,
        narrow(hours)?,
        narrow(minutes)?,
        narrow(seconds)?,
        narrow(milliseconds)?,
        microseconds,
        nanoseconds,
    )
    .map_err(|error| throw(interp, error))?;
    new_duration(interp, &duration)
}

/// `ToIntegerIfIntegral`: a finite integral Number, or a `RangeError`.
///
/// Truncation would be wrong here: `add({ hours: 1.5 })` is a `RangeError`
/// (`non-integer-throws-rangeerror.js` runs all ten fields through both signs of it), and
/// only *rounding options* truncate.
pub(crate) fn to_integer_or_zero(interp: &mut Interp<'_>, value: &Value) -> JsResult<i128> {
    if matches!(value, Value::Undefined) {
        return Ok(0);
    }
    let number = interp.to_js_number(value)?;
    if !number.is_finite() {
        return Err(interp.range_error("duration fields must be finite"));
    }
    if number.fract() != 0.0 {
        return Err(interp.range_error("duration fields must be integers"));
    }
    // No magnitude cap here: `nanoseconds` and `microseconds` are `i128` fields and
    // `minimum-maximum-instant.js` adds `1.7e22` nanoseconds to the minimum instant, which
    // is a perfectly legal *duration* whose *result* is at the limit. Each field's own bound
    // is `temporal_rs`'s to enforce.
    Ok(number as i128)
}

/// `ToTemporalDuration`: an existing `Temporal.Duration`, an ISO string, or a fields bag.
///
/// The order matters: an object that *is* a `Duration` is taken as-is, and only then is it
/// treated as a fields bag. `argument-object-tostring.js` asserts that a bag with a
/// `toString` is never sent through it.
pub(crate) fn to_temporal_duration(interp: &mut Interp<'_>, value: &Value) -> JsResult<Duration> {
    to_temporal_duration_with(interp, value, true)
}

/// `ToTemporalDuration`, with the calendar field questions spelled out.
///
/// `convert_date_fields` is the difference between `Instant.prototype.add` and
/// `PlainDate.prototype.add`: `ToTemporalDurationRecord` `Get`s the four date fields in both,
/// but `Instant`'s arithmetic has no calendar to convert them in, so their `valueOf` is never
/// called (`Instant/prototype/add/order-of-operations.js` records exactly that asymmetry) —
/// while `PlainDate`'s does convert all ten, and so does `Duration.from`
/// (`from/infinity-throws-rangeerror.js` runs all ten fields through `Infinity`).
pub(crate) fn to_temporal_duration_with(
    interp: &mut Interp<'_>,
    value: &Value,
    convert_date_fields: bool,
) -> JsResult<Duration> {
    if let Value::Object(object) = value
        && interp.internal_get(object, SLOT_DURATION_FIELDS).is_some()
    {
        return this_duration(interp, value);
    }
    if let Value::String(text) = value {
        return Duration::from_str(&text.to_string_lossy()).map_err(|error| throw(interp, error));
    }
    let Value::Object(object) = value else {
        return Err(interp.type_error("duration must be an object, a string or a Duration"));
    };
    // A fields bag. The singular and plural spellings are both accepted, and only the
    // `*s` form is listed by the reference's own error messages.
    let mut partial = temporal::types::PartialDuration::default();
    // **Alphabetical**, which is the order `GetDifferenceSettings` and
    // `ToTemporalDurationRecord` read them in, and the order
    // `add/order-of-operations.js` records. The nine fields it names with a `valueOf` are the
    // six time ones: the date fields are only *read* here, because `Instant` arithmetic has
    // no calendar to convert them in and the `RangeError` about them comes later.
    let pairs: [(&str, bool); 10] = [
        ("days", false),
        ("hours", true),
        ("microseconds", true),
        ("milliseconds", true),
        ("minutes", true),
        ("months", false),
        ("nanoseconds", true),
        ("seconds", true),
        ("weeks", false),
        ("years", false),
    ];
    let mut any = false;
    for (plural, is_time) in pairs {
        let value = interp
            .get_property(object, plural)?
            .unwrap_or(Value::Undefined);
        if matches!(value, Value::Undefined) {
            continue;
        }
        any = true;
        // A date field is `Get` only on the `Instant` path: converting it would call
        // `valueOf`, and the test records that it is not called.
        let number = if is_time || convert_date_fields {
            to_integer_or_zero(interp, &value)?
        } else {
            match value {
                Value::Int(small) => i128::from(small),
                Value::Float(large) => large as i128,
                Value::BigInt(big) => big
                    .to_i128()
                    .ok_or_else(|| interp.range_error("duration field out of range"))?,
                _ => 0,
            }
        };
        match plural {
            "years" => partial.years = Some(number as i64),
            "months" => partial.months = Some(number as i64),
            "weeks" => partial.weeks = Some(number as i64),
            "days" => partial.days = Some(number as i64),
            "hours" => partial.hours = Some(number as i64),
            "minutes" => partial.minutes = Some(number as i64),
            "seconds" => partial.seconds = Some(number as i64),
            "milliseconds" => partial.milliseconds = Some(number as i64),
            "microseconds" => partial.microseconds = Some(number),
            _ => partial.nanoseconds = Some(number),
        }
    }
    if !any {
        return Err(interp.type_error("duration must have at least one field"));
    }
    Duration::from_partial(partial).map_err(|error| throw(interp, error))
}

fn duration_from(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = to_temporal_duration(interp, &arg(args, 0))?;
    new_duration(interp, &duration)
}

fn duration_to_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let options = read_duration_to_string(interp, &arg(args, 0))?;
    let text = duration
        .to_iso_string_with(options)
        .map_err(|error| throw(interp, error))?;
    interp.box_alloc(interp.try_string(text))
}

/// `Temporal.Duration.prototype.toString(options)`: `fractionalSecondDigits`, `roundingMode`,
/// `smallestUnit`, in that order, with the unit group being the sub-second units plus
/// `second` — `smallestunit-invalid-string.js` lists `hour` and `minute` among the
/// `RangeError`s, and `smallestunit-valid-units.js` the four that are accepted.
fn read_duration_to_string(interp: &mut Interp<'_>, raw: &Value) -> JsResult<ToStringOptions> {
    let holder = get_options_object(interp, raw)?;
    let fractional = get_option(interp, &holder, "fractionalSecondDigits")?;
    let fractional_second_digits = match &fractional {
        Value::Undefined => None,
        Value::Int(_) | Value::Float(_) => {
            let number = interp.to_js_number(&fractional)?;
            Some(
                FractionalSecondDigits::from_number(number)
                    .map_err(|error| throw(interp, error))?,
            )
        }
        _ => {
            let text = interp.to_string_strict(&fractional)?;
            if text == "auto" {
                Some(FractionalSecondDigits::Auto)
            } else {
                return Err(interp.range_error("invalid fractionalSecondDigits"));
            }
        }
    };
    let rounding_mode = match get_option(interp, &holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };
    // Read, then validated after — `order-of-operations.js` records the `get` even when the
    // unit is one this method refuses.
    let smallest = match get_option(interp, &holder, "smallestUnit")? {
        Value::Undefined => None,
        value => Some((interp.to_string_strict(&value)?, ())),
    };
    let smallest_unit = match smallest {
        None => None,
        Some((text, ())) => {
            let unit = temporal::options::parse_unit(&text)
                .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?;
            if !matches!(
                unit,
                temporal::types::Unit::Second
                    | temporal::types::Unit::Millisecond
                    | temporal::types::Unit::Microsecond
                    | temporal::types::Unit::Nanosecond
            ) {
                return Err(interp.range_error(format!(
                    "{text:?} is not a valid smallestUnit for Temporal.Duration"
                )));
            }
            Some(unit)
        }
    };
    Ok(ToStringOptions {
        fractional_second_digits,
        rounding_mode,
        smallest_unit,
    })
}

/// `toJSON` is `toString()` with no options, so it ignores its argument entirely.
fn duration_to_json(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let text = duration
        .to_iso_string()
        .map_err(|error| throw(interp, error))?;
    interp.box_alloc(interp.try_string(text))
}

/// `Temporal.Duration.prototype.toLocaleString`.
///
/// The Temporal proposal routes it through `Intl.DurationFormat` with the same arguments, so
/// `returns-same-results-as-DurationFormat.js` compares the two entry points directly. With
/// the `intl` feature off there is no `DurationFormat` to build, and the answer falls back to
/// `toString()`'s ISO string.
fn duration_to_locale_string(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let _ = this_duration(interp, &this)?;
    #[cfg(feature = "intl")]
    {
        crate::builtins::intl::format_duration_for_to_locale_string(
            interp,
            this,
            arg(args, 0),
            arg(args, 1),
        )
    }
    #[cfg(not(feature = "intl"))]
    {
        let _ = args;
        duration_to_json(interp, this, &[])
    }
}

fn duration_value_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    this_duration(interp, &this)?;
    Err(interp.type_error("Temporal.Duration cannot be converted to a primitive value"))
}

fn duration_compare(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let one = to_temporal_duration(interp, &arg(args, 0))?;
    let two = to_temporal_duration(interp, &arg(args, 1))?;
    // Both durations are converted **before** the options object is looked at:
    // `compare/order-of-operations.js` asserts that a `null` options argument is a
    // `TypeError` raised after the ten fields of each side have been `get`/`valueOf`ed.
    let options = get_options_object(interp, &arg(args, 2))?;
    let relative_to = read_relative_to(interp, &options)?;
    let ordering = one
        .compare_relative_to(&two, relative_to)
        .map_err(|error| throw(interp, error))?;
    Ok(Value::Int(ordering))
}

/// `Temporal.Duration.prototype.round(roundTo)`.
///
/// `roundTo` is required, a string is the `smallestUnit` shorthand, and the read order is
/// alphabetical: `largestUnit`, `relativeTo`, `roundingIncrement`, `roundingMode`,
/// `smallestUnit` (`round/order-of-operations.js`).
fn duration_round(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let raw = arg(args, 0);
    let holder = match &raw {
        Value::Undefined => return Err(interp.type_error("round() needs an argument")),
        Value::String(text) => {
            let options = interp.box_alloc(interp.try_new_object(None))?;
            let unit = interp.box_alloc(interp.try_string(text.to_string_lossy().into_owned()))?;
            options.define("smallestUnit", Property::with_attributes(unit, true, true));
            Some(options)
        }
        other => get_options_object(interp, other)?,
    };
    let largest_unit = match get_option(interp, &holder, "largestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    let relative_to = read_relative_to(interp, &holder)?;
    let increment = match get_option(interp, &holder, "roundingIncrement")? {
        Value::Undefined => None,
        value => {
            let number = interp.to_js_number(&value)?;
            Some(
                temporal::types::RoundingIncrement::try_from(number)
                    .map_err(|error| throw(interp, error.into()))?,
            )
        }
    };
    let rounding_mode = match get_option(interp, &holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
                    interp.range_error(format!("{text:?} is not a valid rounding mode"))
                })?,
            )
        }
    };
    let smallest_unit = match get_option(interp, &holder, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    let mut options = temporal::types::RoundingOptions::default();
    options.largest_unit = largest_unit;
    options.smallest_unit = smallest_unit;
    options.rounding_mode = rounding_mode;
    options.increment = increment;
    let rounded = duration
        .round(options, relative_to)
        .map_err(|error| throw(interp, error))?;
    new_duration(interp, &rounded)
}

/// `Temporal.Duration.prototype.with(temporalDurationLike)`: the bag's defined fields
/// replace the receiver's, and the result must still be a valid duration.
fn duration_with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let raw = arg(args, 0);
    let Value::Object(object) = &raw else {
        return Err(interp.type_error("with() needs a fields object"));
    };
    // The ten fields in alphabetical order, each `get`-then-`valueOf`, with the receiver's
    // value standing in for a field that is absent or `undefined`
    // (`with/copy-properties-not-undefined.js`).
    let mut fields = duration.fields();
    let order: [(&str, usize); 10] = [
        ("days", 3),
        ("hours", 4),
        ("microseconds", 8),
        ("milliseconds", 7),
        ("minutes", 5),
        ("months", 1),
        ("nanoseconds", 9),
        ("seconds", 6),
        ("weeks", 2),
        ("years", 0),
    ];
    let mut any = false;
    for (name, index) in order {
        let value = interp
            .get_property(object, name)?
            .unwrap_or(Value::Undefined);
        if matches!(value, Value::Undefined) {
            continue;
        }
        any = true;
        fields[index] = to_integer_or_zero(interp, &value)?;
    }
    if !any {
        return Err(interp.type_error("with() needs at least one field"));
    }
    let narrow = |value: i128| -> JsResult<i64> {
        i64::try_from(value).map_err(|_| interp.range_error("duration field out of range"))
    };
    let merged = Duration::new(
        narrow(fields[0])?,
        narrow(fields[1])?,
        narrow(fields[2])?,
        narrow(fields[3])?,
        narrow(fields[4])?,
        narrow(fields[5])?,
        narrow(fields[6])?,
        narrow(fields[7])?,
        fields[8],
        fields[9],
    )
    .map_err(|error| throw(interp, error))?;
    new_duration(interp, &merged)
}

/// `Temporal.Duration.prototype.add`.
///
/// The two duration arguments are `QuickJS`-style bags or strings, not `Duration`s: the
/// reference converts with `ToTemporalDuration`, which accepts all three forms.
fn duration_add(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let other = to_temporal_duration(interp, &arg(args, 0))?;
    let sum = duration.add(&other).map_err(|error| throw(interp, error))?;
    new_duration(interp, &sum)
}

/// `Temporal.Duration.prototype.subtract`.
fn duration_subtract(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let other = to_temporal_duration(interp, &arg(args, 0))?;
    let difference = duration
        .subtract(&other)
        .map_err(|error| throw(interp, error))?;
    new_duration(interp, &difference)
}

/// `Temporal.Duration.prototype.total({ unit, relativeTo })`.
fn duration_total(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let raw = arg(args, 0);
    // `total` takes a **string** as the `unit` shorthand (`max.js` calls `d.total("seconds")`),
    // and `undefined` is a `TypeError` (`total/options-undefined.js`).
    let options = match &raw {
        Value::Undefined => return Err(interp.type_error("options is required for total()")),
        Value::String(text) => {
            let object = interp.box_alloc(interp.try_new_object(None))?;
            let unit = interp.box_alloc(interp.try_string(text.to_string_lossy().into_owned()))?;
            object.define("unit", Property::with_attributes(unit, true, true));
            Some(object)
        }
        other => get_options_object(interp, other)?,
    };
    // `relativeTo` is read before `unit` — alphabetical, and `total/order-of-operations.js`
    // records exactly that pair.
    let relative_to = read_relative_to(interp, &options)?;
    let unit = match get_option(interp, &options, "unit")? {
        Value::Undefined => {
            return Err(
                interp.range_error("unit is required for Temporal.Duration.prototype.total")
            );
        }
        value => {
            let text = interp.to_string_strict(&value)?;
            temporal::options::parse_unit(&text)
                .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?
        }
    };
    if matches!(unit, temporal::types::Unit::Auto) {
        return Err(interp.range_error("unit is required for Temporal.Duration.prototype.total"));
    }
    let total = duration
        .total_relative_to(unit, relative_to)
        .map_err(|error| throw(interp, error))?;
    Ok(Value::Float(total))
}

/// `GetTemporalRelativeToOption` (§`ToRelativeTemporalObject`): the start point a
/// calendar-bearing duration needs.
///
/// Three shapes, in the reference's order:
///
/// - a `Temporal` value: `PlainDate` and `PlainDateTime` are a **plain** relative-to (the
///   date part of the latter), `ZonedDateTime` a zoned one — read from the slots, never
///   through a getter (`total/order-of-operations.js` defines ten throwing getters on a
///   `PlainDate` to prove it);
/// - a property bag: the same fields a `ZonedDateTime` bag has, with `timeZone` *optional* —
///   present means zoned, absent means plain. It is `constrain`ed either way, so
///   `{year: 2020, month: 2, day: 30}` is the 29th;
/// - a **string**: a bracketed zone makes it zoned, a bare offset does not
///   (`relativeto-string.js` calls `2019-11-01T00:00-07:00` a "plain relativeTo").
fn read_relative_to(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
) -> JsResult<Option<quickjs_intl::temporal::RelativeTo>> {
    use quickjs_intl::temporal::RelativeTo;
    let value = get_option(interp, options, "relativeTo")?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    if let Value::Object(object) = &value {
        // A `ZonedDateTime` first: it is the one type whose own slots are the answer.
        if zoned::is_zoned(interp, &value) {
            return Ok(Some(RelativeTo::ZonedDateTime(zoned::zoned_of(
                interp, &value,
            )?)));
        }
        // `PlainDate` / `PlainDateTime`: the date part, calendar preserved.
        if let Some((fields, name)) = plain::relative_parts(interp, &value)? {
            let calendar = quickjs_intl::temporal::plain::calendar_like(&name)
                .map_err(|error| throw(interp, error))?;
            let date = quickjs_intl::temporal::PlainDate::from_iso_fields(fields, calendar)
                .map_err(|error| throw(interp, error))?;
            return Ok(Some(RelativeTo::PlainDate(date)));
        }
        // Otherwise a property bag.
        let calendar_value = interp
            .get_property(object, "calendar")?
            .unwrap_or(Value::Undefined);
        let calendar = plain::to_bag_calendar(interp, &calendar_value)?;
        let bag = zoned::read_zoned_bag(interp, object, &calendar, zoned::BagMode::From)?;
        let calendar_value = quickjs_intl::temporal::plain::calendar_like(&calendar)
            .map_err(|error| throw(interp, error))?;
        let fields = quickjs_intl::temporal::zoned::ZonedFieldsInput {
            calendar_fields: bag.fields.calendar_fields(interp)?,
            time: zoned::partial_time_of(&bag.fields.time),
            offset: bag.offset,
        };
        let Some(time_zone) = bag.time_zone else {
            // Plain: `CalendarDateFromFields(calendar, fields, constrain)`.
            let date = quickjs_intl::temporal::PlainDate::from_partial(
                fields.calendar_fields,
                calendar_value,
                Some(temporal::types::Overflow::Constrain),
            )
            .map_err(|error| throw(interp, error))?;
            return Ok(Some(RelativeTo::PlainDate(date)));
        };
        let zoned = quickjs_intl::temporal::ZonedDateTime::from_partial(
            calendar_value,
            Some(time_zone),
            fields,
            Some(temporal::types::Overflow::Constrain),
            Some(quickjs_intl::temporal::types::Disambiguation::Compatible),
            Some(quickjs_intl::temporal::types::OffsetDisambiguation::Reject),
        )
        .map_err(|error| throw(interp, error))?;
        return Ok(Some(RelativeTo::ZonedDateTime(zoned)));
    }
    if let Value::String(text) = &value {
        let text = text.to_string_lossy().into_owned();
        return quickjs_intl::temporal::relative_to_from_str(&text)
            .map(Some)
            .map_err(|error| throw(interp, error));
    }
    Err(interp.type_error("relativeTo must be a string, a Temporal value or an object"))
}

// ---------------------------------------------------------------------------
// Temporal.Now
// ---------------------------------------------------------------------------

fn install_now(
    interp: &mut Interp<'_>,
    _temporal: &Gc<JsObject>,
    object_proto: &Gc<JsObject>,
) -> Gc<JsObject> {
    let now = interp.new_object(Some(object_proto.clone()));
    install_tag(&now, "Temporal.Now", interp);
    define_method(&now, "instant", 0, now_instant, interp);
    define_method(&now, "plainDateISO", 0, now_plain_date_iso, interp);
    define_method(&now, "plainDateTimeISO", 0, now_plain_date_time_iso, interp);
    define_method(&now, "plainTimeISO", 0, now_plain_time_iso, interp);
    define_method(&now, "zonedDateTimeISO", 0, now_zoned_date_time_iso, interp);
    define_method(&now, "timeZoneId", 0, now_time_zone_id, interp);
    now
}

/// `ToTemporalTimeZoneIdentifier` for the `Now` methods: `undefined` means the system zone,
/// and anything else goes through `ToString` then the zone grammar.
fn now_time_zone(
    interp: &mut Interp<'_>,
    value: &Value,
) -> JsResult<Option<temporal::types::TimeZone>> {
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    // One conversion, shared with `Instant.prototype.toString`'s `timeZone` option:
    // `Now.plainDateISO(null)` and `toString({timeZone: null})` must refuse the same set.
    to_time_zone(interp, value).map(Some)
}

fn now_instant(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    let instant = Now::instant().map_err(|error| throw(interp, error))?;
    new_instant(interp, instant.epoch_nanoseconds())
}

fn now_time_zone_id(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    interp.box_alloc(interp.try_string(Now::time_zone_id()))
}

fn now_plain_date_iso(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    plain::new_for_now(interp, plain::Kind::Date, fields)
}

fn now_plain_date_time_iso(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    plain::new_for_now(interp, plain::Kind::DateTime, fields)
}

fn now_plain_time_iso(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    plain::new_for_now(interp, plain::Kind::Time, fields)
}

fn now_zoned_date_time_iso(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let zoned = Now::zoned_iso(zone).map_err(|error| throw(interp, error))?;
    zoned::new_zoned(interp, &zoned)
}

// The five `Plain*` types live in their own module: phase B is 2,000 cases of argument
// conversion and field reading, and the phase-A file was already 1,700 lines of `Instant`
// and `Duration` before it. See `plain.rs`.
