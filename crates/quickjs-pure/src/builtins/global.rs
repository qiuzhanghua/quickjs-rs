//! The global functions and `console`.
//!
//! `print` and `console` are host additions (the reference's CLI provides them), so
//! they live here with the language-defined globals rather than in a separate host
//! module.

use crate::builtins::number;
use crate::builtins::{arg, define_method};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, NativeFn, Property};
use crate::value::Value;
use js_gc::Gc;

/// Install the global functions, constants and `console`.
pub fn install(interp: &mut Interp<'_>, boolean_proto: &Gc<JsObject>) {
    number::install_boolean(interp, boolean_proto);
    let global = interp.realm.global.clone();

    // §21.1.2.13/§21.1.2.12: the global `parseInt`/`parseFloat` are the *same function
    // objects* as `Number.parseInt`/`Number.parseFloat`, so they are taken from the Number
    // constructor rather than defined twice. `Number` is installed before this runs
    // (`builtins::mod`), and both are fallible only if `Number` were missing.
    for (name, length, func) in [
        ("isNaN", 1, number::global_is_nan as NativeFn),
        ("isFinite", 1, number::global_is_finite),
        ("eval", 1, eval),
        // The host-facing collector hook. Not a language global: it is installed under a
        // double-underscore name and the `$262` harness object exposes it as `gc`, which is
        // how a test asks for a collection. A script has no other way to request one, and
        // the reference's `$262.gc` is the same arrangement.
        ("__gc", 0, gc),
        ("encodeURIComponent", 1, encode_uri_component),
        ("decodeURIComponent", 1, decode_uri_component),
        ("encodeURI", 1, encode_uri),
        ("decodeURI", 1, decode_uri),
        // `escape`/`unescape` are Annex B, not removed: they are still in every engine and
        // test262 checks them (`test/built-ins/escape`, `…/unescape`).
        ("escape", 1, escape),
        ("unescape", 1, unescape),
    ] {
        define_method(&global, name, length, func, interp);
    }
    for name in ["parseInt", "parseFloat"] {
        let value = interp
            .realm
            .global
            .own_property("Number")
            .and_then(|property| property.value)
            .and_then(|value| value.as_object().cloned())
            .and_then(|number| number.own_property(name))
            .and_then(|property| property.value);
        if let Some(value) = value {
            global.define(name, Property::with_attributes(value, true, false));
        }
    }
    // `eval` is special-cased in the reference: a *direct* `eval(...)` compiles to an
    // opcode rather than a call, so it never appears as a frame in a stack trace.
    // Ours reaches the same native through an ordinary call, so the marker tells the
    // interpreter to leave that frame out and keep the trace identical.
    if let Some(property) = global.own_property("eval")
        && let Some(Value::Object(eval_fn)) = property.value
    {
        eval_fn.define(
            "_frame_less",
            Property::with_attributes(Value::Bool(true), false, false),
        );
    }

    // `print` and `console` are what the CLI adds; nothing in the language needs
    // them, but every script in the reference's test suite uses them.
    let print = interp.new_native("print", 0, js_print);
    global.define_data("print", Value::Object(print.clone()));
    let console = interp.new_object(Some(interp.realm.object_proto.clone()));
    for name in ["log", "info", "debug", "warn", "error"] {
        console.define_data(name, Value::Object(print.clone()));
    }
    global.define_data("console", Value::Object(console));
    // `globalThis` is `{ writable: true, enumerable: false, configurable: true }`
    // (`global/property-descriptor`); `define_data` would make it enumerable.
    global.define(
        "globalThis",
        Property::with_attributes(Value::Object(global.clone()), true, false),
    );

    for (name, value) in [
        ("undefined", Value::Undefined),
        ("NaN", Value::Float(f64::NAN)),
        ("Infinity", Value::Float(f64::INFINITY)),
    ] {
        global.define(name, Property::with_attributes(value, false, false));
    }
}

