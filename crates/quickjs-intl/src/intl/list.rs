//! List formatting for `Intl.ListFormat` (ECMA-402 §13).
//!
//! The patterns are CLDR's and the algorithm is ICU4X's ([`icu::list`]); what this module
//! owns is the vocabulary mapping and the conversion from ICU4X's `Writeable` output to
//! ECMA-402's **gapless partition** of `formatToParts`.
//!
//! # Three types, three data markers
//!
//! ECMA-402's `type` is not a boolean: `conjunction`/`disjunction`/`unit` are three separate
//! CLDR data sets (`list/and`, `list/or`, `list/unit`), and they differ in more than the
//! connective — English's unit list uses `", "` for every separator, while the conjunction
//! list uses `", and "` before the last element. Asking ICU4X for the right marker is the
//! whole mapping.
//!
//! # `style` is `ListLength`
//!
//! `long`/`short`/`narrow` are `ListLength::Wide`/`Short`/`Narrow`. The names differ because
//! CLDR calls the default pattern "wide" (it is the one that uses the full words), and the
//! equivalence is documented in `icu_list::options::ListLength`.
//!
//! # Parts are not overlapping here
//!
//! Unlike `icu_datetime`, `FormattedList`'s `write_to_parts` wraps *each* element and each
//! literal in exactly one `Part`, so the spans it records close in the same order they open
//! and a single pass yields ECMA-402's partition. That is why this module has no analogue of
//! `datetime::parts::partition`.

use std::fmt::Write as _;

use icu::list::options::{ListFormatterOptions, ListLength};
use icu::list::{ListFormatter as IcuListFormatter, ListFormatterPreferences, parts};
use writeable::{Part, PartsWrite, Writeable};

/// ECMA-402's `type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListType {
    /// `"conjunction"` — the default (`A, B, and C`).
    Conjunction,
    /// `"disjunction"` (`A, B, or C`).
    Disjunction,
    /// `"unit"` (`A, B, C`).
    Unit,
}

impl ListType {
    /// The `resolvedOptions().type` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Conjunction => "conjunction",
            Self::Disjunction => "disjunction",
            Self::Unit => "unit",
        }
    }

    /// Parse a `GetOption`-validated value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "conjunction" => Self::Conjunction,
            "disjunction" => Self::Disjunction,
            "unit" => Self::Unit,
            _ => return None,
        })
    }
}

/// ECMA-402's `style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyle {
    /// `"long"` — the default.
    Long,
    /// `"short"`.
    Short,
    /// `"narrow"`.
    Narrow,
}

impl ListStyle {
    /// The `resolvedOptions().style` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::Short => "short",
            Self::Narrow => "narrow",
        }
    }

    /// Parse a `GetOption`-validated value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "long" => Self::Long,
            "short" => Self::Short,
            "narrow" => Self::Narrow,
            _ => return None,
        })
    }

    fn length(self) -> ListLength {
        match self {
            Self::Long => ListLength::Wide,
            Self::Short => ListLength::Short,
            Self::Narrow => ListLength::Narrow,
        }
    }
}

/// One piece of a formatted list, as `formatToParts` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPart {
    /// `true` for an input element, `false` for a list literal.
    pub element: bool,
    /// The characters.
    pub value: String,
}

