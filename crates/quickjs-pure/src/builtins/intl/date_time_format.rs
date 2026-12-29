//! `Intl.DateTimeFormat` — ECMA-402 §11.
//!
//! The split with `quickjs-intl` is the same as `NumberFormat`'s: this module does the
//! *observable* work — reading the options bag in the order the spec mandates, resolving the
//! locale, validating and throwing the right error class — while the crate owns the CLDR data
//! and the pattern machinery.
//!
//! Three things here are easy to get wrong, and each has its own note below:
//!
//! * **The read order is testable.** `constructor-options-order.js` plants a `toString`
//!   observer on every option and compares the exact sequence, so [`read_options`] walks one
//!   fixed list in the spec's order, grouped by the abstract operation that reads each group.
//! * **`hour12` outranks everything.** §11.1.2's `modifyResolutionOptions` deletes the `hc`
//!   keyword from the resolution and replaces it with the locale's own `[[hourCycle12]]` /
//!   `[[hourCycle24]]`, which means the resolved *locale tag* must not carry `-u-hc-` when
//!   `hour12` was given. That is why the tag is assembled here rather than by a shared
//!   helper.
//! * **`timeZone` is resolved after the calendar and numbering system** but before any format
//!   field, and the identifier it stores is the *normalized* one — see
//!   [`quickjs_intl::intl::datetime::TimeZoneSpec`].

use super::{arg, canonicalize_locale_list};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property, PropertyKey};
use crate::value::Value;
use js_gc::Gc;

/// The internal slot holding the resolved locale tag (`"en-US-u-ca-iso8601"`).
const SLOT_LOCALE: &str = "_dtf_locale";
/// The internal slot holding the cached `[[BoundFormat]]` function.
const SLOT_BOUND_FORMAT: &str = "_dtf_bound_format";
/// The internal slot holding the resolved format settings, as a plain object.
const SLOT_OPTIONS: &str = "_dtf_options";
/// The internal slot holding the resolved time zone identifier (`"America/New_York"`).
const SLOT_TIME_ZONE: &str = "_dtf_timezone";
/// The internal slot holding the fixed offset in seconds, for an offset-string zone.
const SLOT_ZONE_OFFSET: &str = "_dtf_zone_offset";

/// The option names in §11.1.2's read order, verbatim from `constructor-options-order.js`.
///
/// Grouped by the abstract operation that reads them: `ResolveOptions` first
/// (`localeMatcher`, then the extension keys `ca` and `nu` as `calendar`/`numberingSystem`),
/// then `hour12`/`hourCycle`, then `timeZone`, then the eleven format fields, then
/// `formatMatcher`, then the two styles.
const OPTION_ORDER: &[&str] = &[
    "localeMatcher",
    "calendar",
    "numberingSystem",
    "hour12",
    "hourCycle",
    "timeZone",
    "weekday",
    "era",
    "year",
    "month",
    "day",
    "dayPeriod",
    "hour",
    "minute",
    "second",
    "fractionalSecondDigits",
    "timeZoneName",
    "formatMatcher",
    "dateStyle",
    "timeStyle",
];

/// The eleven field options and the widths each accepts, from §11.1.2's Table 16.
fn field_values(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "weekday" | "era" => &["narrow", "short", "long"],
        "year" | "day" | "hour" | "minute" | "second" => &["2-digit", "numeric"],
        "month" => &["2-digit", "numeric", "narrow", "short", "long"],
        "dayPeriod" => &["narrow", "short", "long"],
        "timeZoneName" => &[
            "short",
            "long",
            "shortOffset",
            "longOffset",
            "shortGeneric",
            "longGeneric",
        ],
        _ => return None,
    })
}

/// Install `Intl.DateTimeFormat` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    // §11.3.1: `%DateTimeFormat%` has `length` 0 and is callable with and without `new`
    // (`constructor-no-instanceof.js` calls it bare and then formats through the receiver).
    interp.realm.date_time_format_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("DateTimeFormat", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // §11.3.3: `format` is an accessor whose getter answers a **bound function**, exactly like
    // `NumberFormat`'s — `format-function-{name,length}.js` and
    // `bound-to-datetimeformat-instance.js` pin the shape.
    let format_getter = interp.new_native("get format", 0, format_getter);
    proto.define(
        "format",
        Property::accessor_with(Some(Value::Object(format_getter)), None, false),
    );

    crate::builtins::define_method(&proto, "formatToParts", 1, format_to_parts, interp);
    crate::builtins::define_method(&proto, "formatRange", 2, format_range, interp);
    crate::builtins::define_method(
        &proto,
        "formatRangeToParts",
        2,
        format_range_to_parts,
        interp,
    );
    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);

    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.DateTimeFormat", interp);
    intl.define(
        "DateTimeFormat",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §11.3.3's `get format`: a bound function closed over the instance, cached in
/// `[[BoundFormat]]` (`bound-format-stored-in-instance.js`).
fn format_getter(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // §11.3.3 step 3: `? RequireInternalSlot(dtf, [[InitializedDateTimeFormat]])`. Reading the
    // getter off the prototype itself is a `TypeError`
    // (`this-value-datetimeformat-prototype.js`).
    let instance = date_time_format_instance(interp, &this)?;
    // §11.3.3 step 4: reuse the stored bound function when there is one.
    if let Some(bound) = interp.internal_get(&instance, SLOT_BOUND_FORMAT) {
        return Ok(bound);
    }
    let target = interp.box_alloc(interp.try_new_native("", 1, format_call))?;
    let bound = interp.new_bound(
        Value::Object(target),
        Value::Object(instance.clone()),
        Vec::new(),
    )?;
    // `format-function-{name,length}.js` assert `length` is 1 and `name` is `""`, and
    // `format-function-property-order.js` asserts `length` is defined *before* `name`.
    bound.define("length", Property::configurable_only(Value::Int(1)));
    bound.define(
        "name",
        Property::configurable_only(interp.box_alloc(interp.try_string(""))?),
    );
    interp.internal_set(&instance, SLOT_BOUND_FORMAT, Value::Object(bound.clone()));
    Ok(Value::Object(bound))
}

/// The object carrying the `[[InitializedDateTimeFormat]]` slots: the receiver itself or,
/// for a legacy chained receiver, the instance behind `%Intl%.[[FallbackSymbol]]`.
fn date_time_format_instance(interp: &mut Interp<'_>, this: &Value) -> JsResult<Gc<JsObject>> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.DateTimeFormat"));
    };
    if interp.internal_get(object, SLOT_LOCALE).is_some() {
        return Ok(object.clone());
    }
    let symbol = super::number_format::fallback_symbol(interp);
    let fallback = interp.get_property_key(object, &PropertyKey::Symbol(symbol))?;
    match fallback {
        Some(Value::Object(inner)) if interp.internal_get(&inner, SLOT_LOCALE).is_some() => {
            Ok(inner)
        }
        _ => Err(interp.type_error("not an Intl.DateTimeFormat")),
    }
}

/// The body behind `get format`.
fn format_call(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // §11.3.3 step 1.a: `date === undefined` means "now".
    let date = arg(args, 0);
    if let Some(text) = format_temporal(interp, &this, &date)? {
        return interp.box_alloc(interp.try_string(text));
    }
    let value = if matches!(date, Value::Undefined) {
        crate::builtins::date::date_now()
    } else {
        interp.to_js_number(&date)?
    };
    let value = time_clip(interp, value)?;
    let text = format_value(interp, &this, value)?;
    interp.box_alloc(interp.try_string(text))
}

/// `ToDateTimeFormattable`'s `Temporal` branch, for the three plain-taking entry points.
///
/// `Ok(None)` means "not a `Temporal` value, convert it as a `Date` instead";
/// `Ok(Some(text))` is the finished answer, formatted at noon for the date-only types and at
/// its own clock for `PlainDateTime`/`PlainTime`, with the formatter's time zone **ignored**
/// (a wall clock has no instant to put in one).
///
/// Two whole functions rather than one with a `cfg` block inside: a `#[cfg]` on a *block*
/// does not suppress name resolution for what follows it, so an `intl`-only build would still
/// look for `builtins::temporal` — which the feature gate removes.
#[cfg(not(feature = "temporal"))]
fn format_temporal(
    interp: &mut Interp<'_>,
    this: &Value,
    value: &Value,
) -> JsResult<Option<String>> {
    let _ = (interp, this, value);
    Ok(None)
}

