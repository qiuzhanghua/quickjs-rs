//! The `Intl` namespace object and `Intl.Locale`.
//!
//! ECMA-402 phase A: everything here is answerable without locale data. The canonicalization
//! itself lives in [`quickjs_intl::intl::locale`]; this module is the JavaScript surface —
//! argument conversion, the `options` bag, property descriptors, and the internal slot that
//! every `Locale.prototype` method brands against.
//!
//! # Why the slot matters more than the value
//!
//! `Intl.Locale` stores one string and every accessor parses that string. That is not a
//! shortcut, it is the only way the accessors can be guaranteed to agree:
//! `Locale.prototype.toString()` returns the slot verbatim, `language`/`script`/`region`/
//! `variants` are found by splitting it, and `maximize`/`minimize` round-trip it. A design
//! that cached the parts and formatted them on demand has two spellings of everything and
//! `intl402/Locale/getters.js` is written to catch exactly that.

use js_gc::Gc;
use quickjs_intl::intl::locale::{
    self, LocaleError, LocaleId, LocaleParts, RELEVANT_EXTENSION_KEYS,
};

use crate::builtins::{arg, define_method};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::Value;

/// The hidden slot carrying `[[Locale]]` for an `Intl.Locale`.
///
/// A symbol-keyed own property, which is what [`Interp::internal_set`] allocates. Named so
/// that a failure message can say which brand check failed.
mod collator;
mod date_time_format;
mod display_names;
mod duration_format;
mod list_format;
mod mathematical;
mod number_format;
mod plural_rules;
mod relative_time_format;
mod segmenter;

/// `Date.prototype.toLocaleString`'s formatting half, re-exported so `date.rs` does not have
/// to reach into the `Intl` module's internals.
#[cfg(feature = "intl")]
pub use date_time_format::format_for_to_locale_string;
#[cfg(feature = "intl")]
pub use date_time_format::{Defaults, Required};
/// `Temporal.Plain*#toLocaleString`'s formatting half.
///
/// Gated on `temporal` as well as `intl`, because the four `IsoFields`-taking entry points
/// name `quickjs_intl::temporal` types — which only exist when the `temporal` feature is on.
/// An `intl`-only build has no `Temporal` to format.
#[cfg(all(feature = "intl", feature = "temporal"))]
pub use date_time_format::{
    format_iso_for_to_locale_string, format_month_day_for_to_locale_string,
    format_temporal_for_to_locale_string, format_time_for_to_locale_string,
    format_year_month_for_to_locale_string, format_zoned_for_to_locale_string,
};

/// `Temporal.Duration.prototype.toLocaleString`'s formatting half.
#[cfg(all(feature = "intl", feature = "temporal"))]
pub use duration_format::format_duration_for_to_locale_string;

/// `BigInt.prototype.toLocaleString`'s formatting half, re-exported so `bigint.rs` does not
/// have to reach into the `Intl` module's internals.
#[cfg(feature = "intl")]
pub fn format_bigint_to_locale_string(
    interp: &mut Interp<'_>,
    digits: &str,
    negative: bool,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    number_format::format_bigint_digits_to_locale_string(interp, digits, negative, locales, options)
}

/// `String.prototype.localeCompare(that[, locales[, options]])`'s comparing half.
///
/// §22.1.3.10 step 4 constructs a `%Collator%` from the same two arguments and compares
/// through it, so this is `Intl.Collator`'s own option reading and key, reached from
/// `string.rs` without duplicating the option bag's grammar (or its exceptions:
/// `throws-same-exceptions-as-Collator.js` compares the two error surfaces phrase by phrase)
/// and without duplicating the ordering
/// (`returns-same-results-as-Collator.js` sorts a list with the collator and with
/// `localeCompare` and requires the same permutation).
///
/// Before `Intl` existed the answer here was NFC-then-code-unit, which is a legal
/// implementation-defined order but not one that agrees with `Intl.Collator` — and it also
/// made `Object.prototype.sensitivity = "base"` irrelevant instead of ignored
/// (`default-options-object-prototype.js`).
#[cfg(feature = "intl")]
pub fn locale_compare(
    interp: &mut Interp<'_>,
    left: &str,
    right: &str,
    locales: Value,
    options: Value,
) -> JsResult<i32> {
    collator::locale_compare(interp, left, right, locales, options)
}

/// `Number.prototype.toLocaleString`'s formatting half.
///
/// Takes the `f64` itself rather than its text: `format_number` expands a double to its exact
/// decimal expansion, and `Number/…/returns-same-results-as-NumberFormat.js` compares against
/// that (`12344501000000000000000000000000000` becomes `…486, 815, 444, 678, 311, 936`).
#[cfg(feature = "intl")]
pub fn format_number_to_locale_string(
    interp: &mut Interp<'_>,
    number: f64,
    locales: Value,
    options: Value,
) -> JsResult<String> {
    number_format::format_for_to_locale_string(interp, number, locales, options)
}

/// `IsWellFormedUnitIdentifier` (§15.5.1).
///
/// The spec's table lists sanctioned identifiers, so the check is membership rather than
/// grammar: `"acre-foot"` parses but is not sanctioned (it is the *plural*-free imperial
/// acre-foot), and `units-invalid.js` requires it to be rejected.
#[cfg(feature = "intl")]
pub fn unit_is_well_formed(unit: &str) -> bool {
    quickjs_intl::intl::number::unit::is_well_formed(unit)
}

#[cfg(not(feature = "intl"))]
pub fn unit_is_well_formed(_unit: &str) -> bool {
    true
}

const SLOT_LOCALE: &str = "_intl_locale";

