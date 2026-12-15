//! `Intl.Locale-info` — the seven `getX` methods on `Intl.Locale.prototype`.
//!
//! Each is "ask CLDR what this locale's region prefers", and the interesting part is not the
//! lookup but **which region** is asked about: `rg` override first, then the region subtag,
//! then the region a subdivision (`sd`) belongs to, then Add Likely Subtags, then `001`. Every
//! test directory writes that list out in a comment, and `*-region-priority.js` walks it one
//! level at a time. ICU4X already implements exactly that order for data markers that carry
//! `LocaleFallbackPriority::Region`, which is why the lookups here go through
//! `icu::locale::LocalePreferences` (via each component's `Preferences` type) rather than
//! taking a region string apart by hand.
//!
//! # What ICU4X 2.4 has, and what it does not
//!
//! | getter | data | state |
//! |---|---|---|
//! | `getWeekInfo` | `calendar/week/v1` | first weekday + weekend, both fields |
//! | `getTextInfo` | `locale/script_direction/v1` | direction, per script |
//! | `getHourCycles` | the locale's own time pattern | the resolved cycle |
//! | `getNumberingSystems` | `decimal/symbols/v1` | the locale's default system |
//! | `getCalendars` | `calendar/preferred/v1` | **only the default** — CLDR's list per region is not shipped |
//! | `getCollations` | `collator` tailorings | **only what this build has data for** |
//! | `getTimeZones` | — | **nothing**: no CLDR/IANA region→zone table is in ICU4X |
//!
//! The three partial ones return a **shorter list than CLDR would**, never a wrong one:
//! `getCalendars` answers one entry (the preferred calendar), `getCollations` answers the
//! collations `Intl.Collator` can actually resolve for that locale, and `getTimeZones`
//! answers `undefined` — which is what the spec itself says when there is no data.
//! That is the same trade the crate already makes for `NumberFormat`'s
//! `currencyDisplay: "name"`; the cost is documented in `docs/m14-plan.md`.

use icu::calendar::week::{WeekInformation, WeekPreferences};
use icu::locale::LocaleDirectionality;

use super::collator::{AVAILABLE_COLLATION_TYPES, has_collation_data};
use super::locale::LocaleId;

/// `getWeekInfo`: the first day of the week and the weekend days.
///
/// Both are numbered the way ECMA-402 numbers them — 1 = Monday … 7 = Sunday — which is also
/// [`icu::calendar::types::Weekday`]'s own numbering, so no table sits between the two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekInfo {
    /// `[[FirstDay]]`, 1–7.
    pub first_day: u8,
    /// `[[Weekend]]`, ascending.
    pub weekend: Vec<u8>,
}

/// `WeekInfoOfLocale` — `new Intl.Locale("en-US").getWeekInfo()`.
///
/// `None` when the tag has no week data at all; the caller answers `undefined`.
#[must_use]
pub fn week_info(tag: &str) -> Option<WeekInfo> {
    let locale = tag.parse::<icu::locale::Locale>().ok()?;
    // `WeekPreferences` carries the `-u-fw-` keyword (`firstDay-by-id.js` and
    // `firstDay-by-option.js` both pin that the keyword wins over the region's own answer).
    let info = WeekInformation::try_new(WeekPreferences::from(&locale)).ok()?;
    let mut weekend: Vec<u8> = info.weekend().map(|day| day as u8).collect();
    // `output-object-keys.js` asserts the array is sorted; ICU4X yields it in week order,
    // which starts at the locale's first day and is therefore a rotation of ascending order.
    weekend.sort_unstable();
    Some(WeekInfo {
        first_day: info.first_weekday as u8,
        weekend,
    })
}

/// `TextInfoOfLocale` — the writing direction of the locale's script.
///
/// `None` is the `direction: undefined` case: an unknown script (`Zzzz`, `Zyyy`, `Zinh`,
/// `Brai`), an unregistered or private-use one (`Aaaa`, `Qaaq`, `True`), or a language with
/// no likely subtags to borrow a script from (`abcdefgh`).
#[must_use]
pub fn text_direction(tag: &str) -> Option<&'static str> {
    let id = tag.parse::<LocaleId>().ok()?;
    // The script subtag when there is one, else what Add Likely Subtags would supply:
    // `pa-PK` maximizes to `pa-Arab-PK` and must answer `rtl`, `pa` to `pa-Guru-IN` (`ltr`).
    let script = match id.script() {
        Some(script) => script.to_string(),
        None => id.maximized().script().map(str::to_string)?,
    };
    let script = icu::locale::subtags::Script::try_from_str(&script).ok()?;
    let langid = icu::locale::LanguageIdentifier::from(Some(script));
    let direction = LocaleDirectionality::new_common().get(&langid)?;
    Some(match direction {
        icu::locale::Direction::LeftToRight => "ltr",
        _ => "rtl",
    })
}

