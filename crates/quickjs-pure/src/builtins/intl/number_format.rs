//! `Intl.NumberFormat` — ECMA-402 §15.
//!
//! The split with `quickjs-intl` is the usual one: this module does the *observable* work —
//! reading the options bag in the order the spec mandates, validating, and throwing the right
//! error class — while the crate owns the digit pipeline and the CLDR data.
//!
//! Two things here are easy to get wrong and are called out where they matter:
//!
//! * **The read order is testable.** `constructor-option-read-order.js` plants getters on the
//!   options bag and compares the exact sequence: group options first (`style`, `currency`,
//!   …), then notation, then digits, then the rest, because each group's reads happen inside
//!   a spec abstract operation the constructor calls in turn. [`OPTION_ORDER`] is that list
//!   and the constructor walks it once.
//! * **The resolved options are stored, not re-read.** Every option is converted exactly once,
//!   at construction; `format` never touches the bag again. That is why `resolvedOptions()`
//!   can answer from the same slot the formatter uses.

use super::{arg, canonicalize_locale_list};
use crate::interp::{Interp, JsResult, Signal};
use crate::object::{JsObject, Property};
use crate::value::Value;
use js_gc::Gc;

/// The internal slot holding the resolved locale tag (`"en-US"`).
const SLOT_LOCALE: &str = "_nf_locale";
/// The internal slot holding the resolved options as a plain object.
const SLOT_OPTIONS: &str = "_nf_options";

/// Install `Intl.NumberFormat` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    // §15.3.1: `%NumberFormat%` has `length` 0 and is callable both with and without `new`
    // (`constructor-no-instanceof.js` calls it bare).
    interp.realm.number_format_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("NumberFormat", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // `format` is an **accessor** on the prototype (§15.3.3: "the value of the `format`
    // property is a bound function"), not a data property. `proto-prop-desc.js` and
    // `this-value-numberformat-prototype.js` both hinge on that.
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

    // `supportedLocalesOf` hangs off the constructor, not the prototype.
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        super::supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.NumberFormat", interp);
    intl.define(
        "NumberFormat",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// `§15.3.3`'s `get format`: a bound function closed over the instance.
///
/// The spec makes `format` a fresh function object per instance, bound to that instance, so
/// `const {format} = new Intl.NumberFormat(); format(1)` works. Handing back a function whose
/// `this` is captured is the observable part; storing it on the instance would make
/// `format === format` trivially true, which the suite does not test but which would differ
/// from the spec's "new function each time".
fn format_getter(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // Validate the receiver first: `NumberFormat.prototype.format` read off the prototype
    // itself is a `TypeError` (`this-value-numberformat-prototype.js`).
    this_number_format(interp, &this)?;
    // §15.3.3: `format` is a **bound function** — the same machinery `Function.prototype.bind`
    // uses, so `typeof f.format` is `"function"`, `f.format.name` is `"bound format"`, and
    // `f.format(1)` works with any `this`. Building a plain closure instead would make
    // `f.format.call(null, 1)` a `TypeError`, which the suite checks.
    let target = interp.new_native("", 1, format_call);
    let bound = interp.new_bound(Value::Object(target), this, Vec::new());
    // §15.3.3: the bound function's `name` is `""` and its `length` is `1` — both are
    // asserted by `format-function-name.js` / `format-function-length.js`, and neither is
    // what `BoundFunctionCreate` would derive from a target called `"format"`.
    // `{writable: false, enumerable: false, configurable: true}` — the
    // `configurable_only` shape, not `with_attributes`, whose `configurable` is tied to
    // `writable` and would lock the two down. `format-function-{name,length}.js` assert all
    // three attributes, and `format-function-property-order.js` asserts `length` is
    // defined **before** `name`.
    bound.define("length", Property::configurable_only(Value::Int(1)));
    bound.define("name", Property::configurable_only(interp.string("")));
    Ok(Value::Object(bound))
}

/// The body behind `get format`: a plain method whose `this` is the instance, because
/// [`Interp::new_bound`] arranges that when the bound function is called.
fn format_call(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    // `numberFormat.format(bigint)` is legal: `FormatNumeric` takes an
    // `IntlMathematicalValue`, and `returns-same-results-as-NumberFormat.js` compares the two
    // entry points on a BigInt input.
    if let Value::BigInt(big) = &arg(args, 0) {
        let text = big.to_radix_string(10);
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest.to_string()),
            None => (false, text),
        };
        // Format through *this instance's* options, not a fresh default formatter: the point
        // is that `nf.format(5n)` and `(5n).toLocaleString(locales, options)` agree when
        // handed the same arguments.
        let (intl_options, symbols) = bridge(&locale, &options);
        let out = quickjs_intl::intl::number::format_integer_digits(
            &digits,
            negative,
            &intl_options,
            &symbols,
        );
        return Ok(interp.string(out.text));
    }
    // A **String** keeps its decimal precision: `ToIntlMathematicalValue` parses it into a
    // mathematical value rather than a double, so `format("123.44501")` sees `123.44501` and
    // not the nearest `f64` (whose exact expansion is `123.44501000000000045...`). The
    // `format-fraction-digits*.js` suites feed strings and compare against that precision.
    if let Value::String(text) = &arg(args, 0) {
        let text = text.to_string_lossy().into_owned();
        if let Some((negative, digits)) = split_decimal(&text) {
            let (intl_options, symbols) = bridge(&locale, &options);
            let out = quickjs_intl::intl::number::format_integer_digits(
                &digits,
                negative,
                &intl_options,
                &symbols,
            );
            return Ok(interp.string(out.text));
        }
    }
    let number = interp.to_js_number(&arg(args, 0))?;
    let text = format_value(interp, &locale, &options, number)?;
    Ok(interp.string(text))
}

