//! `CanonicalizeUnicodeLocaleId` — the ECMA-402 §6.2.2 operation, on top of [`icu`].
//!
//! Every entry point into ECMA-402 starts here: `Intl.getCanonicalLocales`,
//! `Intl.NumberFormat.prototype.resolvedOptions().locale`, `Locale.prototype.toString`,
//! `Intl.supportedLocalesOf`. All of them need to answer "what is the canonical spelling of
//! this locale identifier", and none of them should answer it twice — which is why this is
//! a function rather than five copies of one.
//!
//! # What the canonical form is
//!
//! The spec's shape is `language[-script][-region][-variants][-extensions]`, with each
//! subtag case-normalized: language lowercase, script titlecase, region uppercase:
//!
//! ```text
//! de-de          -> de-DE
//! EN-us          -> en-US
//! zh-hant-tw     -> zh-Hant-TW
//! en-u-ca-gregory-nu-arab  -> en-u-ca-gregory-nu-arab   (keywords lowercase)
//! ```
//!
//! # What ICU4X does *not* decide for us
//!
//! ICU4X parses BCP 47 and normalizes the case, which is the bulk of the operation. Two
//! things it deliberately leaves to the caller, and both are ECMA-402 requirements rather
//! than BCP 47 ones:
//!
//! * **`language` must not be `und`.** `"und"` is a well-formed BCP 47 language tag and
//!   ICU4X parses it, but `CanonicalizeUnicodeLocaleId` rejects a language subtag of `und`
//!   (spec: "If language is *und*, throw a `RangeError`"). `Intl.getCanonicalLocales("und")`
//!   throws, and a `Locale` cannot be constructed from it.
//! * **Grandfathered tags are not canonicalized to anything usable.** `"i-klingon"` is a
//!   grandfathered tag whose canonical form is `"tlh"`; ICU4X refuses it outright, which
//!   gives the same *answer* ECMA-402 wants for the common case (a script-visible
//!   `RangeError`) without needing the table. The distinction is recorded in
//!   [`LocaleError::Unsupported`] versus [`LocaleError::Invalid`] and both are a
//!   `RangeError` to the engine.
//!
//! # Why errors are an enum rather than a `Result<_, ()>`
//!
//! `Intl.getCanonicalLocales` throws `RangeError` for every rejection, but
//! `new Intl.NumberFormat(locale)` distinguishes *well-formed but unsupported* (falls back
//! to the default locale) from *malformed* (throws). Collapsing the two would make the
//! fallback impossible to implement correctly, and the tests that assert the difference
//! (`intl402/Locale/**`, `intl402/Intl/supportedLocalesOf/**`) are the ones that catch it.

use core::str::FromStr;

/// Why a locale identifier was rejected.
///
/// Both variants are a `RangeError` when they reach JavaScript; the split exists because
/// the engine needs to tell "malformed, so throw" from "well-formed but we have no data, so
/// fall back" — see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleError {
    /// Not a well-formed BCP 47 language tag at all, so `Intl` must throw.
    ///
    /// `"en_US"` lands here (underscores are not BCP 47 separators), as does the empty
    /// string and any tag with a structurally invalid subtag.
    Invalid,
    /// Structurally a language tag, but not one ECMA-402 will canonicalize.
    ///
    /// Today this is `language == "und"` and the grandfathered tags ICU4X refuses. The
    /// distinction is kept because the spec draws one, not because the current
    /// implementation does anything different with it.
    Unsupported,
}

/// A locale identifier in canonical form.
///
/// The string is stored in its canonical spelling, so [`Display`](core::fmt::Display) is the
/// value `Locale.prototype.toString` returns and no second normalization is needed anywhere.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocaleId {
    canonical: String,
}

impl LocaleId {
    /// The canonical spelling, e.g. `"zh-Hant-TW"`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// The language subtag, e.g. `"zh"`.
    ///
    /// `Intl.Locale.prototype.language` returns exactly this. Taken from the canonical form
    /// rather than re-parsed, so the two can never disagree.
    #[must_use]
    pub fn language(&self) -> &str {
        // Only `-` can appear in a canonical form (`_` is not a BCP 47 separator, so an
        // input containing one never gets here — `FromStr` rejects it). The `_` is listed
        // anyway because this function's answer would be wrong, not merely unpalatable, if
        // the canonical form ever started containing one.
        let end = self
            .canonical
            .find(['-', '_'])
            .unwrap_or(self.canonical.len());
        &self.canonical[..end]
    }
}

