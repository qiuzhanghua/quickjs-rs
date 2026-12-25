//! The lexer: ECMAScript 2025 source text to [`Token`]s.
//!
//! Two productions cannot be decided by a lexer alone and are therefore
//! re-scanned on demand, exactly like upstream `js_parse_regexp` /
//! `js_parse_template_part`:
//!
//! * a `/` is a division punctuator until the parser asks for a regular
//!   expression literal with [`Lexer::re_scan_regex`];
//! * `}` closes a block or resumes a template literal, decided by
//!   [`Lexer::re_scan_template_continue`].
//!
//! Positions are byte offsets plus 1-based line/UTF-16 column numbers, which is
//! what `SyntaxError` locations report.

use crate::error::{
    LexError, PResult, ParseFail, Result, abort_on_alloc_failure, try_extend_units, try_push_char,
    try_push_str, try_push_units_char,
};
use crate::token::{
    BigIntLiteral, Keyword, NumberLiteral, Position, Punct, Span, TemplateKind, TemplateToken,
    Token, TokenKind,
};
use crate::unicode_id::{is_id_continue, is_id_start};
use crate::wtf8::Wtf8;

/// A streaming lexer over one source text.
///
/// `Clone` is implemented deliberately: the parser snapshots the lexer to
/// backtrack (arrow-function cover grammar), and cloning is a handful of words.
#[derive(Clone)]
pub struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    column: u32,
    strict: bool,
    legacy_octal: bool,
    /// How many legacy octal escapes have been scanned since the last reset.
    ///
    /// `legacy_octal` describes the *current* token, which is enough when a directive is
    /// recognised at the top of a prologue: the offending literal is the token in hand.
    /// A function body is different — `function f() { "\1"; "use strict" }` scans the
    /// escape several tokens before the directive is seen, and the current-token flag has
    /// long been overwritten. The running count lets the parser ask "was any escape seen
    /// while this mode was in force?", which is the question the early error actually asks
    /// (§12.9.4 / Annex B B.1.2 make it about the *whole* body).
    legacy_octal_seen: u64,
    /// Whether the token just scanned spelled part of its name with a `\u` escape.
    ///
    /// It matters beyond bookkeeping: an escaped spelling is never *the* keyword, so
    /// `{\u0067et x() {}}` is not a getter and `\u0069f (x)` is not an `if`. The parser
    /// consults this through [`Token::escaped`] before matching a contextual keyword.
    saw_escape: bool,
}

/// Every punctuator, longest first so that a prefix test picks the longest form.
const PUNCTUATORS: &[(&str, Punct)] = &[
    (">>>=", Punct::UShrEq),
    ("...", Punct::Ellipsis),
    ("===", Punct::EqEqEq),
    ("!==", Punct::NotEqEq),
    ("**=", Punct::StarStarEq),
    ("<<=", Punct::ShlEq),
    (">>=", Punct::ShrEq),
    (">>>", Punct::UShr),
    ("&&=", Punct::AmpAmpEq),
    ("||=", Punct::PipePipeEq),
    ("??=", Punct::QuestionQuestionEq),
    ("=>", Punct::Arrow),
    ("&=", Punct::AmpEq),
    ("|=", Punct::PipeEq),
    ("^=", Punct::CaretEq),
    ("==", Punct::EqEq),
    ("!=", Punct::NotEq),
    ("<=", Punct::LtEq),
    (">=", Punct::GtEq),
    ("+=", Punct::PlusEq),
    ("-=", Punct::MinusEq),
    ("*=", Punct::StarEq),
    ("/=", Punct::SlashEq),
    ("%=", Punct::PercentEq),
    ("**", Punct::StarStar),
    ("++", Punct::PlusPlus),
    ("--", Punct::MinusMinus),
    ("<<", Punct::Shl),
    (">>", Punct::Shr),
    ("&&", Punct::AmpAmp),
    ("||", Punct::PipePipe),
    ("??", Punct::QuestionQuestion),
    ("?.", Punct::QuestionDot),
    ("{", Punct::LBrace),
    ("}", Punct::RBrace),
    ("(", Punct::LParen),
    (")", Punct::RParen),
    ("[", Punct::LBracket),
    ("]", Punct::RBracket),
    (";", Punct::Semicolon),
    (",", Punct::Comma),
    ("<", Punct::Lt),
    (">", Punct::Gt),
    ("+", Punct::Plus),
    ("-", Punct::Minus),
    ("*", Punct::Star),
    ("/", Punct::Slash),
    ("%", Punct::Percent),
    ("&", Punct::Amp),
    ("|", Punct::Pipe),
    ("^", Punct::Caret),
    ("!", Punct::Bang),
    ("~", Punct::Tilde),
    ("?", Punct::Question),
    (":", Punct::Colon),
    ("=", Punct::Eq),
    (".", Punct::Dot),
    ("#", Punct::Hash),
];

