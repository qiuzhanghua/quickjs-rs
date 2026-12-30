//! `Temporal.ZonedDateTime` — phase D of `docs/m13-plan.md`.
//!
//! # What the internal slots hold
//!
//! Three strings/values and the cached ISO fields:
//!
//! - `_temporal_zoned_epoch_ns` — the instant, as a `BigInt` (the `[[EpochNanoseconds]]`
//!   slot, and the brand check: nothing else in the engine sets it).
//! - `_temporal_time_zone` — the zone's **identifier**, as the argument spelled it
//!   (`"UTC"`, `"+01:30"`, `"asia/calcutta"`), which is exactly what `timeZoneId` answers.
//! - `_temporal_zoned_calendar` — the canonical calendar identifier.
//! - `_temporal_iso_fields` — the nine **local ISO** fields as a `Number` array, so the nine
//!   clock/date accessors and `Intl.DateTimeFormat` do not have to re-resolve the zone.
//!
//! The three slots are enough to rebuild a `temporal_rs::ZonedDateTime` on the spot, and
//! that is what every calendar-facing accessor does: `year` on a Buddhist `ZonedDateTime` is
//! the calendar year, so it comes from a reconstructed value rather than from the ISO slot.
//!
//! # This file is the binding only
//!
//! Argument coercion, the *order* options are read in, and property descriptors live here.
//! The arithmetic is `quickjs_intl::temporal::ZonedDateTime`.

use js_gc::Gc;
use quickjs_intl::temporal::plain::{self as intl_plain};
use quickjs_intl::temporal::types::{
    Calendar, Disambiguation, DisplayCalendar, DisplayOffset, DisplayTimeZone,
    OffsetDisambiguation, Overflow, TransitionDirection, Unit, UtcOffset,
};
use quickjs_intl::temporal::zoned::{
    self, ParsedZoned, ZonedDateTime as IntlZoned, ZonedFieldsInput,
};

use super::plain::Kind;
use super::{
    arg, define_method, get_option, get_options_object, install_tag, prototype_for, throw,
    to_time_zone, to_time_zone_identifier,
};
use crate::builtins::Property;
use crate::interp::{Hint, Interp, JsResult};
use crate::object::{JsObject, NativeFn};
use crate::value::Value;

/// `%Temporal.ZonedDateTime.prototype%`.
const SLOT_REALM_ZONED_PROTO: &str = "_temporal_zoned_date_time_proto";

// ---------------------------------------------------------------------------
// Slots and the receiver
// ---------------------------------------------------------------------------

/// The three slots that define a `ZonedDateTime` object, taken apart.
struct Parts {
    epoch_ns: i128,
    time_zone: String,
    calendar: String,
}

/// `RequireInternalSlot(zonedDateTime, [[InitializedTemporalZonedDateTime]])`, then read the
/// three slots.
fn parts(interp: &Interp<'_>, this: &Value) -> JsResult<Parts> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    let Some(Value::BigInt(big)) = interp.internal_get(object, super::SLOT_ZONED_EPOCH_NS) else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    let epoch_ns = big
        .to_i128()
        .ok_or_else(|| interp.range_error("epoch nanoseconds out of range"))?;
    let time_zone = match interp.internal_get(object, super::SLOT_TIME_ZONE) {
        Some(Value::String(text)) => text.to_string_lossy().into_owned(),
        _ => return Err(interp.type_error("not a Temporal.ZonedDateTime")),
    };
    let calendar = match interp.internal_get(object, super::SLOT_ZONED_CALENDAR) {
        Some(Value::String(text)) => text.to_string_lossy().into_owned(),
        _ => return Err(interp.type_error("not a Temporal.ZonedDateTime")),
    };
    Ok(Parts {
        epoch_ns,
        time_zone,
        calendar,
    })
}

impl Parts {
    /// The `quickjs-intl` value these slots describe.
    fn value(&self, interp: &Interp<'_>) -> JsResult<IntlZoned> {
        let zone =
            zoned::time_zone_from_str(&self.time_zone).map_err(|error| throw(interp, error))?;
        let calendar =
            intl_plain::calendar_like(&self.calendar).map_err(|error| throw(interp, error))?;
        IntlZoned::new(self.epoch_ns, zone, calendar).map_err(|error| throw(interp, error))
    }
}

/// `ZonedDateTime` from its three slots, for the methods that need the algorithm.
pub(super) fn zoned_of(interp: &Interp<'_>, this: &Value) -> JsResult<IntlZoned> {
    parts(interp, this)?.value(interp)
}

/// Whether a value is a `Temporal.ZonedDateTime` — the `[[EpochNanoseconds]]` slot, which
/// only this type carries.
pub(crate) fn is_zoned(interp: &Interp<'_>, value: &Value) -> bool {
    let Value::Object(object) = value else {
        return false;
    };
    interp
        .internal_get(object, super::SLOT_ZONED_EPOCH_NS)
        .is_some()
}

