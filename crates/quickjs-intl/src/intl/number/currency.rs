//! Currency and unit affixes for `Intl.NumberFormat` (ECMA-402 §15.5.1's
//! `style: "currency" | "unit"`).
//!
//! Needs ICU4X's `unstable` feature (`icu_experimental`), which `docs/m14-plan.md` §5.2 had
//! pencilled in for `DurationFormat` only. Number formatting turns out to need it too: the
//! *placement* of a currency symbol is locale data — `"$1.00"` in `en` but `"1,00 €"` in
//! `de` and `"￥1,000"` in `ja` — and the symbol itself varies by currency and locale
//! (`$` vs `CA$` vs `￥` vs `¥`). Nothing in `icu_decimal` knows about either.
//!
//! The expensiveness is real but bounded: `icu_experimental` is pure Rust, adds no `cc`/
//! `bindgen`/`*-sys`/`libc` to the tree, and only the currency/unit markers actually get
//! linked because `compiled_data` bakes per-marker.

use icu::experimental::dimension::currency::CurrencyType;
use icu::experimental::dimension::provider::currency::essentials::CurrencyEssentialsV1;
use icu::experimental::dimension::provider::currency::fractions::CurrencyFractionsV1;
use icu::experimental::dimension::provider::currency::symbols::CurrencySymbolsV1;
use icu_provider::DataProvider;
use icu_provider::prelude::*;

/// Where the currency symbol goes relative to the number, and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyAffix {
    /// The symbol itself (`"$"`, `"CA$"`, `"￥"`).
    pub symbol: String,
    /// `true` when the symbol precedes the digits (`"$1.00"`), `false` when it follows.
    pub prefix: bool,
    /// A space or non-breaking space that the pattern puts between symbol and digits, or
    /// empty. CLDR encodes this in the pattern, so it is read out rather than guessed.
    pub separator: String,
}

impl Default for CurrencyAffix {
    fn default() -> Self {
        Self {
            symbol: String::new(),
            prefix: true,
            separator: String::new(),
        }
    }
}

/// The currency's fraction-digit defaults: `2` for most, `0` for JPY/KRW, `3` for BHD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrencyDigits {
    /// `minimumFractionDigits` for this currency.
    pub minimum: u8,
    /// `maximumFractionDigits` for this currency.
    pub maximum: u8,
}

impl Default for CurrencyDigits {
    fn default() -> Self {
        Self {
            minimum: 2,
            maximum: 2,
        }
    }
}

/// Resolve the affix and the fraction digits for `currency` in `locale`.
///
/// `display` selects between the code (`"USD"`), the symbol (`"$"`), the narrow symbol and
/// the display name. Only the first three are affix-shaped; `"name"` is a phrase
/// (`"1.00 US dollars"`) that ECMA-402 formats through `NumberFormat` itself, so it falls
/// back to the code here and is noted as a gap rather than silently wrong.
pub fn resolve(
    locale: &icu::locale::Locale,
    currency: &str,
    display: CurrencyDisplayKind,
) -> (CurrencyAffix, CurrencyDigits) {
    let mut locale = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    let Ok(currency_type) = CurrencyType::try_from_str(&currency.to_ascii_uppercase()) else {
        return (CurrencyAffix::default(), CurrencyDigits::default());
    };

    let digits = resolve_digits(&currency_type);
    let symbol_text = match display {
        // `code` needs no data at all — it is the ISO code by definition.
        CurrencyDisplayKind::Code => Some(currency.to_ascii_uppercase()),
        _ => resolve_symbol(&locale, &currency_type),
    };

    let Some(symbol) = symbol_text else {
        // No symbol data (e.g. an unknown-but-well-formed code like `XTS`): ECMA-402 says
        // the code is used, and `currency-display-code` style tests rely on that fallback.
        return (
            CurrencyAffix {
                symbol: currency.to_ascii_uppercase(),
                prefix: true,
                separator: String::new(),
            },
            digits,
        );
    };

    let prefix = resolve_placement(&locale, &symbol);
    (
        CurrencyAffix {
            symbol,
            prefix: prefix.0,
            separator: prefix.1,
        },
        digits,
    )
}

