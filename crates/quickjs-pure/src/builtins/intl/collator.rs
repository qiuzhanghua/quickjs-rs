//! `Intl.Collator` — ECMA-402 §10.
//!
//! The comparison itself is ICU4X's (`quickjs_intl::intl::collator`); this module is the
//! JavaScript surface: the option bag in the spec's read order, `ResolveLocale` over the
//! three relevant extension keys (`co`, `kf`, `kn`), and the bound `compare` function.
//!
//! # `Intl.Collator` ignores its `this`, unlike `NumberFormat`
//!
//! §10.1.1 is the one `Intl` constructor that takes no notice of a receiver: called as a
//! function it still creates a **new** object, and `Intl.Collator.call(someCollator)` answers
//! a different collator rather than chaining onto the receiver the way
//! `ChainNumberFormat`/`ChainDateTimeFormat` do. `Collator/this-value-ignored.js` and
//! `DateTimeFormat/this-value-ignored.js` both walk every `Intl` constructor and assert
//! exactly that, which is why the only thing the constructor does with `new.target` is
//! choose the prototype.
//!
//! # `resolvedOptions().ignorePunctuation` comes from the locale
//!
//! `ignorePunctuation` looks like a plain `false`-defaulted boolean and is not one: the
//! spec falls back to the locale's own answer, and `th`'s collation shifts punctuation by
//! default. `resolvedOptions/ignorePunctuation-default.js` pins `en`/`th`/`ja` → `false`/
//! `true`/`false`, and `compare/ignorePunctuation.js` requires `compare("", " ")` to agree
//! with whatever `resolvedOptions` said — so the default is read from
//! [`locale_ignore_punctuation`] once, at construction, and stored.

use js_gc::Gc;
use quickjs_intl::intl::collator::{
    CaseFirst, CollatorKey, Sensitivity, canonical_collation, has_collation_data,
    locale_case_first, locale_ignore_punctuation,
};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The internal slot holding the resolved locale tag (`"de-u-co-phonebk"`).
const SLOT_LOCALE: &str = "_collator_locale";
/// The internal slot holding the resolved options as a plain object.
const SLOT_OPTIONS: &str = "_collator_options";
/// `[[BoundCompare]]` — §10.3.3 steps 2–4 cache the bound function on the instance, so
/// `c.compare === c.compare` is observable.
const SLOT_COMPARE: &str = "_collator_compare";

/// Install `Intl.Collator` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.collator_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("Collator", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // §10.3.3: `compare` is an accessor answering a bound function, exactly like
    // `NumberFormat`'s `format` — `compare/prop-desc.js` asserts the accessor shape and
    // `compare/name.js` that the getter is called `"get compare"`.
    let compare_getter = interp.new_native("get compare", 0, compare_getter);
    proto.define(
        "compare",
        Property::accessor_with(Some(Value::Object(compare_getter)), None, false),
    );

    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    crate::builtins::install_tag(&proto, "Intl.Collator", interp);
    intl.define(
        "Collator",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §10.3.3's `get compare`.
fn compare_getter(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    this_collator(interp, &this)?;
    // §10.3.3 step 3: the bound function is cached on the instance.
    if let Value::Object(object) = &this
        && let Some(bound) = interp.internal_get(object, SLOT_COMPARE)
    {
        return Ok(bound);
    }
    let target = interp.box_alloc(interp.try_new_native("", 2, compare_call))?;
    let bound = interp.new_bound(Value::Object(target), this.clone(), Vec::new())?;
    // `compare/compare-function-{length,name}.js`: `length` is 2, `name` is `""`, and
    // `compare-function-property-order.js` asserts `length` is defined before `name`.
    bound.define("length", Property::configurable_only(Value::Int(2)));
    bound.define(
        "name",
        Property::configurable_only(interp.box_alloc(interp.try_string(""))?),
    );
    if let Value::Object(object) = &this {
        interp.internal_set(object, SLOT_COMPARE, Value::Object(bound.clone()));
    }
    Ok(Value::Object(bound))
}

/// §10.3.4's `CollatorCompare`: `ToString` both arguments, then `CompareStrings`.
fn compare_call(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = this_collator(interp, &this)?;
    let left = interp.to_string_strict(&arg(args, 0))?;
    let right = interp.to_string_strict(&arg(args, 1))?;
    Ok(Value::Int(
        collator_key(&locale, &bag).compare(&left, &right),
    ))
}

fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // Extensions do not decide support (`-u-co-invalid` is still `en`), so the test is on
    // the base name — the same rule `NumberFormat.supportedLocalesOf` uses.
    super::filter_locales(interp, args, |tag| {
        let base = split_extensions(tag).0;
        quickjs_intl::intl::number::is_supported_locale(&base)
    })
}

