//! Lexical errors.

use crate::token::Span;
use std::fmt;

/// A syntax error produced while scanning or parsing.
///
/// The message vocabulary follows the upstream QuickJS parser wherever a test
/// observes it (`unexpected character`, `unterminated string literal`, …) so
/// that the differential harness can compare messages once the parser lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// Human readable message (no position prefix).
    pub message: String,
    /// Where the error happened.
    pub span: Span,
    /// Whether the reference reports this error *without* a position.
    ///
    /// Almost every syntax error is printed as `SyntaxError: <message>` followed by
    /// `    at <file>:<line>:<column>`. A handful are not, and the difference is not
    /// cosmetic: the reference raises them from `js_resolve_module`, after parsing has
    /// succeeded, so there is no position to give —
    /// `export {a}` with no `a` prints a bare `SyntaxError: exported variable 'a' does
    /// not exist`. Our parser makes that check itself (it has the declared names in
    /// hand), so it has to say "report me like a link error" explicitly.
    pub positionless: bool,
}

impl LexError {
    /// Build an error at `span`.
    pub fn new(message: impl Into<String>, span: Span) -> LexError {
        LexError {
            message: message.into(),
            span,
            positionless: false,
        }
    }

    /// Mark this error as one the reference reports without a position.
    ///
    /// See [`SyntaxError::positionless`].
    pub fn positionless(mut self) -> LexError {
        self.positionless = true;
        self
    }

    /// 1-based line of the error.
    pub fn line(&self) -> u32 {
        self.span.start.line
    }

    /// 1-based column of the error.
    pub fn column(&self) -> u32 {
        self.span.start.column
    }
}

/// Lexical errors share the syntax error type: the engine reports both as
/// `SyntaxError`.
pub type LexError = SyntaxError;

/// Parser errors share the syntax error type.
pub type ParseError = SyntaxError;

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line(), self.column(), self.message)
    }
}

impl std::error::Error for SyntaxError {}

/// Result type used by the lexer and the parser.
pub type Result<T> = std::result::Result<T, SyntaxError>;

/// Why a lexing or parsing step failed.
///
/// `SyntaxError` is a promised struct whose fields are all public, so the out-of-memory
/// case cannot be modelled as a new variant or field there. The internal fallible path
/// reports both cases with this enum instead; the public entry points keep their
/// `Result<_, SyntaxError>` signatures and turn `OutOfMemory` into the historical abort,
/// while the hidden `*_fallible` / `try_*` entry points let the engine map it to the
/// catchable `InternalError: out of memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFail {
    /// An ordinary syntax error, with its message and position.
    Syntax(Box<SyntaxError>),
    /// A source-length-driven allocation was refused by the allocator.
    OutOfMemory,
}

impl From<SyntaxError> for ParseFail {
    fn from(error: SyntaxError) -> ParseFail {
        ParseFail::Syntax(Box::new(error))
    }
}

/// Result type of the fallible internal path (see [`ParseFail`]).
pub type PResult<T> = std::result::Result<T, ParseFail>;

/// Push onto a vector, reserving fallibly when it is full.
///
/// The parser and the compiler build every script-length-driven table through this: a raw
/// `Vec::push` calls `handle_alloc_error` on refusal, which aborts the host.
#[inline(never)]
pub(crate) fn try_push<T>(vec: &mut Vec<T>, value: T) -> PResult<()> {
    if vec.len() == vec.capacity() {
        let grow = vec.capacity().max(16);
        vec.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    vec.push(value);
    Ok(())
}

/// `to_string_lossy().into_owned()`, with the owned copy allocated fallibly.
#[inline(never)]
pub(crate) fn try_lossy(text: &crate::wtf8::Wtf8) -> PResult<String> {
    match text.as_str() {
        Some(valid) => try_string(valid),
        None => {
            let lossy = String::from_utf8_lossy(text.as_bytes());
            try_string(&lossy)
        }
    }
}

/// A one-element vector, reserved fallibly.
#[inline(never)]
pub(crate) fn try_vec1<T>(value: T) -> PResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    out.try_reserve_exact(1)
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.push(value);
    Ok(out)
}

/// Copy a `&str` into an owned `String`, fallibly.
#[inline(never)]
pub(crate) fn try_string(text: &str) -> PResult<String> {
    let mut out = String::new();
    out.try_reserve_exact(text.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.push_str(text);
    Ok(out)
}

/// Append a `&str` to a `String`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push_str(out: &mut String, text: &str) -> PResult<()> {
    if out.capacity() - out.len() < text.len() {
        let grow = text.len().max(out.capacity()).max(16);
        out.try_reserve(grow).map_err(|_| ParseFail::OutOfMemory)?;
    }
    out.push_str(text);
    Ok(())
}