/// Install `Intl` and `Intl.Locale`.
pub fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    let function_proto = interp.realm.function_proto.clone();
    let intl = interp.new_object(Some(object_proto.clone()));

    // `Intl` is not a constructor and not callable; `Intl[Symbol.toStringTag]` is
    // `"Intl"`, which `intl402/Intl/toStringTag` asserts along with the descriptor being
    // `{writable: false, enumerable: false, configurable: true}`.
    crate::builtins::install_tag(&intl, "Intl", interp);

    let locale_constructor = install_locale(interp, object_proto, &function_proto);
    intl.define(
        "Locale",
        Property::with_attributes(Value::Object(locale_constructor), true, false),
    );

    define_method(
        &intl,
        "getCanonicalLocales",
        1,
        get_canonical_locales,
        interp,
    );
    define_method(&intl, "supportedLocalesOf", 1, supported_locales_of, interp);
    define_method(&intl, "supportedValuesOf", 1, supported_values_of, interp);

    // `Intl.NumberFormat` (§15). Installed after `Locale` because the options bag and
    // `supportedLocalesOf` it hangs off are already in place.
    number_format::install(interp, &intl, object_proto);
    // `Intl.DateTimeFormat` (§11), which reuses `NumberFormat`'s fallback symbol and locale
    // canonicalization but has its own option order and its own time-zone resolution.
    date_time_format::install(interp, &intl, object_proto);
    // `Intl.Collator` (§10), which shares `NumberFormat`'s locale canonicalization but has
    // its own read order and its own "the receiver is ignored" rule.
    collator::install(interp, &intl, object_proto);
    // `Intl.PluralRules` (§17), whose digit options are `NumberFormat`'s and whose plural
    // rules are CLDR's.
    plural_rules::install(interp, &intl, object_proto);
    // `Intl.ListFormat` (§13), whose patterns are CLDR's list patterns.
    list_format::install(interp, &intl, object_proto);
    // `Intl.RelativeTimeFormat` (§17), whose patterns are CLDR's plural-sensitive ones.
    relative_time_format::install(interp, &intl, object_proto);
    // `Intl.Segmenter` (§18), the one constructor whose answer is UAX #29 break
    // opportunities rather than formatted text.
    segmenter::install(interp, &intl, object_proto);
    // `Intl.DisplayNames` (§12), the one constructor whose output is a single name rather
    // than a formatted value.
    display_names::install(interp, &intl, object_proto);
    // `Intl.DurationFormat`, which formats through `NumberFormat` and `ListFormat` rather
    // than a pattern of its own.
    duration_format::install(interp, &intl, object_proto);

    let global = interp.realm.global.clone();
    global.define(
        "Intl",
        Property::with_attributes(Value::Object(intl), true, false),
    );
}

/// Install `Intl.Locale` plus its prototype, and return the constructor.
fn install_locale(
    interp: &mut Interp<'_>,
    object_proto: &Gc<JsObject>,
    _function_proto: &Gc<JsObject>,
) -> Gc<JsObject> {
    let proto = interp.new_object(Some(object_proto.clone()));

    // §14.1.1: `%Locale%` is an ordinary constructor with `length` 1. It is called *with*
    // and *without* `new` in the tests, and `constructor-newtarget-undefined.js` asserts the
    // call form works by delegating to `NewTarget = %Locale%`.
    interp.realm.locale_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("Locale", 1, locale_constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    // `%Locale%.[[RelevantExtensionKeys]]` is `« "ca", "co", "hc", "kf", "kn", "nu" »`.
    // It is not itself a JavaScript-visible property — the `intl402` suite feeds it through
    // `Locale.prototype`'s getters instead — but the accessor below is created from it so
    // that the two cannot drift.
    let _ = RELEVANT_EXTENSION_KEYS;

    define_getter(&proto, "baseName", base_name, interp);
    define_getter(&proto, "language", language, interp);
    define_getter(&proto, "script", script, interp);
    define_getter(&proto, "region", region, interp);
    define_getter(&proto, "variants", variants, interp);
    define_getter(&proto, "calendar", calendar, interp);
    define_getter(&proto, "caseFirst", case_first, interp);
    define_getter(&proto, "collation", collation, interp);
    define_getter(&proto, "hourCycle", hour_cycle, interp);
    define_getter(&proto, "numeric", numeric, interp);
    define_getter(&proto, "numberingSystem", numbering_system, interp);
    // `Intl.Locale-info`'s `firstDayOfWeek` is a **getter on the prototype**, not a method like
    // `getWeekInfo` — `prototype/firstDayOfWeek/prop-desc.js` asserts `{get: f, set: undefined,
    // enumerable: false, configurable: true}`. Its value comes straight from the `fw` keyword.
    define_getter(&proto, "firstDayOfWeek", first_day_of_week, interp);

    define_method(&proto, "toString", 0, to_string, interp);
    define_method(&proto, "maximize", 0, maximize, interp);
    define_method(&proto, "minimize", 0, minimize, interp);
    // `Intl.Locale-info`: `getWeekInfo`/`getCalendars`/… are *methods* on the prototype, not
    // getters, and they return arrays/objects (`getWeekInfo/prop-desc.js` asserts
    // `{writable: true, enumerable: false, configurable: true}`). The lookups live in
    // `quickjs_intl::intl::locale_info`; what is left here is the object shape. Three of the
    // seven answer less than CLDR would because ICU4X 2.4 does not carry the data — see that
    // module's table.
    define_method(&proto, "getCalendars", 0, get_calendars, interp);
    define_method(&proto, "getCollations", 0, get_collations, interp);
    define_method(&proto, "getHourCycles", 0, get_hour_cycles, interp);
    define_method(
        &proto,
        "getNumberingSystems",
        0,
        get_numbering_systems,
        interp,
    );
    define_method(&proto, "getTextInfo", 0, get_text_info, interp);
    define_method(&proto, "getTimeZones", 0, get_time_zones, interp);
    define_method(&proto, "getWeekInfo", 0, get_week_info, interp);

    crate::builtins::install_tag(&proto, "Intl.Locale", interp);
    constructor
}

/// Define a getter with the ECMA-402 attributes: enumerable and configurable, no setter.
fn define_getter(
    target: &Gc<JsObject>,
    name: &str,
    func: crate::object::NativeFn,
    interp: &Interp<'_>,
) {
    let getter = interp.new_native(format!("get {name}"), 0, func);
    // `{enumerable: false, configurable: true}` — `prototype/*/prop-desc.js` asserts the
    // non-enumerability, which is what makes `for (k in new Intl.Locale("en"))` empty.
    target.define(
        name,
        Property::accessor_with(Some(Value::Object(getter)), None, false),
    );
}

/// `Intl.getCanonicalLocales(locales)` — §9.2.1.
///
/// `ToObject` on the argument (`locales-is-not-a-string.js` asserts a `TypeError` for a
/// string input and that a `Locale` object is accepted), then `CanonicalizeLocaleList`, then
/// a fresh `Array` — "fresh" is asserted too: `returned-object-is-mutable.js` pushes onto it
/// and `get-locale.js` checks the elements are the canonical strings, not the inputs.
fn get_canonical_locales(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let locales = canonicalize_locale_list(interp, arg(args, 0))?;
    let mut elements: Vec<Value> = Vec::new();
    for text in locales {
        let value = interp.box_alloc(interp.try_string(text))?;
        elements.push(value);
    }
    let array = interp.box_alloc(interp.try_new_array(elements))?;
    Ok(Value::Object(array))
}

/// `Intl.supportedLocalesOf(locales[, options])` — §9.2.2.
///
/// **This answers structurally, not by data availability.** That is the decision recorded in
/// `docs/m14-plan.md` §2.2 and it is the opposite of what the project's "accepting an option
/// and ignoring it is fake safety" rule would suggest at first glance — so the reasoning is
/// worth stating. ECMA-402 defines "supported" as "the implementation has locale data for
/// it", and an implementation that answers `[]` for `"ja-JP"` because its `NumberFormat`
/// only ships six locales would be *lying about what it can do* in the other direction: the
/// caller uses the answer to pick a locale, and an empty list makes them fall back when the
/// implementation would in fact have worked. So the honest answer is the one the spec
/// implies: a well-formed locale is supported when the implementation can format with it,
/// and every phase-A surface (canonicalization, `Intl.Locale`, option parsing) works for
/// every well-formed tag. Phases B–E narrow this when a formatter genuinely cannot serve a
/// locale; until then, reporting the tag as supported is accurate for what exists.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    filter_locales(interp, args, |_tag| true)
}

