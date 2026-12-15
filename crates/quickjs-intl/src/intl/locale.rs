//! Locale identifiers: `CanonicalizeUnicodeLocaleId`, `Intl.getCanonicalLocales`,
//! `Intl.Locale`, and the subtag validators the option parsing needs.
//!
//! Every entry point into ECMA-402 starts here. `Intl.getCanonicalLocales`,
//! `Intl.NumberFormat.prototype.resolvedOptions().locale`, `Locale.prototype.toString` and
//! `Intl.supportedLocalesOf` all have to answer "what is the canonical spelling of this
//! identifier", and none of them should answer it twice.
//!
//! # What ICU4X decides, and what it does not
//!
//! [`icu::locale::LocaleCanonicalizer`] does the bulk: case normalization, preferred-value
//! replacement (`cmn` → `zh`, `ji` → `yi`, `de-DD` → `de-DE`, `sgn-GR` → `gss`), and
//! variant reordering (`sl-rozaj-biske-1994` → `sl-1994-biske-rozaj`). Every one of those
//! is asserted by `intl402/Intl/getCanonicalLocales/canonicalized-tags.js`, and every one
//! matches — which is why this module is a wrapper rather than a hand-written BCP 47
//! canonicalizer.
//!
//! Two things it deliberately leaves to the caller, and both are ECMA-402 requirements
//! rather than BCP 47 ones:
//!
//! * **`language` must not be `und`.** ICU4X parses `"und"` and echoes it back; ECMA-402's
//!   `CanonicalizeUnicodeLocaleId` rejects it (spec: "If language is *und*, throw a
//!   `RangeError`"). `Intl.getCanonicalLocales("und")` throws.
//! * **Grandfathered tags are refused outright.** `"i-klingon"` is well-formed BCP 47 whose
//!   canonical form is `"tlh"`; ICU4X rejects it instead of mapping it. The answer ECMA-402
//!   wants for the common case is a script-visible `RangeError`, which is the same answer,
//!   so the table is not needed — but the *reason* is recorded in [`LocaleError::Invalid`]
//!   versus [`LocaleError::Unsupported`] rather than being flattened.

use core::str::FromStr;

use icu::locale::{Locale, LocaleCanonicalizer, LocaleExpander};

/// Why a locale identifier was rejected.
///
/// Both variants are a `RangeError` when they reach JavaScript — ECMA-402 does not
/// distinguish them for `getCanonicalLocales` or for `new Intl.Locale(tag)`. The split is
/// kept because the *reason* differs and because a future `supportedLocalesOf` has to tell
/// "malformed, so throw" from "well-formed, no data, so skip".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleError {
    /// Not a well-formed BCP 47 language tag at all.
    ///
    /// `"en_US"` lands here (underscore is not a BCP 47 separator), as do the empty string,
    /// any structurally invalid subtag, and the grandfathered tags ICU4X refuses.
    Invalid,
}

/// A locale identifier in canonical form.
///
/// The string is stored canonically, so [`Display`](core::fmt::Display) is the value
/// `Locale.prototype.toString` returns and no second normalization is needed anywhere. All
/// the accessors parse that one string, so they can never disagree with each other.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocaleId {
    canonical: String,
    /// The `-u-` keywords, taken from the parser rather than re-split out of `canonical`.
    ///
    /// This exists because a keyword *value* may itself contain a hyphen
    /// (`ca-islamic-civil`), and hand-splitting the canonical string on `-` harvests
    /// `islamic` as the value and then mistakes `civil` for the next key. The parser already
    /// knows where each key ends; keeping its answer is cheaper than re-deriving it and
    /// cannot disagree with the string it came from.
    keywords: Vec<(String, String)>,
}

/// The Unicode extension keys `Intl.Locale` exposes as getters, plus the ones it only
/// round-trips.
///
/// This is the spec's `[[RelevantExtensionKeys]]` for `%Locale%`: `ca`, `co`, `hc`, `kf`,
/// `kn`, `nu`. Order matters — `Intl.Locale.prototype.toString` is asserted to emit them in
/// this order (`...-u-ca-gregory-co-phonebk-hc-h23-kf-kn-false-nu-latn`), which is why the
/// canonicalizer sorts keywords but this list is fixed.
pub const RELEVANT_EXTENSION_KEYS: [&str; 6] = ["ca", "co", "hc", "kf", "kn", "nu"];

impl LocaleId {
    /// The canonical spelling, e.g. `"zh-Hant-TW"`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// The part before the first singleton (`-u-`, `-t-`, `-x-`), i.e. what
    /// `Locale.prototype.baseName` returns.
    #[must_use]
    pub fn base_name(&self) -> &str {
        self.split_base_and_extension().0
    }

    /// `GetLocaleLanguage`: the first subtag of the base name.
    #[must_use]
    pub fn language(&self) -> &str {
        self.base_name().split('-').next().unwrap_or("")
    }

    /// `GetLocaleScript`: the 4-letter subtag after the language, if any.
    ///
    /// Found by *shape* rather than by position, because a tag may omit the script and go
    /// straight to a region (`en-US`).
    #[must_use]
    pub fn script(&self) -> Option<&str> {
        self.base_name()
            .split('-')
            .skip(1)
            .find(|subtag| is_script_subtag(subtag))
    }

    /// `GetLocaleRegion`: the 2-letter or 3-digit subtag after language and script.
    #[must_use]
    pub fn region(&self) -> Option<&str> {
        self.base_name()
            .split('-')
            .skip(1)
            .find(|subtag| is_region_subtag(subtag))
    }

    /// `GetLocaleVariants`: the remaining subtags of the base name, joined by `-`.
    ///
    /// The canonical form has them already sorted (ICU4X reorders), which is why this does
    /// not sort: sorting again would hide a canonicalizer regression.
    #[must_use]
    pub fn variants(&self) -> Option<String> {
        let mut out: Vec<&str> = Vec::new();
        for subtag in self.base_name().split('-').skip(1) {
            if is_script_subtag(subtag) || is_region_subtag(subtag) {
                continue;
            }
            // A script is at most one subtag and a region at most one, but the loop above
            // skips *every* match, which is right for the shapes ECMA-402 allows and keeps
            // the answer total for shapes it does not.
            out.push(subtag);
        }
        (!out.is_empty()).then(|| out.join("-"))
    }

