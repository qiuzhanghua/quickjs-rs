//! JavaScript values, and the conversions between them.
//!
//! A [`Value`] is what the VM's stack and every property hold. The number split
//! between [`Value::Int`] and [`Value::Float`] mirrors QuickJS's `JS_TAG_INT` /
//! `JS_TAG_FLOAT64`: keeping small integers as `i32` makes array indices and loop
//! counters exact and cheap. Every arithmetic result that does not fit `i32`
//! becomes a `Float`, so the two are interchangeable numerically and only
//! [`Value::strict_equals`] has to care about which one it has.

use std::cell::RefCell;
use std::fmt;

use js_gc::{Gc, Trace, Tracer};

use crate::object::JsObject;

pub use js_parse::Wtf8;

/// An immutable string, stored on the GC heap.
///
/// The content is a [`Wtf8`]; the wrapper exists so a `Value` can hold a `Gc` handle rather
/// than the bytes.
pub struct JsString {
    repr: Repr,
    /// The code units, built on first use.
    ///
    /// Indexing is the one operation a script performs in a loop over a whole string —
    /// `for (i = 0; i < s.length; i++) s.charCodeAt(i)` — and decoding from the start each
    /// time would make that quadratic. Built once, it makes every later access `O(1)`.
    /// Nothing here is a GC value, so the cache needs no tracing.
    units: RefCell<Option<std::rc::Rc<Vec<u16>>>>,
}

/// How a string stores its content.
///
/// Flat is the common case and costs nothing extra; a rope is what makes repeated
/// concatenation `O(1)` per append instead of a copy of the whole left side.
enum Repr {
    /// The bytes themselves.
    Flat(Wtf8),
    /// Two strings joined, with the lengths precomputed so `length` is `O(1)` without
    /// flattening — which matters, because a loop that appends and then checks `.length`
    /// must not flatten on every iteration.
    Rope {
        left: Gc<JsString>,
        right: Gc<JsString>,
        /// Byte length of `left` plus `right`.
        bytes: usize,
        /// UTF-16 length of `left` plus `right`.
        units: usize,
        /// Height of this subtree.
        ///
        /// Needed because a rope can grow into a list rather than a tree: `s = c + s` in a
        /// loop puts every new character on the *left*, and the merge-into-the-right-child
        /// trick above cannot help. Depth is what catches that, so the tree is flattened
        /// before a read would recurse 100,000 frames deep.
        depth: u16,
        /// The flattened bytes, built once.
        ///
        /// `OnceCell`, not `RefCell<Option<_>>`: reads hand out `&Wtf8` (see
        /// [`JsString::wtf8`]), and a `RefCell` borrow cannot outlive the accessor. A
        /// `OnceCell` gives a reference tied to `&self` with no runtime flag, which is what
        /// keeps every existing caller of `wtf8()`/`as_str()` unchanged.
        flat: std::cell::OnceCell<Result<Wtf8, StringAllocError>>,
    },
}

/// Appending at most this many code units to a string of at most
/// [`ROPE_SHORT2_LEN`] units concatenates flat; anything larger becomes a rope.
///
/// The reference's `JS_STRING_ROPE_SHORT_LEN` and `JS_STRING_ROPE_SHORT2_LEN`. Copied rather
/// than derived, because the exact values are not load-bearing: what matters is that both
/// thresholds exist and sit far below the sizes where copying starts to dominate.
const ROPE_SHORT_LEN: usize = 512;
const ROPE_SHORT2_LEN: usize = 8192;

/// How deep a rope may get before it is flattened.
///
/// The reference rebalances at 60. Flattening is the simpler answer, and the bound has to be
/// **much larger** than 60 for it to stay cheap: once a chain of appends stops finding room
/// in a right child, every append adds a node, so the depth grows by one per append and a
/// flatten costs the whole string. At 60 that is `O(n²/60)` — measured, 200,000 appends took
/// 469 ms instead of 156 ms. At 2048 it is `O(n²/2048)`: 11 ms of copying, and the recursion
/// depth is still bounded (2048 frames of a few dozen bytes).
///
/// The bound cannot be removed: without it the tree becomes a list, and reading it recurses
/// once per character — upstream's `test_rope` prepends 100,000 times.
const ROPE_MAX_DEPTH: u16 = 2048;

/// The longest string this engine will build, which is the reference's
/// `JS_STRING_LEN_MAX`. `text += text` in a loop is the program that reaches it, and the
/// ceiling is what turns that into `InternalError: string too long` instead of an overflow.
pub const JS_STRING_LEN_MAX: usize = (1 << 30) - 1;

/// A string buffer could not be allocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StringAllocError {
    OutOfMemory,
}

fn abort_on_string_alloc_failure<T>(result: Result<T, StringAllocError>) -> T {
    match result {
        Ok(value) => value,
        Err(StringAllocError::OutOfMemory) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<u8>())
        }
    }
}

fn array_alloc_error() -> StringAllocError {
    StringAllocError::OutOfMemory
}

fn push_utf8(out: &mut Vec<u8>, code: u32) -> Result<(), StringAllocError> {
    let bytes: [u8; 4];
    let slice: &[u8] = match code {
        0..=0x7f => {
            bytes = [code as u8, 0, 0, 0];
            &bytes[..1]
        }
        0x80..=0x7ff => {
            bytes = [
                0xc0 | ((code >> 6) as u8),
                0x80 | ((code & 0x3f) as u8),
                0,
                0,
            ];
            &bytes[..2]
        }
        0x800..=0xffff => {
            bytes = [
                0xe0 | ((code >> 12) as u8),
                0x80 | (((code >> 6) & 0x3f) as u8),
                0x80 | ((code & 0x3f) as u8),
                0,
            ];
            &bytes[..3]
        }
        _ => {
            bytes = [
                0xf0 | ((code >> 18) as u8),
                0x80 | (((code >> 12) & 0x3f) as u8),
                0x80 | (((code >> 6) & 0x3f) as u8),
                0x80 | ((code & 0x3f) as u8),
            ];
            &bytes[..4]
        }
    };
    if out.capacity() - out.len() < slice.len() {
        out.try_reserve(slice.len())
            .map_err(|_| array_alloc_error())?;
    }
    out.extend_from_slice(slice);
    Ok(())
}

fn front_surrogate_bytes(bytes: &[u8]) -> Option<[u8; 3]> {
    if bytes.len() >= 3 && bytes[0] == 0xed && (bytes[2] & 0xc0) == 0x80 {
        Some([bytes[0], bytes[1], bytes[2]])
    } else {
        None
    }
}

fn back_surrogate_bytes(bytes: &[u8]) -> Option<[u8; 3]> {
    let start = bytes.len().checked_sub(3)?;
    let end = bytes.len();
    if bytes[start] == 0xed && (bytes[end - 1] & 0xc0) == 0x80 {
        Some([bytes[start], bytes[end - 2], bytes[end - 1]])
    } else {
        None
    }
}

fn ends_with_high_surrogate(bytes: &[u8]) -> bool {
    matches!(back_surrogate_bytes(bytes), Some([_, hi, _]) if (hi & 0xf0) == 0xa0)
}

fn starts_with_low_surrogate(bytes: &[u8]) -> bool {
    matches!(front_surrogate_bytes(bytes), Some([_, lo, _]) if (lo & 0xf0) == 0xb0)
}