/// `print(...)`: join the arguments with a space and write a line.
///
/// `undefined` is the result, so `print(print(1))` prints two lines.
fn js_print(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let mut line = String::new();
    for (index, argument) in args.iter().enumerate() {
        if index > 0 {
            line.push(' ');
        }
        line.push_str(&crate::interp::debug_display(interp, argument));
    }
    line.push('\n');
    interp.output.push_str(&line);
    // Straight through to the host, flushed per line, so output is visible as it happens
    // rather than when the script ends. Dropping the error is deliberate: `print` cannot
    // report a broken pipe to the script, and the reference ignores write failures too.
    if let Some(sink) = interp.output_sink.as_mut() {
        let _ = sink.write_all(line.as_bytes());
        let _ = sink.flush();
    }
    Ok(Value::Undefined)
}

/// `eval(source)`.
///
/// Direct `eval` is specified to see the calling scope, which needs the compiler to
/// emit a variable-environment hand-off. This implementation evaluates in global
/// scope only, which is correct for `eval("1+1")` — what the test suite uses — and
/// wrong for a direct eval that closes over local variables.
fn eval(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let source = match args.first() {
        Some(Value::String(text)) => eval_source_text(interp, text.wtf8())?,
        // Anything that is not a string is returned unchanged, per the spec.
        Some(other) => return Ok(other.clone()),
        None => return Ok(Value::Undefined),
    };
    interp.eval_in_global(&source)
}

/// Turn an eval source string into `&str` input for the parser without changing how a lone
/// surrogate behaves in a regular expression literal.
///
/// The parser's source is UTF-8, so a lone surrogate has to be spelled as an escape. In a
/// string literal or a non-Unicode pattern `\uXXXX` denotes the same code unit, but in a
/// `u`/`v` pattern it is an *escape* and can pair with the escape before it. A raw
/// surrogate, which `eval` was given, cannot pair. The baseline `to_source_text` therefore
/// turned `/\\uD83D<raw DC38>/u` into `/\uD83D\uDC38/u`, which matched a pair where the
/// spec requires no match. Inside those literals spell the code unit as a braced escape
/// instead: `\u{DC38}` does not pair with `\uD83D`.
fn eval_source_text(interp: &mut Interp<'_>, text: &crate::value::Wtf8) -> JsResult<String> {
    let units = crate::value::try_wtf8_to_units(text).map_err(|_| interp.out_of_memory())?;
    let mut has_lone = false;
    for (index, unit) in units.iter().enumerate() {
        if (0xD800..=0xDBFF).contains(unit) {
            if !matches!(units.get(index + 1), Some(0xDC00..=0xDFFF)) {
                has_lone = true;
                break;
            }
        } else if (0xDC00..=0xDFFF).contains(unit)
            && (index == 0 || !(0xD800..=0xDBFF).contains(&units[index - 1]))
        {
            has_lone = true;
            break;
        }
    }
    if !has_lone {
        let mut source = String::new();
        push_str_fallible(interp, &mut source, &text.to_source_text())?;
        return Ok(source);
    }

    // A three-byte placeholder keeps every byte offset identical to the escaped source the
    // parser would otherwise have seen, so the spans below can be checked by offset.
    let mut placeholder = String::new();
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && matches!(units.get(index + 1), Some(0xDC00..=0xDFFF))
        {
            let low = units[index + 1];
            let point = 0x10000 + (((unit - 0xD800) as u32) << 10) + (low - 0xDC00) as u32;
            let ch = char::from_u32(point).expect("a surrogate pair is a scalar value");
            push_fallible(interp, &mut placeholder, ch)?;
            index += 2;
        } else if (0xD800..=0xDFFF).contains(&unit) {
            push_fallible(interp, &mut placeholder, '\u{FDD0}')?;
            index += 1;
        } else {
            let ch = char::from_u32(unit as u32).expect("a non-surrogate is a scalar");
            push_fallible(interp, &mut placeholder, ch)?;
            index += 1;
        }
    }

    let spans = match js_parse::regex_literal_spans_fallible(&placeholder) {
        Ok(spans) => spans,
        Err(js_parse::ParseFail::OutOfMemory) => return Err(interp.out_of_memory()),
        Err(js_parse::ParseFail::Syntax(_)) => {
            let mut source = String::new();
            push_str_fallible(interp, &mut source, &text.to_source_text())?;
            return Ok(source);
        }
    };
    if spans.is_empty() {
        let mut source = String::new();
        push_str_fallible(interp, &mut source, &text.to_source_text())?;
        return Ok(source);
    }

    let mut source = String::new();
    let mut offset = 0usize;
    index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit)
            && matches!(units.get(index + 1), Some(0xDC00..=0xDFFF))
        {
            let low = units[index + 1];
            let point = 0x10000 + (((unit - 0xD800) as u32) << 10) + (low - 0xDC00) as u32;
            let ch = char::from_u32(point).expect("a surrogate pair is a scalar value");
            push_fallible(interp, &mut source, ch)?;
            offset += ch.len_utf8();
            index += 2;
        } else if (0xD800..=0xDFFF).contains(&unit) {
            let in_unicode_regexp = spans
                .iter()
                .any(|(start, end)| (*start as usize) <= offset && offset < *end as usize);
            let escaped = if in_unicode_regexp {
                format!("\\u{{{unit:04X}}}")
            } else {
                format!("\\u{unit:04X}")
            };
            push_str_fallible(interp, &mut source, &escaped)?;
            // The parser will see the placeholder there; offsets are compared against that
            // text, whose lone surrogates also occupy three bytes.
            offset += 3;
            index += 1;
        } else {
            let ch = char::from_u32(unit as u32).expect("a non-surrogate is a scalar");
            push_fallible(interp, &mut source, ch)?;
            offset += ch.len_utf8();
            index += 1;
        }
    }
    Ok(source)
}

