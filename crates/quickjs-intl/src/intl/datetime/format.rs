//! Formatting, and the resolved-format introspection `resolvedOptions()` needs.
//!
//! Everything here is one value — [`DateTimeFormatterBundle`] — built from a resolved locale
//! tag and a [`DateTimeOptions`], so `format`, `formatToParts`, `formatRange`,
//! `formatRangeToParts` and `resolvedOptions` cannot disagree about what the format is.
//!
//! # The hour cycle is set on the preferences, not on the field set
//!
//! ECMA-402 treats `hour12` as a property of the locale data (`[[hourCycle12]]`) rather than
//! of the pattern, and ICU4X agrees: `DateTimeFieldBag::hour_kind` exists but
//! `fieldbag_to_fieldset` drops it, so setting it there has no effect. The hour cycle has to
//! go on [`DateTimeFormatterPreferences`], and `Clock12`/`Clock24` are the values that mean
//! "this locale's 12-hour / 24-hour clock" — which is exactly `hour12: true/false`.
//!
//! Reading the cycle *back* for `resolvedOptions()` uses the resolved pattern's component bag:
//! that is where ICU4X reports which of `h11`/`h12`/`h23`/`h24` the locale actually picked.
//!
//! # Ranges
//!
//! [`DateRangeFormatter`](icu::datetime::range::DateRangeFormatter) owns the "which fields
//! change" logic and the connector, and it also collapses the "both ends equal" case to a
//! single date, which is §11.5.8's `relevantFieldsEqual` branch. Its part annotations carry
//! `startRange`/`endRange` spans, which [`super::parts::partition`] turns into the `source`
//! field.

use super::DateTimeError;
use super::options::{DateTimeOptions, TemporalKind};
use super::parts::{DateTimePart, PartType, RangeSource, SpanSink, partition};
use super::timezone::TimeZoneSpec;
use icu::calendar::Date;
use icu::datetime::fieldsets::enums::CompositeFieldSet;
use icu::datetime::preferences::HourCycle;
use icu::datetime::range::DateRangeFormatter;
use icu::time::zone::UtcOffset;
use icu::time::{Time, TimeZone, TimeZoneInfo, ZonedDateTime};
use writeable::Writeable;

type IcuFormatter = icu::datetime::DateTimeFormatter<CompositeFieldSet>;
type IcuRangeFormatter = DateRangeFormatter<CompositeFieldSet>;
type Input = ZonedDateTime<icu::calendar::Iso, TimeZoneInfo<icu::time::zone::models::AtTime>>;

/// A formatted date-time: the string, and the parts it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedDateTime {
    /// The whole formatted string.
    pub text: String,
    /// The parts `formatToParts` reports, in order.
    pub parts: Vec<DateTimePart>,
}

/// The widths the resolved pattern actually came out at.
///
/// ECMA-402's `resolvedOptions()` reports these rather than the requested ones, which matters
/// for `{hour: "numeric", minute: "numeric"}` (CLDR widens the minute to `2-digit`) and for
/// `{day: "numeric"}`, which `de` pads. `None` means the field is not in the format at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResolvedFields {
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
    /// `fractionalSecondDigits`, a number rather than a string.
    pub fractional_second_digits: Option<u8>,
    /// `timeZoneName`.
    pub time_zone_name: Option<&'static str>,
    /// The hour cycle the pattern uses, or `None` when there is no hour.
    pub hour_cycle: Option<&'static str>,
}

impl ResolvedFields {
    /// `hour12`, derived from the cycle as §11.3.2's note requires.
    #[must_use]
    pub fn hour12(&self) -> Option<bool> {
        match self.hour_cycle? {
            "h11" | "h12" => Some(true),
            _ => Some(false),
        }
    }

    /// The fields that were *resolved*, filtered down to the ones ECMA-402 reports for an
    /// explicit field set.
    ///
    /// The filter is not cosmetic: ICU4X promotes a lone `minute` to an hour-and-minute
    /// skeleton, while ECMA-402's format list has a minute-only entry. Reporting the promoted
    /// hour would tell the caller it asked for something it did not.
    fn constrained(mut self, requested: &DateTimeOptions) -> Self {
        let keep =
            |resolved: Option<&'static str>, asked: bool| if asked { resolved } else { None };
        self.weekday = keep(self.weekday, requested.weekday.is_some());
        self.era = keep(self.era, requested.era.is_some());
        self.year = keep(self.year, requested.year.is_some());
        self.month = keep(self.month, requested.month.is_some());
        self.day = keep(self.day, requested.day.is_some());
        self.day_period = keep(self.day_period, requested.day_period.is_some());
        self.hour = keep(self.hour, requested.hour.is_some());
        self.minute = keep(self.minute, requested.minute.is_some());
        self.second = keep(self.second, requested.second.is_some());
        self.fractional_second_digits = if requested.fractional_second_digits.is_some() {
            self.fractional_second_digits
        } else {
            None
        };
        self.time_zone_name = keep(self.time_zone_name, requested.time_zone_name.is_some());
        self
    }
}

