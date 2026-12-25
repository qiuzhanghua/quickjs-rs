//! A backtracking matcher over the tree [`parser`](super::parser) produces.
//!
//! The matcher is written in continuation-passing style: `seq` walks a list of nodes and
//! calls `k` with the position it reached, and `k` returns `false` to ask for another
//! possibility. That is what makes greedy quantifiers work — a repeat tries one more
//! iteration first and falls back to the continuation — and it is why captures are
//! passed by shared reference and copied when a group is entered, rather than mutated in
//! place: a branch that fails must not leave its captures behind.

use super::{
    ClassSet, Flags, Node, PropertyKind, RResult, RegexFail, set_has_strings, set_max_length,
};

/// Capture register: `caps[0]` is the whole match, `caps[n]` is group `n`.
pub type Captures = Vec<Option<(usize, usize)>>;

/// One successful match.
pub struct Match {
    /// Byte-independent character offsets; the caller turns them into string slices.
    pub start: usize,
    /// Exclusive end of the match.
    pub end: usize,
    /// Group captures, indexed like [`Captures`].
    pub captures: Captures,
}

/// Where a match may begin.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Anchoring {
    /// Try every starting position, as `exec` does.
    Search,
    /// Only at the given position, as a sticky (`y`) or global-scan step does.
    At(usize),
}

/// Try to match `node` against `input`, returning the leftmost match.
pub fn exec(
    node: &Node,
    groups: usize,
    flags: Flags,
    input: &[u32],
    from: usize,
    anchoring: Anchoring,
) -> RResult<Option<Match>> {
    let matcher = Matcher {
        input,
        flags,
        failed: std::cell::Cell::new(false),
        budget: std::cell::Cell::new(input.len().saturating_mul(BUDGET_PER_CHAR) + 4096),
    };
    let starts: Box<dyn Iterator<Item = usize>> = match anchoring {
        Anchoring::At(position) => Box::new(std::iter::once(position)),
        Anchoring::Search => Box::new(from..=input.len()),
    };
    for start in starts {
        if start > input.len() {
            break;
        }
        // The capture register is sized by the pattern's group count, so it is allocated
        // fallibly; every later copy of it goes through `clone_caps`, which records a
        // refusal on the matcher and unwinds as "no match".
        let mut caps: Captures = Vec::new();
        caps.try_reserve_exact(groups + 1)
            .map_err(|_| RegexFail::OutOfMemory)?;
        caps.resize(groups + 1, None);
        let mut found = None;
        let mut record = |end: usize, caps: &Captures| {
            let Some(mut caps) = matcher.clone_caps(caps) else {
                return false;
            };
            caps[0] = Some((start, end));
            found = Some(Match {
                start,
                end,
                captures: caps,
            });
            // `true` stops the search: the first end position reached for this start is
            // the match, because alternatives and greedy repeats are tried in order.
            true
        };
        let hit = matcher.seq(
            flags,
            std::slice::from_ref(node),
            start,
            &caps,
            &mut record,
            FORWARD,
        );
        if matcher.failed.get() {
            return Err(RegexFail::OutOfMemory);
        }
        if hit {
            return Ok(found);
        }
    }
    Ok(None)
}

struct Matcher<'a> {
    input: &'a [u32],
    /// The pattern's own flags. The *effective* flags are a parameter of the recursive
    /// functions, because a `(?i:…)` group changes them for its contents only; this copy is
    /// what the entry point was given and is not read during matching.
    #[allow(dead_code)]
    flags: Flags,
    /// How deep the backtracking recursion may go.
    ///
    /// A backtracking matcher recurses once per repetition, so `/^\p{ASCII}+$/u` over a long
    /// string is a stack overflow rather than a wrong answer — the harness builds exactly
    /// such a string out of every ASCII code point. Rather than guess a depth that is both
    /// safe and sufficient, the budget is spent per input byte: an unbounded repeat can
    /// only recurse as deep as the input is long, so this bounds the recursion by the data
    /// instead of by a constant.
    ///
    /// Running out of budget answers "no match" rather than aborting. That is a wrong answer
    /// on a pattern that needed more, but it is a *contained* wrong answer: the alternative
    /// is a process that dies mid-test-suite.
    budget: std::cell::Cell<usize>,
    /// Set when a fallible allocation inside the match was refused.
    ///
    /// The continuation is a plain `-> bool`, so a refusal is recorded here and the
    /// search unwinds as "no match"; [`exec`] checks this flag and reports
    /// [`RegexFail::OutOfMemory`] instead of a missed match.
    failed: std::cell::Cell<bool>,
}