/// Wrap a `quickjs-intl` `ZonedDateTime` in a fresh JS object.
///
/// The prototype comes from `new.target` when this is a construction
/// (`subclass.js` builds one through `class Sub extends Temporal.ZonedDateTime`), and from
/// the realm's `%Temporal.ZonedDateTime.prototype%` otherwise.
pub(crate) fn new_zoned(interp: &mut Interp<'_>, zoned: &IntlZoned) -> JsResult<Value> {
    let fields = zoned.iso_fields();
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
    let default_proto = prototype_for(interp, SLOT_REALM_ZONED_PROTO);
    let object = match default_proto {
        Some(proto) => interp.new_ctor_instance(proto)?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(&object, super::SLOT_ISO_FIELDS, Value::Object(array));
    interp.internal_set(
        &object,
        super::SLOT_TIME_ZONE,
        interp.box_alloc(interp.try_string(zoned.time_zone_id()))?,
    );
    interp.internal_set(
        &object,
        super::SLOT_ZONED_CALENDAR,
        interp.box_alloc(interp.try_string(zoned.calendar_id()))?,
    );
    interp.internal_set(
        &object,
        super::SLOT_ZONED_EPOCH_NS,
        interp.box_alloc(interp.try_bigint_from_i128(zoned.epoch_nanoseconds()))?,
    );
    Ok(Value::Object(object))
}

// ---------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------

/// Install `Temporal.ZonedDateTime` and return its constructor.
pub(super) fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));
    interp
        .realm
        .internal_slots
        .borrow_mut()
        .insert(SLOT_REALM_ZONED_PROTO, Value::Object(proto.clone()));

    let constructor = interp.new_native_constructor("ZonedDateTime", 2, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // The reference's `Object.getOwnPropertyNames(proto)` order: the instant slots, the
    // identifier slots, the nine local fields, then the derived ones.
    for &(name, getter) in ACCESSORS {
        let getter = interp.new_native(format!("get {name}"), 0, getter);
        proto.define(
            name,
            Property::accessor_with(Some(Value::Object(getter)), None, false),
        );
    }
    for &(name, length, func) in METHODS {
        define_method(&proto, name, length, func, interp);
    }
    define_method(&constructor, "from", 1, from, interp);
    define_method(&constructor, "compare", 2, compare, interp);

    install_tag(&proto, "Temporal.ZonedDateTime", interp);
    constructor
}

/// The prototype accessors, in the reference's order.
const ACCESSORS: &[(&str, NativeFn)] = &[
    ("epochNanoseconds", get_epoch_nanoseconds),
    ("epochMilliseconds", get_epoch_milliseconds),
    ("timeZoneId", get_time_zone_id),
    ("calendarId", get_calendar_id),
    ("year", get_year),
    ("month", get_month),
    ("day", get_day),
    ("hour", get_hour),
    ("minute", get_minute),
    ("second", get_second),
    ("millisecond", get_millisecond),
    ("microsecond", get_microsecond),
    ("nanosecond", get_nanosecond),
    ("offset", get_offset),
    ("offsetNanoseconds", get_offset_nanoseconds),
    ("era", get_era),
    ("eraYear", get_era_year),
    ("monthCode", get_month_code),
    ("inLeapYear", get_in_leap_year),
    ("daysInYear", get_days_in_year),
    ("daysInWeek", get_days_in_week),
    ("monthsInYear", get_months_in_year),
    ("hoursInDay", get_hours_in_day),
    ("weekOfYear", get_week_of_year),
    ("yearOfWeek", get_year_of_week),
    ("daysInMonth", get_days_in_month),
    ("dayOfYear", get_day_of_year),
    ("dayOfWeek", get_day_of_week),
];

/// The prototype methods and their `length`s, in the reference's order.
const METHODS: &[(&str, u32, NativeFn)] = &[
    ("add", 1, add),
    ("subtract", 1, subtract),
    ("round", 1, round),
    ("until", 1, until),
    ("since", 1, since),
    ("startOfDay", 0, start_of_day),
    ("getTimeZoneTransition", 1, get_time_zone_transition),
    ("equals", 1, equals),
    ("with", 1, with),
    ("withCalendar", 1, with_calendar),
    ("withPlainTime", 0, with_plain_time),
    ("withTimeZone", 1, with_time_zone),
    ("toString", 0, to_string),
    ("toJSON", 0, to_json),
    ("toLocaleString", 0, to_locale_string),
    ("valueOf", 0, value_of),
    ("toInstant", 0, to_instant),
    ("toPlainDateTime", 0, to_plain_date_time),
    ("toPlainDate", 0, to_plain_date),
    ("toPlainTime", 0, to_plain_time),
];

// ---------------------------------------------------------------------------
// [[Construct]]
// ---------------------------------------------------------------------------

/// `new Temporal.ZonedDateTime(epochNanoseconds, timeZone[, calendar])`.
///
/// The step order is the specification's: the instant is validated **before** either the
/// zone or the calendar is looked at, so `new Temporal.ZonedDateTime(8.64e21n + 1n, 1)` is
/// the `RangeError` about the instant and not the `TypeError` about the zone.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Temporal.ZonedDateTime is not callable"));
    }
    let nanoseconds = super::to_bigint_i128(interp, &arg(args, 0))?;
    // `IsValidEpochNanoseconds`: the ±8.64e21 ns bound, via `Instant`'s own constructor.
    IntlZoned::new(
        nanoseconds,
        quickjs_intl::temporal::types::TimeZone::utc(),
        Calendar::ISO,
    )
    .map_err(|error| throw(interp, error))?;
    let zone = to_time_zone_identifier(interp, &arg(args, 1))?;
    let calendar = ctor_calendar(interp, &arg(args, 2))?;
    let zoned =
        IntlZoned::new(nanoseconds, zone, calendar).map_err(|error| throw(interp, error))?;
    new_zoned(interp, &zoned)
}

