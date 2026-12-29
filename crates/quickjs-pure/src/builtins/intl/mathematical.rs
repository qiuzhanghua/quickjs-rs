//! `ToIntlMathematicalValue` (ECMA-402 §16.5.15), shared by the Intl number consumers.
//!
//! `Intl.NumberFormat` and `Intl.PluralRules` both convert their numeric argument with
//! `ToIntlMathematicalValue`, not `ToNumber`. The difference is the whole point of the
//! operation: a decimal **string** is an exact mathematical value, so `"1.0000000000000001"`
//! stays seventeen significant digits instead of collapsing to the nearest `f64` (`1`), and a
//! BigInt is never forced through a double either. Only when the value would not fit a Number
//! at all — `RoundMVResult` answers infinity or zero — is it replaced by that Number, which is
//! what keeps `NumberFormat.prototype.format`'s giant decimal strings rendering `∞`.
//!
//! The exact value is carried as a [`Dec`] (`digits × 10^exp`), the same representation the
//! digit pipeline in `quickjs-intl` rounds from.

use quickjs_intl::intl::number::format::Dec;

use crate::bigint::BigInt;
use crate::interp::{Hint, Interp, JsResult};
use crate::value::{Value, is_js_whitespace};

/// An Intl mathematical value: an exact decimal, ±infinity or NaN, plus a sign.
///
/// Zero is `Decimal(Dec::zero())`; `negative` then distinguishes `-0` from `+0`.
#[derive(Debug, Clone)]
pub(crate) struct IntlMv {
    /// Whether the value is negative. For zero this is the sign of `-0`.
    pub negative: bool,
    /// The magnitude.
    pub value: MvValue,
}

/// The magnitude of an [`IntlMv`].
#[derive(Debug, Clone)]
pub(crate) enum MvValue {
    /// An exact non-negative decimal.
    Decimal(Dec),
    /// Infinity (the sign is in `IntlMv::negative`).
    Infinity,
    /// Not a number.
    NaN,
}

impl IntlMv {
    /// `+0`.
    fn zero(negative: bool) -> Self {
        Self {
            negative,
            value: MvValue::Decimal(Dec::zero()),
        }
    }

    /// NaN.
    fn nan() -> Self {
        Self {
            negative: false,
            value: MvValue::NaN,
        }
    }

    /// Whether this is NaN or ±infinity — the values `ResolvePlural` answers `"other"` for.
    pub(crate) fn is_non_finite(&self) -> bool {
        !matches!(self.value, MvValue::Decimal(_))
    }

    /// Whether this is NaN.
    pub(crate) fn is_nan(&self) -> bool {
        matches!(self.value, MvValue::NaN)
    }
}

/// `ToIntlMathematicalValue(value)`.
///
/// # Errors
///
/// Propagates a throwing `ToPrimitive` (a `Symbol.toPrimitive` or `valueOf`/`toString` that
/// throws), and the `TypeError` a `Symbol` raises.
pub(crate) fn to_intl_mv(interp: &mut Interp<'_>, value: &Value) -> JsResult<IntlMv> {
    // §16.5.15 step 1: `ToPrimitive(value, number)`.
    let primitive = if matches!(value, Value::Object(_)) {
        interp.to_primitive(value.clone(), Hint::Number)?
    } else {
        value.clone()
    };
    // Step 2: a BigInt is an exact mathematical value — never bound-checked, so even a
    // BigInt larger than `Number.MAX_VALUE` formats its exact digits.
    if let Value::BigInt(big) = &primitive {
        let text = big.to_radix_string(10);
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.as_str()),
        };
        return Ok(IntlMv {
            negative,
            value: MvValue::Decimal(Dec::from_digits(digits)),
        });
    }
    // Steps 3-4: a String is parsed as written; anything else goes through `ToNumber` and
    // `Number::toString` first, so a number's shortest decimal spelling is what is parsed.
    let text = match &primitive {
        Value::String(text) => text.to_string_lossy().into_owned(),
        other => {
            if matches!(other, Value::Symbol(_)) {
                return Err(interp.type_error("cannot convert symbol to number"));
            }
            let x = interp.to_js_number(other)?;
            if x == 0.0 && x.is_sign_negative() {
                return Ok(IntlMv::zero(true));
            }
            crate::value::number_to_string(x)
        }
    };
    Ok(parse_intl_mathematical_value(&text))
}