fn surrogate_unit(bytes: [u8; 3]) -> u32 {
    if (bytes[1] & 0xf0) == 0xa0 {
        0xd800 + (((bytes[1] & 0x0f) as u32) << 6) + (bytes[2] & 0x3f) as u32
    } else {
        0xdc00 + (((bytes[1] & 0x0f) as u32) << 6) + (bytes[2] & 0x3f) as u32
    }
}

fn wtf8_bytes_have_surrogate(bytes: &[u8]) -> bool {
    bytes
        .windows(2)
        .any(|pair| pair[0] == 0xed && (pair[1] & 0xe0) == 0xa0)
}

/// Concatenate two strings, reporting allocator failure instead of aborting.
///
/// The encoding rule is the same as [`Wtf8::concat`]: a high surrogate at the end of
/// `left` and a low surrogate at the start of `right` fold into the astral code point they
/// spell. Building the bytes directly lets the growth be `try_reserve`d.
/// A fresh `String` with room for `capacity` bytes, reporting refusal instead of aborting.
pub(crate) fn try_string_with_capacity(capacity: usize) -> Result<String, StringAllocError> {
    let mut out = String::new();
    out.try_reserve_exact(capacity)
        .map_err(|_| array_alloc_error())?;
    Ok(out)
}

/// Append to a `String`, reserving fallibly when it is full.
pub(crate) fn try_string_push(out: &mut String, text: &str) -> Result<(), StringAllocError> {
    if out.capacity() - out.len() < text.len() {
        let grow = text.len().max(out.capacity()).max(16);
        out.try_reserve(grow).map_err(|_| array_alloc_error())?;
    }
    out.push_str(text);
    Ok(())
}

/// A copy of `text` as an owned `String`, reporting refusal instead of aborting.
pub(crate) fn try_owned_string(text: &str) -> Result<String, StringAllocError> {
    let mut out = try_string_with_capacity(text.len())?;
    out.push_str(text);
    Ok(out)
}

pub(crate) fn try_wtf8_concat(left: &Wtf8, right: &Wtf8) -> Result<Wtf8, StringAllocError> {
    let a = left.as_bytes();
    let b = right.as_bytes();
    let bridge = ends_with_high_surrogate(a) && starts_with_low_surrogate(b);
    let mut out = Vec::new();
    let needed = a.len() + b.len();
    if bridge {
        out.try_reserve(needed - 2)
            .map_err(|_| array_alloc_error())?;
        out.extend_from_slice(&a[..a.len() - 3]);
        let hi = surrogate_unit(back_surrogate_bytes(a).unwrap());
        let lo = surrogate_unit(front_surrogate_bytes(b).unwrap());
        push_utf8(&mut out, 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00))?;
        out.extend_from_slice(&b[3..]);
        let valid = left.is_valid() && right.is_valid() || !wtf8_bytes_have_surrogate(&out);
        return Ok(Wtf8::from_parts(out, valid));
    }
    out.try_reserve(needed).map_err(|_| array_alloc_error())?;
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    Ok(Wtf8::from_parts(out, left.is_valid() && right.is_valid()))
}

/// Repeat `text` `count` times, building the bytes with a fallible reservation.
pub(crate) fn try_wtf8_repeat(text: &Wtf8, count: usize) -> Result<Wtf8, StringAllocError> {
    if count == 0 || text.is_empty() {
        return Ok(Wtf8::from_parts(Vec::new(), true));
    }
    if count == 1 {
        return Ok(text.clone());
    }
    let a = text.as_bytes();
    let bridge = ends_with_high_surrogate(a) && starts_with_low_surrogate(a);
    let mut out = Vec::new();
    if bridge {
        let needed = a
            .len()
            .checked_mul(count)
            .and_then(|n| n.checked_sub(2 * (count - 1)))
            .ok_or(StringAllocError::OutOfMemory)?;
        out.try_reserve(needed).map_err(|_| array_alloc_error())?;
        out.extend_from_slice(a);
        let hi = surrogate_unit(back_surrogate_bytes(a).unwrap());
        let lo = surrogate_unit(front_surrogate_bytes(a).unwrap());
        let combined = 0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00);
        for _ in 1..count {
            out.truncate(out.len() - 3);
            push_utf8(&mut out, combined)?;
            out.extend_from_slice(&a[3..]);
        }
        let valid = text.is_valid() || !wtf8_bytes_have_surrogate(&out);
        return Ok(Wtf8::from_parts(out, valid));
    }
    let needed = a
        .len()
        .checked_mul(count)
        .ok_or(StringAllocError::OutOfMemory)?;
    out.try_reserve(needed).map_err(|_| array_alloc_error())?;
    for _ in 0..count {
        out.extend_from_slice(a);
    }
    Ok(Wtf8::from_parts(out, text.is_valid()))
}

fn push_unit(out: &mut Vec<u16>, unit: u16) -> Result<(), StringAllocError> {
    if out.len() == out.capacity() {
        out.try_reserve(1).map_err(|_| array_alloc_error())?;
    }
    out.push(unit);
    Ok(())
}

/// Build canonical WTF-8 from UTF-16 code units, with a fallible byte buffer.
pub(crate) fn try_wtf8_from_units(units: &[u16]) -> Result<Wtf8, StringAllocError> {
    let mut out = Vec::new();
    let mut valid = true;
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xd800..=0xdbff).contains(&unit)
            && let Some(&low) = units.get(index + 1)
            && (0xdc00..=0xdfff).contains(&low)
        {
            let high = (unit - 0xd800) as u32;
            let low = (low - 0xdc00) as u32;
            push_utf8(&mut out, 0x10000 + (high << 10) + low)?;
            index += 2;
            continue;
        }
        if (0xd800..=0xdfff).contains(&unit) {
            valid = false;
        }
        push_utf8(&mut out, unit as u32)?;
        index += 1;
    }
    Ok(Wtf8::from_parts(out, valid))
}

/// Decode canonical WTF-8 to UTF-16 code units, with a fallible unit buffer.
pub(crate) fn try_wtf8_to_units(text: &Wtf8) -> Result<Vec<u16>, StringAllocError> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let first = bytes[index];
        let (code, width) = if first < 0x80 {
            (first as u32, 1)
        } else if first < 0xe0 {
            (
                (((first & 0x1f) as u32) << 6) | (bytes[index + 1] & 0x3f) as u32,
                2,
            )
        } else if first < 0xf0 {
            (
                (((first & 0x0f) as u32) << 12)
                    | (((bytes[index + 1] & 0x3f) as u32) << 6)
                    | (bytes[index + 2] & 0x3f) as u32,
                3,
            )
        } else {
            (
                (((first & 0x07) as u32) << 18)
                    | (((bytes[index + 1] & 0x3f) as u32) << 12)
                    | (((bytes[index + 2] & 0x3f) as u32) << 6)
                    | (bytes[index + 3] & 0x3f) as u32,
                4,
            )
        };
        if code <= 0xffff {
            push_unit(&mut out, code as u16)?;
        } else {
            let value = code - 0x10000;
            push_unit(&mut out, 0xd800 + (value >> 10) as u16)?;
            push_unit(&mut out, 0xdc00 + (value & 0x3ff) as u16)?;
        }
        index += width;
    }
    Ok(out)
}

/// Copy valid UTF-8 into a fresh `Wtf8`, reserving exactly the bytes it needs.
pub(crate) fn try_wtf8_from_str(text: &str) -> Result<Wtf8, StringAllocError> {
    let mut out = Vec::new();
    out.try_reserve(text.len())
        .map_err(|_| array_alloc_error())?;
    out.extend_from_slice(text.as_bytes());
    Ok(Wtf8::from_parts(out, true))
}