#[cfg(feature = "temporal")]
fn format_temporal(
    interp: &mut Interp<'_>,
    this: &Value,
    value: &Value,
) -> JsResult<Option<String>> {
    // A `ZonedDateTime` is refused rather than formatted: `temporal-zoneddatetime-not-
    // supported.js` wants a `TypeError` from `format()`, and a `ZonedDateTime` has ISO fields
    // which would otherwise look formattable.
    if crate::builtins::temporal::plain::is_zoned_date_time(interp, value) {
        return Err(interp.type_error("Intl.DateTimeFormat cannot format a Temporal.ZonedDateTime"));
    }
    // A `Temporal.Instant` is an *instant*, not a wall clock: `HandleDateTimeTemporalInstant`
    // uses `[[TemporalInstantFormat]]` — a record whose defaults include the **time** — and
    // the formatter's own time zone.
    if let Some(nanoseconds) = crate::builtins::temporal::instant_nanoseconds_of(interp, value) {
        let (locale, options, zone) = this_date_time_format(interp, this)?;
        let Some(bundle) = temporal_bundle_of(
            interp,
            &locale,
            &options,
            quickjs_intl::intl::datetime::TemporalKind::Instant,
        )?
        else {
            return Ok(Some(String::new()));
        };
        let millis = instant_millis(nanoseconds);
        let offset = offset_at(&zone, millis);
        return match bundle.format(&zone, offset, millis) {
            Ok(formatted) => Ok(Some(formatted.text)),
            Err(_) => Err(interp.range_error("cannot format this Temporal value")),
        };
    }
    let Some((millis, kind)) = crate::builtins::temporal::plain::plain_millis(interp, value) else {
        return Ok(None);
    };
    let (locale, options, zone) = this_date_time_format(interp, this)?;
    if let Some(calendar) = crate::builtins::temporal::plain::calendar_of_value(interp, value) {
        // A year-month or a month-day has no year/month-day of its own to convert: for those
        // two the ISO calendar is **not** exempt (`PlainYearMonth/prototype/toLocaleString/
        // calendar-mismatch.js` requires the `RangeError` even for an ISO value).
        let iso_exempt = !matches!(
            kind,
            quickjs_intl::intl::datetime::TemporalKind::YearMonth
                | quickjs_intl::intl::datetime::TemporalKind::MonthDay
        );
        check_temporal_calendar(interp, &options, &calendar, iso_exempt)?;
    }
    let Some(bundle) = temporal_bundle_of(interp, &locale, &options, kind)? else {
        // `HandleDateTimeTemporal*`: no format for this type means a `TypeError`, not the
        // empty string `bundle_of`'s `None` would produce.
        return Err(
            interp.type_error("no overlap between the requested fields and this Temporal type")
        );
    };
    match bundle.format(&zone, 0, millis) {
        Ok(formatted) => Ok(Some(formatted.text)),
        Err(_) => Err(interp.range_error("cannot format this Temporal value")),
    }
}

/// An epoch-nanosecond count as the (possibly fractional) milliseconds ICU4X takes.
///
/// Truncated toward `-∞` at the nanosecond level so the sub-millisecond digits a `PlainTime`
/// carries survive `formatRange`'s comparisons, but rounded to the milliseconds the formatter
/// actually prints.
#[cfg(feature = "temporal")]
#[allow(clippy::cast_precision_loss)]
fn instant_millis(nanoseconds: i128) -> f64 {
    (nanoseconds / 1_000_000) as f64
}

/// ECMA-262's `TimeClip` — every `DateTimeFormat` operation runs its date through it.
///
/// Three things happen there that a bare `to_js_number` misses:
///
/// * `|x| > 8.64e15` (or a non-finite `x`) is `NaN`, which
///   `PartitionDateTimePattern` step 2 turns into a `RangeError`
///   (`time-clip-near-time-boundaries.js`).
/// * Otherwise the value is truncated toward zero, so `-0.9` formats as `0` and not as one
///   millisecond before the epoch (`time-clip-to-integer.js`).
/// * `-0` becomes `+0`, which only matters for the year-0 boundary but costs nothing to keep.
fn time_clip(interp: &mut Interp<'_>, time: f64) -> JsResult<f64> {
    if !time.is_finite() || time.abs() > 8.64e15 {
        return Err(interp.range_error("date value is out of the representable range"));
    }
    let clipped = time.trunc();
    Ok(if clipped == 0.0 { 0.0 } else { clipped })
}

fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(
        interp,
        args,
        quickjs_intl::intl::datetime::is_supported_locale,
    )
}

fn construct(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let resolved = create_date_time_format(interp, arg(args, 0), arg(args, 1))?;
    chain_date_time_format(interp, resolved, this)
}

/// `11.1.1.1 ChainDateTimeFormat` — the legacy-constructor wrapper.
///
/// Identical in shape to `ChainNumberFormat`: only a bare call whose receiver is already an
/// `%Intl.DateTimeFormat%` instance gets the fallback symbol defined on it
/// (`intl-legacy-constructed-symbol*.js`).
fn chain_date_time_format(interp: &mut Interp<'_>, object: Value, this: Value) -> JsResult<Value> {
    if matches!(interp.current_new_target(), Value::Object(_)) {
        return Ok(object);
    }
    let (Value::Object(receiver), Value::Object(instance)) = (&this, &object) else {
        return Ok(object);
    };
    let Some(proto) = interp.realm.date_time_format_proto.clone() else {
        return Ok(object);
    };
    if !interp.has_prototype_in_chain(&this, &proto)? {
        return Ok(object);
    }
    let symbol = super::number_format::fallback_symbol(interp);
    let defined = interp.object_define_own_property(
        receiver,
        &PropertyKey::Symbol(symbol),
        Property::with_attributes(Value::Object(instance.clone()), false, false),
    )?;
    if !defined {
        return Err(interp.type_error("cannot redefine the Intl legacy constructed symbol"));
    }
    Ok(this)
}

/// `CreateDateTimeFormat` — §11.1.2.
fn create_date_time_format(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    let (tag, bag, zone) = read_options(interp, locales, options)?;

    let object =
        interp.box_alloc(interp.try_new_object(interp.realm.date_time_format_proto.clone()))?;
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(tag))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(bag));
    interp.internal_set(
        &object,
        SLOT_TIME_ZONE,
        interp.box_alloc(interp.try_string(zone.id.clone()))?,
    );
    interp.internal_set(
        &object,
        SLOT_ZONE_OFFSET,
        match zone.fixed_offset {
            Some(offset) => Value::Int(offset),
            None => Value::Undefined,
        },
    );
    Ok(Value::Object(object))
}

/// Read the whole options bag in [`OPTION_ORDER`], and resolve the locale and the zone.
///
/// Returns the resolved tag, the bag of *resolved* values, and the time zone.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(
    String,
    Gc<JsObject>,
    quickjs_intl::intl::datetime::TimeZoneSpec,
)> {
    // §11.1.2 step 2: `CanonicalizeLocaleList` runs before the options bag is touched.
    let requested = canonicalize_locale_list(interp, locales)?;
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => Some(interp.object_from(&options)?),
    };
    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;

    // (a) `ResolveOptions`: `localeMatcher`, then the two string extension keys.
    let _ = read_enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    // Both are validated against the Unicode `type` grammar *here*, before any resolution:
    // §11.1.2 steps 8.a and 27.a make a malformed value a `RangeError` even though a
    // well-formed-but-unavailable one is silently replaced later
    // (`constructor-options-{calendar,numberingSystem}-invalid.js`).
    let calendar_option = read_type_option(interp, &holder, "calendar")?;
    let numbering_option = read_type_option(interp, &holder, "numberingSystem")?;

    // (b) `hour12` and `hourCycle`. `hour12` is read first and, when present, makes the
    // resolution forget `hc` entirely (§11.1.2's `modifyResolutionOptions`).
    let hour12 = match read_option(interp, &holder, "hour12")? {
        Value::Undefined => None,
        Value::Bool(flag) => Some(flag),
        // `GetOption(…, "boolean", …)` returns `Boolean(value)`, so any truthy value counts.
        other => Some(other.to_boolean()),
    };
    let hour_cycle = if hour12.is_some() {
        // Still read — the observer test requires the `get`/`toString` pair to happen — but
        // its value is discarded.
        let _ = read_string_option(interp, &holder, "hourCycle")?;
        None
    } else {
        let value = read_string_option(interp, &holder, "hourCycle")?;
        match value.as_deref() {
            Some("h11") => Some("h11"),
            Some("h12") => Some("h12"),
            Some("h23") => Some("h23"),
            Some("h24") => Some("h24"),
            Some(other) => {
                return Err(interp.range_error(format!("invalid hourCycle {other:?}")));
            }
            None => None,
        }
    };

    // (c) `timeZone`, whose default is the system zone.
    let zone = read_time_zone(interp, &holder)?;

    // (d) The eleven format fields, in Table 16 order. `fractionalSecondDigits` is a number.
    let mut fields = FormatFields::default();
    for &name in &OPTION_ORDER[6..=16] {
        if name == "fractionalSecondDigits" {
            fields.fractional_second_digits = read_fractional_digits(interp, &holder)?;
            continue;
        }
        let value = read_enum_option(interp, &holder, name, field_values(name).unwrap())?;
        fields.set(name, value);
    }
    // §11.1.2 step 37: `formatMatcher` is read even though only `"basic"`/`"best fit"` matter
    // here, because the observer test requires the read.
    let _ = read_enum_option(interp, &holder, "formatMatcher", &["basic", "best fit"])?;
    let date_style = read_enum_option(
        interp,
        &holder,
        "dateStyle",
        &["full", "long", "medium", "short"],
    )?;
    let time_style = read_enum_option(
        interp,
        &holder,
        "timeStyle",
        &["full", "long", "medium", "short"],
    )?;

    // §11.1.2 step 38: styles and explicit fields are mutually exclusive.
    if (date_style.is_some() || time_style.is_some()) && fields.has_any() {
        return Err(interp.type_error(
            "dateStyle/timeStyle must not be combined with explicit format components",
        ));
    }

    let (tag, calendar, numbering, resolved_hc) = resolve_locale(
        interp,
        &requested,
        calendar_option.as_deref(),
        numbering_option.as_deref(),
        hour_cycle,
        hour12.is_some(),
    )?;

    // The bag holds the *resolved* values the formatter reads; `resolvedOptions` re-derives
    // the widths from the pattern, so they are not stored.
    bag.define(
        "calendar",
        Property::with_attributes(interp.box_alloc(interp.try_string(calendar))?, true, true),
    );
    bag.define(
        "numberingSystem",
        Property::with_attributes(interp.box_alloc(interp.try_string(numbering))?, true, true),
    );
    // Only an *explicitly* resolved cycle is stored. When the locale's own clock applies,
    // the pattern decides — and it is what `resolvedOptions` reports — so pre-empting it
    // with a guess here would both format and report the wrong cycle
    // (`resolvedOptions/hourCycle-default.js`).
    if let Some(cycle) = resolved_hc {
        bag.define(
            "hourCycle",
            Property::with_attributes(interp.box_alloc(interp.try_string(cycle))?, true, true),
        );
    }
    if let Some(flag) = hour12 {
        bag.define(
            "hour12",
            Property::with_attributes(Value::Bool(flag), true, true),
        );
    }
    if let Some(style) = &date_style {
        bag.define(
            "dateStyle",
            Property::with_attributes(
                interp.box_alloc(interp.try_string(style.clone()))?,
                true,
                true,
            ),
        );
    }
    if let Some(style) = &time_style {
        bag.define(
            "timeStyle",
            Property::with_attributes(
                interp.box_alloc(interp.try_string(style.clone()))?,
                true,
                true,
            ),
        );
    }
    for (name, value) in fields.pairs() {
        bag.define(
            name,
            Property::with_attributes(interp.box_alloc(interp.try_string(value))?, true, true),
        );
    }
    if let Some(digits) = fields.fractional_second_digits {
        bag.define(
            "fractionalSecondDigits",
            Property::with_attributes(Value::Int(i32::from(digits)), true, true),
        );
    }
    Ok((tag, bag, zone))
}