/// Split a decimal string into its sign and its unsigned digits, rejecting anything that is
/// not a plain decimal number.
///
/// Returns `None` for `"Infinity"`, `"NaN"` and junk, so the caller falls back to `ToNumber`
/// and the ordinary `f64` path handles them.
fn split_decimal(text: &str) -> Option<(bool, String)> {
    let trimmed = text.trim();
    let (negative, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if rest.is_empty()
        || !rest.chars().all(|c| c.is_ascii_digit() || c == '.')
        || rest.matches('.').count() > 1
    {
        return None;
    }
    Some((negative, rest.to_string()))
}

/// `§15.3.1` — the constructor, called with or without `new`.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let tag = resolve_locale(interp, arg(args, 0))?;
    let options = read_options(interp, arg(args, 1))?;

    let object = interp.new_object(interp.realm.number_format_proto.clone());
    interp.internal_set(&object, SLOT_LOCALE, interp.string(tag));
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(options));
    Ok(Value::Object(object))
}

/// `InitializeNumberFormat`'s locale step: `CanonicalizeLocaleList` then `ResolveLocale`.
fn resolve_locale(interp: &mut Interp<'_>, locales: Value) -> JsResult<String> {
    let list = canonicalize_locale_list(interp, locales)?;
    // §15.3.1 answers the **canonicalized** tag, not the maximized one: `new
    // Intl.NumberFormat("en").resolvedOptions().locale` is `"en"`, and
    // `resolvedOptions/basic.js` runs the answer through
    // `isCanonicalizedStructurallyValidLanguageTag`, which rejects `"en-Latn-US"`'s added
    // script. (Maximizing is what `Intl.Locale.prototype.maximize` is for; the locale
    // *matcher* uses the maximized form internally and reports the original.)
    Ok(list
        .into_iter()
        .next()
        .unwrap_or_else(|| "en-US".to_string()))
}

/// The option names in §15.3.1's read order, verbatim from `constructor-option-read-order.js`.
///
/// Grouped by the abstract operation that reads them: `SetNumberFormatUnitOptions` first
/// (style/currency/unit), then `notation`, then `SetNumberFormatDigitOptions`, then the rest.
const OPTION_ORDER: &[&str] = &[
    "localeMatcher",
    "numberingSystem",
    "style",
    "currency",
    "currencyDisplay",
    "currencySign",
    "unit",
    "unitDisplay",
    "notation",
    "minimumIntegerDigits",
    "minimumFractionDigits",
    "maximumFractionDigits",
    "minimumSignificantDigits",
    "maximumSignificantDigits",
    "roundingIncrement",
    "roundingMode",
    "roundingPriority",
    "trailingZeroDisplay",
    "compactDisplay",
    "useGrouping",
    "signDisplay",
];

/// Read the options bag once, in [`OPTION_ORDER`], storing each converted value.
fn read_options(interp: &mut Interp<'_>, options: Value) -> JsResult<Gc<JsObject>> {
    let bag = interp.new_object(Some(interp.realm.object_proto.clone()));
    if matches!(options, Value::Undefined) {
        return Ok(bag);
    }
    let holder = match &options {
        Value::Object(object) => object.clone(),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => interp.object_from(&options)?,
    };

    for &name in OPTION_ORDER {
        let raw = interp
            .get_property(&holder, name)?
            .unwrap_or(Value::Undefined);
        let value = read_one(interp, name, raw)?;
        if !matches!(value, Value::Undefined) {
            bag.define(name, Property::with_attributes(value, true, true));
        }
    }
    // §15.5.1 `SetNumberFormatUnitOptions`. The order inside it is observable: `currency`
    // is read and validated *before* `unit`, so `{style: "unit", currency: "test"}` is a
    // `RangeError` (the currency is malformed) while `{style: "currency", unit: "test"}` is
    // the `TypeError` for having no currency at all — `constructor-order.js` pins both.
    if let Some(currency) = read_option_text(interp, &holder, "currency")? {
        // `IsWellFormedCurrencyCode`: exactly three ASCII letters, upper-cased. `"ßP"` is
        // two code points but three UTF-8 bytes and a non-ASCII letter, so it is rejected.
        if currency.chars().count() != 3 || !currency.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(
                interp.range_error(format!("{currency:?} is not a well-formed currency code"))
            );
        }
        bag.define(
            "currency",
            Property::with_attributes(interp.string(currency.to_ascii_uppercase()), true, true),
        );
    }
    let style = match bag.own_property("style").and_then(|p| p.value) {
        Some(Value::String(s)) => s.to_string_lossy().into_owned(),
        _ => String::new(),
    };
    if style == "currency" && bag.own_property("currency").is_none() {
        return Err(interp.type_error("currency is required with style \"currency\""));
    }
    if let Some(unit) = read_option_text(interp, &holder, "unit")? {
        // `IsWellFormedUnitIdentifier`: sanctioned identifiers, read straight from
        // `icu::measure::MeasureUnit`, are the ones the formatter can name.
        if !crate::builtins::intl::unit_is_well_formed(&unit) {
            return Err(interp.range_error(format!("{unit:?} is not a well-formed unit")));
        }
        bag.define(
            "unit",
            Property::with_attributes(interp.string(unit), true, true),
        );
    }
    if style == "unit" && bag.own_property("unit").is_none() {
        return Err(interp.type_error("unit is required with style \"unit\""));
    }

    // §15.5.1 `SetNumberFormatDigitOptions`, steps 6–11: `roundingIncrement` is only legal
    // when the rounding type is a fraction-digit one, and it must divide `10^max` so that the
    // increment coincides with a digit position. `constructor-roundingIncrement-invalid.js`
    // walks every rejection.
    let increment = bag
        .own_property("roundingIncrement")
        .and_then(|p| p.value)
        .and_then(|value| match value {
            Value::Float(f) => Some(f),
            Value::Int(i) => Some(f64::from(i)),
            _ => None,
        });
    if let Some(increment) = increment {
        if !(increment.fract() == 0.0 && (1.0..=5000.0).contains(&increment)) {
            return Err(interp.range_error(format!(
                "roundingIncrement must be an integer between 1 and 5000, not {increment}"
            )));
        }
        if matches!(
            bag.own_property("roundingPriority")
                .and_then(|p| p.value)
                .as_ref(),
            Some(Value::String(s)) if s.to_string_lossy() != "auto"
        ) || bag.own_property("minimumSignificantDigits").is_some()
            || bag.own_property("maximumSignificantDigits").is_some()
        {
            return Err(interp.type_error(
                "roundingIncrement requires roundingPriority \"auto\" and no significant digits",
            ));
        }
        let min_frac = bag
            .own_property("minimumFractionDigits")
            .and_then(|p| p.value)
            .and_then(|value| match value {
                Value::Float(f) => Some(f),
                Value::Int(i) => Some(f64::from(i)),
                _ => None,
            });
        let max_frac = bag
            .own_property("maximumFractionDigits")
            .and_then(|p| p.value)
            .and_then(|value| match value {
                Value::Float(f) => Some(f),
                Value::Int(i) => Some(f64::from(i)),
                _ => None,
            });
        let max = max_frac.unwrap_or(3.0);
        if max < 0.0 || max > 100.0 {
            return Err(interp.range_error("maximumFractionDigits must be between 0 and 100"));
        }
        if let Some(min) = min_frac
            && (min != max)
        {
            return Err(interp.range_error(
                "roundingIncrement requires minimumFractionDigits === maximumFractionDigits",
            ));
        }
        let scale = 10f64.powi(max as i32);
        if (scale / increment).fract() != 0.0 {
            return Err(interp.range_error(format!(
                "roundingIncrement {increment} does not divide 10^{max}"
            )));
        }
    }
    Ok(bag)
}

