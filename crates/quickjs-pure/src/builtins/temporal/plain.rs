//! The five ISO `Plain*` types — phase B of `docs/m13-plan.md`.
//!
//! # One internal slot per type, plus a calendar
//!
//! A `PlainDate` carries `_temporal_plain_date_iso` (a nine-element `Number` array) and
//! `_temporal_plain_calendar` (a string). Distinct slot names per type rather than one slot
//! with a tag, because the brand check IS the slot lookup: `Temporal.PlainTime.prototype.hour`
//! called on a `PlainDate` has to be a `TypeError`, and
//! `PlainTime/prototype/hour/branding.js` walks nine wrong receivers to prove it.
//!
//! # The calendar is a string here, a `temporal_rs::Calendar` never
//!
//! `quickjs-intl`'s `temporal::plain` module owns every conversion; this side owns argument
//! order, option read order and property descriptors. The calendar field of the slot is the
//! identifier the value was *created with* (`"iso8601"`, `"hebrew"`), because `calendarId`
//! answers exactly that string and `equals` compares it.
//!
//! # `from` is five different algorithms that look alike
//!
//! `ToTemporalDate`, `ToTemporalTime`, `ToTemporalDateTime`, `ToTemporalYearMonth` and
//! `ToTemporalMonthDay` share a shape — fast path, then property bag, then string — but the
//! fast paths differ: a `PlainDateTime` is a fast path for `PlainDate` but a `PlainDate` is
//! only a *bag* for `PlainDateTime` (it supplies the date fields and the clock defaults to
//! midnight). Reading them as one algorithm makes `PlainDate.from(plainYearMonth)` succeed
//! where the reference throws `TypeError: missing required property`.

use js_gc::Gc;
use quickjs_intl::temporal::IsoFields;
use quickjs_intl::temporal::plain::{
    self, PlainDate as IntlPlainDate, PlainDateTime as IntlPlainDateTime,
    PlainMonthDay as IntlPlainMonthDay, PlainTime as IntlPlainTime,
    PlainYearMonth as IntlPlainYearMonth, TimeFields,
};
use quickjs_intl::temporal::types::{
    Calendar, CalendarFields, DifferenceSettings, Disambiguation, MonthCode, Overflow, PartialTime,
    Unit,
};

use super::{
    arg, define_method, get_option, get_options_object, install_tag, prototype_for, throw,
};
use crate::builtins::Property;
use crate::interp::{Hint, Interp, JsResult};
use crate::object::{JsObject, NativeFn};
use crate::value::Value;

/// Which of the five types a prototype or instance belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `Temporal.PlainDate`.
    Date,
    /// `Temporal.PlainTime`.
    Time,
    /// `Temporal.PlainDateTime`.
    DateTime,
    /// `Temporal.PlainYearMonth`.
    YearMonth,
    /// `Temporal.PlainMonthDay`.
    MonthDay,
}

impl Kind {
    /// The slot holding this type's nine ISO fields.
    ///
    /// One name per type, so the slot *is* the brand: a shared slot would make
    /// `PlainTime.prototype.hour` answer for a `PlainDate`.
    const fn slot(self) -> &'static str {
        match self {
            Self::Date => "_temporal_plain_date_iso",
            Self::Time => "_temporal_plain_time_iso",
            Self::DateTime => "_temporal_plain_date_time_iso",
            Self::YearMonth => "_temporal_plain_year_month_iso",
            Self::MonthDay => "_temporal_plain_month_day_iso",
        }
    }

    /// The realm slot holding the prototype.
    const fn proto_slot(self) -> &'static str {
        match self {
            Self::Date => "_temporal_plain_date_proto",
            Self::Time => "_temporal_plain_time_proto",
            Self::DateTime => "_temporal_plain_date_time_proto",
            Self::YearMonth => "_temporal_plain_year_month_proto",
            Self::MonthDay => "_temporal_plain_month_day_proto",
        }
    }

    /// The `name` and `[object …]` tag.
    const fn name(self) -> &'static str {
        match self {
            Self::Date => "PlainDate",
            Self::Time => "PlainTime",
            Self::DateTime => "PlainDateTime",
            Self::YearMonth => "PlainYearMonth",
            Self::MonthDay => "PlainMonthDay",
        }
    }

    /// `Temporal.PlainDate.length` and friends: the number of *required* arguments.
    const fn ctor_length(self) -> u32 {
        match self {
            Self::Date | Self::DateTime => 3,
            Self::Time => 0,
            Self::YearMonth | Self::MonthDay => 2,
        }
    }

    /// Whether this type's values carry a calendar.
    const fn has_calendar(self) -> bool {
        !matches!(self, Self::Time)
    }
}

/// The calendar a value was created with, as the identifier the slot stores.
const SLOT_CALENDAR: &str = "_temporal_plain_calendar";

/// The calendar identifier a plain `Temporal` object carries, for the four places that
/// convert a Temporal object to a calendar (`WithCalendar`'s argument, a bag's `calendar`
/// field, …). `None` for anything without the slot.
pub(super) fn calendar_slot_of(interp: &Interp<'_>, object: &Gc<JsObject>) -> Option<String> {
    match interp.internal_get(object, SLOT_CALENDAR) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// The ISO fields and the calendar identifier of a plain `Temporal` value, for
/// `ToRelativeTemporalObject` — a `PlainDateTime` is its date part there and a `PlainDate`
/// is itself, and neither may go through a getter.
pub(super) fn relative_parts(
    interp: &Interp<'_>,
    value: &Value,
) -> JsResult<Option<(IsoFields, String)>> {
    let Value::Object(object) = value else {
        return Ok(None);
    };
    if kind_of(interp, object).is_none() {
        return Ok(None);
    }
    let taken = parts(interp, value)?;
    Ok(Some((taken.fields(), taken.calendar)))
}

/// The calendar identifier a plain `Temporal` value carries, for `Intl`'s calendar check.
pub fn calendar_of_value(interp: &Interp<'_>, value: &Value) -> Option<String> {
    let Value::Object(object) = value else {
        return None;
    };
    kind_of(interp, object)?;
    calendar_slot_of(interp, object)
}

/// `ToTemporalTime(value)` as a value rather than as [`Parts`]: `ZonedDateTime.prototype.
/// withPlainTime` is the only caller that needs it in that form.
pub(super) fn to_temporal_time_value(
    interp: &mut Interp<'_>,
    value: &Value,
) -> JsResult<IntlPlainTime> {
    let taken = to_temporal_time(interp, value)?;
    taken.time(interp)
}
/// The kind tag, so `equals`/`compare`/`toString` can dispatch without the caller saying
/// which type it is. Not reachable from script and not part of any brand check.
const SLOT_KIND: &str = "_temporal_plain_kind";

/// A `Plain*` receiver taken apart: which type, the nine ISO fields, the calendar.
struct Parts {
    kind: Kind,
    iso: [i64; 9],
    calendar: String,
}

impl Parts {
    /// The `temporal_rs`-facing view of the fields.
    fn fields(&self) -> IsoFields {
        IsoFields {
            year: self.iso[0] as i32,
            month: self.iso[1] as u8,
            day: self.iso[2] as u8,
            hour: self.iso[3] as u8,
            minute: self.iso[4] as u8,
            second: self.iso[5] as u8,
            millisecond: self.iso[6] as u16,
            microsecond: self.iso[7] as u16,
            nanosecond: self.iso[8] as u16,
        }
    }

    /// The calendar, parsed back from the slot's identifier.
    fn calendar(&self, interp: &Interp<'_>) -> JsResult<Calendar> {
        plain::calendar_id(&self.calendar).map_err(|error| throw(interp, error))
    }

    /// The wrapper the calendar-derived accessors read through.
    fn date(&self, interp: &Interp<'_>) -> JsResult<IntlPlainDate> {
        IntlPlainDate::from_iso_fields(self.fields(), self.calendar(interp)?)
            .map_err(|error| throw(interp, error))
    }

    /// See [`Parts::date`].
    fn date_time(&self, interp: &Interp<'_>) -> JsResult<IntlPlainDateTime> {
        IntlPlainDateTime::from_iso_fields(self.fields(), self.calendar(interp)?)
            .map_err(|error| throw(interp, error))
    }

    /// See [`Parts::date`].
    fn time(&self, interp: &Interp<'_>) -> JsResult<IntlPlainTime> {
        IntlPlainTime::from_iso_fields(self.fields()).map_err(|error| throw(interp, error))
    }

    /// See [`Parts::date`].
    fn year_month(&self, interp: &Interp<'_>) -> JsResult<IntlPlainYearMonth> {
        IntlPlainYearMonth::from_iso_fields(self.fields(), self.calendar(interp)?)
            .map_err(|error| throw(interp, error))
    }

    /// See [`Parts::date`].
    fn month_day(&self, interp: &Interp<'_>) -> JsResult<IntlPlainMonthDay> {
        IntlPlainMonthDay::from_iso_fields(self.fields(), self.calendar(interp)?)
            .map_err(|error| throw(interp, error))
    }
}

/// The kind tag of an object that has one of the five slots.
fn kind_of(interp: &Interp<'_>, object: &Gc<JsObject>) -> Option<Kind> {
    match interp.internal_get(object, SLOT_KIND) {
        Some(Value::Int(tag)) => match tag {
            0 => Some(Kind::Date),
            1 => Some(Kind::Time),
            2 => Some(Kind::DateTime),
            3 => Some(Kind::YearMonth),
            _ => Some(Kind::MonthDay),
        },
        _ => None,
    }
}

/// Take a `Plain*` receiver apart, or `TypeError`.
///
/// The slot lookup is the brand check, so a `PlainDate` passed to a `PlainTime` accessor
/// fails here — which is what `branding.js` in twenty directories asserts.
fn parts(interp: &Interp<'_>, this: &Value) -> JsResult<Parts> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let Some(kind) = kind_of(interp, object) else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let Some(Value::Object(array)) = interp.internal_get(object, kind.slot()) else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let Some(elements) = array.array_elements() else {
        return Err(interp.type_error("not a Temporal plain type"));
    };
    let mut iso = [0i64; 9];
    for (slot, value) in iso.iter_mut().zip(elements) {
        *slot = match value {
            Value::Int(small) => i64::from(small),
            Value::Float(large) => large as i64,
            _ => return Err(interp.type_error("not a Temporal plain type")),
        };
    }
    let calendar = match interp.internal_get(object, SLOT_CALENDAR) {
        Some(Value::String(text)) => text.to_string_lossy().into_owned(),
        _ => String::from("iso8601"),
    };
    Ok(Parts {
        kind,
        iso,
        calendar,
    })
}

/// Take a receiver apart, insisting it is `kind`.
fn parts_as(interp: &Interp<'_>, this: &Value, kind: Kind) -> JsResult<Parts> {
    let taken = parts(interp, this)?;
    if taken.kind != kind {
        return Err(interp.type_error("not a Temporal plain type of the right kind"));
    }
    Ok(taken)
}

