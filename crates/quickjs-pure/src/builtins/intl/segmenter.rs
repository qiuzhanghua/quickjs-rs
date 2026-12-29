//! `Intl.Segmenter` — ECMA-402 §18.
//!
//! The break opportunities are ICU4X's (`quickjs_intl::intl::segmenter`); this module is the
//! JavaScript surface: the two internal slots, the option bag in the spec's read order, the
//! `%SegmentsPrototype%` / `%SegmentIteratorPrototype%` pair, and the two places where the
//! index is observable (`segment.index` and `containing(index)`).
//!
//! # The index is a UTF-16 code unit offset, not a byte offset
//!
//! ICU4X reports byte offsets into a `&str`; everything a script sees counts **UTF-16 code
//! units**. The conversion lives in the crate (`quickjs_intl::intl::segmenter`), and this
//! module keeps the string in its original `Wtf8` form so that `segment` is sliced out of the
//! *original* text: `" \ud800"` is not valid UTF-8 once the surrogate is replaced by U+FFFD,
//! and `segment-*-iterable.js` compares `v.segment` against the input it was given.
//!
//! # `containing` and the iterator are independent
//!
//! `next-mix-with-containing.js` calls `containing(i)` both before and inside a `for..of` over
//! the same `%Segments%` object, and `nested-next.js` runs two iterators over one object
//! concurrently. Neither is allowed to disturb the other, so the `%Segments%` object stores
//! only its two slots and every call recomputes the segments from the string. That is cheap
//! (a pure function of string + granularity) and it makes the two entry points stateless,
//! which is what those tests are actually checking.

use js_gc::Gc;
use quickjs_intl::intl::segmenter::{Granularity, Segment, segments};

use super::canonicalize_locale_list;
use crate::builtins::arg;
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::value::{JsString, Value, Wtf8};

/// The resolved locale tag of an `Intl.Segmenter` instance.
const SLOT_LOCALE: &str = "_segmenter_locale";
/// The granularity of an `Intl.Segmenter` instance (`"grapheme"`/`"word"`/`"sentence"`).
const SLOT_GRANULARITY: &str = "_segmenter_granularity";
/// The `Intl.Segmenter` a `%Segments%` object was built by.
const SLOT_SEGMENTS_SEGMENTER: &str = "_segments_segmenter";
/// The string a `%Segments%` object was built over.
const SLOT_SEGMENTS_STRING: &str = "_segments_string";
/// How far a `%SegmentIterator%` has got, in UTF-16 code units.
const SLOT_ITERATOR_INDEX: &str = "_segment_iterator_index";
/// The `%Segments%` object a `%SegmentIterator%` iterates.
const SLOT_ITERATOR_SEGMENTS: &str = "_segment_iterator_segments";

