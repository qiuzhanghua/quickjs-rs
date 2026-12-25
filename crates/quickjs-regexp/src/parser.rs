//! Parse an ECMAScript regular expression source into [`Node`]s.
//!
//! The grammar here is the classic (Annex-B-free) pattern syntax: alternation,
//! concatenation, quantifiers, groups, character classes, escapes, assertions and
//! backreferences. Constructs this engine does not implement are rejected with a
//! `SyntaxError` rather than silently matching the wrong thing — a pattern that
//! cannot work is better reported than half-run.
//!
//! Nothing here is Unicode-mode aware: `u` and `v` change how a pattern is read
//! (surrogate pairs, property escapes, case folding), and this engine works on
//! `char`s, which is already code-point granular. That matches the common cases and is
//! documented as a limitation rather than pretended away.

use super::{ClassSet, Modifiers, Node, RResult, RegexFail, set_has_strings};
use crate::alloc::{self, rvec};

/// The punctuators a `v`-mode character class reserves for doubling.
///
/// §22.2.1's `ClassSetReservedDoublePunctuator`. `&` and `-` are absent because `&&` and
/// `--` are already the intersection and difference operators; `_` is absent because it is
/// not a punctuator, so `[__]` stays an ordinary two-member class. `^` *is* in the set —
/// `[^^]` looks like a counter-example but is negation followed by one `^`; the real test is
/// `[a^^]`, which is a `SyntaxError`.
const RESERVED_DOUBLE_PUNCTUATORS: &[char] = &[
    '!', '%', '*', '+', ',', '.', ':', ';', '<', '=', '>', '?', '@', '`', '~', '#', '$', '^',
];

/// Why a pattern could not be parsed.
#[derive(Debug, Clone)]
pub struct PatternError {
    /// What went wrong, in the shape the reference reports it.
    pub message: String,
    /// Byte offset in the pattern source.
    pub position: usize,
}

/// A parsed pattern: the root node plus how many capture groups it has.
pub struct Parsed {
    /// Root of the syntax tree.
    pub node: Node,
    /// The named groups, in declaration order, as `(name, capture index)`.
    ///
    /// Carried on the parse result rather than read back off the tree because the tree is
    /// walked during matching and the names are only needed once, when `exec` builds the
    /// `groups` object.
    pub names: Vec<(String, usize)>,
    /// Number of capturing groups, so the engine can size its capture array.
    pub groups: usize,
    /// `true` when the pattern can match an empty string, which `String.prototype.split`
    /// and `RegExp.prototype[Symbol.replace]` both have to guard against.
    pub nullable: bool,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
    /// Group names seen so far, so a duplicate can be rejected (the spec makes it a
    /// `SyntaxError`).
    names: Vec<String>,
    /// The same names with their capture indices, which is what `exec` needs to build the
    /// `groups` object.
    names_with_index: Vec<(String, usize)>,
    /// Every group name in the pattern, scanned before the parse proper.
    ///
    /// `\k<name>` may name a group that appears *later*, so the reference has to be
    /// resolvable before its target is reached. See [`scan_group_names`].
    forward_names: Vec<(String, usize)>,
    /// How many capturing groups the forward scan found, for the Unicode-mode
    /// `\1`-with-no-group early error.
    forward_group_count: usize,
    /// Whether the `u` or `v` flag is set, which turns several Annex B liberties into
    /// syntax errors. See [`Parser::annex_b_char`].
    unicode: bool,
    /// Whether the `v` flag is set, which additionally enables the character-class set
    /// algebra. Implies `unicode`.
    sets: bool,
}

/// Parse `source` with `flags`.
pub fn parse(source: &str, flags: crate::Flags) -> Result<Parsed, PatternError> {
    crate::abort_on_alloc_failure(parse_fallible(source, flags))
}

/// [`parse`], reporting an allocation refusal.
#[doc(hidden)]
pub fn parse_fallible(source: &str, flags: crate::Flags) -> RResult<Parsed> {
    // `u` is the one flag the *syntax* depends on: it decides whether the Annex B
    // liberties below are allowed at all.
    let mut parser = Parser {
        chars: alloc::try_chars(source)?,
        pos: 0,
        groups: 0,
        names: Vec::new(),
        names_with_index: Vec::new(),
        forward_names: Vec::new(),
        forward_group_count: 0,
        unicode: flags.unicode || flags.unicode_sets,
        sets: flags.unicode_sets,
    };
    // Every group name in the pattern, collected **before** the parse proper: `\k<name>`
    // may name a group that appears later in the source, so the reference has to be
    // resolvable before its target is reached.
    let (names, groups) = scan_group_names(&parser.chars)?;
    parser.forward_names = names;
    parser.forward_group_count = groups;
    let node = parser.disjunction(0)?;
    if parser.pos < parser.chars.len() {
        // Only a stray `)` gets here, since everything else consumes its own tokens.
        return Err(parser.error("unmatched ')'"));
    }
    let nullable = node.nullable();
    Ok(Parsed {
        node,
        names: parser.names_with_index,
        groups: parser.groups,
        nullable,
    })
}