/// Append one `char` to a source-building buffer, reporting `InternalError: out of memory`.
fn push_fallible(interp: &mut Interp<'_>, out: &mut String, c: char) -> JsResult<()> {
    let mut buffer = [0u8; 4];
    push_str_fallible(interp, out, c.encode_utf8(&mut buffer))
}

/// Append a `&str` to a source-building buffer, reporting `InternalError: out of memory`.
fn push_str_fallible(interp: &mut Interp<'_>, out: &mut String, text: &str) -> JsResult<()> {
    if out.capacity() - out.len() < text.len() {
        let grow = text.len().max(out.capacity()).max(16);
        out.try_reserve(grow).map_err(|_| interp.out_of_memory())?;
    }
    out.push_str(text);
    Ok(())
}

/// Collect unreachable cycles and drain the finalizer queue.
///
/// Reference counting already reclaimed everything with no live handle; this only matters
/// for a *cycle*, and for giving `FinalizationRegistry` a safe point to run its callbacks
/// from. It is what `$262.gc()` in the test harness ends up calling.
fn gc(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    interp.heap.collect();
    crate::builtins::weak::drain_finalizers(interp)?;
    Ok(Value::Undefined)
}

/// `encodeURIComponent`, percent-encoding everything outside the unreserved set.
fn encode_uri_component(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::builtins::to_string_wtf8(interp, &arg(args, 0))?;
    let encoded = percent_encode(interp, &text, false)?;
    interp.box_alloc(interp.try_string(encoded))
}

/// `encodeURI`, which additionally leaves the URI's own delimiters alone.
///
/// §19.2.6.3's `uriReserved` plus `#`: `;/?:@&=+$,#`. The difference from
/// `encodeURIComponent` is exactly this set, and it is why `encodeURI("a b/c")` is
/// `"a%20b/c"` while the component form gives `"a%20b%2Fc"`.
fn encode_uri(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::builtins::to_string_wtf8(interp, &arg(args, 0))?;
    let encoded = percent_encode(interp, &text, true)?;
    interp.box_alloc(interp.try_string(encoded))
}

