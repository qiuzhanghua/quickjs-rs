//! `Temporal.ZonedDateTime` — phase D of `docs/m13-plan.md`.
//!
//! The type is the one `Temporal` value that carries all three of a moment, a wall clock and
//! a calendar: `[[EpochNanoseconds]]`, `[[TimeZone]]` and `[[Calendar]]`. Everything here is
//! a thin translation of `temporal_rs::ZonedDateTime`, for the same reason
//! [`super::plain`] is: the engine must not name a third-party type, and an upgrade that
//! renames a method should break this file rather than a dozen call sites.
//!
//! # The three entry points differ on purpose
//!
//! - [`ZonedDateTime::new`] is the constructor: it takes an already-valid epoch and does
//!   **not** look at a clock or an offset.
//! - [`ZonedDateTime::from_str`] is `from(string)`'s parse, which carries an offset and a
//!   bracketed zone in the same text.
//! - [`ZonedDateTime::from_partial`] is `from(property bag)`: the date and time fields are
//!   interpreted *in* the zone, which is where `disambiguation` and `offset` actually matter.
//!
//! `disambiguation`/`offset` are therefore parameters of the last two and not of the first —
//! passing them to `new` would be a signature that promises something the algorithm does not
//! do.

use temporal_rs::fields::ZonedDateTimeFields;
use temporal_rs::options::{
    DifferenceSettings, Disambiguation, DisplayCalendar, DisplayOffset, DisplayTimeZone,
    OffsetDisambiguation, Overflow, RoundingOptions, ToStringRoundingOptions,
};
use temporal_rs::partial::PartialZonedDateTime;
use temporal_rs::provider::TransitionDirection;

use super::error::{IntoOurResult, TemporalError};
use super::now::{IsoFields, ZonedFields};

/// The US backward-compatibility zone names that tzdata 2026d made separate zones again
/// while `timezone_provider`'s 2025c identifier table still lists them as links.
///
/// Two names from this list are only the same zone when they are the *same*
/// name; see [`ZonedDateTime::equals`].
const SPLIT_LEGACY_ZONES: [&str; 4] = ["EST5EDT", "CST6CDT", "MST7MDT", "PST8PDT"];

/// `Temporal.ZonedDateTime`: an exact instant, the zone it is read in, and a calendar.
#[derive(Debug, Clone)]
pub struct ZonedDateTime {
    inner: temporal_rs::ZonedDateTime,
}

/// The three groups of fields a `ZonedDateTime` bag carries: the calendar fields, the
/// clock, and the optional offset.
///
/// `temporal_rs`'s `ZonedDateTimeFields` is that shape already, but naming it here keeps
/// `temporal_rs::fields` out of the engine's imports — the binding layer builds this from a
/// property bag and hands it back.
#[derive(Debug, Clone, Default)]
pub struct ZonedFieldsInput {
    /// `year`/`month`/`monthCode`/`day` (and `era`/`eraYear`).
    pub calendar_fields: temporal_rs::fields::CalendarFields,
    /// `hour` … `nanosecond`.
    pub time: temporal_rs::partial::PartialTime,
    /// `offset`, already parsed.
    pub offset: Option<temporal_rs::UtcOffset>,
}

impl ZonedFieldsInput {
    fn into_rs(self) -> ZonedDateTimeFields {
        let mut fields = ZonedDateTimeFields::new();
        fields.calendar_fields = self.calendar_fields;
        fields.time = self.time;
        fields.offset = self.offset;
        fields
    }
}

/// `ParseDateTimeUTCOffset`: an offset string, as `UtcOffset`.
///
/// # Errors
///
/// `RangeError` when the text is not an offset (`"+01:00"`, `"-0730"`, …).
pub fn parse_offset(text: &str) -> Result<temporal_rs::UtcOffset, TemporalError> {
    temporal_rs::UtcOffset::from_utf8(text.as_bytes()).ours()
}

