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

use super::mathematical::{IntlMv, MvValue, to_intl_mv};
use super::{arg, canonicalize_locale_list};
use crate::interp::{Interp, JsResult, Signal};
use crate::object::{JsObject, Property, PropertyKey};
use crate::value::Value;
use js_gc::Gc;

/// The internal slot holding the resolved locale tag (`"en-US"`).
const SLOT_LOCALE: &str = "_nf_locale";
/// The internal slot holding the resolved options as a plain object.
const SLOT_OPTIONS: &str = "_nf_options";
/// The internal slot holding the cached `[[BoundFormat]]` function.
const SLOT_BOUND_FORMAT: &str = "_nf_bound_format";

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

    // `supportedLocalesOf` hangs off the constructor, not the prototype, and unlike the
    // namespace-wide `Intl.supportedLocalesOf` it filters by *data* availability:
    // `supportedLocalesOf/basic.js` requires `zxx` to be absent from the answer.
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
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
/// The bound function is created once per instance and cached in `[[BoundFormat]]`
/// (`bound-format-stored-in-instance.js`: `nf.format === nf.format`, while two formatters
/// never share a function).
fn format_getter(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // Validate the receiver first: `NumberFormat.prototype.format` read off the prototype
    // itself is a `TypeError` (`this-value-numberformat-prototype.js`).
    let instance = number_format_instance(interp, &this)?;
    // §15.3.3 step 4: reuse the stored bound function when there is one.
    if let Some(bound) = interp.internal_get(&instance, SLOT_BOUND_FORMAT) {
        return Ok(bound);
    }
    // §15.3.3: `format` is a **bound function** — the same machinery `Function.prototype.bind`
    // uses, so `typeof f.format` is `"function"`, `f.format.name` is `"bound format"`, and
    // `f.format(1)` works with any `this`. Building a plain closure instead would make
    // `f.format.call(null, 1)` a `TypeError`, which the suite checks.
    let target = interp.box_alloc(interp.try_new_native("", 1, format_call))?;
    let bound = interp.new_bound(
        Value::Object(target),
        Value::Object(instance.clone()),
        Vec::new(),
    )?;
    // §15.3.3: the bound function's `name` is `""` and its `length` is `1` — both are
    // asserted by `format-function-name.js` / `format-function-length.js`, and neither is
    // what `BoundFunctionCreate` would derive from a target called `"format"`.
    // `{writable: false, enumerable: false, configurable: true}` — the
    // `configurable_only` shape, not `with_attributes`, whose `configurable` is tied to
    // `writable` and would lock the two down. `format-function-{name,length}.js` assert all
    // three attributes, and `format-function-property-order.js` asserts `length` is
    // defined **before** `name`.
    bound.define("length", Property::configurable_only(Value::Int(1)));
    bound.define(
        "name",
        Property::configurable_only(interp.box_alloc(interp.try_string(""))?),
    );
    interp.internal_set(&instance, SLOT_BOUND_FORMAT, Value::Object(bound.clone()));
    Ok(Value::Object(bound))
}

/// The body behind `get format`: a plain method whose `this` is the instance, because
/// [`Interp::new_bound`] arranges that when the bound function is called.
fn format_call(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    // `numberFormat.format(bigint)` is legal: `FormatNumeric` takes an
    // `IntlMathematicalValue`, and `returns-same-results-as-NumberFormat.js` compares the two
    // entry points on a BigInt input. A **String** keeps its decimal precision for the same
    // reason: `ToIntlMathematicalValue` parses it into a mathematical value rather than a
    // double, so `format("123.44501")` sees `123.44501` and not the nearest `f64` (whose
    // exact expansion is `123.44501000000000045...`). A value whose `RoundMVResult` is
    // infinity is replaced by that infinity (`intl-mathematical-bounds.js`).
    if matches!(arg(args, 0), Value::BigInt(_) | Value::String(_)) {
        let mv = to_intl_mv(interp, &arg(args, 0))?;
        let text = format_mv(interp, &locale, &options, &mv)?;
        return interp.box_alloc(interp.try_string(text));
    }
    let number = interp.to_js_number(&arg(args, 0))?;
    let text = format_value(interp, &locale, &options, number)?;
    interp.box_alloc(interp.try_string(text))
}

/// Render an [`IntlMv`] through the exact digit pipeline: a decimal keeps every digit, and
/// the non-finite values go through the ordinary `format_number` path so their locale text
/// matches what a number argument produces.
fn format_mv(
    interp: &mut Interp<'_>,
    locale: &str,
    options: &Value,
    mv: &IntlMv,
) -> JsResult<String> {
    match &mv.value {
        MvValue::Decimal(dec) => {
            let text = dec.to_plain_string();
            let (intl_options, symbols) = bridge(locale, options);
            let out = quickjs_intl::intl::number::format_integer_digits(
                &text,
                mv.negative,
                &intl_options,
                &symbols,
            );
            Ok(out.text)
        }
        MvValue::Infinity => format_value(
            interp,
            locale,
            options,
            if mv.negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            },
        ),
        MvValue::NaN => format_value(interp, locale, options, f64::NAN),
    }
}

/// `§15.3.2` — `Intl.NumberFormat.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, |tag| {
        // The extensions do not decide support (`-u-nu-invalid` is still `en`), so the test
        // is on the base name.
        quickjs_intl::intl::number::is_supported_locale(split_extensions(tag).0.as_str())
    })
}