/// Build a `Plain*` instance of `kind` from the nine ISO fields and a calendar identifier.
pub(super) fn new_plain(
    interp: &mut Interp<'_>,
    kind: Kind,
    fields: IsoFields,
    calendar: &str,
) -> JsResult<Value> {
    let elements: Vec<Value> = [
        i64::from(fields.year),
        i64::from(fields.month),
        i64::from(fields.day),
        i64::from(fields.hour),
        i64::from(fields.minute),
        i64::from(fields.second),
        i64::from(fields.millisecond),
        i64::from(fields.microsecond),
        i64::from(fields.nanosecond),
    ]
    .into_iter()
    .map(|value| match i32::try_from(value) {
        Ok(small) => Value::Int(small),
        Err(_) => Value::Float(value as f64),
    })
    .collect();
    let array = interp.box_alloc(interp.try_new_array(elements))?;
    let default_proto = prototype_for(interp, kind.proto_slot());
    let object = match default_proto {
        Some(proto) => interp.new_ctor_instance(proto)?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(&object, kind.slot(), Value::Object(array));
    interp.internal_set(&object, SLOT_KIND, Value::Int(kind_tag(kind)));
    if kind.has_calendar() {
        interp.internal_set(
            &object,
            SLOT_CALENDAR,
            interp.box_alloc(interp.try_string(calendar))?,
        );
    }
    Ok(Value::Object(object))
}

/// A `Plain*` instance for `Temporal.Now`, whose fields are always ISO-calendar ones.
pub(super) fn new_for_now(
    interp: &mut Interp<'_>,
    kind: Kind,
    fields: IsoFields,
) -> JsResult<Value> {
    new_plain(interp, kind, fields, "iso8601")
}

/// The `Int` tag for a kind, matching [`kind_of`].
const fn kind_tag(kind: Kind) -> i32 {
    match kind {
        Kind::Date => 0,
        Kind::Time => 1,
        Kind::DateTime => 2,
        Kind::YearMonth => 3,
        Kind::MonthDay => 4,
    }
}

// ---------------------------------------------------------------------------
// Argument conversion
// ---------------------------------------------------------------------------

/// `ToIntegerWithTruncation`: `ToNumber`, refuse a non-finite value, truncate toward zero.
///
/// The refusal matters: the reference answers `RangeError: value must be an integer` for
/// `new Temporal.PlainDate(undefined, …)` and `NaN`, where a plain `as` cast would have made
/// them `0` and produced a date.
pub(super) fn to_integer(interp: &mut Interp<'_>, value: &Value) -> JsResult<f64> {
    // `Symbol` and `BigInt` are `TypeError` from `ToNumber` itself, which is what
    // `argument-convert.js` asserts for `1n` and `Symbol()` on every field.
    let number = interp.to_js_number(value)?;
    if !number.is_finite() {
        return Err(interp.range_error("value must be a finite number"));
    }
    Ok(number.trunc())
}

/// `ToIntegerWithTruncation` into an `i32` — the range a year must fit.
fn to_year(interp: &mut Interp<'_>, value: &Value) -> JsResult<i32> {
    let truncated = to_integer(interp, value)?;
    if truncated < f64::from(i32::MIN) || truncated > f64::from(i32::MAX) {
        return Err(interp.range_error("year out of range"));
    }
    Ok(truncated as i32)
}

/// `ToPositiveIntegerWithTruncation` into the range a calendar field can carry.
///
/// Zero and negatives are a `RangeError` *whatever* the overflow option says — the reference
/// answers `RangeError: value must be a finite positive number` for `{month: 0}` with no
/// options at all — while an over-large value is left for the overflow to constrain. `255` is
/// the stand-in for "too large": every such value constrains to 12/31 or is rejected, and the
/// bound keeps the `u8` conversion total.
pub(super) fn to_positive(interp: &mut Interp<'_>, value: &Value) -> JsResult<u8> {
    let truncated = to_integer(interp, value)?;
    if truncated < 1.0 {
        return Err(interp.range_error("value must be a finite positive number"));
    }
    Ok(if truncated > 255.0 {
        255
    } else {
        truncated as u8
    })
}

/// A clock field of a **property bag**: any integer is accepted, `0` and negatives included,
/// because the overflow option turns an impossible time into a valid one (`hour: 26`
/// constrains to `23` at the default, and is a `RangeError` with `overflow: "reject"`).
///
/// The clamp is only there to keep the value inside `i64`; it has to be above every field's
/// own bound (`999` for millisecond/microsecond/nanosecond), or a legal `555` would arrive as
/// a constrained `255` — which is exactly what went wrong once.
pub(super) fn to_clock(interp: &mut Interp<'_>, value: &Value) -> JsResult<i64> {
    let truncated = to_integer(interp, value)?;
    Ok(if truncated > 1_000_000.0 {
        1_000_000
    } else if truncated < -1_000_000.0 {
        -1_000_000
    } else {
        truncated as i64
    })
}

/// `ToString` then the month-code **grammar**, with no suitability check.
///
/// Two separate checks happen at two separate times and the difference is observable:
/// `{monthCode: "L99M", year: Symbol()}` is a `RangeError` (syntax, here) while
/// `{monthCode: "M99L", year: Symbol()}` is a `TypeError` (the year conversion, which has
/// already happened by the time the calendar looks at the code).
pub(super) fn to_month_code(interp: &mut Interp<'_>, value: &Value) -> JsResult<MonthCode> {
    // `ToPrimitive(value, string)` and then **require a String** — a full `ToString` would
    // accept `5` and `{toString: () => 5}`, which `from/month-code-wrong-type.js` lists as
    // `TypeError`s. The `toPrimitiveObserver` the order-of-operations test uses answers a
    // string, so it still works.
    let primitive = interp.to_primitive(value.clone(), Hint::String)?;
    let Value::String(text) = &primitive else {
        return Err(interp.type_error("monthCode must be a string"));
    };
    MonthCode::try_from_utf8(text.to_string_lossy().into_owned().as_bytes())
        .map_err(|_| interp.range_error("monthCode is not well-formed"))
}

/// `GetTemporalCalendarSlotValueWithISODefault` for a property bag's `calendar` field.
///
/// Three shapes are accepted, in this order: absent/`undefined` (the ISO calendar), a
/// **Temporal object** (whose own calendar is read from the slot, never through a getter —
/// `checkToTemporalCalendarFastPath` replaces `calendarId` with a throwing getter to prove
/// it), and a **string**. Everything else — a number, `null`, a plain object, a `Symbol` — is
/// a `TypeError`, and `argument-propertybag-calendar-wrong-type.js` lists ten of them.
pub(super) fn to_bag_calendar(interp: &mut Interp<'_>, value: &Value) -> JsResult<String> {
    match value {
        Value::Undefined => Ok(String::from("iso8601")),
        Value::Object(object) => {
            if let Some(Value::String(text)) = interp.internal_get(object, SLOT_CALENDAR) {
                return Ok(text.to_string_lossy().into_owned());
            }
            // A `ZonedDateTime` carries no calendar slot in phase A — every one it can produce
            // is ISO — but it *is* one of the five types
            // `checkToTemporalCalendarFastPath` passes as a `calendar` field.
            if interp
                .internal_get(object, super::SLOT_ISO_FIELDS)
                .is_some()
            {
                return Ok(String::from("iso8601"));
            }
            Err(interp.type_error("invalid calendar"))
        }
        Value::String(text) => {
            let text = text.to_string_lossy().into_owned();
            // The bag grammar is the permissive one: an ISO date string is an ISO-calendar
            // annotation (`argument-propertybag-calendar-iso-string.js` lists eight).
            plain::calendar_like(&text).map_err(|error| throw(interp, error))?;
            Ok(text)
        }
        _ => Err(interp.type_error("invalid calendar")),
    }
}

/// The constructor's `calendar` argument: a **string** naming a calendar identifier.
///
/// Stricter than the bag's on purpose — `new Temporal.PlainDate(2000, 5, 2, "2020-01-01")`
/// is a `RangeError` from the identifier grammar, where the same string in a bag is fine.
fn to_ctor_calendar(interp: &mut Interp<'_>, value: &Value) -> JsResult<String> {
    if matches!(value, Value::Undefined) {
        return Ok(String::from("iso8601"));
    }
    let Value::String(text) = value else {
        return Err(interp.type_error("calendar must be a string"));
    };
    let text = text.to_string_lossy().into_owned();
    plain::calendar_id(&text).map_err(|error| throw(interp, error))?;
    Ok(text)
}

/// §`GetTemporalOverflowOption`: read `overflow`, stringify it, then accept two values.
///
/// The read is unconditional — `order-of-operations.js` records `get`/`toString`/`call` even
/// when the answer is the default — and the conversion happens *before* any field validation,
/// which is what `options-read-before-algorithmic-validation.js` pins down.
pub(super) fn read_overflow(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
) -> JsResult<Option<Overflow>> {
    match get_option(interp, options, "overflow")? {
        Value::Undefined => Ok(None),
        value => {
            let text = interp.to_string_strict(&value)?;
            plain::parse_overflow(&text)
                .map(Some)
                .map_err(|error| throw(interp, error))
        }
    }
}

// ---------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------

/// Install one `Plain*` constructor and its prototype.
fn install_one(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>, kind: Kind) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp
        .realm
        .internal_slots
        .borrow_mut()
        .insert(kind.proto_slot(), Value::Object(proto.clone()));

    let constructor = interp.new_native_constructor(kind.name(), kind.ctor_length(), construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // The order is the reference's `Object.getOwnPropertyNames(proto)`: the calendar-derived
    // accessors first, then the clock ones, then `equals` and the conversions. The order is
    // not asserted by any single case, but `prop-desc.js` reads every descriptor and a
    // missing name is a much cheaper failure to spot when the list matches.
    for &(name, getter) in accessors(kind) {
        let getter = interp.new_native(format!("get {name}"), 0, getter);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }

    for &(name, length, func) in methods(kind) {
        define_method(&proto, name, length, func, interp);
    }

    define_method(&constructor, "from", 1, from_fn(kind), interp);
    if let Some(compare) = compare_fn(kind) {
        define_method(&constructor, "compare", 2, compare, interp);
    }

    install_tag(&proto, &format!("Temporal.{}", kind.name()), interp);
    constructor
}

/// `Temporal.PlainDate` … `Temporal.PlainMonthDay`, in the reference's own order.
pub(super) fn install(
    interp: &mut Interp<'_>,
    object_proto: &Gc<JsObject>,
) -> [(&'static str, Gc<JsObject>); 5] {
    [
        ("PlainDate", install_one(interp, object_proto, Kind::Date)),
        ("PlainTime", install_one(interp, object_proto, Kind::Time)),
        (
            "PlainDateTime",
            install_one(interp, object_proto, Kind::DateTime),
        ),
        (
            "PlainYearMonth",
            install_one(interp, object_proto, Kind::YearMonth),
        ),
        (
            "PlainMonthDay",
            install_one(interp, object_proto, Kind::MonthDay),
        ),
    ]
}

/// The prototype accessors each type has, in the reference's order.
///
/// `Object.getOwnPropertyNames(proto)` is compared by nothing, but `prop-desc.js` reads every
/// descriptor, so a missing name is the cheapest failure to avoid.
fn accessors(kind: Kind) -> &'static [(&'static str, NativeFn)] {
    const DATE: &[(&str, NativeFn)] = &[
        ("year", get_year),
        ("month", get_month),
        ("monthCode", get_month_code),
        ("day", get_day),
        ("calendarId", get_calendar_id),
        ("era", get_era),
        ("eraYear", get_era_year),
        ("inLeapYear", get_in_leap_year),
        ("daysInMonth", get_days_in_month),
        ("daysInYear", get_days_in_year),
        ("daysInWeek", get_days_in_week),
        ("monthsInYear", get_months_in_year),
        ("dayOfYear", get_day_of_year),
        ("dayOfWeek", get_day_of_week),
        ("weekOfYear", get_week_of_year),
        ("yearOfWeek", get_year_of_week),
    ];
    const TIME: &[(&str, NativeFn)] = &[
        ("hour", get_hour),
        ("minute", get_minute),
        ("second", get_second),
        ("millisecond", get_millisecond),
        ("microsecond", get_microsecond),
        ("nanosecond", get_nanosecond),
    ];
    const DATE_TIME: &[(&str, NativeFn)] = &[
        ("year", get_year),
        ("month", get_month),
        ("monthCode", get_month_code),
        ("day", get_day),
        ("hour", get_hour),
        ("minute", get_minute),
        ("second", get_second),
        ("millisecond", get_millisecond),
        ("microsecond", get_microsecond),
        ("nanosecond", get_nanosecond),
        ("calendarId", get_calendar_id),
        ("era", get_era),
        ("eraYear", get_era_year),
        ("inLeapYear", get_in_leap_year),
        ("daysInMonth", get_days_in_month),
        ("daysInYear", get_days_in_year),
        ("daysInWeek", get_days_in_week),
        ("monthsInYear", get_months_in_year),
        ("dayOfYear", get_day_of_year),
        ("dayOfWeek", get_day_of_week),
        ("weekOfYear", get_week_of_year),
        ("yearOfWeek", get_year_of_week),
    ];
    const YEAR_MONTH: &[(&str, NativeFn)] = &[
        ("year", get_year),
        ("month", get_month),
        ("monthCode", get_month_code),
        ("calendarId", get_calendar_id),
        ("daysInMonth", get_days_in_month),
        ("daysInYear", get_days_in_year),
        ("inLeapYear", get_in_leap_year),
        ("monthsInYear", get_months_in_year),
        ("referenceISODay", get_reference_iso_day),
        ("era", get_era),
        ("eraYear", get_era_year),
        ("daysInWeek", get_days_in_week),
        ("dayOfWeek", get_day_of_week),
        ("dayOfYear", get_day_of_year),
        ("weekOfYear", get_week_of_year),
        ("yearOfWeek", get_year_of_week),
    ];
    const MONTH_DAY: &[(&str, NativeFn)] = &[
        ("monthCode", get_month_code),
        ("day", get_day),
        ("referenceISOYear", get_reference_iso_year),
        ("calendarId", get_calendar_id),
        ("era", get_era),
        ("eraYear", get_era_year),
        ("inLeapYear", get_in_leap_year),
        ("daysInMonth", get_days_in_month),
        ("daysInYear", get_days_in_year),
        ("daysInWeek", get_days_in_week),
        ("monthsInYear", get_months_in_year),
        ("dayOfYear", get_day_of_year),
        ("dayOfWeek", get_day_of_week),
        ("weekOfYear", get_week_of_year),
        ("yearOfWeek", get_year_of_week),
    ];
    match kind {
        Kind::Date => DATE,
        Kind::Time => TIME,
        Kind::DateTime => DATE_TIME,
        Kind::YearMonth => YEAR_MONTH,
        Kind::MonthDay => MONTH_DAY,
    }
}

/// The prototype methods each type has, with their `length`s.
fn methods(kind: Kind) -> &'static [(&'static str, u32, NativeFn)] {
    const DATE: &[(&str, u32, NativeFn)] = &[
        ("equals", 1, equals),
        ("toString", 0, to_string),
        ("toJSON", 0, to_json),
        ("toLocaleString", 0, to_locale_string),
        ("add", 1, add),
        ("subtract", 1, subtract),
        ("until", 1, until),
        ("since", 1, since),
        ("toZonedDateTime", 1, to_zoned_date_time),
        ("toPlainDateTime", 0, to_plain_date_time_arg),
        ("toPlainYearMonth", 0, to_plain_year_month),
        ("toPlainMonthDay", 0, to_plain_month_day),
        ("with", 1, with),
        ("withCalendar", 1, with_calendar),
        ("valueOf", 0, value_of),
    ];
    const TIME: &[(&str, u32, NativeFn)] = &[
        ("equals", 1, equals),
        ("toString", 0, to_string),
        ("toJSON", 0, to_json),
        ("toLocaleString", 0, to_locale_string),
        ("with", 1, with),
        ("add", 1, add),
        ("subtract", 1, subtract),
        ("round", 1, round),
        ("until", 1, until),
        ("since", 1, since),
        ("valueOf", 0, value_of),
    ];
    const DATE_TIME: &[(&str, u32, NativeFn)] = &[
        ("equals", 1, equals),
        ("toString", 0, to_string),
        ("toJSON", 0, to_json),
        ("toLocaleString", 0, to_locale_string),
        ("add", 1, add),
        ("subtract", 1, subtract),
        ("until", 1, until),
        ("since", 1, since),
        ("round", 1, round),
        ("toPlainDate", 0, to_plain_date),
        ("toPlainTime", 0, to_plain_time),
        ("toZonedDateTime", 1, date_time_to_zoned),
        ("with", 1, with),
        ("withCalendar", 1, with_calendar),
        ("withPlainTime", 0, with_plain_time),
        ("valueOf", 0, value_of),
    ];
    const YEAR_MONTH: &[(&str, u32, NativeFn)] = &[
        ("add", 1, add),
        ("subtract", 1, subtract),
        ("until", 1, until),
        ("since", 1, since),
        ("equals", 1, equals),
        ("toString", 0, to_string),
        ("toJSON", 0, to_json),
        ("toLocaleString", 0, to_locale_string),
        ("toPlainDate", 1, to_plain_date_arg),
        ("with", 1, with),
        ("valueOf", 0, value_of),
    ];
    const MONTH_DAY: &[(&str, u32, NativeFn)] = &[
        ("equals", 1, equals),
        ("toString", 0, to_string),
        ("toJSON", 0, to_json),
        ("toLocaleString", 0, to_locale_string),
        ("with", 1, with),
        ("toPlainDate", 1, to_plain_date_arg),
        ("valueOf", 0, value_of),
    ];
    match kind {
        Kind::Date => DATE,
        Kind::Time => TIME,
        Kind::DateTime => DATE_TIME,
        Kind::YearMonth => YEAR_MONTH,
        Kind::MonthDay => MONTH_DAY,
    }
}

