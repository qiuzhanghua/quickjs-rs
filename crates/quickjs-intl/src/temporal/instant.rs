//! The `Instant` half of `Temporal` — the smallest piece that needs [`temporal_rs`] and
//! nothing else.
//!
//! `Temporal.Instant` is "a point in time with no calendar and no time zone", which makes it
//! the one `Temporal` type whose behaviour is entirely UTC arithmetic. That is why it is the
//! first thing wired here: `docs/m13-plan.md` phase A is `Instant` + `Now` (538 cases), and
//! everything else in `Temporal` builds on the same conversions.
//!
//! # What this module is not
//!
//! It is **not** the JS-visible `Temporal.Instant`. There is no constructor, no prototype,
//! no `epochMilliseconds` getter and no argument coercion here — those are the binding
//! layer, which needs the engine's `Value` type and lives in `quickjs-pure`. This module is
//! the piece that has a `temporal_rs` type in its signature, so it belongs on this side of
//! the boundary.
//!
//! The split is worth naming because it is easy to get wrong in the other direction: a
//! `to_string` that took a `Value` would drag the whole engine into this crate, and the
//! crate exists precisely so the engine's dependency closure stays empty.

use core::str::FromStr;

use temporal_rs::options::{DifferenceSettings, RoundingOptions, Unit};

use super::error::{IntoOurResult, TemporalError};
use super::options::ToStringOptions;

/// A point in time, as `Temporal.Instant` sees one: an exact instant, no time zone.
///
/// Wraps [`temporal_rs::Instant`] so that the engine does not name a third-party type in its
/// own public API — `quickjs-pure` re-exports nothing from here, and if `temporal_rs` were
/// swapped for something else the engine would not notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instant {
    inner: temporal_rs::Instant,
}

impl Instant {
    /// The maximum magnitude `Temporal.Instant` allows, in milliseconds.
    ///
    /// `8.64e15` ms, i.e. ±10^8 days from the epoch (the same bound `Date` uses, which is
    /// why `Date.prototype.toTemporalInstant` cannot fail). The corresponding nanosecond
    /// bound is `8.64e21`, which is what `temporal_rs` actually validates against — this
    /// constant is that number divided by 10^6, written out rather than computed so it
    /// reads as a bound and not as an arithmetic step.
    pub const MAX_EPOCH_MILLISECONDS: i64 = 8_640_000_000_000_000;

