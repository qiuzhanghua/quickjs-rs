//! `RegExp` and `RegExp.prototype`.
//!
//! The engine lives in [`crate::regexp`]; this module is the JavaScript-facing half: the
//! constructor, the compiled-pattern cache, `lastIndex`, and `exec`.
//!
//! `exec` is where most of the observable semantics live. A `g` or `y` pattern advances
//! `lastIndex`, a failed match resets it to zero, and the returned array carries the
//! captured groups plus `index`, `input` and (for the `d` flag) `indices`.

use crate::builtins::substitution::{
    Substitution, get_substitution_units, substitution_len_units, try_template_group_names,
};
use crate::builtins::{arg, define_method, install_species_accessor};
use crate::interp::{Interp, JsResult};
use crate::object::{JsObject, Property};
use crate::regexp::{Flags, Regex};
use crate::value::Value;
use js_gc::Gc;

/// The compiled pattern an object of `ObjectKind::RegExp` carries.
///
/// Boxed through `Rc` because a `RegExp` object is shared by every reference to it and
/// the pattern is immutable once compiled.
#[derive(Clone)]
pub struct RegExpData {
    /// The compiled pattern, shared between `exec` calls.
    pub regex: std::rc::Rc<Regex>,
    /// Pattern source as written, which `.source` reports.
    ///
    /// WTF-8, not `String`: a pattern may legitimately contain a lone surrogate —
    /// `new RegExp("\ud800")` compiles fine and `.source` has to give the same code unit
    /// back (`literals/regexp/S7.8.5_A1.1_T2`, `S7.8.5_A2.1_T2`). A `String` would have
    /// replaced it with U+FFFD on the way in.
    pub source: crate::value::Wtf8,
    /// The flags, in canonical order.
    pub flags: String,
}

/// Install `RegExp` and its prototype methods.
pub fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) -> Gc<JsObject> {
    let prototype = interp.new_object(Some(object_proto.clone()));
    // Use a native constructor that builds its own instance: the engine would otherwise read
    // `new.target.prototype` *before* the constructor body. That early read runs a user
    // getter before the pattern's `source`/`flags` are copied, so recompiling the pattern
    // from that getter (`constructor-ordering.js`) changed the new regexp. `allocate` below
    // reads the prototype at the spec's place, after the arguments have been snapshotted.
    let constructor = interp.new_native_ctor("RegExp", 2, constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(prototype.clone()), false, false),
    );
    prototype.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );

    define_method(&prototype, "exec", 1, exec, interp);
    define_method(&prototype, "test", 1, test, interp);
    define_method(&prototype, "toString", 0, to_string, interp);
    // Annex B B.2.4. `compile` is legacy, but it is not decorative: it is the only way to
    // re-point an *existing* regexp object at another pattern, which matters because the
    // object's identity (and every reference to it) survives. The reference interpreter
    // ships it, and `Script`-era code calls it on a regexp it has already handed out.
    define_method(&prototype, "compile", 2, compile, interp);
    for (name, getter) in [
        (
            "source",
            source as fn(&mut Interp<'_>, Value, &[Value]) -> JsResult<Value>,
        ),
        ("flags", flags),
        ("global", global),
        ("ignoreCase", ignore_case),
        ("multiline", multiline),
        ("sticky", sticky),
        ("unicode", unicode),
        ("unicodeSets", unicode_sets),
        ("dotAll", dot_all),
        ("hasIndices", has_indices),
    ] {
        // `get unicodeSets`, not `unicodeSets`: §22.2.6's accessors are named with the
        // `get ` prefix, which `RegExp/prototype/unicodeSets/name` checks. The prefix is a
        // property of the *function*, applied here because `new_native` takes the bare name.
        let getter = interp.new_native(format!("get {name}"), 0, getter);
        prototype.define(
            name,
            Property {
                getter: Some(Value::Object(getter)),
                enumerable: false,
                configurable: true,
                ..Property::default()
            },
        );
    }

    // `RegExp.escape` is a static: it is on the constructor, not the prototype.
    define_method(&constructor, "escape", 1, escape, interp);
    install_species_accessor(&constructor, interp);

    // `Symbol.match` and friends are what `String.prototype.match` looks up; without them
    // a regexp is not recognised as a pattern by those methods.
    install_symbol_methods(interp, &prototype, &constructor);
    interp.realm.regexp_proto = Some(prototype.clone());
    interp.realm.regexp_ctor = Some(constructor.clone());
    constructor
}

fn install_symbol_methods(
    interp: &mut Interp<'_>,
    prototype: &Gc<JsObject>,
    constructor: &Gc<JsObject>,
) {
    use crate::interp::WellKnown;
    for (which, name, func, length) in [
        (
            WellKnown::Match,
            "[Symbol.match]",
            symbol_match as crate::object::NativeFn,
            1,
        ),
        (WellKnown::Replace, "[Symbol.replace]", symbol_replace, 2),
        (
            WellKnown::MatchAll,
            "[Symbol.matchAll]",
            symbol_match_all,
            1,
        ),
        (WellKnown::Search, "[Symbol.search]", symbol_search, 1),
        (WellKnown::Split, "[Symbol.split]", symbol_split, 2),
    ] {
        let method = interp.new_native(name, length, func);
        prototype.define_key(
            &interp.realm.well_known_key(which),
            Property::with_attributes(Value::Object(method), true, false),
        );
    }
    let _ = constructor;
}

/// `RegExp.escape(string)`: escape `string` so it can be used as a literal pattern.
///
/// Two things make this more than a backslash loop:
///
/// * **The first character is escaped differently.** A leading ASCII letter or digit
///   becomes `\xNN`, because `"1"` after a `\0` or `\c` would otherwise be read as part
///   of the preceding escape rather than as a digit.
/// * **Most characters need no escape at all.** Only the syntax characters, `/`, the
///   control escapes, a fixed list of other punctuators, whitespace, line terminators and
///   lone surrogates are touched; everything else — including all non-ASCII letters — is
///   copied through, because a literal character in a pattern is already literal outside
///   syntax positions.
///
/// Note `\s`'s set is reused for "whitespace or line terminator" (see
/// [`quickjs_regexp::is_space`]) rather than restated, so the two cannot drift.
fn escape(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let arg = arg(args, 0);
    // Not `ToString`: the spec is explicit that a non-string is a TypeError rather than
    // being coerced, so `RegExp.escape(1)` throws instead of returning `"1"`.
    if !matches!(arg, Value::String(_)) {
        return Err(interp.type_error("not a string"));
    }
    let source = interp.checked_to_wtf8(&arg)?.code_point_values();
    let mut out: Vec<u32> = interp.try_vec_with_capacity(source.len())?;
    for (position, cp) in source.iter().enumerate() {
        // `escaped` is empty exactly at the first code point, since every branch below
        // emits at least one code unit.
        let leading = position == 0;
        let mut scratch = Vec::with_capacity(2);
        encode_for_regexp_escape(*cp, leading, &mut scratch);
        for unit in scratch {
            interp.try_push(&mut out, unit)?;
        }
    }
    let text = points_to_wtf8(interp, &out)?;
    interp.box_alloc(interp.try_string_wtf8(text))
}

/// The per-code-point half of `RegExp.escape`: `EncodeForRegExpEscape`, plus the leading
/// alphanumeric rule that the caller knows about and this does not.
fn encode_for_regexp_escape(c: u32, leading: bool, out: &mut Vec<u32>) {
    let backslash = u32::from(b'\\');
    // A leading ASCII letter or digit is always hex-escaped: it may otherwise be read as
    // part of a preceding `\0…` or `\c…`.
    let ascii_alnum = matches!(c, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A);
    if leading && ascii_alnum {
        push_hex_escape(c, out);
        return;
    }
    // SyntaxCharacter, plus `/` — the one character a pattern literal would terminate on.
    if matches!(
        c,
        0x2E | 0x2A | 0x2B | 0x3F | 0x5E | 0x24 | 0x7C // . * + ? ^ $ |
        | 0x28 | 0x29 | 0x5B | 0x5D | 0x7B | 0x7D    // ( ) [ ] { }
        | 0x5C | 0x2F // \ /
    ) {
        out.push(backslash);
        out.push(c);
        return;
    }
    // The five control escapes that have a short spelling.
    if let Some(letter) = match c {
        0x09 => Some('t'),
        0x0A => Some('n'),
        0x0B => Some('v'),
        0x0C => Some('f'),
        0x0D => Some('r'),
        _ => None,
    } {
        out.push(backslash);
        out.push(u32::from(letter as u8));
        return;
    }
    // `otherPunctuators` from the spec, then whitespace, line terminators and lone
    // surrogates: all of these become `\xNN` or `\uNNNN`.
    let other_punctuator = matches!(
        c,
        0x2C | 0x2D | 0x3D | 0x3C | 0x3E | 0x23 | 0x26 | 0x21 // , - = < > # & !
        | 0x25 | 0x3A | 0x3B | 0x40 | 0x7E | 0x27 | 0x60 | 0x22 // % : ; @ ~ ' ` "
    );
    if other_punctuator || quickjs_regexp::is_space(c) || (0xD800..=0xDFFF).contains(&c) {
        if c <= 0xFF {
            push_hex_escape(c, out);
        } else {
            // `\uNNNN`, per code unit. Every code point in this branch is below 0x10000
            // (the spaces, the line separators, the surrogates), so one unit is enough;
            // anything astral falls through to the literal case below.
            out.push(backslash);
            out.push(u32::from(b'u'));
            for shift in [12, 8, 4, 0] {
                out.push(u32::from(hex_digit((c >> shift) & 0xF)));
            }
        }
        return;
    }
    // Everything else is already literal in a pattern, so it is copied through.
    out.push(c);
}

/// `\xNN` for a code point below 0x100.
fn push_hex_escape(c: u32, out: &mut Vec<u32>) {
    out.push(u32::from(b'\\'));
    out.push(u32::from(b'x'));
    out.push(u32::from(hex_digit((c >> 4) & 0xF)));
    out.push(u32::from(hex_digit(c & 0xF)));
}

/// Lowercase hex, which is the case both `\x` and `\u` escapes are expected in.
fn hex_digit(nibble: u32) -> u8 {
    match nibble {
        0..=9 => b'0' + nibble as u8,
        _ => b'a' + (nibble as u8 - 10),
    }
}

