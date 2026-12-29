//! `Intl.DurationFormat` — ECMA-402 §1.1 (the `Intl.DurationFormat` proposal).
//!
//! # The formatter is a composition, not a table lookup
//!
//! `PartitionDurationFormatPattern` does not look up a "duration pattern" in CLDR. It builds a
//! `NumberFormat` option bag per unit (`style: "unit"`, `unitDisplay`, `roundingMode: "trunc"`,
//! the fractional digits…), formats each unit through **it**, joins numeric time units with the
//! `":"` separator, and then hands the resulting strings to **`Intl.ListFormat`** with
//! `type: "unit"` and `style: <duration style>`. The two dependencies are the reason this
//! module calls into `number_format` and `quickjs_intl::intl::list` rather than formatting
//! anything itself: test262's reference implementation builds its expectation the same way
//! (`testIntl.js`'s `partitionDurationFormatPattern`), so anything that formatted the parts
//! independently would disagree with the very `NumberFormat` and `ListFormat` this engine
//! ships.
//!
//! # Two display defaults, and why they differ
//!
//! `GetDurationUnitOptions` defaults `xxxDisplay` to **`"always"`**, which is why
//! `new Intl.DurationFormat("en").format({days: 0, hours: 4})` prints `0 days, 4 hours` rather
//! than dropping the zero. The exceptions are the two cases where a unit is part of a numeric
//! run: `style: "digital"` (`auto`) and any unit *following* one styled `numeric`/`2-digit`.
//! `mixed-non-numeric-styles-es.js` and `mixed-short-and-numeric.js` pin the two halves of
//! that rule, one each.
//!
//! # `duration` is three shapes
//!
//! `ToDurationRecord` accepts a `Temporal.Duration` (through its internal slot — **no getters
//! are called**, which `taint-temporal-duration-prototype.js` checks by making every getter
//! throw), an ISO 8601 duration string, or a fields bag. A plain object with no recognised
//! field is a `TypeError`, not a zero duration: `invalid-arguments-throws.js` requires
//! `format({})` and `format({years: undefined})` to throw.
//!
//! The string branch needs the `temporal` feature. With `intl` alone a duration string is a
//! `RangeError` — the parser lives in `quickjs_intl::temporal`, which is compiled out.

use js_gc::Gc;
use quickjs_intl::intl::list::{ListStyle, ListType};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The ten units, in spec table order.
const UNITS: [&str; 10] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];

/// The singular spelling `NumberFormat`'s `unit` option takes.
const SINGULAR: [&str; 10] = [
    "year",
    "month",
    "week",
    "day",
    "hour",
    "minute",
    "second",
    "millisecond",
    "microsecond",
    "nanosecond",
];

/// The resolved locale tag.
const SLOT_LOCALE: &str = "_duration_format_locale";
/// The resolved locale tag plus its `-u-nu-` extension.
const SLOT_NUMBERING_SYSTEM: &str = "_duration_format_nu";
/// The resolved `[[Style]]`.
const SLOT_STYLE: &str = "_duration_format_style";
/// A bag with the ten `[[<Unit>Style]]` and ten `[[<Unit>Display]]` values.
const SLOT_UNITS: &str = "_duration_format_units";
/// `[[FractionalDigits]]`, or `undefined`.
const SLOT_FRACTIONAL_DIGITS: &str = "_duration_format_fractional_digits";

/// Install `Intl.DurationFormat` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.duration_format_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("DurationFormat", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    crate::builtins::define_method(&proto, "format", 1, format, interp);
    crate::builtins::define_method(&proto, "formatToParts", 1, format_to_parts, interp);
    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.DurationFormat", interp);
    intl.define(
        "DurationFormat",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// The resolved options of an instance, as read back from its slots.
struct Resolved {
    locale: String,
    numbering_system: String,
    style: String,
    unit_styles: [String; 10],
    displays: [String; 10],
    fractional_digits: Option<u32>,
}

/// §1.1.1 — the constructor.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.DurationFormat is not callable"));
    }
    let resolved = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.duration_format_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };

    let units = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    for (index, unit) in UNITS.iter().enumerate() {
        units.define(
            unit,
            Property::with_attributes(
                interp.box_alloc(interp.try_string(resolved.unit_styles[index].clone()))?,
                true,
                true,
            ),
        );
        units.define(
            &format!("{unit}Display"),
            Property::with_attributes(
                interp.box_alloc(interp.try_string(resolved.displays[index].clone()))?,
                true,
                true,
            ),
        );
    }

    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(resolved.locale.clone()))?,
    );
    interp.internal_set(
        &object,
        SLOT_NUMBERING_SYSTEM,
        interp.box_alloc(interp.try_string(resolved.numbering_system.clone()))?,
    );
    interp.internal_set(
        &object,
        SLOT_STYLE,
        interp.box_alloc(interp.try_string(resolved.style.clone()))?,
    );
    interp.internal_set(&object, SLOT_UNITS, Value::Object(units));
    interp.internal_set(
        &object,
        SLOT_FRACTIONAL_DIGITS,
        match resolved.fractional_digits {
            Some(digits) => Value::Int(digits as i32),
            None => Value::Undefined,
        },
    );
    Ok(Value::Object(object))
}

