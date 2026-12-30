//! The five ISO-calendar `Plain*` types — phase B of `docs/m13-plan.md`.
//!
//! `Temporal.PlainDate`, `PlainTime`, `PlainDateTime`, `PlainYearMonth` and
//! `PlainMonthDay` are the same shape: a calendar (all but `PlainTime`) plus a set of ISO
//! fields. This module wraps each one so the binding layer never names a `temporal_rs` type,
//! and so the *calendar* rules — which field is calendar-visible, what `monthCode` is, what
//! `era` means — stay on this side of the boundary.
//!
//! # Two calendar parsers, deliberately
//!
//! The constructors take a **calendar identifier** (`"iso8601"`, and case-insensitively
//! `"iSo8601"`) and nothing else: the reference answers `RangeError: invalid calendar ID`
//! for `"2020-01-01"` and `"1111-11-11"`. A property bag's `calendar` field, and a string's
//! `[u-ca=…]` annotation, take the *broader* grammar, where an ISO date string is an
//! ISO-calendar annotation (`PlainDate/from/argument-propertybag-calendar-iso-string.js` lists
//! eight spellings). [`calendar_id`] and [`calendar_like`] are those two parsers, and the
//! difference is observable in four directories.
//!
//! # The ISO fields are the slot, the calendar fields are derived
//!
//! Every wrapper keeps a [`IsoFields`] plus a calendar identifier, and rebuilds the
//! `temporal_rs` value on demand. That is not laziness: `year`/`month`/`day` are
//! *calendar*-visible, so they cannot be stored, and the ISO fields are what `from` a
//! `PlainDateTime` and `equals` compare. Rebuilding costs four integers of arithmetic.

use core::cmp::Ordering;
use core::str::FromStr;

use temporal_rs::options::{DisplayCalendar, Overflow};

use super::error::{IntoOurResult, TemporalError};
use super::now::IsoFields;
use super::types::{
    Calendar, CalendarFields, DifferenceSettings, MonthCode, PartialDate, PartialDateTime,
    PartialTime, PartialYearMonth, YearMonthCalendarFields,
};