/// Install `Intl.Segmenter` plus its prototype into `intl`.
pub fn install(interp: &mut Interp<'_>, intl: &Gc<JsObject>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));

    interp.realm.segmenter_proto = Some(proto.clone());
    let constructor = interp.new_native_constructor("Segmenter", 0, construct);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    crate::builtins::define_method(&proto, "segment", 1, segment, interp);
    crate::builtins::define_method(&proto, "resolvedOptions", 0, resolved_options, interp);
    crate::builtins::define_method(
        &constructor,
        "supportedLocalesOf",
        1,
        supported_locales_of,
        interp,
    );

    // `%SegmentsPrototype%` and `%SegmentIteratorPrototype%` are created once per realm and
    // kept, because every `segment()` call has to hand the object a prototype that is the
    // *same* object each time (`instance/prototype.js` compares them by identity).
    let segments_proto = interp.new_object(Some(object_proto.clone()));
    crate::builtins::define_method(&segments_proto, "containing", 1, containing, interp);
    let iterator_method = interp.new_native("[Symbol.iterator]", 0, segments_iterator);
    let iterator_key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Iterator);
    segments_proto.define_key(
        &iterator_key,
        Property::with_attributes(Value::Object(iterator_method), true, false),
    );
    interp.realm.segments_proto = Some(segments_proto);

    let iterator_proto = interp.new_object(Some(object_proto.clone()));
    crate::builtins::define_method(&iterator_proto, "next", 0, iterator_next, interp);
    crate::builtins::install_tag(&iterator_proto, "Segment Iterator", interp);
    interp.realm.segment_iterator_proto = Some(iterator_proto);

    crate::builtins::install_tag(&proto, "Intl.Segmenter", interp);
    intl.define(
        "Segmenter",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

/// §18.1.1 — the constructor.
fn construct(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // §18.1.1 step 1: `Intl.Segmenter()` without `new` is a `TypeError`, like `ListFormat`
    // and `PluralRules` — there is no legacy-chaining path for this constructor.
    if !interp.is_constructing() {
        return Err(interp.type_error("Intl.Segmenter is not callable"));
    }
    let (locale, granularity) = read_options(interp, arg(args, 0), arg(args, 1))?;
    let fallback = interp.realm.segmenter_proto.clone();
    let object = match &fallback {
        Some(proto) => interp.new_ctor_instance(proto.clone())?,
        None => interp.box_alloc(interp.try_new_object(None))?,
    };
    interp.internal_set(
        &object,
        SLOT_LOCALE,
        interp.box_alloc(interp.try_string(locale))?,
    );
    interp.internal_set(
        &object,
        SLOT_GRANULARITY,
        interp.box_alloc(interp.try_string(granularity.as_str()))?,
    );
    Ok(Value::Object(object))
}

/// §18.1.1 steps 2–9: `CanonicalizeLocaleList`, then the option bag.
///
/// The read order is `localeMatcher` then `granularity` (`options-order.js` records the
/// interleaved `toString` calls). `lineBreakStyle` is *not* read: that is the line-break-
/// style proposal, and `options-order.js` asserts the getter is never reached.
fn read_options(
    interp: &mut Interp<'_>,
    locales: Value,
    options: Value,
) -> JsResult<(String, Granularity)> {
    let requested = canonicalize_locale_list(interp, locales)?;
    // §18.1.1 step 4: `undefined` becomes `ObjectCreate(null)` — **not** `ToObject`, which
    // would be `Object.prototype` and would make the option reads hit whatever the script
    // planted there. `options-undefined.js` defines throwing getters on `Object.prototype`
    // and requires that none of them is called.
    let holder = match &options {
        Value::Undefined => None,
        Value::Object(object) => Some(object.clone()),
        Value::Null => return Err(interp.type_error("options must not be null")),
        _ => {
            // Any other primitive is `ToObject`-converted, so `new Intl.Segmenter([], 1)`
            // succeeds and reads nothing off the wrapper.
            Some(interp.object_from(&options)?)
        }
    };

    let _ = enum_option(interp, &holder, "localeMatcher", &["lookup", "best fit"])?;
    let granularity = enum_option(
        interp,
        &holder,
        "granularity",
        &["grapheme", "word", "sentence"],
    )?
    .as_deref()
    .and_then(Granularity::from_str)
    .unwrap_or(Granularity::Grapheme);

    // `%Segmenter%.[[RelevantExtensionKeys]]` is empty, so the resolved tag is the canonical
    // base name of the first requested locale **this build has data for** — `["xyz", "ar"]`
    // resolves to `"ar"`, because a well-formed tag that names no language is skipped by
    // `ResolveLocale` (`locales-valid.js`).
    let tag = requested
        .iter()
        .find(|tag| quickjs_intl::intl::locale::has_language_data(tag))
        .cloned()
        .unwrap_or_else(|| "en-US".into());
    Ok((canonical_locale(&tag), granularity))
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
    // `ToString` first: a `Symbol` is a `TypeError`, and the `RangeError` is for a string
    // that is not in the list (`options-granularity-invalid.js` separates the two).
    let text = interp.to_string_strict(&value)?;
    if !allowed.contains(&text.as_str()) {
        return Err(interp.range_error(format!("{text:?} is not a valid {name}")));
    }
    Ok(Some(text))
}

/// §18.2.2 `Intl.Segmenter.supportedLocalesOf`.
fn supported_locales_of(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    super::filter_locales(interp, args, has_segmenter_data)
}

/// Whether this build has segmenter data for a tag.
///
/// Segmentation is locale-independent in this implementation (ICU4X's UAX #29 segmenters
/// take no locale), so "has data" is the same question the other formatters ask: is the tag
/// a real language rather than `zxx`/`und` — `supportedLocalesOf/basic.js` requires `zxx` to
/// be filtered out.
fn has_segmenter_data(tag: &str) -> bool {
    quickjs_intl::intl::locale::has_language_data(tag)
}

/// Pull `(locale, granularity)` out of an `Intl.Segmenter` receiver.
fn this_segmenter(interp: &mut Interp<'_>, this: &Value) -> JsResult<(String, Granularity)> {
    let Value::Object(object) = this else {
        return Err(interp.type_error("not an Intl.Segmenter"));
    };
    let Some(locale) = interp.internal_get(object, SLOT_LOCALE) else {
        return Err(interp.type_error("not an Intl.Segmenter"));
    };
    let Some(granularity) = interp.internal_get(object, SLOT_GRANULARITY) else {
        return Err(interp.type_error("not an Intl.Segmenter"));
    };
    let granularity = Granularity::from_str(&granularity.to_js_string())
        .ok_or_else(|| interp.type_error("not an Intl.Segmenter"))?;
    Ok((locale.to_js_string(), granularity))
}

/// §18.3.3 `Intl.Segmenter.prototype.segment`.
///
/// `CreateSegmentsObject` is an ordinary object with `%SegmentsPrototype%` as its prototype —
/// *not* an instance of the receiver's constructor, so a subclass's `segment()` still answers
/// the shared prototype.
fn segment(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let _ = this_segmenter(interp, &this)?;
    // §18.3.3 step 3: `ToString(string)` that keeps the code units — a `Symbol` is a
    // `TypeError`, and `undefined` becomes the String `"undefined"` (`segment-tostring.js`).
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    let text = interp.box_alloc(interp.try_string_wtf8(text))?;
    let proto = interp
        .realm
        .segments_proto
        .clone()
        .ok_or_else(|| interp.type_error("Intl.Segmenter.prototype is missing"))?;
    let segments = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    interp.internal_set(&segments, SLOT_SEGMENTS_SEGMENTER, this);
    interp.internal_set(&segments, SLOT_SEGMENTS_STRING, text);
    Ok(Value::Object(segments))
}

/// The two slots of a `%Segments%` object: its segmenter's granularity and its string.
fn segments_slots(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
) -> JsResult<(Granularity, Gc<JsString>)> {
    let Some(segmenter) = interp.internal_get(object, SLOT_SEGMENTS_SEGMENTER) else {
        return Err(interp.type_error("not an Intl.Segments"));
    };
    let Some(Value::String(text)) = interp.internal_get(object, SLOT_SEGMENTS_STRING) else {
        return Err(interp.type_error("not an Intl.Segments"));
    };
    let (_, granularity) = this_segmenter(interp, &segmenter)?;
    Ok((granularity, text))
}

/// §18.4.2 `%Segments.prototype%.containing`.
fn containing(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(object) = &this else {
        return Err(interp.type_error("not an Intl.Segments"));
    };
    let object = object.clone();
    let (granularity, text) = segments_slots(interp, &object)?;
    // §18.4.2 step 6: `ToIntegerOrInfinity(index)` — `NaN` is 0, `"1.49"` truncates to 1, and
    // a `Symbol` is a `TypeError` before any range check.
    let raw = to_integer_or_infinity(interp, &arg(args, 0))?;
    let unit_count = text.utf16_len();
    if raw < 0.0 || raw >= unit_count as f64 {
        return Ok(Value::Undefined);
    }
    let index = raw as usize;
    // §18.4.2 steps 8–9: the two `FindBoundary` calls resolve to the one segment that
    // straddles `index`, which is why this can be a single lookup rather than two searches.
    let found = segments(granularity, &lossy_text(&text))
        .into_iter()
        .find(|s| s.index <= index && index < s.end);
    match found {
        Some(segment) => Ok(create_segment(interp, &text, granularity, segment)),
        None => Ok(Value::Undefined),
    }
}

/// §18.4.1 `%Segments.prototype%[@@iterator]`.
fn segments_iterator(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Value::Object(segments) = &this else {
        return Err(interp.type_error("not an Intl.Segments"));
    };
    let segments = segments.clone();
    // Brand check the receiver before building the iterator: `segment/branding.js` calls the
    // method on a plain object and expects the `TypeError` from here, not from `next`.
    let _ = segments_slots(interp, &segments)?;
    let proto = interp
        .realm
        .segment_iterator_proto
        .clone()
        .ok_or_else(|| interp.type_error("Intl.Segmenter.prototype is missing"))?;
    let iterator = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    interp.internal_set(&iterator, SLOT_ITERATOR_SEGMENTS, Value::Object(segments));
    interp.internal_set(&iterator, SLOT_ITERATOR_INDEX, Value::Int(0));
    Ok(Value::Object(iterator))
}

/// §18.5.1 `%SegmentIterator.prototype%.next`.
fn iterator_next(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Value::Object(iterator) = &this else {
        return Err(interp.type_error("not a Segment Iterator"));
    };
    let iterator = iterator.clone();
    let Some(Value::Object(segments_object)) =
        interp.internal_get(&iterator, SLOT_ITERATOR_SEGMENTS)
    else {
        return Err(interp.type_error("not a Segment Iterator"));
    };
    let Some(cursor) = interp.internal_get(&iterator, SLOT_ITERATOR_INDEX) else {
        return Err(interp.type_error("not a Segment Iterator"));
    };
    let start = match cursor {
        Value::Int(index) if index >= 0 => index as usize,
        _ => 0,
    };
    let (granularity, text) = segments_slots(interp, &segments_object)?;
    if start >= text.utf16_len() {
        return Ok(iter_result(interp, Value::Undefined, true));
    }
    // §18.5.1 step 7: `FindBoundary(segmenter, string, startIndex, after)` — the end of the
    // segment that *starts* at `startIndex`. The cursor only ever holds a boundary, so this
    // is an exact-match lookup rather than a "contains" one.
    let found = segments(granularity, &lossy_text(&text))
        .into_iter()
        .find(|s| s.index == start);
    let Some(segment) = found else {
        // The cursor is past every segment: answer `done` rather than re-yield forever.
        return Ok(iter_result(interp, Value::Undefined, true));
    };
    interp.internal_set(
        &iterator,
        SLOT_ITERATOR_INDEX,
        Value::Int(segment.end as i32),
    );
    let value = create_segment(interp, &text, granularity, segment);
    Ok(iter_result(interp, value, false))
}

/// §18.4.3 `CreateSegmentDataObject`.
///
/// The property order is the spec's table — `segment`, `index`, `input`, and `isWordLike`
/// only for word granularity — which `segment-*-iterable.js` asserts with
/// `Object.getOwnPropertyNames`.
fn create_segment(
    interp: &Interp<'_>,
    text: &Gc<JsString>,
    granularity: Granularity,
    segment: Segment,
) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    // The segment is sliced out of the **original** string by code units: the lossy copy
    // ICU4X saw has U+FFFD where an unpaired surrogate was, and `v.segment` has to compare
    // equal to `input.slice(v.index, v.index + v.segment.length)`.
    let units = text.to_units();
    let end = segment.end.min(units.len());
    let start = segment.index.min(end);
    let slice = interp.string_wtf8(Wtf8::from_units(&units[start..end]));
    object.define("segment", Property::with_attributes(slice, true, true));
    object.define(
        "index",
        Property::with_attributes(Value::Int(segment.index as i32), true, true),
    );
    object.define(
        "input",
        Property::with_attributes(Value::String(text.clone()), true, true),
    );
    if granularity == Granularity::Word {
        object.define(
            "isWordLike",
            Property::with_attributes(Value::Bool(segment.word_like.unwrap_or(false)), true, true),
        );
    }
    Value::Object(object)
}