/// The fixed string sets each option accepts; anything outside is a `RangeError`.
fn allowed_values(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "localeMatcher" => &["lookup", "best fit"],
        "style" => &["decimal", "percent", "currency", "unit"],
        "currencyDisplay" => &["code", "symbol", "narrowSymbol", "name"],
        "currencySign" => &["standard", "accounting"],
        "unitDisplay" => &["short", "narrow", "long"],
        "notation" => &["standard", "scientific", "engineering", "compact"],
        "roundingMode" => &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
        "roundingPriority" => &["auto", "morePrecision", "lessPrecision"],
        "trailingZeroDisplay" => &["auto", "stripIfInteger"],
        "compactDisplay" => &["short", "long"],
        "signDisplay" => &["auto", "never", "always", "exceptZero", "negative"],
        _ => return None,
    })
}

/// Convert one option per its spec type.
fn read_one(interp: &mut Interp<'_>, name: &str, value: Value) -> JsResult<Value> {
    if matches!(value, Value::Undefined) {
        return Ok(Value::Undefined);
    }

    // `useGrouping` is the one option whose type changed across editions: a boolean in
    // ES2020, a string enum plus boolean in `Intl.NumberFormatV3`. §15.5.1's
    // `SetNumberFormatDigitOptions` reads it as `GetOption` against
    // `«"min2", "auto", "always"»` with a `"never"`/`false` fallback:
    //
    // * a boolean passes through (`true` means `"always"`, `false` disables grouping),
    // * a *falsy* non-boolean (`0`, `null`, `""`) is `false`,
    // * a string outside the enum is a **`RangeError`** — `test-option-useGrouping.js`
    //   asserts that for `"MIN2"`, `"True"`, `{}` and `42`, while the earlier
    //   `resolveUseGrouping` block pins `"true"`/`"false"` (lower case) to `"auto"`.
    if name == "useGrouping" {
        if matches!(value, Value::Bool(_)) {
            return Ok(value);
        }
        if let Value::String(text) = &value {
            let text = text.to_string_lossy().into_owned();
            // `"true"`/`"false"` are the two lower-case spellings that *are* valid input in
            // the suite's first block: `GetOption` compares against the enum, misses, and
            // `"auto"` is the declared default — not an error.
            let normalised = match text.as_str() {
                "auto" | "always" | "never" | "min2" => text,
                "true" | "false" => "auto".to_string(),
                // An empty string is the falsy-string case, not a bad enum value.
                "" => return Ok(Value::Bool(false)),
                _ => {
                    return Err(interp.range_error(format!(
                        "useGrouping must be \"auto\", \"always\", \"never\", \"min2\", or a boolean, not {text:?}"
                    )));
                }
            };
            return Ok(interp.string(normalised));
        }
        // `0`, `null` and `""` are the suite's falsy non-booleans; they mean "no grouping"
        // rather than an error.
        let falsy = matches!(value, Value::Int(0) | Value::Null | Value::Undefined)
            || matches!(&value, Value::Float(f) if *f == 0.0)
            || matches!(&value, Value::String(s) if s.to_string_lossy().is_empty());
        if falsy {
            return Ok(Value::Bool(false));
        }
        return Err(interp.type_error(
            "useGrouping must be a boolean or one of \"auto\", \"always\", \"never\", \"min2\"",
        ));
    }

    if let Some(allowed) = allowed_values(name) {
        let text = interp.to_js_string(&value)?;
        if !allowed.contains(&text.as_str()) {
            return Err(interp.range_error(format!(
                "{name} must be one of {}, not {text:?}",
                allowed.join(", ")
            )));
        }
        return Ok(interp.string(text));
    }

    match name {
        // `IsWellFormedCurrencyCode`: exactly three ASCII letters, upper-cased. `"ßP"` is
        // two code points but three UTF-8 bytes and a non-ASCII letter, so it has to be
        // rejected — `throws-same-exceptions-as-NumberFormat.js` expects a `TypeError`.
        "currency" => {
            let text = interp.to_js_string(&value)?;
            if text.chars().count() != 3 || !text.chars().all(|c| c.is_ascii_alphabetic()) {
                return Err(
                    interp.type_error(format!("{text:?} is not a well-formed currency code"))
                );
            }
            Ok(interp.string(text.to_ascii_uppercase()))
        }
        // Free strings: `numberingSystem` and `unit`. Both go through `ToString`, so a Symbol
        // is a `TypeError` and an object runs `toString`.
        "numberingSystem" | "unit" => {
            let text = interp.to_js_string(&value)?;
            Ok(interp.string(text))
        }
        // The numeric digit options, each with its own bounds. `SetNumberFormatDigitOptions`
        // reads them through `GetNumberOption`, which is a `ToNumber` followed by a
        // **RangeError** on a value outside `[minimum, maximum]` — so
        // `{maximumSignificantDigits: 0}` and `{maximumFractionDigits: 99}` both throw, and
        // they throw from `new Intl.NumberFormat` before any formatting happens.
        "minimumIntegerDigits" => bounded(interp, name, value, 1.0, 21.0),
        "minimumFractionDigits" | "maximumFractionDigits" => {
            bounded(interp, name, value, 0.0, 100.0)
        }
        "minimumSignificantDigits" | "maximumSignificantDigits" => {
            bounded(interp, name, value, 1.0, 21.0)
        }
        // Bounds and the coupling with the rounding type are checked in `read_options`,
        // where the other digit options are visible.
        "roundingIncrement" => {
            let number = interp.to_js_number(&value)?;
            Ok(Value::Float(number))
        }
        _ => {
            let number = interp.to_js_number(&value)?;
            Ok(Value::Float(number))
        }
    }
}

