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

use js_gc::Gc;
use quickjs_intl::temporal::{self, Duration, Instant, IsoFields, Now, TemporalError, ZonedFields};
use quickjs_intl::temporal::{FractionalSecondDigits, ToStringOptions};

use crate::builtins::{arg, define_method, install_tag};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, NativeFn, Property};
use crate::value::Value;

/// `[[InitializedTemporalInstant]]`'s payload: the epoch nanoseconds as a `BigInt`.
const SLOT_EPOCH_NS: &str = "_temporal_instant_epoch_ns";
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
const SLOT_REALM_PLAIN_DATE_PROTO: &str = "_temporal_plain_date_proto";
/// `%Temporal.PlainTime.prototype%`.
const SLOT_REALM_PLAIN_TIME_PROTO: &str = "_temporal_plain_time_proto";
/// `%Temporal.PlainDateTime.prototype%`.
const SLOT_REALM_PLAIN_DATE_TIME_PROTO: &str = "_temporal_plain_date_time_proto";
/// `%Temporal.PlainYearMonth.prototype%`.
const SLOT_REALM_PLAIN_YEAR_MONTH_PROTO: &str = "_temporal_plain_year_month_proto";
/// `%Temporal.PlainMonthDay.prototype%`.
const SLOT_REALM_PLAIN_MONTH_DAY_PROTO: &str = "_temporal_plain_month_day_proto";
/// A `PlainDate`/`PlainDateTime`'s ISO fields, as a nine-element `Number` array.
const SLOT_ISO_FIELDS: &str = "_temporal_iso_fields";
/// `%Temporal.ZonedDateTime.prototype%`.
const SLOT_REALM_ZONED_DATE_TIME_PROTO: &str = "_temporal_zoned_date_time_proto";
/// A `ZonedDateTime`'s `[[TimeZone]]`, as a string.
const SLOT_TIME_ZONE: &str = "_temporal_time_zone";
/// A `ZonedDateTime`'s offset from UTC, in nanoseconds, as a `Number`.
const SLOT_OFFSET_NANOSECONDS: &str = "_temporal_offset_nanoseconds";
/// A `ZonedDateTime`'s `[[EpochNanoseconds]]`, as a `BigInt`.
const SLOT_ZONED_EPOCH_NS: &str = "_temporal_zoned_epoch_ns";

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
    let plain_date_constructor = install_plain(interp, object_proto, PLAIN_DATE);
    let plain_time_constructor = install_plain(interp, object_proto, PLAIN_TIME);
    let plain_date_time_constructor = install_plain(interp, object_proto, PLAIN_DATE_TIME);
    let zoned_constructor = install_zoned(interp, object_proto);
    // `PlainYearMonth` and `PlainMonthDay` are phase B. They are installed as *constructors
    // that refuse* rather than left out, because `Temporal/getOwnPropertyNames.js` requires
    // all nine names to be present: a namespace missing two of them is a namespace whose
    // shape is wrong, which is a different failure from a type whose behaviour is missing.
    let plain_year_month_constructor = install_plain(interp, object_proto, PLAIN_YEAR_MONTH);
    let plain_month_day_constructor = install_plain(interp, object_proto, PLAIN_MONTH_DAY);

    for (name, value) in [
        ("Instant", Value::Object(instant_constructor)),
        ("Duration", Value::Object(duration_constructor)),
        ("PlainDate", Value::Object(plain_date_constructor)),
        ("PlainTime", Value::Object(plain_time_constructor)),
        ("PlainDateTime", Value::Object(plain_date_time_constructor)),
        (
            "PlainYearMonth",
            Value::Object(plain_year_month_constructor),
        ),
        ("PlainMonthDay", Value::Object(plain_month_day_constructor)),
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
        None => interp.new_object(None),
    };
    interp.internal_set(&object, SLOT_EPOCH_NS, interp.bigint_from_i128(nanoseconds));
    Ok(Value::Object(object))
}