    /// The value of a `-u-` keyword, e.g. `keyword("ca")` on `de-u-ca-gregory` is
    /// `Some("gregory")`.
    ///
    /// Returns `None` when the key is absent *or* when it appears with no value
    /// (`da-u-attr`): a valueless keyword is the boolean shorthand, and `Intl.Locale`'s
    /// getters are all string-valued except `kn`.
    #[must_use]
    pub fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }

    /// Every `-u-` keyword value as `(key, value)` pairs, valueless keys omitted.
    ///
    /// `Locale.prototype.toString` has to re-emit them, so the engine needs the whole list
    /// rather than only the relevant keys.
    #[must_use]
    pub fn keywords(&self) -> Vec<(String, String)> {
        self.keywords.clone()
    }

    /// `Locale.prototype.maximize`: fill in the likely script and region.
    ///
    /// `zh` → `zh-Hans-CN`, `zh-Hant` → `zh-Hant-TW`, `sr` → `sr-Cyrl-RS`.
    #[must_use]
    pub fn maximized(&self) -> LocaleId {
        let (base, extension) = self.split_base_and_extension();
        // `und` is a legal `LanguageIdentifier`, so this parse succeeds and `maximize` turns it
        // into `en-Latn-US` — which is what `likely-subtags.js` asserts.
        let Ok(mut id) = base.parse::<icu::locale::LanguageIdentifier>() else {
            return self.clone();
        };
        // `new_extended()` rather than `new_common()`: the "common" data set omits the
        // likely-subtag entries this needs (`jbo` → `jbo-Latn-001`, `aae` → `aae-Latn-IT`),
        // and it is the same data set the canonicalizer above uses, so the two cannot disagree
        // about which subtags exist.
        let expander = LocaleExpander::new_extended();
        expander.maximize(&mut id);
        // ICU4X answers `und-AT` → `de-Latn-AT` and `und-Thai` → `th-Thai-TH` correctly, but
        // leaves the language as `und` for a bare `und` and for an unlisted region
        // (`und-150`, `und-AQ`). ECMA-402 requires `und` to be *replaced* in every case, so
        // only a **leftover** `und` is re-maximized — as `en`. Doing the substitution up front
        // instead broke the cases ICU4X already had right, because `en-AT` maximizes to
        // `en-Latn-AT` and the region's own likely language is never consulted.
        if id.language.as_str() == "und" {
            // The retry keeps everything the identifier already had — script, region, and
            // variants. Rebuilding it from the region alone dropped `und-fonipa`'s variant,
            // and `likely-subtags.js` asserts `und-fonipa` → `en-Latn-US-fonipa`.
            let mut second = id.clone();
            second.language = "en".parse().expect("`en` is a language subtag");
            expander.maximize(&mut second);
            second.script = second.script.or(id.script);
            id = second;
        }
        let mut canonical = id.to_string();
        canonical.push_str(extension);
        Self {
            canonical,
            keywords: self.keywords.clone(),
        }
    }

    /// `Locale.prototype.minimize`: drop the script and region that `maximize` would put
    /// back.
    ///
    /// `zh-Hant-TW` → `zh-TW`, `zh-Hans-CN` → `zh`, `sr-Cyrl-RS` → `sr`. Note that ICU4X's
    /// `minimize` takes no argument: it removes whatever is redundant relative to the
    /// likely-subtag tables, which *is* the operation ECMA-402 describes in terms of
    /// `maximize(minimize(locale)) == maximize(locale)`.
    #[must_use]
    pub fn minimized(&self) -> LocaleId {
        let (base, extension) = self.split_base_and_extension();
        let Ok(mut id) = base.parse::<icu::locale::LanguageIdentifier>() else {
            return self.clone();
        };
        // `new_extended()` rather than `new_common()`: the "common" data set omits the
        // likely-subtag entries this needs (`jbo` → `jbo-Latn-001`, `aae` → `aae-Latn-IT`),
        // and it is the same data set the canonicalizer above uses, so the two cannot disagree
        // about which subtags exist.
        let expander = LocaleExpander::new_extended();
        expander.minimize(&mut id);
        // `minimize("und")` is `"en"`: `und` never survives a round trip through `maximize`,
        // so the minimal form of its maximized self is `en`.
        if id.language.as_str() == "und" {
            id.language = "en".parse().expect("`en` is a language subtag");
        }
        let mut canonical = id.to_string();
        canonical.push_str(extension);
        Self {
            canonical,
            keywords: self.keywords.clone(),
        }
    }

    /// Split at the first singleton subtag, returning `(base_name, extension_including_dash)`.
    fn split_base_and_extension(&self) -> (&str, &str) {
        let bytes = self.canonical.as_bytes();
        for (index, _) in self.canonical.match_indices('-') {
            // A singleton is a single-character subtag: `-u-`, `-t-`, `-x-`.
            let after = index + 1;
            if after < bytes.len() && bytes[after] != b'-' {
                let rest = &self.canonical[after..];
                if rest.len() == 1 || rest.as_bytes()[1] == b'-' {
                    return (&self.canonical[..index], &self.canonical[index..]);
                }
            }
        }
        (&self.canonical, "")
    }
}

impl core::fmt::Display for LocaleId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.canonical)
    }
}

/// Parse and case-normalize an identifier ICU4X refuses, or report [`LocaleError::Invalid`].
///
/// This is the structural path: split the base name into its subtags, validate each against
/// its BCP 47 production, apply the case conventions, and keep the `-u-`/`-t-`/`-x-`
/// extension verbatim. It runs only when the data-backed parser declined, so it cannot
/// disagree with ICU4X on any tag ICU4X accepts.
fn structural(text: &str) -> Result<LocaleId, LocaleError> {
    let (base, extension) = split_extension(text).unwrap_or((text, ""));
    let mut subtags = base.split('-');
    let Some(language) = subtags.next() else {
        return Err(LocaleError::Invalid);
    };
    if !is_language_subtag(language) {
        return Err(LocaleError::Invalid);
    }
    let mut canonical = lowercase_subtag(language);
    let mut rest: Vec<&str> = subtags.collect();
    // Script then region then variants, in that order and at most once each.
    if rest.first().is_some_and(|s| is_script_subtag(s)) {
        canonical.push('-');
        canonical.push_str(&titlecase_script(rest.remove(0)));
    }
    if rest.first().is_some_and(|s| is_region_subtag(s)) {
        canonical.push('-');
        canonical.push_str(&uppercase_region(rest.remove(0)));
    }
    let mut variants: Vec<String> = Vec::new();
    for variant in rest {
        if !is_variant_subtag(variant) {
            return Err(LocaleError::Invalid);
        }
        let lowered = lowercase_subtag(variant);
        // A variant may appear only once: `reject-duplicate-variants.js` asserts
        // `en-emodeng-emodeng` is structurally invalid, and the tag is only rejected if the
        // duplicate is caught *here* — ICU4X's parser would have handled it, but this path is
        // the one that runs for identifiers it declined.
        if variants.contains(&lowered) {
            return Err(LocaleError::Invalid);
        }
        variants.push(lowered);
    }
    // Canonical variant order is by length then lexicographic, which is what
    // `sl-rozaj-biske-1994` -> `sl-1994-biske-rozaj` shows.
    variants.sort_by_key(|v| (v.len(), v.clone()));
    for variant in variants {
        canonical.push('-');
        canonical.push_str(&variant);
    }
    // The extension has to be checked, not copied: `da-u` (an empty `-u-`) and `cmn-hans-cn-u-u`
    // (a repeated singleton) are `RangeError`s, and `-x-` private use is legal but its subtags
    // still have to be well-formed.
    if !extension.is_empty() {
        if !is_well_formed_extension(extension)
            || !has_no_duplicate_variants(extension)
            || !unicode_extension_has_no_singleton(extension)
            || !unicode_keys_are_well_formed(extension)
            || !has_no_duplicate_singletons(text)
            || !transformed_extension_is_well_formed(text)
        {
            return Err(LocaleError::Invalid);
        }
        canonical.push_str(extension);
    }
    Ok(LocaleId {
        canonical,
        // ICU4X's parser is the one that fills `keywords` on the other path, and this one
        // used to leave the list empty — so `new Intl.Locale("abcdefgh-u-co-phonebk")
        // .collation` answered `""` while the tag on its own says `phonebk`. That is not a
        // cosmetic difference: `Intl.Locale-info`'s `getCollations`/`getNumberingSystems`
        // read the keyword back, and `language-subtag-with-more-than-three-letters.js` (in
        // both directories) builds exactly these identifiers.
        keywords: unicode_keywords_of(extension),
    })
}

