//! `CreateDateTimeFormat`'s option resolution — ECMA-402 §11.1.2.
//!
//! The constructor has three mutually exclusive modes and the spec decides which one applies
//! *before* it looks at any pattern:
//!
//! * `dateStyle`/`timeStyle` present → CLDR's style patterns. Naming an explicit field next
//!   to a style is a `TypeError` (§11.1.2 step 38), which is why the two halves are kept in
//!   separate slots instead of one merged field set.
//! * otherwise, at least one explicit field present → that field set.
//! * otherwise → `{year, month, day}` at `numeric`, in every locale.
//!
//! [`DateTimeOptions`] is the value all of `format`, `formatToParts`, `formatRange`,
//! `formatRangeToParts` and `resolvedOptions` read, so none of them can disagree about which
//! mode the constructor settled on.
//!
//! # Why the widths are kept as ECMA strings
//!
//! Every field has an independent width in ECMA-402 (`{year: "2-digit", month: "long"}`),
//! while ICU4X's [`DateTimeFieldBag`] carries exactly one width per field too — so the two
//! line up one-to-one and no approximation is needed. The strings are kept verbatim because
//! `resolvedOptions()` reports them, and re-deriving them from the resolved pattern would let
//! the request and the report drift apart.

use icu::datetime::fieldbag::DateTimeFieldBag;
use icu::datetime::fieldbag::field as bag;
use icu::datetime::fieldsets::builder::ZoneStyle;
use icu::datetime::options::SubsecondDigits;

use super::DateTimeError;
use super::format::ResolvedFields;

/// One of the four `dateStyle`/`timeStyle` values.
///
/// Kept as the ECMA spelling rather than as an ICU4X `Length`, because `resolvedOptions()`
/// reports the string verbatim and the two must not be able to disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateTimeStyle {
    /// `"full"`.
    Full,
    /// `"long"`.
    Long,
    /// `"medium"`.
    Medium,
    /// `"short"`.
    Short,
}

impl DateTimeStyle {
    /// Parse one of the four style strings.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "full" => Self::Full,
            "long" => Self::Long,
            "medium" => Self::Medium,
            "short" => Self::Short,
            _ => return None,
        })
    }

    /// The spelling `resolvedOptions()` reports.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Long => "long",
            Self::Medium => "medium",
            Self::Short => "short",
        }
    }
}

/// Which of the three `CreateDateTimeFormat` modes applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `dateStyle` and/or `timeStyle` present.
    Styles,
    /// Explicit date/time field options, no styles.
    Explicit,
    /// Neither: the locale's default `{year, month, day}`.
    Default,
}

/// The five `Temporal` plain types, as `GetDateTimeFormat`'s `required`/`defaults` pairs.
///
/// `Intl.DateTimeFormat` does not format a `Temporal` value with the format it resolved for a
/// `Date`: `CreateDateTimeFormat` computes a **separate format per Temporal type**
/// (`[[TemporalPlainDateFormat]]` … `[[TemporalPlainDateTimeFormat]]`), each one narrowed to
/// the fields that type actually carries. That is why
/// `new Intl.DateTimeFormat("en").format(new Temporal.PlainMonthDay(11, 4))` prints `11/4`
/// rather than `11/4/1972`, and why a formatter with only `{year: "numeric"}` throws a
/// `TypeError` for a `PlainTime` (there is no overlap between the request and the type).
///
/// `Temporal.Instant` formats with its own record: unlike a `Date`, a request with no
/// component options prints the **time** as well — `new Intl.DateTimeFormat("en").format(instant)`
/// is `11/18/1976, 9:23:30 AM` where `.format(new Date(...))` is `11/18/1976`
/// (`Instant/prototype/toLocaleString/basic.js` compares the two results).
///
/// `Temporal.ZonedDateTime` is deliberately absent: `format()` refuses it with a `TypeError`
/// (`temporal-zoneddatetime-not-supported.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemporalKind {
    /// `Temporal.PlainDate` — `required: date`, `defaults: date`.
    Date,
    /// `Temporal.PlainYearMonth` — `required: year-month`, `defaults: year-month`.
    YearMonth,
    /// `Temporal.PlainMonthDay` — `required: month-day`, `defaults: month-day`.
    MonthDay,
    /// `Temporal.PlainTime` — `required: time`, `defaults: time`.
    Time,
    /// `Temporal.PlainDateTime` — `required: any`, `defaults: all`.
    DateTime,
    /// `Temporal.Instant` — `required: any`, `defaults: all`, and the formatter's own zone.
    Instant,
}