    /// `Temporal.Instant.fromEpochMilliseconds`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the value is outside the range above — the same condition under
    /// which `Temporal.Instant` throws and `Date` becomes `Invalid Date`.
    pub fn from_epoch_milliseconds(milliseconds: i64) -> Result<Self, TemporalError> {
        temporal_rs::Instant::from_epoch_milliseconds(milliseconds)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.Instant.fromEpochNanoseconds`.
    ///
    /// `Temporal.Instant` holds nanoseconds, and `Date` holds milliseconds; this is the
    /// entry point a `Date` cannot express the full range of.
    ///
    /// `temporal_rs` names this `try_new` rather than `from_epoch_nanoseconds`, which is why
    /// the mapping is spelled out here instead of re-exported.
    ///
    /// # Errors
    ///
    /// `RangeError` outside `±8.64e21` ns.
    pub fn from_epoch_nanoseconds(nanoseconds: i128) -> Result<Self, TemporalError> {
        temporal_rs::Instant::try_new(nanoseconds)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.Instant.prototype.epochMilliseconds`.
    ///
    /// Truncates toward the epoch, which is what the spec says (it is *not* a round).
    #[must_use]
    pub fn epoch_milliseconds(&self) -> i64 {
        self.inner.epoch_milliseconds()
    }

    /// `Temporal.Instant.prototype.epochNanoseconds`, as the `i128` the engine turns into a
    /// `BigInt`.
    #[must_use]
    pub fn epoch_nanoseconds(&self) -> i128 {
        self.inner.as_i128()
    }

    /// `Temporal.Instant.prototype.toString` (§5.3.29).
    ///
    /// Always UTC with a `Z`, never an offset: an `Instant` has no time zone, so there is
    /// nothing else the output could be — unless `timeZone` was passed, in which case the
    /// spec prints that zone's offset and `temporal_rs` does too.
    ///
    /// # Errors
    ///
    /// `RangeError` if the options do not resolve (a `smallestUnit` of `"year"`, say), or if
    /// rounding pushes the value outside the representable range.
    pub fn to_iso_string(
        &self,
        time_zone: Option<temporal_rs::TimeZone>,
        options: ToStringOptions,
    ) -> Result<String, TemporalError> {
        self.inner
            .to_ixdtf_string(time_zone, options.to_rs())
            .ours()
    }

    /// `Temporal.Instant.prototype.toJSON`, which is `toString()` with no options.
    ///
    /// # Errors
    ///
    /// Same as [`Self::to_iso_string`], with options that cannot fail in practice.
    pub fn to_json(&self) -> Result<String, TemporalError> {
        self.to_iso_string(None, ToStringOptions::default())
    }

    /// `Temporal.Instant.prototype.equals`.
    ///
    /// Compares epoch nanoseconds, not the objects: two `Instant`s made from different
    /// strings that denote the same moment are equal.
    #[must_use]
    pub fn equals(&self, other: &Self) -> bool {
        self.inner.as_i128() == other.inner.as_i128()
    }

    /// `Temporal.Instant.prototype.add` (§5.3.20).
    ///
    /// # Errors
    ///
    /// `RangeError` when the duration has a calendar unit (years, months, weeks, days — an
    /// `Instant` has no calendar to add them in) or when the result leaves the range.
    pub fn add(&self, duration: &super::Duration) -> Result<Self, TemporalError> {
        self.inner
            .add(duration.as_rs())
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.Instant.prototype.subtract` (§5.3.26).
    ///
    /// # Errors
    ///
    /// Same as [`Self::add`].
    pub fn subtract(&self, duration: &super::Duration) -> Result<Self, TemporalError> {
        self.inner
            .subtract(duration.as_rs())
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.Instant.prototype.round` (§5.3.24).
    ///
    /// `temporal_rs` rejects a missing `smallestUnit` itself, which is what
    /// `round/throws-without-smallest-unit.js` demands — it cannot default to anything,
    /// because there is no largest unit to fall back from.
    ///
    /// # Errors
    ///
    /// `RangeError` for a calendar unit, an increment that does not divide the unit evenly,
    /// or a result outside the range.
    pub fn round(&self, options: RoundingOptions) -> Result<Self, TemporalError> {
        self.inner.round(options).map(|inner| Self { inner }).ours()
    }

    /// `Temporal.Instant.prototype.since` (§5.3.27).
    ///
    /// # Errors
    ///
    /// `RangeError` for a calendar unit in `largestUnit`/`smallestUnit` or a bad increment.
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

    /// `Temporal.Instant.prototype.until` (§5.3.30).
    ///
    /// # Errors
    ///
    /// Same as [`Self::since`].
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

    /// The largest unit `since`/`until` default to when `smallestUnit` is not given.
    ///
    /// §5.3.27 step 11: the default `largestUnit` is `"second"`, unless `smallestUnit` is
    /// larger than seconds, in which case it follows `smallestUnit`
    /// (`largest-unit-default.js` and `subseconds.js` pin both halves).
    #[must_use]
    pub fn default_largest_unit(smallest_unit: Option<Unit>) -> Unit {
        match smallest_unit {
            Some(unit) if unit > Unit::Second => unit,
            _ => Unit::Second,
        }
    }
}

impl FromStr for Instant {
    type Err = TemporalError;

    /// `Temporal.Instant.from`, restricted to the shapes `temporal_rs` accepts.
    ///
    /// A full IXDTF parse, including offsets and `[TimeZone]` annotations — the annotation is
    /// checked for consistency but discarded, because an `Instant` has no zone.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        temporal_rs::Instant::from_str(s)
            .map(|inner| Self { inner })
            .ours()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_zero_is_the_unix_epoch() {
        let instant = Instant::from_epoch_milliseconds(0).unwrap();
        assert_eq!(instant.epoch_milliseconds(), 0);
        assert_eq!(instant.to_json().unwrap(), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn milliseconds_round_trip_through_the_constructor() {
        for ms in [0, 1, -1, 1_700_000_000_000, -2_208_988_800_000] {
            let instant = Instant::from_epoch_milliseconds(ms).unwrap();
            assert_eq!(instant.epoch_milliseconds(), ms, "round trip of {ms}");
        }
    }

    #[test]
    fn iso_string_is_utc_with_a_z() {
        // No offset, no zone name: an `Instant` has no time zone, so `Z` is the only
        // correct suffix. This is what `intl402/Temporal` and `built-ins/Temporal/Instant`
        // both assert about `toString`.
        let instant = Instant::from_epoch_milliseconds(1_700_000_000_000).unwrap();
        assert_eq!(instant.to_json().unwrap(), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn fractional_seconds_appear_only_when_non_zero() {
        // `precision: "auto"` drops trailing zeros entirely — 0 ms must not print `.000`.
        let whole = Instant::from_epoch_milliseconds(0).unwrap();
        assert!(!whole.to_json().unwrap().contains('.'));

        let partial = Instant::from_epoch_nanoseconds(1_500_000).unwrap();
        assert_eq!(partial.to_json().unwrap(), "1970-01-01T00:00:00.0015Z");
    }

    #[test]
    fn nanoseconds_are_finer_than_milliseconds() {
        // `epochMilliseconds` truncates rather than rounds, so 1.5 ms is 1 ms.
        let instant = Instant::from_epoch_nanoseconds(1_500_000).unwrap();
        assert_eq!(instant.epoch_milliseconds(), 1);
        assert_eq!(instant.epoch_nanoseconds(), 1_500_000);
    }

    #[test]
    fn out_of_range_is_an_error_not_a_panic() {
        // The boundary is ±8.64e15 ms. Checking the far side of it is the point: an engine
        // that panicked here would break NFR-5, and one that silently clamped would make
        // `Temporal.Instant` disagree with every other engine.
        assert!(Instant::from_epoch_milliseconds(i64::MAX).is_err());
        assert!(Instant::from_epoch_milliseconds(i64::MIN).is_err());
        assert!(Instant::from_epoch_milliseconds(Instant::MAX_EPOCH_MILLISECONDS).is_ok());
        assert!(Instant::from_epoch_milliseconds(Instant::MAX_EPOCH_MILLISECONDS + 1).is_err());
        assert!(Instant::from_epoch_milliseconds(-Instant::MAX_EPOCH_MILLISECONDS).is_ok());
        assert!(Instant::from_epoch_milliseconds(-Instant::MAX_EPOCH_MILLISECONDS - 1).is_err());
    }

    #[test]
    fn parsing_accepts_an_offset_and_discards_the_zone() {
        // The `Z` and `+03:00` spellings of the same instant must compare equal: the offset
        // is consumed during the parse, and the result has no zone to disagree about.
        let utc: Instant = "2024-06-01T00:00:00Z".parse().unwrap();
        let shifted: Instant = "2024-06-01T03:00:00+03:00".parse().unwrap();
        assert_eq!(utc, shifted);
        assert!(utc.equals(&shifted));
        assert_eq!(utc.to_json().unwrap(), "2024-06-01T00:00:00Z");
    }

    #[test]
    fn malformed_input_is_an_error() {
        assert!("not a date".parse::<Instant>().is_err());
        assert!("".parse::<Instant>().is_err());
    }
}

impl Instant {
    /// `Temporal.Instant.prototype.toZonedDateTimeISO` (§5.3.28).
    ///
    /// Phase A needs this because `toZonedDateTimeISO` is 19 of `Instant`'s cases and most
    /// of them are about the *time zone argument* rather than about the resulting
    /// `ZonedDateTime`. Returning the nine ISO fields plus the zone's identifier and offset
    /// is enough for the binding layer to build a recognisable object; phase D replaces it
    /// with a real `ZonedDateTime`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot be resolved for this instant.
    pub fn to_zoned_iso(
        &self,
        time_zone: temporal_rs::TimeZone,
    ) -> Result<super::now::ZonedFields, TemporalError> {
        let zoned = self
            .inner
            .to_zoned_date_time_iso(time_zone.clone())
            .ours()?;
        Ok(super::now::ZonedFields {
            fields: super::now::IsoFields {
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
        })
    }
}

impl Instant {
    /// The `[[EpochNanoseconds]]` a `ZonedDateTime` carries, for `ToTemporalInstant`'s fast
    /// path (§8.5.1 step 1.b).
    ///
    /// Named here rather than in a `zoned_date_time` module because phase A's only use of a
    /// `ZonedDateTime` is this one conversion: it delivers an instant, and the rest of the
    /// type stays on the binding side until phase D.
    #[must_use]
    pub fn from_zoned_epoch_nanoseconds(nanoseconds: i128) -> Option<Self> {
        temporal_rs::Instant::try_new(nanoseconds)
            .ok()
            .map(|inner| Self { inner })
    }

    /// `Temporal.ZonedDateTime` from an instant, a time zone and the ISO calendar.
    ///
    /// # Errors
    ///
    /// `RangeError` when the zone cannot be resolved for this instant.
    pub fn to_zoned_iso_with_epoch(
        &self,
        time_zone: temporal_rs::TimeZone,
    ) -> Result<super::now::ZonedFields, TemporalError> {
        self.to_zoned_iso(time_zone)
    }
}
