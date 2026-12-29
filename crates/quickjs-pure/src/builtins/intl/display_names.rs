//! `Intl.DisplayNames` — ECMA-402 §12.
//!
//! The names are ICU4X's (`quickjs_intl::intl::displaynames`); this module is the JavaScript
//! surface: the option bag, the internal slots, and the two places where the spec's order is
//! observable — the option read order and `of()`'s `RangeError` for a malformed code.
//!
//! # `type` is required, and that is what makes `options` strict
//!
//! `options-getoptionsobject.js` passes `null`, `true`, `"test"`, `7`, a symbol and a bigint
//! and expects a `TypeError` for **every one** of them. None of those is rejected by
//! `GetOptionsObject` for being the wrong type of primitive — `ToObject` would wrap `true`
//! and `7` into objects happily. The `TypeError` is §12.1.1 step 6: `type` has no default,
//! so a bag that does not name one is refused. The options conversion is still
//! `GetOptionsObject` (only `undefined` and objects pass), because that is what the spec
//! says, and the two together produce the single `TypeError` the test asks for.
//!
//! # `resolvedOptions` always carries `languageDisplay`
//!
//! `return-object.js` asserts the exact key list `« locale, style, type, fallback,
//! languageDisplay »`, so the fifth property is not conditional on `type` being `"language"`.

use js_gc::Gc;
use quickjs_intl::intl::displaynames::{
    DisplayNames, Fallback, LanguageDisplay, Options, Style, Type,
};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The resolved locale tag (`"en-US"`).
const SLOT_LOCALE: &str = "_display_names_locale";
/// The four resolved options, as a plain object with `style`/`type`/`fallback`/`languageDisplay`.
const SLOT_OPTIONS: &str = "_display_names_options";

/// Install `Intl.DisplayNames` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.display_names_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("DisplayNames", 2, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    crate::builtins::define_method(&proto, "of", 1, of, interp);
    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.DisplayNames", interp);
    intl.define(
        "DisplayNames",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §12.1.1 — the constructor.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.DisplayNames is not callable"));
    }
    let (locale, options) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.display_names_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    let bag = options_bag(interp, options);
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(locale))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(bag));
    Ok(Value::Object(object))
}

/// The four resolved options as an ordinary object, in `resolvedOptions`' order.
fn options_bag(interp: &Interp<'_>, options: Options) -> Gc<JsObject> {
    let bag = interp.new_object(Some(interp.realm.object_proto.clone()));
    let put = |name: &str, text: &str| {
        bag.define(
            name,
            Property::with_attributes(interp.string(text), true, true),
        );
    };
    put("style", options.style.as_str());
    put("type", options.type_.as_str());
    put("fallback", options.fallback.as_str());
    put("languageDisplay", options.language_display.as_str());
    bag
}

/// §12.1.1 steps 3–21: `CanonicalizeLocaleList`, then the option bag, in the spec's order.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    raw_options: Value,
) -> JsResult<(String, Options)> {
    let requested = canonicalize_locale_list(interp, locales)?;
    // §12.1.1 step 4: `GetOptionsObject` — only `undefined` and objects pass.
    let holder = match &raw_options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        _ => {
            return Err(interp.type_error("options must be undefined or an object"));
        }
    };

    // The read order is localeMatcher, style, type, fallback, languageDisplay. `type` is
    // read *without* a default, so its absence is the `TypeError` the whole
    // `options-*-invalid` family depends on.
    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    let style = enum_option(interp, &holder, "style", &["narrow", "short", "long"])?
        .as_deref()
        .and_then(Style::from_str)
        .unwrap_or(Style::Long);
    let type_ = enum_option(
        interp,
        &holder,
        "type",
        &[
            "language",
            "region",
            "script",
            "currency",
            "calendar",
            "dateTimeField",
        ],
    )?;
    let Some(type_) = type_.as_deref().and_then(Type::from_str) else {
        return Err(interp.type_error("Intl.DisplayNames requires a type option"));
    };
    let fallback = enum_option(interp, &holder, "fallback", &["code", "none"])?
        .as_deref()
        .and_then(Fallback::from_str)
        .unwrap_or(Fallback::Code);
    let language_display =
        enum_option(interp, &holder, "languageDisplay", &["dialect", "standard"])?
            .as_deref()
            .and_then(LanguageDisplay::from_str)
            .unwrap_or(LanguageDisplay::Dialect);

    // `%DisplayNames%.[[RelevantExtensionKeys]]` is empty, so the resolved tag is the
    // canonical base name of the first requested locale this build has data for.
    let tag = requested
        .iter()
        .find(|tag| quickjs_intl::intl::locale::has_language_data(tag))
        .cloned()
        .unwrap_or_else(|| "en-US".into());
    Ok((
        canonical_locale(&tag),
        Options {
            style,
            type_,
            fallback,
            language_display,
        },
    ))
}

