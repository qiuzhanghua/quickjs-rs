//! `String` and `String.prototype`.
//!
//! String indexing and `length` count UTF-16 code units, not characters, because
//! that is what a script observes: `"🐱".length` is `2`. The methods here work on
//! `char`s where the spec is character-based and on code units where it is not, and
//! the two places that difference shows up (`charAt`/`charCodeAt` versus
//! `codePointAt`) are called out where they occur.

use crate::builtins::substitution::{Substitution, get_substitution_units, substitution_len_units};
use crate::builtins::{arg, arg_integer_or, define_method};
use crate::interp::{Interp, JsResult, WellKnown};
use crate::normalize::{Form, try_normalize};
use crate::object::{JsObject, Property};
use crate::value::Value;
use crate::value::is_js_whitespace;
use js_gc::Gc;

/// Install `String` and its prototype methods.
/// `%String.prototype%[@@iterator]`.
fn string_iterator(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    crate::builtins::array::string_iterator(interp, this)
}

pub fn install(interp: &mut Interp<'_>, string_proto: &Gc<JsObject>) {
    for (name, length, func) in [
        ("charAt", 1, char_at as crate::object::NativeFn),
        ("charCodeAt", 1, char_code_at),
        ("codePointAt", 1, code_point_at),
        ("indexOf", 1, index_of),
        ("lastIndexOf", 1, last_index_of),
        ("includes", 1, includes),
        ("startsWith", 1, starts_with),
        ("endsWith", 1, ends_with),
        ("slice", 2, slice),
        ("substring", 2, substring),
        ("substr", 2, substr),
        ("split", 2, split),
        ("match", 1, match_method),
        ("matchAll", 1, match_all),
        ("search", 1, search),
        ("concat", 1, concat),
        ("toUpperCase", 0, to_upper_case),
        ("toLowerCase", 0, to_lower_case),
        ("normalize", 0, normalize),
        ("isWellFormed", 0, is_well_formed),
        ("toWellFormed", 0, to_well_formed),
        ("trim", 0, trim),
        ("trimStart", 0, trim_start),
        ("trimEnd", 0, trim_end),
        ("repeat", 1, repeat),
        ("padStart", 1, pad_start),
        ("padEnd", 1, pad_end),
        ("toString", 0, to_string),
        ("valueOf", 0, to_string),
        ("at", 1, at),
        ("replace", 2, replace),
        ("replaceAll", 2, replace_all),
        ("localeCompare", 1, locale_compare),
        // **Not** the same functions as `toLowerCase`/`toUpperCase`. §22.1.3.26 goes through
        // `DefaultCaseConversion`, which reads `SpecialCasing.txt`'s *conditional* mappings
        // keyed by language: `tr`/`az` turn `I` into dotless `ı` and `İ` into `i`; `lt`
        // inserts a combining dot above. An earlier version aliased these two to the
        // unconditional pair with a comment claiming the spec required ignoring the locale —
        // `special_casing_Turkish.js` and its two siblings show that was wrong, and they are
        // the only three files in `intl402/String` that were still failing for a real reason.
        ("toLocaleLowerCase", 0, to_locale_lower_case),
        ("toLocaleUpperCase", 0, to_locale_upper_case),
        // Annex B §B.2.3.2 — no test262 coverage at all, so they are here for parity with
        // the reference's surface rather than to move a number.
        ("anchor", 1, anchor),
        ("big", 1, big),
        ("blink", 1, blink),
        ("bold", 1, bold),
        ("fixed", 1, fixed),
        ("fontcolor", 1, fontcolor),
        ("fontsize", 1, fontsize),
        ("italics", 1, italics),
        ("link", 1, link),
        ("small", 1, small),
        ("strike", 1, strike),
        ("sub", 1, sub),
        ("sup", 1, sup),
    ] {
        define_method(string_proto, name, length, func, interp);
    }

    // Annex B's `trimLeft`/`trimRight` are the *same function objects* as
    // `trimStart`/`trimEnd` (§22.1.3.31: "the same function object as"), so they are
    // aliased from what was just defined rather than defined again — `define_method`
    // makes a fresh function per name, which would give `===` false.
    for (alias, original) in [("trimLeft", "trimStart"), ("trimRight", "trimEnd")] {
        if let Some(property) = string_proto.own_property(original) {
            string_proto.define(alias, property);
        }
    }

    // §22.1.3: `String.prototype` has an own `length` of 0, attributes
    // { [[Writable]]: false, [[Enumerable]]: false, [[Configurable]]: true }. Without it
    // `String.prototype.length` fell through to the boxed-string getter and answered
    // `undefined`. Configurable is the one attribute the spec sets to true here, and the
    // reference agrees — checked, because "all three false" is the reflex.
    string_proto.define("length", Property::name_or_length(Value::Int(0)));

    // `String.prototype[Symbol.iterator]` walks the UTF-16 code units. The array iterator
    // already does exactly that when handed a string primitive — see `element_at` — so the
    // machinery is shared rather than reimplemented, but the *prototype* must not be:
    // `%StringIteratorPrototype%` is a distinct object whose `@@toStringTag` reads
    // `"String Iterator"`. Sharing `Array.prototype.values` outright made
    // `Object.getPrototypeOf(""[Symbol.iterator]())` literally
    // `%ArrayIteratorPrototype%`, so a string iterator reported `[object Array Iterator]`
    // and `StringIteratorPrototype/Symbol.toStringTag.js` had nothing to point at.
    let string_iterator = interp.new_native("[Symbol.iterator]", 0, string_iterator);
    let key = interp
        .realm
        .well_known_key(crate::interp::WellKnown::Iterator);
    string_proto.define_key(
        &key,
        Property::with_attributes(Value::Object(string_iterator), true, false),
    );

    let constructor = interp.new_native_constructor("String", 1, constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(string_proto.clone()), false, false),
    );
    string_proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
    for (name, length, func) in [
        ("fromCharCode", 1, from_char_code as crate::object::NativeFn),
        ("fromCodePoint", 1, from_code_point),
        ("raw", 1, raw as crate::object::NativeFn),
    ] {
        define_method(&constructor, name, length, func, interp);
    }
    let global = interp.realm.global.clone();
    global.define(
        "String",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

fn constructor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // `String(x)` converts; `new String(x)` boxes. The constructor is reached both
    // ways, and the difference is whether `this` is an object.
    //
    // The conversion has to be `ToString`, not the built-in's own `to_js_string`:
    // an object argument goes through `ToPrimitive`, so `String(err)` gives
    // `"Error: m"` — `Error.prototype.toString` — instead of `[object Object]`.
    // §22.1.1.1 steps 2–3: with no argument the answer is `""`; with a **Symbol
    // primitive** it is `SymbolDescriptiveString`; otherwise `ToString`, which means an
    // `Object(Symbol())` is a `TypeError` because its `ToPrimitive` yields the symbol
    // (`String/symbol-wrapping`, `indexOf/searchstring-tostring-errors`).
    // WTF-8 rather than `String`: `to_string_strict` answers a lossy `String`, so
    // `String(regexpWhoseSourceHasALoneSurrogate)` came back with U+FFFD where the code
    // unit was — while `regexp.toString()` on its own had already produced it correctly.
    let text = match args.first() {
        None => crate::value::Wtf8::new(""),
        Some(Value::Symbol(symbol)) => {
            // §22.1.1.1 step 4: the symbolic string is only for the *call* form. With a
            // `new.target` a Symbol argument is a `TypeError` (`String/symbol-wrapping`
            // asserts `new String(Symbol(…))` throws while `String(Symbol(…))` does not).
            if matches!(this, Value::Object(_)) {
                return Err(interp.type_error("cannot convert a Symbol to a string"));
            }
            crate::value::Wtf8::new(match symbol.description() {
                Some(text) => format!("Symbol({text})"),
                None => "Symbol()".to_string(),
            })
        }
        Some(value) => interp.checked_to_wtf8(value)?,
    };
    let value = interp.box_alloc(interp.try_string_wtf8(text))?;
    // `new String(x)` boxes: the receiver is a String *exotic* object, so it needs the
    // text itself plus the `length` and index properties described in §10.4.3.4.
    // Filling only `_value` left `new String("ab").length` `undefined` and made every
    // `Array.prototype` method called on a box see an array-like of length 0.
    if let (Value::Object(object), Value::String(text)) = (&this, &value) {
        interp.init_string_wrapper(object, text)?;
        return Ok(this);
    }
    Ok(value)
}

