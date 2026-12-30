//! `Temporal.Duration` — ten fields and a sign, and the two operations `Instant` needs.
//!
//! A `Duration` is the only `Temporal` type with no point in time attached, which makes it
//! the one type that is *just* a record. `Instant.prototype.add`/`subtract`/`since`/`until`
//! (196 of phase A's cases) all take or return one, so a minimal version has to exist before
//! they can be bound — see `docs/m13-plan.md` §10.4.
//!
//! # The sign is shared, not per field
//!
//! `duration { hours: 1, minutes: -30 }` is not a valid `Duration`; the fields must all
//! agree in sign. `temporal_rs` enforces that in `Duration::new` and this module does not
//! repeat the check — it does, however, keep the *fields* signed when reading them back,
//! because `duration.hours` is `-1` for `-PT1H` and `temporal_rs` stores magnitudes.

use temporal_rs::partial::PartialDuration;

use super::error::{IntoOurResult, TemporalError};

/// Refuse the two things `ixdtf`'s duration parser lets through but `Duration.from` must not.
///
/// 1. **A component over `i64::MAX`.** The grammar reads each component as a `u64` and
///    `temporal_rs` then multiplies it by the sign as an `i64`, so `P18446744073709551615D`
///    wraps to `-1` days and becomes a *valid* duration (`argument-duration-out-of-range.js`,
///    whose `2^64 - 1` cases are all well past what a `Duration` can hold). What follows the
///    sign is a run of digits, and a fractional component (digits after a `.`) is not an
///    integer component.
/// 2. **A repeated designator**, such as `P1M2M`: `ixdtf`'s part-order check is
///    `previous > unit`, not `previous >= unit`, so a unit may appear twice and the second
///    one silently wins (`argument-string-invalid.js`).
fn validate_duration_string(text: &str) -> Result<(), TemporalError> {
    const MAX: &str = "9223372036854775807";
    let bytes = text.as_bytes();
    let mut index = 0;
    // The date and time sections each have their own designator order: `Y M W D` and `H M S`.
    let mut date_unit = 0u8;
    let mut time_unit = 0u8;
    let mut in_time = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_digit() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            if start > 0 && bytes[start - 1] == b'.' {
                continue;
            }
            let digits = text[start..index].trim_start_matches('0');
            if digits.len() > MAX.len() || (digits.len() == MAX.len() && digits > MAX) {
                return Err(TemporalError::range_error("duration out of range"));
            }
            continue;
        }
        index += 1;
        let unit = match byte.to_ascii_uppercase() {
            b'T' => {
                in_time = true;
                continue;
            }
            b'Y' if !in_time => 1,
            b'M' if !in_time => 2,
            b'W' if !in_time => 3,
            b'D' if !in_time => 4,
            b'H' if in_time => 1,
            b'M' if in_time => 2,
            b'S' if in_time => 3,
            _ => continue,
        };
        let previous = if in_time {
            &mut time_unit
        } else {
            &mut date_unit
        };
        if unit <= *previous {
            return Err(TemporalError::range_error("invalid duration string"));
        }
        *previous = unit;
    }
    Ok(())
}

/// A length of time, as `Temporal.Duration` sees one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Duration {
    inner: temporal_rs::Duration,
}

