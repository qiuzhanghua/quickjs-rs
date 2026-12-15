//! Turning ICU4X's part annotations into ECMA-402's `formatToParts` partition.
//!
//! ICU4X's `write_to_parts` emits **overlapping** spans: a numeric field is annotated twice —
//! once as a `datetime`/`year` and once (nested) as a `decimal`/`integer` — and a second with
//! a fractional part is `datetime`/`second` over `decimal`/`integer`, `decimal`/`decimal` and
//! `decimal`/`fraction`. ECMA-402 wants a *flat* sequence instead, so this module resolves the
//! nesting: every byte gets exactly one type, and adjacent bytes with the same type merge into
//! one part.
//!
//! The rules, and why each is needed:
//!
//! * The innermost **`datetime`** span wins. That is what makes `year` report as `year` and
//!   not as `integer`; ICU4X pushes inner spans first, so "first `datetime` span that covers
//!   this byte" is exactly "innermost".
//! * Inside a `second` span, the decimal overlay decides: `decimal/decimal` (the radix point)
//!   is a **`literal`** and `decimal/fraction` is **`fractionalSecond`**. The spec spells that
//!   out separately (§11.5.4's `fractionalSecondDigits` branch), and without it `47.123`
//!   would come out as one `second` part.
//! * Bytes covered by no `datetime` span are **`literal`**. ICU4X does not annotate glue text.
//! * Range output adds `startRange`/`endRange` spans around each half; those become the
//!   `source` field and are *not* part types, so they are resolved separately.
//! * Finally [`Suppress`] says which parts to drop. ICU4X widens a request it cannot express
//!   exactly — `{minute: "numeric"}` becomes an hour-and-minute skeleton — and ECMA-402's
//!   format list does not, so the promoted field has to be removed again, together with the
//!   glue text that only existed to separate it.

use writeable::{Part, PartsWrite};

/// One piece of a formatted date-time, as `formatToParts` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartType {
    /// `era`.
    Era,
    /// `year`.
    Year,
    /// `relatedYear` — the Gregorian year next to a lunisolar `yearName`.
    RelatedYear,
    /// `yearName` — the sexagenary name (`"己亥"`) of a lunisolar year.
    YearName,
    /// `month`.
    Month,
    /// `day`.
    Day,
    /// `weekday`.
    Weekday,
    /// `dayPeriod`.
    DayPeriod,
    /// `hour`.
    Hour,
    /// `minute`.
    Minute,
    /// `second`.
    Second,
    /// `fractionalSecond`.
    FractionalSecond,
    /// `timeZoneName`.
    TimeZoneName,
    /// `literal` — glue text the pattern carries.
    Literal,
    /// `unknown` — a field ECMA-402 has no name for. The suite allows it only for
    /// implementation-defined parts, so this is a safety net rather than a normal outcome.
    Unknown,
}

impl PartType {
    /// The spelling `formatToParts` puts in `part.type`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Era => "era",
            Self::Year => "year",
            Self::RelatedYear => "relatedYear",
            Self::YearName => "yearName",
            Self::Month => "month",
            Self::Day => "day",
            Self::Weekday => "weekday",
            Self::DayPeriod => "dayPeriod",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::FractionalSecond => "fractionalSecond",
            Self::TimeZoneName => "timeZoneName",
            Self::Literal => "literal",
            Self::Unknown => "unknown",
        }
    }

    /// The type an ICU4X `datetime` part value maps to.
    fn from_icu(value: &str) -> Self {
        match value {
            "era" => Self::Era,
            "year" => Self::Year,
            "relatedYear" => Self::RelatedYear,
            "yearName" => Self::YearName,
            // `extendedYear` is the lunisolar cycle year; ECMA-402 folds it into `year`
            // (there is no `extendedYear` part type), and `julianDay` has no ECMA-402
            // counterpart at all.
            "extendedYear" => Self::Year,
            "month" => Self::Month,
            "day" => Self::Day,
            "weekday" => Self::Weekday,
            "dayPeriod" => Self::DayPeriod,
            "hour" => Self::Hour,
            "minute" => Self::Minute,
            "second" => Self::Second,
            "timeZoneName" => Self::TimeZoneName,
            _ => Self::Unknown,
        }
    }
}

