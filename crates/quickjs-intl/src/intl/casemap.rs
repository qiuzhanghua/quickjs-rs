//! Locale-sensitive case mapping for `String.prototype.toLocaleLowerCase` / `…UpperCase`.
//!
//! `toLowerCase`/`toUpperCase` are locale-*insensitive* (§22.1.3.24 pins them to the
//! unconditional mappings in UnicodeData.txt), but the `toLocale*` pair is not: ES2025
//! §22.1.3.26 sends them through `DefaultCaseConversion`, which reads
//! `SpecialCasing.txt`'s **conditional** mappings keyed by language. Three languages have
//! them, and all three are in test262:
//!
//! * **Turkish / Azerbaijani** (`tr`, `az`): `I` lowercases to `ı` (U+0131, dotless), `İ`
//!   to `i`, and the combining dot above after an `I` is *removed*.
//! * **Lithuanian** (`lt`): lowercasing `I`, `J` or `Į` inserts a combining dot above when
//!   the next character has combining class above (soft-dotted rule applied in reverse).
//! * **Greek** (`el`): final sigma context (handled by the unconditional mapping's context
//!   test, so it needs no language key).
//!
//! ICU4X's `CaseMapper` already implements all of it — `lowercase(src, langid)` is described
//! as "context and language sensitive" — so this module is the thin adapter rather than a
//! second SpecialCasing table. The previous implementation aliased `toLocaleLowerCase`
//! directly to `toLowerCase`, with a comment claiming the spec required ignoring the locale;
//! `special_casing_Turkish.js` and its siblings show that was simply wrong.

use icu::casemap::CaseMapper;
use icu::locale::LanguageIdentifier;

/// Lowercase `text` as `language` writes it, or unconditionally when `language` is empty.
pub fn lowercase(text: &str, language: Option<&str>) -> String {
    map(text, language, Direction::Lower)
}

/// Uppercase `text` as `language` writes it, or unconditionally when `language` is empty.
pub fn uppercase(text: &str, language: Option<&str>) -> String {
    map(text, language, Direction::Upper)
}

#[derive(Clone, Copy)]
enum Direction {
    Lower,
    Upper,
}

fn map(text: &str, language: Option<&str>, direction: Direction) -> String {
    let mapper = CaseMapper::new();
    // The language subtag is all `SpecialCasing.txt` keys on: `tr` and `az` share their
    // rules, and `und`/absent gets the unconditional mapping, which is exactly what an empty
    // `LanguageIdentifier` selects. `to_string_lossy()`-style handling is not needed —
    // `LanguageIdentifier::from_str` only fails on garbage, and the caller has already
    // canonicalized, so an unparseable language falls back to unconditional rather than
    // throwing here.
    let langid: LanguageIdentifier = match language.and_then(|tag| tag.parse().ok()) {
        Some(langid) => langid,
        None => {
            return match direction {
                Direction::Lower => text.to_lowercase(),
                Direction::Upper => text.to_uppercase(),
            };
        }
    };
    match direction {
        Direction::Lower => mapper.lowercase_to_string(text, &langid).into_owned(),
        Direction::Upper => mapper.uppercase_to_string(text, &langid).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four files under `intl402/String/prototype/{toLocaleLowerCase,toLocaleUpperCase}/
    /// special_casing_*.js`, reduced to the mappings they assert.
    #[test]
    fn turkish_and_azeri_dotless_i() {
        for language in ["tr", "az"] {
            // `İ` (U+0130) lowercases to a plain `i`, not `i` + combining dot.
            assert_eq!(lowercase("\u{0130}", Some(language)), "i", "{language}");
            // `I` lowercases to dotless `ı` (U+0131).
            assert_eq!(lowercase("I", Some(language)), "\u{0131}", "{language}");
            // ...and the reverse: `i` uppercases to `İ`.
            assert_eq!(uppercase("i", Some(language)), "\u{0130}", "{language}");
            // A combining dot above after `I` is removed on lowercasing.
            assert_eq!(lowercase("I\u{0307}", Some(language)), "i", "{language}");
            // ...but a combining dot *below* survives, and only the dot above goes.
            assert_eq!(
                lowercase("I\u{0323}\u{0307}", Some(language)),
                "i\u{0323}",
                "{language}"
            );
        }
    }

    #[test]
    fn lithuanian_inserts_a_dot_above() {
        // `lt` lowercases `I`/`J`/`Į` with a combining dot above when followed by a
        // combining class 230 character.
        assert_eq!(lowercase("I\u{0300}", Some("lt")), "i\u{0307}\u{0300}");
        assert_eq!(lowercase("J\u{0300}", Some("lt")), "j\u{0307}\u{0300}");
        assert_eq!(
            lowercase("\u{012E}\u{0300}", Some("lt")),
            "\u{012F}\u{0307}\u{0300}"
        );
    }

    /// The unconditional mapping is what `toLowerCase`/`toUpperCase` do, and the two have to
    /// agree — `capital_I_with_dot.js` compares them directly for a non-Turkic locale.
    #[test]
    fn no_language_means_unconditional() {
        for text in ["I", "\u{0130}", "I\u{0307}", "Straße", "\u{1E9E}"] {
            assert_eq!(lowercase(text, None), text.to_lowercase(), "{text}");
            assert_eq!(uppercase(text, None), text.to_uppercase(), "{text}");
        }
        // An unrelated language behaves the same way.
        assert_eq!(lowercase("I", Some("en")), "i");
        assert_eq!(lowercase("I", Some("de")), "i");
    }
}