/// `new RegExp(pattern, flags)`.
///
/// §22.2.3.1 steps 2–3 are `IsRegExp(pattern)` and, when it answers true, `Get(pattern,
/// "source")` — **not** a read of the internal slot. That difference is observable: a plain
/// object whose `@@match` getter throws makes `new RegExp(obj, "")` throw, which is what
/// test262 `Symbol.matchAll/isregexp-this-throws` runs into on its way through the species
/// constructor. Reading `object.regexp()` made the constructor silently treat such an object
/// as a string pattern.
fn constructor(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let pattern = arg(args, 0);
    let flags = arg(args, 1);
    // §22.2.4.1 step 1: `IsRegExp` is called exactly once, before any lookup that follows.
    let pattern_is_regexp = crate::builtins::string::is_regexp(interp, &pattern)?;
    // §22.2.4.1 steps 3–4: **called as a function** with a RegExp pattern, no flags, and a
    // `constructor` that is the intrinsic `%RegExp%` answers the argument itself — not a
    // copy. `RegExp(re)` therefore keeps `re.indicator === 1`
    // (`S15.10.3.1_A1_T1` … `_T5`).
    if !interp.is_constructing()
        && matches!(flags, Value::Undefined)
        && let Value::Object(object) = &pattern
        // `IsRegExp(pattern)` **is** the test — a plain object with a truthy `@@match` counts,
        // which is what `from-regexp-like-short-circuit` uses (`{constructor: RegExp,
        // [Symbol.match]: true}`). Requiring the internal slot as well fell through to the
        // copy path, where the object is stringified and its `constructor` never read.
        && pattern_is_regexp
    {
        let intrinsic = interp.realm.regexp_ctor.clone();
        let constructor = interp.get_property(object, "constructor")?;
        let same = match (constructor.as_ref().and_then(Value::as_object), &intrinsic) {
            (Some(found), Some(intrinsic)) => found.ptr_eq(intrinsic),
            _ => false,
        };
        if same {
            return Ok(pattern);
        }
    }
    // §22.2.4.1 steps 7–10: snapshot the source and flags (reading `source`/`flags` from an
    // ordinary RegExp-like), then `RegExpAlloc`, and only *then* `ToString` both in
    // `RegExpInitialize`. Converting the flags before allocating ran a `flags.toString` ahead
    // of the `new.target.prototype` lookup (`constructor-ordering-2.js`).
    let (source, flags) =
        if let Some(object) = pattern.as_object().filter(|object| object.is_regexp()) {
            // A real RegExp (even one whose `Symbol.match` was overridden to false): the internal
            // slots are the source of truth, and the matcher is copied without reparsing.
            let Some(data) = object.regexp() else {
                return Err(interp.type_error("a RegExp object lost its internal slot"));
            };
            let source = interp.box_alloc(interp.try_string_wtf8(data.source.clone()))?;
            let flags = if matches!(flags, Value::Undefined) {
                interp.box_alloc(interp.try_string(data.flags.clone()))?
            } else {
                flags
            };
            (source, flags)
        } else if pattern_is_regexp {
            let Value::Object(object) = &pattern else {
                return Err(interp.type_error("a regexp is not an object"));
            };
            let source = interp
                .get_property(object, "source")?
                .unwrap_or(Value::Undefined);
            let flags = if matches!(flags, Value::Undefined) {
                interp
                    .get_property(object, "flags")?
                    .unwrap_or(Value::Undefined)
            } else {
                flags
            };
            (source, flags)
        } else {
            // `RegExpCreate(undefined, flags)`: the *pattern* is empty, the flags are not.
            // Dropping them made `new RegExp(x, "g")` a non-global regexp, so
            // `"asdf".replace(new RegExp(undefined, "g"), "1")` replaced once rather than five
            // times — test262's `replace/S15.5.4.11_A1_T17`.
            (pattern.clone(), flags)
        };
    let object = allocate(interp)?;
    // §22.2.3.3 steps 1–2: `undefined` is the empty pattern/flags, anything else is
    // `ToString`-ed now, after the prototype has been read.
    let source = match &source {
        Value::Undefined => crate::value::Wtf8::new(""),
        other => interp.checked_to_wtf8(other)?,
    };
    let flags = match &flags {
        Value::Undefined => String::new(),
        other => interp.checked_to_string(other)?,
    };
    Ok(Value::Object(initialise(interp, object, &source, &flags)?))
}

/// Annex B B.2.4.1 `RegExp.prototype.compile(pattern, flags)`.
///
/// The legacy spelling of `re.compile(p, f)` differs from building a fresh regexp in
/// exactly one way callers depend on: **the object is not replaced**. Every reference the
/// program already holds keeps pointing at the same object, whose `[[RegExpMatcher]]` now
/// matches something else. So the whole function is "compile into temporaries, then swap".
///
/// Three details come from the reference's `js_regexp_compile` and are not obvious from the
/// Annex B text:
///
/// * A **RegExp pattern** is copied wholesale — its compiled matcher included, so the
///   pattern is not re-parsed — and its flags come from *it*, which is why passing flags
///   alongside a RegExp pattern is a `TypeError` rather than an override.
/// * A non-RegExp pattern is `ToString`'d, so `re.compile({toString(){return "a"}})`
///   works, and an **undefined** pattern means the empty pattern, not the text
///   `"undefined"` (same rule as `RegExpCreate`, where `/undefined/` would be wrong).
/// * `lastIndex` is **assigned** 0 at the end, not defined.
///
/// The failure rule is the interesting one. A bad pattern raises `SyntaxError` *and leaves
/// the regexp matching what it matched before*. The reference does that by compiling into
/// locals and only then freeing the old pair. We compile into locals and call `set_regexp`
/// last, so a throw at any point before the swap returns with the object untouched —
/// mutating first and validating after would still "work" and would be wrong in a way
/// nothing notices until a script catches the error and reads `.source`.
fn compile(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // §B.2.4.1 step 2 is `RequireInternalSlot(pattern, [[RegExpMatcher]])`: the internal
    // slot, not `IsRegExp`. A `{ [Symbol.match]: true }` is rejected here, which is exactly
    // where `compile` and the `RegExp` constructor part company.
    let Some(object) = this.as_object().filter(|object| object.is_regexp()) else {
        // The same wording `data_of` uses for every other prototype method: the receiver
        // test is `RequireInternalSlot`, and what it rejects is "not a RegExp".
        return Err(interp.type_error("method called on a non-RegExp"));
    };
    let pattern = arg(args, 0);
    let flags = arg(args, 1);

    // Everything below fills these two; `set_regexp` happens only once both are known good.
    let (regex, source, flags) = if let Some(other) =
        pattern.as_object().filter(|object| object.is_regexp())
    {
        // Step 4: the pattern is itself a RegExp — keep its matcher (shared by `Rc`, so this
        // is a copy, not a reparse) and its already-canonical flag string with it. Passing
        // flags too is a `TypeError` rather than an override, because a caller supplying
        // both has made a mistake the spec refuses to guess about.
        if !matches!(flags, Value::Undefined) {
            return Err(interp.type_error("flags must be undefined when the pattern is a RegExp"));
        }
        let Some(data) = other.regexp() else {
            return Err(interp.type_error("method called on a non-RegExp"));
        };
        (data.regex, data.source.clone(), data.flags.clone())
    } else {
        // Step 5.a: `undefined` is the *empty* pattern. `ToString(undefined)` would give the
        // text "undefined", which is what `new RegExp()` must not match.
        let source = match &pattern {
            Value::Undefined => crate::value::Wtf8::new(""),
            other => interp.checked_to_wtf8(other)?,
        };
        let Some(parsed) = Flags::parse(&if matches!(flags, Value::Undefined) {
            String::new()
        } else {
            interp.checked_to_string(&flags)?
        }) else {
            return Err(invalid_pattern(interp, String::new(), "flags"));
        };
        let text = compile_text(interp, &source, parsed.unicode || parsed.unicode_sets)?;
        let regex = match quickjs_regexp::compile_fallible(&text, parsed) {
            Ok(regex) => std::rc::Rc::new(regex),
            Err(quickjs_regexp::RegexFail::Syntax(error)) => {
                // The reference reports the engine's own message, not a generic one.
                return Err(invalid_pattern(interp, error.message, ""));
            }
            Err(quickjs_regexp::RegexFail::OutOfMemory) => return Err(interp.out_of_memory()),
        };
        (regex, source, parsed.as_flag_string())
    };

    object.set_regexp(RegExpData {
        regex,
        source,
        flags,
    });
    // Step 6: an ordinary assignment, not a `define`. `lastIndex` is writable by default but
    // a script may have made it non-writable, and the assignment then has to fail like any
    // other `Set` rather than silently writing the slot.
    interp.set_property(object, "lastIndex", Value::Int(0))?;
    Ok(this)
}

/// `RegExp.prototype.exec(string)`.
fn exec(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object() else {
        return Err(interp.type_error("RegExp.prototype.exec called on a non-object"));
    };
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    exec_on(interp, object, &text)
}