/// `String.raw(template, …values)`.
///
/// The leading argument is the call site's template object, and the *raw* chunks are the
/// source text before escape processing — so `String.raw`a\tb`` keeps the backslash and
/// the `t`. A substitution is inserted verbatim, with no `ToString` beyond the one the
/// concatenation does.
fn raw(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let template = arg(args, 0);
    // `ToObject` refuses `undefined`/`null`, which is what makes `String.raw()` throw.
    let chunks = interp.read_field(&template, "raw")?;
    // §22.1.2.4 step 4: `? ToLength(? Get(raw, "length"))` — a Symbol there is a
    // `TypeError` (`template-length-is-symbol-throws`), and `to_number` answered `NaN`.
    let raw_length = interp.read_field(&chunks, "length")?;
    let length = interp.to_js_number(&raw_length)?;
    let length = if length.is_nan() || length <= 0.0 {
        0
    } else {
        length.min(9_007_199_254_740_991.0) as usize
    };
    // The pieces are **code units**, not a `String`: `String.raw` keeps a CRLF exactly as
    // written in the template, and the result must also keep an unpaired surrogate intact
    // (`raw/special-characters`).
    let mut units: Vec<u16> = Vec::new();
    for index in 0..length {
        let chunk = interp.read_field(&chunks, &index.to_string())?;
        let chunk = interp.checked_to_wtf8(&chunk)?;
        append_units(interp, &mut units, &chunk)?;
        if index + 1 < length
            && let Some(value) = args.get(index + 1)
        {
            // A Symbol substitution is a `TypeError` (`returns-abrupt-from-substitution-symbol`).
            let value = interp.checked_to_wtf8(value)?;
            append_units(interp, &mut units, &value)?;
        }
    }
    let text = crate::value::try_wtf8_from_units(&units).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

fn from_char_code(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // §22.1.2.1 step 3 is `ToUint16(ToNumber(next))`, and each half is observable:
    // `ToNumber` runs `ToPrimitive` (so a throwing `valueOf` propagates, and a BigInt is a
    // `TypeError`), and `ToUint16` is a **modulo 2^16**, which is why `Infinity` becomes
    // `0` rather than `65535` — `as i64` saturated it (`fromCharCode/S9.7_A1`).
    let mut units = interp.try_vec_with_capacity(args.len())?;
    for value in args {
        let unit = to_uint16(interp, value)?;
        interp.try_push(&mut units, unit)?;
    }
    // Not `String::from_utf16_lossy`: a unit with no partner is a legal JS string, and
    // replacing it with U+FFFD is exactly the bug this representation exists to avoid.
    let text = crate::value::try_wtf8_from_units(&units).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

fn from_code_point(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let mut units = interp.try_vec_with_capacity(args.len())?;
    for value in args {
        // §22.1.2.2 step 4.a: `? ToNumber(next)` first — a Symbol is a `TypeError` *before*
        // the range check can answer a `RangeError` (`argument-is-Symbol`), and a throwing
        // `valueOf` propagates (`argument-not-coercible`).
        let code = interp.to_js_number(value)?;
        // Step 4.c: an integral value in range. A fraction is a `RangeError`
        // (`argument-is-not-integer`), not a truncation.
        if !(0.0..=0x10ffff as f64).contains(&code) || code.fract() != 0.0 {
            return Err(interp.range_error("invalid code point"));
        }
        let code = code as u32;
        // A code point in the surrogate range is not a `char`, but it is a legal argument
        // here: the spec's only rejection is the range check above.
        if (0xd800..0xe000).contains(&code) {
            interp.try_push(&mut units, code as u16)?;
        } else {
            let mut buffer = [0u16; 2];
            let encoded = char::from_u32(code)
                .unwrap_or('\u{fffd}')
                .encode_utf16(&mut buffer);
            for unit in encoded.iter().copied() {
                interp.try_push(&mut units, unit)?;
            }
        }
    }
    let text = crate::value::try_wtf8_from_units(&units).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The receiver text, or a `TypeError` when `this` is neither a string nor a box.
/// The text a string method operates on: `RequireObjectCoercible` then `ToString`.
///
/// This is **not** a brand check. §22.1's methods all say
///
/// ```text
/// 1. Let O be ? RequireObjectCoercible(this value).
/// 2. Let S be ? ToString(O).
/// ```
///
/// so `String.prototype.trim.call(123)` is `"123"` and `.call({toString(){return " a "}})`
/// trims that object. Only `toString` and `valueOf` do `thisStringValue`, and they are the
/// two methods that do *not* come through here. Treating every method as a brand check made
/// 116 test262 cases fail with `TypeError: String method on a non-string`.
fn text_of(interp: &mut Interp<'_>, this: &Value) -> JsResult<String> {
    let text = require_string(interp, this)?;
    let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
    crate::value::try_wtf8_to_string_lossy(bytes).map_err(|_| interp.out_of_memory())
}

/// The receiver's code units without flattening an unpaired surrogate.
///
/// The "at" family indexes code units, so it must not read through a lossy `String`: a
/// `0xFFFD` where the string holds `0xD800` would give wrong indices.
fn wtf8_of(interp: &mut Interp<'_>, this: &Value) -> JsResult<crate::value::Wtf8> {
    let text = require_string(interp, this)?;
    let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
    crate::value::try_wtf8_clone(bytes).map_err(|_| interp.out_of_memory())
}

/// `RequireObjectCoercible(this)` followed by `ToString`, as the WTF-8 form.
///
/// `null` and `undefined` are refused; everything else converts, including an object whose
/// `toString`/`valueOf` answers something else. A Symbol has no string form, so it is a
/// `TypeError` too — that is `ToString`'s own rule, not a brand check.
fn require_string(
    interp: &mut Interp<'_>,
    this: &Value,
) -> JsResult<js_gc::Gc<crate::value::JsString>> {
    if matches!(this, Value::Undefined | Value::Null) {
        // `RequireObjectCoercible`'s message names the receiver, and both spellings are
        // compared verbatim by test262.
        let what = if matches!(this, Value::Null) {
            "null"
        } else {
            "undefined"
        };
        return Err(interp.type_error(format!("cannot convert {what} to a string")));
    }
    // A primitive string needs no conversion, so keep the object and its cached units.
    if let Value::String(text) = this {
        return Ok(text.clone());
    }
    // A boxed string converts through `ToPrimitive`, which finds `_value` through
    // `toString` — the same path `String(Object("ab"))` takes — so no special case.
    let text = interp.checked_to_wtf8(this)?;
    interp.box_alloc(Gc::try_new(
        interp.heap,
        crate::value::JsString::from_wtf8(text),
    ))
}

/// The receiver's string object, so a caller can use its cached code units.
///
/// Only the two brand-checking methods use this: `String.prototype.toString` and
/// `valueOf` both run `thisStringValue`, which refuses anything whose `_value` is not
/// already a string. `String.prototype.toString.call(123)` is a `TypeError`, unlike
/// `String.prototype.trim.call(123)`.
fn string_object(
    interp: &mut Interp<'_>,
    this: &Value,
) -> Result<js_gc::Gc<crate::value::JsString>, crate::interp::Signal> {
    match this {
        Value::String(text) => Ok(text.clone()),
        // A boxed string carries the primitive in `_value`.
        Value::Object(object) => match interp.internal_get(object, "_value") {
            Some(Value::String(text)) => Ok(text),
            // `ToString(this)`, **not** a brand check. `charCodeAt` and the rest of
            // §22.1.3 are generic: `String.prototype.charCodeAt.call({toString(){throw e}})`
            // has to run that `toString` and report *its* error, which
            // `S15.5.4.5_A4` asserts character by character. A brand check here answered
            // "String method on a non-string" for every one of the five cases.
            _ => generic_string(interp, this),
        },
        _ => generic_string(interp, this),
    }
}

/// `RequireObjectCoercible(this)` then `ToString(this)`.
fn generic_string(
    interp: &mut Interp<'_>,
    this: &Value,
) -> Result<js_gc::Gc<crate::value::JsString>, crate::interp::Signal> {
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(interp.type_error("String method called on null or undefined"));
    }
    let text = interp.checked_to_wtf8(this)?;
    interp.box_alloc(Gc::try_new(
        interp.heap,
        crate::value::JsString::from_wtf8(text),
    ))
}

/// Append `units` to `out`, reporting allocator failure instead of aborting.
fn append_units(
    interp: &mut Interp<'_>,
    out: &mut Vec<u16>,
    text: &crate::value::Wtf8,
) -> JsResult<()> {
    let units = crate::value::try_wtf8_to_units(text).map_err(|_| interp.out_of_memory())?;
    append_unit_slice(interp, out, &units)
}

/// Append an existing code-unit slice to `out`, reporting allocator failure.
fn append_unit_slice(interp: &mut Interp<'_>, out: &mut Vec<u16>, units: &[u16]) -> JsResult<()> {
    if out.capacity() - out.len() < units.len() {
        out.try_reserve(units.len())
            .map_err(|_| interp.out_of_memory())?;
    }
    out.extend_from_slice(units);
    Ok(())
}

/// The UTF-16 code units of `text`, which is what index arithmetic counts.
fn units(interp: &mut Interp<'_>, text: &crate::value::Wtf8) -> JsResult<Vec<u16>> {
    crate::value::try_wtf8_to_units(text).map_err(|_| interp.out_of_memory())
}

/// Rebuild a string from code units, keeping unpaired surrogates intact.
fn from_units(interp: &mut Interp<'_>, units: &[u16]) -> JsResult<crate::value::Wtf8> {
    crate::value::try_wtf8_from_units(units).map_err(|_| interp.out_of_memory())
}

/// Normalise a possibly negative start/end index for a code-unit range.
fn clamp(index: f64, length: usize) -> usize {
    if index.is_nan() {
        return 0;
    }
    if index < 0.0 {
        let from_end = length as f64 + index;
        if from_end < 0.0 { 0 } else { from_end as usize }
    } else if index > length as f64 {
        length
    } else {
        index as usize
    }
}

// ---------------------------------------------------------------------------
// Character access
// ---------------------------------------------------------------------------

fn char_at(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    // A negative index is out of range, not clamped to zero: `"a".charAt(-1)` is
    // `""`, which is different from `"a".charAt(0)`.
    let Some(index) = unit_index(arg_integer_or(interp, args, 0, 0.0)? as i64, text.len()) else {
        return interp.box_alloc(interp.try_string(String::new()));
    };
    let text = from_units(interp, &text[index..index + 1])?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// A non-negative index into a string of `length` code units, or `None`.
///
/// The "at" family all treat a negative index as absent rather than wrapping, which
/// is what separates them from `slice` and `at`.
fn unit_index(index: i64, length: usize) -> Option<usize> {
    if index < 0 || index as usize >= length {
        None
    } else {
        Some(index as usize)
    }
}

fn char_code_at(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Straight at the receiver's cached units rather than through a decoded copy: this is
    // the operation a `for` loop over a string repeats, so it has to be `O(1)`.
    let object = string_object(interp, &this)?;
    let index = arg_integer_or(interp, args, 0, 0.0)? as i64;
    if index < 0 {
        return Ok(Value::Float(f64::NAN));
    }
    Ok(match object.code_unit_at(index as usize) {
        Some(unit) => Value::Int(unit as i32),
        None => Value::Float(f64::NAN),
    })
}

fn code_point_at(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    let Some(index) = unit_index(arg_integer_or(interp, args, 0, 0.0)? as i64, text.len()) else {
        return Ok(Value::Undefined);
    };
    let first = text[index];
    // A high surrogate followed by a low one is a single code point; anything else
    // is the unit itself.
    if (0xd800..0xdc00).contains(&first)
        && let Some(second) = text.get(index + 1).copied()
        && (0xdc00..0xe000).contains(&second)
    {
        let combined = 0x10000 + ((first as u32 - 0xd800) << 10) + (second as u32 - 0xdc00);
        return Ok(Value::Int(combined as i32));
    }
    Ok(Value::Int(first as i32))
}

fn at(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    let raw = arg_integer_or(interp, args, 0, 0.0)? as i64;
    let index = if raw < 0 {
        text.len() as i64 + raw
    } else {
        raw
    };
    if index < 0 || index as usize >= text.len() {
        return Ok(Value::Undefined);
    }
    let text = from_units(interp, &text[index as usize..index as usize + 1])?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

// ---------------------------------------------------------------------------
// Searching
// ---------------------------------------------------------------------------

fn index_of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let needle = interp.to_string_strict(&arg(args, 0))?;
    // A negative start does *not* count from the end here, unlike `slice`: it clamps
    // to zero, so `"aaa".indexOf("a", -1)` is `0`.
    let start = ((arg_integer_or(interp, args, 1, 0.0)? as i64).max(0) as usize).min(text.len());
    // Searching from `start` on the *byte* offset is safe because a UTF-8 boundary
    // that is not a character boundary cannot match a whole needle.
    let found = text
        .get(start..)
        .and_then(|tail| tail.find(&needle))
        .map(|offset| text[..start].len() + offset);
    Ok(Value::Int(match found {
        Some(offset) => text[..offset].chars().map(char::len_utf16).sum::<usize>() as i32,
        None => -1,
    }))
}

fn last_index_of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let needle = interp.to_string_strict(&arg(args, 0))?;
    // The second argument caps where a match may *start*, not where it may end: a
    // negative position clamps to zero, so `"aaa".lastIndexOf("a", -Infinity)` still
    // finds the match at 0.
    let limit = match args.get(1) {
        None | Some(Value::Undefined) => text.len(),
        // `ToNumber(position)`: an object runs `ToPrimitive`, and a Symbol is a
        // `TypeError` — `value.to_number()` answered `NaN` for an object and for a Symbol
        // alike, so a throwing `valueOf` was swallowed
        // (`lastIndexOf/S15.5.4.8_A4_T1`, `…_T2`).
        Some(value) => {
            let position = interp.to_js_number(value)?;
            if position.is_nan() {
                text.len()
            } else if position < 0.0 {
                0
            } else {
                (position as usize).min(text.len())
            }
        }
    };
    // Search the candidate start positions from `limit` downwards.
    let found = (0..=limit)
        .rev()
        .find(|start| text[*start..].starts_with(&needle));
    Ok(Value::Int(match found {
        Some(offset) => text[..offset].chars().map(char::len_utf16).sum::<usize>() as i32,
        None => -1,
    }))
}

fn includes(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    // §22.1.3.7 step 2: `RequireObjectCoercible` already happened; then the *search*
    // string is converted, then `position`. The old version stopped after the needle and
    // ignored `position` entirely, so `"word".includes("w", 5)` answered `true`.
    // §22.1.3.x step 2: `IsRegExp(searchString)` is checked first, and a true answer is a
    // `TypeError` — the three "does not accept a regexp" methods. It is `IsRegExp`, not the
    // internal slot, so `@@match` is consulted and its getter can throw
    // (`startsWith|endsWith|includes/return-abrupt-from-searchstring-regexp-test`).
    let needle_value = arg(args, 0);
    if is_regexp(interp, &needle_value)? {
        return Err(interp.type_error("searchString may not be a RegExp"));
    }

    let needle = interp.to_string_strict(&needle_value)?;
    // §22.1.3.7 step 8: `min(max(position, 0), len)` — clamped, not rejected. `Infinity`
    // therefore becomes `len`, where an empty needle still matches (`str.includes("",
    // Infinity)` is `true`), so the later test has to allow `start == len`.
    let start = ((arg_integer_or(interp, args, 1, 0.0)? as i64).max(0) as usize).min(text.len());
    Ok(Value::Bool(text[start..].contains(&needle)))
}

fn starts_with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    // §22.1.3.x step 2: `IsRegExp(searchString)` is checked first, and a true answer is a
    // `TypeError` — the three "does not accept a regexp" methods. It is `IsRegExp`, not the
    // internal slot, so `@@match` is consulted and its getter can throw
    // (`startsWith|endsWith|includes/return-abrupt-from-searchstring-regexp-test`).
    let needle_value = arg(args, 0);
    if is_regexp(interp, &needle_value)? {
        return Err(interp.type_error("searchString may not be a RegExp"));
    }

    let needle = interp.to_string_strict(&needle_value)?;
    let start = ((arg_integer_or(interp, args, 1, 0.0)? as i64).max(0) as usize).min(text.len());
    Ok(Value::Bool(
        text.get(start..)
            .is_some_and(|tail| tail.starts_with(&needle)),
    ))
}

fn ends_with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    // §22.1.3.x step 2: `IsRegExp(searchString)` is checked first, and a true answer is a
    // `TypeError` — the three "does not accept a regexp" methods. It is `IsRegExp`, not the
    // internal slot, so `@@match` is consulted and its getter can throw
    // (`startsWith|endsWith|includes/return-abrupt-from-searchstring-regexp-test`).
    let needle_value = arg(args, 0);
    if is_regexp(interp, &needle_value)? {
        return Err(interp.type_error("searchString may not be a RegExp"));
    }

    let needle = interp.to_string_strict(&needle_value)?;
    // `ToIntegerOrInfinity`, not a raw `to_number`: an object `endPosition` has to run its
    // `valueOf`. `clamp` then treats `NaN` as "the whole string", which is what
    // `ToIntegerOrInfinity` giving 0 followed by the `min(text.length, …)` clamp
    // effectively means here.
    let end = match args.get(1) {
        None | Some(Value::Undefined) => text.len(),
        Some(_) => clamp(arg_integer_or(interp, args, 1, 0.0)?, text.len()),
    };
    Ok(Value::Bool(
        text.get(..end).is_some_and(|head| head.ends_with(&needle)),
    ))
}