/// The string ICU4X is handed: valid UTF-8 whose UTF-16 length equals the original's.
///
/// `to_string_lossy` maps every unpaired surrogate to U+FFFD, which is one UTF-16 code unit
/// for one — so every offset the segmenter reports is still the offset in the original. That
/// is the whole reason this is one function and not a `char_indices` re-derivation.
fn lossy_text(text: &JsString) -> String {
    text.to_string_lossy().into_owned()
}

/// `CreateIterResultObject(value, done)`.
fn iter_result(interp: &Interp<'_>, value: Value, done: bool) -> Value {
    let object = interp.new_object(Some(interp.realm.object_proto.clone()));
    object.define("value", Property::with_attributes(value, true, true));
    object.define(
        "done",
        Property::with_attributes(Value::Bool(done), true, true),
    );
    Value::Object(object)
}

/// `ToIntegerOrInfinity`: truncate toward zero, `NaN` becomes 0, `±Infinity` stays.
fn to_integer_or_infinity(interp: &mut Interp<'_>, value: &Value) -> JsResult<f64> {
    let number = interp.to_js_number(value)?;
    if number.is_nan() {
        return Ok(0.0);
    }
    Ok(number.trunc())
}

/// §18.3.4 `Intl.Segmenter.prototype.resolvedOptions`.
///
/// No `lineBreakStyle`: that row belongs to the line-break-style proposal, and
/// `resolvedOptions/type-without-lbs.js` asserts the property is **absent**
/// (`verifyProperty(options, "lineBreakStyle", undefined)` with `hasOwnProperty` false).
fn resolved_options(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (locale, granularity) = this_segmenter(interp, &this)?;
    let resolved =
        interp.box_alloc(interp.try_new_object(Some(interp.realm.object_proto.clone())))?;
    let put = |name: &str, value: Value| {
        resolved.define(name, Property::with_attributes(value, true, true));
    };
    put("locale", interp.box_alloc(interp.try_string(locale))?);
    put(
        "granularity",
        interp.box_alloc(interp.try_string(granularity.as_str()))?,
    );
    Ok(Value::Object(resolved))
}
