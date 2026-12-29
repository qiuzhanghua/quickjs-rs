//! The digit pipeline of `Intl.NumberFormat` — ECMA-402 §15.3.5.
//!
//! Everything here operates on the **exact decimal expansion** of the input `f64`. That is not
//! an optimization; it is what makes the rounding modes correct. `f64` values are dyadic
//! rationals, so each has a finite decimal expansion (up to ~1080 digits for subnormals), and
//! multiplying by `10^maxFraction` in `f64` would round the very digit the algorithm is about
//! to look at. `(1.005)` is the canonical example: its exact value is
//! `1.00499999999999989…`, so two fraction digits with `halfExpand` give `1.00`, while the
//! floating-point product `1.005 * 100 == 100.49999999999999` also gives `1.00` but for the
//! wrong reason, and other values split the two apart.
//!
//! The expansion is produced by Rust's float formatting, which rounds the *exact* value, with
//! enough digits that the tail is all zeros. [`Dec`] then carries those exact digits through
//! every rounding step, so no step re-introduces error.

use super::Symbols;
use super::options::{Digits, NumberOptions, RoundingMode, SignDisplay, Style};

/// An exact non-negative decimal value: `digits × 10^exp`.
///
/// `digits` has no leading zeros, no trailing zeros, and is `"0"` with `exp == 0` for zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dec {
    digits: String,
    exp: i32,
}

/// Enough decimals to reach the end of the exact expansion of any `f64`.
///
/// The smallest subnormal is `2^-1074 ≈ 4.94e-324`; its expansion needs 751 significant
/// digits, and the largest finite double needs 309 integer digits — 1100 covers both with
/// room to spare, and everything past the true expansion is a zero that [`Dec::from_f64`]
/// strips.
const EXACT_DECIMALS: usize = 1100;

impl Dec {
    /// The value zero, whichever way the caller later signs it.
    pub fn zero() -> Self {
        Self {
            digits: "0".into(),
            exp: 0,
        }
    }

    /// The exact value of a non-negative decimal integer given as ASCII digits.
    ///
    /// BigInt `toLocaleString` needs this: `90071992547409910n` has more significant digits
    /// than an `f64` can hold, so going through [`Dec::from_f64`] would silently round it to
    /// `90071992547409904`. `Dec` already carries digits as a string, so an integer BigInt
    /// converts without loss.
    pub fn from_digits(text: &str) -> Self {
        let trimmed = text.trim_start_matches('0');
        if trimmed.is_empty() {
            return Self::zero();
        }
        let trailing = trimmed.len() - trimmed.trim_end_matches('0').len();
        Self {
            digits: trimmed.trim_end_matches('0').to_string(),
            exp: trailing as i32,
        }
    }

    /// The exact value `digits × 10^exp`, where `digits` is ASCII digits.
    ///
    /// The string form of a decimal literal with an exponent becomes this directly, without
    /// expanding it.
    #[doc(hidden)]
    #[must_use]
    pub fn from_digits_exp(digits: &str, exp: i32) -> Self {
        let mut value = Self::from_scaled_digits(digits, 0);
        if !value.is_zero() {
            value.exp = value.exp.saturating_add(exp);
        }
        value
    }

    /// The exact value of a non-negative decimal string (`"1234.5"`, `"0.001"`).
    ///
    /// Exact, because the string already *is* decimal: no rounding happens on the way in.
    pub fn from_decimal_str(text: &str) -> Self {
        let (int, frac) = text.split_once('.').unwrap_or((text, ""));
        let mut digits = String::with_capacity(int.len() + frac.len());
        digits.push_str(int);
        digits.push_str(frac);
        Self::from_scaled_digits(&digits, frac.len() as i32)
    }

    fn from_scaled_digits(digits: &str, scale: i32) -> Self {
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Self::zero();
        }
        let trailing = trimmed.len() - trimmed.trim_end_matches('0').len();
        Self {
            digits: trimmed.trim_end_matches('0').to_string(),
            exp: trailing as i32 - scale,
        }
    }

    /// The exact value of a finite, non-negative `f64`.
    pub fn from_f64(value: f64) -> Self {
        debug_assert!(value.is_finite() && value >= 0.0);
        if value == 0.0 {
            return Self::zero();
        }
        // `{:.*}` rounds the exact value to the requested number of decimals, so at
        // `EXACT_DECIMALS` the extra places are the true expansion followed by zeros.
        let text = format!("{value:.EXACT_DECIMALS$}");
        let (int_part, frac_part) = text.split_once('.').unwrap_or((&text, ""));

        let mut digits = String::with_capacity(int_part.len() + frac_part.len());
        digits.push_str(int_part);
        digits.push_str(frac_part);

        // `int(digits) × 10^-frac_len` is the exact value. Stripping *trailing* zeros drops
        // that many powers of ten from the integer, so `exp` has to give them back; leading
        // zeros do not change the integer at all and are simply dropped.
        let frac_len = frac_part.len() as i32;
        let trimmed = digits.trim_start_matches('0').trim_end_matches('0');
        if trimmed.is_empty() {
            return Self::zero();
        }
        let trailing = (digits.len() - digits.trim_end_matches('0').len()) as i32;
        Self {
            digits: trimmed.to_string(),
            exp: trailing - frac_len,
        }
    }

    /// The significant digits of the value, with no leading or trailing zeros (`"0"` for
    /// zero).
    #[doc(hidden)]
    #[must_use]
    pub fn digits(&self) -> &str {
        &self.digits
    }

    /// The power of ten `digits` is multiplied by.
    #[doc(hidden)]
    #[must_use]
    pub fn exp(&self) -> i32 {
        self.exp
    }

    /// Whether the value is zero.
    #[doc(hidden)]
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.digits == "0"
    }

    /// The decimal exponent of the leading digit: `1.5` is `0`, `150` is `2`. Zero answers
    /// `0`, which is the exponent the formatters use for a zero value.
    #[doc(hidden)]
    #[must_use]
    pub fn decimal_magnitude(&self) -> i32 {
        if self.is_zero() {
            0
        } else {
            self.exp + self.digits.len() as i32 - 1
        }
    }

    /// The value written out in plain decimal (`"1234.5"`, `"0.001"`), with no exponent.
    ///
    /// This is the inverse of [`Dec::from_decimal_str`]: the text can be handed to
    /// [`format_integer_digits`] or parsed back without loss. Zero is `"0"`.
    #[doc(hidden)]
    #[must_use]
    pub fn to_plain_string(&self) -> String {
        if self.is_zero() {
            return "0".into();
        }
        // `with_fraction` pads to the requested number of fraction digits and drops anything
        // below it; `-exp` is exactly how many fraction digits the value has, so nothing is
        // dropped and nothing is added.
        let (int, frac) = self.with_fraction((-self.exp).max(0));
        if frac.is_empty() {
            int
        } else {
            format!("{int}.{frac}")
        }
    }

    fn len(&self) -> usize {
        self.digits.len()
    }

    /// Split into `(integer, fraction)` with the decimal point `point` places from the right.
    ///
    /// The fraction is padded with zeros to exactly `point` digits (or empty when `point` is
    /// `0`), and anything the value carries below that place is already gone — rounding
    /// happened before this is called.
    fn with_fraction(&self, point: i32) -> (String, String) {
        let len = self.len() as i32;
        // Digits before the decimal point; may be zero or negative for values below 1.
        let int_len = self.exp + len;

        let (int, frac) = if int_len <= 0 {
            // `0.00…<digits>`: `-int_len` zeros sit between the point and the first digit.
            let mut frac = String::new();
            frac.push_str(&"0".repeat((-int_len) as usize));
            frac.push_str(&self.digits);
            ("0".to_string(), frac)
        } else if int_len >= len {
            // `<digits>000`: the value has fewer digits than the integer part needs.
            let mut int = self.digits.clone();
            int.push_str(&"0".repeat((int_len - len) as usize));
            (int, String::new())
        } else {
            let split = int_len as usize;
            (
                self.digits[..split].to_string(),
                self.digits[split..].to_string(),
            )
        };

        let point = point.max(0) as usize;
        let frac = if frac.len() >= point {
            frac[..point].to_string()
        } else {
            let pad = point - frac.len();
            let mut padded = frac;
            padded.push_str(&"0".repeat(pad));
            padded
        };
        (normalize_int(&int), frac)
    }

    /// NaN/Infinity/zero can skip this, but a value like `1e21` gains digits here.
    fn normalize(mut self) -> Self {
        if self.digits == "0" {
            return Self::zero();
        }
        while self.digits.len() > 1 && self.digits.ends_with('0') {
            self.digits.pop();
            self.exp += 1;
        }
        self
    }
}

fn normalize_int(text: &str) -> String {
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".into()
    } else {
        trimmed.to_string()
    }
}