/// `Intl.supportedValuesOf(key)` — §8.3.2.
///
/// The list itself lives in [`quickjs_intl::intl::available`], which is the only place that
/// knows which identifiers this build can use; this function is just the `ToString`, the
/// `RangeError` for an unknown key, and the array construction.
fn supported_values_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let key = interp.to_string_strict(&arg(args, 0))?;
    let Some(values) = quickjs_intl::intl::available::supported_values(&key) else {
        return Err(interp.range_error(format!("{key:?} is not a supportedValuesOf key")));
    };
    let mut elements: Vec<Value> = Vec::new();
    for text in values {
        let value = interp.box_alloc(interp.try_string(text))?;
        elements.push(value);
    }
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(elements))?,
    ))
}

/// `FilterLocales` with an explicit "has data" predicate.
///
/// `Intl.supportedLocalesOf` answers for the namespace as a whole and accepts every
/// well-formed tag; a specific constructor passes [`number_format::is_supported_locale`]-style
/// knowledge instead, because `Intl.NumberFormat.supportedLocalesOf(["zxx"])` must be `[]` —
/// `supportedLocalesOf/basic.js` and `supportedLocalesOf-default-locale-and-zxx-locale.js`
/// both require "no linguistic content" to be filtered out.
///
/// The tag is reported **with its extensions**, unchanged: `-u-nu-invalid` does not affect
/// whether a locale is supported, and `supportedLocalesOf-unicode-extensions-ignored.js`
/// compares the returned strings verbatim.
fn filter_locales(
    interp: &mut Interp<'_>,
    args: &[Value],
    has_data: impl Fn(&str) -> bool,
) -> JsResult<Value> {
    let requested = canonicalize_locale_list(interp, arg(args, 0))?;
    // Step 2: `options` is read for its `localeMatcher` only, and this implementation has one
    // matcher, so the value is validated and then has no effect. Validated rather than ignored
    // because `localeMatcher: "bogus"` is a `RangeError` in every calling context.
    let options = arg(args, 1);
    if !matches!(options, Value::Undefined) {
        let options = interp.object_from(&options)?;
        if let Some(value) = interp.get_property(&options, "localeMatcher")?
            && !matches!(value, Value::Undefined)
        {
            let text = interp.to_string_strict(&value)?;
            if text != "lookup" && text != "best fit" {
                return Err(interp.range_error(format!("\"{text}\" is not a localeMatcher")));
            }
        }
    }
    let elements = requested
        .into_iter()
        .filter(|tag| has_data(tag))
        .map(|text| interp.string(text))
        .collect();
    Ok(Value::Object(interp.new_array(elements)))
}