impl<'a> Lexer<'a> {
    /// Create a lexer positioned at the beginning of `src`.
    pub fn new(src: &'a str) -> Lexer<'a> {
        Lexer {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            column: 1,
            strict: false,
            legacy_octal: false,
            legacy_octal_seen: 0,
            saw_escape: false,
        }
    }

    /// Enable strict-mode lexical rules (octal escapes become syntax errors).
    pub fn set_strict(&mut self, strict: bool) {
        self.strict = strict;
    }

    /// Whether strict-mode lexical rules are active.
    pub fn is_strict(&self) -> bool {
        self.strict
    }

    /// Current position of the cursor.
    pub fn position(&self) -> Position {
        Position {
            offset: self.pos as u32,
            line: self.line,
            column: self.column,
        }
    }

    /// The source text being lexed.
    pub fn source(&self) -> &'a str {
        self.src
    }

    /// Whether the token most recently returned by [`Lexer::next_token`]
    /// contained an Annex B legacy octal escape (`"\101"`).
    ///
    /// The flag is reset by every `next_token` call, so it always describes the
    /// token currently held by the caller. The parser uses it because strictness
    /// is only known once the directive prologue has been read, which happens
    /// after the offending literal was already scanned.
    pub fn had_legacy_octal(&self) -> bool {
        self.legacy_octal
    }

    /// How many legacy octal escapes have been scanned since [`Lexer::reset_mode`].
    ///
    /// A counter rather than a flag because the same question is asked at two scopes: a
    /// function body starts its own count so that its own escapes are separable from the
    /// enclosing function's.
    pub fn legacy_octal_count(&self) -> u64 {
        self.legacy_octal_seen
    }

    /// Begin a fresh legacy-escape count, for a scope that is about to parse its own body.
    pub fn reset_legacy_octal_count(&mut self) {
        self.legacy_octal_seen = 0;
    }

    /// Scan the next token.
    pub fn next_token(&mut self) -> Result<Token> {
        abort_on_alloc_failure(self.try_next_token())
    }

    /// Scan the next token, reporting an allocation refusal instead of aborting.
    pub(crate) fn try_next_token(&mut self) -> PResult<Token> {
        self.legacy_octal = false;
        self.saw_escape = false;
        let newline_before = self.skip_trivia()?;
        let start = self.position();
        let Some(c) = self.peek_char() else {
            return Ok(Token {
                kind: TokenKind::Eof,
                span: Span::new(start, start),
                newline_before,
                escaped: false,
            });
        };
        let kind = self.scan_token(c)?;
        Ok(Token {
            kind,
            span: Span::new(start, self.position()),
            newline_before,
            escaped: self.saw_escape,
        })
    }

    /// Scan every remaining token (tests and tooling; the parser drives the
    /// lexer one token at a time).
    pub fn tokenize(self) -> Result<Vec<Token>> {
        abort_on_alloc_failure(self.try_tokenize())
    }

    /// Scan every remaining token, reporting an allocation refusal instead of aborting.
    pub(crate) fn try_tokenize(mut self) -> PResult<Vec<Token>> {
        let mut out = Vec::new();
        loop {
            let token = self.try_next_token()?;
            let done = token.is_eof();
            crate::error::try_push(&mut out, token)?;
            if done {
                return Ok(out);
            }
        }
    }

    // -- cursor ------------------------------------------------------------

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn peek_char_at(&self, offset: usize) -> Option<char> {
        self.src.get(self.pos + offset..)?.chars().next()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek_char()?;
        self.pos += c.len_utf8();
        match c {
            '\n' | '\u{2028}' | '\u{2029}' => {
                self.line += 1;
                self.column = 1;
            }
            '\r' => {
                // `\r\n` counts as a single line terminator: the `\n` half is
                // absorbed here so callers never see a double increment.
                if self.bytes.get(self.pos) == Some(&b'\n') {
                    self.pos += 1;
                }
                self.line += 1;
                self.column = 1;
            }
            _ => self.column += c.len_utf16() as u32,
        }
        Some(c)
    }

    pub(crate) fn reset_to(&mut self, position: Position) {
        self.pos = position.offset as usize;
        self.line = position.line;
        self.column = position.column;
    }

    fn error(&self, message: impl Into<String>, start: Position) -> ParseFail {
        LexError::new(message, Span::new(start, self.position())).into()
    }

    // -- trivia ------------------------------------------------------------

    /// Skip whitespace, line terminators and comments; report whether a line
    /// terminator was crossed.
    fn skip_trivia(&mut self) -> PResult<bool> {
        let mut newline = false;
        // A hashbang line is only allowed at offset 0 (Annex B / ES2023).
        if self.pos == 0 && self.src.starts_with("#!") {
            while let Some(c) = self.peek_char() {
                if is_line_terminator(c) {
                    break;
                }
                self.bump();
            }
        }
        loop {
            let Some(c) = self.peek_char() else {
                return Ok(newline);
            };
            match c {
                ' ' | '\t' | '\u{0b}' | '\u{0c}' => {
                    self.bump();
                }
                c if is_line_terminator(c) => {
                    newline = true;
                    self.bump();
                }
                c if c.is_whitespace() || c == '\u{feff}' => {
                    // Unicode space separators (`Zs`) and the BOM.
                    self.bump();
                }
                '/' => match self.peek_char_at(1) {
                    Some('/') => {
                        self.bump();
                        self.bump();
                        while let Some(c) = self.peek_char() {
                            if is_line_terminator(c) {
                                break;
                            }
                            self.bump();
                        }
                    }
                    Some('*') => {
                        let start = self.position();
                        self.bump();
                        self.bump();
                        loop {
                            match self.peek_char() {
                                None => return Err(self.error("unterminated comment", start)),
                                Some('*') if self.peek_char_at(1) == Some('/') => {
                                    self.bump();
                                    self.bump();
                                    break;
                                }
                                Some(c) => {
                                    if is_line_terminator(c) {
                                        newline = true;
                                    }
                                    self.bump();
                                }
                            }
                        }
                    }
                    _ => return Ok(newline),
                },
                _ => return Ok(newline),
            }
        }
    }