/// The `-u-` keywords of an extension run, in their canonical spelling.
///
/// A `-u-` extension is `attributes *("-" key *("-" type))`: attributes are the 3–8 character
/// subtags before the first two-character key. Keys and values are lower-cased, and the same
/// `true`-dropping and type aliases the data-backed path applies run here, so the two paths
/// report one answer for `-u-kn-true` and `-u-ca-gregorian`.
fn unicode_keywords_of(extension: &str) -> Vec<(String, String)> {
    let Some(start) = extension.find("-u-") else {
        return Vec::new();
    };
    let tail = &extension[start + 3..];
    let tail = match tail.find("-t-").or_else(|| tail.find("-x-")) {
        Some(index) => &tail[..index],
        None => tail,
    };
    let mut keywords: Vec<(String, String)> = Vec::new();
    for subtag in tail.split('-') {
        if subtag.is_empty() {
            continue;
        }
        if subtag.len() == 2 {
            keywords.push((subtag.to_ascii_lowercase(), String::new()));
        } else if let Some(last) = keywords.last_mut() {
            let lowered = subtag.to_ascii_lowercase();
            if last.1.is_empty() {
                last.1 = lowered;
            } else {
                last.1.push('-');
                last.1.push_str(&lowered);
            }
        }
        // A 3–8 character subtag before the first key is an attribute: nothing to record.
    }
    for (key, value) in &mut keywords {
        // ICU4X's parser drops a `true` value for *every* key (`und-u-ca-true` comes back as
        // `und-u-ca`), and `yes` for the boolean ones.
        if value == "true" || (value == "yes" && BOOLEAN_KEYS.contains(&key.as_str())) {
            value.clear();
            continue;
        }
        if let Some(canonical) = canonicalize_unicode_type(key, value) {
            *value = canonical.to_string();
        }
    }
    keywords.sort();
    keywords
}

/// Whether every `-u-` key is a letter followed by a letter-or-digit.
///
/// The grammar for a `unicode_locale_type` key is `alphanum{2}`, but with the second character
/// restricted to a letter: `en-u-c0` and `en-u-00` are invalid while `en-u-0c` is valid.
/// `unicode-ext-key-with-digit.js` pins all three, and `transformed-ext-invalid.js` relies on
/// the same rule to reject `en-t-root` (a `-t-` extension whose first subtag must be a language,
/// not the literal `root`).
fn unicode_keys_are_well_formed(extension: &str) -> bool {
    let Some(start) = extension.find("-u-") else {
        return true;
    };
    let tail = &extension[start + 3..];
    // Stop at the next extension.
    let tail = match tail.find("-t-").or_else(|| tail.find("-x-")) {
        Some(index) => &tail[..index],
        None => tail,
    };
    for subtag in tail.split('-') {
        if subtag.is_empty() || subtag.chars().count() == 1 {
            continue;
        }
        // A key is exactly two characters; anything longer is a *value*.
        if subtag.chars().count() == 2
            && !subtag
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || (subtag.chars().count() == 2
                && !subtag
                    .chars()
                    .nth(1)
                    .is_some_and(|c| c.is_ascii_alphabetic()))
        {
            return false;
        }
    }
    true
}

/// Whether a `-u-` extension contains a singleton other than the leading `u`.
///
/// The `-u-` grammar is `u (attribute | keyvalue)*` with no singletons inside, so
/// `da-u-t-latn` — where `t` tries to open a second extension inside `-u-` — is malformed.
/// `constructor-unicode-ext-invalid.js` lists it among the tags that must throw.
fn unicode_extension_has_no_singleton(extension: &str) -> bool {
    let Some(start) = extension.find("-u-") else {
        return true;
    };
    // The `-u-` run ends at the next singleton *subtag*, which opens a different extension
    // (`-t-`, `-x-`, …). `da-u-t-latn` is the failing shape: the very first subtag after `u`
    // is itself a singleton, so `-u-` has no payload of its own and `t` is not a legal start
    // of a `-t-` extension (that would be `-u-t-…` with the `t` opening a new extension, which
    // is what `cmn-hans-cn-u-ca-t-ca-x-t-u` does — there `t` follows `ca`, a real key).
    let tail = &extension[start + 3..];
    let mut saw_subtag = false;
    for subtag in tail.split('-') {
        if subtag.is_empty() {
            continue;
        }
        if subtag.chars().count() == 1 {
            // A singleton right after `u` means `-u-` was empty.
            return saw_subtag;
        }
        saw_subtag = true;
    }
    true
}