fn locale_compare(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let other = interp.checked_to_wtf8(&arg(args, 0))?;
    // §22.1.3.10 step 4: the comparison is a `%Collator%` built from `(locales, options)`,
    // so with `Intl` compiled in the order — and the exceptions — are `Intl.Collator`'s.
    // ICU4X's collator takes `&str`; a string with a lone surrogate has no UTF-8 spelling,
    // so those pairs fall back to the code-unit order the `Intl`-less build uses.
    #[cfg(feature = "intl")]
    {
        if let (Some(left), Some(right)) = (text.as_str(), other.as_str()) {
            let ordering = crate::builtins::intl::locale_compare(
                interp,
                left,
                right,
                arg(args, 1),
                arg(args, 2),
            )?;
            return Ok(Value::Int(ordering));
        }
        // Still validate the arguments the way `Construct(%Collator%)` would.
        let _ = crate::builtins::intl::locale_compare(interp, "", "", arg(args, 1), arg(args, 2))?;
        let left = units(interp, &text)?;
        let right = units(interp, &other)?;
        Ok(Value::Int(match left.cmp(&right) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }))
    }
    // No `Intl`: §22.1.3.10 says the *order* is implementation-defined, and strings that
    // are **canonically equivalent** must compare equal. The second is testable and the first
    // is not, so NFC is the whole of what this does — no locale data, because there is no
    // locale here to have data for. Comparing the normalized forms makes `"o\u0308"` and
    // `"ö"` one value and leaves every other pair in code-unit order
    // (`localeCompare/15.5.4.9_CE` is a list of canonical equivalences).
    #[cfg(not(feature = "intl"))]
    {
        let _ = (arg(args, 1), arg(args, 2));
        let left = try_normalize(&text, Form::Nfc).map_err(|_| interp.out_of_memory())?;
        let right = try_normalize(&other, Form::Nfc).map_err(|_| interp.out_of_memory())?;
        let left = units(interp, &left)?;
        let right = units(interp, &right)?;
        Ok(Value::Int(match left.cmp(&right) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }))
    }
}