/// Read a group name starting at `chars[index]`, stopping at the first character that
/// cannot continue one. Answers the decoded name and where it stopped.
///
/// The name is an `IdentifierName`, so it is validated **after** decoding: a `\u` escape
/// stands for whatever character it spells, and `(?<\u{1f98a}>)` is as invalid as
/// `(?<🦊>)`. Validating the source characters instead let every escaped name through,
/// because an escape always looks like identifier characters (`\`, `u`, digits).
///
/// Code units are collected first and joined afterwards, so a surrogate pair written as two
/// `\uXXXX` escapes is one character — `(?<\ud835\udcd1>…)` names the same group as
/// `(?<𝓓>…)`.
fn read_name_at(chars: &[char], start: usize) -> RResult<(Option<String>, usize)> {
    let mut units: Vec<u16> = Vec::new();
    let mut index = start;
    while let Some(c) = chars.get(index) {
        if *c == '\\' {
            // Only `\u` escapes belong in a name; anything else ends it and lets the caller
            // report the unfinished group.
            if chars.get(index + 1) != Some(&'u') {
                break;
            }
            let mut cursor = index + 2;
            let scalar = if chars.get(cursor) == Some(&'{') {
                cursor += 1;
                let mut value: u32 = 0;
                let mut digits = 0;
                while let Some(c) = chars.get(cursor) {
                    let Some(digit) = c.to_digit(16) else {
                        break;
                    };
                    value = value.saturating_mul(16).saturating_add(digit);
                    digits += 1;
                    cursor += 1;
                }
                if digits == 0 || digits > 6 || chars.get(cursor) != Some(&'}') {
                    break;
                }
                cursor += 1;
                Some(value)
            } else {
                let mut value: u32 = 0;
                let mut digits = 0;
                while digits < 4 {
                    let Some(c) = chars.get(cursor) else {
                        break;
                    };
                    let Some(digit) = c.to_digit(16) else {
                        break;
                    };
                    value = value * 16 + digit;
                    digits += 1;
                    cursor += 1;
                }
                if digits < 4 {
                    break;
                }
                Some(value)
            };
            let Some(scalar) = scalar else {
                break;
            };
            if scalar <= 0xFFFF {
                alloc::try_push(&mut units, scalar as u16)?;
            } else if let Some(c) = char::from_u32(scalar) {
                let mut buffer = [0u16; 2];
                for unit in c.encode_utf16(&mut buffer) {
                    alloc::try_push(&mut units, *unit)?;
                }
            } else {
                // `\u{110000}` is past the last code point: no `IdentifierName` can be
                // spelled with it, so the name is invalid rather than merely short
                // (`invalid-non-id-start-groupspecifier-9-u`).
                return Ok((None, start));
            }
            index = cursor;
            continue;
        }
        // A literal character ends the name as soon as it is not an identifier character.
        // (Escapes are pushed unconditionally and validated after decoding, because their
        // source spelling says nothing about what they name.)
        if !crate::unicode::is_id_continue(*c) {
            break;
        }
        let mut buffer = [0u16; 2];
        for unit in c.encode_utf16(&mut buffer) {
            alloc::try_push(&mut units, *unit)?;
        }
        index += 1;
    }
    // A lone surrogate has no `IdentifierName` spelling, so the name ends there and the
    // caller reports it. `String::from_utf16` refuses exactly that case.
    let Ok(decoded) = String::from_utf16(&units) else {
        return Ok((None, start));
    };
    // Truncating here was a silent misparse. A *literal* character stops the loop above
    // before it is pushed, so everything that reaches this point was pushed because it
    // looked like part of the name — an escape, or a literal that is `ID_Continue`. If it
    // turns out not to be a `RegExpIdentifierName` character after decoding, the name is
    // not a name: `(?<a\\uD83D\\uDF12>.)` used to be read as a group called `a` with the
    // escape silently dropped, where the spec makes the whole pattern a `SyntaxError`
    // (`named-groups/invalid-non-id-start-groupspecifier-*`). Answering with no name at all
    // is what the caller already means by "this is not a valid name".
    let mut name = String::new();
    for (position, c) in decoded.chars().enumerate() {
        let ok = if position == 0 {
            crate::unicode::is_id_start(c)
        } else {
            crate::unicode::is_id_continue(c)
        };
        if !ok {
            return Ok((None, start));
        }
        alloc::try_push_char(&mut name, c)?;
    }
    Ok((Some(name), index))
}

/// Every `(?<name>…)` in `chars`, with the capture index it gets.
///
/// A forward scan rather than a second parser: it only has to count capturing groups and
/// recognise the one construct that names them, and it walks the same way the parser does —
/// escapes and `[…]` classes are skipped so a `\(` or a `[(?<a>)]` is not miscounted.
fn scan_group_names(chars: &[char]) -> RResult<(Vec<(String, usize)>, usize)> {
    let mut names = Vec::new();
    let mut groups = 0usize;
    let mut index = 0usize;
    let mut in_class = false;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                // An escape covers the next character whatever it is, inside a class or not.
                index += 2;
                continue;
            }
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => {
                // `(?:`, `(?=`, `(?!`, and a lookbehind's `(?<=`/`(?<!` are not capturing;
                // `(?<name>` is.
                let named = chars.get(index + 1) == Some(&'?')
                    && chars.get(index + 2) == Some(&'<')
                    && !matches!(chars.get(index + 3), Some('=') | Some('!'));
                let capturing = named || (chars.get(index + 1).is_none_or(|next| *next != '?'));
                if capturing {
                    groups += 1;
                }
                if named {
                    let (name, _) = read_name_at(chars, index + 3)?;
                    let name = name.unwrap_or_default();
                    alloc::try_push(&mut names, (name, groups))?;
                }
            }
            _ => {}
        }
        index += 1;
    }
    Ok((names, groups))
}

impl Parser {
    /// A syntax error at the current position.
    ///
    /// Building the message is itself an allocation of pattern-length text, so a refusal
    /// while copying it reports `OutOfMemory` rather than aborting.
    fn error(&self, message: &str) -> RegexFail {
        match alloc::try_string(message) {
            Ok(message) => RegexFail::Syntax(PatternError {
                message,
                position: self.pos,
            }),
            Err(fail) => fail,
        }
    }

    /// A syntax error from a formatted message, allocated fallibly.
    fn error_fmt(&self, args: std::fmt::Arguments<'_>) -> RegexFail {
        match alloc::try_format(args) {
            Ok(message) => RegexFail::Syntax(PatternError {
                message,
                position: self.pos,
            }),
            Err(fail) => fail,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            return true;
        }
        false
    }

    /// `alternative ('|' alternative)*`
    fn disjunction(&mut self, depth: usize) -> RResult<Node> {
        let mut branches = rvec![self.alternative(depth)?];
        while self.eat('|') {
            alloc::try_push(&mut branches, self.alternative(depth)?)?;
        }
        if branches.len() == 1 {
            Ok(branches.pop().expect("one branch"))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn alternative(&mut self, depth: usize) -> RResult<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let term = self.term(depth)?;
            // A quantifier binds to the term just parsed, not to the whole alternative.
            let term = self.quantifier(term)?;
            alloc::try_push(&mut items, term)?;
        }
        Ok(Node::Concat(items))
    }

    fn term(&mut self, depth: usize) -> RResult<Node> {
        let c = self
            .peek()
            .ok_or_else(|| self.error("unexpected end of pattern"))?;
        match c {
            '^' => {
                self.pos += 1;
                Ok(Node::Start)
            }
            '$' => {
                self.pos += 1;
                Ok(Node::End)
            }
            '\\' => self.atom_escape(),
            '.' => {
                self.pos += 1;
                Ok(Node::Any)
            }
            // `v` swaps in the set algebra; every other dialect keeps the flat form.
            '[' if self.sets => self.set_class(),
            '[' => self.character_class(),
            '(' => self.group(depth),
            '*' | '+' | '?' => Err(self.error("nothing to repeat")),
            ')' => Err(self.error("unmatched ')'")),
            // Annex B's `InvalidBracedQuantifier`: a well-formed `{n}`, `{n,}` or `{n,m}`
            // with no atom in front of it is a `SyntaxError`, not a literal brace —
            // `new RegExp("x{1}{1,}")` throws. A brace that is *not* a valid quantifier is
            // still an ordinary character (`/a{/` matches `"a{"`), which is what
            // `counted_quantifier` reporting `None` means.
            '{' if !self.unicode => {
                if self.counted_quantifier()?.is_some() {
                    return Err(self.error("nothing to repeat"));
                }
                self.pos += 1;
                Ok(Node::Char('{' as u32))
            }
            _ => {
                self.pos += 1;
                Ok(Node::Char(self.annex_b_char(c)?))
            }
        }
    }

    /// A character that only the Annex B grammar lets stand alone.
    ///
    /// Outside a character class, `{`, `}` and `]` are ordinary literals in a sloppy
    /// pattern — that is the web-compatibility grammar, and `/a]/` matches `a]`. Under `u`
    /// (or `v`) the grammar is the strict one, where those three must be escaped or be
    /// part of a real construct, so `/a]/u` is a `SyntaxError`. Reporting it is what the
    /// reference does, and a pattern that silently means something different under `u` than
    /// the spec says is worse than one that refuses to compile.
    fn annex_b_char(&self, c: char) -> RResult<u32> {
        if self.unicode && matches!(c, '{' | '}' | ']') {
            return Err(self.error_fmt(format_args!("lone '{c}' in unicode mode")));
        }
        Ok(c as u32)
    }

