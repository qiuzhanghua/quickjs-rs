//! `Intl.ListFormat` — ECMA-402 §13.
//!
//! The patterns are CLDR's (`quickjs_intl::intl::list`); this module is the JavaScript
//! surface: the option bag in the spec's read order, the `StringListFromIterable`
//! operation, and the two formatting methods.
//!
//! # `Intl.ListFormat` is not callable
//!
//! §13.1.1 step 1 is "If NewTarget is *undefined*, throw a *TypeError*" — like
//! `Intl.PluralRules` and unlike `Intl.NumberFormat`/`Intl.Collator`, there is no legacy
//! chaining. `constructor/constructor/newtarget-undefined.js` asserts the bare call throws.
//!
//! # The option read order is observable
//!
//! §13.1.1 reads `localeMatcher`, then `type`, then `style` —
//! `constructor/constructor/options-order.js` records the interleaved `toString` calls and
//! asserts that exact sequence. Reading `type` before `style` is not cosmetic.
//!
//! # `options` is `GetOptionsObject`ed, which is stricter than `ToObject`
//!
//! `undefined` means "no options"; an object is used as is; **everything else** — `null`,
//! but also `true`, `7` and a symbol — is a `TypeError`. That is `GetOptionsObject`, and
//! `constructor/constructor/options-getoptionsobject.js` names itself after it: the older
//! `ToObject(options)` wording would have wrapped `true` into a `Boolean` object and
//! succeeded.

use js_gc::Gc;
use quickjs_intl::intl::list::{ListStyle, ListType};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, Iterator, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The internal slot holding the resolved locale tag (`"en-US"`).
const SLOT_LOCALE: &str = "_list_format_locale";
/// The internal slot holding `[[Type]]` and `[[Style]]`.
const SLOT_OPTIONS: &str = "_list_format_options";

/// Install `Intl.ListFormat` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.list_format_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("ListFormat", 0, construct);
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

    crate::builtins::install_tag(&proto, "Intl.ListFormat", interp);
    intl.define(
        "ListFormat",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §13.1.1 — the constructor.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.ListFormat is not callable"));
    }
    let (locale, type_, style) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.list_format_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    bag.define(
        "type",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(type_.as_str()))?,
            true,
            true,
        ),
    );
    bag.define(
        "style",
        Property::with_attributes(
            interp.box_alloc(interp.try_string(style.as_str()))?,
            true,
            true,
        ),
    );
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(locale))?,
    );
    interp.internal_set(&object, SLOT_OPTIONS, Value::Object(bag));
    Ok(Value::Object(object))
}

/// §13.1.1 steps 2–12: `CanonicalizeLocaleList`, then `GetOptionsObject`, then the options.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, ListType, ListStyle)> {
    let requested = canonicalize_locale_list(interp, locales)?;
    // §13.1.1 follows `GetOptionsObject`: only `undefined` and an object pass.
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        _ => {
            return Err(interp.type_error("options must be undefined or an object"));
        }
    };

    // The reads happen in §13.1.1's order: `localeMatcher` first, then `type`, then `style`.
    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    let type_ = enum_option(
        interp,
        &holder,
        "type",
        &["conjunction", "disjunction", "unit"],
    )?
    .as_deref()
    .and_then(ListType::from_str)
    .unwrap_or(ListType::Conjunction);
    let style = enum_option(interp, &holder, "style", &["long", "short", "narrow"])?
        .as_deref()
        .and_then(ListStyle::from_str)
        .unwrap_or(ListStyle::Long);

    // §13.1.1 step 13: `%ListFormat%` has no relevant extension keys, so the resolved tag is
    // the canonicalized one with its extensions stripped —
    // `resolvedOptions().locale` for `"en-us"` is `"en-US"`, and for `"en-u-nu-arab"` is
    // `"en"`.
    let tag = requested.first().cloned().unwrap_or_else(|| "en-US".into());
    Ok((canonical_locale(&tag), type_, style))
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
    // `ToString` first: a `Symbol` is a `TypeError` and nothing else in the bag is read.
    let text = interp.to_string_strict(&value)?;
    if !allowed.contains(&text.as_str()) {
        return Err(interp.range_error(format!("{text:?} is not a valid {name}")));
    }
    Ok(Some(text))
}

/// §13.2.2 `Intl.ListFormat.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, has_list_data)
}