/// The shared percent-encoder. `keep_reserved` is the only difference between the two.
///
/// It walks **code points**, not bytes, because §19.2.6.5's `Encode` step 3 asks whether the
/// code point is a *lone surrogate* and throws a `URIError` if it is: an unpaired surrogate
/// has no UTF-8 form, so `encodeURIComponent("\ud800")` is an error rather than
/// `%EF%BF%BD`. The input is `Wtf8` for exactly that reason — a `String` would have folded
/// the surrogate into U+FFFD before this could look.
fn percent_encode(
    interp: &mut Interp<'_>,
    text: &crate::value::Wtf8,
    keep_reserved: bool,
) -> JsResult<String> {
    // Every code point is encoded; the only code point that cannot be is a lone surrogate,
    // which is exactly what makes the WTF-8 string fail `as_str`. Checking once up front
    // also lets the encoder walk `str::chars` instead of `code_points`, which allocates a
    // `Wtf8`/`Rc` per character and is itself script-sized.
    let text = text.as_str().ok_or_else(|| uri_error(interp))?;
    let mut out = String::new();
    out.try_reserve(text.len())
        .map_err(|_| interp.out_of_memory())?;
    for character in text.chars() {
        let mut encoded = [0u8; 4];
        for &byte in character.encode_utf8(&mut encoded).as_bytes() {
            let unreserved = byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
                );
            let reserved = keep_reserved
                && matches!(
                    byte,
                    b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                );
            if unreserved || reserved {
                out.push(byte as char);
            } else {
                out.try_reserve(2).map_err(|_| interp.out_of_memory())?;
                out.push('%');
                out.push(char::from(b"0123456789ABCDEF"[usize::from(byte >> 4)]));
                out.push(char::from(b"0123456789ABCDEF"[usize::from(byte & 0xf)]));
            }
        }
    }
    Ok(out)
}

/// `decodeURIComponent`.
fn decode_uri_component(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::builtins::to_string_wtf8(interp, &arg(args, 0))?;
    decode_percent(interp, &text, false)
}

/// `decodeURI`, which leaves a percent-encoded reserved character encoded.
///
/// §19.2.6.2: a decoded byte that is one of `;/?:@&=+$,#` is put back in its `%XX` form,
/// so `decodeURI("%2F")` is `"%2F"` while `decodeURIComponent("%2F")` is `"/"`.
fn decode_uri(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::builtins::to_string_wtf8(interp, &arg(args, 0))?;
    decode_percent(interp, &text, true)
}

/// The shared percent-decoder: `keep_reserved` is `decodeURI`'s extra re-encoding step.
///
/// Two things make this awkward enough to spell out:
///
/// * **a run of escapes is decoded as one UTF-8 sequence.** `%E4%B8` is a truncated
///   sequence and `%ED%A0%80` decodes to a surrogate — both are `URIError`, and neither
///   can be judged one byte at a time. The run is therefore held in `pending` and only
///   flushed once a non-`%` byte (or the end) arrives;
/// * **everything that is not an escape is copied byte for byte.** Going through a Rust
///   `String` folded an unpaired surrogate into U+FFFD, so
///   `decodeURIComponent(String.fromCharCode(0xD800))` no longer answered its argument
///   (`S15.1.3.2_A2.1_T1` walks all 65536 code units). The input is `Wtf8`, and the copy
///   moves whole sequences so an unpaired surrogate's three bytes stay together.
fn decode_percent(
    interp: &mut Interp<'_>,
    text: &crate::value::Wtf8,
    keep_reserved: bool,
) -> JsResult<Value> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| interp.out_of_memory())?;
    // Each escape is held with the **span it came from**, because `decodeURI` re-emits a
    // reserved character as it was written: `decodeURI("%3b")` is `"%3b"`, keeping the
    // lower case (`S15.1.3.1_A3_T2`/`_T3`). Reformatting to upper case looked right and
    // failed four cases.
    let mut pending: Vec<(u8, usize, usize)> = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            flush_escapes(interp, &mut pending, &mut out, keep_reserved, bytes)?;
            let width = sequence_width(bytes[index]);
            let end = (index + width).min(bytes.len());
            out.extend_from_slice(&bytes[index..end]);
            index = end;
            continue;
        }
        let (byte, next) = read_escape(bytes, index).ok_or_else(|| uri_error(interp))?;
        interp.try_push(&mut pending, (byte, index, next))?;
        index = next;
    }
    flush_escapes(interp, &mut pending, &mut out, keep_reserved, bytes)?;
    // The whole thing is WTF-8 by construction: valid UTF-8 from the decoded runs, and
    // whole sequences from the verbatim copy. A verbatim sequence is as valid as it was in
    // the input, and decoded runs and re-emitted ASCII are valid UTF-8, so validity carries
    // over without a second, infallible validation/canonicalisation copy.
    interp.box_alloc(interp.try_string_wtf8(crate::value::Wtf8::from_parts(out, text.is_valid())))
}