/// The ISO date a UTC epoch-nanosecond instant falls on.
///
/// The `temporal_rs` getters are **calendar** getters — `PlainDate::year()` on
/// `2050-01-01[u-ca=buddhist]` is `2593` — so they cannot be used to fill the ISO-field slot.
/// `epoch_ns_for_utc` is the ISO date as an instant, and turning it back into a civil triple is
/// the only way across; `civil_from_days` is Howard Hinnant's algorithm, the same one
/// `Temporal.Now` uses in the other direction.
fn iso_date_of(epoch_ns: i128) -> (i32, u8, u8) {
    let days = (epoch_ns.div_euclid(86_400_000_000_000)) as i64;
    let (year, month, day) = civil_from_days(days);
    #[allow(clippy::cast_possible_truncation)]
    (
        year as i32,
        u8::try_from(month).unwrap_or(1),
        u8::try_from(day).unwrap_or(1),
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 → a proleptic Gregorian triple.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// A calendar identifier, as a constructor argument spells one.
///
/// Case-insensitive (`"iSo8601"` is accepted) but nothing else: an ISO **date** string is not
/// an identifier, so `"2020-01-01"` and `"1111-11-11"` are `RangeError`s even though they
/// parse as dates. `Calendar::try_from_utf8` is that grammar; `Calendar::from_str` is the
/// permissive one behind [`calendar_like`].
///
/// # Errors
///
/// `RangeError` for anything that is not a known calendar identifier.
pub fn calendar_id(text: &str) -> Result<Calendar, TemporalError> {
    reject_intl_only_alias(text)?;
    Calendar::try_from_utf8(text.as_bytes()).ours()
}

/// `"islamic"` is an `Intl.DateTimeFormat` **fallback alias** — `islamic-civil` spelled short —
/// and `Temporal` does not accept it (`PlainDate/from/islamic.js`: "fallback for calendar ID
/// 'islamic' only supported in Intl.DateTimeFormat constructor, not Temporal").
///
/// `temporal_rs`'s parser resolves it to `islamic-civil` the way ICU does, so the refusal has
/// to happen here, before the parse.
///
/// # Errors
///
/// `RangeError` for that one spelling.
fn reject_intl_only_alias(text: &str) -> Result<(), TemporalError> {
    if text.eq_ignore_ascii_case("islamic") {
        return Err(TemporalError::range_error("invalid calendar ID"));
    }
    Ok(())
}

/// Refuse a `[u-ca=islamic]` annotation in an IXDTF string before `temporal_rs` parses it.
///
/// The string path (`PlainDate.from(string)`, `ZonedDateTime.from(string)`) goes straight to
/// `temporal_rs`'s parser, which silently rewrites the alias; the property-bag path reaches
/// [`calendar_like`] and is refused there. This covers the string path.
///
/// # Errors
///
/// `RangeError` for an `islamic` calendar annotation.
pub(crate) fn reject_intl_only_annotation(text: &str) -> Result<(), TemporalError> {
    for part in text.split('[').skip(1) {
        let Some(annotation) = part.split(']').next() else {
            continue;
        };
        let mut fields = annotation.split('=');
        let (Some(key), Some(value)) = (fields.next(), fields.next()) else {
            continue;
        };
        if key.eq_ignore_ascii_case("u-ca") {
            reject_intl_only_alias(value)?;
        }
    }
    Ok(())
}

/// Whether a `temporal_rs` parse error is `ixdtf`'s "time is ambiguous with a date"
/// rejection (`ParseError::AmbiguousTimeMonthDay` / `AmbiguousTimeYearMonth`).
///
/// `temporal_rs` flattens the ixdtf error into a static message, so the message text is the
/// only handle on it. The two spellings are pinned by a test beside [`is_ambiguous_date_spec`].
pub(crate) fn is_time_ambiguity(error: TemporalError) -> bool {
    let message = error.message();
    message == "Time is ambiguous with MonthDay" || message == "Time is ambiguous with YearMonth"
}

/// Whether `text` really is a `DateSpecMonthDay` or a `DateSpecYearMonth` string.
///
/// This is the second opinion on `ixdtf`'s ambiguity check, which rejects a PlainTime string
/// whenever `parse_month_day` / `parse_year_month` succeed on it. That check accepts a `00`
/// month or day and does not require the whole string to be consumed, so `"1200"`,
/// `"120000"` and `"2020-0101"` were refused as dates when the grammar says they are times
/// (`TemporalHelpers.ISO.plainTimeStringsUnambiguous`).
///
/// The time designator `T` is not part of these grammars and only a date-like prefix is
/// inspected: annotations (`[UTC]`, `[u-ca=…]`, `[-12:00]`) do not disambiguate either way,
/// as `plainTimeStringsAmbiguous` asserts.
pub(crate) fn is_ambiguous_date_spec(text: &str) -> bool {
    let date = text.split('[').next().unwrap_or(text);

    // `YearMonth`: `YYYY-MM`, `YYYYMM`, and the signed extended-year spellings, which need
    // six year digits. Only the whole dashed/unprefixed remainder counts, so a trailing
    // digit run (`"2020-0101"`) is not a YearMonth.
    let (year_digits, tail) = match date.as_bytes().first() {
        Some(b'+' | b'-') => (6, &date[1..]),
        _ => (4, date),
    };
    if tail.len() >= year_digits + 2
        && tail.as_bytes()[..year_digits]
            .iter()
            .all(u8::is_ascii_digit)
    {
        let month_text = tail[year_digits..]
            .strip_prefix('-')
            .unwrap_or(&tail[year_digits..]);
        if month_text.len() == 2
            && month_text.bytes().all(|byte| byte.is_ascii_digit())
            && let Ok(month) = month_text.parse::<u8>()
        {
            return (1..=12).contains(&month);
        }
    }

    // `MonthDay`: `MMDD`, `MM-DD`, `--MMDD`, `--MM-DD`.
    let digits = date.trim_start_matches('-');
    let (month, day) = match digits.len() {
        4 => (&digits[..2], &digits[2..]),
        5 if digits.as_bytes()[2] == b'-' => (&digits[..2], &digits[3..]),
        _ => return false,
    };
    if date.len() != digits.len() && date.len() != digits.len() + 2 {
        return false;
    }
    let (Ok(month), Ok(day)) = (month.parse::<u8>(), day.parse::<u8>()) else {
        return false;
    };
    // The longest a month-day may be, with February allowing the 29th.
    let longest = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => return false,
    };
    (1..=longest).contains(&day)
}

/// A calendar, from anything the *property bag* or an annotation accepts: an identifier, or an
/// ISO date/time/year-month/month-day string whose calendar annotation (or absence) names it.
///
/// # Errors
///
/// `RangeError` when neither grammar accepts the text.
pub fn calendar_like(text: &str) -> Result<Calendar, TemporalError> {
    reject_intl_only_alias(text)?;
    reject_intl_only_annotation(text)?;
    Calendar::from_str(text).ours()
}

/// `GetTemporalCalendarSlotValueWithISODefault` for the property-bag path: absent stays ISO.
///
/// The conversion is `ToString`-shaped but the *type* is checked first — a `Symbol`, a
/// `BigInt`, a number or a plain object is a `TypeError` rather than a stringified calendar
/// name, which is what `argument-propertybag-calendar-wrong-type.js` asserts for ten values.
///
/// # Errors
///
/// `TypeError` for a non-string, `RangeError` for a string that is not a calendar.
pub fn calendar_from_text(text: &str) -> Result<Calendar, TemporalError> {
    calendar_like(text)
}

/// The calendar field record a property bag resolves to, with `era`/`eraYear` parsed.
///
/// `era` is a calendar identity rather than free text, and the type it has to be parsed into
/// is `temporal_rs`'s — which is why this conversion lives here and not in the binding layer:
/// `{era: "bogus", eraYear: 1}` on the Gregorian calendar is a `RangeError` from the calendar
/// and not from us.
///
/// # Errors
///
/// `RangeError` for a malformed era identifier.
#[allow(clippy::too_many_arguments)]
pub fn calendar_fields(
    year: Option<i32>,
    month: Option<u8>,
    month_code: Option<MonthCode>,
    day: Option<u8>,
    era: Option<&str>,
    era_year: Option<i32>,
) -> Result<CalendarFields, TemporalError> {
    let era = match era {
        None => None,
        Some(text) => Some(
            text.parse()
                .map_err(|_| TemporalError::range_error("invalid era"))?,
        ),
    };
    Ok(CalendarFields {
        year,
        month,
        month_code,
        day,
        era,
        era_year,
    })
}

/// `RegulateISODate`/`RegulateTime` overflow, as a `Temporal` option value.
///
/// # Errors
///
/// `RangeError` for anything but `"constrain"` and `"reject"`.
pub fn parse_overflow(text: &str) -> Result<Overflow, TemporalError> {
    match text {
        "constrain" => Ok(Overflow::Constrain),
        "reject" => Ok(Overflow::Reject),
        _ => Err(TemporalError::range_error("invalid overflow")),
    }
}

/// `calendarName`, the one `toString` option every `Plain*` type reads first.
///
/// The four values map onto `temporal_rs`'s `DisplayCalendar`; `"auto"` prints the annotation
/// only when the calendar is not ISO, which is what makes `toString()` bare for ISO values and
/// `toString({calendarName: "always"})` annotated.
///
/// # Errors
///
/// `RangeError` for anything else — `calendarname-invalid-string.js` lists the near misses.
pub fn parse_display_calendar(text: &str) -> Result<DisplayCalendar, TemporalError> {
    match text {
        "auto" => Ok(DisplayCalendar::Auto),
        "always" => Ok(DisplayCalendar::Always),
        "never" => Ok(DisplayCalendar::Never),
        "critical" => Ok(DisplayCalendar::Critical),
        _ => Err(TemporalError::range_error("invalid calendarName")),
    }
}

/// `ToString` of a truncated integral Number into the `u8`/`u16` a clock field needs.
///
/// The binding layer has already done `ToNumber` and the integral check; what is left is the
/// range check, which is `RangeError` (not a clamp) because `new Temporal.PlainTime(24)` must
/// throw.
fn narrow_u8(value: i64, max: i64) -> Result<u8, TemporalError> {
    if !(0..=max).contains(&value) {
        return Err(TemporalError::range_error("time field out of range"));
    }
    Ok(value as u8)
}

fn narrow_u16(value: i64, max: i64) -> Result<u16, TemporalError> {
    if !(0..=max).contains(&value) {
        return Err(TemporalError::range_error("time field out of range"));
    }
    Ok(value as u16)
}

/// The six clock fields, as the binding layer's already-converted integers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimeFields {
    /// Hour, 0–23.
    pub hour: i64,
    /// Minute, 0–59.
    pub minute: i64,
    /// Second, 0–59.
    pub second: i64,
    /// Millisecond, 0–999.
    pub millisecond: i64,
    /// Microsecond, 0–999.
    pub microsecond: i64,
    /// Nanosecond, 0–999.
    pub nanosecond: i64,
}