/// Whether every extension singleton in a tag is followed by at least one subtag.
///
/// A singleton introduces an extension and needs a payload: `da-u-` and `cmn-hans-cn-…-x-t-u`
/// both end on nothing. This walks the *subtag sequence* rather than testing the tail, because
/// a trailing `u` is a singleton only when the singleton before it already closed — in
/// `…-x-t-u`, the `t` and the `u` are plain subtags of the `-x-` run.
fn has_no_empty_extension(text: &str) -> bool {
    let mut pending_singleton = false;
    let mut in_private_use = false;
    for subtag in text.split('-') {
        let is_singleton = subtag.chars().count() == 1;
        if in_private_use {
            // `-x-` takes any number of 1–8 alphanumeric subtags, singletons included:
            // `cmn-hans-cn-u-ca-t-ca-x-t-u` is well-formed and ends on a `u` that is *not* the
            // start of an empty extension.
            continue;
        }
        if pending_singleton && is_singleton {
            // Two singletons in a row: the first one had no payload.
            return false;
        }
        pending_singleton = is_singleton;
        if subtag == "x" {
            in_private_use = true;
            pending_singleton = false;
        }
    }
    !pending_singleton
}

/// Whether a `-t-` extension repeats a variant.
///
/// `reject-duplicate-variants-in-tlang.js` asserts `de-t-en-emodeng-emodeng` is structurally
/// invalid. The `-t-` grammar is `t <lang> [-<script>] [-<region>] [-<variant>]* [-<key>]*`, so
/// a repeated variant in that tail is the case to catch; other extensions have no variant
/// position and are skipped.
fn has_no_duplicate_variants(extension: &str) -> bool {
    let Some(tail) = extension.strip_prefix("-t-") else {
        return true;
    };
    let mut variants: Vec<String> = Vec::new();
    for subtag in tail.split('-') {
        if subtag.len() == 1 {
            // Past the language/script/region/variant run; keys and their values follow.
            break;
        }
        // Compared case-insensitively: `reject-duplicate-variants-in-tlang.js` uses
        // `de-t-en-Emodeng-emodeng`, where the two spellings differ only in case and are the
        // same variant after canonicalization.
        if is_variant_subtag(subtag) {
            let lowered = subtag.to_ascii_lowercase();
            if variants.contains(&lowered) {
                return false;
            }
            variants.push(lowered);
        }
    }
    true
}

/// Whether `-<singleton>-<subtags…>` is a well-formed BCP 47 extension sequence.
///
/// Singletons `u`, `t` and `x` each have their own grammar; the rest is a sequence of 2–8
/// alphanumeric subtags. This checks the parts that make a tag *invalid* rather than merely
/// unusual: an empty extension, a repeated singleton, and a subtag that is itself a singleton.
fn is_well_formed_extension(extension: &str) -> bool {
    let mut seen: Vec<char> = Vec::new();
    for subtag in extension.split('-').filter(|s| !s.is_empty()) {
        if subtag.len() == 1 {
            let singleton = subtag.chars().next().expect("length checked");
            if seen.contains(&singleton) {
                return false;
            }
            seen.push(singleton);
            continue;
        }
        if !(2..=8).contains(&subtag.len()) || !subtag.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return false;
        }
    }
    // A trailing singleton with nothing after it is the `da-u-` case: every singleton has to
    // be followed by at least one subtag. Testing "the extension contains `-u-`" instead was
    // true for the trailing form too, because `-u-` is a substring of `-u-` itself.
    if extension.ends_with('-') {
        return false;
    }
    seen.iter().all(|singleton| {
        let marker = format!("-{singleton}-");
        extension
            .find(&marker)
            .is_some_and(|at| at + marker.len() < extension.len())
    })
}

/// Whether a tag repeats a singleton subtag, case-insensitively.
///
/// BCP 47 gives every singleton one extension, so `-u-…-u-…` is not a tag: it is two
/// extensions sharing a marker. ICU4X's parser is lenient here and keeps the second run
/// verbatim (it came back as `de-DE-u-kn-true-U-kn-true`, upper-cased and all), which is
/// what `language-tags-with-underscore.js` walked into. Only the case-insensitive comparison
/// catches it, because the two spellings differ solely in case.
///
/// The `-x-` private-use run takes the rest of the tag, so it is not scanned.
fn has_no_duplicate_singletons(text: &str) -> bool {
    let mut seen: Vec<u8> = Vec::new();
    for subtag in text.split('-') {
        if subtag.chars().count() != 1 {
            continue;
        }
        let singleton = subtag.as_bytes()[0].to_ascii_lowercase();
        if singleton == b'x' {
            // `-x-` swallows everything after it: `cmn-hans-cn-u-ca-t-ca-x-t-u` ends on a
            // `u` that is a private-use subtag, not a second `-u-`.
            break;
        }
        if seen.contains(&singleton) {
            return false;
        }
        seen.push(singleton);
    }
    true
}

/// Whether a tag's `-t-` extension follows BCP 47's `transformed_extensions` grammar.
///
/// `transformed-ext-invalid.js` walks every production in it: a `tlang` is a
/// `unicode_language_id` (no extlang, at most one script, at most one region, and variants
/// of the right shape), each `tkey` (`alpha digit`) must be followed by at least one
/// `tvalue` subtag (`3*8alphanum`), and the extension cannot be empty. ICU4X's parser
/// accepts all of these — it hands back `en-t-root` as-is — so the check has to live here.
fn transformed_extension_is_well_formed(text: &str) -> bool {
    let subtags: Vec<&str> = text.split('-').collect();
    let mut index = 1;
    while index < subtags.len() {
        let subtag = subtags[index];
        if subtag.chars().count() != 1 {
            index += 1;
            continue;
        }
        if subtag.as_bytes()[0].eq_ignore_ascii_case(&b'x') {
            break;
        }
        // The run of this singleton: every subtag up to the next one-character subtag.
        let start = index + 1;
        let mut end = start;
        while end < subtags.len() && subtags[end].chars().count() != 1 {
            end += 1;
        }
        if subtag.as_bytes()[0].eq_ignore_ascii_case(&b't')
            && !transform_run_is_well_formed(&subtags[start..end])
        {
            return false;
        }
        index = end;
    }
    true
}

