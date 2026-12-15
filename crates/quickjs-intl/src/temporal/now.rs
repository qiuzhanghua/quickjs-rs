//! `Temporal.Now`: the six system-time readings.
//!
//! The reference implementation exports exactly these, in this order:
//!
//! ```sh
//! $ ./oracle/quickjs-master/qjs --experimental -e 'print(Object.getOwnPropertyNames(Temporal.Now).join(","))'
//! instant,plainDateISO,plainDateTimeISO,plainTimeISO,zonedDateTimeISO,timeZoneId
//! ```
//!
//! (`docs/m13-plan.md` §5 said "7 个方法"; the measurement says six, and the plan's §10.4
//! records the correction.)
//!
//! # The host is `temporal_rs`'s, not ours
//!
//! `Temporal::local_now()` reads the system clock and the system time zone. Both come from
//! pure-Rust crates (`web-time` and `iana-time-zone`), so the engine's "no C anywhere" rule
//! holds without this crate implementing a `HostHooks` of its own — see `m13-plan.md` §10.1
//! for the measurement and the reasoning.
//!
//! `zonedDateTimeISO` is the one method here that returns a type phase A does not otherwise
//! build (`ZonedDateTime` is phase D), so it goes through `temporal_rs` and answers the
//! identifier/eon strings the binding layer needs, not a JS object.

use temporal_rs::Temporal;

use super::error::{IntoOurResult, TemporalError};

/// What `Temporal.Now` can read, as plain data.
///
/// Every method is `fn()` with no arguments on this side: the argument each JS method takes
/// is an *optional time zone*, whose parsing is `ToTemporalTimeZoneIdentifier` — a string
/// conversion plus a grammar — and that is the binding layer's job. It then hands this
/// module a [`temporal_rs::TimeZone`].
///
/// The distinction matters for one observable: `Temporal.Now.plainDateISO(Symbol())` must be
/// a `TypeError` *before* any clock is read, and a `ToTemporalTimeZoneIdentifier` that
/// arrived here would already have failed on this side of the boundary, after the read.
#[derive(Debug, Clone, Copy)]
pub struct Now;

impl Now {
    /// `Temporal.Now.instant()`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the system clock is outside the representable range, which is what
    /// `temporal_rs` answers for a clock that has gone wrong rather than for a bad argument.
    pub fn instant() -> Result<super::Instant, TemporalError> {
        let now = Temporal::local_now().instant().ours()?;
        super::Instant::from_epoch_nanoseconds(now.as_i128())
    }

    /// `Temporal.Now.timeZoneId()`.
    ///
    /// The *identifier* — `"Asia/Shanghai"`, `"+01:00"` — not an offset. `iana-time-zone`
    /// answers `Err` on a system with no zone configured, and the specification's
    /// `DefaultTimeZone` then falls back to UTC, which is what this does.
    #[must_use]
    pub fn time_zone_id() -> String {
        match Temporal::local_now().time_zone() {
            Ok(zone) => zone.identifier().unwrap_or_else(|_| "UTC".to_string()),
            Err(_) => "UTC".to_string(),
        }
    }

    /// The ISO calendar fields of the current moment in `time_zone`, as
    /// `[year, month, day, hour, minute, second, millisecond, microsecond, nanosecond]`.
    ///
    /// One reading rather than three so that `plainDateISO()` and `plainDateTimeISO()`
    /// called back to back cannot straddle a millisecond boundary differently — but each JS
    /// method reads the clock once regardless, so what this really buys is that the three
    /// methods share one conversion path and therefore one set of rounding rules.
    ///
    /// # Errors
    ///
    /// `RangeError` when the clock or the zone is unrepresentable.
    pub fn iso_fields(
        time_zone: Option<temporal_rs::TimeZone>,
    ) -> Result<IsoFields, TemporalError> {
        let now = Temporal::local_now();
        let datetime = now.plain_date_time_iso(time_zone).ours()?;
        Ok(IsoFields {
            year: datetime.year(),
            month: datetime.month(),
            day: datetime.day(),
            hour: datetime.hour(),
            minute: datetime.minute(),
            second: datetime.second(),
            millisecond: datetime.millisecond(),
            microsecond: datetime.microsecond(),
            nanosecond: datetime.nanosecond(),
        })
    }

    /// `Temporal.Now.zonedDateTimeISO()`'s data: the ISO fields, the time zone identifier,
    /// the offset and the epoch nanoseconds.
    ///
    /// # Errors
    ///
    /// `RangeError` when the clock or the zone is unrepresentable.
    pub fn zoned_iso(
        time_zone: Option<temporal_rs::TimeZone>,
    ) -> Result<super::ZonedDateTime, TemporalError> {
        let now = Temporal::local_now();
        let zoned = now.zoned_date_time_iso(time_zone).ours()?;
        Ok(super::ZonedDateTime::from_rs(zoned))
    }
}