/// `GetOption(options, name, "string", allowed, undefined)`.
fn enum_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    allowed: &[&str],
) -> JsResult<Option<String>> {
    let value = match holder {
        Some(holder) => interp
            .get_property(holder, name)?
            .unwrap_or(Value::Undefined),
        None => Value::Undefined,
    };
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let text = interp.to_string_strict(&value)?;
    if !allowed.contains(&text.as_str()) {
        return Err(interp.range_error(format!("{text:?} is not a valid {name}")));
    }
    Ok(Some(text))
}

/// `GetNumberOption(options, "fractionalDigits", 0, 9, undefined)`.
fn number_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    minimum: f64,
    maximum: f64,
) -> JsResult<Option<u32>> {
    let value = match holder {
        Some(holder) => interp
            .get_property(holder, name)?
            .unwrap_or(Value::Undefined),
        None => Value::Undefined,
    };
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let number = interp.to_js_number(&value)?;
    if number.is_nan() || number < minimum || number > maximum {
        return Err(interp.range_error(format!("{name} is out of range")));
    }
    Ok(Some(number.floor() as u32))
}

/// Instance fields a unit's style may take.
fn styles_for(unit: &str) -> &'static [&'static str] {
    match unit {
        "hours" | "minutes" | "seconds" => &["long", "short", "narrow", "numeric", "2-digit"],
        "milliseconds" | "microseconds" | "nanoseconds" => &["long", "short", "narrow", "numeric"],
        _ => &["long", "short", "narrow"],
    }
}

/// The default a unit takes when the base style is `digital`.
fn digital_default(unit: &str) -> &'static str {
    match unit {
        "hours" => "numeric",
        "minutes" | "seconds" => "2-digit",
        "milliseconds" | "microseconds" | "nanoseconds" => "numeric",
        _ => "short",
    }
}

/// §1.1.1: `CanonicalizeLocaleList`, then the bag in the spec's exact read order.
///
/// The order is pinned by `constructor-options-order.js` down to the last `Get`:
/// `localeMatcher`, `numberingSystem`, `style`, then for each unit `unit` and `unitDisplay`,
/// and `fractionalDigits` last. `ResolveLocale` sits between `numberingSystem` and `style`,
/// which is why the numbering system is resolved before anything else is read.
fn read_options(interp: &mut Interp<'_>, locales: Value, raw_options: Value) -> JsResult<Resolved> {
    let requested = canonicalize_locale_list(interp, locales)?;
    let holder = match &raw_options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => {
            return Err(interp.type_error("options must be undefined or an object"));
        }
    };

    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    // `numberingSystem` is a Unicode *type* value: malformed is a `RangeError` here, an
    // unsupported name is not.
    let requested_nu = read_numbering_system(interp, &holder)?;
    let supported: Vec<String> = requested
        .iter()
        .filter(|tag| quickjs_intl::intl::locale::has_language_data(tag))
        .cloned()
        .collect();
    let (locale, numbering_system) =
        super::number_format::resolve_locale(interp, &supported, requested_nu)?;

    let style = enum_option(
        interp,
        &holder,
        "style",
        &["long", "short", "narrow", "digital"],
    )?
    .unwrap_or_else(|| "short".to_string());

    let mut unit_styles: [String; 10] = Default::default();
    let mut displays: [String; 10] = Default::default();
    let mut prev_style = style.clone();
    for (index, unit) in UNITS.iter().enumerate() {
        let (unit_style, display) = unit_options(interp, &holder, unit, &style, &prev_style)?;
        unit_styles[index] = unit_style.clone();
        displays[index] = display;
        prev_style = unit_style;
    }
    let fractional_digits = number_option(interp, &holder, "fractionalDigits", 0.0, 9.0)?;

    Ok(Resolved {
        locale,
        numbering_system,
        style,
        unit_styles,
        displays,
        fractional_digits,
    })
}

