//! `Intl.DisplayNames` — ECMA-402 §12.
//!
//! The names themselves come from ICU4X (`icu::experimental::displaynames` for language,
//! region and script). What this module owns is the part ECMA-402 adds on top, and it is
//! larger than it looks:
//!
//! * **The code validator.** `of(code)` is not a lookup — §12.3.3 says a code that does not
//!   match the `unicode_*_subtag` production for the configured `type` is a `RangeError`,
//!   and `of/type-*-invalid.js` walks the grammar's edges: `'00'`, `'a01'`, `'123_abc'`,
//!   `'-en'`, `'root'`, `'en-u-hebrew'`. Each type has its own production, and they are not
//!   interchangeable (`'111'` is a region and not a script; `'abcd'` is a script and not a
//!   language).
//! * **`fallback`.** `"code"` means "answer the code when there is no name", `"none"` means
//!   `undefined`. ICU4X's `of()` has no notion of it (its own source says "TODO: Respect
//!   options.fallback"), so the two modes are resolved here.
//! * **Case.** A region is upper-cased, a script title-cased, a currency upper-cased before
//!   the lookup: `of("us")` names `US`, and the *input* the caller's `fallback` returns is
//!   the normalized one.
//!
//! # Three types have no CLDR data in ICU4X 2.4
//!
//! `currency`, `calendar` and `dateTimeField` (the last two come from the
//! `Intl.DisplayNames-v2` proposal) are accepted and validated, but ICU4X ships no display
//! names for them — `CurrencyDisplaynameV1` is a plural-sensitive string for *number
//! formatting* ("US dollars"), not the singular name `Intl.DisplayNames` asks for, and there
//! is no calendar- or field-name data at all. They therefore answer the code, which is
//! exactly what `fallback: "code"` means for a name the implementation does not have.
//! This is the same gap the number formatter records for `currencyDisplay: "name"`.

use icu::experimental::displaynames::{
    DisplayNamesOptions as IcuOptions, Fallback as IcuFallback,
    LanguageDisplay as IcuLanguageDisplay, Style as IcuStyle,
    multi::{LocaleDisplayNamesFormatter, RegionDisplayNames, ScriptDisplayNames},
};
use icu::locale::Locale;
use icu::locale::subtags::{Region, Script};

use super::locale::{LocaleId, is_language_subtag, is_region_subtag, is_script_subtag};

/// ECMA-402's `type` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    /// `"language"` — the default.
    Language,
    /// `"region"`.
    Region,
    /// `"script"`.
    Script,
    /// `"currency"`.
    Currency,
    /// `"calendar"` — `Intl.DisplayNames-v2`.
    Calendar,
    /// `"dateTimeField"` — `Intl.DisplayNames-v2`.
    DateTimeField,
}

impl Type {
    /// Parse the option's string value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Option<Type> {
        match text {
            "language" => Some(Type::Language),
            "region" => Some(Type::Region),
            "script" => Some(Type::Script),
            "currency" => Some(Type::Currency),
            "calendar" => Some(Type::Calendar),
            "dateTimeField" => Some(Type::DateTimeField),
            _ => None,
        }
    }

    /// The spelling `resolvedOptions().type` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Type::Language => "language",
            Type::Region => "region",
            Type::Script => "script",
            Type::Currency => "currency",
            Type::Calendar => "calendar",
            Type::DateTimeField => "dateTimeField",
        }
    }
}

/// ECMA-402's `style` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `"long"` — the default.
    Long,
    /// `"short"`.
    Short,
    /// `"narrow"`.
    Narrow,
}

impl Style {
    /// Parse the option's string value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Option<Style> {
        match text {
            "long" => Some(Style::Long),
            "short" => Some(Style::Short),
            "narrow" => Some(Style::Narrow),
            _ => None,
        }
    }

    /// The spelling `resolvedOptions().style` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Style::Long => "long",
            Style::Short => "short",
            Style::Narrow => "narrow",
        }
    }

    /// The ICU4X spelling. `narrow` has no data in ICU4X's display-name tables, so it is
    /// passed as `None` there, which their code treats as "use the long name" — the same
    /// fallback CLDR prescribes when a narrow name is missing.
    const fn to_icu(self) -> Option<IcuStyle> {
        match self {
            Style::Long => Some(IcuStyle::Long),
            Style::Short => Some(IcuStyle::Short),
            Style::Narrow => None,
        }
    }
}