/// The explicit format fields, in Table 16 order.
#[derive(Debug, Default)]
struct FormatFields {
    weekday: Option<String>,
    era: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    day_period: Option<String>,
    hour: Option<String>,
    minute: Option<String>,
    second: Option<String>,
    fractional_second_digits: Option<u8>,
    time_zone_name: Option<String>,
}

impl FormatFields {
    fn set(&mut self, name: &str, value: Option<String>) {
        let slot = match name {
            "weekday" => &mut self.weekday,
            "era" => &mut self.era,
            "year" => &mut self.year,
            "month" => &mut self.month,
            "day" => &mut self.day,
            "dayPeriod" => &mut self.day_period,
            "hour" => &mut self.hour,
            "minute" => &mut self.minute,
            "second" => &mut self.second,
            "timeZoneName" => &mut self.time_zone_name,
            _ => return,
        };
        *slot = value;
    }

    /// `hasExplicitFormatComponents`.
    fn has_any(&self) -> bool {
        self.weekday.is_some()
            || self.era.is_some()
            || self.year.is_some()
            || self.month.is_some()
            || self.day.is_some()
            || self.day_period.is_some()
            || self.hour.is_some()
            || self.minute.is_some()
            || self.second.is_some()
            || self.fractional_second_digits.is_some()
            || self.time_zone_name.is_some()
    }

    /// The `(property, value)` pairs, in Table 16 order, for storing on the bag.
    fn pairs(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("weekday", self.weekday.as_deref()),
            ("era", self.era.as_deref()),
            ("year", self.year.as_deref()),
            ("month", self.month.as_deref()),
            ("day", self.day.as_deref()),
            ("dayPeriod", self.day_period.as_deref()),
            ("hour", self.hour.as_deref()),
            ("minute", self.minute.as_deref()),
            ("second", self.second.as_deref()),
            ("timeZoneName", self.time_zone_name.as_deref()),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| (name, value)))
    }
}

/// `Get(options, name)`, answering `undefined` when the bag was omitted entirely.
fn option_value(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Value> {
    match holder {
        None => Ok(Value::Undefined),
        Some(holder) => Ok(interp
            .get_property(holder, name)?
            .unwrap_or(Value::Undefined)),
    }
}

/// `GetOption(options, name, type, values, default)`, for the string-typed options.
fn read_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Value> {
    option_value(interp, holder, name)
}

/// A `GetOption(…, "string", …)` whose allowed values are given by the caller.
///
/// Returns the canonical spelling, or `None` when the option was absent. An unrecognized value
/// is a `RangeError` — including `null`, which `GetOption` converts to `"null"`.
fn read_enum_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    values: &[&str],
) -> JsResult<Option<String>> {
    let raw = option_value(interp, holder, name)?;
    if matches!(raw, Value::Undefined) {
        return Ok(None);
    }
    let text = interp.to_js_string(&raw)?;
    if values.contains(&text.as_str()) {
        return Ok(Some(text));
    }
    Err(interp.range_error(format!("{text:?} is not a valid value for {name}")))
}

/// A plain string option, `GetOption(…, "string", empty, …)`: any string is accepted.
fn read_string_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Option<String>> {
    let raw = option_value(interp, holder, name)?;
    if matches!(raw, Value::Undefined) {
        return Ok(None);
    }
    Ok(Some(interp.to_js_string(&raw)?))
}

/// A string option that must match UTS-35's `type` grammar: `3*8alphanum *("-" 3*8alphanum)`.
///
/// `calendar` and `numberingSystem` both go through this, and the grammar is checked before
/// anything else looks at the value — a malformed one is a `RangeError` from the constructor
/// (`constructor-options-{calendar,numberingSystem}-invalid.js`), while a well-formed but
/// unknown one is accepted here and replaced during resolution.
fn read_type_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Option<String>> {
    let Some(text) = read_string_option(interp, holder, name)? else {
        return Ok(None);
    };
    if is_type_grammar(&text) {
        return Ok(Some(text));
    }
    Err(interp.range_error(format!("{text:?} is not a valid value for {name}")))
}

