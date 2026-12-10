//! `style: "unit"` (ECMA-402 §15.5.1).
//!
//! Two separate jobs live here. The first is `IsWellFormedUnitIdentifier`, which is a
//! **membership** test against the spec's sanctioned table rather than a grammar: `icu`'s
//! parser happily accepts `"acre-foot"`, but the spec does not sanction it and
//! `units-invalid.js` requires a `RangeError` for exactly that string.
//!
//! The second is the display name, which is CLDR data — `en` writes `"987 km/h"` short and
//! `"987 kilometers per hour"` long, `zh-TW` writes `"987公里/小時"`. Faking either from
//! concatenation would be wrong for every locale but `en`.

use icu_provider::prelude::*;

/// §15.5.1's `Intl.NumberFormat` unit table (Table 4, "sanctioned simple unit identifiers").
///
/// Kept as a literal list because the spec defines it as one. `IsWellFormedUnitIdentifier`
/// accepts a member of this list, or `"<member>-per-<member>"`.
pub const SANCTIONED_SIMPLE_UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

/// `IsSanctionedSimpleUnitIdentifier`.
fn is_sanctioned_simple(unit: &str) -> bool {
    SANCTIONED_SIMPLE_UNITS.contains(&unit)
}

/// `IsWellFormedUnitIdentifier` (§15.5.1).
///
/// A sanctioned simple identifier, or exactly two of them joined by `-per-`. Note that
/// `"meter-per-second-squared"` fails: the second half is not a sanctioned *simple* unit even
/// though `icu` can parse the exponent, and `units-invalid.js` lists it.
pub fn is_well_formed(unit: &str) -> bool {
    if is_sanctioned_simple(unit) {
        return true;
    }
    // Exactly one `-per-`, with a sanctioned unit on each side.
    let mut parts = unit.split("-per-");
    match (parts.next(), parts.next(), parts.next()) {
        (Some(numerator), Some(denominator), None) => {
            is_sanctioned_simple(numerator) && is_sanctioned_simple(denominator)
        }
        _ => false,
    }
}

/// `unitDisplay`, reduced to the CLDR width it selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitWidth {
    /// `"short"`: `"km/h"`.
    Short,
    /// `"narrow"`: `"km/h"`, usually without the space.
    Narrow,
    /// `"long"`: `"kilometers per hour"`.
    Long,
}

impl UnitWidth {
    /// The CLDR width key.
    fn key(self) -> &'static str {
        match self {
            UnitWidth::Short => "short",
            UnitWidth::Narrow => "narrow",
            UnitWidth::Long => "long",
        }
    }
}

/// Where the unit goes around the number, and what it says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitAffix {
    /// The unit text, e.g. `"km/h"`.
    pub text: String,
    /// `true` when the unit precedes the number. CLDR puts it after it for every locale with
    /// data, but the pattern decides, not the assumption.
    pub prefix: bool,
    /// The separator CLDR writes between number and unit (`" "`, `"\u{00A0}"`, or empty).
    pub separator: String,
}

/// Resolve the unit affix for `unit` in `locale`, at `width`.
///
/// Returns `None` when no name can be produced, so the caller falls back to the identifier
/// itself -- the same shape as the spec's "fall back to the unit identifier".
///
/// The composite case is **composed from data, not concatenated**: `-per-` is rendered with
/// CLDR's own `per` pattern (`"{0}/{1}"` short, `"{0} per {1}"` long in `en`, `"?{1} {0}"` in
/// `zh-TW`). Writing `"/"` by hand would be right for `en` and wrong for most of the world.
pub fn resolve(locale: &icu::locale::Locale, unit: &str, width: UnitWidth) -> Option<UnitAffix> {
    let mut locale = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);

    // `meter-per-second-squared` is rejected by `IsWellFormedUnitIdentifier` long before this
    // point, so at most one `-per-` can appear.
    let (text, separator) = match unit.split_once("-per-") {
        Some((numerator, denominator)) => {
            // CLDR composes a `per` unit from the numerator's plural name and the
            // denominator's **singular** one: `"kilometers per hour"`, not `"… per hours"`.
            let (top, _) = simple_name(&locale, numerator, width, Plural::Other)?;
            let (bottom, _) = simple_name(&locale, denominator, width, Plural::One)?;
            let pattern = per_pattern(&locale, width)?;
            (
                pattern.replace("{0}", &top).replace("{1}", &bottom),
                String::new(),
            )
        }
        None => simple_name(&locale, unit, width, Plural::Other)?,
    };

    Some(UnitAffix {
        text,
        prefix: false,
        separator,
    })
}