/// A zoned date-time string parsed but not yet interpreted.
///
/// `Temporal.ZonedDateTime.from(string, options)` parses **before** it reads `options` and
/// interprets **after** — `from/order-of-operations.js` shows that a malformed string never
/// reaches the options bag while a well-formed one with a disagreeing offset does. One call
/// that did both could not be ordered that way, so the two halves are separate here.
#[derive(Debug, Clone)]
pub struct ParsedZoned {
    inner: temporal_rs::parsed_intermediates::ParsedZonedDateTime,
}

impl ParsedZoned {
    /// `ParseISODateTime(item, « TemporalDateTimeString[+Zoned] »)`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the text is not an IXDTF zoned date-time, names an unknown zone,
    /// or carries an annotated calendar that does not parse.
    pub fn parse(text: &str) -> Result<Self, TemporalError> {
        super::plain::reject_intl_only_annotation(text)?;
        temporal_rs::parsed_intermediates::ParsedZonedDateTime::from_utf8(text.as_bytes())
            .map(|inner| Self { inner })
            .ours()
    }

    /// `InterpretISODateTimeOffset`: resolve the wall clock against the zone with the
    /// caller's `disambiguation` and `offset` choices.
    ///
    /// # Errors
    ///
    /// `RangeError` when the wall clock does not exist (or exists twice) under
    /// `disambiguation: "reject"`, or when the offset disagrees with the zone under
    /// `offset: "reject"`.
    pub fn resolve(
        self,
        disambiguation: Disambiguation,
        offset_option: OffsetDisambiguation,
    ) -> Result<ZonedDateTime, TemporalError> {
        temporal_rs::ZonedDateTime::from_parsed(self.inner, disambiguation, offset_option)
            .map(|inner| ZonedDateTime { inner })
            .ours()
    }
}

impl ZonedDateTime {
    /// `new Temporal.ZonedDateTime(epochNanoseconds, timeZone[, calendar])`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the instant is outside the representable range or the zone cannot
    /// be resolved.
    pub fn new(
        epoch_nanoseconds: i128,
        time_zone: temporal_rs::TimeZone,
        calendar: temporal_rs::Calendar,
    ) -> Result<Self, TemporalError> {
        temporal_rs::ZonedDateTime::try_new(epoch_nanoseconds, time_zone, calendar)
            .map(|inner| Self { inner })
            .ours()
    }

    /// Wrap an already-built `temporal_rs` value, for the four conversions that produce one
    /// (`Now.zonedDateTimeISO`, `Instant.prototype.toZonedDateTimeISO`, and the two
    /// `toZonedDateTime`s).
    #[must_use]
    pub fn from_rs(inner: temporal_rs::ZonedDateTime) -> Self {
        Self { inner }
    }

    /// The unwrapped value, for `RelativeTo` and the `temporal_rs` algorithms that take one.
    #[must_use]
    pub(crate) fn into_rs(self) -> temporal_rs::ZonedDateTime {
        self.inner
    }