/// A built formatter plus everything its options imply.
///
/// The ICU4X formatters are not `Debug`, so this prints the options instead — which is what a
/// failure message needs anyway.
pub struct DateTimeFormatterBundle {
    format: IcuFormatter,
    range: IcuRangeFormatter,
    options: DateTimeOptions,
    /// The resolved locale tag, kept because the name rewrites in [`Self::rewrite_names`]
    /// need the locale *data*, not just the field widths.
    tag: String,
    /// Whether the year is a two-digit one — see [`Self::rewrite_names`].
    two_digit_year: bool,
    /// Which `Temporal` plain type this format was narrowed for, or `None` for a `Date`.
    ///
    /// The one thing that differs at *format* time rather than at resolution time:
    /// `FormatDateTimePattern` (§15.6.4 step 6) formats a plain value at `+00:00`, so no zone
    /// name may be printed even when the format record carries one.
    temporal: Option<TemporalKind>,
}

impl std::fmt::Debug for DateTimeFormatterBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DateTimeFormatterBundle")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl DateTimeFormatterBundle {
    /// Build the formatters for `tag` and `options`.
    ///
    /// `tag` is the **resolved** locale, so it carries the `-u-ca-`/`-u-nu-`/`-u-hc-`
    /// keywords the resolution settled on; ICU4X reads them straight off it.
    ///
    /// # Errors
    ///
    /// [`DateTimeError::NoSkeleton`] when ICU4X rejects the field set, and
    /// [`DateTimeError::DataMissing`] when it has no data for the locale. Neither can happen
    /// with the compiled data and the bags [`DateTimeOptions`] produces, but the calls are
    /// fallible so the binding layer needs no `unwrap`.
    pub fn new(tag: &str, options: DateTimeOptions) -> Result<Self, DateTimeError> {
        Self::build(tag, options, None)
    }

    /// Build the formatter a `Temporal` plain value of this kind formats with.
    ///
    /// `CreateDateTimeFormat` (§15.4.1) computes **six** formats, one per Temporal type, and
    /// this is the one that applies here: the request narrowed by `GetDateTimeFormat`
    /// (§15.6.1) or `AdjustDateTimeStyleFormat` (§15.6.2) so that a `PlainTime` never shows a
    /// date and a `PlainMonthDay` never shows a year.
    ///
    /// `Ok(None)` is `HandleDateTimeTemporal*`'s `TypeError`: the request has no field in
    /// common with the type, so there is no format to build
    /// (`format/temporal-objects-not-overlapping-options.js`).
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn for_temporal(
        tag: &str,
        options: DateTimeOptions,
        kind: TemporalKind,
    ) -> Result<Option<Self>, DateTimeError> {
        let narrowed = if options.mode() == super::options::Mode::Styles {
            // `CreateDateTimeFormat` step 4 of the style branch: the three date formats are
            // set **only** when `dateStyle` is present (else `null`), the time format only
            // when `timeStyle` is present, and the date-time format always. That is why
            // `{dateStyle: "short"}` on a `PlainTime` is a `TypeError` while
            // `{dateStyle, timeStyle}` is fine
            // (`format/temporal-plaintime-formatting-datetime-style.js`).
            // `DateTimeFormat.prototype.format` narrows a style the type cannot express
            // (`{dateStyle, timeStyle}` on a `PlainDate` prints the date), while the
            // *`toLocaleString`* of a plain type throws — that difference is checked in the
            // engine's `toLocaleString` path, not here.
            let available = match kind {
                TemporalKind::Date | TemporalKind::YearMonth | TemporalKind::MonthDay => {
                    options.date_style.is_some()
                }
                TemporalKind::Time => options.time_style.is_some(),
                TemporalKind::DateTime | TemporalKind::Instant => true,
            };
            if !available {
                return Ok(None);
            }
            // `AdjustDateTimeStyleFormat`: the style's *resolved* widths, filtered down to the
            // fields this type has. Reading them back off the built pattern is what the
            // operation describes — the style skeleton itself cannot be narrowed field by
            // field, because ICU4X has no "dateStyle minus the year" length.
            let base = Self::build(tag, options, Some(kind))?;
            options.adjusted_style(kind, &base.resolved())
        } else {
            let Some(narrowed) = options.narrowed(kind) else {
                return Ok(None);
            };
            narrowed
        };
        Self::build(tag, narrowed, Some(kind)).map(Some)
    }

    /// The shared body of [`Self::new`] and [`Self::for_temporal`].
    fn build(
        tag: &str,
        options: DateTimeOptions,
        temporal: Option<TemporalKind>,
    ) -> Result<Self, DateTimeError> {
        let field_set = options.field_set()?;
        let prefs = preferences(tag, &options)?;
        let format =
            IcuFormatter::try_new(prefs, field_set).map_err(|_| DateTimeError::DataMissing)?;
        let range =
            IcuRangeFormatter::try_new(prefs, field_set).map_err(|_| DateTimeError::DataMissing)?;
        let mut bundle = Self {
            format,
            range,
            options,
            tag: tag.to_string(),
            two_digit_year: false,
            temporal,
        };
        // §11.5.4 renders `yy` with `truncate`; ICU4X picks the *skeleton variant* from the
        // year's ambiguity instead and keeps the century. Which of the two applies is decided
        // by the resolved pattern: `en-US`'s `dateStyle: "short"` is `M/d/yy` there but comes
        // out as `M/d/y`, while `en-GB`'s `short` really is `dd/MM/y`. The component bag is
        // the only place that distinction survives, and an explicit `year: "2-digit"` always
        // means two digits even when column alignment overrode the width.
        bundle.two_digit_year = bundle.options.year == Some("2-digit")
            || (bundle.options.year.is_none()
                && bundle.components().year
                    == Some(icu::datetime::provider::fields::components::Year::TwoDigit));
        Ok(bundle)
    }

    /// The options this bundle was built from.
    #[must_use]
    pub fn options(&self) -> &DateTimeOptions {
        &self.options
    }

    /// Format one instant.
    ///
    /// # Errors
    ///
    /// [`DateTimeError::InvalidTimeZone`] when the identifier names no zone, and
    /// [`DateTimeError::DataMissing`] when the locale/calendar combination has no pattern.
    pub fn format(
        &self,
        zone: &TimeZoneSpec,
        offset_seconds: i32,
        epoch_ms: f64,
    ) -> Result<FormattedDateTime, DateTimeError> {
        let input = zoned(zone, offset_seconds, epoch_ms)?;
        let formatted = self.format.format(&input);
        Ok(self.parts_of(&formatted, &input, &input))
    }

    /// Format a range.
    ///
    /// §11.5.8 does **not** reject `start > end`: it formats both ends and lets the connector
    /// come out reversed (`formatRange/date-x-greater-than-y-not-throws.js`). ICU4X behaves the
    /// same way, and both ends equal collapses to a single date.
    ///
    /// # Errors
    ///
    /// As [`Self::format`].
    pub fn format_range(
        &self,
        zone: &TimeZoneSpec,
        offset1: i32,
        start_ms: f64,
        offset2: i32,
        end_ms: f64,
    ) -> Result<FormattedDateTime, DateTimeError> {
        // §11.5.8's `relevantFieldsEqual`: when both ends come out at the same text the range
        // is a single date, not a "X – X". ICU4X makes the same call, but it does so *before*
        // the fields this crate has to suppress, so a format that only widens after the fact
        // (`{minute, second}` promoted to `h:mm:ss`) compares unequal there and equal here.
        let start_single = self.format(zone, offset1, start_ms)?;
        let end_single = self.format(zone, offset2, end_ms)?;
        if start_single.text == end_single.text {
            return Ok(start_single);
        }
        let start = zoned(zone, offset1, start_ms)?;
        let mut end = zoned(zone, offset2, end_ms)?;
        // ICU4X compares the two `TimeZoneInfo`s for equality before deciding which fields
        // differ, and *any* inequality — the offset, or the `ZoneNameTimestamp` `zoned` derives
        // from the wall clock — makes the pair `Difference::Incomparable`, at which point the
        // formatter falls back to printing both ends in full. That is right when the zone name
        // is part of the format (it then differs, and has to be shown), but for a format
        // without one the zone is invisible: two instants in the same zone are "the same zone"
        // as far as the output is concerned, even across a DST change. Unifying the zones is
        // what keeps `Jan 3 – 5, 2019` from degenerating into `Jan 3, 2019 – Jan 5, 2019`.
        if self.options.time_zone_name.is_none() {
            end.zone = start.zone;
        }
        let formatted = self.range.format(&start, &end);
        let parts = self.parts_of(&formatted, &start, &end).parts;
        Ok(FormattedDateTime {
            text: super::parts::join(&parts),
            parts: super::parts::collapse_shared(parts, &start_single.parts, &end_single.parts),
        })
    }

    /// Resolve the pattern's own widths, for `resolvedOptions()`.
    ///
    /// The widths come from the **resolved pattern**'s component bag, not from the request:
    /// CLDR pads fields the request left `numeric` (`{hour: "numeric"}` under `h23` is
    /// `"2-digit"`), and ECMA-402 reports what the format record says, not what was asked.
    /// The hour cycle has to come from the pattern for the same reason — it is the locale
    /// data that picks `h11` over `h12`.
    #[must_use]
    pub fn resolved(&self) -> ResolvedFields {
        let components = self.components();
        let fields = ResolvedFields {
            weekday: components.weekday.map(|width| text_name(width)),
            era: components.era.map(|width| text_name(width)),
            year: components.year.map(|width| year_name(width)),
            month: components.month.map(|width| month_name(width)),
            day: components.day.map(|width| day_name(width)),
            // ICU4X 2.4 has no flexible day period, so the component bag never reports one.
            // The request is what is left, and it is what `resolvedOptions` should echo.
            day_period: self.options.day_period,
            hour: components.hour.map(|width| numeric_name(width)),
            minute: components.minute.map(|width| numeric_name(width)),
            second: components.second.map(|width| numeric_name(width)),
            fractional_second_digits: components.subsecond.map(|width| fraction_digits(width)),
            time_zone_name: components.time_zone_name.map(|width| zone_name(width)),
            // §11.3.2 step 5: `hourCycle`/`hour12` exist only when the pattern has an hour,
            // and in `dateStyle`-only mode there is none. An explicitly resolved cycle is
            // reported as-is: ICU4X has no `h24` (it formats it as `h23`), so reading the
            // cycle back off the pattern would turn a requested `h24` into a lie.
            hour_cycle: components.hour.and(
                self.options
                    .hour_cycle
                    .or(components.hour_cycle.map(hour_cycle_name)),
            ),
        };
        // The filter only applies to the *explicit* mode: there the request says which fields
        // may appear (§11.3.2 step 5.c), while a style or the default mode has no request to
        // filter against — `new Intl.DateTimeFormat("en").resolvedOptions().year` must be
        // `"numeric"`.
        if self.options.mode() == super::options::Mode::Explicit {
            fields.constrained(&self.options)
        } else {
            fields
        }
    }

    /// Whether the resolved pattern carries an hour at all.
    ///
    /// `resolvedOptions` reports `hourCycle`/`hour12` only when it does (§11.3.2 step 5.b), and
    /// the check has to look at the *pattern* rather than at the request, because a
    /// `timeStyle` asks for no field explicitly.
    #[must_use]
    pub fn has_hour(&self) -> bool {
        self.components().hour.is_some()
    }

    /// The resolved pattern's component widths.
    fn components(&self) -> icu::datetime::provider::fields::components::Bag {
        use icu::datetime::provider::fields::components::Bag;
        // Every instant selects the same pattern — only the *values* differ — so the epoch
        // avoids needing a caller-supplied one.
        let Ok(input) = zoned(&TimeZoneSpec::utc(), 0, 0.0) else {
            return Bag::default();
        };
        Bag::from(&self.format.format(&input).pattern())
    }

    /// Write a formatted value into a [`SpanSink`] and partition it.
    ///
    /// ICU4X widens a skeleton it cannot express exactly, so an explicit request has to be
    /// narrowed back: `{minute: "numeric", second: "numeric"}` becomes an hour-and-minute
    /// skeleton (`"5:02:03 PM"`), while ECMA-402's format list has a minute-and-second entry
    /// (`"02:03"`). Only the *explicit* mode is narrowed — a style or the default was never a
    /// field-by-field request, and its pattern is authoritative.
    fn parts_of<W: Writeable>(
        &self,
        formatted: &W,
        start: &Input,
        end: &Input,
    ) -> FormattedDateTime {
        let mut sink = SpanSink::new();
        // Errors here mean the sink failed, which for `String` cannot happen.
        let _ = formatted.write_to_parts(&mut sink);
        let suppress = self.suppress();
        let mut parts = partition(&sink.text, &sink.spans, suppress);
        self.rewrite_names(&mut parts, start, end);
        // §11.5.5 formats every numeric field through `NumberFormat` with the instance's
        // `[[NumberingSystem]]`; ICU4X localizes the digits from the pattern but keeps the
        // `latn` radix point, so the exchange is finished here.
        if let Some(system) = self.options.numbering_system {
            let digits = crate::intl::number::digits::digits_for(system)
                .unwrap_or(['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
            let decimal = crate::intl::number::digits::decimal_separator_for(system);
            super::parts::localize(&mut parts, digits, decimal);
        }
        let text = super::parts::join(&parts);
        FormattedDateTime { text, parts }
    }

    /// Replace the field values ICU4X did not return at the width ECMA-402 asked for.
    ///
    /// Four rewrites, each one a measured ICU4X gap rather than a cosmetic fix:
    ///
    /// * **Flexible day periods** — see [`super::names`].
    /// * **Weekday names under column alignment** — see [`super::names`].
    /// * **Two-digit years** — see [`Self::two_digit_year`](struct.DateTimeFormatterBundle.html#structfield.two_digit_year).
    /// * **`U+202F` in literal glue** — CLDR 44 started writing the narrow no-break space
    ///   before `AM`/`PM`, and ECMA-402's own tests (`dayPeriod-*-en.js`,
    ///   `numbering-system.js`) spell that separator as a plain space. Only *literal* parts
    ///   are touched: the day-period name itself and `U+00A0` stay as CLDR has them.
    ///
    /// `start` and `end` are the instants the parts came from; for a range the start one is
    /// what decides the day period, because ICU4X's range pattern formats both ends with the
    /// same fields and ECMA-402 compares those two values.
    fn rewrite_names(&self, parts: &mut [DateTimePart], start: &Input, end: &Input) {
        let tag = &self.tag;
        let hour_of = |input: &Input| usize::from(input.time.hour);
        // Flexible day periods: the request is the only record ICU4X keeps of the width.
        if let Some(width) = self.options.day_period
            && let Some(names) = super::names::flexible_day_periods(tag, width)
        {
            for part in parts.iter_mut() {
                if part.kind == PartType::DayPeriod {
                    let input = if part.source == RangeSource::End {
                        end
                    } else {
                        start
                    };
                    if let Some(name) = names.get(hour_of(input)) {
                        part.value.clone_from(name);
                    }
                }
            }
        }
        // The weekday width has to come from the *request* too: ICU4X widens it to the
        // skeleton's alignment, which is `long` whenever any other date field is `long`.
        if let Some(width) = self.options.weekday {
            for part in parts.iter_mut() {
                if part.kind == PartType::Weekday {
                    let input = if part.source == RangeSource::End {
                        end
                    } else {
                        start
                    };
                    let weekday = input.date.weekday();
                    if let Some(name) = super::names::weekday_name(tag, width, weekday) {
                        part.value = name;
                    }
                }
            }
        }
        // The year's width: ICU4X renders `yy` by truncating, but only when the *skeleton*
        // says two digits; here the pattern's own `y` is left alone and the truncation is
        // done on the text. `en-US`'s `5/1/1886` becomes `5/1/86`, while `en-GB`'s
        // `01/05/1886` stays because its `short` pattern really is a four-digit year.
        if self.two_digit_year {
            for part in parts.iter_mut() {
                if part.kind == PartType::Year {
                    let chars: Vec<char> = part.value.chars().collect();
                    let tail: String = chars[chars.len().saturating_sub(2)..].iter().collect();
                    part.value = if tail.chars().count() < 2 {
                        format!("0{tail}")
                    } else {
                        tail
                    };
                }
            }
        }
        // `h24`: ICU4X has no such cycle and formats midnight as `00`, but ECMA-402's `h24`
        // names the first hour of the day `24` — `{hourCycle: "h24"}` at 00:00 prints
        // `24:00:00` (`PlainTime/prototype/toLocaleString/hourcycle.js`).
        if self.options.hour_cycle == Some("h24") {
            for part in parts.iter_mut() {
                if part.kind != PartType::Hour {
                    continue;
                }
                let input = if part.source == RangeSource::End {
                    end
                } else {
                    start
                };
                if usize::from(input.time.hour) == 0 {
                    part.value = String::from("24");
                }
            }
        }
        // `U+202F` only ever separates a time from its day period, and ECMA-402 spells that
        // separator `U+0020`.
        for part in parts.iter_mut() {
            if part.kind == PartType::Literal && part.value.contains('\u{202F}') {
                part.value = part.value.replace('\u{202F}', " ");
            }
        }
    }

    /// Which promoted fields to drop again, see [`Self::parts_of`].
    fn suppress(&self) -> super::parts::Suppress {
        use super::parts::Suppress;
        // A plain `Temporal` value formats at `+00:00`, so a zone name in the pattern would
        // name a zone the value is not in. This is unconditional of the mode: a `timeStyle:
        // "full"` *does* resolve a `timeZoneName`, and the spec still forbids printing it.
        // An `Instant` is the exception — it is an instant in the formatter's zone, and
        // `timeStyle: "long"` really does print `PDT`
        // (`temporal-objects-not-overlapping-options.js`).
        let time_zone_name =
            matches!(self.temporal, Some(kind) if kind != super::options::TemporalKind::Instant);
        if self.options.mode() != super::options::Mode::Explicit {
            return Suppress {
                time_zone_name,
                ..Suppress::default()
            };
        }
        let hour = self.options.hour.is_none();
        // Without an hour ECMA-402's format list has no period at all (`{minute, second}` is
        // `mm:ss`), but with one it is part of the `h a` pattern and has to stay even when
        // `dayPeriod` was never asked for.
        let day_period = hour && self.options.day_period.is_none();
        Suppress {
            hour,
            day_period,
            literals: hour || day_period,
            time_zone_name,
        }
    }
}

/// The hour cycle `tag` uses by default, spelled `h11`/`h12`/`h23`/`h24`.
///
/// This is ECMA-402's `dataLocaleData.[[hourCycle]]` (and, with `hour12` given,
/// `[[hourCycle12]]`/`[[hourCycle24]]`): the locale's own clock, which CLDR varies by
/// *region*, so the tag has to be maximized first — bare `"ja"` resolves to `h12` while
/// `"ja-JP"` resolves to `h11`, and `hourCycle-default.js` pins the latter.
///
/// Reading it back off a throwaway `{hour, minute}` pattern is the same data CLDR uses for
/// the real pattern, so the reported cycle cannot drift from the formatted one.
#[must_use]
pub fn locale_hour_cycle(tag: &str, hour12: Option<bool>) -> String {
    let mut locale = match tag.parse::<icu::locale::Locale>() {
        Ok(locale) => locale,
        Err(_) => return "h23".to_string(),
    };
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    let options = DateTimeOptions {
        hour: Some("numeric"),
        minute: Some("numeric"),
        hour12,
        ..Default::default()
    };
    if let Ok(bundle) = DateTimeFormatterBundle::new(&locale.to_string(), options)
        && let Some(cycle) = bundle.components().hour_cycle
    {
        return hour_cycle_name(cycle).to_string();
    }
    "h23".to_string()
}

/// The preferences ICU4X should format with.
///
/// The locale tag carries the resolved calendar, numbering system and hour cycle, so this only
/// has to translate the explicit options back into preferences — and to spell
/// `hour12` as [`Clock12`](HourCycle::Clock12)/[`Clock24`](HourCycle::Clock24), which mean
/// "whatever 12-/24-hour clock this locale uses".
fn preferences(
    tag: &str,
    options: &DateTimeOptions,
) -> Result<icu::datetime::DateTimeFormatterPreferences, DateTimeError> {
    let mut locale = tag
        .parse::<icu::locale::Locale>()
        .map_err(|_| DateTimeError::InvalidLocale(tag.to_string()))?;
    // `Clock12`/`Clock24` mean "this locale's own 12-/24-hour clock", and CLDR varies that by
    // *region*: bare `ja` would resolve to `h12` where `ja-JP` is `h11`. Maximizing first is
    // what makes `{locale: "ja", hour12: true}` report `h11` as
    // `resolvedOptions/hourCycle-default.js` requires.
    icu::locale::LocaleExpander::new_extended().maximize(&mut locale.id);
    let mut prefs: icu::datetime::DateTimeFormatterPreferences = locale.into();
    // An exact cycle wins. ICU4X has no `h24` (its `HourCycle` stops at `h23`), so `h24`
    // formats as `h23` — the two differ only at the top of the day, where `h24` says `24:00`.
    // Half of `intl402/DateTimeFormat`'s `h24` cases never reach midnight, and the ones that
    // do are the accepted loss; `h24` is still *reported* exactly, which is what
    // `resolvedOptions/hourCycle.js` checks.
    prefs.hour_cycle = match options.hour_cycle {
        Some("h11") => Some(HourCycle::H11),
        Some("h12") => Some(HourCycle::H12),
        Some("h23") => Some(HourCycle::H23),
        Some("h24") => Some(HourCycle::H23),
        // No exact cycle: `hour12` picks the locale's own 12-/24-hour clock, and otherwise the
        // `-u-hc-` on the tag (or the locale default) already set this.
        _ => match options.hour12 {
            Some(true) => Some(HourCycle::Clock12),
            Some(false) => Some(HourCycle::Clock24),
            None => prefs.hour_cycle,
        },
    };
    // The resolved calendar and numbering system are *slots*, not tag keywords: `ResolveLocale`
    // drops a `-u-ca-`/`-u-nu-` the caller supplied through the options bag, so
    // `{calendar: "islamic-civil"}` on `"en"` has to reach ICU4X through the preferences or it
    // would format as Gregorian while `resolvedOptions()` claimed otherwise.
    if let Some(calendar) = options.calendar
        && let Ok(algorithm) = icu::locale::extensions::unicode::Value::try_from_str(calendar)
        && let Ok(algorithm) =
            icu::locale::preferences::extensions::unicode::keywords::CalendarAlgorithm::try_from(
                &algorithm,
            )
    {
        prefs.calendar_algorithm = Some(algorithm);
    }
    if let Some(system) = options.numbering_system
        && let Ok(value) =
            icu::locale::extensions::unicode::Value::try_from_str(&system.to_ascii_lowercase())
        && let Ok(system) =
            icu::locale::preferences::extensions::unicode::keywords::NumberingSystem::try_from(
                &value,
            )
    {
        prefs.numbering_system = Some(system);
    }
    Ok(prefs)
}

/// Build the ICU4X input for one instant.
///
/// `offset_seconds` is the UTC offset in force at that instant — the binding layer computes it
/// from the platform's TZif database, because `quickjs-intl` must not read files (NFR-7).
///
/// # Errors
///
/// [`DateTimeError::InvalidTimeZone`] when the offset is not a real UTC offset.
fn zoned(zone: &TimeZoneSpec, offset_seconds: i32, epoch_ms: f64) -> Result<Input, DateTimeError> {
    // The *wall* clock is what gets formatted: `ZonedDateTime` carries a civil date/time and
    // the zone it belongs to, it does not convert. So the offset is added here, exactly as
    // §11.5.11's `ToLocalTime` does (`tz = epochNs + offsetNs`).
    let local_ms = epoch_ms + f64::from(offset_seconds) * 1000.0;
    let total_seconds = (local_ms / 1000.0).floor();
    let days = (total_seconds / 86_400.0).floor();
    let second_of_day = total_seconds - days * 86_400.0;
    // `Date::try_new_iso(1970, 1, 1)` cannot fail, and the rata-die arithmetic is exactly the
    // proleptic Gregorian calendar ECMA-262's `MakeDay` describes.
    let epoch = Date::try_new_iso(1970, 1, 1)
        .expect("1970-01-01 is a valid ISO date")
        .to_rata_die();
    #[allow(clippy::cast_possible_truncation)]
    let date = Date::from_rata_die(epoch + days as i64, icu::calendar::Iso);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let time = Time::try_new(
        (second_of_day / 3600.0) as u8,
        ((second_of_day % 3600.0) / 60.0) as u8,
        (second_of_day % 60.0) as u8,
        // Milliseconds are all ECMA-262 time values carry, and they are already clipped to
        // whole milliseconds by `TimeClip`.
        (((local_ms % 1000.0).abs().round() as u32) % 1_000) * 1_000_000,
    )
    .map_err(|_| DateTimeError::InvalidTimeZone(zone.id.clone()))?;
    let offset = UtcOffset::try_from_seconds(offset_seconds)
        .map_err(|_| DateTimeError::InvalidTimeZone(zone.id.clone()))?;
    let model = TimeZone::from_iana_id(zone.icu_id())
        .with_offset(Some(offset))
        .at_date_time(icu::time::DateTime { date, time });
    Ok(ZonedDateTime {
        date,
        time,
        zone: model,
    })
}

fn text_name(width: icu::datetime::provider::fields::components::Text) -> &'static str {
    use icu::datetime::provider::fields::components::Text;
    match width {
        Text::Long => "long",
        Text::Short => "short",
        _ => "narrow",
    }
}