/// `CalendarsOfLocale` — the locale's calendar preference list.
///
/// ICU4X 2.4 ships only the *first* entry of CLDR's `calendarPreferenceData` per region
/// (`calendar/preferred/v1`), so this answers a one-element list. That is the whole answer
/// for every region whose preference list is one entry long and a prefix of it otherwise;
/// `getCalendars/region-priority.js` is the one test that needs a second entry to tell two
/// regions apart, and it is where that shows.
#[must_use]
#[allow(deprecated)] // `resolved_algorithm` is the only public accessor for the preference data
pub fn calendars(locale: &LocaleId) -> Vec<String> {
    // The region that decides is [`data_region`]'s, not the tag's: `th` maximizes to `th-TH`
    // (Buddhist) and `en-u-sd-th10` names the subdivision `th10`, whose region is TH. Both
    // are `getCalendars/*-region.js` cases.
    let Some(region) = data_region(locale) else {
        return vec!["gregory".to_string()];
    };
    let mut plain = format!("{}-{region}", locale.language());
    // `-u-ca-` still wins: `resolved_algorithm` reads it off the keyword.
    if let Some((_, value)) = locale.keywords().iter().find(|(key, _)| key == "ca")
        && !value.is_empty()
    {
        plain.push_str("-u-ca-");
        plain.push_str(value);
    }
    let Ok(parsed) = plain.parse::<icu::locale::Locale>() else {
        return vec!["gregory".to_string()];
    };
    let preferences = icu::calendar::preferences::CalendarPreferences::from(&parsed);
    let algorithm = preferences.resolved_algorithm();
    let name = match icu::calendar::AnyCalendarKind::try_from(algorithm) {
        Ok(kind) => super::datetime::calendar::calendar_name(kind).to_string(),
        Err(()) => "islamic".to_string(),
    };
    vec![name]
}

/// `CollationsOfLocale` — a `-u-co-` value wins outright, otherwise what `Collator` supports.
///
/// The keyword branch is `getCollations`' own rule: `collation-keyword.js` asserts
/// `en-u-co-phonebk` answers `["phonebk"]` *only*, and `preferred-from-unicode-extension.js`
/// walks every valid and invalid `co` value through it — an invalid one is echoed too,
/// because `Intl.Locale` keeps it and `getCollations` reports what the locale says.
/// A valueless or `-true` keyword is the empty string (`preferred-from-unicode-extension-true-empty.js`).
#[must_use]
pub fn collations(locale: &LocaleId) -> Vec<String> {
    if let Some((_, value)) = locale.keywords().iter().find(|(key, _)| key == "co") {
        return vec![value.clone()];
    }
    let base = locale.base_name();
    let mut list: Vec<String> = AVAILABLE_COLLATION_TYPES
        .iter()
        .filter(|name| has_collation_data(base, name))
        .map(|name| (*name).to_string())
        .collect();
    if list.is_empty() {
        // CLDR's root collations, minus `standard`/`search`: `und-language.js` requires
        // `und`, `und-Latn-US` and the private-use languages to answer exactly these two.
        list = vec!["emoji".to_string(), "eor".to_string()];
    }
    list.sort();
    list
}

/// `HourCyclesOfLocale` — the `-u-hc-` keyword when present, else the locale's own clock.
///
/// The cycle comes from [`super::datetime::format::locale_hour_cycle`], the same function
/// `DateTimeFormat`'s `resolvedOptions().hourCycle` reads, so the two cannot report
/// different clocks for the same locale. What differs from that function is the *region* it
/// is asked about: the tag's own region is not always the one that decides (see
/// [`data_region`]), and CLDR's `001` entry is the world's 24-hour clock rather than any
/// language's pattern.
#[must_use]
pub fn hour_cycles(locale: &LocaleId) -> Vec<String> {
    if let Some((_, value)) = locale.keywords().iter().find(|(key, _)| key == "hc")
        && matches!(value.as_str(), "h11" | "h12" | "h23" | "h24")
    {
        return vec![value.clone()];
    }
    let tag = match data_region(locale).as_deref() {
        // `001` is CLDR's world entry, and it is 24-hour. Asking for `hi-001` instead would
        // answer `hi`'s 12-hour pattern: ICU4X's time patterns fall back by *language*, so
        // the region never gets a word in once the language has data. `und-001` is the
        // pattern that actually describes the region. That is what
        // `getHourCycles/likely-subtags-region.js` compares `hi` against.
        None | Some("001") => "und-001".to_string(),
        Some(region) => format!("{}-{region}", locale.language()),
    };
    vec![super::datetime::format::locale_hour_cycle(&tag, None)]
}