    fn quantifier(&mut self, term: Node) -> RResult<Node> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => match self.counted_quantifier()? {
                Some(bounds) => bounds,
                None => return Ok(term),
            },
            _ => return Ok(term),
        };
        // `?` right after a quantifier makes it lazy.
        let greedy = !self.eat('?');
        // An assertion cannot be repeated; the spec calls that a SyntaxError and so does
        // the reference.
        if matches!(term, Node::Start | Node::End | Node::WordBoundary(_)) {
            return Err(self.error("nothing to repeat"));
        }
        // §22.2.1's `QuantifiableAssertion`: outside `u`/`v` mode Annex B allows a
        // lookahead to be quantified, but in Unicode mode `(?=.)*` is a `SyntaxError`
        // (`unicode_restricted_quantifiable_assertion`).
        //
        // A lookbehind is different in every mode: Annex B widens `QuantifiableAssertion` to
        // `(?= … )` and `(?! … )` only, never to `(?<= … )` / `(?<! … )`. Its match is
        // zero-width but *backwards*, and repeating it has no reading the engine could give
        // (`invalid-{optional,range}-negative-lookbehind` and their positive twins).
        if matches!(term, Node::Look { ahead: false, .. }) {
            return Err(self.error("nothing to repeat"));
        }
        if self.unicode && matches!(term, Node::Look { .. }) {
            return Err(self.error("nothing to repeat"));
        }
        Ok(Node::Repeat {
            node: alloc::try_box(term)?,
            min,
            max,
            greedy,
        })
    }

    /// `{n}`, `{n,}` or `{n,m}`, or `None` when the brace is not a quantifier.
    fn counted_quantifier(&mut self) -> RResult<Option<(u32, Option<u32>)>> {
        let start = self.pos;
        self.pos += 1;
        let min = self.number()?;
        let Some(min) = min else {
            // Not a quantifier: `{` is a literal `{`.
            self.pos = start;
            return Ok(None);
        };
        if self.eat('}') {
            return Ok(Some((min, Some(min))));
        }
        if !self.eat(',') {
            self.pos = start;
            return Ok(None);
        }
        if self.eat('}') {
            return Ok(Some((min, None)));
        }
        let max = self.number()?;
        let Some(max) = max else {
            self.pos = start;
            return Ok(None);
        };
        if !self.eat('}') {
            self.pos = start;
            return Ok(None);
        }
        if max < min {
            return Err(self.error("numbers out of order in {} quantifier"));
        }
        Ok(Some((min, Some(max))))
    }

    fn number(&mut self) -> RResult<Option<u32>> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Ok(None);
        }
        let text = alloc::try_chars_to_string(&self.chars[start..self.pos])?;
        // `MV of DecimalDigits` is an arbitrary-precision integer, and a count past `2^32`
        // simply never matches a string this engine can hold. Clamping keeps
        // `new RegExp("b{" + Number.MAX_SAFE_INTEGER + "}")` compilable, which
        // `quantifier-integer-limit` asserts; refusing it was a `SyntaxError` the spec does
        // not ask for.
        if let Ok(parsed) = text.parse::<u32>() {
            return Ok(Some(parsed));
        }
        if text.chars().all(|c| c.is_ascii_digit()) {
            return Ok(Some(u32::MAX));
        }
        text.parse().map(Some).map_err(|_| {
            self.pos = start;
            self.error("quantifier is too large")
        })
    }

    /// `(?ims-ims:…)`: a group whose contents match with flags changed.
    ///
    /// Answers `None` when the source is not this construct after all, so the caller can try
    /// the other `(?` forms — `(?-` is the only ambiguous prefix and it belongs to nothing
    /// else, so in practice this only fails on malformed input.
    ///
    /// The early error §22.2.1.1 is that no code point may appear in both halves:
    /// `(?ims-m:…)` is a `SyntaxError`, not "add `m` and then remove it". A duplicate
    /// *within* one half (`(?ii:…)`) is one too.
    fn modifier_group(&mut self, depth: usize) -> RResult<Option<Node>> {
        let start = self.pos;
        let (add, remove) = self.modifier_flags()?;
        if !self.eat(':') {
            // Not a modifier group: rewind and let `group` report whatever it finds.
            self.pos = start;
            return Ok(None);
        }
        let modifiers = combine_modifiers(add.as_str(), remove.as_str())?;
        let inner = self.disjunction(depth + 1)?;
        self.expect_close()?;
        Ok(Some(Node::Group {
            index: None,
            name: None,
            modifiers: Some(modifiers),
            node: alloc::try_box(inner)?,
        }))
    }

    /// The `RegularExpressionFlags` on either side of the `-`, each rejected if it repeats
    /// a letter.
    fn modifier_flags(&mut self) -> RResult<(String, String)> {
        let mut add = String::new();
        while let Some(c @ ('i' | 'm' | 's')) = self.peek() {
            if add.contains(c) {
                return Err(self.error("duplicate regular expression flag"));
            }
            alloc::try_push_char(&mut add, c)?;
            self.pos += 1;
        }
        let mut remove = String::new();
        if self.eat('-') {
            while let Some(c @ ('i' | 'm' | 's')) = self.peek() {
                if remove.contains(c) {
                    return Err(self.error("duplicate regular expression flag"));
                }
                alloc::try_push_char(&mut remove, c)?;
                self.pos += 1;
            }
        }
        Ok((add, remove))
    }

    fn group(&mut self, depth: usize) -> RResult<Node> {
        self.pos += 1; // '('
        if self.eat('?') {
            // `(?ims-ims:…)` — the ES2025 "regexp-modifiers" group. Recognised before the
            // other `(?` forms because it *starts* with a letter, and none of them do.
            if matches!(self.peek(), Some('i' | 'm' | 's' | '-'))
                && let Some(node) = self.modifier_group(depth)?
            {
                return Ok(node);
            }
            match self.peek() {
                Some(':') => {
                    self.pos += 1;
                    let inner = self.disjunction(depth + 1)?;
                    self.expect_close()?;
                    return Ok(Node::Group {
                        index: None,
                        name: None,
                        modifiers: None,
                        node: alloc::try_box(inner)?,
                    });
                }
                Some('=') => {
                    self.pos += 1;
                    let inner = self.disjunction(depth + 1)?;
                    self.expect_close()?;
                    return Ok(Node::Look {
                        node: alloc::try_box(inner)?,
                        ahead: true,
                        negated: false,
                    });
                }
                Some('!') => {
                    self.pos += 1;
                    let inner = self.disjunction(depth + 1)?;
                    self.expect_close()?;
                    return Ok(Node::Look {
                        node: alloc::try_box(inner)?,
                        ahead: true,
                        negated: true,
                    });
                }
                Some('<') => {
                    // Two constructs share the `(?<` prefix, so one character decides:
                    // `=` and `!` open a lookbehind, anything else starts a group *name*.
                    self.pos += 1;
                    match self.peek() {
                        Some('=') => {
                            self.pos += 1;
                            let inner = self.disjunction(depth + 1)?;
                            self.expect_close()?;
                            return Ok(Node::Look {
                                node: alloc::try_box(inner)?,
                                ahead: false,
                                negated: false,
                            });
                        }
                        Some('!') => {
                            self.pos += 1;
                            let inner = self.disjunction(depth + 1)?;
                            self.expect_close()?;
                            return Ok(Node::Look {
                                node: alloc::try_box(inner)?,
                                ahead: false,
                                negated: true,
                            });
                        }
                        _ => {
                            // A named group. It is numbered like any other — the name is an
                            // alias for that index — so it takes the same slot below and
                            // only gains a name.
                            let name = self.group_name()?;
                            self.expect_close_after_name()?;
                            self.groups += 1;
                            let index = self.groups;
                            alloc::try_push(
                                &mut self.names_with_index,
                                (alloc::try_string(&name)?, index),
                            )?;
                            let inner = self.disjunction(depth + 1)?;
                            self.expect_close()?;
                            return Ok(Node::Group {
                                index: Some(index),
                                name: Some(name),
                                modifiers: None,
                                node: alloc::try_box(inner)?,
                            });
                        }
                    }
                }
                _ => return Err(self.error("invalid group")),
            }
        }
        self.groups += 1;
        let index = self.groups;
        let inner = self.disjunction(depth + 1)?;
        self.expect_close()?;
        Ok(Node::Group {
            index: Some(index),
            name: None,
            modifiers: None,
            node: alloc::try_box(inner)?,
        })
    }

    /// Read a group name: an `IdentifierName`.
    ///
    /// The spec restricts this to `RegExpIdentifierName`, which is `ID_Start
    /// ID_Continue*` with `\u` escapes allowed. This accepts the ASCII subset plus `$`
    /// and `_` and *rejects* everything else rather than silently accepting it: a group
    /// name is user-visible (`m.groups[name]`), so a name the spec rejects must be a
    /// `SyntaxError`, not a working pattern with an odd key.
    /// The name inside a `\k<…>` reference, which must not be registered — it is a use,
    /// not a declaration. `group_name` would reject it as a duplicate.
    fn reference_name(&mut self) -> RResult<String> {
        let (name, end) = read_name_at(&self.chars, self.pos)?;
        self.pos = end;
        let Some(name) = name.filter(|name| !name.is_empty()) else {
            return Err(self.error("invalid group name"));
        };
        if !self.eat('>') {
            return Err(self.error("invalid group name"));
        }
        Ok(name)
    }

    fn group_name(&mut self) -> RResult<String> {
        let (name, end) = read_name_at(&self.chars, self.pos)?;
        self.pos = end;
        // `read_name_at` answers with an empty name for every spelling that is not a
        // `RegExpIdentifierName` — no name at all, a leading digit, an escape decoding to
        // a non-identifier character, a code point past the end. One message for all of
        // them, because the reference has one: `invalid group name`.
        let Some(name) = name.filter(|name| !name.is_empty()) else {
            return Err(self.error("invalid group name"));
        };
        if self.names.contains(&name) {
            // Duplicate names are a `SyntaxError` in every flag mode; the reference says
            // `duplicate group name`.
            return Err(self.error("duplicate group name"));
        }
        alloc::try_push(&mut self.names, alloc::try_string(&name)?)?;
        Ok(name)
    }

    /// `>` after a group name, which `group_name` stops in front of.
    fn expect_close_after_name(&mut self) -> RResult<()> {
        if self.eat('>') {
            return Ok(());
        }
        // The reference has one wording for "the text between `(?<` and `>` was not a
        // group name", whether the name was empty, stopped early on `(?<a-b>`, or ran off
        // the end. Splitting it into "expecting '>'" made `(?<a-b>.)` report a puzzling
        // message about a `>` that is very much there.
        Err(self.error("invalid group name"))
    }

    fn expect_close(&mut self) -> RResult<()> {
        if self.eat(')') {
            return Ok(());
        }
        // The message the reference's engine reports, so a failing script reads the same.
        Err(self.error("expecting ')'"))
    }

    /// An escape outside a character class.
    fn atom_escape(&mut self) -> RResult<Node> {
        self.pos += 1; // '\'
        let c = self
            .peek()
            .ok_or_else(|| self.error("\\ at end of pattern"))?;
        match c {
            'b' => {
                self.pos += 1;
                Ok(Node::WordBoundary(true))
            }
            'B' => {
                self.pos += 1;
                Ok(Node::WordBoundary(false))
            }
            // Inside an alternative these are just the characters.
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.pos += 1;
                Ok(Node::Class(class_for(c)?.0, class_for(c)?.1))
            }
            'p' | 'P' => {
                self.pos += 1;
                self.property_escape(c == 'P')
            }
            '1'..='9' => {
                let start = self.pos;
                while matches!(self.peek(), Some(d) if d.is_ascii_digit()) {
                    self.pos += 1;
                }
                let text = alloc::try_chars_to_string(&self.chars[start..self.pos])?;
                let index: usize = text.parse().map_err(|_| self.error("bad backreference"))?;
                // §22.2.1.1 has no `DecimalEscape` for a number past the capture count in
                // Unicode mode — `\1` with no group is a `SyntaxError`, where Annex B reads
                // it as an octal escape (`unicode_restricted_octal_escape`). The group count
                // is not known here, so the check is made against the forward scan, which
                // already counted every capturing group in the pattern.
                if self.unicode && index > self.forward_group_count {
                    return Err(self.error("invalid escape"));
                }
                Ok(Node::Backref(index))
            }
            'k' => {
                // §22.2.1.1: `\k<GroupName>` is a backreference to a **named** group. It is
                // only that when the pattern declares names at all — Annex B.1.4 makes `\k`
                // an IdentityEscape otherwise, which is why `/(?:\k)/` matches a literal
                // `k`. In Unicode mode there is no such liberty, so `\k` without a name
                // declared is a `SyntaxError`.
                self.pos += 1;
                // Annex B.1.4: `\k` is an IdentityEscape unless the **pattern declares a
                // named group at all** — the `<…>` that follows is then just literal text.
                // `/[\k<x>]/` (no names) matches `k<x>`, which is what
                // `String/prototype/split/separator-regexp` exercises.
                if self.forward_names.is_empty() && !self.unicode {
                    return Ok(Node::Char(u32::from(b'k')));
                }
                if self.peek() != Some('<') {
                    if self.unicode || !self.forward_names.is_empty() {
                        return Err(self.error("expecting group name after '\\k'"));
                    }
                    return Ok(Node::Char(u32::from(b'k')));
                }
                self.pos += 1;
                let name = self.reference_name()?;
                match self.forward_names.iter().find(|(known, _)| *known == name) {
                    Some((_, index)) => Ok(Node::Backref(*index)),
                    None => Err(self.error("group name not defined")),
                }
            }
            'c' => {
                // Annex B: `\c` followed by anything that is not an ASCII letter is a
                // literal backslash, and the `c` is read as an ordinary character. Only
                // the `c` is left unconsumed here; `escape_char` would have taken it.
                let letter = self.chars.get(self.pos + 1).copied();
                match letter {
                    Some(letter) if letter.is_ascii_alphabetic() => {
                        self.pos += 2;
                        Ok(Node::Char(letter as u32 % 32))
                    }
                    // In Unicode mode there is no Annex B fallback here: `\c` must be
                    // followed by a `ControlLetter`, so `\c` alone or `\c1` is a
                    // `SyntaxError` (`unicode_restricted_identity_escape_c`).
                    _ if self.unicode => Err(self.error("invalid escape")),
                    _ => Ok(Node::Char(u32::from(b'\\'))),
                }
            }
            _ => {
                self.pos += 1;
                Ok(Node::Char(self.escape_char(c, false)?))
            }
        }
    }

    /// `\p{Name}` or `\P{Name}`, with the `p`/`P` consumed.
    ///
    /// The property escapes are part of the strict (`u`) grammar: without `u`, `\p` is an
    /// identity escape for the letter `p` and the `{…}` that follows is ordinary text. That
    /// is why the flag is checked here rather than the construct being rejected outright.
    fn property_escape(&mut self, negated: bool) -> RResult<Node> {
        if !self.unicode {
            // Annex B: `\p` is an identity escape for `p`, and the `{…}` that follows is
            // read as ordinary text. The `p` is already consumed.
            return Ok(Node::Char(if negated {
                u32::from(b'P')
            } else {
                u32::from(b'p')
            }));
        }
        if !self.eat('{') {
            return Err(self.error("expecting '{' after \\p"));
        }
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c != '}') {
            self.pos += 1;
        }
        if !self.eat('}') {
            return Err(self.error("expecting '}' after property name"));
        }
        let name = alloc::try_chars_to_string(&self.chars[start..self.pos - 1])?;
        // A property *of strings* first: it is `v`-only, so with `u` the same name has to
        // fall through to the "invalid Unicode property" error below rather than being
        // accepted.
        if self.sets
            && let Some(set) = self.string_property_set(&name, negated)?
        {
            return Ok(Node::Set(alloc::try_box(set)?));
        }
        // The name has to resolve to a real property, or the pattern is a `SyntaxError`.
        // Answering "the empty set" instead would turn a typo into a pattern that silently
        // never matches, which test262 checks in 163 cases.
        let kind = super::unicode::lookup(&name)
            .ok_or_else(|| self.error_fmt(format_args!("invalid Unicode property '{name}'")))?;
        Ok(Node::Property { kind, negated })
    }

    /// The set for a property of strings, if `name` is one.
    ///
    /// `RGI_Emoji` resolves to a union of the six real tables rather than to a seventh
    /// table: the grammar defines it that way, so a disagreement is impossible by
    /// construction.
    fn string_property_set(&self, name: &str, negated: bool) -> RResult<Option<ClassSet>> {
        let members = if name == "RGI_Emoji" {
            Some(alloc::try_collect(
                super::unicode::RGI_EMOJI_MEMBERS.iter().map(|member| {
                    super::unicode::string_property(member).expect("member table exists")
                }),
            )?)
        } else {
            match super::unicode::string_property(name) {
                Some(table) => Some(rvec![table]),
                None => None,
            }
        };
        let Some(members) = members else {
            return Ok(None);
        };
        if negated {
            // `[^\p{RGI_Emoji}]` has no meaning: the complement of a set whose members are
            // several code points long is not a set of characters. The grammar makes it a
            // `SyntaxError` rather than picking one character out of a sequence.
            return Err(self.error("properties of strings may not be negated"));
        }
        Ok(Some(if members.len() == 1 {
            ClassSet::Sequences(members[0])
        } else {
            ClassSet::Union(alloc::try_collect(
                members.into_iter().map(ClassSet::Sequences),
            )?)
        }))
    }

    /// The character a `\x` escape stands for, with `c` already consumed.
    ///
    /// `escape_char` is only reached from inside a character class and from
    /// [`Parser::atom_escape`]'s fallback, which is why `\b` means backspace here: outside a
    /// class it never gets this far, because `atom_escape` reads it as a word boundary
    /// first.
    fn escape_char(&mut self, c: char, in_class: bool) -> RResult<u32> {
        Ok(match c {
            'b' => 0x08,
            'n' => 0x0A,
            'r' => 0x0D,
            't' => 0x09,
            'f' => 0x0C,
            'v' => 0x0B,
            // §22.2.1.1: `\0` is NUL only when **not** followed by a decimal digit; in the
            // strict grammars `\00` and `\01` are octal escapes, which do not exist there
            // (`unicode_restricted_octal_escape` walks every two-digit form).
            '0' => {
                if self.unicode && self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    return Err(self.error("invalid escape"));
                }
                0x00
            }
            // Annex B: an incomplete `\x`/`\u` is an *identity* escape for the letter, so
            // `/\u{2}/` is `u` repeated twice while `/\u{2}/u` is the code point 2. The
            // strict grammars keep the error.
            'x' => match self.try_hex(2) {
                Some(value) => value,
                None if !self.unicode => u32::from(b'x'),
                None => return Err(self.error("invalid escape")),
            },
            // `\u{…}` spells a whole code point; `\uXXXX` spells one code unit. The brace
            // form exists only in the strict grammars, which is why plain `/\u{2}/` is the
            // letter `u` repeated — the Annex B reading, and what the flag decides.
            'u' if self.unicode && self.peek() == Some('{') => {
                self.pos += 1; // the '{'
                let start = self.pos;
                while matches!(self.peek(), Some(c) if c != '}') {
                    self.pos += 1;
                }
                let digits = alloc::try_chars_to_string(&self.chars[start..self.pos])?;
                if !self.eat('}') {
                    return Err(self.error("expecting '}' after \\u{"));
                }
                if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(self.error("invalid code point escape"));
                }
                let code = u32::from_str_radix(&digits, 16)
                    .map_err(|_| self.error("invalid code point escape"))?;
                if code > 0x10FFFF {
                    return Err(self.error("code point out of range"));
                }
                code
            }
            'u' => match self.try_hex(4) {
                Some(value) => {
                    // In `u`/`v` mode a high surrogate followed by a low surrogate is **one**
                    // code point: `/\ud834\udf06/u` matches U+1D306, not two adjacent
                    // units. Joining them here is what makes `.source` round-trip
                    // (`source/value-u` re-parses the reported text and expects a match).
                    // The pair is spelled as two `\uXXXX` escapes in the source and has to
                    // become one `char` in the node.
                    if self.unicode && (0xD800..0xDC00).contains(&value) {
                        let saved = self.pos;
                        if self.eat('\\') && self.eat('u') {
                            match self.try_hex(4) {
                                Some(low) if (0xDC00..0xE000).contains(&low) => {
                                    return Ok(0x10000 + ((value - 0xD800) << 10) + (low - 0xDC00));
                                }
                                _ => self.pos = saved,
                            }
                        } else {
                            self.pos = saved;
                        }
                    }
                    value
                }
                None if !self.unicode => u32::from(b'u'),
                None => return Err(self.error("invalid escape")),
            },
            'c' => {
                // Inside a class the same Annex B rule applies: a non-letter after `\c`
                // is a literal backslash, and the caller reads the letter itself.
                // Annex B's "not a letter ⇒ literal backslash" only applies outside `u`/`v`
                // mode; in Unicode mode `\c` must be followed by a `ControlLetter`
                // (`unicode_restricted_identity_escape_c` walks all 128 ASCII values).
                let Some(letter) = self.peek() else {
                    if self.unicode {
                        return Err(self.error("invalid escape"));
                    }
                    return Ok(u32::from(b'\\'));
                };
                if !letter.is_ascii_alphabetic() {
                    if self.unicode {
                        return Err(self.error("invalid escape"));
                    }
                    return Ok(u32::from(b'\\'));
                }
                self.pos += 1;
                letter as u32 % 32
            }
            other => {
                // §22.2.1.1's `IdentityEscape` in the strict grammars is only a
                // `SyntaxCharacter` or `/`. Annex B widens it to any character, which is
                // why `\A` is a literal `A` under `/(?:)/` but a `SyntaxError` under `u`
                // (`unicode_restricted_identity_escape_alpha`, `…_escape`).
                // Inside a class `-` is also an IdentityEscape in the strict grammars
                // (`ClassEscape` admits it so `[\-]` and `[A\-Z]` can spell a literal dash).
                if self.unicode && !(is_syntax_character(other) || (in_class && other == '-')) {
                    return Err(self.error("invalid escape"));
                }
                other as u32
            }
        })
    }

    /// Exactly `digits` hex digits, or `None` with the position restored.
    ///
    /// Restoring matters: on a failure the caller falls back to reading the letter as an
    /// identity escape, and a half-consumed `\u12` would then leave the `12` behind.
    fn try_hex(&mut self, digits: usize) -> Option<u32> {
        let start = self.pos;
        let mut value = 0u32;
        for _ in 0..digits {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(digit) => {
                    value = value * 16 + digit;
                    self.pos += 1;
                }
                None => {
                    self.pos = start;
                    return None;
                }
            }
        }
        // `\uD800` is a legal `\u` escape even though it names a surrogate, so there is no
        // `char` conversion here: the value itself is the answer.
        Some(value)
    }

    /// A `v`-mode character class: `[...]` with the set algebra.
    ///
    /// The grammar is a list of operands joined either by juxtaposition (union) or by `&&`
    /// / `--`. Mixing the two operators at one level is a `SyntaxError`, which is why the
    /// operator is remembered and checked rather than folded left to right.
    fn set_class(&mut self) -> RResult<Node> {
        self.pos += 1; // '['
        let negated = self.eat('^');
        let mut operands: Vec<ClassSet> = Vec::new();
        let mut operator: Option<u8> = None;
        loop {
            let Some(c) = self.peek() else {
                return Err(self.error("unterminated character class"));
            };
            if c == ']' {
                self.pos += 1;
                break;
            }
            alloc::try_push(&mut operands, self.set_operand()?)?;
            // `&&` and `--` are the only operators; anything else continues the union.
            let next_op = if self.starts_with("&&") {
                self.pos += 2;
                Some(b'&')
            } else if self.starts_with("--") {
                self.pos += 2;
                Some(b'-')
            } else {
                None
            };
            if let (Some(seen), Some(found)) = (operator, next_op)
                && seen != found
            {
                return Err(self.error("cannot mix '&&' and '--' in one character class"));
            }
            if next_op.is_some() {
                operator = next_op;
                // An operator needs a right-hand operand.
                if matches!(self.peek(), Some(']') | None) {
                    return Err(self.error("missing operand after set operator"));
                }
            }
        }
        let set = match operator {
            None => ClassSet::Union(operands),
            Some(b'&') => ClassSet::Intersection(operands),
            Some(_) => {
                // Subtraction is left-associative: `a -- b -- c` is `(a -- b) -- c`.
                let mut iter = operands.into_iter();
                let Some(first) = iter.next() else {
                    return Err(self.error("empty character class"));
                };
                let mut left = first;
                for right in iter {
                    left = ClassSet::Difference(alloc::try_box(left)?, alloc::try_box(right)?);
                }
                left
            }
        };
        let set = if negated {
            // A negated set is a complement of characters, so a string member has no
            // meaning in it; refusing beats silently matching one character of a pair.
            if set_has_strings(&set) {
                return Err(self.error(
                    "negated character class may not contain strings longer than one character",
                ));
            }
            ClassSet::Negated(alloc::try_box(set)?)
        } else {
            set
        };
        Ok(Node::Set(alloc::try_box(set)?))
    }

    /// One operand of a `v`-mode class: a nested class, an escape, a `\q{…}` set, or a
    /// character (possibly the start of a range).
    /// Whether the character after the current one is the same punctuator `c`.
    ///
    /// Only a *doubled* punctuator is reserved: a lone one is an ordinary member and two
    /// different ones are two members (`[!%]` is `{!, %}`). The lookahead does not consume,
    /// so the caller goes on to take `c` as an operand as usual.
    fn doubled_reserved(&self, c: char) -> bool {
        self.chars.get(self.pos + 1).copied() == Some(c)
    }

    fn set_operand(&mut self) -> RResult<ClassSet> {
        let c = self
            .peek()
            .ok_or_else(|| self.error("unterminated character class"))?;
        if c == '[' {
            // A nested class unions into its parent unless it is negated, in which case it
            // is a complement of its own.
            return self.set_class().map(|node| match node {
                Node::Set(set) => *set,
                // `set_class` only ever builds a `Set`, so the alternative is unreachable;
                // treating it as an empty union keeps the function total.
                _ => ClassSet::Union(Vec::new()),
            });
        }
        if c == '\\' {
            return self.set_escape();
        }
        // `ClassSetReservedDoublePunctuator` (§22.2.1): in `v` mode a *doubled* reserved
        // punctuator inside a class is reserved for a future operator, so it is a
        // `SyntaxError` rather than a redundant two-member union. `&&` and `--` are already
        // operators and never reach here; `^` and `_` are not punctuators, which is why
        // `[^^]` stays legal while `[!!]` and `[##]` do not.
        //
        // The set is exactly what `breaking-change-from-u-to-v-01..28` enumerates: the 26
        // files are one character each (the other two cover `[`, `(`, `)` and `-`, which are
        // illegal even singly).
        // §22.2.1 `ClassSetSyntaxCharacter`: these five must be escaped inside a `v`-mode
        // class, singly or not. `[` is handled above (it opens a nested class), and `-` just
        // below (it is the range and difference operator), so only these remain.
        if matches!(c, '(' | ')' | '{' | '}' | '/' | '|') {
            return Err(
                self.error("this character must be escaped inside a character class in v mode")
            );
        }
        // `&&` is the intersection operator, so a `&&` reached as an *operand* means there
        // was no left-hand side: `[&&]` is "intersection of nothing". A lone `&` is an
        // ordinary member (`[&]` is fine) — only the doubled form is an operator.
        if c == '&' && self.doubled_reserved('&') {
            return Err(self.error("'&&' needs a left-hand operand"));
        }
        if RESERVED_DOUBLE_PUNCTUATORS.contains(&c) && self.doubled_reserved(c) {
            return Err(
                self.error("a doubled punctuator is reserved inside a character class in v mode")
            );
        }
        // A single character may open a range. `-` itself has to be escaped in `v` mode,
        // which is what makes `--` unambiguous.
        self.pos += 1;
        if c == '-' {
            return Err(self.error("a literal '-' must be escaped inside a character class"));
        }
        self.set_range_from(c as u32)
    }

    /// Continue a `v`-mode operand after its first character, turning it into a range when
    /// a single `-` follows.
    fn set_range_from(&mut self, lo: u32) -> RResult<ClassSet> {
        // `-` starts a range only when it is a single dash: `--` is the subtraction
        // operator and belongs to the caller.
        if self.peek() == Some('-') && !self.starts_with("--") {
            self.pos += 1;
            let hi = match self.peek() {
                Some(']') | None => return Err(self.error("unterminated range")),
                Some('\\') => {
                    self.pos += 1;
                    let escape = self
                        .peek()
                        .ok_or_else(|| self.error("\\ at end of pattern"))?;
                    self.pos += 1;
                    self.escape_char(escape, true)?
                }
                Some(character) => {
                    self.pos += 1;
                    character as u32
                }
            };
            if hi < lo {
                return Err(self.error("range out of order in character class"));
            }
            return Ok(ClassSet::Range(lo, hi));
        }
        Ok(ClassSet::Char(lo))
    }

    /// An escape inside a `v`-mode class.
    fn set_escape(&mut self) -> RResult<ClassSet> {
        self.pos += 1; // '\\'
        let c = self
            .peek()
            .ok_or_else(|| self.error("\\ at end of pattern"))?;
        match c {
            'p' | 'P' => {
                self.pos += 1;
                let node = self.property_escape(c == 'P')?;
                Ok(match node {
                    Node::Property { kind, negated } => ClassSet::Property { kind, negated },
                    Node::Set(set) => *set,
                    Node::Char(character) => ClassSet::Char(character),
                    _ => return Err(self.error("invalid property escape")),
                })
            }
            'q' => {
                self.pos += 1;
                self.string_disjunction()
            }
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.pos += 1;
                let (negated, ranges) = class_for(c)?;
                Ok(ClassSet::Predefined { negated, ranges })
            }
            _ => {
                self.pos += 1;
                let character = self.escape_char(c, true)?;
                // An escaped character may still open a range: `[\--0]` is a range from
                // `-` to `0`.
                self.set_range_from(character)
            }
        }
    }

    /// `\q{a|bc}`: a set of strings, each of which may be several characters long.
    fn string_disjunction(&mut self) -> RResult<ClassSet> {
        if !self.eat('{') {
            return Err(self.error("expecting '{' after \\q"));
        }
        let mut members: Vec<Vec<u32>> = Vec::new();
        loop {
            let mut member: Vec<u32> = Vec::new();
            loop {
                match self.peek() {
                    None => return Err(self.error("unterminated \\q{…}")),
                    Some('|') | Some('}') => break,
                    Some('\\') => {
                        self.pos += 1;
                        let escape = self
                            .peek()
                            .ok_or_else(|| self.error("\\ at end of pattern"))?;
                        self.pos += 1;
                        alloc::try_push(&mut member, self.escape_char(escape, true)?)?;
                    }
                    Some(character) => {
                        self.pos += 1;
                        alloc::try_push(&mut member, character as u32)?;
                    }
                }
            }
            if member.is_empty() {
                return Err(self.error("empty string in \\q{…}"));
            }
            alloc::try_push(&mut members, member)?;
            if self.eat('|') {
                continue;
            }
            if self.eat('}') {
                break;
            }
            return Err(self.error("expecting '}' in \\q{…}"));
        }
        Ok(ClassSet::Strings(members))
    }

    fn starts_with(&self, text: &str) -> bool {
        let mut at = self.pos;
        for expected in text.chars() {
            match self.chars.get(at) {
                Some(actual) if *actual == expected => at += 1,
                _ => return false,
            }
        }
        true
    }

    fn character_class(&mut self) -> RResult<Node> {
        self.pos += 1; // '['
        let negated = self.eat('^');
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        // A property escape cannot be written as a range list, so its presence switches the
        // whole class over to the set representation. Everything else stays in `ranges`,
        // which is the cheaper form.
        let mut properties: Vec<ClassSet> = Vec::new();
        let mut first = true;
        loop {
            let Some(c) = self.peek() else {
                return Err(self.error("unterminated character class"));
            };
            if c == ']' {
                // Annex B's `Term :: [ ]` and `[ ^ ]`: outside `u`/`v` mode an empty class
                // is legal and matches nothing, so a `]` in the first position **closes**
                // it. The literal-`]` reading belongs to the Unicode grammar, where `[]` is
                // a SyntaxError instead (`String/prototype/split/separator-regexp` uses
                // `/[]/` and `/[^]/`).
                let _ = first;
                self.pos += 1;
                break;
            }
            first = false;
            let mut atom = self.class_atom()?;
            // A range needs a single character on both sides: `[\d-z]` is a SyntaxError.
            //
            // An atom that is *not* one character but is followed by a `-` that is not the
            // last thing in the class is the same error spelled differently, and it has to be
            // reported rather than read as a literal dash: `[\p{Hex}--]` in `u` mode is an
            // invalid range from a property to a `-`, not a property followed by two dashes.
            if atom.single().is_none()
                && self.peek() == Some('-')
                && !matches!(self.chars.get(self.pos + 1), Some(']') | None)
            {
                return Err(self.error("invalid character class range"));
            }
            if let Some((lo, _)) = atom.single()
                && self.peek() == Some('-')
            {
                let save = self.pos;
                self.pos += 1;
                if matches!(self.peek(), Some(']') | None) {
                    // The `-` is the last thing in the class, so it is a literal.
                    self.pos = save;
                } else {
                    let high = self.class_atom()?;
                    match high.single() {
                        Some((hi, _)) if hi >= lo => {
                            atom = ClassAtom::Range(lo, hi);
                        }
                        Some(_) => {
                            return Err(self.error("range out of order in character class"));
                        }
                        None => return Err(self.error("invalid character class range")),
                    }
                }
            }
            if let ClassAtom::Nested(_) = atom {
                alloc::try_push(&mut properties, atom.as_set()?)?;
            } else {
                atom.push_into(&mut ranges)?;
            }
        }
        if properties.is_empty() {
            return Ok(Node::Class(negated, ranges));
        }
        let mut members: Vec<ClassSet> = alloc::try_vec_with_capacity(ranges.len())?;
        for (lo, hi) in ranges {
            alloc::try_push(
                &mut members,
                if lo == hi {
                    ClassSet::Char(lo)
                } else {
                    ClassSet::Range(lo, hi)
                },
            )?;
        }
        for property in properties {
            alloc::try_push(&mut members, property)?;
        }
        let set = ClassSet::Union(members);
        Ok(Node::Set(alloc::try_box(if negated {
            ClassSet::Negated(alloc::try_box(set)?)
        } else {
            set
        })?))
    }

    /// One class atom: a single character, a range, or a whole built-in class.
    fn class_atom(&mut self) -> RResult<ClassAtom> {
        let c = self
            .peek()
            .ok_or_else(|| self.error("unterminated character class"))?;
        if c != '\\' {
            self.pos += 1;
            return Ok(ClassAtom::Range(c as u32, c as u32));
        }
        self.pos += 1;
        let e = self
            .peek()
            .ok_or_else(|| self.error("\\ at end of pattern"))?;
        match e {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.pos += 1;
                let (negated, ranges) = class_for(e)?;
                if negated {
                    // `[\D]` means "not a digit". A negated escape inside a class is a
                    // *nested set*, not a range list — `ClassSet::Predefined` carries the
                    // inversion, so `[\S]+` and `[\D]` work the same way `[^\d]` always
                    // has (`S15.10.2.8_A3_T19` is `[\S]+([ \t]+[\S]+)*`).
                    return Ok(ClassAtom::Nested(ClassSet::Predefined { negated, ranges }));
                }
                Ok(ClassAtom::Set(ranges))
            }
            // A property escape is a set, not a range; the caller collects these separately
            // and builds a `ClassSet`. Outside the strict grammars `\p` is the letter `p`,
            // which the Annex B fallback below gives.
            'p' | 'P' if self.unicode => {
                self.pos += 1;
                let node = self.property_escape(e == 'P')?;
                match node {
                    Node::Property { kind, negated } => {
                        Ok(ClassAtom::Nested(ClassSet::Property { kind, negated }))
                    }
                    Node::Set(set) => Ok(ClassAtom::Nested(*set)),
                    Node::Char(character) => Ok(ClassAtom::Range(character, character)),
                    _ => Err(self.error("invalid property escape")),
                }
            }
            _ => {
                self.pos += 1;
                let ch = self.escape_char(e, true)?;
                Ok(ClassAtom::Range(ch, ch))
            }
        }
    }
}