/// `type = 3*8alphanum *("-" 3*8alphanum)` from UTS-35's `unicode_locale_extensions`.
fn is_type_grammar(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// `GetNumberOption(options, "fractionalSecondDigits", 1, 3, undefined)`.
fn read_fractional_digits(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
) -> JsResult<Option<u8>> {
    let raw = option_value(interp, holder, "fractionalSecondDigits")?;
    if matches!(raw, Value::Undefined) {
        return Ok(None);
    }
    let number = interp.to_js_number(&raw)?;
    // `GetNumberOption` = `DefaultNumberOption(ToNumber(value), min, max)`, which range-checks
    // **before** flooring: `3.000001` is a `RangeError`, not `3`
    // (`constructor-options-fractionalSecondDigits-invalid.js`).
    if number.is_nan() || !(1.0..=3.0).contains(&number) {
        return Err(interp.range_error(format!(
            "fractionalSecondDigits must be 1, 2 or 3, not {number}"
        )));
    }
    let floored = number.floor();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(Some(floored as u8))
}

/// `timeZone` → a [`TimeZoneSpec`], defaulting to the system zone.
fn read_time_zone(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
) -> JsResult<quickjs_intl::intl::datetime::TimeZoneSpec> {
    let Some(requested) = read_string_option(interp, holder, "timeZone")? else {
        return Ok(quickjs_intl::intl::datetime::system_zone());
    };
    quickjs_intl::intl::datetime::TimeZoneSpec::resolve(&requested)
        .ok_or_else(|| interp.range_error(format!("{requested:?} is not a valid time zone")))
}

/// `ResolveLocale` for `%DateTimeFormat%`, whose extension keys are `ca`, `hc` and `nu`.
///
/// Beyond picking the values, this has to assemble the **resolved tag**, because the tag is
/// what carries them into ICU4X and what `resolvedOptions().locale` reports. `ResolveLocale`
/// keeps a keyword only when the chosen value equals the one the tag already carried, which is
/// why `{locale: "en-u-ca-iso8601", calendar: "gregory"}` resolves to plain `"en"`.
///
/// The hour cycle is answered as `Option<String>`: `None` means "the locale's own clock",
/// which is *not* a value this function can know — only the pattern ICU4X selects can, and
/// `resolvedOptions` reads it back from there. Reporting a guess instead is what made
/// `resolvedOptions/hourCycle-default.js` fail (`ja` is `h11`, not `h12`).
#[allow(clippy::too_many_arguments)]
fn resolve_locale(
    interp: &mut Interp<'_>,
    requested: &[String],
    calendar_option: Option<&str>,
    numbering_option: Option<&str>,
    hour_cycle_option: Option<&'static str>,
    hour12_present: bool,
) -> JsResult<(String, String, String, Option<String>)> {
    // §11.1.2: `%DateTimeFormat%` answers the *canonicalized* tag, not the maximized one.
    let base = requested
        .first()
        .map(String::as_str)
        .unwrap_or("en-US")
        .to_string();
    let (base_name, keywords) = split_extensions(&base);
    let keyword = |key: &str| {
        keywords
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| value.clone())
    };

    // The `-u-` keyword and the option both carry a calendar, and `ResolveLocale` accepts
    // one only when this build has data for it — so an unavailable value falls through to
    // the other source rather than shadowing it. That is exactly what
    // `resolved-calendar-unicode-extensions-and-options.js` pins:
    // `{locale: "en-u-ca-iso8601", calendar: "invalid"}` keeps `iso8601`, while
    // `{locale: "en-u-ca-invalid", calendar: "invalid2"}` gets the locale default.
    let tag_ca = keyword("ca")
        .and_then(|value| canonical_calendar(&value))
        .filter(|name| is_available_calendar(name));
    let option_ca = calendar_option
        .and_then(canonical_calendar)
        .filter(|name| is_available_calendar(name));
    // `islamic` and `islamic-rgsa` never reach this point: they are not in
    // `AvailableCalendars`, so §11.1.2 steps 9–10's "fall back to an available one" is the
    // same filter as any other unsupported name.
    let calendar = option_ca
        .clone()
        .or_else(|| tag_ca.clone())
        .unwrap_or_else(|| default_calendar(&base_name));

    let tag_nu = keyword("nu").filter(|value| is_supported_numbering_system(value));
    let option_nu = numbering_option
        .map(str::to_ascii_lowercase)
        .filter(|value| is_supported_numbering_system(value));
    let numbering = match (&option_nu, &tag_nu) {
        (Some(option), _) => option.clone(),
        (None, Some(tag)) => tag.clone(),
        (None, None) => super::number_format::default_numbering_system(&base_name),
    };

    // `hc` resolution: an explicit `hourCycle` wins, then the tag's, then the locale default.
    // `hour12` deletes the tag's `hc` (see `modifyResolutionOptions`), so the tag is not
    // consulted at all in that case.
    let tag_hc = if hour12_present {
        None
    } else {
        keyword("hc").filter(|value| is_hour_cycle(value))
    };
    let hour_cycle = hour_cycle_option
        .map(str::to_string)
        .or_else(|| tag_hc.clone());

    // Assemble the tag. A keyword survives only when it agrees with the chosen value, which is
    // `ResolveLocale`'s `supportedExtensionAddition` rule.
    let mut tag = base_name;
    let mut keywords_to_emit: Vec<(&str, String)> = Vec::new();
    if tag_ca.as_deref() == Some(calendar.as_str()) {
        keywords_to_emit.push(("ca", calendar.clone()));
    }
    // `hc` is only kept when the *tag* supplied it and nothing overrode it.
    if let Some(cycle) = &hour_cycle
        && tag_hc.as_deref() == Some(cycle.as_str())
    {
        keywords_to_emit.push(("hc", cycle.clone()));
    }
    if tag_nu.as_deref() == Some(numbering.as_str()) {
        keywords_to_emit.push(("nu", numbering.clone()));
    }
    if !keywords_to_emit.is_empty() {
        tag.push_str("-u");
        // §9.2.7's key order is the `[[RelevantExtensionKeys]]` order: `ca`, `hc`, `nu`.
        for key in ["ca", "hc", "nu"] {
            if let Some((_, value)) = keywords_to_emit.iter().find(|(k, _)| *k == key) {
                tag.push('-');
                tag.push_str(key);
                tag.push('-');
                tag.push_str(value);
            }
        }
    }
    // The tag has to be a legal identifier before it becomes a formatter input; a rejected one
    // would be an engine bug, so it is reported as an internal error rather than silently
    // dropped.
    if tag.parse::<quickjs_intl::intl::locale::LocaleId>().is_err() {
        return Err(interp.type_error(format!("resolved locale {tag:?} is not a valid tag")));
    }
    Ok((tag, calendar, numbering, hour_cycle))
}

/// Split a tag into its base name and its `-u-` keywords.
fn split_extensions(tag: &str) -> (String, Vec<(String, String)>) {
    let Ok(id) = tag.parse::<quickjs_intl::intl::locale::LocaleId>() else {
        return (tag.to_string(), Vec::new());
    };
    (id.base_name().to_string(), id.keywords())
}

/// `CanonicalizeUValue("ca", value)` — see
/// [`quickjs_intl::intl::datetime::canonical_calendar`] for the grammar and the aliases.
fn canonical_calendar(value: &str) -> Option<String> {
    quickjs_intl::intl::datetime::canonical_calendar(value)
}

/// The calendar a locale uses when nothing overrides it.
fn default_calendar(tag: &str) -> String {
    quickjs_intl::intl::datetime::default_calendar(tag)
}

/// Whether this build has data for a canonical calendar name.
///
/// §11.1.2 steps 8–10: a well-formed but unavailable calendar (`"julian"`, `"bangla"`) is
/// replaced by the locale default, and `islamic`/`islamic-rgsa` by an available Islamic one —
/// never reported.
fn is_available_calendar(name: &str) -> bool {
    quickjs_intl::intl::datetime::calendar::is_available_calendar(name)
}

/// Whether a string is one of the four canonical `hc` values.
fn is_hour_cycle(value: &str) -> bool {
    matches!(value, "h11" | "h12" | "h23" | "h24")
}

fn is_supported_numbering_system(name: &str) -> bool {
    quickjs_intl::intl::number::is_supported_numbering_system(name)
}

/// Pull the instance's slots out of `this`, following the legacy fallback symbol once.
fn this_date_time_format(
    interp: &mut Interp<'_>,
    this: &Value,
) -> JsResult<(String, Value, quickjs_intl::intl::datetime::TimeZoneSpec)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.DateTimeFormat"));
    };
    if let Some(locale) = interp.internal_get(object, SLOT_LOCALE) {
        return Ok((
            locale.to_js_string(),
            interp
                .internal_get(object, SLOT_OPTIONS)
                .unwrap_or(Value::Undefined),
            zone_of(interp, object),
        ));
    }
    let symbol = super::number_format::fallback_symbol(interp);
    let fallback = interp.get_property_key(object, &PropertyKey::Symbol(symbol))?;
    let Some(Value::Object(inner)) = fallback else {
        return Err(interp.type_error("not an Intl.DateTimeFormat"));
    };
    let Some(locale) = interp.internal_get(&inner, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.DateTimeFormat"));
    };
    Ok((
        locale.to_js_string(),
        interp
            .internal_get(&inner, SLOT_OPTIONS)
            .unwrap_or(Value::Undefined),
        zone_of(interp, &inner),
    ))
}

/// The `TimeZoneSpec` an instance resolved to.
///
/// The stored identifier is already in canonical form (`"Asia/Calcutta"`, `"+05:30"`), so
/// resolving it again answers the same spec — including the IANA primary name and, for an
/// offset string, the fixed offset.
fn zone_of(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
) -> quickjs_intl::intl::datetime::TimeZoneSpec {
    let id = interp
        .internal_get(object, SLOT_TIME_ZONE)
        .map(|zone| zone.to_js_string())
        .unwrap_or_else(|| "UTC".to_string());
    quickjs_intl::intl::datetime::TimeZoneSpec::resolve(&id)
        .unwrap_or_else(quickjs_intl::intl::datetime::TimeZoneSpec::utc)
}

/// The UTC offset in seconds at `epoch_ms`, for the instance's zone.
///
/// A fixed-offset zone answers with its own offset; a named one reads the platform's TZif
/// database, which is the same source `Date` uses, so the two agree by construction. The
/// *primary* identifier is what is looked up, because a link (`Asia/Calcutta`) has no file of
/// its own on hosts that ship the database with links materialized as copies of the target.
fn offset_at(zone: &quickjs_intl::intl::datetime::TimeZoneSpec, epoch_ms: f64) -> i32 {
    if let Some(offset) = zone.fixed_offset {
        return offset;
    }
    let seconds = (epoch_ms / 1000.0).floor();
    #[allow(clippy::cast_possible_truncation)]
    let seconds = seconds as i64;
    crate::tzif::named_offset(zone.icu_id(), seconds).unwrap_or(0)
}

/// Rebuild the crate-side options from the instance's resolved bag.
fn to_intl_options(options: &Value) -> quickjs_intl::intl::datetime::DateTimeOptions {
    use quickjs_intl::intl::datetime::{DateTimeOptions, DateTimeStyle};
    let text = |name: &str| -> Option<String> {
        match options {
            Value::Object(bag) => match bag.own_property(name).and_then(|p| p.value) {
                Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
                _ => None,
            },
            _ => None,
        }
    };
    let intern = |name: &str| -> Option<&'static str> {
        let value = text(name)?;
        Some(match value.as_str() {
            "2-digit" => "2-digit",
            "numeric" => "numeric",
            "narrow" => "narrow",
            "short" if name == "timeZoneName" => "short",
            "short" => "short",
            "long" => "long",
            "shortOffset" => "shortOffset",
            "longOffset" => "longOffset",
            "shortGeneric" => "shortGeneric",
            "longGeneric" => "longGeneric",
            _ => return None,
        })
    };
    DateTimeOptions {
        date_style: text("dateStyle").and_then(|style| DateTimeStyle::parse(&style)),
        time_style: text("timeStyle").and_then(|style| DateTimeStyle::parse(&style)),
        weekday: intern("weekday"),
        era: intern("era"),
        year: intern("year"),
        month: intern("month"),
        day: intern("day"),
        day_period: intern("dayPeriod"),
        hour: intern("hour"),
        minute: intern("minute"),
        second: intern("second"),
        fractional_second_digits: match options {
            Value::Object(bag) => match bag
                .own_property("fractionalSecondDigits")
                .and_then(|p| p.value)
            {
                Some(Value::Int(digits)) => u8::try_from(digits).ok(),
                Some(Value::Float(digits)) => Some(digits as u8),
                _ => None,
            },
            _ => None,
        },
        time_zone_name: intern("timeZoneName"),
        // The resolved slots, which are what ICU4X needs and what the tag cannot always carry.
        calendar: quickjs_intl::intl::datetime::calendar::intern_calendar(
            &text("calendar").unwrap_or_default(),
        ),
        numbering_system: intern_numbering_system(&text("numberingSystem").unwrap_or_default()),
        // `hourCycle`'s values are not widths: `h11`/`h12`/`h23`/`h24`, but the option bag
        // stores them as strings like the widths do.
        hour_cycle: match text("hourCycle").as_deref() {
            Some("h11") => Some("h11"),
            Some("h12") => Some("h12"),
            Some("h23") => Some("h23"),
            Some("h24") => Some("h24"),
            _ => None,
        },
        hour12: match options {
            Value::Object(bag) => match bag.own_property("hour12").and_then(|p| p.value) {
                Some(Value::Bool(flag)) => Some(flag),
                _ => None,
            },
            _ => None,
        },
    }
}

