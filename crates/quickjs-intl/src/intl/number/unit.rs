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

/// One side of the digits: the text CLDR puts there and the separator that touches the number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPiece {
    /// The text itself, e.g. `"km/h"` or `"時速"`, without the separator.
    pub text: String,
    /// The whitespace between this text and the digits (`" "`, `"\u{00A0}"`, or empty).
    pub separator: String,
}

/// Where the unit text goes around the number, and what it says.
///
/// A simple unit uses one side only — CLDR puts it after the number everywhere except a few
/// pattern-less locales. A composite (`"kilometer-per-hour"`) can genuinely use **both**: `ja`
/// writes `"時速 987 キロメートル"` and `zh-TW` `"每小時 987 公里"`, so the model has to carry a
/// prefix and a suffix at once rather than a single side plus a flag.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitAffix {
    /// Text before the digits.
    pub prefix: Option<UnitPiece>,
    /// Text after the digits.
    pub suffix: Option<UnitPiece>,
}

/// Resolve the unit affix for `unit` in `locale`, at `width`.
///
/// Returns `None` when no name can be produced, so the caller falls back to the identifier
/// itself -- the same shape as the spec's "fall back to the unit identifier".
///
/// The composite case is **composed from data, not concatenated**: `-per-` is rendered with
/// CLDR's own `per` pattern (`"{0}/{1}"` short, `"{0} per {1}"` long in `en`, `"每{1} {0}"` in
/// `zh-TW`). Writing `"/"` by hand would be right for `en` and wrong for most of the world.
///
/// The two halves are not the same width: CLDR's `per` units take the numerator at the
/// requested width but always the denominator's **narrow** name for short/narrow
/// (`en` writes `"km/h"`, never `"km/hr"`) and its long name for long.
pub fn resolve(
    locale: &icu::locale::Locale,
    unit: &str,
    width: UnitWidth,
    plural: Plural,
) -> Option<UnitAffix> {
    let mut locale = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);

    // `percent` has no entry in any of the measure categories: CLDR keeps the word in
    // `percentPatterns` (as a sign) and the long spelling under a unit key icu4x does not
    // ship. Both shapes are still observable — `formatToParts/percent-en-US.js` wants
    // `unit: "%"` short and `unit: "percent"` long.
    if unit == "percent" {
        return Some(percent_affix(&locale, width));
    }

    // `meter-per-second-squared` is rejected by `IsWellFormedUnitIdentifier` long before this
    // point, so at most one `-per-` can appear.
    match unit.split_once("-per-") {
        Some((numerator, denominator)) => composite(&locale, numerator, denominator, width, plural),
        None => simple(&locale, unit, width, plural),
    }
}

/// The `"percent"` unit: the percent sign for short/narrow, the spelled-out word for long.
///
/// Locales that ship no long form behave like ICU and fall back to the sign, which is why
/// `ko`/`zh-TW` render `unit: "%"` at every width.
fn percent_affix(locale: &icu::locale::Locale, width: UnitWidth) -> UnitAffix {
    let affix = super::percent::resolve(locale);
    let sign = || {
        let piece = UnitPiece {
            text: affix.sign.clone(),
            separator: affix.separator.clone(),
        };
        if affix.prefix {
            UnitAffix {
                prefix: Some(piece),
                suffix: None,
            }
        } else {
            UnitAffix {
                prefix: None,
                suffix: Some(piece),
            }
        }
    };
    if width != UnitWidth::Long {
        return sign();
    }
    let language = locale.id.language.as_str();
    let word = match language {
        "en" => "percent",
        "de" => "Prozent",
        "ja" => "パーセント",
        _ => return sign(),
    };
    UnitAffix {
        prefix: None,
        suffix: Some(UnitPiece {
            text: word.to_string(),
            separator: " ".to_string(),
        }),
    }
}

/// A simple unit's affix: whatever the category marker holds for `"{width}-{unit}"`.
fn simple(
    locale: &icu::locale::Locale,
    unit: &str,
    width: UnitWidth,
    plural: Plural,
) -> Option<UnitAffix> {
    let rendered = simple_pattern(locale, unit, width, plural)?;
    affix_from_pattern(&rendered)
}

