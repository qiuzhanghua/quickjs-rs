//! Relative time formatting for `Intl.RelativeTimeFormat` (ECMA-402 §17).
//!
//! The patterns are CLDR's and they are **plural-sensitive**: `en` has `"1 second ago"` and
//! `"2 seconds ago"`, `pl` has three forms, and `numeric: "auto"` additionally has the named
//! relatives (`"yesterday"`, `"now"`). Re-deriving that is a second copy of the plural tables,
//! so the formatter is ICU4X's [`icu::experimental::relativetime`]; what this module owns is
//! the vocabulary mapping and ECMA-402's **gapless partition** of `formatToParts`.
//!
//! # One marker per (style, unit)
//!
//! ICU4X's relative-time data is split by *both* dimensions: `DatetimeRelativeSecondLongV1`,
//! `…SecondShortV1`, `…YearNarrowV1` and so on, 24 markers in all. There is no
//! "unit in a variable" constructor, which is why [`formatter`] is a dispatch table rather
//! than a loop.
//!
//! # The number is the number formatter's
//!
//! §17.5.2 step 11 formats the value through `[[NumberFormat]]`, so the digits — the numbering
//! system, the grouping separators, and the **three-fraction-digit** default rounding — are
//! `Intl.NumberFormat`'s, not ICU4X's `DecimalFormatter` defaults. ICU4X keeps every digit of
//! `1.23456`; ECMA-402 rounds it to `1.235`. [`round_value`] is that rounding, done on the
//! digits rather than on the `f64` so it agrees with the `NumberFormat` path.
//!
//! # The parts are not overlapping
//!
//! `FormattedRelativeTime` wraps the number in `decimal`-category parts (from
//! `DecimalFormatter`) and everything else in one `relativetime/literal` part (or in nothing
//! at all, when the pattern came from `PluralElements`). A byte-wise pass with
//! inner-before-outer precedence — the same rule `datetime::parts` uses — recovers the
//! partition.

use icu::decimal::input::Decimal;
use icu::experimental::relativetime::options::{
    Numeric as IcuNumeric, RelativeTimeFormatterOptions,
};
use icu::experimental::relativetime::{RelativeTimeFormatter, RelativeTimeFormatterPreferences};
use writeable::{Part, PartsWrite, Writeable};

use super::number::options::{Digits, RoundingMode};

/// ECMA-402's `style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `"long"` — the default.
    Long,
    /// `"short"`.
    Short,
    /// `"narrow"`.
    Narrow,
}

impl Style {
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
}

/// ECMA-402's `numeric`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numeric {
    /// `"always"` — the default.
    Always,
    /// `"auto"` — named relatives where CLDR has them (`"yesterday"`, `"now"`).
    Auto,
}

impl Numeric {
    /// The `resolvedOptions().numeric` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Auto => "auto",
        }
    }

    /// Parse a `GetOption`-validated value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "always" => Self::Always,
            "auto" => Self::Auto,
            _ => return None,
        })
    }
}

/// ECMA-402's `unit`, in the canonical **singular** spelling.
///
/// `SingularRelativeTimeUnit` maps `"seconds"` to `"second"` and so on — and it is observable:
/// `formatToParts/unit-plural.js` requires the `unit` field of every part to be the same for
/// `"day"` and `"days"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// `"second"`.
    Second,
    /// `"minute"`.
    Minute,
    /// `"hour"`.
    Hour,
    /// `"day"`.
    Day,
    /// `"week"`.
    Week,
    /// `"month"`.
    Month,
    /// `"quarter"`.
    Quarter,
    /// `"year"`.
    Year,
}

impl Unit {
    /// The canonical spelling (`formatToParts`' `unit` field).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Second => "second",
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }

    /// `SingularRelativeTimeUnit`: accepts the plural spelling as a synonym.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "second" | "seconds" => Self::Second,
            "minute" | "minutes" => Self::Minute,
            "hour" | "hours" => Self::Hour,
            "day" | "days" => Self::Day,
            "week" | "weeks" => Self::Week,
            "month" | "months" => Self::Month,
            "quarter" | "quarters" => Self::Quarter,
            "year" | "years" => Self::Year,
            _ => return None,
        })
    }
}

/// The type of one part, as `formatToParts` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartType {
    /// `"literal"`.
    Literal,
    /// `"integer"`.
    Integer,
    /// `"group"`.
    Group,
    /// `"decimal"`.
    Decimal,
    /// `"fraction"`.
    Fraction,
}

impl PartType {
    /// The `type` field.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::Integer => "integer",
            Self::Group => "group",
            Self::Decimal => "decimal",
            Self::Fraction => "fraction",
        }
    }
}

/// One piece of a formatted relative time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativePart {
    /// The part's type.
    pub kind: PartType,
    /// The characters.
    pub value: String,
}