/// `§15.3.1` — the constructor, called with or without `new`.
///
/// The plain-call form is the `Intl` **legacy constructor** pattern (Annex, "normative
/// optional"): `Intl.NumberFormat.call(obj)` on a receiver that already inherits from
/// `%NumberFormat.prototype%` is how the pre-ES6 API re-initialised an instance in place. The
/// spec's `ChainNumberFormat` hangs the new instance off that receiver under
/// `%Intl%.[[FallbackSymbol]]` and answers the receiver itself, so `obj.format(1)` keeps
/// working while `[[InitializedNumberFormat]]` lives on the hidden value.
fn construct(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (tag, options) = read_options(interp, arg(args, 0), arg(args, 1))?;

    let object =
        interp.box_alloc(interp.try_new_object(interp.realm.number_format_proto.clone()))?;
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(tag))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(options));
    chain_number_format(interp, object, this)
}

/// `ChainNumberFormat(numberFormat, newTarget, this)` — the legacy-constructor wrapper.
///
/// `NewTarget` is `undefined` exactly when the constructor ran as a plain call; `this` then
/// has to already be an `%NumberFormat%` instance for the chain to happen at all, which is the
/// `? OrdinaryHasInstance(%Intl.NumberFormat%, this)` test below.
///
/// The `define` is `DefinePropertyOrThrow`, so a receiver that was *already* chained throws a
/// `TypeError` instead of silently replacing the (non-configurable) fallback property.
fn chain_number_format(
    interp: &mut Interp<'_>,
    object: Gc<JsObject>,
    this: Value,
) -> JsResult<Value> {
    // `Date`'s trick: a native constructor sees its `new.target` through the interpreter,
    // because `new` hands it `this = undefined` (see `Interp::construct`).
    if matches!(interp.current_new_target(), Value::Object(_)) {
        return Ok(Value::Object(object));
    }
    let Value::Object(receiver) = &this else {
        return Ok(Value::Object(object));
    };
    let Some(proto) = interp.realm.number_format_proto.clone() else {
        return Ok(Value::Object(object));
    };
    if !interp.has_prototype_in_chain(&this, &proto)? {
        return Ok(Value::Object(object));
    }
    let symbol = fallback_symbol(interp);
    let key = PropertyKey::Symbol(symbol);
    // `{ [[Value]]: numberFormat, [[Writable]]: false, [[Enumerable]]: false,
    // [[Configurable]]: false }` — `with_attributes` ties `configurable` to `writable`, so the
    // two `false`s give exactly that descriptor.
    let defined = interp.object_define_own_property(
        receiver,
        &key,
        Property::with_attributes(Value::Object(object), false, false),
    )?;
    if !defined {
        return Err(interp.type_error("cannot redefine the Intl legacy constructed symbol"));
    }
    Ok(this)
}

/// `%Intl%.[[FallbackSymbol]]`, created on first use.
///
/// An ordinary symbol with the description the suite pins; it has to be visible through
/// `Object.getOwnPropertySymbols`, so it cannot be one of the engine's hidden slot symbols.
pub(super) fn fallback_symbol(interp: &mut Interp<'_>) -> Gc<crate::value::JsSymbol> {
    if let Some(Value::Symbol(symbol)) = &interp.realm.intl_fallback_symbol {
        return symbol.clone();
    }
    let symbol = Gc::new(
        interp.heap,
        crate::value::JsSymbol::new(Some("IntlLegacyConstructedSymbol".to_string())),
    );
    interp.realm.intl_fallback_symbol = Some(Value::Symbol(symbol.clone()));
    symbol
}

/// `ResolveLocale` for `%NumberFormat%`, whose only relevant extension key is `nu`.
///
/// The two halves are the same rule applied twice: `-u-nu-` survives only when it is
/// *supported*, and the option wins over the tag only when *it* is supported — otherwise the
/// tag's value is kept, and if there is no tag value either, the locale's default is used.
/// Everything else in the `-u-` extension is dropped, because `%NumberFormat%` has no say in
/// it (`ju-cu-USD` resolves to `ja`, not `ja-JP-u-cu-usd`).
pub(super) fn resolve_locale(
    interp: &mut Interp<'_>,
    requested: &[String],
    numbered: Option<String>,
) -> JsResult<(String, String)> {
    // §15.3.1 answers the **canonicalized** tag, not the maximized one: `new
    // Intl.NumberFormat("en").resolvedOptions().locale` is `"en"`. (Maximizing is what
    // `Intl.Locale.prototype.maximize` is for; the locale *matcher* uses the maximized form
    // internally and reports the original.)
    let base = requested
        .first()
        .map(String::as_str)
        .unwrap_or("en-US")
        .to_string();
    let (base_name, keywords) = split_extensions(&base);

    let tag_nu = keywords
        .iter()
        .find(|(key, _)| key == "nu")
        .map(|(_, value)| value.clone())
        .filter(|value| supported_numbering_system(value));

    let option_nu = numbered
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| supported_numbering_system(value));

    // Supported `nu` values are a Unicode type, so they are lower case on both sides.
    let chosen = match (&option_nu, &tag_nu) {
        (Some(option), _) => option.clone(),
        (None, Some(tag)) => tag.clone(),
        (None, None) => default_numbering_system(&base_name),
    };
    // The option wins outright, so the tag must not mention `nu` unless it agrees with the
    // option; when it does agree, the extension is kept, which is what
    // `resolved-numbering-system-unicode-extensions-and-options.js` asserts for
    // `{locale: "en-u-nu-arab", numberingSystem: "arab"}` → `"en-u-nu-arab"`.
    let keep_extension = match (&option_nu, &tag_nu) {
        (Some(option), Some(tag)) => option == tag,
        (Some(_), None) => false,
        _ => true,
    };
    let tag = if keep_extension && tag_nu.is_some() {
        format!("{base_name}-u-nu-{chosen}")
    } else {
        base_name
    };
    let _ = interp;
    Ok((tag, chosen))
}