/// What one atom of a character class contributed.
enum ClassAtom {
    /// A single character (which a following `-` may turn into a range).
    Range(u32, u32),
    /// Several ranges, from a `\d`-style escape.
    Set(Vec<(u32, u32)>),
    /// A whole set rather than a range list: a Unicode property escape, or — in `v` mode —
    /// a property *of strings*, which is not even a set of characters.
    Nested(ClassSet),
}

impl ClassAtom {
    /// The bounds, when this atom is exactly one character.
    fn single(&self) -> Option<(u32, u32)> {
        match self {
            ClassAtom::Range(lo, hi) if lo == hi => Some((*lo, *hi)),
            _ => None,
        }
    }

    fn push_into(&self, out: &mut Vec<(u32, u32)>) -> RResult<()> {
        match self {
            ClassAtom::Range(lo, hi) => alloc::try_push(out, (*lo, *hi)),
            ClassAtom::Set(ranges) => alloc::try_extend_slice(out, ranges),
            // A property is not a range, so it never lands in the range list; the caller
            // notices it separately and builds a [`ClassSet`] instead.
            ClassAtom::Nested(_) => Ok(()),
        }
    }

    /// This atom as a set member.
    fn as_set(&self) -> RResult<ClassSet> {
        Ok(match self {
            ClassAtom::Range(lo, hi) if lo == hi => ClassSet::Char(*lo),
            ClassAtom::Range(lo, hi) => ClassSet::Range(*lo, *hi),
            ClassAtom::Set(ranges) => ClassSet::Union(alloc::try_collect(
                ranges.iter().map(|(lo, hi)| ClassSet::Range(*lo, *hi)),
            )?),
            ClassAtom::Nested(set) => crate::clone_set(set)?,
        })
    }
}