/// Format `items` as a list.
///
/// An empty list formats to nothing and a one-element list to that element alone, which is
/// what CLDR's patterns say and what `prototype/format/en-us-default.js` asserts.
#[must_use]
pub fn format(tag: &str, list_type: ListType, style: ListStyle, items: &[String]) -> Vec<ListPart> {
    if items.is_empty() {
        return Vec::new();
    }
    let Some(formatter) = formatter(tag, list_type, style) else {
        // No data at all (a build without the tables): the honest fallback is a comma join,
        // which keeps `format` total and makes `formatToParts` agree with `format`.
        return items
            .iter()
            .enumerate()
            .flat_map(|(index, item)| {
                let mut parts = Vec::new();
                if index > 0 {
                    parts.push(ListPart {
                        element: false,
                        value: ", ".to_string(),
                    });
                }
                parts.push(ListPart {
                    element: true,
                    value: item.clone(),
                });
                parts
            })
            .collect();
    };
    let mut sink = SpanSink::default();
    // Writing into a `String` cannot fail; the `Result` exists for the sink's signature.
    let _ = formatter
        .format(items.iter().map(String::as_str))
        .write_to_parts(&mut sink);
    let text = sink.text;
    // §13.3.4 wants a **gapless** partition, so the spans are merged in the order they were
    // closed: `FormattedList` writes a `literal` for every pattern slot, and the slots a
    // two-element list does not use (`start`'s before/after, the pair's own before/after)
    // are empty strings. Emitting those as zero-width parts made `formatToParts(["foo",
    // "bar"])` five parts where the suite expects three.
    let mut out: Vec<ListPart> = Vec::new();
    for (start, end, part) in sink.spans {
        // The spans are byte ranges into `text`, and every boundary is a UTF-8 boundary
        // because the sink only ever appends whole `&str`s.
        let value = text.get(start..end).unwrap_or_default();
        if value.is_empty() {
            continue;
        }
        let element = part == parts::ELEMENT;
        match out.last_mut() {
            // Adjacent parts of the same kind are one part, which is how CLDR's
            // `"{0}, {1}"`-shaped slots collapse into ECMA-402's single `", "` literal.
            Some(last) if last.element == element => last.value.push_str(value),
            _ => out.push(ListPart {
                element,
                value: value.to_string(),
            }),
        }
    }
    out
}

/// Build the ICU4X formatter, falling back to the locale's parent and then to `en`.
fn formatter(tag: &str, list_type: ListType, style: ListStyle) -> Option<IcuListFormatter> {
    let options = ListFormatterOptions::default().with_length(style.length());
    // `-u-` extensions carry no meaning for lists, so only the base name is used: ICU4X's
    // own parser would otherwise consult `-u-ls-`-style keywords that ECMA-402 does not
    // resolve here.
    let base = base_name(tag);
    let mut candidates: Vec<String> = Vec::new();
    let language = base.split('-').next().unwrap_or("en").to_string();
    candidates.push(base.clone());
    if base != language.as_str() {
        candidates.push(language.clone());
    }
    if language != "en" {
        candidates.push("en".to_string());
    }
    candidates.push("und".to_string());
    for candidate in candidates {
        let Ok(locale) = candidate.parse::<icu::locale::Locale>() else {
            continue;
        };
        let prefs = ListFormatterPreferences::from(&locale);
        let formatter = match list_type {
            ListType::Conjunction => IcuListFormatter::try_new_and(prefs, options),
            ListType::Disjunction => IcuListFormatter::try_new_or(prefs, options),
            ListType::Unit => IcuListFormatter::try_new_unit(prefs, options),
        };
        if let Ok(formatter) = formatter {
            return Some(formatter);
        }
    }
    None
}

/// The part of a locale tag before the first singleton (`-u-`, `-t-`, `-x-`).
fn base_name(tag: &str) -> String {
    match tag.parse::<super::locale::LocaleId>() {
        Ok(id) => id.base_name().to_string(),
        Err(_) => tag.to_string(),
    }
}

/// A sink that records `(start, end, part)` spans while the formatter writes.
#[derive(Debug, Default)]
struct SpanSink {
    text: String,
    spans: Vec<(usize, usize, Part)>,
}

impl std::fmt::Write for SpanSink {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.text.push_str(text);
        Ok(())
    }
}

impl PartsWrite for SpanSink {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut write: impl FnMut(&mut Self) -> std::fmt::Result,
    ) -> std::fmt::Result {
        let start = self.text.len();
        write(self)?;
        let end = self.text.len();
        self.spans.push((start, end, part));
        Ok(())
    }
}

/// The `format` string of a list, for callers that do not need the parts.
#[must_use]
pub fn format_to_string(
    tag: &str,
    list_type: ListType,
    style: ListStyle,
    items: &[String],
) -> String {
    let mut out = String::new();
    for part in format(tag, list_type, style, items) {
        // `write!` into a `String` cannot fail.
        let _ = write!(out, "{}", part.value);
    }
    out
}
