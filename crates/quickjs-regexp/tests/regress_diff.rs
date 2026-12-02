//! Differential tests against `regress`, a backtracking engine targeting EcmaScript syntax.
//!
//! The point is not that `regress` is right in some absolute sense — it is that it is an
//! *independent implementation of the same spec*. Two engines written from one standard
//! agreeing on a construct is a much stronger statement than either one's hand-written
//! expectation, and it is what let lookbehind and named groups be added to this crate
//! without transcribing expected values by hand.
//!
//! `regress` is a dev-dependency only. NFR-7 exempts dev-dependencies; the engine's own
//! dependency closure stays empty, which `scripts/check-no-engine-deps.sh` asserts.

use quickjs_regexp::{Flags, Regex};

/// Compile with this crate and answer the *whole* match as (start, end) in code points.
fn ours(pattern: &str, flags: &str, text: &str) -> Option<(usize, usize)> {
    let flags = Flags::parse(flags).expect("flags parse");
    let re = match Regex::compile(pattern, flags) {
        Ok(re) => re,
        Err(e) => panic!("our parser rejected /{pattern}/{:?}: {}", flags, e.message),
    };
    // The matcher runs on code units for a non-Unicode pattern and on code points for a
    // Unicode one (`Regex::per_code_unit`), but the comparison below is in code points, so
    // both sides convert their offsets the same way: count the whole code points in the
    // prefix, which is what `theirs` does with `from_utf16_lossy`.
    let code_points = |units: &[u32], offset: usize| -> usize {
        let prefix: Vec<u16> = units[..offset]
            .iter()
            .flat_map(|unit| {
                if *unit > 0xFFFF {
                    let value = unit - 0x10000;
                    vec![
                        0xD800 + (value >> 10) as u16,
                        0xDC00 + (value & 0x3FF) as u16,
                    ]
                } else {
                    vec![*unit as u16]
                }
            })
            .collect();
        String::from_utf16_lossy(&prefix).chars().count()
    };
    let input: Vec<u32> = if re.per_code_unit() {
        text.encode_utf16().map(u32::from).collect()
    } else {
        text.chars().map(|c| c as u32).collect()
    };
    re.exec_at(&input, 0)
        .map(|m| (code_points(&input, m.start), code_points(&input, m.end)))
}

/// The same match, answered by `regress`, translated to code-point offsets.
fn theirs(pattern: &str, flags: &str, text: &str) -> Option<(usize, usize)> {
    // `Flags::new` takes JavaScript flag letters, which is exactly the input shape here.
    let rflags = regress::Flags::new(flags.chars().map(|c| c as u32));
    let re = match regress::Regex::with_flags(pattern, rflags) {
        Ok(re) => re,
        Err(e) => panic!("regress rejected /{pattern}/{flags:?}: {e:?}"),
    };
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let m = re.find_from_utf16(&utf16, 0).next()?;
    let cp = |off: usize| String::from_utf16_lossy(&utf16[..off]).chars().count();
    Some((cp(m.start()), cp(m.end())))
}

#[track_caller]
fn agree(pattern: &str, flags: &str, text: &str) {
    let a = ours(pattern, flags, text);
    let b = theirs(pattern, flags, text);
    assert_eq!(
        a, b,
        "/{pattern}/{flags} on {text:?}: this crate says {a:?}, regress says {b:?}"
    );
}

#[test]
fn plain_constructs_agree() {
    for (pat, flags, text) in [
        ("a", "", "a"),
        ("a", "", "b"),
        ("a+", "", "aaa"),
        ("a+?", "", "aaa"),
        ("(a|ab)(c|bcd)", "", "abcd"),
        ("[a-c]+", "", "abcd"),
        (r"\d+", "", "ab123"),
        (r"\bfoo\b", "", "a foo b"),
        ("^ab$", "", "ab"),
        ("a.c", "", "abc"),
        ("a.c", "s", "a\nc"),
    ] {
        agree(pat, flags, text);
    }
}

#[test]
fn backreferences_agree() {
    // The construct that rules out the `regex` crate: it has no backreferences at all.
    agree(r"^(a+)\1$", "", "aaaa");
    agree(r"^(a+)\1$", "", "aaaab");
    agree(r"(ab)\1", "", "xabab");
}