/// The code points `\s` matches: WhiteSpace and LineTerminator, which is what the
/// grammar spells out and what the engine matched before the tables existed.
///
/// Module-level rather than a constant inside [`class_for`] because `RegExp.escape` needs
/// the *same* set — `EncodeForRegExpEscape` decides between `\xNN` and a literal by
/// asking whether a code point is WhiteSpace or LineTerminator. Two copies would drift.
pub(crate) const SPACE: &[(u32, u32)] = &[
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

/// Whether `cp` is WhiteSpace or LineTerminator — the set `\s` matches.
pub fn is_space(cp: u32) -> bool {
    SPACE.iter().any(|(lo, hi)| (*lo..=*hi).contains(&cp))
}

fn class_for(c: char) -> RResult<(bool, Vec<(u32, u32)>)> {
    /// `\d` is `[0-9]` and `\w` is `[0-9A-Z_a-z]` — the *ASCII* sets, in both grammars.
    /// The Unicode-aware `\w` that `u`/`v` imply is expressed through `\p{…}` instead.
    const DIGIT: &[(u32, u32)] = &[(0x30, 0x39)];
    const WORD: &[(u32, u32)] = &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)];
    Ok(match c {
        'd' => (false, alloc::try_clone_slice(DIGIT)?),
        'D' => (true, alloc::try_clone_slice(DIGIT)?),
        'w' => (false, alloc::try_clone_slice(WORD)?),
        'W' => (true, alloc::try_clone_slice(WORD)?),
        's' => (false, alloc::try_clone_slice(SPACE)?),
        _ => (true, alloc::try_clone_slice(SPACE)?),
    })
}