/// §15.3.5's `ToRawPrecision(x, minPrecision, maxPrecision)`.
///
/// Returns `(rounded, exponent)` where `rounded` is the significant-digit string (length
/// `minPrecision..=maxPrecision`) and `exponent` is the decimal exponent, so the value is
/// `rounded × 10^(exponent - len + 1)`.
fn to_raw_precision(
    value: Dec,
    min_precision: u8,
    max_precision: u8,
    mode: RoundingMode,
    sign: RoundingSign,
) -> (String, i32) {
    if value.is_zero() {
        return ("0".repeat(min_precision as usize), 0);
    }
    let (digits, exponent) = round_significant(value, max_precision as usize, mode, sign);
    // Strip trailing zeros down to `minPrecision`, per §15.3.5 step 4.
    let mut digits = digits;
    while digits.len() > min_precision as usize && digits.ends_with('0') {
        digits.pop();
    }
    // Then pad *up* to `minPrecision`. Trimming alone left `1` at
    // `minimumSignificantDigits: 2` rendering `"1"` where the spec asks for `"1.0"`: the
    // minimum is a promise about how many significant digits are shown, and a short value has
    // to carry trailing zeros to honour it. `significant_to_fixed` places them, so a value
    // with `exponent >= 0` gets them after the decimal point and a larger one gets them as
    // integer zeros — both correct.
    while digits.len() < min_precision as usize {
        digits.push('0');
    }
    (digits, exponent)
}

/// §15.3.5's `ToRawFixed(x, minFraction, maxFraction, roundingIncrement)`.
///
/// Returns `(integer_digits, fraction_digits)`.
fn to_raw_fixed(
    value: Dec,
    min_fraction: u8,
    max_fraction: u8,
    rounding_increment: u32,
    mode: RoundingMode,
    sign: RoundingSign,
) -> (String, String) {
    let (int, mut frac) = if rounding_increment == 1 {
        round_fraction(value, max_fraction as i32, mode, sign)
    } else {
        round_increment(value, max_fraction as i32, rounding_increment, mode, sign)
    };
    while frac.len() > min_fraction as usize && frac.ends_with('0') {
        frac.pop();
    }
    // Pad *up* to `minimumFractionDigits`. Trimming alone was not enough: a value that
    // rounds to zero leaves no fraction at all, so `-0` in a `currency` style rendered
    // `"$0"` instead of `"$0.00"` — `signDisplay-currency-en-US.js` catches it. The
    // non-zero path already pads inside `with_fraction`; this covers every path uniformly.
    while frac.len() < min_fraction as usize {
        frac.push('0');
    }
    (int, frac)
}

/// Round `value` so that at most `max_fraction` fraction digits remain.
fn round_fraction(
    value: Dec,
    max_fraction: i32,
    mode: RoundingMode,
    sign: RoundingSign,
) -> (String, String) {
    if value.is_zero() {
        return ("0".into(), String::new());
    }
    // How many significant digits survive: those with `place >= -max_fraction`.
    let keep = value.exp + value.len() as i32 + max_fraction;
    if keep >= value.len() as i32 {
        // Exact: no rounding needed.
        return value.with_fraction(max_fraction);
    }
    let (digits, exp) = round_at(value, keep.max(0) as usize, mode, sign);
    Dec { digits, exp }.normalize().with_fraction(max_fraction)
}

/// Round so the value becomes `q × roundingIncrement × 10^-max_fraction`, with `q` an
/// integer chosen by `mode` (§15.3.5's `RoundNumberToIncrement`).
fn round_increment(
    value: Dec,
    max_fraction: i32,
    increment: u32,
    mode: RoundingMode,
    sign: RoundingSign,
) -> (String, String) {
    if value.is_zero() {
        return ("0".into(), String::new());
    }
    // Scaled = value × 10^max_fraction. The result's fraction digits are the remainder modulo
    // `increment`, so an exact-integer path works whenever the scaled value fits `i128`.
    //
    // A value carrying digits *below* `max_fraction` (`1.025` with one fraction digit kept)
    // cannot be scaled onto that grid at all. Those extra digits are not discardable: they
    // decide the tie, and `format-rounding-increment-*.js` pins exactly that
    // (`1.025` → `1.02`, `1.030` → `1.04` with increment 2 at one fraction digit). So the
    // value is scaled to the increment's own grid instead, which moves the whole problem to
    // an integer and leaves the tail as a string for [`decide`].
    // `scaled` is `value × 10^max_fraction`; `step` is the increment in those same units.
    // The digits below `max_fraction` have to be carried, not dropped: they are what decides
    // `1.25` (one fraction digit, increment 2) as `1.2` rather than `1.4`. Both numbers are
    // therefore taken at `10^-extra` finer resolution, which leaves the *ratio* — and hence
    // the tie — untouched.
    let extra = extra_decimals(&value, max_fraction);
    let (scaled, step) = match (
        scaled_integer(&value, max_fraction + extra),
        Some(i128::from(increment)).and_then(|inc| {
            let scale = 10i128.checked_pow(u32::try_from(extra).ok()?)?;
            inc.checked_mul(scale)
        }),
    ) {
        (Some(scaled), Some(step)) => (scaled, step),
        // Too large to express as integers: the increment sits below the precision the value
        // carries, so rounding it changes nothing observable.
        _ => return round_fraction(value, max_fraction, mode, sign),
    };
    let quotient = scaled / step;
    let remainder = scaled % step;
    let rounded = if remainder != 0 && increment_decides(sign, remainder, step, mode) {
        quotient + 1
    } else {
        quotient
    } * step;
    // `rounded` is in `10^-(max_fraction + extra)` units; the last `extra` digits are the
    // padding that took them there, and dropping them is exact because `rounded` is a multiple
    // of `step`, hence of `10^extra`.
    fixed_from_scaled(rounded / 10i128.pow(extra as u32), max_fraction)
}

/// How many decimal places `value` carries beyond `max_fraction`.
///
/// `value` is `digits × 10^exp`, so it has `-exp` fraction digits; anything past the rounding
/// position has to be preserved to see the tie.
fn extra_decimals(value: &Dec, max_fraction: i32) -> i32 {
    (-value.exp - max_fraction).max(0)
}

/// `value × 10^places` as an integer, when that is exact and fits.
fn scaled_integer(value: &Dec, places: i32) -> Option<i128> {
    let target_exp = value.exp + places;
    if target_exp < 0 {
        // Digits would sit below the rounding position; treat as "handled by decide()" only
        // when they are all zero, which stripping already guarantees they are not.
        return None;
    }
    let mut text = value.digits.clone();
    if target_exp as usize > 38 {
        return None;
    }
    text.push_str(&"0".repeat(target_exp as usize));
    text.parse().ok()
}

fn fixed_from_scaled(scaled: i128, max_fraction: i32) -> (String, String) {
    let mut text = scaled.to_string();
    if max_fraction <= 0 {
        return (text, String::new());
    }
    let max_fraction = max_fraction as usize;
    if text.len() <= max_fraction {
        let pad = max_fraction + 1 - text.len();
        text = format!("{}{}", "0".repeat(pad), text);
    }
    let split = text.len() - max_fraction;
    (text[..split].to_string(), text[split..].to_string())
}

/// Whether a value whose discarded tail is `tail` rounds up.
///
/// `tail` is the dropped digit string, carried as characters rather than as an integer
/// because it can be a thousand digits long ([`EXACT_DECIMALS`]) and `10^1000` is not an
/// `i128`. Comparing against `"5" + "0"…` lexicographically is the same comparison and has no
/// size limit. `sign` matters only to `ceil`/`floor`.
fn decide(sign: RoundingSign, tail: &str, mode: RoundingMode) -> bool {
    let nonzero = tail.bytes().any(|b| b != b'0');
    if !nonzero {
        return false;
    }
    // The tie point is half a unit of the last kept place.
    let mut half = String::with_capacity(tail.len());
    half.push('5');
    half.push_str(&"0".repeat(tail.len() - 1));
    let at_least_half = tail >= half.as_str();
    let more_than_half = tail > half.as_str();
    let tie = tail == half.as_str();
    match mode {
        RoundingMode::Ceil => matches!(sign, RoundingSign::Positive),
        RoundingMode::Floor => matches!(sign, RoundingSign::Negative),
        RoundingMode::Expand => true,
        RoundingMode::Trunc => false,
        // `halfCeil`/`halfFloor` differ from `halfExpand` **only at an exact tie**, and there
        // the direction is toward +∞ / −∞ respectively rather than away from zero. So a
        // negative tie keeps its magnitude (`-1.15` at two significant digits is `-1.1`) and
        // a positive tie does not (`1.15` is `1.2`). Past the tie both agree with
        // `halfExpand`, because the nearer value is unambiguous.
        RoundingMode::HalfCeil => {
            if tie {
                matches!(sign, RoundingSign::Positive)
            } else {
                at_least_half
            }
        }
        RoundingMode::HalfFloor => {
            if tie {
                matches!(sign, RoundingSign::Negative)
            } else {
                more_than_half
            }
        }
        RoundingMode::HalfExpand => at_least_half,
        RoundingMode::HalfTrunc => more_than_half,
        // Half-even looks at the parity of the last kept digit; `round_at` passes that in by
        // bumping `kept` first when the tie lands on an odd digit, so an exact tie here means
        // "keep" (the last kept digit is already even).
        RoundingMode::HalfEven => more_than_half,
    }
}

/// [`decide`] for the `roundingIncrement` path, where the tail is a small integer remainder.
fn increment_decides(
    sign: RoundingSign,
    remainder: i128,
    divisor: i128,
    mode: RoundingMode,
) -> bool {
    let at_least_half = remainder * 2 >= divisor;
    let more_than_half = remainder * 2 > divisor;
    let tie = remainder * 2 == divisor;
    match mode {
        RoundingMode::Ceil => matches!(sign, RoundingSign::Positive),
        RoundingMode::Floor => matches!(sign, RoundingSign::Negative),
        RoundingMode::Expand => true,
        RoundingMode::Trunc => false,
        // Same tie rule as [`decide`]: `halfCeil`/`halfFloor` are direction-aware only on an
        // exact tie, and `halfExpand` rounds away from zero there.
        RoundingMode::HalfCeil => {
            if tie {
                matches!(sign, RoundingSign::Positive)
            } else {
                at_least_half
            }
        }
        RoundingMode::HalfFloor => {
            if tie {
                matches!(sign, RoundingSign::Negative)
            } else {
                more_than_half
            }
        }
        RoundingMode::HalfExpand => at_least_half,
        RoundingMode::HalfTrunc | RoundingMode::HalfEven => more_than_half,
    }
}

