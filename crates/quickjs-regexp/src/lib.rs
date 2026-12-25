//! A regular expression engine for the `RegExp` builtin.
//!
//! Written from scratch because the workspace has no third-party crates available: the
//! build runs against a fixed, vendored dependency set. The shape is the classic one —
//! parse to a syntax tree ([`parser`]), then match by backtracking over it ([`matcher`]).
//!
//! # What is implemented
//!
//! Literals, `.`, character classes with ranges and `\d \D \w \W \s \S`, `^ $ \b \B`,
//! groups (capturing and `(?:…)`), alternation, greedy and lazy `* + ? {n,m}`,
//! backreferences, lookahead (`(?=…)`, `(?!…)`), and the `g i m s y` flags.
//!
//! # What is not
//!
//! Lookbehind, named groups, and the `u`/`v` flag semantics (surrogate-pair handling,
//! full case folding). These are rejected at parse time or documented here rather than
//! silently mis-matched. The engine works on `char`s, so it is already code-point
//! granular, which covers the common cases.
//!
//! Unicode property escapes (`\p{…}`) *are* implemented, from tables generated out of the
//! Unicode Character Database by `scripts/gen-unicode-tables.py`.

mod alloc;
mod matcher;
mod parser;
pub mod unicode;
mod unicode_tables;

mod casefolding_tables;

pub use matcher::{Anchoring, Captures, Match};
pub use parser::parse;
/// The fallible counterparts of [`parse`] and [`Regex::compile`], for the engine's
/// allocation-failure boundary. Not part of the promise: the promised signatures keep
/// `PatternError` and turn an allocation refusal into the historical abort.
#[doc(hidden)]
pub use parser::parse_fallible;

/// Why compiling a pattern failed: an ordinary syntax error, or an allocation refusal on a
/// pattern-length-driven table.
///
/// The public [`Regex::compile`] and [`parse`] keep their `PatternError` signatures and
/// turn `OutOfMemory` into the historical abort; the hidden `*_fallible` entry points report
/// it, so the engine can raise its catchable `InternalError: out of memory`.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub enum RegexFail {
    /// The pattern is not valid, with the engine's message and offset.
    Syntax(parser::PatternError),
    /// A pattern-length-driven allocation was refused by the allocator.
    OutOfMemory,
}

/// Result type of the fallible internal path (see [`RegexFail`]).
#[doc(hidden)]
pub type RResult<T> = std::result::Result<T, RegexFail>;

/// [`Regex::compile`], reporting an allocation refusal.
///
/// A free function rather than a hidden inherent method because the API-surface walk
/// classifies free functions (like [`parse_fallible`]) as internal; the promised
/// `Regex::compile` signature stays as frozen.
#[doc(hidden)]
pub fn compile_fallible(source: &str, flags: Flags) -> RResult<Regex> {
    Regex::compile_fallible(source, flags)
}

/// [`Regex::exec_at`], reporting an allocation refusal.
#[doc(hidden)]
pub fn exec_fallible_at(regex: &Regex, input: &[u32], from: usize) -> RResult<Option<Match>> {
    regex.exec_fallible_at(input, from)
}

/// Turn an allocation refusal into the abort the total public entry points have always had.
pub(crate) fn abort_on_alloc_failure<T>(result: RResult<T>) -> Result<T, parser::PatternError> {
    match result {
        Ok(value) => Ok(value),
        Err(RegexFail::Syntax(error)) => Err(error),
        Err(RegexFail::OutOfMemory) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<u64>())
        }
    }
}

/// The flags a pattern was compiled with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    /// `g`: `exec` advances `lastIndex` and `String` methods replace every match.
    pub global: bool,
    /// `i`: case-insensitive matching.
    pub ignore_case: bool,
    /// `m`: `^` and `$` also match at line terminators.
    pub multiline: bool,
    /// `s`: `.` also matches line terminators.
    pub dot_all: bool,
    /// `y`: a match must start exactly at `lastIndex`.
    pub sticky: bool,
    /// `u`: accepted but only affects validation, which this engine does not do.
    pub unicode: bool,
    /// `d`: `exec` also reports index pairs. Accepted; the array's `.indices` is built
    /// by the RegExp builtin.
    pub has_indices: bool,
    /// `v`: Unicode-aware matching with the full character-class set grammar.
    ///
    /// Mutually exclusive with `u`, and strict about the same things — plus it accepts
    /// nested classes, `&&`/`--` and `\q{…}` string sets, which `u` does not.
    pub unicode_sets: bool,
}