/// Split a tag into its base name and its `-u-` keywords.
fn split_extensions(tag: &str) -> (String, Vec<(String, String)>) {
    let Ok(id) = tag.parse::<quickjs_intl::intl::locale::LocaleId>() else {
        return (tag.to_string(), Vec::new());
    };
    (id.base_name().to_string(), id.keywords())
}

/// `isSupportedNumberingSystem`: does this build have digits for `nu`?
fn supported_numbering_system(name: &str) -> bool {
    quickjs_intl::intl::number::is_supported_numbering_system(name)
}

/// The numbering system a locale uses when nothing overrides it (`"latn"` for `en`).
pub(super) fn default_numbering_system(tag: &str) -> String {
    quickjs_intl::intl::number::default_numbering_system(tag)
}

/// The option names in §15.3.1's read order, verbatim from `constructor-option-read-order.js`.
///
/// Grouped by the abstract operation that reads them: `ResolveOptions` first
/// (`localeMatcher`, `numberingSystem`), then `SetNumberFormatUnitOptions`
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

/// The bag slot recording which `[[RoundingType]]` the specification settled on.
///
/// The three digit shapes are not interchangeable: which `resolvedOptions` keys exist, and
/// whether the formatter rounds by fraction digits, by significant digits, or by comparing
/// both, all follow from this one string. It is computed once, at construction, because
/// computing it lazily would mean validating the same options twice and reporting a
/// `RangeError` from `format()` instead of from `new Intl.NumberFormat()`.
pub(super) const SLOT_ROUNDING_TYPE: &str = "_nf_rounding_type";

/// `isValidUnicodeNumberSystemType`: `(3*8alphanum) *("-" (3*8alphanum))`.
///
/// A numbering system is a Unicode *type* value, so it is validated with the same grammar the
/// `-u-nu-` tag keyword uses — `""`, `"a"`, `"latn-"`, `"latn--"` and `"latné"` are all
/// `RangeError`s (`constructor-options-numberingSystem-invalid.js`), while a supported-but
/// unknown name such as `"wxyz"` is not.
fn is_numbering_system_type(text: &str) -> bool {
    super::is_unicode_type(text)
}