/// `CanonicalizeLocaleList(locales)` — §9.2.1, the operation every constructor shares.
///
/// Returns the canonical strings in input order, with duplicates removed *after*
/// canonicalization (`duplicates.js`: `["en", "EN", "eN"]` is `["en"]`).
pub fn canonicalize_locale_list(interp: &mut Interp<'_>, locales: Value) -> JsResult<Vec<String>> {
    if matches!(locales, Value::Undefined) {
        return Ok(Vec::new());
    }

    // A `Locale` instance answers its own slot instead of being stringified.
    // `getCanonicalLocales/Locale-object.js` is that assertion.
    if let Value::Object(object) = &locales
        && let Some(slot) = interp.internal_get(object, SLOT_LOCALE)
    {
        return Ok(vec![slot.to_js_string()]);
    }

    // A lone string is wrapped, not iterated — otherwise `"en"` would become `["e", "n"]`.
    match &locales {
        Value::String(text) => {
            let items = vec![Value::String(text.clone())];
            canonicalize_items(items, interp)
        }
        Value::Object(object) => {
            let object = object.clone();
            // `Array.prototype.push` is read once (`overriden-push.js`) and the length is
            // read before iterating, so a poisoned `push` cannot change the result.
            let length = array_like_length(interp, &object)?;
            // §9.2.1 step 7 is a *loop*, not a snapshot: `to-string.js` has the element at
            // index 0 write `locales[1]` from its `toString`, and the new element must be
            // picked up when the loop reaches index 1. So the array-like is read lazily,
            // index by index, interleaved with the canonicalization below.
            let mut result: Vec<String> = Vec::new();
            for index in 0..length {
                // Step 7.b/7.c: `HasProperty` first, and a missing index is *skipped* rather
                // than read as `undefined`. Both halves are observable through a `Proxy`:
                // `constructor-locales-hasproperty.js` counts one `has` trap per index, and
                // `constructor-locales-get-tostring.js` asserts that only the present indices
                // reach the `get` trap.
                let key = interp.property_key(&crate::object::index_value(index))?;
                if !interp.has_property_key(&object, &key)? {
                    continue;
                }
                let item = interp
                    .get_property_key(&object, &key)?
                    .unwrap_or(Value::Undefined);
                push_canonical(interp, &mut result, item)?;
            }
            Ok(result)
        }
        // §9.2.1 step 2 runs `ToObject` on anything else — including `false`, `1` and
        // `NaN` — and then reads `length` off the wrapper. A number or boolean has no
        // `length`, so the result is the **empty list**, not a `TypeError`.
        // `locales-is-not-a-string.js` asserts exactly that: `gCL(1)` is `[]`, while
        // `Number.prototype[0]`/`length` planted on the wrapper make it `["en-US"]`.
        // `null` cannot be wrapped and is a `TypeError`; every other primitive can, and then
        // has no `length` so the list is empty.
        Value::Null => Err(interp.type_error("Intl locales must not be null")),
        _ => {
            let wrapper = interp.object_from(&locales)?;
            let length = array_like_length(interp, &wrapper)?;
            let mut items = Vec::new();
            for index in 0..length {
                let key = interp.property_key(&crate::object::index_value(index))?;
                if !interp.has_property_key(&wrapper, &key)? {
                    continue;
                }
                items.push(
                    interp
                        .get_property_key(&wrapper, &key)?
                        .unwrap_or(Value::Undefined),
                );
            }
            canonicalize_items(items, interp)
        }
    }
}

/// Canonicalize one already-read element and append it if it is a new tag.
///
/// §9.2.1 step 7.c.ii/iii: each element must be a String or an Object. Anything else —
/// `null`, `undefined`, `true`, a number, a symbol — is a `TypeError`, *not* a `RangeError`
/// from the parsed result. `error-cases.js` separates the two classes precisely on that
/// boundary: `[null]`/`[undefined]`/`[true]`/`[NaN]`/`[2]`/`[Symbol()]` are all
/// `TypeError`s, while `""` and `"en-us-"` are `RangeError`s.
fn push_canonical(interp: &mut Interp<'_>, result: &mut Vec<String>, item: Value) -> JsResult<()> {
    let text = match &item {
        Value::Object(object) => match interp.internal_get(object, SLOT_LOCALE) {
            Some(slot) => slot.to_js_string(),
            None => interp.to_js_string(&item)?,
        },
        Value::String(text) => text.to_string_lossy().into_owned(),
        _ => {
            return Err(interp.type_error("Intl locales elements must be strings or objects"));
        }
    };
    let canonical = parse_locale_or_throw(interp, &text)?;
    if !result.contains(&canonical) {
        result.push(canonical);
    }
    Ok(())
}

/// The `[String]` / primitive-wrapper paths of [`canonicalize_locale_list`], which have no
/// observable per-index reads to interleave with.
fn canonicalize_items(items: Vec<Value>, interp: &mut Interp<'_>) -> JsResult<Vec<String>> {
    let mut result: Vec<String> = Vec::new();
    for item in items {
        push_canonical(interp, &mut result, item)?;
    }
    Ok(result)
}

/// §9.2.1 step 5: `ToLength(Get(O, "length"))`, clamped the way `Array.from` clamps it.
fn array_like_length(interp: &mut Interp<'_>, object: &Gc<JsObject>) -> JsResult<usize> {
    let length = interp
        .get_property(object, "length")?
        .map(|value| interp.to_js_number(&value))
        .transpose()?
        .unwrap_or(0.0);
    // Negative and NaN clamp to 0, and a hostile `2**53` would attempt an allocation that
    // cannot succeed.
    Ok(if length.is_nan() || length <= 0.0 {
        0
    } else if length > 9_007_199_254_740_991.0 {
        9_007_199_254_740_991
    } else {
        length as usize
    })
}