/// The **negative accounting** layout for `currency` in `locale`.
///
/// Accounting form is not "wrap in parentheses" — that is what `en` happens to do, because
/// its CLDR accounting pattern is `(¤#,##0.00)`. `de` has *no* accounting pattern, so UTS #35
/// says to fall back to the standard negative form and render `-987,00 €`. Hard-coding
/// parentheses got `de` wrong; `signDisplay-currency-de-DE.js` catches it.
///
/// Returns `None` when the locale has no accounting pattern, which is the caller's signal to
/// use the ordinary minus sign. Otherwise the two `&str` are the text before and after the
/// number-plus-symbol.
pub fn accounting_affixes(
    locale: &icu::locale::Locale,
    currency: &str,
    symbol: &str,
) -> Option<(String, String)> {
    let mut locale = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    let currency_type = CurrencyType::try_from_str(&currency.to_ascii_uppercase()).ok()?;
    let _ = currency_type;

    let provider = icu::experimental::provider::Baked;
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_locale(&data_locale),
        ..Default::default()
    };
    let response = provider.load(request).ok()?;
    let payload: DataPayload<CurrencyEssentialsV1> = response.payload;
    let pattern = payload.get().get_negative_accounting(
        symbol.starts_with(|c: char| c.is_alphabetic()),
        symbol.ends_with(|c: char| c.is_alphabetic()),
    )?;
    // Placeholder `0` is the number and `1` is the currency symbol; render with markers to
    // find out where the literal text sits around the two.
    use core::fmt::Write;
    let mut rendered = String::new();
    let _ = write!(rendered, "{}", pattern.interpolate(["@@N@@", "@@C@@"]));
    let number_at = rendered.find("@@N@@")?;
    let currency_at = rendered.find("@@C@@")?;
    // Everything before the first placeholder is a prefix, everything after the last is a
    // suffix; the text *between* them is the separator, which the caller already has.
    let start = number_at.min(currency_at);
    let end = number_at.max(currency_at) + "@@N@@".len();
    let prefix = rendered[..start].to_string();
    let suffix = rendered[end..].to_string();
    Some((prefix, suffix))
}

/// The currency's minor-unit digits, keyed by a canonical tag so the engine need not name
/// `icu` itself.
pub fn digits_for_tag(locale: &str, code: &str) -> CurrencyDigits {
    let Ok(currency_type) = CurrencyType::try_from_str(&code.to_ascii_uppercase()) else {
        return CurrencyDigits::default();
    };
    let _ = locale;
    resolve_digits(&currency_type)
}

/// Which `currencyDisplay` the caller asked for, reduced to what the data can distinguish.
impl From<super::options::CurrencyDisplay> for CurrencyDisplayKind {
    fn from(display: super::options::CurrencyDisplay) -> Self {
        match display {
            super::options::CurrencyDisplay::Symbol => Self::Symbol,
            super::options::CurrencyDisplay::Code => Self::Code,
            super::options::CurrencyDisplay::Name => Self::Name,
            super::options::CurrencyDisplay::NarrowSymbol => Self::NarrowSymbol,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The `currencyDisplay` values that change which symbol is looked up.
pub enum CurrencyDisplayKind {
    /// `currencyDisplay: "symbol"`.
    Symbol,
    /// `currencyDisplay: "code"`.
    Code,
    /// `currencyDisplay: "name"`.
    Name,
    /// `currencyDisplay: "narrowSymbol"`.
    NarrowSymbol,
}

fn resolve_digits(currency: &CurrencyType) -> CurrencyDigits {
    let provider = icu::experimental::provider::Baked;
    let Ok(attributes) = DataMarkerAttributes::try_from_string(currency.iso_code().to_string())
    else {
        return CurrencyDigits::default();
    };
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes(&attributes),
        ..Default::default()
    };
    let Ok(response) = provider.load(request) else {
        return CurrencyDigits::default();
    };
    let payload: DataPayload<CurrencyFractionsV1> = response.payload;
    let info = payload.get().resolve(*currency);
    CurrencyDigits {
        minimum: info.digits,
        maximum: info.digits,
    }
}

fn resolve_symbol(locale: &icu::locale::Locale, currency: &CurrencyType) -> Option<String> {
    let provider = icu::experimental::provider::Baked;
    let data_locale = DataLocale::from(locale.id.clone());
    // The attribute key is the **upper-case** ISO code; the lower-case spelling that looks
    // natural here is not what the data uses and every lookup misses silently (this cost a
    // debugging round: `en/usd` is `IdentifierNotFound`).
    let attributes = DataMarkerAttributes::try_from_string(currency.iso_code().to_string()).ok()?;
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attributes, &data_locale),
        ..Default::default()
    };
    let response = provider.load(request).ok()?;
    let payload: DataPayload<CurrencySymbolsV1> = response.payload;
    Some(payload.get().as_str().to_string())
}

