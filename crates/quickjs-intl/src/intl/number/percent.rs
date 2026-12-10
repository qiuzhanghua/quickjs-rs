//! The `style: "percent"` affixes (ECMA-402 §15.5.1).
//!
//! `%` is not a fixed character for the whole number: CLDR's `percentPatterns` decide whether
//! it attaches directly (`"50%"`) or after a space, and which space that is. `de` writes
//! `"50\u{00A0}%"` with a **no-break** space, and `BigInt/…/de-DE.js` compares against exactly
//! that character — so emitting a plain `"%"` (or a plain space) is wrong in a way that looks
//! right on screen.
//!
//! The percent sign is also not the only affix: some locales put it before the number, which
//! [`PercentAffix::prefix`] carries.

use icu::experimental::dimension::provider::percent::{DecimalPercentV1, PercentEssentials};
use icu_provider::DataProvider;
use icu_provider::prelude::*;

/// Where the percent sign goes and what surrounds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PercentAffix {
    /// The sign itself. CLDR spells it `%` for every locale that ships data, but it is read
    /// from the pattern rather than assumed.
    pub sign: String,
    /// `true` when the sign comes before the digits.
    pub prefix: bool,
    /// The space (of whichever width) between sign and digits, or empty.
    pub separator: String,
}

impl Default for PercentAffix {
    fn default() -> Self {
        Self {
            sign: "%".into(),
            prefix: false,
            separator: String::new(),
        }
    }
}

/// Resolve the percent affix for `locale`.
///
/// Falls back to the `en` shape (`"%"`, suffix, no separator) when the locale has no data,
/// which is what §15.5.1's default does.
pub fn resolve(locale: &icu::locale::Locale) -> PercentAffix {
    let mut locale = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);

    let provider = icu::experimental::provider::Baked;
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_locale(&data_locale),
        ..Default::default()
    };
    let Ok(response) = provider.load(request) else {
        return PercentAffix::default();
    };
    let payload: DataPayload<DecimalPercentV1> = response.payload;
    let essentials: &PercentEssentials<'_> = payload.get();

    // The unsigned pattern is the one `NumberFormat` uses for a non-negative value; it has a
    // single placeholder, so rendering it with a marker shows where the sign sits relative to
    // the number.
    use core::fmt::Write;
    let mut rendered = String::new();
    let _ = write!(
        rendered,
        "{}",
        essentials.unsigned_pattern.interpolate(["@@N@@"])
    );
    let number_at = rendered.find("@@N@@").unwrap_or(0);
    let before = &rendered[..number_at];
    let after = &rendered[number_at + "@@N@@".len()..];

    // The sign is the non-space text; whatever else is a separator. `de` has the sign after a
    // no-break space; `en` has it immediately after the digits.
    let (prefix, affix) = if after.trim().is_empty() && !before.trim().is_empty() {
        (true, before)
    } else {
        (false, after)
    };
    // Split around the first and last non-blank characters. `ar` puts a bidi mark (U+200E,
    // three bytes) next to the sign, so byte offsets from `find`/`rfind` are not safely
    // sliceable — the split has to be done on `char_indices`.
    let chars: Vec<(usize, char)> = affix.char_indices().collect();
    let sign_start = chars
        .iter()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(affix.len(), |(i, _)| *i);
    let sign_end = chars
        .iter()
        .rev()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(affix.len(), |(i, c)| i + c.len_utf8());
    PercentAffix {
        sign: affix[sign_start..sign_end].to_string(),
        prefix,
        separator: format!("{}{}", &affix[..sign_start], &affix[sign_end..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(tag: &str) -> icu::locale::Locale {
        tag.parse().unwrap()
    }

    #[test]
    fn en_attaches_the_sign_directly() {
        let affix = resolve(&locale("en"));
        assert_eq!(affix.sign, "%");
        assert!(!affix.prefix);
        assert_eq!(affix.separator, "");
    }

    #[test]
    fn de_uses_a_no_break_space() {
        // `BigInt/…/de-DE.js` expects `"8.878.000.000\u{00A0}%"` — a plain space fails the
        // comparison even though it renders almost identically.
        let affix = resolve(&locale("de"));
        assert_eq!(affix.sign, "%");
        assert!(!affix.prefix);
        assert_eq!(affix.separator, "\u{00A0}");
    }
}