impl Flags {
    /// Parse a flag string, rejecting anything unknown or repeated.
    ///
    /// Returns the flags and the canonical order the spec fixes for `.flags`.
    pub fn parse(text: &str) -> Option<Flags> {
        let mut flags = Flags::default();
        let mut seen = [false; 8];
        for c in text.chars() {
            let (slot, target) = match c {
                'g' => (0, &mut flags.global),
                'i' => (1, &mut flags.ignore_case),
                'm' => (2, &mut flags.multiline),
                's' => (3, &mut flags.dot_all),
                'y' => (4, &mut flags.sticky),
                'u' => (5, &mut flags.unicode),
                'd' => (6, &mut flags.has_indices),
                'v' => (7, &mut flags.unicode_sets),
                _ => return None,
            };
            if seen[slot] {
                return None;
            }
            seen[slot] = true;
            *target = true;
        }
        // `u` and `v` are two dialects of the same strict grammar, so a pattern cannot ask
        // for both.
        if flags.unicode && flags.unicode_sets {
            return None;
        }
        Some(flags)
    }

    /// The flags in the order `.flags` reports them.
    pub fn as_flag_string(self) -> String {
        let mut out = String::new();
        for (present, letter) in [
            (self.has_indices, 'd'),
            (self.global, 'g'),
            (self.ignore_case, 'i'),
            (self.multiline, 'm'),
            (self.dot_all, 's'),
            (self.unicode, 'u'),
            (self.unicode_sets, 'v'),
            (self.sticky, 'y'),
        ] {
            if present {
                out.push(letter);
            }
        }
        out
    }
}

/// The Unicode properties this engine can answer.
///
/// The tables live in [`unicode_tables`] and the grammar in [`unicode`], both generated or
/// derived from the Unicode Character Database. This alias is what the syntax tree carries,
/// so a pattern's properties are resolved exactly once, at parse time.
pub use unicode::Property as PropertyKind;

pub use parser::is_space;

/// The flag changes a `(?ims-ims:…)` group makes, each side optional.
///
/// `None` means "leave it alone", which is what makes `(?-s:…)` inside an `s`-flagged
/// pattern keep `i` and `m` exactly as they were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// `i` — added when `Some(true)`, removed when `Some(false)`.
    pub ignore_case: Option<bool>,
    /// `m`.
    pub multiline: Option<bool>,
    /// `s`.
    pub dot_all: Option<bool>,
}

impl Modifiers {
    /// This set of changes applied to `flags`, which is what a group's contents see.
    pub fn apply(self, flags: Flags) -> Flags {
        let mut out = flags;
        if let Some(value) = self.ignore_case {
            out.ignore_case = value;
        }
        if let Some(value) = self.multiline {
            out.multiline = value;
        }
        if let Some(value) = self.dot_all {
            out.dot_all = value;
        }
        out
    }

    /// Whether this changes nothing, in which case the group need not carry it.
    pub fn is_empty(self) -> bool {
        self.ignore_case.is_none() && self.multiline.is_none() && self.dot_all.is_none()
    }
}

/// One node of the pattern's syntax tree.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Node {
    /// Matches nothing: the identity of a concatenation.
    Empty,
    /// A literal character.
    ///
    /// A `u32` rather than a `char`: an unpaired surrogate is a legal code point in a JS
    /// string, and `\p{Cs}` has to be able to match it, but `char` cannot hold one. The
    /// value is a code point, always in `0..=0x10FFFF`.
    Char(u32),
    /// `.`
    Any,
    /// `[...]`, or a bare `\d`-style escape. The flag says whether the set is inverted.
    Class(bool, Vec<(u32, u32)>),
    /// A `v`-mode character class: sets, nesting, `&&`, `--` and `\q{…}` strings.
    Set(Box<ClassSet>),
    /// `\p{Name}` / `\P{Name}`: a Unicode property escape.
    ///
    /// A separate node rather than a [`Node::Class`] because a property like `Lower` covers
    /// a thousand-odd ranges, so materialising it as a range list would be both wasteful and
    /// a snapshot of whatever Unicode version the table was generated from. The matcher asks
    /// the property directly instead.
    Property {
        /// Which property.
        kind: PropertyKind,
        /// `\P{…}` rather than `\p{…}`.
        negated: bool,
    },
    /// `^`
    Start,
    /// `$`
    End,
    /// `\b` when true, `\B` when false.
    WordBoundary(bool),
    /// `(…)` with a capture index, or `(?:…)` with none.
    Group {
        /// Which capture register the group fills; `None` for `(?:…)`.
        index: Option<usize>,
        /// `(?<name>…)`, if the group is named. A named group is *also* numbered — the
        /// name is an alias for `index`, which is why both live here rather than one
        /// replacing the other: `m.groups.name` and `m[2]` must report the same capture.
        name: Option<String>,
        /// `(?i:…)`, `(?-s:…)` and friends: flag changes that apply **inside** the group
        /// and nowhere else (§22.2.2.4 `CompileAtom`, ES2025 "regexp-modifiers").
        modifiers: Option<Modifiers>,
        /// The group's contents.
        node: Box<Node>,
    },
    /// A sequence.
    Concat(Vec<Node>),
    /// `a|b`
    Alt(Vec<Node>),
    /// `*`, `+`, `?`, `{n,m}`, greedy or lazy.
    Repeat {
        /// What is repeated.
        node: Box<Node>,
        /// Fewest repetitions.
        min: u32,
        /// Most repetitions, or `None` for unbounded.
        max: Option<u32>,
        /// Greedy matches try one more repetition first; lazy ones try the rest first.
        greedy: bool,
    },
    /// `\1`
    Backref(usize),
    /// `(?=…)` / `(?!…)` / `(?<=…)` / `(?<!…)`.
    Look {
        /// The assertion's contents.
        node: Box<Node>,
        /// `true` for lookahead, `false` for lookbehind.
        ahead: bool,
        /// `(?!)` / `(?<!)` rather than `(?=)` / `(?<=)`.
        negated: bool,
    },
}