/// ECMA-402's `fallback` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// `"code"` — answer the code when there is no name (the default).
    Code,
    /// `"none"` — answer `undefined`.
    None,
}

impl Fallback {
    /// Parse the option's string value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Option<Fallback> {
        match text {
            "code" => Some(Fallback::Code),
            "none" => Some(Fallback::None),
            _ => None,
        }
    }

    /// The spelling `resolvedOptions().fallback` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Fallback::Code => "code",
            Fallback::None => "none",
        }
    }
}

/// ECMA-402's `languageDisplay` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageDisplay {
    /// `"dialect"` — "American English" (the default).
    Dialect,
    /// `"standard"` — "English (United States)".
    Standard,
}

impl LanguageDisplay {
    /// Parse the option's string value.
    #[must_use]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Option<LanguageDisplay> {
        match text {
            "dialect" => Some(LanguageDisplay::Dialect),
            "standard" => Some(LanguageDisplay::Standard),
            _ => None,
        }
    }

    /// The spelling `resolvedOptions().languageDisplay` reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            LanguageDisplay::Dialect => "dialect",
            LanguageDisplay::Standard => "standard",
        }
    }
}

/// The four resolved options an `Intl.DisplayNames` instance carries.
///
/// `locale` is not here: the binding layer owns `ResolveLocale`, and the locale is handed in
/// to [`DisplayNames::try_new`] already resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// `style`.
    pub style: Style,
    /// `type`.
    pub type_: Type,
    /// `fallback`.
    pub fallback: Fallback,
    /// `languageDisplay`.
    pub language_display: LanguageDisplay,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            style: Style::Long,
            type_: Type::Language,
            fallback: Fallback::Code,
            language_display: LanguageDisplay::Dialect,
        }
    }
}

/// A `code` that does not match its type's production: a `RangeError` at the call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCode;

/// A configured display-name formatter.
///
/// The ICU4X formatters are built once here rather than per `of()` call: a `locales` test
/// walks every combination of language × script × region × variant, which is a couple of
/// thousand `of()` calls on one instance.
#[derive(Debug)]
pub struct DisplayNames {
    options: Options,
    language: Option<LocaleDisplayNamesFormatter>,
    region: Option<RegionDisplayNames>,
    script: Option<ScriptDisplayNames>,
}

impl DisplayNames {
    /// Build a formatter for `locale` (already resolved and canonicalized).
    ///
    /// The `Result` is for the ICU4X data load; with `compiled_data` it cannot fail for a
    /// well-formed locale, and the binding treats a failure as "no names" rather than as an
    /// error the script can see.
    #[allow(clippy::result_unit_err)]
    pub fn try_new(locale: &str, options: Options) -> Result<Self, ()> {
        let Ok(parsed) = locale.parse::<Locale>() else {
            return Err(());
        };
        // `IcuOptions` is `#[non_exhaustive]`, so it is built by assignment rather than as a
        // struct expression.
        let mut icu_options = IcuOptions::default();
        icu_options.style = options.style.to_icu();
        icu_options.fallback = match options.fallback {
            Fallback::Code => IcuFallback::Code,
            Fallback::None => IcuFallback::None,
        };
        icu_options.language_display = match options.language_display {
            LanguageDisplay::Dialect => IcuLanguageDisplay::Dialect,
            LanguageDisplay::Standard => IcuLanguageDisplay::Standard,
        };
        let prefs = (&parsed).into();
        let mut display = DisplayNames {
            options,
            language: None,
            region: None,
            script: None,
        };
        match options.type_ {
            Type::Language => {
                display.language =
                    Some(LocaleDisplayNamesFormatter::try_new(prefs, icu_options).map_err(|_| ())?);
            }
            Type::Region => {
                display.region =
                    Some(RegionDisplayNames::try_new(prefs, icu_options).map_err(|_| ())?);
            }
            Type::Script => {
                display.script =
                    Some(ScriptDisplayNames::try_new(prefs, icu_options).map_err(|_| ())?);
            }
            // The three types ICU4X has no display-name data for: `of` validates the code
            // and answers it (see the module docs).
            Type::Currency | Type::Calendar | Type::DateTimeField => {}
        }
        Ok(display)
    }

    /// The options this formatter was built with.
    #[must_use]
    pub fn options(&self) -> Options {
        self.options
    }