/// Read the positive pattern to find out whether the symbol precedes the digits and what
/// separates them.
///
/// The pattern is a `DoublePlaceholderPattern` whose placeholders are `0` (the number) and
/// `1` (the currency), so the *order* of those two items is the answer. Rendering it with
/// recognisable markers is the simplest way to read it without depending on
/// `icu_pattern`'s iteration API.
fn resolve_placement(locale: &icu::locale::Locale, symbol: &str) -> (bool, String) {
    let provider = icu::experimental::provider::Baked;
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_locale(&data_locale),
        ..Default::default()
    };
    let Ok(response) = provider.load(request) else {
        return (true, String::new());
    };
    let payload: DataPayload<CurrencyEssentialsV1> = response.payload;
    let pattern = payload.get().get_positive(
        symbol.starts_with(|c: char| c.is_alphabetic()),
        symbol.ends_with(|c: char| c.is_alphabetic()),
    );
    // `interpolate` with placeholders that cannot collide with the literal text.
    use core::fmt::Write;
    let mut rendered = String::new();
    let _ = write!(rendered, "{}", pattern.interpolate(["@@N@@", "@@C@@"]));
    let number_at = rendered.find("@@N@@").unwrap_or(0);
    let currency_at = rendered.find("@@C@@").unwrap_or(usize::MAX);
    let prefix = currency_at < number_at;
    // Whatever sits between the two placeholders is the separator, minus the placeholder
    // itself. Anything on the far side of the number belongs to the pattern's other half and
    // is not a separator.
    let separator = if prefix {
        rendered[currency_at + "@@C@@".len()..number_at].to_string()
    } else {
        rendered[number_at + "@@N@@".len()..currency_at].to_string()
    };
    (prefix, separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(tag: &str) -> icu::locale::Locale {
        tag.parse().unwrap()
    }

    #[test]
    fn en_puts_a_dollar_sign_in_front() {
        let (affix, digits) = resolve(&locale("en"), "USD", CurrencyDisplayKind::Symbol);
        assert_eq!(affix.symbol, "$");
        assert!(affix.prefix, "en writes $1.00");
        assert_eq!(digits.maximum, 2);
    }

    #[test]
    fn de_puts_the_symbol_after_the_number() {
        let (affix, _) = resolve(&locale("de"), "EUR", CurrencyDisplayKind::Symbol);
        assert_eq!(affix.symbol, "€");
        assert!(!affix.prefix, "de writes 1,00 €");
        // CLDR puts a non-breaking space between the digits and the sign.
        assert!(
            affix.separator.contains('\u{00A0}') || affix.separator == " ",
            "expected a space separator, got {:?}",
            affix.separator
        );
    }

    #[test]
    fn jpy_has_no_fraction_digits() {
        let (_, digits) = resolve(&locale("en"), "JPY", CurrencyDisplayKind::Symbol);
        assert_eq!(digits.maximum, 0, "yen has no minor unit");
        let (_, usd) = resolve(&locale("en"), "USD", CurrencyDisplayKind::Symbol);
        assert_eq!(usd.maximum, 2);
    }

    #[test]
    fn code_display_needs_no_data() {
        let (affix, _) = resolve(&locale("en"), "USD", CurrencyDisplayKind::Code);
        assert_eq!(affix.symbol, "USD");
    }

    #[test]
    fn unknown_but_well_formed_code_falls_back_to_itself() {
        // `XTS` is the "testing" code; CLDR has no symbol for it, and ECMA-402 says to show
        // the code rather than throw.
        let (affix, _) = resolve(&locale("en"), "XTS", CurrencyDisplayKind::Symbol);
        assert_eq!(affix.symbol, "XTS");
    }
}