/// The numeric value of an already-`ToNumber`ed option, or `None` when absent.
fn number_value(value: Value) -> Option<f64> {
    match value {
        Value::Float(f) => Some(f),
        Value::Int(i) => Some(f64::from(i)),
        _ => None,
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

/// `Get` one option and convert it per its spec type — the two halves, in that order.
fn read_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Value> {
    let raw = option_value(interp, holder, name)?;
    read_one(interp, name, raw)
}

/// Read the whole options bag in [`OPTION_ORDER`], validate it, and resolve the locale.
///
/// Returns the resolved tag and the bag of *resolved* values. The locale is resolved in the
/// middle of the read loop rather than before it because `numberingSystem` is read second and
/// feeds the resolution — `ResolveOptions` reads `localeMatcher` and the extension keys
/// before it touches anything else.
pub(super) fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, Gc<JsObject>)> {
    // §9.2.1: `CanonicalizeLocaleList` runs before the options bag is touched at all.
    let requested = canonicalize_locale_list(interp, locales)?;
    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => Some(interp.object_from(&options)?),
    };

    // `ResolveOptions` step 3: `localeMatcher`, then the extension key `nu`.
    read_option(interp, &holder, "localeMatcher")?;
    let numbering_system = read_option(interp, &holder, "numberingSystem")?;
    let requested_nu = match &numbering_system {
        Value::String(text) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    };
    let (tag, numbering_system) = resolve_locale(interp, &requested, requested_nu)?;
    bag.define(
        "numberingSystem",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(numbering_system))?,
            true,
            true,
        ),
    );

    // §15.5.1 `SetNumberFormatUnitOptions`. The order inside it is observable: `currency` is
    // read and validated *before* `unit`, so `{style: "unit", currency: "test"}` is a
    // `RangeError` (the currency is malformed) while `{style: "currency", unit: "test"}` is
    // the `TypeError` for having no currency at all — `constructor-order.js` pins both.
    let style = read_option(interp, &holder, "style")?;
    bag_define(&bag, "style", style);
    let style_name = bag_text(&bag, "style").unwrap_or_default();

    let currency = read_option(interp, &holder, "currency")?;
    if let Value::String(text) = &currency {
        let text = text.to_string_lossy().into_owned();
        // `IsWellFormedCurrencyCode`: exactly three ASCII letters, upper-cased. `"ßP"` is two
        // code points but three UTF-8 bytes and a non-ASCII letter, so it is rejected.
        if text.chars().count() != 3 || !text.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(interp.range_error(format!("{text:?} is not a well-formed currency code")));
        }
        bag.define(
            "currency",
            Property::with_attributes(
                interp.box_alloc(interp.try_string(text.to_ascii_uppercase()))?,
                true,
                true,
            ),
        );
    }
    if style_name == "currency" && bag.own_property("currency").is_none() {
        return Err(interp.type_error("currency is required with style \"currency\""));
    }
    bag_define(
        &bag,
        "currencyDisplay",
        read_option(interp, &holder, "currencyDisplay")?,
    );
    bag_define(
        &bag,
        "currencySign",
        read_option(interp, &holder, "currencySign")?,
    );

    let unit = read_option(interp, &holder, "unit")?;
    if let Value::String(text) = &unit {
        let text = text.to_string_lossy().into_owned();
        // `IsWellFormedUnitIdentifier`: membership in the sanctioned simple units (or two of
        // them joined by `-per-`).
        if !crate::builtins::intl::unit_is_well_formed(&text) {
            return Err(interp.range_error(format!("{text:?} is not a well-formed unit")));
        }
        bag.define(
            "unit",
            Property::with_attributes(interp.box_alloc(interp.try_string(text))?, true, true),
        );
    }
    if style_name == "unit" && bag.own_property("unit").is_none() {
        return Err(interp.type_error("unit is required with style \"unit\""));
    }
    bag_define(
        &bag,
        "unitDisplay",
        read_option(interp, &holder, "unitDisplay")?,
    );

    // Back to the constructor: `notation`, then §15.5.2's digit options.
    bag_define(&bag, "notation", read_option(interp, &holder, "notation")?);
    for &name in &OPTION_ORDER[9..] {
        let value = read_option(interp, &holder, name)?;
        bag_define(&bag, name, value);
    }

    // §15.5.2 steps 6–7: `roundingIncrement` must be one of the fifteen values whose decimal
    // scaling lands on a digit boundary. The whitelist has to come before the digit
    // resolution because a non-1 increment changes `maxFDDefault`.
    let increment = bag
        .own_property("roundingIncrement")
        .and_then(|p| p.value)
        .and_then(number_value);
    if let Some(increment) = increment {
        const ALLOWED_INCREMENT: [f64; 15] = [
            1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0,
            2500.0, 5000.0,
        ];
        // Step 6 already bounded this to `1..=5000` as an integer; step 7 adds the whitelist.
        // Both are needed: `3` is in range but not in the list, and `5000.1` is in neither.
        if !(increment.fract() == 0.0 && (1.0..=5000.0).contains(&increment))
            || !ALLOWED_INCREMENT.contains(&increment)
        {
            return Err(interp.range_error(format!(
                "roundingIncrement must be one of 1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, \
                 1000, 2000, 2500, 5000, not {increment}"
            )));
        }
    }

    // The defaults `SetNumberFormatDigitOptions` was handed. `notation` is already resolved,
    // and a currency only gets its minor-unit count in *standard* notation
    // (`currency-digits-nonstandard-notation.js`).
    let notation = bag_text(&bag, "notation").unwrap_or_else(|| "standard".into());
    let compact = notation == "compact";
    let (min_fd_default, mut max_fd_default) = match style_name.as_str() {
        "currency" if notation == "standard" => {
            let digits = bag_text(&bag, "currency")
                .map(|code| currency_digits(&tag, &code))
                .unwrap_or_default();
            (f64::from(digits.minimum), f64::from(digits.maximum))
        }
        "percent" => (0.0, 0.0),
        _ => (0.0, 3.0),
    };
    // Step 11: with a rounding grid, the maximum defaults to the minimum rather than to the
    // style's own bound — that is what makes `{roundingIncrement: 2, minimumFractionDigits: 3}`
    // legal and `{roundingIncrement: 2, minimumFractionDigits: 2}` a `RangeError`.
    if increment.is_some_and(|value| value != 1.0) {
        max_fd_default = min_fd_default;
    }
    resolve_digit_options(interp, &bag, min_fd_default, max_fd_default, compact)?;
    Ok((tag, bag))
}

/// Define a converted option on the bag, skipping `undefined` so `resolvedOptions` can tell
/// "absent" from "present and undefined".
fn bag_define(bag: &Gc<JsObject>, name: &str, value: Value) {
    if matches!(value, Value::Undefined) {
        return;
    }
    bag.define(name, Property::with_attributes(value, true, true));
}