/// The region a data lookup must use, in ECMA-402's five-level priority order.
///
/// `rg` override, then the region subtag, then the region a subdivision (`sd`) belongs to —
/// all three through ICU4X's [`LocalePreferences`](icu::locale::preferences::LocalePreferences) — and
/// finally Add Likely Subtags. `getHourCycles/region-priority.js` walks the list one level at
/// a time, and each level has to reach a *different* answer for the test to be conclusive.
fn data_region(locale: &LocaleId) -> Option<String> {
    if let Ok(parsed) = locale.as_str().parse::<icu::locale::Locale>() {
        let preferences = icu::locale::preferences::LocalePreferences::from(&parsed);
        let data_locale = preferences.to_data_locale_region_priority();
        if let Some(region) = data_locale.region {
            return Some(region.to_string());
        }
    }
    locale.maximized().region().map(str::to_string)
}

/// `NumberingSystemsOfLocale` — the `-u-nu-` keyword when present, else the locale's default.
///
/// `output-array.js` asserts `new Intl.Locale("en").getNumberingSystems()` has **exactly one**
/// element, which is the single default; `unsupported-defaults-to-latn.js` pins `und`/`tlh`/
/// `qfz` to `["latn"]`. The default comes from the decimal symbols data, so it is the same
/// system `NumberFormat` would use.
#[must_use]
pub fn numbering_systems(locale: &LocaleId) -> Vec<String> {
    if let Some((_, value)) = locale.keywords().iter().find(|(key, _)| key == "nu") {
        return vec![value.clone()];
    }
    vec![
        super::number::symbols_for_tag(locale.as_str(), None)
            .numbering_system
            .to_ascii_lowercase(),
    ]
}

/// `TimeZonesOfLocale` — always `None`: this build has no region→zone table.
///
/// CLDR keeps that mapping in `supplemental/timezoneData`, and ICU4X 2.4 does not export it
/// (`icu_time` has zone *names* and *offsets*, keyed by zone, never by region). Generating a
/// copy would be the CLDR-subset table `docs/m14-plan.md` §6 rules out, so the method answers
/// `undefined` — which is what ECMA-402 says when there is no data — and
/// `getTimeZones/output-array.js` stays on the failure list.
#[must_use]
pub fn time_zones(_locale: &LocaleId) -> Option<Vec<String>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn week_info_matches_the_locale_data() {
        let en = week_info("en-US").expect("en-US");
        assert_eq!(en.first_day, 7, "en-US starts the week on Sunday");
        assert_eq!(en.weekend, vec![6, 7]);
        let de = week_info("de-DE").expect("de-DE");
        assert_eq!(de.first_day, 1, "de-DE starts the week on Monday");
        let fw = week_info("en-u-fw-mon").expect("en-u-fw-mon");
        assert_eq!(fw.first_day, 1, "-u-fw- wins over the region");
    }

    #[test]
    fn text_direction_follows_the_script() {
        assert_eq!(text_direction("en"), Some("ltr"));
        assert_eq!(text_direction("ar"), Some("rtl"));
        assert_eq!(text_direction("abcdefgh-Latn"), Some("ltr"));
        assert_eq!(text_direction("abcdefgh-Arab"), Some("rtl"));
        assert_eq!(text_direction("abcdefgh-Zzzz"), None);
        assert_eq!(
            text_direction("pa-PK"),
            Some("rtl"),
            "maximizes to pa-Arab-PK"
        );
    }

    #[test]
    fn hour_cycles_come_from_the_locale_data() {
        assert_eq!(hour_cycles(&"en-US".parse().expect("tag")), vec!["h12"]);
        assert_eq!(hour_cycles(&"en-GB".parse().expect("tag")), vec!["h23"]);
    }
}
