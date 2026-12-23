//! ECMA-402 `Intl`.
//!
//! This module holds the locale data and operations for the `Intl` namespace. The
//! constructors, prototypes and argument coercion live in `quickjs-pure`, on the other
//! side of this crate boundary; they are visible to JS only with the `intl` feature and
//! `--experimental`.
//!
//! The split keeps this crate the only one allowed to pull third-party code. Feature and
//! dependency rules are checked by `scripts/check-no-engine-deps.sh`; the plan and
//! completion record are in `docs/m14-plan.md`.

pub mod available;
pub mod casemap;
pub mod collator;
pub mod datetime;
pub mod displaynames;
pub mod list;
pub mod locale;
pub mod locale_info;
pub mod number;
pub mod options;
pub mod plural;
pub mod relative;
pub mod segmenter;

pub use available::supported_values;
pub use casemap::{lowercase, uppercase};
pub use locale::{LocaleError, LocaleId, LocaleParts};
pub use options::{OptionError, canonicalize_unicode_extension_value};