// ---------------------------------------------------------------------------
// Slicing
// ---------------------------------------------------------------------------

fn slice(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    let start = clamp(
        arg_integer_or(interp, args, 0, 0.0)? as i64 as f64,
        text.len(),
    );
    let end = match args.get(1) {
        None | Some(Value::Undefined) => text.len(),
        // `ToIntegerOrInfinity(end)`, through `ToNumber` — `value.to_number()` skipped
        // `ToPrimitive` and swallowed a throwing `valueOf`
        // (`slice/S15.5.4.13_A1_T13`).
        Some(_) => clamp(arg_integer_or(interp, args, 1, 0.0)?, text.len()),
    };
    let text = from_units(interp, if start < end { &text[start..end] } else { &[] })?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

fn substring(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    // `substring` clamps to `[0, length]` and swaps its arguments when start > end;
    // it does not accept negative indices, which is the whole difference from `slice`.
    let length = text.len() as f64;
    let a = (arg_integer_or(interp, args, 0, 0.0)? as i64).max(0) as f64;
    // `ToIntegerOrInfinity(end)`, i.e. through `ToNumber` — a `Value::to_number` on an
    // object answers `NaN` without running its `valueOf`, so `substring(0, new
    // Boolean(2))` came back as the empty string (`S15.5.4.15_A3_T11` and the J4 family).
    let b = match args.get(1) {
        None | Some(Value::Undefined) => length,
        Some(_) => arg_integer_or(interp, args, 1, 0.0)?.max(0.0),
    };
    let (start, end) = if a.is_nan() || b.is_nan() {
        (0, 0)
    } else {
        let a = a.min(length);
        let b = b.min(length);
        if a <= b {
            (a as usize, b as usize)
        } else {
            (b as usize, a as usize)
        }
    };
    let text = from_units(interp, &text[start..end])?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

fn substr(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    let length = text.len();
    // B.2.3.1 steps 3–5: `ToIntegerOrInfinity(start)` — through the interpreter, so a
    // throwing `valueOf` propagates and a `Symbol` is a `TypeError`. The old
    // `arg_integer_or(...) as i64 as f64` went through `to_js_number` first, so the
    // conversion ran, but the `length` argument below did not.
    let start = clamp(arg_integer_or(interp, args, 0, 0.0)?, length);
    // Step 6: `ToIntegerOrInfinity(length)` and then clamped to `[0, size - start]`.
    // This used `value.to_number().max(0.0) as usize` on the raw value, which skipped
    // the conversion entirely: `''.substr(0, {valueOf() { throw … }})` never called
    // `valueOf` (`length-to-int-err.js`), a `-0.5` became `0` by luck instead of
    // `ToIntegerOrInfinity`, and `Infinity` saturated to `usize::MAX`, so the addition
    // wrapped and `&text[start..end]` panicked on `start > end`
    // (`start-and-length-as-numbers.js`, `'abc'.substr(1, Infinity)`).
    let count = match args.get(1) {
        None | Some(Value::Undefined) => length - start,
        Some(_) => {
            let count = arg_integer_or(interp, args, 1, 0.0)?;
            // `NaN` → 0 (step 4 of `ToIntegerOrInfinity`), negatives → 0, Infinity →
            // `size - start` (step 7's clamp).
            if count <= 0.0 {
                0
            } else {
                (count.min((length - start) as f64)) as usize
            }
        }
    };
    let end = start + count;
    let text = from_units(interp, &text[start..end])?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// §22.1.3.23 `String.prototype.split ( separator, limit )`.
///
/// The order of the four conversions is the entire specification here, and every
/// `separator-override-*` / `limit-*` case in test262 is checking one edge of it:
///
/// ```text
/// 1  RequireObjectCoercible(this)
/// 2  GetMethod(separator, @@split) → Call(splitter, separator, « O, limit »)
/// 3  S   = ToString(O)
/// 4  lim = ToUint32(limit)          ← **before** ToString(separator)
/// 5  R   = ToString(separator)
/// 6  lim = 0            → []
/// 7  separator undefined → [S]      ← even when S is ""
/// 9  R is empty         → one element per code point
/// ```
///
/// Three of those were wrong here, and none of them is visible without a test that plants
/// a throwing `@@split`, `toString` or `valueOf` somewhere specific.
fn split(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Step 1. Before anything else: `split.call(undefined, x)` is a TypeError even when
    // `x` carries a `@@split`.
    if matches!(this, Value::Undefined | Value::Null) {
        return Err(interp.type_error("cannot convert undefined or null to object"));
    }
    let separator = arg(args, 0);
    let limit_arg = arg(args, 1);
    // Step 2: `GetMethod(separator, @@split)`, and this runs **before** `ToString(this)` —
    // so a receiver whose `toString` throws is untouched when the separator supplies a
    // splitter of its own (`this-value-tostring-error`).
    //
    // `undefined`/`null` mean "no method", not "throwing method": GetMethod normalises the
    // two, and anything else present must be callable.
    //
    // Only an **object** separator is asked. The specification spells this as one
    // `GetMethod(separator, @@split)`, whose `GetV` would box a primitive and find a
    // `@@split` planted on `String.prototype` — but every engine skips it, and
    // `cstm-split-on-{string,number,boolean,bigint}-primitive` assert exactly that a
    // throwing getter there is never reached. An object separator is still consulted, which
    // is what `cstm-split-get-err` / `cstm-split-invocation` / `cstm-split-is-null` cover.
    if separator.as_object().is_some() {
        let key = interp.realm.well_known_key(crate::interp::WellKnown::Split);
        let splitter = interp.read_field_key(&separator, &key)?;
        match splitter {
            Value::Undefined | Value::Null => {}
            Value::Object(function) if function.is_callable() => {
                return interp.call_value(
                    Value::Object(function),
                    separator,
                    vec![this.clone(), limit_arg],
                );
            }
            _ => return Err(interp.type_error("Symbol.split is not a function")),
        }
    }
    // Step 3.
    let text = wtf8_of(interp, &this)?;
    // Step 4: `ToUint32(limit)`. Not `Value::to_number` (which is a total conversion and
    // never runs `valueOf`), and not a clamp at zero: `2**32` wraps to `0`, which is what
    // makes `"".split("", 2**32)` empty (`separator-undef-limit-zero`).
    let limit = match &limit_arg {
        Value::Undefined => u32::MAX,
        value => Value::Float(interp.to_js_number(value)?).to_uint32(),
    };
    // Step 5: `ToString(separator)` — **not** `RequireObjectCoercible`, so
    // `"gnulluna".split(null)` splits on the four characters `null`.
    let separator = match &separator {
        Value::Undefined => None,
        value => Some(crate::builtins::to_string_wtf8(interp, value)?),
    };
    // Step 6.
    if limit == 0 {
        let array = interp.box_alloc(interp.try_new_array(Vec::new()))?;
        return Ok(Value::Object(array));
    }
    let mut parts: Vec<Value> = Vec::new();
    match separator {
        // Step 7: `[S]`, including the empty string — `"".split()` is `[""]`, not `[]`.
        None => {
            let part = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
            interp.try_push(&mut parts, part)?;
        }
        // Step 9: one element per code point, so an astral character is not split in two.
        Some(separator) if separator.is_empty() => {
            let units = units(interp, &text)?;
            let mut index = 0;
            while index < units.len() {
                let width = if (0xD800..=0xDBFF).contains(&units[index])
                    && units
                        .get(index + 1)
                        .is_some_and(|low| (0xDC00..=0xDFFF).contains(low))
                {
                    2
                } else {
                    1
                };
                let point = from_units(interp, &units[index..index + width])?;
                let part = interp.box_alloc(interp.try_string_wtf8(point))?;
                interp.try_push(&mut parts, part)?;
                index += width;
            }
        }
        Some(separator) => {
            // Steps 10–13: a plain substring search. `slice_units` keeps unpaired
            // surrogates intact, which a `String`-based split could not.
            let text = units(interp, &text)?;
            let separator = units(interp, &separator)?;
            let length = separator.len();
            let total = text.len();
            let mut start = 0;
            let mut at = 0;
            while at + length <= total {
                if text[at..at + length] == separator[..] {
                    let part = from_units(interp, &text[start..at])?;
                    let part = interp.box_alloc(interp.try_string_wtf8(part))?;
                    interp.try_push(&mut parts, part)?;
                    start = at + length;
                    at = start;
                } else {
                    at += 1;
                }
            }
            let part = from_units(interp, &text[start..total])?;
            let part = interp.box_alloc(interp.try_string_wtf8(part))?;
            interp.try_push(&mut parts, part)?;
        }
    }
    let limited = if parts.len() <= limit as usize {
        parts
    } else {
        let mut limited = Vec::new();
        for part in parts.into_iter().take(limit as usize) {
            interp.try_push(&mut limited, part)?;
        }
        limited
    };
    let array = interp.box_alloc(interp.try_new_array(limited))?;
    Ok(Value::Object(array))
}

fn concat(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let mut text = units(interp, &text)?;
    for value in args {
        // `ToString`, not `Value::to_js_string`: the total convertor renders an object as
        // `[object Object]` without running `ToPrimitive`, so `"".concat(Object(Symbol()))`
        // answered `[object Object]` where `Symbol.prototype.toString` should have been
        // consulted. `to_string_strict` is the spec operation (and refuses a bare symbol).
        let piece = interp.to_string_strict(value)?;
        append_units(interp, &mut text, &crate::value::Wtf8::new(piece))?;
    }
    let text = from_units(interp, &text)?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// `String.prototype.replace(searchValue, replaceValue)` — §22.1.3.18.
fn replace(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    replace_shared(interp, this, args, false)
}

/// `String.prototype.replaceAll(searchValue, replaceValue)` — §22.1.3.19.
///
/// Differs from `replace` in exactly two places, both of them in the shared body: a
/// `RegExp` without `g` is a `TypeError` instead of replacing once, and the search loops.
fn replace_all(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    replace_shared(interp, this, args, true)
}

/// The steps `replace` and `replaceAll` share, with `every` deciding the loop.
///
/// **The order of the observable steps is the point, and it is not the order the code reads
/// in**: `RequireObjectCoercible(this)`, then `IsRegExp` and the `g` check, then
/// `GetMethod(searchValue, @@replace)`, and only *then* `ToString(this)`, then
/// `ToString(searchValue)`, then `ToString(replaceValue)`. test262 counts each conversion
/// separately (`searchValue-tostring-abrupt.js`), so converting the receiver up front — as
/// this did before — both converts something the spec has not asked for yet and, on a
/// poisoned receiver, throws from the wrong step.
fn replace_shared(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    every: bool,
) -> JsResult<Value> {
    // Step 1. The receiver is only *checked* here; its conversion waits for step 3.
    require_object_coercible(interp, &this)?;
    // Step 2a-b. `replaceAll` refuses a non-global `RegExp` before anything else happens,
    // `@@replace` lookup included: `searchValue-flags-no-g-throws.js` poisons both `this`
    // and `replaceValue` to prove no conversion ran first.
    let search_value = arg(args, 0);
    if every && !search_value.is_nullish() && is_regexp(interp, &search_value)? {
        let flags = match search_value.as_object() {
            Some(object) => interp
                .get_property(object, "flags")?
                .unwrap_or(Value::Undefined),
            None => Value::Undefined,
        };
        // `RequireObjectCoercible(flags)`: a `RegExp` whose `flags` was deleted throws a
        // `TypeError` about conversion, not about the missing `g`.
        if flags.is_nullish() {
            return Err(interp.type_error("cannot convert to object"));
        }
        let flags = interp.checked_to_wtf8(&flags)?;
        let flags = units(interp, &flags)?;
        if !flags.contains(&u16::from(b'g')) {
            return Err(interp.type_error("regexp must have the 'g' flag"));
        }
    }
    // Step 2c. Exactly two arguments reach `@@replace`, whether or not the caller passed
    // them: `''.replace(searchValue)` calls it with `(this, undefined)`.
    let call_args = [search_value.clone(), arg(args, 1)];
    if let Some(result) = symbol_dispatch(interp, &this, WellKnown::Replace, &call_args)? {
        return Ok(result);
    }
    // Step 3. Now the receiver converts. Its *units* are taken, not a `String`: the loop
    // indexes code units and the output is rebuilt from them, so an unpaired surrogate has
    // to survive the round trip.
    let text = wtf8_of(interp, &this)?;
    let text = units(interp, &text)?;
    // Step 4.
    let pattern = interp.checked_to_wtf8(&search_value)?;
    let pattern = units(interp, &pattern)?;
    // Step 5-6: a callable replacement is called, and only a non-callable one is converted
    // — but that conversion happens even when nothing matches
    // (`replaceValue-evaluation-order.js` counts exactly one `toString` on a receiver the
    // pattern never matches).
    let replace_value = arg(args, 1);
    let function = match &replace_value {
        Value::Object(object) if object.is_callable() => Some(Value::Object(object.clone())),
        _ => None,
    };
    let template = match &function {
        Some(_) => None,
        None => Some(interp.checked_to_wtf8(&replace_value)?),
    };
    let template_units = match &template {
        Some(template) => Some(units(interp, template)?),
        None => None,
    };
    let mut out = interp.try_vec_with_capacity(text.len())?;
    let mut end_of_last_match = 0usize;
    let mut first = true;
    loop {
        let position = if pattern.is_empty() {
            // An empty pattern matches at every index, the end included, and the step is one
            // *code unit* — which is why `"🐱".replaceAll("", "-")` inserts between the two
            // halves of the pair.
            if first {
                Some(0)
            } else if end_of_last_match >= text.len() {
                None
            } else {
                Some(end_of_last_match + 1)
            }
        } else {
            find_units(&text, &pattern, end_of_last_match)
        };
        let Some(position) = position else {
            break;
        };
        append_unit_slice(interp, &mut out, &text[end_of_last_match..position])?;
        match (&function, &template) {
            (Some(function), _) => {
                let matched = from_units(
                    interp,
                    text.get(position..position + pattern.len())
                        .unwrap_or_default(),
                )?;
                let whole = from_units(interp, &text)?;
                let result = interp.call_value(
                    function.clone(),
                    Value::Undefined,
                    vec![
                        interp.box_alloc(interp.try_string_wtf8(matched))?,
                        Value::Int(position as i32),
                        interp.box_alloc(interp.try_string_wtf8(whole))?,
                    ],
                )?;
                let result = interp.checked_to_wtf8(&result)?;
                append_units(interp, &mut out, &result)?;
            }
            (None, Some(_)) => {
                let substitution = Substitution {
                    input: &text,
                    matched: text
                        .get(position..position + pattern.len())
                        .unwrap_or_default(),
                    position,
                    match_len: pattern.len(),
                    // A string pattern has no capture groups, which is what makes `$1` and
                    // `$<name>` literal text rather than empty expansions.
                    captures: &[],
                    names: None,
                };
                let template_units = template_units
                    .as_deref()
                    .expect("a string replacement has a converted template");
                let length = substitution_len_units(template_units, &substitution);
                if out.len().saturating_add(length) > crate::value::JS_STRING_LEN_MAX {
                    return Err(interp.range_error("invalid string length"));
                }
                // Measure first, then reserve, so the walk itself never grows the buffer.
                out.try_reserve(length)
                    .map_err(|_| interp.out_of_memory())?;
                get_substitution_units(&mut out, template_units, &substitution);
            }
            (None, None) => unreachable!("a replacement is either callable or converted"),
        }
        end_of_last_match = position + pattern.len();
        first = false;
        if !every {
            break;
        }
    }
    // Nothing matched: the receiver comes back as it was, not rebuilt.
    if first {
        let text = from_units(interp, &text)?;
        return interp.box_alloc(interp.try_string_wtf8(text));
    }
    append_unit_slice(
        interp,
        &mut out,
        text.get(end_of_last_match..).unwrap_or_default(),
    )?;
    let out = from_units(interp, &out)?;
    interp.box_alloc(interp.try_string_wtf8(out))
}

/// `StringIndexOf` over code units, starting at `from`.
fn find_units(text: &[u16], pattern: &[u16], from: usize) -> Option<usize> {
    // `windows` over the haystack rather than a two-pointer scan: this runs once per match,
    // not once per character, and the slice comparison compiles to a `memcmp`.
    if pattern.is_empty() || pattern.len() > text.len() || from > text.len() - pattern.len() {
        return None;
    }
    text[from..]
        .windows(pattern.len())
        .position(|window| window == pattern)
        .map(|offset| from + offset)
}

/// `IsRegExp` — §7.2.6, which is *not* the internal-slot test.
///
/// `@@match` overrides the answer: an object with `[Symbol.match]: false` is not a regexp
/// for `replaceAll`'s purposes even when it is one, and a plain object with
/// `[Symbol.match]: true` is. Reading the slot first would make
/// `searchValue-get-flags-abrupt.js`'s plain-object cases unreachable.
pub(crate) fn is_regexp(interp: &mut Interp<'_>, value: &Value) -> JsResult<bool> {
    let Some(object) = value.as_object() else {
        return Ok(false);
    };
    let matcher =
        interp.get_property_key(object, &interp.realm.well_known_key(WellKnown::Match))?;
    if let Some(matcher) = matcher
        && !matches!(matcher, Value::Undefined)
    {
        return Ok(matcher.to_boolean());
    }
    Ok(object.regexp().is_some())
}

/// `RequireObjectCoercible` — refuses the two nullish values and nothing else.
fn require_object_coercible(interp: &Interp<'_>, value: &Value) -> JsResult<()> {
    match value {
        Value::Null => Err(interp.type_error("cannot convert null to a string")),
        Value::Undefined => Err(interp.type_error("cannot convert undefined to a string")),
        _ => Ok(()),
    }
}

/// Hand `args` to the pattern's `Symbol.replace`-style method, when it has one.
///
/// This is how a `RegExp` (or any object that opts in) gets to define what `replace` and
/// friends mean, and it is why `String.prototype.split` needs no regexp knowledge of its
/// own.
fn symbol_dispatch(
    interp: &mut Interp<'_>,
    this: &Value,
    which: WellKnown,
    args: &[Value],
) -> JsResult<Option<Value>> {
    let pattern = arg(args, 0);
    let Some(object) = pattern.as_object() else {
        return Ok(None);
    };
    let method = interp.get_property_key(object, &interp.realm.well_known_key(which))?;
    let Some(method) = method else {
        return Ok(None);
    };
    if matches!(method, Value::Undefined | Value::Null) {
        return Ok(None);
    }
    let mut call_args: Vec<Value> =
        interp.try_vec_with_capacity(1 + args.len().saturating_sub(1))?;
    interp.try_push(&mut call_args, this.clone())?;
    for value in args.iter().skip(1) {
        interp.try_push(&mut call_args, value.clone())?;
    }
    let result = interp.call_value(method, pattern, call_args)?;
    Ok(Some(result))
}

/// `String.prototype.match(pattern)`.
///
/// §22.2.6.8, followed step for step, because the order decides which user code runs:
/// `@@match` is consulted *before* `ToString(this)`, the regexp is created from
/// `undefined` (so `"abc".match()` is `[""]`), and the dispatch then runs again on it (so a
/// subclass's override is reached).
fn match_method(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    require_object_coercible(interp, &this)?;
    let pattern = arg(args, 0);
    if !matches!(pattern, Value::Undefined | Value::Null)
        && let Some(result) = symbol_dispatch(interp, &this, WellKnown::Match, args)?
    {
        return Ok(result);
    }
    let text = text_of(interp, &this)?;
    let text = interp.box_alloc(interp.try_string(text))?;
    invoke_builtin_dispatch(interp, WellKnown::Match, pattern, text, false)
}

/// `String.prototype.matchAll(pattern)`.
///
/// §22.2.6.9. The `g` check is the part that used to be missing, and it is why
/// `"a1".matchAll(/\d/)` must be a `TypeError` even though `RegExp.prototype[@@matchAll]`
/// itself accepts a non-global pattern: the *string* method requires the flag, and it
/// requires it **before** looking up `@@matchAll`.
fn match_all(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    require_object_coercible(interp, &this)?;
    let pattern = arg(args, 0);
    if !matches!(pattern, Value::Undefined | Value::Null) {
        if crate::builtins::string::is_regexp(interp, &pattern)? {
            let Value::Object(object) = &pattern else {
                return Err(interp.type_error("a regexp is not an object"));
            };
            let flags = interp
                .get_property(object, "flags")?
                .unwrap_or(Value::Undefined);
            require_object_coercible(interp, &flags)?;
            let flags = interp.checked_to_wtf8(&flags)?;
            if !flags.as_str().is_some_and(|flags| flags.contains('g')) {
                return Err(interp.type_error("regexp must have the 'g' flag"));
            }
        }
        if let Some(result) = symbol_dispatch(interp, &this, WellKnown::MatchAll, args)? {
            return Ok(result);
        }
    }
    let text = text_of(interp, &this)?;
    let text = interp.box_alloc(interp.try_string(text))?;
    invoke_builtin_dispatch(interp, WellKnown::MatchAll, pattern, text, true)
}

/// `String.prototype.search(pattern)`.
fn search(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    require_object_coercible(interp, &this)?;
    let pattern = arg(args, 0);
    if !matches!(pattern, Value::Undefined | Value::Null)
        && let Some(result) = symbol_dispatch(interp, &this, WellKnown::Search, args)?
    {
        return Ok(result);
    }
    let text = text_of(interp, &this)?;
    let text = interp.box_alloc(interp.try_string(text))?;
    invoke_builtin_dispatch(interp, WellKnown::Search, pattern, text, false)
}

/// The last step of `match`/`matchAll`/`search`: `Invoke(RegExpCreate(P, flags), @@which, «S»)`.
///
/// `flags` is `""` except for `matchAll`, which forces `"g"` — that is what makes
/// `"a1b2".matchAll("\\d")` yield two matches from a *string* pattern.
fn invoke_builtin_dispatch(
    interp: &mut Interp<'_>,
    which: WellKnown,
    pattern: Value,
    text: Value,
    force_global: bool,
) -> JsResult<Value> {
    let source = match pattern {
        Value::Undefined => crate::value::Wtf8::new(""),
        other => interp.checked_to_wtf8(&other)?,
    };
    let flags = if force_global { "g" } else { "" };
    let regexp = crate::builtins::regexp::new_regexp(interp, &source, flags)?;
    let key = interp.realm.well_known_key(which);
    let method = interp.get_property_key(&regexp, &key)?;
    let Some(Value::Object(method)) = method else {
        return Err(interp.type_error("RegExp.prototype has no such symbol method"));
    };
    interp.call_value(Value::Object(method), Value::Object(regexp), vec![text])
}

// ---------------------------------------------------------------------------
// Case, whitespace, repetition
// ---------------------------------------------------------------------------

/// `String.prototype.normalize([form])` — the four Unicode Normalization Forms.
///
/// The argument is read *after* the receiver is converted, because §22.1.3.13 does
/// `RequireObjectCoercible`, then `ToString`, then `ToString(form)`: `"x".normalize({toString
/// (){throw …}})` therefore throws from the receiver's conversion first, and
/// `null.normalize(bad)` is a TypeError about the receiver rather than a RangeError.
fn normalize(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Not `text_of`: a receiver may hold an unpaired surrogate, which normalization carries
    // through rather than flattening to U+FFFD.
    let text = wtf8_of(interp, &this)?;
    let form = match arg(args, 0) {
        // `undefined` — written, or absent — means NFC. The spec's default is on the
        // parameter, so it is the *value* that matters, not how many arguments arrived.
        Value::Undefined => Form::Nfc,
        value => {
            // `checked_to_wtf8` is `ToString`, which refuses a Symbol; `to_js_string` is
            // `String()`, which turns one into `"Symbol(…)"` and would make
            // `normalize(Symbol())` a RangeError instead of the TypeError it must be.
            let name = interp.checked_to_wtf8(&value)?;
            // A form holding an unpaired surrogate has no `&str` form, so it can never name
            // one of the four and falls through to the same RangeError.
            match name.as_str().and_then(Form::parse) {
                Some(form) => form,
                // The message is the reference's; the spec gives none, and a script that
                // catches this only looks at `name`.
                None => return Err(interp.range_error("bad normalization form")),
            }
        }
    };
    let text = try_normalize(&text, form).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// `String.prototype.isWellFormed()` — §22.1.3.10.
///
/// The only question is whether the string has an unpaired surrogate, which is exactly what
/// [`crate::value::Wtf8::is_valid`] records when the string is built.
fn is_well_formed(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(Value::Bool(wtf8_of(interp, &this)?.is_valid()))
}

/// `String.prototype.toWellFormed()` — §22.1.3.30: every unpaired surrogate becomes U+FFFD.
///
/// The replacement is per *code point*, not per code unit: a valid pair is one code point and
/// must survive whole, so a high surrogate is left alone only when the next unit is its low
/// partner.
fn to_well_formed(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    if text.is_valid() {
        // Already well-formed: nothing to replace, and no reason to rebuild the bytes.
        return interp.box_alloc(interp.try_string_wtf8(text));
    }
    let units = units(interp, &text)?;
    let mut out = interp.try_vec_with_capacity(units.len())?;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && units
                .get(index + 1)
                .is_some_and(|low| (0xDC00..=0xDFFF).contains(low))
        {
            interp.try_push(&mut out, unit)?;
            interp.try_push(&mut out, units[index + 1])?;
            index += 2;
        } else if (0xD800..=0xDFFF).contains(&unit) {
            interp.try_push(&mut out, 0xFFFD)?;
            index += 1;
        } else {
            interp.try_push(&mut out, unit)?;
            index += 1;
        }
    }
    let text = from_units(interp, &out)?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// Annex B `CreateHTML(this, tag, attribute, value)` (§B.2.3.2).
///
/// The escaping is one-sided on purpose: the *tag* and the *attribute name* are literals
/// from each method, never escaped, while the attribute *value* has every `"` replaced by
/// `&quot;` — nothing else, not `<`, not `&`. `"x".anchor('a"b')` is
/// `<a name="a&quot;b">x</a>` in the reference and here.
///
/// One deliberate difference from the reference: `"x".link()` (no argument) yields
/// `<a>x</a>` here, because step 3 of `CreateHTML` says an `undefined` value means the
/// attribute is omitted. The reference throws "null or undefined are forbidden" — a
/// deviation nobody noticed because test262 has zero tests for this family, which is also
/// why these are recorded as parity work rather than as a fix.
fn create_html(
    interp: &mut Interp<'_>,
    this: &Value,
    tag: &str,
    attribute: Option<&str>,
    value: Option<&Value>,
) -> JsResult<Value> {
    let text = text_of(interp, this)?;
    let attribute_value = match (attribute, value) {
        (Some(attribute), Some(value)) if !matches!(value, Value::Undefined) => {
            let bytes = interp.checked_to_wtf8(value)?;
            let text = crate::value::try_wtf8_to_string_lossy(&bytes)
                .map_err(|_| interp.out_of_memory())?;
            Some((attribute, text))
        }
        _ => None,
    };
    let mut needed = tag
        .len()
        .saturating_mul(2)
        .saturating_add(5)
        .saturating_add(text.len());
    if let Some((attribute, value)) = &attribute_value {
        needed = needed
            .saturating_add(attribute.len())
            .saturating_add(4)
            // Every byte of the value can be a `"`, and each becomes `&quot;`.
            .saturating_add(value.len().saturating_mul(6));
    }
    let mut result = String::new();
    result
        .try_reserve(needed)
        .map_err(|_| interp.out_of_memory())?;
    result.push('<');
    result.push_str(tag);
    if let Some((attribute, value)) = &attribute_value {
        result.push(' ');
        result.push_str(attribute);
        result.push_str("=\"");
        for ch in value.chars() {
            if ch == '"' {
                result.push_str("&quot;");
            } else {
                result.push(ch);
            }
        }
        result.push('"');
    }
    result.push('>');
    result.push_str(&text);
    result.push_str("</");
    result.push_str(tag);
    result.push('>');
    interp.box_alloc(interp.try_string(result))
}

fn anchor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "a", Some("name"), Some(&arg(args, 0)))
}

fn big(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "big", None, None)
}

fn blink(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "blink", None, None)
}

fn bold(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "b", None, None)
}