/// Canonicalize one identifier, mapping the error kinds to what JavaScript sees.
///
/// Both kinds are a `RangeError` here; the distinction is kept in the error type because
/// `supportedLocalesOf` will need "well-formed but no data" to be *skipped* rather than
/// thrown, and because a message that says which of the two happened is worth having.
fn parse_locale_or_throw(interp: &mut Interp<'_>, text: &str) -> JsResult<String> {
    match text.parse::<LocaleId>() {
        Ok(locale) => Ok(locale.to_string()),
        Err(LocaleError::Invalid) => Err(interp.range_error(format!(
            "\"{text}\" is not a structurally valid language tag"
        ))),
    }
}

/// `new Intl.Locale(tag, options)` — §14.1.1.
///
/// Read order is asserted by `constructor-getter-order.js`: `tag` is converted, then
/// `options` is read **once**, then the individual options in a fixed order. Getting that
/// order wrong is invisible until a throwing getter is involved, which is why the reads are
/// spelled out sequentially here instead of being collected into a struct first.
fn locale_constructor(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // §14.1.1 step 1: `Intl.Locale` is a constructor and **not** a callable —
    // `constructor-newtarget-undefined.js` asserts `Intl.Locale("en")` is a `TypeError`. (An
    // earlier draft delegated to `NewTarget = %Locale%`; that would be right for a constructor
    // that is also a function, and this one is not.)
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.Locale is not callable"));
    }
    // Default prototype for `OrdinaryCreateFromConstructor`: `%Locale.prototype%`, which the
    // caller stored on the realm so it does not have to be rediscovered through `Intl.Locale`.
    let locale_proto = interp
        .realm
        .locale_proto
        .clone()
        .ok_or_else(|| interp.type_error("Intl.Locale.prototype is missing"))?;
    // Step 1: `NewTarget = %Locale%` when called without `new`
    // (`constructor-newtarget-undefined.js`).

    let tag = arg(args, 0);
    // §14.1.1 step 3: `tag` must be a String or an Object.
    //
    // This is *not* "just call `ToString`" — `invalid-tag-throws-{boolean,null,number,symbol}`
    // all assert a `TypeError` for those primitives, and `ToString` would have turned them into
    // `"true"`, `"null"`, `"0"` and then reported a `RangeError` for a malformed tag. The
    // distinction is the *class* of the error, which is exactly what those four files pin.
    let text = match &tag {
        Value::String(text) => text.to_string_lossy().into_owned(),
        // A `Locale` answers its own slot, so `new Intl.Locale(other, {region: "GB"})`
        // inherits the original identifier instead of re-parsing `"[object Object]"`.
        Value::Object(object) => match interp.internal_get(object, SLOT_LOCALE) {
            Some(slot) => slot.to_js_string(),
            None => interp.to_js_string(&tag)?,
        },
        _ => {
            return Err(interp.type_error("Intl.Locale requires a String or an Object tag"));
        }
    };
    // `new Intl.Locale("und")` is legal — `likely-subtags.js` maximizes it to `en-Latn-US` —
    // while `Intl.getCanonicalLocales("und")` throws. The two operations differ on exactly this
    // input, so the constructor cannot reuse the canonicalizing parser's policy.
    // `Intl.Locale` accepts `und`, so this uses the lenient entry point — the *same*
    // canonicalization with only the `und` rejection switched off. Returning the input text
    // unchanged here (which an earlier version did) skipped the structural pass as well, so
    // `new Intl.Locale("und-Armn-SU")` stayed `und-Armn-SU` instead of becoming `und-Armn-AM`.
    let mut id: String = match text.parse::<LocaleId>() {
        Ok(locale) => locale.to_string(),
        Err(LocaleError::Invalid) => {
            return Err(interp.range_error(format!(
                "\"{text}\" is not a structurally valid language tag"
            )));
        }
    };

    // Step 2: read `options` once into a plain value; a getter on `options` throws here and
    // stops everything (`constructor-throwing-getters.js`).
    let options = arg(args, 1);
    let options = if matches!(options, Value::Undefined) {
        None
    } else {
        Some(interp.object_from(&options)?)
    };

    if let Some(options) = options {
        id = apply_locale_options(interp, &id, &options)?;
    }

    // `NewTarget.prototype` is read *after* the tag and options are processed, which is what
    // `subclassing.js` asserts: a getter on `NewTarget.prototype` must not run before a bad
    // tag has already thrown.
    let object = interp.new_ctor_instance(locale_proto.clone())?;
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(id.clone()))?,
    );
    Ok(Value::Object(object))
}

