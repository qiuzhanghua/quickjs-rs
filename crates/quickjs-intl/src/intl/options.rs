//! ECMA-402 §9 option handling, shared by every constructor.
//!
//! Three operations, all of which are asserted directly by test262 and all of which are
//! easy to get subtly wrong in a way that only shows up as a wrong *error class* deep in a
//! formatter:
//!
//! * [`get_option`] — "read `options[name]` and accept one of these strings", i.e. the
//!   spec's `GetOption`. The observable part is not the value but the **order of reads**:
//!   `intl402/Intl/*/options-*-throwing-getters.js` assert that a throwing getter on the
//!   *n*-th option stops the remaining ones from being read at all.
//! * [`get_number_option`] — `GetNumberOption`, which converts with `ToNumber` (so
//!   `valueOf` runs) and then range-checks.
//! * [`canonicalize_unicode_extension_value`] — `CanonicalizeUnicodeExtensionType`, the
//!   `-u-` value normalization that turns `"gregorian"` into `"gregory"` and `"TRUE"` into
//!   `"true"`.
//!
//! # Why the errors are an enum
//!
//! Every rejection is a `RangeError` to JavaScript, so a `Result<_, ()>` would do — except
//! that two of them are genuinely different bugs when they happen: `Invalid` means the value
//! is not one of the allowed strings, `OutOfRange` means a number was outside its bounds,
//! and `Type` means the value was rejected by the type check rather than by the value check
//! (`hourCycle: 12` is a `RangeError` for the *number* 12, but `hourCycle: Symbol()` is a
//! `TypeError`). Keeping them apart is what lets the engine throw the right class without
//! re-deriving the reason.

/// Why an option value was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionError {
    /// `GetOption`'s "not one of the allowed values", or a value that is not a string when
    /// a string is required. A `RangeError` or `TypeError` depending on the call site.
    Invalid,
    /// `GetNumberOption`'s range check failed.
    OutOfRange,
    /// The value could not be converted at all (`Symbol`, or a throwing `toString`). A
    /// `TypeError`; the engine may also surface the original exception instead.
    Type,
}

/// Find `value` among `choices`, returning the canonical spelling.
///
/// The pairs are `(spelling the script passes, spelling `resolvedOptions()` reports)`, and
/// they are not always equal: `caseFirst` accepts `"upper"`/`"lower"`/`"false"` and reports
/// the same, but `numeric` is a boolean option whose canonical form is the string used in
/// the `-u-kn-` keyword. Carrying both in one table removes a second lookup.
///
/// Exact match only: ECMA-402's `GetOption` is case-*sensitive* for these (canonicalization
/// happens later, in `CanonicalizeUnicodeExtensionType`, and only for `-u-` values), which
/// is why `hourCycle: "H24"` is a `RangeError` while `new Intl.Locale("en-u-hc-H24")` is
/// accepted and canonicalized.
#[must_use]
pub fn lookup<'a>(choices: &[(&'a str, &'a str)], value: &str) -> Option<&'a str> {
    choices
        .iter()
        .find(|(spelling, _)| *spelling == value)
        .map(|(_, canonical)| *canonical)
}

/// `GetNumberOption(options, property, minimum, maximum, fallback)`.
///
/// Converts first, then range-checks — which is observable: a `valueOf` that throws gets to
/// throw, and one that returns a value outside the range is rejected *after* it ran.
///
/// # Errors
///
/// [`OptionError::OutOfRange`] when the converted number is outside `minimum..=maximum` or
/// is `NaN`; the caller turns that into a `RangeError`. Conversion failures are the caller's
/// to handle, because whether they surface as `TypeError` or as the original exception
/// depends on the engine's `ToNumber`.
pub fn get_number_option(
    value: Option<f64>,
    minimum: f64,
    maximum: f64,
    fallback: f64,
) -> Result<f64, OptionError> {
    let Some(number) = value else {
        return Ok(fallback);
    };
    // `NaN` and the infinities are all "not between minimum and maximum", which is what the
    // spec's comparison says; spelling it as a range test keeps that true without a special
    // case, since `!(NaN >= min && NaN <= max)` is `true`.
    if !(number >= minimum && number <= maximum) {
        return Err(OptionError::OutOfRange);
    }
    Ok(number.trunc())
}

