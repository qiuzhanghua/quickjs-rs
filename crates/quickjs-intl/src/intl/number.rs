//! Number formatting for `Intl.NumberFormat` (ECMA-402 §15).
//!
//! The split between this crate and ICU4X is the opposite of what it looks like at first
//! glance: **ICU4X supplies the data, not the algorithm**. `icu_decimal`'s `DecimalFormatter`
//! has one knob (`GroupingStrategy`) and no notion of `roundingMode`, `signDisplay`,
//! `roundingIncrement` or significant digits — ECMA-402 needs all of them, and they are
//! observable to the last digit. So the digit pipeline here is a port of §15.3.5
//! (`ToRawFixed`/`ToRawPrecision`/`ComputeExponent`), and ICU4X is consulted only for the
//! locale-dependent pieces: separators, sign affixes, the numbering system's digits and the
//! grouping sizes.
//!
//! That was measured, not assumed. `DecimalFormatter::format_to_string` on `1234.5` with `en`
//! already answers `"1,234.5"`, which looks like enough — until
//! `constructor-roundingIncrement.js` asks for `roundingIncrement: 5` with
//! `maximumFractionDigits: 0` and expects `1235`, and there is no API to ask for it.

use icu::decimal::provider::{DecimalDigitsV1, DecimalSymbolsV1};
use icu_provider::DataProvider;
use icu_provider::prelude::*;

pub mod currency;
pub mod digits;
pub mod format;
pub mod options;
pub mod percent;
pub mod unit;

pub use format::{FormattedNumber, NumberPart, format_integer_digits, format_number};
pub use options::{NumberOptions, SignDisplay, Style};

/// The locale-dependent strings and sizes a formatted number needs.
///
/// Loaded straight from `icu_decimal`'s data rather than kept as a second table, so a CLDR
/// update moves both together. `DecimalFormatter` owns the same payloads but keeps the
/// fields private, which is why this goes through the provider instead of through the
/// formatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbols {
    /// Character separating the integer and fraction parts.
    pub decimal_separator: String,
    /// Character between digit groups.
    pub grouping_separator: String,
    /// Prefix for a negative number (`"-"` in every shipped locale so far).
    pub minus_prefix: String,
    /// Suffix for a negative number (empty in every shipped locale so far).
    pub minus_suffix: String,
    /// Prefix for an explicit positive number (`signDisplay: "always"`).
    pub plus_prefix: String,
    /// Suffix for an explicit positive number.
    pub plus_suffix: String,
    /// The ten digits of the numbering system, in order. `Latn` is `['0'..='9']`.
    pub digits: [char; 10],
    /// `(primary, secondary, min_grouping)` — `GroupingSizes` from the data.
    pub grouping: Grouping,
    /// The numbering system the data actually resolved to (`"Latn"` on fallback).
    pub numbering_system: String,
    /// The locale these symbols came from, so currency/unit affixes can be looked up without
    /// threading the tag through every call.
    pub locale: icu::locale::Locale,
}

/// Where to place group separators, from CLDR's `decimal/…/symbols`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grouping {
    /// Size of the lowest group; `0` means "never group".
    pub primary: u8,
    /// Size of every group after the first.
    pub secondary: u8,
    /// Minimum integer digit count needed before the first separator appears.
    pub min_grouping: u8,
}

impl Default for Symbols {
    /// The en-US/Latn shape: what an embedder gets when ICU4X has no data for the requested
    /// (locale, numbering system) pair, and what the no-`intl` build uses throughout.
    fn default() -> Self {
        Self {
            decimal_separator: ".".into(),
            grouping_separator: ",".into(),
            minus_prefix: "-".into(),
            minus_suffix: String::new(),
            plus_prefix: "+".into(),
            plus_suffix: String::new(),
            digits: ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'],
            grouping: Grouping {
                primary: 3,
                secondary: 3,
                min_grouping: 1,
            },
            numbering_system: "latn".into(),
            locale: icu::locale::locale!("und"),
        }
    }
}

/// Resolve the symbols and digits for `locale`.
///
/// `numbering_system` overrides the locale's default, as §15.2.1 does: the explicitly
/// requested `-u-nu-` value wins, and a numbering system ICU4X has no data for falls back to
/// the locale's own (that fallback is ICU4X's, and it is the one ECMA-402 wants — the spec
/// says an unsupported `numberingSystem` is not an error).
pub fn symbols_for(locale: &icu::locale::Locale, numbering_system: Option<&str>) -> Symbols {
    symbols_for_impl(locale, numbering_system)
}

