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
    let input: Vec<u32> = text.chars().map(|c| c as u32).collect();
    re.exec_at(&input, 0).map(|m| (m.start, m.end))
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
fn unicode_mode_agrees() {
    agree(r"\p{L}+", "u", "abc123");
    agree(r"\p{Lu}", "u", "aBc");
    agree(r"[^\p{L}]", "u", "ab1");
}

/// Constructs this crate does **not** support yet, recorded so the gap is a fact rather
/// than a surprise.
///
/// `regress` supports all three; the point of listing them is that a future round knows
/// where the boundary is. `\p{RGI_Emoji}` is the one from `docs/requirements.md`'s M7 row
/// ("606/613 property escapes — the remaining 7 are `v`-mode emoji string properties").
#[test]
fn known_gaps_are_still_gaps() {
    // `\p{RGI_Emoji}` and friends: the `v`-mode *string* properties.
    let flags = Flags::parse("v").expect("flags");
    assert!(
        Regex::compile(r"`\p{RGI_Emoji}`".trim_matches('`'), flags).is_err(),
        "emoji string properties became supported — update the M7 row"
    );
    // `RegExp.escape` is a built-in, not syntax, so it is not asserted here; it is absent
    // and `typeof RegExp.escape === "undefined"`.
}
