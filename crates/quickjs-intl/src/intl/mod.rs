//! ECMA-402 `Intl`.
//!
//! Phase A ships the parts that need **no locale data**: the `Intl` namespace's shared
//! operations, [`locale`] canonicalization, and the option-reading helpers the format
//! constructors will use in phases B and C. The formats themselves arrive later, and they
//! all take a [`LocaleId`](locale::LocaleId) from here.
//!
//! The split matters for the size budget: `docs/m14-plan.md` §5 puts the whole of phase A
//! at +92 KB because it only touches `icu::locale` and `icu::decimal`, and the heavy tables
//! (`datetime`, `calendar`, `collator`) are not linked until something references them.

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
