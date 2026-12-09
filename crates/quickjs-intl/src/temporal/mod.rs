//! The `Temporal` proposal.
//!
//! Phase A of `docs/m13-plan.md` covers `Temporal.Instant` and `Temporal.Now` (533 cases).
//! This module holds the parts whose signatures name a `temporal_rs` type — the binding
//! layer that turns them into JS objects lives in `quickjs-pure`, on the other side of the
//! dependency boundary.

pub mod instant;

pub use instant::{Instant, InstantRangeError};