    /// §12.3.3 `Intl.DisplayNames.prototype.of`.
    ///
    /// `Err(InvalidCode)` is the caller's `RangeError`; `Ok(None)` is `undefined` (only
    /// reachable with `fallback: "none"`).
    pub fn of(&self, code: &str) -> Result<Option<String>, InvalidCode> {
        let name = match self.options.type_ {
            Type::Language => self.language_name(code)?,
            Type::Region => self.region_name(code)?,
            Type::Script => self.script_name(code)?,
            Type::Currency => {
                // `unicode_currency_code`: exactly three alpha. ICU4X has no display-name
                // data for currencies (see the module docs), so the name we have for a code
                // is the code — but **only for the codes that exist**:
                // `supportedValuesOf("currency")` is the list of those, and
                // `currencies-accepted-by-DisplayNames.js` requires the two to agree in both
                // directions (every published code answers a string under `fallback: "none"`,
                // and no other code does).
                if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
                    return Err(InvalidCode);
                }
                let normalized = code.to_ascii_uppercase();
                if super::available::AVAILABLE_CURRENCIES.contains(&normalized.as_str()) {
                    Some(normalized)
                } else {
                    self.no_name(normalized)
                }
            }
            Type::Calendar => {
                // `unicode_locale_type`: 3–8 alphanumeric subtags joined by `-`. Note the
                // separator must be `-`: `_` is not a subtag separator and
                // `type-calendar-invalid.js` rejects `123_abc`.
                if !is_unicode_locale_type(code) {
                    return Err(InvalidCode);
                }
                Some(code.to_string())
            }
            Type::DateTimeField => {
                if !is_date_time_field(code) {
                    return Err(InvalidCode);
                }
                Some(code.to_string())
            }
        };
        // Each branch already resolved `fallback` — the lookups answer the normalized code
        // when they have no name, and `no_name`/`settle` turn that into `undefined` under
        // `"none"`.
        Ok(name)
    }

    /// A `language` code: must be a `unicode_language_id` — no extension, no private use.
    fn language_name(&self, code: &str) -> Result<Option<String>, InvalidCode> {
        let Some(id) = language_id(code) else {
            return Err(InvalidCode);
        };
        let Some(formatter) = &self.language else {
            return Ok(None);
        };
        // ICU4X's `Locale` refuses a 5–8 letter language subtag (`zzzzzzzz`), which is legal
        // in the Unicode locale grammar and which `of/type-language-valid.js` walks through
        // every combination of. There is no name to look up for one, so the honest answer is
        // the fallback one — the code (or `undefined` under `fallback: "none"`).
        let Some(locale) = id.as_str().parse::<Locale>().ok() else {
            return Ok(self.no_name(id.as_str().to_string()));
        };
        let name = formatter.of(&locale).into_owned();
        Ok(self.settle(name, id.as_str()))
    }

    fn region_name(&self, code: &str) -> Result<Option<String>, InvalidCode> {
        if !is_region_subtag(code) {
            return Err(InvalidCode);
        }
        let normalized = code.to_ascii_uppercase();
        let name = self.region.as_ref().and_then(|formatter| {
            Region::try_from_str(&normalized)
                .ok()
                .and_then(|region| formatter.of(region).map(str::to_string))
        });
        Ok(name.or_else(|| self.no_name(normalized)))
    }

    fn script_name(&self, code: &str) -> Result<Option<String>, InvalidCode> {
        if !is_script_subtag(code) {
            return Err(InvalidCode);
        }
        let normalized = super::locale::titlecase_script(code);
        let name = self.script.as_ref().and_then(|formatter| {
            Script::try_from_str(&normalized)
                .ok()
                .and_then(|script| formatter.of(script).map(str::to_string))
        });
        Ok(name.or_else(|| self.no_name(normalized)))
    }

    /// A name that came back as its own code means "no data" — which is what
    /// `fallback: "none"` turns into `undefined`.
    fn settle(&self, name: String, code: &str) -> Option<String> {
        if self.options.fallback == Fallback::None && name == code {
            return None;
        }
        Some(name)
    }

    /// What a lookup with no data answers: the normalized code, or nothing under
    /// `fallback: "none"`.
    fn no_name(&self, normalized: String) -> Option<String> {
        match self.options.fallback {
            Fallback::Code => Some(normalized),
            Fallback::None => None,
        }
    }
}