/// Copy a string's bytes into a fresh `Wtf8` without aborting on allocation failure.
pub(crate) fn try_wtf8_clone(text: &Wtf8) -> Result<Wtf8, StringAllocError> {
    let mut out = Vec::new();
    out.try_reserve(text.as_bytes().len())
        .map_err(|_| array_alloc_error())?;
    out.extend_from_slice(text.as_bytes());
    Ok(Wtf8::from_parts(out, text.is_valid()))
}

/// The fallible form of [`Wtf8::to_string_lossy`], for a receiver that may hold a lone
/// surrogate. Decoding through UTF-16 units lets the replacement of each unpaired surrogate
/// and the string's growth both go through `try_reserve` rather than aborting.
pub(crate) fn try_wtf8_to_string_lossy(text: &Wtf8) -> Result<String, StringAllocError> {
    let units = try_wtf8_to_units(text)?;
    let mut out = String::new();
    out.try_reserve(units.len())
        .map_err(|_| array_alloc_error())?;
    for unit in char::decode_utf16(units) {
        out.push(unit.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    Ok(out)
}

/// Join already-converted parts into one string, reserving the exact result capacity.
pub(crate) fn try_join(parts: &[String], separator: &str) -> Result<String, StringAllocError> {
    let total = parts
        .iter()
        .fold(0usize, |total, part| total.saturating_add(part.len()));
    let separators = parts.len().saturating_sub(1);
    let total = total.saturating_add(separator.len().saturating_mul(separators));
    let mut out = String::new();
    out.try_reserve(total).map_err(|_| array_alloc_error())?;
    for (index, part) in parts.iter().enumerate() {
        if index != 0 {
            out.push_str(separator);
        }
        out.push_str(part);
    }
    Ok(out)
}

impl JsString {
    /// Wrap `text`.
    pub fn new(text: impl Into<String>) -> JsString {
        JsString {
            repr: Repr::Flat(Wtf8::new(text)),
            units: RefCell::new(None),
        }
    }

    /// Wrap WTF-8 that is already encoded.
    pub fn from_wtf8(text: Wtf8) -> JsString {
        JsString {
            repr: Repr::Flat(text),
            units: RefCell::new(None),
        }
    }

    /// Join two strings, flat or as a rope.
    ///
    /// The policy is the reference's, and its second half is what keeps the tree shallow:
    /// when the left side is already a rope whose right child is short, the new text goes
    /// **into that child** instead of growing the spine. A loop of appends therefore sits at
    /// depth two, not at depth n.
    /// `None` when the result would exceed [`JS_STRING_LEN_MAX`], which is the reference's
    /// `InternalError: string too long` — the ceiling exists so a doubling loop stops
    /// instead of overflowing.
    pub fn concat(
        heap: &js_gc::Heap,
        left: &Gc<JsString>,
        right: &Gc<JsString>,
    ) -> Option<JsString> {
        abort_on_string_alloc_failure(JsString::try_concat(heap, left, right))
    }

    /// The fallible form of [`Self::concat`], for the interpreter's `+`.
    pub(crate) fn try_concat(
        heap: &js_gc::Heap,
        left: &Gc<JsString>,
        right: &Gc<JsString>,
    ) -> Result<Option<JsString>, StringAllocError> {
        // Appending nothing is the identity, and `x + ""` is a common shape.
        if right.utf16_len() == 0 {
            return Ok(Some(JsString::from_wtf8(left.flat().clone())));
        }
        if left.utf16_len() == 0 {
            return Ok(Some(JsString::from_wtf8(right.flat().clone())));
        }
        if left.utf16_len() + right.utf16_len() > JS_STRING_LEN_MAX {
            return Ok(None);
        }
        let short_append = right.utf16_len() <= ROPE_SHORT_LEN;
        if short_append && left.utf16_len() <= ROPE_SHORT2_LEN {
            return Ok(Some(JsString::from_wtf8(try_wtf8_concat(
                left.flat(),
                right.flat(),
            )?)));
        }
        // A rope whose right child can still absorb the new text **by copying**: merge there
        // instead of growing the spine, so a chain of short appends stays at depth two.
        //
        // The `ROPE_SHORT_LEN` condition is load-bearing. Merging unconditionally rebuilds
        // every node on the spine for each append — measured, 200,000 appends: 18 s against
        // 156 ms. Merging only while the child is small costs one new node per append once
        // the child is full, which the depth bound below then bounds.
        if short_append
            && let Repr::Rope {
                left: outer_left,
                right: last,
                ..
            } = &left.repr
            && last.utf16_len() <= ROPE_SHORT_LEN
        {
            let merged = JsString::try_concat(heap, last, right)?
                .expect("merged string is below the length ceiling");
            return Ok(Some(JsString::rope(
                heap,
                outer_left.clone(),
                Gc::new(heap, merged),
            )));
        }
        // A tree taller than the bound is flattened rather than grown. This is what keeps
        // left-deep accumulation (`s = c + s`) from becoming a linked list.
        if left.depth().max(right.depth()) + 1 > ROPE_MAX_DEPTH {
            return Ok(Some(JsString::from_wtf8(try_wtf8_concat(
                left.flat(),
                right.flat(),
            )?)));
        }
        Ok(Some(JsString::rope(heap, left.clone(), right.clone())))
    }

    fn rope(_heap: &js_gc::Heap, left: Gc<JsString>, right: Gc<JsString>) -> JsString {
        let bytes = left.byte_len() + right.byte_len();
        let units = left.utf16_len() + right.utf16_len();
        let depth = left.depth().max(right.depth()) + 1;
        JsString {
            repr: Repr::Rope {
                left,
                right,
                bytes,
                units,
                depth,
                flat: std::cell::OnceCell::new(),
            },
            units: RefCell::new(None),
        }
    }

    /// Append `right` to this string in place, when this string is the only thing that can
    /// see its bytes.
    ///
    /// The caller owns `self` through a `Gc` it has taken out of its variable slot, so
    /// "unshared" is `Gc::get_mut`'s answer about the box plus `Rc::get_mut`'s about the
    /// buffer. Both must say yes; anything else falls back to [`JsString::concat`], which
    /// builds a new string as before.
    ///
    /// Returns the bytes the buffer grew by, so the caller can tell the heap what its
    /// payload did.
    pub fn append_in_place(&mut self, right: &JsString) -> Option<usize> {
        // The ceiling is the reference's `InternalError: string too long`, reported by the
        // caller when the append does not happen.
        //
        // Counted in bytes rather than code units, because counting code units is a scan of
        // the whole string — and this string is *kept flat*, so the scan happens on every
        // append instead of once per rope level. Measured: asking `utf16_len` here made
        // `string:concat` quadratic, 200,000 appends in 16.6 s against 149 ms before the
        // change. `byte_len` is O(1) for a flat string.
        //
        // A code unit is at most three bytes, so a byte total under the ceiling cannot
        // exceed it; only a total over three times the ceiling is certainly too long; the
        // sliver in between — a gigabyte of string — pays for the exact count.
        let bytes = self.byte_len() + right.byte_len();
        if bytes > JS_STRING_LEN_MAX && self.utf16_len() + right.utf16_len() > JS_STRING_LEN_MAX {
            return None;
        }
        let (Repr::Flat(left), Repr::Flat(right)) = (&mut self.repr, &right.repr) else {
            return None;
        };
        let added = left.append_in_place(right)?;
        // The `u16` cache described the old bytes: `s += x` after `s.charCodeAt(0)` must
        // not keep answering with the character that used to be at index 0.
        *self.units.borrow_mut() = None;
        Some(added)
    }

    /// Height of this string's rope, 1 for a flat string.
    fn depth(&self) -> u16 {
        match &self.repr {
            Repr::Flat(_) => 1,
            Repr::Rope { depth, .. } => *depth,
        }
    }

    /// The bytes, flattening a rope the first time and keeping the result.
    fn flat(&self) -> &Wtf8 {
        abort_on_string_alloc_failure(self.try_flat())
    }

    /// The bytes, flattening a rope the first time. The allocation failure is reported
    /// instead of aborting so script paths can turn it into `InternalError`.
    fn try_flat(&self) -> Result<&Wtf8, StringAllocError> {
        match &self.repr {
            Repr::Flat(text) => Ok(text),
            Repr::Rope { .. } => self.try_rope_flat(),
        }
    }

    fn try_rope_flat(&self) -> Result<&Wtf8, StringAllocError> {
        let Repr::Rope {
            left,
            right,
            bytes,
            flat,
            ..
        } = &self.repr
        else {
            unreachable!("only called for a rope")
        };
        let stored = flat.get_or_init(|| {
            let mut out = Vec::new();
            out.try_reserve(*bytes).map_err(|_| array_alloc_error())?;
            left.try_append_flat_to(&mut out)?;
            right.try_append_flat_to(&mut out)?;
            let valid = left.try_flat()?.is_valid() && right.try_flat()?.is_valid();
            Ok(Wtf8::from_parts(out, valid))
        });
        match stored {
            Ok(text) => Ok(text),
            Err(error) => Err(*error),
        }
    }

    /// Append this string's bytes to `out`, flattening subtrees as it goes.
    fn try_append_flat_to(&self, out: &mut Vec<u8>) -> Result<(), StringAllocError> {
        match &self.repr {
            Repr::Flat(text) => {
                out.try_reserve(text.as_bytes().len())
                    .map_err(|_| array_alloc_error())?;
                out.extend_from_slice(text.as_bytes());
            }
            Repr::Rope { left, right, .. } => {
                left.try_append_flat_to(out)?;
                right.try_append_flat_to(out)?;
            }
        }
        Ok(())
    }

    /// Byte length, without flattening.
    pub fn byte_len(&self) -> usize {
        match &self.repr {
            Repr::Flat(text) => text.as_bytes().len(),
            Repr::Rope { bytes, .. } => *bytes,
        }
    }

    /// The code units, decoding once and remembering the result.
    pub fn units_cached(&self) -> std::rc::Rc<Vec<u16>> {
        if let Some(units) = self.units.borrow().as_ref() {
            return units.clone();
        }
        let units = std::rc::Rc::new(self.flat().to_units());
        *self.units.borrow_mut() = Some(units.clone());
        units
    }

    /// The code unit at `index`, in `O(1)` once the cache is warm.
    pub fn code_unit_at(&self, index: usize) -> Option<u16> {
        self.units_cached().get(index).copied()
    }

    /// The string's bytes.
    pub fn wtf8(&self) -> &Wtf8 {
        self.flat()
    }

    /// The string's bytes, reporting a rope flattening allocation failure.
    pub(crate) fn try_wtf8(&self) -> Result<&Wtf8, StringAllocError> {
        self.try_flat()
    }

    /// The text as source code for the parser, which reads `&str` and so has to have a
    /// lone surrogate spelled out as its `\uXXXX` escape. See [`Wtf8::to_source_text`].
    pub fn to_source_text(&self) -> std::borrow::Cow<'_, str> {
        self.flat().to_source_text()
    }

    /// The text, when it has no unpaired surrogate.
    pub fn as_str(&self) -> Option<&str> {
        self.flat().as_str()
    }

    /// The text with unpaired surrogates replaced by U+FFFD.
    pub fn to_string_lossy(&self) -> std::borrow::Cow<'_, str> {
        self.flat().to_string_lossy()
    }

    /// The UTF-16 code units.
    pub fn to_units(&self) -> Vec<u16> {
        self.units_cached().as_ref().clone()
    }

    /// Length in UTF-16 code units, which is what `String.prototype.length` and
    /// the string indexing rules count.
    pub fn utf16_len(&self) -> usize {
        // A rope knows its length without flattening, which is what keeps `s.length` in an
        // append loop free. Flat strings compute it from the encoding, which is cheap and
        // never builds the `u16` cache.
        match &self.repr {
            Repr::Flat(text) => text.utf16_len(),
            Repr::Rope { units, .. } => *units,
        }
    }
}