/// The name of one sanctioned simple unit, at `width`, from whichever category holds it.
///
/// `icu`'s measure data is split by category, and a unit belongs to exactly one of them
/// (`meter` to length, `hour` to duration, `square-meter` to area...). The category is not
/// derivable from the identifier, so each marker is tried in turn; that is a handful of
/// failed lookups, not a per-number cost.
///
/// The second element is the separator CLDR writes between the number and the name.
fn simple_name(
    locale: &icu::locale::Locale,
    unit: &str,
    width: UnitWidth,
    plural: Plural,
) -> Option<(String, String)> {
    let attribute = format!("{}-{unit}", width.key());
    let attributes = DataMarkerAttributes::try_from_string(attribute).ok()?;
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attributes, &data_locale),
        ..Default::default()
    };
    split_unit_pattern(load_unit_name(request, plural, locale))
}

/// Which CLDR plural category a unit name is taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plural {
    /// `"hour"` — the form that follows `per`.
    One,
    /// `"hours"` — the form the number itself selects by default.
    Other,
}

/// Load a unit name pattern from the first category marker that has it.
fn load_unit_name(
    request: DataRequest,
    plural: Plural,
    locale: &icu::locale::Locale,
) -> Option<(String, String)> {
    let rules = icu::plurals::PluralRules::try_new_cardinal(
        icu::plurals::PluralRulesPreferences::from(&locale.id),
    )
    .ok();
    let operands = match plural {
        Plural::One => icu::plurals::PluralOperands::from(1u64),
        Plural::Other => icu::plurals::PluralOperands::from(2u64),
    };

    macro_rules! try_marker {
        ($($marker:ty),* $(,)?) => {
            $(
                if let Ok(response) =
                    <icu::experimental::provider::Baked as DataProvider<$marker>>::load(
                        &icu::experimental::provider::Baked,
                        request.clone(),
                    )
                {
                    let elements = response.payload.get();
                    let pattern = match &rules {
                        Some(rules) => elements.elements.get(operands.clone(), rules).1,
                        None => elements.elements.get_default().1,
                    };
                    use core::fmt::Write;
                    let mut rendered = String::new();
                    let _ = write!(rendered, "{}", pattern.interpolate(["@@N@@"]));
                    return Some((rendered, String::new()));
                }
            )*
        };
    }
    use icu::experimental::dimension::provider::units::categorized_display_names::*;
    try_marker!(
        UnitsNamesLengthCoreV1,
        UnitsNamesLengthExtendedV1,
        UnitsNamesAreaCoreV1,
        UnitsNamesAreaExtendedV1,
        UnitsNamesMassCoreV1,
        UnitsNamesMassExtendedV1,
        UnitsNamesVolumeCoreV1,
        UnitsNamesVolumeExtendedV1,
        UnitsNamesDurationCoreV1,
        UnitsNamesDurationExtendedV1,
    );
    None
}

/// Split an interpolated unit pattern into the name and the separator around the marker.
fn split_unit_pattern(rendered: Option<(String, String)>) -> Option<(String, String)> {
    let (rendered, _) = rendered?;
    let at = rendered.find("@@N@@")?;
    let before = &rendered[..at];
    let after = &rendered[at + "@@N@@".len()..];
    let affix = if after.trim().is_empty() && !before.trim().is_empty() {
        before
    } else {
        after
    };
    let chars: Vec<(usize, char)> = affix.char_indices().collect();
    let start = chars
        .iter()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(affix.len(), |(i, _)| *i);
    let end = chars
        .iter()
        .rev()
        .find(|(_, c)| !c.is_whitespace())
        .map_or(affix.len(), |(i, c)| i + c.len_utf8());
    Some((
        affix[start..end].to_string(),
        format!("{}{}", &affix[..start], &affix[end..]),
    ))
}

/// CLDR's `per` pattern for `locale` at `width`.
fn per_pattern(locale: &icu::locale::Locale, width: UnitWidth) -> Option<String> {
    let attributes = DataMarkerAttributes::try_from_string(width.key().to_string()).ok()?;
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attributes, &data_locale),
        ..Default::default()
    };
    let response = <icu::experimental::provider::Baked as DataProvider<
        icu::experimental::dimension::provider::units::essentials::UnitsEssentialsV1,
    >>::load(&icu::experimental::provider::Baked, request)
    .ok()?;
    Some(response.payload.get().per.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanctioned_simple_units_are_well_formed() {
        for unit in SANCTIONED_SIMPLE_UNITS {
            assert!(is_well_formed(unit), "{unit} should be well formed");
        }
    }

    #[test]
    fn per_combinations_of_sanctioned_units_are_well_formed() {
        assert!(is_well_formed("kilometer-per-hour"));
        assert!(is_well_formed("meter-per-second"));
        assert!(is_well_formed("liter-per-kilometer"));
    }

    #[test]
    fn unsanctioned_identifiers_are_rejected() {
        // `units-invalid.js` lists these; `icu` parses several of them, which is exactly why
        // the check is membership rather than grammar.
        for unit in [
            "acre-foot",
            "meter-per-second-squared",
            "liter-per-100kilometers",
            "part-per-million",
            "mile-per-gallon-imperial",
            "ampere",
            "volt",
            "watt",
            "",
            "meter-",
            "-meter",
            "meter-per-meter-per-meter",
        ] {
            assert!(!is_well_formed(unit), "{unit} should be rejected");
        }
    }
}
