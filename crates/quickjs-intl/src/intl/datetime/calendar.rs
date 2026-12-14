//! Calendar identifiers — the `ca` extension key and `resolvedOptions().calendar`.
//!
//! Three questions come up, and each has a different answer:
//!
//! * **Is this a well-formed calendar value?** `CanonicalizeUnicodeExtensionType` plus the
//!   Unicode `type` grammar ([`canonical_calendar`]). A *malformed* value (`"İSO8601"`,
//!   `"gregory-nu"`) is a `RangeError` from the constructor, which
//!   `constructor-options-calendar-invalid.js` pins.
//! * **Does this build have data for it?** [`is_available_calendar`], i.e.
//!   `AvailableCalendars`. A well-formed but unavailable one (`"julian"`, `"bangla"`) is
//!   silently replaced by the locale default (§11.1.2 step 9), which
//!   `constructor-options-calendar-future-fallback.js` pins.
//! * **What does a calendar call itself, and which one does a locale default to?**
//!   [`calendar_name`] and [`default_calendar`].
//!
//! Keeping the first two apart is the whole point: validation must reject, resolution must
//! substitute, and one function cannot do both without losing which case it saw.

use icu::calendar::AnyCalendarKind;

/// Every calendar this build has data for — `AvailableCalendars`, in CLDR spelling.
///
/// This is ICU4X's compiled-in set, which is also ECMA-402's list minus the proposal-stage
/// calendars (`bangla`, `gujarati`, `kannada`, `marathi`, `odia`, `tamil`, `telugu`,
/// `vikram`) that `temporalHelpers.js` lists as `NotYetSupportedCalendars`.
pub const AVAILABLE_CALENDARS: [&str; 16] = [
    "buddhist",
    "chinese",
    "coptic",
    "dangi",
    "ethioaa",
    "ethiopic",
    "gregory",
    "hebrew",
    "indian",
    "islamic-civil",
    "islamic-tbla",
    "islamic-umalqura",
    "iso8601",
    "japanese",
    "persian",
    "roc",
];

/// Whether [`AVAILABLE_CALENDARS`] contains `name`.
#[must_use]
pub fn is_available_calendar(name: &str) -> bool {
    AVAILABLE_CALENDARS.contains(&name)
}

/// The `'static` spelling of an available calendar, so it can travel in
/// [`DateTimeOptions`](super::DateTimeOptions) the way the widths do.
#[must_use]
pub fn intern_calendar(name: &str) -> Option<&'static str> {
    AVAILABLE_CALENDARS
        .iter()
        .copied()
        .find(|item| *item == name)
}

/// `type = 3*8alphanum *("-" 3*8alphanum)` from UTS-35's `unicode_locale_extensions`.
///
/// Checked here rather than left to ICU4X's parser because `Value::try_from_str` is
/// deliberately lenient — it accepts `"ab"` — while the constructor's validation is not.
fn is_type_grammar(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// `CanonicalizeUValue("ca", value)`, or `None` when `value` is not a well-formed type.
///
/// Well-formed but *unknown* values come back **as themselves** (`"julian"` → `"julian"`): the
/// constructor has to accept them and substitute a default, so this function must not be the
/// place that rejects them.
///
/// `canonicalize-calendar.js` pins the aliases (`islamicc` → `islamic-civil`, `ISO8601` →
/// `iso8601`) and, in the other direction, that `"\u{130}SO8601"` (capital dotted I) is *not*
/// lowercased into a valid value — it fails the grammar, so it returns `None` and the caller
/// raises the `RangeError`.
#[must_use]
pub fn canonical_calendar(value: &str) -> Option<String> {
    use icu::locale::extensions::unicode::Value;
    use icu::locale::preferences::extensions::unicode::keywords::{
        CalendarAlgorithm, HijriCalendarAlgorithm,
    };
    // The grammar check first: `type = 3*8alphanum *("-" 3*8alphanum)`. `Value::try_from_str` is
    // more lenient than that (`"ab"` parses), while
    // `constructor-options-calendar-invalid.js` rejects every short and over-long subtag —
    // `"a"`, `"ab"`, `"abcdefghi"`, `"abc-abcdefghi"`, `"gregory-nu"` (a two-letter `nu`) — so
    // the `type` nonterminal is checked here.
    if !is_type_grammar(value) {
        return None;
    }
    let parsed = Value::try_from_str(value).ok()?;
    let Some(algorithm) = CalendarAlgorithm::try_from(&parsed).ok() else {
        // Well-formed but not a calendar CLDR names: keep the canonicalized spelling so
        // `is_available_calendar` can reject it and the caller can fall back.
        return Some(value.to_ascii_lowercase());
    };
    match AnyCalendarKind::try_from(algorithm) {
        Ok(kind) => Some(calendar_name(kind).to_string()),
        // `islamic`/`islamic-rgsa` have no single implementation. §11.1.2 steps 9–10 want them
        // replaced by an available calendar rather than dropped, so they keep their own
        // spelling here and the caller does the replacing.
        Err(()) => Some(
            match algorithm {
                CalendarAlgorithm::Hijri(Some(HijriCalendarAlgorithm::Rgsa)) => "islamic-rgsa",
                _ => "islamic",
            }
            .to_string(),
        ),
    }
}

/// The CLDR name of a calendar, as `resolvedOptions().calendar` reports it.
#[must_use]
pub fn calendar_name(kind: AnyCalendarKind) -> &'static str {
    match kind {
        AnyCalendarKind::Buddhist => "buddhist",
        AnyCalendarKind::Chinese => "chinese",
        AnyCalendarKind::Coptic => "coptic",
        AnyCalendarKind::Dangi => "dangi",
        AnyCalendarKind::Ethiopian => "ethiopic",
        AnyCalendarKind::EthiopianAmeteAlem => "ethioaa",
        AnyCalendarKind::Gregorian => "gregory",
        AnyCalendarKind::Hebrew => "hebrew",
        AnyCalendarKind::Indian => "indian",
        AnyCalendarKind::HijriTabularTypeIIFriday => "islamic-civil",
        AnyCalendarKind::HijriTabularTypeIIThursday => "islamic-tbla",
        AnyCalendarKind::HijriUmmAlQura => "islamic-umalqura",
        AnyCalendarKind::Iso => "iso8601",
        AnyCalendarKind::Japanese => "japanese",
        AnyCalendarKind::Persian => "persian",
        AnyCalendarKind::Roc => "roc",
        _ => "gregory",
    }
}

