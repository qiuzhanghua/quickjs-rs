//! `Intl.Segmenter` — ECMA-402 §18.
//!
//! The break opportunities are ICU4X's ([`icu::segmenter`], UAX #29). What this module owns
//! is the two things ECMA-402 adds on top of the UAX answer:
//!
//! * **Indices in UTF-16 code units.** ICU4X reports byte offsets into the `&str`. Every
//!   index a script sees — `segment.index`, `containing(index)` — is a UTF-16 code unit
//!   offset, so an astral character moves the index by two while ICU4X moves its byte
//!   offset by four. [`utf16_offsets`] is the one place that conversion happens.
//! * **`isWordLike`.** Only for `granularity: "word"` (§18.4.3's table omits the property in
//!   the other two), and it is ICU4X's `WordType::is_word_like`: numbers and letters,
//!   including CJK, but not punctuation, spaces or emoji.
//!
//! # Why the segments are recomputed rather than cached
//!
//! `%Segments.prototype%.containing` and the iterator are **independent** (`next-mix-with-
//! containing.js`, `nested-next.js`): `containing(n)` must not move the iterator, and two
//! iterators over the same object must not disturb each other. A shared mutable cursor would
//! be the obvious design and it fails both. Recomputing from the string is what keeps the two
//! entry points stateless — and the breakdown of a string is a pure function of the string
//! and the granularity, so there is nothing to keep in sync.

use icu::segmenter::options::{SentenceBreakInvariantOptions, WordBreakInvariantOptions};
use icu::segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};

/// ECMA-402's `granularity` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    /// `"grapheme"` — the default, and the only one every implementation has.
    Grapheme,
    /// `"word"` — the one that also answers `isWordLike`.
    Word,
    /// `"sentence"`.
    Sentence,
}

impl Granularity {
    /// Parse the option's string value; `None` for anything outside the spec's three.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Option<Granularity> {
        match text {
            "grapheme" => Some(Granularity::Grapheme),
            "word" => Some(Granularity::Word),
            "sentence" => Some(Granularity::Sentence),
            _ => None,
        }
    }

    /// The spelling `resolvedOptions().granularity` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Granularity::Grapheme => "grapheme",
            Granularity::Word => "word",
            Granularity::Sentence => "sentence",
        }
    }
}

/// One segment of the input.
///
/// `index` and `end` are **UTF-16 code unit** offsets into the segmented string, so
/// `text[index..end]` is the segment as JavaScript slices it — that identity is what
/// `segment-*-iterable.js` asserts for every language it lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// Start, in UTF-16 code units.
    pub index: usize,
    /// End (exclusive), in UTF-16 code units.
    pub end: usize,
    /// `isWordLike`, or `None` when the granularity is not `word` — the property must then
    /// not exist at all, which is a different answer from `false`.
    pub word_like: Option<bool>,
}

/// Every segment of `text` for the given granularity, in order.
///
/// The list is a partition: the first segment starts at 0, each one starts where the previous
/// ended, and the last ends at `text`'s UTF-16 length. An empty string has no segments.
#[must_use]
pub fn segments(granularity: Granularity, text: &str) -> Vec<Segment> {
    match granularity {
        Granularity::Grapheme => {
            let bounds: Vec<usize> = GraphemeClusterSegmenter::new().segment_str(text).collect();
            let units = utf16_offsets(text, &bounds);
            pairs_to_segments(&units, None)
        }
        Granularity::Sentence => {
            let bounds: Vec<usize> =
                SentenceSegmenter::new(SentenceBreakInvariantOptions::default())
                    .segment_str(text)
                    .collect();
            let units = utf16_offsets(text, &bounds);
            pairs_to_segments(&units, None)
        }
        Granularity::Word => {
            let segmenter = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
            let mut bounds = Vec::new();
            let mut kinds = Vec::new();
            for (boundary, kind) in segmenter.segment_str(text).iter_with_word_type() {
                bounds.push(boundary);
                // `word_type()` describes the segment *preceding* the boundary it is paired
                // with, so the flags line up with the segments rather than with the
                // boundaries — index 0's flag belongs to the empty prefix and is dropped
                // together with the first boundary below.
                kinds.push(kind.is_word_like());
            }
            let units = utf16_offsets(text, &bounds);
            pairs_to_segments(&units, Some(&kinds))
        }
    }
}