/// The constructor's `calendar` argument: `undefined` is the ISO calendar, a **string** is
/// parsed with the identifier grammar, and anything else is a `TypeError`.
///
/// `ZonedDateTime/calendar-wrong-type.js` lists ten non-strings (including a `PlainDate` and
/// a `Duration`) and `timezone-iso-string.js`'s sibling `calendar-invalid-iso-string.js`
/// pins that an ISO date string is not an identifier.
fn ctor_calendar(interp: &mut Interp<'_>, value: &Value) -> JsResult<Calendar> {
    if matches!(value, Value::Undefined) {
        return Ok(Calendar::ISO);
    }
    let Value::String(text) = value else {
        return Err(interp.type_error("calendar must be a string"));
    };
    let text = text.to_string_lossy().into_owned();
    intl_plain::calendar_id(&text).map_err(|error| throw(interp, error))
}

// ---------------------------------------------------------------------------
// ToTemporalZonedDateTime
// ---------------------------------------------------------------------------

/// `GetTemporalDisambiguationOption`.
fn read_disambiguation(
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

/// `GetTemporalOffsetOption`: `"prefer"`, `"use"`, `"ignore"`, `"reject"`.
fn read_offset_option(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
    default: OffsetDisambiguation,
) -> JsResult<OffsetDisambiguation> {
    match get_option(interp, options, "offset")? {
        Value::Undefined => Ok(default),
        value => {
            let text = interp.to_string_strict(&value)?;
            Ok(match text.as_str() {
                "prefer" => OffsetDisambiguation::Prefer,
                "use" => OffsetDisambiguation::Use,
                "ignore" => OffsetDisambiguation::Ignore,
                "reject" => OffsetDisambiguation::Reject,
                _ => return Err(interp.range_error(format!("{text:?} is not a valid offset"))),
            })
        }
    }
}

/// The three options `ToTemporalZonedDateTime` reads, in the order `from/order-of-
/// operations.js` records: `disambiguation`, `offset`, `overflow`.
fn read_zoned_options(
    interp: &mut Interp<'_>,
    raw: &Value,
    offset_default: OffsetDisambiguation,
) -> JsResult<(Disambiguation, OffsetDisambiguation, Option<Overflow>)> {
    let options = get_options_object(interp, raw)?;
    let disambiguation = read_disambiguation(interp, &options)?;
    let offset = read_offset_option(interp, &options, offset_default)?;
    let overflow = super::plain::read_overflow(interp, &options)?;
    Ok((disambiguation, offset, overflow))
}

/// `ToTemporalZonedDateTime(item[ , options ])`.
///
/// Four shapes, and the order between "convert the item" and "read the options" differs
/// between them — which is why this is one function rather than a conversion plus a wrapper:
///
/// - a `ZonedDateTime`: the options are read, then the slots are copied;
/// - a **string**: `ParseISODateTime` runs first (a malformed string must not touch the
///   options bag), then the options, then `InterpretISODateTimeOffset`;
/// - a property bag: `calendar`, the fields and their conversions, then the options, then
///   `InterpretISODateTimeOffset`;
/// - anything else: `TypeError`.
fn to_temporal_zoned(
    interp: &mut Interp<'_>,
    item: &Value,
    options: &Value,
) -> JsResult<IntlZoned> {
    if let Value::Object(object) = item {
        if is_zoned(interp, item) {
            let taken = parts(interp, item)?;
            // The options are still read, and still validated: `from(zdt, {offset: 1})` is a
            // `RangeError` about the option, not a silent copy.
            read_zoned_options(interp, options, OffsetDisambiguation::Reject)?;
            return taken.value(interp);
        }
        return from_bag(interp, object, options);
    }
    if let Value::String(text) = item {
        let text = text.to_string_lossy().into_owned();
        let parsed = ParsedZoned::parse(&text).map_err(|error| throw(interp, error))?;
        let (disambiguation, offset, _) =
            read_zoned_options(interp, options, OffsetDisambiguation::Reject)?;
        return parsed
            .resolve(disambiguation, offset)
            .map_err(|error| throw(interp, error));
    }
    Err(interp.type_error("unsupported argument type for Temporal.ZonedDateTime"))
}

/// The property-bag arm of [`to_temporal_zoned`].
fn from_bag(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    options: &Value,
) -> JsResult<IntlZoned> {
    // `calendar` first, and through the slot form as well: `calendar-temporal-object.js`
    // walks the three Temporal types to prove no getter is called.
    let calendar_value = interp
        .get_property(object, "calendar")?
        .unwrap_or(Value::Undefined);
    let calendar = super::plain::to_bag_calendar(interp, &calendar_value)?;
    let bag = read_zoned_bag(interp, object, &calendar, BagMode::From)?;
    let (disambiguation, offset_option, overflow) =
        read_zoned_options(interp, options, OffsetDisambiguation::Reject)?;
    let Some(time_zone) = bag.time_zone else {
        return Err(interp.type_error("missing timeZone"));
    };
    let calendar_value =
        intl_plain::calendar_like(&calendar).map_err(|error| throw(interp, error))?;
    // Presence before ranges, as in the `Plain*` path: a bag missing `month` is a `TypeError`
    // even when its year is far out of range
    // (`ZonedDateTime/from/calendarresolvefields-error-ordering.js`).
    super::plain::require_calendar_fields(
        interp,
        super::plain::Kind::DateTime,
        super::plain::Presence {
            year: bag.fields.year.is_some(),
            month: bag.fields.month.is_some(),
            month_code: bag.fields.month_code.is_some(),
            day: bag.fields.day.is_some(),
            era_pair: bag.fields.era.is_some() && bag.fields.era_year.is_some(),
        },
        calendar_value.is_iso(),
    )?;
    let fields = ZonedFieldsInput {
        calendar_fields: bag.fields.calendar_fields(interp)?,
        time: partial_time_of(&bag.fields.time),
        offset: bag.offset,
    };
    IntlZoned::from_partial(
        calendar_value,
        Some(time_zone),
        fields,
        overflow,
        Some(disambiguation),
        Some(offset_option),
    )
    .map_err(|error| throw(interp, error))
}

/// How a bag is being read: `from` takes the bag's `calendar` and `timeZone` fields, `with`
/// rejects either and takes the receiver's zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BagMode {
    /// `Temporal.ZonedDateTime.from(bag)`.
    From,
    /// `prototype.with(bag)`.
    With,
}