// ---------------------------------------------------------------------------
// [[Construct]]
// ---------------------------------------------------------------------------

/// The shared `[[Construct]]`; `new.target` decides which type is built.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("this Temporal type is not callable"));
    }
    // The kind comes from `new.target`'s own `name`… except that subclassing makes that a
    // lie (`new CustomPlainDate()` reports `"CustomPlainDate"`). It comes from the *callee*
    // instead, which is the function whose body this is.
    let kind = current_kind(interp)?;
    match kind {
        Kind::Date => {
            let year = to_year(interp, &arg(args, 0))?;
            let month = to_integer(interp, &arg(args, 1))?;
            let day = to_integer(interp, &arg(args, 2))?;
            let calendar = to_ctor_calendar(interp, &arg(args, 3))?;
            let date = IntlPlainDate::new(year, month as i64, day as i64, calendar_for(&calendar)?)
                .map_err(|error| throw(interp, error))?;
            let fields = date.iso_fields();
            new_plain(interp, kind, fields, date.calendar_id())
        }
        Kind::Time => {
            let time = IntlPlainTime::new(TimeFields {
                hour: clock_argument(interp, &arg(args, 0))?,
                minute: clock_argument(interp, &arg(args, 1))?,
                second: clock_argument(interp, &arg(args, 2))?,
                millisecond: clock_argument(interp, &arg(args, 3))?,
                microsecond: clock_argument(interp, &arg(args, 4))?,
                nanosecond: clock_argument(interp, &arg(args, 5))?,
            })
            .map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, time.iso_fields(), "iso8601")
        }
        Kind::DateTime => {
            let year = to_year(interp, &arg(args, 0))?;
            let month = to_integer(interp, &arg(args, 1))?;
            let day = to_integer(interp, &arg(args, 2))?;
            let fields = TimeFields {
                hour: clock_argument(interp, &arg(args, 3))?,
                minute: clock_argument(interp, &arg(args, 4))?,
                second: clock_argument(interp, &arg(args, 5))?,
                millisecond: clock_argument(interp, &arg(args, 6))?,
                microsecond: clock_argument(interp, &arg(args, 7))?,
                nanosecond: clock_argument(interp, &arg(args, 8))?,
            };
            let calendar = to_ctor_calendar(interp, &arg(args, 9))?;
            let date_time = IntlPlainDateTime::new(
                (year, month as i64, day as i64),
                fields,
                calendar_for(&calendar)?,
            )
            .map_err(|error| throw(interp, error))?;
            let iso = date_time.iso_fields();
            new_plain(interp, kind, iso, date_time.calendar_id())
        }
        Kind::YearMonth => {
            let year = to_year(interp, &arg(args, 0))?;
            let month = to_integer(interp, &arg(args, 1))?;
            let calendar = to_ctor_calendar(interp, &arg(args, 2))?;
            let reference_day = match arg(args, 3) {
                Value::Undefined => None,
                value => Some(to_integer(interp, &value)? as i64),
            };
            let year_month = IntlPlainYearMonth::new(
                year,
                month as i64,
                calendar_for(&calendar)?,
                reference_day,
            )
            .map_err(|error| throw(interp, error))?;
            let iso = year_month.iso_fields();
            new_plain(interp, kind, iso, year_month.calendar_id())
        }
        Kind::MonthDay => {
            let month = to_integer(interp, &arg(args, 0))?;
            let day = to_integer(interp, &arg(args, 1))?;
            let calendar = to_ctor_calendar(interp, &arg(args, 2))?;
            let reference_year = match arg(args, 3) {
                Value::Undefined => None,
                value => {
                    let year = to_integer(interp, &value)?;
                    if year < f64::from(i32::MIN) || year > f64::from(i32::MAX) {
                        return Err(interp.range_error("reference year out of range"));
                    }
                    Some(year as i32)
                }
            };
            let month_day = IntlPlainMonthDay::new(
                month as i64,
                day as i64,
                calendar_for(&calendar)?,
                reference_year,
            )
            .map_err(|error| throw(interp, error))?;
            let iso = month_day.iso_fields();
            new_plain(interp, kind, iso, month_day.calendar_id())
        }
    }
}

/// A clock argument to the `PlainTime`/`PlainDateTime` constructor.
///
/// `undefined` is `0` — every clock field is optional and defaults to zero, which
/// `new Temporal.PlainTime(11, 24, undefined)` and `PlainTime/from/argument-convert.js`
/// both rely on. Any other non-finite value is a `RangeError` from [`to_integer`], and an
/// out-of-range one is a `RangeError` from the constructor: this only has to keep the value
/// inside `i64` so the narrowing in `TimeFields::checked` sees the real magnitude and refuses
/// it, rather than seeing a clamp.
fn clock_argument(interp: &mut Interp<'_>, value: &Value) -> JsResult<i64> {
    if matches!(value, Value::Undefined) {
        return Ok(0);
    }
    let truncated = to_integer(interp, value)?;
    Ok(if truncated > 1_000_000.0 {
        1_000_000
    } else if truncated < -1_000_000.0 {
        -1_000_000
    } else {
        truncated as i64
    })
}

/// The calendar identifier behind a constructor argument, already validated as text.
fn calendar_for(text: &str) -> JsResult<Calendar> {
    plain::calendar_id(text)
        .map_err(|_| crate::interp::Signal::Throw(crate::value::Value::Undefined))
}

/// Which type the running native constructor installs.
///
/// The callee is the function object whose body this is, and its `name` is the type. That is
/// safe here in a way it is not for a *getter*: a constructor's `name` is not what script
/// passes around, and `Temporal.PlainDate.name` cannot be changed without also changing the
/// constructor being called.
fn current_kind(interp: &mut Interp<'_>) -> JsResult<Kind> {
    // `new.target` is the *callee* for a direct `new` and the derived class for `class X
    // extends Temporal.PlainDate {}`. Both are constructed by the same body, so the kind has
    // to come from the target's own position in the tree: the derived class's `prototype`
    // inherits from the plain prototype, and the slot installed on that prototype is what
    // this walks to.
    let target = interp.current_new_target();
    let mut object = match &target {
        Value::Object(object) => object.clone(),
        _ => return Err(interp.type_error("Temporal type called without new.target")),
    };
    for _ in 0..8 {
        if let Some(kind) = kind_from_prototype(interp, &object) {
            return Ok(kind);
        }
        let Some(Value::Object(proto)) = interp.get_property(&object, "prototype")? else {
            break;
        };
        object = proto;
    }
    Err(interp.type_error("not a Temporal plain constructor"))
}

/// Which kind a prototype object is, by walking to the realm's registered prototypes.
fn kind_from_prototype(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> Option<Kind> {
    // `Object.getPrototypeOf`-shaped walk would need `&mut self`; the realm's slot table is
    // enough: each registered prototype is compared by identity.
    let mut current = Value::Object(object.clone());
    for _ in 0..16 {
        for kind in [
            Kind::Date,
            Kind::Time,
            Kind::DateTime,
            Kind::YearMonth,
            Kind::MonthDay,
        ] {
            if let Some(proto) = prototype_for(interp, kind.proto_slot())
                && proto.ptr_eq(current.as_object()?)
            {
                return Some(kind);
            }
        }
        let Value::Object(object) = &current else {
            return None;
        };
        let proto = object.proto()?;
        current = Value::Object(proto);
    }
    None
}

// ---------------------------------------------------------------------------
// `from`
// ---------------------------------------------------------------------------

/// `Temporal.PlainDate.from` … `PlainMonthDay.from`, one function each.
///
/// A `NativeFn` is a bare `fn` pointer with no captured state, so "which type am I" has to be
/// encoded in *which function* is installed. That is also what makes
/// `checkSubclassingIgnoredStatic` work: `MySubclass.from` is this same function object, so it
/// answers a `PlainDate` and never consults the receiver.
macro_rules! from_fns {
    ($($fn_name:ident => $kind:ident;)*) => {
        $(
            fn $fn_name(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
                from_impl(interp, Kind::$kind, args)
            }
        )*
    };
}

from_fns! {
    from_date => Date;
    from_time => Time;
    from_date_time => DateTime;
    from_year_month => YearMonth;
    from_month_day => MonthDay;
}

/// `compare`, likewise one function per type that has one.
macro_rules! compare_fns {
    ($($fn_name:ident => $kind:ident;)*) => {
        $(
            fn $fn_name(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
                compare_impl(interp, Kind::$kind, args)
            }
        )*
    };
}

compare_fns! {
    compare_date => Date;
    compare_time => Time;
    compare_date_time => DateTime;
    compare_year_month => YearMonth;
}

/// The `from` function object for a type.
const fn from_fn(kind: Kind) -> NativeFn {
    match kind {
        Kind::Date => from_date,
        Kind::Time => from_time,
        Kind::DateTime => from_date_time,
        Kind::YearMonth => from_year_month,
        Kind::MonthDay => from_month_day,
    }
}

/// The `compare` function object for a type, if it has one.
const fn compare_fn(kind: Kind) -> Option<NativeFn> {
    match kind {
        Kind::Date => Some(compare_date),
        Kind::Time => Some(compare_time),
        Kind::DateTime => Some(compare_date_time),
        Kind::YearMonth => Some(compare_year_month),
        Kind::MonthDay => None,
    }
}

/// `Temporal.PlainDate.from` and the four siblings.
///
/// The order is: convert the item (fast path → bag read → string parse), **then**
/// `GetOptionsObject`, **then** `overflow`. Reading the options first would break
/// `from("1976-11-18Z", null)` — the reference reports the parse failure, not the options
/// type — while reading them last would break `from({…}, null)`, which reports the options
/// type after the fields have already been `Get`.
fn from_impl(interp: &mut Interp<'_>, kind: Kind, args: &[Value]) -> JsResult<Value> {
    let item = arg(args, 0);
    let raw = arg(args, 1);

    // The fast paths answer a complete value *before* the options are read; a bag answers the
    // raw property values, which still have to be converted.
    if let Some(result) = fast_path(interp, kind, &item)? {
        let options = get_options_object(interp, &raw)?;
        read_overflow(interp, &options)?;
        return Ok(result);
    }
    if let Value::String(text) = &item {
        let text = text.to_string_lossy().into_owned();
        let parsed = parse_string(interp, kind, &text)?;
        let options = get_options_object(interp, &raw)?;
        read_overflow(interp, &options)?;
        return Ok(parsed);
    }
    let Value::Object(object) = &item else {
        return Err(interp.type_error("unsupported argument type for a Temporal plain type"));
    };
    let bag = read_bag(interp, kind, object, BagMode::From, None)?;
    let options = get_options_object(interp, &raw)?;
    let overflow = read_overflow(interp, &options)?;
    build_from_bag(interp, kind, bag, overflow)
}

/// The no-getter paths: an instance of the same type, or one of the two types that carry a
/// complete ISO date-time.
fn fast_path(interp: &mut Interp<'_>, kind: Kind, item: &Value) -> JsResult<Option<Value>> {
    let Value::Object(object) = item else {
        return Ok(None);
    };
    let Some(found) = kind_of(interp, object) else {
        // A `ZonedDateTime` has no plain slot but does carry local ISO fields; the whole of
        // `PlainDate/from/argument-zoneddatetime-slots.js` is that its getters are not called.
        if let Some(Value::Object(array)) = interp.internal_get(object, super::SLOT_ISO_FIELDS) {
            let Some(elements) = array.array_elements() else {
                return Ok(None);
            };
            let mut iso = [0i64; 9];
            for (slot, value) in iso.iter_mut().zip(elements) {
                *slot = match value {
                    Value::Int(small) => i64::from(small),
                    Value::Float(large) => large as i64,
                    _ => return Ok(None),
                };
            }
            let taken = Parts {
                kind,
                iso,
                calendar: match interp.internal_get(object, SLOT_CALENDAR) {
                    Some(Value::String(text)) => text.to_string_lossy().into_owned(),
                    _ => String::from("iso8601"),
                },
            };
            return project(interp, kind, &taken).map(Some);
        }
        return Ok(None);
    };
    // A `PlainDateTime` is a complete ISO date *and* time, so `ToTemporalDate` and
    // `ToTemporalTime` project it from its slot and never call a getter
    // (`checkPlainDateTimeConversionFastPath` replaces all ten with throwing ones); a
    // `PlainDate` is the same for `ToTemporalDateTime`, which assumes midnight
    // (`PlainDateTime/from/argument-plaindate.js`).
    let projections = matches!(
        (found, kind),
        (Kind::DateTime, Kind::Date) | (Kind::DateTime, Kind::Time) | (Kind::Date, Kind::DateTime)
    );
    if found != kind && !projections {
        return Ok(None);
    }
    let taken = parts(interp, item)?;
    project(interp, kind, &taken).map(Some)
}

/// Build a fresh value of `kind` from an already-complete set of ISO fields.
fn project(interp: &mut Interp<'_>, kind: Kind, taken: &Parts) -> JsResult<Value> {
    let fields = taken.fields();
    match kind {
        Kind::Date => {
            let date = IntlPlainDate::from_iso_fields(fields, taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, date.iso_fields(), date.calendar_id())
        }
        Kind::Time => {
            let time =
                IntlPlainTime::from_iso_fields(fields).map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, time.iso_fields(), "iso8601")
        }
        Kind::DateTime => {
            let date_time = IntlPlainDateTime::from_iso_fields(fields, taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            let iso = date_time.iso_fields();
            new_plain(interp, kind, iso, date_time.calendar_id())
        }
        Kind::YearMonth => {
            let year_month = IntlPlainYearMonth::from_iso_fields(fields, taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            let iso = year_month.iso_fields();
            new_plain(interp, kind, iso, year_month.calendar_id())
        }
        Kind::MonthDay => {
            let month_day = IntlPlainMonthDay::from_iso_fields(fields, taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            let iso = month_day.iso_fields();
            new_plain(interp, kind, iso, month_day.calendar_id())
        }
    }
}

/// `from(string)`: `temporal_rs` parses the IXDTF text, annotation included.
fn parse_string(interp: &mut Interp<'_>, kind: Kind, text: &str) -> JsResult<Value> {
    match kind {
        Kind::Date => {
            let date = IntlPlainDate::from_str(text).map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, date.iso_fields(), date.calendar_id())
        }
        Kind::Time => {
            let time = IntlPlainTime::from_str(text).map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, time.iso_fields(), "iso8601")
        }
        Kind::DateTime => {
            let date_time =
                IntlPlainDateTime::from_str(text).map_err(|error| throw(interp, error))?;
            let iso = date_time.iso_fields();
            new_plain(interp, kind, iso, date_time.calendar_id())
        }
        Kind::YearMonth => {
            let year_month =
                IntlPlainYearMonth::from_str(text).map_err(|error| throw(interp, error))?;
            let iso = year_month.iso_fields();
            new_plain(interp, kind, iso, year_month.calendar_id())
        }
        Kind::MonthDay => {
            let month_day =
                IntlPlainMonthDay::from_str(text).map_err(|error| throw(interp, error))?;
            let iso = month_day.iso_fields();
            new_plain(interp, kind, iso, month_day.calendar_id())
        }
    }
}

/// A property bag, already converted.
///
/// Every field is converted **where it is read**, not afterwards: `from/order-of-operations.js`
/// wants `get day`, `get day.valueOf`, `call day.valueOf`, then `get month`, … — one
/// get/convert pair per field, with the *options* object read only after the last field.
/// Interleaving is also what makes `{monthCode: "L99M", year: Symbol()}` a `RangeError` (the
/// code's syntax is checked first) while `{monthCode: "M99L", year: Symbol()}` is a
/// `TypeError`, which is `from/monthcode-invalid.js`.
struct Bag {
    calendar: String,
    /// The `year` **before** the `i32` bound is applied: `PlainMonthDay.from` takes any year
    /// for the ISO calendar and uses it only to decide whether the month-day exists
    /// (`from/iso-year-used-only-for-overflow.js` passes `1000000000000005`).
    year: Option<f64>,
    month: Option<u8>,
    month_code: Option<MonthCode>,
    day: Option<u8>,
    era: Option<String>,
    era_year: Option<i32>,
    /// Clock fields, indexed by [`TIME_FIELDS`], already converted.
    time: Vec<Option<Value>>,
}

/// The field names each type reads, in the order the reference reads them.
const fn field_names(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Date => &["day", "month", "monthCode", "year"],
        Kind::Time => &TIME_FIELDS,
        Kind::DateTime => &[
            "day",
            "hour",
            "microsecond",
            "millisecond",
            "minute",
            "month",
            "monthCode",
            "nanosecond",
            "second",
            "year",
        ],
        Kind::YearMonth => &["month", "monthCode", "year"],
        Kind::MonthDay => &["day", "month", "monthCode", "year"],
    }
}

