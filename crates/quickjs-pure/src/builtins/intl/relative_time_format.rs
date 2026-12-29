//! `Intl.RelativeTimeFormat` — ECMA-402 §17.
//!
//! The patterns are CLDR's and plural-sensitive, so they come from ICU4X
//! (`quickjs_intl::intl::relative`); this module is the JavaScript surface: the option bag in
//! the spec's read order, the `-u-nu-` resolution, and the two formatting methods.
//!
//! # The option read order is observable
//!
//! §17.1.1 reads `localeMatcher`, then **`numberingSystem`**, then `style`, then `numeric` —
//! `constructor-constructor/options-order.js` records the interleaved `toString` calls and
//! `options-throwing-getters.js` asserts that a throwing getter stops the rest.
//!
//! # `numberingSystem` is a grammar, not a value list
//!
//! §17.1.1 step 8 rejects anything that is not a UTS 35 *type sequence*
//! (`(3*8alphanum) *("-" (3*8alphanum))`), and that is a `RangeError`
//! (`options-numberingSystem-invalid.js`). Whether the value names a system this build has
//! data for is a **separate** question: `{numberingSystem: "abc"}` is valid and simply does
//! not win (`options-numberingSystem-valid.js` expects `"latn"` back).
//!
//! # `unit` accepts the plural spelling
//!
//! `SingularRelativeTimeUnit` maps `"days"` onto `"day"`, and the canonical form is what the
//! `unit` field of every part reports — `formatToParts/unit-plural.js` compares the two
//! renderings part for part.

use js_gc::Gc;
use quickjs_intl::intl::locale::LocaleId;
use quickjs_intl::intl::relative::{Numeric, Style, Unit};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The internal slot holding the resolved locale tag (`"en-US"`).
const SLOT_LOCALE: &str = "_relative_time_locale";
/// The internal slot holding the resolved options as a plain object.
const SLOT_OPTIONS: &str = "_relative_time_options";

/// Install `Intl.RelativeTimeFormat` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.relative_time_format_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("RelativeTimeFormat", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    crate::builtins::define_method(&proto, "format", 2, format, interp);
    crate::builtins::define_method(&proto, "formatToParts", 2, format_to_parts, interp);
    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.RelativeTimeFormat", interp);
    intl.define(
        "RelativeTimeFormat",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §17.1.1 — the constructor.
///
/// Like `Intl.PluralRules` and `Intl.ListFormat`, a bare call is a `TypeError`:
/// `newtarget-undefined.js` asserts it.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.RelativeTimeFormat is not callable"));
    }
    let (locale, options) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.relative_time_format_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(locale))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(options));
    Ok(Value::Object(object))
}

/// The resolved slot set.
struct Resolved {
    tag: String,
    numbering_system: String,
    style: Style,
    numeric: Numeric,
}

/// §17.1.1 steps 1–27: `CanonicalizeLocaleList`, `GetOptionsObject`, the four options, and
/// the `-u-nu-` resolution.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, Gc<JsObject>)> {
    let requested = canonicalize_locale_list(interp, locales)?;
    // §17.1.1 step 3 is `ToObject`, not `GetOptionsObject`: a primitive — `true`, `7`, a
    // symbol — is wrapped rather than rejected, and only `null` throws.
    // `options-toobject.js` and `options-toobject-prototype.js` are written against exactly
    // that: they plant `style`/`numeric` on `Object.prototype` and expect the wrapper to find
    // them.
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => Some(interp.object_from(&options)?),
    };

    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    // §17.1.1 step 8: no allowed-values list, just the type-sequence grammar.
    let numbering_system = match string_option(interp, &holder, "numberingSystem")? {
        Some(raw) => {
            if !is_type_sequence(&raw) {
                return Err(interp.range_error(format!("{raw:?} is not a valid numbering system")));
            }
            Some(raw.to_ascii_lowercase())
        }
        None => None,
    };
    let style = enum_option(interp, &holder, "style", &["long", "short", "narrow"])?
        .as_deref()
        .and_then(Style::from_str)
        .unwrap_or(Style::Long);
    let numeric = enum_option(interp, &holder, "numeric", &["always", "auto"])?
        .as_deref()
        .and_then(Numeric::from_str)
        .unwrap_or(Numeric::Always);

    let resolved = resolve_locale(&requested, numbering_system, style, numeric);

    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put = |name: &str, value: Value| {
        bag.define(name, Property::with_attributes(value, true, true));
    };
    // §17.3.5's table, in order: `locale` comes from the slot, then these three.
    put(
        "style",
        interp.box_alloc(interp.try_string(resolved.style.as_str()))?,
    );
    put(
        "numeric",
        interp.box_alloc(interp.try_string(resolved.numeric.as_str()))?,
    );
    put(
        "numberingSystem",
        interp.box_alloc(interp.try_string(resolved.numbering_system))?,
    );
    Ok((resolved.tag, bag))
}