/// `+1`: characters are consumed left to right. `-1`: right to left.
///
/// §22.2.2.1 `CompilePattern` takes a *direction*, and a lookbehind body is compiled with
/// `-1`. That is not a detail of how the assertion is checked — it decides which
/// decomposition of the body the matcher prefers and which iteration a capture ends up
/// holding:
///
/// * `(?<=(b+))c` on `"abbbbbbc"` leaves `"bbbbbb"`, not `"b"`: matched right to left, the
///   greedy `b+` eats as far left as it can (`lookBehind/greedy-loop`);
/// * `(?<=\1(\w+))c` on `"ababc"` leaves `"ab"`: the *rightmost* term is matched **first**,
///   so group 1 is already filled when `\1` is reached — the backreference runs leftwards
///   over text the group has not "seen" yet in source order
///   (`lookBehind/back-references-to-captures`);
/// * `(?<=(?<a>\w){3})` leaves `a = 'c'`, because the three iterations run right to left and
///   the last assignment (the leftmost iteration) is the one that survives.
///
/// So the direction is a parameter of every matching function rather than a flag on the
/// matcher, and a lookbehind is handled by matching its body with [`BACKWARD`] instead of by
/// enumerating candidate start positions forwards.
const FORWARD: i32 = 1;
/// See [`FORWARD`].
const BACKWARD: i32 = -1;

/// How much backtracking recursion one input character may cost.
///
/// Sized so that the deepest legitimate pattern still fits: a nested quantifier recurses a
/// few times per character, and the threads the suite runs already have multi-megabyte
/// stacks. This is a guard rail, not the primary limit.
const BUDGET_PER_CHAR: usize = 256;