/// Which of the two ends of a `formatRangeToParts` result a part belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeSource {
    /// Belongs to both ends (or to a non-range format).
    Shared,
    /// Belongs to the start date.
    Start,
    /// Belongs to the end date.
    End,
}

impl RangeSource {
    /// The spelling `formatRangeToParts` puts in `part.source`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Start => "startRange",
            Self::End => "endRange",
        }
    }
}

/// The parts [`partition`] should drop after ICU4X widened the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Suppress {
    /// Drop `hour` parts.
    pub hour: bool,
    /// Drop `dayPeriod` parts.
    pub day_period: bool,
    /// Drop `literal` parts that only glued a dropped part to the rest.
    pub literals: bool,
    /// Drop `timeZoneName` parts.
    ///
    /// A `Temporal` plain value has no instant, so `FormatDateTimePattern` (§15.6.4 step 6)
    /// formats it at `+00:00` — and a zone that is not the formatter's must not be named
    /// (`format/temporal-plaindate-formatting-timezonename.js`). The field stays *resolved*
    /// (a `timeStyle: "full"` formatter still reports it), it is only never printed.
    pub time_zone_name: bool,
}

/// One resolved part: its type, its text and which end of a range it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimePart {
    /// The ECMA-402 part type.
    pub kind: PartType,
    /// The characters, already localized.
    pub value: String,
    /// The `source` for `formatRangeToParts`.
    pub source: RangeSource,
}

/// A sink that records `(start, end, part)` spans while the formatter writes.
///
/// `writeable::Part` is `Debug`, so the derived implementation is enough here.
#[derive(Debug, Default)]
pub struct SpanSink {
    /// The text written so far.
    pub text: String,
    /// Every part annotation, in the order it was closed — which is **inner before outer**.
    pub spans: Vec<(usize, usize, Part)>,
}