fn fixed(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "tt", None, None)
}

fn fontcolor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "font", Some("color"), Some(&arg(args, 0)))
}

fn fontsize(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "font", Some("size"), Some(&arg(args, 0)))
}

fn italics(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "i", None, None)
}

fn link(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "a", Some("href"), Some(&arg(args, 0)))
}

fn small(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "small", None, None)
}

fn strike(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "strike", None, None)
}

fn sub(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "sub", None, None)
}

fn sup(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    create_html(interp, &this, "sup", None, None)
}

/// Case-map the receiver without flattening unpaired surrogates.
///
/// Rust's `String::to_uppercase` (and `to_lowercase`) cannot represent a lone surrogate and
/// `text_of` would have replaced it with U+FFFD. ECMAScript leaves a lone surrogate
/// unchanged, so decode UTF-16 units here and map only well-formed scalar values.
///
/// The eight identity mappings below are the cases where the toolchain's Unicode 18 tables
/// disagree with the Unicode 17 tables the conformance suite targets. U+0277/U+027C and
/// U+AB4B/U+AB4C were unassigned in 17 (so they map to themselves), while 18 added
/// lowercase/uppercase partners for them. U+A7DD, U+A7E2, U+AB6C and U+AB6D are the
/// corresponding new partners, likewise unassigned in 17.
const CASE_IDENTITY_17: [u32; 8] = [
    0x0277, 0x027C, 0xAB4B, 0xAB4C, 0xA7DD, 0xA7E2, 0xAB6C, 0xAB6D,
];