impl Trace for JsString {
    fn trace(&self, _tracer: &mut Tracer) {}

    /// The encoded bytes, plus the `u16` cache once it has been built.
    ///
    /// The cache counts because it is not free: `s.charCodeAt(i)` over a long string builds
    /// one `Rc<Vec<u16>>` of twice the byte length, and a script can make thousands of such
    /// strings. Reporting only the bytes would let a `--memory-limit` run reach twice the
    /// limit it asked for.
    fn external_bytes(&self) -> usize {
        let units = self
            .units
            .try_borrow()
            .ok()
            .and_then(|units| units.as_ref().map(|units| units.len() * 2))
            .unwrap_or(0);
        // Measured without flattening: a rope's leaves are separate boxes and are counted
        // there, and this box owns only the flattened copy once one exists. Calling
        // `flat()` here would allocate the full buffer of every rope just to weigh it.
        let own = match &self.repr {
            Repr::Flat(text) => text.allocated_bytes(),
            Repr::Rope { flat, .. } => flat
                .get()
                .and_then(|result| result.as_ref().ok())
                .map(|text| text.as_bytes().len())
                .unwrap_or(0),
        };
        own + units
    }
}

impl fmt::Debug for JsString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.flat())
    }
}

/// A JavaScript symbol, stored on the GC heap.
///
/// A symbol is a *unique* property key that is not a string. Its identity is the
/// allocation, not the description: `Symbol("a") !== Symbol("a")`, and two symbols with
/// the same description still key two different properties. Only `Symbol.for` produces
/// the same symbol twice, and it does so by looking the key up in the realm's registry
/// rather than by comparing descriptions.
pub struct JsSymbol {
    /// The description shown by `Symbol.prototype.toString` and `description`.
    ///
    /// `Symbol()` and the well-known symbols have none, which is why this is an
    /// `Option` and not an empty string — `Symbol().description` is `undefined`.
    description: Option<String>,
    /// The registry key, when the symbol came from `Symbol.for`.
    ///
    /// `Symbol.keyFor` answers `undefined` for every symbol without one, including the
    /// well-known symbols, so the presence of this field is exactly what it tests.
    registry_key: Option<String>,
    /// Whether this is a *private* symbol, the key a class's `#x` property lives under.
    ///
    /// The reference marks these with `JS_ATOM_TYPE_PRIVATE` and keeps them out of every
    /// enumeration path, which is what makes `#x` inaccessible from outside the class: the
    /// property exists on the object, but nothing can name it. Two consequences that are
    /// easy to get wrong — `Object.getOwnPropertySymbols` must not report it, and neither
    /// must `Reflect.ownKeys`; and a private symbol can never equal a `Symbol()` the script
    /// made, because there is no way to obtain one.
    private: bool,
}

impl JsSymbol {
    /// A unique symbol with `description`.
    pub fn new(description: Option<String>) -> JsSymbol {
        JsSymbol {
            description,
            registry_key: None,
            private: false,
        }
    }