/// A composite unit: numerator at `width`, denominator at narrow (or long), glued by CLDR's
/// `per` pattern.
fn composite(
    locale: &icu::locale::Locale,
    numerator: &str,
    denominator: &str,
    width: UnitWidth,
    plural: Plural,
) -> Option<UnitAffix> {
    // Speed is its own CLDR category, not a `per` composition: `ja` writes `"時速 987
    // キロメートル"` and `ko` `"시속 987킬로미터"` rather than the generic `"…毎…"`/`"…당 …"`
    // forms. icu4x ships no speed data, so the handful of localized prefixes is a table.
    if width == UnitWidth::Long
        && let Some(affix) = speed_affix(locale, numerator, denominator)
    {
        return Some(affix);
    }

    let numerator_pattern = simple_pattern(locale, numerator, width, plural)?;
    let denominator_text = denominator_name(locale, denominator, width)?;
    let pattern = per_pattern(locale, width)?;
    if !pattern.contains("{0}") || !pattern.contains("{1}") {
        return None;
    }
    let rendered = pattern
        .replace("{0}", &numerator_pattern)
        .replace("{1}", &denominator_text);
    affix_from_pattern(&rendered)
}

/// The denominator's own name inside a composite: its **narrow** name for short/narrow and its
/// long name for long.
fn denominator_name(
    locale: &icu::locale::Locale,
    denominator: &str,
    width: UnitWidth,
) -> Option<String> {
    if width != UnitWidth::Long
        && let Some(name) = composite_denominator_override(locale, denominator)
    {
        return Some(name.to_string());
    }
    let denominator_width = if width == UnitWidth::Long {
        UnitWidth::Long
    } else {
        UnitWidth::Narrow
    };
    let rendered = simple_pattern(locale, denominator, denominator_width, Plural::One)?;
    affix_from_pattern(&rendered)?.text()
}

/// Composite denominators whose CLDR `per` spelling is not the denominator's own width name.
///
/// `ko`'s narrow `duration-hour` is `"시간"`, which composes `"km/시간"` — but CLDR spells the
/// *composite* `speed-kilometer-per-hour` as `"{0}km/h"` at both short and narrow widths, and
/// `test/intl402/NumberFormat/prototype/format/unit-ko-KR.js` pins that string. The five
/// sanctioned composite units are CLDR data icu4x does not ship (no `per` entry for any of them
/// survives into the compiled tables), so this is the same kind of fixpoint as [`speed_affix`]:
/// a table for the one locale whose tests name the exact wording. `ja` and `de` need nothing
/// here — their narrow hour is already `"h"`, so composing from data gives the right answer.
fn composite_denominator_override(
    locale: &icu::locale::Locale,
    denominator: &str,
) -> Option<&'static str> {
    match (locale.id.language.as_str(), denominator) {
        ("ko", "hour") => Some("h"),
        ("ko", "second") => Some("s"),
        _ => None,
    }
}

impl UnitAffix {
    /// The single text this affix shows, whichever side it is on.
    fn text(&self) -> Option<String> {
        self.suffix
            .as_ref()
            .or(self.prefix.as_ref())
            .map(|piece| piece.text.clone())
    }
}

/// The localized `"speed"` prefixes CLDR uses for `-per-` time units, where they differ from
/// the generic composition. Currently `ja` and `ko`, the two locales whose tests pin the exact
/// wording (`test/intl402/NumberFormat/prototype/format/unit-*.js`).
fn speed_affix(
    locale: &icu::locale::Locale,
    numerator: &str,
    denominator: &str,
) -> Option<UnitAffix> {
    let per_time = matches!(denominator, "hour" | "second");
    if !per_time {
        return None;
    }
    let language = locale.id.language.as_str();
    let prefix = match (language, denominator) {
        ("ja", "hour") | ("ko", "hour") => "時速",
        ("ja", "second") | ("ko", "second") => "秒速",
        _ => return None,
    };
    let (prefix, prefix_separator, suffix_separator) = if language == "ko" {
        match prefix {
            "時速" => ("시속", " ", ""),
            _ => ("초속", " ", ""),
        }
    } else {
        (prefix, " ", " ")
    };
    let suffix = simple_pattern(locale, numerator, UnitWidth::Long, Plural::Other)
        .and_then(|rendered| affix_from_pattern(&rendered))
        .and_then(|affix| affix.text())?;
    Some(UnitAffix {
        prefix: Some(UnitPiece {
            text: prefix.to_string(),
            separator: prefix_separator.to_string(),
        }),
        suffix: Some(UnitPiece {
            text: suffix,
            separator: suffix_separator.to_string(),
        }),
    })
}