/// A string-valued option already stored on the bag.
fn bag_text(bag: &Gc<JsObject>, name: &str) -> Option<String> {
    match bag.own_property(name).and_then(|p| p.value) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// A numeric option already stored on the bag.
fn bag_number(bag: &Gc<JsObject>, name: &str) -> Option<f64> {
    bag.own_property(name)
        .and_then(|p| p.value)
        .and_then(number_value)
}

/// §15.5.2 `SetNumberFormatDigitOptions` steps 12–25.
///
/// Everything here is decided from the values already read — no option is touched again —
/// and the outcome is written back onto the bag as the *resolved* slots: which significant
/// and fraction bounds exist, and which `[[RoundingType]]` they belong to. `resolvedOptions`
/// and the formatter both read that single answer, so they cannot disagree.
fn resolve_digit_options(
    interp: &mut Interp<'_>,
    bag: &Gc<JsObject>,
    min_fd_default: f64,
    max_fd_default: f64,
    compact: bool,
) -> JsResult<()> {
    let min_fd = bag_number(bag, "minimumFractionDigits");
    let max_fd = bag_number(bag, "maximumFractionDigits");
    let min_sd = bag_number(bag, "minimumSignificantDigits");
    let max_sd = bag_number(bag, "maximumSignificantDigits");
    let has_fd = min_fd.is_some() || max_fd.is_some();
    let has_sd = min_sd.is_some() || max_sd.is_some();
    let priority = bag_text(bag, "roundingPriority").unwrap_or_else(|| "auto".into());
    let increment = bag_number(bag, "roundingIncrement").unwrap_or(1.0);

    let (need_sd, need_fd) = if priority == "auto" {
        if has_sd {
            (true, false)
        } else if !has_fd && compact {
            // The `notation: "compact"` shortcut: with nothing asked for, compact notation
            // wants *both* representations and picks the more precise, so that `1` renders
            // `"1"` and `1234` renders `"1.2K"`.
            (false, false)
        } else {
            (false, true)
        }
    } else {
        // A non-`auto` priority always resolves both digit sets, whether or not the caller
        // supplied either: `{roundingPriority: "morePrecision"}` reports `0/3` and `1/21`.
        (true, true)
    };

    if need_sd {
        let min = min_sd.unwrap_or(1.0);
        let max = match max_sd {
            Some(value) => {
                if value < min {
                    return Err(interp.range_error(
                        "maximumSignificantDigits must not be less than minimumSignificantDigits",
                    ));
                }
                value
            }
            None => 21.0,
        };
        bag.define(
            "minimumSignificantDigits",
            Property::with_attributes(Value::Float(min), true, true),
        );
        bag.define(
            "maximumSignificantDigits",
            Property::with_attributes(Value::Float(max), true, true),
        );
    }
    if need_fd {
        let (min, max) = match (min_fd, max_fd) {
            (Some(min), Some(max)) => {
                if min > max {
                    return Err(interp.range_error(
                        "maximumFractionDigits must not be less than minimumFractionDigits",
                    ));
                }
                (min, max)
            }
            // Each missing half takes its default clamped against the other: `minFD: 5` gives
            // `max(maxFDDefault, 5)`, and `maxFD: 1` gives `min(minFDDefault, 1)` — which is
            // why `{style: "currency", currency: "USD", maximumFractionDigits: 1}` reports
            // `minimumFractionDigits: 1` and not the currency's `2`.
            (Some(min), None) => (min, max_fd_default.max(min)),
            (None, Some(max)) => (min_fd_default.min(max), max),
            (None, None) => (min_fd_default, max_fd_default),
        };
        bag.define(
            "minimumFractionDigits",
            Property::with_attributes(Value::Float(min), true, true),
        );
        bag.define(
            "maximumFractionDigits",
            Property::with_attributes(Value::Float(max), true, true),
        );
    }

    let rounding_type = if !need_sd && !need_fd {
        // Compact notation with nothing specified: both sets, at their narrowest.
        bag.define(
            "minimumFractionDigits",
            Property::with_attributes(Value::Float(0.0), true, true),
        );
        bag.define(
            "maximumFractionDigits",
            Property::with_attributes(Value::Float(0.0), true, true),
        );
        bag.define(
            "minimumSignificantDigits",
            Property::with_attributes(Value::Float(1.0), true, true),
        );
        bag.define(
            "maximumSignificantDigits",
            Property::with_attributes(Value::Float(2.0), true, true),
        );
        "morePrecision"
    } else if priority == "morePrecision" {
        "morePrecision"
    } else if priority == "lessPrecision" {
        "lessPrecision"
    } else if has_sd {
        "significant"
    } else {
        "fraction"
    };

    if increment != 1.0 {
        if rounding_type != "fraction" {
            return Err(interp.type_error("roundingIncrement requires fraction-digit rounding"));
        }
        let min = bag_number(bag, "minimumFractionDigits").unwrap_or(0.0);
        let max = bag_number(bag, "maximumFractionDigits").unwrap_or(0.0);
        if min != max {
            return Err(interp.range_error(
                "roundingIncrement requires minimumFractionDigits === maximumFractionDigits",
            ));
        }
    }

    bag.define(
        SLOT_ROUNDING_TYPE,
        Property::with_attributes(
            interp.box_alloc(interp.try_string(rounding_type))?,
            true,
            true,
        ),
    );
    Ok(())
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
                "auto" | "always" | "never" | "min2" => Some(text),
                // The two lower-case spellings are *valid* input that resolve to the
                // notation-dependent default, so they are kept verbatim and mapped later
                // (in `resolvedOptions` / `to_intl_options`) where the notation is known.
                "true" | "false" => return interp.box_alloc(interp.try_string(text)),
                // An empty string is the falsy-string case, not a bad enum value.
                "" => return Ok(Value::Bool(false)),
                _ => {
                    return Err(interp.range_error(format!(
                        "useGrouping must be \"auto\", \"always\", \"never\", \"min2\", or a boolean, not {text:?}"
                    )));
                }
            };
            return interp.box_alloc(interp.try_string(normalised.unwrap_or_default()));
        }
        // `ToBoolean` is the next test, and it is what makes `0`/`null`/`""` mean "no
        // grouping" rather than an error.
        if !value.to_boolean() {
            return Ok(Value::Bool(false));
        }
        // Anything else truthy — `1`, `42`, `{}` — is `ToString`ed and then fails the enum
        // check, which is a **`RangeError`**, not a `TypeError`. `test-option-useGrouping.js`
        // asserts that for `42`.
        let text = interp.to_js_string(&value)?;
        return Err(interp.range_error(format!(
            "useGrouping must be one of \"min2\", \"auto\", \"always\", \"true\", \"false\", not {text:?}"
        )));
    }

    if let Some(allowed) = allowed_values(name) {
        // `GetOption`'s `"string"` type is `ToString`, and `ToString` refuses a Symbol — a
        // `RangeError` for the *converted* text would be the wrong error class entirely.
        let text = interp.to_string_strict(&value)?;
        if !allowed.contains(&text.as_str()) {
            return Err(interp.range_error(format!(
                "{name} must be one of {}, not {text:?}",
                allowed.join(", ")
            )));
        }
        return interp.box_alloc(interp.try_string(text));
    }

    match name {
        // `IsWellFormedCurrencyCode`: exactly three ASCII letters. `"ßP"` is two code points
        // but three UTF-8 bytes and a non-ASCII letter, so it has to be rejected — §16.1.3
        // step 6a makes that a **`RangeError`** (`currency-code-invalid.js`,
        // `test-option-currency.js`), not the `TypeError` a type mismatch would give.
        "currency" => {
            let text = interp.to_string_strict(&value)?;
            if text.chars().count() != 3 || !text.chars().all(|c| c.is_ascii_alphabetic()) {
                return Err(
                    interp.range_error(format!("{text:?} is not a well-formed currency code"))
                );
            }
            interp.box_alloc(interp.try_string(text.to_ascii_uppercase()))
        }
        // `numberingSystem` and `unit` are `GetOption(…, "string", empty, undefined)`: the
        // *type* is unchecked but the *value* is not. `unit`'s grammar check needs the value
        // in the middle of the read loop, so it happens there; `numberingSystem` is a Unicode
        // type value and has to be `(3*8alphanum) *("-" (3*8alphanum))`.
        "numberingSystem" => {
            let text = interp.to_string_strict(&value)?;
            if !is_numbering_system_type(&text) {
                return Err(interp.range_error(format!(
                    "{text:?} is not a valid Unicode numbering system type"
                )));
            }
            interp.box_alloc(interp.try_string(text))
        }
        "unit" => {
            let text = interp.to_string_strict(&value)?;
            interp.box_alloc(interp.try_string(text))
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
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;

    if !cfg!(feature = "intl") {
        return Ok(Value::Object(resolved));
    }

    let number_options = to_intl_options(&locale, &options);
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
    let put_text = |interp: &mut Interp<'_>, key: &str, value: &str| -> JsResult<()> {
        let value = interp.box_alloc(interp.try_string(value))?;
        resolved.define(key, Property::with_attributes(value, true, true));
        Ok(())
    };
    let put_number = |key: &str, value: f64| {
        resolved.define(
            key,
            Property::with_attributes(Value::Float(value), true, true),
        );
    };

    put_text(interp, "locale", &locale)?;
    // The resolved numbering system, not the symbol table's: `ResolveLocale` is what the spec
    // reports, and a locale whose default is `latn` must answer `latn` even if the symbols
    // came from elsewhere.
    put_text(
        interp,
        "numberingSystem",
        &text("numberingSystem").unwrap_or_else(|| "latn".into()),
    )?;
    put_text(interp, "style", style_name(&number_options))?;

    // Style-specific keys, in §15.3.4's order (currency before unit).
    match &number_options.style {
        quickjs_intl::intl::number::Style::Currency {
            code,
            display,
            sign,
        } => {
            put_text(interp, "currency", code)?;
            put_text(interp, "currencyDisplay", currency_display_name(*display))?;
            put_text(interp, "currencySign", currency_sign_name(*sign))?;
        }
        quickjs_intl::intl::number::Style::Unit {
            identifier,
            display,
        } => {
            put_text(interp, "unit", identifier)?;
            put_text(interp, "unitDisplay", unit_display_name(*display))?;
        }
        quickjs_intl::intl::number::Style::Decimal | quickjs_intl::intl::number::Style::Percent => {
        }
    }

    put_number(
        "minimumIntegerDigits",
        number("minimumIntegerDigits").unwrap_or(1.0),
    );

    // §15.5.2 step 25: the reported keys follow `[[RoundingType]]`. `fraction-digits` reports
    // both fraction bounds and no significant ones (`basic.js` asserts
    // `minimumSignificantDigits === undefined` for a default formatter); `significant-digits`
    // reports only the significant pair; more/less-precision reports all four. Every bound
    // here is already *resolved*, so `{minimumSignificantDigits: 2}` reports
    // `maximumSignificantDigits: 21` rather than nothing.
    let rounding_type = text(SLOT_ROUNDING_TYPE).unwrap_or_else(|| "fraction".into());
    if rounding_type != "significant" {
        put_number(
            "minimumFractionDigits",
            number("minimumFractionDigits").unwrap_or(0.0),
        );
        put_number(
            "maximumFractionDigits",
            number("maximumFractionDigits").unwrap_or(3.0),
        );
    }
    if rounding_type != "fraction" {
        put_number(
            "minimumSignificantDigits",
            number("minimumSignificantDigits").unwrap_or(1.0),
        );
        put_number(
            "maximumSignificantDigits",
            number("maximumSignificantDigits").unwrap_or(21.0),
        );
    }

    // `useGrouping` answers the *string* form now, and the mapping is not an echo
    // (`test-option-useGrouping*.js` pin every row): the three strings round-trip, `true`
    // becomes `"always"`, `false` stays `false`, and an absent option answers the
    // **notation-dependent default** — `"min2"` under compact notation, `"auto"` otherwise.
    // `"true"`/`"false"` (the lower-case strings) also land on that default rather than on
    // `"auto"`, because §16.1.1 step 52 maps them to `_defaultUseGrouping_` explicitly.
    let default_grouping = match number_options.notation {
        quickjs_intl::intl::number::options::Notation::Compact => "min2",
        _ => "auto",
    };
    match data("useGrouping") {
        Some(Value::Bool(false)) => put("useGrouping", Value::Bool(false)),
        Some(Value::Bool(true)) => put_text(interp, "useGrouping", "always")?,
        Some(Value::String(s)) => {
            let text = s.to_string_lossy().into_owned();
            match text.as_str() {
                "true" | "false" => put_text(interp, "useGrouping", default_grouping)?,
                _ => put_text(interp, "useGrouping", &text)?,
            }
        }
        _ => put_text(interp, "useGrouping", default_grouping)?,
    }
    put_text(
        interp,
        "notation",
        match number_options.notation {
            quickjs_intl::intl::number::options::Notation::Standard => "standard",
            quickjs_intl::intl::number::options::Notation::Scientific => "scientific",
            quickjs_intl::intl::number::options::Notation::Engineering => "engineering",
            quickjs_intl::intl::number::options::Notation::Compact => "compact",
        },
    )?;
    // Only for `compact`; `compactDisplay.js` asserts the key is *absent* otherwise.
    if matches!(
        number_options.notation,
        quickjs_intl::intl::number::options::Notation::Compact
    ) {
        put_text(
            interp,
            "compactDisplay",
            &text("compactDisplay").unwrap_or_else(|| "short".into()),
        )?;
    }
    put_text(
        interp,
        "signDisplay",
        match number_options.sign_display {
            quickjs_intl::intl::number::options::SignDisplay::Auto => "auto",
            quickjs_intl::intl::number::options::SignDisplay::Never => "never",
            quickjs_intl::intl::number::options::SignDisplay::Always => "always",
            quickjs_intl::intl::number::options::SignDisplay::ExceptZero => "exceptZero",
            quickjs_intl::intl::number::options::SignDisplay::Negative => "negative",
        },
    )?;
    // `Intl.NumberFormatV3`: always present, so the key order tail matches `allKeys`.
    put_number(
        "roundingIncrement",
        number("roundingIncrement").unwrap_or(1.0),
    );
    put_text(
        interp,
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
    )?;
    put_text(
        interp,
        "roundingPriority",
        match rounding_type.as_str() {
            "morePrecision" => "morePrecision",
            "lessPrecision" => "lessPrecision",
            _ => "auto",
        },
    )?;
    put_text(
        interp,
        "trailingZeroDisplay",
        &text("trailingZeroDisplay").unwrap_or_else(|| "auto".into()),
    )?;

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
///
/// `UnwrapNumberFormat`: a receiver with no `[[InitializedNumberFormat]]` slot of its own is
/// followed one step through `%Intl%.[[FallbackSymbol]]`, which is what makes a legacy
/// chained receiver (`Intl.NumberFormat.call(obj)`) behave like the instance it carries. The
/// read is a real `Get`, so a **proxy** receiver answers through its `get` trap — that is the
/// whole point of `intl-legacy-constructed-symbol-on-unwrap.js`, which asserts the trap saw a
/// symbol key with description `"IntlLegacyConstructedSymbol"`.
fn this_number_format(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Value)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.NumberFormat"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        // Step 1.b: `? Get(value, %Intl%.[[FallbackSymbol]])`. A real `Get`, not an internal
        // slot read, so a **proxy** receiver answers through its `get` trap — which is what
        // `intl-legacy-constructed-symbol-on-unwrap.js` looks at.
        let symbol = fallback_symbol(interp);
        let fallback = interp.get_property_key(object, &PropertyKey::Symbol(symbol))?;
        let Some(Value::Object(inner)) = fallback else {
            return Err(interp.type_error("not an Intl.NumberFormat"));
        };
        let Some(locale) = interp.internal_get(&inner, SLOT_LOCALE) else {
            return Err(interp.type_error("not an Intl.NumberFormat"));
        };
        let options = interp
            .internal_get(&inner, SLOT_OPTIONS)
            .unwrap_or(Value::Undefined);
        return Ok((locale.to_js_string(), options));
    };
    let options = interp
        .internal_get(object, SLOT_OPTIONS)
        .unwrap_or(Value::Undefined);
    Ok((locale.to_js_string(), options))
}