/// The `numberingSystem` option, validated as a Unicode type, as a lower-cased name.
fn read_numbering_system(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
) -> JsResult<Option<String>> {
    let value = match holder {
        Some(holder) => interp
            .get_property(holder, "numberingSystem")?
            .unwrap_or(Value::Undefined),
        None => Value::Undefined,
    };
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let text = interp.to_string_strict(&value)?;
    if !super::is_unicode_type(&text) {
        return Err(interp.range_error(format!("{text:?} is not a numbering system")));
    }
    Ok(Some(text.to_ascii_lowercase()))
}

/// `GetDurationUnitOptions(unit, options, baseStyle, stylesList, digitalBase, prevStyle)`.
///
/// The three rules that are visible from a script:
///
/// * a unit after a `numeric`/`2-digit` one **must** be numeric-like, or it is a `RangeError`
///   (`constructor-options-style-conflict.js`);
/// * the default for the unit after a numeric one is `2-digit` for minutes and seconds and
///   `numeric` otherwise (`constructor-unit-style-defaults.js`);
/// * `xxxDisplay` defaults to `"auto"` in those two cases and to `"always"` everywhere else.
fn unit_options(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    unit: &str,
    base_style: &str,
    prev_style: &str,
) -> JsResult<(String, String)> {
    let style = enum_option(interp, holder, unit, styles_for(unit))?;
    let explicit = style.is_some();
    let prev_numeric = prev_style == "numeric" || prev_style == "2-digit";
    let style = match style {
        Some(style) => style,
        None => {
            if prev_numeric {
                // `2-digit` for the units that read as a clock, `numeric` for the rest.
                if unit == "minutes" || unit == "seconds" {
                    "2-digit".to_string()
                } else {
                    "numeric".to_string()
                }
            } else if base_style == "digital" {
                digital_default(unit).to_string()
            } else {
                base_style.to_string()
            }
        }
    };
    // Step 6: a numeric run cannot be followed by a textual unit.
    if prev_numeric && style != "numeric" && style != "2-digit" {
        return Err(interp.range_error(format!("{unit} cannot be {style:?} after a numeric unit")));
    }
    // The display default is `"auto"` except in two cases, both measured against V8:
    //
    //   * a **clock** unit styled numeric (`{hours: "numeric"}` gives `hoursDisplay:
    //     "always"` and drags the two units after it with it) — the parts of a clock are
    //     always on screen, even at zero;
    //   * a unit whose style the caller **set explicitly** to a textual one
    //     (`{days: "short"}` → `daysDisplay: "always"`, even when `style` is also `"short"`),
    //     which is what makes `mixed-non-numeric-styles-es.js` print `0 d`.
    //
    // An explicitly numeric sub-second unit stays `"auto"`: `{milliseconds: "numeric"}` →
    // `millisecondsDisplay: "auto"`.
    let numeric_clock = matches!(unit, "hours" | "minutes" | "seconds")
        && (style == "numeric" || style == "2-digit");
    let text_style = style == "long" || style == "short" || style == "narrow";
    let default_display = if numeric_clock || (explicit && text_style) {
        "always"
    } else {
        "auto"
    };
    let display = enum_option(
        interp,
        holder,
        &format!("{unit}Display"),
        &["auto", "always"],
    )?
    .unwrap_or_else(|| default_display.to_string());
    Ok((style, display))
}

/// §1.1.2 `Intl.DurationFormat.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, quickjs_intl::intl::locale::has_language_data)
}

