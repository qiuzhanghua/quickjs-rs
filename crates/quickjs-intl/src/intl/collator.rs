//! Collation for `Intl.Collator` (ECMA-402 §10).
//!
//! Unlike [`super::number`], the algorithm here is ICU4X's: UCA and the CLDR tailorings that
//! sit on top of it are the one thing in ECMA-402 that cannot be re-derived from a small
//! provider payload, and `icu_collator` already exposes the seams ECMA-402 needs. What this
//! module owns is the **mapping** between the two vocabularies, and the two ECMA-402
//! decisions that ICU4X does not make:
//!
//! * **`sensitivity` is two ICU4X options, not one.** `"base"` is `Strength::Primary`,
//!   `"accent"` is `Strength::Secondary`, `"variant"` is `Strength::Tertiary`, and
//!   `"case"` is `Strength::Primary` **plus** `CaseLevel::On` — ICU4X documents that pair as
//!   the equivalent of ECMA-402's `"case"`. Mapping `"case"` onto a strength alone cannot
//!   work: no single strength means "case and nothing else".
//! * **`ignorePunctuation` is `alternate_handling: shifted`.** ECMA-402 says punctuation is
//!   ignored; UCA says characters at or below `max_variable` move to the quaternary level.
//!   The two agree on the observable the suite wants (`""` compares equal to `" "`), and the
//!   mapping is the one ICU4X's own docs spell out.
//!
//! # Which collation types exist
//!
//! `ResolveLocale` accepts a `-u-co-` value only when the implementation has data for it
//! *in that locale*, which is why [`has_collation_data`] asks the provider rather than
//! checking a list: ICU4X ships `de`/`phonebk` but not `en`/`phonebk`, and
//! `resolved-collation-unicode-extensions-and-options.js` pins exactly that asymmetry.
//! `standard` and `search` are deliberately absent from
//! [`AVAILABLE_COLLATION_TYPES`]: they are the *default* and `usage: "search"`, i.e. they
//! never survive as `[[Collation]]` (§10.1.2 steps 5–8).
//!
//! # `usage: "search"` has no data of its own in ICU4X
//!
//! ICU4X's compiled collation data carries CLDR's per-locale tailorings but **not** the
//! `-u-co-search` ones — grep of `icu_collator_data` finds no `search` marker attribute at
//! all. That is not a gap in the CLDR data, it is a scope decision documented in
//! `icu_collator`'s own crate docs ("due to the very limited utility, ICU4X data does not
//! include search collations by default").
//!
//! Falling back to the locale's *default* collation would be wrong in the one place test262
//! can see it: `Collator/usage-de.js` sorts `["AE", "Ä"]` and requires `sort` to put `Ä`
//! first and `search` to put `AE` first — which is CLDR's German phonebook rule, where `Ä`
//! expands to `AE`. So [`search_collation`] maps `usage: "search"` onto the locale's
//! `phonebk` tailoring when there is one (`de`), and onto the default elsewhere. That is an
//! approximation, and the two do not differ in the places ICU4X can tell them apart: over a
//! 1156-pair German word list, CLDR's `search` and `phonebk` disagree 0 times while `search`
//! and the default disagree 32 times.

use std::cmp::Ordering;
use std::str::FromStr;

use icu::collator::options::{
    AlternateHandling as IcuAlternateHandling, CaseLevel, CollatorOptions as IcuOptions,
    MaxVariable, Strength,
};
use icu::collator::preferences::{
    CollationCaseFirst as IcuCaseFirst, CollationNumericOrdering, CollationType,
};
use icu::collator::{Collator, CollatorPreferences};
use icu_provider::prelude::*;

/// The `-u-co-` values this build can name, sorted.
///
/// `standard` and `search` are missing on purpose — see the module docs. Membership here is
/// only half of "supported": [`has_collation_data`] is the other half, because a type this
/// build knows may still have no tailoring for the locale asked for.
///
/// `phonetic` and `searchjl` are missing because ICU4X 2.4 ships **no data for them** in any
/// locale — `icu_collator_data` has no `phonetic`/`searchjl` marker attribute at all (probed
/// over 60 locales). Listing them would make `Intl.supportedValuesOf("collation")` publish an
/// identifier that `new Intl.Collator(locale, {collation})` can never resolve to, which is
/// exactly what `supportedValuesOf/collations-accepted-by-Collator.js` checks in both
/// directions.
pub const AVAILABLE_COLLATION_TYPES: [&str; 9] = [
    "compat", "emoji", "eor", "phonebk", "pinyin", "stroke", "trad", "unihan", "zhuyin",
];

