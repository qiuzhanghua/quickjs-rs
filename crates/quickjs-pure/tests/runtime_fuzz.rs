//! Deterministic execution smoke fuzz for the S3 hardening work.
//!
//! This is the fast tier: a seeded, reproducible corpus of controlled snippets plus
//! character mutations, run with a memory limit, a stack limit, and an instruction budget.
//! The growable version is [`scripts/fuzz-execute.py`], which runs mutated test262 sources
//! in subprocesses and saves replayable findings. These tests stay in the default suite
//! because they take a couple of seconds and are the regression net for the limit paths.
//!
//! Four outcomes are treated differently, matching the host contract:
//!
//! * a script exception (including `SyntaxError`) is the script's failure, not the host's;
//! * `InternalError: out of memory`, `InternalError: stack overflow`, and
//!   `InternalError: interrupted` are the engine's resource limits doing their job;
//! * a Rust panic is a bug and is re-raised after the seed and source are printed, so it
//!   never becomes a quiet pass;
//! * an abort cannot be caught here — the C ABI panic boundary is the last line for hosts.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use quickjs::{Context, Error, Runtime};

const MEMORY_LIMIT: usize = 4 * 1024 * 1024;
const STACK_SIZE: usize = 64 * 1024;
const INTERRUPT_POLLS: u32 = 200;
const CASES: u64 = 96;

/// A small deterministic PRNG; the campaign must produce the same case from the same seed.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789{}()[];,.=+-*/%&|^!<>?:\\\"'` \n\t";

/// Apply a few seeded character edits to a controlled snippet.
///
/// The edits are deliberately the same shape as `scripts/fuzz-compile.py`: delete, insert,
/// overwrite, or duplicate a short run. The corpus is ASCII, so byte slicing is safe.
fn mutate(source: &str, rng: &mut Rng) -> String {
    let mut bytes = source.as_bytes().to_vec();
    for _ in 0..(1 + rng.below(3)) {
        if bytes.is_empty() {
            bytes.push(ALPHABET[rng.below(ALPHABET.len())]);
            continue;
        }
        let index = rng.below(bytes.len());
        match rng.below(6) {
            0 => {
                bytes.remove(index);
            }
            1 => {
                let ch = ALPHABET[rng.below(ALPHABET.len())];
                bytes.insert(index, ch);
            }
            2 => {
                let end = (index + 1 + rng.below(24)).min(bytes.len());
                bytes.drain(index..end);
            }
            3 => {
                let end = (index + 1 + rng.below(24)).min(bytes.len());
                let run = bytes[index..end].to_vec();
                let at = (index + run.len()).min(bytes.len());
                bytes.splice(at..at, run);
            }
            4 => {
                bytes[index] = ALPHABET[rng.below(ALPHABET.len())];
            }
            _ => {
                let end = (index + 1 + rng.below(48)).min(bytes.len());
                let fill = ALPHABET[rng.below(ALPHABET.len())];
                bytes.splice(index..end, std::iter::repeat_n(fill, 1 + rng.below(12)));
            }
        }
    }
    // Every base snippet and every replacement byte is ASCII.
    String::from_utf8(bytes).expect("ASCII corpus")
}