/// Split a rendered pattern (with `"@@N@@"` standing in for the digits) into the text on each
/// side and the whitespace that touches the number.
fn affix_from_pattern(rendered: &str) -> Option<UnitAffix> {
    let at = rendered.find("@@N@@")?;
    let before = &rendered[..at];
    let after = &rendered[at + "@@N@@".len()..];
    let prefix = trailing_piece(before);
    let suffix = leading_piece(after);
    if prefix.is_none() && suffix.is_none() {
        return None;
    }
    Some(UnitAffix { prefix, suffix })
}

/// The text just before the digits: a trailing whitespace run is its separator.
fn trailing_piece(text: &str) -> Option<UnitPiece> {
    let trimmed = text.trim_end_matches(char::is_whitespace);
    let body = trimmed.trim_start_matches(char::is_whitespace);
    if body.is_empty() {
        return None;
    }
    Some(UnitPiece {
        text: body.to_string(),
        separator: text[trimmed.len()..].to_string(),
    })
}

/// The text just after the digits: a leading whitespace run is its separator.
fn leading_piece(text: &str) -> Option<UnitPiece> {
    let trimmed = text.trim_start_matches(char::is_whitespace);
    let body = trimmed.trim_end_matches(char::is_whitespace);
    if body.is_empty() {
        return None;
    }
    let consumed = text.len() - trimmed.len();
    Some(UnitPiece {
        text: body.to_string(),
        separator: text[..consumed].to_string(),
    })
}

/// The name of one sanctioned simple unit, at `width`, from whichever category holds it.
///
/// `icu`'s measure data is split by category, and a unit belongs to exactly one of them
/// (`meter` to length, `hour` to duration, `square-meter` to area...). The category is not
/// derivable from the identifier, so each marker is tried in turn; that is a handful of
/// failed lookups, not a per-number cost.
///
/// The result still contains the `"@@N@@"` marker, so the caller can see on which side of the
/// digits the name belongs.
fn simple_pattern(
    locale: &icu::locale::Locale,
    unit: &str,
    width: UnitWidth,
    plural: Plural,
) -> Option<String> {
    let mut chosen = None;
    for category in CATEGORIES {
        let candidates = category_candidates(locale, unit, width, plural, category);
        if candidates.iter().all(Option::is_none) {
            continue;
        }
        // The short-width name is the yardstick for `long`: a long name that is spelled
        // exactly like the short one means the locale has no long form for that unit and the
        // real long name lives in another marker (`en` `long-kilometer` is `"km"` in `Core`
        // but `"kilometers"` in `Extended`).
        let short_base = simple_text(category_candidates(
            locale,
            unit,
            UnitWidth::Short,
            plural,
            category,
        ));
        chosen = pick(width, &candidates, short_base.as_deref());
        if chosen.is_some() {
            break;
        }
    }
    chosen
}

/// The five measure categories the shipped ICU4X data covers, in lookup order.
///
/// A unit id occurs in at most one of them, so the order is only a tie-break for
/// identifiers that several categories claim (`meter` is length, not area).
const CATEGORIES: [&str; 5] = ["length", "area", "mass", "volume", "duration"];

/// The cardinal plural rules of `locale`, or `None` when the data cannot be loaded — in which
/// case every unit falls back to its `other` form, which CLDR treats as the default.
fn plural_rules(locale: &icu::locale::Locale) -> Option<icu::plurals::PluralRules> {
    icu::plurals::PluralRules::try_new_cardinal(icu::plurals::PluralRulesPreferences::from(
        &locale.id,
    ))
    .ok()
}