/// The fields a `ZonedDateTime` bag carries, already converted.
#[derive(Default)]
pub(super) struct Bag {
    /// `None` for `with`, where `timeZone` is never read.
    pub(super) time_zone: Option<quickjs_intl::temporal::types::TimeZone>,
    /// The offset as a `UtcOffset`, already parsed — `with` and `from` both convert it at
    /// its own read position, which is what `argument-propertybag-invalid-offset-string.js`
    /// observes.
    pub(super) offset: Option<UtcOffset>,
    /// The calendar-ish fields and the raw clock values, indexed by [`CLOCK_FIELDS`].
    pub(super) fields: BagFields,
}

/// The raw date fields, as `to_integer`/`to_positive` produced them.
#[derive(Default)]
pub(super) struct BagFields {
    year: Option<f64>,
    month: Option<u8>,
    month_code: Option<quickjs_intl::temporal::types::MonthCode>,
    day: Option<u8>,
    era: Option<String>,
    era_year: Option<i32>,
    pub(super) time: [Option<i64>; 6],
}

impl BagFields {
    /// Convert into the record `temporal_rs` takes.
    pub(super) fn calendar_fields(
        &self,
        interp: &mut Interp<'_>,
    ) -> JsResult<quickjs_intl::temporal::types::CalendarFields> {
        intl_plain::calendar_fields(
            match self.year {
                Some(year) => Some(super::plain::to_year_of(interp, year)?),
                None => None,
            },
            self.month,
            self.month_code,
            self.day,
            self.era.as_deref(),
            self.era_year,
        )
        .map_err(|error| throw(interp, error))
    }
}