/// Read a receiver's slots back into a [`Resolved`].
fn this_duration_format(interp: &mut Interp<'_>, this: &Value) -> JsResult<Resolved> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.DurationFormat"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.DurationFormat"));
    };
    let Some(numbering_system) = interp.internal_get(object, SLOT_NUMBERING_SYSTEM) else {
        return Err(interp.type_error("not an Intl.DurationFormat"));
    };
    let Some(style) = interp.internal_get(object, SLOT_STYLE) else {
        return Err(interp.type_error("not an Intl.DurationFormat"));
    };
    let Some(Value::Object(units)) = interp.internal_get(object, SLOT_UNITS) else {
        return Err(interp.type_error("not an Intl.DurationFormat"));
    };
    let text = |bag: &Gc<JsObject>, name: &str| -> Option<String> {
        match bag.own_property(name).and_then(|property| property.value) {
            Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
            _ => None,
        }
    };
    let mut unit_styles: [String; 10] = Default::default();
    let mut displays: [String; 10] = Default::default();
    for (index, unit) in UNITS.iter().enumerate() {
        unit_styles[index] = text(&units, unit).unwrap_or_else(|| "short".into());
        displays[index] =
            text(&units, &format!("{unit}Display")).unwrap_or_else(|| "always".into());
    }
    let fractional_digits = match interp.internal_get(object, SLOT_FRACTIONAL_DIGITS) {
        Some(Value::Int(digits)) => Some(digits as u32),
        _ => None,
    };
    Ok(Resolved {
        locale: locale.to_js_string(),
        numbering_system: numbering_system.to_js_string(),
        style: style.to_js_string(),
        unit_styles,
        displays,
        fractional_digits,
    })
}

/// `Temporal.Duration.prototype.toLocaleString`'s formatting half.
///
/// §1.1.3 of the Temporal proposal says `toLocaleString` builds an `Intl.DurationFormat`
/// with the same arguments and formats through it, so `returns-same-results-as-DurationFormat.js`
/// compares the two entry points directly. This is the shared half: the options are read the
/// same way, the record comes from the same `ToDurationRecord`, and the parts are the same
/// `PartitionDurationFormatPattern`.
#[cfg(feature = "temporal")]
pub fn format_duration_for_to_locale_string(
    interp: &mut Interp<'_>,
    duration: Value,
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    let resolved = read_options(interp, locales, options)?;
    let record = to_duration_record(interp, &duration)?;
    let parts = partition(interp, &resolved, &record)?;
    let mut text = String::new();
    for part in parts {
        text.push_str(&part.value);
    }
    interp.box_alloc(interp.try_string(text))
}

/// §1.1.3 `Intl.DurationFormat.prototype.format`.
fn format(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let resolved = this_duration_format(interp, &this)?;
    let record = to_duration_record(interp, &arg(args, 0))?;
    let parts = partition(interp, &resolved, &record)?;
    let mut text = String::new();
    for part in parts {
        text.push_str(&part.value);
    }
    interp.box_alloc(interp.try_string(text))
}

/// §1.1.4 `Intl.DurationFormat.prototype.formatToParts`.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let resolved = this_duration_format(interp, &this)?;
    let record = to_duration_record(interp, &arg(args, 0))?;
    let parts = partition(interp, &resolved, &record)?;
    let mut elements: Vec<Value> = Vec::new();
    for part in parts {
        {
            let object =
                interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
            object.define(
                "type",
                Property::with_attributes(
                    interp.box_alloc(interp.try_string(part.kind))?,
                    true,
                    true,
                ),
            );
            object.define(
                "value",
                Property::with_attributes(
                    interp.box_alloc(interp.try_string(part.value))?,
                    true,
                    true,
                ),
            );
            // `[[Unit]]` is only on the parts that came from a `NumberFormat`: the ":" and
            // the list separators have no unit, and `formatToParts`' comparer reads `unit`
            // only where the reference has one.
            if let Some(unit) = part.unit {
                object.define(
                    "unit",
                    Property::with_attributes(
                        interp.box_alloc(interp.try_string(unit))?,
                        true,
                        true,
                    ),
                );
            }
            elements.push(Value::Object(object));
        }
    }
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(elements))?,
    ))
}

/// §1.1.5 `Intl.DurationFormat.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let resolved = this_duration_format(interp, &this)?;
    let object =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put = |name: &str, value: Value| {
        object.define(name, Property::with_attributes(value, true, true));
    };
    put(
        "locale",
        interp.box_alloc(interp.try_string(resolved.locale.clone()))?,
    );
    put(
        "numberingSystem",
        interp.box_alloc(interp.try_string(resolved.numbering_system.clone()))?,
    );
    put(
        "style",
        interp.box_alloc(interp.try_string(resolved.style.clone()))?,
    );
    for (index, unit) in UNITS.iter().enumerate() {
        put(
            unit,
            interp.box_alloc(interp.try_string(resolved.unit_styles[index].clone()))?,
        );
        put(
            &format!("{unit}Display"),
            interp.box_alloc(interp.try_string(resolved.displays[index].clone()))?,
        );
    }
    if let Some(digits) = resolved.fractional_digits {
        put("fractionalDigits", Value::Int(digits as i32));
    }
    Ok(Value::Object(object))
}