fn case_mapped(interp: &mut Interp<'_>, this: Value, upper: bool) -> JsResult<Value> {
    let text = wtf8_of(interp, &this)?;
    let units = units(interp, &text)?;
    let mut out = interp.try_vec_with_capacity(units.len())?;
    let cased =
        quickjs_regexp::unicode::lookup("Cased").expect("the Unicode property tables define Cased");
    let case_ignorable = quickjs_regexp::unicode::lookup("Case_Ignorable")
        .expect("the Unicode property tables define Case_Ignorable");
    let mut index = 0;
    while index < units.len() {
        let (code_point, width) = code_point_at_units(&units, index);
        let end = index + width;
        if (0xD800..=0xDFFF).contains(&code_point) {
            for unit in &units[index..end] {
                interp.try_push(&mut out, *unit)?;
            }
            index = end;
            continue;
        }
        if CASE_IDENTITY_17.contains(&code_point) {
            // These are all BMP scalar values, so one unit reproduces the code point.
            interp.try_push(&mut out, code_point as u16)?;
            index = end;
            continue;
        }
        let ch = char::from_u32(code_point).expect("surrogates were handled above");
        if !upper
            && code_point == u32::from('Σ')
            && final_sigma(&units, index, end, cased, case_ignorable)
        {
            interp.try_push(&mut out, 'ς' as u16)?;
            index = end;
            continue;
        }
        let mut buffer = [0u16; 2];
        if upper {
            for mapped in ch.to_uppercase() {
                for unit in mapped.encode_utf16(&mut buffer).iter().copied() {
                    interp.try_push(&mut out, unit)?;
                }
            }
        } else {
            for mapped in ch.to_lowercase() {
                for unit in mapped.encode_utf16(&mut buffer).iter().copied() {
                    interp.try_push(&mut out, unit)?;
                }
            }
        }
        index = end;
    }
    let text = from_units(interp, &out)?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// The scalar at `at`, or a lone surrogate on its own.
fn code_point_at_units(units: &[u16], at: usize) -> (u32, usize) {
    let unit = units[at];
    if (0xD800..=0xDBFF).contains(&unit)
        && units
            .get(at + 1)
            .is_some_and(|low| (0xDC00..=0xDFFF).contains(low))
    {
        (
            0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(units[at + 1]) - 0xDC00),
            2,
        )
    } else {
        (u32::from(unit), 1)
    }
}

