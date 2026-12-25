//! Fallible allocation helpers for the pattern compiler and the matcher entry.
//!
//! A pattern's length decides how many characters, syntax-tree nodes, ranges and group
//! names exist, so every one of those tables is grown through these helpers instead of a
//! raw `Vec::push` / `Box::new` / `String` collect. A refusal is reported as
//! [`RegexFail::OutOfMemory`](crate::RegexFail::OutOfMemory) and the engine turns it into
//! the catchable `InternalError: out of memory`.

use crate::{RResult, RegexFail};

/// Push onto a vector, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push<T>(vec: &mut Vec<T>, value: T) -> RResult<()> {
    if vec.len() == vec.capacity() {
        let grow = vec.capacity().max(16);
        vec.try_reserve(grow).map_err(|_| RegexFail::OutOfMemory)?;
    }
    vec.push(value);
    Ok(())
}

/// An empty vector with room for `capacity` elements, reserved fallibly.
#[inline(never)]
pub(crate) fn try_vec_with_capacity<T>(capacity: usize) -> RResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    out.try_reserve_exact(capacity)
        .map_err(|_| RegexFail::OutOfMemory)?;
    Ok(out)
}

/// A vector built from a fixed array, reserved fallibly.
#[inline(never)]
pub(crate) fn try_vec_from<T, const N: usize>(items: [T; N]) -> RResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(N)?;
    for item in items {
        out.push(item);
    }
    Ok(out)
}

/// `vec![…]` whose growth is fallible; usable only from a function returning [`RResult`].
macro_rules! rvec {
    () => { Vec::new() };
    ($($x:expr),+ $(,)?) => { crate::alloc::try_vec_from([$($x),+])? };
}
pub(crate) use rvec;

/// Copy a slice into a vector, reserved fallibly.
#[inline(never)]
pub(crate) fn try_extend_slice<T: Clone>(vec: &mut Vec<T>, items: &[T]) -> RResult<()> {
    if vec.capacity() - vec.len() < items.len() {
        vec.try_reserve(items.len().max(16))
            .map_err(|_| RegexFail::OutOfMemory)?;
    }
    vec.extend_from_slice(items);
    Ok(())
}

/// A boxed value, allocated fallibly.
///
/// `Box::try_new` is still unstable, so the box goes through a one-element `Vec` reserved
/// fallibly, the same shape the parser's `Node<T>` uses.
#[inline(never)]
pub(crate) fn try_box<T>(value: T) -> RResult<Box<T>> {
    let mut cell: Vec<T> = try_vec_with_capacity(1)?;
    cell.push(value);
    let boxed: Box<[T]> = cell.into_boxed_slice();
    match Box::<[T; 1]>::try_from(boxed) {
        Ok(array) => {
            let [value] = *array;
            Ok(Box::new(value))
        }
        // Not reachable: `try_reserve_exact(1)` plus one push gives a one-element slice.
        Err(_) => Err(RegexFail::OutOfMemory),
    }
}

/// A copy of `text` as an owned `String`, allocated fallibly.
#[inline(never)]
pub(crate) fn try_string(text: &str) -> RResult<String> {
    let mut out = String::new();
    out.try_reserve_exact(text.len())
        .map_err(|_| RegexFail::OutOfMemory)?;
    out.push_str(text);
    Ok(out)
}

/// Append a `&str` to a `String`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push_str(out: &mut String, text: &str) -> RResult<()> {
    if out.capacity() - out.len() < text.len() {
        let grow = text.len().max(out.capacity()).max(16);
        out.try_reserve(grow).map_err(|_| RegexFail::OutOfMemory)?;
    }
    out.push_str(text);
    Ok(())
}

/// `format!(…)` whose result allocation is fallible.
#[inline(never)]
pub(crate) fn try_format(args: std::fmt::Arguments<'_>) -> RResult<String> {
    use std::fmt::Write as _;
    let mut sink = FallibleSink {
        out: String::new(),
        failed: false,
    };
    let _ = sink.write_fmt(args);
    if sink.failed {
        return Err(RegexFail::OutOfMemory);
    }
    Ok(sink.out)
}

/// A `fmt::Write` sink whose growth is fallible.
struct FallibleSink {
    out: String,
    failed: bool,
}

impl std::fmt::Write for FallibleSink {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.failed {
            return Ok(());
        }
        if try_push_str(&mut self.out, text).is_err() {
            self.failed = true;
        }
        Ok(())
    }
}

/// A string's characters, collected fallibly.
#[inline(never)]
pub(crate) fn try_chars(text: &str) -> RResult<Vec<char>> {
    let mut out: Vec<char> = try_vec_with_capacity(text.len())?;
    for c in text.chars() {
        out.push(c);
    }
    Ok(out)
}

/// A slice of characters joined back into a `String`, allocated fallibly.
#[inline(never)]
pub(crate) fn try_chars_to_string(chars: &[char]) -> RResult<String> {
    let mut out = String::new();
    out.try_reserve_exact(chars.len())
        .map_err(|_| RegexFail::OutOfMemory)?;
    for c in chars {
        out.push(*c);
    }
    Ok(out)
}

/// Append one character to a `String`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push_char(out: &mut String, c: char) -> RResult<()> {
    let mut buffer = [0u8; 4];
    let text = c.encode_utf8(&mut buffer);
    try_push_str(out, text)
}

/// Copy a slice of clones into a fresh vector, allocated fallibly.
#[inline(never)]
pub(crate) fn try_clone_slice<T: Clone>(items: &[T]) -> RResult<Vec<T>> {
    let mut out: Vec<T> = try_vec_with_capacity(items.len())?;
    out.extend_from_slice(items);
    Ok(out)
}

/// Collect an iterator into a vector, growing fallibly.
#[inline(never)]
pub(crate) fn try_collect<T, I: IntoIterator<Item = T>>(items: I) -> RResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    for item in items {
        try_push(&mut out, item)?;
    }
    Ok(out)
}