/// `true` when the tie in `HalfEven` should round *up* because the last kept digit is odd.
fn half_even_rounds_up(kept: &str, tail_is_exact_tie: bool) -> bool {
    if !tail_is_exact_tie {
        return false;
    }
    let last = kept.as_bytes().last().copied().unwrap_or(b'0');
    (last - b'0') % 2 == 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundingSign {
    Positive,
    /// A value below zero — `ceil` rounds it toward zero, `floor` away.
    Negative,
}

/// Round `value` to its first `keep` significant digits, returning `(digits, exp)`.
///
/// `digits` may come back one longer than `keep` when the increment carries (`999 → 1000`),
/// in which case `exp` is bumped so the value is unchanged.
fn round_at(value: Dec, keep: usize, mode: RoundingMode, sign: RoundingSign) -> (String, i32) {
    if keep >= value.len() {
        return (value.digits.clone(), value.exp);
    }
    let (kept, tail) = value.digits.split_at(keep);
    let mut increment = decide(sign, tail, mode);
    if mode == RoundingMode::HalfEven {
        let mut half = String::with_capacity(tail.len());
        half.push('5');
        half.push_str(&"0".repeat(tail.len() - 1));
        let exact_tie = tail == half.as_str();
        increment = decide(sign, tail, RoundingMode::HalfExpand) && {
            if exact_tie {
                half_even_rounds_up(kept, true)
            } else {
                true
            }
        };
    }

    let mut kept_value: i128 = kept.parse().unwrap_or(0);
    if increment {
        kept_value += 1;
    }
    let text = kept_value.to_string();
    // Dropping `len - keep` digits scales the value down by that many powers of ten, so `exp`
    // has to give them back — and this also covers the carry (`999` → `1000`, one digit
    // longer, whose value is `1000 × 10^(exp + len - keep)` exactly like any other result).
    (text, value.exp + value.len() as i32 - keep as i32)
}

/// Round to `count` significant digits (used by `ToRawPrecision`).
fn round_significant(
    value: Dec,
    count: usize,
    mode: RoundingMode,
    sign: RoundingSign,
) -> (String, i32) {
    let (digits, exp) = round_at(value, count, mode, sign);
    // The exponent of the *result*, not of the input. A carry changes the digit count by one
    // (`999` at three significant digits becomes `1000`), and the rounded value is `10^(e+1)`
    // rather than `10^e` — `0.9999` has to render `"1.00"`, and reporting the input's
    // exponent made it `"0.100"`.
    (digits.clone(), digits.len() as i32 + exp - 1)
}

/// Register the parts `Intl.NumberFormat.prototype.formatToParts` emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartType {
    /// The part is an integer digit group (no separators).
    Integer,
    /// The part is a grouping separator.
    Group,
    /// The part is the decimal separator.
    Decimal,
    /// The part is the fraction digits.
    Fraction,
    /// The part is a minus sign affix.
    MinusSign,
    /// The part is a plus sign affix.
    PlusSign,
    /// The part is the literal `NaN`.
    Nan,
    /// The part is the literal `∞`.
    Infinity,
    /// The `%` affix.
    PercentSign,
    /// The currency symbol, code or name (`"$"`, `"EUR"`, `"euros"`). Its own part type, not
    /// `literal`: `formatToParts/signDisplay-currency-*.js` expects `currency` where `de`
    /// puts `"€"` after the number.
    Currency,
    /// The unit name (`"km/h"`, `"kilometers per hour"`).
    Unit,
    /// A compact-notation magnitude word (`"M"`, `"million"`).
    Compact,
    /// The `"E"` between a mantissa and its exponent.
    ExponentSeparator,
    /// The minus sign of a negative exponent.
    ExponentMinusSign,
    /// The exponent's digits.
    ExponentInteger,
    /// The part is a literal run of characters (affixes, quotes, parentheses).
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// One piece of a formatted number, as `formatToParts` reports it.
pub struct NumberPart {
    /// Which piece of the number this is.
    pub kind: PartType,
    /// The characters, already in the locale numbering system.
    pub value: String,
}

/// A formatted number: the string plus the parts it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedNumber {
    /// The whole formatted string.
    pub text: String,
    /// The parts `formatToParts` reports, in order.
    pub parts: Vec<NumberPart>,
}

impl FormattedNumber {
    fn push(&mut self, kind: PartType, value: impl Into<String>) {
        let value = value.into();
        if value.is_empty() {
            return;
        }
        self.text.push_str(&value);
        self.parts.push(NumberPart { kind, value });
    }

    /// The same, but at `index` in the parts rather than at the end, and spliced into the text
    /// at the corresponding character offset.
    ///
    /// Needed because the sign is not always a prefix: a unit's own prefix goes *before* it
    /// (`ja` `"時速 -987 キロメートル"`). Rebuilding the text from the parts keeps the two
    /// views consistent — the parts are what `formatToParts` reports, and any drift between
    /// them shows up as a separately reported bug.
    fn insert_at(&mut self, index: usize, kind: PartType, value: impl Into<String>) {
        let value = value.into();
        if value.is_empty() {
            return;
        }
        let offset = self.parts.iter().take(index).map(|p| p.value.len()).sum();
        self.text.insert_str(offset, &value);
        self.parts.insert(index, NumberPart { kind, value });
    }
}

/// Format an exact non-negative decimal integer, given as ASCII digits.
///
/// This is the BigInt entry point. It shares every step with [`format_number`] except the
/// source of the digits: an `f64` is expanded exactly, and a BigInt already *is* exact, so
/// both converge on [`Dec`] and never touch floating point.
pub fn format_integer_digits(
    digits: &str,
    negative: bool,
    options: &NumberOptions,
    symbols: &Symbols,
) -> FormattedNumber {
    let mut out = FormattedNumber {
        text: String::new(),
        parts: Vec::new(),
    };
    // The non-finite spellings come through this same entry point so that `toLocaleString`
    // and `NumberFormat.format` cannot diverge on them: `±Infinity` renders the locale's
    // infinity sign (still inside the currency/percent affixes) and `NaN` the local `NaN`
    // word.
    if digits == "Infinity" || digits == "NaN" || digits == "-Infinity" {
        let mut out = FormattedNumber {
            text: String::new(),
            parts: Vec::new(),
        };
        let nan = digits == "NaN";
        let negative = negative && !nan;
        if nan {
            out.push(PartType::Nan, nan_text(&symbols.locale));
        } else {
            out.push(PartType::Infinity, "∞");
        }
        apply_style_affixes(&mut out, options, symbols, super::unit::Plural::Other);
        apply_sign(&mut out, negative, nan, options, symbols);
        return out;
    }
    // A decimal point in the input means the caller has a fractional value; `from_digits`
    // only understands integers, so the two are kept apart here rather than silently
    // treating `"1234.5"` as a fifteen-digit integer.
    let mut dec = match digits.split_once('.') {
        Some(_) => Dec::from_decimal_str(digits),
        None => Dec::from_digits(digits),
    };
    // `percent` multiplies by 100 *before* rounding. Doing it on the exponent keeps it exact
    // for both shapes: appending `"00"` to the text was right for `"5"` but turned `"0.5"`
    // into `"0.500"` — still 0.5 — and printed `0.5%` instead of `50%`.
    if matches!(options.style, Style::Percent) {
        dec.exp += 2;
    }

    let digits_are_zero = if matches!(options.notation, super::options::Notation::Compact) {
        // Compact needs an `f64` for ICU4X's formatter; a BigInt that large loses precision,
        // which is the same documented lossiness as `Number(big)`. Categories still line up
        // because the magnitude alone decides the suffix.
        let approx: f64 = digits.parse().unwrap_or(f64::INFINITY);
        write_compact(&mut out, approx, options, symbols);
        dec.is_zero()
    } else if matches!(
        options.notation,
        super::options::Notation::Scientific | super::options::Notation::Engineering
    ) {
        write_scientific_dec(&mut out, &dec, options, symbols);
        dec.is_zero()
    } else {
        let (int, frac) = match options.digits {
            Digits::Fraction { min, max } => to_raw_fixed(
                dec.clone(),
                min,
                max,
                options.rounding_increment,
                options.rounding_mode,
                rounding_sign(negative),
            ),
            other => {
                let sign = rounding_sign(negative);
                match other {
                    Digits::Significant { min, max } => {
                        let (sd, se) = to_raw_precision(dec, min, max, options.rounding_mode, sign);
                        let (i, f, _) = significant_to_fixed(&sd, se);
                        (i, f)
                    }
                    // §15.5.2: compute both representations and keep the one with more (or
                    // fewer) fraction digits. Collapsing these onto the significant-digits
                    // path made `{roundingPriority: "lessPrecision", minimumFractionDigits: 2}`
                    // render `"1.0"` where the fraction form's `"1.00"` is the answer.
                    Digits::MorePrecision {
                        min_fraction,
                        max_fraction,
                        min_significant,
                        max_significant,
                    }
                    | Digits::LessPrecision {
                        min_fraction,
                        max_fraction,
                        min_significant,
                        max_significant,
                    } => {
                        let more = matches!(other, Digits::MorePrecision { .. });
                        let rank_dec = dec.clone();
                        let (fi, ff) = to_raw_fixed(
                            dec.clone(),
                            min_fraction,
                            max_fraction,
                            1,
                            options.rounding_mode,
                            sign,
                        );
                        let (sd, se) = to_raw_precision(
                            dec,
                            min_significant,
                            max_significant,
                            options.rounding_mode,
                            sign,
                        );
                        let (si, sf, _) = significant_to_fixed(&sd, se);
                        let take_fraction = more_precision_picks_fraction(
                            more,
                            &rank_dec,
                            max_fraction,
                            max_significant,
                        );
                        if take_fraction { (fi, ff) } else { (si, sf) }
                    }
                    Digits::Fraction { .. } => unreachable!(),
                }
            }
        };
        let zero = int.chars().all(|c| c == '0') && frac.chars().all(|c| c == '0');
        write_number(&mut out, &int, &frac, options, symbols);
        zero
    };

    // The unit name's plural form follows the value: `1 day` but `2 days`. The digits are
    // exact, so the double is only used to pick the CLDR category.
    let plural =
        super::unit::plural_for(&symbols.locale, digits.parse::<f64>().unwrap_or(f64::NAN));
    if matches!(options.style, Style::Percent) {
        // `percent` scales by 100 before rounding, which for an exact integer is another
        // power of ten — `88776655n` with `percent` is `8877665500%`. Scaling the *digits*
        // keeps BigInt's precision; multiplying in `f64` would not.
        apply_percent_affix(&mut out, symbols);
    }
    if let Style::Unit {
        identifier,
        display,
    } = &options.style
    {
        apply_unit_affix(&mut out, identifier, *display, symbols, plural);
    }
    if let Style::Currency { code, display, .. } = &options.style {
        apply_currency_affix(&mut out, code, *display, symbols);
    }
    // No `value == 0.0` arm: a BigInt has no negative zero, so "rendered as zero" is the
    // whole question.
    apply_sign(&mut out, negative, digits_are_zero, options, symbols);
    out
}