/// Whether the `Σ` spanning `start..end` has the Unicode `Final_Sigma` context.
fn final_sigma(
    units: &[u16],
    start: usize,
    end: usize,
    cased: quickjs_regexp::unicode::Property,
    case_ignorable: quickjs_regexp::unicode::Property,
) -> bool {
    let mut before = start;
    let preceded_by_cased = loop {
        if before == 0 {
            break false;
        }
        let (code_point, previous) = code_point_before(units, before);
        before = previous;
        if case_ignorable.holds(code_point) {
            continue;
        }
        break cased.holds(code_point);
    };
    if !preceded_by_cased {
        return false;
    }
    let mut after = end;
    while after < units.len() {
        let (code_point, width) = code_point_at_units(units, after);
        after += width;
        if case_ignorable.holds(code_point) {
            continue;
        }
        // A cased code point after the ignorable run makes this a medial sigma.
        return !cased.holds(code_point);
    }
    true
}

fn code_point_before(units: &[u16], end: usize) -> (u32, usize) {
    let unit = units[end - 1];
    if (0xDC00..=0xDFFF).contains(&unit) && end >= 2 && (0xD800..=0xDBFF).contains(&units[end - 2])
    {
        (
            0x10000 + ((u32::from(units[end - 2]) - 0xD800) << 10) + (u32::from(unit) - 0xDC00),
            end - 2,
        )
    } else {
        (u32::from(unit), end - 1)
    }
}