    // -- tokens ------------------------------------------------------------

    fn scan_token(&mut self, c: char) -> PResult<TokenKind> {
        if is_id_start(c) || c == '\\' {
            return self.scan_identifier();
        }
        if c.is_ascii_digit() {
            return self.scan_number();
        }
        match c {
            '.' if self.peek_char_at(1).is_some_and(|d| d.is_ascii_digit()) => self.scan_number(),
            '"' | '\'' => self.scan_string(c),
            '`' => {
                let start = self.position();
                self.bump();
                let chunk = self.scan_template_chunk(start, true)?;
                Ok(TokenKind::Template(chunk))
            }
            _ => self.scan_punct(c),
        }
    }

    fn scan_punct(&mut self, c: char) -> PResult<TokenKind> {
        let start = self.position();
        for (text, punct) in PUNCTUATORS {
            if !self.src[self.pos..].starts_with(text) {
                continue;
            }
            // `?.` is only a punctuator when the next character is not a
            // decimal digit (`a?.5:b` means `a ? .5 : b`).
            if *punct == Punct::QuestionDot
                && self.peek_char_at(2).is_some_and(|d| d.is_ascii_digit())
            {
                continue;
            }
            for _ in 0..text.len() {
                self.bump();
            }
            return Ok(TokenKind::Punct(*punct));
        }
        let mut message = String::new();
        try_push_str(&mut message, "unexpected character '")?;
        for escaped in c.escape_debug() {
            try_push_char(&mut message, escaped)?;
        }
        try_push_char(&mut message, '\'')?;
        Err(self.error(message, start))
    }

    // -- identifiers -------------------------------------------------------

    fn scan_identifier(&mut self) -> PResult<TokenKind> {
        let start = self.position();
        let mut name = String::new();
        let mut first = true;
        while let Some(c) = self.peek_char() {
            let ch = if c == '\\' {
                if self.peek_char_at(1) != Some('u') {
                    return Err(self.error("invalid escape sequence in identifier", start));
                }
                self.saw_escape = true;
                self.bump();
                self.bump();
                let escaped =
                    char::from_u32(self.scan_unicode_escape_body(start, EscapeContext::Ident)?)
                        .unwrap_or('\u{fffd}');
                let ok = if first {
                    is_id_start(escaped)
                } else {
                    is_id_continue(escaped)
                };
                if !ok {
                    return Err(self.error("invalid Unicode escape sequence", start));
                }
                escaped
            } else if (first && is_id_start(c)) || (!first && is_id_continue(c)) {
                self.bump();
                c
            } else {
                break;
            };
            try_push_char(&mut name, ch)?;
            first = false;
        }
        if name.is_empty() {
            return Err(self.error("unexpected character", start));
        }
        // A reserved word is a *token*, not a name, so it has exactly one spelling: an
        // escaped `\u0062reak` is not the `break` keyword. It is not a plain identifier
        // either — it may not be used as a name — but it *is* a legal `IdentifierName`,
        // which is what a property key and a member access take, so the token comes out as
        // an identifier and `Token::escaped` lets the parser tell the two apart.
        if !self.saw_escape
            && let Some(keyword) = Keyword::lookup(&name)
        {
            return Ok(TokenKind::Keyword(keyword));
        }
        Ok(TokenKind::Ident(name))
    }

    // -- numbers -----------------------------------------------------------