/// Decode one run of `%XX` bytes as a UTF-8 sequence and append it.
fn flush_escapes(
    interp: &mut Interp<'_>,
    pending: &mut Vec<(u8, usize, usize)>,
    out: &mut Vec<u8>,
    keep_reserved: bool,
    source: &[u8],
) -> JsResult<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let mut decoded_bytes = Vec::new();
    decoded_bytes
        .try_reserve(pending.len())
        .map_err(|_| interp.out_of_memory())?;
    decoded_bytes.extend(pending.iter().map(|(byte, _, _)| *byte));
    let decoded = std::str::from_utf8(&decoded_bytes).map_err(|_| uri_error(interp))?;
    let mut offset = 0;
    for character in decoded.chars() {
        if keep_reserved && character.is_ascii() && is_uri_reserved(character as u8) {
            let (_, start, end) = pending[offset];
            out.extend_from_slice(&source[start..end]);
        } else {
            let mut encoded = [0u8; 4];
            out.extend_from_slice(character.encode_utf8(&mut encoded).as_bytes());
        }
        offset += character.len_utf8();
    }
    pending.clear();
    Ok(())
}

/// `uriReserved` plus `#`, which `decodeURI` leaves escaped.
fn is_uri_reserved(byte: u8) -> bool {
    matches!(
        byte,
        b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
    )
}

/// The byte length of the WTF-8 sequence a leading byte starts, so the verbatim copy can
/// move a whole code point (or a whole unpaired surrogate) at a time.
fn sequence_width(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        // A continuation byte cannot start a sequence; one byte is the safe answer.
        _ => 1,
    }
}

/// One `%XX` escape at `index`, answering the byte and the index just past it.
///
/// The two digits are checked *as digits*. `u8::from_str_radix` accepts a leading `+`, so
/// `decodeURIComponent("%+1")` decoded to `0x01` instead of raising a `URIError` — the one
/// character `S15.1.3.2_A1.2_T1` catches out of its 65536-byte sweep.
fn read_escape(bytes: &[u8], index: usize) -> Option<(u8, usize)> {
    let high = hex_digit(*bytes.get(index + 1)?)?;
    let low = hex_digit(*bytes.get(index + 2)?)?;
    Some((high * 16 + low, index + 3))
}

/// One hexadecimal digit.
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `escape(string)` (Annex B §B.2.1.1).
///
/// Not a URI function at all, whatever the name suggests: it works on *code units*. A unit
/// that is ASCII alphanumeric or one of `@*_+-./` is kept, one below 256 becomes `%XX`, and
/// anything wider becomes `%uXXXX`. That is why `escape("\u00FF")` is `"%FF"` — a single
/// byte, not the UTF-8 pair `encodeURIComponent` would produce.
fn escape(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let units = string_units(interp, &arg(args, 0))?;
    let mut out = String::new();
    out.try_reserve(units.len())
        .map_err(|_| interp.out_of_memory())?;
    for unit in units {
        let kept = unit < 0x80
            && (char::from(unit as u8).is_ascii_alphanumeric()
                || matches!(unit as u8, b'@' | b'*' | b'_' | b'+' | b'-' | b'.' | b'/'));
        if kept {
            out.push(unit as u8 as char);
        } else if unit < 0x100 {
            out.try_reserve(2).map_err(|_| interp.out_of_memory())?;
            out.push('%');
            out.push(char::from(b"0123456789ABCDEF"[usize::from(unit >> 4)]));
            out.push(char::from(b"0123456789ABCDEF"[usize::from(unit & 0xf)]));
        } else {
            out.try_reserve(5).map_err(|_| interp.out_of_memory())?;
            out.push('%');
            out.push('u');
            for shift in (0..4).rev() {
                out.push(char::from(
                    b"0123456789ABCDEF"[usize::from((unit >> (shift * 4)) & 0xf)],
                ));
            }
        }
    }
    interp.box_alloc(interp.try_string(out))
}

