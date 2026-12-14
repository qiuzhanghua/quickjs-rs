//! Field names that ICU4X will not hand back at the width ECMA-402 asked for.
//!
//! Two gaps, both measured against the compiled data:
//!
//! * **Flexible day periods.** `dayPeriod: "long"` is CLDR's `B` skeleton, which ICU4X 2.4
//!   resolves to the `a` skeleton — `{dayPeriod: "long"}` formats as `"AM"`, never as
//!   `"in the morning"`. The *names* are in the data ([`DayPeriodNamesV1`], attribute 3/4/5
//!   for abbreviated/narrow/wide) together with the rules that map an hour to one of them,
//!   so the value is taken from there and substituted into the `dayPeriod` part.
//! * **Weekday widths.** ICU4X has one alignment per skeleton: a `{weekday: "short",
//!   month: "long"}` request puts the whole skeleton in column alignment and widens the
//!   weekday to `"Samstag"` where ECMA-402 (and `german-weekday-no-year.js`) want `"Sa."`.
//!   [`weekday_name`] asks the name table for the width that was actually requested.
//!
//! # Why `en` needs a table of its own
//!
//! CLDR ships flexible day period *rules* for some languages only — `de` has them, `en`
//! does not: `DayPeriodNamesV1` for `en` is `["AM", "PM", "noon", "midnight"]` with no rules
//! string, while `de` carries five periods and their hour boundaries. `en`'s flexible names
//! are therefore hard-coded below, exactly as [`digits`](crate::intl::number::digits) hard-codes
//! the numbering systems ICU4X does not expose. They are what
//! `intl402/DateTimeFormat/prototype/{format,formatToParts}/dayPeriod-*-en.js` pins, and they
//! are the CLDR values for `en`, not an invention.

use icu::calendar::types::Weekday;
use icu::datetime::provider::names::{DayPeriodNamesV1, WeekdayNamesV1};
use icu_provider::prelude::*;

/// The flexible day period names for `tag` at `width`, one per hour of the day.
///
/// `width` is ECMA-402's spelling (`"narrow"`, `"short"`, `"long"`); `None` means this
/// locale has no flexible names at all, in which case the `a` values ICU4X produced stay.
#[must_use]
pub fn flexible_day_periods(tag: &str, width: &str) -> Option<[String; 24]> {
    let attribute = match width {
        "narrow" => "4",
        "short" => "3",
        _ => "5",
    };
    if let Some(payload) = load_day_periods(tag, attribute)
        && let Some(rules) = payload.get().day_period_rules()
    {
        let names = payload.get();
        // `names[4]` is the rules string followed by the *first* period's name; the rest of
        // the names follow it, in the order the rules' indices refer to.
        let (_, first) = names.names.get(4)?.split_at_checked(4)?;
        let mut out = std::array::from_fn(|_| String::new());
        for (hour, slot) in out.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let hour = icu::time::Hour::try_from(hour as u8).ok()?;
            let offset = rules.name_offset(hour);
            let name = if offset == 0 {
                first
            } else {
                names.names.get(4 + offset)?
            };
            *slot = name.to_string();
        }
        return Some(out);
    }
    // No rules in the data: only `en` is covered by the built-in table below.
    if language(tag) == "en" {
        return Some(std::array::from_fn(|hour| {
            en_flexible(hour, width).to_string()
        }));
    }
    None
}

/// `en`'s flexible day period for one hour, spelled as CLDR spells it.
///
/// `long` and `short` agree in `en`; `narrow` differs only at noon (`"n"`), which is why the
/// two share the body and just override the one case.
fn en_flexible(hour: usize, width: &str) -> &'static str {
    match hour {
        0..=11 => "in the morning",
        12 if width == "narrow" => "n",
        12 => "noon",
        13..=17 => "in the afternoon",
        18..=20 => "in the evening",
        _ => "at night",
    }
}

/// The name of `weekday` at `width` (`"narrow"`, `"short"`, `"long"`), or `None` when the
/// locale has no data for it.
#[must_use]
pub fn weekday_name(tag: &str, width: &str, weekday: Weekday) -> Option<String> {
    let attribute = match width {
        "narrow" => "4",
        "short" => "3",
        _ => "5",
    };
    let payload = load_weekdays(tag, attribute)?;
    let names = payload.get();
    let index = match weekday {
        Weekday::Sunday => 0,
        Weekday::Monday => 1,
        Weekday::Tuesday => 2,
        Weekday::Wednesday => 3,
        Weekday::Thursday => 4,
        Weekday::Friday => 5,
        Weekday::Saturday => 6,
    };
    names.names.get(index).map(ToString::to_string)
}

/// `tag`'s language subtag, for the built-in table's fallback.
fn language(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or(tag)
}

/// Load [`DayPeriodNamesV1`] for `attribute`, falling back from the full tag to its language.
fn load_day_periods(tag: &str, attribute: &str) -> Option<DataPayload<DayPeriodNamesV1>> {
    let attribute = DataMarkerAttributes::try_from_string(attribute.to_string()).ok()?;
    for candidate in [tag.to_string(), language(tag).to_string()] {
        let locale: icu::locale::Locale = candidate.parse().ok()?;
        let data_locale = DataLocale::from(locale.id);
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attribute, &data_locale),
            ..Default::default()
        };
        if let Ok(response) = icu::datetime::provider::Baked.load(request) {
            return Some(response.payload);
        }
    }
    None
}

/// Load [`WeekdayNamesV1`] for `attribute`, with the same tag-then-language fallback.
fn load_weekdays(tag: &str, attribute: &str) -> Option<DataPayload<WeekdayNamesV1>> {
    let attribute = DataMarkerAttributes::try_from_string(attribute.to_string()).ok()?;
    for candidate in [tag.to_string(), language(tag).to_string()] {
        let locale: icu::locale::Locale = candidate.parse().ok()?;
        let data_locale = DataLocale::from(locale.id);
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(&attribute, &data_locale),
            ..Default::default()
        };
        if let Ok(response) = icu::datetime::provider::Baked.load(request) {
            return Some(response.payload);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn en_falls_back_to_the_built_in_table() {
        let names = flexible_day_periods("en-US", "long").expect("en data");
        assert_eq!(names[0], "in the morning");
        assert_eq!(names[12], "noon");
        assert_eq!(names[13], "in the afternoon");
        assert_eq!(names[18], "in the evening");
        assert_eq!(names[23], "at night");
        let narrow = flexible_day_periods("en", "narrow").expect("en data");
        assert_eq!(narrow[12], "n");
    }

    #[test]
    fn de_comes_from_the_rules() {
        let names = flexible_day_periods("de", "long").expect("de rules");
        // `de`'s rules split the day into 5:00-10:00 `morgens`, 10:00-12:00 `vormittags`,
        // 12:00 `mittags`, 13:00-18:00 `nachmittags`, 18:00-5:00 `nachts`/`abends`.
        assert_eq!(names[13], "nachmittags");
        assert_eq!(names[23], "abends");
        assert_eq!(names[2], "nachts");
    }

    #[test]
    fn weekday_widths_come_from_the_name_table() {
        assert_eq!(
            weekday_name("de", "short", Weekday::Saturday).as_deref(),
            Some("Sa.")
        );
        assert_eq!(
            weekday_name("de", "long", Weekday::Saturday).as_deref(),
            Some("Samstag")
        );
        assert_eq!(
            weekday_name("de", "narrow", Weekday::Saturday).as_deref(),
            Some("S")
        );
    }
}