#[test]
fn lookbehind_agrees() {
    agree(r"(?<=a)b", "", "ab");
    agree(r"(?<=a)b", "", "xb");
    agree(r"(?<!a)b", "", "ab");
    agree(r"(?<!a)b", "", "xb");
    // Variable width: the case a fixed-width-only implementation gets wrong.
    agree(r"(?<=a+)b", "", "aaab");
    agree(r"(?<=ab|xyz)c", "", "xyzc");
}

#[test]
fn named_groups_agree() {
    agree(r"(?<year>\d{4})-(?<mon>\d{2})", "", "2026-11");
    agree(r"(?<w>\w+)", "", "abc def");
}

#[test]
fn string_properties_agree_with_a_hand_checked_table() {
    // `regress` has no support for `v`-mode properties of strings, so this one is not
    // differential: the members are taken from the emoji data itself, which is what the
    // spec points at. The point of the assertions is the *shape* of the feature — a
    // property of strings matches sequences, and a one-code-point member is a sequence of
    // length one rather than a separate kind of thing. Getting that wrong is what the
    // first version of the table generator did.
    let flags = Flags::parse("v").expect("flags");
    let matches = |pattern: &str, text: &str| {
        let re = Regex::compile(pattern, flags).expect("pattern");
        let input: Vec<u32> = text.chars().map(|c| c as u32).collect();
        re.exec_at(&input, 0).is_some()
    };
    // One-code-point member of `Basic_Emoji` (from the range `231A..231B`).
    assert!(matches(r"\p{Basic_Emoji}", "\u{231A}"));
    // A two-code-point member, spelled with a variation selector.
    assert!(matches(r"\p{Basic_Emoji}", "\u{00A9}\u{FE0F}"));
    // A keycap sequence, a flag (a pair of regional indicators), and a modifier.
    assert!(matches(r"\p{Emoji_Keycap_Sequence}", "#\u{FE0F}\u{20E3}"));
    assert!(matches(
        r"\p{RGI_Emoji_Flag_Sequence}",
        "\u{1F1E8}\u{1F1F3}"
    ));
    assert!(matches(
        r"\p{RGI_Emoji_Modifier_Sequence}",
        "\u{1F44D}\u{1F3FD}"
    ));
    // A ZWJ sequence is the long one: family, ten code points at most.
    assert!(matches(
        r"\p{RGI_Emoji_ZWJ_Sequence}",
        "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"
    ));
    // `RGI_Emoji` is the union, so it accepts a member of any of the six.
    assert!(matches(r"\p{RGI_Emoji}", "\u{231A}"));
    assert!(matches(r"\p{RGI_Emoji}", "\u{1F1E8}\u{1F1F3}"));
    // And it is a *set*, not a wildcard.
    assert!(!matches(r"\p{RGI_Emoji}", "x"));
    // Two adjacent one-code-point members are two matches, not one long one: the set is a
    // list of members, and the longest member that fits here is one code point. (Asserting
    // "no match" would be wrong — `exec` searches, so it finds the first one.)
    let re = Regex::compile(r"\p{Basic_Emoji}", flags).expect("pattern");
    let input: Vec<u32> = "\u{231A}\u{231A}".chars().map(|c| c as u32).collect();
    assert_eq!(
        re.exec_at(&input, 0).map(|m| (m.start, m.end)),
        Some((0, 1))
    );
}

#[test]
fn unicode_mode_agrees() {
    agree(r"\p{L}+", "u", "abc123");
    agree(r"\p{Lu}", "u", "aBc");
    agree(r"[^\p{L}]", "u", "ab1");
}

/// The boundary of what is supported, asserted so the gap is a fact rather than a
/// surprise in either direction.
///
/// This started as a list of *unsupported* constructs. Two of the three it named —
/// `\p{RGI_Emoji}` and `RegExp.escape` — are now implemented, and the assertions below
/// flipped with them rather than being deleted: a test that fails when the boundary moves
/// is how the docs stay honest.
#[test]
fn supported_boundary_is_where_the_docs_say() {
    let v = Flags::parse("v").expect("flags");
    let u = Flags::parse("u").expect("flags");

    // A property of strings is `v`-only syntax. With `u` the same name is a `SyntaxError`,
    // not a silently empty set.
    assert!(Regex::compile(r"\p{RGI_Emoji}", v).is_ok());
    assert!(Regex::compile(r"\p{RGI_Emoji}", u).is_err());
    // And it cannot be negated, because a member longer than one character has no
    // complement in a set of characters.
    assert!(Regex::compile(r"\P{RGI_Emoji}", v).is_err());
    assert!(Regex::compile(r"[^\p{Basic_Emoji}]", v).is_err());
}
