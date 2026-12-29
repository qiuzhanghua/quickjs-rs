//! `Intl.PluralRules` — ECMA-402 §17.
//!
//! The rules themselves are CLDR's, and they live in [`quickjs_intl::intl::plural`]; this
//! module is the JavaScript surface: the option bag in the spec's read order, the
//! `ResolveLocale` step, and the two selection methods.
//!
//! # The option read order is observable
//!
//! §17.1.1 reads `localeMatcher`, then `type`, `notation` and `compactDisplay`, and then
//! runs §16.1.2's `SetNumberFormatDigitOptions` — which reads the nine digit options in
//! *its* order. `constructor-option-read-order.js` plants a getter on each name in turn and
//! asserts the exact sequence of reads, so the order here is not cosmetic.
//!
//! # `Intl.PluralRules` is not callable
//!
//! §17.1.1 step 1 is "If NewTarget is *undefined*, throw a *TypeError*". Unlike
//! `Intl.NumberFormat`, there is no legacy chaining: `Intl.PluralRules.call(obj)` throws
//! rather than returning a new object, and `undefined-newtarget-throws.js` asserts it.
//!
//! # The digit options are the number formatter's
//!
//! §17.1.1 calls §16.1.2's `SetNumberFormatDigitOptions` with the defaults `0` and `3`, so
//! `new Intl.PluralRules().resolvedOptions()` reports `minimumFractionDigits: 0` and
//! `maximumFractionDigits: 3` — and under `notation: "compact"` the *significant*-digit
//! defaults `1` and `2` take over, exactly as they do for a compact `NumberFormat`. The
//! digits matter because they are what the plural operands are computed from: `1` and
//! `1.0` are different numbers to CLDR's rules.

use js_gc::Gc;
use quickjs_intl::intl::number::options::{Digits, Notation, RoundingMode, Style};
use quickjs_intl::intl::plural::{self, Operands, RuleType};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The internal slot holding the resolved locale tag (`"fr"`).
const SLOT_LOCALE: &str = "_plural_rules_locale";
/// The internal slot holding the resolved options as a plain object.
const SLOT_OPTIONS: &str = "_plural_rules_options";

/// Install `Intl.PluralRules` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.plural_rules_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("PluralRules", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(&proto, "select", 1, select, interp);
    crate::builtins::define_method(&proto, "selectRange", 2, select_range, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.PluralRules", interp);
    intl.define(
        "PluralRules",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §17.1.1 — the constructor.
///
/// `new.target` decides the prototype and nothing else does: §17.1.1 has no chaining, so
/// `Intl.PluralRules.call(somePluralRules)` throws rather than answering a new object.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.PluralRules is not callable"));
    }
    let (locale, bag) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.plural_rules_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(locale))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(bag));
    Ok(Value::Object(object))
}

