//! The `Instant` half of `Temporal` — the smallest piece that needs [`temporal_rs`] and
//! nothing else.
//!
//! `Temporal.Instant` is "a point in time with no calendar and no time zone", which makes it
//! the one `Temporal` type whose behaviour is entirely UTC arithmetic. That is why it is the
//! first thing wired here: `docs/m13-plan.md` phase A is `Instant` + `Now` (533 cases), and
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
//!
//! # Why this exists at all in phase 0
//!
//! Two reasons, both practical rather than architectural:
//!
//! * `quickjs-intl` declares `temporal_rs` as an optional dependency. A dependency that no
//!   code references is a `cargo::unused_dependency` warning on every build, and suppressing
//!   the warning would be the wrong fix — an unused dependency is exactly the kind of thing
//!   that later gets deleted or replaced by accident.
//! * It pins the version's behaviour where a test can see it. `temporal_rs` 0.2 is pre-1.0,
//!   so the conversion this module performs is the one place an upgrade could change what
//!   the engine prints.

use core::str::FromStr;

/// A point in time, as `Temporal.Instant` sees one: an exact instant, no time zone.
///
/// Wraps [`temporal_rs::Instant`] so that the engine does not name a third-party type in its
/// own public API — `quickjs-pure` re-exports nothing from here, and if `temporal_rs` were
/// swapped for something else the engine would not notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instant {
    inner: temporal_rs::Instant,
}

/// Why an [`Instant`] operation failed.
///
/// `Temporal` has exactly one error kind for this — `RangeError` — because every failure is
/// "that instant is outside ±10^8 days from the epoch". Kept as an enum rather than `()`
/// because the message differs and `error.message` is asserted by some tests, though not by
/// any in phase A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstantRangeError;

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
    /// [`InstantRangeError`] when the value is outside the range above — the same condition
    /// under which `Temporal.Instant` throws and `Date` becomes `Invalid Date`.
    pub fn from_epoch_milliseconds(milliseconds: i64) -> Result<Self, InstantRangeError> {
        temporal_rs::Instant::from_epoch_milliseconds(milliseconds)
            .map(|inner| Self { inner })
            .map_err(|_| InstantRangeError)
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
    /// [`InstantRangeError`] outside `±8.64e21` ns.
    pub fn from_epoch_nanoseconds(nanoseconds: i128) -> Result<Self, InstantRangeError> {
        temporal_rs::Instant::try_new(nanoseconds)
            .map(|inner| Self { inner })
            .map_err(|_| InstantRangeError)
    }

    /// `Temporal.Instant.prototype.epochMilliseconds`.
    ///
    /// Truncates toward the epoch, which is what the spec says (it is *not* a round).
    #[must_use]
    pub fn epoch_milliseconds(&self) -> i64 {
        self.inner.epoch_milliseconds()
    }

    /// `Temporal.Instant.prototype.toString` with no options.
    ///
    /// Always UTC with a `Z`, never an offset: an `Instant` has no time zone, so there is
    /// nothing else the output could be. Fractional seconds are included only when
    /// non-zero, which is the spec's `precision: "auto"` default.
    ///
    /// Returns `Result` rather than `String` because `temporal_rs` does: an instant close
    /// enough to the representable edge can fail to format. In practice unreachable for
    /// values this type can hold, but papering over it with `unwrap` would be a panic path
    /// in an engine that promises none (NFR-5).
    ///
    /// # Errors
    ///
    /// [`InstantRangeError`] if formatting fails, which requires an instant outside the
    /// range the constructor accepts.
    pub fn to_iso_string(&self) -> Result<String, InstantRangeError> {
        self.inner
            .to_ixdtf_string(Default::default(), Default::default())
            .map_err(|_| InstantRangeError)
    }
}

impl FromStr for Instant {
    type Err = InstantRangeError;

    /// `Temporal.Instant.from`, restricted to the shapes `temporal_rs` accepts.
    ///
    /// A full IXDTF parse, including offsets and `[TimeZone]` annotations — the annotation is
    /// checked for consistency but discarded, because an `Instant` has no zone.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        temporal_rs::Instant::from_str(s)
            .map(|inner| Self { inner })
            .map_err(|_| InstantRangeError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_zero_is_the_unix_epoch() {
        let instant = Instant::from_epoch_milliseconds(0).unwrap();
        assert_eq!(instant.epoch_milliseconds(), 0);
        assert_eq!(instant.to_iso_string().unwrap(), "1970-01-01T00:00:00Z");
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
        assert_eq!(instant.to_iso_string().unwrap(), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn fractional_seconds_appear_only_when_non_zero() {
        // `precision: "auto"` drops trailing zeros entirely — 0 ms must not print `.000`.
        let whole = Instant::from_epoch_milliseconds(0).unwrap();
        assert!(!whole.to_iso_string().unwrap().contains('.'));

        let partial = Instant::from_epoch_nanoseconds(1_500_000).unwrap();
        assert_eq!(
            partial.to_iso_string().unwrap(),
            "1970-01-01T00:00:00.0015Z"
        );
    }

    #[test]
    fn nanoseconds_are_finer_than_milliseconds() {
        // `epochMilliseconds` truncates rather than rounds, so 1.5 ms is 1 ms.
        let instant = Instant::from_epoch_nanoseconds(1_500_000).unwrap();
        assert_eq!(instant.epoch_milliseconds(), 1);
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
        assert_eq!(utc.to_iso_string().unwrap(), "2024-06-01T00:00:00Z");
    }

    #[test]
    fn malformed_input_is_an_error() {
        assert!("not a date".parse::<Instant>().is_err());
        assert!("".parse::<Instant>().is_err());
    }
}