/// The object that carries the `[[InitializedNumberFormat]]` slots for a receiver: the
/// object itself, or, for a legacy chained receiver, the instance behind
/// `%Intl%.[[FallbackSymbol]]`.
fn number_format_instance(interp: &mut Interp<'_>, this: &Value) -> JsResult<Gc<JsObject>> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.NumberFormat"));
    };
    if interp.internal_get(object, SLOT_LOCALE).is_some() {
        return Ok(object.clone());
    }
    let symbol = fallback_symbol(interp);
    let fallback = interp.get_property_key(object, &PropertyKey::Symbol(symbol))?;
    match fallback {
        Some(Value::Object(inner)) if interp.internal_get(&inner, SLOT_LOCALE).is_some() => {
            Ok(inner)
        }
        _ => Err(interp.type_error("not an Intl.NumberFormat")),
    }
}

/// `§15.3.6` — `formatToParts`.
///
/// `ToIntlMathematicalValue` is the same conversion `format` does, so a **string** or
/// **BigInt** argument has to keep its exact digits here too. `format` has had that path
/// since `format-fraction-digits*`; without it here, `NumberFormat.formatToParts("0.000001")`
/// answered `0.000000999` while `format` answered `0.000001` — and `Intl.DurationFormat`'s
/// own test oracle reads the parts, so the two views of the same number disagreed.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_number_format(interp, &this)?;
    if matches!(arg(args, 0), Value::BigInt(_) | Value::String(_)) {
        let mv = to_intl_mv(interp, &arg(args, 0))?;
        return match &mv.value {
            MvValue::Decimal(dec) => {
                let digits = dec.to_plain_string();
                format_parts_from_decimal(interp, &locale, &options, mv.negative, &digits)
            }
            MvValue::Infinity => format_parts(
                interp,
                &locale,
                &options,
                if mv.negative {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                },
            ),
            MvValue::NaN => format_parts(interp, &locale, &options, f64::NAN),
        };
    }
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
        return interp.box_alloc(interp.try_string(text));
    }
    let (text, _) = format_pair(interp, &locale, &options, start, end)?;
    interp.box_alloc(interp.try_string(text))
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
pub(super) fn format_parts(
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
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(elements))?,
    ))
}