    fn scan_number(&mut self) -> PResult<TokenKind> {
        let start = self.position();
        // Radix prefixes.
        if self.peek_byte() == Some(b'0') {
            match self.bytes.get(self.pos + 1).map(u8::to_ascii_lowercase) {
                Some(b'x') | Some(b'o') | Some(b'b') => {
                    let radix = match self.bytes[self.pos + 1].to_ascii_lowercase() {
                        b'x' => 16,
                        b'o' => 8,
                        _ => 2,
                    };
                    self.bump();
                    self.bump();
                    let mut digits = String::new();
                    let count = self.scan_digits(radix, &mut digits, start)?;
                    if count == 0 {
                        return Err(self.error("invalid number literal", start));
                    }
                    return self.finish_radix_literal(digits, radix, start);
                }
                Some(b'0'..=b'9') => return self.scan_legacy_number(start),
                _ => {}
            }
        }

        let mut digits = String::new();
        let mut has_fraction = false;
        let mut has_exponent = false;

        // Integer part (may be empty for `.5`).
        if self.peek_char() != Some('.') {
            // `0_1`: a separator may not follow the leading zero of a decimal
            // literal — the `0` form admits no digits after it.
            if self.peek_char() == Some('0') && self.bytes.get(self.pos + 1) == Some(&b'_') {
                return Err(self.error("invalid number literal", start));
            }
            let count = self.scan_digits(10, &mut digits, start)?;
            if count == 0 {
                return Err(self.error("invalid number literal", start));
            }
        }
        if self.peek_char() == Some('.') {
            has_fraction = true;
            try_push_char(&mut digits, '.')?;
            self.bump();
            let _ = self.scan_digits(10, &mut digits, start)?;
        }
        if matches!(self.peek_char(), Some('e') | Some('E')) {
            has_exponent = true;
            try_push_char(&mut digits, 'e')?;
            self.bump();
            if matches!(self.peek_char(), Some('+') | Some('-')) {
                let sign = self.peek_char().expect("checked above");
                try_push_char(&mut digits, sign)?;
                self.bump();
            }
            let mut exponent = String::new();
            let count = self.scan_digits(10, &mut exponent, start)?;
            if count == 0 {
                return Err(self.error("invalid number literal", start));
            }
            try_push_str(&mut digits, &exponent)?;
        }
        if self.peek_char() == Some('n') {
            if has_fraction || has_exponent {
                return Err(self.error("invalid BigInt literal", start));
            }
            self.bump();
            self.ensure_literal_boundary(start)?;
            return Ok(TokenKind::BigInt(BigIntLiteral { digits, radix: 10 }));
        }
        self.ensure_literal_boundary(start)?;
        Ok(TokenKind::Number(number_from_decimal(&digits)))
    }

    /// `0` followed by more digits: legacy octal (`017`) or a
    /// NonOctalDecimalIntegerLiteral (`019`), both Annex B.
    fn scan_legacy_number(&mut self, start: Position) -> PResult<TokenKind> {
        let mut text = String::new();
        let mut all_octal = true;
        while let Some(c) = self.peek_char() {
            if !c.is_ascii_digit() {
                break;
            }
            if c > '7' {
                all_octal = false;
            }
            try_push_char(&mut text, c)?;
            self.bump();
        }
        if matches!(self.peek_char(), Some('.') | Some('e') | Some('E')) && !all_octal {
            // `08.5`, `018e1`, `019.5` are ordinary decimal literals: a digit
            // outside 0-7 makes the whole literal a NonOctalDecimalIntegerLiteral.
            // A genuine legacy octal (`077`) ends at the last digit — the `.` in
            // `077.a` is a property access, and `077.5` is two tokens (`077`, `.5`).
            // Hand back to the general scanner by re-reading the leading `0`.
            self.reset_to(start);
            self.legacy_octal = true;
            self.legacy_octal_seen += 1;
            self.bump();
            let mut digits = String::from("0");
            let mut rest = String::new();
            self.scan_digits(10, &mut rest, start)?;
            try_push_str(&mut digits, &rest)?;
            let mut has_fraction = false;
            let mut has_exponent = false;
            if self.peek_char() == Some('.') {
                has_fraction = true;
                try_push_char(&mut digits, '.')?;
                self.bump();
                self.scan_digits(10, &mut digits, start)?;
            }
            if matches!(self.peek_char(), Some('e') | Some('E')) {
                has_exponent = true;
                try_push_char(&mut digits, 'e')?;
                self.bump();
                if matches!(self.peek_char(), Some('+') | Some('-')) {
                    let sign = self.peek_char().expect("checked above");
                    try_push_char(&mut digits, sign)?;
                    self.bump();
                }
                let mut exponent = String::new();
                let count = self.scan_digits(10, &mut exponent, start)?;
                if count == 0 {
                    return Err(self.error("invalid number literal", start));
                }
                try_push_str(&mut digits, &exponent)?;
            }
            if self.peek_char() == Some('n') {
                if has_fraction || has_exponent || text.len() > 1 {
                    return Err(self.error("invalid BigInt literal", start));
                }
                self.bump();
                return Ok(TokenKind::BigInt(BigIntLiteral { digits, radix: 10 }));
            }
            self.ensure_literal_boundary(start)?;
            return Ok(TokenKind::Number(number_from_decimal(&digits)));
        }
        if self.peek_char() == Some('n') {
            // `0n` is legal, `01n` / `08n` are not.
            if text.len() > 1 {
                return Err(self.error("invalid BigInt literal", start));
            }
            self.bump();
            return Ok(TokenKind::BigInt(BigIntLiteral {
                digits: "0".to_string(),
                radix: 10,
            }));
        }
        self.ensure_literal_boundary(start)?;
        // `017` and `019` are both Annex B legacy literals, forbidden in strict
        // mode.
        self.legacy_octal = true;
        self.legacy_octal_seen += 1;
        let value = if all_octal {
            radix_digits_to_f64(&text, 8)
        } else {
            radix_digits_to_f64(&text, 10)
        };
        Ok(TokenKind::Number(number_from_f64(value)))
    }

    fn finish_radix_literal(
        &mut self,
        digits: String,
        radix: u32,
        start: Position,
    ) -> PResult<TokenKind> {
        if self.peek_char() == Some('n') {
            self.bump();
            self.ensure_literal_boundary(start)?;
            return Ok(TokenKind::BigInt(BigIntLiteral { digits, radix }));
        }
        self.ensure_literal_boundary(start)?;
        Ok(TokenKind::Number(number_from_f64(radix_digits_to_f64(
            &digits, radix,
        ))))
    }