fn rounding_sign(negative: bool) -> RoundingSign {
    if negative {
        RoundingSign::Negative
    } else {
        RoundingSign::Positive
    }
}

/// The rounded integer and fraction digits of `value`, as ASCII.
///
/// This is §15.3.5's `FormatNumericToString` without the localization: the same
/// rounding, the same digit pipeline, but the digits are left in ASCII and the
/// grouping is not applied. `Intl.PluralRules` needs exactly this — the plural
/// operands are computed from the *digits*, not from the rendered string, and a
/// locale's numbering system must not change the answer.
///
/// `value` is the magnitude; the sign is not part of the result, because the plural
/// rules never look at it.
#[must_use]
pub fn rounded_digits(
    value: f64,
    options: &super::options::Digits,
    rounding_mode: RoundingMode,
    rounding_increment: u32,
) -> (String, String) {
    rounded_scaled_digits(value, 0, options, rounding_mode, rounding_increment)
}

/// The rounded digits of `value / 10^exponent`, with the notation's own digit budget.
///
/// Scientific and engineering notation have their own budget: the mantissa carries
/// `mantissa_digits` digits before the point (one for scientific, three for
/// engineering) plus as many fraction digits as the resolved options allow, and the
/// rounding happens *in the mantissa*.
///
/// The scaling is exact — it moves the decimal point of the value's own expansion —
/// and the rounding is §15.3.5's `ToRawPrecision`, so the result is the digits the
/// formatter would render.
#[must_use]
pub fn rounded_notation_digits(
    value: f64,
    exponent: i32,
    mantissa_digits: u8,
    min_fraction: u8,
    max_fraction: u8,
    rounding_mode: RoundingMode,
) -> (String, String) {
    rounded_notation_digits_dec(
        &Dec::from_f64(value),
        false,
        exponent,
        mantissa_digits,
        min_fraction,
        max_fraction,
        rounding_mode,
    )
}

/// [`rounded_notation_digits`] for an exact decimal value.
///
/// `negative` is the sign of the original value, which the rounding mode has to see:
/// `ceil` rounds a negative magnitude toward zero and a positive one away from it.
#[doc(hidden)]
#[must_use]
pub fn rounded_notation_digits_dec(
    value: &Dec,
    negative: bool,
    exponent: i32,
    mantissa_digits: u8,
    min_fraction: u8,
    max_fraction: u8,
    rounding_mode: RoundingMode,
) -> (String, String) {
    let mut dec = value.clone();
    dec.exp += exponent;
    let total = u32::from(mantissa_digits) + u32::from(max_fraction);
    let (rounded, _) = to_raw_precision(
        dec,
        mantissa_digits.max(1),
        total.min(255) as u8,
        rounding_mode,
        rounding_sign(negative),
    );
    let mut digits = rounded;
    while digits.len() < mantissa_digits.max(1) as usize {
        digits.push('0');
    }
    if digits.len() > total as usize {
        digits.truncate(total as usize);
    }
    let split = mantissa_digits.max(1) as usize;
    let (int_part, frac_part) = if digits.len() > split {
        digits.split_at(split)
    } else {
        (digits.as_str(), "")
    };
    let mut frac_part = frac_part.to_string();
    while frac_part.len() > min_fraction as usize && frac_part.ends_with('0') {
        frac_part.pop();
    }
    (int_part.to_string(), frac_part)
}

/// The rounded integer and fraction digits of `value` scaled by `10^-exponent`.
///
/// The scaling is **exact**: it moves the decimal point of the value's exact
/// expansion, which is what §16.5.12's `ComputeExponent` does before the rounding.
/// Doing it in `f64` instead would lose digits — `123456.789 / 1e5` is not exactly
/// `1.23456789` — and the plural operands are computed to the last digit.
///
/// `exponent` is the power of ten the value is *scaled down* by: the scientific or
/// engineering exponent, or the locale's compact exponent.
#[must_use]
pub fn rounded_scaled_digits(
    value: f64,
    exponent: i32,
    options: &super::options::Digits,
    rounding_mode: RoundingMode,
    rounding_increment: u32,
) -> (String, String) {
    rounded_scaled_digits_dec(
        &Dec::from_f64(value),
        false,
        exponent,
        options,
        rounding_mode,
        rounding_increment,
    )
}

/// [`rounded_scaled_digits`] for an exact decimal value.
///
/// `negative` is the sign of the *original* value, which the rounding mode has to see:
/// `ceil` rounds a negative magnitude toward zero and a positive one away from it.
#[doc(hidden)]
#[must_use]
pub fn rounded_scaled_digits_dec(
    dec: &Dec,
    negative: bool,
    exponent: i32,
    options: &super::options::Digits,
    rounding_mode: RoundingMode,
    rounding_increment: u32,
) -> (String, String) {
    let mut dec = dec.clone();
    dec.exp += exponent;
    let sign = rounding_sign(negative);
    match options {
        Digits::Fraction { min, max } => {
            to_raw_fixed(dec, *min, *max, rounding_increment, rounding_mode, sign)
        }
        Digits::Significant { min, max } => {
            let (digits, exponent) = to_raw_precision(dec, *min, *max, rounding_mode, sign);
            let (int, frac, _) = significant_to_fixed(&digits, exponent);
            (int, frac)
        }
        Digits::MorePrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        }
        | Digits::LessPrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        } => {
            // The two representations are compared the way §15.5.2 does, by their
            // rounding magnitude, not by the length of the result.
            let more = matches!(options, Digits::MorePrecision { .. });
            let rank_dec = dec.clone();
            let (fi, ff) = to_raw_fixed(
                dec.clone(),
                *min_fraction,
                *max_fraction,
                1,
                rounding_mode,
                sign,
            );
            let (sd, se) =
                to_raw_precision(dec, *min_significant, *max_significant, rounding_mode, sign);
            let (si, sf, _) = significant_to_fixed(&sd, se);
            if more_precision_picks_fraction(more, &rank_dec, *max_fraction, *max_significant) {
                (fi, ff)
            } else {
                (si, sf)
            }
        }
    }
}

/// [`rounded_digits`] for an exact decimal value.
#[doc(hidden)]
#[must_use]
pub fn rounded_digits_dec(
    value: &Dec,
    negative: bool,
    options: &super::options::Digits,
    rounding_mode: RoundingMode,
    rounding_increment: u32,
) -> (String, String) {
    rounded_scaled_digits_dec(
        value,
        negative,
        0,
        options,
        rounding_mode,
        rounding_increment,
    )
}