/// `formatToParts` for a number given as an **exact decimal string**.
///
/// `Intl.DurationFormat` needs this: it folds seconds with the sub-second units in integer
/// nanoseconds and hands the result over as digits, and converting through `f64` first would
/// print `444.055005999` for `444.055006`. The string path of `format` has had the same
/// treatment since `format-fraction-digits*`; this is the parts half of it.
#[cfg(feature = "intl")]
pub(super) fn format_parts_from_decimal(
    interp: &mut Interp<'_>,
    locale: &str,
    options: &Value,
    negative: bool,
    digits: &str,
) -> JsResult<Value> {
    let (intl_options, symbols) = bridge(locale, options);
    let formatted = quickjs_intl::intl::number::format_integer_digits(
        digits,
        negative,
        &intl_options,
        &symbols,
    );
    let elements = formatted
        .parts
        .iter()
        .map(|part| part_object(interp, part_kind(part.kind), &part.value))
        .collect();
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(elements))?,
    ))
}

#[cfg(not(feature = "intl"))]
fn format_parts_from_decimal(
    interp: &mut Interp<'_>,
    _locale: &str,
    _options: &Value,
    _negative: bool,
    digits: &str,
) -> JsResult<Value> {
    Ok(Value::Object(interp.box_alloc(interp.try_new_array(
        vec![part_object(interp, "integer", digits)],
    ))?))
}