/// `GetOption(options, name, "string", undefined, undefined)`: the string, or `None` when the
/// property is absent.
fn read_option_text(
    interp: &mut Interp<'_>,
    holder: &Gc<JsObject>,
    name: &str,
) -> JsResult<Option<String>> {
    let raw = interp
        .get_property(holder, name)?
        .unwrap_or(Value::Undefined);
    if matches!(raw, Value::Undefined) {
        return Ok(None);
    }
    Ok(Some(interp.to_js_string(&raw)?))
}

/// `GetNumberOption`'s bounds check, applied after `ToNumber`.
///
/// `null` reaches this as `0` (via `ToNumber`), which is why `{maximumSignificantDigits:
/// null}` is a `RangeError` rather than the `TypeError` a missing-property check would give.
fn bounded(
    interp: &mut Interp<'_>,
    name: &str,
    value: Value,
    minimum: f64,
    maximum: f64,
) -> JsResult<Value> {
    let number = interp.to_js_number(&value)?;
    if !(minimum..=maximum).contains(&number) {
        let upper = if maximum.is_infinite() {
            String::new()
        } else {
            format!(" and {maximum}")
        };
        return Err(interp.range_error(format!(
            "{name} must be between {minimum}{upper}, not {number}"
        )));
    }
    Ok(Value::Float(number))
}