impl Node {
    /// Whether the node can match the empty string.
    ///
    /// The regexp-aware `String` methods need this to avoid looping forever on a pattern
    /// like `/(?:)/g`, which matches at every position without advancing.
    pub fn nullable(&self) -> bool {
        match self {
            Node::Empty | Node::Start | Node::End | Node::WordBoundary(_) | Node::Look { .. } => {
                true
            }
            Node::Char(_)
            | Node::Any
            | Node::Class(..)
            | Node::Property { .. }
            | Node::Set(_)
            | Node::Backref(_) => false,
            Node::Group { node, .. } => node.nullable(),
            Node::Concat(nodes) => nodes.iter().all(Node::nullable),
            Node::Alt(branches) => branches.iter().any(Node::nullable),
            Node::Repeat { min, node, .. } => *min == 0 || node.nullable(),
        }
    }
}

/// A character class as the `v` flag defines it.
///
/// `v` replaces the flat "list of ranges" of the older grammar with a real set algebra, so
/// `[[a-c]&&B]` is the intersection of a nested class with a letter and `[\q{BC|A}]` is a set
/// of *strings* rather than characters. That last part is why this cannot collapse into
/// [`Node::Class`]: a member of a set may be two characters long, so matching it consumes a
/// variable number of them.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ClassSet {
    /// One character.
    Char(u32),
    /// An inclusive range.
    Range(u32, u32),
    /// A Unicode property escape.
    Property {
        /// Which property.
        kind: PropertyKind,
        /// `\P{…}` rather than `\p{…}`.
        negated: bool,
    },
    /// A `\d`-style predefined set, with its own inversion.
    Predefined {
        /// Whether the set is inverted (`\D`).
        negated: bool,
        /// The ranges the plain form stands for.
        ranges: Vec<(u32, u32)>,
    },
    /// One of several strings, from `\q{…}`. A member may be longer than one character.
    Strings(Vec<Vec<u32>>),
    /// A property of strings (`v` mode only): `\p{RGI_Emoji}` and friends.
    ///
    /// Borrowed from the generated table rather than copied into the tree. The whole point
    /// of `Strings` is that a set can have members longer than one character, and an emoji
    /// property has thousands of them — `RGI_Emoji` alone is over three thousand — so
    /// cloning them per compiled pattern would be a copy of a static for no reason.
    Sequences(&'static [&'static [u32]]),
    /// Any member of any operand.
    Union(Vec<ClassSet>),
    /// Members present in every operand.
    Intersection(Vec<ClassSet>),
    /// Members of the first operand that the second does not have.
    Difference(Box<ClassSet>, Box<ClassSet>),
    /// `[^…]`.
    Negated(Box<ClassSet>),
}

/// Whether a `v`-mode set contains a member longer than one character.
///
/// A negated set is a complement of characters, so such a member cannot be expressed and the
/// grammar rejects the pattern instead of matching one character of a longer string. The
/// matcher also needs this: a set with a multi-character member cannot take the
/// single-character repetition fast path.
fn set_has_strings(set: &ClassSet) -> bool {
    match set {
        ClassSet::Strings(members) => members.iter().any(|member| member.len() > 1),
        ClassSet::Sequences(members) => members.iter().any(|member| member.len() > 1),
        ClassSet::Union(operands) | ClassSet::Intersection(operands) => {
            operands.iter().any(set_has_strings)
        }
        ClassSet::Difference(left, right) => set_has_strings(left) || set_has_strings(right),
        ClassSet::Negated(inner) => set_has_strings(inner),
        ClassSet::Char(_) | ClassSet::Range(..) | ClassSet::Property { .. } => false,
        ClassSet::Predefined { .. } => false,
    }
}