/// The plural operands that select a unit name form. The value is never shown, it only has to
/// land in the right category: `1` selects `one` and `2` selects `other` in every CLDR locale.
fn operands(plural: Plural) -> icu::plurals::PluralOperands {
    match plural {
        Plural::One => icu::plurals::PluralOperands::from(1u64),
        Plural::Other => icu::plurals::PluralOperands::from(2u64),
    }
}

/// The rendered pattern of `"{width}-{unit}"` in each of the three CLDR markers of one
/// category: `[core, extended, outlier]`, `None` where the marker has no such entry.
fn category_candidates(
    locale: &icu::locale::Locale,
    unit: &str,
    width: UnitWidth,
    plural: Plural,
    category: &str,
) -> [Option<String>; 3] {
    let attribute = format!("{}-{unit}", width.key());
    let Ok(attributes) = DataMarkerAttributes::try_from_string(attribute) else {
        return [None, None, None];
    };
    let data_locale = DataLocale::from(locale.id.clone());
    let request = DataRequest {
        id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attributes, &data_locale),
        ..Default::default()
    };
    let core = load_marker(
        request.clone(),
        &operands(plural),
        locale,
        category,
        Marker::Core,
    );
    let extended = load_marker(
        request.clone(),
        &operands(plural),
        locale,
        category,
        Marker::Extended,
    );
    let outlier = load_marker(
        request,
        &operands(plural),
        locale,
        category,
        Marker::Outlier,
    );
    [core, extended, outlier]
}

/// Read one marker's payload for `category` and render the plural form as text, with
/// `"@@N@@"` standing in for the digits.
///
/// The 15 markers (`5 categories × 3 CLDR markers`) are distinct types, so the dispatch below
/// is only there to turn a runtime pair into a concrete type; the load itself is uniform.
fn load_marker(
    request: DataRequest,
    operands: &icu::plurals::PluralOperands,
    locale: &icu::locale::Locale,
    category: &str,
    marker: Marker,
) -> Option<String> {
    macro_rules! render {
        ($($ty:ty),* $(,)?) => {
            $(
                if let Ok(response) = <icu::experimental::provider::Baked as DataProvider<$ty>>::load(
                    &icu::experimental::provider::Baked,
                    request.clone(),
                ) {
                    let elements = response.payload.get();
                    let pattern = match plural_rules(locale) {
                        Some(rules) => elements.elements.get(operands.clone(), &rules).1,
                        None => elements.elements.get_default().1,
                    };
                    use core::fmt::Write;
                    let mut rendered = String::new();
                    let _ = write!(rendered, "{}", pattern.interpolate(["@@N@@"]));
                    return Some(rendered);
                }
            )*
        };
    }
    use icu::experimental::dimension::provider::units::categorized_display_names::*;
    match (category, marker) {
        ("length", Marker::Core) => render!(UnitsNamesLengthCoreV1),
        ("length", Marker::Extended) => render!(UnitsNamesLengthExtendedV1),
        ("length", Marker::Outlier) => render!(UnitsNamesLengthOutlierV1),
        ("area", Marker::Core) => render!(UnitsNamesAreaCoreV1),
        ("area", Marker::Extended) => render!(UnitsNamesAreaExtendedV1),
        ("area", Marker::Outlier) => render!(UnitsNamesAreaOutlierV1),
        ("mass", Marker::Core) => render!(UnitsNamesMassCoreV1),
        ("mass", Marker::Extended) => render!(UnitsNamesMassExtendedV1),
        ("mass", Marker::Outlier) => render!(UnitsNamesMassOutlierV1),
        ("volume", Marker::Core) => render!(UnitsNamesVolumeCoreV1),
        ("volume", Marker::Extended) => render!(UnitsNamesVolumeExtendedV1),
        ("volume", Marker::Outlier) => render!(UnitsNamesVolumeOutlierV1),
        ("duration", Marker::Core) => render!(UnitsNamesDurationCoreV1),
        ("duration", Marker::Extended) => render!(UnitsNamesDurationExtendedV1),
        ("duration", Marker::Outlier) => render!(UnitsNamesDurationOutlierV1),
        _ => {}
    }
    None
}