    /// A private symbol: the key of a class's `#name` property.
    ///
    /// `JS_NewSymbolFromAtom(ctx, atom, JS_ATOM_TYPE_PRIVATE)`, where the atom is the
    /// property name *including* its `#` — `JS_ATOM_hash_constructor` is the string
    /// `"#constructor"`, which is how the reference rejects that name. The description is
    /// therefore `#x`, and every message that prints this symbol gets the `#` for free.
    pub fn new_private(name: &str) -> JsSymbol {
        JsSymbol {
            description: Some(name.to_string()),
            registry_key: None,
            private: true,
        }
    }

    /// A symbol for an *engine* internal slot, hidden exactly like a class-private name.
    ///
    /// `internal_set`/`internal_get` need a property key that a script cannot see, and a
    /// plain symbol is not it: `Object.getOwnPropertySymbols(new Error("x"))` listed the
    /// engine's two bookkeeping symbols where the reference lists none. `private` is what
    /// `[[OwnPropertyKeys]]` filters on, so reusing it is the whole fix — the description is
    /// kept readable because it appears in the `-d` dump and in error messages.
    pub fn hidden(description: &str) -> JsSymbol {
        JsSymbol {
            description: Some(description.to_string()),
            registry_key: None,
            private: true,
        }
    }

    /// Whether this symbol is a class-private name.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// The registry entry for `key`, as `Symbol.for` returns it.
    pub fn registered(key: String) -> JsSymbol {
        JsSymbol {
            description: Some(key.clone()),
            registry_key: Some(key),
            private: false,
        }
    }

    /// The description, if there is one.
    /// A stable number for this symbol's identity, for hashing.
    ///
    /// A symbol's identity *is* its allocation — `Symbol("a")` and `Symbol("a")` are two
    /// different keys — so the address is the right hash, and it is only ever hashed.
    #[must_use]
    pub fn identity(&self) -> usize {
        self as *const JsSymbol as usize
    }

    /// The description shown by `Symbol.prototype.description` and `toString`.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The registry key, if this symbol came from `Symbol.for`.
    pub fn registry_key(&self) -> Option<&str> {
        self.registry_key.as_deref()
    }

    /// `Symbol.prototype.toString`: `Symbol(description)`.
    ///
    /// A description is inserted verbatim, so `Symbol("a)b").toString()` is
    /// `Symbol(a)b)` — the spec does not escape it.
    pub fn to_display_string(&self) -> String {
        match &self.description {
            Some(text) => format!("Symbol({text})"),
            None => "Symbol()".to_string(),
        }
    }
}

impl Trace for JsSymbol {
    fn trace(&self, _tracer: &mut Tracer) {}
}

impl fmt::Debug for JsSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_display_string())
    }
}

/// A mutable binding cell, shared between closures.
///
/// A variable that a closure captures cannot live in a stack slot, because the
/// slot dies with the frame while the closure outlives it. The compiler marks such
/// bindings `is_captured` and counts them in `var_ref_count`; the interpreter
/// allocates one of these per captured binding on entry, and every access — from
/// the owning frame or from any closure — goes through the cell.
pub struct Cell {
    value: RefCell<Value>,
}

impl Cell {
    /// A cell holding `value`.
    pub fn new(value: Value) -> Cell {
        Cell {
            value: RefCell::new(value),
        }
    }

    /// Read the cell.
    pub fn get(&self) -> Value {
        self.value.borrow().clone()
    }

    /// Overwrite the cell.
    pub fn set(&self, value: Value) {
        *self.value.borrow_mut() = value;
    }
}

impl Trace for Cell {
    fn trace(&self, tracer: &mut Tracer) {
        self.value.borrow().trace(tracer);
    }
}

/// A JavaScript value.
#[derive(Clone)]
pub enum Value {
    /// `undefined`
    Undefined,
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A 32-bit integer, exact.
    Int(i32),
    /// A double.
    Float(f64),
    /// A string.
    String(Gc<JsString>),
    /// An object, function, or array.
    Object(Gc<JsObject>),
    /// A symbol: a unique property key that is not a string.
    Symbol(Gc<JsSymbol>),
    /// A `BigInt`: an integer of any size, stored on the GC heap.
    ///
    /// A separate variant rather than a number because the two never mix: `1n + 1` is a
    /// `TypeError`, and `1n === 1` is false.
    BigInt(Gc<crate::bigint::BigInt>),
    /// A try-handler target, pushed by `catch` and scanned for when an exception
    /// is raised.
    ///
    /// QuickJS keeps this on the value stack as a `JS_TAG_CATCH_OFFSET` value and
    /// finds the innermost handler by walking the stack downwards, which is how
    /// `try` needs no separate table. Offset `0` marks an enumerator (a `for-of`
    /// loop) rather than a `catch`: it closes the iterator and keeps unwinding.
    CatchOffset(u32),
    /// A `gosub` return position.
    ///
    /// `finally` blocks are compiled as subroutines: `gosub` pushes the address to
    /// come back to and jumps into the block, `ret` pops the address and jumps
    /// back. QuickJS reuses the integer tag for this (and notes it as a hardening
    /// gap); a distinct variant keeps it out of reach of arithmetic.
    ReturnAddress(u32),
    /// An array hole: an index that was skipped rather than filled.
    ///
    /// `[1,,3]` and `[1,undefined,3]` are different arrays: `forEach` skips the hole,
    /// `in` reports it absent, and the debug printer shows `<1 empty item>`. That
    /// distinction has to live in the element vector, and this is the marker for it.
    /// It is never observable from JavaScript: reading the index yields `undefined`
    /// and no language operation can produce it.
    Hole,
    /// The internal marker a `let`/`const` binding holds between its scope being
    /// entered and its initialiser running.
    ///
    /// QuickJS calls this `JS_UNINITIALIZED`; it is deliberately not observable
    /// from JavaScript. It only ever sits in a slot or a cell, and every read that
    /// may see it (`get_loc_check` and friends) turns it into a `ReferenceError`.
    Uninitialized,
}