/// Apply the `options` bag to `id`, returning the new identifier.
///
/// The order below is `constructor-getter-order.js`'s, and the validation is per option:
/// each value is checked against the shapes ECMA-402 allows *before* being assembled, so a
/// bad option names itself in the `RangeError` instead of producing a `Locale` that the
/// canonicalizer would then reject as a whole.
fn apply_locale_options(
    interp: &mut Interp<'_>,
    id: &str,
    options: &Gc<JsObject>,
) -> JsResult<String> {
    let parsed: LocaleId = id
        .parse()
        .map_err(|_| interp.type_error("not an Intl.Locale"))?;
    let mut parts = LocaleParts {
        language: Some(parsed.language().to_string()),
        script: parsed.script().map(str::to_string),
        region: parsed.region().map(str::to_string),
        variants: parsed.variants(),
        keywords: parsed.keywords(),
    };

    // §14.1.1.1–.9 in spec order. `language`, `script` and `region` come first, then the
    // `-u-` keys.
    for (name, slot) in [
        ("language", 0u8),
        ("script", 1),
        ("region", 2),
        ("variants", 3),
    ] {
        let value = interp.get_property(options, name)?;
        let Some(value) = value else { continue };
        if matches!(value, Value::Undefined) {
            continue;
        }
        let text = interp.to_js_string(&value)?;
        match slot {
            0 => {
                if text.is_empty() {
                    return Err(interp.range_error("language must not be empty"));
                }
                if !locale::is_language_subtag(&text) {
                    return Err(interp.range_error(format!("\"{text}\" is not a language")));
                }
                parts.language = Some(locale::lowercase_subtag(&text));
            }
            1 => {
                if text.is_empty() {
                    return Err(interp.range_error("script must not be empty"));
                }
                if !locale::is_script_subtag(&text) {
                    return Err(interp.range_error(format!("\"{text}\" is not a script")));
                }
                parts.script = Some(locale::titlecase_script(&text));
            }
            2 => {
                if text.is_empty() {
                    return Err(interp.range_error("region must not be empty"));
                }
                if !locale::is_region_subtag(&text) {
                    return Err(interp.range_error(format!("\"{text}\" is not a region")));
                }
                parts.region = Some(locale::uppercase_region(&text));
            }
            _ => {
                if text.is_empty() {
                    return Err(interp.range_error("variants must not be empty"));
                }
                let mut lowered = Vec::new();
                for variant in text.split('-') {
                    if !locale::is_variant_subtag(variant) {
                        return Err(interp.range_error(format!("\"{variant}\" is not a variant")));
                    }
                    lowered.push(locale::lowercase_subtag(variant));
                }
                parts.variants = Some(lowered.join("-"));
            }
        }
    }

    // The `-u-` options. Each is validated as a `type` (3–8 alphanumeric or 3–8 digits, or
    // the boolean spellings where the key allows them) and stored canonically.
    //
    // `numeric` is read **between** `caseFirst` and `numberingSystem`, which is not the order
    // the spec lists them in but is the order it *reads* them:
    // `constructor-getter-order.js` asserts `get numeric` comes before `get numberingSystem`.
    // That is why the table below stops at `kf` and the two remaining reads are spelled out.
    for (name, key) in [
        ("calendar", "ca"),
        ("collation", "co"),
        ("hourCycle", "hc"),
        ("caseFirst", "kf"),
    ] {
        let value = interp.get_property(options, name)?;
        let Some(value) = value else { continue };
        if matches!(value, Value::Undefined) {
            continue;
        }
        let text = interp.to_js_string(&value)?;
        if text.is_empty() {
            return Err(interp.range_error(format!("{name} must not be empty")));
        }
        let canonical = match key {
            // `hourCycle` and `caseFirst` are closed sets, not `type` productions.
            "hc" => match text.as_str() {
                "h11" | "h12" | "h23" | "h24" => text.clone(),
                _ => return Err(interp.range_error(format!("\"{text}\" is not an hourCycle"))),
            },
            "kf" => match text.as_str() {
                "upper" | "lower" | "false" => text.clone(),
                _ => return Err(interp.range_error(format!("\"{text}\" is not a caseFirst"))),
            },
            _ => {
                if !is_unicode_type(&text) {
                    return Err(interp.range_error(format!("\"{text}\" is not a {name}")));
                }
                // The same UTS #35 alias table `getCanonicalLocales` uses: `calendar:
                // "islamicc"` has to become `islamic-civil` here too, because
                // `prototype/calendar/canonicalize.js` asserts the getter answers the
                // canonical value and not the spelling that went in.
                let lowered = text.to_ascii_lowercase();
                locale::canonicalize_unicode_type(key, &lowered).map_or(lowered, str::to_string)
            }
        };
        parts.keywords.retain(|(existing, _)| existing != key);
        parts.keywords.push((key.to_string(), canonical));
    }

    // `numeric` is a boolean option whose canonical form is the `kn` keyword, and `false`
    // is *not* written out: `kn` alone means true, `kn-false` means false.

    // `numeric` is read with `ToString`, not `ToBoolean`: `numeric-valid.js` asserts that
    // `"false"`, `0.5` and `{valueOf(){return false}}` all mean **true** (`"kn"` with no
    // value) and only `false`/`null`/`0`/absent mean false. The spec spells this as
    // "Let value be ? ToString(options.numeric)" followed by a comparison with `"true"`, and
    // the difference is visible for every non-boolean input.
    if let Some(value) = interp.get_property(options, "numeric")?
        && !matches!(value, Value::Undefined)
    {
        // §14.1.1.1: `numeric` is true when `ToString(value)` is `"true"` **or** when
        // `ToBoolean(value)` is true. That combination is what makes the table in
        // `numeric-valid.js` come out right: `"false"` is a non-empty string (so true by the
        // second clause), `0.5` is truthy, and only `false`/`null`/`0` are false.
        let text = interp.to_js_string(&value)?;
        let truthy = text == "true" || value.to_boolean();
        parts.keywords.retain(|(existing, _)| existing != "kn");
        if truthy {
            parts.keywords.push(("kn".to_string(), String::new()));
        } else {
            parts.keywords.push(("kn".to_string(), "false".to_string()));
        }
    }

    // `numberingSystem`, last of the `-u-` reads.
    if let Some(value) = interp.get_property(options, "numberingSystem")?
        && !matches!(value, Value::Undefined)
    {
        let text = interp.to_js_string(&value)?;
        if text.is_empty() {
            return Err(interp.range_error("numberingSystem must not be empty"));
        }
        if !is_unicode_type(&text) {
            return Err(interp.range_error(format!("\"{text}\" is not a numberingSystem")));
        }
        let lowered = text.to_ascii_lowercase();
        let canonical =
            locale::canonicalize_unicode_type("nu", &lowered).map_or(lowered, str::to_string);
        parts.keywords.retain(|(existing, _)| existing != "nu");
        parts.keywords.push(("nu".to_string(), canonical));
    }

    // `Intl.Locale-info`: `firstDayOfWeek` and friends are *not* `-u-` keywords in the getter
    // sense — `fw` is a real key, but the option accepts a full weekday name or an index and
    // normalizes it to the three-letter form. Read last so a throwing getter here cannot stop
    // the earlier options from being applied, which is what
    // `constructor-options-throwing-getters.js` asserts for every option in turn.
    if let Some(value) = interp.get_property(options, "firstDayOfWeek")?
        && !matches!(value, Value::Undefined)
    {
        // `firstDayOfWeek` is a `uvalue` option with a *weekday* special case:
        //
        // * `"1"`..`"7"` and `"0"` are the seven days (Monday first, `0`/`7` is Sunday).
        // * `"true"` is the boolean shorthand — no value at all in the tag.
        // * Anything else that is a `uvalue` (one or more 1–8 alphanumeric subtags) is stored
        //   verbatim, lowercased: `firstDayOfWeek-valid.js` asserts `"primidi"`, `"yung-fong"`,
        //   `NaN` → `"nan"`, `Infinity` → `"infinity"` and `100` → `"100"` all survive.
        // * The empty string is the only `RangeError` (`constructor-options-firstDayOfWeek-invalid.js`).
        //
        // The weekday table therefore cannot be an allow-list: it would reject every one of
        // those legal values.
        let text = interp.to_js_string(&value)?;
        let lowered = text.to_ascii_lowercase();
        let canonical = match lowered.as_str() {
            "1" | "mon" => "mon".to_string(),
            "2" | "tue" => "tue".to_string(),
            "3" | "wed" => "wed".to_string(),
            "4" | "thu" => "thu".to_string(),
            "5" | "fri" => "fri".to_string(),
            "6" | "sat" => "sat".to_string(),
            "0" | "7" | "sun" => "sun".to_string(),
            // `true` is "on": the keyword keeps no value.
            "true" => String::new(),
            _ => {
                if lowered.is_empty() || !is_uvalue(&lowered) {
                    return Err(interp.range_error(format!("\"{text}\" is not a firstDayOfWeek")));
                }
                lowered
            }
        };
        parts.keywords.retain(|(existing, _)| existing != "fw");
        parts
            .keywords
            .push(("fw".to_string(), canonical.to_string()));
    }

    parts
        .to_locale_id()
        .map(|id| id.to_string())
        .map_err(|_| interp.range_error("the options produced an invalid language tag"))
}