impl TimeFields {
    /// Reject every field outside its range, which is what the constructors do.
    fn checked(self) -> Result<PartialTime, TemporalError> {
        Ok(PartialTime {
            hour: Some(narrow_u8(self.hour, 23)?),
            minute: Some(narrow_u8(self.minute, 59)?),
            second: Some(narrow_u8(self.second, 59)?),
            millisecond: Some(narrow_u16(self.millisecond, 999)?),
            microsecond: Some(narrow_u16(self.microsecond, 999)?),
            nanosecond: Some(narrow_u16(self.nanosecond, 999)?),
        })
    }

    /// Apply the fields to a `PlainTime`, with the caller's overflow.
    fn to_partial(self) -> PartialTime {
        PartialTime {
            hour: Some(self.hour as u8),
            minute: Some(self.minute as u8),
            second: Some(self.second as u8),
            millisecond: Some(self.millisecond as u16),
            microsecond: Some(self.microsecond as u16),
            nanosecond: Some(self.nanosecond as u16),
        }
    }
}

// ---------------------------------------------------------------------------
// Temporal.PlainDate
// ---------------------------------------------------------------------------

/// `Temporal.PlainDate`: an ISO date and a calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainDate {
    inner: temporal_rs::PlainDate,
}

impl PlainDate {
    /// Wrap an already-built `temporal_rs` date.
    ///
    /// Used by `ZonedDateTime.prototype.toPlainDate`.
    #[must_use]
    pub fn from_rs(inner: temporal_rs::PlainDate) -> Self {
        Self { inner }
    }