/// A `'static` copy of a resolved numbering system, for `DateTimeOptions` (which is `Copy`).
fn intern_numbering_system(name: &str) -> Option<&'static str> {
    let lowered = name.to_ascii_lowercase();
    if lowered.is_empty() {
        return None;
    }
    Some(quickjs_intl::intl::number::intern(&lowered))
}

/// `ToDateTimeOptions(options, required, defaults)` — §20.3.5.2.
///
/// Returns a **new** object whose prototype is the caller's options (or `null` when there were
/// none), with the missing required fields filled in at `"numeric"`. Two details matter:
///
/// * The defaults become *own* properties, so a `year` the caller set through the prototype
///   chain cannot override them — `default-options-object-prototype.js` pins that
///   `Object.prototype.year = "2-digit"` has no effect.
/// * Presence is tested with `Get`, so a getter on the options bag runs here, in the order the
///   spec lists the names, which is what `constructor-options-order.js` observes.
fn to_date_time_options(
    interp: &mut Interp<'_>,
    options: Value,
    required: Required,
    defaults: Defaults,
) -> JsResult<Gc<JsObject>> {
    let holder = match &options {
        Value::Undefined | Value::Null => None,
        value => Some(interp.object_from(value)?),
    };
    // §20.3.5.2 step 2: `OrdinaryObjectCreate(options)` — the caller's bag becomes the
    // prototype, and `undefined`/`null` becomes `%Object.prototype%`-less.
    let bag = interp.box_alloc(interp.try_new_object(holder.clone()))?;
    let mut need_defaults = true;
    let present = |interp: &mut Interp<'_>, names: &[&str]| -> JsResult<bool> {
        let Some(holder) = &holder else {
            return Ok(false);
        };
        for name in names {
            if !matches!(
                interp
                    .get_property(holder, name)?
                    .unwrap_or(Value::Undefined),
                Value::Undefined
            ) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    // §20.3.5.2 steps 4–5: `"any"` runs *both* field lists, so a lone `year` already
    // suppresses the defaults — `toLocaleString([], {year, month})` must not grow a `day`.
    let date_present = matches!(required, Required::Date | Required::Any);
    let time_present = matches!(required, Required::Time | Required::Any);
    // `dateStyle`/`timeStyle` are mutually exclusive with explicit components, and
    // `CreateDateTimeFormat` throws when both appear. The defaults this function invents are
    // components too, so a `dateStyle` bag must **not** get them added —
    // `new Date().toLocaleString("en", { dateStyle: "short" })` is legal in every engine.
    if present(interp, &["dateStyle", "timeStyle"])? {
        need_defaults = false;
    }
    if date_present && present(interp, &["weekday", "year", "month", "day"])? {
        need_defaults = false;
    }
    if time_present
        && present(
            interp,
            &[
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
            ],
        )?
    {
        need_defaults = false;
    }
    if need_defaults {
        let fill = |interp: &mut Interp<'_>, bag: &Gc<JsObject>, names: &[&str]| -> JsResult<()> {
            for name in names {
                let value = interp.box_alloc(interp.try_string("numeric"))?;
                bag.define(name, Property::with_attributes(value, true, true));
            }
            Ok(())
        };
        match defaults {
            Defaults::Date => fill(interp, &bag, &["year", "month", "day"])?,
            Defaults::Time => fill(interp, &bag, &["hour", "minute", "second"])?,
            Defaults::All => {
                fill(interp, &bag, &["year", "month", "day"])?;
                fill(interp, &bag, &["hour", "minute", "second"])?;
            }
            // `Temporal.PlainYearMonth` / `PlainMonthDay`: a year-month has no day to print
            // and a month-day has no year — `default-does-not-include-{day,year}` both say
            // so, and the reference-day `26` of a `PlainYearMonth` must not leak into the
            // default format.
            Defaults::YearMonth => fill(interp, &bag, &["year", "month"])?,
            Defaults::MonthDay => fill(interp, &bag, &["month", "day"])?,
            // `Temporal.ZonedDateTime`: the same six fields as `all`, plus the zone name —
            // and the zone name is part of the *defaults*, not an addition, so a lone
            // component (`{year: "numeric"}`) prints no zone at all
            // (`toLocaleString/lone-options-accepted.js` compares against a `Date`).
            Defaults::Zoned => {
                fill(interp, &bag, &["year", "month", "day"])?;
                fill(interp, &bag, &["hour", "minute", "second"])?;
                // Only when the caller did not ask for a width: an own property here would
                // shadow the inherited `timeZoneName: "long"`
                // (`options-timeZoneName-affects-instance-time-zone.js`).
                if !present(interp, &["timeZoneName"])? {
                    bag.define(
                        "timeZoneName",
                        Property::with_attributes(
                            interp.box_alloc(interp.try_string("short"))?,
                            true,
                            true,
                        ),
                    );
                }
            }
        }
    }
    Ok(bag)
}

/// `ToDateTimeOptions`'s `required` argument.
#[derive(Debug, Clone, Copy)]
pub enum Required {
    /// `"any"` — `toLocaleString`.
    Any,
    /// `"date"` — `toLocaleDateString`.
    Date,
    /// `"time"` — `toLocaleTimeString`.
    Time,
}

/// `ToDateTimeOptions`'s `defaults` argument.
#[derive(Debug, Clone, Copy)]
pub enum Defaults {
    /// `"date"`.
    Date,
    /// `"time"`.
    Time,
    /// `"all"`.
    All,
    /// `year` + `month`: `Temporal.PlainYearMonth.prototype.toLocaleString`.
    YearMonth,
    /// `month` + `day`: `Temporal.PlainMonthDay.prototype.toLocaleString`.
    MonthDay,
    /// date + time + `timeZoneName: "short"`: `Temporal.ZonedDateTime.prototype.toLocaleString`.
    Zoned,
}

/// `Date.prototype.toLocaleString` and friends: `ToDateTimeOptions` + `CreateDateTimeFormat` +
/// `FormatDateTime`, which is exactly §21.4.4.38–.40.
///
/// The date methods used to answer a fixed English string with `GMT+…`, which made
/// `intl402/DateTimeFormat/date-time-options.js` fail on every locale. They share this one
/// entry point so the three can only differ in the `(required, defaults)` pair.
pub fn format_for_to_locale_string(
    interp: &mut Interp<'_>,
    epoch_ms: f64,
    locales: Value,
    options: Value,
    required: Required,
    defaults: Defaults,
) -> JsResult<String> {
    // §21.4.4.38 step 2: a non-finite time value is `"Invalid Date"` **before** the options
    // bag or the locale list is touched, which is what `this-value-invalid-date.js` asserts
    // for all three of `toLocaleString`/`toLocaleDateString`/`toLocaleTimeString`. The
    // `Intl.DateTimeFormat.prototype.format` path keeps its `RangeError` — the two differ on
    // purpose. Without this shortcut the formatter was built first and then threw.
    if !epoch_ms.is_finite() {
        return Ok("Invalid Date".to_string());
    }
    let bag = to_date_time_options(interp, options, required, defaults)?;
    let object = create_date_time_format(interp, locales, Value::Object(bag))?;
    format_value(interp, &object, epoch_ms)
}

/// The instance's formatter, rebuilt per call.
///
/// Nothing is cached, for the same reason `NumberFormat` caches nothing: the crate-side value
/// is cheap to build next to the ICU4X load it already does, and a cache would have to be
/// invalidated by nothing in particular.
fn bundle_of(
    locale: &str,
    options: &Value,
) -> Option<quickjs_intl::intl::datetime::DateTimeFormatterBundle> {
    let intl_options = to_intl_options(options);
    quickjs_intl::intl::datetime::DateTimeFormatterBundle::new(locale, intl_options).ok()
}