/// `ResolveLocale` for `%RelativeTimeFormat%`, whose only relevant extension key is `nu`.
///
/// The rule is `NumberFormat`'s, applied to one key:
///
/// * an option that is *supported* wins, and the tag's `-u-nu-` is then dropped from the
///   resolved locale unless it agreed;
/// * otherwise a supported tag value is kept;
/// * otherwise the locale's default numbering system is used and `-u-nu-` is dropped.
///
/// `resolved-numbering-system-unicode-extensions-and-options.js` pins all four rows.
fn resolve_locale(
    requested: &[String],
    numbering_system: Option<String>,
    style: Style,
    numeric: Numeric,
) -> Resolved {
    let base = requested.first().map(String::as_str).unwrap_or("en-US");
    let (base_name, keywords) = split_extensions(base);

    let tag_nu = keywords
        .iter()
        .find(|(key, _)| key == "nu")
        .map(|(_, value)| value.clone())
        .filter(|value| supported_numbering_system(value));
    let option_nu = numbering_system.filter(|value| supported_numbering_system(value));

    let chosen = match (&option_nu, &tag_nu) {
        (Some(option), _) => option.clone(),
        (None, Some(tag)) => tag.clone(),
        (None, None) => default_numbering_system(&base_name),
    };
    let keep_extension = match (&option_nu, &tag_nu) {
        (Some(option), Some(tag)) => option == tag,
        (Some(_), None) => false,
        _ => true,
    };
    let raw = if keep_extension && tag_nu.is_some() {
        format!("{base_name}-u-nu-{chosen}")
    } else {
        base_name
    };
    let tag = raw
        .parse::<LocaleId>()
        .map_or(raw, |id| id.as_str().to_string());

    Resolved {
        tag,
        numbering_system: chosen,
        style,
        numeric,
    }
}

/// Split a tag into its base name and its `-u-` keywords.
fn split_extensions(tag: &str) -> (String, Vec<(String, String)>) {
    let Ok(id) = tag.parse::<LocaleId>() else {
        return (tag.to_string(), Vec::new());
    };
    (id.base_name().to_string(), id.keywords())
}

/// `isSupportedNumberingSystem`: does this build have digits for `nu`?
fn supported_numbering_system(name: &str) -> bool {
    quickjs_intl::intl::number::is_supported_numbering_system(name)
}

/// The numbering system a locale uses when nothing overrides it (`"latn"` for `en`).
fn default_numbering_system(tag: &str) -> String {
    quickjs_intl::intl::number::default_numbering_system(tag)
}