/// Controlled snippets covering the pressure items named by S3.
const SEEDS: &[&str] = &[
    "function f(n) { return n === 0 ? 0 : f(n - 1) } f(20);",
    "function f() { return f() } f();",
    "function* g(n) { yield n; if (n < 50) yield* g(n + 1) } for (const x of g(0)) { if (x > 1000) break }",
    "function* g() { yield* g() } g().next();",
    "async function f() { await f() } f();",
    "async function* g() { yield* g() } g().next();",
    "let a = []; for (let i = 0; i < 1000; i++) a.push({ i, s: 'x'.repeat(i % 8) });",
    "let a = []; for (;;) a.push({});",
    "let s = 'x'.repeat(100000000);",
    "new Uint8Array(100000000);",
    "new ArrayBuffer(4294967296);",
    "new ArrayBuffer(2147483648);",
    "new Uint8Array(3000000000);",
    "new ArrayBuffer(0, { maxByteLength: 4294967296 });",
    "let b = new ArrayBuffer(16, { maxByteLength: 1024 }); b.resize(1024); b.resize(1);",
    "let b = new ArrayBuffer(1000000); let c = b.transfer(10000000);",
    "let b = new ArrayBuffer(1000000); b.transferToImmutable();",
    "let b = new ArrayBuffer(1000000); try { b.transfer(10000000) } catch (e) {}",
    "let a = new Array(1000000).fill(0);",
    "let o = {}; for (let i = 0; i < 100000; i++) o = { o, i };",
    "while (true) {}",
    "for (;;) {}",
    "let a = []; for (let i = 0; i < 1000; i++) a[i] = [i, i + 1, i + 2];",
    "let t = new Uint8Array(1024); for (let i = 0; i < t.length; i++) t[i] = i; t.subarray(0, 100);",
    "let a = []; for (let i = 0; i < 60; i++) a.push(i); a.filter(x => x % 2).map(x => x * x).join(',');",
    "let i = 0; while (i < 1000) { try { if (i % 2) throw new Error('x') } catch (e) {} i++ }",
    "function f(n) { return n < 0 ? 0 : n + f(n - 1) } f(1000);",
    "let p = Promise.resolve(1); for (let i = 0; i < 100; i++) p = p.then(x => x + 1);",
    "let { a, ...rest } = { a: 1, b: 2 }; JSON.stringify(rest);",
    "for (const x of 'x'.repeat(100000)) { if (x === 'q') break }",
];

fn classify(result: &Result<quickjs::Value, Error>) -> &'static str {
    match result {
        Ok(_) => "completed",
        Err(Error::Syntax(_)) => "syntax",
        Err(Error::OutOfMemory) => "out-of-memory",
        Err(Error::StackOverflow) => "stack-overflow",
        Err(Error::Exception(text)) if text.contains("InternalError: interrupted") => "interrupted",
        Err(Error::Exception(text)) if text.contains("InternalError: out of memory") => {
            "out-of-memory"
        }
        Err(Error::Exception(text)) if text.contains("InternalError: stack overflow") => {
            "stack-overflow"
        }
        Err(Error::Exception(_)) => "script-exception",
        Err(Error::NotImplemented(_)) => "not-implemented",
        Err(_) => "other-engine-error",
    }
}

/// Run one case and, if the engine panics, print the reproduction before re-raising.
fn run_case(seed: u64, case: u64) -> (&'static str, bool) {
    let mut rng = Rng::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(case));
    let base = SEEDS[rng.below(SEEDS.len())];
    let mutated = mutate(base, &mut rng);
    let program = format!("(function () {{\n{mutated}\n}})();");
    let source = program.clone();

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let mut rt = Runtime::new();
        rt.set_memory_limit(Some(MEMORY_LIMIT));
        rt.set_stack_size(Some(STACK_SIZE));
        let mut ctx = Context::new(&rt);

        let polls = Rc::new(Cell::new(0u32));
        let counter = Rc::clone(&polls);
        ctx.interp_mut().interrupt = Some(Box::new(move || {
            let next = counter.get() + 1;
            counter.set(next);
            next > INTERRUPT_POLLS
        }));
        ctx.interp_mut().interrupt_counter = 0;

        let result = ctx.eval(&program);
        ctx.interp_mut().interrupt = None;

        // The same context must still be usable after whatever the script did. Collecting
        // first mirrors the host cleaning up an aborted evaluation; the recovery itself
        // must not be hidden by the limit the failing script just hit.
        rt.run_gc();
        let recovery = ctx.eval("1 + 1");
        let outcome = classify(&result);
        (
            outcome,
            recovery.is_ok() && recovery.unwrap().to_js_string() == "2",
            polls.get(),
        )
    }));

    match outcome {
        Ok((outcome, recovered, _polls)) => (outcome, recovered),
        Err(payload) => {
            eprintln!(
                "engine panic\nseed: {seed}\ncase: {case}\ntrigger: cargo test -p quickjs-pure --test runtime_fuzz seeded_runtime_smoke\nsource:\n{source}"
            );
            std::panic::resume_unwind(payload);
        }
    }
}