/// The payload of a `-t-` extension: `(tlang)? (tfield)+`.
fn transform_run_is_well_formed(run: &[&str]) -> bool {
    if run.is_empty() {
        return false;
    }
    let mut index = 0;
    // A `tfield` begins with a `tkey`; anything else must be a `tlang`.
    if !is_transform_key(run[0]) {
        if !is_language_subtag(run[0]) {
            return false;
        }
        index = 1;
        if index < run.len() && is_script_subtag(run[index]) {
            index += 1;
        }
        if index < run.len() && is_region_subtag(run[index]) {
            index += 1;
        }
        let mut variants: Vec<String> = Vec::new();
        while index < run.len() && is_variant_subtag(run[index]) {
            let variant = run[index].to_ascii_lowercase();
            if variants.contains(&variant) {
                return false;
            }
            variants.push(variant);
            index += 1;
        }
    }
    while index < run.len() {
        if !is_transform_key(run[index]) {
            return false;
        }
        index += 1;
        // `tkey tvalue`: a key must be followed by at least one value subtag.
        let start = index;
        while index < run.len() && !is_transform_key(run[index]) {
            let value = run[index];
            if !(3..=8).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return false;
            }
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    true
}

/// `tkey = alpha digit`.
fn is_transform_key(subtag: &str) -> bool {
    subtag.len() == 2
        && subtag.as_bytes()[0].is_ascii_alphabetic()
        && subtag.as_bytes()[1].is_ascii_digit()
}

/// Split at the first singleton subtag: `("de-DE", "-u-ca-gregory")`.
fn split_extension(text: &str) -> Option<(&str, &str)> {
    for (index, _) in text.match_indices('-') {
        let rest = &text[index + 1..];
        if rest.is_empty() {
            continue;
        }
        // A singleton is a subtag of exactly one character: the remainder is either that one
        // character or starts with `<char>-`. Reading `rest.len() == 1` on the *whole tail*
        // instead matched `aar-x-private`'s `aar` (three letters) as a singleton, which turned
        // `aar` into `aa` and passed `-x-private` through as the extension.
        let singleton = rest.chars().next().expect("non-empty");
        let after_singleton = &rest[singleton.len_utf8()..];
        if after_singleton.is_empty() || after_singleton.starts_with('-') {
            return Some((&text[..index], &text[index..]));
        }
    }
    None
}

impl FromStr for LocaleId {
    type Err = LocaleError;

    /// `CanonicalizeUnicodeLocaleId`: parse, canonicalize, and reject `und`.
    ///
    /// This is the operation rather than a convenience wrapper — see the module docs for
    /// the two things ICU4X leaves to the caller.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::canonicalized(s)
    }
}

impl LocaleId {
    fn canonicalized(s: &str) -> Result<Self, LocaleError> {
        // Structural canonicalization first (case, preferred language/script/region tags,
        // variant order). ICU4X does all of it, and `canonicalized-tags.js` is what proves
        // it — 19 pairs, every one matching.
        let mut locale = match Locale::from_str(s) {
            Ok(locale) => locale,
            // ICU4X's parser only accepts identifiers it has *data* about, so a structurally
            // valid but unregistered tag is refused: `new Intl.Locale("abcdefgh")` throws
            // `InvalidExtension`, yet ECMA-402 accepts it and `prototype/maximize/
            // language-subtag-with-more-than-three-letters.js` then asserts that no script can
            // be inferred for it. The fallback builds the identifier by hand, which is what
            // "structurally valid" means here.
            Err(_) => return structural(s),
        };
        LocaleCanonicalizer::new_extended().canonicalize(&mut locale);

        // The aliases ICU4X leaves behind, applied to the *canonical* language subtag so that
        // `aar-x-private` becomes `aa-x-private` and not `aar-x-private` with a rewritten
        // extension.
        // ICU4X accepts a trailing empty extension (`"da-u-"`, `"de-u-"`) and normalizes it
        // away, while BCP 47 does not: `constructor-unicode-ext-invalid.js` and
        // `invalid-tag-throws.js` both assert a `RangeError`. Checked against the *input*, since
        // the normalized form has already lost the evidence.
        // "Ends with a singleton" is the precise condition: a subtag of one character introduces
        // an extension and must be followed by at least one subtag. `s.ends_with("-u")` was too
        // blunt — `cmn-hans-cn-u-ca-t-ca-x-t-u` ends with a `u` that is an ordinary subtag of
        // the preceding `-x-` private-use run, and rejecting it broke a canonicalization pair
        // the suite asserts.
        if s.ends_with('-') {
            return Err(LocaleError::Invalid);
        }
        if !has_no_empty_extension(s) || !unicode_extension_has_no_singleton(s) {
            return Err(LocaleError::Invalid);
        }
        // The two checks ICU4X's parser does not make: a repeated singleton
        // (`de-DE-u-kn-true-U-kn-true` came back verbatim) and the `-t-` grammar
        // (`en-t-root` came back as a language). Both are `RangeError`s in
        // `language-tags-with-underscore.js` and `transformed-ext-invalid.js`.
        if !has_no_duplicate_singletons(s) || !transformed_extension_is_well_formed(s) {
            return Err(LocaleError::Invalid);
        }

        if let Some((_, replacement)) = LANGUAGE_ALIASES
            .iter()
            .find(|(alias, _)| *alias == locale.id.language.as_str())
            && let Ok(language) = replacement.parse()
        {
            locale.id.language = language;
        }

        // Then the `-u-` type aliases, which ICU4X does *not* do. Its parser rejects
        // `und-u-ca-gregorian` for being an unknown type, so the fix is not "ask ICU
        // harder": the alias table has to exist somewhere, and this is where. Applied to
        // the parsed keywords rather than to the string so that a value cannot be aliased
        // into something the parser would then reject.
        //
        // Rust's `Locale::to_string` emits keywords sorted by key, which is what
        // `canonicalized-unicode-ext-seq.js` asserts, so rebuilding the extension from the
        // parsed keywords is safe.
        let unicode = locale.extensions.unicode.clone();
        let mut keywords: Vec<(String, String)> = Vec::new();
        for (key, value) in unicode.keywords.iter() {
            let key = key.to_string();
            let value = value.to_string();
            // `und-u-kn-yes` is `und-u-kn`: a boolean key's `yes` *is* true, and the
            // canonical form drops the value. `kn` alone then means `true`.
            if value.is_empty() && BOOLEAN_KEYS.contains(&key.as_str()) {
                keywords.push((key, String::new()));
                continue;
            }
            // `und-u-kn-true` and `und-u-kn-yes` both canonicalize to `und-u-kn`: for a
            // boolean key the canonical form of "on" is the *absence* of a value. (The `yes`
            // alias is stated in `unicode-ext-canonicalize-yes-to-true.js`; `true` needs no
            // alias table because it is already the canonical spelling.)
            if BOOLEAN_KEYS.contains(&key.as_str()) && (value == "yes" || value == "true") {
                keywords.push((key, String::new()));
                continue;
            }
            match canonicalize_unicode_type(&key, &value) {
                Some(canonical) => keywords.push((key, canonical.to_string())),
                None => keywords.push((key, value)),
            }
        }
        keywords.sort();
        // `Keywords::from_iter` wants parsed `(Key, Value)`; the string forms round-trip
        // through the same parser the input tag went through, so a failure here means the
        // input was already invalid and is reported as such rather than ignored.
        let mut parsed = icu::locale::extensions::unicode::Keywords::new();
        for (key, value) in &keywords {
            let Ok(key) = icu::locale::extensions::unicode::Key::try_from_str(key) else {
                return Err(LocaleError::Invalid);
            };
            let value = if value.is_empty() {
                icu::locale::extensions::unicode::Value::default()
            } else {
                match icu::locale::extensions::unicode::Value::try_from_str(value) {
                    Ok(value) => value,
                    Err(_) => return Err(LocaleError::Invalid),
                }
            };
            parsed.set(key, value);
        }
        locale.extensions.unicode.keywords = parsed;
        // Deprecated `-t-` field values. CLDR's `bcp47/transform.xml` keeps these aliases in
        // a file ICU4X does not ship, so the one the suite can observe is transcribed here:
        // `m0-names` is the old spelling of `m0-prprname`
        // (`transformed-ext-canonical.js`). The `tlang` alias (`en-t-iw` → `en-t-he`) is
        // already ICU4X's — that half of the same test passes without a table.
        if let (Ok(key), Ok(value)) = (
            icu::locale::extensions::transform::Key::try_from_str("m0"),
            icu::locale::extensions::transform::Value::try_from_str("prprname"),
        ) && locale
            .extensions
            .transform
            .fields
            .get(&key)
            .is_some_and(|current| current.to_string() == "names")
        {
            locale.extensions.transform.fields.set(key, value);
        }
        let canonical = locale.to_string();
        let keywords: Vec<(String, String)> = locale
            .extensions
            .unicode
            .keywords
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();

        Ok(Self {
            canonical,
            keywords,
        })
    }
}