impl TemporalKind {
    /// `GetDateTimeFormat`'s `requiredOptions`: the fields the type must be able to show.
    #[must_use]
    pub const fn required(self) -> &'static [&'static str] {
        match self {
            Self::Date => &["weekday", "year", "month", "day"],
            Self::YearMonth => &["year", "month"],
            Self::MonthDay => &["month", "day"],
            Self::Time => &[
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
            ],
            Self::DateTime => &[
                "weekday",
                "year",
                "month",
                "day",
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
            ],
            // An `Instant` has a zone — the formatter's — so `timeZoneName` is a field it can
            // show and one an explicit request may keep.
            Self::Instant => &[
                "weekday",
                "year",
                "month",
                "day",
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
                "timeZoneName",
            ],
        }
    }

    /// `GetDateTimeFormat`'s `defaultOptions`: what a request with no relevant field gets.
    #[must_use]
    pub const fn defaults(self) -> &'static [&'static str] {
        match self {
            Self::Date => &["year", "month", "day"],
            Self::YearMonth => &["year", "month"],
            Self::MonthDay => &["month", "day"],
            Self::Time => &["hour", "minute", "second"],
            // `defaults: all` — a `PlainDateTime` with nothing asked for is a whole date and
            // time (`formatToParts/temporal-objects-resolved-time-zone.js`), and so is an
            // `Instant`.
            Self::DateTime | Self::Instant => &["year", "month", "day", "hour", "minute", "second"],
        }
    }

    /// The fields a `dateStyle`/`timeStyle` format may keep (`AdjustDateTimeStyleFormat`'s
    /// `allowedOptions`).
    ///
    /// `timeStyle` implies a zone name in `full`/`long`, and a `Plain*` value has no instant to
    /// put in a zone — dropping `timeZoneName` here is what keeps
    /// `temporal-plaindate-formatting-timezonename.js` from printing one.
    #[must_use]
    pub const fn allowed(self) -> &'static [&'static str] {
        match self {
            Self::Date => &["weekday", "era", "year", "month", "day"],
            Self::YearMonth => &["era", "year", "month"],
            Self::MonthDay => &["month", "day"],
            Self::Time => &[
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
            ],
            Self::DateTime => &[
                "weekday",
                "era",
                "year",
                "month",
                "day",
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
            ],
            // An `Instant` *does* have a zone (the formatter's), so a `dateStyle`/`timeStyle`
            // that names one keeps it.
            Self::Instant => &[
                "weekday",
                "era",
                "year",
                "month",
                "day",
                "dayPeriod",
                "hour",
                "minute",
                "second",
                "fractionalSecondDigits",
                "timeZoneName",
            ],
        }
    }

    /// Whether `GetDateTimeFormat`'s `inherit: relevant` copies `era` — the spec's
    /// "`required` is one of date, year-month, or any".
    const fn inherits_era(self) -> bool {
        matches!(
            self,
            Self::Date | Self::YearMonth | Self::DateTime | Self::Instant
        )
    }

    /// Whether `GetDateTimeFormat`'s `inherit: relevant` copies `hourCycle` — the spec's
    /// "`required` is either time or any".
    const fn inherits_hour_cycle(self) -> bool {
        matches!(self, Self::Time | Self::DateTime | Self::Instant)
    }
}

