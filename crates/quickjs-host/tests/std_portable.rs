//! The parts of `tests/test_std.js` that are pure computation, runnable on every platform.
//!
//! # Why this is separate from `fs_portable.rs`
//!
//! `fs_portable.rs` covers the *file* surface; this covers the two members of `std` that have
//! no file, no descriptor and no shell in them at all: `sprintf`/`printf` (which is `printf(3)`
//! reimplemented in `printf.rs`) and `parseExtJSON` (which is the engine's JSON parser behind
//! a flag). Both were only ever exercised by `lang-diff.py`, i.e. only where there is a
//! reference interpreter — and the reference is a Unix build.
//!
//! # What this pins, and what it deliberately does not
//!
//! The expected strings below are the reference's answers, copied from its own
//! `test_printf`/`test_ext_json` and extended where the reference's suite is thin (`%e`, `%g`,
//! negative `*` width, the unquoted/octal/trailing-comma corners of the extended dialect).
//! So a Windows run of this file compares us against the reference's *output*, recorded —
//! not against a Windows build of the reference, which is the distinction
//! `docs/handoff.md` §4 item 1 turns on. Recording the answer is what makes the comparison
//! possible without an oracle on the machine.

use quickjs::{Context, Runtime};

/// Run `source` with `std` mounted, returning what it printed.
fn run(source: &str) -> String {
    let runtime = Runtime::new();
    let mut ctx = Context::new(&runtime);
    let fds = quickjs_host::fdtable::FdTable::shared();
    let std = ctx.new_object();
    quickjs_host::std::install(&mut ctx, &std, &fds).expect("std");
    ctx.set_global("std", std).expect("mount std");
    ctx.eval(source).expect("script runs");
    ctx.output().to_string()
}

/// The reference's own `test_printf` cases, verbatim, plus the four widths/flags it leaves
/// out.
///
/// The `%x` of `-2` being eight digits while `%lx` is sixteen is the `l` modifier, and it is
/// the reason `printf.rs` cannot delegate to Rust's integer formatting: the argument is cast to
/// `int` and reinterpreted as unsigned, so the sign is not a sign, it is bits.
#[test]
fn sprintf_matches_the_reference() {
    let output = run(r#"
        var cases = [
            ["a=%d s=%s", 123, "abc"],
            ["%010d", 123],
            ["%x", -2],
            ["%lx", -2],
            ["%10.1f", 2.1],
            ["%*.*f", 10, 2, -2.13],
            ["%#lx", 0x7fffffffffffffffn],
            ["%-6d|", 42],
            ["%+d %+d", 7, -7],
            ["%.0f", 2.5],
            ["%e", 1234.5],
            ["%g", 1234.5],
            ["%5.2s|", "abcdef"],
            ["%%"],
            ["%c%c", 65, 66],
        ];
        for (var i = 0; i < cases.length; i++)
            print(JSON.stringify(std.sprintf.apply(null, cases[i])));
        "#);
    assert_eq!(
        output,
        "\"a=123 s=abc\"\n\"0000000123\"\n\"fffffffe\"\n\"fffffffffffffffe\"\n\
         \"       2.1\"\n\"     -2.13\"\n\"0x7fffffffffffffff\"\n\"42    |\"\n\
         \"+7 -7\"\n\"2\"\n\"1.234500e+03\"\n\"1234.5\"\n\"   ab|\"\n\"%\"\n\"AB\"\n"
    );
}

/// `printf` is `sprintf` **plus** a write: same formatting, and the count is bytes written.
///
/// Bytes rather than characters, which is the C answer and is visible here because `é` is two
/// bytes in UTF-8. A length in `char`s would be 1.
#[test]
fn printf_writes_and_counts_bytes() {
    let output = run(r#"
        var n = std.printf("%s=%d", "é", 3);
        print("|" + n);
        "#);
    // `é` is 1 character, 2 bytes: `é=3` is 4 bytes.
    assert_eq!(output, "é=3|4\n");
}

/// `parseExtJSON`, against the reference's own `test_ext_json` input: comments, unquoted keys,
/// `+1`/`0o10`/`0xa0`, trailing commas, single quotes, a line continuation and `\v`.
#[test]
fn parse_ext_json_accepts_the_extended_dialect() {
    let output = run(r#"
        var expected = '{"x":false,"y":true,"z2":null,"a":[1,8,160],"b":"abc\\u000bd","s":"str"}';
        var input = `{ "x":false, /*comments are allowed */
                   "y":true,  // also a comment
                   z2:null, // unquoted property names
                   "a":[+1,0o10,0xa0,], // plus prefix, octal, hexadecimal
                   "b": "ab\
c\\vd", // multi-line strings, '\v' escape
                   "s":'str',} // trailing comma in objects and arrays, single quoted string
                `;
        print(JSON.stringify(std.parseExtJSON(input)) === expected);
        var o = std.parseExtJSON('[Infinity, +Infinity, -Infinity, NaN, +NaN, -NaN, .1, -.2]');
        print(o.length, o[0], o[1], o[2], Number.isNaN(o[3]), Number.isNaN(o[4]), o[6], o[7]);
        "#);
    assert_eq!(
        output,
        "true\n8 Infinity Infinity -Infinity true true 0.1 -0.2\n"
    );
}

/// `JSON.parse` stays strict — the dialect is a *flag* on the parser, not a preprocessing pass,
/// so accepting it here must not leak into the standard entry point.
#[test]
fn the_extended_dialect_does_not_leak_into_json_parse() {
    let output = run(r#"
        try { JSON.parse("{a:1}"); print("accepted"); }
        catch (e) { print(e.name); }
        try { std.parseExtJSON("{a:1"); } catch (e) { print(e.name); }
        "#);
    // Both reject: the first because standard JSON has no unquoted keys, the second because the
    // extended dialect still requires its braces to balance. Same parser, one flag apart.
    assert_eq!(output, "SyntaxError\nSyntaxError\n");
}