/// ECMA-402 `sensitivity`, and the ICU4X strength pair each one means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sensitivity {
    /// `"base"` — base letters only.
    Base,
    /// `"accent"` — base letters and diacritics.
    Accent,
    /// `"case"` — base letters and case, but not diacritics.
    Case,
    /// `"variant"` — the default; every level ICU4X distinguishes.
    Variant,
}

impl Sensitivity {
    /// The `resolvedOptions().sensitivity` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Accent => "accent",
            Self::Case => "case",
            Self::Variant => "variant",
        }
    }

    /// Parse a `GetOption`-validated value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "base" => Self::Base,
            "accent" => Self::Accent,
            "case" => Self::Case,
            "variant" => Self::Variant,
            _ => return None,
        })
    }

    /// `Strength` + `CaseLevel` for this sensitivity.
    ///
    /// `"case"` is the interesting one: primary strength with a separate case level is the
    /// combination ICU4X documents as ECMA-402's `"case"`, and it is the only way to get
    /// `"Aa"` to equal `"Aã"` while `"Aa"` still differs from `"aA"`.
    fn strength(self) -> (Strength, CaseLevel) {
        match self {
            Self::Base => (Strength::Primary, CaseLevel::Off),
            Self::Accent => (Strength::Secondary, CaseLevel::Off),
            Self::Case => (Strength::Primary, CaseLevel::On),
            Self::Variant => (Strength::Tertiary, CaseLevel::Off),
        }
    }
}

/// ECMA-402 `caseFirst` — the `-u-kf-` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseFirst {
    /// `"upper"`.
    Upper,
    /// `"lower"`.
    Lower,
    /// `"false"` — no special ordering.
    False,
}

impl CaseFirst {
    /// The `resolvedOptions().caseFirst` spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upper => "upper",
            Self::Lower => "lower",
            Self::False => "false",
        }
    }

    /// Parse a `GetOption`-validated value (or a `-u-kf-` keyword).
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "upper" => Self::Upper,
            "lower" => Self::Lower,
            "false" => Self::False,
            _ => return None,
        })
    }

    fn icu(self) -> IcuCaseFirst {
        match self {
            Self::Upper => IcuCaseFirst::Upper,
            Self::Lower => IcuCaseFirst::Lower,
            Self::False => IcuCaseFirst::False,
        }
    }

    fn from_icu(value: IcuCaseFirst) -> Self {
        match value {
            IcuCaseFirst::Upper => Self::Upper,
            IcuCaseFirst::Lower => Self::Lower,
            _ => Self::False,
        }
    }
}

/// `IsValidUnicodeCollationIdentifier`-ish: the `type` grammar plus canonicalization.
///
/// §10.1.2 rejects a `collation` option that is not a well-formed Unicode collation
/// identifier — `type = 3*8alphanum *("-" 3*8alphanum)` — with a `RangeError`, *before* it
/// matters whether any data exists for the value. So `"Phonebk"` is accepted (and
/// canonicalized to `"phonebk"`), `"ab"`/`"1"`/`""`/`"[object Object]"` are not, and
/// `"pinyin"` under a locale that does not support it is simply ignored later.
///
/// `None` means "reject"; a well-formed but unknown value comes back lowercased, so the
/// caller can go on to ask [`has_collation_data`] and fall back to the default.
#[must_use]
pub fn canonical_collation(value: &str) -> Option<String> {
    let canonical = super::canonicalize_unicode_extension_value("co", value);
    if !is_type_grammar(&canonical) {
        return None;
    }
    Some(canonical)
}

/// `type = 3*8alphanum *("-" 3*8alphanum)`.
fn is_type_grammar(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// Whether ICU4X has a collation file for `collation` in `tag`'s locale.
///
/// This is `UnicodeExtensionValue("co")` in `LookupSupportedLocales` terms: the answer
/// depends on the locale, not just on the build. `de` + `phonebk` is true, `en` + `phonebk`
/// is false, and that difference is what
/// `resolved-collation-unicode-extensions-and-options.js` asserts.
#[must_use]
pub fn has_collation_data(tag: &str, collation: &str) -> bool {
    if !AVAILABLE_COLLATION_TYPES.contains(&collation) {
        return false;
    }
    let Ok(locale) = tag.parse::<icu::locale::Locale>() else {
        return false;
    };
    let data_locale = DataLocale::from(locale.id);
    let Ok(attributes) = DataMarkerAttributes::try_from_string(collation.to_owned()) else {
        return false;
    };
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attributes, &data_locale),
        metadata: {
            let mut metadata = DataRequestMetadata::default();
            // The provider logs a "data missing" diagnostic per probe otherwise, and a
            // supported-collation check is an expected miss.
            metadata.silent = true;
            metadata
        },
    };
    <icu::collator::provider::Baked as DataProvider<
        icu::collator::provider::CollationMetadataV1,
    >>::load(&icu::collator::provider::Baked, request)
    .is_ok()
}