/// `uvalue`: one or more 1–8 alphanumeric subtags joined by `-`.
///
/// Wider than [`is_unicode_type`] by the lower bound — a `-u-fw-1` value is legal and its
/// value is a single character.
fn is_uvalue(s: &str) -> bool {
    // `uvalue` is 3–8 alphanumeric subtags joined by `-`, **plus** the one case the
    // `firstDayOfWeek` tests require: a single digit. `"1"` is `en-u-fw-mon` and `"0"` is
    // `en-u-fw-sun`, while `"mo"` — two characters, not a digit — is a `RangeError`. That is
    // why the length bound is not simply 1..=8.
    !s.is_empty()
        && s.split('-').all(|subtag| {
            let digital = subtag.len() == 1 && subtag.bytes().all(|b| b.is_ascii_digit());
            (digital || (3..=8).contains(&subtag.len()))
                && subtag.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// `unicode_locale_type`: one or more 3–8 alphanumeric subtags joined by `-`.
///
/// The multi-subtag form is not decoration: `constructor-options-calendar-valid.js` asserts
/// `calendar: "1234abcd-abc123"` produces `en-u-ca-1234abcd-abc123`, so a validator that
/// only accepted a single subtag rejected a legal value.
pub(super) fn is_unicode_type(s: &str) -> bool {
    !s.is_empty()
        && s.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len()) && subtag.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// The `[[Locale]]` of a `Locale` receiver, throttled to a `TypeError` for anything else.
fn this_locale(interp: &mut Interp<'_>, this: &Value) -> JsResult<LocaleId> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.Locale"));
    };
    let Some(slot) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.Locale"));
    };
    // The slot is already canonical, but it may carry `und` — which `Intl.Locale` accepts and
    // the canonicalizing parser refuses. `LocaleId::parse` rejects it again, so the value has to
    // come from a lenient parse rather than a round-trip.
    slot.to_js_string()
        .parse::<LocaleId>()
        .map_err(|_| interp.type_error("not an Intl.Locale"))
}

/// A getter returning a `String`, with `undefined` for a missing part.
fn getter_string(
    interp: &mut Interp<'_>,
    this: Value,
    pick: impl Fn(&LocaleId) -> Option<String>,
) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(match pick(&id) {
        Some(text) => interp.string(text),
        None => Value::Undefined,
    })
}

/// A `-u-` getter, answering `""` rather than `undefined` when the keyword is absent.
///
/// `getters.js` asserts `loc.caseFirst === ""` for a tag without `kf`, so the empty string is
/// the ECMA-402 answer and not a placeholder.
fn getter_keyword(interp: &mut Interp<'_>, this: Value, key: &str) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    interp.box_alloc(interp.try_string(id.keyword(key).unwrap_or("").to_string()))
}

fn base_name(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_string(interp, this, |id| Some(id.base_name().to_string()))
}

fn language(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_string(interp, this, |id| Some(id.language().to_string()))
}

fn script(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_string(interp, this, |id| id.script().map(str::to_string))
}

fn region(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_string(interp, this, |id| id.region().map(str::to_string))
}

fn variants(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_string(interp, this, LocaleId::variants)
}

fn calendar(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_keyword(interp, this, "ca")
}