/// §10.1.1 — the constructor, called with or without `new`.
///
/// The receiver is ignored entirely (see the module docs); only `new.target` matters, and
/// only for the prototype, so `class MyCollator extends Intl.Collator` produces an instance
/// of the subclass (`subclassing.js`).
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.collator_proto.clone();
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

/// Read the whole options bag in §10.1.2's order and resolve the locale and every slot.
///
/// The reads happen inline rather than through a name table because each one converts
/// differently (`usage`/`caseFirst`/`sensitivity` are `GetOption`, `numeric` and
/// `ignorePunctuation` are booleans, `collation` is a string with a grammar) and the order has
/// to be the spec's: `constructor-options-throwing-getters.js` plants a throwing getter on
/// each name in turn, and the ones after it must never be read.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, Gc<JsObject>)> {
    // §10.1.2 step 2: `CanonicalizeLocaleList` runs before the options bag is touched.
    let requested = canonicalize_locale_list(interp, locales)?;
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => Some(interp.object_from(&options)?),
    };
    let bag = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;

    // `GetOption` in the spec's order.
    let usage = if enum_option(interp, &holder, "usage", &["sort", "search"])?.as_deref()
        == Some("search")
    {
        "search"
    } else {
        "sort"
    };
    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    // §10.1.2 step 5: a `collation` that is not a well-formed Unicode collation identifier is
    // a `RangeError`, and it is checked before any locale resolution
    // (`test-option-collation-invalid.js`).
    let collation_option = match string_option(interp, &holder, "collation")? {
        Some(raw) => match canonical_collation(&raw) {
            Some(name) => Some(name),
            None => {
                return Err(interp.range_error(format!("invalid collation {raw:?}")));
            }
        },
        None => None,
    };
    let numeric_option = boolean_option(interp, &holder, "numeric")?;
    let case_first_option =
        enum_option(interp, &holder, "caseFirst", &["upper", "lower", "false"])?;
    let sensitivity_option = enum_option(
        interp,
        &holder,
        "sensitivity",
        &["base", "accent", "case", "variant"],
    )?;
    let ignore_option = boolean_option(interp, &holder, "ignorePunctuation")?;

    let resolved = resolve_locale(
        &requested,
        usage,
        collation_option,
        numeric_option,
        case_first_option,
        sensitivity_option,
        ignore_option,
    );

    // §10.3.4's order: `locale` comes from the slot, the rest from this bag in the order
    // `resolvedOptions/order.js` asserts.
    let put = |name: &str, value: Value| {
        bag.define(name, Property::with_attributes(value, true, true));
    };
    put(
        "usage",
        interp.box_alloc(interp.try_string(resolved.usage))?,
    );
    put(
        "sensitivity",
        interp.box_alloc(interp.try_string(resolved.sensitivity.as_str()))?,
    );
    put(
        "ignorePunctuation",
        Value::Bool(resolved.ignore_punctuation),
    );
    put(
        "collation",
        interp.box_alloc(interp.try_string(resolved.collation))?,
    );
    put("numeric", Value::Bool(resolved.numeric));
    put(
        "caseFirst",
        interp.box_alloc(interp.try_string(resolved.case_first.as_str()))?,
    );
    Ok((resolved.tag, bag))
}

/// The resolved slot set, before it is written onto the instance.
struct Resolved {
    tag: String,
    usage: &'static str,
    sensitivity: Sensitivity,
    ignore_punctuation: bool,
    collation: String,
    numeric: bool,
    case_first: CaseFirst,
}