/// The longest text a set can consume, in characters.
///
/// A lookbehind matched right to left has to know how far back a multi-character set could
/// reach, and there is no other way to ask: `\q{BC|A}` reaches two, `[a]` one, `\p{RGI_Emoji}`
/// as far as its longest member. Single-character shapes answer `1`, and an empty set `0`.
fn set_max_length(set: &ClassSet) -> usize {
    match set {
        ClassSet::Char(_) | ClassSet::Range(..) | ClassSet::Property { .. } => 1,
        ClassSet::Predefined { .. } => 1,
        ClassSet::Strings(members) => members.iter().map(Vec::len).max().unwrap_or(0),
        ClassSet::Sequences(members) => {
            members.iter().map(|member| member.len()).max().unwrap_or(0)
        }
        ClassSet::Union(operands) | ClassSet::Intersection(operands) => {
            operands.iter().map(set_max_length).max().unwrap_or(0)
        }
        ClassSet::Difference(left, _) => set_max_length(left),
        ClassSet::Negated(_) => 1,
    }
}

/// A compiled pattern.
pub struct Regex {
    /// The original source, which `.source` reports.
    pub source: String,
    /// The flags it was compiled with.
    pub flags: Flags,
    /// Root of the syntax tree.
    pub node: Node,
    /// How many capture groups it has, excluding the whole-match register.
    pub groups: usize,
    /// The named groups as `(name, capture index)`, for building `m.groups`.
    pub names: Vec<(String, usize)>,
    /// Whether it can match the empty string.
    pub nullable: bool,
}

impl Regex {
    /// Compile `source` with `flags`.
    pub fn compile(source: &str, flags: Flags) -> Result<Regex, parser::PatternError> {
        abort_on_alloc_failure(Regex::compile_fallible(source, flags))
    }

    /// [`Regex::compile`], reporting an allocation refusal.
    pub(crate) fn compile_fallible(source: &str, flags: Flags) -> RResult<Regex> {
        // A pattern without `u`/`v` is a sequence of UTF-16 **code units**, not code points:
        // `(?:😀)+` binds `+` to the low surrogate alone, and `[😀]` is a two-unit class.
        // The parser reads `char`s, which cannot hold a lone surrogate and which read an
        // astral character as one atom, so that view is spelled out first — see
        // [`code_unit_source`].
        let parsed = if flags.unicode || flags.unicode_sets {
            parser::parse_fallible(source, flags)?
        } else {
            let text = code_unit_source(source)?;
            parser::parse_fallible(&text, flags)?
        };
        Ok(Regex {
            source: alloc::try_string(source)?,
            flags,
            node: parsed.node,
            groups: parsed.groups,
            names: parsed.names,
            nullable: parsed.nullable,
        })
    }

    /// Whether matching proceeds per UTF-16 **code unit** rather than per code point.
    ///
    /// This decides what [`Regex::exec_at`]'s input means, so a caller that builds the
    /// input itself has to ask:
    ///
    /// * `false` (`u` or `v`): the input is the string's code points, and the offsets a
    ///   match reports count code points.
    /// * `true`: the input is the string's UTF-16 code units, and the offsets count code
    ///   units — which is the unit `lastIndex`, `index`, `.length` and the `d` flag's pairs
    ///   are all expressed in, so those need no conversion at all.
    pub fn per_code_unit(&self) -> bool {
        !(self.flags.unicode || self.flags.unicode_sets)
    }

    /// Run the pattern at `from`, returning the leftmost-first match.
    ///
    /// `input` and `from` are in the unit [`Regex::per_code_unit`] describes, and `from` has
    /// to fall on a boundary of that kind.
    pub fn exec_at(&self, input: &[u32], from: usize) -> Option<Match> {
        abort_on_alloc_failure(self.exec_fallible_at(input, from)).unwrap_or(None)
    }

    /// [`Regex::exec_at`], reporting an allocation refusal.
    pub(crate) fn exec_fallible_at(&self, input: &[u32], from: usize) -> RResult<Option<Match>> {
        let anchoring = if self.flags.sticky {
            Anchoring::At(from)
        } else {
            Anchoring::Search
        };
        matcher::exec(&self.node, self.groups, self.flags, input, from, anchoring)
    }
}

/// A deep copy of a `v`-mode set, allocated fallibly.
///
/// The parser clones a nested set into its parent's union; `#[derive(Clone)]` on
/// [`ClassSet`] would call `handle_alloc_error` on a pattern-long chain of sets.
pub(crate) fn clone_set(set: &ClassSet) -> RResult<ClassSet> {
    Ok(match set {
        ClassSet::Char(c) => ClassSet::Char(*c),
        ClassSet::Range(lo, hi) => ClassSet::Range(*lo, *hi),
        ClassSet::Property { kind, negated } => ClassSet::Property {
            kind: *kind,
            negated: *negated,
        },
        ClassSet::Predefined { negated, ranges } => ClassSet::Predefined {
            negated: *negated,
            ranges: alloc::try_clone_slice(ranges)?,
        },
        ClassSet::Strings(members) => {
            let mut out = alloc::try_vec_with_capacity(members.len())?;
            for member in members {
                alloc::try_push(&mut out, alloc::try_clone_slice(member)?)?;
            }
            ClassSet::Strings(out)
        }
        ClassSet::Sequences(members) => ClassSet::Sequences(members),
        ClassSet::Union(operands) => {
            let mut out = alloc::try_vec_with_capacity(operands.len())?;
            for operand in operands {
                alloc::try_push(&mut out, clone_set(operand)?)?;
            }
            ClassSet::Union(out)
        }
        ClassSet::Intersection(operands) => {
            let mut out = alloc::try_vec_with_capacity(operands.len())?;
            for operand in operands {
                alloc::try_push(&mut out, clone_set(operand)?)?;
            }
            ClassSet::Intersection(out)
        }
        ClassSet::Difference(left, right) => ClassSet::Difference(
            alloc::try_box(clone_set(left)?)?,
            alloc::try_box(clone_set(right)?)?,
        ),
        ClassSet::Negated(inner) => ClassSet::Negated(alloc::try_box(clone_set(inner)?)?),
    })
}

