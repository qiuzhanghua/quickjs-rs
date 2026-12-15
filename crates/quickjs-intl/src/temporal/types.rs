//! The `temporal_rs` types the binding layer has to name, re-exported under our own names.
//!
//! The binding layer lives in `quickjs-pure`, which must not depend on `temporal_rs`: the
//! third-party code sits behind `quickjs-intl` precisely so that
//! `scripts/check-no-engine-deps.sh` can assert the engine's closure stays empty. But a
//! binding layer that reads an options bag and hands the result to an algorithm *does* have
//! to name the option types — `RoundingOptions` is what `Instant::round` takes.
//!
//! So those types are re-exported here, once. An upgrade that renames `Unit::Microsecond`
//! breaks this file rather than a dozen call sites, and adding a `temporal_rs` import to the
//! engine remains impossible.

pub use temporal_rs::fields::{CalendarFields, DateTimeFields, YearMonthCalendarFields};
pub use temporal_rs::options::{
    DifferenceSettings, Disambiguation, DisplayCalendar, DisplayOffset, DisplayTimeZone,
    OffsetDisambiguation, Overflow, RoundingIncrement, RoundingMode, RoundingOptions,
    ToStringRoundingOptions, Unit,
};
pub use temporal_rs::partial::{
    PartialDate, PartialDateTime, PartialDuration, PartialTime, PartialYearMonth,
};
pub use temporal_rs::provider::TransitionDirection;
pub use temporal_rs::{Calendar, MonthCode, TimeZone, UtcOffset};