/// [`bundle_of`] for a `Temporal` plain value: the format narrowed to the type's own fields.
///
/// `Ok(None)` is `HandleDateTimeTemporal*`'s `TypeError` — the request has no field in common
/// with the type, e.g. `{year: "numeric"}` on a `PlainTime`
/// (`format/temporal-objects-not-overlapping-options.js`).
#[cfg(feature = "temporal")]
fn temporal_bundle_of(
    interp: &Interp<'_>,
    locale: &str,
    options: &Value,
    kind: quickjs_intl::intl::datetime::TemporalKind,
) -> JsResult<Option<quickjs_intl::intl::datetime::DateTimeFormatterBundle>> {
    let intl_options = to_intl_options(options);
    match quickjs_intl::intl::datetime::DateTimeFormatterBundle::for_temporal(
        locale,
        intl_options,
        kind,
    ) {
        Ok(bundle) => Ok(bundle),
        Err(_) => Err(interp.range_error("cannot build a formatter for this Temporal value")),
    }
}

#[cfg(feature = "temporal")]
/// `HandleDateTimeValue`'s calendar check: a `Temporal` value's own calendar must be ISO or
/// equal to the formatter's resolved one — `toLocaleString/calendar-mismatch.js` walks a
/// value in the locale's calendar, an ISO value (both fine) and one in a third calendar
/// (`RangeError`).
fn check_temporal_calendar(
    interp: &mut Interp<'_>,
    options: &Value,
    calendar: &str,
    iso_exempt: bool,
) -> JsResult<()> {
    if calendar == "iso8601" && iso_exempt {
        return Ok(());
    }
    let Value::Object(bag) = options else {
        return Ok(());
    };
    let format_calendar = match interp.get_property(bag, "calendar")? {
        Some(Value::String(text)) => text.to_string_lossy().into_owned(),
        _ => String::from("gregory"),
    };
    if format_calendar == calendar {
        Ok(())
    } else {
        Err(interp.range_error("calendar mismatch between the Temporal value and the formatter"))
    }
}

#[cfg(feature = "temporal")]
/// `Temporal.Plain*#toLocaleString`, with the type's own narrowing.
///
/// The whole point is that this is `format()`'s path — `TemporalKind`'s record decides what
/// a request with no component options prints (`PlainDate` a date, `PlainTime` a time, …)
/// and, crucially, that a request with **no overlap** with the type is a `TypeError`:
/// `PlainTime/prototype/toLocaleString/datestyle-and-timestyle.js` wants `{dateStyle: "short"}`
/// on a `PlainTime` to throw, which a plain `Date` bundle would happily print.
///
/// # Errors
///
/// `TypeError` for a request that does not overlap the type, `RangeError` for a calendar
/// mismatch or a locale with no such pattern.
#[cfg(feature = "temporal")]
pub fn format_temporal_for_to_locale_string(
    interp: &mut Interp<'_>,
    fields: quickjs_intl::temporal::IsoFields,
    calendar: &str,
    kind: quickjs_intl::intl::datetime::TemporalKind,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    use quickjs_intl::intl::datetime::TemporalKind;
    let (required, defaults) = match kind {
        TemporalKind::Date => (Required::Date, Defaults::Date),
        TemporalKind::YearMonth => (Required::Date, Defaults::YearMonth),
        TemporalKind::MonthDay => (Required::Date, Defaults::MonthDay),
        TemporalKind::Time => (Required::Time, Defaults::Time),
        _ => (Required::Any, Defaults::All),
    };
    // A style half the type has no field for is a `TypeError` here — unlike
    // `DateTimeFormat.prototype.format`, which narrows it:
    // `PlainDate/prototype/toLocaleString/datestyle-and-timestyle.js` asks for
    // `{dateStyle: "full", timeStyle: "full"}` on a `PlainDate` and requires the throw, and
    // the `PlainTime` counterpart requires the same for the reverse pair.
    if let Value::Object(object) = &options {
        let present = |interp: &mut Interp<'_>, name: &str| -> JsResult<bool> {
            Ok(!matches!(
                interp
                    .get_property(object, name)?
                    .unwrap_or(Value::Undefined),
                Value::Undefined
            ))
        };
        let forbidden = match kind {
            TemporalKind::Date | TemporalKind::YearMonth | TemporalKind::MonthDay => "timeStyle",
            TemporalKind::Time => "dateStyle",
            _ => "",
        };
        if !forbidden.is_empty() && present(interp, forbidden)? {
            return Err(interp.type_error(format!(
                "{forbidden} cannot be used with this Temporal type"
            )));
        }
    }
    let bag = to_date_time_options(interp, options, required, defaults)?;
    let object = create_date_time_format(interp, locales, Value::Object(bag))?;
    let (locale, options, zone) = this_date_time_format(interp, &object)?;
    let iso_exempt = !matches!(
        kind,
        quickjs_intl::intl::datetime::TemporalKind::YearMonth
            | quickjs_intl::intl::datetime::TemporalKind::MonthDay
    );
    check_temporal_calendar(interp, &options, calendar, iso_exempt)?;
    let Some(bundle) = temporal_bundle_of(interp, &locale, &options, kind)? else {
        return Err(
            interp.type_error("no overlap between the requested fields and this Temporal type")
        );
    };
    let millis = crate::builtins::temporal::plain::iso_fields_millis(fields);
    match bundle.format(&zone, 0, millis) {
        Ok(formatted) => Ok(formatted.text),
        Err(_) => Err(interp.range_error("cannot format this Temporal value")),
    }
}

#[cfg(feature = "temporal")]
/// `Temporal.ZonedDateTime.prototype.toLocaleString`.
///
/// Three differences from `Date.prototype.toLocaleString`: the instance's own zone is the
/// formatter's zone, a `timeZone` option is a `TypeError` even when it agrees
/// (`options-timeZone.js` — `HasProperty`, so `{ timeZone: undefined }` throws too), and
/// `timeZoneName` defaults to `"short"` unless `dateStyle`/`timeStyle` chose a whole format
/// (`default-includes-time-and-time-zone-name.js`).
///
/// # Errors
///
/// `TypeError` when the options carry `timeZone`, `RangeError` when the locale has a pattern
/// that cannot format these options.
#[cfg(feature = "temporal")]
#[allow(clippy::too_many_arguments)]
pub fn format_zoned_for_to_locale_string(
    interp: &mut Interp<'_>,
    epoch_ms: f64,
    time_zone: &str,
    calendar: &str,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    if let Value::Object(object) = &options
        && interp.has_property_key(object, &crate::object::PropertyKey::from("timeZone"))?
    {
        return Err(interp.type_error(
            "timeZone option is not allowed for Temporal.ZonedDateTime.prototype.toLocaleString",
        ));
    }
    let bag = to_date_time_options(interp, options, Required::Any, Defaults::Zoned)?;
    bag.define(
        "timeZone",
        Property::with_attributes(interp.box_alloc(interp.try_string(time_zone))?, true, true),
    );
    let object = create_date_time_format(interp, locales, Value::Object(bag))?;
    let (_, resolved, _) = this_date_time_format(interp, &object)?;
    check_temporal_calendar(interp, &resolved, calendar, true)?;
    format_value(interp, &object, epoch_ms)
}