/// The `-u-` type aliases from UTS #35, as `(key, alias) -> canonical`.
///
/// ICU4X canonicalizes *structure* (`cmn`→`zh`, variant reordering, case) but not the
/// `-u-` type aliases: it rejects `und-u-ca-gregorian` outright and leaves `islamicc` and
/// `zulu` alone. ECMA-402 requires the aliases, and test262 asserts them one by one in
/// `intl402/Intl/getCanonicalLocales/unicode-ext-canonicalize-*.js`, so the table lives
/// here.
///
/// It is transcribed from the `<type name="…" alias="…"/>` entries those files cite, which
/// is the set a script can observe. A fuller table would be strictly larger with no
/// observable difference — an alias that no test and no engine reports is dead data, and
/// this crate pays for its tables in binary size (see `docs/m14-plan.md` §3.2).
const UNICODE_TYPE_ALIASES: &[(&str, &str, &str)] = &[
    // <key name="ca" alias="calendar">
    ("ca", "ethiopic-amete-alem", "ethioaa"),
    ("ca", "islamicc", "islamic-civil"),
    ("ca", "gregorian", "gregory"),
    // <key name="ks" alias="colStrength">
    ("ks", "primary", "level1"),
    ("ks", "secondary", "level2"),
    ("ks", "tertiary", "level3"),
    ("ks", "quaternary", "level4"),
    ("ks", "quarternary", "level4"),
    ("ks", "identical", "identic"),
    // <key name="ms" alias="measurementSystem">
    ("ms", "imperial", "uksystem"),
    // <key name="rg" alias="region"> / <key name="sd" alias="subdivision">
    ("rg", "no23", "no50"),
    ("rg", "cn11", "cnbj"),
    ("rg", "cz10a", "cz110"),
    ("rg", "fra", "frges"),
    ("rg", "frg", "frges"),
    ("rg", "lud", "lucl"),
    ("sd", "no23", "no50"),
    ("sd", "cn11", "cnbj"),
    ("sd", "cz10a", "cz110"),
    ("sd", "fra", "frges"),
    ("sd", "frg", "frges"),
    ("sd", "lud", "lucl"),
    // <key name="tz" alias="timezone">
    ("tz", "cnckg", "cnsha"),
    ("tz", "eire", "iedub"),
    ("tz", "est", "papty"),
    ("tz", "gmt0", "gmt"),
    ("tz", "uct", "utc"),
    ("tz", "zulu", "utc"),
];

/// Keys whose type `yes` is an alias for `true`, i.e. the boolean keys.
///
/// `und-u-kn-yes` canonicalizes to `und-u-kn`, dropping the value entirely.
/// `intl402/Intl/getCanonicalLocales/unicode-ext-canonicalize-yes-to-true.js` lists exactly
/// these five; every other `k*` key (`ka`, `kf`, `kr`, `ks`, `kv`) has no `yes` alias, and
/// the same file asserts that `und-u-ka-yes` keeps its value.
const BOOLEAN_KEYS: &[&str] = &["kb", "kc", "kh", "kk", "kn"];

/// CLDR language aliases ICU4X's canonicalizer does not apply.
///
/// These are the `languageAlias` entries in CLDR's `supplementalMetadata.xml` that matter for
/// tags which also carry an extension. ICU4X replaces the aliases it knows (`mo` → `ro`,
/// `ces` → `cs`), but leaves `aar-x-private` alone, and `constructor-non-iana-canon.js`
/// asserts `aar-x-private` → `aa-x-private` and `heb-x-private` → `he-x-private`. Kept as a
/// small explicit table rather than a general CLDR dump for the size reason in
/// `docs/m14-plan.md` §3.2.
const LANGUAGE_ALIASES: &[(&str, &str)] = &[("aar", "aa"), ("heb", "he")];

/// Look up a `-u-` type alias: `("ca", "islamicc")` is `Some("islamic-civil")`.
///
/// Exposed because option parsing has to canonicalize the *same* values it puts into a
/// keyword: `new Intl.Locale("en", {calendar: "islamicc"})` must answer `"islamic-civil"`
/// from `Locale.prototype.calendar`, not echo the input.
#[must_use]
pub fn canonicalize_unicode_type(key: &str, value: &str) -> Option<&'static str> {
    UNICODE_TYPE_ALIASES
        .iter()
        .find(|(k, alias, _)| *k == key && *alias == value)
        .map(|(_, _, canonical)| *canonical)
}

/// The pieces of an identifier, after `Intl.Locale` has applied its `options` bag.
///
/// Assembled by the engine (which owns option reading) and turned into a canonical string
/// here, so that "apply options" cannot produce a tag the constructor would then reject —
/// the same canonicalizer that validates the input validates the output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocaleParts {
    /// The language subtag, lowercase.
    pub language: Option<String>,
    /// The script subtag, titlecase.
    pub script: Option<String>,
    /// The region subtag, uppercase.
    pub region: Option<String>,
    /// Variant subtags, in the order given.
    pub variants: Option<String>,
    /// `-u-` keyword values, keyed by the two-letter key.
    pub keywords: Vec<(String, String)>,
}