    /// `Temporal.ZonedDateTime.from(string)`.
    ///
    /// The text carries a wall clock **and** an offset **and** a bracketed zone, and the
    /// three have to agree: `offset` decides what happens when they do not (`"reject"` by
    /// default) and `disambiguation` what happens when the wall clock is in a gap or a fold.
    ///
    /// # Errors
    ///
    /// `RangeError` when the text is not an IXDTF zoned date-time, names an unknown zone, or
    /// its offset disagrees with the zone under `offset: "reject"`.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(
        text: &str,
        disambiguation: Disambiguation,
        offset_option: OffsetDisambiguation,
    ) -> Result<Self, TemporalError> {
        super::plain::reject_intl_only_annotation(text)?;
        temporal_rs::ZonedDateTime::from_utf8(text.as_bytes(), disambiguation, offset_option)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `CalendarDateFromFields` + `InterpretISODateTimeOffset`, the property-bag path.
    ///
    /// # Errors
    ///
    /// `TypeError` when a required field is missing, `RangeError` for an invalid value or an
    /// offset that disagrees with the zone.
    pub fn from_partial(
        calendar: temporal_rs::Calendar,
        time_zone: Option<temporal_rs::TimeZone>,
        fields: ZonedFieldsInput,
        overflow: Option<Overflow>,
        disambiguation: Option<Disambiguation>,
        offset_option: Option<OffsetDisambiguation>,
    ) -> Result<Self, TemporalError> {
        let partial = PartialZonedDateTime {
            fields: fields.into_rs(),
            timezone: time_zone,
            calendar,
        };
        temporal_rs::ZonedDateTime::from_partial(partial, overflow, disambiguation, offset_option)
            .map(|inner| Self { inner })
            .ours()
    }

    /// The `[[EpochNanoseconds]]` slot.
    #[must_use]
    pub fn epoch_nanoseconds(&self) -> i128 {
        self.inner.epoch_nanoseconds().as_i128()
    }

    /// `epochMilliseconds`, truncated toward the epoch.
    #[must_use]
    pub fn epoch_milliseconds(&self) -> i64 {
        self.inner.epoch_milliseconds()
    }

    /// `timeZoneId`: the zone's identifier — `"Asia/Shanghai"`, `"UTC"`, `"+01:30"`.
    #[must_use]
    pub fn time_zone_id(&self) -> String {
        self.inner
            .time_zone()
            .identifier()
            .unwrap_or_else(|_| String::from("UTC"))
    }

    /// The zone itself, for the two methods that hand it to another operation
    /// (`withTimeZone`, and `ToTemporalTimeZoneIdentifier` on a `ZonedDateTime`).
    #[must_use]
    pub fn time_zone(&self) -> temporal_rs::TimeZone {
        *self.inner.time_zone()
    }

    /// `calendarId`.
    #[must_use]
    pub fn calendar_id(&self) -> &'static str {
        self.inner.calendar().identifier()
    }

    /// The calendar itself.
    #[must_use]
    pub fn calendar(&self) -> temporal_rs::Calendar {
        self.inner.calendar().clone()
    }

    /// The nine local ISO fields — what the internal slot caches and what
    /// `Intl.DateTimeFormat` formats.
    ///
    /// **ISO**, not calendar fields: `self.inner.year()` answers the *calendar* year
    /// (`2593` for `2050-01-01[u-ca=buddhist]`), and the slot has to stay in the ISO
    /// timeline because every conversion back into a `ZonedDateTime` reads it as ISO. The
    /// calendar-facing accessors go through the reconstructed value instead.
    #[must_use]
    pub fn iso_fields(&self) -> IsoFields {
        let date = self.inner.to_plain_date();
        // `to_plain_date` keeps the calendar, so the ISO triple comes from the same place
        // `PlainDate::iso_fields` gets it.
        let (year, month, day) = super::PlainDate::from_rs(date).iso_date();
        let time = self.inner.to_plain_time();
        IsoFields {
            year,
            month,
            day,
            hour: time.hour(),
            minute: time.minute(),
            second: time.second(),
            millisecond: time.millisecond(),
            microsecond: time.microsecond(),
            nanosecond: time.nanosecond(),
        }
    }

    /// The four `ZonedFields` the binding layer's slot has always held.
    #[must_use]
    pub fn to_fields(&self) -> ZonedFields {
        ZonedFields {
            fields: self.iso_fields(),
            time_zone: self.time_zone_id(),
            offset_nanoseconds: self.inner.offset_nanoseconds(),
            epoch_nanoseconds: self.epoch_nanoseconds(),
        }
    }

    /// `offset`, as text: `"+08:00"`, `"-00:00"` never (that is `+00:00`).
    #[must_use]
    pub fn offset(&self) -> String {
        self.inner.offset()
    }

    /// `offsetNanoseconds`.
    #[must_use]
    pub fn offset_nanoseconds(&self) -> i64 {
        self.inner.offset_nanoseconds()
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
    pub fn month_code(&self) -> temporal_rs::MonthCode {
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

    /// `era`, when the calendar has one.
    #[must_use]
    pub fn era(&self) -> Option<String> {
        self.inner.era().map(|era| era.to_string())
    }

    /// `eraYear`, when the calendar has one.
    #[must_use]
    pub fn era_year(&self) -> Option<i32> {
        self.inner.era_year()
    }

    /// `inLeapYear`.
    #[must_use]
    pub fn in_leap_year(&self) -> bool {
        self.inner.in_leap_year()
    }

    /// `daysInYear`.
    #[must_use]
    pub fn days_in_year(&self) -> u16 {
        self.inner.days_in_year()
    }

    /// `daysInWeek`.
    #[must_use]
    pub fn days_in_week(&self) -> u16 {
        self.inner.days_in_week()
    }

    /// `monthsInYear`.
    #[must_use]
    pub fn months_in_year(&self) -> u16 {
        self.inner.months_in_year()
    }

    /// `hoursInDay` — 23 or 25 on a transition day, which is the whole point of the accessor.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot resolve either day boundary.
    pub fn hours_in_day(&self) -> Result<f64, TemporalError> {
        self.inner.hours_in_day().ours()
    }

    /// `weekOfYear`, absent when the calendar has no week numbering.
    #[must_use]
    pub fn week_of_year(&self) -> Option<u8> {
        self.inner.week_of_year()
    }

    /// `yearOfWeek`, absent with `weekOfYear`.
    #[must_use]
    pub fn year_of_week(&self) -> Option<i32> {
        self.inner.year_of_week()
    }

    /// `daysInMonth`.
    #[must_use]
    pub fn days_in_month(&self) -> u16 {
        self.inner.days_in_month()
    }

    /// `dayOfYear`.
    #[must_use]
    pub fn day_of_year(&self) -> u16 {
        self.inner.day_of_year()
    }

    /// `dayOfWeek` — 1 is Monday.
    #[must_use]
    pub fn day_of_week(&self) -> u16 {
        self.inner.day_of_week()
    }

    /// `add`/`subtract`: a duration in the zone, so a day is not always 24 hours.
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

    /// `subtract`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::add`].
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

    /// `round`, which rounds the instant — not the wall clock — to a unit.
    ///
    /// # Errors
    ///
    /// `RangeError` for a unit smaller than a day that the increment cannot express.
    pub fn round(&self, options: RoundingOptions) -> Result<Self, TemporalError> {
        self.inner.round(options).map(|inner| Self { inner }).ours()
    }

    /// `until`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a disallowed unit or a mismatched calendar.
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

    /// `since`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::until`].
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

    /// `equals`: same instant *and* same zone *and* same calendar.
    ///
    /// The right answer needs `TimeZoneEquals`, which compares *primary identifiers*. The
    /// identifier table baked into `timezone_provider` is tzdata 2025c, while the zone data
    /// the binary resolves transitions from (`jiff-tzdb`) is newer: tzdata 2026d made the four
    /// US backward-compatibility names (`EST5EDT`, `CST6CDT`, `MST7MDT`, `PST8PDT`) separate
    /// zones again, but the 2025c table still links them to their region zones. That made
    /// `EST5EDT` "equal" to `America/New_York` while the two answer different offsets before
    /// 1967 — and give different day-rounded durations across the 1966-04-24 transition
    /// (`intl402/Temporal/…/equal-time-zones-matching-{offsets,durations}.js`). The four are
    /// therefore compared by name, and the offsets at the shared instant have to agree too:
    /// two zones with different offset histories are not the same zone.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zones cannot be compared.
    pub fn equals(&self, other: &Self) -> Result<bool, TemporalError> {
        if !self.inner.equals(&other.inner).ours()? {
            return Ok(false);
        }
        let one = self.time_zone_id();
        let two = other.time_zone_id();
        if SPLIT_LEGACY_ZONES
            .iter()
            .any(|zone| one.eq_ignore_ascii_case(zone) || two.eq_ignore_ascii_case(zone))
        {
            return Ok(one.eq_ignore_ascii_case(&two));
        }
        Ok(self.inner.offset() == other.inner.offset())
    }

    /// `compare`: instant order only — the static one takes no zone into account.
    #[must_use]
    pub fn compare(&self, other: &Self) -> core::cmp::Ordering {
        self.inner
            .epoch_nanoseconds()
            .as_i128()
            .cmp(&other.inner.epoch_nanoseconds().as_i128())
    }

    /// `with`, the partial-merge path.
    ///
    /// # Errors
    ///
    /// `TypeError` for an empty bag, `RangeError` for an invalid result.
    pub fn with(
        &self,
        fields: ZonedFieldsInput,
        disambiguation: Option<Disambiguation>,
        offset_option: Option<OffsetDisambiguation>,
        overflow: Option<Overflow>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .with(fields.into_rs(), disambiguation, offset_option, overflow)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `withTimeZone`: the same instant, read in another zone.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot be resolved.
    pub fn with_time_zone(&self, time_zone: temporal_rs::TimeZone) -> Result<Self, TemporalError> {
        self.inner
            .with_timezone(time_zone)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `withCalendar`.
    #[must_use]
    pub fn with_calendar(&self, calendar: temporal_rs::Calendar) -> Self {
        Self {
            inner: self.inner.with_calendar(calendar),
        }
    }

    /// `withPlainTime`: the receiver's date in its zone, with a new clock — or midnight.
    ///
    /// # Errors
    ///
    /// `RangeError` when the result is not representable.
    pub fn with_plain_time(&self, time: Option<super::PlainTime>) -> Result<Self, TemporalError> {
        self.inner
            .with_plain_time(time.map(super::PlainTime::into_rs))
            .map(|inner| Self { inner })
            .ours()
    }

    /// `startOfDay`: the first instant of the receiver's day, which is not midnight on a day
    /// that begins with a gap.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot resolve the day's start.
    pub fn start_of_day(&self) -> Result<Self, TemporalError> {
        self.inner.start_of_day().map(|inner| Self { inner }).ours()
    }

    /// `getTimeZoneTransition("next" | "previous")` — `None` when there is no such transition.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot be resolved.
    pub fn get_time_zone_transition(
        &self,
        direction: TransitionDirection,
    ) -> Result<Option<Self>, TemporalError> {
        self.inner
            .get_time_zone_transition(direction)
            .map(|found| found.map(|inner| Self { inner }))
            .ours()
    }

    /// `toString`: offset (`auto`/`never`), zone (`auto`/`never`/`critical`) and calendar
    /// annotations, plus the rounding options.
    ///
    /// # Errors
    ///
    /// `RangeError` when the rounding options do not resolve or push the value out of range.
    pub fn to_iso_string(
        &self,
        display_offset: DisplayOffset,
        display_time_zone: DisplayTimeZone,
        display_calendar: DisplayCalendar,
        options: ToStringRoundingOptions,
    ) -> Result<String, TemporalError> {
        self.inner
            .to_ixdtf_string(display_offset, display_time_zone, display_calendar, options)
            .ours()
    }

    /// `toInstant`.
    #[must_use]
    pub fn to_instant(&self) -> super::Instant {
        super::Instant::from_rs(self.inner.to_instant())
    }

    /// `toPlainDateTime`: the receiver's wall clock as a `PlainDateTime`, same calendar.
    #[must_use]
    pub fn to_plain_date_time(&self) -> super::PlainDateTime {
        super::PlainDateTime::from_rs(self.inner.to_plain_date_time())
    }

    /// `toPlainDate`.
    #[must_use]
    pub fn to_plain_date(&self) -> super::PlainDate {
        super::PlainDate::from_rs(self.inner.to_plain_date())
    }

    /// `toPlainTime`.
    #[must_use]
    pub fn to_plain_time(&self) -> super::PlainTime {
        super::PlainTime::from_rs(self.inner.to_plain_time())
    }
}

/// `ToTemporalTimeZoneIdentifier` for a **string**.
///
/// # Errors
///
/// `RangeError` when neither the identifier grammar nor the bracketed-zone grammar accepts
/// the text.
pub fn time_zone_from_str(text: &str) -> Result<temporal_rs::TimeZone, TemporalError> {
    temporal_rs::TimeZone::try_from_str(text).ours()
}