/// One part of a formatted duration.
struct Part {
    kind: &'static str,
    value: String,
    unit: Option<&'static str>,
}

/// `ToDurationRecord` — §1.1.6.
///
/// Returns the ten fields in table order as `f64`s that are known to be integral. The
/// `Temporal.Duration` branch reads the internal slot directly, and must: the test taints
/// every getter on `Temporal.Duration.prototype` with a thrower.
fn to_duration_record(interp: &mut Interp<'_>, value: &Value) -> JsResult<[f64; 10]> {
    if let Value::Object(object) = value
        && let Some(fields) = temporal_duration_fields(interp, object)
    {
        // A `Temporal.Duration` is already validated, so only the record shape is checked.
        return Ok(fields);
    }
    if let Value::String(text) = value {
        return parse_duration_string(interp, &text.to_string_lossy());
    }
    let Value::Object(object) = value else {
        // `undefined`, `null`, numbers, bigints, booleans and symbols are all `TypeError`.
        return Err(interp.type_error("duration must be an object or a string"));
    };
    let object = object.clone();
    let mut record = [0.0f64; 10];
    let mut any = false;
    for (index, unit) in UNITS.iter().enumerate() {
        let field = interp
            .get_property(&object, unit)?
            .unwrap_or(Value::Undefined);
        if matches!(field, Value::Undefined) {
            continue;
        }
        any = true;
        record[index] = to_integer_if_integral(interp, &field)?;
    }
    if !any {
        // `{}` and `{ years: undefined }` and `{ year: 1 }` all land here: a bag with no
        // recognised field is not a zero duration.
        return Err(interp.type_error("duration must have at least one recognised field"));
    }
    if !is_valid_duration_record(&record) {
        return Err(interp.range_error("duration is out of range"));
    }
    Ok(record)
}