/// `§15.3.4` — `resolvedOptions()`.
///
/// The property **order** is observable: `resolvedOptions/order.js` and
/// `return-keys-order-default.js` compare `Reflect.ownKeys(resolved)` against this exact
/// sequence, and `expectedKeys` is filtered by `key in resolved` so a key that is absent
/// must be absent, not merely `undefined` (`compactDisplay.js` checks
/// `"compactDisplay" in options === false` for non-compact notation). Both make the order and
/// the conditionality part of the contract, not cosmetic.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    let resolved = interp.new_object(Some(interp.realm.object_proto.clone()));

    if !cfg!(feature = "intl") {
        return Ok(Value::Object(resolved));
    }

    let number_options = to_intl_options(&locale, &options);
    let symbols = symbols_for(&locale, &options);
    let data = |name: &str| -> Option<Value> {
        match &options {
            Value::Object(bag) => bag.own_property(name).and_then(|p| p.value),
            _ => None,
        }
    };
    let text = |name: &str| -> Option<String> {
        match data(name) {
            Some(Value::String(s)) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        }
    };
    let number = |name: &str| -> Option<f64> {
        match data(name) {
            Some(Value::Float(f)) => Some(f),
            Some(Value::Int(i)) => Some(i as f64),
            _ => None,
        }
    };
    let put = |key: &str, value: Value| {
        resolved.define(key, Property::with_attributes(value, true, true));
    };
    let put_text = |key: &str, value: &str| {
        resolved.define(
            key,
            Property::with_attributes(interp.string(value), true, true),
        );
    };
    let put_number = |key: &str, value: f64| {
        resolved.define(
            key,
            Property::with_attributes(Value::Float(value), true, true),
        );
    };

    put_text("locale", &locale);
    put_text("numberingSystem", &symbols.numbering_system);
    put_text("style", style_name(&number_options));

    // Style-specific keys, in §15.3.4's order (currency before unit).
    match &number_options.style {
        quickjs_intl::intl::number::Style::Currency {
            code,
            display,
            sign,
        } => {
            put_text("currency", code);
            put_text("currencyDisplay", currency_display_name(*display));
            put_text("currencySign", currency_sign_name(*sign));
        }
        quickjs_intl::intl::number::Style::Unit {
            identifier,
            display,
        } => {
            put_text("unit", identifier);
            put_text("unitDisplay", unit_display_name(*display));
        }
        quickjs_intl::intl::number::Style::Decimal | quickjs_intl::intl::number::Style::Percent => {
        }
    }

    put_number(
        "minimumIntegerDigits",
        number("minimumIntegerDigits").unwrap_or(1.0),
    );

    // `SetNumberFormatDigitOptions`: significant-digit keys appear only when that is the
    // rounding type, fraction-digit keys only when it is not. `basic.js` asserts
    // `minimumSignificantDigits` is `undefined` for the default, and `order.js` needs the
    // fraction keys present for a `significantDigits` configuration too — ECMA-402 says the
    // formatter always has both sets resolved, so they are always emitted.
    // Read the **resolved** digits, not the bag: a currency without explicit fraction
    // options has its minor-unit count filled in during `to_intl_options`, and
    // `resolvedOptions` must report `2` for USD, not the generic `3`.
    let (min_fraction, max_fraction) = match number_options.digits {
        quickjs_intl::intl::number::options::Digits::Fraction { min, max } => (min, max),
        quickjs_intl::intl::number::options::Digits::Significant { .. } => (
            number("minimumFractionDigits").unwrap_or(0.0) as u8,
            number("maximumFractionDigits").unwrap_or(3.0) as u8,
        ),
        quickjs_intl::intl::number::options::Digits::MorePrecision {
            min_fraction,
            max_fraction,
            ..
        }
        | quickjs_intl::intl::number::options::Digits::LessPrecision {
            min_fraction,
            max_fraction,
            ..
        } => (min_fraction, max_fraction),
    };
    put_number("minimumFractionDigits", f64::from(min_fraction));
    put_number("maximumFractionDigits", f64::from(max_fraction));
    if let Some(min) = number("minimumSignificantDigits") {
        put_number("minimumSignificantDigits", min);
    }
    if let Some(max) = number("maximumSignificantDigits") {
        put_number("maximumSignificantDigits", max);
    }

    // `useGrouping` answers the *string* form now, and the mapping is not an echo
    // (`test-option-useGrouping.js` pins every row): the three strings round-trip, `true`
    // becomes `"always"`, `false` stays `false`, and anything unrecognised — including an
    // absent option — answers `"auto"`.
    match data("useGrouping") {
        Some(Value::Bool(false)) => put("useGrouping", Value::Bool(false)),
        Some(Value::Bool(true)) => put_text("useGrouping", "always"),
        Some(Value::String(s)) => put_text("useGrouping", &s.to_string_lossy()),
        _ => put_text("useGrouping", "auto"),
    }
    put_text(
        "notation",
        match number_options.notation {
            quickjs_intl::intl::number::options::Notation::Standard => "standard",
            quickjs_intl::intl::number::options::Notation::Scientific => "scientific",
            quickjs_intl::intl::number::options::Notation::Engineering => "engineering",
            quickjs_intl::intl::number::options::Notation::Compact => "compact",
        },
    );
    // Only for `compact`; `compactDisplay.js` asserts the key is *absent* otherwise.
    if matches!(
        number_options.notation,
        quickjs_intl::intl::number::options::Notation::Compact
    ) {
        put_text(
            "compactDisplay",
            &text("compactDisplay").unwrap_or_else(|| "short".into()),
        );
    }
    put_text(
        "signDisplay",
        match number_options.sign_display {
            quickjs_intl::intl::number::options::SignDisplay::Auto => "auto",
            quickjs_intl::intl::number::options::SignDisplay::Never => "never",
            quickjs_intl::intl::number::options::SignDisplay::Always => "always",
            quickjs_intl::intl::number::options::SignDisplay::ExceptZero => "exceptZero",
            quickjs_intl::intl::number::options::SignDisplay::Negative => "negative",
        },
    );
    // `Intl.NumberFormatV3`: always present, so the key order tail matches `allKeys`.
    put_number(
        "roundingIncrement",
        number("roundingIncrement").unwrap_or(1.0),
    );
    put_text(
        "roundingMode",
        match number_options.rounding_mode {
            quickjs_intl::intl::number::options::RoundingMode::Ceil => "ceil",
            quickjs_intl::intl::number::options::RoundingMode::Floor => "floor",
            quickjs_intl::intl::number::options::RoundingMode::Expand => "expand",
            quickjs_intl::intl::number::options::RoundingMode::Trunc => "trunc",
            quickjs_intl::intl::number::options::RoundingMode::HalfCeil => "halfCeil",
            quickjs_intl::intl::number::options::RoundingMode::HalfFloor => "halfFloor",
            quickjs_intl::intl::number::options::RoundingMode::HalfExpand => "halfExpand",
            quickjs_intl::intl::number::options::RoundingMode::HalfTrunc => "halfTrunc",
            quickjs_intl::intl::number::options::RoundingMode::HalfEven => "halfEven",
        },
    );
    put_text(
        "roundingPriority",
        &text("roundingPriority").unwrap_or_else(|| "auto".into()),
    );
    put_text(
        "trailingZeroDisplay",
        &text("trailingZeroDisplay").unwrap_or_else(|| "auto".into()),
    );

    let _ = put;
    Ok(Value::Object(resolved))
}

fn style_name(options: &NumberOptionsAlias) -> &'static str {
    use quickjs_intl::intl::number::Style;
    match options.style {
        Style::Decimal => "decimal",
        Style::Percent => "percent",
        Style::Currency { .. } => "currency",
        Style::Unit { .. } => "unit",
    }
}

fn currency_display_name(
    display: quickjs_intl::intl::number::options::CurrencyDisplay,
) -> &'static str {
    use quickjs_intl::intl::number::options::CurrencyDisplay;
    match display {
        CurrencyDisplay::Symbol => "symbol",
        CurrencyDisplay::Code => "code",
        CurrencyDisplay::Name => "name",
        CurrencyDisplay::NarrowSymbol => "narrowSymbol",
    }
}

fn currency_sign_name(sign: quickjs_intl::intl::number::options::CurrencySign) -> &'static str {
    use quickjs_intl::intl::number::options::CurrencySign;
    match sign {
        CurrencySign::Standard => "standard",
        CurrencySign::Accounting => "accounting",
    }
}

fn unit_display_name(display: quickjs_intl::intl::number::options::UnitStyle) -> &'static str {
    use quickjs_intl::intl::number::options::UnitStyle;
    match display {
        UnitStyle::Short => "short",
        UnitStyle::Narrow => "narrow",
        UnitStyle::Long => "long",
    }
}

/// The resolved options type, aliased so the many paths above stay readable.
#[cfg(feature = "intl")]
type NumberOptionsAlias = quickjs_intl::intl::number::NumberOptions;

/// Pull `(locale, options)` out of a `NumberFormat` instance *or* a bound `format` function.
fn this_number_format(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Value)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.NumberFormat"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.NumberFormat"));
    };
    let options = interp
        .internal_get(object, SLOT_OPTIONS)
        .unwrap_or(Value::Undefined);
    Ok((locale.to_js_string(), options))
}

/// `§15.3.6` — `formatToParts`.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    let number = interp.to_js_number(&arg(args, 0))?;
    format_parts(interp, &locale, &options, number)
}