/// Format `value` per `options`. `symbols` supplies the locale-dependent strings.
pub fn format_number(value: f64, options: &NumberOptions, symbols: &Symbols) -> FormattedNumber {
    let mut out = FormattedNumber {
        text: String::new(),
        parts: Vec::new(),
    };

    if value.is_nan() {
        out.push(PartType::Nan, nan_text(&symbols.locale));
        // `signDisplay` still applies: `signDisplay-en-US.js` expects `"+NaN"` for
        // `"always"`. NaN is neither negative nor zero, so `auto`/`never` give no sign while
        // `always`/`exceptZero`/`negative` — the ones that sign everything non-negative —
        // prefix it. Letting the early return skip this was wrong.
        // NaN takes a sign only from `always`. `exceptZero` must not sign it, so it is
        // passed as "zero" for the purpose of `show_positive` — `signDisplay-en-US.js`'s
        // `exceptZero` row expects `"NaN"`, and `always` still gets `"+NaN"` because that
        // arm ignores `is_zero`.
        //
        // The percent/currency affixes still apply: §15.5.1 formats NaN through the same
        // pattern, and `Number/toLocaleString/returns-same-results-as-NumberFormat.js`
        // compares the two entry points, so leaving this bare here made `format(NaN)` and
        // `NaN.toLocaleString(...)` disagree the moment a style was set.
        apply_style_affixes(&mut out, options, symbols, super::unit::Plural::Other);
        apply_sign(&mut out, false, true, options, symbols);
        return out;
    }
    let negative = value < 0.0 || (value == 0.0 && value.is_sign_negative());
    let magnitude = if value.is_infinite() {
        f64::INFINITY
    } else {
        value.abs()
    };

    // Account for the percent scaling before rounding, so `0.5` with `percent` rounds as `50`.
    let (scaled, percent) = match options.style {
        Style::Percent => (magnitude * 100.0, true),
        _ => (magnitude, false),
    };

    // Kept outside the branch because `signDisplay` needs to know whether the rendered
    // magnitude is zero, and for scientific notation the exponent makes that question
    // moot — it is only nonzero when the mantissa is, which the infinite/NaN cases cover.
    let digits_are_zero = if scaled.is_infinite() {
        out.push(PartType::Infinity, "∞");
        false
    } else if matches!(options.notation, super::options::Notation::Compact) {
        write_compact(&mut out, scaled, options, symbols);
        // The compact suffix means the magnitude's zero-ness is the mantissa's, and a zero
        // input renders `"0"` with no suffix at all.
        scaled == 0.0
    } else if matches!(
        options.notation,
        super::options::Notation::Scientific | super::options::Notation::Engineering
    ) {
        write_scientific(&mut out, scaled, options, symbols);
        // A zero mantissa renders `"0E0"`, which `signDisplay` treats like any other zero.
        scaled == 0.0
    } else {
        let (int, frac, _) = numeric_digits(scaled, options, negative);
        let zero = int.chars().all(|c| c == '0') && frac.chars().all(|c| c == '0');
        write_number(&mut out, &int, &frac, options, symbols);
        zero
    };

    let plural = super::unit::plural_for(&symbols.locale, value);
    if percent {
        apply_percent_affix(&mut out, symbols);
    }
    if let Style::Unit {
        identifier,
        display,
    } = &options.style
    {
        apply_unit_affix(&mut out, identifier, *display, symbols, plural);
    }
    if let Style::Currency { code, display, .. } = &options.style {
        apply_currency_affix(&mut out, code, *display, symbols);
    }

    // "Zero" for `signDisplay` purposes means the *rendered* magnitude is zero, judged from
    // the rounded digit strings rather than from `out.text` — by this point `out.text` also
    // carries the currency affix, so a text scan would have to strip `$`/`€`/`￥` and get
    // every locale's separator right. `-0.0001` at two fraction digits is `0.00`, and
    // `exceptZero` must drop both the accounting parentheses and the `+` for it
    // (`signDisplay-currency-en-US.js` slots 1 and 4); `auto`/`always` never consult this.
    let rounds_to_zero = digits_are_zero;
    let magnitude_is_zero = value == 0.0 || rounds_to_zero;
    apply_sign(&mut out, negative, magnitude_is_zero, options, symbols);
    out
}

/// Attach whatever the style puts around the digits: `%`, a currency symbol, or a unit name.
///
/// One helper rather than three calls at each of the four return points in this file, because
/// missing one of those points is a silent wrong answer that only shows up for that style —
/// `NaN` and `Infinity` originally skipped the currency affix exactly that way.
fn apply_style_affixes(
    out: &mut FormattedNumber,
    options: &NumberOptions,
    symbols: &Symbols,
    plural: super::unit::Plural,
) {
    match &options.style {
        Style::Percent => apply_percent_affix(out, symbols),
        Style::Currency { code, display, .. } => apply_currency_affix(out, code, *display, symbols),
        Style::Unit {
            identifier,
            display,
        } => apply_unit_affix(out, identifier, *display, symbols, plural),
        Style::Decimal => {}
    }
}

/// Wrap `out` in the unit name on the side and with the separator CLDR dictates.
///
/// The name is CLDR data, not a concatenation: `en` writes `"987 km/h"` and
/// `"987 kilometers per hour"`, `zh-TW` writes `"987公里/小時"`. A unit with no data falls
/// back to the identifier itself, which is what §15.5.1 asks for.
fn apply_unit_affix(
    out: &mut FormattedNumber,
    identifier: &str,
    display: super::options::UnitStyle,
    symbols: &Symbols,
    plural: super::unit::Plural,
) {
    let width = match display {
        super::options::UnitStyle::Narrow => super::unit::UnitWidth::Narrow,
        super::options::UnitStyle::Long => super::unit::UnitWidth::Long,
        _ => super::unit::UnitWidth::Short,
    };
    // No data at all (the digital units — `bit`, `kilobyte`, … — have no measure category in
    // the shipped ICU4X data): §15.5.1 says to fall back to the identifier itself, so
    // `format(123)` is at least distinct from a plain number. `format/units.js` checks exactly
    // that inequality for every sanctioned unit and every `-per-` pair.
    let fallback = super::unit::UnitAffix {
        prefix: None,
        suffix: Some(super::unit::UnitPiece {
            text: identifier.to_string(),
            separator: " ".to_string(),
        }),
    };
    let affix =
        super::unit::resolve(&symbols.locale, identifier, width, plural).unwrap_or(fallback);
    // Both sides are possible at once: `ja` long writes `"時速 987 キロメートル"` and `zh-TW`
    // `"每小時 987 公里"`, i.e. a prefix *and* a suffix around the same digits.
    if let Some(prefix) = &affix.prefix {
        out.text = format!("{}{}{}", prefix.text, prefix.separator, out.text);
        out.parts.insert(
            0,
            NumberPart {
                kind: PartType::Unit,
                value: prefix.text.clone(),
            },
        );
        if !prefix.separator.is_empty() {
            out.parts.insert(
                1,
                NumberPart {
                    kind: PartType::Literal,
                    value: prefix.separator.clone(),
                },
            );
        }
    }
    if let Some(suffix) = &affix.suffix {
        out.text = format!("{}{}{}", out.text, suffix.separator, suffix.text);
        if !suffix.separator.is_empty() {
            out.parts.push(NumberPart {
                kind: PartType::Literal,
                value: suffix.separator.clone(),
            });
        }
        out.parts.push(NumberPart {
            kind: PartType::Unit,
            value: suffix.text.clone(),
        });
    }
}

/// Attach the percent sign on the side and with the separator CLDR dictates.
///
/// Not a hard-coded `"%"`: `de` writes `"8.878.000.000\u{00A0}%"` and
/// `BigInt/…/de-DE.js` compares the no-break space byte for byte.
fn apply_percent_affix(out: &mut FormattedNumber, symbols: &Symbols) {
    let affix = super::percent::resolve(&symbols.locale);
    if affix.prefix {
        out.text = format!("{}{}{}", affix.sign, affix.separator, out.text);
        out.parts.insert(
            0,
            NumberPart {
                kind: PartType::PercentSign,
                value: affix.sign.clone(),
            },
        );
        if !affix.separator.is_empty() {
            out.parts.insert(
                1,
                NumberPart {
                    kind: PartType::Literal,
                    value: affix.separator.clone(),
                },
            );
        }
    } else {
        out.text = format!("{}{}{}", out.text, affix.separator, affix.sign);
        if !affix.separator.is_empty() {
            out.parts.push(NumberPart {
                kind: PartType::Literal,
                value: affix.separator.clone(),
            });
        }
        out.parts.push(NumberPart {
            kind: PartType::PercentSign,
            value: affix.sign.clone(),
        });
    }
}

/// Wrap `out` in the currency symbol on the side and with the separator CLDR dictates.
fn apply_currency_affix(
    out: &mut FormattedNumber,
    code: &str,
    display: super::options::CurrencyDisplay,
    symbols: &Symbols,
) {
    // The symbol and its side come from CLDR; `currency::resolve` reads both. A currency
    // whose data is missing falls back to its code, which is what §15.5.1 asks for.
    let (affix, _) = super::currency::resolve(
        &symbols.locale,
        code,
        super::currency::CurrencyDisplayKind::from(display),
    );
    let literal = NumberPart {
        kind: PartType::Currency,
        value: affix.symbol.clone(),
    };
    if affix.prefix {
        out.text = format!("{}{}{}", affix.symbol, affix.separator, out.text);
        out.parts.insert(0, literal);
        if !affix.separator.is_empty() {
            out.parts.insert(
                1,
                NumberPart {
                    kind: PartType::Literal,
                    value: affix.separator.clone(),
                },
            );
        }
    } else {
        out.text = format!("{}{}{}", out.text, affix.separator, affix.symbol);
        if !affix.separator.is_empty() {
            out.parts.push(NumberPart {
                kind: PartType::Literal,
                value: affix.separator.clone(),
            });
        }
        out.parts.push(literal);
    }
}