/// Read the whole options bag in §17.1.1's order.
///
/// The order is the spec's, and `constructor-option-read-order.js` asserts it exactly:
/// `localeMatcher`, `type`, `notation`, `compactDisplay`, and then the nine digit
/// options in §16.1.2's order.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, Gc<JsObject>)> {
    // §17.1.1 step 2: `CanonicalizeLocaleList` runs before the options bag is touched.
    let requested = canonicalize_locale_list(interp, locales)?;
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => Some(interp.object_from(&options)?),
    };
    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;

    // `ResolveOptions` reads `localeMatcher` first. It has one matcher, so the value is
    // validated and then has no effect — but it is validated, because
    // `localeMatcher: "bogus"` is a `RangeError` in every calling context.
    read_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;

    // §17.1.1 step 6: `type`.
    let rule_type = match read_option(interp, &holder, "type", &["cardinal", "ordinal"])? {
        Some(text) => RuleType::from_str(&text).unwrap_or(RuleType::Cardinal),
        None => RuleType::Cardinal,
    };
    bag.define(
        "type",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(rule_type.as_str()))?,
            true,
            true,
        ),
    );

    // §17.1.1 step 9: `notation`.
    let notation = match read_option(
        interp,
        &holder,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )? {
        Some(text) => match text.as_str() {
            "scientific" => Notation::Scientific,
            "engineering" => Notation::Engineering,
            "compact" => Notation::Compact,
            _ => Notation::Standard,
        },
        None => Notation::Standard,
    };
    bag.define(
        "notation",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(notation_name(notation)))?,
            true,
            true,
        ),
    );

    // §17.1.1 step 10: `compactDisplay`. The slot is only set when the notation is
    // `compact` — `compactDisplay-undefined-unless-notation-compact.js` asserts the key
    // is *absent* otherwise, not `undefined`.
    let compact_display = read_option(interp, &holder, "compactDisplay", &["short", "long"])?;
    if matches!(notation, Notation::Compact) {
        bag.define(
            "compactDisplay",
            Property::with_attributes(
                interp
                    .box_alloc(interp.try_string(compact_display.as_deref().unwrap_or("short")))?,
                true,
                true,
            ),
        );
    }

    // §17.1.1 step 11: `SetNumberFormatDigitOptions(pluralRules, options, 0, 3, notation)`.
    let digits = read_digit_options(interp, &holder, &notation)?;

    // The locale: `%PluralRules%` has no relevant extension keys, so the resolved tag is
    // the canonicalized one, unchanged.
    let tag = requested.first().cloned().unwrap_or_else(|| "en-US".into());
    let tag = canonical_locale(&tag);

    // The rest of the resolved slots, in the order `resolvedOptions` reports them.
    bag.define(
        "minimumIntegerDigits",
        Property::with_attributes(
            Value::Float(f64::from(digits.min_integer_digits)),
            true,
            true,
        ),
    );
    match digits.shape {
        Digits::Fraction { min, max } => {
            bag.define(
                "minimumFractionDigits",
                Property::with_attributes(Value::Float(f64::from(min)), true, true),
            );
            bag.define(
                "maximumFractionDigits",
                Property::with_attributes(Value::Float(f64::from(max)), true, true),
            );
        }
        Digits::Significant { min, max } => {
            bag.define(
                "minimumSignificantDigits",
                Property::with_attributes(Value::Float(f64::from(min)), true, true),
            );
            bag.define(
                "maximumSignificantDigits",
                Property::with_attributes(Value::Float(f64::from(max)), true, true),
            );
        }
        Digits::MorePrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        }
        | Digits::LessPrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        } => {
            bag.define(
                "minimumFractionDigits",
                Property::with_attributes(Value::Float(f64::from(min_fraction)), true, true),
            );
            bag.define(
                "maximumFractionDigits",
                Property::with_attributes(Value::Float(f64::from(max_fraction)), true, true),
            );
            bag.define(
                "minimumSignificantDigits",
                Property::with_attributes(Value::Float(f64::from(min_significant)), true, true),
            );
            bag.define(
                "maximumSignificantDigits",
                Property::with_attributes(Value::Float(f64::from(max_significant)), true, true),
            );
        }
    }
    bag.define(
        "roundingIncrement",
        Property::with_attributes(
            Value::Float(f64::from(digits.rounding_increment)),
            true,
            true,
        ),
    );
    bag.define(
        "roundingMode",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(rounding_mode_name(digits.rounding_mode)))?,
            true,
            true,
        ),
    );
    bag.define(
        "roundingPriority",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(digits.rounding_priority))?,
            true,
            true,
        ),
    );
    bag.define(
        "trailingZeroDisplay",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(digits.trailing_zero_display))?,
            true,
            true,
        ),
    );

    // The rounding *shape* is what `select` needs and what `resolvedOptions` does not
    // report — the digit slots above already hold exactly the pair `[[RoundingType]]`
    // exposes (`properties.js` asserts `minimumSignificantDigits` is *undefined* on a
    // default formatter, so the shape cannot be carried by the four numeric keys). It
    // lives under one name no reported key collides with.
    bag.define(
        "digits",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(digits.shape_name()))?,
            true,
            true,
        ),
    );
    let _ = Style::Decimal;
    Ok((tag, bag))
}

/// The resolved digit options of one `Intl.PluralRules`.
struct DigitOptions {
    /// The rounding shape.
    shape: Digits,
    /// `minimumIntegerDigits`.
    min_integer_digits: u8,
    /// `roundingIncrement`.
    rounding_increment: u32,
    /// `roundingMode`.
    rounding_mode: RoundingMode,
    /// `roundingPriority` — the *computed* one, which is what `resolvedOptions` reports.
    rounding_priority: &'static str,
    /// `trailingZeroDisplay`.
    trailing_zero_display: &'static str,
}

impl DigitOptions {
    /// The name of the rounding shape, for the slot that carries it.
    fn shape_name(&self) -> &'static str {
        match self.shape {
            Digits::Fraction { .. } => "fraction",
            Digits::Significant { .. } => "significant",
            Digits::MorePrecision { .. } => "morePrecision",
            Digits::LessPrecision { .. } => "lessPrecision",
        }
    }
}