fn to_upper_case(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    case_mapped(interp, this, true)
}

/// The language subtag of the first requested locale, canonicalized — `None` when the call
/// named no locale, which selects the unconditional mapping.
///
/// `validates-all-locale-identifiers.js` requires the *whole* list to be validated even
/// though only the first entry is used, so this goes through the same
/// `CanonicalizeLocaleList` every other `Intl` entry point uses: a bad tag anywhere in the
/// list is a `RangeError`.
#[cfg(feature = "intl")]
fn case_language(interp: &mut Interp<'_>, args: &[Value]) -> JsResult<Option<String>> {
    let locales = crate::builtins::intl::canonicalize_locale_list(interp, arg(args, 0))?;
    let Some(first) = locales.first() else {
        return Ok(None);
    };
    let end = first.find('-').unwrap_or(first.len());
    Ok(Some(first[..end].to_string()))
}

#[cfg(not(feature = "intl"))]
fn case_language(_interp: &mut Interp<'_>, _args: &[Value]) -> JsResult<Option<String>> {
    Ok(None)
}

fn to_locale_lower_case(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let language = case_language(interp, args)?;
    #[cfg(feature = "intl")]
    let mapped = quickjs_intl::intl::casemap::lowercase(&text, language.as_deref());
    #[cfg(not(feature = "intl"))]
    let mapped = {
        let _ = language;
        text.to_lowercase()
    };
    interp.box_alloc(interp.try_string(mapped))
}

fn to_locale_upper_case(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let language = case_language(interp, args)?;
    #[cfg(feature = "intl")]
    let mapped = quickjs_intl::intl::casemap::uppercase(&text, language.as_deref());
    #[cfg(not(feature = "intl"))]
    let mapped = {
        let _ = language;
        text.to_uppercase()
    };
    interp.box_alloc(interp.try_string(mapped))
}

fn to_lower_case(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    case_mapped(interp, this, false)
}

fn trim(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let trimmed = crate::value::try_wtf8_from_str(text.trim_matches(is_js_whitespace))
        .map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(trimmed))
}

fn trim_start(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let trimmed = crate::value::try_wtf8_from_str(text.trim_start_matches(is_js_whitespace))
        .map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(trimmed))
}

fn trim_end(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    let trimmed = crate::value::try_wtf8_from_str(text.trim_end_matches(is_js_whitespace))
        .map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(trimmed))
}

fn repeat(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = text_of(interp, &this)?;
    // §22.1.3.18 step 3 is `ToIntegerOrInfinity(count)`, which is observable: a Symbol is a
    // `TypeError` and a throwing `valueOf` propagates
    // (`return-abrupt-from-count-as-symbol`, `return-abrupt-from-count`). A raw
    // `arg_number_int` answered `NaN` for both and repeated zero times.
    let number = arg_integer_or(interp, args, 0, 0.0)?;
    if number < 0.0 || number.is_infinite() {
        // A negative count and an infinite one are both `RangeError`
        // (`count-is-infinity-throws`).
        return Err(interp.range_error("repeat count must be positive and finite"));
    }
    let count = number as usize;
    // `String.prototype.repeat` must not build an impossible string.
    if !text.is_empty() && count.saturating_mul(text.len()) > (1 << 30) {
        return Err(interp.range_error("repeated string is too long"));
    }
    // One allocation whose size comes straight from script: `--memory-limit` has to refuse
    // it *before* `str::repeat` asks the allocator for half a gigabyte. The 1 GiB cap above
    // is a `RangeError` and stays one — this is the memory limit, which is a different
    // question (`'x'.repeat(1 << 29)` is a legal string that does not fit).
    interp.reserve(text.len().saturating_mul(count))?;
    let repeated = crate::value::try_wtf8_repeat(&crate::value::Wtf8::new(text), count)
        .map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(repeated))
}

fn pad_start(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    pad(interp, this, args, true)
}

fn pad_end(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    pad(interp, this, args, false)
}

fn pad(interp: &mut Interp<'_>, this: Value, args: &[Value], at_start: bool) -> JsResult<Value> {
    // §22.1.3.17 converts in a fixed order — `ToString(this)`, `ToLength(maxLength)`,
    // `ToString(fillString)` — and each conversion is observable, so an object with a
    // `valueOf` or `toString` has to be consulted rather than read as a primitive.
    let text = wtf8_of(interp, &this)?;
    let target = match arg(args, 0) {
        Value::Undefined => 0,
        value => {
            // `ToLength`: `ToIntegerOrInfinity` clamped into `[0, 2^53-1]`. A NaN arriving
            // from an unhelpful `valueOf` casts to 0, which is the same answer.
            let number = interp.to_js_number(&value)?;
            number.trunc().clamp(0.0, 9007199254740991.0) as usize
        }
    };
    let filler = match args.get(1) {
        None | Some(Value::Undefined) => crate::value::Wtf8::new(" "),
        // `ToString`, which refuses a Symbol — `to_js_string` would have produced
        // `"Symbol()"` as the filler and padded with it.
        Some(value) => interp.checked_to_wtf8(value)?,
    };
    let current = text.utf16_len();
    if target <= current || filler.is_empty() {
        return interp.box_alloc(interp.try_string_wtf8(text));
    }
    let needed = target - current;
    if needed > crate::value::JS_STRING_LEN_MAX {
        return Err(interp.range_error("invalid string length"));
    }
    // The padding is cut at a *code unit* boundary, so half of a surrogate pair is a legal
    // result: `'abc'.padStart(6, '\uD83D\uDCA9')` ends in a lone high surrogate, which the
    // reference produces and `String::from_utf16_lossy` would have turned into U+FFFD.
    let filler_units =
        crate::value::try_wtf8_to_units(&filler).map_err(|_| interp.out_of_memory())?;
    // The padding is built in one Rust loop whose trip count comes from `maxLength`, so
    // `--memory-limit` has to be told *before* the allocation, not after it.
    let mut padding: Vec<u16> = interp.try_vec_with_capacity(needed)?;
    while padding.len() < needed {
        interp.check_memory_limit()?;
        let take = (needed - padding.len()).min(filler_units.len());
        padding.extend_from_slice(&filler_units[..take]);
    }
    let mut joined = interp.try_vec_with_capacity(current + needed)?;
    let text_units = crate::value::try_wtf8_to_units(&text).map_err(|_| interp.out_of_memory())?;
    if at_start {
        joined.extend_from_slice(&padding);
    }
    joined.extend_from_slice(&text_units);
    if !at_start {
        joined.extend_from_slice(&padding);
    }
    // `Wtf8::from_units` folds a surrogate pair that happens to meet at the seam, which is
    // exactly what the concatenation means: the units are adjacent, so they *are* a pair.
    let joined = crate::value::try_wtf8_from_units(&joined).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(joined))
}

/// `String.prototype.toString` and `valueOf`: `thisStringValue`, a real brand check.
///
/// These two are the *only* `String.prototype` methods that refuse a non-string receiver
/// (§22.1.3.28): `String.prototype.toString.call(123)` is a `TypeError` while
/// `String.prototype.trim.call(123)` is `"123"`.
///
/// They also have to be the brand check for a mechanical reason: they are what
/// `ToPrimitive` calls on a boxed string, so routing them through `ToString` would ask
/// `ToPrimitive` for the string while already inside `ToPrimitive` — unbounded recursion,
/// which is how the process aborted before this was split apart.
fn to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // A **brand check**, which is why this cannot go through `string_object` (the generic
    // `ToString` path): it is what `ToPrimitive` reaches for a boxed string, so converting
    // here would ask `ToPrimitive` for the string from inside `ToPrimitive`.
    let text = match &this {
        Value::String(text) => text.clone(),
        Value::Object(object) => match interp.internal_get(object, "_value") {
            Some(Value::String(text)) => text,
            _ => return Err(interp.type_error("String.prototype.toString requires a string")),
        },
        _ => return Err(interp.type_error("String.prototype.toString requires a string")),
    };
    let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
    let text = crate::value::try_wtf8_clone(bytes).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// §7.1.11 `ToUint16`, through `ToNumber`.
///
/// `ToNumber` is the observable half (`ToPrimitive`, and a `TypeError` for a BigInt), and
/// the modulo is the other: `ToUint16(Infinity)` is `0`, and `-1` is `65535`.
fn to_uint16(interp: &mut Interp<'_>, value: &Value) -> JsResult<u16> {
    let number = interp.to_js_number(value)?;
    if !number.is_finite() {
        return Ok(0);
    }
    let modulo = number.trunc().rem_euclid(65536.0);
    Ok(modulo as u16)
}