/// `source` rewritten so that every astral code point is read as its two code units.
///
/// Only non-Unicode patterns need this, and it has to happen before parsing rather than in
/// the matcher: the unit a quantifier binds to and the unit a character class holds are both
/// decided while parsing. `/😀+/` is `\uD83D\uDE00+` — two atoms, the second one repeated —
/// and `/[\u{1F600}]/` is a class of two units, which is also why `/[😀-😁]/` is a
/// `SyntaxError` (the range `\uDE00-\uD83D` is out of order).
///
/// Two forms need care because they are not "two atoms":
///
/// * `\😀` is an identity escape, and an identity escape is a single atom over both units, so
///   it keeps its grouping (`(?:\uD83D\uDE00)`) — otherwise the `+` in `/\😀+/` would bind to
///   the low surrogate alone.
/// * Inside a class the same escape cannot open a group, so the backslash is simply dropped:
///   `[\😀]` and `[😀]` are the same two-unit class.
fn code_unit_source(source: &str) -> RResult<String> {
    let mut out = String::new();
    out.try_reserve_exact(source.len())
        .map_err(|_| RegexFail::OutOfMemory)?;
    let mut escaped = false;
    let mut in_class = false;
    for c in source.chars() {
        let backslash_before = std::mem::replace(&mut escaped, false);
        if c == '\\' && !backslash_before {
            escaped = true;
            out.push(c);
            continue;
        }
        if (c as u32) > 0xFFFF {
            if backslash_before {
                out.pop();
                if !in_class {
                    out.push_str("(?:");
                    push_code_units(c as u32, &mut out)?;
                    out.push(')');
                    continue;
                }
            }
            push_code_units(c as u32, &mut out)?;
            continue;
        }
        if !backslash_before {
            match c {
                '[' if !in_class => in_class = true,
                ']' => in_class = false,
                _ => {}
            }
        }
        out.push(c);
    }
    Ok(out)
}