/// Same as [`symbols_for`], keyed by a canonical tag, so the engine never has to name `icu`.
pub fn symbols_for_tag(tag: &str, numbering_system: Option<&str>) -> Symbols {
    match tag.parse::<icu::locale::Locale>() {
        Ok(locale) => symbols_for_impl(&locale, numbering_system),
        Err(_) => Symbols::default(),
    }
}

fn symbols_for_impl(locale: &icu::locale::Locale, numbering_system: Option<&str>) -> Symbols {
    let mut locale = locale.clone();
    // Maximize so `ja` gets `ja-JP`'s symbols rather than the root's.
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);

    let requested = numbering_system
        .and_then(|system| DataMarkerAttributes::try_from_string(system.to_owned()).ok());

    let Some(symbols) = load_symbols(&locale, requested.as_deref()) else {
        return Symbols::default();
    };

    let strings = &symbols.get().strings;
    // ICU4X stores the numbering system in lower case (`"latn"`); ECMA-402's
    // `resolvedOptions().numberingSystem` reports the canonical spelling (`"Latn"`).
    let resolved = strings.numsys().to_string();
    // The digits follow the *requested* system when it has data, even if the symbols fell
    // back: `en-u-nu-thai` has no `en/thai` symbols (it uses English separators) but still
    // renders Thai digits — that is the whole point of the option, and `DecimalFormatter`
    // documents the same split ("symbols latn, digits thai"). Only when the requested system
    // has no digit data either does the resolved one apply.
    let requested_digits =
        numbering_system.and_then(|system| load_digits(&system.to_ascii_lowercase()));
    let resolved_digits = load_digits(&resolved);
    let digits = requested_digits
        .or(resolved_digits)
        .unwrap_or(Symbols::default().digits);

    Symbols {
        decimal_separator: strings.decimal_separator().to_string(),
        grouping_separator: strings.grouping_separator().to_string(),
        minus_prefix: strings.minus_sign_prefix().to_string(),
        minus_suffix: strings.minus_sign_suffix().to_string(),
        plus_prefix: strings.plus_sign_prefix().to_string(),
        plus_suffix: strings.plus_sign_suffix().to_string(),
        digits,
        grouping: Grouping {
            primary: symbols.get().grouping_sizes.primary,
            secondary: symbols.get().grouping_sizes.secondary,
            min_grouping: symbols.get().grouping_sizes.min_grouping,
        },
        // Report the system the *digits* came from: `en-u-nu-thai` answers `"Thai"` even
        // though its symbols came from plain `en`.
        locale: locale.clone(),
        numbering_system: if requested_digits.is_some() {
            numbering_system
                .map(canonical_numbering_system)
                .unwrap_or_else(|| canonical_numbering_system(&resolved))
        } else {
            canonical_numbering_system(&resolved)
        },
    }
}

/// Load `decimal/symbols/v1`, first with the requested numbering system as an attribute,
/// then without it so the locale's default applies.
///
/// The two-step order is ICU4X's own: `th` stores its symbols under `th/thai`, while
/// `en-u-nu-thai` has no `en/thai` entry and falls through to plain `en` symbols carrying
/// `latn` — and `latn` digits with `thai` requested is exactly what the spec's "unsupported
/// numbering system is not an error" rule wants.
fn load_symbols(
    locale: &icu::locale::Locale,
    requested: Option<&DataMarkerAttributes>,
) -> Option<DataPayload<DecimalSymbolsV1>> {
    let provider = icu::decimal::provider::Baked;
    let data_locale = DataLocale::from(locale.id.clone());

    if let Some(attributes) = requested {
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &data_locale),
            ..Default::default()
        };
        if let Ok(response) = provider.load(request) {
            return Some(response.payload);
        }
    }
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_locale(&data_locale),
        ..Default::default()
    };
    provider.load(request).ok().map(|response| response.payload)
}

/// Load `decimal/digits/v1` for a numbering system (stored under `und` with the numbering
/// system as the marker attribute), falling back to the static table for the systems whose
/// data ICU4X does not ship.
fn load_digits(numbering_system: &str) -> Option<[char; 10]> {
    let attributes = DataMarkerAttributes::try_from_string(numbering_system.to_owned()).ok()?;
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes(&attributes),
        ..Default::default()
    };
    if let Ok(response) = icu::decimal::provider::Baked.load(request) {
        let payload: DataPayload<DecimalDigitsV1> = response.payload;
        return Some(*payload.get());
    }
    digits::digits_for(numbering_system)
}