/// Whether a calendar has `era`/`eraYear` to read: not ISO, and not `chinese`/`dangi`,
/// which are non-ISO but have no eras at all (`calendar-not-supporting-eras.js`).
pub(super) fn has_eras(calendar: &str) -> bool {
    !matches!(calendar, "iso8601" | "chinese" | "dangi")
}

/// How a bag is being read: by `from` (which takes the bag's own `calendar`) or by `with`
/// (which rejects a bag that names one — `RejectObjectWithCalendarOrTimeZone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BagMode {
    /// `Temporal.PlainDate.from(bag)` and the four siblings.
    From,
    /// `prototype.with(bag)`: the receiver's calendar wins, and a bag that carries
    /// `calendar` or `timeZone` is a `TypeError`.
    With,
}

/// `PrepareTemporalFields`: `calendar` first, then every field in alphabetical order.
///
/// `era` and `eraYear` are read only when the calendar is not ISO — for `"iso8601"` they are
/// not read at all, which `order-of-operations.js` shows by never logging them.
fn read_bag(
    interp: &mut Interp<'_>,
    kind: Kind,
    object: &Gc<JsObject>,
    mode: BagMode,
    calendar: Option<String>,
) -> JsResult<Bag> {
    // `PlainTime` has no calendar field and `ToTemporalTimeRecord` never reads one: a bag with
    // `calendar: "bogus"` is still a valid time (`PlainTime.from/order-of-operations.js`
    // passes one and expects no `get calendar`).
    let (calendar, non_iso) = match mode {
        // `with` reads *both* names and refuses either, in this order — that pair is
        // `RejectObjectWithCalendarOrTimeZone`, and every `with/order-of-operations.js`
        // records it before any field.
        BagMode::With => {
            for name in ["calendar", "timeZone"] {
                let value = interp
                    .get_property(object, name)?
                    .unwrap_or(Value::Undefined);
                if !matches!(value, Value::Undefined) {
                    return Err(interp
                        .type_error(format!("{name} is not allowed in the argument to with()")));
                }
            }
            let calendar = calendar.unwrap_or_else(|| String::from("iso8601"));
            let has_eras = has_eras(&calendar);
            (calendar, has_eras)
        }
        BagMode::From if kind == Kind::Time => (String::from("iso8601"), false),
        BagMode::From => {
            let calendar_value = interp
                .get_property(object, "calendar")?
                .unwrap_or(Value::Undefined);
            let calendar = to_bag_calendar(interp, &calendar_value)?;
            let has_eras = has_eras(&calendar);
            (calendar, has_eras)
        }
    };
    let mut bag = Bag {
        calendar,
        year: None,
        month: None,
        month_code: None,
        day: None,
        era: None,
        era_year: None,
        time: vec![None; 6],
    };
    // `era` and `eraYear` sit between `day` and `hour` alphabetically, and are read **only**
    // for a non-ISO calendar: `order-of-operations.js` on an ISO bag never logs them, so a
    // read there would be an extra entry.
    let mut era_done = false;
    for name in field_names(kind) {
        if non_iso && !era_done && *name >= "era" {
            bag.era = read_era(interp, object)?;
            bag.era_year = match read_field(interp, object, "eraYear")? {
                Some(value) => Some(to_year(interp, &value)?),
                None => None,
            };
            era_done = true;
        }
        let value = read_field(interp, object, name)?;
        let Some(value) = value else { continue };
        match *name {
            "year" => bag.year = Some(to_integer(interp, &value)?),
            "month" => bag.month = Some(to_positive(interp, &value)?),
            "day" => bag.day = Some(to_positive(interp, &value)?),
            "monthCode" => bag.month_code = Some(to_month_code(interp, &value)?),
            // The clock fields are `get`-then-convert per field, indexed by [`TIME_FIELDS`]
            // position so one table serves the reader and every consumer.
            other => {
                let index = TIME_FIELDS
                    .iter()
                    .position(|field| *field == other)
                    .unwrap_or(0);
                bag.time[index] = Some(Value::Float(to_clock(interp, &value)? as f64));
            }
        }
    }
    if non_iso && !era_done {
        bag.era = read_era(interp, object)?;
        bag.era_year = match read_field(interp, object, "eraYear")? {
            Some(value) => Some(to_year(interp, &value)?),
            None => None,
        };
    }
    // `era` without `eraYear` — or the other way round — is a `TypeError` on a non-ISO
    // calendar, and `one-of-era-erayear-undefined.js` asserts that the pair is required
    // there and ignored on ISO.
    if non_iso && bag.era.is_some() != bag.era_year.is_some() {
        return Err(interp.type_error("era and eraYear must both be present"));
    }
    Ok(bag)
}

/// A clock field already converted by [`read_bag`] — carried as a `Float` so it does not have
/// to be `Value::Int`-bounded.
pub(super) fn clock_of(value: &Value) -> i64 {
    match value {
        Value::Float(large) => *large as i64,
        Value::Int(small) => i64::from(*small),
        _ => 0,
    }
}

/// `Get(holder, name)`, treating `undefined` as absent.
pub(super) fn read_field(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    name: &str,
) -> JsResult<Option<Value>> {
    Ok(interp
        .get_property(object, name)?
        .filter(|value| !matches!(value, Value::Undefined)))
}

/// The `era` field: `ToString`, and a bad identity is the calendar's problem, not ours.
pub(super) fn read_era(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> JsResult<Option<String>> {
    match read_field(interp, object, "era")? {
        None => Ok(None),
        Some(value) => Ok(Some(interp.to_string_strict(&value)?)),
    }
}

/// Which calendar fields a bag supplied, for [`require_calendar_fields`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Presence {
    pub(super) year: bool,
    pub(super) month: bool,
    pub(super) month_code: bool,
    pub(super) day: bool,
    /// `era` and `eraYear` came as a pair, which is how they stand in for `year`.
    pub(super) era_pair: bool,
}

/// `CalendarResolveFields`' presence check: the required fields of `kind` must be there
/// before any of their values is range-checked, and a missing one is a `TypeError`.
///
/// `era`+`eraYear` stand in for `year` on the calendars that have eras; `monthCode` stands in
/// for `month` everywhere. `PlainMonthDay` needs no year.
pub(super) fn require_calendar_fields(
    interp: &Interp<'_>,
    kind: Kind,
    presence: Presence,
    is_iso: bool,
) -> JsResult<()> {
    let has_year = presence.year || (!is_iso && presence.era_pair);
    let has_month = presence.month || presence.month_code;
    let needs = match kind {
        Kind::Date | Kind::DateTime | Kind::YearMonth => {
            if !has_year {
                Some("year")
            } else if !has_month {
                Some("month")
            } else if !presence.day && kind != Kind::YearMonth {
                Some("day")
            } else {
                None
            }
        }
        Kind::MonthDay => {
            if !presence.day {
                Some("day")
            } else if !has_month {
                Some("month")
            } else {
                None
            }
        }
        Kind::Time => None,
    };
    match needs {
        None => Ok(()),
        Some(field) => Err(interp.type_error(format!("missing required property: {field}"))),
    }
}

/// Convert the bag's raw values and hand them to `temporal_rs`.
fn build_from_bag(
    interp: &mut Interp<'_>,
    kind: Kind,
    bag: Bag,
    overflow: Option<Overflow>,
) -> JsResult<Value> {
    let calendar = plain::calendar_like(&bag.calendar).map_err(|error| throw(interp, error))?;
    let mut time = TimeFields::default();
    let mut any = false;
    for (index, value) in bag.time.iter().enumerate() {
        let Some(value) = value else { continue };
        any = true;
        let clock = clock_of(value);
        match TIME_FIELDS[index] {
            "hour" => time.hour = clock,
            "minute" => time.minute = clock,
            "second" => time.second = clock,
            "millisecond" => time.millisecond = clock,
            "microsecond" => time.microsecond = clock,
            _ => time.nanosecond = clock,
        }
    }
    if kind == Kind::Time {
        if !any {
            return Err(interp.type_error("invalid PlainTime"));
        }
        let time =
            IntlPlainTime::from_partial(time, overflow).map_err(|error| throw(interp, error))?;
        return new_plain(interp, kind, time.iso_fields(), "iso8601");
    }

    // `CalendarResolveFields` checks that the required fields are **present** (a `TypeError`)
    // before it looks at their ranges; `temporal_rs` checks the year's range first, so
    // `{year: 1e9, day: 1}` came back a `RangeError` for the missing month instead of the
    // `TypeError` (`PlainDateTime/from/calendarresolvefields-error-ordering.js` and the
    // `PlainYearMonth`/`ZonedDateTime` siblings).
    require_calendar_fields(
        interp,
        kind,
        Presence {
            year: bag.year.is_some(),
            month: bag.month.is_some(),
            month_code: bag.month_code.is_some(),
            day: bag.day.is_some(),
            era_pair: bag.era.is_some() && bag.era_year.is_some(),
        },
        calendar.is_iso(),
    )?;

    // The ISO month-day path delays the `i32` check: there the year is only a leap-year probe
    // (see the `Kind::MonthDay` arm below).
    let year_checked = kind != Kind::MonthDay || !calendar.is_iso();
    let fields = plain::calendar_fields(
        match bag.year {
            Some(year) if year_checked => Some(to_year_of(interp, year)?),
            _ => None,
        },
        bag.month,
        bag.month_code,
        bag.day,
        bag.era.as_deref(),
        bag.era_year,
    )
    .map_err(|error| throw(interp, error))?;
    match kind {
        Kind::Date => {
            let date = IntlPlainDate::from_partial(fields, calendar, overflow)
                .map_err(|error| throw(interp, error))?;
            new_plain(interp, kind, date.iso_fields(), date.calendar_id())
        }
        Kind::DateTime => {
            let date_time = IntlPlainDateTime::from_partial(fields, time, calendar, overflow)
                .map_err(|error| throw(interp, error))?;
            let iso = date_time.iso_fields();
            new_plain(interp, kind, iso, date_time.calendar_id())
        }
        Kind::YearMonth => {
            let year_month = IntlPlainYearMonth::from_partial(
                quickjs_intl::temporal::types::YearMonthCalendarFields {
                    year: fields.year,
                    month: fields.month,
                    month_code: fields.month_code,
                    era: fields.era,
                    era_year: fields.era_year,
                },
                calendar,
                overflow,
            )
            .map_err(|error| throw(interp, error))?;
            let iso = year_month.iso_fields();
            new_plain(interp, kind, iso, year_month.calendar_id())
        }
        Kind::MonthDay => {
            // The ISO year is **only** a leap-year probe: `from({year: 1e15, monthCode:
            // "M02", day: 29})` constrains to 02-28 or keeps 02-29 by the *leapness* of that
            // year, never by its distance from the range
            // (`from/iso-year-used-only-for-overflow.js`). So the year is folded down to a
            // year with the same leap status (1972 leap, 1973 common) before the calendar
            // sees it. A non-ISO calendar does range-check the year, and there the `i32`
            // bound applies as usual.
            let fields = if calendar.is_iso() {
                plain::calendar_fields(
                    bag.year
                        .map(|year| if is_leap_year(year) { 1972 } else { 1973 }),
                    bag.month,
                    bag.month_code,
                    bag.day,
                    None,
                    None,
                )
                .map_err(|error| throw(interp, error))?
            } else {
                fields
            };
            let month_day = IntlPlainMonthDay::from_partial(fields, calendar, overflow)
                .map_err(|error| throw(interp, error))?;
            let iso = month_day.iso_fields();
            new_plain(interp, kind, iso, month_day.calendar_id())
        }
        Kind::Time => unreachable!("handled above"),
    }
}