/// `eraYear`, read and narrowed to an `i32`.
fn read_era_year(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> JsResult<Option<i32>> {
    let Some(value) = super::plain::read_field(interp, object, "eraYear")? else {
        return Ok(None);
    };
    let year = super::plain::to_integer(interp, &value)?;
    Ok(Some(super::plain::to_year_of(interp, year)?))
}

/// The six clock field names in the alphabetical order the bag reads them.
const CLOCK_FIELDS: [&str; 6] = [
    "hour",
    "microsecond",
    "millisecond",
    "minute",
    "nanosecond",
    "second",
];

/// `PrepareCalendarFields` for a `ZonedDateTime` bag.
///
/// The field list is the reference's: `day`, `hour`, `microsecond`, `millisecond`, `minute`,
/// `month`, `monthCode`, `nanosecond`, `offset`, `second`, `timeZone`, `year`, with `era`
/// and `eraYear` read between `day` and `hour` only for a non-ISO calendar.
///
/// `timeZone` is **read** here but **converted** by the caller: `from/order-of-
/// operations.js` shows a bad zone losing to a throwing `second`, so the conversion cannot
/// happen inside the field loop. `offset` is the opposite — its parse happens at its own
/// position, before the later fields are touched.
pub(super) fn read_zoned_bag(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    calendar: &str,
    mode: BagMode,
) -> JsResult<Bag> {
    // Only `era`/`eraYear` follow this flag, and `chinese`/`dangi` have no eras to read.
    let non_iso = super::plain::has_eras(calendar);
    let mut bag = Bag::default();
    let mut era_done = false;
    let fields_list: &[&str] = &[
        "day",
        "hour",
        "microsecond",
        "millisecond",
        "minute",
        "month",
        "monthCode",
        "nanosecond",
        "offset",
        "second",
        "timeZone",
        "year",
    ];
    for name in fields_list {
        if *name == "timeZone" && mode == BagMode::With {
            continue;
        }
        if non_iso && !era_done && *name >= "era" {
            bag.fields.era = super::plain::read_era(interp, object)?;
            bag.fields.era_year = read_era_year(interp, object)?;
            era_done = true;
        }
        let value = super::plain::read_field(interp, object, name)?;
        let Some(value) = value else { continue };
        match *name {
            "year" => bag.fields.year = Some(super::plain::to_integer(interp, &value)?),
            "month" => bag.fields.month = Some(super::plain::to_positive(interp, &value)?),
            "day" => bag.fields.day = Some(super::plain::to_positive(interp, &value)?),
            "monthCode" => {
                bag.fields.month_code = Some(super::plain::to_month_code(interp, &value)?);
            }
            "offset" => {
                // `ToPrimitive(value, string)` and then **require a String**:
                // `argument-propertybag-invalid-offset-string.js` says a Number, a Boolean,
                // a null, a BigInt or a Symbol is a `TypeError`, while a *string* that is
                // not an offset (and an object whose `toString` answers one) is a
                // `RangeError`. A plain `ToString` would have made the number `0` into the
                // string `"0"` and answered `RangeError`.
                let primitive = interp.to_primitive(value.clone(), Hint::String)?;
                let Value::String(text) = &primitive else {
                    return Err(interp.type_error("offset must be a string"));
                };
                let text = text.to_string_lossy().into_owned();
                bag.offset = Some(
                    zoned::parse_offset(&text)
                        .map_err(|_| interp.range_error("invalid offset string"))?,
                );
            }
            "timeZone" => {
                bag.time_zone = Some(to_time_zone(interp, &value)?);
            }
            other => {
                let index = CLOCK_FIELDS
                    .iter()
                    .position(|field| *field == other)
                    .unwrap_or(0);
                bag.fields.time[index] = Some(super::plain::to_clock(interp, &value)?);
            }
        }
    }
    if non_iso && !era_done {
        bag.fields.era = super::plain::read_era(interp, object)?;
        bag.fields.era_year = read_era_year(interp, object)?;
    }
    if non_iso && bag.fields.era.is_some() != bag.fields.era_year.is_some() {
        return Err(interp.type_error("era and eraYear must both be present"));
    }
    Ok(bag)
}

/// The clock half of a bag as the `PartialTime` `temporal_rs` takes.
pub(super) fn partial_time_of(
    time: &[Option<i64>; 6],
) -> quickjs_intl::temporal::types::PartialTime {
    let mut out = quickjs_intl::temporal::types::PartialTime::default();
    // Indices are [`CLOCK_FIELDS`]' alphabetical positions, not clock order.
    let small = |index: usize| time[index].and_then(|value| u8::try_from(value).ok());
    let tiny = |index: usize| time[index].and_then(|value| u16::try_from(value).ok());
    out.hour = small(0);
    out.microsecond = tiny(1);
    out.millisecond = tiny(2);
    out.minute = small(3);
    out.nanosecond = tiny(4);
    out.second = small(5);
    out
}

// ---------------------------------------------------------------------------
// `from` / `compare`
// ---------------------------------------------------------------------------

/// `Temporal.ZonedDateTime.from(item[ , options ])`.
fn from(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = to_temporal_zoned(interp, &arg(args, 0), &arg(args, 1))?;
    new_zoned(interp, &zoned)
}

/// `Temporal.ZonedDateTime.compare(one, two)`: instant order, and nothing else.
fn compare(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let one = to_temporal_zoned(interp, &arg(args, 0), &Value::Undefined)?;
    let two = to_temporal_zoned(interp, &arg(args, 1), &Value::Undefined)?;
    Ok(Value::Int(match one.compare(&two) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }))
}

// ---------------------------------------------------------------------------
// Prototype accessors
// ---------------------------------------------------------------------------

fn get_epoch_nanoseconds(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    interp.box_alloc(interp.try_bigint_from_i128(taken.epoch_ns))
}

fn get_epoch_milliseconds(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let millis = zoned_of(interp, &this)?.epoch_milliseconds();
    Ok(Value::Float(millis as f64))
}

fn get_time_zone_id(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    interp.box_alloc(interp.try_string(taken.time_zone))
}

fn get_calendar_id(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    interp.box_alloc(interp.try_string(taken.calendar))
}

/// One of the nine **local ISO** fields, read from the cached slot.
fn iso_field(interp: &Interp<'_>, this: &Value, index: usize) -> JsResult<Value> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    let Some(Value::Object(array)) = interp.internal_get(object, super::SLOT_ISO_FIELDS) else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    let Some(elements) = array.array_elements() else {
        return Err(interp.type_error("not a Temporal.ZonedDateTime"));
    };
    match elements.get(index) {
        Some(value @ (Value::Int(_) | Value::Float(_))) => Ok(value.clone()),
        _ => Err(interp.type_error("not a Temporal.ZonedDateTime")),
    }
}

fn get_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(zoned_of(interp, &this)?.year()))
}

fn get_month(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(zoned_of(interp, &this)?.month())))
}

fn get_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(zoned_of(interp, &this)?.day())))
}

fn get_hour(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 3)
}

fn get_minute(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 4)
}

fn get_second(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 5)
}

fn get_millisecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 6)
}

fn get_microsecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 7)
}

fn get_nanosecond(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    iso_field(interp, &this, 8)
}

fn get_offset(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    interp.box_alloc(interp.try_string(zoned_of(interp, &this)?.offset()))
}

fn get_offset_nanoseconds(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    Ok(Value::Float(
        zoned_of(interp, &this)?.offset_nanoseconds() as f64
    ))
}