/// `ToBigInt` followed by the engine's `i128` view of it.
///
/// `ToBigInt` (not `BigInt(value)`) is what the constructor and every `epochNanoseconds`
/// setter use: a Number is a `TypeError` there, and a string is parsed as a BigInt literal
/// — including the `SyntaxError` a malformed one raises.
fn to_bigint_i128(interp: &mut Interp<'_>, value: &Value) -> JsResult<i128> {
    let big = crate::builtins::bigint::to_bigint(interp, value)?;
    big.to_i128()
        .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"))
}

/// `Object.getPrototypeOf`-free access to a realm-held prototype.
fn prototype_for(interp: &Interp<'_>, slot: &'static str) -> Option<Gc<JsObject>> {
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
fn new_instant(interp: &mut Interp<'_>, nanoseconds: i128) -> JsResult<Value> {
    let proto = prototype_for(interp, SLOT_REALM_INSTANT_PROTO);
    let object = match proto {
        Some(proto) => interp.new_object(Some(proto)),
        None => interp.new_object(None),
    };
    interp.internal_set(&object, SLOT_EPOCH_NS, interp.bigint_from_i128(nanoseconds));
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
    Ok(interp.bigint_from_i128(nanoseconds))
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
    Ok(interp.string(text))
}

fn instant_to_locale_string(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let _ = interp;
    Err(interp
        .type_error("Temporal.Instant.prototype.toLocaleString needs Intl, which is not installed"))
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
    new_zoned(interp, &zoned)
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
fn get_options_object(interp: &mut Interp<'_>, value: &Value) -> JsResult<Option<Gc<JsObject>>> {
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
fn get_option(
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
fn read_to_string_options(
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
/// A **string** (or an object that converts to one) naming a zone or offset, and nothing
/// else: the reference answers `TypeError: timeZone must be a string` for `1`, `true` and
/// `{}`, and `RangeError` only for a string that does not parse. `ToString`-then-parse would
/// accept `1` as `"+01:00"`… except it does not — `"1"` is not an offset either — but it
/// *would* accept `"UTC"`-shaped objects and the difference shows up on
/// `timezone-wrong-type.js`'s number cases.
fn to_time_zone(interp: &mut Interp<'_>, value: &Value) -> JsResult<temporal::types::TimeZone> {
    // A **String**, and nothing else: the reference answers `TypeError: timeZone must be a
    // string` for `null`, `true`, `1`, `1n` and for a plain object or a `Duration`. (A
    // `ZonedDateTime` is the one object form, and that is phase D.) The spec's `ToString`
    // would have accepted `{}` as `"[object Object]"` and answered `RangeError`; the
    // reference does not, and `timezone-wrong-type.js` lists `{}` under the `TypeError`
    // group.
    let Value::String(_) = value else {
        // A Symbol still has to be refused as "cannot convert", not as "wrong type", because
        // `to_string_strict` says so — but both are `TypeError`, so the distinction is only
        // in the message.
        return Err(interp.type_error("timeZone must be a string"));
    };
    let text = interp.to_string_strict(value)?;
    temporal::types::TimeZone::try_from_str(&text)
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
    Ok(interp.string(text))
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
            let bag = interp.new_object(None);
            bag.define(
                "smallestUnit",
                Property::with_attributes(interp.string(text), true, true),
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
fn read_rounding_options(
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
    let duration = to_temporal_duration(interp, &arg(args, 0))?;
    let instant = to_rs_instant(interp, nanoseconds)?;
    let result = instant
        .add(&duration)
        .map_err(|error| throw(interp, error))?;
    new_instant(interp, result.epoch_nanoseconds())
}

fn instant_subtract(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let nanoseconds = this_instant(interp, &this)?;
    let duration = to_temporal_duration(interp, &arg(args, 0))?;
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
    define_method(&proto, "toString", 0, duration_to_string, interp);
    define_method(&proto, "toJSON", 0, duration_to_string, interp);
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

fn new_duration(interp: &mut Interp<'_>, duration: &Duration) -> JsResult<Value> {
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
    let array = interp.new_array(elements);
    let proto = prototype_for(interp, SLOT_REALM_DURATION_PROTO);
    let object = match proto {
        Some(proto) => interp.new_object(Some(proto)),
        None => interp.new_object(None),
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
fn to_integer_or_zero(interp: &mut Interp<'_>, value: &Value) -> JsResult<i128> {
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
fn to_temporal_duration(interp: &mut Interp<'_>, value: &Value) -> JsResult<Duration> {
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
        // A date field is `Get` only: converting it would call `valueOf`, and the test
        // records that it is not called.
        let number = if is_time {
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

fn duration_to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let text = duration
        .to_iso_string()
        .map_err(|error| throw(interp, error))?;
    Ok(interp.string(text))
}

fn duration_value_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    this_duration(interp, &this)?;
    Err(interp.type_error("Temporal.Duration cannot be converted to a primitive value"))
}

fn duration_compare(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let one = to_temporal_duration(interp, &arg(args, 0))?;
    let two = to_temporal_duration(interp, &arg(args, 1))?;
    // `relativeTo` (the third argument) is read by `temporal_rs` only when a duration has
    // calendar fields; phase A's callers never do, and phase B passes it through.
    let ordering = one.compare(&two).map_err(|error| throw(interp, error))?;
    Ok(Value::Int(ordering))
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

/// `Temporal.Duration.prototype.total({ unit })`.
fn duration_total(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let duration = this_duration(interp, &this)?;
    let raw = arg(args, 0);
    if matches!(raw, Value::Undefined) {
        return Err(interp.type_error("options is required for total()"));
    }
    let options = get_options_object(interp, &raw)?;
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
    let total = duration.total(unit).map_err(|error| throw(interp, error))?;
    Ok(Value::Float(total))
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
    Ok(interp.string(Now::time_zone_id()))
}

fn now_plain_date_iso(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    new_plain(interp, PLAIN_DATE, fields)
}

fn now_plain_date_time_iso(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    new_plain(interp, PLAIN_DATE_TIME, fields)
}

fn now_plain_time_iso(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let fields = Now::iso_fields(zone).map_err(|error| throw(interp, error))?;
    new_plain(interp, PLAIN_TIME, fields)
}

fn now_zoned_date_time_iso(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let zone = now_time_zone(interp, &arg(args, 0))?;
    let zoned = Now::zoned_iso(zone).map_err(|error| throw(interp, error))?;
    new_zoned(interp, &zoned)
}

// The three `Plain*` types are phase B, but `Temporal.Now` has to hand one back or its own
// 66 cases cannot be measured: `Now/plainDateISO/return-value.js` is `instanceof
// Temporal.PlainDate` plus `calendarId`, which is the smallest possible surface and is what
// this section provides. Phase B adds the constructors' argument handling, every arithmetic
// method, and the rest of the prototype.
//
// What is here is deliberately the *minimum*: an instance is its nine ISO fields plus the
// calendar tag `"iso8601"`, and the prototype carries the accessors those fields imply and
// nothing else. A stub that threw would make 15 `Now` cases fail for a reason unrelated to
// `Now`.

/// Which of the three ISO-calendar types a shared helper is building.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlainKind {
    /// The constructor's `name` and the `[object …]` tag.
    name: &'static str,
    /// The realm slot holding the prototype.
    proto_slot: &'static str,
    /// The first and last of the nine fields this type exposes.
    first_field: usize,
    last_field: usize,
}

/// `Temporal.PlainDate`.
const PLAIN_DATE: PlainKind = PlainKind {
    name: "PlainDate",
    proto_slot: SLOT_REALM_PLAIN_DATE_PROTO,
    first_field: 0,
    last_field: 2,
};

/// `Temporal.PlainTime`.
const PLAIN_TIME: PlainKind = PlainKind {
    name: "PlainTime",
    proto_slot: SLOT_REALM_PLAIN_TIME_PROTO,
    first_field: 3,
    last_field: 8,
};

/// `Temporal.PlainYearMonth` — the year and month fields only.
const PLAIN_YEAR_MONTH: PlainKind = PlainKind {
    name: "PlainYearMonth",
    proto_slot: SLOT_REALM_PLAIN_YEAR_MONTH_PROTO,
    first_field: 0,
    last_field: 1,
};

/// `Temporal.PlainMonthDay` — the month and day fields only.
const PLAIN_MONTH_DAY: PlainKind = PlainKind {
    name: "PlainMonthDay",
    proto_slot: SLOT_REALM_PLAIN_MONTH_DAY_PROTO,
    first_field: 1,
    last_field: 2,
};

/// `Temporal.PlainDateTime`.
const PLAIN_DATE_TIME: PlainKind = PlainKind {
    name: "PlainDateTime",
    proto_slot: SLOT_REALM_PLAIN_DATE_TIME_PROTO,
    first_field: 0,
    last_field: 8,
};

/// The nine field names in [`IsoFields`] order, with the accessor that reads each.
///
/// The `calendarId` getter is not one of the nine: it is a constant of the ISO calendar and
/// is installed separately, because a `PlainDate` and a `PlainDateTime` both answer
/// `"iso8601"` and the string is the whole of what `Now`'s tests check about the calendar.
const PLAIN_ACCESSORS: [(&str, &str, NativeFn); 9] = [
    ("year", "get year", plain_year),
    ("month", "get month", plain_month),
    ("day", "get day", plain_day),
    ("hour", "get hour", plain_hour),
    ("minute", "get minute", plain_minute),
    ("second", "get second", plain_second),
    ("millisecond", "get millisecond", plain_millisecond),
    ("microsecond", "get microsecond", plain_microsecond),
    ("nanosecond", "get nanosecond", plain_nanosecond),
];

/// Install one `Plain*` constructor plus its prototype.
fn install_plain(
    interp: &mut Interp<'_>,
    object_proto: &Gc<JsObject>,
    kind: PlainKind,
) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp
        .realm
        .internal_slots
        .borrow_mut()
        .insert(kind.proto_slot, Value::Object(proto.clone()));

    // §Temporal.PlainDate's `length` is 3, `PlainTime`'s is 0, `PlainDateTime`'s is 3. Only
    // the constructor *name* and the `instanceof` identity are asserted by phase A's cases,
    // so the lengths follow the specification rather than being left at 0.
    let length = match kind.name {
        "PlainDateTime" => 3,
        "PlainDate" => 3,
        _ => 0,
    };
    let constructor = interp.new_native_constructor(kind.name, length, plain_construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    for (name, getter_name, getter_fn) in PLAIN_ACCESSORS {
        let getter = interp.new_native(getter_name, 0, getter_fn);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }
    let calendar_getter = interp.new_native("get calendarId", 0, plain_calendar_id);
    proto.define(
        "calendarId",
        Property::accessor_with(Some(Value::Object(calendar_getter)), None, false),
    );

    install_tag(&proto, &format!("Temporal.{}", kind.name), interp);
    constructor
}

/// The shared `[[Construct]]` of all three types. Phase B replaces it.
fn plain_construct(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("this Temporal type is not callable"));
    }
    // Building one from arguments is phase B's; `Temporal.Now` is the only producer in phase
    // A, and a constructor that quietly accepted a partial argument list would be a wrong
    // answer where an honest refusal is a missing feature.
    Err(interp.type_error("constructing this Temporal type is phase B; use Temporal.Now"))
}

/// One `Plain*` instance, from the nine ISO fields and the kind that owns it.
fn new_plain(interp: &mut Interp<'_>, kind: PlainKind, fields: IsoFields) -> JsResult<Value> {
    let elements: Vec<Value> = [
        i32::from(fields.year),
        i32::from(fields.month),
        i32::from(fields.day),
        i32::from(fields.hour),
        i32::from(fields.minute),
        i32::from(fields.second),
        i32::from(fields.millisecond),
        i32::from(fields.microsecond),
        i32::from(fields.nanosecond),
    ]
    .into_iter()
    .map(Value::Int)
    .collect();
    let array = interp.new_array(elements);
    let proto = prototype_for(interp, kind.proto_slot);
    let object = match proto {
        Some(proto) => interp.new_object(Some(proto)),
        None => interp.new_object(None),
    };
    interp.internal_set(&object, SLOT_ISO_FIELDS, Value::Object(array));
    Ok(Value::Object(object))
}

/// Which field of [`IsoFields`] a `Plain*` accessor reads.
///
/// Recovered from the running function's `name` for the same reason the `Duration` getters
/// are ten separate functions — except that here the *field index* is the only difference,
/// so nine distinct `fn`s are generated by a macro below and each one names its own index.
fn plain_field(interp: &Interp<'_>, this: &Value, index: usize) -> JsResult<Value> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let Some(Value::Object(array)) = interp.internal_get(object, SLOT_ISO_FIELDS) else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let Some(elements) = array.array_elements() else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    match elements.get(index) {
        Some(Value::Int(value)) => Ok(Value::Int(*value)),
        Some(Value::Float(value)) => Ok(Value::Float(*value)),
        _ => Err(interp.type_error("not a Temporal plain type")),
    }
}

macro_rules! plain_getters {
    ($($fn_name:ident => $index:literal;)*) => {
        $(
            fn $fn_name(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
                plain_field(interp, &this, $index)
            }
        )*
    };
}

plain_getters! {
    plain_year => 0;
    plain_month => 1;
    plain_day => 2;
    plain_hour => 3;
    plain_minute => 4;
    plain_second => 5;
    plain_millisecond => 6;
    plain_microsecond => 7;
    plain_nanosecond => 8;
}

fn plain_calendar_id(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Value::Object(object) = &this else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    if interp.internal_get(object, SLOT_ISO_FIELDS).is_none() {
        return Err(interp.type_error("not a Temporal plain type"));
    }
    Ok(interp.string("iso8601"))
}

// ---------------------------------------------------------------------------
// Temporal.ZonedDateTime (the minimum `toZonedDateTimeISO` and `Now` need)
// ---------------------------------------------------------------------------

/// `%Temporal.ZonedDateTime.prototype%` and its constructor, carrying only what an
/// `Instant` conversion and `Now.zonedDateTimeISO()` can produce.
///
/// Phase D fills this in. What is here answers the five things those two entry points are
/// checked for: the `instanceof` identity, `calendarId` (`"iso8601"`), `timeZoneId` (the
/// zone's identifier), `epochNanoseconds`, and the nine ISO field accessors.
fn install_zoned(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp.realm.internal_slots.borrow_mut().insert(
        SLOT_REALM_ZONED_DATE_TIME_PROTO,
        Value::Object(proto.clone()),
    );
    let constructor = interp.new_native_constructor("ZonedDateTime", 0, zoned_construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    for (name, getter_name, getter_fn) in PLAIN_ACCESSORS {
        let getter = interp.new_native(getter_name, 0, getter_fn);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }
    const ZONED_ACCESSORS: [(&str, &str, NativeFn); 3] = [
        ("calendarId", "get calendarId", plain_calendar_id),
        ("timeZoneId", "get timeZoneId", zoned_time_zone_id),
        (
            "epochNanoseconds",
            "get epochNanoseconds",
            zoned_epoch_nanoseconds,
        ),
    ];
    for (name, getter_name, getter_fn) in ZONED_ACCESSORS {
        let getter = interp.new_native(getter_name, 0, getter_fn);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }

    install_tag(&proto, "Temporal.ZonedDateTime", interp);
    constructor
}

/// `new Temporal.ZonedDateTime(epochNanoseconds, timeZone[, calendar])`.
///
/// Phase A implements this because `ToTemporalInstant`'s fast path needs to be *handed* a
/// `ZonedDateTime` — `temporalHelpers.checkToTemporalInstantFastPath` builds one with
/// `new Temporal.ZonedDateTime(1_000_000_000_987_654_321n, "UTC")` and asserts that
/// converting it does not go through `toString`. The rest of the type (arithmetic,
/// `withTimeZone`, `toString`) is phase D.
fn zoned_construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Temporal.ZonedDateTime is not callable"));
    }
    let nanoseconds = to_bigint_i128(interp, &arg(args, 0))?;
    Instant::from_epoch_nanoseconds(nanoseconds).map_err(|error| throw(interp, error))?;
    let zone = to_time_zone(interp, &arg(args, 1))?;
    // The third argument is a calendar. Only the ISO one exists in phase A, and anything
    // else is a `RangeError` from the calendar grammar rather than a silent fallback.
    let calendar = arg(args, 2);
    if !matches!(calendar, Value::Undefined) {
        let text = interp.to_string_strict(&calendar)?;
        if !matches!(
            text.as_str(),
            "iso8601" | "iso-8601" | "ISO8601" | "ISO-8601"
        ) {
            return Err(interp.range_error(format!("{text:?} is not a supported calendar")));
        }
    }
    let instant = to_rs_instant(interp, nanoseconds)?;
    let zoned = instant
        .to_zoned_iso_with_epoch(zone)
        .map_err(|error| throw(interp, error))?;
    new_zoned(interp, &zoned)
}

fn new_zoned(interp: &mut Interp<'_>, zoned: &ZonedFields) -> JsResult<Value> {
    let elements: Vec<Value> = [
        i32::from(zoned.fields.year),
        i32::from(zoned.fields.month),
        i32::from(zoned.fields.day),
        i32::from(zoned.fields.hour),
        i32::from(zoned.fields.minute),
        i32::from(zoned.fields.second),
        i32::from(zoned.fields.millisecond),
        i32::from(zoned.fields.microsecond),
        i32::from(zoned.fields.nanosecond),
    ]
    .into_iter()
    .map(Value::Int)
    .collect();
    let array = interp.new_array(elements);
    let proto = prototype_for(interp, SLOT_REALM_ZONED_DATE_TIME_PROTO);
    let object = match proto {
        Some(proto) => interp.new_object(Some(proto)),
        None => interp.new_object(None),
    };
    interp.internal_set(&object, SLOT_ISO_FIELDS, Value::Object(array));
    interp.internal_set(
        &object,
        SLOT_TIME_ZONE,
        interp.string(zoned.time_zone.clone()),
    );
    interp.internal_set(
        &object,
        SLOT_OFFSET_NANOSECONDS,
        Value::Float(zoned.offset_nanoseconds as f64),
    );
    interp.internal_set(
        &object,
        SLOT_ZONED_EPOCH_NS,
        interp.bigint_from_i128(zoned.epoch_nanoseconds),
    );
    Ok(Value::Object(object))
}

fn zoned_time_zone_id(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Value::Object(object) = &this else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    match interp.internal_get(object, SLOT_TIME_ZONE) {
        // The **slot**, verbatim: `timezone-string.js` asserts that `toZonedDateTimeISO("UTC")`
        // reports `"UTC"` and `toZonedDateTimeISO("+01:30")` reports `"+01:30"` — *not* the
        // canonicalised `"Etc/UTC"` or `"+01:30"`-as-offset-object. `temporal_rs`'s
        // `identifier()` already answers the spelling the argument used.
        Some(Value::String(text)) => Ok(interp.string(text.to_string_lossy())),
        _ => Err(interp.type_error("not a Temporal.ZonedDateTime")),
    }
}

fn zoned_epoch_nanoseconds(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let Value::Object(object) = &this else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    match interp.internal_get(object, SLOT_ZONED_EPOCH_NS) {
        Some(value @ Value::BigInt(_)) => Ok(value),
        _ => Err(interp.type_error("not a Temporal.ZonedDateTime")),
    }
}