/// §16.1.2's `SetNumberFormatDigitOptions`, with the defaults `0` and `3`.
///
/// This is the same operation `Intl.NumberFormat` runs, and the same rules apply — the
/// only difference is the defaults and that there is no `style` to consult.
fn read_digit_options(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    notation: &Notation,
) -> JsResult<DigitOptions> {
    let min_integer_digits =
        read_number_option(interp, holder, "minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1.0);
    let min_fd = read_number_option(interp, holder, "minimumFractionDigits", 0.0, 100.0)?;
    let max_fd = read_number_option(interp, holder, "maximumFractionDigits", 0.0, 100.0)?;
    let min_sd = read_number_option(interp, holder, "minimumSignificantDigits", 1.0, 21.0)?;
    let max_sd = read_number_option(interp, holder, "maximumSignificantDigits", 1.0, 21.0)?;
    let rounding_increment =
        read_number_option(interp, holder, "roundingIncrement", 1.0, 5000.0)?.unwrap_or(1.0);
    if rounding_increment != 1.0 {
        const ALLOWED: [f64; 15] = [
            1.0, 2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0,
            2500.0, 5000.0,
        ];
        if !ALLOWED.contains(&rounding_increment) {
            return Err(interp.range_error(format!(
                "roundingIncrement must be one of 1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, \
                 1000, 2000, 2500, 5000, not {rounding_increment}"
            )));
        }
    }
    let rounding_mode = match read_option(
        interp,
        holder,
        "roundingMode",
        &[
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
    )? {
        Some(text) => match text.as_str() {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            _ => RoundingMode::HalfExpand,
        },
        None => RoundingMode::HalfExpand,
    };
    let rounding_priority_option = read_option(
        interp,
        holder,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
    )?;
    let trailing_zero_display = read_option(
        interp,
        holder,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
    )?
    .unwrap_or_else(|| "auto".into());

    let has_fd = min_fd.is_some() || max_fd.is_some();
    let has_sd = min_sd.is_some() || max_sd.is_some();
    let compact = matches!(notation, Notation::Compact);
    let priority = rounding_priority_option.as_deref().unwrap_or("auto");

    let (need_sd, need_fd) = if priority == "auto" {
        // §16.1.2 step 17: under compact notation with no fraction digits asked for, the
        // fraction digits are ignored and *both* shapes are computed.
        let ignore_fd = compact && !has_fd;
        (has_sd, !has_sd && !ignore_fd)
    } else {
        (true, true)
    };

    let mut min_fraction_digits = 0u8;
    let mut max_fraction_digits = 3u8;
    let mut min_significant_digits = 1u8;
    let mut max_significant_digits = 21u8;
    let mut shape = Digits::Fraction { min: 0, max: 3 };
    let mut rounding_priority = "auto";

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
        min_significant_digits = min as u8;
        max_significant_digits = max as u8;
        shape = Digits::Significant {
            min: min_significant_digits,
            max: max_significant_digits,
        };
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
            (Some(min), None) => (min, min.max(3.0)),
            (None, Some(max)) => (0.0f64.min(max), max),
            (None, None) => (0.0, 3.0),
        };
        min_fraction_digits = min as u8;
        max_fraction_digits = max as u8;
        shape = Digits::Fraction {
            min: min_fraction_digits,
            max: max_fraction_digits,
        };
    }
    if !need_sd && !need_fd {
        // §16.1.2 step 24: compact notation with nothing asked for computes both shapes at
        // their narrowest and reports `morePrecision`.
        min_fraction_digits = 0;
        max_fraction_digits = 0;
        shape = Digits::MorePrecision {
            min_fraction: 0,
            max_fraction: 0,
            min_significant: 1,
            max_significant: 2,
        };
        rounding_priority = "morePrecision";
    } else if priority == "morePrecision" {
        shape = Digits::MorePrecision {
            min_fraction: min_fraction_digits,
            max_fraction: max_fraction_digits,
            min_significant: min_significant_digits,
            max_significant: max_significant_digits,
        };
        rounding_priority = "morePrecision";
    } else if priority == "lessPrecision" {
        shape = Digits::LessPrecision {
            min_fraction: min_fraction_digits,
            max_fraction: max_fraction_digits,
            min_significant: min_significant_digits,
            max_significant: max_significant_digits,
        };
        rounding_priority = "lessPrecision";
    }

    if rounding_increment != 1.0 {
        if !matches!(shape, Digits::Fraction { .. }) {
            return Err(interp.type_error("roundingIncrement requires fraction-digit rounding"));
        }
        if min_fraction_digits != max_fraction_digits {
            return Err(interp.range_error(
                "roundingIncrement requires minimumFractionDigits === maximumFractionDigits",
            ));
        }
    }

    Ok(DigitOptions {
        shape,
        min_integer_digits: min_integer_digits as u8,
        rounding_increment: rounding_increment as u32,
        rounding_mode,
        rounding_priority,
        trailing_zero_display: match trailing_zero_display.as_str() {
            "stripIfInteger" => "stripIfInteger",
            _ => "auto",
        },
    })
}