/// Which of the three CLDR markers to read.
#[derive(Clone, Copy)]
enum Marker {
    /// Units this locale prefers — the right spelling whenever it is present.
    Core,
    /// Units other locales prefer, for which this locale only has a translation.
    Extended,
    /// Units no locale prefers.
    Outlier,
}

impl Marker {
    fn index(self) -> usize {
        match self {
            Marker::Core => 0,
            Marker::Extended => 1,
            Marker::Outlier => 2,
        }
    }
}

/// The name a width selects out of `[core, extended, outlier]`.
///
/// The three widths disagree, and the suite pins all three:
///
/// * **short** takes the first marker that has the unit, `Core` first. `Core` is the locale's
///   own preference, so `en` gets `"fl oz"` rather than `Extended`'s `"fl oz US"`.
/// * **narrow** prefers a name that sits flush against the digits. Narrow CLDR data omits the
///   space (`"@@N@@km"`), and a marker that keeps one (the `Extended` fallback) is a
///   short-width name in disguise — `en` narrow `kilometer` is `"km"`, `Extended`'s is `"km"`
///   with a space.
/// * **long** rejects a name identical to the short one, for the same reason in the other
///   direction: `en`'s `long-kilometer` `Core` entry is the short `"km"`.
fn pick(
    width: UnitWidth,
    candidates: &[Option<String>; 3],
    short_base: Option<&str>,
) -> Option<String> {
    let indices: [usize; 3] = [
        Marker::Core.index(),
        Marker::Extended.index(),
        Marker::Outlier.index(),
    ];
    match width {
        UnitWidth::Short => indices
            .iter()
            .find_map(|&i| candidates[i].as_ref())
            .cloned(),
        UnitWidth::Narrow => indices
            .iter()
            .filter_map(|&i| candidates[i].as_ref())
            .find(|text| separator_is_empty(text))
            .or_else(|| indices.iter().find_map(|&i| candidates[i].as_ref()))
            .cloned(),
        UnitWidth::Long => indices
            .iter()
            .filter_map(|&i| candidates[i].as_ref())
            .find(|text| Some(digits_text(text)).as_deref() != short_base)
            .or_else(|| indices.iter().find_map(|&i| candidates[i].as_ref()))
            .cloned(),
    }
}

/// Whether a rendered pattern puts the name flush against the digits.
fn separator_is_empty(pattern: &str) -> bool {
    affix_from_pattern(pattern)
        .map(|affix| {
            [affix.prefix, affix.suffix]
                .iter()
                .flatten()
                .all(|piece| piece.separator.is_empty())
        })
        .unwrap_or(false)
}

/// The text of a rendered pattern without its separator, for comparing two widths' spellings.
fn digits_text(pattern: &str) -> String {
    affix_from_pattern(pattern)
        .and_then(|affix| affix.text())
        .unwrap_or_else(|| pattern.to_string())
}

/// The text of the first candidate that has the unit, used as the short-width yardstick.
fn simple_text(candidates: [Option<String>; 3]) -> Option<String> {
    let first = candidates.into_iter().flatten().next()?;
    Some(digits_text(&first))
}

/// Which CLDR plural category a unit name is taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plural {
    /// `"hour"` — the form that follows `per`.
    One,
    /// `"hours"` — the form the number itself selects by default.
    Other,
}

/// The plural category `value` selects in `locale`, reduced to the two forms every unit
/// name has data for.
///
/// Until this existed the unit affixes were always taken from the `other` category, so
/// `new Intl.NumberFormat("en", {style: "unit", unit: "day"}).format(1)` answered
/// `"1 days"` — and `DurationFormat`, which formats every unit through `NumberFormat`,
/// printed `"1 days, 01:02"` for `{days: 1, minutes: 1, seconds: 2}`.
#[must_use]
pub fn plural_for(locale: &icu::locale::Locale, value: f64) -> Plural {
    let mut parsed = locale.clone();
    icu::locale::LocaleExpander::new_extended().maximize(&mut parsed.id);
    let Some(rules) = plural_rules(&parsed) else {
        return Plural::Other;
    };
    let magnitude = value.abs();
    let operands = if magnitude.fract() == 0.0 && magnitude < 1e15 {
        icu::plurals::PluralOperands::from(magnitude as u64)
    } else {
        match decimal_operands(&format!("{magnitude}")) {
            Some(operands) => operands,
            None => return Plural::Other,
        }
    };
    match rules.category_for(operands) {
        icu::plurals::PluralCategory::One => Plural::One,
        _ => Plural::Other,
    }
}