/// `ToIntegerWithTruncation` already ran, so this only has to refuse what an `i32` cannot
/// carry.
pub(super) fn to_year_of(interp: &mut Interp<'_>, truncated: f64) -> JsResult<i32> {
    if truncated < f64::from(i32::MIN) || truncated > f64::from(i32::MAX) {
        return Err(interp.range_error("year out of range"));
    }
    Ok(truncated as i32)
}

/// Proleptic Gregorian leapness, for the ISO month-day path above. Done in `f64` because the
/// year may be far outside `i32` (test262 probes `1e15`).
fn is_leap_year(year: f64) -> bool {
    year % 4.0 == 0.0 && (year % 100.0 != 0.0 || year % 400.0 == 0.0)
}

// ---------------------------------------------------------------------------
// `compare`
// ---------------------------------------------------------------------------

/// `Temporal.PlainDate.compare(a, b)` and the three siblings.
fn compare_impl(interp: &mut Interp<'_>, kind: Kind, args: &[Value]) -> JsResult<Value> {
    let one = to_temporal(interp, kind, &arg(args, 0))?;
    let two = to_temporal(interp, kind, &arg(args, 1))?;
    let ordering = match kind {
        Kind::Date => one.date(interp)?.compare(&two.date(interp)?),
        Kind::Time => one.time(interp)?.compare(&two.time(interp)?),
        Kind::DateTime => one.date_time(interp)?.compare(&two.date_time(interp)?),
        Kind::YearMonth => one.year_month(interp)?.compare(&two.year_month(interp)?),
        Kind::MonthDay => {
            return Err(interp.type_error("Temporal.PlainMonthDay has no compare"));
        }
    };
    Ok(Value::Int(match ordering {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }))
}

/// `ToTemporalDate` &c. for the methods that take one plain value: no options.
///
/// The same six paths `from` walks, minus the options: a same-type fast path, a
/// `PlainDateTime`/`ZonedDateTime` projection, a string, then a fields bag.
fn to_temporal(interp: &mut Interp<'_>, kind: Kind, value: &Value) -> JsResult<Parts> {
    if let Some(converted) = fast_path(interp, kind, value)? {
        return parts(interp, &converted);
    }
    if let Value::String(text) = value {
        let text = text.to_string_lossy().into_owned();
        let converted = parse_string(interp, kind, &text)?;
        return parts(interp, &converted);
    }
    let Value::Object(object) = value else {
        return Err(interp.type_error("unsupported argument type for a Temporal plain type"));
    };
    let bag = read_bag(interp, kind, object, BagMode::From, None)?;
    let converted = build_from_bag(interp, kind, bag, None)?;
    parts(interp, &converted)
}

/// The receiver's kind, for the phase C methods that one `NativeFn` serves for several types.
fn kind_for(interp: &mut Interp<'_>, this: &Value) -> JsResult<Kind> {
    parts(interp, this).map(|taken| taken.kind)
}

/// `add` for every type that has it.
fn add(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    add_impl(interp, kind, this, args, false)
}

/// `subtract` for every type that has it.
fn subtract(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    add_impl(interp, kind, this, args, true)
}

/// `until` for every type that has it.
fn until(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    difference_impl(interp, kind, this, args, false)
}

/// `since` for every type that has it.
fn since(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    difference_impl(interp, kind, this, args, true)
}

/// `with` for every type that has it.
fn with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    with_impl(interp, kind, this, args)
}

/// `round` for the two types that have it.
fn round(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let kind = kind_for(interp, &this)?;
    round_impl(interp, kind, this, args)
}

// ---------------------------------------------------------------------------
// Phase C: arithmetic, difference, `with`, `round`, `toZonedDateTime`
// ---------------------------------------------------------------------------

/// The `DurationGroup` of a `Temporal` type, i.e. which units its differences may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    /// `PlainDate`, `PlainYearMonth`: date units only (`PlainYearMonth` without `week`/`day`).
    Date,
    /// `PlainTime`: time units only.
    Time,
    /// `PlainDateTime`: every unit.
    DateTime,
}

impl Kind {
    /// The units the type's `until`/`since` accept.
    const fn unit_kind(self) -> UnitKind {
        match self {
            Self::Date | Self::YearMonth => UnitKind::Date,
            Self::Time | Self::MonthDay => UnitKind::Time,
            Self::DateTime => UnitKind::DateTime,
        }
    }
}

/// Whether a unit is a date unit.
fn is_date_unit(unit: Unit) -> bool {
    matches!(unit, Unit::Year | Unit::Month | Unit::Week | Unit::Day)
}

/// `GetDifferenceSettings` (`Phase C`) for the five `Plain*` types.
///
/// The read order is the whole point — `largestUnit`, `roundingIncrement`, `roundingMode`,
/// `smallestUnit` — and every `until/order-of-operations.js` records it verbatim. The unit
/// group is validated only *after* all four reads
/// (`options-read-before-algorithmic-validation.js`), and the default `largestUnit` depends on
/// `smallestUnit`, which is why it is computed last.
fn read_plain_difference_settings(
    interp: &mut Interp<'_>,
    kind: Kind,
    options: &Value,
) -> JsResult<DifferenceSettings> {
    let holder = get_options_object(interp, options)?;
    let mut largest_unit = match get_option(interp, &holder, "largestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                quickjs_intl::temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    let increment = match get_option(interp, &holder, "roundingIncrement")? {
        Value::Undefined => None,
        value => {
            let number = interp.to_js_number(&value)?;
            Some(
                quickjs_intl::temporal::types::RoundingIncrement::try_from(number)
                    .map_err(|error| throw(interp, error.into()))?,
            )
        }
    };
    let rounding_mode = match get_option(interp, &holder, "roundingMode")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some(
                quickjs_intl::temporal::options::parse_rounding_mode(&text).ok_or_else(|| {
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
                quickjs_intl::temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            )
        }
    };
    // Now the unit group, then the default `largestUnit`. `PlainYearMonth` also bans `week`
    // and `day`, which is a separate check inside `temporal_rs` — doing it here first would
    // change which `RangeError` is raised for `{largestUnit: "week", smallestUnit: "second"}`.
    let unit_kind = kind.unit_kind();
    for (name, unit) in [
        ("largestUnit", largest_unit),
        ("smallestUnit", smallest_unit),
    ] {
        if let Some(unit) = unit {
            // `"auto"` is only ever a `largestUnit` value, and it means "the default".
            if unit == Unit::Auto {
                if name == "smallestUnit" {
                    return Err(interp.range_error("smallestUnit cannot be \"auto\""));
                }
                continue;
            }
            let ok = match unit_kind {
                UnitKind::Date => is_date_unit(unit),
                UnitKind::Time => quickjs_intl::temporal::options::is_time_unit(unit),
                UnitKind::DateTime => true,
            };
            if !ok {
                let group = if unit_kind == UnitKind::Time {
                    "a time unit"
                } else {
                    "a date unit"
                };
                return Err(interp.range_error(format!("{name} must be {group}")));
            }
        }
    }
    if largest_unit.is_none() || largest_unit == Some(Unit::Auto) {
        largest_unit = Some(default_largest_unit(kind, smallest_unit));
    }
    let mut settings = DifferenceSettings::default();
    settings.largest_unit = largest_unit;
    settings.smallest_unit = smallest_unit;
    settings.rounding_mode = rounding_mode;
    settings.increment = increment;
    Ok(settings)
}

/// The `largestUnit` a difference defaults to when the caller left it unset.
///
/// `LargerOfTwoUnits(smallestLargestDefaultUnit, smallestUnit)` — for the date types the
/// default is `"day"`, for the time types `"hour"`, and for `PlainDateTime` `"day"` unless
/// `smallestUnit` is a *date* unit, in which case that unit wins.
fn default_largest_unit(kind: Kind, smallest: Option<Unit>) -> Unit {
    let fallback = match kind {
        Kind::Time => Unit::Hour,
        Kind::YearMonth => Unit::Year,
        Kind::Date | Kind::DateTime => Unit::Day,
        Kind::MonthDay => Unit::Hour,
    };
    // `LargerOfTwoUnits` = the *coarser* one, and the enum is ordered fine-to-coarse.
    match smallest {
        Some(unit) if unit > fallback => unit,
        _ => fallback,
    }
}