fn get_era(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    match zoned_of(interp, &this)?.era() {
        Some(era) => interp.box_alloc(interp.try_string(era)),
        None => Ok(Value::Undefined),
    }
}

fn get_era_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    match zoned_of(interp, &this)?.era_year() {
        Some(year) => Ok(Value::Int(year)),
        None => Ok(Value::Undefined),
    }
}

fn get_month_code(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let code = zoned_of(interp, &this)?.month_code();
    interp.box_alloc(interp.try_string(code.as_str()))
}

fn get_in_leap_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Bool(zoned_of(interp, &this)?.in_leap_year()))
}

fn get_days_in_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.days_in_year(),
    )))
}

fn get_days_in_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.days_in_week(),
    )))
}

fn get_months_in_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.months_in_year(),
    )))
}

fn get_hours_in_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let hours = zoned_of(interp, &this)?
        .hours_in_day()
        .map_err(|error| throw(interp, error))?;
    Ok(Value::Float(hours))
}

fn get_week_of_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    match zoned_of(interp, &this)?.week_of_year() {
        Some(week) => Ok(Value::Int(i32::from(week))),
        None => Ok(Value::Undefined),
    }
}

fn get_year_of_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    match zoned_of(interp, &this)?.year_of_week() {
        Some(year) => Ok(Value::Int(year)),
        None => Ok(Value::Undefined),
    }
}

fn get_days_in_month(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.days_in_month(),
    )))
}

fn get_day_of_year(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.day_of_year(),
    )))
}

fn get_day_of_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Int(i32::from(
        zoned_of(interp, &this)?.day_of_week(),
    )))
}

// ---------------------------------------------------------------------------
// Arithmetic
// ---------------------------------------------------------------------------

/// `AddDurationToOrSubtractDurationFromZonedDateTime`: the duration first, then `overflow`.
fn add_or_subtract(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    negate: bool,
) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let duration = super::to_temporal_duration_with(interp, &arg(args, 0), true)?;
    let options = get_options_object(interp, &arg(args, 1))?;
    let overflow = super::plain::read_overflow(interp, &options)?;
    let result = if negate {
        zoned.subtract(&duration, overflow)
    } else {
        zoned.add(&duration, overflow)
    }
    .map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

fn add(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    add_or_subtract(interp, this, args, false)
}

fn subtract(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    add_or_subtract(interp, this, args, true)
}

/// `Temporal.ZonedDateTime.prototype.round`: `roundingIncrement`, `roundingMode`,
/// `smallestUnit` — in that order, and with `smallestUnit` required.
fn round(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let raw = arg(args, 0);
    // `roundTo` is **required**, and a string is the `smallestUnit` shorthand:
    // `round/throws-without-parameter.js` wants the `TypeError` for `undefined`,
    // `smallestunit-string-shorthand.js` the shorthand.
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
    let options = super::read_rounding_options(interp, &holder)?;
    let smallest = options.smallest_unit;
    if !matches!(
        smallest,
        Some(
            Unit::Day
                | Unit::Hour
                | Unit::Minute
                | Unit::Second
                | Unit::Millisecond
                | Unit::Microsecond
                | Unit::Nanosecond
        )
    ) {
        return Err(interp.range_error("smallestUnit is required and must be a time unit or day"));
    }
    let result = zoned.round(options).map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

/// `GetDifferenceSettings` for `ZonedDateTime`: the unit group is every unit, and the
/// default `largestUnit` is `"hour"` unless `smallestUnit` is coarser.
fn read_difference_settings(
    interp: &mut Interp<'_>,
    raw: &Value,
) -> JsResult<quickjs_intl::temporal::types::DifferenceSettings> {
    use quickjs_intl::temporal::types::DifferenceSettings;
    let holder = get_options_object(interp, raw)?;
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
    if smallest_unit == Some(Unit::Auto) {
        return Err(interp.range_error("smallestUnit cannot be \"auto\""));
    }
    if largest_unit.is_none() || largest_unit == Some(Unit::Auto) {
        // `LargerOfTwoUnits(hour, smallestUnit)`: the coarser of the two.
        largest_unit = Some(match smallest_unit {
            Some(unit) if unit > Unit::Hour => unit,
            _ => Unit::Hour,
        });
    }
    let mut settings = DifferenceSettings::default();
    settings.largest_unit = largest_unit;
    settings.smallest_unit = smallest_unit;
    settings.rounding_mode = rounding_mode;
    settings.increment = increment;
    Ok(settings)
}

/// `until`/`since`: convert the other side, read the settings, then subtract.
fn difference(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    negate: bool,
) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let other = to_temporal_zoned(interp, &arg(args, 0), &Value::Undefined)?;
    let settings = read_difference_settings(interp, &arg(args, 1))?;
    let duration = if negate {
        zoned.since(&other, settings)
    } else {
        zoned.until(&other, settings)
    }
    .map_err(|error| throw(interp, error))?;
    super::new_duration(interp, &duration)
}

fn until(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    difference(interp, this, args, false)
}

fn since(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    difference(interp, this, args, true)
}

// ---------------------------------------------------------------------------
// Conversions and comparisons
// ---------------------------------------------------------------------------