/// Everything `CreateDateTimeFormat` decides that is not the locale, the calendar, the
/// numbering system or the time zone.
///
/// The width slots hold the *requested* strings (`"numeric"`, `"2-digit"`, `"long"`, …), not
/// resolved ones: `resolvedOptions()` reports what the pattern came out as, and
/// [`crate::intl::datetime::format::resolved_fields`] reads that back off the pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DateTimeOptions {
    /// `dateStyle`, when present.
    pub date_style: Option<DateTimeStyle>,
    /// `timeStyle`, when present.
    pub time_style: Option<DateTimeStyle>,
    /// `weekday`.
    pub weekday: Option<&'static str>,
    /// `era`.
    pub era: Option<&'static str>,
    /// `year`.
    pub year: Option<&'static str>,
    /// `month`.
    pub month: Option<&'static str>,
    /// `day`.
    pub day: Option<&'static str>,
    /// `dayPeriod`.
    pub day_period: Option<&'static str>,
    /// `hour`.
    pub hour: Option<&'static str>,
    /// `minute`.
    pub minute: Option<&'static str>,
    /// `second`.
    pub second: Option<&'static str>,
    /// `fractionalSecondDigits` — a *number* in ECMA-402, not a string.
    pub fractional_second_digits: Option<u8>,
    /// `timeZoneName`.
    pub time_zone_name: Option<&'static str>,
    /// The `hourCycle` that survived resolution (`"h11"`…`"h24"`), or `None` when the
    /// locale's own default applies.
    pub hour_cycle: Option<&'static str>,
    /// `hour12`, when the caller named it. It outranks `hour_cycle`: §11.1.2's
    /// `modifyResolutionOptions` erases `hc` from the resolution whenever `hour12` is present,
    /// and the value then resolves to the locale's own `[[hourCycle12]]`/`[[hourCycle24]]`.
    pub hour12: Option<bool>,
    /// The resolved calendar (`"gregory"`, `"islamic-civil"`), from
    /// `[[Calendar]]` — which is *not* always on the resolved locale tag.
    ///
    /// `ResolveLocale` keeps a `-u-ca-` keyword only when the keyword supplied the value, so
    /// `{calendar: "islamic-civil"}` on plain `"en"` resolves to the tag `"en"` while
    /// `[[Calendar]]` is `islamic-civil`. Passing the value separately is what keeps the
    /// formatter and `resolvedOptions()` from disagreeing — ICU4X reads the tag, not the slot.
    pub calendar: Option<&'static str>,
    /// The resolved numbering system (`"arab"`), for the same reason as [`Self::calendar`]:
    /// `-u-nu-` on the tag only survives when the tag supplied it.
    pub numbering_system: Option<&'static str>,
}

impl DateTimeOptions {
    /// Which of the three modes `CreateDateTimeFormat` settled on.
    #[must_use]
    pub fn mode(&self) -> Mode {
        if self.date_style.is_some() || self.time_style.is_some() {
            Mode::Styles
        } else if self.has_explicit_fields() {
            Mode::Explicit
        } else {
            Mode::Default
        }
    }

    /// `hasExplicitFormatComponents` (§11.1.2 step 37) — the test that makes
    /// `{dateStyle: "long", year: "numeric"}` a `TypeError`.
    ///
    /// `timeZoneName` and `fractionalSecondDigits` count; `hour12` and `hourCycle` do not,
    /// because the spec's list names the eleven *field* options and stops there.
    #[must_use]
    pub fn has_explicit_fields(&self) -> bool {
        self.weekday.is_some()
            || self.era.is_some()
            || self.year.is_some()
            || self.month.is_some()
            || self.day.is_some()
            || self.day_period.is_some()
            || self.hour.is_some()
            || self.minute.is_some()
            || self.second.is_some()
            || self.fractional_second_digits.is_some()
            || self.time_zone_name.is_some()
    }