/// `ResolveLocale(%Collator%, …)` — §10.2.3 over `[[RelevantExtensionKeys]]` «"co", "kf", "kn"».
///
/// The shape of the rule is the same for all three keys, and it is worth stating once because
/// `resolved-{collation,numeric,case-first}-unicode-extensions-and-options.js` pin it case by
/// case:
///
/// * An option that is present but *unsupported* does not win; the tag's supported value does
///   (`{locale: "de-u-co-phonebk", collation: "pinyin"}` keeps `phonebk`).
/// * An option that a locale supports beats the tag (`{collation: "eor"}` → `eor`), and then
///   the tag's value is **dropped from the resolved locale**, because the locale no longer
///   says what was asked for.
/// * A tag value is kept in the resolved locale only when it is supported *and* it is the
///   value that won.
fn resolve_locale(
    requested: &[String],
    usage: &'static str,
    collation_option: Option<String>,
    numeric_option: Option<bool>,
    case_first_option: Option<String>,
    sensitivity_option: Option<String>,
    ignore_option: Option<bool>,
) -> Resolved {
    let base = requested.first().map(String::as_str).unwrap_or("en-US");
    let (base_name, keywords) = split_extensions(base);
    let keyword = |key: &str| {
        keywords
            .iter()
            .find(|(k, _)| k == key)
            // A bare keyword (`-u-kn`) means "true", which is what ICU4X's own parser
            // reports and what `missing-unicode-ext-value-defaults-to-true.js` requires.
            .map(|(_, value)| {
                if value.is_empty() {
                    "true".to_string()
                } else {
                    value.clone()
                }
            })
    };

    // -- `co` ------------------------------------------------------------------
    // A tag value is supported only when this build has collation *data* for it in this
    // locale: `de`+`phonebk` yes, `en`+`phonebk` no.
    let tag_co = keyword("co")
        .and_then(|value| canonical_collation(&value))
        .filter(|name| has_collation_data(&base_name, name));
    let option_co = collation_option.filter(|name| has_collation_data(&base_name, name));
    let keep_co = keep_extension(&option_co, &tag_co);
    let resolved_co = option_co.clone().or_else(|| tag_co.clone());

    // -- `kn` ------------------------------------------------------------------
    let tag_kn = keyword("kn").filter(|value| value == "true" || value == "false");
    let option_kn = numeric_option.map(|flag| if flag { "true" } else { "false" }.to_string());
    let keep_kn = keep_extension(&option_kn, &tag_kn);
    let numeric = option_kn
        .as_deref()
        .or(tag_kn.as_deref())
        .is_some_and(|value| value == "true");

    // -- `kf` ------------------------------------------------------------------
    let tag_kf =
        keyword("kf").filter(|value| matches!(value.as_str(), "upper" | "lower" | "false"));
    let keep_kf = keep_extension(&case_first_option, &tag_kf);
    let case_first = case_first_option
        .as_deref()
        .or(tag_kf.as_deref())
        .and_then(CaseFirst::from_str)
        // Neither the option nor the tag said anything, so the locale's own data decides:
        // `da` and `mt` sort upper case first.
        .unwrap_or_else(|| locale_case_first(&base_name));

    // -- the resolved tag ------------------------------------------------------
    // BCP 47 sorts the keywords, and the order here is `co`, `kf`, `kn`. `-u-kn-true` is
    // written bare, which is how the canonicalizer spells a `"true"` keyword.
    let mut parts: Vec<String> = Vec::new();
    if keep_co && let Some(name) = &resolved_co {
        parts.push(format!("co-{name}"));
    }
    if keep_kf && let Some(name) = &tag_kf {
        parts.push(format!("kf-{name}"));
    }
    if keep_kn && let Some(value) = &tag_kn {
        parts.push(if value == "true" {
            "kn".to_string()
        } else {
            format!("kn-{value}")
        });
    }
    let raw = if parts.is_empty() {
        base_name.clone()
    } else {
        format!("{base_name}-u-{}", parts.join("-"))
    };
    let tag = raw
        .parse::<quickjs_intl::intl::locale::LocaleId>()
        .map_or(raw, |id| id.as_str().to_string());

    Resolved {
        tag: tag.clone(),
        usage,
        sensitivity: sensitivity_option
            .as_deref()
            .and_then(Sensitivity::from_str)
            .unwrap_or(Sensitivity::Variant),
        // §10.1.2's fallback for `ignorePunctuation` is the locale's own answer, not
        // `false` — `th` shifts punctuation by default.
        ignore_punctuation: ignore_option.unwrap_or_else(|| locale_ignore_punctuation(&tag)),
        collation: resolved_co.unwrap_or_else(|| "default".to_string()),
        numeric,
        case_first,
    }
}