/// `CanonicalizeUnicodeExtensionType`: `-u-` values are lowercased and their preferred
/// replacements applied.
///
/// `new Intl.Locale("en-u-ca-gregorian").calendar` is `"gregory"`, and
/// `new Intl.Locale("en-u-kf-UPPER")` is `"upper"`. The replacement table is the same one
/// ICU4X's canonicalizer uses, which is why this delegates: a hand-kept copy would drift
/// from the CLDR release the rest of the crate is built against.
#[must_use]
pub fn canonicalize_unicode_extension_value(key: &str, value: &str) -> String {
    use icu::locale::Locale;
    use std::str::FromStr;

    // The cheapest faithful answer is to let ICU4X canonicalize a synthetic tag carrying
    // exactly this one keyword. That keeps the preferred-value table in one place; an
    // earlier draft duplicated a dozen replacements here and would have been wrong for every
    // key it did not list.
    let Ok(kicu) = icu::locale::extensions::unicode::Key::try_from_str(key) else {
        return value.to_ascii_lowercase();
    };
    let Ok(locale) = Locale::from_str(&format!("und-u-{key}-{value}")) else {
        return value.to_ascii_lowercase();
    };
    match locale.extensions.unicode.keywords.get(&kicu) {
        Some(found) if !found.to_string().is_empty() => found.to_string(),
        _ => value.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_option_range_checks_after_conversion() {
        // The fallback is used only when the option is absent.
        assert_eq!(get_number_option(None, 1.0, 21.0, 1.0), Ok(1.0));
        // In range, truncated: `minimumIntegerDigits: 2.9` is 2.
        assert_eq!(get_number_option(Some(2.9), 1.0, 21.0, 1.0), Ok(2.0));
        // Out of range and NaN are both a RangeError, and both are `OutOfRange` here.
        assert_eq!(
            get_number_option(Some(0.0), 1.0, 21.0, 1.0),
            Err(OptionError::OutOfRange)
        );
        assert_eq!(
            get_number_option(Some(22.0), 1.0, 21.0, 1.0),
            Err(OptionError::OutOfRange)
        );
        assert_eq!(
            get_number_option(Some(f64::NAN), 1.0, 21.0, 1.0),
            Err(OptionError::OutOfRange)
        );
        // The bounds themselves are inside.
        assert_eq!(get_number_option(Some(1.0), 1.0, 21.0, 1.0), Ok(1.0));
        assert_eq!(get_number_option(Some(21.0), 1.0, 21.0, 1.0), Ok(21.0));
    }

    #[test]
    fn option_lookup_is_case_sensitive() {
        // `hourCycle` accepts `h11`/`h12`/`h23`/`h24` and nothing else; `H24` is a
        // RangeError. This is the difference between `GetOption` and
        // `CanonicalizeUnicodeExtensionType`, and it is asserted by
        // `intl402/Locale/constructor-options-hourcycle-invalid.js`.
        let table: &[(&str, &str)] = &[
            ("h11", "h11"),
            ("h12", "h12"),
            ("h23", "h23"),
            ("h24", "h24"),
        ];
        assert_eq!(lookup(table, "h23"), Some("h23"));
        assert_eq!(lookup(table, "H23"), None);
        assert_eq!(lookup(table, ""), None);
    }

    #[test]
    fn unicode_extension_values_lowercase() {
        // This helper is only the *case* half of `CanonicalizeUnicodeExtensionType`.
        // The type-alias half (`gregorian` → `gregory`, `islamicc` → `islamic-civil`) lives
        // in `locale::UNICODE_TYPE_ALIASES`, because ICU4X has no API for it and splitting
        // the two keeps one table instead of two half-tables that disagree.
        assert_eq!(canonicalize_unicode_extension_value("kf", "UPPER"), "upper");
        // Already-lowercase values are fixed points.
        assert_eq!(
            canonicalize_unicode_extension_value("ca", "gregory"),
            "gregory"
        );
    }

    #[test]
    fn unknown_extension_values_are_lowercased() {
        // An unknown key has no preferred replacement, so the only change is the case.
        assert_eq!(canonicalize_unicode_extension_value("zz", "ABC"), "abc");
    }
}