impl Duration {
    /// The empty duration, i.e. `new Temporal.Duration()`.
    ///
    /// `temporal_rs` cannot build this through `Duration::new` — a partial with every field
    /// unset is a `TypeError` there — but the all-zero duration itself is perfectly valid,
    /// so the constructor path has to go through `new` with ten explicit zeros.
    ///
    /// # Errors
    ///
    /// Never in practice; kept as a `Result` because the underlying constructor validates.
    pub fn blank() -> Result<Self, TemporalError> {
        temporal_rs::Duration::new(0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `new Temporal.Duration(...)`, all ten arguments.
    ///
    /// # Errors
    ///
    /// `RangeError` when the fields disagree in sign, or when a date field exceeds `2^32`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        years: i64,
        months: i64,
        weeks: i64,
        days: i64,
        hours: i64,
        minutes: i64,
        seconds: i64,
        milliseconds: i64,
        microseconds: i128,
        nanoseconds: i128,
    ) -> Result<Self, TemporalError> {
        temporal_rs::Duration::new(
            years,
            months,
            weeks,
            days,
            hours,
            minutes,
            seconds,
            milliseconds,
            microseconds,
            nanoseconds,
        )
        .map(|inner| Self { inner })
        .ours()
    }

    /// `ToTemporalDuration` from a subset of fields, which is what the `Duration`-shaped
    /// argument of `Instant.prototype.add` accepts (`{ hours: 1, nanoseconds: 5 }`).
    ///
    /// # Errors
    ///
    /// `TypeError` when every field is absent — `add({})` must throw rather than add nothing
    /// (`argument-not-object.js` covers the `{}` case explicitly).
    pub fn from_partial(partial: PartialDuration) -> Result<Self, TemporalError> {
        temporal_rs::Duration::from_partial_duration(partial)
            .map(|inner| Self { inner })
            .ours()
    }

    /// `Temporal.Duration.from` for a string.
    ///
    /// # Errors
    ///
    /// `RangeError` for anything that is not an ISO 8601 duration.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, TemporalError> {
        validate_duration_string(text)?;
        temporal_rs::Duration::from_utf8(text.as_bytes())
            .map(|inner| Self { inner })
            .ours()
    }

    /// The `temporal_rs` value, for the sibling types that take one.
    #[must_use]
    pub(crate) fn as_rs(&self) -> &temporal_rs::Duration {
        &self.inner
    }

    /// Wrap one that came back out of `temporal_rs`.
    #[must_use]
    pub(crate) fn from_rs(inner: temporal_rs::Duration) -> Self {
        Self { inner }
    }

    /// The ten fields, in specification order: `[years, months, weeks, days, hours,
    /// minutes, seconds, milliseconds, microseconds, nanoseconds]`.
    ///
    /// One `Vec` rather than ten accessors because every use — the JS getters, the property
    /// order in `resolvedOptions`-style bags, `assertDuration` in `temporalHelpers.js` — is
    /// "all ten in this order", and ten separate calls invite the wrong order.
    #[must_use]
    pub fn fields(&self) -> [i128; 10] {
        [
            i128::from(self.inner.years()),
            i128::from(self.inner.months()),
            i128::from(self.inner.weeks()),
            i128::from(self.inner.days()),
            i128::from(self.inner.hours()),
            i128::from(self.inner.minutes()),
            i128::from(self.inner.seconds()),
            i128::from(self.inner.milliseconds()),
            self.inner.microseconds(),
            self.inner.nanoseconds(),
        ]
    }

    /// `Temporal.Duration.prototype.sign`.
    #[must_use]
    pub fn sign(&self) -> i32 {
        match self.inner.sign() {
            temporal_rs::Sign::Negative => -1,
            temporal_rs::Sign::Zero => 0,
            temporal_rs::Sign::Positive => 1,
        }
    }

    /// `Temporal.Duration.prototype.blank`.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.inner.is_zero()
    }

    /// `Temporal.Duration.prototype.negated`.
    #[must_use]
    pub fn negated(&self) -> Self {
        Self {
            inner: self.inner.negated(),
        }
    }

    /// `Temporal.Duration.prototype.abs`.
    #[must_use]
    pub fn abs(&self) -> Self {
        Self {
            inner: self.inner.abs(),
        }
    }

    /// `Temporal.Duration.prototype.toString`, with no options.
    ///
    /// # Errors
    ///
    /// `RangeError` when the precision options do not resolve. With none given there is
    /// nothing to fail, so this is infallible in practice and left as a `Result` to match
    /// [`temporal_rs::Duration::as_temporal_string`].
    pub fn to_iso_string(&self) -> Result<String, TemporalError> {
        self.inner.as_temporal_string(Default::default()).ours()
    }

    /// `Temporal.Duration.prototype.toString(options)`.
    ///
    /// `temporal_rs`'s `as_temporal_string` takes the same rounding options the `Instant`
    /// `toString` uses, so the binding layer's [`ToStringOptions`] goes straight through —
    /// including the rounding it implies, which is why `toString({smallestUnit: "second"})`
    /// on `PT1.5S` prints `PT1S` and not `PT1.5S`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the options do not resolve or the rounding pushes it out of range.
    pub fn to_iso_string_with(
        &self,
        options: super::ToStringOptions,
    ) -> Result<String, TemporalError> {
        self.inner.as_temporal_string(options.to_rs()).ours()
    }
}