/// The calendar a locale uses when nothing overrides it.
///
/// CLDR's default calendar is a *region* preference (`TH` → buddhist, `AF`/`IR` → persian,
/// `SA` → islamic-umalqura), which is what
/// [`CalendarPreferences`](icu::calendar::preferences::CalendarPreferences) reads — but only
/// once the locale is maximized, because `th` alone carries no region.
#[must_use]
pub fn default_calendar(tag: &str) -> String {
    let Ok(mut locale) = tag.parse::<icu::locale::Locale>() else {
        return "gregory".to_string();
    };
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    #[allow(deprecated)]
    let algorithm =
        icu::calendar::preferences::CalendarPreferences::from(&locale).resolved_algorithm();
    match AnyCalendarKind::try_from(algorithm) {
        Ok(kind) => calendar_name(kind).to_string(),
        Err(()) => "gregory".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_spellings_come_back_as_cldr_names() {
        assert_eq!(canonical_calendar("ISO8601").as_deref(), Some("iso8601"));
        assert_eq!(
            canonical_calendar("islamicc").as_deref(),
            Some("islamic-civil")
        );
        assert_eq!(
            canonical_calendar("islamic-civil").as_deref(),
            Some("islamic-civil")
        );
        assert_eq!(canonical_calendar("ETHIOPIC").as_deref(), Some("ethiopic"));
        assert_eq!(canonical_calendar("ethioaa").as_deref(), Some("ethioaa"));
        assert_eq!(
            canonical_calendar("ethiopic-amete-alem").as_deref(),
            Some("ethioaa")
        );
    }

    #[test]
    fn every_advertised_calendar_resolves_to_itself() {
        for name in AVAILABLE_CALENDARS {
            assert_eq!(
                canonical_calendar(name).as_deref(),
                Some(name),
                "{name} is advertised but does not round-trip"
            );
        }
    }

    #[test]
    fn a_malformed_value_is_not_a_calendar() {
        // Capital dotted I: `canonicalize-calendar.js` wants a `RangeError` for this.
        assert_eq!(canonical_calendar("\u{130}SO8601"), None);
        for text in [
            "",
            "a",
            "ab",
            "abcdefghi",
            "abc-abcdefghi",
            "!invalid!",
            "-gregory-",
            "gregory-",
            "gregory--",
            "gregory-nu",
            "gregory-nu-",
            "gregory-nu-latn",
            "gregoryé",
            "gregory역법",
        ] {
            assert_eq!(canonical_calendar(text), None, "{text:?} must be malformed");
        }
    }

    #[test]
    fn a_well_formed_unknown_value_survives_for_the_fallback() {
        // §11.1.2 replaces an unavailable calendar with the locale default, so the lookup has
        // to *not* fail here; the caller does the replacing.
        assert_eq!(canonical_calendar("julian").as_deref(), Some("julian"));
        assert!(!is_available_calendar("julian"));
        assert!(!is_available_calendar("bangla"));
        assert!(is_available_calendar("gregory"));
    }

    #[test]
    fn default_calendars_follow_the_locale() {
        assert_eq!(default_calendar("en-US"), "gregory");
        assert_eq!(default_calendar("th"), "buddhist");
        assert_eq!(default_calendar("fa"), "persian");
        assert_eq!(default_calendar("ja-JP-u-ca-japanese"), "japanese");
    }
}