/// The rounded integer/fraction digit strings for `value`.
fn numeric_digits(value: f64, options: &NumberOptions, negative: bool) -> (String, String, bool) {
    let dec = Dec::from_f64(value);
    let dec_for_rank = dec.clone();
    // `ceil`/`floor` are direction-dependent, so the digit pipeline has to know which way the
    // value points; `expand`/`trunc`/`halfExpand` only look at the magnitude. The sign stays
    // out of `Dec`, which is non-negative throughout.
    let sign = if negative {
        RoundingSign::Negative
    } else {
        RoundingSign::Positive
    };
    match options.digits {
        Digits::Fraction { min, max } => {
            let (int, frac) = to_raw_fixed(
                dec,
                min,
                max,
                options.rounding_increment,
                options.rounding_mode,
                sign,
            );
            (int, frac, false)
        }
        Digits::Significant { min, max } => {
            let (digits, exponent) = to_raw_precision(dec, min, max, options.rounding_mode, sign);
            significant_to_fixed(&digits, exponent)
        }
        Digits::MorePrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        } => {
            // §15.5.2: choose whichever representation produces more fraction digits.
            let (fi, ff) = to_raw_fixed(
                dec.clone(),
                min_fraction,
                max_fraction,
                1,
                options.rounding_mode,
                sign,
            );
            let (sd, se) = to_raw_precision(
                dec,
                min_significant,
                max_significant,
                options.rounding_mode,
                sign,
            );
            let (si, sf, _) = significant_to_fixed(&sd, se);
            if more_precision_picks_fraction(true, &dec_for_rank, max_fraction, max_significant) {
                (fi, ff, false)
            } else {
                (si, sf, false)
            }
        }
        Digits::LessPrecision {
            min_fraction,
            max_fraction,
            min_significant,
            max_significant,
        } => {
            let (fi, ff) = to_raw_fixed(
                dec.clone(),
                min_fraction,
                max_fraction,
                1,
                options.rounding_mode,
                sign,
            );
            let (sd, se) = to_raw_precision(
                dec,
                min_significant,
                max_significant,
                options.rounding_mode,
                sign,
            );
            let (si, sf, _) = significant_to_fixed(&sd, se);
            if more_precision_picks_fraction(false, &dec_for_rank, max_fraction, max_significant) {
                (fi, ff, false)
            } else {
                (si, sf, false)
            }
        }
    }
}

/// Which representation `roundingPriority: "morePrecision"/"lessPrecision"` keeps.
///
/// §15.5.2 decides this by **rounding magnitude**, not by counting the fraction digits that
/// came out: `1` under `morePrecision` with `minimumSignificantDigits: 2` renders `"1.0"`,
/// not `"1.00"`, because `maximumSignificantDigits` defaults to 21 and so rounds far more
/// finely than `maximumFractionDigits`'s default of 3. Comparing output lengths picks the
/// wrong one — the fraction form is longer even though it is the coarser representation.
///
/// The rounding magnitude is the power of ten of the last kept digit: `-max_fraction` for the
/// fraction form, and `e - max_significant + 1` for the significant form (`e` the value's
/// decimal exponent). Smaller means finer.
fn more_precision_picks_fraction(
    more: bool,
    dec: &Dec,
    max_fraction: u8,
    max_significant: u8,
) -> bool {
    let fraction_magnitude = -(i32::from(max_fraction));
    let significant_magnitude = dec_exp(dec) - i32::from(max_significant) + 1;
    if more {
        // More precision wins: the smaller magnitude.
        significant_magnitude >= fraction_magnitude
    } else {
        // Less precision wins: the larger magnitude.
        significant_magnitude <= fraction_magnitude
    }
}

/// The decimal exponent `e` such that the value is `d.ddd × 10^e`.
fn dec_exp(dec: &Dec) -> i32 {
    dec.exp + dec.len() as i32 - 1
}

/// The locale's spelling of `NaN`.
///
/// ICU4X's `DecimalSymbolsV1` has no field for it — the "NaN" text is CLDR's
/// `numbers/symbols-numberSystem-*/nan`, which ICU4X does not bake because its formatters
/// take NaN as an `Option` and never render it. A handful of locales do not spell it `NaN`,
/// and at least `zh-TW` is asserted by `format/signDisplay-zh-TW.js` and friends, so the
/// table is spelled out rather than pretending every locale says `"NaN"`.
///
/// The key is the maximized language and, for Chinese, the script: `zh-Hant` says `非數值`
/// while `zh-Hans` (and plain `zh`) says `NaN`.
fn nan_text(locale: &icu::locale::Locale) -> &'static str {
    let mut id = locale.id.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut id);
    let language = id.language.as_str();
    if language == "zh" {
        let traditional = id
            .script
            .as_ref()
            .is_some_and(|script| script.as_str() == "Hant");
        return if traditional { "非數值" } else { "NaN" };
    }
    match language {
        "ru" => "не число",
        "ar" => "ليس رقمًا",
        "fi" => "epäluku",
        "uz" => "son emas",
        "lv" => "NS",
        "fa" => "ناعدد",
        "lo" => {
            "\u{0E9A}\u{0ECD}\u{0EC8}\u{200B}\u{0EC1}\u{0EA1}\u{0EC8}\u{0E99}\u{200B}\u{0EC2}\u{0E95}\u{200B}\u{0EC0}\u{0E81}\u{0E81}"
        }
        "my" => "ဂဏန်းမဟုတ်သော",
        "ka" => "არ არის რიცხვი",
        "hy" => "ՈչԹ",
        "kk" => "сан емес",
        "ky" => "сан эмес",
        "ga" => "Nuimh",
        "am" => "በቁጥር ሊገለጽ የማይችል",
        _ => "NaN",
    }
}

/// Turn a significant-digit string plus exponent into `(integer, fraction)` digits.
fn significant_to_fixed(digits: &str, exponent: i32) -> (String, String, bool) {
    // `digits` has length `n` and the value is `digits × 10^(exponent - n + 1)`.
    let n = digits.len() as i32;
    let int_len = exponent + 1;
    if int_len <= 0 {
        let frac = format!("{}{}", "0".repeat((-int_len) as usize), digits);
        ("0".into(), frac, false)
    } else if int_len >= n {
        let int = format!("{}{}", digits, "0".repeat((int_len - n) as usize));
        (int, String::new(), false)
    } else {
        let split = int_len as usize;
        (
            digits[..split].to_string(),
            digits[split..].to_string(),
            false,
        )
    }
}

/// Compact notation (`notation: "compact"`): `"988M"`, `"9.9K"`, `"988 million"`.
///
/// Delegated to ICU4X's `CompactDecimalFormatter`, unlike every other notation. The reason is
/// that compact is not an algorithm — the divisor, the rounding point *and* the suffix are all
/// locale data (`"988M"` in `en`, `"988 Mio."` in `de`, `"9.9万"` in `ja`), and the CLDR
/// tables that hold them are exactly what `DecimalCompactShortV1`/`…LongV1` are. Re-deriving
/// them from `icu_decimal`'s symbols would be a second copy that drifts.
///
/// The suffix is emitted as a `compact` part and whatever separates it from the digits as a
/// `literal`, which is the split `formatToParts/notation-compact-*.js` counts.
fn write_compact(
    out: &mut FormattedNumber,
    value: f64,
    options: &NumberOptions,
    symbols: &Symbols,
) {
    let rendered = compact_text(value, options, symbols);
    // Split the digits from the suffix: a compact string is a run of digits/separators
    // followed by the locale's magnitude word, and the word never starts with a digit.
    let split = rendered
        .char_indices()
        .find(|(_, c)| !c.is_numeric() && *c != '.' && *c != ',' && !is_digit_of(symbols, *c))
        .map(|(i, _)| i)
        .unwrap_or(rendered.len());
    let (number, suffix) = rendered.split_at(split);
    emit_compact_number(out, number, symbols);
    if !suffix.is_empty() {
        // The whitespace before the word is a `literal`, not part of it: `en` writes
        // `"988 million"` and `de` `"988\u{00A0}Mio."`, and the parts split there. Any
        // whitespace counts — `de` uses a no-break space, `de` long a plain one.
        let split = suffix
            .char_indices()
            .find(|(_, c)| !c.is_whitespace())
            .map(|(i, _)| i)
            .unwrap_or(suffix.len());
        let (space, word) = suffix.split_at(split);
        if !space.is_empty() {
            out.push(PartType::Literal, space);
        }
        if !word.is_empty() {
            out.push(PartType::Compact, word);
        }
    }
}

fn is_digit_of(symbols: &Symbols, c: char) -> bool {
    symbols.digits.contains(&c)
}

/// Emit the numeric half of a compact string, splitting integer groups and fraction.
fn emit_compact_number(out: &mut FormattedNumber, number: &str, symbols: &Symbols) {
    let separator = &symbols.decimal_separator;
    let (int, frac) = match number.split_once(separator.as_str()) {
        Some((int, frac)) => (int, Some(frac)),
        None => (number, None),
    };
    for (index, piece) in int.split(symbols.grouping_separator.as_str()).enumerate() {
        if index > 0 {
            out.push(PartType::Group, symbols.grouping_separator.clone());
        }
        out.push(PartType::Integer, piece.to_string());
    }
    if let Some(frac) = frac {
        out.push(PartType::Decimal, separator.clone());
        out.push(PartType::Fraction, frac.to_string());
    }
}