/// `StringIntlMV` of a `StringNumericLiteral`, plus the `RoundMVResult` bound check.
fn parse_intl_mathematical_value(text: &str) -> IntlMv {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return IntlMv::zero(false);
    }
    // `StrNumericLiteral ::: NonDecimalIntegerLiteral`. No sign is allowed on the radix
    // forms (`-0x10` is a syntax error, hence NaN), and the value is exact.
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty() || !rest.chars().all(|c| c.is_digit(radix)) {
                return IntlMv::nan();
            }
            let Some(value) = BigInt::from_radix(rest, radix) else {
                return IntlMv::nan();
            };
            let dec = Dec::from_digits(&value.to_radix_string(10));
            return bounded(false, dec);
        }
    }
    let (negative, body) = match trimmed.strip_prefix(['+', '-']) {
        Some(rest) => (trimmed.starts_with('-'), rest),
        None => (false, trimmed),
    };
    if body == "Infinity" {
        return IntlMv {
            negative,
            value: MvValue::Infinity,
        };
    }
    // `StrUnsignedDecimalLiteral`: DecimalDigits[.DecimalDigits][ExponentPart] or
    // .DecimalDigits[ExponentPart]. Rust's parser accepts more (and fewer) spellings than
    // the grammar, so the shape is checked here and only the pieces are handed to `Dec`.
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((mantissa, exponent_text)) => {
            let (exp_negative, exp_digits) = match exponent_text.strip_prefix(['+', '-']) {
                Some(rest) => (exponent_text.starts_with('-'), rest),
                None => (false, exponent_text),
            };
            if exp_digits.is_empty() || !exp_digits.chars().all(|c| c.is_ascii_digit()) {
                return IntlMv::nan();
            }
            // A decimal exponent beyond `i32` cannot be anything but an infinity or a zero;
            // clamping keeps the arithmetic in range without changing that answer.
            let mut exp: i64 = 0;
            for c in exp_digits.chars() {
                let digit = i64::from(c as u8 - b'0');
                exp = exp.saturating_mul(10).saturating_add(digit).min(1 << 40);
            }
            let exp = if exp_negative { -exp } else { exp };
            let exp = exp.clamp(-(1 << 30), 1 << 30);
            (mantissa, exp as i32)
        }
        None => (body, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int_part, frac_part)) => (int_part, frac_part),
        None => (mantissa, ""),
    };
    let valid_digits = |part: &str| part.chars().all(|c| c.is_ascii_digit());
    if !valid_digits(int_part) || !valid_digits(frac_part) {
        return IntlMv::nan();
    }
    if int_part.is_empty() && frac_part.is_empty() {
        return IntlMv::nan();
    }
    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    // `value = digits × 10^(exponent - frac_len)`.
    let exp = exponent.saturating_sub(i32::try_from(frac_part.len()).unwrap_or(i32::MAX));
    let dec = Dec::from_digits_exp(&digits, exp);
    if dec.is_zero() {
        return IntlMv::zero(negative);
    }
    bounded(negative, dec)
}

/// §16.5.15 step 9: a mathematical value whose `RoundMVResult` is ∞ or +0 is replaced by
/// that Number; anything else stays the exact decimal.
///
/// Rust's `f64` parse is correctly rounded (ties to even), which is the `RoundMVResult`
/// choice that makes an exact half-way value like `(Number.MAX_VALUE + 2^1024) / 2` become
/// infinity.
fn bounded(negative: bool, dec: Dec) -> IntlMv {
    let magnitude = i64::from(dec.exp()) + i64::try_from(dec.digits().len()).unwrap_or(0) - 1;
    let rounded = if magnitude > 400 {
        f64::INFINITY
    } else if magnitude < -400 {
        0.0
    } else {
        decimal_to_f64(&dec)
    };
    if rounded.is_infinite() {
        return IntlMv {
            negative,
            value: MvValue::Infinity,
        };
    }
    if rounded == 0.0 {
        return IntlMv::zero(negative);
    }
    IntlMv {
        negative,
        value: MvValue::Decimal(dec),
    }
}

/// The correctly rounded `f64` nearest to `dec`, for the bound check and the fallbacks that
/// still take a double.
fn decimal_to_f64(dec: &Dec) -> f64 {
    format!("{}e{}", dec.digits(), dec.exp())
        .parse::<f64>()
        .unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec_text(mv: &IntlMv) -> String {
        match &mv.value {
            MvValue::Decimal(dec) => dec.to_plain_string(),
            MvValue::Infinity => "Infinity".into(),
            MvValue::NaN => "NaN".into(),
        }
    }

    #[test]
    fn decimal_strings_stay_exact() {
        let mv = parse_intl_mathematical_value("1.0000000000000001");
        assert!(!mv.negative);
        assert_eq!(dec_text(&mv), "1.0000000000000001");
        let mv = parse_intl_mathematical_value(" -987654321987654321 ");
        assert!(mv.negative);
        assert_eq!(dec_text(&mv), "987654321987654321");
    }

    #[test]
    fn exponents_are_normalised() {
        assert_eq!(dec_text(&parse_intl_mathematical_value("1e3")), "1000");
        assert_eq!(dec_text(&parse_intl_mathematical_value("1.5E-3")), "0.0015");
        assert_eq!(dec_text(&parse_intl_mathematical_value(".5")), "0.5");
        assert_eq!(dec_text(&parse_intl_mathematical_value("5.")), "5");
        let mv = parse_intl_mathematical_value("-0");
        assert!(mv.negative);
        assert_eq!(dec_text(&mv), "0");
    }

    #[test]
    fn non_finite_spellings() {
        assert_eq!(dec_text(&parse_intl_mathematical_value("")), "0");
        assert!(parse_intl_mathematical_value("NaN").is_nan());
        assert!(parse_intl_mathematical_value("1e").is_nan());
        assert!(parse_intl_mathematical_value("0x").is_nan());
        assert!(parse_intl_mathematical_value("-Infinity").is_non_finite());
        assert!(parse_intl_mathematical_value("-0x10").is_nan());
    }

    #[test]
    fn radix_literals_are_exact() {
        assert_eq!(dec_text(&parse_intl_mathematical_value("0x10")), "16");
        assert_eq!(dec_text(&parse_intl_mathematical_value("0b101")), "5");
        assert_eq!(dec_text(&parse_intl_mathematical_value("0o17")), "15");
    }

    #[test]
    fn runaway_magnitudes_become_infinity_or_zero() {
        let mv = parse_intl_mathematical_value("1e100000");
        assert!(matches!(mv.value, MvValue::Infinity));
        let mv = parse_intl_mathematical_value("-1e100000");
        assert!(mv.negative);
        assert!(matches!(mv.value, MvValue::Infinity));
        let mv = parse_intl_mathematical_value("1e-100000");
        assert!(!mv.negative);
        assert_eq!(dec_text(&mv), "0");
        let mv = parse_intl_mathematical_value("-1e-100000");
        assert!(mv.negative);
        assert_eq!(dec_text(&mv), "0");
    }
}