/// Format `value` as a relative time.
///
/// Returns the parts in order; an empty vector means "no data for this locale", which the
/// caller renders as the raw number plus the unit so `format` and `formatToParts` still
/// agree.
#[must_use]
pub fn format(
    tag: &str,
    style: Style,
    numeric: Numeric,
    unit: Unit,
    value: f64,
) -> Vec<RelativePart> {
    let Some(formatter) = formatter(tag, style, numeric, unit) else {
        return Vec::new();
    };
    // §17.5.2's named-relative lookup runs on ℝ(value), and ℝ(−0) is 0 — so
    // `format(-0, "second")` under `numeric: "auto"` is `"now"`, not `"0 seconds ago"`
    // (`format/en-us-numeric-auto.js` expects the same string for `0` and `-0`). ICU4X
    // deliberately skips that case, so the sign is dropped here before it sees the value; the
    // past/future choice for every *other* value still depends on the sign.
    let value = if matches!(numeric, Numeric::Auto) && value == 0.0 {
        0.0
    } else {
        value
    };
    let Some(decimal) = round_value(value) else {
        return Vec::new();
    };
    let mut sink = SpanSink::default();
    // Writing into a `String` cannot fail; the `Result` exists for the sink's signature.
    let _ = formatter.format(decimal).write_to_parts(&mut sink);
    partition(&sink.text, &sink.spans)
}

/// The text of a formatted relative time, for callers that do not need the parts.
#[must_use]
pub fn format_to_string(
    tag: &str,
    style: Style,
    numeric: Numeric,
    unit: Unit,
    value: f64,
) -> String {
    let mut out = String::new();
    for part in format(tag, style, numeric, unit, value) {
        out.push_str(&part.value);
    }
    out
}

/// §17.5.2 step 11's number: the value after `[[NumberFormat]]`'s default rounding.
///
/// `Intl.NumberFormat`'s defaults are `minimumFractionDigits: 0` and
/// `maximumFractionDigits: 3`, so `1.23456` renders as `1.235` and `1` stays `1` (no trailing
/// zeros). Doing this on the *digits* rather than on the `f64` keeps it identical to what the
/// `NumberFormat` path produces, `1234567890123456789012` included.
#[must_use]
pub fn round_value(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    // `rounded_digits` takes a magnitude — it asserts `value >= 0.0` — so the sign is
    // stripped here and put back on the rendered text below.
    let (integer, fraction) = super::number::format::rounded_digits(
        value.abs(),
        &Digits::Fraction { min: 0, max: 3 },
        RoundingMode::HalfExpand,
        1,
    );
    // `rounded_digits` answers the magnitude, so the sign goes back on here. `"-0"` matters:
    // `format(-0, "second")` is `"0 seconds ago"`, not `"in 0 seconds"`, and ICU4X reads that
    // from the decimal's own sign.
    let magnitude = if fraction.is_empty() {
        integer
    } else {
        format!("{integer}.{fraction}")
    };
    let text = if value.is_sign_negative() {
        format!("-{magnitude}")
    } else {
        magnitude
    };
    text.parse::<Decimal>().ok()
}