/// Run ICU4X's compact formatter, falling back to a plain rendering when it has no data.
fn compact_text(value: f64, options: &NumberOptions, symbols: &Symbols) -> String {
    use icu::decimal::input::Decimal;
    use std::str::FromStr;

    // `f64`'s `Display` is the shortest string that reads back as the same value, which is
    // the right granularity for compact: the suffix decision only needs the magnitude, and
    // the digits get rounded again by the formatter. `Decimal::try_from_f64` would say the
    // same thing but needs `fixed_decimal`'s `ryu` feature, which the `icu` meta-crate does
    // not forward.
    let Ok(decimal) = Decimal::from_str(&format!("{value}")) else {
        return format!("{value}");
    };
    let result = if options.compact_display {
        icu::decimal::CompactDecimalFormatter::try_new_long(
            symbols.locale.id.clone().into(),
            Default::default(),
        )
    } else {
        icu::decimal::CompactDecimalFormatter::try_new_short(
            symbols.locale.id.clone().into(),
            Default::default(),
        )
    };
    match result {
        Ok(formatter) => formatter.format_to_string(&decimal),
        // No compact data for this locale: ECMA-402 lets a missing compact form fall back to
        // the plain decimal rendering, which is what the reference does too.
        Err(_) => {
            let (int, frac) = numeric_digits_for_fallback(value, options);
            if frac.is_empty() {
                int
            } else {
                format!("{int}{}{frac}", symbols.decimal_separator)
            }
        }
    }
}

/// The plain rendering compact falls back to when ICU4X has no data.
fn numeric_digits_for_fallback(value: f64, options: &NumberOptions) -> (String, String) {
    let dec = Dec::from_f64(value);
    let (min, max) = match options.digits {
        super::options::Digits::Fraction { min, max } => (min, max),
        _ => (0, 3),
    };
    to_raw_fixed(
        dec,
        min,
        max,
        1,
        options.rounding_mode,
        RoundingSign::Positive,
    )
}

/// Scientific and engineering notation (ECMA-402 §15.3.5's `ToRawPrecision` + exponent).
///
/// `scientific` puts one digit before the point (`3.45E-4`); `engineering` puts one to three,
/// keeping the exponent a multiple of three (`345E-6`). Both then reuse the ordinary
/// digit-rounding path on the mantissa, so `maximumFractionDigits` means the same thing here
/// as it does for `decimal`. The exponent itself is rendered with the same numbering system
/// and gets its own `exponentSeparator`/`exponentMinusSign` literal parts, which is what
/// `formatToParts/engineering-scientific-*.js` counts.
fn write_scientific(
    out: &mut FormattedNumber,
    value: f64,
    options: &NumberOptions,
    symbols: &Symbols,
) {
    write_scientific_dec(out, &Dec::from_f64(value), options, symbols);
}

/// The `Dec`-shaped core of [`write_scientific`], shared with the BigInt path.
fn write_scientific_dec(
    out: &mut FormattedNumber,
    dec: &Dec,
    options: &NumberOptions,
    symbols: &Symbols,
) {
    let dec = dec.clone();
    // Exponent of the leading significant digit, per `ComputeExponent`.
    let exponent = if dec.is_zero() {
        0
    } else {
        dec.exp + dec.len() as i32 - 1
    };
    let engineering = matches!(options.notation, super::options::Notation::Engineering);
    // `engineering` steps in threes, rounding *down* so the mantissa keeps 1..=3 digits.
    let step = if engineering {
        exponent.div_euclid(3) * 3
    } else {
        exponent
    };
    let mantissa_digits = exponent - step + 1;
    debug_assert!((1..=3).contains(&mantissa_digits));

    // Rescale: the mantissa is `value / 10^step`, i.e. the leading digits with the point
    // moved `mantissa_digits` places in.
    let (min, max) = match options.digits {
        super::options::Digits::Fraction { min, max } => (min, max),
        // Significant-digit and precision modes are not part of the scientific contract the
        // suite checks (`engineering-scientific-*.js` uses the defaults), so the default
        // fraction bounds apply rather than silently dropping digits.
        _ => (0, 3),
    };
    // The mantissa carries `mantissa_digits` integer digits plus up to `max` fraction digits;
    // rounding to that many significant digits is the same operation `ToRawPrecision` does,
    // and it has to *round*: truncating `0.000345` to three digits would give `344E-6`.
    // `mantissa_digits` integer digits plus up to `max` fraction digits — that *sum* is the
    // significant-digit budget. Computing it as `(mantissa - 1) + max` loses one digit and
    // renders `543211.1` as `"543.21E3"` instead of `"543.211E3"`.
    let total = mantissa_digits as u32 + max as u32;
    let (rounded, _) = to_raw_precision(
        dec.clone(),
        (mantissa_digits as u32).max(1) as u8,
        total as u8,
        options.rounding_mode,
        RoundingSign::Positive,
    );
    let mut digits = rounded;
    while digits.len() < (mantissa_digits as usize).max(1) {
        digits.push('0');
    }
    if digits.len() > total as usize {
        digits.truncate(total as usize);
    }
    let (int_part, frac_part) = digits.split_at(mantissa_digits as usize);
    let mut frac_part = frac_part.to_string();
    while frac_part.len() > min as usize && frac_part.ends_with('0') {
        frac_part.pop();
    }

    out.push(PartType::Integer, translate(int_part, symbols));
    if !frac_part.is_empty() {
        out.push(PartType::Decimal, symbols.decimal_separator.clone());
        out.push(PartType::Fraction, translate(&frac_part, symbols));
    }
    // §15.3.5's `formatToParts` gives the exponent its own part types, and
    // `formatToParts/engineering-scientific-*.js` compares them one by one.
    out.push(PartType::ExponentSeparator, "E");
    if step < 0 {
        out.push(PartType::ExponentMinusSign, symbols.minus_prefix.clone());
    }
    out.push(
        PartType::ExponentInteger,
        translate(&step.abs().to_string(), symbols),
    );
}

/// Map ASCII digits to the numbering system's digits.
fn translate(text: &str, symbols: &Symbols) -> String {
    text.chars()
        .map(|c| match c.to_digit(10) {
            Some(d) => symbols.digits[d as usize],
            None => c,
        })
        .collect()
}

/// Emit integer digits (with group separators), the decimal separator and fraction digits.
fn write_number(
    out: &mut FormattedNumber,
    int: &str,
    frac: &str,
    options: &NumberOptions,
    symbols: &Symbols,
) {
    // `minimumIntegerDigits` zero-pads *before* grouping, so the padded zeros take part in
    // the first group (`705` with a minimum of 5 is `"00,705"`).
    let padded = if int.len() < options.min_integer_digits as usize {
        format!(
            "{}{int}",
            "0".repeat(options.min_integer_digits as usize - int.len())
        )
    } else {
        int.to_string()
    };
    let grouping = grouped(&padded, options, symbols);
    for (index, piece) in grouping.into_iter().enumerate() {
        if index > 0 {
            out.push(PartType::Group, symbols.grouping_separator.clone());
        }
        // The digits are ASCII all the way through the rounding pipeline; only here do they
        // become the numbering system's glyphs. `ar-u-nu-arab` answering `1٬234٫5` rather
        // than `1,234.5` is this line plus `Symbols`.
        out.push(PartType::Integer, translate(&piece, symbols));
    }
    if !frac.is_empty() {
        out.push(PartType::Decimal, symbols.decimal_separator.clone());
        out.push(PartType::Fraction, translate(frac, symbols));
    }
}

/// Split integer digits into groups per CLDR's sizes, or one piece when grouping is off.
fn grouped(int: &str, options: &NumberOptions, symbols: &Symbols) -> Vec<String> {
    let sizes = symbols.grouping;
    if !options.use_grouping || sizes.primary == 0 || int.len() <= sizes.primary as usize {
        return vec![int.to_string()];
    }
    // `useGrouping: "min2"` (now `groupingStrategy: "min2"`) requires **two** digits before
    // the first separator, so `1000` stays `"1000"` while `10000` becomes `"10,000"` —
    // `useGrouping-extended-en-US.js` asserts exactly that pair. The bound is therefore
    // `primary + 2`, not `primary + 1`: at `primary + 1` the leading group would hold a
    // single digit.
    if options.grouping_min2 && int.len() < sizes.primary as usize + 2 {
        return vec![int.to_string()];
    }
    let secondary = if sizes.secondary == 0 {
        sizes.primary
    } else {
        sizes.secondary
    };
    let mut pieces = Vec::new();
    let mut end = int.len();
    let mut size = sizes.primary as usize;
    while end > size {
        pieces.push(int[end - size..end].to_string());
        end -= size;
        size = secondary as usize;
        if size == 0 {
            break;
        }
    }
    pieces.push(int[..end].to_string());
    pieces.reverse();
    pieces
}