impl Duration {
    /// `Temporal.Duration.prototype.total({ unit })`, with no start point.
    ///
    /// `relative_to` is `None` for every caller phase A had: `Instant.since`/`until` produce
    /// durations with no calendar fields, and `total` on one of those is pure arithmetic.
    ///
    /// # Errors
    ///
    /// `RangeError` for a missing or invalid unit, or when the duration has calendar fields.
    pub fn total(&self, unit: temporal_rs::options::Unit) -> Result<f64, TemporalError> {
        self.total_relative_to(unit, None)
    }

    /// `Temporal.Duration.prototype.total({ unit, relativeTo })`.
    ///
    /// The `relativeTo` is what makes a calendar-bearing duration answerable at all: `P1M` has
    /// no length until a start date says which month
    /// (`PlainDate/prototype/until/roundingmode-half-boundary.js` passes
    /// `{unit: "years", relativeTo: earlier}`).
    ///
    /// # Errors
    ///
    /// `RangeError` for a missing or invalid unit, or when the duration has calendar fields and
    /// no `relativeTo` was given.
    pub fn total_relative_to(
        &self,
        unit: temporal_rs::options::Unit,
        relative_to: Option<super::RelativeTo>,
    ) -> Result<f64, TemporalError> {
        // The `compiled_data` wrapper, not the `_with_provider` form: `TZ_PROVIDER` is
        // private to `temporal_rs`, and these two methods are exactly what the public
        // wrapper exists for.
        self.inner
            .total(unit, relative_to.map(super::RelativeTo::into_rs))
            .map(|finite| finite.as_inner())
            .ours()
    }

    /// `Temporal.Duration.compare(one, two[, options])` for two durations with no calendar
    /// fields.
    ///
    /// # Errors
    ///
    /// `RangeError` when either duration has a calendar field and no `relativeTo` was given.
    pub fn compare(&self, other: &Self) -> Result<i32, TemporalError> {
        self.compare_relative_to(other, None)
    }

    /// `Temporal.Duration.compare` with the `relativeTo` a calendar-bearing duration needs.
    ///
    /// # Errors
    ///
    /// `RangeError` when the comparison is not representable, or when either duration has a
    /// calendar field and `relative_to` is `None`.
    pub fn compare_relative_to(
        &self,
        other: &Self,
        relative_to: Option<super::RelativeTo>,
    ) -> Result<i32, TemporalError> {
        self.inner
            .compare(other.as_rs(), relative_to.map(super::RelativeTo::into_rs))
            .map(|ordering| match ordering {
                core::cmp::Ordering::Less => -1,
                core::cmp::Ordering::Equal => 0,
                core::cmp::Ordering::Greater => 1,
            })
            .ours()
    }

    /// `Temporal.Duration.prototype.round(roundTo)`: round and balance, with the start point
    /// a calendar-bearing duration needs.
    ///
    /// # Errors
    ///
    /// `RangeError` when neither `largestUnit` nor `smallestUnit` was given, when the unit
    /// pair contradicts, or when a calendar unit needs a `relativeTo` that is missing.
    pub fn round(
        &self,
        options: temporal_rs::options::RoundingOptions,
        relative_to: Option<super::RelativeTo>,
    ) -> Result<Self, TemporalError> {
        self.inner
            .round(options, relative_to.map(super::RelativeTo::into_rs))
            .map(Self::from_rs)
            .ours()
    }
}

impl Duration {
    /// `Temporal.Duration.prototype.add`.
    ///
    /// # Errors
    ///
    /// `RangeError` when the two durations disagree in sign or the result is out of range.
    pub fn add(&self, other: &Self) -> Result<Self, TemporalError> {
        self.inner.add(other.as_rs()).map(Self::from_rs).ours()
    }