/// Turn the two flag strings of `(?add-remove:…)` into [`Modifiers`].
///
/// The early error is on the *pair*: a letter in both halves, or in neither position that
/// makes sense, is a `SyntaxError`. `(?ims-:…)` is legal — the `-` with nothing after it
/// removes nothing.
fn combine_modifiers(add: &str, remove: &str) -> RResult<Modifiers> {
    // Both halves empty is an early error (`(?-:a)`), because the `-` then separates
    // nothing from nothing — the grammar is `RegularExpressionFlags - RegularExpressionFlags`
    // with at least one nonterminal having to match something.
    if add.is_empty() && remove.is_empty() {
        return Err(RegexFail::Syntax(PatternError {
            message: alloc::try_string(
                "invalid regular expression: modifiers cannot both be empty",
            )?,
            position: 0,
        }));
    }
    if let Some(shared) = add.chars().find(|c| remove.contains(*c)) {
        return Err(RegexFail::Syntax(PatternError {
            message: alloc::try_format(format_args!(
                "invalid regular expression: '{shared}' is both added and removed"
            ))?,
            position: 0,
        }));
    }
    let mut modifiers = Modifiers::default();
    for c in add.chars() {
        match c {
            'i' => modifiers.ignore_case = Some(true),
            'm' => modifiers.multiline = Some(true),
            's' => modifiers.dot_all = Some(true),
            _ => {}
        }
    }
    for c in remove.chars() {
        match c {
            'i' => modifiers.ignore_case = Some(false),
            'm' => modifiers.multiline = Some(false),
            's' => modifiers.dot_all = Some(false),
            _ => {}
        }
    }
    Ok(modifiers)
}

/// Whether `c` is one of §22.2.1.1's `SyntaxCharacter`s, or the `/` that
/// `IdentityEscape` also allows.
fn is_syntax_character(c: char) -> bool {
    matches!(
        c,
        '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/'
    )
}