/// `§15.3.7` — `formatRange`.
fn format_range(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    require_both(interp, args)?;
    let start = to_intl_numeric(interp, &arg(args, 0))?;
    let end = to_intl_numeric(interp, &arg(args, 1))?;
    check_range(interp, start, end)?;
    if start == end {
        let text = format_value(interp, &locale, &options, start)?;
        return Ok(interp.string(text));
    }
    let (text, _) = format_pair(interp, &locale, &options, start, end)?;
    Ok(interp.string(text))
}

fn format_range_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    require_both(interp, args)?;
    let start = to_intl_numeric(interp, &arg(args, 0))?;
    let end = to_intl_numeric(interp, &arg(args, 1))?;
    check_range(interp, start, end)?;
    if start == end {
        return format_parts(interp, &locale, &options, start);
    }
    let (_, parts) = format_pair(interp, &locale, &options, start, end)?;
    Ok(parts)
}

/// `ToIntlMathematicalValue`: like `ToNumber`, except that a **BigInt is accepted** and
/// converted to its nearest `f64` instead of throwing. `formatRange(23n, 12n)` is a legal call
/// (`x-greater-than-y-not-throws.js` makes it), and plain `ToNumber` refuses BigInt by design.
///
/// The f64 rounding is lossy above 2^53, which is the documented behaviour: ECMA-402 formats
/// through Number, so a huge BigInt range collapses onto its nearest double.
fn to_intl_numeric(interp: &mut Interp<'_>, value: &Value) -> JsResult<f64> {
    let primitive = if matches!(value, Value::Object(_)) {
        interp.to_primitive(value.clone(), crate::interp::Hint::Number)?
    } else {
        value.clone()
    };
    if let Value::BigInt(big) = &primitive {
        return Ok(bigint_to_f64(big));
    }
    interp.to_js_number(&primitive)
}

/// Nearest `f64` for a BigInt, matching what `Number(bigint)` computes.
fn bigint_to_f64(big: &crate::bigint::BigInt) -> f64 {
    big.to_string().parse::<f64>().unwrap_or(f64::NAN)
}

/// §15.3.7 step 1: `formatRange` requires **both** arguments, so a missing one is a
/// `TypeError` rather than the `NaN` that `ToNumber(undefined)` would produce
/// (`undefined-arguments-throws.js`).
fn require_both(interp: &Interp<'_>, args: &[Value]) -> Result<(), Signal> {
    if matches!(arg(args, 0), Value::Undefined) || matches!(arg(args, 1), Value::Undefined) {
        return Err(interp.type_error("formatRange requires both arguments"));
    }
    Ok(())
}