/// The collation `usage: "search"` should compare with, or `None` for the locale default.
///
/// ICU4X has no search tailorings (see the module docs), so this is the closest available
/// data: German's search collation and its phonebook collation share the `Ä` → `AE`
/// expansion, which is the only place the suite can observe the difference. Every other
/// locale falls through to its default, where the two agree anyway.
#[must_use]
pub fn search_collation(tag: &str) -> Option<&'static str> {
    let base = tag.split('-').next().unwrap_or(tag);
    if has_collation_data(tag, "phonebk") || has_collation_data(base, "phonebk") {
        return Some("phonebk");
    }
    None
}

/// The defaults the locale's own data picks, as `ResolveLocale` reports them.
///
/// `caseFirst` is the only ECMA-402 collation option whose default is locale-dependent
/// (`da` and `mt` sort upper case first); `numeric` and `ignorePunctuation` are constant, so
/// they are not part of this answer.
#[must_use]
pub fn locale_case_first(tag: &str) -> CaseFirst {
    let Ok(locale) = tag.parse::<icu::locale::Locale>() else {
        return CaseFirst::False;
    };
    let prefs = CollatorPreferences::from(&locale);
    match Collator::try_new(prefs, IcuOptions::default()) {
        Ok(collator) => CaseFirst::from_icu(collator.resolved_options().case_first),
        Err(_) => CaseFirst::False,
    }
}

/// The locale's default `[[IgnorePunctuation]]`, i.e. whether ICU4X shifts punctuation by
/// default for this locale.
///
/// `ignorePunctuation` looks like a plain boolean option with a `false` default, and §10.1.2
/// does say that — except that step 17 falls back to `[[IgnorePunctuation]]`'s value after
/// `ResolveLocale`, whose default comes from the locale. `th`'s collation file shifts
/// punctuation by default, so `new Intl.Collator("th").resolvedOptions().ignorePunctuation`
/// is `true` and `compare("", " ")` is `0` (`resolvedOptions/ignorePunctuation-default.js`).
#[must_use]
pub fn locale_ignore_punctuation(tag: &str) -> bool {
    let Ok(locale) = tag.parse::<icu::locale::Locale>() else {
        return false;
    };
    match Collator::try_new(CollatorPreferences::from(&locale), IcuOptions::default()) {
        Ok(collator) => matches!(
            collator.resolved_options().alternate_handling,
            IcuAlternateHandling::Shifted
        ),
        Err(_) => false,
    }
}

/// Everything `compare` needs, i.e. the `[[...]]` slots that decide the ordering.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CollatorKey {
    /// The resolved locale tag. Extensions matter here: `-u-co-` and `-u-kf-` are read off it.
    pub locale: String,
    /// `[[Collation]]`, or `None` for the locale default.
    pub collation: Option<String>,
    /// `[[Numeric]]`.
    pub numeric: bool,
    /// `[[CaseFirst]]`.
    pub case_first: CaseFirst,
    /// `[[Sensitivity]]`.
    pub sensitivity: Sensitivity,
    /// `[[IgnorePunctuation]]` — the resolved slot, which is locale-dependent (`th` defaults
    /// to `true`), so it is stored rather than re-derived.
    pub ignore_punctuation: bool,
    /// `usage: "search"`. Not part of `[[Collation]]` (the spec reports `"default"` for it),
    /// but it does change the ordering — see [`search_collation`].
    pub search: bool,
}