#[cfg(not(feature = "intl"))]
fn format_parts(
    interp: &mut Interp<'_>,
    _locale: &str,
    _options: &Value,
    number: f64,
) -> JsResult<Value> {
    Ok(Value::Object(interp.box_alloc(interp.try_new_array(
        vec![part_object(interp, "integer", &number.to_string())],
    ))?))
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
    Ok((
        text,
        Value::Object(interp.box_alloc(interp.try_new_array(elements))?),
    ))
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
    Ok((
        text,
        Value::Object(interp.box_alloc(interp.try_new_array(elements))?),
    ))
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
fn to_intl_options(_locale: &str, options: &Value) -> NumberOptionsAlias {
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

    // The digit shape was decided at construction time, and stored as `[[RoundingType]]`;
    // every bound on the bag is already resolved, so this is a pure translation.
    let min_sig = number("minimumSignificantDigits").unwrap_or(1.0) as u8;
    let max_sig = number("maximumSignificantDigits").unwrap_or(21.0) as u8;
    let min_frac = number("minimumFractionDigits").unwrap_or(0.0) as u8;
    let max_frac = number("maximumFractionDigits").unwrap_or(3.0) as u8;
    resolved.digits = match text(SLOT_ROUNDING_TYPE).as_deref() {
        Some("significant") => Digits::Significant {
            min: min_sig,
            max: max_sig,
        },
        Some("morePrecision") => Digits::MorePrecision {
            min_fraction: min_frac,
            max_fraction: max_frac,
            min_significant: min_sig,
            max_significant: max_sig,
        },
        Some("lessPrecision") => Digits::LessPrecision {
            min_fraction: min_frac,
            max_fraction: max_frac,
            min_significant: min_sig,
            max_significant: max_sig,
        },
        _ => Digits::Fraction {
            min: min_frac,
            max: max_frac,
        },
    };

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
    // §16.1.1 step 52: an absent (or `"true"`/`"false"`) `useGrouping` takes the
    // notation-dependent default, so compact notation groups from two digits out even when
    // the caller said nothing.
    let compact = matches!(resolved.notation, Notation::Compact);
    let grouping = match fetch("useGrouping") {
        Some(Value::Bool(false)) => Some("never".to_string()),
        Some(Value::Bool(true)) => Some("always".to_string()),
        Some(Value::String(s)) => {
            let text = s.to_string_lossy().into_owned();
            match text.as_str() {
                "true" | "false" => None,
                _ => Some(text),
            }
        }
        _ => None,
    };
    let grouping = grouping.unwrap_or_else(|| {
        if compact {
            "min2".to_string()
        } else {
            "auto".to_string()
        }
    });
    resolved.use_grouping = grouping != "never";
    resolved.grouping_min2 = grouping == "min2";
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
    // The numbering system `ResolveLocale` settled on, so the digits, the reported value and
    // the tag cannot disagree. `options` is the bag built by `read_options`, whose
    // `numberingSystem` slot is that resolved answer.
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
    let (tag, bag) = read_options(interp, locales, options)?;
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
    let (tag, bag) = read_options(interp, locales, options)?;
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