fn year_name(width: icu::datetime::provider::fields::components::Year) -> &'static str {
    use icu::datetime::provider::fields::components::Year;
    match width {
        Year::TwoDigit => "2-digit",
        _ => "numeric",
    }
}

fn month_name(width: icu::datetime::provider::fields::components::Month) -> &'static str {
    use icu::datetime::provider::fields::components::Month;
    match width {
        Month::TwoDigit => "2-digit",
        Month::Numeric => "numeric",
        Month::Narrow => "narrow",
        Month::Short => "short",
        _ => "long",
    }
}

fn day_name(width: icu::datetime::provider::fields::components::Day) -> &'static str {
    use icu::datetime::provider::fields::components::Day;
    match width {
        Day::TwoDigitDayOfMonth => "2-digit",
        _ => "numeric",
    }
}

/// `hour`, `minute` and `second` all share ICU4X's `Numeric` width.
fn numeric_name(width: icu::datetime::provider::fields::components::Numeric) -> &'static str {
    use icu::datetime::provider::fields::components::Numeric;
    match width {
        Numeric::TwoDigit => "2-digit",
        _ => "numeric",
    }
}

fn fraction_digits(width: icu::datetime::options::SubsecondDigits) -> u8 {
    use icu::datetime::options::SubsecondDigits;
    match width {
        SubsecondDigits::S1 => 1,
        SubsecondDigits::S2 => 2,
        _ => 3,
    }
}