#[cfg(feature = "temporal")]
/// `Temporal.Plain*#toLocaleString` — `ToDateTimeFormattable` + `FormatDateTime`.
///
/// A `Plain*` value has no instant, so the nine ISO fields are handed to the formatter as
/// *wall-clock* time in the formatter's own zone (which is what
/// `intl402/DateTimeFormat/prototype/format/temporal-objects-ignore-timezone.js` means by
/// "the time zone option is not applied"). Passing `offset = 0` is exactly that: ICU4X's
/// `zoned` only adds the offset to reach the local clock, so no shifting happens.
///
/// # Errors
///
/// `RangeError` when the locale/calendar has no pattern for these fields.
#[allow(clippy::too_many_arguments)]
pub fn format_iso_for_to_locale_string(
    interp: &mut Interp<'_>,
    fields: quickjs_intl::temporal::IsoFields,
    locales: Value,
    options: Value,
    required: Required,
    defaults: Defaults,
) -> JsResult<String> {
    let bag = to_date_time_options(interp, options, required, defaults)?;
    let object = create_date_time_format(interp, locales, Value::Object(bag))?;
    let (locale, options, zone) = this_date_time_format(interp, &object)?;
    let Some(bundle) = bundle_of(&locale, &options) else {
        return Ok(String::new());
    };
    // Days since the epoch for the proleptic Gregorian triple, by Howard Hinnant's
    // `days_from_civil` — the same inverse `Temporal.Now`'s tests use, kept local because
    // the crate does not expose one.
    let (mut year, month) = (i64::from(fields.year), i64::from(fields.month));
    if month <= 2 {
        year -= 1;
    }
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + i64::from(fields.day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let millis = days * 86_400_000
        + i64::from(fields.hour) * 3_600_000
        + i64::from(fields.minute) * 60_000
        + i64::from(fields.second) * 1_000
        + i64::from(fields.millisecond);
    #[allow(clippy::cast_precision_loss)]
    let millis = millis as f64;
    match bundle.format(&zone, 0, millis) {
        Ok(formatted) => Ok(formatted.text),
        Err(_) => Err(interp.range_error("cannot format this Temporal value")),
    }
}

#[cfg(feature = "temporal")]
/// `Temporal.PlainTime.prototype.toLocaleString`.
///
/// # Errors
///
/// `RangeError` when the locale has no pattern for a time.
pub fn format_time_for_to_locale_string(
    interp: &mut Interp<'_>,
    time: quickjs_intl::temporal::TimeFields,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    format_iso_for_to_locale_string(
        interp,
        quickjs_intl::temporal::IsoFields {
            year: 1970,
            month: 1,
            day: 1,
            hour: time.hour as u8,
            minute: time.minute as u8,
            second: time.second as u8,
            millisecond: time.millisecond as u16,
            microsecond: time.microsecond as u16,
            nanosecond: time.nanosecond as u16,
        },
        locales,
        options,
        Required::Time,
        Defaults::Time,
    )
}

#[cfg(feature = "temporal")]
/// `Temporal.PlainYearMonth.prototype.toLocaleString`.
///
/// # Errors
///
/// `RangeError` when the locale has no pattern for these fields.
pub fn format_year_month_for_to_locale_string(
    interp: &mut Interp<'_>,
    year: i32,
    month: u8,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    format_iso_for_to_locale_string(
        interp,
        quickjs_intl::temporal::IsoFields {
            year,
            month,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            microsecond: 0,
            nanosecond: 0,
        },
        locales,
        options,
        Required::Date,
        Defaults::Date,
    )
}

#[cfg(feature = "temporal")]
/// `Temporal.PlainMonthDay.prototype.toLocaleString`.
///
/// # Errors
///
/// `RangeError` when the locale has no pattern for these fields.
pub fn format_month_day_for_to_locale_string(
    interp: &mut Interp<'_>,
    month: u8,
    day: u8,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    format_iso_for_to_locale_string(
        interp,
        quickjs_intl::temporal::IsoFields {
            year: 1972,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            microsecond: 0,
            nanosecond: 0,
        },
        locales,
        options,
        Required::Date,
        Defaults::MonthDay,
    )
}

/// `FormatDateTime` — §11.5.6.
fn format_value(interp: &mut Interp<'_>, this: &Value, epoch_ms: f64) -> JsResult<String> {
    let (locale, options, zone) = this_date_time_format(interp, this)?;
    if !epoch_ms.is_finite() {
        return Err(interp.range_error("date value is NaN or infinite"));
    }
    let Some(bundle) = bundle_of(&locale, &options) else {
        return Ok(String::new());
    };
    let offset = offset_at(&zone, epoch_ms);
    match bundle.format(&zone, offset, epoch_ms) {
        Ok(formatted) => Ok(formatted.text),
        Err(_) => Err(interp.range_error("cannot format this date")),
    }
}

/// `§11.3.6` — `formatToParts`.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options, zone) = this_date_time_format(interp, &this)?;
    let date = arg(args, 0);
    if let Some(formatted) = temporal_parts(interp, &date, &locale, &options, &zone)? {
        return Ok(parts_array(interp, &formatted, false));
    }
    let epoch_ms = if matches!(date, Value::Undefined) {
        crate::builtins::date::date_now()
    } else {
        interp.to_js_number(&date)?
    };
    let epoch_ms = time_clip(interp, epoch_ms)?;
    let Some(bundle) = bundle_of(&locale, &options) else {
        return Ok(Value::Object(
            interp.box_alloc(interp.try_new_array(Vec::new()))?,
        ));
    };
    let offset = offset_at(&zone, epoch_ms);
    let Ok(formatted) = bundle.format(&zone, offset, epoch_ms) else {
        return Err(interp.range_error("cannot format this date"));
    };
    Ok(parts_array(interp, &formatted, false))
}

/// The `Temporal` branch of `formatToParts`/`formatRange`, as a formatted record.
///
/// `Ok(None)` means "not a `Temporal` value, convert it as a `Date`". Sharing this with
/// `format_temporal` keeps `format()` and `formatToParts()` from disagreeing about which
/// values are plain and what clock they format at.
#[cfg(not(feature = "temporal"))]
fn temporal_parts(
    interp: &mut Interp<'_>,
    value: &Value,
    locale: &str,
    options: &Value,
    zone: &quickjs_intl::intl::datetime::TimeZoneSpec,
) -> JsResult<Option<quickjs_intl::intl::datetime::FormattedDateTime>> {
    let _ = (interp, value, locale, options, zone);
    Ok(None)
}

#[cfg(feature = "temporal")]
fn temporal_parts(
    interp: &mut Interp<'_>,
    value: &Value,
    locale: &str,
    options: &Value,
    zone: &quickjs_intl::intl::datetime::TimeZoneSpec,
) -> JsResult<Option<quickjs_intl::intl::datetime::FormattedDateTime>> {
    if crate::builtins::temporal::plain::is_zoned_date_time(interp, value) {
        return Err(interp.type_error("Intl.DateTimeFormat cannot format a Temporal.ZonedDateTime"));
    }
    // An `Instant` has an instant and no wall clock: `[[TemporalInstantFormat]]` and the
    // formatter's own zone, the same path `format()` takes.
    if let Some(nanoseconds) = crate::builtins::temporal::instant_nanoseconds_of(interp, value) {
        let Some(bundle) = temporal_bundle_of(
            interp,
            locale,
            options,
            quickjs_intl::intl::datetime::TemporalKind::Instant,
        )?
        else {
            return Ok(None);
        };
        let millis = instant_millis(nanoseconds);
        let offset = offset_at(zone, millis);
        return match bundle.format(zone, offset, millis) {
            Ok(formatted) => Ok(Some(formatted)),
            Err(_) => Err(interp.range_error("cannot format this Temporal value")),
        };
    }
    let Some((millis, kind)) = crate::builtins::temporal::plain::plain_millis(interp, value) else {
        return Ok(None);
    };
    if let Some(calendar) = crate::builtins::temporal::plain::calendar_of_value(interp, value) {
        let iso_exempt = !matches!(
            kind,
            quickjs_intl::intl::datetime::TemporalKind::YearMonth
                | quickjs_intl::intl::datetime::TemporalKind::MonthDay
        );
        check_temporal_calendar(interp, options, &calendar, iso_exempt)?;
    }
    let Some(bundle) = temporal_bundle_of(interp, locale, options, kind)? else {
        return Err(
            interp.type_error("no overlap between the requested fields and this Temporal type")
        );
    };
    // Offset 0 and the formatter's own zone: `isPlain` means the wall clock is what gets
    // formatted, so no conversion happens.
    match bundle.format(zone, 0, millis) {
        Ok(formatted) => Ok(Some(formatted)),
        Err(_) => Err(interp.range_error("cannot format this Temporal value")),
    }
}

fn format_range(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (formatted, _) = range_parts(interp, &this, args)?;
    let _ = &formatted;
    interp.box_alloc(interp.try_string(formatted_text(&formatted)))
}

fn format_range_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Every range part carries a `source`, including in the `dateStyle`/default modes where
    // `hasExplicitFormatComponents` is false — `formatRangeToParts/en-US.js` looks the
    // separator up as the part with `source: "shared"` and would otherwise find nothing.
    let (formatted, _) = range_parts(interp, &this, args)?;
    Ok(parts_array(interp, &formatted, true))
}

/// Shared body of `formatRange`/`formatRangeToParts` — §11.5.8.
fn range_parts(
    interp: &mut Interp<'_>,
    this: &Value,
    args: &[Value],
) -> JsResult<(
    quickjs_intl::intl::datetime::FormattedDateTime,
    quickjs_intl::intl::datetime::DateTimeFormatterBundle,
)> {
    let (locale, options, zone) = this_date_time_format(interp, this)?;
    // §11.3.4 step 3: a missing argument is a `TypeError`, not a `NaN` date.
    for index in 0..2 {
        if matches!(arg(args, index), Value::Undefined) {
            return Err(interp.type_error("formatRange requires two dates"));
        }
    }
    // Two `Temporal` plain values format as a range of wall clocks; anything else that is
    // `Temporal` is a `TypeError`. Both halves live in [`temporal_range`] so the `intl`-only
    // build does not need to name `builtins::temporal` at all.
    #[cfg(feature = "temporal")]
    if let Some(range) = temporal_range(interp, args, &locale, &options, &zone)? {
        return Ok(range);
    }
    let start = interp.to_js_number(&arg(args, 0))?;
    let end = interp.to_js_number(&arg(args, 1))?;
    let start = time_clip(interp, start)?;
    let end = time_clip(interp, end)?;
    let Some(bundle) = bundle_of(&locale, &options) else {
        return Err(interp.range_error("cannot build a formatter"));
    };
    let start_offset = offset_at(&zone, start);
    let end_offset = offset_at(&zone, end);
    let formatted = bundle
        .format_range(&zone, start_offset, start, end_offset, end)
        .map_err(|_| interp.range_error("cannot format this range"))?;
    Ok((formatted, bundle))
}