/// The shared implementation of `exec`, used by the `String` methods as well.
pub fn exec_on(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    text: &crate::value::Wtf8,
) -> JsResult<Value> {
    if object.regexp().is_none() {
        return Err(interp.type_error("method called on a non-RegExp"));
    }
    // §22.2.6.2 step 4.b is `ToLength(Get(R, "lastIndex"))` **before** the flag test, so a
    // non-global regexp still reads (and converts) `lastIndex` — a `valueOf` runs — and only
    // then is the value discarded. Skipping the read made `exec/failure-lastindex-access`
    // count zero reads. `ToLength` is **not** a range check — it clamps: `NaN` (so
    // `undefined`, `null`, or a `valueOf` answering `NaN`) becomes `0`, a negative value
    // becomes `0`, and a fraction is truncated. Only `+Infinity` survives as "past the end",
    // which the length check below turns into a `null` result.
    let raw = interp.get_property(object, "lastIndex")?;
    let raw = interp.to_js_number(&raw.unwrap_or(Value::Int(0)))?;
    let raw = if raw.is_nan() || raw < 0.0 {
        0.0
    } else if raw.is_infinite() {
        // Anything at or past `2^53` is past the end of any string.
        f64::INFINITY
    } else {
        raw.trunc()
    };
    // Reading and converting `lastIndex` runs user code, and that code may call
    // `re.compile(...)` to change the pattern and its flags. The spec's `RegExpBuiltinExec`
    // takes its matcher and flag checks from the internal slots *after* this conversion, so
    // re-read them here instead of keeping the snapshot taken on entry
    // (`match-local-tolength-recompilation.js`, `replace-…`).
    let data = object
        .regexp()
        .expect("a RegExp object keeps its internal slot");
    let sticky_or_global = data.regex.flags.global || data.regex.flags.sticky;
    let start = if sticky_or_global {
        if !raw.is_finite() {
            interp.set_property(object, "lastIndex", Value::Int(0))?;
            return Ok(Value::Null);
        }
        raw as usize
    } else {
        0
    };
    let input = MatchInput::new(interp, &data.regex, text)?;
    // A `lastIndex` inside a surrogate pair has no character of its own; it belongs to the
    // character that contains it, which is the same as rounding down to a unit boundary —
    // what the reference does, and what makes `/(?:)/gu` with `lastIndex = 1` on `"🐱"`
    // report `index === 0`.
    if start > input.units_len() {
        if sticky_or_global {
            interp.set_property(object, "lastIndex", Value::Int(0))?;
        }
        return Ok(Value::Null);
    }
    let start = input.position(start);
    let found =
        quickjs_regexp::exec_fallible_at(&data.regex, &input.units, start).map_err(|fail| {
            match fail {
                quickjs_regexp::RegexFail::OutOfMemory => interp.out_of_memory(),
                quickjs_regexp::RegexFail::Syntax(_) => interp.out_of_memory(),
            }
        })?;
    let Some(found) = found else {
        if sticky_or_global {
            interp.set_property(object, "lastIndex", Value::Int(0))?;
        }
        return Ok(Value::Null);
    };
    // `lastIndex` moves to the end of the match, in code units — not characters, which is
    // why an astral match under `u` advances by two.
    if sticky_or_global {
        let end = input.offset(found.end);
        interp.set_property(object, "lastIndex", Value::Int(end as i32))?;
    }
    // The result array: the whole match, then one element per group. A group that did not
    // participate is `undefined`, not a hole.
    let mut elements: Vec<Value> = interp.try_vec_with_capacity(found.captures.len())?;
    for capture in &found.captures {
        let element = match capture {
            Some((start, end)) => {
                let text = input.slice(interp, *start, *end)?;
                interp.box_alloc(interp.try_string_wtf8(text))?
            }
            None => Value::Undefined,
        };
        interp.try_push(&mut elements, element)?;
    }
    let array = interp.box_alloc(interp.try_new_array(elements))?;
    let index = input.offset(found.start);
    let input_value = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
    // `CreateDataPropertyOrThrow`, not `Set`: §22.2.7.2 step 18 defines these, so a
    // `groups`/`index` accessor installed on `Array.prototype` is never consulted — which is
    // exactly what `named-groups/groups-object` counts.
    interp.create_named_data_property_or_throw(&array, "index", Value::Int(index as i32))?;
    interp.create_named_data_property_or_throw(&array, "input", input_value.clone())?;
    // `m.groups`: a null-prototype object mapping each *named* group to its capture, or
    // `undefined` when the pattern has no named groups at all — which is what the spec
    // says, and what `m.groups === undefined` tests check.
    //
    // The object has a `null` prototype (`Object.create(null)`), so `m.groups.toString`
    // is `undefined` and a group named `toString` does not collide with `Object.prototype`.
    let groups = if data.regex.names.is_empty() {
        Value::Undefined
    } else {
        let groups = interp.box_alloc(interp.try_new_object(None))?;
        for (name, index) in &data.regex.names {
            let value = match found.captures.get(*index).copied().flatten() {
                Some((start, end)) => {
                    let text = input.slice(interp, start, end)?;
                    interp.box_alloc(interp.try_string_wtf8(text))?
                }
                None => Value::Undefined,
            };
            interp.create_named_data_property_or_throw(&groups, name, value)?;
        }
        Value::Object(groups)
    };
    interp.create_named_data_property_or_throw(&array, "groups", groups)?;
    if data.regex.flags.has_indices {
        let mut pairs = interp.try_vec_with_capacity(found.captures.len())?;
        for capture in &found.captures {
            let pair = match capture {
                Some((start, end)) => {
                    let (start, end) = (input.offset(*start), input.offset(*end));
                    let pair =
                        interp.box_alloc(interp.try_new_array(vec![
                            Value::Int(start as i32),
                            Value::Int(end as i32),
                        ]))?;
                    Value::Object(pair)
                }
                None => Value::Undefined,
            };
            interp.try_push(&mut pairs, pair)?;
        }
        let indices = interp.box_alloc(interp.try_new_array(pairs))?;
        // §22.2.7.2 steps 19–23: when the pattern has names, `indices` carries its own
        // `groups` object with the same shape as the match's — null prototype, each name
        // mapped to `[start, end]` (or `undefined` for a group that did not participate).
        // The property is defined **always**, with `undefined` when the pattern has no
        // names (`indices-groups-object-undefined` reads the descriptor back).
        let groups_value = if data.regex.names.is_empty() {
            Value::Undefined
        } else {
            let groups_indices = interp.box_alloc(interp.try_new_object(None))?;
            for (name, index) in &data.regex.names {
                let value = match found.captures.get(*index).copied().flatten() {
                    Some((start, end)) => {
                        let (start, end) = (input.offset(start), input.offset(end));
                        let pair = interp
                            .new_array(vec![Value::Int(start as i32), Value::Int(end as i32)]);
                        Value::Object(pair)
                    }
                    None => Value::Undefined,
                };
                interp.create_named_data_property_or_throw(&groups_indices, name, value)?;
            }
            Value::Object(groups_indices)
        };
        interp.create_named_data_property_or_throw(&indices, "groups", groups_value)?;
        // `CreateDataPropertyOrThrow`, like `index`/`input`/`groups` above.
        interp.create_named_data_property_or_throw(&array, "indices", Value::Object(indices))?;
    }
    Ok(Value::Object(array))
}

/// The matcher's view of a string, and the bridge back to the code units a script sees.
///
/// Which unit the matcher consumes is decided by the pattern, not by the caller
/// ([`quickjs_regexp::Regex::per_code_unit`]):
///
/// * **No `u`/`v`.** A pattern is a sequence of UTF-16 code units, so `.` matches one unit,
///   a quantifier binds to one unit, and `[😀]` is a two-unit class. `units` is therefore the
///   string's code units, every offset the matcher reports is already a code-unit offset —
///   the unit `lastIndex`, `index`, `.length` and `d`'s pairs are expressed in — and
///   `unit_start` is the identity.
/// * **`u`/`v`.** A pattern is a sequence of code points, so `units` is the code points and
///   `unit_start` maps an offset back to code units.
///
/// Having one type for both is what keeps the four call sites (`exec`, `[Symbol.match]`,
/// `[Symbol.split]`, `[Symbol.replace]`) from each carrying their own copy of the mapping —
/// they had one, and `[Symbol.split]` was missing it entirely.
struct MatchInput {
    /// What the matcher consumes: code units, or code points.
    units: Vec<u32>,
    /// `unit_start[i]` is the code-unit offset of matcher position `i`, with one extra
    /// entry for the end.
    unit_start: Vec<usize>,
}

impl MatchInput {
    fn new(
        interp: &mut Interp<'_>,
        regex: &quickjs_regexp::Regex,
        text: &crate::value::Wtf8,
    ) -> JsResult<Self> {
        let units_len = text.utf16_len();
        if regex.per_code_unit() {
            let raw = text.to_units();
            interp.reserve(units_len.saturating_mul(4))?;
            let mut units: Vec<u32> = interp.try_vec_with_capacity(raw.len())?;
            for unit in &raw {
                interp.try_push(&mut units, u32::from(*unit))?;
            }
            let mut unit_start: Vec<usize> = interp.try_vec_with_capacity(units.len() + 1)?;
            for index in 0..=units.len() {
                interp.try_push(&mut unit_start, index)?;
            }
            Ok(Self { units, unit_start })
        } else {
            let raw = text.code_point_values();
            interp.reserve(raw.len().saturating_mul(8))?;
            let mut units: Vec<u32> = interp.try_vec_with_capacity(raw.len())?;
            for point in &raw {
                interp.try_push(&mut units, *point)?;
            }
            let mut unit_start: Vec<usize> = interp.try_vec_with_capacity(units.len() + 1)?;
            let mut count = 0;
            for point in &units {
                interp.try_push(&mut unit_start, count)?;
                count += if *point > 0xFFFF { 2 } else { 1 };
            }
            interp.try_push(&mut unit_start, count)?;
            Ok(Self { units, unit_start })
        }
    }

    /// How many positions the matcher can be at — code units, for both kinds of pattern,
    /// since that is what `lastIndex` is compared against.
    fn units_len(&self) -> usize {
        self.unit_start[self.unit_start.len() - 1]
    }

    /// The matcher position a code-unit offset starts at, rounded down to a boundary.
    ///
    /// The rounding is what makes a `lastIndex` in the middle of a surrogate pair land on
    /// the character that contains it instead of between two.
    fn position(&self, offset: usize) -> usize {
        self.unit_start
            .partition_point(|start| *start <= offset)
            .saturating_sub(1)
    }

    /// The code-unit offset of a matcher position.
    fn offset(&self, position: usize) -> usize {
        self.unit_start[position.min(self.unit_start.len() - 1)]
    }

    /// The text between two matcher positions.
    ///
    /// Built through UTF-16 so that a lone surrogate survives: collecting code points into a
    /// `String` would turn one into U+FFFD, and then `exec` would report different text than
    /// the input it was given.
    fn slice(
        &self,
        interp: &mut Interp<'_>,
        start: usize,
        end: usize,
    ) -> JsResult<crate::value::Wtf8> {
        points_to_wtf8(interp, self.units.get(start..end).unwrap_or_default())
    }
}

/// Code points (or code units) to WTF-8, keeping a lone surrogate instead of replacing it.
fn points_to_wtf8(interp: &mut Interp<'_>, points: &[u32]) -> JsResult<crate::value::Wtf8> {
    let mut units: Vec<u16> = interp.try_vec_with_capacity(points.len())?;
    for point in points {
        if *point > 0xFFFF {
            let value = point - 0x10000;
            interp.try_push(&mut units, 0xD800 + (value >> 10) as u16)?;
            interp.try_push(&mut units, 0xDC00 + (value & 0x3FF) as u16)?;
        } else {
            interp.try_push(&mut units, *point as u16)?;
        }
    }
    Ok(crate::value::Wtf8::from_units(&units))
}

/// `RegExp.prototype.test(string)`.
///
/// §22.2.6.8 step 3 is `RegExpExec(R, S)`, **not** `R.[[RegExpMatcher]]`: a receiver whose
/// own `exec` is callable answers for itself, and any non-`null` answer is `true` whatever
/// its shape. Calling this module's `exec` directly skipped both halves, so
/// `RegExp.prototype.test.call({exec() { return function(){} }}, "")` threw `TypeError:
/// method called on a non-RegExp` where the spec answers `true`
/// (`test/staging/sm/RegExp/RegExpExec-exec-type-check.js`, bug 1667094).
fn test(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let text = arg(args, 0);
    let result = regexp_exec(interp, &this, &text)?;
    Ok(Value::Bool(!matches!(result, Value::Null)))
}