impl core::fmt::Display for LocaleId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.canonical)
    }
}

impl FromStr for LocaleId {
    type Err = LocaleError;

    /// Parse and canonicalize, as `Intl.getCanonicalLocales` does for one element.
    ///
    /// This is the operation, not a convenience wrapper: the middle section of the module
    /// docs explains the two things ICU4X leaves to the caller.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // ICU4X's parser is the BCP 47 grammar plus case normalization. It rejects
        // `en_US`, the empty string, and `i-klingon`.
        let parsed = icu::locale::Locale::from_str(s).map_err(|_| LocaleError::Invalid)?;
        let canonical = parsed.to_string();

        // `und` is a well-formed language tag — ICU4X parses it and echoes it back — but
        // `CanonicalizeUnicodeLocaleId` throws for it. Checked after canonicalization
        // because the check is on the canonical language subtag, not the input spelling.
        let language_end = canonical.find('-').unwrap_or(canonical.len());
        if &canonical[..language_end] == "und" {
            return Err(LocaleError::Unsupported);
        }

        Ok(Self { canonical })
    }
}

/// `CanonicalizeUnicodeLocaleId`, on one already-parsed identifier.
#[must_use]
pub fn canonicalize(id: &LocaleId) -> LocaleId {
    // The type guarantees the invariant: a `LocaleId` can only be built through
    // `FromStr`, which canonicalizes. Exists so callers do not reach for a re-parse.
    id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon(s: &str) -> Result<String, LocaleError> {
        s.parse::<LocaleId>().map(|l| l.as_str().to_string())
    }

    #[test]
    fn case_is_normalized_per_subtag() {
        // language lowercase, script titlecase, region uppercase — the three rules that
        // make up most of the operation.
        assert_eq!(canon("de-de").unwrap(), "de-DE");
        assert_eq!(canon("EN-us").unwrap(), "en-US");
        assert_eq!(canon("zh-hant-tw").unwrap(), "zh-Hant-TW");
        assert_eq!(canon("sr-latn-rs").unwrap(), "sr-Latn-RS");
        // Already canonical input must be a fixed point, or `toString` would drift on
        // every round trip through the engine.
        assert_eq!(canon("zh-Hant-TW").unwrap(), "zh-Hant-TW");
    }

    #[test]
    fn unicode_extensions_survive_with_lowercase_keywords() {
        // `-u-` extensions are part of the identifier and `resolvedOptions()` reports them,
        // so dropping them here would silently lose `calendar`/`numberingSystem`.
        assert_eq!(
            canon("en-u-ca-gregory-nu-arab").unwrap(),
            "en-u-ca-gregory-nu-arab"
        );
    }

    #[test]
    fn malformed_identifiers_are_rejected() {
        // Underscore is not a BCP 47 separator, and an empty string has no language.
        assert_eq!(canon("en_US"), Err(LocaleError::Invalid));
        assert_eq!(canon(""), Err(LocaleError::Invalid));
        assert_eq!(canon("i-klingon"), Err(LocaleError::Invalid));
    }

    #[test]
    fn und_is_well_formed_but_not_canonicalizable() {
        // The one place the two error kinds differ, and the reason the enum exists:
        // ICU4X parses `und` happily, ECMA-402 throws.
        assert_eq!(canon("und"), Err(LocaleError::Unsupported));
    }

    #[test]
    fn language_subtag_comes_from_the_canonical_form() {
        let id: LocaleId = "zh-hant-tw".parse().unwrap();
        assert_eq!(id.language(), "zh");
        // With no subtag separators at all the whole string is the language.
        let bare: LocaleId = "de".parse().unwrap();
        assert_eq!(bare.language(), "de");
    }

    #[test]
    fn display_is_the_canonical_spelling() {
        // `Locale.prototype.toString` and `.baseName` are asserted against this in
        // `intl402/Locale`, so it must not add quotes or debug formatting.
        let id: LocaleId = "de-de".parse().unwrap();
        assert_eq!(id.to_string(), "de-DE");
        assert_eq!(format!("{id}"), "de-DE");
    }

    #[test]
    fn canonicalize_is_idempotent() {
        let once: LocaleId = "ZH-HANT-TW".parse().unwrap();
        let twice = canonicalize(&once);
        assert_eq!(once, twice);
        assert_eq!(canonicalize(&twice), once);
    }
}