/// `Temporal.PlainDate.prototype.add` and `.subtract` (and the four siblings).
///
/// `ToTemporalDuration` first, **then** `GetOptionsObject`/`GetTemporalOverflowOption` — the
/// order `add/order-of-operations.js` records, and the reason
/// `add(fields, null)` reports the duration fields' conversions and not the options type.
fn add_impl(
    interp: &mut Interp<'_>,
    kind: Kind,
    this: Value,
    args: &[Value],
    negate: bool,
) -> JsResult<Value> {
    let taken = parts_as(interp, &this, kind)?;
    let duration = super::to_temporal_duration_with(interp, &arg(args, 0), true)?;
    // `PlainTime.has no calendar`, so `add`/`subtract` **ignore the options entirely** —
    // not "accept an empty bag" but "never look": `options-ignored.js` passes `null`, a
    // `Symbol()` and a bag whose `overflow` getter throws, and all eleven succeed.
    if kind == Kind::Time {
        let time = taken.time(interp)?;
        let result = if negate {
            time.subtract(&duration)
        } else {
            time.add(&duration)
        }
        .map_err(|error| throw(interp, error))?;
        return new_plain(interp, kind, result.iso_fields(), &taken.calendar);
    }
    let options = get_options_object(interp, &arg(args, 1))?;
    let overflow = read_overflow(interp, &options)?;
    let duration = if negate { duration.negated() } else { duration };
    let result = match kind {
        Kind::Date => {
            let date = taken.date(interp)?;
            date.add(&duration, overflow)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::DateTime => {
            let date_time = taken.date_time(interp)?;
            date_time
                .add(&duration, overflow)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::YearMonth => {
            let year_month = taken.year_month(interp)?;
            year_month
                .add(&duration, overflow.unwrap_or(Overflow::Constrain))
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::Time => {
            let time = taken.time(interp)?;
            time.add(&duration)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::MonthDay => {
            return Err(interp.type_error("Temporal.PlainMonthDay has no add"));
        }
    };
    new_plain(interp, kind, result, &taken.calendar)
}

/// `Temporal.PlainDate.prototype.until` and `.since` (and the four siblings).
fn difference_impl(
    interp: &mut Interp<'_>,
    kind: Kind,
    this: Value,
    args: &[Value],
    negate: bool,
) -> JsResult<Value> {
    let taken = parts_as(interp, &this, kind)?;
    let other = to_temporal(interp, kind, &arg(args, 0))?;
    let settings = read_plain_difference_settings(interp, kind, &arg(args, 1))?;
    let duration = match kind {
        Kind::Date => {
            let one = taken.date(interp)?;
            let two = other.date(interp)?;
            if negate {
                one.since(&two, settings)
            } else {
                one.until(&two, settings)
            }
        }
        Kind::Time => {
            let one = taken.time(interp)?;
            let two = other.time(interp)?;
            if negate {
                one.since(&two, settings)
            } else {
                one.until(&two, settings)
            }
        }
        Kind::DateTime => {
            let one = taken.date_time(interp)?;
            let two = other.date_time(interp)?;
            if negate {
                one.since(&two, settings)
            } else {
                one.until(&two, settings)
            }
        }
        Kind::YearMonth => {
            let one = taken.year_month(interp)?;
            let two = other.year_month(interp)?;
            if negate {
                one.since(&two, settings)
            } else {
                one.until(&two, settings)
            }
        }
        Kind::MonthDay => {
            return Err(interp.type_error("Temporal.PlainMonthDay has no until"));
        }
    };
    let duration = duration.map_err(|error| throw(interp, error))?;
    super::new_duration(interp, &duration)
}

/// `Temporal.PlainDate.prototype.with` and the four siblings.
///
/// The receiver's calendar wins: `with` refuses a bag carrying `calendar` or `timeZone`
/// (`RejectObjectWithCalendarOrTimeZone`), merges the bag's fields over the receiver's own,
/// and only then reads `overflow`.
fn with_impl(interp: &mut Interp<'_>, kind: Kind, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, kind)?;
    let raw = arg(args, 0);
    let Value::Object(object) = &raw else {
        return Err(interp.type_error("with() needs a fields object"));
    };
    // `RejectObjectWithCalendarOrTimeZone` step 1: a Temporal object is refused outright,
    // **without** reading `calendar` or `timeZone` from it — `plaindatelike-invalid.js`
    // defines both as throwing getters to prove the slot check comes first.
    if kind_of(interp, object).is_some()
        || interp
            .internal_get(object, super::SLOT_ISO_FIELDS)
            .is_some()
    {
        return Err(interp.type_error("with() needs a plain object, not a Temporal value"));
    }
    let calendar = Some(taken.calendar.clone());
    let bag = read_bag(interp, kind, object, BagMode::With, calendar)?;
    let options = get_options_object(interp, &arg(args, 1))?;
    let overflow = read_overflow(interp, &options)?;
    let result = match kind {
        Kind::Date => {
            let date = taken.date(interp)?;
            date.with(bag.calendar_fields(interp)?, overflow)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::DateTime => {
            let date_time = taken.date_time(interp)?;
            date_time
                .with(
                    bag.calendar_fields(interp)?,
                    bag.partial_time(interp, overflow)?,
                    overflow,
                )
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::Time => {
            let time = taken.time(interp)?;
            time.with(bag.partial_time(interp, overflow)?, overflow)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::YearMonth => {
            let year_month = taken.year_month(interp)?;
            let fields = bag.calendar_fields(interp)?;
            year_month
                .with(
                    quickjs_intl::temporal::types::YearMonthCalendarFields {
                        year: fields.year,
                        month: fields.month,
                        month_code: fields.month_code,
                        era: fields.era,
                        era_year: fields.era_year,
                    },
                    overflow,
                )
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
        Kind::MonthDay => {
            let month_day = taken.month_day(interp)?;
            month_day
                .with(bag.calendar_fields(interp)?, overflow)
                .map_err(|error| throw(interp, error))?
                .iso_fields()
        }
    };
    new_plain(interp, kind, result, &taken.calendar)
}

impl Bag {
    /// The bag as the `temporal_rs` field struct the calendar algorithms take.
    fn calendar_fields(&self, interp: &mut Interp<'_>) -> JsResult<CalendarFields> {
        let _ = interp;
        plain::calendar_fields(
            self.year.map(|year| year as i32),
            self.month,
            self.month_code,
            self.day,
            self.era.as_deref(),
            self.era_year,
        )
        .map_err(|error| throw(interp, error))
    }

    /// The clock fields as `temporal_rs`'s partial, for `with`.
    ///
    /// Only negatives are resolved here, because a partial's `u8`/`u16` cannot carry them and
    /// the distinction is observable: `{hour: -1}` with `overflow: "reject"` is a
    /// `RangeError` while with the default it constrains to `0`
    /// (`with/throws-if-time-is-invalid-when-overflow-is-reject.js`). Everything above each
    /// field's own range is passed through untouched so the calendar's own overflow check
    /// sees it.
    fn partial_time(
        &self,
        interp: &Interp<'_>,
        overflow: Option<Overflow>,
    ) -> JsResult<PartialTime> {
        let mut partial = PartialTime::default();
        let reject = overflow == Some(Overflow::Reject);
        for (index, value) in self.time.iter().enumerate() {
            let Some(value) = value else { continue };
            let raw = clock_of(value);
            if raw < 0 && reject {
                return Err(interp.range_error("time field out of range"));
            }
            let clock = raw.max(0);
            let wide = || Some(clock.min(i64::from(u16::MAX)) as u16);
            match TIME_FIELDS[index] {
                "hour" => partial.hour = Some(clock.min(i64::from(u8::MAX)) as u8),
                "minute" => partial.minute = Some(clock.min(i64::from(u8::MAX)) as u8),
                "second" => partial.second = Some(clock.min(i64::from(u8::MAX)) as u8),
                "millisecond" => partial.millisecond = wide(),
                "microsecond" => partial.microsecond = wide(),
                _ => partial.nanosecond = wide(),
            }
        }
        Ok(partial)
    }
}

/// The options of `round()`: a string shorthand becomes `{smallestUnit}`, then the three
/// options are read in order.
fn read_round_options(
    interp: &mut Interp<'_>,
    raw: &Value,
) -> JsResult<quickjs_intl::temporal::types::RoundingOptions> {
    let raw = raw.clone();
    if matches!(raw, Value::Undefined) {
        return Err(interp.type_error("an options argument is required for round()"));
    }
    let options = match &raw {
        Value::String(_) => {
            let text = interp.to_string_strict(&raw)?;
            quickjs_intl::temporal::options::parse_unit(&text)
                .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?;
            // A *fresh* object with only `smallestUnit` on it, so a polluted
            // `Object.prototype` cannot contribute `roundingIncrement`
            // (`string-shorthand-no-object-prototype-pollution.js`).
            let bag = interp.box_alloc(interp.try_new_object(None))?;
            bag.define(
                "smallestUnit",
                Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, true),
            );
            Some(bag)
        }
        _ => get_options_object(interp, &raw)?,
    };
    super::read_rounding_options(interp, &options)
}

/// `Temporal.PlainTime.prototype.round` / `PlainDateTime`'s.
fn round_impl(interp: &mut Interp<'_>, kind: Kind, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, kind)?;
    let options = read_round_options(interp, &arg(args, 0))?;
    let result = match kind {
        Kind::Time => taken
            .time(interp)?
            .round(options)
            .map_err(|error| throw(interp, error))?
            .iso_fields(),
        Kind::DateTime => taken
            .date_time(interp)?
            .round(options)
            .map_err(|error| throw(interp, error))?
            .iso_fields(),
        _ => return Err(interp.type_error("this type has no round")),
    };
    new_plain(interp, kind, result, &taken.calendar)
}

/// `Temporal.PlainDate.prototype.toZonedDateTime`.
fn to_zoned_date_time(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::Date)?;
    let raw = arg(args, 0);
    // Two shapes: a bare time-zone argument, or `{ timeZone, plainTime }`. Both read
    // `timeZone` first, then `plainTime`, then convert the time — which is what
    // `toZonedDateTime/order-of-operations.js` records.
    let (time_zone, plain_time) = match &raw {
        Value::Object(object)
            if interp
                .internal_get(object, super::SLOT_ISO_FIELDS)
                .is_none()
                && kind_of(interp, object).is_none() =>
        {
            let zone_value = interp
                .get_property(object, "timeZone")?
                .unwrap_or(Value::Undefined);
            let zone = super::to_time_zone(interp, &zone_value)?;
            let time_value = interp
                .get_property(object, "plainTime")?
                .unwrap_or(Value::Undefined);
            let time = match &time_value {
                Value::Undefined => None,
                value => {
                    let converted = to_temporal_time(interp, value)?;
                    Some(converted.time(interp)?)
                }
            };
            (zone, time)
        }
        Value::String(_) => (super::to_time_zone(interp, &raw)?, None),
        _ => return Err(interp.type_error("toZonedDateTime needs a time zone")),
    };
    let date = taken.date(interp)?;
    let zoned = date
        .to_zoned_date_time(time_zone, plain_time)
        .map_err(|error| throw(interp, error))?;
    super::zoned::new_zoned(interp, &zoned)
}

/// `GetTemporalDisambiguationOption`.
pub(super) fn read_disambiguation(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
) -> JsResult<Disambiguation> {
    match get_option(interp, options, "disambiguation")? {
        Value::Undefined => Ok(Disambiguation::Compatible),
        value => {
            let text = interp.to_string_strict(&value)?;
            text.parse()
                .map_err(|_| interp.range_error(format!("{text:?} is not a valid disambiguation")))
        }
    }
}

/// `Temporal.PlainDateTime.prototype.toZonedDateTime`.
fn date_time_to_zoned(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::DateTime)?;
    let zone = super::to_time_zone(interp, &arg(args, 0))?;
    // The options follow the zone, not the other way round:
    // `PlainDateTime/prototype/toZonedDateTime/order-of-operations.js` logs `disambiguation`
    // alone, and a wrong-type zone must fail before an options bag is touched.
    let options = get_options_object(interp, &arg(args, 1))?;
    let disambiguation = read_disambiguation(interp, &options)?;
    let date_time = taken.date_time(interp)?;
    let zoned = date_time
        .to_zoned_date_time(zone, disambiguation)
        .map_err(|error| throw(interp, error))?;
    super::zoned::new_zoned(interp, &zoned)
}

// ---------------------------------------------------------------------------
// Prototype accessors
// ---------------------------------------------------------------------------

/// `year`, `month`, `day`, `monthCode`, … — each one dispatches on the receiver's kind.
///
/// One function per *field* rather than per (type, field) pair: the accessor a prototype holds
/// is a bare `fn` with no state, and the field it reads is fixed by which function it is,
/// while the type comes from the receiver's slot.
fn get_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Date => taken.date(interp)?.year(),
        Kind::DateTime => taken.date_time(interp)?.year(),
        Kind::YearMonth => taken.year_month(interp)?.year(),
        _ => return Err(interp.type_error("not a Temporal type with a year")),
    };
    Ok(Value::Int(value))
}

fn get_month(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Date => taken.date(interp)?.month(),
        Kind::DateTime => taken.date_time(interp)?.month(),
        Kind::YearMonth => taken.year_month(interp)?.month(),
        _ => return Err(interp.type_error("not a Temporal type with a month")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_month_code(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let code = match taken.kind {
        Kind::Date => taken.date(interp)?.month_code(),
        Kind::DateTime => taken.date_time(interp)?.month_code(),
        Kind::YearMonth => taken.year_month(interp)?.month_code(),
        Kind::MonthDay => taken.month_day(interp)?.month_code(),
        Kind::Time => return Err(interp.type_error("not a Temporal type with a monthCode")),
    };
    interp.box_alloc(interp.try_string(code.as_str()))
}

fn get_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Date => taken.date(interp)?.day(),
        Kind::DateTime => taken.date_time(interp)?.day(),
        Kind::MonthDay => taken.month_day(interp)?.day(),
        _ => return Err(interp.type_error("not a Temporal type with a day")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_hour(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.hour(),
        Kind::DateTime => taken.date_time(interp)?.hour(),
        _ => return Err(interp.type_error("not a Temporal type with an hour")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_minute(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.minute(),
        Kind::DateTime => taken.date_time(interp)?.minute(),
        _ => return Err(interp.type_error("not a Temporal type with a minute")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_second(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.second(),
        Kind::DateTime => taken.date_time(interp)?.second(),
        _ => return Err(interp.type_error("not a Temporal type with a second")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_millisecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.millisecond(),
        Kind::DateTime => taken.date_time(interp)?.millisecond(),
        _ => return Err(interp.type_error("not a Temporal type with a millisecond")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_microsecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.microsecond(),
        Kind::DateTime => taken.date_time(interp)?.microsecond(),
        _ => return Err(interp.type_error("not a Temporal type with a microsecond")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_nanosecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let value = match taken.kind {
        Kind::Time => taken.time(interp)?.nanosecond(),
        Kind::DateTime => taken.date_time(interp)?.nanosecond(),
        _ => return Err(interp.type_error("not a Temporal type with a nanosecond")),
    };
    Ok(Value::Int(i32::from(value)))
}

fn get_calendar_id(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    if !taken.kind.has_calendar() {
        return Err(interp.type_error("Temporal.PlainTime has no calendarId"));
    }
    interp.box_alloc(interp.try_string(taken.calendar))
}

fn get_era(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let era = match taken.kind {
        Kind::Date => taken.date(interp)?.era(),
        Kind::DateTime => taken.date_time(interp)?.era(),
        Kind::YearMonth => taken.year_month(interp)?.era(),
        Kind::MonthDay => month_day_era(interp, &taken)?,
        Kind::Time => return Err(interp.type_error("not a Temporal type with an era")),
    };
    Ok(match era {
        Some(text) => interp.box_alloc(interp.try_string(text))?,
        None => Value::Undefined,
    })
}

/// A `PlainMonthDay`'s era, which `temporal_rs` reaches through its month-day wrapper only
/// indirectly: the reference day's calendar fields are the month-day's own.
fn month_day_era(interp: &Interp<'_>, taken: &Parts) -> JsResult<Option<String>> {
    let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
        .map_err(|error| throw(interp, error))?;
    Ok(date.era())
}

fn get_era_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let year = match taken.kind {
        Kind::Date => taken.date(interp)?.era_year(),
        Kind::DateTime => taken.date_time(interp)?.era_year(),
        Kind::YearMonth => taken.year_month(interp)?.era_year(),
        Kind::MonthDay => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.era_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with an eraYear")),
    };
    Ok(match year {
        Some(value) => Value::Int(value),
        None => Value::Undefined,
    })
}

fn get_in_leap_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let leap = match taken.kind {
        Kind::Date => taken.date(interp)?.in_leap_year(),
        Kind::DateTime => taken.date_time(interp)?.in_leap_year(),
        Kind::YearMonth => taken.year_month(interp)?.in_leap_year(),
        Kind::MonthDay => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.in_leap_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with a leap year")),
    };
    Ok(Value::Bool(leap))
}

fn get_days_in_month(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let days = match taken.kind {
        Kind::Date => taken.date(interp)?.days_in_month(),
        Kind::DateTime => taken.date_time(interp)?.days_in_month(),
        Kind::YearMonth => taken.year_month(interp)?.days_in_month(),
        Kind::MonthDay => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.days_in_month()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with daysInMonth")),
    };
    Ok(Value::Int(i32::from(days)))
}

fn get_days_in_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let days = match taken.kind {
        Kind::Date => taken.date(interp)?.days_in_year(),
        Kind::DateTime => taken.date_time(interp)?.days_in_year(),
        Kind::YearMonth => taken.year_month(interp)?.days_in_year(),
        Kind::MonthDay => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.days_in_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with daysInYear")),
    };
    Ok(Value::Int(i32::from(days)))
}

fn get_days_in_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let days = match taken.kind {
        Kind::Date => taken.date(interp)?.days_in_week(),
        Kind::DateTime => taken.date_time(interp)?.days_in_week(),
        Kind::MonthDay | Kind::YearMonth => 7,
        Kind::Time => return Err(interp.type_error("not a Temporal type with daysInWeek")),
    };
    Ok(Value::Int(i32::from(days)))
}

fn get_months_in_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let months = match taken.kind {
        Kind::Date => taken.date(interp)?.months_in_year(),
        Kind::DateTime => taken.date_time(interp)?.months_in_year(),
        Kind::YearMonth => taken.year_month(interp)?.months_in_year(),
        Kind::MonthDay => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.months_in_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with monthsInYear")),
    };
    Ok(Value::Int(i32::from(months)))
}

fn get_day_of_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let day = match taken.kind {
        Kind::Date => taken.date(interp)?.day_of_year(),
        Kind::DateTime => taken.date_time(interp)?.day_of_year(),
        Kind::MonthDay | Kind::YearMonth => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.day_of_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with dayOfYear")),
    };
    Ok(Value::Int(i32::from(day)))
}

fn get_day_of_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let day = match taken.kind {
        Kind::Date => taken.date(interp)?.day_of_week(),
        Kind::DateTime => taken.date_time(interp)?.day_of_week(),
        Kind::MonthDay | Kind::YearMonth => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.day_of_week()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with dayOfWeek")),
    };
    Ok(Value::Int(i32::from(day)))
}

fn get_week_of_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let week = match taken.kind {
        Kind::Date => taken.date(interp)?.week_of_year(),
        Kind::DateTime => taken.date_time(interp)?.week_of_year(),
        Kind::MonthDay | Kind::YearMonth => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.week_of_year()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with weekOfYear")),
    };
    Ok(match week {
        Some(value) => Value::Int(i32::from(value)),
        None => Value::Undefined,
    })
}

fn get_year_of_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let year = match taken.kind {
        Kind::Date => taken.date(interp)?.year_of_week(),
        Kind::DateTime => taken.date_time(interp)?.year_of_week(),
        Kind::MonthDay | Kind::YearMonth => {
            let date = IntlPlainDate::from_iso_fields(taken.fields(), taken.calendar(interp)?)
                .map_err(|error| throw(interp, error))?;
            date.year_of_week()
        }
        Kind::Time => return Err(interp.type_error("not a Temporal type with yearOfWeek")),
    };
    Ok(match year {
        Some(value) => Value::Int(value),
        None => Value::Undefined,
    })
}

/// `Temporal.PlainYearMonth.prototype.referenceISODay`: the day in the slot.
fn get_reference_iso_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::YearMonth)?;
    let _ = taken.year_month(interp)?;
    Ok(Value::Int(taken.iso[2] as i32))
}

/// `Temporal.PlainMonthDay.prototype.referenceISOYear`: the year in the slot.
fn get_reference_iso_year(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::MonthDay)?;
    let _ = taken.month_day(interp)?;
    Ok(Value::Int(taken.iso[0] as i32))
}

// ---------------------------------------------------------------------------
// Prototype methods
// ---------------------------------------------------------------------------

fn equals(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let other = to_temporal(interp, taken.kind, &arg(args, 0))?;
    if other.calendar != taken.calendar {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(other.iso == taken.iso))
}

fn value_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    parts(interp, &this)?;
    Err(interp.type_error("cannot convert a Temporal value to a primitive"))
}