/// The formatter for one (style, unit) pair.
fn formatter(
    tag: &str,
    style: Style,
    numeric: Numeric,
    unit: Unit,
) -> Option<RelativeTimeFormatter> {
    let locale = locale_for(tag)?;
    let prefs = RelativeTimeFormatterPreferences::from(&locale);
    let options = RelativeTimeFormatterOptions::default().with_numeric(match numeric {
        Numeric::Always => IcuNumeric::Always,
        Numeric::Auto => IcuNumeric::Auto,
    });
    let built = match (style, unit) {
        (Style::Long, Unit::Second) => RelativeTimeFormatter::try_new_long_second(prefs, options),
        (Style::Long, Unit::Minute) => RelativeTimeFormatter::try_new_long_minute(prefs, options),
        (Style::Long, Unit::Hour) => RelativeTimeFormatter::try_new_long_hour(prefs, options),
        (Style::Long, Unit::Day) => RelativeTimeFormatter::try_new_long_day(prefs, options),
        (Style::Long, Unit::Week) => RelativeTimeFormatter::try_new_long_week(prefs, options),
        (Style::Long, Unit::Month) => RelativeTimeFormatter::try_new_long_month(prefs, options),
        (Style::Long, Unit::Quarter) => RelativeTimeFormatter::try_new_long_quarter(prefs, options),
        (Style::Long, Unit::Year) => RelativeTimeFormatter::try_new_long_year(prefs, options),
        (Style::Short, Unit::Second) => RelativeTimeFormatter::try_new_short_second(prefs, options),
        (Style::Short, Unit::Minute) => RelativeTimeFormatter::try_new_short_minute(prefs, options),
        (Style::Short, Unit::Hour) => RelativeTimeFormatter::try_new_short_hour(prefs, options),
        (Style::Short, Unit::Day) => RelativeTimeFormatter::try_new_short_day(prefs, options),
        (Style::Short, Unit::Week) => RelativeTimeFormatter::try_new_short_week(prefs, options),
        (Style::Short, Unit::Month) => RelativeTimeFormatter::try_new_short_month(prefs, options),
        (Style::Short, Unit::Quarter) => {
            RelativeTimeFormatter::try_new_short_quarter(prefs, options)
        }
        (Style::Short, Unit::Year) => RelativeTimeFormatter::try_new_short_year(prefs, options),
        (Style::Narrow, Unit::Second) => {
            RelativeTimeFormatter::try_new_narrow_second(prefs, options)
        }
        (Style::Narrow, Unit::Minute) => {
            RelativeTimeFormatter::try_new_narrow_minute(prefs, options)
        }
        (Style::Narrow, Unit::Hour) => RelativeTimeFormatter::try_new_narrow_hour(prefs, options),
        (Style::Narrow, Unit::Day) => RelativeTimeFormatter::try_new_narrow_day(prefs, options),
        (Style::Narrow, Unit::Week) => RelativeTimeFormatter::try_new_narrow_week(prefs, options),
        (Style::Narrow, Unit::Month) => RelativeTimeFormatter::try_new_narrow_month(prefs, options),
        (Style::Narrow, Unit::Quarter) => {
            RelativeTimeFormatter::try_new_narrow_quarter(prefs, options)
        }
        (Style::Narrow, Unit::Year) => RelativeTimeFormatter::try_new_narrow_year(prefs, options),
    };
    built.ok()
}

/// Parse `tag`, falling back to its language and then to `en`.
///
/// ICU4X resolves a bare `"und"` to root data by itself, so anything that parses is usable;
/// the fallbacks exist so a tag whose *data* is missing (`en-GB` without a `en-GB` payload)
/// still lands on something rather than dropping out of the function.
fn locale_for(tag: &str) -> Option<icu::locale::Locale> {
    let base = base_name(tag);
    let language = base.split('-').next().unwrap_or("en").to_string();
    // The **full** tag comes first: `en-US-u-nu-arab` must render Arabic-Indic digits
    // (`format/en-us-numbering-systems.js` compares against `NumberFormat`'s own output), and
    // the numbering system lives in the `-u-` extension that `base_name` strips.
    for candidate in [tag.to_string(), base, language, "en".to_string()] {
        if let Ok(locale) = candidate.parse::<icu::locale::Locale>() {
            return Some(locale);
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

/// Flatten the recorded spans into ECMA-402's gapless partition.
///
/// The decimal parts are recorded **inner before outer** (`group` before `integer`), so a
/// first-wins byte pass keeps the innermost one — which is exactly ECMA-402's rule that the
/// grouped digits of `"1,000"` are three `integer`/`group` parts rather than one.
fn partition(text: &str, spans: &[(usize, usize, Part)]) -> Vec<RelativePart> {
    let len = text.len();
    let mut kind: Vec<Option<PartType>> = vec![None; len];
    for (start, end, part) in spans {
        let Some(this) = decimal_part(*part) else {
            continue;
        };
        let end = (*end).min(len);
        let start = (*start).min(end);
        for slot in &mut kind[start..end] {
            if slot.is_none() {
                *slot = Some(this);
            }
        }
    }
    let mut parts: Vec<RelativePart> = Vec::new();
    let mut byte = 0;
    while byte < len {
        // A byte boundary that is not a `char` boundary cannot happen here: the spans come
        // from `write_str` of whole `&str`s, but `min` above can land inside a multi-byte
        // character if two spans disagree, so the walk advances by whole characters.
        let this = kind[byte].unwrap_or(PartType::Literal);
        let mut end = byte + 1;
        while end < len && kind[end].unwrap_or(PartType::Literal) == this {
            end += 1;
        }
        parts.push(RelativePart {
            kind: this,
            value: text[byte..end].to_string(),
        });
        byte = end;
    }
    parts
}

/// The ECMA-402 type of a `decimal`-category part.
fn decimal_part(part: Part) -> Option<PartType> {
    if part.category != "decimal" {
        return None;
    }
    Some(match part.value {
        "integer" => PartType::Integer,
        "group" => PartType::Group,
        "decimal" => PartType::Decimal,
        "fraction" => PartType::Fraction,
        // `plusSign`/`minusSign` are never rendered — `format(-1)` uses the *past* pattern,
        // which carries the sign as a word rather than as a symbol — but a stray one is a
        // literal rather than a panic.
        _ => return None,
    })
}