fn to_string(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // §22.2.6.9 `RegExp.prototype.toString` is **generic**: steps 2–5 are
    // `ToString(Get(R, "source"))` and `ToString(Get(R, "flags"))`, nothing about slots.
    // Requiring the internal slot (which this used to do) made
    // `RegExp.prototype.toString.call({source: "foo", flags: "bar"})` throw where the spec
    // and V8 both answer `"/foo/bar"`, and it made `RegExp.prototype.toString()` — the
    // prototype itself as receiver — throw instead of answering `"/(?:)/"`, because the
    // `source` and `flags` *getters* already know how to answer for that object.
    // `test/staging/sm/RegExp/toString.js` and `.../sm/RegExp/prototype.js` are the two
    // cases that caught it.
    //
    // The escaping is still the `source` getter's job (`escaped_source`), so the slot is
    // not needed here at all: `Get` runs the getter, and a plain object supplies its own
    // `source` text verbatim — which is what the spec asks for.
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("RegExp.prototype.toString called on a non-object"));
    };
    let source = interp
        .get_property(&object, "source")?
        .unwrap_or(Value::Undefined);
    let source = interp.to_js_string(&source)?;
    let flags = interp
        .get_property(&object, "flags")?
        .unwrap_or(Value::Undefined);
    let flags = interp.to_js_string(&flags)?;
    let mut out = crate::value::try_string_with_capacity(source.len() + flags.len() + 2)
        .map_err(|_| interp.out_of_memory())?;
    out.push('/');
    crate::value::try_string_push(&mut out, &source).map_err(|_| interp.out_of_memory())?;
    out.push('/');
    crate::value::try_string_push(&mut out, &flags).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string(out))
}

fn source(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // §22.2.6.13: `RegExp.prototype` has no pattern, and the spec has it answer `"(?:)"`
    // rather than throw — which is also what keeps `/` + source + `/` re-parseable.
    if is_regexp_prototype(interp, &this) {
        return interp.box_alloc(interp.try_string("(?:)"));
    }
    let data = data_of(interp, &this)?;
    let escaped = try_escaped_source(&data.source).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string_wtf8(escaped))
}

/// §22.2.6.13 `EscapeRegExpPattern`, plus the "empty answers `(?:)`" rule that both the
/// `source` getter and `toString` need so that `/` + source + `/` parses back.
///
/// Exactly this much is escaped: a `/` that is not already escaped, and the four characters
/// that would otherwise break the `/…/` literal form — `\n`, `\r` and the two line
/// separators U+2028/U+2029. §22.2.6.13's `EncodeCompileTimeString` is why: the answer has
/// to be re-parseable as source text, and a raw U+2028 inside a literal is a `LineTerminator`
/// rather than pattern text. Both the reference and this engine used to report them
/// verbatim, so `/` + source + `/` did not parse back
/// (`staging/sm/RegExp/source.js`, `toString.js`). Everything else is reported verbatim,
/// non-ASCII included — a surrogate pair survives as the pair, which is what `source/value-u`
/// re-parses.
pub(crate) fn escaped_source(source: &crate::value::Wtf8) -> crate::value::Wtf8 {
    match try_escaped_source(source) {
        Ok(text) => text,
        Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<u64>()),
    }
}

/// [`escaped_source`], reporting an allocation refusal instead of aborting.
///
/// The output is up to twice the pattern length (every `/` gains a backslash), so it is
/// built through fallible growth; `print` and the interpreter's error text keep the total
/// wrapper above.
pub(crate) fn try_escaped_source(
    source: &crate::value::Wtf8,
) -> Result<crate::value::Wtf8, crate::value::StringAllocError> {
    // An empty pattern reports `(?:)` so that `/` + source + `/` parses again.
    if source.is_empty() {
        return Ok(crate::value::Wtf8::new("(?:)"));
    }
    let units = source.to_units();
    let mut out: Vec<u16> = Vec::new();
    // Which characters to escape depends on what is already there. `source` is the pattern
    // *as written*, so `new RegExp("\\/")` — whose text is `\/` — already has its slash
    // escaped and must not get a second backslash. Escaping unconditionally turned
    // `eval("/" + "\\" + "/" + "/").source` into `"\\/"` where the answer is `"\/"`
    // (`literals/regexp/S7.8.5_A1.4_T2`, `S7.8.5_A2.4_T2`). A backslash is what makes the
    // next character literal, so all that is needed is to remember whether the previous
    // character was one.
    let mut escaped = false;
    // Whether a `/` would land inside a character class, where it needs no escaping at all:
    // `[/]` re-parses fine while `[\/]` is what a *written* backslash already produces. The
    // reference escapes both, so `/` + source + `/` gained a character it did not have
    // (`staging/sm/RegExp/escape.js`).
    let mut in_class = false;
    for unit in units {
        // A line terminator never gets a *second* backslash. `RegExp("\\\n")` is the pattern
        // text `\` + newline, whose last backslash already escapes the newline — so the
        // answer is `\n`, not `\\n` (`staging/sm/RegExp/escape.js`). The same holds for `\r`
        // and the two separators.
        // Every branch below emits at most six code units; reserving that up front makes
        // the pushes infallible without growing mid-unit.
        if out.capacity() - out.len() < 6 {
            let grow = out.capacity().max(16);
            out.try_reserve(grow)
                .map_err(|_| crate::value::StringAllocError::OutOfMemory)?;
        }
        if escaped {
            match unit {
                0x000A => out.push(u16::from(b'n')),
                0x000D => out.push(u16::from(b'r')),
                0x2028 | 0x2029 => {
                    out.push(u16::from(b'u'));
                    out.extend(format!("{unit:04x}").encode_utf16());
                }
                u => out.push(u),
            }
            escaped = false;
            continue;
        }
        match unit {
            u if u == u16::from(b'/') && !in_class => out.extend([u16::from(b'\\'), u]),
            u if u == u16::from(b'\n') => out.extend([u16::from(b'\\'), u16::from(b'n')]),
            u if u == u16::from(b'\r') => out.extend([u16::from(b'\\'), u16::from(b'r')]),
            // U+2028/U+2029 are `LineTerminator`s like `\n`/`\r`, and a literal cannot carry
            // them inside `/…/`, so they get the escaped spelling a literal has no other way
            // to express.
            0x2028 | 0x2029 => {
                out.extend([u16::from(b'\\'), u16::from(b'u')]);
                out.extend(format!("{unit:04x}").encode_utf16());
            }
            u if u == u16::from(b'[') => {
                in_class = true;
                out.push(u);
            }
            u if u == u16::from(b']') => {
                in_class = false;
                out.push(u);
            }
            u => out.push(u),
        }
        escaped = unit == u16::from(b'\\');
    }
    Ok(crate::value::Wtf8::from_units(&out))
}

/// The text handed to [`Regex::compile`], which reads `char`s and so cannot hold a lone
/// surrogate.
///
/// A lone surrogate in a pattern is a code unit to match. Spelling it as `\uXXXX` works in
/// non-Unicode mode, but in `u`/`v` mode that escape is a surrogate-pair *lead*: a following
/// `\uXXXX` low half would be folded into one astral atom. The raw lone surrogate therefore
/// has to become `\u{XXXX}`, which is a standalone code-unit atom and never pairs. The
/// reference accepts these too: `new RegExp("\ud800", "u")` compiles there and reports
/// `.source` as `"\ud800"`.
fn compile_text(
    interp: &mut Interp<'_>,
    source: &crate::value::Wtf8,
    unicode: bool,
) -> JsResult<String> {
    if let Some(text) = source.as_str() {
        return crate::value::try_owned_string(text).map_err(|_| interp.out_of_memory());
    }
    let units = source.to_units();
    let mut out =
        crate::value::try_string_with_capacity(units.len()).map_err(|_| interp.out_of_memory())?;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        let pair = units.get(index + 1).copied();
        match (unit, pair) {
            // A well-formed pair is one code point; keep it.
            (high @ 0xD800..=0xDBFF, Some(low @ 0xDC00..=0xDFFF)) => {
                let scalar =
                    0x10000 + ((u32::from(high) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                out.push(char::from_u32(scalar).expect("a surrogate pair is a scalar"));
                index += 2;
            }
            // A lone surrogate has no `char`, so it is spelled as its escape.
            (lone @ 0xD800..=0xDFFF, _) => {
                let escape = if unicode {
                    format!("\\u{{{lone:04X}}}")
                } else {
                    format!("\\u{lone:04X}")
                };
                crate::value::try_string_push(&mut out, &escape)
                    .map_err(|_| interp.out_of_memory())?;
                index += 1;
            }
            (unit, _) => {
                out.push(char::from_u32(u32::from(unit)).expect("a BMP unit is a scalar"));
                index += 1;
            }
        }
    }
    Ok(out)
}

/// `RegExp.prototype.flags` — §22.2.4.8.
///
/// Every flag is `Get(R, name)`, one observable property read each, **not** a peek at the
/// internal slots. That is what makes `get-global-err` throw (the `global` getter is user
/// code) and what makes `builtin-success-g-set-lastindex` see `global: false` on a regexp
/// that *is* global — and, because `@@match` derives `global` from this string, what makes
/// it behave like the reference instead of like the slot.
///
/// The order below is the spec's canonical order (`dgimsuvy`), so the answer reads the same
/// as `RegExp.prototype.toString` builds it.
fn flags(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("flags called on a non-object"));
    };
    let mut out = String::with_capacity(8);
    for (name, letter) in [
        ("hasIndices", 'd'),
        ("global", 'g'),
        ("ignoreCase", 'i'),
        ("multiline", 'm'),
        ("dotAll", 's'),
        ("unicode", 'u'),
        ("unicodeSets", 'v'),
        ("sticky", 'y'),
    ] {
        let value = interp
            .get_property(&object, name)?
            .unwrap_or(Value::Undefined);
        if value.to_boolean() {
            out.push(letter);
        }
    }
    interp.box_alloc(interp.try_string(out))
}

fn data_of(interp: &mut Interp<'_>, this: &Value) -> JsResult<RegExpData> {
    match this.as_object().and_then(|object| object.regexp()) {
        Some(data) => Ok(data.clone()),
        None => Err(interp.type_error("method called on a non-RegExp")),
    }
}

