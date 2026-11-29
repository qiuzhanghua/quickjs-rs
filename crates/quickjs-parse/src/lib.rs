//! `quickjs-parse` — ECMAScript 2025 lexer, AST and parser.
//!
//! Milestone status: **the lexer is complete (M1a)**; the AST and parser are the
//! next step and do not exist yet.
//!
//! ```no_run
//! use js_parse::{Lexer, TokenKind};
//!
//! let mut lexer = Lexer::new("let answer = 0x2a + 1_000;");
//! let mut kinds = Vec::new();
//! loop {
//!     let token = lexer.next_token().expect("valid source");
//!     let done = matches!(token.kind, TokenKind::Eof);
//!     kinds.push(token.kind);
//!     if done {
//!         break;
//!     }
//! }
//! assert_eq!(kinds.len(), 8);
//! ```
//!
//! # Known limitation
//!
//! String values are Rust `String`s, so a lone surrogate (`"\ud800"`) cannot be
//! represented yet: it is decoded to U+FFFD. QuickJS keeps UTF-16 code units
//! and reports `"\ud800".length === 1`, so the string representation must gain
//! WTF-8 (or UTF-16) support in the `js-value` milestone. This is tracked as a
//! `TODO(js-value)` and only affects lone surrogates, never well-formed text.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod ast;

/// Whether `source` should be evaluated as a module, decided the way `qjs` decides.
///
/// This is a question about source text rather than about the engine — `qjs` asks it to
/// pick between two eval modes and `qjsc` asks it to pick between two output shapes — so
/// it lives here, where both can reach it without linking an interpreter.
///
/// The rule is deliberately shallow: the **first token** must be `import` or `export`
/// (an `import` followed by `.` or `(` is `import.meta` or `import()`, both of which are
/// expressions, so a script may use them). Nothing else makes a file a module.
///
/// It has to be this shallow to match the reference, and the difference is observable:
/// a file that merely *mentions* `import.meta` further down is a script, so it fails with
/// "import.meta only valid in module code" rather than silently becoming a module.
pub fn is_module_source(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut index = 0;
    // A shebang line is not code.
    if bytes.starts_with(b"#!") {
        while index < bytes.len() && bytes[index] != b'\n' {
            index += 1;
        }
    }
    loop {
        // Whitespace.
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if bytes[index..].starts_with(b"//") {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index..].starts_with(b"/*") {
            index += 2;
            while index < bytes.len() && !bytes[index..].starts_with(b"*/") {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }
        break;
    }
    let rest = &source[index.min(source.len())..];
    let word = |w: &str| -> Option<&str> { rest.strip_prefix(w) };
    if let Some(tail) = word("export") {
        // `exportedThing` is an identifier, not the keyword.
        return !tail.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$');
    }
    if let Some(tail) = word("import") {
        if tail.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$') {
            return false;
        }
        let tail = tail.trim_start();
        // `import.meta` and `import(...)` are expressions.
        if tail.starts_with('.') || tail.starts_with('(') {
            return false;
        }
        return true;
    }
    false
}

mod error;
mod lexer;
pub mod parser;
mod token;
mod unicode_id;

pub use error::{LexError, ParseError, Result, SyntaxError};
pub use lexer::Lexer;
pub use parser::{
    EvalContext, Parser, parse_eval_script, parse_eval_script_in, parse_expression, parse_module,
    parse_script, parse_script_strict, parse_suspensible_global_eval, parse_suspensible_script,
};

/// Parser configuration constants and helpers.
pub mod parser_limits {
    pub use crate::parser::DEFAULT_MAX_DEPTH;
}
pub use token::{
    BigIntLiteral, Keyword, NumberLiteral, Position, Punct, Span, TemplateKind, TemplateToken,
    Token, TokenKind,
};