impl Matcher<'_> {
    /// Copy a capture register, or record an allocation refusal and answer `None`.
    fn clone_caps(&self, caps: &Captures) -> Option<Captures> {
        let mut out: Captures = Vec::new();
        if out.try_reserve_exact(caps.len()).is_err() {
            self.failed.set(true);
            return None;
        }
        for capture in caps {
            out.push(*capture);
        }
        Some(out)
    }

    fn at(&self, position: usize) -> Option<u32> {
        self.input.get(position).copied()
    }

    /// `Canonicalize` (§22.2.2.9): the form two characters are compared in.
    ///
    /// The two dialects disagree here in a way a script can see, so they are not one
    /// function with a tweak:
    ///
    /// * A **non-Unicode** pattern canonicalises by upper-casing, and refuses a mapping
    ///   that leaves the ASCII range (§22.2.2.9 step 2.e). `ß` upper-cases to two
    ///   characters and so folds to itself; `ſ` (U+017F) upper-cases to `S`, but that
    ///   crosses into ASCII, so `/\u017F/i` does **not** match `s`.
    /// * A **Unicode** pattern canonicalises to the simple **case fold**, which has no such
    ///   restriction: `/\u017F/ui` *does* match `s`, and `\w` therefore matches `ſ`.
    ///
    /// The fold table is not carried in full — that needs the Unicode case-folding data,
    /// which this crate has no generator for. It does not need to be: a fold that lands in
    /// ASCII can only come from one of the two code points below, so they are the whole
    /// table for the ASCII-crossing case, and lower-casing covers the rest of the BMP
    /// except for the handful of multi-character full folds (`İ`, `ß`, `ŉ`), which have no
    /// *simple* fold and correctly answer themselves here.
    ///
    /// A code point that is not a `char` — an unpaired surrogate — has no case mapping, so
    /// it folds to itself rather than to U+FFFD.
    fn fold(&self, flags: Flags, cp: u32) -> u32 {
        if !flags.ignore_case {
            return cp;
        }
        let Some(c) = char::from_u32(cp) else {
            return cp;
        };
        if flags.unicode || flags.unicode_sets {
            // §22.2.2.9 step 2.a is the *table*, verbatim: "If the file `CaseFolding.txt`
            // provides a simple or common case folding mapping for **ch**, return the result
            // of applying that mapping", and step 2.b otherwise returns the character
            // unchanged. Not lowercasing: Rust's `to_lowercase` is the Unicode *lowercase*
            // mapping, which disagrees with case folding in both directions — it folds
            // `U+0130` to two characters (so the first was taken, calling `İ` a word
            // character), and it leaves `U+1FD3` and `U+0390` distinct even though they are
            // simple-foldings of each other (`unicode_full_case_folding`).
            let _ = c;
            return super::casefolding_tables::SIMPLE
                .binary_search_by_key(&cp, |(from, _)| *from)
                .map_or(cp, |index| super::casefolding_tables::SIMPLE[index].1);
        }
        let Some(upper) = single(c.to_uppercase()) else {
            return cp;
        };
        // §22.2.2.9 step 2.e: `ſ` upper-cases to `S`, but a non-ASCII character folding into
        // ASCII is explicitly excluded, which is what separates `/i` from `/ui` here.
        if cp >= 0x80 && upper < 0x80 {
            return cp;
        }
        upper
    }

    fn chars_equal(&self, flags: Flags, a: u32, b: u32) -> bool {
        if flags.ignore_case {
            self.fold(flags, a) == self.fold(flags, b)
        } else {
            a == b
        }
    }

    /// How many characters a set can consume here, longest first.
    ///
    /// A set of single characters answers `0` or `1`; `\q{BC|A}` answers `2` or `1`. Returning
    /// the lengths rather than the strings is what makes intersection and subtraction
    /// expressible: two sets agree on a string exactly when they agree on a length at the
    /// same position, because the string is the input either way.
    fn set_lengths(&self, flags: Flags, set: &ClassSet, position: usize) -> Vec<usize> {
        let mut lengths = self.set_lengths_unsorted(flags, set, position);
        lengths.sort_unstable_by(|a, b| b.cmp(a));
        lengths.dedup();
        lengths
    }

    /// A length list with room for `capacity` entries, recorded on refusal.
    ///
    /// `set_lengths` runs inside the `-> bool` continuation, so a refusal cannot be
    /// returned: it is recorded on the matcher and [`exec`] reports it as
    /// [`RegexFail::OutOfMemory`].
    fn new_lengths(&self, capacity: usize) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        if out.try_reserve_exact(capacity).is_err() {
            self.failed.set(true);
        }
        out
    }

    /// Append to a length list, recording a refusal instead of aborting.
    fn push_length(&self, out: &mut Vec<usize>, length: usize) {
        if out.len() == out.capacity() {
            let grow = out.capacity().max(16);
            if out.try_reserve(grow).is_err() {
                self.failed.set(true);
                return;
            }
        }
        out.push(length);
    }

    fn set_lengths_unsorted(&self, flags: Flags, set: &ClassSet, position: usize) -> Vec<usize> {
        match set {
            ClassSet::Char(expected) => match self.at(position) {
                Some(actual) if self.chars_equal(flags, actual, *expected) => vec![1],
                _ => Vec::new(),
            },
            ClassSet::Range(lo, hi) => match self.at(position) {
                Some(c) if self.in_range(flags, c, *lo, *hi) => vec![1],
                _ => Vec::new(),
            },
            ClassSet::Property { kind, negated } => match self.at(position) {
                Some(c) if self.property_holds(flags, *kind, *negated, c) => vec![1],
                _ => Vec::new(),
            },
            ClassSet::Predefined { negated, ranges } => match self.at(position) {
                Some(c) => {
                    let inside = ranges
                        .iter()
                        .any(|(lo, hi)| self.in_range(flags, c, *lo, *hi));
                    if inside != *negated {
                        vec![1]
                    } else {
                        Vec::new()
                    }
                }
                None => Vec::new(),
            },
            ClassSet::Strings(members) => {
                let mut out = self.new_lengths(members.len().min(8));
                for member in members {
                    if self.matches_sequence(flags, member, position) {
                        self.push_length(&mut out, member.len());
                    }
                }
                out
            }
            // A property of strings matches exactly like `\q{…}`: every member is checked
            // at this position and the matching lengths become the candidates. Nothing is
            // special-cased for emoji, which is the point of representing it this way.
            ClassSet::Sequences(members) => {
                let mut out = self.new_lengths(members.len().min(8));
                for member in members.iter() {
                    if self.matches_sequence(flags, member, position) {
                        self.push_length(&mut out, member.len());
                    }
                }
                out
            }
            ClassSet::Union(operands) => {
                let mut out = self.new_lengths(operands.len());
                for operand in operands {
                    for length in self.set_lengths_unsorted(flags, operand, position) {
                        self.push_length(&mut out, length);
                    }
                }
                out
            }
            ClassSet::Intersection(operands) => {
                let mut iter = operands.iter();
                let Some(first) = iter.next() else {
                    return Vec::new();
                };
                let mut lengths = self.set_lengths(flags, first, position);
                for operand in iter {
                    let other = self.set_lengths(flags, operand, position);
                    lengths.retain(|length| other.contains(length));
                }
                lengths
            }
            ClassSet::Difference(left, right) => {
                let mut lengths = self.set_lengths(flags, left, position);
                let excluded = self.set_lengths(flags, right, position);
                lengths.retain(|length| !excluded.contains(length));
                lengths
            }
            // A negated set is a complement of *characters*: it consumes exactly one, and
            // only when the inner set does not accept that one character.
            ClassSet::Negated(inner) => match self.at(position) {
                Some(c) if !self.set_lengths(flags, inner, position).contains(&1) => {
                    let _ = c;
                    vec![1]
                }
                _ => Vec::new(),
            },
        }
    }

    /// Whether `member` matches the input starting at `position`.
    fn matches_sequence(&self, flags: Flags, member: &[u32], position: usize) -> bool {
        member
            .iter()
            .enumerate()
            .all(|(index, expected)| match self.at(position + index) {
                Some(actual) => self.chars_equal(flags, actual, *expected),
                None => false,
            })
    }

    /// Whether `c` lies in a range, honouring case-insensitivity.
    fn in_range(&self, flags: Flags, c: u32, lo: u32, hi: u32) -> bool {
        self.in_class(flags, c, &[(lo, hi)])
    }

    /// Whether `c` has a property, honouring `\P` and case-insensitivity.
    ///
    /// `u` and `v` disagree about *where* the negation goes under `i`, and the difference is
    /// observable: `\P{Lower}/ui` matches `a` (the negation is applied per case variant, and
    /// `a` canonicalises to the non-lowercase `A`), while `\P{Lower}/vi` does not (the set is
    /// case-closed first and only then complemented, so `a` stays inside). The test suite
    /// pins both, so the dialect decides.
    fn property_holds(&self, flags: Flags, kind: PropertyKind, negated: bool, c: u32) -> bool {
        // Four candidates at most, on the stack: no pattern- or input-length growth here.
        let mut candidates = [c; 4];
        let mut count = 1;
        if flags.ignore_case {
            candidates[count] = self.fold(flags, c);
            count += 1;
            if let Some(ch) = char::from_u32(c) {
                if let Some(upper) = ch.to_uppercase().next() {
                    candidates[count] = upper as u32;
                    count += 1;
                }
                if let Some(lower) = ch.to_lowercase().next() {
                    candidates[count] = lower as u32;
                    count += 1;
                }
            }
        }
        let candidates = &candidates[..count];
        if flags.unicode_sets {
            // `v`: close over case, then negate.
            let holds = candidates.iter().any(|candidate| kind.holds(*candidate));
            holds != negated
        } else {
            // `u`: negate each variant, then ask whether any answers yes.
            candidates
                .iter()
                .any(|candidate| kind.holds(*candidate) != negated)
        }
    }

    /// Whether `c` is in a character class's ranges.
    ///
    /// Case-insensitive matching has to fold *both* sides of the comparison, which
    /// `chars_equal` does for literals. A range is not a
    /// single character, so it is folded at its bounds: `[A-Z]` folds to `a`..`z` and
    /// therefore matches `a`. The folded form is only used while it is still ordered —
    /// `[A-_]` has a non-letter upper bound, and folding `A` to `a` would put the bound
    /// *below* `_`, so the unfolded comparison stays authoritative for that range.
    fn in_class(&self, flags: Flags, c: u32, ranges: &[(u32, u32)]) -> bool {
        let folded = self.fold(flags, c);
        ranges.iter().any(|(lo, hi)| {
            (*lo..=*hi).contains(&c) || (*lo..=*hi).contains(&folded) || {
                let (folded_lo, folded_hi) = (self.fold(flags, *lo), self.fold(flags, *hi));
                folded_lo <= folded_hi && (folded_lo..=folded_hi).contains(&folded)
            }
        })
    }

    /// Match a sequence of nodes, calling `k` at each position the whole sequence can end.
    fn seq(
        &self,
        flags: Flags,
        nodes: &[Node],
        position: usize,
        caps: &Captures,
        k: &mut dyn FnMut(usize, &Captures) -> bool,
        direction: i32,
    ) -> bool {
        if direction == BACKWARD {
            // §22.2.2.1: with direction `-1` a concatenation is matched **right to left**, so
            // a lookbehind body's last term runs first. That ordering is observable — a
            // backreference before its group is already filled by the time it is reached
            // (`lookBehind/back-references-to-captures`).
            let Some((last, rest)) = nodes.split_last() else {
                return k(position, caps);
            };
            return self.node(
                flags,
                last,
                position,
                caps,
                &mut |next, caps| self.seq(flags, rest, next, caps, k, direction),
                direction,
            );
        }
        let Some((first, rest)) = nodes.split_first() else {
            return k(position, caps);
        };
        self.node(
            flags,
            first,
            position,
            caps,
            &mut |next, caps| self.seq(flags, rest, next, caps, k, direction),
            direction,
        )
    }

    /// The index of the character consumed *at* `position`, or `None` at the edge.
    ///
    /// Under [`BACKWARD`] the character before `position` is the one an atom takes, so the
    /// two directions differ in which side is read and which way the cursor moves — not in
    /// what counts as a match.
    fn consumed(&self, position: usize, direction: i32) -> Option<usize> {
        if direction == FORWARD {
            (position < self.input.len()).then_some(position)
        } else {
            position.checked_sub(1)
        }
    }

    /// Where the cursor stands after consuming one character at `position`.
    fn advance(position: usize, direction: i32) -> usize {
        if direction == FORWARD {
            position + 1
        } else {
            position - 1
        }
    }

    /// Match one node, calling `k` for each position it can end at.
    fn node(
        &self,
        flags: Flags,
        node: &Node,
        position: usize,
        caps: &Captures,
        k: &mut dyn FnMut(usize, &Captures) -> bool,
        direction: i32,
    ) -> bool {
        match node {
            Node::Empty => k(position, caps),
            Node::Char(expected) => match self.consumed(position, direction) {
                Some(at) if self.chars_equal(flags, self.input[at], *expected) => {
                    k(Self::advance(position, direction), caps)
                }
                _ => false,
            },
            Node::Any => match self.consumed(position, direction) {
                // All four line terminators, not just `\n`: `single_char_matches` (the
                // repeat fast path) already used `is_line_terminator`, so `/^.$/` and
                // `/./` disagreed about U+2028 and U+2029.
                Some(at) if flags.dot_all || !is_line_terminator(self.input[at]) => {
                    k(Self::advance(position, direction), caps)
                }
                _ => false,
            },
            Node::Class(negated, ranges) => match self.consumed(position, direction) {
                Some(at) if self.in_class(flags, self.input[at], ranges) != *negated => {
                    k(Self::advance(position, direction), caps)
                }
                _ => false,
            },
            // A property escape outside a class. `property_holds` decides where the negation
            // goes for the dialect in force, which is the one place `u` and `v` disagree.
            Node::Property { kind, negated } => match self.consumed(position, direction) {
                Some(at) if self.property_holds(flags, *kind, *negated, self.input[at]) => {
                    k(Self::advance(position, direction), caps)
                }
                _ => false,
            },
            // A `v`-mode set may consume one character or several (`\q{BC}`), so matching it
            // yields a *set of lengths* rather than a single one. The continuation is tried
            // longest-first, which is the greedy reading every engine gives an alternation
            // of literals.
            Node::Set(set) => {
                let lengths = if direction == FORWARD {
                    self.set_lengths(flags, set, position)
                } else {
                    self.set_lengths_backward(flags, set, position)
                };
                for length in lengths {
                    let at = if direction == FORWARD {
                        position + length
                    } else {
                        position - length
                    };
                    if k(at, caps) {
                        return true;
                    }
                }
                false
            }
            Node::Start => {
                let at_start = position == 0 || (flags.multiline && self.after_newline(position));
                if at_start { k(position, caps) } else { false }
            }
            Node::End => {
                let at_end =
                    position == self.input.len() || (flags.multiline && self.at_newline(position));
                if at_end { k(position, caps) } else { false }
            }
            Node::WordBoundary(want) => {
                // §22.2.2.9 `WordCharacters` is `[A-Za-z0-9_]` and, **under `i` in a Unicode
                // pattern, the case-folding orbit of that set**: U+017F (LATIN SMALL LETTER
                // LONG S) folds to `s` and U+212A (KELVIN SIGN) to `k`, so both are word
                // characters there, and `\b` treats them as such. `(?-i:…)` stops seeing them,
                // which is what `remove-ignoreCase-affects-slash-lower-b` asserts.
                //
                // The orbit used to be spelled out here as a second copy of the folding rule
                // (try the character, its upper case and its lower case). `fold` answers the
                // same question in one place now, and the copy was wrong in a way the
                // duplicate hid: `İ`.to_lowercase() is two characters, and taking the first
                // made `\b/i` call U+0130 a word character.
                let is_word =
                    |cp: u32| -> bool { is_word_char(cp) || is_word_char(self.fold(flags, cp)) };
                let before = position
                    .checked_sub(1)
                    .and_then(|p| self.at(p))
                    .is_some_and(is_word);
                let after = self.at(position).is_some_and(is_word);
                if (before != after) == *want {
                    k(position, caps)
                } else {
                    false
                }
            }
            Node::Group {
                index,
                modifiers,
                node,
                ..
            } => {
                // `(?i:…)` and friends change the flags for the group's *contents* only.
                // `k` was built by the caller and captured the outer `flags`, so the rest of
                // the pattern keeps matching with them — which is exactly what
                // "does-not-affect-alternatives-outside" asserts.
                let inner_flags = match modifiers {
                    Some(modifiers) => modifiers.apply(flags),
                    None => flags,
                };
                match index {
                    // A non-capturing group only scopes its contents.
                    None => self.node(inner_flags, node, position, caps, k, direction),
                    Some(index) => {
                        // The capture is committed only if the continuation accepts, so a
                        // branch that later fails leaves the register untouched.
                        self.node(
                            inner_flags,
                            node,
                            position,
                            caps,
                            &mut |end, inner| {
                                let Some(mut inner) = self.clone_caps(inner) else {
                                    return false;
                                };
                                if let Some(slot) = inner.get_mut(*index) {
                                    // The range is recorded in increasing order whatever the
                                    // direction: under `BACKWARD` `end` is the *smaller* index,
                                    // because the cursor was moving left.
                                    *slot = Some((position.min(end), position.max(end)));
                                }
                                k(end, &inner)
                            },
                            direction,
                        )
                    }
                }
            }
            Node::Concat(nodes) => self.seq(flags, nodes, position, caps, k, direction),
            Node::Alt(branches) => {
                for branch in branches {
                    if self.node(flags, branch, position, caps, k, direction) {
                        return true;
                    }
                }
                false
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => self.repeat(
                flags, node, *min, *max, *greedy, 0, position, caps, k, direction,
            ),
            Node::Backref(index) => {
                let Some(Some((start, end))) = caps.get(*index) else {
                    // A backreference to a group that did not participate matches the
                    // empty string, which is what the spec says.
                    return k(position, caps);
                };
                let (start, end) = (*start, *end);
                let length = end - start;
                if direction == FORWARD {
                    if length > self.input.len() - position {
                        return false;
                    }
                    let ok = (0..length).all(|offset| {
                        self.chars_equal(
                            flags,
                            self.input[start + offset],
                            self.input[position + offset],
                        )
                    });
                    if ok {
                        k(position + length, caps)
                    } else {
                        false
                    }
                } else {
                    // Right to left, so the comparison pairs the capture's last character
                    // with the one immediately before `position`.
                    if length > position {
                        return false;
                    }
                    let ok = (0..length).all(|offset| {
                        self.chars_equal(
                            flags,
                            self.input[end - 1 - offset],
                            self.input[position - 1 - offset],
                        )
                    });
                    if ok {
                        k(position - length, caps)
                    } else {
                        false
                    }
                }
            }
            Node::Look {
                node,
                ahead,
                negated,
            } => {
                // §22.2.2.1 `CompileAssertion` fixes the body's direction from the
                // assertion's own kind — `(?=…)` and `(?!…)` compile with `+1`, `(?<=…)` and
                // `(?<!…)` with `-1` — regardless of the direction the assertion itself is
                // being matched in. That is why this is a constant rather than `direction`.
                //
                // Matching a lookbehind body backwards from `position` covers exactly the
                // text to its left, so the two kinds differ only in that one number.
                let body_direction = if *ahead { FORWARD } else { BACKWARD };
                let mut captured = None;
                let found = self.node(
                    flags,
                    node,
                    position,
                    caps,
                    &mut |_, inner| {
                        captured = self.clone_caps(inner);
                        captured.is_some()
                    },
                    body_direction,
                );
                // Either way the assertion consumes nothing, so the outer continuation sees
                // `position` again; only the captures move.
                match (found, negated) {
                    (true, false) => match captured {
                        Some(inner) => k(position, &inner),
                        None => match self.clone_caps(caps) {
                            Some(inner) => k(position, &inner),
                            None => false,
                        },
                    },
                    (true, true) => false,
                    (false, _) => {
                        if *negated {
                            k(position, caps)
                        } else {
                            false
                        }
                    }
                }
            }
        }
    }

    /// The lengths a set can consume ending at `position`, longest first.
    ///
    /// Under [`BACKWARD`] the member occupies `input[position - length .. position]`, and
    /// character comparison is symmetric, so probing the *start* forwards answers the same
    /// question: the set matches the same text either way, only the cursor runs the other
    /// direction.
    fn set_lengths_backward(&self, flags: Flags, set: &ClassSet, position: usize) -> Vec<usize> {
        let longest = set_max_length(set).min(position);
        let mut lengths = self.new_lengths(0);
        for length in (0..=longest).rev() {
            if self
                .set_lengths_unsorted(flags, set, position - length)
                .contains(&length)
            {
                self.push_length(&mut lengths, length);
            }
        }
        lengths.sort_unstable_by(|a, b| b.cmp(a));
        lengths.dedup();
        lengths
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat(
        &self,
        flags: Flags,
        node: &Node,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        count: u32,
        position: usize,
        caps: &Captures,
        k: &mut dyn FnMut(usize, &Captures) -> bool,
        direction: i32,
    ) -> bool {
        // The fast path: a single-character body with nothing to capture.
        //
        // A backtracking matcher recurses once per repetition, so `/^\P{ASCII}+$/u` over the
        // ~1.1 M code points the conformance harness concatenates would be a million native
        // frames. There is no backtracking decision to make in this shape — a one-character
        // body either matches at a position or does not — so it is consumed by a loop, and
        // only the *final* position is handed to the continuation after the minimum is met.
        //
        // The greedy answer has to be tried first (the longest run), then shorter ones from
        // the end backwards, so the continuation sees the same choices recursion would give
        // it. Lazy walks forwards from the minimum instead.
        if count == 0
            && inner_groups(node).is_none()
            && match node {
                Node::Char(_) | Node::Any | Node::Class(..) | Node::Property { .. } => true,
                Node::Set(set) => !set_has_strings(set),
                _ => false,
            }
        {
            // How many single characters this body matches starting at `position` — going
            // left when the direction is [`BACKWARD`], which is how a lookbehind's `\w+`
            // eats as far left as it can.
            let mut cursor = position;
            let mut available = 0u32;
            while max.is_none_or(|max| available < max) {
                let Some(at) = self.consumed(cursor, direction) else {
                    break;
                };
                if !self.single_char_matches(flags, node, at) {
                    break;
                }
                cursor = Self::advance(cursor, direction);
                available += 1;
            }
            if available < min {
                return false;
            }
            let mut count = |taken: u32| -> bool {
                if direction == FORWARD {
                    k(position + taken as usize, caps)
                } else {
                    k(position - taken as usize, caps)
                }
            };
            if greedy {
                for taken in (min..=available).rev() {
                    if count(taken) {
                        return true;
                    }
                }
                return false;
            }
            for taken in min..=available {
                if count(taken) {
                    return true;
                }
            }
            return false;
        }
        // Spend one unit of recursion budget per iteration. Exhausting it stops the repeat
        // rather than overflowing the native stack.
        let budget = self.budget.get();
        if budget == 0 {
            return false;
        }
        self.budget.set(budget - 1);
        let may_iterate = max.is_none_or(|max| count < max);
        // Greedy tries one more iteration first; lazy tries the continuation first.
        let try_iterate = |k: &mut dyn FnMut(usize, &Captures) -> bool| {
            if !may_iterate {
                return false;
            }
            // Every iteration starts from a clean slate for the groups inside it. Without
            // this, a group that matched in an earlier iteration survives into one where it
            // did not participate: `/(z)((a+)?(b+)?(c))*/.exec("zaacbbbcac")` left group 4
            // as `bbb` from iteration two instead of resetting it to `undefined` in the
            // final `ac`.
            let Some(mut entry) = self.clone_caps(caps) else {
                return false;
            };
            if let Some((low, high)) = inner_groups(node) {
                for slot in entry.iter_mut().take(high + 1).skip(low) {
                    *slot = None;
                }
            }
            let caps = &entry;
            self.node(
                flags,
                node,
                position,
                caps,
                &mut |end, inner| {
                    // A repeat that can match the empty string would loop forever, so an
                    // iteration that consumed nothing is not taken unless the minimum still
                    // has to be met.
                    if end == position && count >= min {
                        return false;
                    }
                    self.repeat(
                        flags,
                        node,
                        min,
                        max,
                        greedy,
                        count + 1,
                        end,
                        inner,
                        k,
                        direction,
                    )
                },
                direction,
            )
        };
        if greedy {
            if try_iterate(k) {
                return true;
            }
            if count >= min {
                k(position, caps)
            } else {
                false
            }
        } else {
            if count >= min && k(position, caps) {
                return true;
            }
            try_iterate(k)
        }
    }

    /// Whether a one-character node matches at `at`.
    ///
    /// Only the nodes the repeat fast path accepts are handled; the caller has already
    /// narrowed the type, so anything else is a programming error rather than a pattern.
    fn single_char_matches(&self, flags: Flags, node: &Node, at: usize) -> bool {
        match node {
            Node::Char(c) => self
                .at(at)
                .is_some_and(|input| self.chars_equal(flags, *c, input)),
            Node::Any => match self.at(at) {
                Some(c) => flags.dot_all || !is_line_terminator(c),
                None => false,
            },
            Node::Class(negated, ranges) => match self.at(at) {
                Some(c) => self.in_class(flags, c, ranges) != *negated,
                None => false,
            },
            // A `v`-mode set can contain multi-character members, so it only belongs on this
            // path when every member is one character.
            // Only a set whose members are all one code point belongs on the fast path. A
            // `v`-mode set can hold multi-character members from `\q{…}`, and consuming one
            // character of a longer member would leave the repetition misaligned.
            Node::Set(set) => {
                !set_has_strings(set)
                    && self
                        .at(at)
                        .is_some_and(|_| self.set_lengths(flags, set, at).first() == Some(&1))
            }
            Node::Property { kind, negated } => match self.at(at) {
                Some(c) => self.property_holds(flags, *kind, *negated, c),
                None => false,
            },
            _ => false,
        }
    }

    fn after_newline(&self, position: usize) -> bool {
        position > 0 && self.at(position - 1) == Some(LINE_FEED)
    }

    fn at_newline(&self, position: usize) -> bool {
        self.at(position) == Some(LINE_FEED)
    }
}

/// The range of capture indices a node can fill, if it contains any group.
fn inner_groups(node: &Node) -> Option<(usize, usize)> {
    let mut low = usize::MAX;
    let mut high = 0usize;
    fn walk(node: &Node, low: &mut usize, high: &mut usize) {
        match node {
            Node::Group { index, node, .. } => {
                if let Some(index) = index {
                    *low = (*low).min(*index);
                    *high = (*high).max(*index);
                }
                walk(node, low, high);
            }
            Node::Concat(nodes) | Node::Alt(nodes) => {
                for node in nodes {
                    walk(node, low, high);
                }
            }
            Node::Repeat { node, .. } | Node::Look { node, .. } => walk(node, low, high),
            _ => {}
        }
    }
    walk(node, &mut low, &mut high);
    (low != usize::MAX).then_some((low, high))
}

/// Whether `c` is a word character, as `\b` and `\w` define it.
/// U+000A, the code point `\n` spells.
const LINE_FEED: u32 = 0x0A;

/// The single character an iterator yields, if it yields exactly one.
///
/// `ß`.to_uppercase() is `"SS"` and `İ`.to_lowercase() is `"i̇"`: neither is a *simple* case
/// mapping, so a caller must treat the character as folding to itself rather than take the
/// first character of the expansion.
fn single<I: Iterator<Item = char>>(mut iterator: I) -> Option<u32> {
    match (iterator.next(), iterator.next()) {
        (Some(only), None) => Some(only as u32),
        _ => None,
    }
}

/// The four line terminators `.` does not match without the `s` flag.
fn is_line_terminator(cp: u32) -> bool {
    matches!(cp, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// §22.2.2.9 `WordCharacters` without the case-folding orbit: the 63 ASCII characters
/// `[A-Za-z0-9_]` and nothing else.
///
/// This used to be `char::is_alphanumeric()`, which is a *Unicode* reading and made
/// `/\b/.test("é")` true where both the spec and the reference answer false. `\w` was
/// already ASCII-only, so `\b` and `\w` disagreed about the same character.
fn is_word_char(cp: u32) -> bool {
    matches!(cp, 0x30..=0x39 | 0x41..=0x5A | 0x5F | 0x61..=0x7A)
}