/// Every `RegExp.prototype` accessor starts here (§22.2.6.4's preamble).
///
/// `RegExp.prototype` is deliberately **not** a `RegExp`: it has no `[[OriginalSource]]`
/// and no `[[OriginalFlags]]`, and the spec says so explicitly so that the getters answer
/// the "no pattern" values (`undefined` for a flag, `"(?:)"` for `source`, `""` for
/// `flags`) instead of throwing. Anything else without the internal slot is a `TypeError`.
fn is_regexp_prototype(interp: &Interp<'_>, this: &Value) -> bool {
    let Some(object) = this.as_object() else {
        return false;
    };
    let Some(proto) = interp.realm.regexp_proto.as_ref() else {
        return false;
    };
    object.ptr_eq(proto)
}

/// One of the boolean flag accessors.
fn flag_getter(interp: &mut Interp<'_>, this: Value, pick: fn(&Flags) -> bool) -> JsResult<Value> {
    if is_regexp_prototype(interp, &this) {
        return Ok(Value::Undefined);
    }
    let data = data_of(interp, &this)?;
    Ok(Value::Bool(pick(&data.regex.flags)))
}

fn global(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.global)
}
fn ignore_case(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.ignore_case)
}
fn multiline(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.multiline)
}
fn sticky(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.sticky)
}
fn unicode(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.unicode)
}
fn unicode_sets(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.unicode_sets)
}
fn dot_all(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.dot_all)
}
fn has_indices(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    flag_getter(interp, this, |flags| flags.has_indices)
}

// -- the Symbol methods ------------------------------------------------------
//
// These are what `String.prototype.match` and friends dispatch to. Each one re-reads the
// pattern's flags through the object's own properties, as the spec does, so a subclass
// that overrides `lastIndex` keeps working.

/// `String.prototype.match`'s hook — §22.2.7.2.
///
/// The global branch collects `ToString(result[0])`, **not** the result objects: `"aa".match(/a/g)`
/// is `["a","a"]`, an array of strings. It used to push the whole `exec` array, so every
/// global match came back as a nested array — visible to any `===` comparison against a
/// string, which is most of `S15.5.4.10_A2_*`.
fn symbol_match(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("Symbol.match called on a non-object"));
    };
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    let text_value = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
    // §22.2.7.2 step 3 reads `flags` **before** it decides anything, and reads it once:
    // `global` and `unicode` are parsed out of that string rather than read as their own
    // properties. Reading `global`/`unicode` directly made `flags-tostring-error` and
    // `get-flags-err` unreachable — a regexp whose `flags` getter throws was silently
    // treated as non-global instead of throwing, and a subclass that overrides `flags`
    // was ignored entirely.
    let flags = interp
        .get_property(&object, "flags")?
        .unwrap_or(Value::Undefined);
    let flags = interp.checked_to_string(&flags)?;
    let is_global = flags.contains('g');
    let full_unicode = flags.contains('u') || flags.contains('v');
    if !is_global {
        return regexp_exec(interp, &Value::Object(object), &text_value);
    }
    interp.set_property(&object, "lastIndex", Value::Int(0))?;
    let units = text.to_units();
    let mut results = Vec::new();
    loop {
        let result = regexp_exec(interp, &Value::Object(object.clone()), &text_value)?;
        let Value::Object(hit) = result else {
            // `null` ends the walk; an empty `A` means the whole match failed.
            break;
        };
        let matched = interp.get_property(&hit, "0")?.unwrap_or(Value::Undefined);
        // `ToString(result[0])`, keeping the code units: a match can *be* half a surrogate
        // pair (`. ` without `u`), and the lossy `String` path turns that half into U+FFFD —
        // `"𠮷".match(/./g)` answered two replacement characters instead of the two halves.
        let matched = interp.checked_to_wtf8(&matched)?;
        let empty = matched.is_empty();
        results.push(interp.box_alloc(interp.try_string_wtf8(matched))?);
        if empty {
            // An empty match leaves `lastIndex` where it was, so it is advanced by one
            // position — a code point rather than a unit under `u`.
            let next = interp
                .get_property(&object, "lastIndex")?
                .unwrap_or(Value::Int(0));
            let next = interp.to_js_number(&next)?;
            let next = advance_string_index(&units, next, full_unicode);
            interp.set_property(&object, "lastIndex", Value::Float(next))?;
        }
    }
    if results.is_empty() {
        return Ok(Value::Null);
    }
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(results))?,
    ))
}

/// §22.2.7.3 `RegExp.prototype [ @@matchAll ] ( string )`.
///
/// Two things here are easy to get wrong and are both tested by test262:
///
/// * **`lastIndex` is read once, at creation, and shows up as a property *copy*.** The
///   species constructor is handed `(R, flags)` and would therefore carry `R`'s
///   `lastIndex` over, so the value is read here first, coerced with `ToLength`, and set on
///   the *clone* — `this-lastindex-cached.js` asserts that reassigning `R.lastIndex`
///   afterwards changes nothing.
/// * **`Symbol.match` is consulted through `IsRegExp`, not through the internal slot.**
///   `isregexp-called-once.js` installs a counting getter on `RegExp.prototype[@@match]`,
///   so the pattern's regexp-ness has to be probed exactly once.
///
/// Returning `string.matchAll(re)` for a string pattern works because this method exists:
/// the string method is specified to build a `RegExp` and then call *this*. The previous
/// error message ("matchAll needs a global RegExp") pointed the blame at the caller's
/// regexp, which was never the problem.
fn symbol_match_all(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("Symbol.matchAll called on a non-object"));
    };
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    // A missing `%RegExp%` means the realm is half-built; `undefined` here would turn that
    // into a confusing "not a constructor" instead of the real problem.
    let default_constructor = match interp.realm.regexp_ctor.clone() {
        Some(constructor) => Value::Object(constructor),
        None => return Err(interp.type_error("the realm has no RegExp constructor")),
    };
    let constructor = interp.species_constructor(&object, default_constructor.clone())?;
    let flags = interp
        .get_property(&object, "flags")?
        .unwrap_or(Value::Undefined);
    let flags = interp.checked_to_string(&flags)?;
    let matcher = interp.construct(
        constructor,
        default_constructor,
        vec![
            Value::Object(object.clone()),
            interp.box_alloc(interp.try_string(flags.clone()))?,
        ],
    )?;
    let Some(matcher) = matcher.as_object().cloned() else {
        return Err(interp.type_error("species constructor did not answer an object"));
    };
    // `IsRegExp` is **not** re-read here. `Construct(C, «R, flags»)` above already ran it
    // (the `RegExp` constructor's step 2) and that is the read `isregexp-called-once` counts;
    // doing it again here made the `@@match` getter fire twice. For the same reason a plain
    // object whose getter throws throws from the constructor — `isregexp-this-throws` passes
    // without a second probe. What is needed locally is only the internal-slot test, to
    // decide whether `lastIndex` belongs on the clone.
    let is_regexp = object.regexp().is_some();
    if is_regexp {
        // §22.2.7.3 MatchAllIterator steps 2.e–2.g. `ToLength` of a `lastIndex` that is an
        // object runs its `valueOf`, which is what `this-lastindex-cached.js` relies on.
        let cached = interp
            .get_property(&object, "lastIndex")?
            .unwrap_or(Value::Undefined);
        let cached = interp.to_js_number(&cached)?;
        let cached = to_length(cached);
        interp.set_property(&matcher, "lastIndex", Value::Float(cached))?;
    }
    // The two flags are read off the **coerced flag string**, not off the clone. A species
    // constructor that returns a regexp with a throwing `global` getter therefore never
    // runs it — `species-regexp-get-global-throws.js` asserts exactly that.
    let global = flags.contains('g');
    let full_unicode = flags.contains('u') || flags.contains('v');
    Ok(new_regexp_string_iterator(
        interp,
        matcher,
        text,
        global,
        full_unicode,
    ))
}

/// `%RegExpStringIteratorPrototype%`, created on first use.
///
/// It is installed lazily rather than at bootstrap because `RegExp` is installed before
/// `Iterator.prototype` exists in some embedders, and because the prototype needs the
/// realm's `%Object.prototype%` only.
fn regexp_string_iterator_proto(interp: &mut Interp<'_>) -> Gc<JsObject> {
    if let Some(proto) = interp.realm.iterator_protos.get(REGEXP_STRING_ITERATOR_TAG) {
        return proto.clone();
    }
    interp.new_iterator_prototype(REGEXP_STRING_ITERATOR_TAG, regexp_string_iterator_next)
}

const REGEXP_STRING_ITERATOR_TAG: &str = "RegExp String Iterator";

/// §22.2.9.1 CreateRegExpStringIterator — the object behind `[@@matchAll]`.
///
/// The state lives under non-enumerable "_"-prefixed properties, the same shape the array
/// iterators use. Two of the four are internal slots and two are the flags that decide how
/// `next` advances, so `Object.keys` on the iterator stays empty either way.
fn new_regexp_string_iterator(
    interp: &mut Interp<'_>,
    matcher: Gc<JsObject>,
    text: crate::value::Wtf8,
    global: bool,
    full_unicode: bool,
) -> Value {
    let proto = regexp_string_iterator_proto(interp);
    let object = interp.new_object(Some(proto));
    // Non-enumerable, so `Object.keys` on the iterator stays `[]` as the reference's does.
    // They are ordinary properties rather than true internal slots, which is the same trade
    // the array iterators make; `next` re-checks `_iterating` is *own*, so an object that
    // merely inherits from an iterator (`Object.create(iterator)`) is still a `TypeError`.
    let hidden = |value: Value| Property {
        value: Some(value),
        writable: true,
        enumerable: false,
        configurable: true,
        ..Property::default()
    };
    object.define("_iterating", hidden(Value::Bool(true)));
    object.define("_matcher", hidden(Value::Object(matcher)));
    object.define("_string", hidden(interp.string_wtf8(text)));
    object.define("_global", hidden(Value::Bool(global)));
    object.define("_fullUnicode", hidden(Value::Bool(full_unicode)));
    Value::Object(object)
}

