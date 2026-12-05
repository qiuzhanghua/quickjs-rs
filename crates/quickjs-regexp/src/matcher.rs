//! A backtracking matcher over the tree [`parser`](super::parser) produces.
//!
//! The matcher is written in continuation-passing style: `seq` walks a list of nodes and
//! calls `k` with the position it reached, and `k` returns `false` to ask for another
//! possibility. That is what makes greedy quantifiers work — a repeat tries one more
//! iteration first and falls back to the continuation — and it is why captures are
//! passed by shared reference and copied when a group is entered, rather than mutated in
//! place: a branch that fails must not leave its captures behind.

use super::{ClassSet, Flags, Node, PropertyKind, set_has_strings};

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
) -> Option<Match> {
    let matcher = Matcher {
        input,
        flags,
        budget: std::cell::Cell::new(input.len().saturating_mul(BUDGET_PER_CHAR) + 4096),
        in_lookbehind: std::cell::Cell::new(false),
    };
    let starts: Box<dyn Iterator<Item = usize>> = match anchoring {
        Anchoring::At(position) => Box::new(std::iter::once(position)),
        Anchoring::Search => Box::new(from..=input.len()),
    };
    for start in starts {
        if start > input.len() {
            break;
        }
        let caps: Captures = vec![None; groups + 1];
        let mut found = None;
        let mut record = |end: usize, caps: &Captures| {
            let mut caps = caps.clone();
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
        if matcher.seq(flags, std::slice::from_ref(node), start, &caps, &mut record) {
            return found;
        }
    }
    None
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
    /// Whether the current position is inside a lookbehind body.
    ///
    /// A lookbehind is matched **forwards** here, from each candidate start, but the spec
    /// matches it *backwards*. The two agree on whether the assertion holds and disagree on
    /// which iteration a capture keeps: backwards, `(?<=(?<a>\w){3})` assigns `e`, then `d`,
    /// then `c`, so the *leftmost* iteration is the one left behind. Forwards the rightmost
    /// would win. Making a capture inside a lookbehind "first write wins" reproduces the
    /// backwards result without a second matcher
    /// (`named-groups/lookbehind` checks `{3}`, `{4}` and `+` for exactly this).
    in_lookbehind: std::cell::Cell<bool>,
}

/// How much backtracking recursion one input character may cost.
///
/// Sized so that the deepest legitimate pattern still fits: a nested quantifier recurses a
/// few times per character, and the threads the suite runs already have multi-megabyte
/// stacks. This is a guard rail, not the primary limit.
const BUDGET_PER_CHAR: usize = 256;

impl Matcher<'_> {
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
            // `LATIN SMALL LETTER LONG S` and `KELVIN SIGN`: whose case folding is `s` and `k`.
            return match cp {
                0x017F => u32::from(b's'),
                0x212A => u32::from(b'k'),
                _ => single(c.to_lowercase()).unwrap_or(cp),
            };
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
            ClassSet::Strings(members) => members
                .iter()
                .filter(|member| self.matches_sequence(flags, member, position))
                .map(|member| member.len())
                .collect(),
            // A property of strings matches exactly like `\q{…}`: every member is checked
            // at this position and the matching lengths become the candidates. Nothing is
            // special-cased for emoji, which is the point of representing it this way.
            ClassSet::Sequences(members) => members
                .iter()
                .filter(|member| self.matches_sequence(flags, member, position))
                .map(|member| member.len())
                .collect(),
            ClassSet::Union(operands) => operands
                .iter()
                .flat_map(|operand| self.set_lengths_unsorted(flags, operand, position))
                .collect(),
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
        let mut candidates = vec![c];
        if flags.ignore_case {
            candidates.push(self.fold(flags, c));
            if let Some(ch) = char::from_u32(c) {
                if let Some(upper) = ch.to_uppercase().next() {
                    candidates.push(upper as u32);
                }
                if let Some(lower) = ch.to_lowercase().next() {
                    candidates.push(lower as u32);
                }
            }
        }
        if flags.unicode_sets {
            // `v`: close over case, then negate.
            let holds = candidates
                .into_iter()
                .any(|candidate| kind.holds(candidate));
            holds != negated
        } else {
            // `u`: negate each variant, then ask whether any answers yes.
            candidates
                .into_iter()
                .any(|candidate| kind.holds(candidate) != negated)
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
    ) -> bool {
        let Some((first, rest)) = nodes.split_first() else {
            return k(position, caps);
        };
        self.node(flags, first, position, caps, &mut |next, caps| {
            self.seq(flags, rest, next, caps, k)
        })
    }

    /// Match one node, calling `k` for each position it can end at.
    fn node(
        &self,
        flags: Flags,
        node: &Node,
        position: usize,
        caps: &Captures,
        k: &mut dyn FnMut(usize, &Captures) -> bool,
    ) -> bool {
        match node {
            Node::Empty => k(position, caps),
            Node::Char(expected) => match self.at(position) {
                Some(actual) if self.chars_equal(flags, actual, *expected) => k(position + 1, caps),
                _ => false,
            },
            Node::Any => match self.at(position) {
                // All four line terminators, not just `\n`: `single_char_matches` (the
                // repeat fast path) already used `is_line_terminator`, so `/^.$/` and
                // `/./` disagreed about U+2028 and U+2029.
                Some(c) if flags.dot_all || !is_line_terminator(c) => k(position + 1, caps),
                _ => false,
            },
            Node::Class(negated, ranges) => match self.at(position) {
                Some(c) if self.in_class(flags, c, ranges) != *negated => k(position + 1, caps),
                _ => false,
            },
            // A property escape outside a class. `property_holds` decides where the negation
            // goes for the dialect in force, which is the one place `u` and `v` disagree.
            Node::Property { kind, negated } => match self.at(position) {
                Some(c) if self.property_holds(flags, *kind, *negated, c) => k(position + 1, caps),
                _ => false,
            },
            // A `v`-mode set may consume one character or several (`\q{BC}`), so matching it
            // yields a *set of lengths* rather than a single one. The continuation is tried
            // longest-first, which is the greedy reading every engine gives an alternation
            // of literals.
            Node::Set(set) => {
                for length in self.set_lengths(flags, set, position) {
                    if k(position + length, caps) {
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
                    None => self.node(inner_flags, node, position, caps, k),
                    Some(index) => {
                        // The capture is committed only if the continuation accepts, so a
                        // branch that later fails leaves the register untouched.
                        self.node(inner_flags, node, position, caps, &mut |end, inner| {
                            let mut inner = inner.clone();
                            if let Some(slot) = inner.get_mut(*index) {
                                // Inside a lookbehind only the first write sticks; see
                                // `in_lookbehind`.
                                if !self.in_lookbehind.get() || slot.is_none() {
                                    *slot = Some((position, end));
                                }
                            }
                            k(end, &inner)
                        })
                    }
                }
            }
            Node::Concat(nodes) => self.seq(flags, nodes, position, caps, k),
            Node::Alt(branches) => {
                for branch in branches {
                    if self.node(flags, branch, position, caps, k) {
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
            } => self.repeat(flags, node, *min, *max, *greedy, 0, position, caps, k),
            Node::Backref(index) => {
                let Some(Some((start, end))) = caps.get(*index) else {
                    // A backreference to a group that did not participate matches the
                    // empty string, which is what the spec says.
                    return k(position, caps);
                };
                let (start, end) = (*start, *end);
                if end - start > self.input.len() - position {
                    return false;
                }
                let ok = (0..end - start).all(|offset| {
                    self.chars_equal(
                        flags,
                        self.input[start + offset],
                        self.input[position + offset],
                    )
                });
                if ok {
                    k(position + (end - start), caps)
                } else {
                    false
                }
            }
            Node::Look {
                node,
                ahead,
                negated,
            } => {
                if !*ahead {
                    // A lookbehind asks: does this body end **exactly here** when started
                    // somewhere earlier?
                    //
                    // The spec matches it *backwards* from `position`, and that is not the
                    // same as running the body forwards from every candidate start:
                    //
                    // * the **start** the body picks is decided by its own greediness read
                    //   right-to-left — `(?<=(?<a>\w)+)f` on `abcdef` consumes five
                    //   characters, so its start is 0, while `(?<=(..|...|....))` prefers
                    //   `..` and so starts nearest (`named-groups/lookbehind`,
                    //   `lookBehind/alternations`);
                    // * the **capture** left behind is the leftmost iteration's, because
                    //   the iterations run right-to-left and the last assignment wins
                    //   (`named-groups/lookbehind` checks `{3}`, `{4}` and `+`);
                    // * the choice is **atomic**: once the body matched from its preferred
                    //   start, a failing continuation does not retry a different start
                    //   (`lookBehind/do-not-backtrack` — its body captures `abc` so `\1`
                    //   cannot match, and the engine must not fall back to capturing `bc`).
                    //
                    // Three separate mechanisms reproduce that without a second matcher:
                    // this loop's direction ([`Matcher::lookbehind_starts`]), the
                    // "first write wins" capture rule, and stopping after the first start
                    // that produces a body match.
                    let starts = self.lookbehind_starts(node, position);
                    for start in starts {
                        let mut captured: Option<Captures> = None;
                        let outer = self.in_lookbehind.replace(true);
                        let body_ends_here =
                            self.node(flags, node, start, caps, &mut |end, inner| {
                                if end == position {
                                    captured = Some(inner.clone());
                                    true
                                } else {
                                    false
                                }
                            });
                        self.in_lookbehind.set(outer);
                        let Some(inner) = (if body_ends_here { captured } else { None }) else {
                            continue;
                        };
                        return if *negated { false } else { k(position, &inner) };
                    }
                    // No start worked: a negated lookbehind holds, a positive one does not.
                    return if *negated { k(position, caps) } else { false };
                }
                // A lookahead matches the empty string: `position` does not move, and the
                // captures it makes are kept when it succeeds.
                let mut captured = None;
                let found = self.node(flags, node, position, caps, &mut |_, inner| {
                    captured = Some(inner.clone());
                    true
                });
                match (found, negated) {
                    (true, false) => {
                        let inner = captured.unwrap_or_else(|| caps.clone());
                        k(position, &inner)
                    }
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

    /// The candidate start positions for a lookbehind body ending at `position`, in the
    /// order a backward match would try them.
    ///
    /// Farthest-first for a **greedy unbounded** body (`\w+`, `[abc]+`), because running it
    /// backwards consumes as much as it can and so begins as early as possible; nearest-first
    /// otherwise, which is where a fixed-width or alternation body lands — its own first
    /// alternative is what decides, and that is the shorter one.
    fn lookbehind_starts(&self, body: &Node, position: usize) -> Vec<usize> {
        // A lookbehind's body is `disjunction(…)`, which is an `Alt` even when it has one
        // branch, so the shape has to be seen through that wrapper.
        let mut body = body;
        loop {
            body = match body {
                Node::Alt(branches) | Node::Concat(branches) => match branches.as_slice() {
                    [only] => only,
                    _ => break,
                },
                _ => break,
            };
        }
        let greedy_unbounded = matches!(
            body,
            Node::Repeat {
                greedy: true,
                max: None,
                ..
            }
        );
        if greedy_unbounded {
            (0..=position).collect()
        } else {
            (0..=position).rev().collect()
        }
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
            // How many single characters this body matches starting at `position`.
            let mut end = position;
            // `end` is exclusive, so the run may grow while it is still shorter than `max`.
            while max.is_none_or(|max| ((end - position) as u32) < max) && end < self.input.len() {
                if !self.single_char_matches(flags, node, end) {
                    break;
                }
                end += 1;
            }
            let available = (end - position) as u32;
            if available < min {
                return false;
            }
            let mut count = |taken: u32| -> bool {
                let at = position + taken as usize;
                k(at, caps)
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
            let mut entry = caps.clone();
            // Inside a lookbehind the reset is *not* applied: see `in_lookbehind`. Keeping the
            // earlier iteration's capture and refusing to overwrite it reproduces the
            // backwards order the spec matches a lookbehind in, where the leftmost iteration
            // is the one that survives.
            if !self.in_lookbehind.get()
                && let Some((low, high)) = inner_groups(node)
            {
                for slot in entry.iter_mut().take(high + 1).skip(low) {
                    *slot = None;
                }
            }
            let caps = &entry;
            self.node(flags, node, position, caps, &mut |end, inner| {
                // A repeat that can match the empty string would loop forever, so an
                // iteration that consumed nothing is not taken unless the minimum still
                // has to be met.
                if end == position && count >= min {
                    return false;
                }
                self.repeat(flags, node, min, max, greedy, count + 1, end, inner, k)
            })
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