/// `GetOption(options, name, "string", allowed, undefined)`.
///
/// The value is `ToString`ed and then checked against `allowed`; a `Symbol` is a
/// `TypeError` (from `ToString`) and a value outside the set is a `RangeError`.
fn read_option(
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
        return Err(interp.range_error(format!(
            "{name} must be one of {}, not {text:?}",
            allowed.join(", ")
        )));
    }
    Ok(Some(text))
}

/// `GetNumberOption(options, name, minimum, maximum, fallback)`.
fn read_number_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    minimum: f64,
    maximum: f64,
) -> JsResult<Option<f64>> {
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
    if number.is_nan() || !(minimum..=maximum).contains(&number) {
        return Err(interp.range_error(format!(
            "{name} must be between {minimum} and {maximum}, not {number}"
        )));
    }
    Ok(Some(number))
}

/// The `resolvedOptions().notation` spelling.
fn notation_name(notation: Notation) -> &'static str {
    match notation {
        Notation::Standard => "standard",
        Notation::Scientific => "scientific",
        Notation::Engineering => "engineering",
        Notation::Compact => "compact",
    }
}

/// The `resolvedOptions().roundingMode` spelling.
fn rounding_mode_name(mode: RoundingMode) -> &'static str {
    match mode {
        RoundingMode::Ceil => "ceil",
        RoundingMode::Floor => "floor",
        RoundingMode::Expand => "expand",
        RoundingMode::Trunc => "trunc",
        RoundingMode::HalfCeil => "halfCeil",
        RoundingMode::HalfFloor => "halfFloor",
        RoundingMode::HalfExpand => "halfExpand",
        RoundingMode::HalfTrunc => "halfTrunc",
        RoundingMode::HalfEven => "halfEven",
    }
}

/// The canonical spelling of a locale, without its extensions.
///
/// `%PluralRules%` has no relevant extension keys, so `ResolveLocale` drops them all —
/// `new Intl.PluralRules("en-u-nu-arab").resolvedOptions().locale` is `"en"`.
fn canonical_locale(tag: &str) -> String {
    match tag.parse::<quickjs_intl::intl::locale::LocaleId>() {
        Ok(id) => id.base_name().to_string(),
        Err(_) => tag.to_string(),
    }
}

/// §17.2.2 `Intl.PluralRules.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, |tag| {
        let base = tag.split('-').next().unwrap_or(tag);
        quickjs_intl::intl::number::is_supported_locale(base)
    })
}

/// §17.3.2 `Intl.PluralRules.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = this_plural_rules(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;

    // §17.3.2's table, in order. Every key is `{writable: true, enumerable: true,
    // configurable: true}` — `prototype/resolvedOptions/prop-desc.js` asserts that — and
    // `pluralCategories` is a *fresh* array on every call.
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    put(
        "locale",
        interp.box_alloc(interp.try_string(locale.as_str()))?,
    );
    for name in ["type", "notation"] {
        let value = bag
            .own_property(name)
            .and_then(|property| property.value)
            .unwrap_or(Value::Undefined);
        put(name, value);
    }
    // `compactDisplay` is only present when the notation is `compact`.
    if let Some(value) = bag.own_property("compactDisplay").and_then(|p| p.value) {
        put("compactDisplay", value);
    }
    for name in [
        "minimumIntegerDigits",
        "minimumFractionDigits",
        "maximumFractionDigits",
        "minimumSignificantDigits",
        "maximumSignificantDigits",
    ] {
        if let Some(value) = bag.own_property(name).and_then(|property| property.value) {
            put(name, value);
        }
    }
    // `pluralCategories` sits between the digit options and `roundingIncrement` — the
    // table's order, which `return-keys-order-default.js` asserts.
    let categories = plural_categories(interp, locale.as_str(), &bag);
    put("pluralCategories", categories);
    for name in [
        "roundingIncrement",
        "roundingMode",
        "roundingPriority",
        "trailingZeroDisplay",
    ] {
        let value = bag
            .own_property(name)
            .and_then(|property| property.value)
            .unwrap_or(Value::Undefined);
        put(name, value);
    }
    Ok(Value::Object(resolved))
}