    /// One field's requested width, addressed by the ECMA-402 option name (`Table 16`).
    ///
    /// `fractionalSecondDigits` is a count rather than a width and answers `None` here; see
    /// [`Self::present`].
    #[must_use]
    pub fn width(&self, name: &str) -> Option<&'static str> {
        match name {
            "weekday" => self.weekday,
            "era" => self.era,
            "year" => self.year,
            "month" => self.month,
            "day" => self.day,
            "dayPeriod" => self.day_period,
            "hour" => self.hour,
            "minute" => self.minute,
            "second" => self.second,
            "timeZoneName" => self.time_zone_name,
            _ => None,
        }
    }

    /// Set one field's width by option name; unknown names (and `fractionalSecondDigits`) are
    /// ignored.
    pub fn set_width(&mut self, name: &str, value: &'static str) {
        let slot = match name {
            "weekday" => &mut self.weekday,
            "era" => &mut self.era,
            "year" => &mut self.year,
            "month" => &mut self.month,
            "day" => &mut self.day,
            "dayPeriod" => &mut self.day_period,
            "hour" => &mut self.hour,
            "minute" => &mut self.minute,
            "second" => &mut self.second,
            "timeZoneName" => &mut self.time_zone_name,
            _ => return,
        };
        *slot = Some(value);
    }

    /// Whether a field was requested at all, including `fractionalSecondDigits`.
    #[must_use]
    pub fn present(&self, name: &str) -> bool {
        if name == "fractionalSecondDigits" {
            return self.fractional_second_digits.is_some();
        }
        self.width(name).is_some()
    }

    /// `GetDateTimeFormat` (§15.6.1) with `inherit: relevant`: the format a `Temporal` plain
    /// value of this kind gets, or `None` when the request has no field in common with the
    /// type (`HandleDateTimeTemporal*` turns that `None` into a `TypeError`).
    ///
    /// The `None` branch is the whole point of the operation: `{year: "numeric"}` cannot be
    /// formatted as a `PlainTime`, and `{hour: "numeric"}` cannot be formatted as a
    /// `PlainDate`, even though both are legal formatters.
    #[must_use]
    pub fn narrowed(&self, kind: TemporalKind) -> Option<Self> {
        let mut format_options = Self::default();
        // `inherit: relevant` copies exactly two fields, and which two depends on the type.
        if kind.inherits_era() {
            format_options.era = self.era;
        }
        if kind.inherits_hour_cycle() {
            format_options.hour_cycle = self.hour_cycle;
            format_options.hour12 = self.hour12;
        }
        let any_present = [
            "weekday",
            "year",
            "month",
            "day",
            "dayPeriod",
            "hour",
            "minute",
            "second",
            "fractionalSecondDigits",
        ]
        .iter()
        .any(|name| self.present(name));
        let mut need_defaults = true;
        for name in kind.required() {
            if *name == "fractionalSecondDigits" {
                if let Some(digits) = self.fractional_second_digits {
                    format_options.fractional_second_digits = Some(digits);
                    need_defaults = false;
                }
                continue;
            }
            if let Some(width) = self.width(name) {
                format_options.set_width(name, width);
                need_defaults = false;
            }
        }
        if need_defaults {
            if any_present {
                return None;
            }
            for name in kind.defaults() {
                if *name == "fractionalSecondDigits" {
                    continue;
                }
                format_options.set_width(name, "numeric");
            }
        }
        // The calendar and the numbering system are slots on the instance, not part of the
        // request, but ICU4X needs them or the value would be formatted with the wrong one.
        format_options.calendar = self.calendar;
        format_options.numbering_system = self.numbering_system;
        Some(format_options)
    }

    /// `AdjustDateTimeStyleFormat` (§15.6.2): the closest format to the resolved
    /// `dateStyle`/`timeStyle` one that only carries fields this `Temporal` type has.
    ///
    /// A `PlainDate` must not show a time and a `PlainTime` must not show a date, and
    /// `timeStyle: "full"`/`"long"` imply a zone name a plain value cannot have.
    ///
    /// `resolved` is the style's own `resolvedOptions()` record, because that is where the
    /// actual widths live: `{dateStyle: "full"}` does not say `month: "long"`, the en-US
    /// pattern does.
    #[must_use]
    pub fn adjusted_style(&self, kind: TemporalKind, resolved: &ResolvedFields) -> Self {
        let allowed = kind.allowed();
        let mut out = Self {
            calendar: self.calendar,
            numbering_system: self.numbering_system,
            hour_cycle: self.hour_cycle,
            hour12: self.hour12,
            ..Self::default()
        };
        let mut copy = |name: &str, width: Option<&'static str>| {
            if allowed.contains(&name)
                && let Some(width) = width
            {
                out.set_width(name, width);
            }
        };
        copy("weekday", resolved.weekday);
        copy("era", resolved.era);
        copy("year", resolved.year);
        copy("month", resolved.month);
        copy("day", resolved.day);
        copy("dayPeriod", resolved.day_period);
        copy("hour", resolved.hour);
        copy("minute", resolved.minute);
        copy("second", resolved.second);
        if allowed.contains(&"fractionalSecondDigits") {
            out.fractional_second_digits = resolved.fractional_second_digits;
        }
        // Only a type that has a zone keeps the style's zone name: `timeStyle: "long"` on an
        // `Instant` prints `… PM PDT` while the same request on a `PlainDateTime` must not
        // (`temporal-objects-not-overlapping-options.js` checks both sides).
        if allowed.contains(&"timeZoneName") {
            out.time_zone_name = resolved.time_zone_name;
        }
        out
    }

    /// `true` when *only* `dayPeriod` was asked for, which the spec answers with a single
    /// part and ICU4X can only express as an hour precision.
    #[must_use]
    pub fn day_period_only(&self) -> bool {
        self.day_period.is_some()
            && self.hour.is_none()
            && self.minute.is_none()
            && self.second.is_none()
            && self.fractional_second_digits.is_none()
            && self.date_style.is_none()
            && self.time_style.is_none()
            && self.weekday.is_none()
            && self.era.is_none()
            && self.year.is_none()
            && self.month.is_none()
            && self.day.is_none()
            && self.time_zone_name.is_none()
    }

    /// `hour12` as the *preferences* need it: an explicit `hour12` first, then an explicit
    /// `hourCycle`, then nothing (the locale's own clock).
    ///
    /// The order is what §11.1.2 steps 12–15 leave behind: `hour12` erases the `-u-hc-`
    /// keyword during resolution, so when it is present the tag has no cycle on it either.
    #[must_use]
    pub fn hour12_hint(&self) -> Option<bool> {
        if self.hour12.is_some() {
            return self.hour12;
        }
        None
    }

    /// The ICU4X field bag this resolves to.
    ///
    /// # Errors
    ///
    /// [`DateTimeError::NoSkeleton`] when ICU4X's builder rejects the combination. The
    /// binding layer only ever builds bags [`DateTimeFieldBag`] itself considers valid, so in
    /// practice this cannot happen — the variant exists so the fallible calls do not need an
    /// `unwrap`.
    pub fn field_set(
        &self,
    ) -> Result<icu::datetime::fieldsets::enums::CompositeFieldSet, DateTimeError> {
        let builder = match self.mode() {
            Mode::Styles => self.style_builder(),
            Mode::Explicit => self.explicit_bag().to_field_set_builder(),
            Mode::Default => Self::default_bag().to_field_set_builder(),
        };
        builder
            .build_composite()
            .map_err(|_| DateTimeError::NoSkeleton("datetime field set"))
    }

    /// The `{year, month, day}` default at `numeric`, in every locale.
    ///
    /// `resolvedOptions/default.js` asserts these three fields unconditionally, and
    /// §11.1.2 step 43 spells the default out rather than leaving it to CLDR.
    fn default_bag() -> DateTimeFieldBag {
        let mut bag = DateTimeFieldBag::default();
        bag.year = Some(bag::Year::Numeric);
        bag.month = Some(bag::Month::Numeric);
        bag.day = Some(bag::Day::Numeric);
        bag
    }

    /// `dateStyle`/`timeStyle` → ICU4X's style skeleton.
    ///
    /// ICU4X has one `Length` per skeleton where ECMA-402 has one per half, so a mixed pair
    /// uses the *date* half's length when there is a date — the length is what selects the
    /// month/weekday widths, and the time half's precision (minute/second) is a separate
    /// knob that survives anyway. Both directions of mix were checked against the spec's own
    /// examples (`intl402/DateTimeFormat/prototype/format/timedatestyle-en.js` covers
    /// `full`+`short` and `short`+`full`).
    fn style_builder(&self) -> icu::datetime::fieldsets::builder::FieldSetBuilder {
        use icu::datetime::fieldsets::builder::FieldSetBuilder;
        use icu::datetime::options::Length;

        let mut builder = FieldSetBuilder::new();
        builder.length = Some(match (&self.date_style, &self.time_style) {
            (Some(date), _) => date_length(*date),
            (None, Some(time)) => time_length(*time),
            (None, None) => Length::Medium,
        });
        builder.date_fields = self.date_style.map(date_fields);
        builder.time_precision = self.time_style.map(time_precision);
        builder.zone_style = self.time_style.and_then(zone_style);
        builder
    }

    /// The explicit field set: `{weekday, year, month, day, hour, …}`.
    ///
    /// Built as a [`DateTimeFieldBag`] rather than through `FieldSetBuilder`, because the bag
    /// carries **one width per field** — exactly ECMA-402's model — where the builder has a
    /// single `Length` for the whole skeleton.
    fn explicit_bag(&self) -> DateTimeFieldBag {
        // `DateTimeFieldBag` is `#[non_exhaustive]`, so it is filled field by field rather
        // than with a struct expression; the default is the empty bag, which is what
        // "no field requested" means.
        let mut bag = DateTimeFieldBag::default();
        bag.era = self.era.and_then(era_width);
        bag.year = self.year.and_then(year_width);
        bag.month = self.month.and_then(month_width);
        bag.day = self.day.and_then(day_width);
        bag.weekday = self.weekday.and_then(weekday_width);
        bag.day_period = self.day_period.and_then(day_period_width);
        // `hour_kind` stays `None`: ICU4X's own `fieldbag_to_fieldset` drops it, so the hour
        // cycle has to go on the preferences instead — see `format::preferences`.
        bag.hour = self.hour.and_then(hour_width);
        bag.minute = self.minute.and_then(minute_width);
        bag.second = self.second.and_then(second_width);
        bag.fractional_second_digits = self.fractional_second_digits.map(|digits| match digits {
            1 => bag::FractionalSecondDigits::F1,
            2 => bag::FractionalSecondDigits::F2,
            _ => bag::FractionalSecondDigits::F3,
        });
        bag.time_zone_name = self.time_zone_name.and_then(zone_name_width);
        bag
    }
}