/// The seeded smoke campaign. Keep it deterministic: a failure prints the seed, case, and
/// the exact wrapped source, and rerunning the same seed reproduces the same program.
#[test]
fn seeded_runtime_smoke() {
    let seed = 0x5eed_u64;
    for case in 0..CASES {
        let (outcome, recovered) = run_case(seed, case);
        assert_ne!(
            outcome, "not-implemented",
            "seed {seed} case {case} reached an unimplemented entry point"
        );
        assert!(
            recovered,
            "seed {seed} case {case} left the context unusable after {outcome}"
        );
    }
}

fn limited_context(rt: &Runtime) -> Context<'_> {
    let mut ctx = Context::new(rt);
    // Force the interpreter's realm to exist so the stack setting is already applied.
    ctx.eval("void 0").expect("empty script");
    ctx
}

#[test]
fn the_stack_budget_covers_deep_recursion_generators_and_async() {
    let cases = [
        "function f() { return f() } f()",
        "function* g() { yield* g() } g().next()",
        "async function f() { await f() } f()",
    ];
    for source in cases {
        let mut rt = Runtime::new();
        rt.set_stack_size(Some(STACK_SIZE));
        let mut ctx = limited_context(&rt);
        let error = ctx
            .eval(source)
            .expect_err("the stack budget must stop the recursion");
        assert!(
            error.to_string().contains("InternalError: stack overflow"),
            "{source}: {error}"
        );
    }
}

#[test]
fn memory_pressure_is_a_catchable_engine_error() {
    let cases = [
        "new ArrayBuffer(100000000)",
        "new Uint8Array(100000000)",
        "new Array(100000000).fill(0)",
        "'x'.repeat(100000000)",
        "let o = {}; for (let i = 0; ; i++) o = { o, i }",
    ];
    for source in cases {
        let mut rt = Runtime::new();
        rt.set_memory_limit(Some(MEMORY_LIMIT));
        let mut ctx = limited_context(&rt);
        let error = ctx
            .eval(&format!("(function () {{ {source} }})()"))
            .expect_err("the memory budget must stop the allocation");
        assert!(
            error.to_string().contains("InternalError: out of memory"),
            "{source}: {error}"
        );

        // The host drops the failed evaluation's references and continues in the same
        // context; the reference recovers this way and so must we.
        rt.run_gc();
        assert_eq!(
            ctx.eval("1 + 1").expect("recovery").to_js_string(),
            "2",
            "{source}"
        );
    }
}

#[test]
fn the_interrupt_budget_stops_a_runaway_loop_and_does_not_stick() {
    let rt = Runtime::new();
    let mut ctx = limited_context(&rt);
    ctx.interp_mut().interrupt = Some(Box::new(|| true));
    ctx.interp_mut().interrupt_counter = 0;
    let error = ctx
        .eval("while (true) {}")
        .expect_err("the budget must stop it");
    assert!(
        error.to_string().contains("InternalError: interrupted"),
        "{error}"
    );

    ctx.interp_mut().interrupt = None;
    assert_eq!(
        ctx.eval("1 + 2")
            .expect("the context must still run")
            .to_js_string(),
        "3"
    );
}

#[test]
fn an_ordinary_script_exception_is_not_a_host_failure() {
    let rt = Runtime::new();
    let mut ctx = limited_context(&rt);
    let error = ctx
        .eval("throw new TypeError('boom')")
        .expect_err("script throw");
    assert!(error.to_string().contains("TypeError"), "{error}");
    assert_eq!(
        ctx.eval("40 + 2")
            .expect("context still works")
            .to_js_string(),
        "42"
    );
}