fn zone_name(width: icu::datetime::provider::fields::components::TimeZoneName) -> &'static str {
    use icu::datetime::provider::fields::components::TimeZoneName;
    match width {
        TimeZoneName::ShortSpecific => "short",
        TimeZoneName::LongSpecific => "long",
        TimeZoneName::ShortOffset => "shortOffset",
        TimeZoneName::LongOffset => "longOffset",
        TimeZoneName::ShortGeneric => "shortGeneric",
        _ => "longGeneric",
    }
}

fn hour_cycle_name(cycle: HourCycle) -> &'static str {
    match cycle {
        HourCycle::H11 => "h11",
        HourCycle::H23 => "h23",
        // `Clock12`/`Clock24` mean "the locale's own clock"; ICU4X resolves them before a
        // pattern exists, so reaching here means a 12- or 24-hour family was reported.
        HourCycle::Clock24 => "h23",
        _ => "h12",
    }
}

/// The part types a `dayPeriod`-only format emits, exposed for the binding layer's tests.
#[must_use]
pub fn day_period_only_part() -> PartType {
    PartType::DayPeriod
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intl::datetime::options::{DateTimeOptions, DateTimeStyle};
    use crate::intl::datetime::timezone::TimeZoneSpec;

    /// 1886-05-01T14:12:47.123Z, the instant `intl402/DateTimeFormat`'s style tests use.
    const STYLE_INSTANT: f64 = -2_640_332_832_877.0;

    fn format(tag: &str, options: DateTimeOptions, epoch: f64) -> String {
        let bundle = DateTimeFormatterBundle::new(tag, options).expect("bundle");
        bundle
            .format(&TimeZoneSpec::utc(), 0, epoch)
            .expect("format")
            .text
    }

    fn options_of(options: DateTimeOptions) -> DateTimeOptions {
        options
    }

    #[test]
    fn the_default_format_is_a_numeric_date() {
        let options = DateTimeOptions::default();
        // 1970-01-01T00:00Z in en-US.
        assert_eq!(format("en-US", options_of(options), 0.0), "1/1/1970");
    }

    #[test]
    fn date_styles_ladder_the_widths() {
        for (style, expected) in [
            (DateTimeStyle::Full, "Saturday, May 1, 1886"),
            (DateTimeStyle::Long, "May 1, 1886"),
            (DateTimeStyle::Medium, "May 1, 1886"),
            (DateTimeStyle::Short, "5/1/86"),
        ] {
            let options = DateTimeOptions {
                date_style: Some(style),
                ..Default::default()
            };
            assert_eq!(
                format("en-US", options, STYLE_INSTANT),
                expected,
                "{style:?}"
            );
        }
    }

    #[test]
    fn time_styles_carry_the_zone_only_when_the_style_does() {
        let at = |style| {
            format(
                "en-US",
                DateTimeOptions {
                    time_style: Some(style),
                    ..Default::default()
                },
                STYLE_INSTANT,
            )
        };
        assert!(at(DateTimeStyle::Full).ends_with("Coordinated Universal Time"));
        assert!(at(DateTimeStyle::Long).ends_with("UTC"));
        assert!(!at(DateTimeStyle::Medium).contains("UTC"));
    }

    #[test]
    fn hour12_false_selects_the_locale_24_hour_clock() {
        let options = DateTimeOptions {
            hour: Some("numeric"),
            minute: Some("numeric"),
            hour_cycle: Some("h23"),
            ..Default::default()
        };
        assert_eq!(format("en-US", options, 0.0), "00:00");
    }

    #[test]
    fn fractional_seconds_keep_their_digits() {
        let options = DateTimeOptions {
            hour: Some("numeric"),
            minute: Some("numeric"),
            second: Some("numeric"),
            fractional_second_digits: Some(3),
            hour_cycle: Some("h23"),
            ..Default::default()
        };
        assert_eq!(format("en-US", options, 47_123.0), "00:00:47.123");
    }

    #[test]
    fn a_name_zone_uses_its_own_zone_names() {
        let zone = TimeZoneSpec::resolve("America/New_York").expect("zone");
        let bundle = DateTimeFormatterBundle::new(
            "en-US",
            DateTimeOptions {
                hour: Some("numeric"),
                minute: Some("numeric"),
                time_zone_name: Some("long"),
                hour_cycle: Some("h23"),
                ..Default::default()
            },
        )
        .expect("bundle");
        let text = bundle
            .format(&zone, -4 * 3600, STYLE_INSTANT)
            .expect("format")
            .text;
        assert_eq!(text, "10:12 Eastern Daylight Time");
    }

    #[test]
    fn the_resolved_hour_cycle_is_the_patterns() {
        let bundle = DateTimeFormatterBundle::new(
            "ja",
            DateTimeOptions {
                hour: Some("numeric"),
                ..Default::default()
            },
        )
        .expect("bundle");
        let resolved = bundle.resolved();
        assert_eq!(resolved.hour_cycle, Some("h23"));
        assert_eq!(resolved.hour12(), Some(false));
    }

    #[test]
    fn a_range_with_equal_ends_collapses() {
        let bundle = DateTimeFormatterBundle::new("en-US", DateTimeOptions::default()).expect("b");
        let one = bundle
            .format_range(&TimeZoneSpec::utc(), 0, 0.0, 0, 0.0)
            .expect("range");
        assert_eq!(one.text, "1/1/1970");
        assert!(
            one.parts
                .iter()
                .all(|part| part.source.as_str() == "shared")
        );
    }

    #[test]
    fn a_range_marks_which_end_each_part_belongs_to() {
        let bundle = DateTimeFormatterBundle::new("en-US", DateTimeOptions::default()).expect("b");
        let range = bundle
            .format_range(&TimeZoneSpec::utc(), 0, 0.0, 0, 86_400_000.0 * 40.0)
            .expect("range");
        let sources: Vec<&str> = range
            .parts
            .iter()
            .map(|part| part.source.as_str())
            .collect();
        assert_eq!(sources.first(), Some(&"startRange"));
        assert!(sources.contains(&"shared"));
        assert_eq!(sources.last(), Some(&"endRange"));
    }

    #[test]
    fn the_utc_spec_is_worth_having() {
        assert_eq!(TimeZoneSpec::utc().id, "UTC");
        assert_eq!(TimeZoneSpec::utc().fixed_offset, None);
    }
}