/// The plural categories of a locale, as a fresh array.
fn plural_categories(interp: &mut Interp<'_>, locale: &str, bag: &Gc<JsObject>) -> Value {
    let rule_type = match bag.own_property("type").and_then(|p| p.value) {
        Some(Value::String(text)) => {
            RuleType::from_str(&text.to_string_lossy()).unwrap_or(RuleType::Cardinal)
        }
        _ => RuleType::Cardinal,
    };
    let rules = plural::PluralRules::for_locale(locale, rule_type);
    let elements = rules
        .categories()
        .iter()
        .map(|category| interp.string(plural::category_name(*category)))
        .collect();
    Value::Object(interp.new_array(elements))
}

/// §17.3.3 `Intl.PluralRules.prototype.select`.
fn select(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = this_plural_rules(interp, &this)?;
    let value = interp.to_js_number(&arg(args, 0))?;
    // §17.5.2: a non-finite value is "other", without any further work.
    if !value.is_finite() {
        return interp.box_alloc(interp.try_string("other"));
    }
    let rules = plural::PluralRules::for_locale(&locale, rule_type_of(&bag));
    let operands = operands_of(&locale, &bag, value);
    let Some(operands) = operands else {
        return interp.box_alloc(interp.try_string("other"));
    };
    interp.box_alloc(interp.try_string(plural::category_name(rules.select(&operands))))
}

/// §17.3.4 `Intl.PluralRules.prototype.selectRange`.
fn select_range(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = this_plural_rules(interp, &this)?;
    // §17.3.4 step 3: both arguments are required.
    let start_arg = arg(args, 0);
    let end_arg = arg(args, 1);
    if matches!(start_arg, Value::Undefined) || matches!(end_arg, Value::Undefined) {
        return Err(interp.type_error("selectRange requires two arguments"));
    }
    let start = interp.to_js_number(&start_arg)?;
    let end = interp.to_js_number(&end_arg)?;
    // §17.5.4 step 1: a NaN in either argument is a `RangeError`.
    if start.is_nan() || end.is_nan() {
        return Err(interp.range_error("selectRange arguments must not be NaN"));
    }
    let rules = plural::PluralRules::for_locale(&locale, rule_type_of(&bag));
    let start_operands = operands_of(&locale, &bag, start);
    let end_operands = operands_of(&locale, &bag, end);
    let (Some(start_operands), Some(end_operands)) = (start_operands, end_operands) else {
        return interp.box_alloc(interp.try_string("other"));
    };
    // §17.5.4 step 3: the two ends that format to the same string make the whole range
    // that category.
    let same = start_operands.i == end_operands.i
        && start_operands.v == end_operands.v
        && start_operands.f == end_operands.f
        && start_operands.e == end_operands.e;
    interp.box_alloc(interp.try_string(plural::category_name(rules.select_range(
        &start_operands,
        &end_operands,
        same,
    ))))
}