/// The `Length` a `dateStyle` asks for.
///
/// `full` and `long` both become `Long` for the date half: the difference between them is
/// the weekday, which is a `DateFields` variant (`YMDE` vs `YMD`), not a length.
fn date_length(style: DateTimeStyle) -> icu::datetime::options::Length {
    use icu::datetime::options::Length;
    match style {
        DateTimeStyle::Full | DateTimeStyle::Long => Length::Long,
        DateTimeStyle::Medium => Length::Medium,
        DateTimeStyle::Short => Length::Short,
    }
}

/// The `Length` a `timeStyle` asks for. The time half's own variation is the zone name
/// (see [`zone_style`]) and the minute/second precision.
fn time_length(style: DateTimeStyle) -> icu::datetime::options::Length {
    use icu::datetime::options::Length;
    match style {
        DateTimeStyle::Full | DateTimeStyle::Long => Length::Long,
        DateTimeStyle::Medium => Length::Medium,
        DateTimeStyle::Short => Length::Short,
    }
}

/// The date skeleton a `dateStyle` asks for. `full` is the only one that carries a weekday.
fn date_fields(style: DateTimeStyle) -> icu::datetime::fieldsets::builder::DateFields {
    use icu::datetime::fieldsets::builder::DateFields;
    match style {
        DateTimeStyle::Full => DateFields::YMDE,
        _ => DateFields::YMD,
    }
}