fn start_of_day(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let result = zoned.start_of_day().map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

/// `getTimeZoneTransition(directionParam)`: the shorthand takes a **string**, the options
/// form a `direction` property, and each bad shape raises a different class.
fn get_time_zone_transition(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let raw = arg(args, 0);
    // "(directionParam) is a String → use it directly; otherwise GetOptionsObject and read
    // `direction`." A string is *not* treated as an options bag, which is why `"next"` works
    // and `"following"` is the `RangeError` the direction check raises.
    let text = match &raw {
        Value::Undefined => return Err(interp.type_error("direction is required")),
        Value::String(text) => text.to_string_lossy().into_owned(),
        other => {
            let options = get_options_object(interp, other)?;
            match get_option(interp, &options, "direction")? {
                Value::Undefined => String::from("undefined"),
                value => interp.to_string_strict(&value)?,
            }
        }
    };
    let direction = match text.as_str() {
        "next" => TransitionDirection::Next,
        "previous" => TransitionDirection::Previous,
        _ => return Err(interp.range_error(format!("{text:?} is not a valid direction"))),
    };
    match zoned
        .get_time_zone_transition(direction)
        .map_err(|error| throw(interp, error))?
    {
        Some(result) => new_zoned(interp, &result),
        None => Ok(Value::Null),
    }
}

fn equals(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let other = to_temporal_zoned(interp, &arg(args, 0), &Value::Undefined)?;
    let same = zoned.equals(&other).map_err(|error| throw(interp, error))?;
    Ok(Value::Bool(same))
}

/// `with(temporalZonedDateTimeLike[ , options ])`.
///
/// The bag must not carry `calendar` or `timeZone` (`RejectObjectWithCalendarOrTimeZone`),
/// its `offset` field *is* read, and the receiver's own zone and calendar win.
fn with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let taken = parts(interp, &this)?;
    let zoned = taken.value(interp)?;
    let raw = arg(args, 0);
    let Value::Object(object) = &raw else {
        return Err(interp.type_error("with() needs a fields object"));
    };
    // A Temporal object is refused *without* reading `calendar`/`timeZone` from it.
    if is_zoned(interp, &raw) || super::plain::kind_of_value(interp, &raw).is_some() {
        return Err(interp.type_error("with() needs a plain object, not a Temporal value"));
    }
    for name in ["calendar", "timeZone"] {
        let value = interp
            .get_property(object, name)?
            .unwrap_or(Value::Undefined);
        if !matches!(value, Value::Undefined) {
            return Err(
                interp.type_error(format!("{name} is not allowed in the argument to with()"))
            );
        }
    }
    let bag = read_zoned_bag(interp, object, &taken.calendar, BagMode::With)?;
    // `with`'s `offset` option defaults to `"prefer"`, not `"reject"`: it is the one
    // caller that keeps the receiver's own offset when the wall clock it was given
    // matches it (`with/dst-defaults.js`).
    let (disambiguation, offset_option, overflow) =
        read_zoned_options(interp, &arg(args, 1), OffsetDisambiguation::Prefer)?;
    let fields = ZonedFieldsInput {
        calendar_fields: bag.fields.calendar_fields(interp)?,
        time: partial_time_of(&bag.fields.time),
        offset: bag.offset,
    };
    let result = zoned
        .with(fields, Some(disambiguation), Some(offset_option), overflow)
        .map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

/// `ToTemporalCalendarIdentifier` without the ISO default: `undefined`, a non-string, or a
/// `Temporal` value with no calendar is a `TypeError`.
fn to_calendar_identifier(interp: &mut Interp<'_>, value: &Value) -> JsResult<Calendar> {
    match value {
        Value::Undefined => Err(interp.type_error("calendar is required")),
        Value::Object(object) => {
            if is_zoned(interp, value) {
                let taken = parts(interp, value)?;
                return intl_plain::calendar_like(&taken.calendar)
                    .map_err(|error| throw(interp, error));
            }
            if let Some(text) = super::plain::calendar_slot_of(interp, object) {
                return intl_plain::calendar_like(&text).map_err(|error| throw(interp, error));
            }
            Err(interp.type_error("invalid calendar"))
        }
        Value::String(text) => {
            let text = text.to_string_lossy().into_owned();
            intl_plain::calendar_like(&text).map_err(|error| throw(interp, error))
        }
        _ => Err(interp.type_error("invalid calendar")),
    }
}

fn with_calendar(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let calendar = to_calendar_identifier(interp, &arg(args, 0))?;
    new_zoned(interp, &zoned.with_calendar(calendar))
}

fn with_time_zone(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let zone = to_time_zone(interp, &arg(args, 0))?;
    let result = zoned
        .with_time_zone(zone)
        .map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

fn with_plain_time(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let raw = arg(args, 0);
    let time = match &raw {
        Value::Undefined => None,
        value => Some(super::plain::to_temporal_time_value(interp, value)?),
    };
    let result = zoned
        .with_plain_time(time)
        .map_err(|error| throw(interp, error))?;
    new_zoned(interp, &result)
}

// ---------------------------------------------------------------------------
// String conversion
// ---------------------------------------------------------------------------

/// `GetTemporalShowCalendarNameOption` / `GetTemporalShowOffsetOption` /
/// `GetTemporalShowTimeZoneNameOption`, which all read one string and map it.
fn read_zoned_to_string(
    interp: &mut Interp<'_>,
    options: &Option<Gc<JsObject>>,
) -> JsResult<(
    DisplayCalendar,
    quickjs_intl::temporal::ToStringOptions,
    DisplayOffset,
    DisplayTimeZone,
)> {
    use quickjs_intl::temporal::FractionalSecondDigits;
    // Alphabetical: `calendarName`, `fractionalSecondDigits`, `offset`, `roundingMode`,
    // `smallestUnit`, `timeZoneName` — the order `toString/order-of-operations.js` records.
    let display_calendar = match get_option(interp, options, "calendarName")? {
        Value::Undefined => DisplayCalendar::Auto,
        value => {
            let text = interp.to_string_strict(&value)?;
            intl_plain::parse_display_calendar(&text).map_err(|error| throw(interp, error))?
        }
    };
    let raw = get_option(interp, options, "fractionalSecondDigits")?;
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
    let display_offset = match get_option(interp, options, "offset")? {
        Value::Undefined => DisplayOffset::Auto,
        value => {
            let text = interp.to_string_strict(&value)?;
            match text.as_str() {
                "auto" => DisplayOffset::Auto,
                "never" => DisplayOffset::Never,
                _ => return Err(interp.range_error(format!("{text:?} is not a valid offset"))),
            }
        }
    };
    let rounding_mode = match get_option(interp, options, "roundingMode")? {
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
    // `smallestUnit` is read here and *validated* below, after `timeZoneName`:
    // `options-read-before-algorithmic-validation.js` passes `smallestUnit: "month"` and
    // requires every option to have been read before the `RangeError` about the unit.
    let smallest_unit = match get_option(interp, options, "smallestUnit")? {
        Value::Undefined => None,
        value => {
            let text = interp.to_string_strict(&value)?;
            Some((
                text.clone(),
                quickjs_intl::temporal::options::parse_unit(&text)
                    .ok_or_else(|| interp.range_error(format!("{text:?} is not a valid unit")))?,
            ))
        }
    };
    let display_time_zone = match get_option(interp, options, "timeZoneName")? {
        Value::Undefined => DisplayTimeZone::Auto,
        value => {
            let text = interp.to_string_strict(&value)?;
            match text.as_str() {
                "auto" => DisplayTimeZone::Auto,
                "never" => DisplayTimeZone::Never,
                "critical" => DisplayTimeZone::Critical,
                _ => {
                    return Err(interp.range_error(format!("{text:?} is not a valid timeZoneName")));
                }
            }
        }
    };
    let smallest_unit = match smallest_unit {
        None => None,
        Some((text, unit)) => {
            if !matches!(
                unit,
                Unit::Minute
                    | Unit::Second
                    | Unit::Millisecond
                    | Unit::Microsecond
                    | Unit::Nanosecond
            ) {
                return Err(interp.range_error(format!(
                    "{text:?} is not a valid smallestUnit for Temporal.ZonedDateTime"
                )));
            }
            Some(unit)
        }
    };
    Ok((
        display_calendar,
        quickjs_intl::temporal::ToStringOptions {
            fractional_second_digits,
            rounding_mode,
            smallest_unit,
        },
        display_offset,
        display_time_zone,
    ))
}

fn render(interp: &mut Interp<'_>, this: &Value, options: Option<Gc<JsObject>>) -> JsResult<Value> {
    let zoned = zoned_of(interp, this)?;
    let (display_calendar, rounding, display_offset, display_time_zone) =
        read_zoned_to_string(interp, &options)?;
    let text = zoned
        .to_iso_string(
            display_offset,
            display_time_zone,
            display_calendar,
            rounding.to_rs(),
        )
        .map_err(|error| throw(interp, error))?;
    interp.box_alloc(interp.try_string(text))
}

fn to_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let options = get_options_object(interp, &arg(args, 0))?;
    render(interp, &this, options)
}

fn to_json(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    render(interp, &this, None)
}

fn value_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    parts(interp, &this)?;
    Err(interp.type_error("cannot convert a Temporal value to a primitive"))
}

/// `Temporal.ZonedDateTime.prototype.toLocaleString`.
///
/// An `Intl`-dependent method: without the `intl` feature there is nothing to format with,
/// and the honest answer is the `TypeError` the reference would never raise.
fn to_locale_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    #[cfg_attr(not(feature = "intl"), allow(unused_variables))]
    let zoned = zoned_of(interp, &this)?;
    #[cfg(feature = "intl")]
    {
        let millis = (zoned.epoch_nanoseconds() / 1_000_000) as f64;
        let text = crate::builtins::intl::format_zoned_for_to_locale_string(
            interp,
            millis,
            &zoned.time_zone_id(),
            zoned.calendar_id(),
            arg(args, 0),
            arg(args, 1),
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

fn to_instant(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    super::new_instant(interp, zoned.epoch_nanoseconds())
}

fn to_plain_date_time(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let date_time = zoned.to_plain_date_time();
    super::plain::new_plain(
        interp,
        Kind::DateTime,
        date_time.iso_fields(),
        date_time.calendar_id(),
    )
}

fn to_plain_date(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let date = zoned.to_plain_date();
    super::plain::new_plain(interp, Kind::Date, date.iso_fields(), date.calendar_id())
}

fn to_plain_time(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let zoned = zoned_of(interp, &this)?;
    let time = zoned.to_plain_time();
    super::plain::new_plain(interp, Kind::Time, time.iso_fields(), "iso8601")
}