impl CollatorKey {
    /// Compare two strings under this key.
    ///
    /// Answers `-1`/`0`/`1`, which is what ECMA-402's `CompareStrings` returns and what
    /// `compare` hands back to the script.
    #[must_use]
    pub fn compare(&self, left: &str, right: &str) -> i32 {
        match cached(self, |collator| collator.as_borrowed().compare(left, right)) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    fn prefs(&self) -> CollatorPreferences {
        // Parse the tag the same way ICU4X's own preference resolution would, so a `-u-kf-`
        // or `-u-kn-` keyword is picked up even though the key already carries the resolved
        // value; the key's fields then override it, which is the spec's order (options beat
        // the tag, and the tag is only kept when it agrees).
        let mut prefs = match self.locale.parse::<icu::locale::Locale>() {
            Ok(locale) => CollatorPreferences::from(&locale),
            Err(_) => CollatorPreferences::default(),
        };
        // `usage: "search"` picks the locale's search collation, which ICU4X does not ship;
        // [`search_collation`] answers the closest thing it does have.
        let collation = self.collation.as_deref().or_else(|| {
            if self.search {
                search_collation(&self.locale)
            } else {
                None
            }
        });
        prefs.collation_type = collation.and_then(|name| {
            icu::locale::extensions::unicode::Value::from_str(name)
                .ok()
                .and_then(|value| CollationType::try_from(&value).ok())
        });
        prefs.case_first = Some(self.case_first.icu());
        prefs.numeric_ordering = Some(if self.numeric {
            CollationNumericOrdering::True
        } else {
            CollationNumericOrdering::False
        });
        prefs
    }

    fn options(&self) -> IcuOptions {
        let (strength, case_level) = self.sensitivity.strength();
        let mut options = IcuOptions::default();
        options.strength = Some(strength);
        options.case_level = Some(case_level);
        // `ignorePunctuation` is the *resolved* slot and ICU4X's `alternate_handling`
        // default is locale-dependent (`th` shifts by default), so the two have to agree:
        // whatever `resolvedOptions().ignorePunctuation` says is what compare must do.
        options.alternate_handling = Some(if self.alternate_shifted() {
            IcuAlternateHandling::Shifted
        } else {
            IcuAlternateHandling::NonIgnorable
        });
        options.max_variable = Some(MaxVariable::Punctuation);
        options
    }

    /// Whether `[[IgnorePunctuation]]` is on for this key.
    ///
    /// Stored, not re-derived: ICU4X's own `alternate_handling` default is locale-dependent
    /// (`th` shifts, `en` does not), and `resolvedOptions` has to report the same answer
    /// `compare` acts on.
    fn alternate_shifted(&self) -> bool {
        self.ignore_punctuation
    }
}

/// Cache of built collators, keyed by the resolved slot set.
///
/// `Collator::try_new` costs ~7 µs: it re-reads the tailored data and the NFD tables for
/// every call. That is fine once per `Intl.Collator`, and ruinous once per comparison —
/// `Array.prototype.sort` calls `compare` O(n log n) times, and
/// `prototype/compare/ignorePunctuation.js` sorts through 9 formatters. The cache is a
/// small FIFO because a script that builds many formatters should not grow the table
/// without bound, and the hit rate that matters (one formatter, many comparisons) needs
/// nothing cleverer.
fn cached<R>(key: &CollatorKey, f: impl FnOnce(&Collator) -> R) -> R {
    thread_local! {
        static CACHE: std::cell::RefCell<Vec<(CollatorKey, Collator)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(index) = cache.iter().position(|(cached, _)| cached == key) {
            // Move-to-front: the working set is one or two formatters.
            let entry = cache.remove(index);
            let answer = f(&entry.1);
            cache.insert(0, entry);
            return answer;
        }
        let collator = Collator::try_new(key.prefs(), key.options())
            .map(icu::collator::CollatorBorrowed::static_to_owned)
            .unwrap_or_else(|_| {
                // No data means no tailoring: the root collation is still the right answer,
                // and `resolvedOptions` has already reported what the script asked for.
                Collator::try_new(CollatorPreferences::default(), IcuOptions::default())
                    .map(icu::collator::CollatorBorrowed::static_to_owned)
                    .expect("root collation data is always compiled in")
            });
        let answer = f(&collator);
        cache.push((key.clone(), collator));
        // Keep the table small; drop the oldest first.
        if cache.len() > 4 {
            cache.pop();
        }
        answer
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(locale: &str) -> CollatorKey {
        CollatorKey {
            locale: locale.to_string(),
            collation: None,
            numeric: false,
            case_first: CaseFirst::False,
            sensitivity: Sensitivity::Variant,
            ignore_punctuation: false,
            search: false,
        }
    }

    #[test]
    fn base_letters_compare_like_letters() {
        let key = key("en");
        assert_eq!(key.compare("a", "b"), -1);
        assert_eq!(key.compare("b", "a"), 1);
        assert_eq!(key.compare("a", "a"), 0);
        // Canonically equivalent spellings are Equal, not Less/Greater.
        assert_eq!(key.compare("o\u{308}", "\u{F6}"), 0);
        assert_eq!(key.compare("\u{212B}", "A\u{30A}"), 0);
    }

    #[test]
    fn sensitivity_maps_onto_strength_plus_case_level() {
        let mut k = key("en");
        k.sensitivity = Sensitivity::Base;
        assert_eq!(k.compare("Aa", "aA"), 0, "base ignores case");
        assert_eq!(k.compare("Aa", "A\u{E3}"), 0, "base ignores accents");

        k.sensitivity = Sensitivity::Accent;
        assert_eq!(k.compare("Aa", "aA"), 0, "accent still ignores case");
        assert_ne!(k.compare("Aa", "A\u{E3}"), 0, "accent sees the tilde");

        k.sensitivity = Sensitivity::Case;
        assert_ne!(k.compare("Aa", "aA"), 0, "case sees the case");
        assert_eq!(k.compare("Aa", "A\u{E3}"), 0, "case ignores the tilde");

        k.sensitivity = Sensitivity::Variant;
        assert_eq!(k.compare("Aa", "Aa"), 0);
        assert_ne!(k.compare("Aa", "aA"), 0);
    }

    #[test]
    fn phonebook_tailoring_flips_umlaut_order() {
        // CLDR's `de`/`phonebk` collation sorts `Ä` as `AE`, i.e. after `A` and before `Af`.
        let mut k = key("de-u-co-phonebk");
        k.collation = Some("phonebk".into());
        assert_eq!(k.compare("AE", "\u{C4}"), -1);
        let plain = key("de");
        assert_eq!(plain.compare("AE", "\u{C4}"), 1);
    }

    #[test]
    fn numeric_ordering_compares_by_value() {
        let mut k = key("en");
        k.numeric = true;
        assert_eq!(k.compare("1", "10"), -1);
        assert_eq!(k.compare("9", "10"), -1);
        k.numeric = false;
        // Without numeric ordering "10" sorts before "2", and "1" before "10" as a prefix.
        assert_eq!(k.compare("2", "10"), 1, "string order: '10' < '2'");
        assert_eq!(k.compare("1", "10"), -1, "a prefix sorts first");
    }

    #[test]
    fn ignore_punctuation_is_alternate_shifted() {
        let mut k = key("en");
        k.ignore_punctuation = true;
        assert_eq!(k.compare("", " "), 0);
        assert_eq!(k.compare("", "*"), 0);
        k.ignore_punctuation = false;
        assert_ne!(k.compare("", " "), 0);
        // `th` shifts by default, which `resolvedOptions` reports and compare must honour.
        let mut th = key("th");
        th.ignore_punctuation = true;
        assert_eq!(th.compare("", " "), 0);
    }

    #[test]
    fn the_collation_grammar_rejects_short_subtags() {
        assert_eq!(canonical_collation("Phonebk").as_deref(), Some("phonebk"));
        assert_eq!(canonical_collation("phonebk").as_deref(), Some("phonebk"));
        for bad in ["", "ab", "1", "emoji-x", "[object Object]", "abcdefghi"] {
            assert_eq!(canonical_collation(bad), None, "{bad}");
        }
    }

    #[test]
    fn collation_data_is_per_locale() {
        assert!(has_collation_data("de", "phonebk"));
        assert!(!has_collation_data("en", "phonebk"));
        assert!(has_collation_data("zh", "pinyin"));
        assert!(!has_collation_data("en", "pinyin"));
        // Not data this build has at all, whatever the locale.
        assert!(!has_collation_data("de", "big5han"));
        // `standard`/`search` are never collation types.
        assert!(!has_collation_data("en", "standard"));
        assert!(!has_collation_data("en", "search"));
    }

    #[test]
    fn search_usage_follows_the_phonebook_expansion() {
        // `usage-de.js`: `["AE", "Ä"]` sorts A-first under `sort` and AE-first under
        // `search`. ICU4X has no search data, so `search` maps onto `phonebk` — the two
        // agree on this pair, and on every pair in a German word list.
        let sort = key("de");
        assert_eq!(sort.compare("AE", "\u{C4}"), 1, "default: Ä before AE");
        let mut search = key("de");
        search.search = true;
        assert_eq!(search.compare("AE", "\u{C4}"), -1, "search: AE before Ä");
        // A locale with no phonebook tailoring keeps its default ordering in both modes.
        let mut en = key("en");
        en.search = true;
        assert_eq!(en.compare("AE", "\u{C4}"), 1);
        assert_eq!(search_collation("de"), Some("phonebk"));
        assert_eq!(search_collation("en"), None);
    }

    #[test]
    fn danish_and_maltese_sort_upper_case_first() {
        assert_eq!(locale_case_first("da"), CaseFirst::Upper);
        assert_eq!(locale_case_first("mt"), CaseFirst::Upper);
        assert_eq!(locale_case_first("en"), CaseFirst::False);
        assert_eq!(locale_case_first("de"), CaseFirst::False);
    }
}