/// Append one `char` to a `String`, reserving fallibly when it is full.
#[inline(never)]
pub(crate) fn try_push_char(out: &mut String, c: char) -> PResult<()> {
    let mut buffer = [0u8; 4];
    try_push_str(out, c.encode_utf8(&mut buffer))
}

/// Extend a `Vec<u16>` (code units) fallibly.
#[inline(never)]
pub(crate) fn try_extend_units(out: &mut Vec<u16>, units: &[u16]) -> PResult<()> {
    out.try_reserve(units.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.extend_from_slice(units);
    Ok(())
}

/// Append a `char`'s UTF-16 code units, fallibly.
#[inline(never)]
pub(crate) fn try_push_units_char(out: &mut Vec<u16>, c: char) -> PResult<()> {
    let mut buffer = [0u16; 2];
    try_extend_units(out, c.encode_utf16(&mut buffer))
}

/// Copy a whole slice into an owned `Vec<T: Copy>`, fallibly.
#[inline(never)]
pub(crate) fn try_copy_slice<T: Copy>(items: &[T]) -> PResult<Vec<T>> {
    let mut out: Vec<T> = Vec::new();
    out.try_reserve_exact(items.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.extend_from_slice(items);
    Ok(out)
}

/// A `fmt::Write` sink whose growth is fallible.
///
/// Formats into `String` without ever calling the standard `String` growth path (which
/// aborts on refusal). A refusal is remembered in `failed` and turned into
/// [`ParseFail::OutOfMemory`] by [`try_format`]; formatting a value into it cannot panic.
struct FallibleSink {
    out: String,
    failed: bool,
}

impl std::fmt::Write for FallibleSink {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.failed {
            return Ok(());
        }
        if try_push_str(&mut self.out, text).is_err() {
            self.failed = true;
        }
        Ok(())
    }
}

/// `format!(…)` whose result allocation is fallible.
#[inline(never)]
pub(crate) fn try_format(args: std::fmt::Arguments<'_>) -> PResult<String> {
    use std::fmt::Write as _;
    let mut sink = FallibleSink {
        out: String::new(),
        failed: false,
    };
    // Writing into `FallibleSink` only fails if the sink itself chose to, which it reports
    // through `failed` instead of `Err`.
    let _ = sink.write_fmt(args);
    if sink.failed {
        return Err(ParseFail::OutOfMemory);
    }
    Ok(sink.out)
}

/// `format!` with a fallible result, usable from any function returning [`PResult`].
macro_rules! tfmt {
    ($($arg:tt)*) => {
        crate::error::try_format(format_args!($($arg)*))?
    };
}
pub(crate) use tfmt;

/// A `Clone` whose allocation refusal is reported rather than fatal.
///
/// The parser backtracks by snapshotting, and a snapshot deep-clones the label, scope and
/// private-name tables — all sized by the source. `#[derive(Clone)]` on those would reopen
/// the abort window this batch closes, so each type implements this instead.
pub trait TryClone: Sized {
    /// Clone, reporting an allocation refusal.
    fn try_clone(&self) -> PResult<Self>;
}

impl TryClone for String {
    fn try_clone(&self) -> PResult<String> {
        try_string(self)
    }
}

impl TryClone for crate::wtf8::Wtf8 {
    fn try_clone(&self) -> PResult<crate::wtf8::Wtf8> {
        try_wtf8(self)
    }
}

macro_rules! try_clone_copy {
    ($($ty:ty),* $(,)?) => {
        $(impl TryClone for $ty {
            fn try_clone(&self) -> PResult<$ty> {
                Ok(*self)
            }
        })*
    };
}
try_clone_copy!(
    u8,
    u16,
    u32,
    u64,
    usize,
    i32,
    bool,
    char,
    f64,
    crate::token::Span,
    crate::token::Position,
    crate::token::Keyword,
    crate::token::Punct,
    crate::token::TemplateKind,
    crate::ast::MethodKind,
    crate::ast::ImportPhase,
    crate::ast::VarDeclKind
);

impl TryClone for crate::token::NumberLiteral {
    fn try_clone(&self) -> PResult<crate::token::NumberLiteral> {
        Ok(match self {
            crate::token::NumberLiteral::Int(value) => crate::token::NumberLiteral::Int(*value),
            crate::token::NumberLiteral::Float(value) => crate::token::NumberLiteral::Float(*value),
        })
    }
}

impl TryClone for crate::ast::PropKey {
    fn try_clone(&self) -> PResult<crate::ast::PropKey> {
        Ok(match self {
            crate::ast::PropKey::Str(text) => crate::ast::PropKey::Str(try_wtf8(text)?),
            crate::ast::PropKey::Num(value) => crate::ast::PropKey::Num(*value),
        })
    }
}

impl<T: TryClone> TryClone for Option<T> {
    fn try_clone(&self) -> PResult<Option<T>> {
        match self {
            Some(value) => Ok(Some(value.try_clone()?)),
            None => Ok(None),
        }
    }
}

impl<T: TryClone> TryClone for Vec<T> {
    fn try_clone(&self) -> PResult<Vec<T>> {
        let mut out: Vec<T> = Vec::new();
        out.try_reserve_exact(self.len())
            .map_err(|_| ParseFail::OutOfMemory)?;
        for item in self {
            out.push(item.try_clone()?);
        }
        Ok(out)
    }
}

impl<T: TryClone> TryClone for Box<T> {
    fn try_clone(&self) -> PResult<Box<T>> {
        Ok(Box::new((**self).try_clone()?))
    }
}

impl<A: TryClone, B: TryClone> TryClone for (A, B) {
    fn try_clone(&self) -> PResult<(A, B)> {
        Ok((self.0.try_clone()?, self.1.try_clone()?))
    }
}

impl TryClone for crate::token::Token {
    #[inline(never)]
    fn try_clone(&self) -> PResult<crate::token::Token> {
        Ok(crate::token::Token {
            kind: self.kind.try_clone()?,
            span: self.span,
            newline_before: self.newline_before,
            escaped: self.escaped,
        })
    }
}

impl TryClone for crate::token::TokenKind {
    #[inline(never)]
    fn try_clone(&self) -> PResult<crate::token::TokenKind> {
        use crate::token::TokenKind;
        Ok(match self {
            TokenKind::Eof => TokenKind::Eof,
            TokenKind::Ident(name) => TokenKind::Ident(try_string(name)?),
            TokenKind::Keyword(kw) => TokenKind::Keyword(*kw),
            TokenKind::Number(n) => TokenKind::Number(n.try_clone()?),
            TokenKind::BigInt(big) => TokenKind::BigInt(crate::token::BigIntLiteral {
                digits: try_string(&big.digits)?,
                radix: big.radix,
            }),
            TokenKind::String(text) => TokenKind::String(try_wtf8(text)?),
            TokenKind::RegExp { pattern, flags } => TokenKind::RegExp {
                pattern: try_string(pattern)?,
                flags: try_string(flags)?,
            },
            TokenKind::Template(chunk) => TokenKind::Template(crate::token::TemplateToken {
                kind: chunk.kind,
                cooked: match &chunk.cooked {
                    Some(text) => Some(try_wtf8(text)?),
                    None => None,
                },
                raw: try_string(&chunk.raw)?,
            }),
            TokenKind::Punct(p) => TokenKind::Punct(*p),
        })
    }
}

impl TryClone for crate::ast::ModuleName {
    fn try_clone(&self) -> PResult<crate::ast::ModuleName> {
        Ok(match self {
            crate::ast::ModuleName::Ident(ident) => {
                crate::ast::ModuleName::Ident(crate::ast::Ident {
                    name: try_string(&ident.name)?,
                    span: ident.span,
                })
            }
            crate::ast::ModuleName::Str(text) => crate::ast::ModuleName::Str(try_string(text)?),
        })
    }
}

/// Clone a `Wtf8` through the fallible byte copy.
#[inline(never)]
pub(crate) fn try_wtf8(value: &crate::wtf8::Wtf8) -> PResult<crate::wtf8::Wtf8> {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(bytes.len())
        .map_err(|_| ParseFail::OutOfMemory)?;
    out.extend_from_slice(bytes);
    Ok(crate::wtf8::Wtf8::from_parts(out, value.is_valid()))
}

/// Abort the way a raw `Vec::push` / `Box::new` would have, for the total public API.
///
/// The promised entry points (`parse_script`, `Parser::parse_program`, `Lexer::next_token`,
/// …) cannot report an allocation failure without changing their signature, so they keep
/// the historical behaviour of the standard library: an allocation refusal aborts.
pub(crate) fn abort_on_alloc_failure<T>(result: PResult<T>) -> Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(ParseFail::Syntax(error)) => Err(*error),
        Err(ParseFail::OutOfMemory) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<u64>())
        }
    }
}