/// `PartitionDateTimeRangePattern`'s `Temporal` branch.
///
/// `Ok(None)` means "neither argument is `Temporal`" — format the two as `Date`s instead.
/// Two plain values of the same kind format as a range of wall clocks; two of *different*
/// kinds, or a mixed `Temporal`/`Date` pair, are the `TypeError` the (now removed)
/// `SameTemporalType`-first ordering implies: `fails-on-distinct-temporal-types.js` wants
/// `TypeError` for every mismatched pair, and `to-datetime-formattable-with-different-arg-kinds.js`
/// wants the second argument converted *before* the comparison.
///
/// # Errors
///
/// `TypeError` for a mismatched pair, `RangeError` for two values whose calendars differ
/// (`temporal-objects-throws-with-different-calendars.js`).
#[cfg(feature = "temporal")]
fn temporal_range(
    interp: &mut Interp<'_>,
    args: &[Value],
    locale: &str,
    options: &Value,
    zone: &quickjs_intl::intl::datetime::TimeZoneSpec,
) -> JsResult<
    Option<(
        quickjs_intl::intl::datetime::FormattedDateTime,
        quickjs_intl::intl::datetime::DateTimeFormatterBundle,
    )>,
> {
    use crate::builtins::temporal::{instant_nanoseconds_of, plain};
    // `ToDateTimeFormattable` runs on **both** arguments before either is inspected for its
    // kind, which is why the `valueOf` observer in
    // `to-datetime-formattable-with-different-arg-kinds.js` counts two calls per iteration.
    let first = arg(args, 0);
    let second = arg(args, 1);
    let instant_first = instant_nanoseconds_of(interp, &first);
    let instant_second = instant_nanoseconds_of(interp, &second);
    // `IsTemporalObject` (§15.6.12) covers seven types — the five plain ones, plus
    // `ZonedDateTime` and `Instant`. Leaving the last two out is what turned
    // `formatRange(date, zonedDateTime)` into a `RangeError` from `ToNumber` instead of the
    // `TypeError` `SameTemporalType` owes it.
    let temporal_first = instant_first.is_some() || plain::is_temporal_object(interp, &first);
    let temporal_second = instant_second.is_some() || plain::is_temporal_object(interp, &second);
    if !temporal_first && !temporal_second {
        return Ok(None);
    }
    // `ToDateTimeFormattable` has already run on both arguments, so the *numeric* one has had
    // its `ToNumber` — the observable `valueOf` call — even though the kind check is about to
    // refuse the pair (`to-datetime-formattable-with-different-arg-kinds.js` counts it, and
    // requires it to happen before the `TypeError`).
    if temporal_first != temporal_second {
        let other = if temporal_first { &second } else { &first };
        let _ = interp.to_js_number(other)?;
        return Err(interp.type_error("formatRange needs two dates of the same kind"));
    }
    // `SameTemporalType` (§15.6.13) runs *before* anything is formatted, and it is the whole
    // difference between the two error classes here: two `ZonedDateTime`s are the *same* type,
    // so they reach `HandleDateTimeValue` and get its `TypeError`; a `ZonedDateTime` next to a
    // `PlainDate` is a different type, so it is `SameTemporalType`'s `TypeError` — either way
    // a `TypeError`, never the `RangeError` the calendar check below produces.
    let kind_key = |value: &Value| -> u8 {
        if instant_nanoseconds_of(interp, value).is_some() {
            7 // `[[InitializedTemporalInstant]]`
        } else if plain::is_zoned_date_time(interp, value) {
            6 // `[[InitializedTemporalZonedDateTime]]`
        } else {
            match plain::kind_of_value(interp, value) {
                Some(plain::Kind::Date) => 1,
                Some(plain::Kind::Time) => 2,
                Some(plain::Kind::DateTime) => 3,
                Some(plain::Kind::YearMonth) => 4,
                Some(plain::Kind::MonthDay) => 5,
                None => 0,
            }
        }
    };
    if kind_key(&first) != kind_key(&second) {
        return Err(interp.type_error("formatRange needs two dates of the same kind"));
    }
    // Now that the types match, `HandleDateTimeValue` decides: a `ZonedDateTime` has no
    // format record at all (`formatRange/temporal-zoneddatetime-not-supported.js`).
    if plain::is_zoned_date_time(interp, &first) {
        return Err(interp.type_error("Intl.DateTimeFormat cannot format a Temporal.ZonedDateTime"));
    }
    // An `Instant` pair formats like a `Date` pair, in the formatter's own zone.
    if let (Some(start_ns), Some(end_ns)) = (instant_first, instant_second) {
        let Some(bundle) = bundle_of(locale, options) else {
            return Err(interp.range_error("cannot build a formatter"));
        };
        let start = instant_millis(start_ns);
        let end = instant_millis(end_ns);
        let start_offset = offset_at(zone, start);
        let end_offset = offset_at(zone, end);
        let formatted = bundle
            .format_range(zone, start_offset, start, end_offset, end)
            .map_err(|_| interp.range_error("cannot format this range"))?;
        return Ok(Some((formatted, bundle)));
    }
    let (Some(start), Some(end)) = (
        plain::range_formattable(interp, &first)?,
        plain::range_formattable(interp, &second)?,
    ) else {
        return Err(interp.type_error("formatRange needs two dates of the same kind"));
    };
    if start.calendar != end.calendar {
        return Err(interp.range_error("formatRange needs two Temporal values of one calendar"));
    }
    let Some(bundle) = temporal_bundle_of(interp, locale, options, start.kind)? else {
        return Err(
            interp.type_error("no overlap between the requested fields and this Temporal type")
        );
    };
    let formatted = bundle
        .format_range(zone, 0, start.millis, 0, end.millis)
        .map_err(|_| interp.range_error("cannot format this range"))?;
    Ok(Some((formatted, bundle)))
}

fn formatted_text(formatted: &quickjs_intl::intl::datetime::FormattedDateTime) -> String {
    formatted.text.clone()
}

/// The `formatToParts`/`formatRangeToParts` array.
fn parts_array(
    interp: &mut Interp<'_>,
    formatted: &quickjs_intl::intl::datetime::FormattedDateTime,
    with_source: bool,
) -> Value {
    let elements = formatted
        .parts
        .iter()
        .map(|part| part_object(interp, part, with_source))
        .collect();
    Value::Object(interp.new_array(elements))
}

fn part_object(
    interp: &mut Interp<'_>,
    part: &quickjs_intl::intl::datetime::DateTimePart,
    with_source: bool,
) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    object.define(
        "type",
        Property::with_attributes(interp.string(part.kind.as_str()), true, true),
    );
    object.define(
        "value",
        Property::with_attributes(interp.string(part.value.clone()), true, true),
    );
    if with_source {
        object.define(
            "source",
            Property::with_attributes(interp.string(part.source.as_str()), true, true),
        );
    }
    Value::Object(object)
}

/// `§11.3.2` — `resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, options, zone) = this_date_time_format(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put_text = |interp: &mut Interp<'_>, key: &str, value: &str| -> JsResult<()> {
        let value = interp.box_alloc(interp.try_string(value))?;
        resolved.define(key, Property::with_attributes(value, true, true));
        Ok(())
    };
    let text = |name: &str| -> Option<String> {
        match &options {
            Value::Object(bag) => match bag.own_property(name).and_then(|p| p.value) {
                Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
                _ => None,
            },
            _ => None,
        }
    };

    put_text(interp, "locale", &locale)?;
    put_text(
        interp,
        "calendar",
        &text("calendar").unwrap_or_else(|| "gregory".into()),
    )?;
    put_text(
        interp,
        "numberingSystem",
        &text("numberingSystem").unwrap_or_else(|| "latn".into()),
    )?;
    // §11.3.2's table order: `timeZone` comes before `hourCycle`.
    put_text(interp, "timeZone", &zone.id)?;

    let intl_options = to_intl_options(&options);
    let Ok(bundle) =
        quickjs_intl::intl::datetime::DateTimeFormatterBundle::new(&locale, intl_options)
    else {
        return Ok(Value::Object(resolved));
    };
    let fields = bundle.resolved();

    // §11.3.2: `hourCycle`/`hour12` are reported only when the pattern has an hour.
    if let Some(cycle) = fields.hour_cycle {
        put_text(interp, "hourCycle", cycle)?;
        if let Some(hour12) = fields.hour12() {
            resolved.define(
                "hour12",
                Property::with_attributes(Value::Bool(hour12), true, true),
            );
        }
    }

    // Table 16 order. A style suppresses every width, because `[[DateStyle]]`/`[[TimeStyle]]`
    // are what the instance reports instead (§11.3.2 step 5.d).
    let styled = intl_options.date_style.is_some() || intl_options.time_style.is_some();
    if !styled {
        for (name, value) in [
            ("weekday", fields.weekday),
            ("era", fields.era),
            ("year", fields.year),
            ("month", fields.month),
            ("day", fields.day),
            ("dayPeriod", fields.day_period),
            ("hour", fields.hour),
            ("minute", fields.minute),
            ("second", fields.second),
        ] {
            if let Some(value) = value {
                put_text(interp, name, value)?;
            }
        }
        if let Some(digits) = fields.fractional_second_digits {
            resolved.define(
                "fractionalSecondDigits",
                Property::with_attributes(Value::Int(i32::from(digits)), true, true),
            );
        }
        if let Some(value) = fields.time_zone_name {
            put_text(interp, "timeZoneName", value)?;
        }
    }
    if let Some(style) = &intl_options.date_style {
        put_text(interp, "dateStyle", style.as_str())?;
    }
    if let Some(style) = &intl_options.time_style {
        put_text(interp, "timeStyle", style.as_str())?;
    }
    Ok(Value::Object(resolved))
}