    /// Scan digits of `radix`, accepting `_` separators. Returns the digit count.
    fn scan_digits(&mut self, radix: u32, out: &mut String, start: Position) -> PResult<usize> {
        let mut count = 0;
        let mut last_was_separator = false;
        loop {
            match self.peek_char() {
                Some('_') => {
                    if count == 0 || last_was_separator {
                        return Err(self.error("invalid number literal", start));
                    }
                    last_was_separator = true;
                    self.bump();
                }
                Some(c) if c.is_digit(radix) && c.is_ascii() => {
                    try_push_char(out, c)?;
                    count += 1;
                    last_was_separator = false;
                    self.bump();
                }
                _ => break,
            }
        }
        if last_was_separator {
            return Err(self.error("invalid number literal", start));
        }
        Ok(count)
    }

    /// A numeric literal may not be directly followed by an identifier start or
    /// a digit (`1abc`, `3in`).
    fn ensure_literal_boundary(&self, start: Position) -> PResult<()> {
        match self.peek_char() {
            Some(c) if is_id_start(c) || c.is_ascii_digit() => {
                Err(self.error("invalid number literal", start))
            }
            _ => Ok(()),
        }
    }

    // -- strings -----------------------------------------------------------

    fn scan_string(&mut self, quote: char) -> PResult<TokenKind> {
        let start = self.position();
        self.bump(); // opening quote
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(c) = self.peek_char() else {
                return Err(self.error("unexpected end of string", start));
            };
            if c == quote {
                self.bump();
                // Pairing and canonicalisation are `Wtf8`'s job, not the lexer's: the
                // accumulator is plain code units, so a lone surrogate is simply held.
                let Some(text) = Wtf8::try_from_units(&out) else {
                    return Err(ParseFail::OutOfMemory);
                };
                return Ok(TokenKind::String(text));
            }
            // §12.9.4: "All code points may appear literally in a string literal except
            // for the closing quote code points, U+005C, U+000D and U+000A." U+2028 and
            // U+2029 are line terminators everywhere *else* in the grammar and were
            // forbidden here until the `json-superset` proposal, which is now merged — so
            // this tests U+000A/U+000D only, not `is_line_terminator`
            // (`literals/string/line-separator`, `paragraph-separator`).
            if matches!(c, '\n' | '\r') {
                return Err(self.error("unexpected end of string", start));
            }
            if c == '\\' {
                self.bump();
                self.scan_escape(&mut out, start, EscapeContext::String)?;
            } else {
                try_push_units_char(&mut out, c)?;
                self.bump();
            }
        }
    }

    /// The code point of a `\u…` escape, surrogates included.
    ///
    /// Returning the raw value rather than a `char` is what lets the caller pair a
    /// high half with the low half that follows it.
    fn scan_unicode_escape_body(
        &mut self,
        start: Position,
        context: EscapeContext,
    ) -> PResult<u32> {
        if self.peek_char() == Some('{') {
            self.bump();
            let mut value: u32 = 0;
            let mut digits = 0;
            loop {
                match self.peek_char() {
                    Some('}') => {
                        self.bump();
                        break;
                    }
                    Some(c) if c.is_ascii_hexdigit() => {
                        value = value
                            .checked_mul(16)
                            .and_then(|v| v.checked_add(c.to_digit(16).expect("hex digit")))
                            .ok_or_else(|| self.bad_unicode_escape(context, start))?;
                        if value > 0x10FFFF {
                            return Err(self.bad_unicode_escape(context, start));
                        }
                        digits += 1;
                        self.bump();
                    }
                    _ => return Err(self.bad_unicode_escape(context, start)),
                }
            }
            if digits == 0 {
                return Err(self.bad_unicode_escape(context, start));
            }
            if value > 0x10ffff {
                return Err(self.bad_unicode_escape(context, start));
            }
            return Ok(value);
        }
        let mut value: u32 = 0;
        for _ in 0..4 {
            match self.peek_char() {
                Some(c) if c.is_ascii_hexdigit() => {
                    value = value * 16 + c.to_digit(16).expect("hex digit");
                    self.bump();
                }
                _ => return Err(self.bad_unicode_escape(context, start)),
            }
        }
        Ok(value)
    }

    /// Decode one escape sequence and append it to `out`.
    ///
    /// A surrogate written as a pair of escapes — `"\ud83d\ude00"` — denotes one code
    /// point, so the high half is held in `pending_high` until the next escape says
    /// whether a low half follows. `char` cannot hold a surrogate, so a true lone
    /// surrogate becomes U+FFFD; a *pair* combines into the character it spells,
    /// which is what makes `"\u{dbff}\u{dfff}"` and `"\u{10ffff}"` the same string.
    fn scan_escape(
        &mut self,
        out: &mut Vec<u16>,
        start: Position,
        context: EscapeContext,
    ) -> PResult<()> {
        self.scan_escape_inner(out, start, context)
    }

    /// Append a decoded code unit.
    ///
    /// A `\uXXXX` escape is one code unit, which may be half of a surrogate pair written
    /// as two escapes (`"\uD83D\uDE00"`). No combining happens here: the pair is left as two
    /// units and [`Wtf8::from_units`] folds it into the astral code point, because *that*
    /// is where the encoding's canonical form is enforced. Doing it in both places is how
    /// the two would drift.
    ///
    /// A `\u{…}` escape is a whole code point and may be above the BMP, so it becomes a
    /// surrogate pair of its own.
    fn push_code_unit(&mut self, out: &mut Vec<u16>, value: u32) -> PResult<()> {
        let mut buffer = [0u16; 2];
        let units: &[u16] = if value > 0xffff {
            let value = value - 0x10000;
            buffer[0] = 0xd800 + (value >> 10) as u16;
            buffer[1] = 0xdc00 + (value & 0x3ff) as u16;
            &buffer[..2]
        } else {
            buffer[0] = value as u16;
            &buffer[..1]
        };
        try_extend_units(out, units)
    }

    fn scan_escape_inner(
        &mut self,
        out: &mut Vec<u16>,
        start: Position,
        context: EscapeContext,
    ) -> PResult<()> {
        let Some(c) = self.bump() else {
            return Err(self.error("unexpected end of string", start));
        };
        match c {
            'n' => try_push_units_char(out, '\n')?,
            'r' => try_push_units_char(out, '\r')?,
            't' => try_push_units_char(out, '\t')?,
            'b' => try_push_units_char(out, '\u{8}')?,
            'f' => try_push_units_char(out, '\u{c}')?,
            'v' => try_push_units_char(out, '\u{b}')?,
            '0' if !self.peek_char().is_some_and(|c| c.is_ascii_digit()) => {
                try_push_units_char(out, '\0')?
            }
            '0' => {
                // A template's `\01` is a `NotEscapeSequence`, not an
                // `OctalEscapeSequence`: §12.9.6.1's `TemplateCharacters` has no octal
                // production at all, so tagging it with the legacy-escape flag made a
                // *tagged* template in strict code a `SyntaxError` when the whole point of
                // `NotEscapeSequence` is that it is not one
                // (`tagged-template/invalid-escape-sequences`, which must pass with and
                // without `"use strict"`).
                if context == EscapeContext::Template {
                    return Err(self.invalid_escape(context, start));
                }
                // `\0` followed by a digit is a legacy octal escape.
                self.legacy_octal = true;
                self.legacy_octal_seen += 1;
                if self.strict {
                    return Err(self.error(
                        "octal escape sequences are not allowed in strict mode",
                        start,
                    ));
                }
                let mut value = 0u32;
                for _ in 0..2 {
                    match self.peek_char() {
                        Some(d @ '0'..='7') => {
                            value = value * 8 + d.to_digit(8).expect("octal digit");
                            self.bump();
                        }
                        _ => break,
                    }
                }
                try_extend_units(out, &[value as u16])?;
            }
            'x' => {
                let mut value = 0u32;
                for _ in 0..2 {
                    match self.peek_char() {
                        Some(c) if c.is_ascii_hexdigit() => {
                            value = value * 16 + c.to_digit(16).expect("hex digit");
                            self.bump();
                        }
                        _ => {
                            return Err(self.invalid_escape(context, start));
                        }
                    }
                }
                try_extend_units(out, &[value as u16])?;
            }
            'u' => {
                let unit = self.scan_unicode_escape_body(start, context)?;
                self.push_code_unit(out, unit)?;
            }
            c if is_line_terminator(c) => {
                // Escaped line terminator: contributes nothing (line
                // continuation). `\r\n` was already folded by `bump`.
            }
            '1'..='7' => {
                // A template's `\01` is a `NotEscapeSequence`, not an
                // `OctalEscapeSequence`: §12.9.6.1's `TemplateCharacters` has no octal
                // production at all, so tagging it with the legacy-escape flag made a
                // *tagged* template in strict code a `SyntaxError` when the whole point of
                // `NotEscapeSequence` is that it is not one
                // (`tagged-template/invalid-escape-sequences`, which must pass with and
                // without `"use strict"`).
                if context == EscapeContext::Template {
                    return Err(self.invalid_escape(context, start));
                }
                self.legacy_octal = true;
                self.legacy_octal_seen += 1;
                if self.strict {
                    return Err(self.error(
                        "octal escape sequences are not allowed in strict mode",
                        start,
                    ));
                }
                let mut value = c.to_digit(8).expect("octal digit");
                for _ in 0..2 {
                    match self.peek_char() {
                        Some(d @ '0'..='7') => {
                            let next = value * 8 + d.to_digit(8).expect("octal digit");
                            if next > 255 {
                                break;
                            }
                            value = next;
                            self.bump();
                        }
                        _ => break,
                    }
                }
                try_extend_units(out, &[value as u16])?;
            }
            '8' | '9' => {
                // A template's `\01` is a `NotEscapeSequence`, not an
                // `OctalEscapeSequence`: §12.9.6.1's `TemplateCharacters` has no octal
                // production at all, so tagging it with the legacy-escape flag made a
                // *tagged* template in strict code a `SyntaxError` when the whole point of
                // `NotEscapeSequence` is that it is not one
                // (`tagged-template/invalid-escape-sequences`, which must pass with and
                // without `"use strict"`).
                if context == EscapeContext::Template {
                    return Err(self.invalid_escape(context, start));
                }
                self.legacy_octal = true;
                self.legacy_octal_seen += 1;
                if self.strict {
                    return Err(self.error(
                        "octal escape sequences are not allowed in strict mode",
                        start,
                    ));
                }
                try_extend_units(out, &[c as u16])?;
            }
            other => try_push_units_char(out, other)?,
        }
        Ok(())
    }

    /// The error for a `\u` escape that cannot be decoded.
    fn bad_unicode_escape(&self, context: EscapeContext, start: Position) -> ParseFail {
        match context {
            // One wording, because the reference has one: both a string literal and a
            // template escape fail in `lre_parse_escape` and report the same message.
            EscapeContext::String | EscapeContext::Template => {
                self.error("malformed escape sequence in string literal", start)
            }
            EscapeContext::Ident => self.error("malformed Unicode escape", start),
        }
    }

    fn invalid_escape(&self, context: EscapeContext, start: Position) -> ParseFail {
        match context {
            // The reference reports a template escape failure with the *string* wording:
            // both go through `lre_parse_escape`, which has one message.
            EscapeContext::String | EscapeContext::Template => {
                self.error("malformed escape sequence in string literal", start)
            }
            EscapeContext::Ident => self.error("malformed Unicode escape", start),
        }
    }

    // -- templates ---------------------------------------------------------

    /// Resume a template literal after the `}` closing a substitution.
    ///
    /// `brace` is the position of that `}` (the parser keeps the token span).
    pub fn re_scan_template_continue(&mut self, brace: Position) -> Result<Token> {
        abort_on_alloc_failure(self.try_re_scan_template_continue(brace))
    }

    /// `re_scan_template_continue`, reporting an allocation refusal instead of aborting.
    pub(crate) fn try_re_scan_template_continue(&mut self, brace: Position) -> PResult<Token> {
        let start = brace;
        self.reset_to(brace);
        debug_assert_eq!(self.peek_char(), Some('}'));
        self.bump(); // consume the `}` so the chunk starts after it
        let chunk = self.scan_template_chunk(start, false)?;
        Ok(Token {
            kind: TokenKind::Template(chunk),
            span: Span::new(start, self.position()),
            newline_before: false,
            escaped: false,
        })
    }

    /// Scan a template chunk; the opening backtick or `}` is already consumed and
    /// `chunk_start` is its position (used for the `raw` slice and errors).
    fn scan_template_chunk(
        &mut self,
        chunk_start: Position,
        opening: bool,
    ) -> PResult<TemplateToken> {
        let content_start = self.pos;
        let mut cooked: Vec<u16> = Vec::new();
        let mut valid_escape = true;
        let kind;
        loop {
            let Some(c) = self.peek_char() else {
                return Err(self.error("unexpected end of string", chunk_start));
            };
            match c {
                '`' => {
                    self.bump();
                    kind = if opening {
                        TemplateKind::NoSubstitution
                    } else {
                        TemplateKind::Tail
                    };
                    break;
                }
                '$' if self.peek_char_at(1) == Some('{') => {
                    self.bump();
                    self.bump();
                    kind = if opening {
                        TemplateKind::Head
                    } else {
                        TemplateKind::Middle
                    };
                    break;
                }
                '\\' => {
                    let before = self.position();
                    self.bump();
                    let mut scratch: Vec<u16> = Vec::new();
                    match self.scan_escape(&mut scratch, chunk_start, EscapeContext::Template) {
                        Ok(()) => try_extend_units(&mut cooked, &scratch)?,
                        Err(ParseFail::Syntax(_)) => {
                            // Invalid escapes are legal in tagged templates,
                            // where `cooked` becomes `undefined`. The raw text
                            // still has to be recorded, so re-scan verbatim.
                            valid_escape = false;
                            // Replay the escape verbatim: `cooked` is undefined
                            // but `raw` must keep the original bytes, and the
                            // scan has to continue after it.
                            self.reset_to(before);
                            self.bump(); // the backslash
                            if let Some(next) = self.peek_char()
                                && !is_line_terminator(next)
                            {
                                self.bump();
                            }
                        }
                        Err(ParseFail::OutOfMemory) => return Err(ParseFail::OutOfMemory),
                    }
                }
                c if is_line_terminator(c) => {
                    // §12.9.6.1: `TRV` normalises `<CR>` and `<CR><LF>` to `<LF>`, and
                    // **nothing else**. A raw U+2028 or U+2029 stays itself in both the
                    // cooked value and `raw` — folding it to `\n` made `String.raw` of a
                    // template written with a literal LINE SEPARATOR answer `"\n"`
                    // (`tv-line-terminator-sequence`).
                    self.bump();
                    if matches!(c, '\n' | '\r') {
                        try_push_units_char(&mut cooked, '\n')?;
                    } else {
                        try_push_units_char(&mut cooked, c)?;
                    }
                }
                other => {
                    try_push_units_char(&mut cooked, other)?;
                    self.bump();
                }
            }
        }
        let content_end = match kind {
            TemplateKind::NoSubstitution | TemplateKind::Tail => self.pos - 1,
            TemplateKind::Head | TemplateKind::Middle => self.pos - 2,
        }
        .max(content_start);
        // §11.8.6.1: `raw` is the source text with its **line terminators normalised** —
        // `\r\n` and a lone `\r` both become `\n`. The source slice still holds the
        // original bytes, so `String.raw` of a template written with CRLF answered CRLF
        // where the reference answers LF (`String/raw/special-characters`).
        let source = &self.src[content_start..content_end];
        let mut raw = String::new();
        raw.try_reserve_exact(source.len())
            .map_err(|_| ParseFail::OutOfMemory)?;
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                raw.push('\n');
            } else {
                raw.push(c);
            }
        }
        Ok(TemplateToken {
            kind,
            cooked: if valid_escape {
                let Some(text) = Wtf8::try_from_units(&cooked) else {
                    return Err(ParseFail::OutOfMemory);
                };
                Some(text)
            } else {
                None
            },
            raw,
        })
    }

    // -- regular expressions -----------------------------------------------

    /// Re-scan the token starting at `start` (the `/`) as a regular expression
    /// literal. Called by the parser when it expects an expression.
    pub fn re_scan_regex(&mut self, start: Position) -> Result<Token> {
        abort_on_alloc_failure(self.try_re_scan_regex(start))
    }

    /// `re_scan_regex`, reporting an allocation refusal instead of aborting.
    pub(crate) fn try_re_scan_regex(&mut self, start: Position) -> PResult<Token> {
        self.reset_to(start);
        debug_assert_eq!(self.peek_char(), Some('/'));
        self.bump(); // opening slash
        let mut pattern = String::new();
        let mut in_class = false;
        loop {
            let Some(c) = self.peek_char() else {
                return Err(self.error("unexpected end of regexp", start));
            };
            if is_line_terminator(c) {
                return Err(self.error("unexpected end of regexp", start));
            }
            match c {
                '\\' => {
                    try_push_char(&mut pattern, c)?;
                    self.bump();
                    match self.peek_char() {
                        Some(next) if !is_line_terminator(next) => {
                            try_push_char(&mut pattern, next)?;
                            self.bump();
                        }
                        _ => return Err(self.error("unexpected end of regexp", start)),
                    }
                }
                '[' => {
                    in_class = true;
                    try_push_char(&mut pattern, c)?;
                    self.bump();
                }
                ']' => {
                    in_class = false;
                    try_push_char(&mut pattern, c)?;
                    self.bump();
                }
                '/' if !in_class => {
                    self.bump();
                    break;
                }
                _ => {
                    try_push_char(&mut pattern, c)?;
                    self.bump();
                }
            }
        }
        let mut flags = String::new();
        while let Some(c) = self.peek_char() {
            if is_id_continue(c) {
                try_push_char(&mut flags, c)?;
                self.bump();
            } else {
                break;
            }
        }
        Ok(Token {
            kind: TokenKind::RegExp { pattern, flags },
            span: Span::new(start, self.position()),
            newline_before: false,
            escaped: false,
        })
    }
}