impl Value {
    /// A string value on `heap`.
    pub fn string(heap: &js_gc::Heap, text: impl Into<String>) -> Value {
        match Value::try_string(heap, text) {
            Ok(value) => value,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<Value>()),
        }
    }

    /// [`Value::string`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_string(
        heap: &js_gc::Heap,
        text: impl Into<String>,
    ) -> Result<Value, js_gc::GcAllocError> {
        Ok(Value::String(Gc::try_new(heap, JsString::new(text))?))
    }

    /// A string from bytes that are already WTF-8, which is how a string containing an
    /// unpaired surrogate reaches a `Value`.
    pub fn string_wtf8(heap: &js_gc::Heap, text: Wtf8) -> Value {
        match Value::try_string_wtf8(heap, text) {
            Ok(value) => value,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<Value>()),
        }
    }

    /// [`Value::string_wtf8`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_string_wtf8(heap: &js_gc::Heap, text: Wtf8) -> Result<Value, js_gc::GcAllocError> {
        Ok(Value::String(Gc::try_new(heap, JsString::from_wtf8(text))?))
    }

    /// The number as a double, widening an [`Value::Int`].
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// The value as a string, if it is one with no unpaired surrogate.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => s.as_str(),
            _ => None,
        }
    }

    /// The value's string content as WTF-8, which covers every string including one with an
    /// unpaired surrogate.
    pub fn as_wtf8(&self) -> Option<&Wtf8> {
        match self {
            Value::String(s) => Some(s.wtf8()),
            _ => None,
        }
    }

    /// The symbol, if this is one.
    pub fn as_symbol(&self) -> Option<&Gc<JsSymbol>> {
        match self {
            Value::Symbol(symbol) => Some(symbol),
            _ => None,
        }
    }

    /// The object, if this is one.
    pub fn as_object(&self) -> Option<&Gc<JsObject>> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    /// Whether this is one of the two null-ish values.
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    /// `typeof value`.
    pub fn type_of(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Symbol(_) => "symbol",
            Value::BigInt(_) => "bigint",
            Value::Object(object) => {
                if object.is_callable() {
                    "function"
                } else {
                    "object"
                }
            }
            // The internal markers are never observable from JavaScript;
            // reporting `undefined` keeps the answer honest if a bug lets one leak.
            Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => "undefined",
        }
    }

    /// `ToBoolean`, which is also what a conditional jump tests.
    pub fn to_boolean(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            // `NaN` is falsy, and so is `-0`.
            Value::Float(f) => *f != 0.0 && !f.is_nan(),
            Value::String(s) => !s.wtf8().is_empty(),
            // Every symbol is truthy, even the one with no description.
            Value::Symbol(_) => true,
            // A bigint follows the numbers: `0n` is falsy and every other width is truthy.
            // Saying "every bigint is truthy" turned `if (b & 1n)` into an unconditional
            // branch, which quietly corrupted every bigint algorithm that tests a bit.
            Value::BigInt(big) => !big.is_zero(),
            // Every object is truthy, including `new Boolean(false)`.
            Value::Object(_) => true,
            Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => false,
        }
    }

    /// `ToNumber`, for the arithmetic operators.
    pub fn to_number(&self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Value::Int(i) => *i as f64,
            Value::Float(f) => *f,
            Value::String(s) => string_to_number(&s.to_string_lossy()),
            // `ToNumber` of a symbol or a bigint is a `TypeError`; `NaN` keeps this
            // infallible helper total, and the operators reject them first.
            Value::Symbol(_) => f64::NAN,
            Value::BigInt(_) => f64::NAN,
            // `ToNumber` of an object runs `ToPrimitive` first, which needs the
            // value-of/valueOf machinery; until that lands an object is `NaN`
            // rather than a panic.
            Value::Object(_) => f64::NAN,
            Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => f64::NAN,
        }
    }

    /// `ToInt32`, the conversion the bitwise operators and `<<`/`>>`/`>>>` use.
    pub fn to_int32(&self) -> i32 {
        to_int32(self.to_number())
    }

    /// `ToUint32`.
    pub fn to_uint32(&self) -> u32 {
        self.to_int32() as u32
    }

    /// `ToString`.
    ///
    /// Named `to_js_string` rather than `to_string` so it does not shadow
    /// [`std::fmt::Display`]: the two disagree on purpose (`display` keeps the sign
    /// of `-0`), and an accidental `to_string` on a `Value` would silently pick the
    /// wrong one.
    pub fn to_js_string(&self) -> String {
        match self {
            Value::Undefined => "undefined".to_string(),
            Value::Null => "null".to_string(),
            Value::Bool(true) => "true".to_string(),
            Value::Bool(false) => "false".to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => number_to_string(*f),
            // Lossy only for a string with an unpaired surrogate, which has no `&str`
            // form at all; every other string borrows and copies nothing extra.
            Value::String(s) => s.to_string_lossy().into_owned(),
            Value::BigInt(big) => big.to_decimal_string(),
            // `ToString` of a symbol is a `TypeError`; this descriptive form is what
            // `String(sym)` and the error messages use. Callers that must throw go
            // through `Interp::checked_to_string`.
            Value::Symbol(s) => s.to_display_string(),
            Value::Object(_) => "[object Object]".to_string(),
            Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => "undefined".to_string(),
        }
    }

    /// `===`.
    pub fn strict_equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            // `Int` and `Float` are the same type to JavaScript, so `1 === 1.0`.
            (Value::Int(_) | Value::Float(_), Value::Int(_) | Value::Float(_)) => {
                let (a, b) = (self.to_number(), other.to_number());
                a == b
            }
            // WTF-8 bytes, which the canonical encoding makes equal to code-unit equality.
            // `as_str()` would be wrong here: it is `None` for a string with an unpaired
            // surrogate, and `None == None` made `"\ud800" === "\udc00"` **true** — two
            // different strings added together (`"\ud800" + "x"`) are a different string from
            // `"\udc00" + "x"` but compared equal, and so did `"\ud800" === "\ud800 "`.
            (Value::String(a), Value::String(b)) => a.wtf8() == b.wtf8(),
            // Two bigints compare by value, because the representation is canonical —
            // `2n ** 1000n` computed twice is one value, not two handles.
            (Value::BigInt(a), Value::BigInt(b)) => **a == **b,
            // A symbol is equal only to itself: the same description means nothing.
            (Value::Symbol(a), Value::Symbol(b)) => a.ptr_eq(b),
            // Objects compare by identity, never structurally.
            (Value::Object(a), Value::Object(b)) => a.ptr_eq(b),
            _ => false,
        }
    }

    /// `SameValue`, the equality `Object.is` uses and a proxy invariant needs.
    ///
    /// It is [`Value::same_value_zero`] plus the one extra distinction: `+0` and `-0`
    /// are different values here, which is what makes `Object.is(0, -0)` false.
    pub fn same_value(&self, other: &Value) -> bool {
        if let (Value::Int(_) | Value::Float(_), Value::Int(_) | Value::Float(_)) = (self, other) {
            let (a, b) = (self.to_number(), other.to_number());
            if a.is_nan() && b.is_nan() {
                return true;
            }
            if a == 0.0 && b == 0.0 {
                return a.is_sign_negative() == b.is_sign_negative();
            }
            return a == b;
        }
        self.strict_equals(other)
    }

    /// `SameValueZero`, the equality a `Map` key and a `Set` element use.
    ///
    /// It differs from `===` in exactly one place: `NaN` equals itself. That is what makes
    /// `map.set(NaN, 1); map.get(NaN)` work, and it is why a `Map` cannot use `strict_equals`
    /// directly. A bigint compares by value, since its representation is canonical.
    pub fn same_value_zero(&self, other: &Value) -> bool {
        if let (Value::Float(a), Value::Float(b)) = (self, other)
            && a.is_nan()
            && b.is_nan()
        {
            return true;
        }
        self.strict_equals(other)
    }

    /// `==`, with the coercion rules.
    ///
    /// `NaN` compares unequal to everything including itself, which the numeric
    /// branch already gets right. An object compares by identity against another
    /// object and by its primitive form against a primitive.
    pub fn loose_equals(&self, other: &Value) -> bool {
        if matches!(self, Value::Object(_)) || matches!(other, Value::Object(_)) {
            return match (self, other) {
                (Value::Object(a), Value::Object(b)) => a.ptr_eq(b),
                _ => primitive_loose_equals(&self.primitive(), &other.primitive()),
            };
        }
        match (self, other) {
            (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => true,
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
            (Value::String(a), Value::String(b)) => a.wtf8() == b.wtf8(),
            (Value::Symbol(a), Value::Symbol(b)) => a.ptr_eq(b),
            (Value::Bool(a), Value::Bool(b)) => a == b,
            // A bigint equals another bigint by value, a string that spells it exactly, or a
            // number with the same mathematical value — that last one is why `1n == 1` is
            // true while `1n === 1` is false.
            (Value::BigInt(a), Value::BigInt(b)) => **a == **b,
            (Value::BigInt(a), Value::String(b)) | (Value::String(b), Value::BigInt(a)) => {
                crate::bigint::BigInt::from_string(&b.to_string_lossy()).as_ref() == Some(&**a)
            }
            (Value::BigInt(a), other) => match other {
                Value::Int(_) | Value::Float(_) => bigint_equals_number(a, other.to_number()),
                // A boolean is `ToNumber`ed first, so `true == 1n` is true.
                Value::Bool(flag) => bigint_equals_number(a, if *flag { 1.0 } else { 0.0 }),
                _ => false,
            },
            (other, Value::BigInt(b)) => match other {
                Value::Int(_) | Value::Float(_) => bigint_equals_number(b, other.to_number()),
                Value::Bool(flag) => bigint_equals_number(b, if *flag { 1.0 } else { 0.0 }),
                _ => false,
            },
            // Everything else compares numerically, which covers `"1" == 1`,
            // `true == 1` and `Int` against `Float`.
            _ => self.to_number() == other.to_number(),
        }
    }

    /// `ToPrimitive` with no hint.
    ///
    /// The result is an owned [`Primitive`] rather than a [`Value`] because a
    /// string `Value` needs a heap handle and this path deliberately has none.
    fn primitive(&self) -> Primitive {
        match self {
            Value::Undefined => Primitive::Undefined,
            Value::Null => Primitive::Null,
            Value::Bool(b) => Primitive::Bool(*b),
            Value::Int(i) => Primitive::Number(*i as f64),
            Value::Float(f) => Primitive::Number(*f),
            Value::String(s) => Primitive::String(s.to_string_lossy().into_owned()),
            // A symbol stays distinct from a string here so `==` does not treat it as
            // one; only an object's `ToPrimitive` can produce a symbol from an object.
            Value::Symbol(s) => Primitive::Symbol(s.clone()),
            // A bigint reaches `Primitive` as its decimal text, which is enough for the
            // loose comparisons that go through here; the operators reject it first.
            Value::BigInt(big) => Primitive::String(big.to_decimal_string()),
            Value::Object(_) => Primitive::String(self.to_js_string()),
            Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => Primitive::Undefined,
        }
    }
}