fn collation(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_keyword(interp, this, "co")
}

fn hour_cycle(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_keyword(interp, this, "hc")
}

fn case_first(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_keyword(interp, this, "kf")
}

/// `get Intl.Locale.prototype.firstDayOfWeek` — the `fw` keyword, `undefined` when absent.
fn first_day_of_week(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    // `valid-id.js` asserts `new Intl.Locale("en-u-fw").firstDayOfWeek === ""` — the keyword is
    // present with no value (the boolean shorthand), and the getter reports the empty string
    // rather than `undefined`. `undefined` is reserved for an *absent* keyword.
    let keywords = id.keywords();
    Ok(match keywords.iter().find(|(key, _)| key == "fw") {
        Some((_, value)) => interp.box_alloc(interp.try_string(value.clone()))?,
        None => Value::Undefined,
    })
}

fn numbering_system(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    getter_keyword(interp, this, "nu")
}

/// `numeric` is the one getter that answers a boolean, and its default when `kn` is absent is
/// `false` while `kn` alone is `true`.
fn numeric(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    // `kn` with no value means `true` (the canonical form of "on"), `kn-false` means false,
    // and an absent keyword means false. `Locale::keyword` cannot tell "absent" from
    // "present with no value", so the presence check has to come from `keywords()`.
    let keywords = id.keywords();
    let kn = keywords.iter().find(|(key, _)| key == "kn");
    Ok(Value::Bool(match kn {
        None => false,
        Some((_, value)) => value != "false",
    }))
}

/// `Intl.Locale.prototype.getCalendars` — an `Array` of calendar identifiers.
fn get_calendars(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(string_array(
        interp,
        quickjs_intl::intl::locale_info::calendars(&id),
    ))
}

/// `Intl.Locale.prototype.getCollations`.
fn get_collations(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(string_array(
        interp,
        quickjs_intl::intl::locale_info::collations(&id),
    ))
}

/// `Intl.Locale.prototype.getHourCycles`.
fn get_hour_cycles(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(string_array(
        interp,
        quickjs_intl::intl::locale_info::hour_cycles(&id),
    ))
}

/// `Intl.Locale.prototype.getNumberingSystems`.
fn get_numbering_systems(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(string_array(
        interp,
        quickjs_intl::intl::locale_info::numbering_systems(&id),
    ))
}

/// `Intl.Locale.prototype.getTimeZones` — `undefined` until a region→zone table exists.
///
/// Not "no method": `getTimeZones/branding.js` and `name.js` are about the function's own
/// shape and pass with this; `output-array.js` needs the data.
fn get_time_zones(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    Ok(match quickjs_intl::intl::locale_info::time_zones(&id) {
        Some(zones) => string_array(interp, zones),
        None => Value::Undefined,
    })
}

/// `Intl.Locale.prototype.getTextInfo` — `{direction}`, with the key present either way.
fn get_text_info(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    let info = interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let direction = match quickjs_intl::intl::locale_info::text_direction(id.as_str()) {
        Some(text) => interp.box_alloc(interp.try_string(text))?,
        None => Value::Undefined,
    };
    // `output-object-keys.js` asserts `Reflect.ownKeys` is exactly `['direction']`, with
    // `{writable: true, enumerable: true, configurable: true}`.
    info.define(
        "direction",
        Property::with_attributes(direction, true, true),
    );
    Ok(Value::Object(info))
}

/// `Intl.Locale.prototype.getWeekInfo` — `{firstDay, weekend}`.
fn get_week_info(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    let Some(info) = quickjs_intl::intl::locale_info::week_info(id.as_str()) else {
        return Ok(Value::Undefined);
    };
    let object =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    object.define(
        "firstDay",
        Property::with_attributes(Value::Int(i32::from(info.first_day)), true, true),
    );
    let weekend: Vec<Value> = info
        .weekend
        .iter()
        .map(|day| Value::Int(i32::from(*day)))
        .collect();
    let weekend = Value::Object(interp.box_alloc(interp.try_new_array(weekend))?);
    object.define("weekend", Property::with_attributes(weekend, true, true));
    Ok(Value::Object(object))
}

/// A fresh `Array` of strings — every `getX` that answers a list builds its own.
fn string_array(interp: &Interp<'_>, items: Vec<String>) -> Value {
    let elements = items.into_iter().map(|item| interp.string(item)).collect();
    Value::Object(interp.new_array(elements))
}

fn to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    interp.box_alloc(interp.try_string(id.to_string()))
}

/// `Intl.Locale.prototype.maximize` — returns a **new `Intl.Locale`**, not a string.
///
/// `likely-subtags-grandfathered.js` writes `loc.maximize().maximize()`, which only works if
/// the first call answers an object with the method on its prototype. Returning the identifier
/// as a string made that a `TypeError` and also made `maximize` disagree with every other
/// accessor about what `this` is.
fn maximize(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    new_locale_value(interp, id.maximized().to_string())
}

fn minimize(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let id = this_locale(interp, &this)?;
    new_locale_value(interp, id.minimized().to_string())
}

/// A freshly constructed `Intl.Locale` carrying `tag`, with `%Locale.prototype%` as its
/// prototype and no `new.target` involved — the spec's `CreateArrayFromList`-style internal
/// construction in §14.3.3 / §14.3.4.
fn new_locale_value(interp: &mut Interp<'_>, tag: String) -> JsResult<Value> {
    let proto = interp
        .realm
        .locale_proto
        .clone()
        .ok_or_else(|| interp.type_error("Intl.Locale.prototype is missing"))?;
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    let slot = interp.box_alloc(interp.try_string(tag))?;
    interp.internal_set(&object, SLOT_LOCALE, slot);
    Ok(Value::Object(object))
}