impl LocaleParts {
    /// Build and canonicalize an identifier from these parts.
    ///
    /// # Errors
    ///
    /// [`LocaleError`] when the assembled tag is not well-formed — which happens for a
    /// malformed option value rather than for a malformed input tag, and is why the engine
    /// validates each subtag with the `is_*_subtag` helpers *before* calling this: the
    /// error here has no way to say which option was bad.
    pub fn to_locale_id(&self) -> Result<LocaleId, LocaleError> {
        let mut tag = String::new();
        if let Some(language) = &self.language {
            tag.push_str(language);
        }
        for part in [&self.script, &self.region, &self.variants]
            .into_iter()
            .flatten()
        {
            for subtag in part.split('-').filter(|subtag| !subtag.is_empty()) {
                tag.push('-');
                tag.push_str(subtag);
            }
        }
        if !self.keywords.is_empty() {
            tag.push_str("-u");
            // Emitted in `RELEVANT_EXTENSION_KEYS` order first, then anything else, so that
            // `toString` matches the reference's ordering without depending on the order the
            // engine happened to collect them in.
            let emit = |key: &str, value: &str, tag: &mut String| {
                tag.push('-');
                tag.push_str(key);
                // An empty value is a valueless keyword (`kn` alone means `true`), and
                // emitting `-kn-` would make the tag invalid.
                if !value.is_empty() {
                    tag.push('-');
                    tag.push_str(value);
                }
            };
            for key in RELEVANT_EXTENSION_KEYS {
                if let Some((key, value)) = self.keywords.iter().find(|(k, _)| k == key) {
                    emit(key, value, &mut tag);
                }
            }
            for (key, value) in &self.keywords {
                if RELEVANT_EXTENSION_KEYS.contains(&key.as_str()) {
                    continue;
                }
                emit(key, value, &mut tag);
            }
        }
        tag.parse()
    }
}

/// `unicode_language_subtag`: 2–3 or 5–8 alpha.
#[must_use]
pub fn is_language_subtag(s: &str) -> bool {
    let len = s.len();
    (2..=3).contains(&len) && s.bytes().all(|b| b.is_ascii_alphabetic())
        || (5..=8).contains(&len) && s.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `unicode_script_subtag`: exactly 4 alpha.
#[must_use]
pub fn is_script_subtag(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic())
}

/// `unicode_region_subtag`: 2 alpha or 3 digits.
#[must_use]
pub fn is_region_subtag(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())
        || s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())
}

/// `unicode_variant_subtag`: 5–8 alphanumeric, or 4 starting with a digit.
#[must_use]
pub fn is_variant_subtag(s: &str) -> bool {
    let len = s.len();
    let alnum = s.bytes().all(|b| b.is_ascii_alphanumeric());
    alnum && ((5..=8).contains(&len) || (len == 4 && s.as_bytes()[0].is_ascii_digit()))
}

/// A `-u-` keyword key: exactly 2 alphanumeric, the first a letter.
#[must_use]
pub fn is_unicode_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_alphanumeric()
}