/// A value with no object identity, used by [`Value::loose_equals`].
enum Primitive {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    /// A symbol, which is a primitive but compares by identity.
    Symbol(Gc<JsSymbol>),
}

/// `==` once both sides are primitives.
fn primitive_loose_equals(left: &Primitive, right: &Primitive) -> bool {
    use Primitive::*;
    match (left, right) {
        (Undefined | Null, Undefined | Null) => true,
        (Undefined | Null, _) | (_, Undefined | Null) => false,
        // A symbol is a primitive, so `==` on two symbols is identity. Against
        // anything else it is `false` — the only coercion that could apply is boxing,
        // and `Object(Symbol())` is an object, not a `Primitive`.
        (Symbol(a), Symbol(b)) => a.ptr_eq(b),
        (Symbol(_), _) | (_, Symbol(_)) => false,
        (String(a), String(b)) => a == b,
        (Bool(a), Bool(b)) => a == b,
        (Number(a), Number(b)) => a == b,
        // A string against a number compares numerically, so `"" == 0` and
        // `"1" == 1`.
        (String(s), Number(n)) | (Number(n), String(s)) => string_to_number(s) == *n,
        (Bool(b), Number(n)) | (Number(n), Bool(b)) => (if *b { 1.0 } else { 0.0 }) == *n,
        (Bool(b), String(s)) | (String(s), Bool(b)) => {
            string_to_number(s) == (if *b { 1.0 } else { 0.0 })
        }
    }
}

/// `bigint == number`, compared as whole numbers rather than through the double.
///
/// Going through `to_f64` made `100000000000000000001n == 1e20` true, because the double
/// rounds both sides onto the same value; the spec compares the exact integers, and a
/// double that is already an integer converts to one exactly.
fn bigint_equals_number(big: &crate::bigint::BigInt, number: f64) -> bool {
    number.is_finite()
        && number.fract() == 0.0
        && crate::bigint::BigInt::from_f64_truncated(number) == *big
}

/// `ToInt32`.
///
/// The spec's modulo-2^32 arithmetic: `NaN` and the infinities become zero, and
/// the fractional part is dropped toward zero before the wrap.
pub fn to_int32(value: f64) -> i32 {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    let truncated = value.trunc();
    let modulo = truncated.rem_euclid(4294967296.0);
    let wrapped = if modulo >= 2147483648.0 {
        modulo - 4294967296.0
    } else {
        modulo
    };
    wrapped as i32
}

/// Whether `c` is in ECMAScript's `WhiteSpace ∪ LineTerminator` (§11.2, §11.3).
///
/// **Deliberately not `char::is_whitespace`**, which is Unicode `White_Space`. The two sets
/// differ in both directions and each difference is a test262 case:
///
/// * `U+FEFF` (ZWNBSP) is ECMAScript WhiteSpace (it is in the *Other* category there) but
///   not `White_Space`, so `char::is_whitespace` left it in place where `trim` must remove it;
/// * `U+0085` (NEL) *is* `White_Space` but is not ECMAScript whitespace, so the standard
///   library removed it where `trim` must keep it.
///
/// `U+180E` (Mongolian vowel separator) left the set in Unicode 6.3 and both agree on
/// excluding it today.
///
/// It lives here rather than in `builtins::string` because `ToNumber` is the other half of
/// the same set: `String.prototype.trim` and `Number("…")` have to agree on exactly which
/// characters to strip, and when they did not —
/// `ArrayBuffer/prototype/transferToImmutable/new-length-coercion` converts
/// `"\u{feff} 1 "` through `ToNumber` — the whitespace survived into the numeric literal and
/// the parse answered `NaN`, which `ToIntegerOrInfinity` then turned into `0`.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'            // TAB
        | '\u{000A}'          // LF
        | '\u{000B}'          // VT
        | '\u{000C}'          // FF
        | '\u{000D}'          // CR
        | '\u{0020}'          // SP
        | '\u{00A0}'          // NBSP
        | '\u{1680}'          // OGHAM SPACE MARK
        | '\u{2000}'
            ..='\u{200A}' // EN QUAD .. HAIR SPACE
        | '\u{2028}'          // LS
        | '\u{2029}'          // PS
        | '\u{202F}'          // NARROW NBSP
        | '\u{205F}'          // MEDIUM MATHEMATICAL SPACE
        | '\u{3000}'          // IDEOGRAPHIC SPACE
        | '\u{FEFF}' // ZWNBSP
    )
}