/// `toString()` with no options, which is `toJSON`.
fn to_json(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    render(interp, &this, None)
}

fn to_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let options = get_options_object(interp, &arg(args, 0))?;
    render(interp, &this, options.as_ref())
}

/// The shared body of `toString`/`toJSON`.
///
/// `calendarName` is read **first** for the three date-ish types and the empty options bag for
/// `PlainTime` has no such field; `PlainDateTime` reads it and then the three rounding
/// options, which is the order `order-of-operations.js` records.
fn render(
    interp: &mut Interp<'_>,
    this: &Value,
    options: Option<&Gc<JsObject>>,
) -> JsResult<Value> {
    let taken = parts(interp, this)?;
    let holder = options.cloned();
    match taken.kind {
        Kind::Time => {
            let rounding = super::read_to_string_rounding(interp, &holder, "PlainTime")?;
            let text = taken.time(interp)?.to_iso_string(rounding.to_rs());
            let text = text.map_err(|error| throw(interp, error))?;
            interp.box_alloc(interp.try_string(text))
        }
        Kind::Date => {
            let display = read_calendar_name(interp, &holder)?;
            interp.box_alloc(interp.try_string(taken.date(interp)?.to_iso_string(display)))
        }
        Kind::YearMonth => {
            let display = read_calendar_name(interp, &holder)?;
            Ok(interp
                .box_alloc(interp.try_string(taken.year_month(interp)?.to_iso_string(display)))?)
        }
        Kind::MonthDay => {
            let display = read_calendar_name(interp, &holder)?;
            Ok(interp
                .box_alloc(interp.try_string(taken.month_day(interp)?.to_iso_string(display)))?)
        }
        Kind::DateTime => {
            let display = read_calendar_name(interp, &holder)?;
            let rounding = super::read_to_string_rounding(interp, &holder, "PlainDateTime")?;
            let text = taken
                .date_time(interp)?
                .to_iso_string(rounding.to_rs(), display);
            let text = text.map_err(|error| throw(interp, error))?;
            interp.box_alloc(interp.try_string(text))
        }
    }
}

/// `GetTemporalCalendarNameOption`: read `calendarName` and map it onto the four values.
fn read_calendar_name(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
) -> JsResult<quickjs_intl::temporal::types::DisplayCalendar> {
    match get_option(interp, options, "calendarName")? {
        Value::Undefined => Ok(quickjs_intl::temporal::types::DisplayCalendar::Auto),
        value => {
            let text = interp.to_string_strict(&value)?;
            plain::parse_display_calendar(&text).map_err(|error| throw(interp, error))
        }
    }
}

/// The clock fields a `PlainTime`/`PlainDateTime` carries, or `None` for the date-only types.
///
/// `Intl.DateTimeFormat` needs this because the date-only types format at **noon** while a
/// `PlainDateTime` formats at its own clock (`temporal-objects-format-with-era.js`).
pub fn clock_of_value(
    interp: &Interp<'_>,
    value: &Value,
) -> Option<quickjs_intl::temporal::TimeFields> {
    let Value::Object(object) = value else {
        return None;
    };
    let kind = kind_of(interp, object)?;
    if !matches!(kind, Kind::Time | Kind::DateTime) {
        return None;
    }
    let taken = parts(interp, value).ok()?;
    Some(TimeFields {
        hour: taken.iso[3],
        minute: taken.iso[4],
        second: taken.iso[5],
        millisecond: taken.iso[6],
        microsecond: taken.iso[7],
        nanosecond: taken.iso[8],
    })
}

/// The nine ISO fields of a `Temporal` value, for `Intl.DateTimeFormat`'s
/// `ToDateTimeFormattable`.
///
/// `None` for anything that is not a `Temporal` plain type. A `ZonedDateTime` is a separate
/// question — `format()` refuses it — so it answers [`Formattable::ZonedDateTime`] instead of
/// its fields: it *has* ISO fields, but formatting it as a wall clock would be wrong.
pub fn formattable_of(
    interp: &Interp<'_>,
    value: &Value,
) -> Option<quickjs_intl::temporal::IsoFields> {
    let Value::Object(object) = value else {
        return None;
    };
    let mut fields = None;
    for kind in [
        Kind::Date,
        Kind::Time,
        Kind::DateTime,
        Kind::YearMonth,
        Kind::MonthDay,
    ] {
        if let Some(Value::Object(array)) = interp.internal_get(object, kind.slot())
            && let Some(elements) = array.array_elements()
        {
            let mut iso = [0i64; 9];
            for (slot, element) in iso.iter_mut().zip(elements) {
                *slot = match element {
                    Value::Int(small) => i64::from(small),
                    Value::Float(large) => large as i64,
                    _ => 0,
                };
            }
            fields = Some(IsoFields {
                year: iso[0] as i32,
                month: iso[1] as u8,
                day: iso[2] as u8,
                hour: iso[3] as u8,
                minute: iso[4] as u8,
                second: iso[5] as u8,
                millisecond: iso[6] as u16,
                microsecond: iso[7] as u16,
                nanosecond: iso[8] as u16,
            });
            break;
        }
    }
    fields
}

/// Whether a value is a `Temporal.ZonedDateTime`, which `DateTimeFormat.prototype.format`
/// refuses (it is not a wall-clock value) while `toLocaleString` accepts it.
pub fn is_zoned_date_time(interp: &Interp<'_>, value: &Value) -> bool {
    let Value::Object(object) = value else {
        return false;
    };
    // A `ZonedDateTime` is the one `Temporal` object with an ISO-field slot and no plain kind
    // tag; the plain types all carry `SLOT_KIND`.
    interp
        .internal_get(object, super::SLOT_ISO_FIELDS)
        .is_some()
        && kind_of(interp, object).is_none()
}

/// One side of a `formatRange`, as the two things the check needs plus its wall clock.
///
/// `Intl`-only: the kind it carries is `quickjs-intl`'s `TemporalKind`, which is part of the
/// `intl` module — a `temporal`-only build has no formatter to give it to.
#[cfg(feature = "intl")]
pub(crate) struct RangeFormattable {
    /// Which of the five kinds it is: two *different* kinds are a `TypeError`
    /// (`SameTemporalType`), and the kind also picks the per-type format record.
    pub(crate) kind: quickjs_intl::intl::datetime::TemporalKind,
    /// Its calendar identifier, so two *different* calendars are a `RangeError`.
    pub(crate) calendar: String,
    /// The epoch milliseconds its wall clock reads as.
    pub(crate) millis: f64,
}

/// [`RangeFormattable`] for a `Temporal` plain value, `None` for anything else.
///
/// # Errors
///
/// Never today; the signature leaves room for a future refused shape.
#[cfg(feature = "intl")]
pub(crate) fn range_formattable(
    interp: &Interp<'_>,
    value: &Value,
) -> JsResult<Option<RangeFormattable>> {
    let Some((millis, kind)) = plain_millis(interp, value) else {
        return Ok(None);
    };
    let Value::Object(object) = value else {
        return Ok(None);
    };
    let calendar = match interp.internal_get(object, SLOT_CALENDAR) {
        Some(Value::String(text)) => text.to_string_lossy().into_owned(),
        _ => String::from("iso8601"),
    };
    Ok(Some(RangeFormattable {
        kind,
        calendar,
        millis,
    }))
}

/// Which of the five plain types a value is, or `None` for anything else.
///
/// `Intl.DateTimeFormat`'s `SameTemporalType` needs to *name* the type (not just agree that it
/// is one), and a `ZonedDateTime` is deliberately not one of the five.
pub(crate) fn kind_of_value(interp: &Interp<'_>, value: &Value) -> Option<Kind> {
    let Value::Object(object) = value else {
        return None;
    };
    kind_of(interp, object)
}

/// `IsTemporalObject`: whether a value is any of the seven `Temporal` types `Intl` formats —
/// the five plain ones here, plus `ZonedDateTime` and `Instant`.
pub fn is_temporal_object(interp: &Interp<'_>, value: &Value) -> bool {
    is_temporal_plain(interp, value) || is_zoned_date_time(interp, value)
}

/// Whether a value is one of the five `Temporal` plain types.
pub fn is_temporal_plain(interp: &Interp<'_>, value: &Value) -> bool {
    let Value::Object(object) = value else {
        return false;
    };
    kind_of(interp, object).is_some()
}

/// The epoch milliseconds a `Temporal` plain value formats as, with `isPlain` implied, plus
/// which of the five types it is.
///
/// `HandleDateTimeTemporalDate`/`YearMonth`/`MonthDay` substitute **noon** for the absent
/// clock fields, which is observable as soon as `hour` is in the options; a
/// `PlainDateTime`/`PlainTime` supplies its own. The kind is what
/// `CreateDateTimeFormat`'s per-type format records are keyed by
/// (`[[TemporalPlainDateFormat]]` …), so `Intl.DateTimeFormat` cannot narrow the format
/// without it.
///
/// `None` when the value is not a plain `Temporal` value.
#[cfg(feature = "intl")]
pub fn plain_millis(
    interp: &Interp<'_>,
    value: &Value,
) -> Option<(f64, quickjs_intl::intl::datetime::TemporalKind)> {
    let Value::Object(object) = value else {
        return None;
    };
    let kind = kind_of(interp, object)?;
    let mut fields = formattable_of(interp, value)?;
    fields.hour = 12;
    fields.minute = 0;
    fields.second = 0;
    fields.millisecond = 0;
    fields.microsecond = 0;
    fields.nanosecond = 0;
    // A `PlainDateTime`/`PlainTime` keeps its own clock; the date-only types take noon.
    if let Some(own) = clock_of_value(interp, value) {
        fields.hour = own.hour as u8;
        fields.minute = own.minute as u8;
        fields.second = own.second as u8;
        fields.millisecond = own.millisecond as u16;
        fields.microsecond = own.microsecond as u16;
        fields.nanosecond = own.nanosecond as u16;
    }
    Some((iso_fields_millis(fields), temporal_kind(kind)))
}

/// The crate-side name for one of the five plain kinds.
///
/// `quickjs_intl` owns `TemporalKind` because `CreateDateTimeFormat` lives there — see
/// [`quickjs_intl::intl::datetime::TemporalKind`].
#[cfg(feature = "intl")]
fn temporal_kind(kind: Kind) -> quickjs_intl::intl::datetime::TemporalKind {
    use quickjs_intl::intl::datetime::TemporalKind;
    match kind {
        Kind::Date => TemporalKind::Date,
        Kind::Time => TemporalKind::Time,
        Kind::DateTime => TemporalKind::DateTime,
        Kind::YearMonth => TemporalKind::YearMonth,
        Kind::MonthDay => TemporalKind::MonthDay,
    }
}