    /// `Temporal.Duration.prototype.subtract`.
    ///
    /// # Errors
    ///
    /// Same as [`Self::add`].
    pub fn subtract(&self, other: &Self) -> Result<Self, TemporalError> {
        self.inner.subtract(other.as_rs()).map(Self::from_rs).ours()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_is_zero_and_signed_neither_way() {
        let blank = Duration::blank().unwrap();
        assert!(blank.is_zero());
        assert_eq!(blank.sign(), 0);
        assert_eq!(blank.fields(), [0; 10]);
        assert_eq!(blank.to_iso_string().unwrap(), "PT0S");
    }

    #[test]
    fn fields_keep_their_sign() {
        // `-P1DT2H` is one sign across two fields; reading them back must give both
        // negative, which is the whole reason `temporal_rs` stores magnitudes.
        let negative = Duration::from_str("-P1DT2H").unwrap();
        assert_eq!(negative.sign(), -1);
        assert_eq!(negative.fields()[3], -1, "days");
        assert_eq!(negative.fields()[4], -2, "hours");
        assert_eq!(negative.to_iso_string().unwrap(), "-P1DT2H");
    }

    #[test]
    fn negated_flips_every_field() {
        let positive = Duration::from_str("PT1.5S").unwrap();
        let negated = positive.negated();
        assert_eq!(negated.fields()[6], -1, "seconds");
        assert_eq!(negated.fields()[7], -500, "milliseconds");
        assert!(negated.negated() == positive);
    }

    #[test]
    fn mixed_signs_are_rejected() {
        assert!(Duration::new(0, 0, 0, 1, -1, 0, 0, 0, 0, 0).is_err());
    }

    #[test]
    fn an_empty_partial_is_a_type_error() {
        // `instance.add({})` must throw: an empty bag is not "add nothing", it is a bag
        // with no duration in it.
        assert!(Duration::from_partial(PartialDuration::default()).is_err());
        assert!(Duration::from_partial(PartialDuration::default().with_hours(1)).is_ok());
    }
}

#[cfg(test)]
mod round_trip_tests {
    use super::*;

    /// The engine has nowhere to put a `Duration` except a `Value`, and the two lossless
    /// encodings available are the ten fields as `BigInt`s (ten objects per duration) or the
    /// ISO string (one). The string is chosen, so this is the test that says it is lossless
    /// — if a `temporal_rs` upgrade ever normalised `P1Y1M` into something else on the way
    /// out, every method taking a `Duration` would silently see a different value.
    #[test]
    fn the_iso_string_round_trips_every_field() {
        let cases = [
            "PT0S",
            "P1Y2M3W4DT5H6M7.00800901S",
            "-P1Y2M3W4DT5H6M7.00800901S",
            "PT0.000000001S",
            "-PT0.000000001S",
            "P0Y0M0W0DT0.000000001S",
            "PT1.5H",
        ];
        for case in cases {
            let parsed = Duration::from_str(case).unwrap();
            let text = parsed.to_iso_string().unwrap();
            let reparsed = Duration::from_str(&text)
                .unwrap_or_else(|error| panic!("{case:?} came back as {text:?}: {error}"));
            assert_eq!(
                reparsed.fields(),
                parsed.fields(),
                "{case:?} round-tripped through {text:?} with different fields"
            );
        }
    }

    /// `P18446744073709551615D` must be a `RangeError`, not `-1` days: the string parser
    /// reads each component as a `u64` and the sign is applied afterwards as an `i64`, so the
    /// `2^64 - 1` cases of `argument-duration-out-of-range.js` used to wrap.
    #[test]
    fn a_component_over_i64_max_is_out_of_range() {
        for case in [
            "P18446744073709551615Y",
            "P18446744073709551615M",
            "P18446744073709551615W",
            "P18446744073709551615D",
            "PT18446744073709551615H",
            "PT18446744073709551615M",
            "PT18446744073709551615S",
            "-P18446744073709551615D",
            "P00000000000000000000018446744073709551615D",
        ] {
            let error = Duration::from_str(case).expect_err(case);
            assert_eq!(
                error.kind(),
                super::super::error::ErrorKind::Range,
                "{case:?} must be a RangeError"
            );
        }
        // A leading zero run is not an overflow, and neither is a fractional part.
        assert!(Duration::from_str("P00000000000000000000000001D").is_ok());
        assert!(Duration::from_str("PT0.000000001S").is_ok());
    }

    /// The blank duration is the one whose string is not the empty duration's spelling —
    /// `PT0S`, not `P`. Parsing that back has to give zero rather than an error.
    #[test]
    fn blank_survives_the_round_trip() {
        let text = Duration::blank().unwrap().to_iso_string().unwrap();
        assert_eq!(Duration::from_str(&text).unwrap().fields(), [0; 10]);
    }
}