/// The time precision a `timeStyle` asks for. All four carry hour and minute; `short` is the
/// only one without seconds.
fn time_precision(style: DateTimeStyle) -> icu::datetime::options::TimePrecision {
    use icu::datetime::options::TimePrecision;
    match style {
        DateTimeStyle::Short => TimePrecision::Minute,
        _ => TimePrecision::Second,
    }
}

/// The zone style a `timeStyle` implies, or `None` for the two styles without a zone name.
fn zone_style(style: DateTimeStyle) -> Option<ZoneStyle> {
    Some(match style {
        DateTimeStyle::Full => ZoneStyle::SpecificLong,
        DateTimeStyle::Long => ZoneStyle::SpecificShort,
        DateTimeStyle::Medium | DateTimeStyle::Short => return None,
    })
}

fn era_width(text: &str) -> Option<bag::Era> {
    Some(match text {
        "narrow" => bag::Era::Narrow,
        "short" => bag::Era::Short,
        "long" => bag::Era::Long,
        _ => return None,
    })
}

fn year_width(text: &str) -> Option<bag::Year> {
    Some(match text {
        "2-digit" => bag::Year::TwoDigit,
        "numeric" => bag::Year::Numeric,
        _ => return None,
    })
}

fn month_width(text: &str) -> Option<bag::Month> {
    Some(match text {
        "2-digit" => bag::Month::TwoDigit,
        "numeric" => bag::Month::Numeric,
        "narrow" => bag::Month::Narrow,
        "short" => bag::Month::Short,
        "long" => bag::Month::Long,
        _ => return None,
    })
}

fn day_width(text: &str) -> Option<bag::Day> {
    Some(match text {
        "2-digit" => bag::Day::TwoDigit,
        "numeric" => bag::Day::Numeric,
        _ => return None,
    })
}