/// Days since the epoch for a proleptic Gregorian triple, by Howard Hinnant's
/// `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The epoch milliseconds of nine ISO fields read as UTC.
#[allow(clippy::cast_precision_loss)]
pub fn iso_fields_millis(fields: quickjs_intl::temporal::IsoFields) -> f64 {
    let days = days_from_civil(
        i64::from(fields.year),
        i64::from(fields.month),
        i64::from(fields.day),
    );
    let millis = days * 86_400_000
        + i64::from(fields.hour) * 3_600_000
        + i64::from(fields.minute) * 60_000
        + i64::from(fields.second) * 1_000
        + i64::from(fields.millisecond);
    millis as f64
}

/// `Temporal.Plain*.prototype.toLocaleString`.
///
/// §`ToDateTimeFormattable` + `FormatDateTime`: a `Plain*` value formats as its own ISO
/// fields, with the formatter's time zone *not* applied (a wall-clock time has no instant to
/// put in a zone). With the `intl` feature off there is nothing to format with, so the
/// `TypeError` the reference would never raise is the honest answer.
fn to_locale_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    #[cfg_attr(not(feature = "intl"), allow(unused_variables))]
    let fields = taken.fields();
    #[cfg(feature = "intl")]
    {
        let locales = arg(args, 0);
        let options = arg(args, 1);
        // One entry point per type is a `TemporalKind`: the narrowing that a `format()` call
        // does (and its `TypeError` when the request does not overlap the type) lives in the
        // bundle, so a `PlainTime` with `{dateStyle: "short"}` throws here too.
        let kind = match taken.kind {
            Kind::Date => quickjs_intl::intl::datetime::TemporalKind::Date,
            Kind::Time => quickjs_intl::intl::datetime::TemporalKind::Time,
            Kind::DateTime => quickjs_intl::intl::datetime::TemporalKind::DateTime,
            Kind::YearMonth => quickjs_intl::intl::datetime::TemporalKind::YearMonth,
            Kind::MonthDay => quickjs_intl::intl::datetime::TemporalKind::MonthDay,
        };
        let text = crate::builtins::intl::format_temporal_for_to_locale_string(
            interp,
            fields,
            &taken.calendar,
            kind,
            locales,
            options,
        )?;
        interp.box_alloc(interp.try_string(text))
    }
    #[cfg(not(feature = "intl"))]
    {
        let _ = args;
        Err(interp.type_error(
            "Temporal values need Intl for toLocaleString, which this build does not install",
        ))
    }
}

/// `Temporal.PlainDate.prototype.withCalendar` / `PlainDateTime`'s.
fn with_calendar(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let calendar = match &arg(args, 0) {
        Value::String(text) => {
            let text = text.to_string_lossy().into_owned();
            plain::calendar_like(&text).map_err(|error| throw(interp, error))?;
            text
        }
        // A Temporal object — including a `ZonedDateTime`, which carries no calendar slot in
        // phase A — is one of the five shapes `ToTemporalCalendar` takes by slot, never through
        // the `calendar` getter (`calendar-temporal-object.js` defines a logging one).
        Value::Object(object) => {
            if let Some(Value::String(text)) = interp.internal_get(object, SLOT_CALENDAR) {
                text.to_string_lossy().into_owned()
            } else if interp
                .internal_get(object, super::SLOT_ISO_FIELDS)
                .is_some()
            {
                String::from("iso8601")
            } else {
                return Err(interp.type_error("invalid calendar"));
            }
        }
        _ => return Err(interp.type_error("invalid calendar")),
    };
    let fields = taken.fields();
    let calendar_value = plain::calendar_like(&calendar).map_err(|error| throw(interp, error))?;
    match taken.kind {
        Kind::Date => {
            let date = IntlPlainDate::from_iso_fields(fields, calendar_value)
                .map_err(|error| throw(interp, error))?;
            new_plain(interp, taken.kind, date.iso_fields(), date.calendar_id())
        }
        Kind::DateTime => {
            let date_time = IntlPlainDateTime::from_iso_fields(fields, calendar_value)
                .map_err(|error| throw(interp, error))?;
            let iso = date_time.iso_fields();
            new_plain(interp, taken.kind, iso, date_time.calendar_id())
        }
        _ => Err(interp.type_error("this type has no withCalendar")),
    }
}

/// `Temporal.PlainDate.prototype.toPlainYearMonth` — the same year and month, the calendar's
/// default reference day.
fn to_plain_year_month(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::Date)?;
    let date = taken.date(interp)?;
    let year_month = date
        .to_plain_year_month()
        .map_err(|error| throw(interp, error))?;
    let iso = year_month.iso_fields();
    new_plain(interp, Kind::YearMonth, iso, year_month.calendar_id())
}

/// `Temporal.PlainDate.prototype.toPlainMonthDay`.
fn to_plain_month_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::Date)?;
    let date = taken.date(interp)?;
    let month_day = date
        .to_plain_month_day()
        .map_err(|error| throw(interp, error))?;
    let iso = month_day.iso_fields();
    new_plain(interp, Kind::MonthDay, iso, month_day.calendar_id())
}

/// `Temporal.PlainDateTime.prototype.toPlainDate`.
fn to_plain_date(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::DateTime)?;
    let fields = taken.fields();
    let date = IntlPlainDate::from_iso_fields(fields, taken.calendar(interp)?)
        .map_err(|error| throw(interp, error))?;
    new_plain(interp, Kind::Date, date.iso_fields(), date.calendar_id())
}

/// `Temporal.PlainDateTime.prototype.toPlainTime`.
fn to_plain_time(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::DateTime)?;
    let time = taken.time(interp)?;
    let _ = time;
    let fields = taken.fields();
    new_plain(interp, Kind::Time, fields, "iso8601")
}

/// `Temporal.PlainDate.prototype.toPlainDateTime(time)`: the date plus an optional time.
fn to_plain_date_time_arg(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::Date)?;
    let raw = arg(args, 0);
    let mut fields = taken.fields();
    if !matches!(raw, Value::Undefined) {
        let time = to_temporal_time(interp, &raw)?;
        let clock = time.fields();
        fields.hour = clock.hour;
        fields.minute = clock.minute;
        fields.second = clock.second;
        fields.millisecond = clock.millisecond;
        fields.microsecond = clock.microsecond;
        fields.nanosecond = clock.nanosecond;
    }
    let date_time = IntlPlainDateTime::from_iso_fields(fields, taken.calendar(interp)?)
        .map_err(|error| throw(interp, error))?;
    let iso = date_time.iso_fields();
    new_plain(interp, Kind::DateTime, iso, date_time.calendar_id())
}

/// `Temporal.PlainDateTime.prototype.withPlainTime(time)`.
fn with_plain_time(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts_as(interp, &this, Kind::DateTime)?;
    let raw = arg(args, 0);
    let mut fields = taken.fields();
    if !matches!(raw, Value::Undefined) {
        let time = to_temporal_time(interp, &raw)?;
        let clock = time.fields();
        fields.hour = clock.hour;
        fields.minute = clock.minute;
        fields.second = clock.second;
        fields.millisecond = clock.millisecond;
        fields.microsecond = clock.microsecond;
        fields.nanosecond = clock.nanosecond;
    } else {
        fields.hour = 0;
        fields.minute = 0;
        fields.second = 0;
        fields.millisecond = 0;
        fields.microsecond = 0;
        fields.nanosecond = 0;
    }
    let date_time = IntlPlainDateTime::from_iso_fields(fields, taken.calendar(interp)?)
        .map_err(|error| throw(interp, error))?;
    let iso = date_time.iso_fields();
    new_plain(interp, Kind::DateTime, iso, date_time.calendar_id())
}

/// `ToTemporalTime`, for the two methods that take a time and nothing else.
///
/// A property bag is read **twice** by the specification and its `length` is checked: that is
/// not an implementation detail, it is
/// `PlainDate/prototype/toPlainDateTime/order-of-operations.js`, which wants every `get` to
/// appear before the first `valueOf`. So the six raw values are taken first and converted
/// second, unlike `PlainTime.from`, whose bag is `get`/`valueOf` interleaved.
fn to_temporal_time(interp: &mut Interp<'_>, value: &Value) -> JsResult<Parts> {
    if let Value::Object(object) = value {
        match kind_of(interp, object) {
            Some(Kind::Time) => return parts(interp, value),
            Some(Kind::DateTime) => {
                let taken = parts(interp, value)?;
                let projected = project(interp, Kind::Time, &taken)?;
                return parts(interp, &projected);
            }
            _ => {}
        }
        if let Some(Value::Object(array)) = interp.internal_get(object, super::SLOT_ISO_FIELDS)
            && let Some(elements) = array.array_elements()
        {
            let mut iso = [0i64; 9];
            for (slot, field) in iso.iter_mut().zip(elements) {
                *slot = match field {
                    Value::Int(small) => i64::from(small),
                    Value::Float(large) => large as i64,
                    _ => 0,
                };
            }
            let taken = Parts {
                kind: Kind::Time,
                iso,
                calendar: String::from("iso8601"),
            };
            let projected = project(interp, Kind::Time, &taken)?;
            return parts(interp, &projected);
        }
    }
    if let Value::String(text) = value {
        let text = text.to_string_lossy().into_owned();
        let converted = parse_string(interp, Kind::Time, &text)?;
        return parts(interp, &converted);
    }
    let Value::Object(object) = value else {
        return Err(interp.type_error("unsupported argument type for Temporal.PlainTime"));
    };
    let bag = read_bag(interp, Kind::Time, object, BagMode::From, None)?;
    if bag.time.iter().all(Option::is_none) {
        return Err(interp.type_error("invalid PlainTime"));
    }
    let mut fields = TimeFields::default();
    for (index, value) in bag.time.iter().enumerate() {
        let Some(value) = value else { continue };
        let clock = clock_of(value);
        match TIME_FIELDS[index] {
            "hour" => fields.hour = clock,
            "minute" => fields.minute = clock,
            "second" => fields.second = clock,
            "millisecond" => fields.millisecond = clock,
            "microsecond" => fields.microsecond = clock,
            _ => fields.nanosecond = clock,
        }
    }
    let time = IntlPlainTime::from_partial(fields, None).map_err(|error| throw(interp, error))?;
    let converted = new_plain(interp, Kind::Time, time.iso_fields(), "iso8601")?;
    parts(interp, &converted)
}

/// The six clock field names, in the alphabetical order `ToTemporalTimeRecord` reads them.
const TIME_FIELDS: [&str; 6] = [
    "hour",
    "microsecond",
    "millisecond",
    "minute",
    "nanosecond",
    "second",
];

/// `Temporal.PlainYearMonth.prototype.toPlainDate` and `PlainMonthDay`'s: a fields bag that
/// supplies the missing component.
///
/// The merge is in **calendar** fields, not ISO ones: `CalendarMergeFields` of a year-month's
/// `{year, month, monthCode}` with `{day}` and then `CalendarDateFromFields`. Doing it in ISO
/// — which this did — made `hebrew 5783-M01.toPlainDate({day: 1})` answer `2022-09-01` (the
/// first of *September*) instead of the first of Tishri, `2022-09-26`, and every
/// `referenceISODay` assertion in `intl402/Temporal/PlainYearMonth/**` reads that back
/// through `toString()`.
fn to_plain_date_arg(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let raw = arg(args, 0);
    let Value::Object(object) = &raw else {
        return Err(interp.type_error("toPlainDate needs a fields object"));
    };
    let name = if taken.kind == Kind::YearMonth {
        "day"
    } else {
        "year"
    };
    // `Get` then *require*: `basic.js` answers `TypeError` for `{something: 'nothing'}`, so the
    // missing field is a type error, not the range error a `0` would raise.
    // `era`/`eraYear` come first alphabetically, but only for a calendar that has eras:
    // `PlainMonthDay/prototype/toPlainDate/order-of-operations.js` logs a bare `year` for an
    // ISO value, while `infinity-throws-rangeerror.js` needs an `eraYear: Infinity` to be
    // converted (and refused) for a Gregorian one.
    let (era, era_year) = if has_eras(&taken.calendar) {
        let era = read_era(interp, object)?;
        let era_year = match read_field(interp, object, "eraYear")? {
            Some(value) => {
                let year = to_integer(interp, &value)?;
                Some(to_year_of(interp, year)?)
            }
            None => None,
        };
        (era, era_year)
    } else {
        (None, None)
    };
    let Some(field) = read_field(interp, object, name)? else {
        return Err(interp.type_error("toPlainDate needs a complete date"));
    };
    let calendar = taken.calendar(interp)?;
    // `ISODateToFields(calendar, isoDate, type)` is `{year, month, monthCode}` for a
    // year-month and `{month, monthCode, day}` for a month-day; the bag's one field is merged
    // over it.
    let fields = match taken.kind {
        Kind::YearMonth => {
            let year_month = taken.year_month(interp)?;
            let day = to_positive(interp, &field)?;
            plain::calendar_fields(
                Some(year_month.year()),
                None,
                Some(year_month.month_code()),
                Some(day),
                era.as_deref(),
                era_year,
            )
        }
        Kind::MonthDay => {
            let month_day = taken.month_day(interp)?;
            let year = to_year(interp, &field)?;
            plain::calendar_fields(
                Some(year),
                None,
                Some(month_day.month_code()),
                Some(month_day.day()),
                era.as_deref(),
                era_year,
            )
        }
        _ => return Err(interp.type_error("this type has no toPlainDate")),
    }
    .map_err(|error| throw(interp, error))?;
    // Always **constrain**, and neither call reads an `overflow` option: the specification has
    // no options parameter here, so `--02-29.toPlainDate({year: 2023})` is 2023-02-28 and
    // `2005-02.toPlainDate({day: 29})` is 2005-02-28 (`default-overflow-behaviour.js`).
    let date = IntlPlainDate::from_partial(fields, calendar, Some(Overflow::Constrain))
        .map_err(|error| throw(interp, error))?;
    new_plain(interp, Kind::Date, date.iso_fields(), date.calendar_id())
}