/// The ten fields of a `Temporal.Duration`, read from its slot rather than its getters.
#[cfg(feature = "temporal")]
fn temporal_duration_fields(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> Option<[f64; 10]> {
    let Value::Object(array) = interp.internal_get(object, "_temporal_duration_fields")? else {
        return None;
    };
    let elements = array.array_elements()?;
    if elements.len() < 10 {
        return None;
    }
    let mut fields = [0.0f64; 10];
    for (slot, value) in fields.iter_mut().zip(elements) {
        *slot = match value {
            Value::Int(small) => f64::from(small),
            Value::Float(large) => large,
            _ => return None,
        };
    }
    Some(fields)
}

#[cfg(not(feature = "temporal"))]
fn temporal_duration_fields(_interp: &mut Interp<'_>, _object: &Gc<JsObject>) -> Option<[f64; 10]> {
    None
}

/// The ISO 8601 duration string branch of `ToDurationRecord`.
///
/// The parser lives in `quickjs_intl::temporal`, so an `intl`-only build answers a
/// `RangeError` for a string. Both the `intl` and the `temporal` feature are on in every
/// build that runs the test262 suites.
#[cfg(feature = "temporal")]
fn parse_duration_string(interp: &mut Interp<'_>, text: &str) -> JsResult<[f64; 10]> {
    match quickjs_intl::temporal::Duration::from_str(text) {
        Ok(duration) => {
            let fields = duration.fields();
            let mut record = [0.0f64; 10];
            for (slot, value) in record.iter_mut().zip(fields) {
                *slot = value as f64;
            }
            Ok(record)
        }
        // §1.1.6: a string that is not an ISO 8601 duration is a `RangeError`.
        Err(_) => Err(interp.range_error(format!("{text:?} is not a valid duration string"))),
    }
}

#[cfg(not(feature = "temporal"))]
fn parse_duration_string(interp: &mut Interp<'_>, text: &str) -> JsResult<[f64; 10]> {
    Err(interp.range_error(format!("{text:?} is not a valid duration string")))
}

/// `ToIntegerIfIntegral`: `ToNumber`, then a `RangeError` for anything that is not integral.
fn to_integer_if_integral(interp: &mut Interp<'_>, value: &Value) -> JsResult<f64> {
    let number = interp.to_js_number(value)?;
    if !number.is_finite() || number.trunc() != number {
        return Err(interp.range_error("duration fields must be integers"));
    }
    // `ToIntegerIfIntegral` answers a **mathematical value**, so `-0` is `0`:
    // `negative-zero.js` requires `{years: -0}` to format exactly like `{years: 0}`.
    Ok(if number == 0.0 { 0.0 } else { number })
}

/// `IsValidDurationRecord` — §1.1.7.
///
/// Two limits: a date field (`years`/`months`/`weeks`) may not reach 2^32, and the whole
/// duration may not reach 2^53 **seconds** — the second one is computed in exact integer
/// nanoseconds, because that boundary is the one
/// `duration-out-of-range-3.js` walks up to one nanosecond from.
fn is_valid_duration_record(record: &[f64; 10]) -> bool {
    let mut sign = 0i32;
    for value in record {
        if *value == 0.0 {
            continue;
        }
        let this_sign = if *value < 0.0 { -1 } else { 1 };
        if sign == 0 {
            sign = this_sign;
        } else if sign != this_sign {
            return false;
        }
    }
    // 2^32 is the ceiling for the date fields.
    const DATE_LIMIT: f64 = 4_294_967_296.0;
    for value in &record[0..3] {
        if value.abs() >= DATE_LIMIT {
            return false;
        }
    }
    // 2^53 **seconds** is the ceiling for the rest. The check is per unit first — in its own
    // unit a value may be as large as 2^53 seconds' worth (milliseconds go up to 9.0e18, which
    // `precision-exact-mathematical-values.js` uses) — and only then summed, in exact integer
    // nanoseconds, because that boundary is one nanosecond wide in
    // `duration-out-of-range-3.js`.
    const SECONDS_LIMIT: f64 = 9_007_199_254_740_992.0;
    const SCALE: [i128; 10] = [
        0,
        0,
        0,
        86_400_000_000_000,
        3_600_000_000_000,
        60_000_000_000,
        1_000_000_000,
        1_000_000,
        1_000,
        1,
    ];
    // Units per second, so the per-unit ceiling is `SECONDS_LIMIT / SECONDS_PER[i]`.
    const SECONDS_PER: [f64; 10] = [
        1.0,
        1.0,
        1.0,
        1.0 / 86_400.0,
        1.0 / 3_600.0,
        1.0 / 60.0,
        1.0,
        1e3,
        1e6,
        1e9,
    ];
    let mut nanoseconds = 0i128;
    for (index, value) in record.iter().enumerate().skip(3) {
        let magnitude = value.abs();
        if magnitude >= SECONDS_LIMIT * SECONDS_PER[index] {
            return false;
        }
        nanoseconds += (magnitude as i128) * SCALE[index];
    }
    nanoseconds < 9_007_199_254_740_992i128 * 1_000_000_000
}

/// The `value` of one unit — either a plain number or an exactly-computed decimal.
///
/// The fractional cases combine seconds with the sub-second units, which cannot be done in
/// `f64` without losing the digits `fractions-of-subsecond-units-en.js` reads: the sum has
/// to be computed in integer nanoseconds and then handed over as a decimal string, which is
/// what the reference implementation does and what `NumberFormat` rounds to a double identically
/// on both sides.
enum UnitValue {
    Number(f64),
    /// Exact decimal digits, without the sign, plus the sign itself.
    Decimal {
        negative: bool,
        digits: String,
    },
}

impl UnitValue {
    fn is_zero(&self) -> bool {
        match self {
            UnitValue::Number(value) => *value == 0.0,
            // A decimal is only built when at least one sub-second field is non-zero, and the
            // fields agree in sign, so it can never be zero.
            UnitValue::Decimal { .. } => false,
        }
    }

    fn as_number(&self) -> f64 {
        match self {
            UnitValue::Number(value) => *value,
            UnitValue::Decimal { negative, digits } => {
                let sign = if *negative { "-" } else { "" };
                format!("{sign}{digits}").parse::<f64>().unwrap_or(f64::NAN)
            }
        }
    }
}

/// `durationToFractional` — the combined value of a numeric run starting at `unit`.
///
/// `exponent` is the number of decimal digits: 9 for seconds, 6 for milliseconds, 3 for
/// microseconds. When there are no smaller non-zero units the plain number is returned, which
/// is why `seconds: 10, nanoseconds: 0` does not gain nine fraction digits.
fn fractional_value(record: &[f64; 10], exponent: u32) -> UnitValue {
    let seconds = record[6];
    let milliseconds = record[7];
    let microseconds = record[8];
    let nanoseconds = record[9];
    match exponent {
        9 if milliseconds == 0.0 && microseconds == 0.0 && nanoseconds == 0.0 => {
            return UnitValue::Number(seconds);
        }
        6 if microseconds == 0.0 && nanoseconds == 0.0 => {
            return UnitValue::Number(milliseconds);
        }
        3 if nanoseconds == 0.0 => {
            return UnitValue::Number(microseconds);
        }
        _ => {}
    }
    let mut total = nanoseconds as i128;
    if exponent >= 9 {
        total += (seconds as i128) * 1_000_000_000;
    }
    if exponent >= 6 {
        total += (milliseconds as i128) * 1_000_000;
    }
    total += (microseconds as i128) * 1_000;
    let negative = total < 0;
    let total = total.abs();
    let divisor = 10i128.pow(exponent);
    let quotient = total / divisor;
    let remainder = total % divisor;
    if remainder == 0 {
        return UnitValue::Decimal {
            negative,
            digits: quotient.to_string(),
        };
    }
    let width = exponent as usize;
    let fraction = format!("{remainder:0width$}");
    let fraction = fraction.trim_end_matches('0');
    UnitValue::Decimal {
        negative,
        digits: format!("{quotient}.{fraction}"),
    }
}

/// §1.1.14 `PartitionDurationFormatPattern`.
fn partition(
    interp: &mut Interp<'_>,
    resolved: &Resolved,
    record: &[f64; 10],
) -> JsResult<Vec<Part>> {
    let mut groups: Vec<Vec<Part>> = Vec::new();
    let mut need_separator = false;
    let mut display_negative_sign = true;
    let mut done = false;
    let negative = record.iter().any(|value| *value < 0.0);

    for index in 0..UNITS.len() {
        if done {
            break;
        }
        let unit = UNITS[index];
        let style = resolved.unit_styles[index].as_str();
        let display = resolved.displays[index].as_str();
        let singular = SINGULAR[index];

        let mut value = UnitValue::Number(record[index]);
        let mut maximum_fraction: Option<u32> = None;
        let mut minimum_fraction: Option<u32> = None;
        let mut truncate = false;

        // Step g: a numeric run that reaches a sub-second unit folds the smaller units into
        // this one and stops the loop afterwards.
        if matches!(unit, "seconds" | "milliseconds" | "microseconds")
            && resolved.unit_styles[index + 1] == "numeric"
        {
            let exponent = match unit {
                "seconds" => 9,
                "milliseconds" => 6,
                _ => 3,
            };
            value = fractional_value(record, exponent);
            maximum_fraction = Some(resolved.fractional_digits.unwrap_or(9));
            minimum_fraction = Some(resolved.fractional_digits.unwrap_or(0));
            truncate = true;
            done = true;
        }

        // Step j: a zero minutes is still shown when seconds will be, so the clock reads
        // `1:00:02` rather than `1:02`.
        let mut display_required = false;
        if unit == "minutes" && need_separator {
            display_required = resolved.displays[6] == "always"
                || record[6] != 0.0
                || record[7] != 0.0
                || record[8] != 0.0
                || record[9] != 0.0;
        }

        if !value.is_zero() || display != "auto" || display_required {
            let mut number = value.as_number();
            let mut sign_display = "auto";
            if display_negative_sign {
                display_negative_sign = false;
                // A leading `0` still carries the sign, which is what
                // `negative-duration-with-leading-zero-*` checks.
                if number == 0.0 && negative {
                    number = -0.0;
                }
            } else {
                sign_display = "never";
            }
            // A single negative sign is printed; the rest of the units format their absolute
            // value. An exact decimal carries its own sign, so it is re-signed here.
            let exact = match &value {
                UnitValue::Decimal { negative, digits } => {
                    let sign = *negative && sign_display != "never";
                    Some((sign, digits.clone()))
                }
                UnitValue::Number(_) => None,
            };

            let bag =
                interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
            let put = |name: &str, value: Value| {
                bag.define(name, Property::with_attributes(value, true, true));
            };
            put(
                "numberingSystem",
                interp.box_alloc(interp.try_string(resolved.numbering_system.clone()))?,
            );
            put(
                "signDisplay",
                interp.box_alloc(interp.try_string(sign_display))?,
            );
            if truncate {
                put(
                    "roundingMode",
                    interp.box_alloc(interp.try_string("trunc"))?,
                );
            }
            if let Some(maximum) = maximum_fraction {
                put("maximumFractionDigits", Value::Int(maximum as i32));
            }
            if let Some(minimum) = minimum_fraction {
                put("minimumFractionDigits", Value::Int(minimum as i32));
            }
            if style == "2-digit" {
                put("minimumIntegerDigits", Value::Int(2));
            }
            if style != "numeric" && style != "2-digit" {
                put("style", interp.box_alloc(interp.try_string("unit"))?);
                put("unit", interp.box_alloc(interp.try_string(singular))?);
                put("unitDisplay", interp.box_alloc(interp.try_string(style))?);
            } else {
                put("useGrouping", Value::Bool(false));
                // `FormatNumericSeconds`: once a preceding time unit is on screen the
                // seconds are padded to two digits (`mixed-short-and-numeric.js`).
                if unit == "seconds" && need_separator && style != "2-digit" {
                    put("minimumIntegerDigits", Value::Int(2));
                }
            }

            let parts = match exact {
                Some((sign, digits)) => super::number_format::format_parts_from_decimal(
                    interp,
                    &resolved.locale,
                    &Value::Object(bag),
                    sign,
                    &digits,
                )?,
                None => super::number_format::format_parts(
                    interp,
                    &resolved.locale,
                    &Value::Object(bag),
                    number,
                )?,
            };
            let elements = match &parts {
                Value::Object(array) => array.array_elements().unwrap_or_default(),
                _ => Vec::new(),
            };
            let mut rendered: Vec<Part> = Vec::new();
            for element in elements {
                let Value::Object(entry) = element else {
                    continue;
                };
                let kind = entry
                    .own_property("type")
                    .and_then(|property| property.value)
                    .map(|value| value.to_js_string())
                    .unwrap_or_default();
                let text = entry
                    .own_property("value")
                    .and_then(|property| property.value)
                    .map(|value| value.to_js_string())
                    .unwrap_or_default();
                rendered.push(Part {
                    kind: leak_kind(&kind),
                    value: text,
                    unit: Some(singular),
                });
            }

            if need_separator {
                if let Some(group) = groups.last_mut() {
                    group.push(Part {
                        kind: "literal",
                        value: ":".to_string(),
                        unit: None,
                    });
                    group.extend(rendered);
                }
            } else {
                if style == "2-digit" || style == "numeric" {
                    need_separator = true;
                }
                groups.push(rendered);
            }
        }
    }

    // The list step: `ListFormat` with `type: "unit"`, and `style: "short"` when the duration
    // style is `digital` (there is no digital list).
    let list_style = match resolved.style.as_str() {
        "digital" => ListStyle::Short,
        "long" => ListStyle::Long,
        "narrow" => ListStyle::Narrow,
        _ => ListStyle::Short,
    };
    let strings: Vec<String> = groups
        .iter()
        .map(|group| {
            let mut text = String::new();
            for part in group {
                text.push_str(&part.value);
            }
            text
        })
        .collect();
    let listed =
        quickjs_intl::intl::list::format(&resolved.locale, ListType::Unit, list_style, &strings);
    let mut flattened: Vec<Part> = Vec::new();
    let mut groups = groups.into_iter();
    for part in listed {
        if part.element {
            if let Some(group) = groups.next() {
                flattened.extend(group);
            }
        } else {
            flattened.push(Part {
                kind: "literal",
                value: part.value,
                unit: None,
            });
        }
    }
    Ok(flattened)
}

/// The part types `NumberFormat` produces are a fixed set of literals; this maps one back to
/// a `'static` name so the part list does not have to own its `kind`.
fn leak_kind(kind: &str) -> &'static str {
    match kind {
        "integer" => "integer",
        "group" => "group",
        "decimal" => "decimal",
        "fraction" => "fraction",
        "literal" => "literal",
        "minusSign" => "minusSign",
        "plusSign" => "plusSign",
        "percentSign" => "percentSign",
        "currency" => "currency",
        "unit" => "unit",
        "infinity" => "infinity",
        "NaN" => "NaN",
        _ => "literal",
    }
}
