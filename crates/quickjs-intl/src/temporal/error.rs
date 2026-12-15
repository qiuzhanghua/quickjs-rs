//! Why a `Temporal` operation failed, in the three shapes the specification uses.
//!
//! `Temporal` throws exactly three error classes and which one it throws is asserted by
//! hundreds of cases (`assert.throws(RangeError, …)` against `assert.throws(TypeError, …)`),
//! so a single `Result<_, ()>` would be a design that cannot be bound correctly.
//!
//! The mapping starts from [`temporal_rs::TemporalError`], which carries a kind of its own.
//! It is re-done here rather than re-exported for the same reason [`Instant`](super::Instant)
//! wraps `temporal_rs::Instant`: the engine must not name a third-party type, and an
//! upgrade that changed `temporal_rs`'s error taxonomy should break one small `match`
//! instead of every call site.

use core::fmt;

/// Which error class the specification requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// `TypeError` — the wrong *kind* of argument, or a receiver without the internal slot.
    Type,
    /// `RangeError` — the right kind of argument, outside the representable range or an
    /// invalid calendar value. This is the common one: every parse failure is a
    /// `RangeError`, because the argument was a usable string and its *content* was not.
    Range,
    /// `SyntaxError` — only from the `ToBigInt` conversion `Temporal.Instant`'s constructor
    /// performs on its argument (`new Temporal.Instant("abc123")`).
    Syntax,
}

/// A failed `Temporal` operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemporalError {
    kind: ErrorKind,
    message: &'static str,
}

impl TemporalError {
    /// The error class.
    #[must_use]
    pub const fn kind(self) -> ErrorKind {
        self.kind
    }

    /// A short English message, passed through to `error.message`.
    #[must_use]
    pub const fn message(self) -> &'static str {
        self.message
    }

    /// A `TypeError`, for the errors this crate raises itself.
    #[must_use]
    pub const fn type_error(message: &'static str) -> Self {
        Self {
            kind: ErrorKind::Type,
            message,
        }
    }

    /// A `RangeError`, for the errors this crate raises itself.
    #[must_use]
    pub const fn range_error(message: &'static str) -> Self {
        Self {
            kind: ErrorKind::Range,
            message,
        }
    }
}

impl fmt::Display for TemporalError {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(sink, "{}: {}", self.kind_name(), self.message)
    }
}

impl TemporalError {
    /// The JavaScript class name, which is what a caller matches on.
    #[must_use]
    pub const fn kind_name(self) -> &'static str {
        match self.kind {
            ErrorKind::Type => "TypeError",
            ErrorKind::Range => "RangeError",
            ErrorKind::Syntax => "SyntaxError",
        }
    }
}

impl From<temporal_rs::TemporalError> for TemporalError {
    fn from(error: temporal_rs::TemporalError) -> Self {
        // `temporal_rs`'s `Generic` and `Assert` kinds are its internal catch-alls; nothing
        // reachable from the public API should produce them, and mapping them onto the
        // closest class keeps a bug there from becoming an untyped engine error.
        let kind = match error.kind() {
            temporal_rs::error::ErrorKind::Type => ErrorKind::Type,
            temporal_rs::error::ErrorKind::Syntax => ErrorKind::Syntax,
            temporal_rs::error::ErrorKind::Range
            | temporal_rs::error::ErrorKind::Generic
            | temporal_rs::error::ErrorKind::Assert => ErrorKind::Range,
        };
        Self {
            kind,
            message: error.into_message(),
        }
    }
}

/// The `temporal_rs` result type, converted.
pub(crate) trait IntoOurResult<T> {
    /// Convert, keeping the message.
    fn ours(self) -> Result<T, TemporalError>;
}

impl<T> IntoOurResult<T> for temporal_rs::TemporalResult<T> {
    fn ours(self) -> Result<T, TemporalError> {
        self.map_err(TemporalError::from)
    }
}