/// Parse a `unicode_language_id` — a language with optional script, region and variants, and
/// **no** extension.
///
/// `Intl.Locale` accepts `en-u-hebrew` (an extension is part of a `unicode_locale_id`), but
/// `of()`'s language branch does not: `type-language-invalid.js` asserts that a singleton
/// subtag is a `RangeError`.
fn language_id(code: &str) -> Option<LocaleId> {
    let id = code.parse::<LocaleId>().ok()?;
    // `LocaleId` keeps the extension verbatim, so "has an extension" is "the canonical form
    // is longer than its base name".
    if id.base_name().len() != id.as_str().len() {
        return None;
    }
    // The first subtag has to be a language: `abcd-GB` is a script without a language and
    // `root` is CLDR syntax the Unicode locale grammar does not have.
    let first = id.as_str().split('-').next().unwrap_or("");
    if !is_language_subtag(first) {
        return None;
    }
    Some(id)
}

/// `unicode_locale_type`: 3–8 alphanumeric subtags joined by `-`.
fn is_unicode_locale_type(code: &str) -> bool {
    !code.is_empty()
        && code.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len()) && subtag.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// §12.3.3's `dateTimeField` list — exactly these twelve, case-sensitively.
fn is_date_time_field(code: &str) -> bool {
    matches!(
        code,
        "era"
            | "year"
            | "quarter"
            | "month"
            | "weekOfYear"
            | "weekday"
            | "day"
            | "dayPeriod"
            | "hour"
            | "minute"
            | "second"
            | "timeZoneName"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(type_: Type, locale: &str) -> DisplayNames {
        DisplayNames::try_new(
            locale,
            Options {
                type_,
                ..Options::default()
            },
        )
        .expect("compiled data has the display names")
    }

    #[test]
    fn language_names() {
        let dn = names(Type::Language, "en");
        assert_eq!(dn.of("fr").unwrap().as_deref(), Some("French"));
        assert_eq!(dn.of("en-GB").unwrap().as_deref(), Some("British English"));
    }

    #[test]
    fn region_and_script_names() {
        let regions = names(Type::Region, "en");
        assert_eq!(regions.of("US").unwrap().as_deref(), Some("United States"));
        assert_eq!(regions.of("us").unwrap().as_deref(), Some("United States"));
        let scripts = names(Type::Script, "en");
        assert_eq!(scripts.of("Latn").unwrap().as_deref(), Some("Latin"));
    }

    #[test]
    fn invalid_codes_are_rejected() {
        let languages = names(Type::Language, "en");
        for code in [
            "",
            "a",
            "1a",
            "root",
            "abcd",
            "en-u-hebrew",
            "en_GB",
            "aa-bb-cc",
        ] {
            assert_eq!(languages.of(code), Err(InvalidCode), "{code:?}");
        }
        let regions = names(Type::Region, "en");
        for code in ["", "a", "a01", "1111", "1a", "-111"] {
            assert_eq!(regions.of(code), Err(InvalidCode), "{code:?}");
        }
        let calendars = names(Type::Calendar, "en");
        for code in ["00", "000000000", "-00000000", "123_abc"] {
            assert_eq!(calendars.of(code), Err(InvalidCode), "{code:?}");
        }
        assert_eq!(calendars.of("123-abc").unwrap().as_deref(), Some("123-abc"));
        let fields = names(Type::DateTimeField, "en");
        assert_eq!(fields.of("timezoneName"), Err(InvalidCode));
        assert!(fields.of("timeZoneName").unwrap().is_some());
    }

    #[test]
    fn fallback_none_answers_undefined_for_a_code_with_no_name() {
        // `zzz` is a well-formed language subtag with no display name; ICU4X's own fallback
        // is to answer the code, which is exactly what `fallback: "none"` has to turn into
        // `undefined`.
        let with_code = DisplayNames::try_new(
            "en",
            Options {
                type_: Type::Language,
                fallback: Fallback::Code,
                ..Options::default()
            },
        )
        .expect("language data");
        assert_eq!(with_code.of("zzz").unwrap().as_deref(), Some("zzz"));
        let with_none = DisplayNames::try_new(
            "en",
            Options {
                type_: Type::Language,
                fallback: Fallback::None,
                ..Options::default()
            },
        )
        .expect("language data");
        assert_eq!(with_none.of("zzz").unwrap(), None);
        // A code that *does* have a name is unaffected by either setting.
        assert_eq!(with_none.of("fr").unwrap().as_deref(), Some("French"));
    }
}