/// §22.2.9.2.1 `%RegExpStringIteratorPrototype%.next()`.
///
/// Step order matters: the *matcher's* `exec` is looked up **each time** rather than once at
/// creation, so replacing `RegExp.prototype.exec` between two `next` calls is observed.
fn regexp_string_iterator_next(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let Some(iterator) = this.as_object().cloned() else {
        return Err(interp.type_error("next called on a non-object"));
    };
    // §22.2.9.2.1 step 3: the slots have to be the object's *own*. A prototype-inherited
    // `_iterating` would let `Object.create(iterator).next()` walk the original's state,
    // which is exactly what `next-missing-internal-slots.js` forbids.
    let iterating = match iterator.own_property("_iterating") {
        Some(property) => property.value.unwrap_or(Value::Undefined),
        None => {
            return Err(
                interp.type_error("next called on an object that is not a RegExp String Iterator")
            );
        }
    };
    if !iterating.to_boolean() {
        return Ok(iterator_result(interp, Value::Undefined, true));
    }
    let matcher = interp
        .get_property(&iterator, "_matcher")?
        .unwrap_or(Value::Undefined);
    let text = interp
        .get_property(&iterator, "_string")?
        .unwrap_or(Value::Undefined);
    let global = interp
        .get_property(&iterator, "_global")?
        .unwrap_or(Value::Undefined)
        .to_boolean();
    let full_unicode = interp
        .get_property(&iterator, "_fullUnicode")?
        .unwrap_or(Value::Undefined)
        .to_boolean();
    let match_value = regexp_exec(interp, &matcher, &text)?;
    if matches!(match_value, Value::Null) {
        iterator.define_data("_iterating", Value::Bool(false));
        return Ok(iterator_result(interp, Value::Undefined, true));
    }
    if !global {
        iterator.define_data("_iterating", Value::Bool(false));
        return Ok(iterator_result(interp, match_value, false));
    }
    // "Global" means: match again from the advanced `lastIndex`. An empty match would leave
    // it where it is, so it is pushed forward by one — and the units it moves are code
    // points under `u`, which is what `u-advance-after-empty.js` checks on an astral pair.
    let empty = {
        let Value::Object(ref hit) = match_value else {
            return Err(interp.type_error("exec did not answer an array"));
        };
        let first = interp.get_property(hit, "0")?.unwrap_or(Value::Undefined);
        interp.to_js_string(&first)?.is_empty()
    };
    if empty {
        let matcher_object = match matcher.as_object() {
            Some(object) => object.clone(),
            None => return Err(interp.type_error("exec did not answer an array")),
        };
        let index = interp
            .get_property(&matcher_object, "lastIndex")?
            .unwrap_or(Value::Int(0));
        let index = interp.to_js_number(&index)?;
        let units = text
            .as_wtf8()
            .map(|text| text.to_units())
            .unwrap_or_default();
        let next = advance_string_index(&units, index, full_unicode);
        interp.set_property(&matcher_object, "lastIndex", Value::Float(next))?;
    }
    Ok(iterator_result(interp, match_value, false))
}

/// §7.1.20 `ToLength`, as a number rather than a `usize`.
///
/// Kept local rather than reusing `array`'s, which clamps to `MAX_SAFE_INTEGER` as an index
/// type: `lastIndex` is stored back into the regexp, so the exact double has to survive.
fn to_length(value: f64) -> f64 {
    if value.is_nan() || value <= 0.0 {
        return 0.0;
    }
    value.trunc().min(9_007_199_254_740_991.0)
}

/// §22.2.9.2.1 `AdvanceStringIndex(S, index, unicode)`.
///
/// The stride is one *unit* unless `fullUnicode`, in which case an index that lands on the
/// lead half of a surrogate pair skips both halves. `index + 1` is returned unchanged past
/// the end, so the caller's next `exec` fails and the iteration stops.
fn advance_string_index(units: &[u16], index: f64, unicode: bool) -> f64 {
    if !unicode || !index.is_finite() || index < 0.0 {
        return index + 1.0;
    }
    let start = index as usize;
    let Some(&lead) = units.get(start) else {
        return index + 1.0;
    };
    if !(0xD800..=0xDBFF).contains(&lead) {
        return index + 1.0;
    }
    match units.get(start + 1) {
        Some(&trail) if (0xDC00..=0xDFFF).contains(&trail) => index + 2.0,
        _ => index + 1.0,
    }
}

/// §7.4.14 `RegExpExec(R, S)` — the *generic* one, which is what every `@@` method uses.
///
/// A pattern whose `exec` is callable gets to answer for itself (that is how a subclass or a
/// duck-typed matcher participates), and only an `undefined` answer falls back to the
/// builtin. Requiring the result to be an object or `null` is a real check, not a formality:
/// `exec-return-type-invalid.js` asserts the `TypeError`.
pub(crate) fn regexp_exec(
    interp: &mut Interp<'_>,
    matcher: &Value,
    text: &Value,
) -> JsResult<Value> {
    let exec_fn = match matcher.as_object() {
        Some(object) => interp.get_property(object, "exec")?,
        None => None,
    };
    if let Some(exec_fn) = exec_fn
        && matches!(&exec_fn, Value::Object(function) if function.is_callable())
    {
        let result = interp.call_value(exec_fn, matcher.clone(), vec![text.clone()])?;
        return match result {
            Value::Object(_) | Value::Null => Ok(result),
            _ => Err(interp.type_error("exec must answer an object or null")),
        };
    }
    let Some(object) = matcher.as_object().cloned() else {
        return Err(interp.type_error("method called on a non-RegExp"));
    };
    let text = interp.checked_to_wtf8(text)?;
    exec_on(interp, &object, &text)
}

/// An `{value, done}` iterator result, created with the realm's `%Object.prototype%`.
fn iterator_result(interp: &mut Interp<'_>, value: Value, done: bool) -> Value {
    let proto = interp.realm.object_proto.clone();
    let result = interp.new_object(Some(proto));
    result.define_data("value", value);
    result.define_data("done", Value::Bool(done));
    Value::Object(result)
}

/// `String.prototype.search`'s hook: the index of the first match, or -1.
///
/// §22.2.6.13. Step 5 delegates to `RegExpExec`, not to the compiled matcher — the same
/// correction `@@replace` (§4.40) and `@@split` (§4.41) needed, and this was the last member
/// of the family still scanning directly. The visible consequence is that a receiver which
/// is not a `RegExp` must still work, because `RegExpExec` only insists on an `exec`:
///
/// ```js
/// RegExp.prototype[Symbol.search].call({exec: () => ({index: 2})}, "abc")   // 2
/// ```
///
/// It failed 5 of the 23 cases in `RegExp/prototype/Symbol.search`, and the error was
/// `method called on a non-RegExp` — blaming the caller for using the hook the spec says to.
///
/// **`lastIndex` is read, not just written.** The obvious implementation resets it with one
/// `Set`; the spec reads it first and only writes when it is not already `0`, which is
/// observable through a getter/setter pair, and `lastindex-no-restore` counts both:
///
/// * `lastIndexReads == 2` — once here, once inside `exec`'s own `[[Get]]`;
/// * `lastIndexWrites == 0` when it started at `0`, `== 1` when it did not.
///
/// Getting this wrong is invisible without an accessor, which is exactly why the test uses
/// one. A poisoned getter must also propagate (`get-lastindex-err`).
fn symbol_search(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("Symbol.search called on a non-object"));
    };
    let text = arg(args, 0);
    // §22.2.6.13 steps 4–8, in order. Every one of them is observable, and
    // `lastindex-no-restore` counts the reads and writes through a getter/setter pair:
    //
    //   4. previousLastIndex = Get(rx, "lastIndex")      // read 1
    //   5. if previousLastIndex is not 0: Set(rx, 0)
    //   6. result = RegExpExec(rx, S)                    // may read again
    //   7. currentLastIndex = Get(rx, "lastIndex")       // read 2
    //   8. if currentLastIndex is not previousLastIndex: Set(rx, previousLastIndex)
    //
    // So a `lastIndex` of 0 is *never written*, one of 420 is written twice when `exec`
    // leaves it alone — and the restore in step 8 is what makes `search` non-destructive.
    // Resetting up front and not restoring (the obvious reading) gets every one of those
    // wrong, and looks correct until an accessor is watching.
    let previous = interp.get_property(&object, "lastIndex")?;
    let previous_is_zero = matches!(previous, Some(Value::Int(0)) | None);
    if !previous_is_zero {
        interp.set_property(&object, "lastIndex", Value::Int(0))?;
    }
    let result = regexp_exec(interp, &this, &text)?;
    let current = interp.get_property(&object, "lastIndex")?;
    let unchanged = match (&current, &previous) {
        (Some(a), Some(b)) => a.same_value(b),
        (None, None) => true,
        _ => false,
    };
    if !unchanged {
        let restore = previous.clone().unwrap_or(Value::Undefined);
        interp.set_property(&object, "lastIndex", restore)?;
    }
    let Value::Object(array) = result else {
        // `null` means "no match"; a broken `exec` already threw inside `regexp_exec`.
        return Ok(Value::Int(-1));
    };
    Ok(interp
        .get_property(&array, "index")?
        .unwrap_or(Value::Int(-1)))
}