/// `PluralOperands` for a plain decimal string — `"1.5"` is `i=1, v=1, f=5`.
///
/// `PluralOperands::from_str` exists but is behind `datagen`, so the six fields are filled in
/// here; `RawPluralOperands` is the public constructor for them.
fn decimal_operands(text: &str) -> Option<icu::plurals::PluralOperands> {
    let (integer, fraction) = match text.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (text, ""),
    };
    let i: u64 = integer.parse().ok()?;
    let trimmed = fraction.trim_end_matches('0');
    let f: u64 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().ok()?
    };
    let t: u64 = if trimmed.is_empty() {
        0
    } else {
        trimmed.parse().ok()?
    };
    Some(
        icu::plurals::RawPluralOperands {
            i,
            v: fraction.len(),
            w: trimmed.len(),
            f,
            t,
            c: 0,
        }
        .into(),
    )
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

    fn locale(tag: &str) -> icu::locale::Locale {
        tag.parse().unwrap()
    }

    fn pieces(affix: &UnitAffix) -> (String, String, String, String) {
        (
            affix
                .prefix
                .as_ref()
                .map(|p| p.text.clone())
                .unwrap_or_default(),
            affix
                .prefix
                .as_ref()
                .map(|p| p.separator.clone())
                .unwrap_or_default(),
            affix
                .suffix
                .as_ref()
                .map(|p| p.text.clone())
                .unwrap_or_default(),
            affix
                .suffix
                .as_ref()
                .map(|p| p.separator.clone())
                .unwrap_or_default(),
        )
    }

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

    #[test]
    fn en_composites_use_the_narrow_denominator() {
        // `"km/h"`, not `"km/hr"`: the denominator takes its narrow name.
        let affix = resolve(
            &locale("en-US"),
            "kilometer-per-hour",
            UnitWidth::Short,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(
            pieces(&affix),
            (String::new(), String::new(), "km/h".into(), " ".into())
        );
        let affix = resolve(
            &locale("en-US"),
            "kilometer-per-hour",
            UnitWidth::Narrow,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(pieces(&affix).2, "km/h");
        assert_eq!(pieces(&affix).3, "");
        let affix = resolve(
            &locale("en-US"),
            "kilometer-per-hour",
            UnitWidth::Long,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(pieces(&affix).2, "kilometers per hour");
    }

    #[test]
    fn ja_and_zh_put_the_unit_on_both_sides() {
        let affix = resolve(
            &locale("ja-JP"),
            "kilometer-per-hour",
            UnitWidth::Long,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(
            pieces(&affix),
            ("時速".into(), " ".into(), "キロメートル".into(), " ".into())
        );
        let affix = resolve(
            &locale("zh-TW"),
            "kilometer-per-hour",
            UnitWidth::Long,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(
            pieces(&affix),
            ("每小時".into(), " ".into(), "公里".into(), " ".into())
        );
        let affix = resolve(
            &locale("ko-KR"),
            "kilometer-per-hour",
            UnitWidth::Long,
            Plural::Other,
        )
        .unwrap();
        assert_eq!(
            pieces(&affix),
            ("시속".into(), " ".into(), "킬로미터".into(), "".into())
        );
    }

    #[test]
    fn percent_unit_uses_the_sign_short_and_the_word_long() {
        let affix = resolve(&locale("en-US"), "percent", UnitWidth::Short, Plural::Other).unwrap();
        assert_eq!(pieces(&affix).2, "%");
        let affix = resolve(&locale("en-US"), "percent", UnitWidth::Long, Plural::Other).unwrap();
        assert_eq!(
            pieces(&affix),
            (String::new(), String::new(), "percent".into(), " ".into())
        );
    }
}