impl SpanSink {
    /// An empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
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

/// Resolve the recorded spans into a flat, gapless partition.
///
/// `suppress` drops the parts ICU4X promoted into the pattern, along with the `literal` glue
/// that surrounded them: `{dayPeriod: "long"}` has to come out as a single `dayPeriod` part,
/// and `{minute: "numeric", second: "numeric"}` as `"02:03"` with no hour and no `AM`.
#[must_use]
pub fn partition(
    text: &str,
    spans: &[(usize, usize, Part)],
    suppress: Suppress,
) -> Vec<DateTimePart> {
    let len = text.len();
    // Innermost `datetime` span per byte, and innermost `decimal` span per byte. Both are
    // filled first-wins, which — because inner spans are pushed before outer ones — is the
    // innermost one.
    let mut field: Vec<Option<Part>> = vec![None; len];
    let mut decimal: Vec<Option<Part>> = vec![None; len];
    let mut start_range = vec![false; len];
    let mut end_range = vec![false; len];

    for (start, end, part) in spans {
        let end = (*end).min(len);
        let start = (*start).min(end);
        for byte in start..end {
            match part.category {
                "datetime" => match part.value {
                    "startRange" => start_range[byte] = true,
                    "endRange" => end_range[byte] = true,
                    _ => {
                        if field[byte].is_none() {
                            field[byte] = Some(*part);
                        }
                    }
                },
                "decimal" if decimal[byte].is_none() => decimal[byte] = Some(*part),
                _ => {}
            }
        }
    }

    // Classify byte by byte, then merge runs of the same type and the same range source.
    let mut parts: Vec<DateTimePart> = Vec::new();
    let mut byte = 0;
    while byte < len {
        let (kind, source) = classify(&field, &decimal, &start_range, &end_range, byte);
        let mut end = byte + 1;
        while end < len
            && classify(&field, &decimal, &start_range, &end_range, end) == (kind, source)
        {
            end += 1;
        }
        parts.push(DateTimePart {
            kind,
            value: text[byte..end].to_string(),
            source,
        });
        byte = end;
    }

    if suppress.hour || suppress.day_period || suppress.time_zone_name {
        // Drop the promoted fields, then the glue runs that separated them. The glue can
        // chain (`hour`, `":"`, `dayPeriod` is three parts wide), so this iterates to a
        // fixed point instead of looking at neighbours once.
        let mut dropped: Vec<bool> = parts
            .iter()
            .map(|part| match part.kind {
                PartType::Hour => suppress.hour,
                PartType::DayPeriod => suppress.day_period,
                PartType::TimeZoneName => suppress.time_zone_name,
                _ => false,
            })
            .collect();
        loop {
            let mut changed = false;
            for index in 0..parts.len() {
                if dropped[index] || !suppress.literals || parts[index].kind != PartType::Literal {
                    continue;
                }
                // Only glue *inside* one half of a range counts: the `" – "` that separates
                // the two ends has the two halves as neighbours, so it must survive even when
                // the field next to it was promoted away.
                let source = parts[index].source;
                let same = |other: usize| parts[other].source == source;
                let glue = index
                    .checked_sub(1)
                    .is_some_and(|prev| same(prev) && dropped[prev])
                    || (index + 1 < parts.len() && same(index + 1) && dropped[index + 1]);
                if glue {
                    dropped[index] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut index = 0;
        parts.retain(|_| {
            let keep = !dropped[index];
            index += 1;
            keep
        });
    }
    parts
}

/// The type and range source of the byte at `index`.
fn classify(
    field: &[Option<Part>],
    decimal: &[Option<Part>],
    start_range: &[bool],
    end_range: &[bool],
    index: usize,
) -> (PartType, RangeSource) {
    let source = if start_range[index] {
        RangeSource::Start
    } else if end_range[index] {
        RangeSource::End
    } else {
        RangeSource::Shared
    };
    let Some(part) = field[index] else {
        return (PartType::Literal, source);
    };
    let kind = PartType::from_icu(part.value);
    // `second` covers the fractional part too, so the decimal overlay decides between the
    // three sub-pieces: `47`, `.`, `123`.
    if kind == PartType::Second
        && let Some(inner) = decimal[index]
    {
        return match inner.value {
            "decimal" => (PartType::Literal, source),
            "fraction" => (PartType::FractionalSecond, source),
            _ => (PartType::Second, source),
        };
    }
    (kind, source)
}

/// Rebuild the text from the parts.
///
/// The partition is gapless by construction, so this is the same string — but going through it
/// keeps `format()` and `formatToParts()` from disagreeing after [`partition`] drops the hour
/// for a `dayPeriod`-only format.
#[must_use]
pub fn join(parts: &[DateTimePart]) -> String {
    let mut text = String::new();
    for part in parts {
        text.push_str(&part.value);
    }
    text
}

/// Rewrite the range partition into ECMA-402's `shared`/`startRange`/`endRange` split.
///
/// §11.5.8 does not format two whole dates and glue them: it walks the format's *range
/// patterns* field by field, comparing the two ends, and emits a field **once** with source
/// `shared` when both ends agree on it. ICU4X's `DateRangeFormatter` does the same selection,
/// but it reports every part of a side as that side: `{month: "short", day: "numeric"}` for
/// `Jan 3` – `Jan 5` comes back as `Jan`@start, where ECMA-402 says `Jan`@shared (and the
/// same for the `", 2019"` on the end side). `en-US.js` pins both.
///
/// Two cases have to be told apart, and the field sets tell them:
///
/// * **A greatest-difference range** puts each field on *one* side only (plus the glue), so a
///   field that appears on a single side and whose two values agree is `shared`.
/// * **The fallback range** (two differences of the same magnitude, or a mixed date-time
///   skeleton) prints every field on *both* sides. Nothing is shared there — `1/3/2019 –
///   1/5/2019` reports `month`@start even though January matches — and the two sides are
///   rebuilt from the single-instant partitions, which also restores the part *types* the
///   range pattern loses (ICU4X's fallback writes `relatedYear` as a plain `year`).
///
/// `start` and `end` are the two single-instant partitions, i.e. what `formatToParts` would
/// return for each end.
#[must_use]
pub fn collapse_shared(
    parts: Vec<DateTimePart>,
    start: &[DateTimePart],
    end: &[DateTimePart],
) -> Vec<DateTimePart> {
    let is_field = |part: &DateTimePart| {
        !matches!(
            part.kind,
            PartType::Literal | PartType::Unknown | PartType::TimeZoneName
        )
    };
    let side_fields = |source: RangeSource| -> Vec<PartType> {
        let mut set: Vec<PartType> = parts
            .iter()
            .filter(|part| part.source == source && is_field(part))
            .map(|part| part.kind)
            .collect();
        set.sort_unstable_by_key(|kind| kind.as_str());
        set.dedup();
        set
    };
    let start_side = side_fields(RangeSource::Start);
    let end_side = side_fields(RangeSource::End);
    // The fallback pattern prints both date-times **in full**, so a side's parts are exactly
    // what `formatToParts` returns for that instant. A greatest-difference pattern only carries
    // the fields that differ (plus the shared tail), which can be a subset or even the same
    // *types* on both sides (`Jan 3 – 5, 2019`), so the comparison has to be on the whole
    // sequence, not on the field set.
    let same_as_single = |source: RangeSource, single: &[DateTimePart]| -> bool {
        let text: String = parts
            .iter()
            .filter(|part| part.source == source)
            .map(|part| part.value.as_str())
            .collect();
        text == join(single)
    };
    let fallback =
        same_as_single(RangeSource::Start, start) && same_as_single(RangeSource::End, end);
    if fallback {
        let mut rebuilt: Vec<DateTimePart> = Vec::with_capacity(parts.len());
        for part in start {
            rebuilt.push(DateTimePart {
                source: RangeSource::Start,
                ..part.clone()
            });
        }
        rebuilt.extend(
            parts
                .iter()
                .filter(|part| part.source == RangeSource::Shared)
                .cloned(),
        );
        for part in end {
            rebuilt.push(DateTimePart {
                source: RangeSource::End,
                ..part.clone()
            });
        }
        return rebuilt;
    }

    // A field that only one side carries is shared when both instants agree on it.
    fn value_of<'a>(side: &'a [DateTimePart], kind: PartType) -> Option<&'a str> {
        side.iter()
            .find(|part| part.kind == kind)
            .map(|part| part.value.as_str())
    }
    let agrees = |kind: PartType| -> bool {
        match (value_of(start, kind), value_of(end, kind)) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    };
    let mut shared_field = vec![false; parts.len()];
    for (index, part) in parts.iter().enumerate() {
        let only_one_side = match part.source {
            RangeSource::Start => !end_side.contains(&part.kind),
            RangeSource::End => !start_side.contains(&part.kind),
            RangeSource::Shared => false,
        };
        if is_field(part) && only_one_side && agrees(part.kind) {
            shared_field[index] = true;
        }
    }
    let mut result = parts;
    let mut index = 0;
    while index < result.len() {
        if shared_field[index] {
            result[index].source = RangeSource::Shared;
        } else if result[index].kind == PartType::Literal {
            // Glue that sits next to a field both ends agree on belongs to that field, which is
            // the `", 2019"` and `" "` of `Jan 3 – 5, 2019`.
            let left = (0..index).rev().find(|other| is_field(&result[*other]));
            let right = (index + 1..result.len()).find(|other| is_field(&result[*other]));
            let touches = left.is_some_and(|other| shared_field[other])
                || right.is_some_and(|other| shared_field[other]);
            if touches {
                result[index].source = RangeSource::Shared;
            }
        }
        index += 1;
    }
    // The connector between the two halves is `shared` by definition (§11.5.8 formats it from
    // the range pattern's own glue, not from either date). ICU4X writes it as the tail of the
    // start side, so it is the run of literals immediately before the first `endRange` part.
    if let Some(first_end) = result
        .iter()
        .position(|part| part.source == RangeSource::End)
    {
        for part in result[..first_end].iter_mut().rev() {
            if part.kind != PartType::Literal {
                break;
            }
            part.source = RangeSource::Shared;
        }
    }
    // Lunisolar calendars spell the year with a different *part type* in a range pattern than
    // in a single-instant one: CLDR's range skeleton for `en-u-ca-chinese` is the Gregorian
    // `M/d/y`, which ICU4X renders as a plain `year` part, while the instant pattern is the
    // calendar's own and emits `relatedYear`. The type belongs to the calendar, so it is taken
    // from the side's single-instant partition — after the sharing decision, which compares
    // the two ends by *value* and must see both as the same field.
    let retype = |kind: PartType, single: &[DateTimePart]| -> PartType {
        let has = |wanted: PartType| single.iter().any(|part| part.kind == wanted);
        match kind {
            PartType::Year if !has(PartType::Year) && has(PartType::RelatedYear) => {
                PartType::RelatedYear
            }
            PartType::Year if !has(PartType::Year) && has(PartType::YearName) => PartType::YearName,
            other => other,
        }
    };
    for part in result.iter_mut() {
        match part.source {
            RangeSource::Start => part.kind = retype(part.kind, start),
            RangeSource::End => part.kind = retype(part.kind, end),
            RangeSource::Shared => {}
        }
    }
    result
}

/// Rewrite the numeric parts into `digits`, and the fraction's radix point into `decimal`.
///
/// §11.5.5 formats every numeric field through `NumberFormat` with the instance's
/// `[[NumberingSystem]]`, so the digits *and* the separators come from that numbering system's
/// data — `en-u-nu-arab` writes `٢:٣٥:٠٦٫٧٨٩` with U+066B, not `٢:٣٥:٠٦.٧٨٩`. ICU4X formats
/// the digits but keeps the `latn` radix point, so the exchange is finished here.
///
/// Only the *numeric* part types are touched: `era`, `weekday`, `month`-as-name and the
/// `dayPeriod` are words, and a literal `"."` elsewhere (`de`'s `"24. Dez."`) is punctuation,
/// not a decimal separator.
pub fn localize(parts: &mut [DateTimePart], digits: [char; 10], decimal: Option<&str>) {
    if decimal.is_none()
        && digits
            .iter()
            .enumerate()
            .all(|(index, ch)| u32::from(*ch) == u32::from(b'0') + index as u32)
    {
        return;
    }
    for index in 0..parts.len() {
        let numeric = matches!(
            parts[index].kind,
            PartType::Year
                | PartType::Month
                | PartType::Day
                | PartType::Hour
                | PartType::Minute
                | PartType::Second
                | PartType::FractionalSecond
        );
        if numeric {
            let value = &parts[index].value;
            // A localized year name (`relatedYear`, `yearName`) is already text; only the
            // ASCII digits of a numeric field are substituted.
            if value.bytes().any(|byte| byte.is_ascii_digit()) {
                let mapped: String = value
                    .chars()
                    .map(|ch| match ch.to_digit(10) {
                        Some(digit) => digits[digit as usize],
                        None => ch,
                    })
                    .collect();
                parts[index].value = mapped;
            }
            continue;
        }
        // The radix point sits between the `second` and the `fractionalSecond` part, and it is
        // the only literal that is a decimal separator.
        let before = index
            .checked_sub(1)
            .is_some_and(|prev| parts[prev].kind == PartType::Second);
        let after = parts
            .get(index + 1)
            .is_some_and(|next| next.kind == PartType::FractionalSecond);
        if before
            && after
            && parts[index].value == "."
            && let Some(decimal) = decimal
        {
            parts[index].value = decimal.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONTH: Part = Part {
        category: "datetime",
        value: "month",
    };
    const DAY: Part = Part {
        category: "datetime",
        value: "day",
    };
    const YEAR: Part = Part {
        category: "datetime",
        value: "year",
    };
    const SECOND: Part = Part {
        category: "datetime",
        value: "second",
    };
    const INTEGER: Part = Part {
        category: "decimal",
        value: "integer",
    };
    const DECIMAL: Part = Part {
        category: "decimal",
        value: "decimal",
    };
    const FRACTION: Part = Part {
        category: "decimal",
        value: "fraction",
    };

    #[test]
    fn a_numeric_field_reports_as_its_datetime_name() {
        // `write_to_parts` pushes the decimal span first, then the datetime one.
        let spans = [(0, 4, INTEGER), (0, 4, YEAR)];
        let parts = partition("1886", &spans, Suppress::default());
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].kind, PartType::Year);
        assert_eq!(parts[0].value, "1886");
    }

    #[test]
    fn gaps_become_literal_runs() {
        // `"May 1"`: `May` is a month, the space is glue, `1` is a day.
        let spans = [(0, 3, MONTH), (4, 5, DAY)];
        let parts = partition("May 1", &spans, Suppress::default());
        assert_eq!(
            parts
                .iter()
                .map(|part| (part.kind, part.value.as_str()))
                .collect::<Vec<_>>(),
            [
                (PartType::Month, "May"),
                (PartType::Literal, " "),
                (PartType::Day, "1"),
            ]
        );
    }

    #[test]
    fn a_fractional_second_splits_three_ways() {
        let spans = [
            (0, 2, INTEGER),
            (2, 3, DECIMAL),
            (3, 6, FRACTION),
            (0, 6, SECOND),
        ];
        let parts = partition("47.123", &spans, Suppress::default());
        assert_eq!(
            parts
                .iter()
                .map(|part| (part.kind, part.value.as_str()))
                .collect::<Vec<_>>(),
            [
                (PartType::Second, "47"),
                (PartType::Literal, "."),
                (PartType::FractionalSecond, "123"),
            ]
        );
    }

    fn single(text: &[(&str, &str)]) -> Vec<DateTimePart> {
        text.iter()
            .map(|(kind, value)| DateTimePart {
                kind: match *kind {
                    "month" => PartType::Month,
                    "day" => PartType::Day,
                    "year" => PartType::Year,
                    "literal" => PartType::Literal,
                    _ => PartType::Unknown,
                },
                value: (*value).to_string(),
                source: RangeSource::Shared,
            })
            .collect()
    }

    fn range(text: &[(&str, &str, &str)]) -> Vec<DateTimePart> {
        text.iter()
            .map(|(kind, value, source)| DateTimePart {
                kind: match *kind {
                    "month" => PartType::Month,
                    "day" => PartType::Day,
                    "year" => PartType::Year,
                    "literal" => PartType::Literal,
                    _ => PartType::Unknown,
                },
                value: (*value).to_string(),
                source: match *source {
                    "startRange" => RangeSource::Start,
                    "endRange" => RangeSource::End,
                    _ => RangeSource::Shared,
                },
            })
            .collect()
    }

    fn sources(parts: &[DateTimePart]) -> Vec<&'static str> {
        parts.iter().map(|part| part.source.as_str()).collect()
    }

    #[test]
    fn a_greatest_difference_range_shares_the_agreeing_fields() {
        // `Jan 3 – 5, 2019`: ICU4X reports every part of the start side as `startRange`.
        let parts = range(&[
            ("month", "Jan", "startRange"),
            ("literal", " ", "startRange"),
            ("day", "3", "startRange"),
            ("literal", " \u{2013} ", "startRange"),
            ("day", "5", "endRange"),
            ("literal", ", ", "endRange"),
            ("year", "2019", "endRange"),
        ]);
        // The single-instant partitions are the *whole* dates, which is why neither side is a
        // fallback: `Jan 3` alone matches, but the end side `5, 2019` is missing its month.
        let start = single(&[
            ("month", "Jan"),
            ("literal", " "),
            ("day", "3"),
            ("literal", ", "),
            ("year", "2019"),
        ]);
        let end = single(&[
            ("month", "Jan"),
            ("literal", " "),
            ("day", "5"),
            ("literal", ", "),
            ("year", "2019"),
        ]);
        let collapsed = collapse_shared(parts, &start, &end);
        assert_eq!(
            sources(&collapsed),
            [
                "shared",
                "shared",
                "startRange",
                "shared",
                "endRange",
                "shared",
                "shared"
            ]
        );
    }

    #[test]
    fn a_fallback_range_shares_nothing_but_keeps_the_connector() {
        // `{year, month: "2-digit", day}` for two different months: both ends print in full.
        let parts = range(&[
            ("month", "01", "startRange"),
            ("literal", "/", "startRange"),
            ("day", "3", "startRange"),
            ("literal", "/", "startRange"),
            ("year", "2019", "startRange"),
            ("literal", " \u{2013} ", "shared"),
            ("month", "03", "endRange"),
            ("literal", "/", "endRange"),
            ("day", "4", "endRange"),
            ("literal", "/", "endRange"),
            ("year", "2019", "endRange"),
        ]);
        let start = single(&[
            ("month", "01"),
            ("literal", "/"),
            ("day", "3"),
            ("literal", "/"),
            ("year", "2019"),
        ]);
        let end = single(&[
            ("month", "03"),
            ("literal", "/"),
            ("day", "4"),
            ("literal", "/"),
            ("year", "2019"),
        ]);
        let collapsed = collapse_shared(parts, &start, &end);
        assert_eq!(
            sources(&collapsed),
            [
                "startRange",
                "startRange",
                "startRange",
                "startRange",
                "startRange",
                "shared",
                "endRange",
                "endRange",
                "endRange",
                "endRange",
                "endRange",
            ]
        );
    }
}