/// Whether this build has list data for a tag.
///
/// Extensions do not decide support (`-u-nu-arab` changes nothing about a list), so the test
/// is on the base name — the same rule the other `supportedLocalesOf` implementations use.
fn has_list_data(tag: &str) -> bool {
    let base = canonical_locale(tag);
    let language = base.split('-').next().unwrap_or(&base).to_string();
    quickjs_intl::intl::number::is_supported_locale(&base)
        || quickjs_intl::intl::number::is_supported_locale(&language)
}

/// Pull the instance's slots out of `this`.
fn this_list_format(
    interp: &mut Interp<'_>,
    this: &Value,
) -> JsResult<(String, ListType, ListStyle)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.ListFormat"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.ListFormat"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.ListFormat"));
    };
    let text = |name: &str| match bag.own_property(name).and_then(|p| p.value) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    };
    let type_ = text("type")
        .as_deref()
        .and_then(ListType::from_str)
        .unwrap_or(ListType::Conjunction);
    let style = text("style")
        .as_deref()
        .and_then(ListStyle::from_str)
        .unwrap_or(ListStyle::Long);
    Ok((locale.to_js_string(), type_, style))
}

/// §13.5.1 `StringListFromIterable`.
///
/// Every step is observable, which is why this is a hand-written loop rather than a
/// `collect`:
///
/// * `undefined` (and *only* `undefined`) is the empty list — `format(undefined)` must not
///   throw, while `format(null)` must (`iterable-undefined.js`).
/// * A non-string element is a `TypeError` **after** `IteratorClose`, and the close happens
///   before the error surfaces (`iterable-invalid.js` counts the steps and
///   `iterable-iteratorclose.js` asserts `return` was called).
/// * An error from `next` propagates without closing (`iterable-iteratorstep-throw.js`).
fn string_list_from_iterable(interp: &mut Interp<'_>, iterable: &Value) -> JsResult<Vec<String>> {
    if matches!(iterable, Value::Undefined) {
        return Ok(Vec::new());
    }
    let iterator = interp.get_iterator(iterable)?;
    let mut list = Vec::new();
    loop {
        let (value, done) = interp.iterator_step(&iterator)?;
        if done {
            return Ok(list);
        }
        let Value::String(text) = &value else {
            // §13.5.1 step 5.b.ii: `IteratorClose` first, and the *original* `TypeError`
            // is what surfaces — `return` answering something odd must not replace it.
            let _ = close_iterator(interp, &iterator);
            return Err(interp.type_error("iterable yielded a non-string value"));
        };
        list.push(text.to_string_lossy().into_owned());
    }
}

/// §7.4.6 `IteratorClose` where an error is already propagating.
fn close_iterator(interp: &mut Interp<'_>, iterator: &Iterator) -> JsResult<()> {
    let method = interp.read_field(&iterator.object, "return")?;
    if matches!(method, Value::Undefined | Value::Null) {
        return Ok(());
    }
    if !matches!(&method, Value::Object(object) if object.is_callable()) {
        return Err(interp.type_error("iterator return is not a function"));
    }
    interp.call_value(method, iterator.object.clone(), Vec::new())?;
    Ok(())
}

/// §13.3.3 `Intl.ListFormat.prototype.format`.
fn format(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, type_, style) = this_list_format(interp, &this)?;
    let list = string_list_from_iterable(interp, &arg(args, 0))?;
    let text = quickjs_intl::intl::list::format_to_string(&locale, type_, style, &list);
    interp.box_alloc(interp.try_string(text))
}

/// §13.3.4 `Intl.ListFormat.prototype.formatToParts`.
fn format_to_parts(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, type_, style) = this_list_format(interp, &this)?;
    let list = string_list_from_iterable(interp, &arg(args, 0))?;
    let parts = quickjs_intl::intl::list::format(&locale, type_, style, &list);
    let mut elements: Vec<Value> = Vec::new();
    for part in parts {
        {
            let object =
                interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
            object.define(
                "type",
                Property::with_attributes(
                    interp.box_alloc(interp.try_string(if part.element {
                        "element"
                    } else {
                        "literal"
                    }))?,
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
            elements.push(Value::Object(object));
        }
    }
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(elements))?,
    ))
}

/// §13.3.5 `Intl.ListFormat.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, type_, style) = this_list_format(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    // §13.3.5's table, in order (`resolvedOptions/order.js`), every key
    // `{writable: true, enumerable: true, configurable: true}`.
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    put("locale", interp.box_alloc(interp.try_string(locale))?);
    put("type", interp.box_alloc(interp.try_string(type_.as_str()))?);
    put(
        "style",
        interp.box_alloc(interp.try_string(style.as_str()))?,
    );
    Ok(Value::Object(resolved))
}