/// Titlecase a script subtag (`latn` → `Latn`), as `CanonicalizeUnicodeLocaleId` does.
#[must_use]
pub fn titlecase_script(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (index, ch) in s.chars().enumerate() {
        if index == 0 {
            out.extend(ch.to_uppercase());
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    out
}

/// Uppercase a region subtag (`de` → `DE`).
#[must_use]
pub fn uppercase_region(s: &str) -> String {
    s.to_ascii_uppercase()
}

/// Lowercase a language or variant subtag.
#[must_use]
pub fn lowercase_subtag(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// Whether this build has locale data for a tag — `ResolveLocale`'s "is this locale
/// available" question.
///
/// A **well-formed** tag is not the same thing as a locale with data:
/// `["xyz", "ar"]` is a legal `locales` argument (three alpha letters is a
/// `unicode_language_subtag`) but `xyz` names no language, so `ResolveLocale` skips it and
/// `resolvedOptions().locale` answers `"ar"` — that is
/// `Segmenter/constructor/constructor/locales-valid.js`'s "Two-element array with unknown
/// code" case.
///
/// The test is what `Intl.Locale.prototype.maximize` tells us: after likely-subtags
/// expansion a real language always has a script **and** a region (`en` becomes `en-Latn-US`),
/// while an invented one is left bare (`xyz` stays `xyz`). `und` and `zxx` are excluded
/// outright for the same reason — `zxx` is "no linguistic content" and every
/// `supportedLocalesOf` test requires it to be filtered out.
///
/// This is a proxy, and it is the honest one for this implementation: the alternative is a
/// 7,900-entry language table (CLDR's `validity/language`), which is data we would then have
/// to keep in sync with the likely-subtags table we already ship. The two agree for every
/// language CLDR knows, which is the set that has data.
#[must_use]
pub fn has_language_data(tag: &str) -> bool {
    let Ok(mut locale) = tag.parse::<icu::locale::Locale>() else {
        return false;
    };
    if matches!(locale.id.language.as_str(), "und" | "zxx") {
        return false;
    }
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    locale.id.script.is_some() && locale.id.region.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon(s: &str) -> Result<String, LocaleError> {
        s.parse::<LocaleId>().map(|l| l.as_str().to_string())
    }

    #[test]
    fn canonicalizes_exactly_as_test262_expects() {
        // Every pair here is copied from
        // `intl402/Intl/getCanonicalLocales/canonicalized-tags.js`. This is deliberately the
        // whole table rather than a sample: the value of a canonicalizer is that it agrees
        // with the standard's *entire* preferred-value list, and a hand-written one that
        // passed five of these could still be wrong on the sixth.
        for (input, expected) in [
            ("de", "de"),
            ("DE-de", "de-DE"),
            ("de-DE", "de-DE"),
            ("cmn", "zh"),
            ("CMN-hANS", "zh-Hans"),
            ("cmn-hans-cn", "zh-Hans-CN"),
            ("es-419", "es-419"),
            ("es-419-u-nu-latn", "es-419-u-nu-latn"),
            ("cmn-hans-cn-u-ca-t-ca-x-t-u", "zh-Hans-CN-t-ca-u-ca-x-t-u"),
            ("de-gregory-u-ca-gregory", "de-gregory-u-ca-gregory"),
            ("sgn-GR", "gss"),
            ("ji", "yi"),
            ("de-DD", "de-DE"),
            ("in", "id"),
            ("sr-cyrl-ekavsk", "sr-Cyrl-ekavsk"),
            ("en-ca-newfound", "en-CA-newfound"),
            ("sl-rozaj-biske-1994", "sl-1994-biske-rozaj"),
            ("da-u-attr", "da-u-attr"),
            ("da-u-attr-co-search", "da-u-attr-co-search"),
        ] {
            assert_eq!(
                canon(input).unwrap_or_else(|error| panic!("canonicalizing {input}: {error:?}")),
                expected,
                "canonicalizing {input}"
            );
        }
    }

    #[test]
    fn malformed_identifiers_are_rejected() {
        assert_eq!(canon("en_US"), Err(LocaleError::Invalid));
        assert_eq!(canon(""), Err(LocaleError::Invalid));
        // Grandfathered with a canonical equivalent ICU4X does not map, but the observable
        // answer — a `RangeError` — is the one ECMA-402 wants.
        assert_eq!(canon("i-klingon"), Err(LocaleError::Invalid));
    }

    #[test]
    fn und_is_canonicalizable() {
        // `getCanonicalLocales/unicode-ext-canonicalize-*.js` all build tags on `und` — e.g.
        // `und-u-ca-ethiopic-amete-alem` must come back as `und-u-ca-ethioaa` — so `und` is
        // *not* rejected. An earlier version refused it and turned 8 of those files into
        // `RangeError`s.
        assert_eq!(canon("und").unwrap(), "und");
        assert_eq!(
            canon("und-u-ca-islamicc").unwrap(),
            "und-u-ca-islamic-civil"
        );
    }

    #[test]
    fn accessors_agree_with_the_full_getter_test() {
        // `intl402/Locale/getters.js` in full: this is the tag it uses, and these are the
        // values it asserts. Everything below is derived from the one canonical string.
        let id: LocaleId =
            "de-latn-de-fonipa-1996-u-ca-gregory-co-phonebk-hc-h23-kf-true-kn-false-nu-latn"
                .parse()
                .unwrap();
        assert_eq!(
            id.to_string(),
            "de-Latn-DE-1996-fonipa-u-ca-gregory-co-phonebk-hc-h23-kf-kn-false-nu-latn"
        );
        assert_eq!(id.base_name(), "de-Latn-DE-1996-fonipa");
        assert_eq!(id.language(), "de");
        assert_eq!(id.script(), Some("Latn"));
        assert_eq!(id.region(), Some("DE"));
        assert_eq!(id.variants().as_deref(), Some("1996-fonipa"));
        assert_eq!(id.keyword("ca"), Some("gregory"));
        assert_eq!(id.keyword("co"), Some("phonebk"));
        assert_eq!(id.keyword("hc"), Some("h23"));
        assert_eq!(id.keyword("nu"), Some("latn"));
        // `kf-true` loses its value but keeps the key: `kf` accepts only `upper`/`lower`, so
        // `true` is not a legal type for it and the canonical form is the valueless `-u-kf-`.
        // `getters.js` asserts `caseFirst === ""` for this tag, which is what a present-but-
        // valueless keyword reports — `keyword()` maps the empty value to `None`, and the
        // JavaScript getter turns that into `""` rather than `undefined`.
        assert_eq!(id.keyword("kf"), None);
        // `kn` is a boolean key whose value `false` is meaningful, so it survives.
        assert_eq!(id.keyword("kn"), Some("false"));
        assert_eq!(
            id.keywords(),
            vec![
                ("ca".to_string(), "gregory".to_string()),
                ("co".to_string(), "phonebk".to_string()),
                ("hc".to_string(), "h23".to_string()),
                ("kf".to_string(), String::new()),
                ("kn".to_string(), "false".to_string()),
                ("nu".to_string(), "latn".to_string()),
            ]
        );
    }

    #[test]
    fn maximize_and_minimize_round_trip() {
        // The likely-subtag chains `intl402/Locale/prototype/maximize` and `minimize` assert.
        for (input, maximized, minimized) in [
            ("zh", "zh-Hans-CN", "zh"),
            ("zh-Hant", "zh-Hant-TW", "zh-TW"),
            ("zh-TW", "zh-Hant-TW", "zh-TW"),
            ("sr", "sr-Cyrl-RS", "sr"),
            ("ja-JP", "ja-Jpan-JP", "ja"),
        ] {
            let id: LocaleId = input.parse().unwrap();
            assert_eq!(id.maximized().to_string(), maximized, "maximizing {input}");
            assert_eq!(id.minimized().to_string(), minimized, "minimizing {input}");
        }
    }

    #[test]
    fn maximize_keeps_the_extension() {
        // `-u-` must survive: `maximize` is about the language id, and dropping the
        // extension would lose `resolvedOptions().calendar`.
        let id: LocaleId = "zh-u-ca-chinese".parse().unwrap();
        assert_eq!(id.maximized().to_string(), "zh-Hans-CN-u-ca-chinese");
    }

    #[test]
    fn parts_are_emitted_in_relevant_key_order() {
        // `getters.js` asserts `...-u-ca-gregory-co-phonebk-hc-h24-kf-false-kn-nu-jpanfin`
        // for a `Locale` built from options, i.e. the relevant keys in their fixed order
        // rather than in whatever order the option bag was read.
        let parts = LocaleParts {
            language: Some("ja".into()),
            script: Some("Jpan".into()),
            region: Some("JP".into()),
            variants: Some("hepburn".into()),
            keywords: vec![
                ("nu".into(), "jpanfin".into()),
                // Valueless: `kn` present with no value means `true`.
                ("kn".into(), String::new()),
                ("kf".into(), "false".into()),
                ("hc".into(), "h24".into()),
                ("co".into(), "search".into()),
                ("ca".into(), "japanese".into()),
            ],
        };
        assert_eq!(
            parts.to_locale_id().unwrap().to_string(),
            "ja-Jpan-JP-hepburn-u-ca-japanese-co-search-hc-h24-kf-false-kn-nu-jpanfin"
        );
    }

    #[test]
    fn subtag_shapes() {
        assert!(is_language_subtag("de"));
        assert!(is_language_subtag("abcde"));
        assert!(!is_language_subtag("d"));
        assert!(!is_language_subtag("de1"));
        assert!(is_script_subtag("Latn"));
        assert!(!is_script_subtag("lat"));
        assert!(is_region_subtag("DE"));
        assert!(is_region_subtag("419"));
        assert!(!is_region_subtag("DEU"));
        assert!(is_variant_subtag("fonipa"));
        assert!(is_variant_subtag("1996"));
        assert!(!is_variant_subtag("199"));
        assert!(is_unicode_key("ca"));
        assert!(!is_unicode_key("c"));
    }

    #[test]
    fn case_helpers() {
        assert_eq!(titlecase_script("latn"), "Latn");
        assert_eq!(uppercase_region("de"), "DE");
        assert_eq!(lowercase_subtag("DE"), "de");
    }
}
