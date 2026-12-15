//! The option bags `Temporal` reads, as types rather than as loose `Option`s.
//!
//! Every `Temporal` method that takes options reads a *subset* of a fixed vocabulary
//! (`fractionalSecondDigits`, `roundingMode`, `smallestUnit`, `largestUnit`,
//! `roundingIncrement`) **in a fixed order**, and which subset it reads is observable:
//! `Instant/prototype/toString/order-of-operations.js` records the exact sequence of
//! `get`/`toString` calls and compares it against a literal list.
//!
//! That is why the reading lives in the binding layer (it needs `Get` on a `Value`) and
//! only the *result* arrives here. Splitting it the other way round — passing the bag
//! across the boundary — would put the observable order on this side, where nothing can
//! call `toString` on a script object.

use temporal_rs::options::{RoundingMode, Unit};

use super::error::TemporalError;

/// `GetTemporalUnitValuedOption`, resolved to a unit this crate knows.
///
/// **Case-sensitive**, and the plural spelling is a separate accepted form: the reference
/// answers `RangeError` for `"SECOND"`, `"Second"` and `"SECONDS"` and accepts exactly
/// `"second"` and `"seconds"` (`smallestunit-invalid-string.js` lists all three rejections).
/// Lowercasing first — which is what a `to_ascii_lowercase` here would do — makes three
/// cases pass that must fail.
pub fn parse_unit(text: &str) -> Option<Unit> {
    Some(match text {
        "auto" => Unit::Auto,
        "year" | "years" => Unit::Year,
        "month" | "months" => Unit::Month,
        "week" | "weeks" => Unit::Week,
        "day" | "days" => Unit::Day,
        "hour" | "hours" => Unit::Hour,
        "minute" | "minutes" => Unit::Minute,
        "second" | "seconds" => Unit::Second,
        "millisecond" | "milliseconds" => Unit::Millisecond,
        "microsecond" | "microseconds" => Unit::Microsecond,
        "nanosecond" | "nanoseconds" => Unit::Nanosecond,
        _ => return None,
    })
}

/// Whether a unit is one an `Instant` may use: the time units only.
///
/// `Temporal.Instant` has no calendar, so `"year"`/`"month"`/`"week"`/`"day"` are valid
/// options that this type cannot honour. The spec's answer is a `RangeError` — and it is
/// raised *after* the whole options bag has been read
/// (`options-read-before-algorithmic-validation.js`), which is why this is a separate
/// predicate rather than a check inside [`parse_unit`].
#[must_use]
pub fn is_time_unit(unit: Unit) -> bool {
    matches!(
        unit,
        Unit::Hour
            | Unit::Minute
            | Unit::Second
            | Unit::Millisecond
            | Unit::Microsecond
            | Unit::Nanosecond
    )
}

/// `ToTemporalRoundingMode`: the nine strings, plus the aliases the spec folds.
pub fn parse_rounding_mode(text: &str) -> Option<RoundingMode> {
    Some(match text {
        "ceil" => RoundingMode::Ceil,
        "floor" => RoundingMode::Floor,
        "expand" => RoundingMode::Expand,
        "trunc" => RoundingMode::Trunc,
        "halfCeil" => RoundingMode::HalfCeil,
        "halfFloor" => RoundingMode::HalfFloor,
        "halfExpand" => RoundingMode::HalfExpand,
        "halfTrunc" => RoundingMode::HalfTrunc,
        "halfEven" => RoundingMode::HalfEven,
        _ => return None,
    })
}

/// `fractionalSecondDigits`, which is either `"auto"` or an integer in `0..=9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FractionalSecondDigits {
    /// `"auto"` — print as many digits as the value needs.
    Auto,
    /// A fixed number of digits.
    Fixed(u8),
}

impl FractionalSecondDigits {
    /// `GetTemporalFractionalSecondDigitsOption`.
    ///
    /// A non-integral Number is **floored**, not truncated: §GetStringOrNumberOption step 3.b
    /// says `floor(ℝ(value))`, and the difference is observable on negatives —
    /// `fractionalseconddigits-non-integer.js` requires `-0.6` to floor to `-1` (a
    /// `RangeError`) where a truncation would have given `-0` and passed. The `NaN` case is
    /// spelled out because `floor` leaves it `NaN` and `NaN as u8` would be `0`, a silent
    /// pass where `…-nan.js` demands a `RangeError`.
    ///
    /// # Errors
    ///
    /// `RangeError` for a `NaN` or out-of-range number.
    pub fn from_number(number: f64) -> Result<Self, TemporalError> {
        let truncated = number.floor();
        if truncated.is_nan() || !(0.0..=9.0).contains(&truncated) {
            return Err(TemporalError::range_error(
                "fractionalSecondDigits must be 'auto' or 0 through 9",
            ));
        }
        Ok(Self::Fixed(truncated as u8))
    }
}

/// The options `Temporal.Instant.prototype.toString` reads, in the order it reads them.
///
/// `precision: "minute"` is not a `fractionalSecondDigits` value — it comes from
/// `smallestUnit` — so the two are kept apart here and combined into
/// [`temporal_rs::options::ToStringRoundingOptions`] by [`Self::to_rs`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ToStringOptions {
    /// `fractionalSecondDigits`, when it was given as a number.
    pub fractional_second_digits: Option<FractionalSecondDigits>,
    /// `roundingMode`.
    pub rounding_mode: Option<RoundingMode>,
    /// `smallestUnit`.
    pub smallest_unit: Option<Unit>,
}

impl ToStringOptions {
    /// The `temporal_rs` form.
    ///
    /// `smallestUnit` wins over `fractionalSecondDigits` when both are present, which is
    /// §5.3.29 step 5 (`smallestunit-fractionalseconddigits.js` asserts the fold for every
    /// pair it can): the precision is then derived from the unit, and the increment is 1.
    #[must_use]
    pub fn to_rs(self) -> temporal_rs::options::ToStringRoundingOptions {
        let precision = match self.smallest_unit {
            Some(Unit::Minute) => temporal_rs::parsers::Precision::Minute,
            Some(_) | None => match self.fractional_second_digits {
                None | Some(FractionalSecondDigits::Auto) => temporal_rs::parsers::Precision::Auto,
                Some(FractionalSecondDigits::Fixed(digits)) => {
                    temporal_rs::parsers::Precision::Digit(digits)
                }
            },
        };
        temporal_rs::options::ToStringRoundingOptions {
            precision,
            smallest_unit: self.smallest_unit,
            rounding_mode: self.rounding_mode,
        }
    }
}