/// `ToNumber` applied to a string.
///
/// Leading and trailing whitespace is allowed; anything else must be a valid
/// numeric literal, because a failed parse is `NaN` rather than a prefix match.
/// The empty string is `0`, which is a common source of surprise.
pub fn string_to_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Some(rest) = strip_radix_prefix(trimmed, "0x", "0X") {
        return radix_number(rest, 16);
    }
    if let Some(rest) = strip_radix_prefix(trimmed, "0o", "0O") {
        return radix_number(rest, 8);
    }
    if let Some(rest) = strip_radix_prefix(trimmed, "0b", "0B") {
        return radix_number(rest, 2);
    }
    let (sign, digits) = match trimmed.strip_prefix(['+', '-']) {
        Some(rest) => (&trimmed[..1], rest),
        None => ("", trimmed),
    };
    // `Infinity` is a literal; `inf`/`nan` are not, even though Rust parses them.
    if digits == "Infinity" {
        return if sign == "-" {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // Rust's parser accepts the literals JavaScript does not, so the shape is
    // checked before trusting it: digits with at most one dot, at most one
    // exponent, and no trailing garbage.
    if !is_decimal_literal(digits) {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn strip_radix_prefix<'a>(text: &'a str, lower: &str, upper: &str) -> Option<&'a str> {
    text.strip_prefix(lower)
        .or_else(|| text.strip_prefix(upper))
}

fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return f64::NAN;
    }
    // A long literal overflows `u64`; JavaScript then rounds, so fall back to an
    // accumulating double rather than reporting `NaN`.
    match u64::from_str_radix(digits, radix) {
        Ok(value) => value as f64,
        Err(_) => digits.chars().fold(0.0, |acc, c| {
            acc * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64
        }),
    }
}

/// Whether `text` is a decimal literal with no sign.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    index == bytes.len()
}

/// `ToString` applied to a number.
///
/// Defined in `quickjs-compile` and re-exported here, because the **compiler** needs the
/// same string for a numeric property key — `get 0.0000001() {}` binds the key `"1e-7"` —
/// and two copies of the exponent thresholds are two things that can drift. The tests for
/// it live next to the definition.
pub use js_compile::number_to_string;

/// `ToString` as the engine's `print` applies it, which differs from the language
/// one for negative zero.
///
/// `print(-0)` prints `-0` in QuickJS while `String(-0)` is `"0"`, because the host
/// printer takes the number's own spelling. Reproduced here so byte-for-byte output
/// comparisons do not trip over it.
pub fn number_to_string_for_print(value: f64) -> String {
    if value == 0.0 && value.is_sign_negative() {
        return "-0".to_string();
    }
    number_to_string(value)
}

impl Trace for Value {
    fn trace(&self, tracer: &mut Tracer) {
        match self {
            Value::String(s) => tracer.visit(s),
            Value::Object(o) => tracer.visit(o),
            Value::Symbol(s) => tracer.visit(s),
            _ => {}
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Undefined => f.write_str("undefined"),
            Value::Null => f.write_str("null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{}", number_to_string(*x)),
            Value::String(s) => write!(f, "{:?}", s.as_str()),
            Value::Object(_) => f.write_str("[object]"),
            Value::Symbol(s) => f.write_str(&s.to_display_string()),
            Value::BigInt(big) => write!(f, "{}n", big.to_decimal_string()),
            Value::Uninitialized => f.write_str("<uninitialised>"),
            Value::Hole => f.write_str("<hole>"),
            Value::CatchOffset(offset) => write!(f, "<catch {offset}>"),
            Value::ReturnAddress(address) => write!(f, "<ret {address}>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int32_wraps_the_way_the_spec_says() {
        assert_eq!(to_int32(0.0), 0);
        assert_eq!(to_int32(f64::NAN), 0);
        assert_eq!(to_int32(f64::INFINITY), 0);
        assert_eq!(to_int32(1.9), 1);
        assert_eq!(to_int32(-1.9), -1);
        assert_eq!(to_int32(2147483648.0), -2147483648);
        assert_eq!(to_int32(4294967296.0), 0);
        assert_eq!(to_int32(-4294967297.0), -1);
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(number_to_string(0.0), "0");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(1.0), "1");
        assert_eq!(number_to_string(-1.5), "-1.5");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(1e-6), "0.000001");
        assert_eq!(number_to_string(1e20), "100000000000000000000");
        assert_eq!(number_to_string(5e-324), "5e-324");
        // `print(-0)` differs from `String(-0)`.
        assert_eq!(number_to_string_for_print(-0.0), "-0");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::INFINITY), "Infinity");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn strings_parse_to_numbers_without_prefix_matching() {
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number("  "), 0.0);
        assert_eq!(string_to_number(" 42 "), 42.0);
        assert_eq!(string_to_number("0x10"), 16.0);
        assert_eq!(string_to_number("0b101"), 5.0);
        assert_eq!(string_to_number("0o17"), 15.0);
        assert_eq!(string_to_number("Infinity"), f64::INFINITY);
        assert_eq!(string_to_number("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(string_to_number("1e3"), 1000.0);
        assert_eq!(string_to_number(".5"), 0.5);
        assert_eq!(string_to_number("5."), 5.0);
        // These would all be prefix matches or Rust-only spellings.
        assert!(string_to_number("12px").is_nan());
        assert!(string_to_number("inf").is_nan());
        assert!(string_to_number("nan").is_nan());
        assert!(string_to_number("1e").is_nan());
        assert!(string_to_number("0x").is_nan());
    }

    #[test]
    fn strict_equality_ignores_the_int_float_split() {
        assert!(Value::Int(1).strict_equals(&Value::Float(1.0)));
        assert!(!Value::Int(1).strict_equals(&Value::Float(1.5)));
        assert!(!Value::Float(f64::NAN).strict_equals(&Value::Float(f64::NAN)));
        assert!(Value::Int(0).strict_equals(&Value::Float(-0.0)));
        assert!(!Value::Int(0).strict_equals(&Value::Null));
        assert!(!Value::Undefined.strict_equals(&Value::Null));
    }

    #[test]
    fn falsy_values_are_the_spec_list() {
        assert!(!Value::Undefined.to_boolean());
        assert!(!Value::Null.to_boolean());
        assert!(!Value::Bool(false).to_boolean());
        assert!(!Value::Int(0).to_boolean());
        assert!(!Value::Float(f64::NAN).to_boolean());
        assert!(!Value::Float(-0.0).to_boolean());
        assert!(Value::Float(0.1).to_boolean());
    }

    #[test]
    fn fallible_string_builders_fold_surrogate_boundaries() {
        let high = Wtf8::from_units(&[0xd800]);
        let low = Wtf8::from_units(&[0xdc00]);
        let joined = try_wtf8_concat(&high, &low).unwrap();
        assert_eq!(joined, Wtf8::from_units(&[0xd800, 0xdc00]));
        assert!(joined.is_valid());
        assert_eq!(joined.utf16_len(), 2);

        // A low surrogate followed by a high one is invalid on its own, but repeating it
        // creates a high+low boundary that must fold while the outer lone units stay.
        let edge = Wtf8::from_units(&[0xdc00, 0xd800]);
        let repeated = try_wtf8_repeat(&edge, 2).unwrap();
        assert_eq!(
            repeated,
            Wtf8::from_units(&[0xdc00, 0xd800, 0xdc00, 0xd800])
        );
        assert!(!repeated.is_valid());
        assert_eq!(repeated.utf16_len(), 4);
        assert!(try_wtf8_repeat(&edge, 0).unwrap().as_bytes().is_empty());
    }

    #[test]
    fn fallible_unit_conversion_round_trips() {
        let units = [0x61, 0xd83d, 0xdca9, 0xd800, 0xdc00, 0xdc00];
        let text = try_wtf8_from_units(&units).unwrap();
        assert_eq!(try_wtf8_to_units(&text).unwrap(), units);
        let repeated = try_wtf8_repeat(&text, 3).unwrap();
        let expected: Vec<u16> = units
            .iter()
            .copied()
            .cycle()
            .take(units.len() * 3)
            .collect();
        assert_eq!(try_wtf8_to_units(&repeated).unwrap(), expected);
    }
}