/// The canonical spelling of a tag's base name.
fn canonical_locale(tag: &str) -> String {
    match tag.parse::<quickjs_intl::intl::locale::LocaleId>() {
        Ok(id) => id.base_name().to_string(),
        Err(_) => tag.to_string(),
    }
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

/// §12.2.2 `Intl.DisplayNames.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, quickjs_intl::intl::locale::has_language_data)
}

/// The `(locale, options)` of a receiver, or the brand `TypeError`.
fn this_display_names(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Options)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.DisplayNames"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.DisplayNames"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.DisplayNames"));
    };
    let text = |name: &str| match bag.own_property(name).and_then(|property| property.value) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    };
    let options = Options {
        style: text("style")
            .as_deref()
            .and_then(Style::from_str)
            .unwrap_or(Style::Long),
        type_: text("type")
            .as_deref()
            .and_then(Type::from_str)
            .ok_or_else(|| interp.type_error("not an Intl.DisplayNames"))?,
        fallback: text("fallback")
            .as_deref()
            .and_then(Fallback::from_str)
            .unwrap_or(Fallback::Code),
        language_display: text("languageDisplay")
            .as_deref()
            .and_then(LanguageDisplay::from_str)
            .unwrap_or(LanguageDisplay::Dialect),
    };
    Ok((locale.to_js_string(), options))
}

/// §12.3.3 `Intl.DisplayNames.prototype.of`.
fn of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_display_names(interp, &this)?;
    // §12.3.3 step 3: `ToString(code)` — before the validator, so a symbol is a `TypeError`
    // rather than a `RangeError`.
    let code = interp.to_string_strict(&arg(args, 0))?;
    let display = DisplayNames::try_new(&locale, options)
        .map_err(|_| interp.type_error("no display name data"))?;
    match display.of(&code) {
        Ok(Some(name)) => interp.box_alloc(interp.try_string(name)),
        Ok(None) => Ok(Value::Undefined),
        // A code that does not match the production for this type is a `RangeError`
        // (`of/type-*-invalid.js`), not a `TypeError`.
        Err(_) => Err(interp.range_error(format!("{code:?} is not a valid code for this type"))),
    }
}

/// §12.3.4 `Intl.DisplayNames.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, options) = this_display_names(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    // Table 6's order: `locale`, `style`, `type`, `fallback`, `languageDisplay`.
    put("locale", interp.box_alloc(interp.try_string(locale))?);
    put(
        "style",
        interp.box_alloc(interp.try_string(options.style.as_str()))?,
    );
    put(
        "type",
        interp.box_alloc(interp.try_string(options.type_.as_str()))?,
    );
    put(
        "fallback",
        interp.box_alloc(interp.try_string(options.fallback.as_str()))?,
    );
    put(
        "languageDisplay",
        interp.box_alloc(interp.try_string(options.language_display.as_str()))?,
    );
    Ok(Value::Object(resolved))
}
