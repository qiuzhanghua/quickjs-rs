//! The `Temporal` proposal.
//!
//! Phase A of `docs/m13-plan.md` covers `Temporal.Instant` and `Temporal.Now` (538 cases).
//! This module holds the parts whose signatures name a `temporal_rs` type — the binding
//! layer that turns them into JS objects lives in `quickjs-pure`, on the other side of the
//! dependency boundary.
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

pub use duration::Duration;
pub use error::{ErrorKind, TemporalError};
pub use instant::Instant;
pub use now::{IsoFields, Now, ZonedFields};
pub use options::{FractionalSecondDigits, ToStringOptions};
pub use plain::{PlainDate, PlainDateTime, PlainMonthDay, PlainTime, PlainYearMonth, TimeFields};