fn weekday_width(text: &str) -> Option<bag::Weekday> {
    Some(match text {
        "narrow" => bag::Weekday::Narrow,
        "short" => bag::Weekday::Short,
        "long" => bag::Weekday::Long,
        _ => return None,
    })
}

/// `dayPeriod: "narrow" | "short" | "long"` → ICU4X's flexible day-period widths.
///
/// ICU4X 2.4 has no data for the flexible (`B`) widths — the field collapses to the locale's
/// `a` pattern — so `intl402/DateTimeFormat/prototype/{format,formatToParts}/dayPeriod-*`
/// cannot pass yet. The request is still carried, because
/// [`DateTimeOptions::day_period_only`] has to know the field was asked for.
fn day_period_width(text: &str) -> Option<bag::DayPeriod> {
    Some(match text {
        "narrow" => bag::DayPeriod::FlexibleNarrow,
        "short" => bag::DayPeriod::FlexibleShort,
        "long" => bag::DayPeriod::FlexibleLong,
        _ => return None,
    })
}

fn hour_width(text: &str) -> Option<bag::Hour> {
    Some(match text {
        "2-digit" => bag::Hour::TwoDigit,
        "numeric" => bag::Hour::Numeric,
        _ => return None,
    })
}

fn minute_width(text: &str) -> Option<bag::Minute> {
    Some(match text {
        "2-digit" => bag::Minute::TwoDigit,
        "numeric" => bag::Minute::Numeric,
        _ => return None,
    })
}

fn second_width(text: &str) -> Option<bag::Second> {
    Some(match text {
        "2-digit" => bag::Second::TwoDigit,
        "numeric" => bag::Second::Numeric,
        _ => return None,
    })
}

/// The six ECMA-402 `timeZoneName` styles map one-to-one onto ICU4X's `ZoneStyle`.
fn zone_name_width(text: &str) -> Option<bag::TimeZoneName> {
    Some(match text {
        "short" => bag::TimeZoneName::ShortSpecific,
        "long" => bag::TimeZoneName::LongSpecific,
        "shortOffset" => bag::TimeZoneName::ShortOffset,
        "longOffset" => bag::TimeZoneName::LongOffset,
        "shortGeneric" => bag::TimeZoneName::ShortGeneric,
        "longGeneric" => bag::TimeZoneName::LongGeneric,
        _ => return None,
    })
}

/// The `SubsecondDigits` a `fractionalSecondDigits` count asks for.
#[must_use]
pub fn subsecond_digits(digits: u8) -> SubsecondDigits {
    match digits {
        1 => SubsecondDigits::S1,
        2 => SubsecondDigits::S2,
        _ => SubsecondDigits::S3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_mode_is_the_numeric_date() {
        let options = DateTimeOptions::default();
        assert_eq!(options.mode(), Mode::Default);
        assert!(!options.has_explicit_fields());
        let bag = DateTimeOptions::default_bag();
        assert_eq!(format!("{bag}"), "yMd");
    }

    #[test]
    fn a_style_wins_over_the_default() {
        let options = DateTimeOptions {
            date_style: Some(DateTimeStyle::Full),
            ..Default::default()
        };
        assert_eq!(options.mode(), Mode::Styles);
        assert!(!options.has_explicit_fields());
    }

    #[test]
    fn one_explicit_field_leaves_the_default_mode() {
        for options in [
            DateTimeOptions {
                year: Some("numeric"),
                ..Default::default()
            },
            DateTimeOptions {
                fractional_second_digits: Some(3),
                ..Default::default()
            },
            DateTimeOptions {
                time_zone_name: Some("long"),
                ..Default::default()
            },
        ] {
            assert_eq!(options.mode(), Mode::Explicit);
            assert!(options.has_explicit_fields());
        }
    }

    #[test]
    fn hour_cycle_alone_is_not_an_explicit_field() {
        let options = DateTimeOptions {
            hour_cycle: Some("h23"),
            ..Default::default()
        };
        assert_eq!(options.mode(), Mode::Default);
    }

    #[test]
    fn widths_reach_the_bag_verbatim() {
        let options = DateTimeOptions {
            year: Some("2-digit"),
            month: Some("long"),
            day: Some("numeric"),
            ..Default::default()
        };
        let bag = options.explicit_bag();
        // `2-digit` is `yy` in UTS-35 and `long` is `MMMM`; the widths reach the bag as asked.
        assert_eq!(format!("{bag}"), "yyMMMMd");
    }
}