/// UTS 35's *type sequence*: `(3*8alphanum) *("-" (3*8alphanum))`.
///
/// §17.1.1 step 8's grammar check, and it is a `RangeError` — not a "no data, use the
/// default" fallback (`options-numberingSystem-invalid.js` lists `""`, `"latn-"`, `"latn-ca"`
/// and `"latné"` among the rejects).
fn is_type_sequence(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    value.split('-').all(|part| {
        (3..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

/// `GetOption(options, name, "string", allowed, undefined)`.
fn enum_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    allowed: &[&str],
) -> JsResult<Option<String>> {
    let Some(text) = string_option(interp, holder, name)? else {
        return Ok(None);
    };
    if !allowed.contains(&text.as_str()) {
        return Err(interp.range_error(format!("{text:?} is not a valid {name}")));
    }
    Ok(Some(text))
}

/// `ToString(Get(options, name))`, or `None` when absent.
fn string_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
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
    Ok(Some(interp.to_string_strict(&value)?))
}

/// §17.2.2 `Intl.RelativeTimeFormat.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, |tag| {
        let base = split_extensions(tag).0;
        let language = base.split('-').next().unwrap_or(&base).to_string();
        quickjs_intl::intl::number::is_supported_locale(&base)
            || quickjs_intl::intl::number::is_supported_locale(&language)
    })
}

/// Pull the instance's slots out of `this`.
fn this_relative_time(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Style, Numeric)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.RelativeTimeFormat"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.RelativeTimeFormat"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.RelativeTimeFormat"));
    };
    let text = |name: &str| match bag.own_property(name).and_then(|p| p.value) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    };
    let style = text("style")
        .as_deref()
        .and_then(Style::from_str)
        .unwrap_or(Style::Long);
    let numeric = text("numeric")
        .as_deref()
        .and_then(Numeric::from_str)
        .unwrap_or(Numeric::Always);
    Ok((locale.to_js_string(), style, numeric))
}

/// §17.4.2 `PartitionRelativeTimePattern`, shared by both methods.
fn partition(
    interp: &mut Interp<'_>,
    this: &Value,
    args: &[Value],
) -> JsResult<Vec<quickjs_intl::intl::relative::RelativePart>> {
    let (locale, style, numeric) = this_relative_time(interp, this)?;
    // §17.4.2 step 3: `ToNumber` runs before the unit is looked at, so a throwing `valueOf`
    // wins over an invalid `unit`.
    let value = interp.to_js_number(&arg(args, 0))?;
    // §17.4.2 step 4: a non-finite value is a `RangeError`.
    if !value.is_finite() {
        return Err(interp.range_error("value must be a finite number"));
    }
    let raw = interp.to_string_strict(&arg(args, 1))?;
    let Some(unit) = Unit::from_str(&raw) else {
        return Err(interp.range_error(format!("{raw:?} is not a valid unit")));
    };
    Ok(quickjs_intl::intl::relative::format(
        &locale, style, numeric, unit, value,
    ))
}

/// §17.3.3 `Intl.RelativeTimeFormat.prototype.format`.
fn format(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let parts = partition(interp, &this, args)?;
    let text: String = parts.into_iter().map(|part| part.value).collect();
    interp.box_alloc(interp.try_string(text))
}

/// §17.3.4 `Intl.RelativeTimeFormat.prototype.formatToParts`.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let parts = partition(interp, &this, args)?;
    let raw = interp.to_string_strict(&arg(args, 1))?;
    // The `unit` field is the *canonical singular* spelling, which `unit-plural.js` compares
    // between `"day"` and `"days"`.
    let unit = Unit::from_str(&raw).map(Unit::as_str).unwrap_or("second");
    let mut elements: Vec<Value> = Vec::new();
    for part in parts {
        {
            let object =
                interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
            object.define(
                "type",
                Property::with_attributes(
                    interp.box_alloc(interp.try_string(part.kind.as_str()))?,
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
            // §17.3.4 step 4.d: only the number's parts carry a `unit`; the literals do not.
            if part.kind != quickjs_intl::intl::relative::PartType::Literal {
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

/// §17.3.5 `Intl.RelativeTimeFormat.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, _style, _numeric) = this_relative_time(interp, &this)?;
    let Value::Object(object) = &this else {
        return Err(interp.type_error("not an Intl.RelativeTimeFormat"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.RelativeTimeFormat"));
    };
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    put("locale", interp.box_alloc(interp.try_string(locale))?);
    for name in ["style", "numeric", "numberingSystem"] {
        let value = bag
            .own_property(name)
            .and_then(|property| property.value)
            .unwrap_or(Value::Undefined);
        put(name, value);
    }
    Ok(Value::Object(resolved))
}
