//! What `Intl` / `Temporal` support this build actually contains.
//!
//! The engine has to answer two questions that look the same and are not:
//!
//! * *Was this compiled in?* — a property of the build, known at compile time, and the
//!   answer to "does `--experimental` have anything to switch on".
//! * *Is it switched on?* — `Context::set_experimental`, plus the compile-time answer.
//!
//! Keeping them apart is what lets the C-reference behaviour be reproduced exactly: the
//! reference compiles `intl/` in unconditionally (`CONFIG_TEMPORAL_INTL=y` in its
//! `Makefile`) and still answers `typeof Intl === "undefined"` until `--experimental`. A
//! single `cfg!` at the call site would collapse the two and make `--experimental` look
//! like it does nothing.
//!
//! # Why an empty module instead of `cfg!`
//!
//! `quickjs-intl` is an optional dependency: with no feature it does not exist at all, so
//! there is no `quickjs_intl::Enabled` to ask. The `cfg` has to live somewhere, and putting
//! it in one two-function module means the rest of the engine never mentions a feature
//! name — the same reason `sys` exists for the host layer.

/// Whether the `intl` feature was compiled in.
#[must_use]
pub fn has_intl() -> bool {
    cfg!(feature = "intl")
}

/// Whether the `temporal` feature was compiled in.
#[must_use]
pub fn has_temporal() -> bool {
    cfg!(feature = "temporal")
}

/// Whether either was compiled in, i.e. whether `--experimental` has anything to enable.
#[must_use]
pub fn any_compiled_in() -> bool {
    has_intl() || has_temporal()
}