/// `String.prototype.split`'s hook.
///
/// §22.2.6.14. This is the last of the `Symbol.*` family to stop scanning with the compiled
/// matcher directly, and it matters for the same reason `@@replace` did: a subclass or a
/// duck-typed object has to be able to answer for itself.
///
/// ```js
/// var r = /a/; r.exec = () => null; "abc".split(r)   // ["abc"], and exec ran
/// ```
///
/// Three details are easy to get wrong and each one has cases behind it:
///
/// * **`flags` gets a `y` appended** unless it already has one (step 8). The clone is
///   sticky so that `exec` anchors at `lastIndex`; without it a pattern without `g` would
///   match from anywhere and the bookkeeping below silently produces the wrong pieces.
/// * **`limit` is `ToUint32`, not a clamp.** `split(re, -1)` keeps everything because
///   `ToUint32(-1)` is 4294967295, while `split(re, 2**32)` is the empty array. The
///   previous code treated negatives as zero, which was wrong for exactly those inputs.
/// * **the scan resumes at `p`, not at the end of the match.** Only `p` moves; getting past
///   a zero-width match has to go through `AdvanceStringIndex`, which is the `e == p` branch.
fn symbol_split(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("Symbol.split called on a non-object"));
    };
    // 4. `ToString(string)` comes before anything else is read off the regexp.
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    let units = text.to_units();
    // 5. `SpeciesConstructor(rx, %RegExp%)`.
    let default_constructor = match interp.realm.regexp_ctor.clone() {
        Some(constructor) => Value::Object(constructor),
        None => return Err(interp.type_error("the realm has no RegExp constructor")),
    };
    let constructor = interp.species_constructor(&object, default_constructor.clone())?;
    // 6-7. `flags` is `ToString(Get(rx, "flags"))` — the property, not the pattern's slots.
    let flags = interp
        .get_property(&object, "flags")?
        .unwrap_or(Value::Undefined);
    let flags = interp.checked_to_string(&flags)?;
    // 8. `unicodeMatching` is decided from the `flags` *string*, and `y` is appended when
    // absent so that `exec` anchors at `lastIndex`.
    let unicode_matching = flags.contains('u') || flags.contains('v');
    let sticky_flags = if flags.contains('y') {
        flags.clone()
    } else {
        format!("{flags}y")
    };
    // 9. `Construct(C, «rx, flags»)`. **`newTarget` is `C`, not `%RegExp%`**: passing the
    // default here made the clone a plain `RegExp` even when `C` was a subclass, so a
    // subclass's `exec` on its prototype was never reached — `@@split` then scanned with the
    // builtin matcher and quietly produced the right pieces for the wrong reason. Every
    // clone-routing probe (`split:exec-is-taken-from-...`) was blind to it until `exec` was
    // observed at the prototype rather than on the receiver.
    let splitter = interp.construct(
        constructor.clone(),
        constructor,
        vec![
            Value::Object(object),
            interp.box_alloc(interp.try_string(sticky_flags))?,
        ],
    )?;
    // `SpeciesCreate` answering a primitive would be a `TypeError` further down (the clone
    // has to carry a `lastIndex`); failing here names the real cause.
    let Some(splitter_object) = splitter.as_object().cloned() else {
        return Err(interp.type_error("species constructor did not answer an object"));
    };
    // 11-12. `lim` is `ToUint32(limit)`; a zero limit is the empty array *before* any match.
    let limit = match arg(args, 1) {
        Value::Undefined => u32::MAX,
        other => Value::Float(interp.to_js_number(&other)?).to_uint32(),
    };
    let mut parts: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(Value::Object(
            interp.box_alloc(interp.try_new_array(parts))?,
        ));
    }
    let size = units.len();
    // 13. An empty subject still asks `exec` once — `"".split(/x/)` is `[""]`, but
    // `"".split(/(?:)/)` is `[]` because that match *succeeds*, so the algorithm returns
    // the (still empty) array instead of falling through to the tail.
    if size == 0 {
        let subject = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
        let result = regexp_exec(interp, &splitter, &subject)?;
        if matches!(result, Value::Null) {
            parts.push(interp.box_alloc(interp.try_string_wtf8(text))?);
        }
        return Ok(Value::Object(
            interp.box_alloc(interp.try_new_array(parts))?,
        ));
    }
    let mut last = 0usize;
    let mut scan = 0usize;
    // 14. `scan` is `q`, the search position; `last` is `p`, the end of the previous match.
    while scan < size {
        // 14.a. `lastIndex` is written before every `exec`, through the property system so
        // that a clone with a setter (or a subclass) observes the write.
        interp.set_property(&splitter_object, "lastIndex", Value::Int(scan as i32))?;
        let subject = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
        let result = regexp_exec(interp, &splitter, &subject)?;
        let Value::Object(hit) = &result else {
            // 14.b. No match here: step the search position and try again.
            scan = advance_string_index(&units, scan as f64, unicode_matching) as usize;
            continue;
        };
        // 14.c. `e` is `ToLength(Get(splitter, "lastIndex"))`, clamped to the subject.
        let end = interp
            .get_property(&splitter_object, "lastIndex")?
            .unwrap_or(Value::Undefined);
        let end = to_length(interp.to_js_number(&end)?);
        let end = if end > size as f64 {
            size
        } else {
            end as usize
        };
        if end == last {
            // 14.c.iii. A zero-width match at `p` cannot split anything; stepping is what
            // keeps the loop finite.
            scan = advance_string_index(&units, scan as f64, unicode_matching) as usize;
            continue;
        }
        // 14.c.iv-v. Accept the piece before the match, then every capture group as-is (a
        // group that did not participate stays `undefined`).
        parts.push(interp.box_alloc(
            interp.try_string_wtf8(crate::value::Wtf8::from_units(&units[last..scan])),
        )?);
        if parts.len() as u32 == limit {
            return Ok(Value::Object(
                interp.box_alloc(interp.try_new_array(parts))?,
            ));
        }
        last = end;
        // 14.c.vi is `LengthOfArrayLike(z)` — the `length` *property*, so a hand-made `exec`
        // result is honoured exactly like the builtin array.
        let length = interp
            .get_property(hit, "length")?
            .unwrap_or(Value::Undefined);
        let length = to_length(interp.to_js_number(&length)?) as usize;
        for i in 1..length {
            let capture = interp
                .get_property(hit, &i.to_string())?
                .unwrap_or(Value::Undefined);
            parts.push(capture);
            if parts.len() as u32 == limit {
                return Ok(Value::Object(
                    interp.box_alloc(interp.try_new_array(parts))?,
                ));
            }
        }
        // 14.c.vii. The search resumes at `p`, **not** at the end of the match.
        scan = last;
    }
    // 15. The tail, clamped in case `lastIndex` ran past the end of the subject.
    let last = last.min(size);
    parts.push(
        interp.box_alloc(interp.try_string_wtf8(crate::value::Wtf8::from_units(&units[last..])))?,
    );
    Ok(Value::Object(
        interp.box_alloc(interp.try_new_array(parts))?,
    ))
}

/// `RegExp.prototype[Symbol.replace]` — §22.2.6.11, the half `String.prototype.replace` and
/// `replaceAll` delegate to.
///
/// **Every match comes from `RegExpExec(R, S)`**, never from the internal matcher. That is
/// what lets a subclass or a duck-typed object answer for itself:
///
/// ```js
/// var r = /a/; r.exec = () => null; "abc".replace(r, "X")   // "abc", and exec ran once
/// ```
///
/// This function used to scan with the compiled matcher directly, so the observable
/// contract was wrong in three ways at once — `exec` was never called, `lastIndex` was
/// never written back, and `unicode`/`global` were read off the pattern's flags instead of
/// off the properties. Forty of the seventy `Symbol.replace` test262 cases failed on
/// exactly those three.
///
/// The step order is load-bearing and matches the spec literally, because the cases assert
/// it: `ToString(string)` (3), `IsCallable`+`ToString` of the replacement (5–7, so a bad
/// replacement throws *before* any property of the regexp is touched), `flags` (9),
/// `global` (10), and only then `unicode` (11.c) — which is read **only** in the global
/// branch, so a non-global regexp with a throwing `unicode` getter does not throw.
fn symbol_replace(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object().cloned() else {
        return Err(interp.type_error("Symbol.replace called on a non-object"));
    };
    let matcher = Value::Object(object.clone());
    // 3. `ToString(string)`.
    let text = interp.checked_to_wtf8(&arg(args, 0))?;
    let units = text.to_units();
    // 5–7. A functional replacement is used as-is; anything else is coerced *now*, before the
    // regexp's own properties are read.
    let replacement = arg(args, 1);
    let functional = matches!(&replacement, Value::Object(o) if o.is_callable());
    let template = if functional {
        None
    } else {
        Some(interp.checked_to_wtf8(&replacement)?)
    };
    // 9. `ToString(Get(rx, "flags"))`. Read even when the value is later unused, because the
    // getter's side effects (and its throw) are observable.
    let flags = interp
        .get_property(&object, "flags")?
        .unwrap_or(Value::Undefined);
    let flags = interp.checked_to_string(&flags)?;
    // 10–11. `global` and `fullUnicode` come from the `flags` string, not from the
    // `global`/`unicode` properties. Reading the latter would be observable and is not what
    // the spec says; a getter for `flags` still sees those properties inside the getter
    // itself (`get-global-err`, `coerce-global`).
    let global = flags.contains('g');
    let full_unicode = flags.contains('u') || flags.contains('v');
    if global {
        interp.set_property(&object, "lastIndex", Value::Int(0))?;
    }
    // 12. Collect the `RegExpExec` results. Their array-like properties are not read until
    // every match has been found: reading `length`, `[0]` and the captures here would be
    // observable during the next `exec` and is out of order (`replace-trace.js`). The only
    // per-hit read needed for the loop is `ToString(result[0])`, to notice an empty match
    // and advance `lastIndex`.
    let mut results: Vec<Value> = Vec::new();
    loop {
        let subject = interp.box_alloc(interp.try_string_wtf8(text.clone()))?;
        let result = regexp_exec(interp, &matcher, &subject)?;
        let Value::Object(hit) = &result else {
            break;
        };
        if !global {
            results.push(result);
            break;
        }
        let zero = interp.get_property(hit, "0")?.unwrap_or(Value::Undefined);
        let matched = interp.checked_to_wtf8(&zero)?.to_units();
        results.push(result);
        // An empty match has to advance `lastIndex` or the loop cannot end.
        if !matched.is_empty() {
            continue;
        }
        let this_index = interp
            .get_property(&object, "lastIndex")?
            .unwrap_or(Value::Int(0));
        let this_index = interp.to_js_number(&this_index)?;
        let next = advance_string_index(&units, to_length(this_index), full_unicode);
        interp.set_property(&object, "lastIndex", Value::Float(next))?;
    }
    if results.is_empty() {
        return interp.box_alloc(interp.try_string_wtf8(text));
    }
    // 14. Assemble.
    let mut out: Vec<u16> = Vec::new();
    let mut next_source_position = 0usize;
    for result in &results {
        let Value::Object(hit) = result else {
            unreachable!("regexp_exec answers an object or null");
        };
        // 14.b.i: `LengthOfArrayLike` reads the `length` **property**, not the internal array
        // length. A hand-made `exec` result is a plain object, so `array_length()` answered
        // `None` and every group vanished; a group whose `toString` throws then never threw.
        let length = interp
            .get_property(hit, "length")?
            .unwrap_or(Value::Undefined);
        let length = to_length(interp.to_js_number(&length)?) as usize;
        let captures_count = length.saturating_sub(1);
        // 14.b.iii: `matched` is read before `index`.
        let zero = interp.get_property(hit, "0")?.unwrap_or(Value::Undefined);
        let matched = interp.checked_to_wtf8(&zero)?.to_units();
        let index = interp
            .get_property(hit, "index")?
            .unwrap_or(Value::Undefined);
        let index = interp.to_js_number(&index)?;
        // A `lastIndex`/`index` past the end has no characters before it, but the text still
        // appends to the end rather than panicking — the spec clamps `position`.
        let position = to_length(index) as usize;
        let position = position.min(units.len());
        // 14.b.vi–vii: each capture is `Get`, then `ToString` when defined. A missing capture
        // stays `undefined` in the list (it is an argument for a functional replacer, and the
        // empty string for `$n`).
        let mut captures: Vec<Value> = interp.try_vec_with_capacity(captures_count)?;
        for i in 1..=captures_count {
            let capture = interp
                .get_property(hit, &i.to_string())?
                .unwrap_or(Value::Undefined);
            let capture = match capture {
                Value::Undefined => Value::Undefined,
                other => {
                    let units = interp.checked_to_wtf8(&other)?.to_units();
                    interp
                        .box_alloc(interp.try_string_wtf8(crate::value::Wtf8::from_units(&units)))?
                }
            };
            interp.try_push(&mut captures, capture)?;
        }
        // 14.b.viii: the groups object is read after all capture conversions, and before
        // either dispatch path.
        let named_captures = interp
            .get_property(hit, "groups")?
            .unwrap_or(Value::Undefined);
        // §22.2.6.11 step 14.j.i: a match whose `index` moved **backwards** is an
        // ill-behaved `exec` override, and the substitution for it is ignored entirely —
        // neither the replacement nor the skipped text is appended
        // (`Symbol.replace/g-pos-decrement`). Clamping the start instead duplicated the
        // replacement.
        if position < next_source_position {
            continue;
        }
        let start = position;
        if start > units.len() {
            break;
        }
        out.extend_from_slice(&units[next_source_position..start]);
        let substituted = substitute_generic(
            interp,
            &replacement,
            template.as_ref(),
            &matched,
            &captures,
            named_captures,
            &units,
            start,
        )?;
        out.extend_from_slice(&substituted);
        next_source_position = start + matched.len();
    }
    if next_source_position < units.len() {
        out.extend_from_slice(&units[next_source_position..]);
    }
    interp.box_alloc(interp.try_string_wtf8(crate::value::Wtf8::from_units(&out)))
}

