//! The `Intl.NumberFormat` options bag (ECMA-402 §15.5's `SetNumberFormatUnitOptions`,
//! `SetNumberFormatDigitOptions`, and the constructor's own reads).
//!
//! This type is the *resolved* state: the constructor has already validated the values and
//! applied the spec's defaults, so formatting never re-reads a property. That split matters
//! for `constructor-option-read-order.js`, which asserts the exact order the getters fire —
//! the JavaScript side does the reading, and this side never touches a `Value` again.

/// §15.5.1 `SetNumberFormatUnitOptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Style {
    /// The default: no unit at all.
    Decimal,
    /// `style: "percent"` — multiplies by 100 and appends the percent sign.
    Percent,
    /// `style: "currency"`.
    Currency {
        /// Already validated by `IsWellFormedCurrencyCode` and upper-cased.
        code: String,
        /// `currencyDisplay`.
        display: CurrencyDisplay,
        /// `currencySign`.
        sign: CurrencySign,
    },
    /// `style: "unit"`.
    Unit {
        /// The *canonicalized* `unit` string, e.g. `"kilometer-per-hour"`.
        identifier: String,
        /// `unitDisplay`.
        display: UnitStyle,
    },
}

/// §15.5.1's `currencyDisplay`, plus the B-phase subset of `Intl.NumberFormatV3`'s values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrencyDisplay {
    /// `"$"` — the currency's symbol σ for the locale.
    Symbol,
    /// `"USD"` — the ISO code.
    Code,
    /// `"US dollars"` — the plural-aware display name.
    Name,
    /// `Intl.NumberFormatV3` only; kept distinct so `resolvedOptions` can report it.
    /// The narrow symbol (`Intl.NumberFormatV3`).
    NarrowSymbol,
}

/// `currencySign`: `"standard"` or `"accounting"` (parentheses for negatives).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrencySign {
    /// A leading `-` for negatives.
    Standard,
    /// Parentheses around negatives.
    Accounting,
}

/// `unitDisplay`: `"short"`, `"narrow"` or `"long"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitStyle {
    /// `"km"`.
    Short,
    /// `"km"` without the plural space.
    Narrow,
    /// `"kilometers"`.
    Long,
}

/// §15.5.1's `notation`, reduced to the three shapes the formatter distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notation {
    /// The default positional notation.
    Standard,
    /// `1.23E4`.
    Scientific,
    /// `12.3E3` — the exponent is a multiple of three.
    Engineering,
    /// `1.2M`.
    Compact,
}

/// §15.5.2 `signDisplay`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignDisplay {
    /// A sign only on negatives, matching `Number.prototype.toString`.
    Auto,
    /// Never show a sign, not even on negatives.
    Never,
    /// Show a sign on everything, `+0` included.
    Always,
    /// `"exceptZero"` — a sign for everything but an exact zero.
    ExceptZero,
    /// `"negative"` — a sign only for negatives, including `-0` (`Intl.NumberFormatV3`).
    Negative,
}

/// How to round when the digit count has to be reduced (§15.3.5's `[[RoundingMode]]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundingMode {
    /// Toward positive infinity.
    Ceil,
    /// Toward negative infinity.
    Floor,
    /// Away from zero.
    Expand,
    /// Toward zero.
    Trunc,
    /// Ties toward positive infinity.
    HalfCeil,
    /// Ties toward negative infinity.
    HalfFloor,
    /// Ties away from zero — the default.
    HalfExpand,
    /// Ties toward zero.
    HalfTrunc,
    /// Ties to an even last digit (banker's rounding).
    HalfEven,
}

/// §15.5.2's digit options after defaulting — this is the `[[RoundingType]]` distinction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Digits {
    /// `fractionDigits`: round to `min`..`max` fraction digits.
    /// `fractionDigits`.
    Fraction {
        /// `minimumFractionDigits`.
        min: u8,
        /// `maximumFractionDigits`.
        max: u8,
    },
    /// `significantDigits`: round to `min`..`max` significant digits, `f` is `[[MaximumSignificantDigits]]`.
    /// `significantDigits`.
    Significant {
        /// `minimumSignificantDigits`.
        min: u8,
        /// `maximumSignificantDigits`.
        max: u8,
    },
    /// `morePrecision`/`lessPrecision` requested both, so the formatter computes both ways
    /// and picks the one with more (or fewer) fraction digits (§15.5.2's
    /// `[[RoundingType]]` is `morePrecision`/`lessPrecision`).
    MorePrecision {
        /// `minimumFractionDigits`.
        min_fraction: u8,
        /// `maximumFractionDigits`.
        max_fraction: u8,
        /// `minimumSignificantDigits`.
        min_significant: u8,
        /// `maximumSignificantDigits`.
        max_significant: u8,
    },
    /// `roundingPriority: "lessPrecision"`.
    LessPrecision {
        /// `minimumFractionDigits`.
        min_fraction: u8,
        /// `maximumFractionDigits`.
        max_fraction: u8,
        /// `minimumSignificantDigits`.
        min_significant: u8,
        /// `maximumSignificantDigits`.
        max_significant: u8,
    },
}

/// The fully resolved options of one `Intl.NumberFormat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberOptions {
    /// §15.5.1 - what surrounds the number.
    pub style: Style,
    /// §15.5.1 - how the number is written.
    pub notation: Notation,
    /// `compactDisplay`, only meaningful when `notation` is `compact`.
    /// `compactDisplay: "long"`.
    pub compact_display: bool,
    /// The rounding type and its digit bounds.
    pub digits: Digits,
    /// §15.3.5's `[[RoundingIncrement]]`, an integer in `1..=5000` dividing `10^max`.
    /// §15.3.5 - the increment digits snap to; `1` means "no increment".
    pub rounding_increment: u32,
    /// §15.3.5 - the rounding mode.
    pub rounding_mode: RoundingMode,
    /// `trailingZeroDisplay: "stripIfInteger"`.
    pub strip_if_integer: bool,
    /// §15.5.2 - when a sign is rendered.
    pub sign_display: SignDisplay,
    /// `useGrouping` reduced to a boolean: `"auto"`/`"always"`/`true` group,
    /// `"never"`/`"false"`/`"min2"`-as-off do not. `"min2"` is kept as grouping with the
    /// two-digit minimum, which is what `Grouping::min_grouping` already encodes.
    /// `useGrouping`, reduced to whether separators appear at all.
    pub use_grouping: bool,
    /// `Intl.NumberFormatV3`'s `groupingStrategy: "min2"`.
    pub grouping_min2: bool,
    /// §15.5.1's `[[MinimumIntegerDigits]]`, `1..=21` (default `1`).
    ///
    /// Zero-pads the integer part: `minimumIntegerDigits: 3` renders `7` as `"007"` and `0`
    /// as `"000"`. The count is of *digits*, so padding happens before grouping.
    pub min_integer_digits: u8,
}

impl Default for NumberOptions {
    fn default() -> Self {
        Self {
            style: Style::Decimal,
            notation: Notation::Standard,
            compact_display: false,
            // §15.5.2's default is `{min: 0, max: 3}` fraction digits.
            digits: Digits::Fraction { min: 0, max: 3 },
            rounding_increment: 1,
            rounding_mode: RoundingMode::HalfExpand,
            strip_if_integer: false,
            sign_display: SignDisplay::Auto,
            use_grouping: true,
            grouping_min2: false,
            min_integer_digits: 1,
        }
    }
}