/// The plural operands of `value` under this formatter's options.
fn operands_of(locale: &str, bag: &Gc<JsObject>, value: f64) -> Option<Operands> {
    let shape = bag
        .own_property("digits")
        .and_then(|p| p.value)
        .map(|value| value.to_js_string())
        .unwrap_or_else(|| "fraction".into());
    let number = |name: &str| -> f64 {
        bag.own_property(name)
            .and_then(|p| p.value)
            .and_then(|value| match value {
                Value::Float(f) => Some(f),
                Value::Int(i) => Some(f64::from(i)),
                _ => None,
            })
            .unwrap_or(0.0)
    };
    let min_fraction = number("minimumFractionDigits") as u8;
    let max_fraction = number("maximumFractionDigits") as u8;
    let min_significant = number("minimumSignificantDigits") as u8;
    let max_significant = number("maximumSignificantDigits") as u8;
    let digits = match shape.as_str() {
        "significant" => Digits::Significant {
            min: min_significant,
            max: max_significant,
        },
        "morePrecision" => Digits::MorePrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        },
        "lessPrecision" => Digits::LessPrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        },
        _ => Digits::Fraction {
            min: min_fraction,
            max: max_fraction,
        },
    };
    let rounding_mode = match bag
        .own_property("roundingMode")
        .and_then(|p| p.value)
        .map(|value| value.to_js_string())
        .unwrap_or_else(|| "halfExpand".into())
        .as_str()
    {
        "ceil" => RoundingMode::Ceil,
        "floor" => RoundingMode::Floor,
        "expand" => RoundingMode::Expand,
        "trunc" => RoundingMode::Trunc,
        "halfCeil" => RoundingMode::HalfCeil,
        "halfFloor" => RoundingMode::HalfFloor,
        "halfTrunc" => RoundingMode::HalfTrunc,
        "halfEven" => RoundingMode::HalfEven,
        _ => RoundingMode::HalfExpand,
    };
    let rounding_increment = number("roundingIncrement") as u32;
    let notation = match bag
        .own_property("notation")
        .and_then(|p| p.value)
        .map(|value| value.to_js_string())
        .unwrap_or_else(|| "standard".into())
        .as_str()
    {
        "scientific" => Notation::Scientific,
        "engineering" => Notation::Engineering,
        "compact" => Notation::Compact,
        _ => Notation::Standard,
    };
    let exponent = exponent_for(locale, notation, value);
    match notation {
        Notation::Standard => {
            plural::operands_for(value, &digits, rounding_mode, rounding_increment, 0)
        }
        Notation::Scientific => {
            plural::operands_for_scaled_notation(value, &digits, rounding_mode, exponent, 1)
        }
        Notation::Engineering => {
            plural::operands_for_scaled_notation(value, &digits, rounding_mode, exponent, 3)
        }
        Notation::Compact => {
            plural::operands_for_compact(locale, value, &digits, rounding_mode, rounding_increment)
        }
    }
}

/// The power of ten the value is scaled by under `notation`.
///
/// Standard notation scales by nothing. Scientific and engineering notation scale by
/// the value's own magnitude — the exponent that is *rendered* — and compact notation
/// scales by the locale's compact magnitude, which is a power of ten that CLDR's compact
/// tables decide.
///
/// The exponent is **signed**, because CLDR's rules read it that way: `0.5` under
/// scientific notation is `5E-1`, and `e = -1` is outside `0..5`, which is what makes
/// `fr` answer `"many"` there.
fn exponent_for(locale: &str, notation: Notation, value: f64) -> i32 {
    match notation {
        Notation::Standard => 0,
        Notation::Scientific => {
            if value == 0.0 {
                0
            } else {
                // The exponent of the leading digit. `log10` is off by one at the
                // powers of ten (`1000` gives `2.999…`), so the magnitude is computed
                // from the value's own decimal expansion instead.
                magnitude_of(value)
            }
        }
        Notation::Engineering => {
            if value == 0.0 {
                0
            } else {
                magnitude_of(value).div_euclid(3) * 3
            }
        }
        Notation::Compact => {
            // The compact exponent comes with the significand.
            let (_, _, exponent) = plural::compact_significand(locale, value);
            exponent
        }
    }
}

/// The decimal exponent of the leading digit of `value`: `1000` is `3`, `0.5` is `-1`.
fn magnitude_of(value: f64) -> i32 {
    let magnitude = value.abs().log10().floor();
    // `log10` is exact for the powers of ten in binary, but `1000.0` still gives
    // `2.9999999999999996` on some platforms; the correction is one step.
    let magnitude = magnitude as i32;
    if value.abs() >= 10f64.powi(magnitude + 1) {
        magnitude + 1
    } else if value.abs() < 10f64.powi(magnitude) {
        magnitude - 1
    } else {
        magnitude
    }
}

/// The rule type of a `PluralRules` instance.
fn rule_type_of(bag: &Gc<JsObject>) -> RuleType {
    match bag.own_property("type").and_then(|p| p.value) {
        Some(Value::String(text)) => {
            RuleType::from_str(&text.to_string_lossy()).unwrap_or(RuleType::Cardinal)
        }
        _ => RuleType::Cardinal,
    }
}

/// The instance's slots: the locale tag and the resolved options.
fn this_plural_rules(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Gc<JsObject>)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.PluralRules"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.PluralRules"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.PluralRules"));
    };
    Ok((locale.to_js_string(), bag))
}