    /// `new Temporal.PlainDate(year, month, day[, calendar])`.
    ///
    /// The constructor **rejects** out-of-range fields rather than constraining them: the
    /// reference answers `RangeError` for `new Temporal.PlainDate(2020, 13, 24)`, while
    /// `PlainDate.from({...})`'s default overflow constrains. The two entry points differ on
    /// purpose and `argument-invalid.js` versus `from/overflow-default-constrain.js` pin both.
    ///
    /// # Errors
    ///
    /// `RangeError` for an invalid date or one outside the representable range.
    pub fn new(year: i32, month: i64, day: i64, calendar: Calendar) -> Result<Self, TemporalError> {
        let month = u8::try_from(month)
            .ok()
            .filter(|value| (1..=12).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainDate"))?;
        let day = u8::try_from(day)
            .ok()
            .filter(|value| (1..=31).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainDate"))?;
        temporal_rs::PlainDate::try_new(year, month, day, calendar)
            .map(|inner| Self { inner })
            .map_err(|_| TemporalError::range_error("invalid PlainDate"))
    }

    /// A `PlainDate` from the ISO fields the internal slot holds.
    ///
    /// # Errors
    ///
    /// `RangeError` when the triple is not a date, which a real instance never is.
    pub fn from_iso_fields(fields: IsoFields, calendar: Calendar) -> Result<Self, TemporalError> {
        temporal_rs::PlainDate::try_new(fields.year, fields.month, fields.day, calendar)
            .map(|inner| Self { inner })
            .ours()
    }

    /// A `PlainDate` from ISO fields, **constraining** an impossible day — what
    /// `PlainMonthDay.prototype.toPlainDate({year})` needs: the specification never reads
    /// that call's `overflow` option, so `{year: 2023}` on `--02-29` is 2023-02-28.
    ///
    /// # Errors
    ///
    /// `RangeError` when the month or day is outside the ISO range entirely.
    pub fn from_iso_fields_constrain(
        fields: IsoFields,
        calendar: Calendar,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainDate::new_with_overflow(
            fields.year,
            fields.month,
            fields.day,
            calendar,
            Overflow::Constrain,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `Temporal.PlainDate.from(string)`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the string is not an ISO date (or is one outside the range).
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        reject_intl_only_annotation(text)?;
        temporal_rs::PlainDate::from_str(text)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `CalendarDateFromFields`, the property-bag path.
    ///
    /// # Errors
    ///
    /// `TypeError` when a required field is absent, `RangeError` for an invalid value.
    pub fn from_partial(
        fields: CalendarFields,
        calendar: Calendar,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainDate::from_partial(
            PartialDate {
                calendar_fields: fields,
                calendar,
            },
            overflow,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// The nine ISO fields for the internal slot; a date's clock fields are all zero.
    ///
    /// Read through [`iso_date_of`], because the `temporal_rs` getters answer **calendar**
    /// fields: `PlainDate::year()` on `2050-01-01[u-ca=buddhist]` is `2593`, and putting that
    /// in the slot would apply the era offset again on the way back out.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        let (year, month, day) = iso_date_of(self.inner.epoch_ns_for_utc().0);
        IsoFields {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            microsecond: 0,
            nanosecond: 0,
        }
    }

    /// The ISO year, month and day, as `[i32, u8, u8]` — what `compare` and `equals` need.
    #[must_use]
    pub fn iso_date(&self) -> (i32, u8, u8) {
        iso_date_of(self.inner.epoch_ns_for_utc().0)
    }

    /// The `temporal_rs` value behind this wrapper.
    ///
    /// Public-in-crate: `Duration::total`'s `relativeTo` is the only caller, and it needs the
    /// unwrapped value because `temporal_rs`'s own `RelativeTo` enum stores one.
    pub(crate) fn into_rs(self) -> temporal_rs::PlainDate {
        self.inner
    }

    /// `calendarId`.
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.inner.calendar().identifier()
    }

    /// The calendar itself, for `withCalendar`.
    #[must_use]
    pub fn calendar(&self) -> Calendar {
        self.inner.calendar().clone()
    }

    /// `year` (calendar-visible, so `2020` for ISO but `4` for Japanese).
    #[must_use]
    pub fn year(&self) -> i32 {
        self.inner.year()
    }

    /// `month`.
    #[must_use]
    pub fn month(&self) -> u8 {
        self.inner.month()
    }

    /// `monthCode`.
    #[must_use]
    pub fn month_code(&self) -> MonthCode {
        self.inner.month_code()
    }

    /// `day`.
    #[must_use]
    pub fn day(&self) -> u8 {
        self.inner.day()
    }

    /// `dayOfWeek` — 1 is Monday, 7 is Sunday.
    #[must_use]
    pub fn day_of_week(&self) -> u16 {
        self.inner.day_of_week()
    }

    /// `dayOfYear`.
    #[must_use]
    pub fn day_of_year(&self) -> u16 {
        self.inner.day_of_year()
    }

    /// `weekOfYear`, `undefined` when the calendar has no week numbering.
    #[must_use]
    pub fn week_of_year(&self) -> Option<u8> {
        self.inner.week_of_year()
    }

    /// `yearOfWeek`, `undefined` alongside a missing `weekOfYear`.
    #[must_use]
    pub fn year_of_week(&self) -> Option<i32> {
        self.inner.year_of_week()
    }

    /// `daysInWeek`.
    #[must_use]
    pub fn days_in_week(&self) -> u16 {
        self.inner.days_in_week()
    }

    /// `daysInMonth`.
    #[must_use]
    pub fn days_in_month(&self) -> u16 {
        self.inner.days_in_month()
    }

    /// `daysInYear`.
    #[must_use]
    pub fn days_in_year(&self) -> u16 {
        self.inner.days_in_year()
    }

    /// `monthsInYear`.
    #[must_use]
    pub fn months_in_year(&self) -> u16 {
        self.inner.months_in_year()
    }

    /// `inLeapYear`.
    #[must_use]
    pub fn in_leap_year(&self) -> bool {
        self.inner.in_leap_year()
    }

    /// `era`, `undefined` for the ISO calendar.
    #[must_use]
    pub fn era(&self) -> Option<String> {
        self.inner.era().map(|era| era.to_string())
    }

    /// `eraYear`, `undefined` for the ISO calendar.
    #[must_use]
    pub fn era_year(&self) -> Option<i32> {
        self.inner.era_year()
    }

    /// `Temporal.PlainDate.compare`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> Ordering {
        self.inner.compare_iso(&other.inner)
    }

    /// `equals`: the ISO date **and** the calendar.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    /// `toString`/`toJSON`.
    #[must_use]
    pub fn to_iso_string(&self, display: DisplayCalendar) -> String {
        self.inner.to_ixdtf_string(display)
    }

    /// `withCalendar`.
    #[must_use]
    pub fn with_calendar(&self, calendar: Calendar) -> Self {
        Self {
            inner: self.inner.with_calendar(calendar),
        }
    }

    /// `Temporal.PlainDate.prototype.toPlainYearMonth`: `CalendarYearMonthFromFields` with the
    /// date's own year and month, so the **reference day** is the calendar's default (`1` for
    /// ISO) and not this date's day — `toPlainYearMonth/basic.js` prints it.
    ///
    /// # Errors
    ///
    /// `RangeError` when the calendar cannot build a year-month from these fields.
    pub fn to_plain_year_month(&self) -> Result<PlainYearMonth, TemporalError> {
        self.inner
            .to_plain_year_month()
            .map(|inner| PlainYearMonth { inner })
            .ours()
    }

    /// `Temporal.PlainDate.prototype.toPlainMonthDay`: `CalendarMonthDayFromFields` with a
    /// **fallback date**, so the reference year is the calendar's default (`1972` for ISO)
    /// rather than this date's year.
    ///
    /// # Errors
    ///
    /// `RangeError` when the calendar cannot build a month-day from these fields.
    pub fn to_plain_month_day(&self) -> Result<PlainMonthDay, TemporalError> {
        self.inner
            .to_plain_month_day()
            .map(|inner| PlainMonthDay { inner })
            .ours()
    }

    /// `Temporal.PlainDate.prototype.add` — `CalendarDateAdd`, i.e. add the calendar parts
    /// first and the time parts second (a `Duration`'s time fields move a date by whole days).
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn add(
        &self,
        duration: &super::Duration,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .add(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDate.prototype.subtract`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn subtract(
        &self,
        duration: &super::Duration,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .subtract(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDate.prototype.until`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar or a disallowed unit.
    pub fn until(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .until(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainDate.prototype.since`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar or a disallowed unit.
    pub fn since(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .since(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainDate.prototype.with`: `CalendarMergeFields` of the receiver's own fields
    /// and the bag's, then `CalendarDateFromFields`.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        fields: CalendarFields,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .with(fields, overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDate.prototype.toZonedDateTime`: midnight (or the given time) in a zone.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot resolve the moment.
    pub fn to_zoned_date_time(
        &self,
        time_zone: temporal_rs::TimeZone,
        time: Option<PlainTime>,
    ) -> Result<super::ZonedDateTime, TemporalError> {
        let zoned = self
            .inner
            .to_zoned_date_time(time_zone, time.map(|time| time.inner))
            .ours()?;
        Ok(super::ZonedDateTime::from_rs(zoned))
    }
}

// ---------------------------------------------------------------------------
// Temporal.PlainTime
// ---------------------------------------------------------------------------

/// `Temporal.PlainTime`: a wall-clock time and nothing else — no calendar, no date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlainTime {
    inner: temporal_rs::PlainTime,
}

impl PlainTime {
    /// Wrap an already-built `temporal_rs` time. Used by
    /// `ZonedDateTime.prototype.toPlainTime`.
    #[must_use]
    pub fn from_rs(inner: temporal_rs::PlainTime) -> Self {
        Self { inner }
    }

    /// The unwrapped value, for `ZonedDateTime.prototype.withPlainTime`.
    pub(crate) fn into_rs(self) -> temporal_rs::PlainTime {
        self.inner
    }

    /// `new Temporal.PlainTime([hour, …])`, rejecting out-of-range fields.
    ///
    /// # Errors
    ///
    /// `RangeError` for a field outside its range (`throws-if-time-is-invalid.js`).
    pub fn new(fields: TimeFields) -> Result<Self, TemporalError> {
        let partial = fields.checked()?;
        temporal_rs::PlainTime::from_partial(partial, Some(Overflow::Reject))
            .map(|inner| Self { inner })
            .ours()
    }

    /// A `PlainTime` from the six clock fields of an internal slot.
    ///
    /// # Errors
    ///
    /// `RangeError` when the constellation is not a valid time.
    pub fn from_iso_fields(fields: IsoFields) -> Result<Self, TemporalError> {
        temporal_rs::PlainTime::try_new(
            fields.hour,
            fields.minute,
            fields.second,
            fields.millisecond,
            fields.microsecond,
            fields.nanosecond,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `Temporal.PlainTime.from(string)`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a string that is not a time.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        reject_intl_only_annotation(text)?;
        match temporal_rs::PlainTime::from_str(text) {
            Ok(inner) => Ok(Self { inner }),
            Err(error) => {
                let ours = TemporalError::from(error);
                // `ixdtf`'s ambiguity check over-approximates: it accepts a day of `00`
                // (`"1200"` is not a valid MonthDay) and does not require the YearMonth
                // to consume the whole string (`"2020-0101"` leaves trailing digits).
                // Both are unambiguous times per `temporalHelpers.js`
                // `plainTimeStringsUnambiguous`, so re-decide from the grammar and, when
                // the string is not a real MonthDay/YearMonth, parse it as the time it is
                // (the `T` prefix is what keeps `ixdtf` from re-running that check).
                if !is_time_ambiguity(ours) || is_ambiguous_date_spec(text) {
                    return Err(ours);
                }
                temporal_rs::PlainTime::from_str(&format!("T{text}"))
                    .map(|inner| Self { inner })
                    .ours()
            }
        }
    }

    /// `ToTemporalTimeRecord`: the property-bag path, whose default overflow constrains.
    ///
    /// # Errors
    ///
    /// `TypeError` when every field is absent — `invalid PlainTime` in the reference, and
    /// `plaintime-propertybag-no-time-units.js` asserts it.
    pub fn from_partial(
        fields: TimeFields,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainTime::from_partial(fields.to_partial(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// The nine ISO fields for the slot: 1970-01-01 plus the clock.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        IsoFields {
            year: 1970,
            month: 1,
            day: 1,
            hour: self.inner.hour(),
            minute: self.inner.minute(),
            second: self.inner.second(),
            millisecond: self.inner.millisecond(),
            microsecond: self.inner.microsecond(),
            nanosecond: self.inner.nanosecond(),
        }
    }

    /// `hour`.
    #[must_use]
    pub fn hour(&self) -> u8 {
        self.inner.hour()
    }

    /// `minute`.
    #[must_use]
    pub fn minute(&self) -> u8 {
        self.inner.minute()
    }

    /// `second`.
    #[must_use]
    pub fn second(&self) -> u8 {
        self.inner.second()
    }

    /// `millisecond`.
    #[must_use]
    pub fn millisecond(&self) -> u16 {
        self.inner.millisecond()
    }

    /// `microsecond`.
    #[must_use]
    pub fn microsecond(&self) -> u16 {
        self.inner.microsecond()
    }

    /// `nanosecond`.
    #[must_use]
    pub fn nanosecond(&self) -> u16 {
        self.inner.nanosecond()
    }

    /// `Temporal.PlainTime.compare`, which is a plain lexicographic clock comparison.
    #[must_use]
    pub fn compare(&self, other: &Self) -> Ordering {
        self.inner.cmp(&other.inner)
    }

    /// `equals`.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    /// `toString`/`toJSON`. `PlainTime` has no calendar, so no annotation appears.
    ///
    /// # Errors
    ///
    /// `RangeError` from the rounding options.
    pub fn to_iso_string(
        &self,
        options: temporal_rs::options::ToStringRoundingOptions,
    ) -> Result<String, TemporalError> {
        self.inner.to_ixdtf_string(options).ours()
    }

    /// `Temporal.PlainTime.prototype.add`: the clock plus a duration, wrapped at 24 h.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result is not representable.
    pub fn add(&self, duration: &super::Duration) -> Result<Self, TemporalError> {
        self.inner
            .add(duration.as_rs())
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainTime.prototype.subtract`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result is not representable.
    pub fn subtract(&self, duration: &super::Duration) -> Result<Self, TemporalError> {
        self.inner
            .subtract(duration.as_rs())
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainTime.prototype.until`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a disallowed unit.
    pub fn until(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .until(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainTime.prototype.since`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a disallowed unit.
    pub fn since(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .since(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainTime.prototype.round`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a missing or disallowed unit, or an invalid increment.
    pub fn round(
        &self,
        options: temporal_rs::options::RoundingOptions,
    ) -> Result<Self, TemporalError> {
        self.inner.round(options).map(|inner| Self { inner }).ours()
    }

    /// `Temporal.PlainTime.prototype.with`: `ToTemporalTimeRecord` merged over this clock, so a
    /// partial record is enough.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        time: PartialTime,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .with(time, overflow)
            .map(|inner| Self { inner })
            .ours()
    }
}

// ---------------------------------------------------------------------------
// Temporal.PlainDateTime
// ---------------------------------------------------------------------------

/// `Temporal.PlainDateTime`: a `PlainDate` and a `PlainTime` in one value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainDateTime {
    inner: temporal_rs::PlainDateTime,
}

impl PlainDateTime {
    /// Wrap an already-built `temporal_rs` date-time. Used by
    /// `ZonedDateTime.prototype.toPlainDateTime`.
    #[must_use]
    pub fn from_rs(inner: temporal_rs::PlainDateTime) -> Self {
        Self { inner }
    }

    /// `new Temporal.PlainDateTime(year, …, nanosecond[, calendar])`, rejecting bad fields.
    ///
    /// # Errors
    ///
    /// `RangeError` for an invalid date or time.
    pub fn new(
        date: (i32, i64, i64),
        time: TimeFields,
        calendar: Calendar,
    ) -> Result<Self, TemporalError> {
        let (year, month, day) = date;
        let month = u8::try_from(month)
            .ok()
            .filter(|value| (1..=12).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainDateTime date"))?;
        let day = u8::try_from(day)
            .ok()
            .filter(|value| (1..=31).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainDateTime date"))?;
        let partial = time.checked()?;
        temporal_rs::PlainDateTime::new_with_overflow(
            year,
            month,
            day,
            partial.hour.unwrap_or(0),
            partial.minute.unwrap_or(0),
            partial.second.unwrap_or(0),
            partial.millisecond.unwrap_or(0),
            partial.microsecond.unwrap_or(0),
            partial.nanosecond.unwrap_or(0),
            calendar,
            Overflow::Reject,
        )
        .map(|inner| Self { inner })
        .map_err(|_| TemporalError::range_error("invalid PlainDateTime"))
    }

    /// A `PlainDateTime` from the nine ISO fields of an internal slot.
    ///
    /// # Errors
    ///
    /// `RangeError` when the constellation is not a date-time.
    pub fn from_iso_fields(fields: IsoFields, calendar: Calendar) -> Result<Self, TemporalError> {
        temporal_rs::PlainDateTime::try_new(
            fields.year,
            fields.month,
            fields.day,
            fields.hour,
            fields.minute,
            fields.second,
            fields.millisecond,
            fields.microsecond,
            fields.nanosecond,
            calendar,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `Temporal.PlainDateTime.from(string)`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a string that is not an ISO date-time.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        reject_intl_only_annotation(text)?;
        temporal_rs::PlainDateTime::from_str(text)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `InterpretTemporalDateTimeFields`, the property-bag path.
    ///
    /// # Errors
    ///
    /// `TypeError` when a required field is absent, `RangeError` for an invalid value.
    pub fn from_partial(
        fields: CalendarFields,
        time: TimeFields,
        calendar: Calendar,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainDateTime::from_partial(
            PartialDateTime {
                fields: super::types::DateTimeFields {
                    calendar_fields: fields,
                    time: time.to_partial(),
                },
                calendar,
            },
            overflow,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// The nine ISO fields for the slot.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        let (year, month, day) = iso_date_of(self.inner.epoch_ns_for_utc().0);
        IsoFields {
            year,
            month,
            day,
            hour: self.inner.hour(),
            minute: self.inner.minute(),
            second: self.inner.second(),
            millisecond: self.inner.millisecond(),
            microsecond: self.inner.microsecond(),
            nanosecond: self.inner.nanosecond(),
        }
    }

    /// `calendarId`.
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.inner.calendar().identifier()
    }

    /// The calendar, for `withCalendar` and `toPlainDate`.
    #[must_use]
    pub fn calendar(&self) -> Calendar {
        self.inner.calendar().clone()
    }

    /// `year`.
    #[must_use]
    pub fn year(&self) -> i32 {
        self.inner.year()
    }

    /// `month`.
    #[must_use]
    pub fn month(&self) -> u8 {
        self.inner.month()
    }

    /// `monthCode`.
    #[must_use]
    pub fn month_code(&self) -> MonthCode {
        self.inner.month_code()
    }

    /// `day`.
    #[must_use]
    pub fn day(&self) -> u8 {
        self.inner.day()
    }

    /// `hour`.
    #[must_use]
    pub fn hour(&self) -> u8 {
        self.inner.hour()
    }

    /// `minute`.
    #[must_use]
    pub fn minute(&self) -> u8 {
        self.inner.minute()
    }

    /// `second`.
    #[must_use]
    pub fn second(&self) -> u8 {
        self.inner.second()
    }

    /// `millisecond`.
    #[must_use]
    pub fn millisecond(&self) -> u16 {
        self.inner.millisecond()
    }

    /// `microsecond`.
    #[must_use]
    pub fn microsecond(&self) -> u16 {
        self.inner.microsecond()
    }

    /// `nanosecond`.
    #[must_use]
    pub fn nanosecond(&self) -> u16 {
        self.inner.nanosecond()
    }

    /// `dayOfWeek`.
    #[must_use]
    pub fn day_of_week(&self) -> u16 {
        self.inner.day_of_week()
    }

    /// `dayOfYear`.
    #[must_use]
    pub fn day_of_year(&self) -> u16 {
        self.inner.day_of_year()
    }

    /// `weekOfYear`.
    #[must_use]
    pub fn week_of_year(&self) -> Option<u8> {
        self.inner.week_of_year()
    }

    /// `yearOfWeek`.
    #[must_use]
    pub fn year_of_week(&self) -> Option<i32> {
        self.inner.year_of_week()
    }

    /// `daysInWeek`.
    #[must_use]
    pub fn days_in_week(&self) -> u16 {
        self.inner.days_in_week()
    }

    /// `daysInMonth`.
    #[must_use]
    pub fn days_in_month(&self) -> u16 {
        self.inner.days_in_month()
    }

    /// `daysInYear`.
    #[must_use]
    pub fn days_in_year(&self) -> u16 {
        self.inner.days_in_year()
    }

    /// `monthsInYear`.
    #[must_use]
    pub fn months_in_year(&self) -> u16 {
        self.inner.months_in_year()
    }

    /// `inLeapYear`.
    #[must_use]
    pub fn in_leap_year(&self) -> bool {
        self.inner.in_leap_year()
    }

    /// `era`.
    #[must_use]
    pub fn era(&self) -> Option<String> {
        self.inner.era().map(|era| era.to_string())
    }

    /// `eraYear`.
    #[must_use]
    pub fn era_year(&self) -> Option<i32> {
        self.inner.era_year()
    }

    /// `Temporal.PlainDateTime.compare`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> Ordering {
        self.inner.compare_iso(&other.inner)
    }

    /// `equals`.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    /// `toString`/`toJSON`.
    ///
    /// # Errors
    ///
    /// `RangeError` from the rounding options or an out-of-range result.
    pub fn to_iso_string(
        &self,
        options: temporal_rs::options::ToStringRoundingOptions,
        display: DisplayCalendar,
    ) -> Result<String, TemporalError> {
        self.inner.to_ixdtf_string(options, display).ours()
    }

    /// `withCalendar`.
    #[must_use]
    pub fn with_calendar(&self, calendar: Calendar) -> Self {
        Self {
            inner: self.inner.with_calendar(calendar),
        }
    }

    /// `Temporal.PlainDateTime.prototype.add`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn add(
        &self,
        duration: &super::Duration,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .add(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDateTime.prototype.subtract`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn subtract(
        &self,
        duration: &super::Duration,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .subtract(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDateTime.prototype.until`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar or a disallowed unit.
    pub fn until(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .until(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainDateTime.prototype.since`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar or a disallowed unit.
    pub fn since(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .since(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainDateTime.prototype.round`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a missing or disallowed unit, or an invalid increment.
    pub fn round(
        &self,
        options: temporal_rs::options::RoundingOptions,
    ) -> Result<Self, TemporalError> {
        self.inner.round(options).map(|inner| Self { inner }).ours()
    }

    /// `Temporal.PlainDateTime.prototype.with`: date fields and clock fields merged over this
    /// value's own.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        fields: CalendarFields,
        time: PartialTime,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        let date_time = super::types::DateTimeFields {
            calendar_fields: fields,
            time,
        };
        self.inner
            .with(date_time, overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainDateTime.prototype.toZonedDateTime`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot resolve the moment.
    pub fn to_zoned_date_time(
        &self,
        time_zone: temporal_rs::TimeZone,
        disambiguation: temporal_rs::options::Disambiguation,
    ) -> Result<super::ZonedDateTime, TemporalError> {
        let zoned = self
            .inner
            .to_zoned_date_time(time_zone, disambiguation)
            .ours()?;
        Ok(super::ZonedDateTime::from_rs(zoned))
    }
}
// ---------------------------------------------------------------------------

/// `Temporal.PlainYearMonth`: a year and a month, plus a **reference day** that is part of the
/// value (it is what a `PlainYearMonth` prints with `calendarName: "always"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainYearMonth {
    inner: temporal_rs::PlainYearMonth,
}

impl PlainYearMonth {
    /// `new Temporal.PlainYearMonth(year, month[, calendar[, referenceDay]])`.
    ///
    /// # Errors
    ///
    /// `RangeError` for an invalid year-month.
    pub fn new(
        year: i32,
        month: i64,
        calendar: Calendar,
        reference_day: Option<i64>,
    ) -> Result<Self, TemporalError> {
        let month = u8::try_from(month)
            .ok()
            .filter(|value| (1..=12).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainYearMonth"))?;
        let reference_day = match reference_day {
            None => None,
            Some(day) => Some(
                u8::try_from(day)
                    .ok()
                    .filter(|value| (1..=31).contains(value))
                    .ok_or_else(|| TemporalError::range_error("invalid PlainYearMonth"))?,
            ),
        };
        temporal_rs::PlainYearMonth::try_new(year, month, reference_day, calendar)
            .map(|inner| Self { inner })
            .map_err(|_| TemporalError::range_error("invalid PlainYearMonth"))
    }

    /// A `PlainYearMonth` from the slot's ISO fields: year, month and the reference day.
    ///
    /// # Errors
    ///
    /// `RangeError` when the triple is not a year-month.
    pub fn from_iso_fields(fields: IsoFields, calendar: Calendar) -> Result<Self, TemporalError> {
        temporal_rs::PlainYearMonth::new_with_overflow(
            fields.year,
            fields.month,
            Some(fields.day),
            calendar,
            Overflow::Reject,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `Temporal.PlainYearMonth.from(string)`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a string that is not a year-month.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        reject_intl_only_annotation(text)?;
        temporal_rs::PlainYearMonth::from_str(text)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `CalendarYearMonthFromFields`, the property-bag path.
    ///
    /// # Errors
    ///
    /// `TypeError` when a required field is absent, `RangeError` for an invalid value.
    pub fn from_partial(
        fields: super::types::YearMonthCalendarFields,
        calendar: Calendar,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainYearMonth::from_partial(
            PartialYearMonth {
                calendar_fields: fields,
                calendar,
            },
            overflow,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// The slot's ISO fields: the year, the month, and the reference **day** in `day`.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        let (year, month, day) = iso_date_of(self.inner.epoch_ns_for_utc().0);
        IsoFields {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            microsecond: 0,
            nanosecond: 0,
        }
    }

    /// `calendarId`.
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.inner.calendar_id()
    }

    /// The calendar.
    #[must_use]
    pub fn calendar(&self) -> Calendar {
        self.inner.calendar().clone()
    }

    /// `year`.
    #[must_use]
    pub fn year(&self) -> i32 {
        self.inner.year()
    }

    /// `month`.
    #[must_use]
    pub fn month(&self) -> u8 {
        self.inner.month()
    }

    /// `monthCode`.
    #[must_use]
    pub fn month_code(&self) -> MonthCode {
        self.inner.month_code()
    }

    /// `daysInMonth`.
    #[must_use]
    pub fn days_in_month(&self) -> u16 {
        self.inner.days_in_month()
    }

    /// `daysInYear`.
    #[must_use]
    pub fn days_in_year(&self) -> u16 {
        self.inner.days_in_year()
    }

    /// `monthsInYear`.
    #[must_use]
    pub fn months_in_year(&self) -> u16 {
        self.inner.months_in_year()
    }

    /// `inLeapYear`.
    #[must_use]
    pub fn in_leap_year(&self) -> bool {
        self.inner.in_leap_year()
    }

    /// `era`.
    #[must_use]
    pub fn era(&self) -> Option<String> {
        self.inner.era().map(|era| era.to_string())
    }

    /// `eraYear`.
    #[must_use]
    pub fn era_year(&self) -> Option<i32> {
        self.inner.era_year()
    }

    /// `Temporal.PlainYearMonth.compare`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> Ordering {
        self.inner.compare_iso(&other.inner)
    }

    /// `equals`.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    /// `toString`/`toJSON`.
    #[must_use]
    pub fn to_iso_string(&self, display: DisplayCalendar) -> String {
        self.inner.to_ixdtf_string(display)
    }

    /// `Temporal.PlainYearMonth.prototype.add`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn add(
        &self,
        duration: &super::Duration,
        overflow: Overflow,
    ) -> Result<Self, TemporalError> {
        self.inner
            .add(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainYearMonth.prototype.subtract`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result leaves the representable range.
    pub fn subtract(
        &self,
        duration: &super::Duration,
        overflow: Overflow,
    ) -> Result<Self, TemporalError> {
        self.inner
            .subtract(duration.as_rs(), overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.PlainYearMonth.prototype.until`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar, or for `week`/`day`.
    pub fn until(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .until(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainYearMonth.prototype.since`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a mismatched calendar, or for `week`/`day`.
    pub fn since(
        &self,
        other: &Self,
        settings: DifferenceSettings,
    ) -> Result<super::Duration, TemporalError> {
        self.inner
            .since(&other.inner, settings)
            .map(super::Duration::from_rs)
            .ours()
    }

    /// `Temporal.PlainYearMonth.prototype.with`.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        fields: YearMonthCalendarFields,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .with(fields, overflow)
            .map(|inner| Self { inner })
            .ours()
    }
}

// ---------------------------------------------------------------------------
// Temporal.PlainMonthDay
// ---------------------------------------------------------------------------

/// `Temporal.PlainMonthDay`: a month and a day, plus a **reference year** that is part of the
/// value (`1972` when the input did not name one, because 1972 is the first ISO leap year
/// after the epoch and so can represent every month-day including `02-29`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainMonthDay {
    inner: temporal_rs::PlainMonthDay,
}

impl PlainMonthDay {
    /// `new Temporal.PlainMonthDay(month, day[, calendar[, referenceYear]])`.
    ///
    /// # Errors
    ///
    /// `RangeError` for an invalid month-day.
    pub fn new(
        month: i64,
        day: i64,
        calendar: Calendar,
        reference_year: Option<i32>,
    ) -> Result<Self, TemporalError> {
        let month = u8::try_from(month)
            .ok()
            .filter(|value| (1..=12).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainMonthDay"))?;
        let day = u8::try_from(day)
            .ok()
            .filter(|value| (1..=31).contains(value))
            .ok_or_else(|| TemporalError::range_error("invalid PlainMonthDay"))?;
        temporal_rs::PlainMonthDay::new_with_overflow(
            month,
            day,
            calendar,
            Overflow::Reject,
            reference_year,
        )
        .map(|inner| Self { inner })
        .map_err(|_| TemporalError::range_error("invalid PlainMonthDay"))
    }

    /// A `PlainMonthDay` from the slot's ISO fields: the reference **year** in `year`, then
    /// the month and day.
    ///
    /// # Errors
    ///
    /// `RangeError` when the triple is not a month-day.
    pub fn from_iso_fields(fields: IsoFields, calendar: Calendar) -> Result<Self, TemporalError> {
        temporal_rs::PlainMonthDay::new_with_overflow(
            fields.month,
            fields.day,
            calendar,
            Overflow::Reject,
            Some(fields.year),
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `Temporal.PlainMonthDay.from(string)`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a string that is not a month-day.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        reject_intl_only_annotation(text)?;
        temporal_rs::PlainMonthDay::from_str(text)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `CalendarMonthDayFromFields`, the property-bag path.
    ///
    /// # Errors
    ///
    /// `TypeError` when a required field is absent, `RangeError` for an invalid value.
    pub fn from_partial(
        fields: CalendarFields,
        calendar: Calendar,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        temporal_rs::PlainMonthDay::from_partial(
            PartialDate {
                calendar_fields: fields,
                calendar,
            },
            overflow,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// The slot's ISO fields: the reference **year** in `year`, then the month and day.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        let (year, month, day) = iso_date_of(self.inner.epoch_ns_for_utc().0);
        IsoFields {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            microsecond: 0,
            nanosecond: 0,
        }
    }

    /// `calendarId`.
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.inner.calendar_id()
    }

    /// The calendar.
    #[must_use]
    pub fn calendar(&self) -> Calendar {
        self.inner.calendar().clone()
    }

    /// `monthCode`.
    #[must_use]
    pub fn month_code(&self) -> MonthCode {
        self.inner.month_code()
    }

    /// `day`.
    #[must_use]
    pub fn day(&self) -> u8 {
        self.inner.day()
    }

    /// `equals`.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner == other.inner
    }

    /// `toString`/`toJSON`.
    #[must_use]
    pub fn to_iso_string(&self, display: DisplayCalendar) -> String {
        self.inner.to_ixdtf_string(display)
    }

    /// `Temporal.PlainMonthDay.prototype.with`: the bag's month/month-code/day merged over this
    /// month-day's own, and the reference year deliberately **not** merged — `with({month: 12})`
    /// keeps `M01`'s day and takes 1972 as the new reference year.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        fields: CalendarFields,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .with(fields, overflow)
            .map(|inner| Self { inner })
            .ours()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_rejects_where_from_constrains() {
        // The two entry points differ on purpose; if `new` ever started constraining, the
        // `argument-invalid.js` cases in five directories would go green for the wrong reason.
        assert!(PlainDate::new(2020, 13, 24, Calendar::ISO).is_err());
        let constrained = PlainDate::from_partial(
            CalendarFields {
                year: Some(2020),
                month: Some(13),
                day: Some(24),
                ..CalendarFields::new()
            },
            Calendar::ISO,
            None,
        )
        .expect("overflow defaults to constrain");
        assert_eq!((constrained.year(), constrained.month()), (2020, 12));
    }

    #[test]
    fn month_code_and_iso_fields_agree() {
        let date = PlainDate::from_str("2021-07-15").unwrap();
        assert_eq!(date.month_code().as_str(), "M07");
        assert_eq!(
            date.iso_fields(),
            IsoFields {
                year: 2021,
                month: 7,
                day: 15,
                ..date.iso_fields()
            }
        );
    }

    #[test]
    fn constructor_calendar_is_an_identifier_not_a_date() {
        // `iSo8601` is an identifier (case-insensitive); `"2020-01-01"` is *not*, even though
        // the property-bag grammar accepts it as an ISO-calendar annotation.
        assert!(calendar_id("iSo8601").is_ok());
        assert!(calendar_id("2020-01-01").is_err());
        assert!(calendar_like("2020-01-01").is_ok());
    }

    #[test]
    fn islamic_alias_is_refused_on_every_string_path() {
        // `islamic` is an Intl fallback alias: the property-bag path refuses it in
        // `calendar_like`, and each IXDTF string parser has to refuse it too rather than
        // letting `temporal_rs` rewrite it to `islamic-civil`.
        assert!(calendar_id("islamic").is_err());
        assert!(calendar_id("ISLAMIC").is_err());
        assert!(calendar_like("2020-01-01[u-ca=islamic]").is_err());
        let annotated = "2020-01-01T00:00:00[u-ca=islamic]";
        assert!(PlainDate::from_str("2020-01-01[u-ca=islamic]").is_err());
        assert!(PlainDateTime::from_str(annotated).is_err());
        assert!(PlainTime::from_str("00:00:00[u-ca=islamic]").is_err());
        assert!(PlainYearMonth::from_str("2020-01[u-ca=islamic]").is_err());
        assert!(PlainMonthDay::from_str("01-01[u-ca=islamic]").is_err());
        assert!(crate::temporal::Instant::from_str("2020-01-01T00:00:00Z[u-ca=islamic]").is_err());
        assert!(
            crate::temporal::ZonedDateTime::from_str(
                "2020-01-01T00:00:00Z[UTC][u-ca=islamic]",
                temporal_rs::options::Disambiguation::Compatible,
                temporal_rs::options::OffsetDisambiguation::Reject,
            )
            .is_err()
        );
        assert!(super::super::relative_to_from_str("2020-01-01[u-ca=islamic]").is_err());
        // The sibling spellings stay accepted.
        assert!(PlainDate::from_str("2020-01-01[u-ca=islamic-civil]").is_ok());
        assert!(PlainDate::from_str("2020-01-01[u-ca=gregory]").is_ok());
    }

    #[test]
    fn month_day_keeps_its_reference_year() {
        let leap = PlainMonthDay::from_str("02-29").unwrap();
        assert_eq!(
            leap.iso_fields().year,
            1972,
            "1972 is the default reference year"
        );
        let explicit = PlainMonthDay::new(2, 29, Calendar::ISO, Some(2000)).unwrap();
        assert_eq!(explicit.iso_fields().year, 2000);
    }

    #[test]
    fn plain_time_ambiguity_is_decided_by_the_date_grammar() {
        // `ixdtf` rejects a PlainTime string whenever it *also* parses as a MonthDay or a
        // YearMonth, and its two probes are looser than the grammar: a `00` day made `"1200"`
        // ambiguous, and a partial YearMonth made `"2020-0101"` ambiguous.
        // `plainTimeStringsUnambiguous` in `temporalHelpers.js` is the list.
        for text in [
            "1200",
            "120000",
            "2020-0101",
            "0000",
            "00-00",
            "000000",
            "0000-00",
            "1314",
            "13-14",
            "1232",
            "0230",
            "0631",
            "2021-13",
            "202113",
            "1200[UTC]",
            "2020-0101[u-ca=iso8601]",
        ] {
            assert!(
                PlainTime::from_str(text).is_ok(),
                "{text:?} is unambiguous and must parse as a time"
            );
        }
        // The ones that really are MonthDays / YearMonths stay refused.
        for text in [
            "1214",
            "0229",
            "1130",
            "12-14",
            "12-14[-14:00]",
            "2021-12",
            "2021-12[-12:00]",
            "202112",
            "202112[UTC]",
            "1214[u-ca=iso8601]",
        ] {
            let error = PlainTime::from_str(text).expect_err(text);
            assert!(
                is_time_ambiguity(error),
                "{text:?} is ambiguous and must be refused"
            );
        }
    }

    #[test]
    fn year_month_keeps_its_reference_day() {
        let plain = PlainYearMonth::new(2000, 5, Calendar::ISO, None).unwrap();
        assert_eq!(plain.iso_fields().day, 1, "the default reference day is 1");
        let explicit = PlainYearMonth::new(2000, 5, Calendar::ISO, Some(7)).unwrap();
        assert_eq!(explicit.iso_fields().day, 7);
        assert_eq!(
            explicit.to_iso_string(DisplayCalendar::Always),
            "2000-05-07[u-ca=iso8601]"
        );
    }
}