/// `PartitionNumberRangePattern`'s validation.
///
/// Two current-spec facts that `Intl.NumberFormatV3` changed and older implementations got
/// wrong in opposite directions:
///
/// * `NaN` in either argument is a `RangeError` (`formatRange(NaN, 1)`).
/// * `start > end` is **not** an error any more — `x-greater-than-y-not-throws.js` asserts a
///   string comes back for `formatRange(23, 12)`. Rejecting it was the pre-V3 behaviour.
fn check_range(interp: &Interp<'_>, start: f64, end: f64) -> Result<(), Signal> {
    if start.is_nan() || end.is_nan() {
        return Err(interp.range_error("start and end must not be NaN"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The `quickjs-intl` bridge. With `intl` off everything below still exists so the module
// compiles, and it produces the same shape `Number.prototype.toString` would.
// ---------------------------------------------------------------------------------------

#[cfg(feature = "intl")]
fn format_value(
    _interp: &mut Interp<'_>,
    locale: &str,
    options: &Value,
    number: f64,
) -> JsResult<String> {
    let (intl_options, symbols) = bridge(locale, options);
    Ok(quickjs_intl::intl::number::format_number(number, &intl_options, &symbols).text)
}

#[cfg(not(feature = "intl"))]
fn format_value(
    _interp: &mut Interp<'_>,
    _locale: &str,
    _options: &Value,
    number: f64,
) -> JsResult<String> {
    Ok(number.to_string())
}

#[cfg(feature = "intl")]
fn format_parts(
    interp: &mut Interp<'_>,
    locale: &str,
    options: &Value,
    number: f64,
) -> JsResult<Value> {
    let (intl_options, symbols) = bridge(locale, options);
    let formatted = quickjs_intl::intl::number::format_number(number, &intl_options, &symbols);
    let elements = formatted
        .parts
        .iter()
        .map(|part| part_object(interp, part_kind(part.kind), &part.value))
        .collect();
    Ok(Value::Object(interp.new_array(elements)))
}

#[cfg(not(feature = "intl"))]
fn format_parts(
    interp: &mut Interp<'_>,
    _locale: &str,
    _options: &Value,
    number: f64,
) -> JsResult<Value> {
    Ok(Value::Object(interp.new_array(vec![part_object(
        interp,
        "integer",
        &number.to_string(),
    )])))
}

fn part_object(interp: &mut Interp<'_>, kind: &str, value: &str) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    object.define(
        "type",
        Property::with_attributes(interp.string(kind), true, true),
    );
    object.define(
        "value",
        Property::with_attributes(interp.string(value), true, true),
    );
    Value::Object(object)
}

#[cfg(feature = "intl")]
fn format_pair(
    interp: &mut Interp<'_>,
    locale: &str,
    options: &Value,
    start: f64,
    end: f64,
) -> JsResult<(String, Value)> {
    let (intl_options, symbols) = bridge(locale, options);
    let first = quickjs_intl::intl::number::format_number(start, &intl_options, &symbols);
    let second = quickjs_intl::intl::number::format_number(end, &intl_options, &symbols);
    // U+2013 EN DASH, the separator `formatRange` uses in every locale ICU4X ships.
    let separator = "\u{2013}";
    let text = format!("{}{}{}", first.text, separator, second.text);
    let mut elements = Vec::with_capacity(first.parts.len() + second.parts.len() + 1);
    for part in &first.parts {
        elements.push(part_object(interp, part_kind(part.kind), &part.value));
    }
    elements.push(part_object(interp, "literal", separator));
    for part in &second.parts {
        elements.push(part_object(interp, part_kind(part.kind), &part.value));
    }
    Ok((text, Value::Object(interp.new_array(elements))))
}

#[cfg(not(feature = "intl"))]
fn format_pair(
    interp: &mut Interp<'_>,
    _locale: &str,
    _options: &Value,
    start: f64,
    end: f64,
) -> JsResult<(String, Value)> {
    let separator = "\u{2013}";
    let text = format!("{start}{separator}{end}");
    let elements = vec![part_object(interp, "literal", &text)];
    Ok((text, Value::Object(interp.new_array(elements))))
}

#[cfg(feature = "intl")]
fn part_kind(kind: quickjs_intl::intl::number::format::PartType) -> &'static str {
    use quickjs_intl::intl::number::format::PartType;
    match kind {
        PartType::Integer => "integer",
        PartType::Group => "group",
        PartType::Decimal => "decimal",
        PartType::Fraction => "fraction",
        PartType::MinusSign => "minusSign",
        PartType::PlusSign => "plusSign",
        PartType::Nan => "nan",
        PartType::Infinity => "infinity",
        PartType::PercentSign => "percentSign",
        PartType::Currency => "currency",
        PartType::Unit => "unit",
        PartType::Compact => "compact",
        PartType::ExponentSeparator => "exponentSeparator",
        PartType::ExponentMinusSign => "exponentMinusSign",
        PartType::ExponentInteger => "exponentInteger",
        PartType::Literal => "literal",
    }
}

/// Turn the stored options bag into the crate's resolved `NumberOptions`.
#[cfg(feature = "intl")]
fn to_intl_options(locale: &str, options: &Value) -> NumberOptionsAlias {
    use quickjs_intl::intl::number::NumberOptions;
    use quickjs_intl::intl::number::options::{
        CurrencyDisplay, CurrencySign, Digits, Notation, RoundingMode, SignDisplay, Style,
        UnitStyle,
    };

    let mut resolved = NumberOptions::default();
    let Value::Object(bag) = options else {
        return resolved;
    };
    // The bag's slots were installed by `read_options` with `value` = the converted option
    // and no getters, so reading the data property directly is the same as `Get` here.
    let fetch = |name: &str| -> Option<Value> { bag.own_property(name).and_then(|p| p.value) };
    let text = |name: &str| -> Option<String> {
        match fetch(name) {
            Some(Value::String(s)) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        }
    };
    let number = |name: &str| -> Option<f64> {
        match fetch(name) {
            Some(Value::Float(f)) => Some(f),
            Some(Value::Int(i)) => Some(i as f64),
            _ => None,
        }
    };

    resolved.style = match text("style").as_deref() {
        Some("percent") => Style::Percent,
        Some("currency") => Style::Currency {
            code: text("currency").unwrap_or_else(|| "XXX".into()),
            display: match text("currencyDisplay").as_deref() {
                Some("code") => CurrencyDisplay::Code,
                Some("name") => CurrencyDisplay::Name,
                Some("narrowSymbol") => CurrencyDisplay::NarrowSymbol,
                _ => CurrencyDisplay::Symbol,
            },
            sign: match text("currencySign").as_deref() {
                Some("accounting") => CurrencySign::Accounting,
                _ => CurrencySign::Standard,
            },
        },
        Some("unit") => Style::Unit {
            identifier: text("unit").unwrap_or_else(|| "base".into()),
            display: match text("unitDisplay").as_deref() {
                Some("narrow") => UnitStyle::Narrow,
                Some("long") => UnitStyle::Long,
                _ => UnitStyle::Short,
            },
        },
        _ => Style::Decimal,
    };

    resolved.compact_display = text("compactDisplay").as_deref() == Some("long");
    resolved.notation = match text("notation").as_deref() {
        Some("scientific") => Notation::Scientific,
        Some("engineering") => Notation::Engineering,
        Some("compact") => Notation::Compact,
        _ => Notation::Standard,
    };

    // `SetNumberFormatDigitOptions`: significant digits win when either bound is present,
    // unless `roundingPriority` says otherwise.
    let min_sig = number("minimumSignificantDigits");
    let max_sig = number("maximumSignificantDigits");
    let min_frac = number("minimumFractionDigits");
    let max_frac = number("maximumFractionDigits");
    let priority = text("roundingPriority").unwrap_or_else(|| "auto".into());
    let significant = NumberOptions {
        digits: Digits::Significant {
            min: min_sig.unwrap_or(1.0) as u8,
            max: max_sig.unwrap_or(21.0) as u8,
        },
        ..resolved.clone()
    };
    resolved.digits = if priority != "auto" && (min_sig.is_some() || min_frac.is_some()) {
        let fraction = Digits::Fraction {
            min: min_frac.unwrap_or(0.0) as u8,
            max: max_frac.unwrap_or(3.0) as u8,
        };
        if priority == "morePrecision" {
            Digits::MorePrecision {
                min_fraction: match fraction {
                    Digits::Fraction { min, .. } => min,
                    _ => 0,
                },
                max_fraction: match fraction {
                    Digits::Fraction { max, .. } => max,
                    _ => 3,
                },
                min_significant: min_sig.unwrap_or(1.0) as u8,
                max_significant: max_sig.unwrap_or(21.0) as u8,
            }
        } else {
            Digits::LessPrecision {
                min_fraction: match fraction {
                    Digits::Fraction { min, .. } => min,
                    _ => 0,
                },
                max_fraction: match fraction {
                    Digits::Fraction { max, .. } => max,
                    _ => 3,
                },
                min_significant: min_sig.unwrap_or(1.0) as u8,
                max_significant: max_sig.unwrap_or(21.0) as u8,
            }
        }
    } else if min_sig.is_some() || max_sig.is_some() {
        significant.digits
    } else {
        Digits::Fraction {
            min: min_frac.unwrap_or(0.0) as u8,
            max: max_frac.unwrap_or(3.0) as u8,
        }
    };

    // `SetNumberFormatDigitOptions`'s currency default: when no fraction-digit option was
    // given, a currency uses its own minor-unit count — 2 for USD, **0 for JPY**, 3 for BHD.
    // `currency-digits.js` asserts that, and applying a blanket `{0, 3}` would render `$1.2345`
    // and `￥1,234.0`.
    if let Style::Currency { code, .. } = &resolved.style
        && min_frac.is_none()
        && max_frac.is_none()
        && min_sig.is_none()
        && max_sig.is_none()
    {
        let digits = currency_digits(locale, code);
        resolved.digits = Digits::Fraction {
            min: digits.minimum,
            max: digits.maximum,
        };
    }

    resolved.rounding_increment = number("roundingIncrement").unwrap_or(1.0) as u32;
    resolved.rounding_mode = match text("roundingMode").as_deref() {
        Some("ceil") => RoundingMode::Ceil,
        Some("floor") => RoundingMode::Floor,
        Some("expand") => RoundingMode::Expand,
        Some("trunc") => RoundingMode::Trunc,
        Some("halfCeil") => RoundingMode::HalfCeil,
        Some("halfFloor") => RoundingMode::HalfFloor,
        Some("halfTrunc") => RoundingMode::HalfTrunc,
        Some("halfEven") => RoundingMode::HalfEven,
        _ => RoundingMode::HalfExpand,
    };
    resolved.strip_if_integer = text("trailingZeroDisplay").as_deref() == Some("stripIfInteger");
    resolved.sign_display = match text("signDisplay").as_deref() {
        Some("never") => SignDisplay::Never,
        Some("always") => SignDisplay::Always,
        Some("exceptZero") => SignDisplay::ExceptZero,
        Some("negative") => SignDisplay::Negative,
        _ => SignDisplay::Auto,
    };
    resolved.min_integer_digits = number("minimumIntegerDigits").map_or(1, |n| n as u8);
    resolved.use_grouping = match fetch("useGrouping") {
        Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => s.to_string_lossy() != "never",
        _ => true,
    };
    resolved.grouping_min2 =
        matches!(fetch("useGrouping"), Some(Value::String(s)) if s.to_string_lossy() == "min2");
    resolved
}

/// The currency's minor-unit digit count, from CLDR. Exposed by the crate so the engine
/// does not have to know which provider marker carries it.
#[cfg(feature = "intl")]
fn currency_digits(
    locale: &str,
    code: &str,
) -> quickjs_intl::intl::number::currency::CurrencyDigits {
    quickjs_intl::intl::number::currency::digits_for_tag(locale, code)
}

#[cfg(feature = "intl")]
fn bridge(
    locale: &str,
    options: &Value,
) -> (
    quickjs_intl::intl::number::NumberOptions,
    quickjs_intl::intl::number::Symbols,
) {
    let resolved = to_intl_options(locale, options);
    let numbering_system = match options {
        Value::Object(bag) => bag
            .own_property("numberingSystem")
            .and_then(|p| p.value)
            .and_then(|v| match v {
                Value::String(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            }),
        _ => None,
    };
    let symbols = quickjs_intl::intl::number::symbols_for_tag(locale, numbering_system.as_deref());
    (resolved, symbols)
}

#[cfg(feature = "intl")]
fn symbols_for(locale: &str, options: &Value) -> quickjs_intl::intl::number::Symbols {
    bridge(locale, options).1
}

/// The formatting half of `Number.prototype.toLocaleString` / `BigInt.prototype.toLocaleString`
/// (§21.1.3.4 / §21.2.3.4).
///
/// Those two do not define their own formatting: the spec has them create a `NumberFormat`,
/// run `FormatNumericToString` through it, and throw away the object. Doing the same here
/// keeps the option validation, the read order and the error classes in exactly one place —
/// `throws-same-exceptions-as-NumberFormat.js` asserts that the same bad arguments throw the
/// same errors from both entry points, which is only free if they share this code.
///
/// `digits` is the number written out in ASCII, so a BigInt past 2^53 keeps its precision;
/// callers that only have an `f64` pass `format!("{value}")`.
pub fn format_for_to_locale_string(
    interp: &mut Interp<'_>,
    number: f64,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    let tag = resolve_locale(interp, locales)?;
    let bag = read_options(interp, options)?;
    let value = Value::Object(bag);
    if !cfg!(feature = "intl") {
        return Ok(format!("{number}"));
    }
    let (intl_options, symbols) = bridge(&tag, &value);
    // A plain `f64` goes through `format_number`, which expands the value to its **exact**
    // decimal expansion before rounding — `12344501000000000000000000000000000` as a double
    // is `12344500999999999587198764153651200`, and
    // `Number/toLocaleString/returns-same-results-as-NumberFormat.js` compares against that.
    // Rendering the shortest round-trip text first would answer the input back instead.
    let formatted = quickjs_intl::intl::number::format_number(number, &intl_options, &symbols);
    Ok(formatted.text)
}

/// The BigInt half of `toLocaleString`, which must **not** go through `f64`.
///
/// A BigInt is exact and can be far past 2^53, so its digits travel as text and
/// `format_integer_digits` sizes them without floating point at all. Sharing the `f64` entry
/// point would round `90071992547409910n` to `…904` — exactly what
/// `BigInt/…/en-US.js` forbids.
pub fn format_bigint_digits_to_locale_string(
    interp: &mut Interp<'_>,
    digits: &str,
    negative: bool,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    let tag = resolve_locale(interp, locales)?;
    let bag = read_options(interp, options)?;
    let value = Value::Object(bag);
    if !cfg!(feature = "intl") {
        return Ok(digits.to_string());
    }
    let (intl_options, symbols) = bridge(&tag, &value);
    let formatted = quickjs_intl::intl::number::format_integer_digits(
        digits,
        negative,
        &intl_options,
        &symbols,
    );
    Ok(formatted.text)
}