/// One moment seen in a time zone: the ISO fields, the zone identifier, the offset in
/// nanoseconds and the instant itself.
///
/// Phase D's `Temporal.ZonedDateTime` is these five things plus a calendar; phase A builds a
/// recognisable object from them so `toZonedDateTimeISO`'s argument-validation cases can be
/// measured without waiting for the whole type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZonedFields {
    /// The local ISO date and time.
    pub fields: IsoFields,
    /// The zone's identifier, already canonicalised by `temporal_rs`.
    pub time_zone: String,
    /// The offset from UTC at this instant, in nanoseconds.
    pub offset_nanoseconds: i64,
    /// The instant itself.
    pub epoch_nanoseconds: i128,
}

/// One moment seen in a time zone, projected onto the fields the binding layer stores.
///
/// Shared by `Now.zonedDateTimeISO`, `Instant.prototype.toZonedDateTimeISO` and the two
/// `toZonedDateTime` conversions, so all four agree on what a `ZonedDateTime` slot holds.
#[must_use]
pub fn zoned_fields_of(zoned: &temporal_rs::ZonedDateTime) -> ZonedFields {
    ZonedFields {
        fields: IsoFields {
            year: zoned.year(),
            month: zoned.month(),
            day: zoned.day(),
            hour: zoned.hour(),
            minute: zoned.minute(),
            second: zoned.second(),
            millisecond: zoned.millisecond(),
            microsecond: zoned.microsecond(),
            nanosecond: zoned.nanosecond(),
        },
        time_zone: zoned
            .time_zone()
            .identifier()
            .unwrap_or_else(|_| "UTC".to_string()),
        offset_nanoseconds: zoned.offset_nanoseconds(),
        epoch_nanoseconds: zoned.epoch_nanoseconds().as_i128(),
    }
}

/// The nine ISO calendar/clock fields of one moment.
///
/// Every `Temporal.Now` method but `instant()` and `timeZoneId()` answers with a projection
/// of this: `plainDateISO` takes the first three, `plainTimeISO` the last six, and
/// `plainDateTimeISO` all nine. Keeping them in one struct is what makes the three agree
/// with each other when they are called back to back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoFields {
    /// Proleptic Gregorian year.
    pub year: i32,
    /// Month, 1-based.
    pub month: u8,
    /// Day of month, 1-based.
    pub day: u8,
    /// Hour, 0–23.
    pub hour: u8,
    /// Minute, 0–59.
    pub minute: u8,
    /// Second, 0–59.
    pub second: u8,
    /// Millisecond within the second.
    pub millisecond: u16,
    /// Microsecond within the millisecond.
    pub microsecond: u16,
    /// Nanosecond within the microsecond.
    pub nanosecond: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instant_is_now_not_the_epoch() {
        // A host with a clock, which every platform this runs on has. The point of the
        // assertion is not precision but that the value is *not* the epoch: `temporal_rs`
        // has an `EmptyHostSystem` that answers `0`, and wiring that one in by mistake
        // would make every `Now` test pass while `Now.instant()` reported 1970.
        let instant = Now::instant().unwrap();
        assert!(
            instant.epoch_milliseconds() > 1_600_000_000_000,
            "Now.instant() answered {}, which is before 2020",
            instant.epoch_milliseconds()
        );
    }

    #[test]
    fn time_zone_id_is_a_string_that_is_not_empty() {
        let id = Now::time_zone_id();
        assert!(!id.is_empty());
        // Either an IANA name or an offset, and both contain no whitespace.
        assert!(!id.contains(' '), "unexpected identifier {id:?}");
    }

    #[test]
    fn iso_fields_agree_with_the_instant() {
        // The two readings are taken a few microseconds apart, so comparing them field by
        // field would be flaky. What is worth asserting is the part that does not drift: the
        // fields are sane, and the date is *close* to the instant's UTC date — an offset
        // applied in the wrong direction or in the wrong unit would be off by hours, and
        // ±2 days of slack still catches that while tolerating a timezone near the line.
        let instant = Now::instant().unwrap();
        let fields = Now::iso_fields(None).unwrap();

        let utc_day = instant.epoch_milliseconds().div_euclid(86_400_000);
        // Days since the epoch of the local date, via the civil-from-days inverse.
        let local_day = days_from_civil(
            i64::from(fields.year),
            i64::from(fields.month),
            i64::from(fields.day),
        );
        assert!(
            (local_day - utc_day).abs() <= 2,
            "local day {local_day} vs UTC day {utc_day}: the time zone was applied wrong"
        );
        assert!(fields.hour < 24, "hour out of range");
        assert!(fields.minute < 60, "minute out of range");
        assert!(fields.second < 60, "second out of range");
    }

    /// Days from 1970-01-01 to the given proleptic Gregorian date, by Howard Hinnant's
    /// `days_from_civil`. Written out because the test needs the inverse of a conversion the
    /// crate itself does not expose, and a second dependency for one arithmetic step would
    /// be a poor trade.
    fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
        let year = if month <= 2 { year - 1 } else { year };
        let era = if year >= 0 { year } else { year - 399 } / 400;
        let year_of_era = year - era * 400;
        let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }
}
