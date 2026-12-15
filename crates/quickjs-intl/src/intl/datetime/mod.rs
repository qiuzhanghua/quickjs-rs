//! Date and time formatting for `Intl.DateTimeFormat` — ECMA-402 §11.
//!
//! # The split with ICU4X
//!
//! Unlike `number`, this module hands the *algorithm* to ICU4X as well: pattern selection,
//! field ordering and the date/time glue are the whole point of CLDR's skeletons, and
//! reimplementing them here would mean shipping a second copy of the pattern table. What this
//! module owns is the part ICU4X does not model at all — ECMA-402's option resolution, the
//! linear `formatToParts` partition, and the two time-zone conventions the two specs disagree
//! about.
//!
//! The four pieces:
//!
//! * [`options`] — `CreateDateTimeFormat`'s three modes, mapped onto ICU4X's
//!   [`DateTimeFieldBag`](icu::datetime::fieldbag::DateTimeFieldBag), which carries **one
//!   width per field** exactly as ECMA-402 does.
//! * [`format`] — the formatters, plus reading the resolved widths and hour cycle back off the
//!   pattern for `resolvedOptions()`.
//! * [`parts`] — flattening ICU4X's **overlapping** part annotations into ECMA-402's gapless
//!   partition.
//! * [`names`] — the two field names ICU4X does not return at the requested width (flexible
//!   day periods, and weekday names under column alignment).
//! * [`timezone`] — offset strings, named zones, and `Intl.supportedValuesOf("timeZone")`.
//!
//! # One ICU4X gap, worked around
//!
//! `DateTimeFieldBag::hour_kind` is dropped by ICU4X's own `fieldbag_to_fieldset`, so the
//! hour cycle is set on
//! [`DateTimeFormatterPreferences`](icu::datetime::DateTimeFormatterPreferences) instead.
//! `Clock12`/`Clock24` mean "this locale's 12-/24-hour clock", which is exactly `hour12`.
//! Flexible day periods (`B`, i.e. `dayPeriod: "long"`) have no *pattern* in ICU4X 2.4 — the
//! field collapses to the locale's `a` pattern — so the value is substituted afterwards from
//! [`names`].

pub mod calendar;
pub mod format;
pub mod names;
pub mod options;
pub mod parts;
pub mod timezone;

pub use calendar::{calendar_name, canonical_calendar, default_calendar};
pub use format::{DateTimeFormatterBundle, FormattedDateTime, ResolvedFields};
pub use options::{DateTimeOptions, DateTimeStyle, Mode, TemporalKind};
pub use parts::{DateTimePart, PartType, RangeSource};
pub use timezone::{AvailableZones, TimeZoneSpec, system_zone};

/// Whether this build has data for a locale tag — the predicate
/// `Intl.DateTimeFormat.supportedLocalesOf` filters with.
///
/// Same rule as `Intl.NumberFormat`'s: every locale ICU4X can maximize is supported, except
/// the two that mean "no linguistic content" (`und`, `zxx`), which
/// `supportedLocalesOf-default-locale-and-zxx-locale.js` requires to be filtered out.
#[must_use]
pub fn is_supported_locale(tag: &str) -> bool {
    super::number::is_supported_locale(tag)
}

/// Why a `DateTimeFormat` operation failed.
///
/// Every variant is a `RangeError` at the JavaScript boundary except [`Self::DataMissing`] and
/// [`Self::InvalidLocale`], which are internal invariants: with `compiled_data` and a tag that
/// already passed canonicalization neither can happen, and they exist so the fallible calls do
/// not need an `unwrap` in the binding layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateTimeError {
    /// ICU4X's builder rejected the field combination. [`DateTimeOptions`] only produces
    /// bags ICU4X accepts, so this is a safety net rather than a reachable outcome.
    NoSkeleton(&'static str),
    /// The locale has no data at all. Cannot happen with `compiled_data`.
    DataMissing,
    /// The tag did not parse as a locale. The binding layer only passes tags it already
    /// canonicalized, so this too is unreachable.
    InvalidLocale(String),
    /// The time zone name is not a well-formed IANA identifier and is not an offset string.
    InvalidTimeZone(String),
}

#[cfg(test)]
mod tests {
    use super::options::DateTimeStyle;
    use super::*;

    #[test]
    fn a_numbered_skeleton_round_trips_through_the_bag() {
        let options = DateTimeOptions {
            year: Some("numeric"),
            month: Some("2-digit"),
            day: Some("numeric"),
            ..Default::default()
        };
        let bundle = DateTimeFormatterBundle::new("en-US", options).expect("bundle");
        let resolved = bundle.resolved();
        // The widths come from the resolved pattern, so `2-digit` on one numeric date field
        // puts the whole skeleton in column alignment and every numeric date field reports
        // `2-digit` — ICU4X has one alignment per skeleton where ECMA-402 has one width per
        // field. `option-date-time-components.js` only requires the reported value to be one
        // of that field's legal widths, which it is.
        assert_eq!(resolved.year, Some("numeric"));
        assert_eq!(resolved.month, Some("2-digit"));
        assert_eq!(resolved.day, Some("2-digit"));
        // `hour` was never asked for, so neither `hourCycle` nor `hour12` may appear.
        assert_eq!(resolved.hour_cycle, None);
        assert_eq!(resolved.hour12(), None);
    }

    #[test]
    fn a_date_style_reports_the_style_not_the_fields() {
        let options = DateTimeOptions {
            date_style: Some(DateTimeStyle::Long),
            ..Default::default()
        };
        let bundle = DateTimeFormatterBundle::new("en-US", options).expect("bundle");
        assert_eq!(bundle.options().date_style, Some(DateTimeStyle::Long));
        // Every explicit field is absent, which is what makes `resolvedOptions` omit them in
        // §11.3.2 step 5's Table 7 branch.
        assert!(!bundle.options().has_explicit_fields());
    }

    #[test]
    fn day_period_alone_is_recognized() {
        let options = DateTimeOptions {
            day_period: Some("long"),
            ..Default::default()
        };
        assert!(options.day_period_only());
        let with_hour = DateTimeOptions {
            day_period: Some("long"),
            hour: Some("numeric"),
            ..Default::default()
        };
        assert!(!with_hour.day_period_only());
    }

    #[test]
    fn interesting_part_types_are_named() {
        for kind in [
            PartType::Era,
            PartType::Year,
            PartType::Month,
            PartType::Day,
            PartType::Weekday,
            PartType::DayPeriod,
            PartType::Hour,
            PartType::Minute,
            PartType::Second,
            PartType::FractionalSecond,
            PartType::TimeZoneName,
            PartType::Literal,
        ] {
            assert!(!kind.as_str().is_empty());
        }
        assert_eq!(RangeSource::Start.as_str(), "startRange");
        assert_eq!(RangeSource::End.as_str(), "endRange");
        assert_eq!(RangeSource::Shared.as_str(), "shared");
    }
}