/// Expand one match of `RegExp.prototype[@@replace]`.
///
/// Every capture is a **value** out of the `RegExpExec` result. They have already been
/// `ToString`-ed in the assembly phase, in order and before `groups` is read — an `exec` that
/// returns `{ 0: ..., 1: { toString throws } }` is observable, and
/// `result-coerce-capture-err.js` asserts the throw.
#[allow(clippy::too_many_arguments)]
fn substitute_generic(
    interp: &mut Interp<'_>,
    replacement: &Value,
    template: Option<&crate::value::Wtf8>,
    matched: &[u16],
    captures: &[Value],
    named_captures: Value,
    units: &[u16],
    position: usize,
) -> JsResult<Vec<u16>> {
    // 14.c. A callable replacement gets the match, every group, the position and the string.
    if let Value::Object(function) = replacement
        && function.is_callable()
    {
        let matched =
            crate::value::try_wtf8_from_units(matched).map_err(|_| interp.out_of_memory())?;
        let mut args: Vec<Value> = interp.try_vec_with_capacity(captures.len() + 4)?;
        interp.try_push(
            &mut args,
            interp.box_alloc(interp.try_string_wtf8(matched))?,
        )?;
        for capture in captures {
            interp.try_push(&mut args, capture.clone())?;
        }
        interp.try_push(&mut args, Value::Int(position as i32))?;
        let whole = crate::value::try_wtf8_from_units(units).map_err(|_| interp.out_of_memory())?;
        interp.try_push(&mut args, interp.box_alloc(interp.try_string_wtf8(whole))?)?;
        // 14.c.viii: the **groups** object is the last argument — and only when
        // `Get(result, "groups")` is not `undefined`. A pattern with no names has no
        // `groups` property at all, so the callback gets 5 arguments rather than 6
        // (`Symbol.replace/fn-invoke-args` counts them).
        if !matches!(named_captures, Value::Undefined) {
            interp.try_push(&mut args, named_captures)?;
        }
        // 14.c.ix: the *result* of the call is `ToString`-ed, keeping any unpaired surrogate
        // it produced.
        let outcome = interp.call_value(Value::Object(function.clone()), Value::Undefined, args)?;
        let outcome = interp.checked_to_wtf8(&outcome)?;
        return crate::value::try_wtf8_to_units(&outcome).map_err(|_| interp.out_of_memory());
    }
    let Some(template) = template else {
        // A non-callable replacement was coerced by the caller; reaching here would mean the
        // two decisions disagreed.
        return Err(interp.type_error("replacement was neither callable nor coerced"));
    };
    // §22.1.3.19.1 steps 2–3: `namedCaptures` is `Get(result, "groups")`, and when it is not
    // `undefined` it is **`ToObject`-ed right away** — so `groups: null` is a `TypeError`
    // before the template is even looked at (`Symbol.replace/result-coerce-groups-err`), and
    // `groups: "123"` works through the wrapper (`…/result-coerce-groups` looks up `length`
    // on it).
    let named_captures = match named_captures {
        Value::Undefined => Value::Undefined,
        other => Value::Object(interp.object_from(&other)?),
    };
    let mut named: Vec<(String, Vec<u16>)> = Vec::new();
    let has_names = !matches!(named_captures, Value::Undefined);
    if let Value::Object(groups) = &named_captures {
        // The names are taken from the **template**, not from the groups object's own keys:
        // step 2.c.iii is `Get(namedCaptures, groupName)` for whatever `$<…>` says, so a
        // name the object inherits resolves too
        // (`named-groups/groups-object-subclass` puts `b` on the prototype).
        for name in try_template_group_names(template).map_err(|_| interp.out_of_memory())? {
            let value = interp
                .get_property(groups, &name)?
                .unwrap_or(Value::Undefined);
            // An **undefined** capture is the *empty* string, not `"undefined"`. That is the
            // opposite rule from `$n`, and both are the reference's.
            let units = match value {
                Value::Undefined => Vec::new(),
                other => {
                    let text = interp.checked_to_wtf8(&other)?;
                    crate::value::try_wtf8_to_units(&text).map_err(|_| interp.out_of_memory())?
                }
            };
            interp.try_push(&mut named, (name, units))?;
        }
    }
    let mut owned: Vec<Option<Vec<u16>>> = interp.try_vec_with_capacity(captures.len() + 1)?;
    let mut matched_units: Vec<u16> = interp.try_vec_with_capacity(matched.len())?;
    for unit in matched {
        interp.try_push(&mut matched_units, *unit)?;
    }
    interp.try_push(&mut owned, Some(matched_units))?;
    for capture in captures {
        let units = match capture {
            Value::Undefined => None,
            other => {
                let text = interp.checked_to_wtf8(other)?;
                Some(crate::value::try_wtf8_to_units(&text).map_err(|_| interp.out_of_memory())?)
            }
        };
        interp.try_push(&mut owned, units)?;
    }
    let substitution = Substitution {
        input: units,
        matched,
        position,
        match_len: matched.len(),
        captures: &owned,
        names: has_names.then_some(named.as_slice()),
    };
    // Measure before building: `"1".repeat(2**20).replace(/(.+)/g, "$1".repeat(2**16))`
    // expands to 2**36 code units, and letting `Vec` grow that far aborts the process
    // rather than throwing the `RangeError` the reference produces.
    let points = crate::value::try_wtf8_to_units(template).map_err(|_| interp.out_of_memory())?;
    let length = substitution_len_units(&points, &substitution);
    if length > crate::value::JS_STRING_LEN_MAX {
        return Err(interp.range_error("invalid string length"));
    }
    let mut out = interp.try_vec_with_capacity(length)?;
    get_substitution_units(&mut out, &points, &substitution);
    Ok(out)
}

/// Build a `RegExp` object for `source`/`flags`, reusing an existing one when the same
/// pattern was compiled before.
pub fn new_regexp(
    interp: &mut Interp<'_>,
    source: &crate::value::Wtf8,
    flags: &str,
) -> JsResult<Gc<JsObject>> {
    let prototype = default_prototype(interp);
    let object = interp.box_alloc(interp.try_new_object(Some(prototype)))?;
    initialise(interp, object, source, flags)
}

/// The realm's `%RegExp.prototype%`.
fn default_prototype(interp: &Interp<'_>) -> Gc<JsObject> {
    interp
        .realm
        .regexp_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone())
}

/// `RegExpAlloc(new.target)` — the empty object `new RegExp` fills in.
///
/// The prototype comes from `new.target` through `OrdinaryCreateFromConstructor`, which is
/// what makes `class RE extends RegExp` an instance of `RE`: the derived constructor's
/// `super()` runs this same native, and a fixed `%RegExp.prototype%` here produced a plain
/// `RegExp`, so a subclass's override of `@@replace` was never reached.
fn allocate(interp: &mut Interp<'_>) -> JsResult<Gc<JsObject>> {
    let fallback = default_prototype(interp);
    interp.new_ctor_instance(fallback)
}

/// `RegExpInitialize(object, source, flags)`: compile the pattern and install the matcher.
fn initialise(
    interp: &mut Interp<'_>,
    object: Gc<JsObject>,
    source: &crate::value::Wtf8,
    flags: &str,
) -> JsResult<Gc<JsObject>> {
    let Some(parsed) = Flags::parse(flags) else {
        return Err(invalid_pattern(interp, String::new(), "flags"));
    };
    let text = compile_text(interp, source, parsed.unicode || parsed.unicode_sets)?;
    let regex = match quickjs_regexp::compile_fallible(&text, parsed) {
        Ok(regex) => regex,
        Err(quickjs_regexp::RegexFail::Syntax(error)) => {
            // The reference reports the engine's own message, not a generic one.
            return Err(invalid_pattern(interp, error.message, ""));
        }
        Err(quickjs_regexp::RegexFail::OutOfMemory) => return Err(interp.out_of_memory()),
    };
    object.set_regexp(RegExpData {
        regex: std::rc::Rc::new(regex),
        source: source.clone(),
        flags: parsed.as_flag_string(),
    });
    // §22.2.5 step 12: `{[[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: false}`.
    // `with_attributes` ties `configurable` to `writable`, so it made `lastIndex` both
    // writable *and* configurable — and a configurable property can be deleted, which is
    // how `delete regExpProxy.lastIndex` and `getOwnPropertyDescriptor` both caught it.
    object.define(
        "lastIndex",
        Property {
            value: Some(Value::Int(0)),
            writable: true,
            enumerable: false,
            configurable: false,
            ..Property::default()
        },
    );
    Ok(object)
}

/// The `SyntaxError` a malformed pattern raises.
///
/// The two forms the reference uses: a bad flag string reports `invalid regular expression
/// flags`, and a bad pattern reports the engine's own message.
fn invalid_pattern(interp: &Interp<'_>, message: String, flags: &str) -> crate::interp::Signal {
    let text = if flags.is_empty() {
        message
    } else {
        "invalid regular expression flags".to_string()
    };
    crate::interp::Signal::Throw(interp.make_error("SyntaxError", &text))
}

/// Whether `value` is a `RegExp` object.
pub fn is_regexp(object: &Gc<JsObject>) -> bool {
    object.regexp().is_some()
}
