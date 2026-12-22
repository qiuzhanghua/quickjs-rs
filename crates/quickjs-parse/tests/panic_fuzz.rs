//! Deterministic mutation fuzzing for the parser's no-panic contract.
//!
//! `parse_oracle.rs` and `corpus.rs` say *what* the parser accepts. This file is the
//! complement: whatever it accepts or rejects, it must reject invalid input with a
//! `SyntaxError` — never by panicking or overflowing the host stack. A parser is the first
//! place an untrusted script reaches, so a panic here escapes every JavaScript `try`.
//!
//! The generator is deliberately in-process and fixed-seed: it runs in every `cargo test`
//! and its failures are reproducible. The seeds carry the grammar corners that hand-written
//! examples usually miss (template nesting, regex character classes, private names,
//! hashbang, line terminators, non-ASCII identifiers); the mutator then breaks them at
//! character granularity. The corpus fuzzer against real test262 lives in the P3 plan.

use std::panic::{AssertUnwindSafe, catch_unwind};

use js_parse::{
    parse_expression, parse_module, parse_script, parse_suspensible_global_eval,
    parse_suspensible_script,
};

const SEEDS: &[&str] = &[
    "",
    "1 + 2 * 3;",
    "function f(a = 1, ...rest) { return `${a}:${rest.length}`; }",
    "class C extends B { #x = 1; static { this.y = #x in this; } get x() { return this.#x; } }",
    "const { a: [b, ...c] = [], ...rest } = obj;",
    "async function* g() { for await (const x of y) yield* x; }",
    "import { x as y } from 'm'; export default class extends y {}",
    "try { throw /[/]/g; } catch (e) { e?.stack; } finally { debugger; }",
    "label: for (let i = 0; i < 10; i++) { if (i) continue label; else break label; }",
    "#!/usr/bin/env qjs\nvar x = 0b1010_1010; x **= 2;",
    "let \u{2028} x = '\\u{1F600}'; // tail\n/* block */",
    "switch (x) { case 1: break; default: throw new Error('x'); }",
    "({ __proto__: null, ['a' + 1]: 2, get x() { return 3; } });",
    "with (obj) { eval('var x'); }",
    "using x = null; await using y = null;",
    "`a${`b${c}d`}e`; /[\\p{ID_Start}\\u{1F600}--x]/v.test(s);",
    "function f() { 'use strict'; return 010; }",
    "let x = class { static async *m() { yield await 1; } };",
];

const ALPHABET: &[char] = &[
    'a', 'A', '0', '9', '_', '$', '{', '}', '(', ')', '[', ']', ';', ',', '.', '=', '+', '-', '*',
    '/', '%', '&', '|', '^', '!', '<', '>', '?', ':', '\\', '"', '\'', '`', ' ', '\n', '\t', '#',
    '@', '\u{2028}', '\u{2029}', '\0', 'é', '中', '😀',
];

fn next(state: &mut u64) -> usize {
    // xorshift64* — small, deterministic, and no dependency in the core crate's tests.
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize
}

fn mutate(seed: &str, state: &mut u64) -> String {
    let mut chars: Vec<char> = seed.chars().collect();
    // Keep the working set bounded while still allowing long, deeply nested inputs.
    if chars.len() > 256 {
        chars.truncate(256);
    }
    let operations = 1 + next(state) % 6;
    for _ in 0..operations {
        let len = chars.len();
        if len == 0 {
            chars.push(ALPHABET[next(state) % ALPHABET.len()]);
            continue;
        }
        let at = next(state) % len;
        match next(state) % 5 {
            0 => {
                chars.remove(at);
            }
            1 => chars.insert(at, ALPHABET[next(state) % ALPHABET.len()]),
            2 => chars[at] = ALPHABET[next(state) % ALPHABET.len()],
            3 => {
                let count = 1 + next(state) % len.min(32);
                let end = (at + count).min(len);
                let copy: Vec<char> = chars[at..end].to_vec();
                chars.splice(at..at, copy);
            }
            _ => {
                let count = 1 + next(state) % len.min(32);
                let end = (at + count).min(len);
                chars.drain(at..end);
            }
        }
    }
    chars.into_iter().collect()
}

type ParserCase = (&'static str, fn(&str) -> bool);

/// Every mutation must return a verdict, never unwind. Both acceptance and rejection are
/// counted so a generator that only produces syntax errors cannot pass this test.
#[test]
fn mutated_sources_never_panic_in_any_parser_entrypoint() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    // Ten thousand parse calls stay in the low seconds even in a debug `cargo test`;
    // the growable campaign is the corpus driver described in docs/p3-plan.md.
    for _ in 0..2_000 {
        let seed = SEEDS[next(&mut state) % SEEDS.len()];
        let source = mutate(seed, &mut state);
        let calls: [ParserCase; 5] = [
            ("script", |s| parse_script(s).is_ok()),
            ("module", |s| parse_module(s).is_ok()),
            ("expression", |s| parse_expression(s).is_ok()),
            ("suspensible", |s| parse_suspensible_script(s).is_ok()),
            ("eval", |s| parse_suspensible_global_eval(s, false).is_ok()),
        ];
        for (name, parse) in calls {
            let verdict = catch_unwind(AssertUnwindSafe(|| parse(&source)))
                .unwrap_or_else(|_| panic!("{name} parser panicked on {source:?}"));
            if verdict {
                accepted += 1;
            } else {
                rejected += 1;
            }
        }
    }
    assert!(
        accepted > 0,
        "the generator never produced a parseable input"
    );
    assert!(
        rejected > 0,
        "the generator never produced a malformed input"
    );
}

/// The parser's depth guard must turn structural nesting into a `SyntaxError`, not a host
/// stack overflow. Ten thousand is far past the guard in both debug (120) and release (600).
#[test]
fn deeply_nested_input_is_rejected_without_overflowing_the_host_stack() {
    // The parser's default debugging limit is sized for an ordinary 8 MiB main stack,
    // and the test harness thread is smaller. Use an explicit stack for the same reason
    // the depth tests in `parse.rs` do; this test is about the guard firing, not about
    // how much stack the harness happens to give a test thread.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
                // An order of magnitude past the release limit and still fast enough for
                // the default debug gate: the point is that the guard fires, not that it
                // fires only after the lexer has tokenised half a megabyte.
                let mut source: String = std::iter::repeat_n(open, 10_000).collect();
                source.extend(std::iter::repeat_n(close, 10_000));
                assert!(
                    parse_script(&source).is_err(),
                    "10k nested {open}{close} must be rejected"
                );
            }
            // Recursion that is not structural delimiters shares the same host stack:
            // unary chains, right-associative power, and assignment chains all have to
            // hit the guard too.
            let unary = format!("{}x", "!".repeat(10_000));
            assert!(
                parse_script(&unary).is_err(),
                "10k unary operators must be rejected"
            );
            let mut power = String::from("a");
            for _ in 0..10_000 {
                power.push_str(" ** a");
            }
            assert!(
                parse_script(&power).is_err(),
                "10k power operators must be rejected"
            );
            let assignment = format!("{}1", "a = ".repeat(10_000));
            assert!(
                parse_script(&assignment).is_err(),
                "10k assignment operators must be rejected"
            );
        })
        .expect("spawn parser thread")
        .join()
        .expect("parser thread");
}