/// `unescape(string)` (Annex B §B.2.1.2): the inverse of [`escape`].
///
/// Only `%uXXXX` and `%XX` are recognised; any other `%` is left as itself rather than
/// being a `URIError`, which is the one way this differs from `decodeURIComponent`.
fn unescape(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let units = string_units(interp, &arg(args, 0))?;
    let mut out: Vec<u16> = Vec::new();
    out.try_reserve(units.len())
        .map_err(|_| interp.out_of_memory())?;
    let mut index = 0;
    while index < units.len() {
        if units[index] != b'%' as u16 {
            out.push(units[index]);
            index += 1;
            continue;
        }
        // `%uXXXX` first: its `u` would otherwise make it an invalid `%XX`.
        if units.get(index + 1) == Some(&(b'u' as u16)) {
            if let Some(hex) = units.get(index + 2..index + 6)
                && let Some(unit) = parse_hex_units(hex)
            {
                out.push(unit);
                index += 6;
                continue;
            }
        } else if let Some(hex) = units.get(index + 1..index + 3)
            && let Some(byte) = parse_hex_units(hex)
        {
            out.push(byte);
            index += 3;
            continue;
        }
        // Not an escape: the `%` stands for itself. `unescape("%")` is `"%"`.
        out.push(units[index]);
        index += 1;
    }
    let text = crate::value::try_wtf8_from_units(&out).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// The code units [`escape`] and [`unescape`] walk, with `Value::to_js_string`'s unpaired
/// surrogates folded to U+FFFD as before. Strings go through the fallible WTF-8 path so no
/// script-sized copy is infallible; the conversion itself is the same one the lossy string
/// displayed.
fn string_units(interp: &mut Interp<'_>, value: &Value) -> JsResult<Vec<u16>> {
    match value {
        Value::String(text) => {
            let bytes = text.try_wtf8().map_err(|_| interp.out_of_memory())?;
            let mut units =
                crate::value::try_wtf8_to_units(bytes).map_err(|_| interp.out_of_memory())?;
            // A pair stays a pair; each unpaired high or low becomes one U+FFFD, exactly as
            // `to_string_lossy().encode_utf16()` did.
            let mut at = 0;
            while at < units.len() {
                let unit = units[at];
                if (0xD800..0xDC00).contains(&unit) {
                    if units
                        .get(at + 1)
                        .is_some_and(|low| (0xDC00..0xE000).contains(low))
                    {
                        at += 2;
                        continue;
                    }
                    units[at] = 0xFFFD;
                } else if (0xDC00..0xE000).contains(&unit) {
                    units[at] = 0xFFFD;
                }
                at += 1;
            }
            Ok(units)
        }
        other => {
            let text = other.to_js_string();
            let mut units = Vec::new();
            units
                .try_reserve(text.len())
                .map_err(|_| interp.out_of_memory())?;
            units.extend(text.encode_utf16());
            Ok(units)
        }
    }
}

/// Read 2 or 4 ASCII hex digits without a temporary `String` and `from_str_radix`.
fn parse_hex_units(units: &[u16]) -> Option<u16> {
    let mut value = 0u16;
    for &unit in units {
        let digit = match unit {
            0x30..=0x39 => unit - 0x30,
            0x41..=0x46 => unit - 0x41 + 10,
            0x61..=0x66 => unit - 0x61 + 10,
            _ => return None,
        };
        value = value.checked_mul(16)?.checked_add(digit)?;
    }
    Some(value)
}

/// The `URIError` a malformed percent-escape raises.
fn uri_error(interp: &Interp<'_>) -> crate::interp::Signal {
    crate::interp::Signal::Throw(interp.make_error("URIError", "malformed URI sequence"))
}