/// Is `name` a numbering system this build can render?
///
/// `ResolveLocale` needs this to decide whether a `-u-nu-` extension value or a
/// `numberingSystem` option is usable at all: ECMA-402 says an unsupported value is *not* an
/// error, it just loses the resolution to the next source. `native`/`traditio`/`finance` are
/// the CLDR aliases the spec explicitly forbids in `[[LocaleData]]`, and ICU4X has no digits
/// for them either, so they fall out of the same check.
pub fn is_supported_numbering_system(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    if matches!(lowered.as_str(), "native" | "traditio" | "finance") {
        return false;
    }
    load_digits(&lowered).is_some()
}

/// The numbering system `tag` uses when nothing overrides it (`"latn"` for `en`, `"arab"`
/// for `ar`).
pub fn default_numbering_system(tag: &str) -> String {
    symbols_for_tag(tag, None).numbering_system
}

/// A `'static` copy of a numbering-system name, for the option bags that have to stay `Copy`.
///
/// The set of names is tiny and fixed (CLDR's list plus whatever a caller passes before
/// validation), so the leak is bounded — the same trade the builtin source blobs make.
pub fn intern(name: &str) -> &'static str {
    static INTERNED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<&'static str>>,
    > = std::sync::OnceLock::new();
    let mut interned = INTERNED
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
        .lock()
        .expect("numbering-system intern lock");
    if let Some(existing) = interned.get(name) {
        return existing;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    interned.insert(leaked);
    leaked
}

/// Does this build have number-formatting data for `tag`?
///
/// `supportedLocalesOf` has to answer "no data" for *something*, and the honest test is
/// whether the locale names a language at all: `zxx` ("no linguistic content") and a bare
/// `und` both resolve to the root locale, which is not a locale anyone speaks.
pub fn is_supported_locale(tag: &str) -> bool {
    let Ok(mut locale) = tag.parse::<icu::locale::Locale>() else {
        return false;
    };
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    !matches!(locale.id.language.as_str(), "und" | "zxx")
}

/// `resolvedOptions().numberingSystem` is a **Unicode type value**, so it stays lower case
/// (`"latn"`, `"thai"`, `"arab"`) — that is also the spelling `Intl.Locale`'s
/// `numberingSystem` getter answers and what test262's `isValidNumberingSystem` accepts.
///
/// This used to upper-case the first letter to `"Latn"`, which reads like the Unicode
/// `Script` value but is not what ECMA-402 reports: `resolvedOptions/basic.js` failed with
/// `Invalid numbering system: Latn`.
fn canonical_numbering_system(raw: &str) -> String {
    raw.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_symbols_are_latn() {
        let symbols = Symbols::default();
        assert_eq!(symbols.decimal_separator, ".");
        assert_eq!(symbols.grouping_separator, ",");
        assert_eq!(symbols.digits[0], '0');
        assert_eq!(symbols.digits[9], '9');
        assert_eq!(symbols.grouping.primary, 3);
        assert_eq!(symbols.numbering_system, "latn");
    }

    #[test]
    fn en_and_de_differ_on_separators() {
        let en = symbols_for(&"en".parse().unwrap(), None);
        assert_eq!(en.decimal_separator, ".");
        assert_eq!(en.grouping_separator, ",", "en groups with a comma");
        assert_eq!(en.numbering_system, "latn");

        let de = symbols_for(&"de".parse().unwrap(), None);
        // `de` writes 1.234,5 — the separators are the other way round.
        assert_eq!(
            de.decimal_separator, ",",
            "de's fractional separator is a comma"
        );
        assert_eq!(de.grouping_separator, ".", "de groups with a dot");
    }

    #[test]
    fn arabic_uses_arab_digits() {
        let ar = symbols_for(&"ar".parse().unwrap(), None);
        // `ar` defaults to `arab`, whose zero is U+0660.
        // A Unicode *type* value, so lower case — `resolvedOptions/basic.js` requires it.
        assert_eq!(ar.numbering_system, "arab");
        assert_eq!(ar.digits[0], '\u{0660}');
        assert_eq!(ar.digits[9], '\u{0669}');
    }

    #[test]
    fn numbering_system_override_wins() {
        // `en-u-nu-thai` keeps en's separators but switches the digits.
        let thai = symbols_for(&"en".parse().unwrap(), Some("thai"));
        assert_eq!(thai.numbering_system, "thai");
        assert_eq!(thai.digits[0], '\u{0E50}');
        assert_eq!(thai.grouping_separator, ",", "separators stay English");
    }

    #[test]
    fn unknown_numbering_system_falls_back_to_the_locale_default() {
        // Not an error: §15.2.1 lets an unsupported `numberingSystem` fall through.
        let symbols = symbols_for(&"en".parse().unwrap(), Some("wxyz"));
        assert_eq!(symbols.numbering_system, "latn");
        assert_eq!(symbols.digits[0], '0');
    }
}