/// Whether a tag's extension value survives into the resolved locale and the `usage` slot.
///
/// The two halves are deliberately one function so the tag and the slot cannot disagree:
/// the extension is kept only when the tag supplied the winning value.
fn keep_extension(option: &Option<String>, tag: &Option<String>) -> bool {
    match (option, tag) {
        (Some(option), Some(tag)) => option == tag,
        (Some(_), None) => false,
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

/// Split a canonical tag into its base name and `-u-` keywords.
fn split_extensions(tag: &str) -> (String, Vec<(String, String)>) {
    let Ok(id) = tag.parse::<quickjs_intl::intl::locale::LocaleId>() else {
        return (tag.to_string(), Vec::new());
    };
    (id.base_name().to_string(), id.keywords())
}

/// `Get(options, name)`, answering `undefined` when the bag was omitted entirely.
///
/// Reading nothing at all when `options` is absent is what makes
/// `default-options-object-prototype.js` pass: a poisoned `Object.prototype.sensitivity` must
/// not be found, and the surest way not to find it is not to look.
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

/// `ToString(Get(options, name))`, or `None` when absent.
fn string_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Option<String>> {
    let value = option_value(interp, holder, name)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    Ok(Some(interp.to_string_strict(&value)?))
}

/// `Boolean(Get(options, name))`, or `None` when absent.
fn boolean_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
) -> JsResult<Option<bool>> {
    let value = option_value(interp, holder, name)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    Ok(Some(value.to_boolean()))
}

/// `GetOption(options, name, "string", allowed, undefined)`.
fn enum_option(
    interp: &mut Interp<'_>,
    holder: &Option<Gc<JsObject>>,
    name: &str,
    allowed: &[&str],
) -> JsResult<Option<String>> {
    // The read has to happen for `constructor-options-throwing-getters.js` even when the
    // value turns out to be `undefined`.
    let Some(text) = string_option(interp, holder, name)? else {
        return Ok(None);
    };
    if !allowed.contains(&text.as_str()) {
        return Err(interp.range_error(format!("{text:?} is not a valid {name}")));
    }
    Ok(Some(text))
}

/// Pull the instance's slots out of `this`.
fn this_collator(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Gc<JsObject>)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.Collator"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.Collator"));
    };
    let Some(Value::Object(bag)) = interp.internal_get(object, SLOT_OPTIONS) else {
        return Err(interp.type_error("not an Intl.Collator"));
    };
    Ok((locale.to_js_string(), bag))
}

/// Rebuild the ordering key from the two slots.
/// `String.prototype.localeCompare`'s compare, through this module's own option reading.
pub fn locale_compare(
    interp: &mut Interp<'_>,
    left: &str,
    right: &str,
    locales: Value,
    options: Value,
) -> JsResult<i32> {
    let (locale, bag) = read_options(interp, locales, options)?;
    Ok(collator_key(&locale, &bag).compare(left, right))
}

fn collator_key(locale: &str, bag: &Gc<JsObject>) -> CollatorKey {
    let text = |name: &str| match bag.own_property(name).and_then(|property| property.value) {
        Some(Value::String(text)) => Some(text.to_string_lossy().into_owned()),
        _ => None,
    };
    let flag = |name: &str| {
        bag.own_property(name)
            .and_then(|property| property.value)
            .is_some_and(|value| value.to_boolean())
    };
    CollatorKey {
        locale: locale.to_string(),
        collation: text("collation").filter(|name| name != "default"),
        numeric: flag("numeric"),
        // `caseFirst` defaults to `"false"` for every locale outside `da`/`mt`, and the slot
        // already holds the *resolved* value, so an unparsable one is a bug rather than an
        // absent option.
        case_first: text("caseFirst")
            .as_deref()
            .and_then(CaseFirst::from_str)
            .unwrap_or(CaseFirst::False),
        sensitivity: text("sensitivity")
            .as_deref()
            .and_then(Sensitivity::from_str)
            .unwrap_or(Sensitivity::Variant),
        ignore_punctuation: flag("ignorePunctuation"),
        search: text("usage").as_deref() == Some("search"),
    }
}

/// §10.3.5 `Intl.Collator.prototype.resolvedOptions`.
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, bag) = this_collator(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    // `resolvedOptions/basic.js` asserts `{writable: true, enumerable: true, configurable:
    // true}` on every key and that a fresh object comes back each call.
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    put("locale", interp.box_alloc(interp.try_string(locale))?);
    for name in [
        "usage",
        "sensitivity",
        "ignorePunctuation",
        "collation",
        "numeric",
        "caseFirst",
    ] {
        let value = bag
            .own_property(name)
            .and_then(|property| property.value)
            .unwrap_or(Value::Undefined);
        put(name, value);
    }
    Ok(Value::Object(resolved))
}