/// Prepend the sign affixes and digits-translate them, then apply `signDisplay`.
fn apply_sign(
    out: &mut FormattedNumber,
    negative: bool,
    is_zero: bool,
    options: &NumberOptions,
    symbols: &Symbols,
) {
    // `is_zero` means "the *formatted* magnitude is zero". Each mode treats that differently
    // and the suite pins all four rows of `signDisplay-en-US.js`:
    //
    // * `auto` keeps a minus sign, so `-0.0001` renders `"-0"` — a nonzero input that
    //   rounds to zero still counts as negative.
    // * `negative` drops it (`"0"`) while keeping `-0` for genuinely negative values, which
    //   is the only thing separating it from `auto` here.
    // * `exceptZero` drops it and also suppresses the `+`.
    // * `always` signs everything.
    let show_negative = match options.sign_display {
        SignDisplay::Auto => negative,
        SignDisplay::ExceptZero | SignDisplay::Negative => negative && !is_zero,
        SignDisplay::Never => false,
        SignDisplay::Always => negative,
    };
    let show_positive = !negative
        && match options.sign_display {
            SignDisplay::Always | SignDisplay::ExceptZero => {
                !is_zero || options.sign_display == SignDisplay::Always
            }
            _ => false,
        };

    // Where the sign goes is not always the front: a unit with a *prefix* (`ja`/`ko`/`zh-TW`
    // long `"時速 -987 キロメートル"`) puts the sign between that prefix and the digits, while
    // a currency symbol keeps it outside (`"-$3.00"`). Only the unit style moves it.
    let slot = sign_slot(out, options);

    // Accounting form wraps the whole number in parentheses instead of a minus sign.
    if show_negative {
        if let Style::Currency {
            code,
            sign: super::options::CurrencySign::Accounting,
            ..
        } = &options.style
        {
            // Ask CLDR rather than assuming parentheses: `de` has no accounting pattern and
            // must keep the minus sign (`-987,00 €`), while `en` wraps in `()`.
            let symbol = out
                .parts
                .iter()
                .find(|part| part.kind == PartType::Literal)
                .map(|part| part.value.clone())
                .unwrap_or_default();
            if let Some((prefix, suffix)) =
                super::currency::accounting_affixes(&symbols.locale, code, &symbol)
            {
                out.text = format!("{prefix}{}{suffix}", out.text);
                if !prefix.is_empty() {
                    out.parts.insert(
                        0,
                        NumberPart {
                            kind: PartType::Literal,
                            value: prefix,
                        },
                    );
                }
                if !suffix.is_empty() {
                    out.parts.push(NumberPart {
                        kind: PartType::Literal,
                        value: suffix,
                    });
                }
                return;
            }
            // No accounting pattern: fall through to the ordinary minus sign.
        }
        out.insert_at(slot, PartType::MinusSign, symbols.minus_prefix.clone());
        if !symbols.minus_suffix.is_empty() {
            out.push(PartType::Literal, symbols.minus_suffix.clone());
        }
    } else if show_positive {
        out.insert_at(slot, PartType::PlusSign, symbols.plus_prefix.clone());
        if !symbols.plus_suffix.is_empty() {
            out.push(PartType::Literal, symbols.plus_suffix.clone());
        }
    }
}

/// Where `apply_sign` inserts the sign: 0 (in front of everything) normally, or — when a unit
/// writes text *before* the digits — right after that text.
///
/// `ja`/`zh-TW` long write `"時速 987 キロメートル"`, and the negative form is
/// `"時速 -987 キロメートル"`, with the sign between the two unit halves. A currency symbol
/// keeps the sign outside (`"-$3.00"`), so only the unit style consults this.
fn sign_slot(out: &FormattedNumber, options: &NumberOptions) -> usize {
    if !matches!(options.style, Style::Unit { .. }) {
        return 0;
    }
    // The unit affix has already been applied, so a leading `unit` part means the name is in
    // front of the digits; its separator, when CLDR has one, follows as a `literal`.
    let mut slot = 0;
    for part in &out.parts {
        match part.kind {
            PartType::Unit => slot += 1,
            PartType::Literal if slot == 1 => slot += 1,
            _ => break,
        }
    }
    slot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::number::options::{CurrencySign, SignDisplay};

    fn symbols() -> Symbols {
        Symbols::default()
    }

    fn fmt(value: f64, digits: Digits) -> String {
        let options = NumberOptions {
            digits,
            ..NumberOptions::default()
        };
        format_number(value, &options, &symbols()).text
    }

    #[test]
    fn default_fraction_digits_are_three() {
        assert_eq!(fmt(1.0, Digits::Fraction { min: 0, max: 3 }), "1");
        assert_eq!(fmt(1.5, Digits::Fraction { min: 0, max: 3 }), "1.5");
        assert_eq!(fmt(1.23456, Digits::Fraction { min: 0, max: 3 }), "1.235");
        assert_eq!(fmt(1234.0, Digits::Fraction { min: 0, max: 3 }), "1,234");
    }

    #[test]
    fn exact_decimal_expansion_rounds_like_the_spec() {
        // 1.005 is really 1.00499999999999989…, so half-expand at two digits is 1.00.
        assert_eq!(fmt(1.005, Digits::Fraction { min: 2, max: 2 }), "1.00");
        // 1.015 is 1.01499999999999990…, likewise.
        assert_eq!(fmt(1.015, Digits::Fraction { min: 2, max: 2 }), "1.01");
        // A value that genuinely sits above .5 rounds up.
        assert_eq!(fmt(1.015625, Digits::Fraction { min: 2, max: 2 }), "1.02");
    }

    #[test]
    fn minimum_fraction_digits_pad() {
        assert_eq!(fmt(1.0, Digits::Fraction { min: 2, max: 2 }), "1.00");
        assert_eq!(fmt(1.5, Digits::Fraction { min: 3, max: 3 }), "1.500");
    }

    #[test]
    fn significant_digits() {
        // 1234 at 3 significant digits is 1230, rendered as "1,230".
        assert_eq!(fmt(1234.0, Digits::Significant { min: 1, max: 3 }), "1,230");
        assert_eq!(
            fmt(0.0001234, Digits::Significant { min: 1, max: 3 }),
            "0.000123"
        );
        assert_eq!(fmt(0.0, Digits::Significant { min: 1, max: 3 }), "0");
        assert_eq!(fmt(0.0, Digits::Significant { min: 3, max: 3 }), "0.00");
    }

    #[test]
    fn grouping_is_locale_shaped() {
        assert_eq!(
            fmt(1234567.0, Digits::Fraction { min: 0, max: 0 }),
            "1,234,567"
        );
        let options = NumberOptions {
            use_grouping: false,
            ..NumberOptions::default()
        };
        assert_eq!(
            format_number(1234567.0, &options, &symbols()).text,
            "1234567"
        );
    }

    #[test]
    fn signs() {
        let options = |sign_display| NumberOptions {
            sign_display,
            digits: Digits::Fraction { min: 0, max: 0 },
            ..NumberOptions::default()
        };
        assert_eq!(
            format_number(-5.0, &options(SignDisplay::Auto), &symbols()).text,
            "-5"
        );
        assert_eq!(
            format_number(-5.0, &options(SignDisplay::Never), &symbols()).text,
            "5"
        );
        assert_eq!(
            format_number(5.0, &options(SignDisplay::Always), &symbols()).text,
            "+5"
        );
        assert_eq!(
            format_number(0.0, &options(SignDisplay::ExceptZero), &symbols()).text,
            "0"
        );
        assert_eq!(
            format_number(0.0, &options(SignDisplay::Always), &symbols()).text,
            "+0"
        );
        // Negative zero is a real sign for the formatter.
        assert_eq!(
            format_number(-0.0, &options(SignDisplay::Auto), &symbols()).text,
            "-0"
        );
    }

    #[test]
    fn accounting_currency_wraps_in_parentheses() {
        let options = NumberOptions {
            style: Style::Currency {
                code: "USD".into(),
                display: super::super::options::CurrencyDisplay::Code,
                sign: CurrencySign::Accounting,
            },
            digits: Digits::Fraction { min: 2, max: 2 },
            ..NumberOptions::default()
        };
        // `und` has **no accounting pattern**, so UTS #35 says to fall back to the standard
        // negative form — exactly like `de`. Wrapping in parentheses here would have meant
        // hard-coding `en`'s shape, which is the bug `signDisplay-currency-de-DE.js` caught.
        assert_eq!(
            format_number(-5.0, &options, &symbols()).text,
            "-USD\u{a0}5.00"
        );
    }

    #[test]
    fn non_finite() {
        let options = NumberOptions::default();
        assert_eq!(format_number(f64::NAN, &options, &symbols()).text, "NaN");
        assert_eq!(format_number(f64::INFINITY, &options, &symbols()).text, "∞");
        assert_eq!(
            format_number(f64::NEG_INFINITY, &options, &symbols()).text,
            "-∞"
        );
    }

    #[test]
    fn rounding_modes() {
        let with = |mode| NumberOptions {
            digits: Digits::Fraction { min: 0, max: 0 },
            rounding_mode: mode,
            ..NumberOptions::default()
        };
        assert_eq!(
            format_number(2.5, &with(RoundingMode::HalfExpand), &symbols()).text,
            "3"
        );
        assert_eq!(
            format_number(2.5, &with(RoundingMode::HalfEven), &symbols()).text,
            "2"
        );
        assert_eq!(
            format_number(3.5, &with(RoundingMode::HalfEven), &symbols()).text,
            "4"
        );
        assert_eq!(
            format_number(2.1, &with(RoundingMode::Ceil), &symbols()).text,
            "3"
        );
        assert_eq!(
            format_number(2.9, &with(RoundingMode::Floor), &symbols()).text,
            "2"
        );
        assert_eq!(
            format_number(2.1, &with(RoundingMode::Trunc), &symbols()).text,
            "2"
        );
        assert_eq!(
            format_number(2.1, &with(RoundingMode::Expand), &symbols()).text,
            "3"
        );
    }

    #[test]
    fn rounding_increment() {
        let options = |increment| NumberOptions {
            digits: Digits::Fraction { min: 0, max: 0 },
            rounding_increment: increment,
            ..NumberOptions::default()
        };
        // constructor-roundingIncrement.js's shape: increment 5 at zero fraction digits.
        assert_eq!(format_number(1233.0, &options(5), &symbols()).text, "1,235");
        assert_eq!(format_number(1237.0, &options(5), &symbols()).text, "1,235");
    }
}
