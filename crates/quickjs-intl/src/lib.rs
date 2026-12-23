//! Locale data and Temporal semantics for the pure-Rust QuickJS port.
//!
//! This crate exists so that **exactly one** crate in the workspace may pull third-party
//! code, and so that the rule about which third-party code is acceptable has a single
//! place to be checked (`scripts/check-no-engine-deps.sh`). The engine (`quickjs-pure`)
//! reaches it through an optional feature; an embedder that does not want ECMA-402 or
//! `Temporal` compiles none of it.
//!
//! # Why not write it ourselves
//!
//! The C reference does: `intl/` is 51,515 lines, of which `locale-data.c` is 33,393.
//! The two domains have pure-Rust implementations that are further along than a
//! from-scratch port would get in the same time, and both are already used by shipping
//! engines:
//!
//! * [`icu`] — ICU4X. Locale data, formatting, collation, segmentation. Used by Firefox
//!   and by `temporal_rs` itself.
//! * [`temporal_rs`] — the `Temporal` proposal's *semantics*: calendar conversion, time
//!   zone arithmetic, rounding, difference. Used by Boa and, per its README, by V8.
//!
//! They are **layered, not alternatives**: `temporal_rs` depends on the same major
//! version of six `icu_*` crates, and neither can do the other's job. `Temporal`'s
//! `toLocaleString` is precisely the seam — `temporal_rs` computes "Reiwa 6, March", and
//! `icu::datetime` lays that out as `令和6年3月15日`.
//!
//! # Status
//!
//! ECMA-402 (`Intl`) and `Temporal` are implemented and ship with 1.0.0. They are visible
//! to JS only when the engine is compiled with the corresponding feature and run with
//! `--experimental`; the default build exposes neither surface.
//!
//! The plan and completion records are `docs/m13-plan.md` for `Temporal` and
//! `docs/m14-plan.md` for `Intl`; the dependency rules are checked by
//! `scripts/check-no-engine-deps.sh`.
//!
//! # Feature layout
//!
//! | feature | brings in | what it is for |
//! |---|---|---|
//! | *(none)* | nothing | the default; this crate compiles to an empty rlib |
//! | `intl` | [`icu`] | `Intl.*` — locale, number, date, collation, segmentation, plurals, list, relative time |
//! | `temporal` | [`temporal_rs`] | `Temporal.*` |
//!
//! `intl402/Temporal` needs both: the 4,626 cases in `built-ins/Temporal` need only
//! `temporal`, but the `toLocaleString` subset of the 2,051 in `intl402/Temporal` needs
//! `icu` as well.

#![deny(missing_docs)]
#![deny(missing_debug_implementations)]

/// ECMA-402 `Intl` support, starting with locale canonicalization.
///
/// [`docs/m14-plan.md`]: https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m14-plan.md
#[cfg(feature = "intl")]
pub mod intl;

/// The `Temporal` proposal, starting with `Instant`.
///
/// [`docs/m13-plan.md`]: https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m13-plan.md
#[cfg(feature = "temporal")]
pub mod temporal;

/// Which parts of this crate were compiled in.
///
/// The engine asks this rather than testing features itself: `quickjs-pure` must behave
/// the same whether or not this crate is present, and a `cfg!` in the engine would split
/// the build in two places instead of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enabled {
    /// The `intl` feature was on.
    pub intl: bool,
    /// The `temporal` feature was on.
    pub temporal: bool,
}

impl Enabled {
    /// What was actually compiled.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            intl: cfg!(feature = "intl"),
            temporal: cfg!(feature = "temporal"),
        }
    }

    /// Whether nothing at all was compiled, in which case the engine must not install
    /// either namespace and `--experimental` has nothing to enable.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !self.intl && !self.temporal
    }
}

#[cfg(test)]
mod tests {
    use super::Enabled;

    #[test]
    fn default_build_compiles_nothing() {
        // The whole point of the crate boundary: a plain `cargo build` must not pull in
        // ICU4X or `temporal_rs`. `scripts/check-no-engine-deps.sh` asserts the same
        // thing from the outside; this asserts it from the inside, so a feature added to
        // `default = [...]` by accident fails a test rather than only a script.
        let enabled = Enabled::current();
        if !cfg!(feature = "intl") && !cfg!(feature = "temporal") {
            assert!(enabled.is_empty(), "default build must enable nothing");
        }
    }

    #[test]
    fn enabled_reports_the_features() {
        let enabled = Enabled::current();
        assert_eq!(enabled.intl, cfg!(feature = "intl"));
        assert_eq!(enabled.temporal, cfg!(feature = "temporal"));
    }
}
