//! The `Temporal` proposal.
//!
//! `Temporal` is implemented and ships with 1.0.0. This module holds the parts whose
//! signatures name a `temporal_rs` type; the binding layer that turns them into JS objects
//! lives in `quickjs-pure`, on the other side of the dependency boundary, and is visible to
//! JS only with the `temporal` feature and `--experimental`. The plan and completion record
//! are in `docs/m13-plan.md`.
//!
//! # Why the split is where it is
//!
//! The rule is mechanical: **whichever side needs the engine's `Value` goes in
//! `quickjs-pure`**. Argument coercion, option-bag reading (whose *order* is asserted by
//! test262), property descriptors and internal slots all need it; the calendar and
//! time-zone arithmetic does not. `temporal_rs` itself sits on the far side because a
//! `Cargo.toml` only allows third-party code in this crate, and `scripts/check-no-engine-deps.sh`
//! asserts that.
//!
//! That is why [`Instant::to_iso_string`] takes a [`options::ToStringOptions`] and not a
//! `Value`: the bag has already been read by the time anything here sees it.

pub mod duration;
pub mod error;
pub mod instant;
pub mod now;
pub mod options;
pub mod plain;
pub mod types;
pub mod zoned;

pub use duration::Duration;
pub use error::{ErrorKind, TemporalError};
pub use instant::Instant;
pub use now::{IsoFields, Now, ZonedFields};
pub use options::{FractionalSecondDigits, ToStringOptions};
pub use plain::{PlainDate, PlainDateTime, PlainMonthDay, PlainTime, PlainYearMonth, TimeFields};
pub use zoned::ZonedDateTime;

/// `ToRelativeTemporalObject`: the start point a calendar-bearing `Duration` needs.
///
/// `Temporal.Duration.prototype.total`/`compare` are the only operations that take one, and a
/// duration with any calendar field (`years`, `months`, `weeks`) cannot be answered without it
/// — `P1M` has no length until a date says which month.
#[derive(Debug, Clone)]
pub enum RelativeTo {
    /// A wall-clock date, i.e. `Temporal.PlainDate`/`PlainDateTime` read as one.
    PlainDate(PlainDate),
    /// A date in a time zone, i.e. a `Temporal.ZonedDateTime` or an offset string.
    ZonedDateTime(ZonedDateTime),
}

impl RelativeTo {
    /// The `temporal_rs` value the arithmetic takes.
    pub(crate) fn into_rs(self) -> temporal_rs::options::RelativeTo {
        match self {
            Self::PlainDate(date) => temporal_rs::options::RelativeTo::PlainDate(date.into_rs()),
            Self::ZonedDateTime(zoned) => {
                temporal_rs::options::RelativeTo::ZonedDateTime(zoned.into_rs())
            }
        }
    }
}

/// `ToRelativeTemporalObject` for a **string** — the shape every caller ends up at.
///
/// The reference accepts a property bag too, but the bag's fields are the same ones a string
/// spells, and a `PlainDate`/`ZonedDateTime` value has a `toString` that produces exactly this
/// grammar, so the binding layer's `ToPrimitive` lands here either way.
///
/// # Errors
///
/// `RangeError` when the text is not an ISO date, date-time or zoned date-time, or when the
/// date it names is outside the representable range.
pub fn relative_to_from_str(text: &str) -> Result<RelativeTo, TemporalError> {
    plain::reject_intl_only_annotation(text)?;
    // The `compiled_data` wrapper, not the `_with_provider` form: `TZ_PROVIDER` is private to
    // `temporal_rs`, and this function is exactly what the public wrapper exists for.
    let inner =
        temporal_rs::options::RelativeTo::try_from_str(text).map_err(TemporalError::from)?;
    Ok(match inner {
        temporal_rs::options::RelativeTo::PlainDate(date) => {
            RelativeTo::PlainDate(PlainDate::from_rs(date))
        }
        temporal_rs::options::RelativeTo::ZonedDateTime(zoned) => {
            RelativeTo::ZonedDateTime(ZonedDateTime::from_rs(zoned))
        }
    })
}