/// `\uNNNN\uNNNN` for an astral code point's surrogate pair.
fn push_code_units(value: u32, out: &mut String) -> RResult<()> {
    let offset = value - 0x10000;
    for unit in [0xD800 + (offset >> 10), 0xDC00 + (offset & 0x3FF)] {
        alloc::try_push_str(out, &alloc::try_format(format_args!("\\u{unit:04x}"))?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Match `pattern` against `text`, returning the matched slice.
    ///
    /// The input is built in whichever unit the pattern matches in — code units without
    /// `u`/`v`, code points with them — which is the contract [`Regex::per_code_unit`]
    /// documents for `exec_at`.
    fn find(pattern: &str, flags: &str, text: &str) -> Option<String> {
        let regex = Regex::compile(pattern, Flags::parse(flags).expect("flags")).expect("pattern");
        let input: Vec<u32> = if regex.per_code_unit() {
            text.encode_utf16().map(u32::from).collect()
        } else {
            text.chars().map(|c| c as u32).collect()
        };
        let matched = regex.exec_at(&input, 0)?;
        let units: Vec<u16> = input[matched.start..matched.end]
            .iter()
            .flat_map(|unit| {
                if *unit > 0xFFFF {
                    let offset = unit - 0x10000;
                    vec![
                        0xD800 + (offset >> 10) as u16,
                        0xDC00 + (offset & 0x3FF) as u16,
                    ]
                } else {
                    vec![*unit as u16]
                }
            })
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    #[test]
    fn literals_and_dot() {
        assert_eq!(find("abc", "", "xxabcxx").as_deref(), Some("abc"));
        assert_eq!(find("a.c", "", "abc").as_deref(), Some("abc"));
        assert_eq!(find("a.c", "", "a\nc"), None);
        assert_eq!(find("a.c", "s", "a\nc").as_deref(), Some("a\nc"));
        assert_eq!(find("zzz", "", "abc"), None);
    }

    #[test]
    fn anchors() {
        assert_eq!(find("^abc", "", "abc").as_deref(), Some("abc"));
        assert_eq!(find("^bc", "", "abc"), None);
        assert_eq!(find("bc$", "", "abc").as_deref(), Some("bc"));
        assert_eq!(find("^abc", "m", "x\nabc").as_deref(), Some("abc"));
        assert_eq!(find("abc$", "m", "abc\nx").as_deref(), Some("abc"));
        assert_eq!(find("^abc$", "", "abc").as_deref(), Some("abc"));
    }

    #[test]
    fn classes_and_escapes() {
        assert_eq!(find("[a-c]+", "", "xxabcxx").as_deref(), Some("abc"));
        assert_eq!(find("[^a-c]+", "", "abcxyz").as_deref(), Some("xyz"));
        assert_eq!(find("\\d+", "", "ab123cd").as_deref(), Some("123"));
        assert_eq!(find("\\w+", "", "  foo_1 ").as_deref(), Some("foo_1"));
        assert_eq!(find("\\s+", "", "a \t b").as_deref(), Some(" \t "));
        assert_eq!(find("[\\d]+", "", "a12").as_deref(), Some("12"));
        assert_eq!(find("\\x41", "", "zA").as_deref(), Some("A"));
        assert_eq!(find("\\u0041", "", "zA").as_deref(), Some("A"));
        // `[]` is an **empty** class outside `u` mode (Annex B), so `[]]` matches nothing at
        // all — V8 agrees. A trailing `-` is a literal.
        assert_eq!(find("[]]", "", "x]"), None);
        assert_eq!(find("[^]", "", "x").as_deref(), Some("x"));
        assert_eq!(find("[a-]", "", "x-").as_deref(), Some("-"));
    }

    #[test]
    fn quantifiers_are_greedy_unless_asked_otherwise() {
        assert_eq!(find("<.+>", "", "<a><b>").as_deref(), Some("<a><b>"));
        assert_eq!(find("<.+?>", "", "<a><b>").as_deref(), Some("<a>"));
        assert_eq!(find("ab*", "", "abbbc").as_deref(), Some("abbb"));
        assert_eq!(find("ab+", "", "ac"), None);
        assert_eq!(find("colou?r", "", "color").as_deref(), Some("color"));
        assert_eq!(find("a{2,3}", "", "aaaa").as_deref(), Some("aaa"));
        assert_eq!(find("a{2}", "", "a"), None);
        assert_eq!(find("a{2,}", "", "aaaa").as_deref(), Some("aaaa"));
        // A brace that is not a quantifier is a literal.
        assert_eq!(find("a{x}", "", "a{x}").as_deref(), Some("a{x}"));
    }

    #[test]
    fn alternation_and_groups() {
        assert_eq!(find("cat|dog", "", "a dog").as_deref(), Some("dog"));
        assert_eq!(find("(?:ab)+", "", "ababx").as_deref(), Some("abab"));
        let regex = Regex::compile("(a)(b)?", Flags::default()).expect("pattern");
        let input: Vec<u32> = vec!['a' as u32];
        let found = regex.exec_at(&input, 0).expect("match");
        assert_eq!(found.captures[1], Some((0, 1)));
        assert_eq!(found.captures[2], None);
    }

    #[test]
    fn backreferences_and_boundaries() {
        assert_eq!(find("(a+)-\\1", "", "aa-aa").as_deref(), Some("aa-aa"));
        assert_eq!(
            find("\\bword\\b", "", "a word here").as_deref(),
            Some("word")
        );
        assert_eq!(find("\\bword\\b", "", "swordfish"), None);
    }

    #[test]
    fn lookahead() {
        assert_eq!(find("foo(?=bar)", "", "foobar").as_deref(), Some("foo"));
        assert_eq!(find("foo(?!bar)", "", "foobaz").as_deref(), Some("foo"));
        assert_eq!(find("foo(?!bar)", "", "foobar"), None);
    }

    #[test]
    fn ignore_case_and_sticky() {
        assert_eq!(find("abc", "i", "xABC").as_deref(), Some("ABC"));
        assert_eq!(find("[a-z]+", "i", "ABC").as_deref(), Some("ABC"));
        let regex = Regex::compile("b", Flags::parse("y").expect("flags")).expect("pattern");
        let input: Vec<u32> = "abc".chars().map(|c| c as u32).collect();
        assert!(regex.exec_at(&input, 1).is_some());
        // Sticky refuses to search forward.
        assert!(regex.exec_at(&input, 0).is_none());
    }

    #[test]
    fn malformed_syntax_is_reported() {
        assert!(Regex::compile("(a", Flags::default()).is_err());
        assert!(Regex::compile("a)", Flags::default()).is_err());
        assert!(Regex::compile("*a", Flags::default()).is_err());
        assert!(Regex::compile("[z-a]", Flags::default()).is_err());
        // Named groups and lookbehind are supported now, so what must fail is the
        // *malformed* form of them: an empty name, a missing `>`, and a duplicate name
        // (`(?<a>x)(?<a>y)` is a `SyntaxError` in every flag mode).
        assert!(Regex::compile("(?<>a)", Flags::default()).is_err());
        assert!(Regex::compile("(?<n a)", Flags::default()).is_err());
        assert!(Regex::compile("(?<a>x)(?<a>y)", Flags::default()).is_err());
        // A lookbehind still has to be closed.
        assert!(Regex::compile("(?<=a", Flags::default()).is_err());
    }

    #[test]
    fn lookbehind_and_named_groups_work() {
        assert_eq!(find("(?<=a)b", "", "ab").as_deref(), Some("b"));
        assert_eq!(find("(?<=a)b", "", "xb"), None);
        assert_eq!(find("(?<!a)b", "", "xb").as_deref(), Some("b"));
        // Variable width, which a fixed-width implementation would miss.
        assert_eq!(find("(?<=a+)b", "", "aaab").as_deref(), Some("b"));

        let regex =
            Regex::compile("(?<year>\\d{4})-(?<mon>\\d{2})", Flags::default()).expect("pattern");
        assert_eq!(
            regex.names,
            vec![("year".to_string(), 1), ("mon".to_string(), 2)]
        );
        // A named group is *also* numbered: the name is an alias, not a replacement.
        let input = points("2026-11");
        let found = regex.exec_at(&input, 0).expect("match");
        assert_eq!(found.captures[1], Some((0, 4)));
        assert_eq!(found.captures[2], Some((5, 7)));
    }

    /// A code point list for a `&str`, which is what the engine matches against.
    fn points(text: &str) -> Vec<u32> {
        text.chars().map(|c| c as u32).collect()
    }

    #[test]
    fn unicode_property_escapes_resolve() {
        let cases = [
            (r"\p{Lu}", 'A', true),
            (r"\p{Lu}", 'a', false),
            (r"\p{Ll}", 'a', true),
            // The group value `L` covers every letter.
            (r"\p{L}", 'A', true),
            // Aliases name the same property.
            (r"\p{Alpha}", 'A', true),
            (r"\p{Alphabetic}", 'A', true),
            (r"\p{sc=Grek}", '\u{3b1}', true),
            (r"\p{Script=Greek}", '\u{3b1}', true),
            (r"\p{Emoji}", '\u{1f600}', true),
            (r"\p{Zs}", ' ', true),
            // The negation.
            (r"\P{Lu}", 'a', true),
            (r"\P{Lu}", 'A', false),
        ];
        for (pattern, input, expected) in cases {
            let regex = Regex::compile(pattern, Flags::parse("u").expect("flags")).expect(pattern);
            let input = points(&input.to_string());
            assert_eq!(
                regex.exec_at(&input, 0).is_some(),
                expected,
                "{pattern} against {input:?}"
            );
        }
    }

    #[test]
    fn unknown_and_special_property_names_are_refused() {
        // The grammar's name set is closed, so a name it does not list is an error rather
        // than a property that matches nothing.
        for pattern in [
            r"\p{Nope}",
            // A bare script name is not allowed; `Script=` is required.
            r"\p{Greek}",
            // A binary property takes no value.
            r"\p{ASCII=Yes}",
            // Deprecated by Unicode and absent from the grammar's list.
            r"\p{Expands_On_NFC}",
            r"\p{Hyphen}",
            // Not a Unicode property at all.
            r"\p{Block=Adlam}",
            r"\p{General_Category}",
            r"\p{}",
            r"\p{Upper=Lower}",
        ] {
            assert!(
                Regex::compile(pattern, Flags::parse("u").expect("flags")).is_err(),
                "{pattern} should not compile"
            );
        }
    }

    #[test]
    fn a_lone_surrogate_is_a_code_point() {
        // `\p{Cs}` has to match an unpaired surrogate, which is why the input is `u32` and
        // not `char`.
        let regex = Regex::compile(r"\p{Cs}", Flags::parse("u").expect("flags")).expect("pattern");
        let input = vec![0xD800];
        assert_eq!(
            regex.exec_at(&input, 0).map(|m| (m.start, m.end)),
            Some((0, 1))
        );
        // A paired surrogate is one code point, so it is not `Cs`.
        let astral = points("\u{1f600}");
        assert!(regex.exec_at(&astral, 0).is_none());
    }

    #[test]
    fn a_long_repeat_does_not_exhaust_the_stack() {
        // A backtracking matcher recurses once per repetition; the fast path has to consume
        // a single-character body in a loop or this overflows the native stack.
        let regex =
            Regex::compile(r"^\p{ASCII}+$", Flags::parse("u").expect("flags")).expect("pattern");
        let input: Vec<u32> = (0u32..=0x7F).cycle().take(200_000).collect();
        assert!(regex.exec_at(&input, 0).is_some());
    }

    #[test]
    fn empty_matches_do_not_loop() {
        let regex = Regex::compile("(?:)", Flags::default()).expect("pattern");
        assert!(regex.nullable);
        let input: Vec<u32> = "ab".chars().map(|c| c as u32).collect();
        assert_eq!(
            regex.exec_at(&input, 0).map(|m| (m.start, m.end)),
            Some((0, 0))
        );
    }

    // -- the matching unit: code unit without `u`/`v`, code point with them ---------

    #[test]
    fn a_dot_is_one_code_unit_without_the_unicode_flag() {
        // §22.2.2.8: `.` matches one code unit, so an astral character is two of them.
        assert_eq!(find("^.$", "", "\u{10300}"), None);
        assert_eq!(find("^.$", "u", "\u{10300}").as_deref(), Some("\u{10300}"));
        // The other three line terminators were only excluded on the repeat fast path
        // before, so `/^.$/` and `/./` disagreed about them.
        for terminator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            assert_eq!(find(".", "", terminator), None, "{terminator:?}");
            assert_eq!(find(".", "s", terminator).as_deref(), Some(terminator));
        }
    }

    #[test]
    fn a_quantifier_binds_to_one_code_unit_without_the_unicode_flag() {
        // `/😀+/` is `\uD83D\uDE00+`: two atoms, and the repeat applies to the second.
        assert_eq!(find("😀+", "", "😀😀").as_deref(), Some("😀"));
        assert_eq!(find("😀+", "u", "😀😀").as_deref(), Some("😀😀"));
        // A bare astral character is still two atoms that both have to be there.
        assert_eq!(find("😀", "", "x😀").as_deref(), Some("😀"));
        // An identity escape over an astral character is one atom, so `+` repeats the pair.
        assert_eq!(find(r"\😀+", "", "😀😀").as_deref(), Some("😀😀"));
    }

    #[test]
    fn a_class_without_the_unicode_flag_holds_code_units() {
        // `[😀]` is `[\uD83D\uDE00]`, so it matches either half — including one on its own,
        // which a `&str` cannot even spell (hence the raw `u32` input).
        let regex = Regex::compile("[😀]", Flags::default()).expect("pattern");
        let lone = [0xD83D];
        assert_eq!(
            regex.exec_at(&lone, 0).map(|m| (m.start, m.end)),
            Some((0, 1))
        );
        let pair = [0xD83D, 0xDE00];
        assert_eq!(
            regex.exec_at(&pair, 0).map(|m| (m.start, m.end)),
            Some((0, 1))
        );
        // The same class under `u` is one code point: the input is code points there, so
        // the pair arrives as U+1F600 and the lone halves do not belong to the class.
        let unicode = Regex::compile("[😀]", Flags::parse("u").expect("flags")).expect("pattern");
        assert_eq!(
            unicode.exec_at(&[0x1F600], 0).map(|m| (m.start, m.end)),
            Some((0, 1))
        );
        assert!(unicode.exec_at(&lone, 0).is_none());
        // A range over the halves is out of order, which the reference rejects too.
        assert!(Regex::compile("[😀-😁]", Flags::default()).is_err());
    }

    #[test]
    fn case_folding_differs_between_the_dialects() {
        // `ſ` upper-cases to `S`, which crosses out of ASCII — and §22.2.2.9 step 2.e
        // forbids that mapping in a non-Unicode pattern.
        assert_eq!(find("s", "i", "\u{17F}"), None);
        assert_eq!(find("s", "ui", "\u{17F}").as_deref(), Some("\u{17F}"));
        // `K` KELVIN SIGN folds to `k` and is the other ASCII-crossing fold.
        assert_eq!(find("k", "i", "\u{212A}"), None);
        assert_eq!(find("k", "ui", "\u{212A}").as_deref(), Some("\u{212A}"));
        // `\w` is `[A-Za-z0-9_]` plus its case-folding orbit under `i` in a Unicode
        // pattern, which is where the two of them get in.
        assert_eq!(find(r"\w", "i", "\u{17F}"), None);
        assert_eq!(find(r"\w", "ui", "\u{17F}").as_deref(), Some("\u{17F}"));
        assert_eq!(find(r"\w", "vi", "\u{212A}").as_deref(), Some("\u{212A}"));
        // `ß` upper-cases to two characters (`"SS"`), so it only folds to itself without
        // `u`; `ẞ` is in its simple case-folding orbit under `ui`.
        assert_eq!(find("ß", "i", "ẞ"), None);
        assert_eq!(find("ß", "ui", "ẞ").as_deref(), Some("ẞ"));
        // `İ`.to_lowercase() is two code points (`i` + U+0307), and taking the first of
        // them was how `\b/i` used to call U+0130 a word character.
        assert_eq!(find("İ", "ui", "i"), None);
        assert_eq!(find("i", "i", "İ"), None);
    }
}