/// The segment that contains a UTF-16 index, for `%Segments.prototype%.containing`.
///
/// `index` must already be inside `0..text_utf16_len` — the caller does the
/// `ToIntegerOrInfinity` and the `undefined` for an out-of-range index, because those are
/// observable steps (§18.4.2 steps 5–7) and not this function's business.
#[must_use]
pub fn containing(granularity: Granularity, text: &str, index: usize) -> Option<Segment> {
    segments(granularity, text)
        .into_iter()
        .find(|segment| segment.index <= index && index < segment.end)
}

/// Pair consecutive boundaries into segments.
///
/// `bounds` is ICU4X's boundary list, already converted to UTF-16 offsets; `word_like` holds
/// one flag per boundary when the granularity is `word` (the flag of boundary `i` describes
/// the segment that *ends* there).
fn pairs_to_segments(bounds: &[usize], word_like: Option<&[bool]>) -> Vec<Segment> {
    let mut out = Vec::with_capacity(bounds.len().saturating_sub(1));
    for pair in bounds.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start == end {
            // ICU4X never emits an empty range, but a zero-length segment would be an
            // infinite loop for the iterator (`next` advances to `end`), so it is dropped
            // rather than trusted.
            continue;
        }
        let flag = word_like.map(|flags| {
            flags
                .get(out.len() + 1)
                .copied()
                // Unreachable while ICU4X emits one flag per boundary; `false` is the
                // conservative answer if that ever changes.
                .unwrap_or(false)
        });
        out.push(Segment {
            index: start,
            end,
            word_like: flag,
        });
    }
    out
}

/// Convert byte boundaries into UTF-16 code unit offsets.
///
/// One left-to-right sweep: the boundaries ICU4X produces are strictly increasing, so a
/// single char decoder can walk the string once and record the running UTF-16 length at each
/// boundary instead of re-counting from the start per boundary.
fn utf16_offsets(text: &str, bounds: &[usize]) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(bounds.len());
    let mut utf16 = 0usize;
    let mut position = 0usize;
    for &boundary in bounds {
        let target = boundary.min(text.len());
        while position < target {
            match text[position..].chars().next() {
                Some(ch) => {
                    utf16 += ch.len_utf16();
                    position += ch.len_utf8();
                }
                None => break,
            }
        }
        offsets.push(utf16);
    }
    offsets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_segments_a_plain_string() {
        let segments = segments(Granularity::Grapheme, "abc");
        let indexes: Vec<(usize, usize)> = segments.iter().map(|s| (s.index, s.end)).collect();
        assert_eq!(indexes, vec![(0, 1), (1, 2), (2, 3)]);
        assert!(segments.iter().all(|s| s.word_like.is_none()));
    }

    #[test]
    fn astral_characters_move_the_index_by_two() {
        // U+1F44B WAVING HAND SIGN: 4 bytes, 2 UTF-16 code units.
        let segments = segments(Granularity::Grapheme, "a\u{1F44B}b");
        let indexes: Vec<(usize, usize)> = segments.iter().map(|s| (s.index, s.end)).collect();
        assert_eq!(indexes, vec![(0, 1), (1, 3), (3, 4)]);
    }

    #[test]
    fn word_granularity_reports_word_like() {
        let segments = segments(Granularity::Word, "Hi, there");
        let shapes: Vec<(usize, usize, bool)> = segments
            .iter()
            .map(|s| (s.index, s.end, s.word_like.unwrap_or(false)))
            .collect();
        assert_eq!(
            shapes,
            vec![(0, 2, true), (2, 3, false), (3, 4, false), (4, 9, true),]
        );
    }

    #[test]
    fn empty_input_has_no_segments() {
        for granularity in [
            Granularity::Grapheme,
            Granularity::Word,
            Granularity::Sentence,
        ] {
            assert!(segments(granularity, "").is_empty());
            assert_eq!(containing(granularity, "", 0), None);
        }
    }

    #[test]
    fn containing_returns_the_segment_around_the_index() {
        assert_eq!(containing(Granularity::Word, "a c", 0).unwrap().index, 0);
        let middle = containing(Granularity::Word, "a c", 1).unwrap();
        assert_eq!((middle.index, middle.end), (1, 2));
        assert_eq!(containing(Granularity::Word, "a c", 2).unwrap().index, 2);
    }
}
