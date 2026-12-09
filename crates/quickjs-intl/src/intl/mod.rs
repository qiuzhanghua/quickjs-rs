//! ECMA-402 `Intl`.
//!
//! Phase 0 ships one operation, [`locale`]. The formats (`NumberFormat`,
//! `DateTimeFormat`, `Collator`, …) arrive in `docs/m14-plan.md` phase A onward, and they all
//! take a [`LocaleId`](locale::LocaleId) from here.

pub mod locale;

pub use locale::{LocaleError, LocaleId};