/// How a `\u` escape is being scanned, which decides the message a bad one produces.
///
/// The reference has exactly one wording for string and template escapes —
/// `malformed escape sequence in string literal` — because both go through
/// `lre_parse_escape`. An identifier's escape is scanned by a different path and never
/// reaches that message; the reference rejects `var \u{ZZ} = 1` with `variable name
/// expected` instead, so this variant keeps our own wording for that case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapeContext {
    String,
    Template,
    Ident,
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Build the value of a decimal literal text (digits with an optional fraction
/// and exponent, separators already removed).
fn number_from_decimal(text: &str) -> NumberLiteral {
    let is_integer = !text.contains(['.', 'e', 'E']);
    if is_integer
        && let Ok(value) = text.parse::<i64>()
        && let Ok(value) = i32::try_from(value)
    {
        return NumberLiteral::Int(value);
    }
    // Rust's `f64` parser is correctly rounded, which is exactly what
    // `StringNumericLiteral` requires for decimal literals.
    NumberLiteral::Float(text.parse::<f64>().unwrap_or(f64::NAN))
}

fn number_from_f64(value: f64) -> NumberLiteral {
    if value.fract() == 0.0 && value >= i32::MIN as f64 && value <= i32::MAX as f64 {
        NumberLiteral::Int(value as i32)
    } else {
        NumberLiteral::Float(value)
    }
}

/// Convert digits in `radix` to a double.
///
/// Exact for every literal that fits in 128 bits (which covers everything a
/// program realistically contains); longer literals accumulate in `f64`, which
/// can double-round in rare cases. The exact radix conversion lands with the
/// `js-dtoa` milestone (FR-6).
pub(crate) fn radix_digits_to_f64(digits: &str, radix: u32) -> f64 {
    let mut acc: u128 = 0;
    let mut overflow = false;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            continue;
        };
        match acc
            .checked_mul(radix as u128)
            .and_then(|v| v.checked_add(digit as u128))
        {
            Some(value) => acc = value,
            None => {
                overflow = true;
                break;
            }
        }
    }
    if !overflow {
        return acc as f64;
    }
    let mut value = 0.0f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            continue;
        };
        value = value * radix as f64 + digit as f64;
    }
    value
}
