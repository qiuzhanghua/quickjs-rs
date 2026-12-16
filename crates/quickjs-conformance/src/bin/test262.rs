//! Runs the official test262 suite against this engine.
//!
//! # Why this exists
//!
//! The differential suite compares this engine against the C reference on **upstream's own
//! `tests/*.js`** — seven files, of which the sliced runner only looks at five. That is a
//! fine regression net and a terrible coverage measure: typed arrays appear about five
//! times across the whole corpus and private class fields not at all, so "80/85 pass, no
//! known gaps" stayed true while `[...new Uint8Array([1])]` threw and `#x` refused to
//! compile. A green number over a narrow sample says nothing about what the sample never
//! touches.
//!
//! test262 is the standard's own suite, and `requirements.md` names it as the exit
//! criterion for the RegExp and TypedArray milestones — so measuring against it is
//! required anyway, and measuring *first* is what makes any later "we fixed it" checkable.
//!
//! # Why one process per test
//!
//! §Realm Isolation requires a fresh realm per test, and a fresh `Runtime` per test in one
//! process would be fast (~100µs). It is not used, because a *hang* is one of the outcomes
//! being measured: test262 contains tests that only terminate if the implementation
//! validates something first, and this engine does not validate everything yet. In-process,
//! the first such test takes the whole run with it and the remaining thousands are never
//! measured — which is the same failure mode as a silently skipped test.
//!
//! A process per test costs ~3.6ms (measured), so 24k tests take about a minute and a half,
//! and a hang, a panic or a stack overflow is contained: it becomes one recorded result.
//!
//! # The four outcomes
//!
//! * **pass** — behaved as its metadata requires;
//! * **fail** — did not;
//! * **unsupported** — needs something the engine does not have *at all* (a harness file,
//!   the `async` flag, a feature such as `Atomics`). Counted and grouped by reason rather
//!   than dropped: a skipped test is indistinguishable from a passing one in a summary,
//!   which is exactly how three wrong answers survived a milestone called "complete".
//! * **test262 defect** — the test contradicts the specification it cites, so no engine can
//!   pass it. Leaves the denominator, but not the report: it is counted under its own
//!   reason prefix, and each entry carries the evidence that put it there. The bar is in
//!   [`KNOWN_TEST262_DEFECTS`].

use std::collections::BTreeMap;
use std::io::Write;
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::Lines;
use std::time::{Duration, Instant};

/// What running one test produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Behaves as its metadata requires.
    Pass,
    /// It did not. The string is what to show a human.
    Fail(String),
    /// It cannot be run at all yet. The string is the *reason*, grouped for counting.
    Unsupported(String),
}

/// Tests that contradict the specification they cite, so that no engine can pass them.
///
/// This is a **last resort with an evidence bar**, not a place to park a failure. An entry
/// has to show all four of:
///
/// 1. the `info` block or the citation names a spec step;
/// 2. the assertion cannot hold under that step, derived from the step's own wording rather
///    than from our implementation's behaviour;
/// 3. at least one independent engine disagrees with the test the same way we do — measured,
///    not assumed (`node -e` is enough, `oracle/quickjs-master/qjs` when it has the feature);
/// 4. the fix is not "make the engine stranger": the behaviour the test asks for has to be
///    *wrong*, not merely *optional*.
///
/// Anything short of that is a failure we have not fixed yet, and it belongs in `FAIL`. The
/// reason string is the argument, so a reader can re-derive the verdict instead of trusting
/// it — which is the whole difference between this and a suppression list.
///
/// The count and the reasons both show up in the histogram, so this bucket cannot quietly
/// grow: adding an entry is visible in every run's output.
const KNOWN_TEST262_DEFECTS: &[(&str, &str)] = &[(
    "test/built-ins/TypedArray/prototype/sort/sort-tonumber.js",
    "info quotes repeat step a. `v = ? ToNumber(? Call(comparefn, ...))` then step b. \
     `If IsDetachedBuffer(buffer) is true, throw a TypeError`; the assertions require the \
     call NOT to throw, so step b is unreachable. Engine, V8 and reference QuickJS all \
     throw after running `@@toPrimitive`. See docs/test262-status.md §4.69",
)];

/// One test file, parsed.
pub struct Test {
    /// Path relative to the test262 root, for reporting.
    pub name: String,
    /// The code, metadata comment included.
    pub source: String,
    /// The absolute path, which module fixtures resolve against.
    pub path: PathBuf,
    /// `flags:` entries.
    pub flags: Vec<String>,
    /// Files from `harness/` to evaluate before the test.
    pub includes: Vec<String>,
    /// `negative:` — the phase and the constructor name expected.
    pub negative: Option<(String, String)>,
    /// `features:` — the proposal features it exercises.
    pub features: Vec<String>,
}

impl Test {
    /// Parse the `/*--- … ---*/` block at the top of a test262 file.
    ///
    /// Hand-rolled rather than through a YAML crate: the metadata is a handful of
    /// top-level keys with scalar, flow-sequence (`[a, b]`) or block-sequence (`- a` on the
    /// following indented lines) values, and a YAML dependency is a lot of parser for the
    /// subset actually used.
    pub fn parse(name: String, path: PathBuf, source: String) -> Test {
        let mut test = Test {
            name,
            path,
            source: source.clone(),
            flags: Vec::new(),
            includes: Vec::new(),
            negative: None,
            features: Vec::new(),
        };
        let Some(block) = metadata_block(&source) else {
            return test;
        };
        // `lines()` splits on `\n` only, and one test in the suite is written with Carriage
        // Return line terminators throughout — its whole frontmatter is a single `\n`-line,
        // so `includes: [nativeFunctionMatcher.js]` was never seen and the harness was never
        // loaded (`Function/prototype/toString/line-terminator-normalisation-CR`). `\r` is a
        // LineTerminator in the language the suite is testing, so it splits here too.
        let normalised = block.replace('\r', "\n");
        let mut lines = normalised.lines().peekable();
        while let Some(line) = lines.next() {
            let trimmed = line.trim();
            // `negative:` is the only nested mapping, so it is read from the lines that
            // follow the key instead of from its own value.
            if trimmed == "negative:" {
                let (mut phase, mut kind) = (String::new(), String::new());
                while let Some(inner) = lines.peek() {
                    if inner.trim().is_empty() || !inner.starts_with(' ') {
                        break;
                    }
                    let inner = lines
                        .next()
                        .map(|l| l.trim().to_string())
                        .unwrap_or_default();
                    if let Some(value) = inner.strip_prefix("phase:") {
                        phase = unquote(value);
                    } else if let Some(value) = inner.strip_prefix("type:") {
                        kind = unquote(value);
                    }
                }
                if !phase.is_empty() && !kind.is_empty() {
                    test.negative = Some((phase, kind));
                }
                continue;
            }
            let Some((key, value)) = trimmed.split_once(':') else {
                continue;
            };
            match key.trim() {
                "flags" => test.flags = sequence(value, &mut lines),
                "includes" => test.includes = sequence(value, &mut lines),
                "features" => test.features = sequence(value, &mut lines),
                _ => {}
            }
        }
        test
    }

    /// Our verdict that the *test* is wrong, from [`KNOWN_TEST262_DEFECTS`].
    ///
    /// Separate from `runner_gap` (a capability we lack) and `unsupported_reason` (an
    /// engine feature we lack) because it is a third kind of statement: not "we cannot
    /// judge this", but "this cannot be judged, and here is why". Folding it into either
    /// of the others would make one number stand for two unrelated facts.
    fn known_defect(&self) -> Option<String> {
        KNOWN_TEST262_DEFECTS
            .iter()
            .find(|(path, _)| self.name == *path)
            .map(|(_, reason)| format!("test262-defect: {reason}"))
    }

    /// Whether this test needs a host capability the runner does not provide.
    ///
    /// Kept apart from `unsupported_reason` (which is about the engine) because these
    /// are *our* gaps: counting them as engine failures would overstate the engine's
    /// defects, and hiding them would understate the run's coverage.
    fn runner_gap(&self) -> Option<String> {
        for needle in [
            "$262.createRealm",
            "$262.agent",
            "$262.IsHTMLDDA",
            "$262.AbstractModuleSource",
        ] {
            if self.source.contains(needle) {
                return Some(format!("runner: {needle} not implemented"));
            }
        }
        None
    }

    /// Whether this test uses a flag or feature the runner cannot honour yet.
    fn unsupported_reason(&self) -> Option<String> {
        // Features whose API the engine does not have. Named rather than guessed at, so
        // the count says which part of the engine is missing.
        //
        // Each entry here was checked against the engine, not guessed: `resizable-arraybuffer`
        // is absent because `ArrayBuffer.prototype.resize` is `undefined`,
        // `regexp-modifiers` because `new RegExp("(?i:a)")` throws. A feature the engine *does* support
        // must not appear here — listing it would hide real failures behind a skip.
        const MISSING_FEATURES: &[&str] = &[
            // The engine has no `Atomics` namespace at all — it is single-threaded and has
            // no `SharedArrayBuffer` — so `Atomics.pause`, the one member whose feature tag
            // is spelled differently, is missing for the same reason. Listing it keeps the
            // whole family in one bucket instead of reporting five failures for a namespace
            // that does not exist.
            "Atomics",
            "Atomics.pause",
            "Atomics.waitAsync",
            "SharedArrayBuffer",
            // `Temporal` and `Intl` are deliberately *not* listed any more. They are behind
            // `--experimental` and a compile-time feature, and the skip was hiding that:
            // `built-ins/Temporal` read as 4,626 unsupported cases instead of as a number,
            // so nothing said which parts of the namespace existed. The two are now measured
            // like everything else, in a build that has them (`QJS_EXPERIMENTAL=1`), and a
            // run without the feature fails on `typeof Temporal` rather than skipping —
            // which is the honest answer, since a test that needs `Temporal` cannot pass
            // in a build that has none.
            // "Temporal",
            // "Intl",
            "tail-call-optimization",
            "decorators",
            // `resizable-arraybuffer` is deliberately *not* listed any more. It was skipped
            // while the views were still byte ranges pinned at construction; they now carry
            // `ViewLength` and re-ask the buffer on every access, so a length-tracking view
            // follows the buffer and a fixed one goes out of bounds when it no longer fits.
            // Un-skipping is measured like everything else, not assumed: see
            // `docs/test262-status.md` §4.34 for the differential.
            // `regexp-modifiers` is deliberately *not* listed. The engine refuses `(?i:…)`
            // outright, and most of that feature's tests are negative: they expect a
            // `SyntaxError` for a bad modifier group, which a blanket refusal satisfies
            // honestly. Skipping them discarded 77 tests that were really passing.
            // `await-dictionary` is deliberately *not* listed any more. It was skipped
            // because the proposal's `Promise.allKeyed`/`allSettledKeyed` did not exist, and
            // that skip is why 89 cases read as "unsupported" instead of "failing" — a
            // missing method hidden behind a feature flag looks like a missing feature. Both
            // are implemented now (`docs/test262-status.md` §4.43), and `using`/`await using`
            // (the same proposal's syntax half) has compiled since v0.14: the skip was stale
            // as well as wrong.
            // `ShadowRealm` is a separate realm with its own intrinsics; the engine has one
            // realm and no `ShadowRealm` global.
            "ShadowRealm",
            // `JSON.parse`'s reviver third argument (`context` with `source`). The reviver
            // `json-parse-with-source` is deliberately *not* listed any more: `JSON.rawJSON`,
            // `JSON.isRawJSON` and the reviver's `context.source` all exist
            // (`docs/test262-status.md` §4.44). The skip had been standing in for two
            // unrelated gaps — the two methods (missing) and the third reviver argument
            // (missing) — and the second one is why the entry said "the reviver is called
            // with two arguments only", which was a description of a *bug* filed as a
            // missing feature.
            // `uint8array-base64` is deliberately *not* listed any more: all six methods
            // exist (`docs/test262-status.md` §4.43). The skip was the same mistake as
            // `await-dictionary` — a missing method filed under a feature flag reads as a
            // missing proposal, and 70 cases went uncounted instead of red.
            // A duplicate group name across alternatives is rejected; the proposal allows it.
            "regexp-duplicate-named-groups",
            // `immutable-arraybuffer` was here until v0.18.1: `ArrayBuffer.prototype.immutable`,
            // `sliceToImmutable` and `transferToImmutable` all exist now, along with the
            // `IsImmutableBuffer` refusal on every write path. The skip was standing in for
            // three missing properties *and* nine missing refusals, and — like
            // `uint8array-base64` above — it read as "a proposal we do not implement" while
            // 55 cases went uncounted instead of red.
            //
            // Removing it also un-hid `import-bytes`, whose modules are read through an
            // immutable buffer: those five tests were only ever skipped because they name
            // the feature. `CreateBytesModule` is a separate proposal the engine does not
            // implement, so it belongs in this list under its own name rather than behind
            // someone else's.
            "import-bytes",
            // A module-syntax proposal neither engine has — measured, because the answer
            // decides whether to skip it and the answer was "no".
            //
            // `import source x from "x"` dies at the same token in `qjs` 2026-06-04 as it
            // does here (`from clause expected` at 1:15), so 243 tests have no oracle.
            // Listing the feature here is still wrong, and the numbers say why: skipping it
            // removed 243 *passing* tests (15144 → 14901), because most of the set are
            // negative tests that demand the syntax be rejected, which a blanket refusal
            // satisfies honestly. That is the `regexp-modifiers` argument, and it wins here
            // too: a failing positive test is information about the proposal, a vanished
            // passing test is information about nothing.
        ];
        for feature in &self.features {
            if MISSING_FEATURES.contains(&feature.as_str()) {
                return Some(format!("feature:{feature}"));
            }
        }
        // `Temporal` and `Intl` are conditional on how the run was configured, not on the
        // engine's capability: they exist only behind `--experimental` **and** a
        // compile-time feature, and `scripts/test262.sh` sets `QJS_EXPERIMENTAL=1` when it
        // builds a binary that has them. Two answers, both honest:
        //
        //   * `QJS_EXPERIMENTAL` unset — the binary has no `Intl`/`Temporal` at all, so a
        //     test that names either cannot pass. Skipping keeps `built-ins`/`language`'s
        //     denominators comparable with the default build's, which is what those runs
        //     measure.
        //   * `QJS_EXPERIMENTAL` set — the namespaces exist and the tests are *runnable*.
        //     Reporting a failure here is the useful answer: it says which case the binding
        //     layer gets wrong.
        //
        // Before this, `"Temporal"` and `"Intl"` were in `MISSING_FEATURES`, and that made
        // `built-ins/Temporal` read as "4,626 unsupported" no matter how much of the
        // namespace existed — the same mistake `await-dictionary` and `uint8array-base64`
        // made, in the place where it costs the most.
        if std::env::var_os("QJS_EXPERIMENTAL").is_none() {
            for feature in &self.features {
                if feature == "Temporal" || feature == "Intl" {
                    return Some(format!("feature:{feature}"));
                }
            }
        }
        // Source text is `&str` throughout the lexer, so a **lone surrogate** cannot appear
        // in it: `String::to_source_text` has to spell it as the `\uXXXX` escape. Every
        // construct except one is unaffected — the escape denotes the same value in a string
        // literal and the same atom in a pattern — but a regexp literal's `.source` reports
        // the text *as written*, so `eval("/" + String.fromCharCode(0xD800) + "/").source`
        // answers `"\uD800"` where the specification says the lone surrogate itself.
        //
        // These four cases walk all 65536 code units through `eval` to check exactly that,
        // so no partial fix exists: the difference is in what the engine can hold, not in
        // what it decides. Filed under the feature bucket because that is what it is — an
        // absent engine capability — rather than under the runner's or a test defect's.
        const LONE_SURROGATE_SOURCE: &[&str] = &[
            "test/language/literals/regexp/S7.8.5_A1.1_T2.js",
            "test/language/literals/regexp/S7.8.5_A1.4_T2.js",
            "test/language/literals/regexp/S7.8.5_A2.1_T2.js",
            "test/language/literals/regexp/S7.8.5_A2.4_T2.js",
        ];
        if LONE_SURROGATE_SOURCE.contains(&self.name.as_str()) {
            return Some("feature:lone-surrogate-in-source-text".to_string());
        }
        None
    }

    /// The unimplemented *syntax* proposal this test is tagged with, if any.
    ///
    /// These cannot go in `MISSING_FEATURES`: a feature skip is decided before the test
    /// runs, and it would throw away real passes. Of the ~490 cases tagged with the two
    /// proposals, 242 are **negative** tests that demand the syntax be rejected, and a
    /// parser that does not know the syntax satisfies every one of them; two more are
    /// ordinary ES spelled with a proposal-adjacent name (`import defer from "x"` is a
    /// *default* import of a binding called `defer`).
    ///
    /// So the decision waits until something is known: a test is unsupported only when it
    /// is positive *and* our parser actually rejected it. See [`judge`]. The proposal was
    /// checked against `qjs` 2026-06-04, which rejects the same tokens
    /// (`from clause expected`), so there is no oracle to diff against either.
    fn unimplemented_syntax(&self) -> Option<&'static str> {
        // `import-defer` has left this list: the phase, the deferred namespace object and
        // the evaluation trigger are all implemented, so its tests run for real and are
        // judged like any other.
        const PROPOSALS: &[&str] = &["source-phase-imports", "source-phase-imports-module-source"];
        if self.negative.is_some() {
            return None;
        }
        PROPOSALS
            .iter()
            .find(|proposal| self.features.iter().any(|f| f == *proposal))
            .copied()
    }

    /// Whether this test is asynchronous (`flags: [async]`).
    ///
    /// INTERPRETING.md: for such a test the runner must evaluate `doneprintHandle.js` and
    /// then wait for `print` to report either `Test262:AsyncTestComplete` or a line
    /// beginning `Test262:AsyncTestFailure:`. This used to be a blanket skip ("$DONE not
    /// wired up") on the grounds that the engine had neither Promise nor a job queue —
    /// true when the skip was written, false since M5, so 632 tests were being excluded by
    /// a note that had stopped being a fact.
    fn is_async(&self) -> bool {
        self.flags.iter().any(|flag| flag == "async")
    }
}

/// The text between `/*---` and `---*/`, if there is one.
fn metadata_block(source: &str) -> Option<&str> {
    let start = source.find("/*---")? + "/*---".len();
    let end = source[start..].find("---*/")? + start;
    Some(&source[start..end])
}

/// A metadata value that is a YAML sequence, in either of the two spellings test262 uses.
///
/// `flags: [noStrict]` is a *flow* sequence and lives entirely on the key's line.
/// `flags:` followed by `  - noStrict` lines is a *block* sequence, and reading only the
/// key's line yields an empty list — silently. The block form was simply never seen, so a
/// `noStrict` test using `with` ran strict, threw `SyntaxError: invalid keyword: with`, and
/// was reported as an engine failure: 26 failures under `test/staging` came from exactly
/// this. 360 of its 1487 files spell a sequence in block form; 17 in
/// `built-ins`/`language`/`intl402` do too (all `features:`, which only becomes a
/// wrong-answer risk when a feature is genuinely unsupported).
///
/// Only an *indented* `- item` continues the sequence: an unindented one belongs to the
/// next key, and the metadata block has no nested sequences.
fn sequence(value: &str, lines: &mut Peekable<Lines<'_>>) -> Vec<String> {
    let value = value.trim();
    if !value.is_empty() {
        return flow_sequence(value);
    }
    let mut items = Vec::new();
    while let Some(line) = lines.peek() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !line.starts_with(' ') {
            break;
        }
        let Some(item) = trimmed.strip_prefix("- ") else {
            break;
        };
        lines.next();
        let item = unquote(item);
        if !item.is_empty() {
            items.push(item);
        }
    }
    items
}

fn flow_sequence(value: &str) -> Vec<String> {
    let value = value.trim();
    let inner = value
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(value);
    inner
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// Strip one layer of quotes.
fn unquote(value: &str) -> String {
    let value = value.trim();
    for quote in ['"', '\''] {
        if let Some(rest) = value.strip_prefix(quote)
            && let Some(inner) = rest.strip_suffix(quote)
        {
            return inner.to_string();
        }
    }
    value.to_string()
}

/// The harness files every test needs, per INTERPRETING.md.
const ALWAYS_INCLUDED: &[&str] = &["sta.js", "assert.js"];

/// The harness file a `flags: [async]` test needs, supplied by the runner.
const ASYNC_HANDLE: &str = "doneprintHandle.js";

/// The prefix of a file this runner writes into the test262 checkout.
///
/// Those files are copies of a test placed next to the original so relative module
/// specifiers resolve (`test.path.with_file_name`). They are deleted after the run, but a
/// run killed by a timeout — or by `SIGPIPE` when its output is piped into `head` — leaves
/// them behind, and the directory scan would then pick them up as tests of their own.
/// Skipping the prefix here means a leftover can never masquerade as a test.
const RUNNER_PREFIX: &str = "__qjs_runner_";

/// The `$262` host object, per INTERPRETING.md §Test262-Defined Bindings.
///
/// Written in JS because every part of it that this engine can support is expressible in
/// JS. The parts it cannot are absent on purpose and detected by [`Test::runner_gap`], so
/// the tests that need them are reported as *runner* gaps rather than as engine failures —
/// attributing a missing host capability to the engine would be the same kind of
/// overclaim this whole exercise exists to prevent.
const HOST_OBJECT: &str = r#"
var $262 = {
  global: globalThis,
  // A **global script evaluation**, not an indirect `eval`: the two differ observably,
  // and `global-code/script-decl-lex*` assert the difference. `evalScript("let x")` has to
  // leave a global lexical binding behind, which `(0, eval)` and its per-evaluation
  // environment (§19.2.1.2) does not.
  evalScript: function (source) { return std.evalScript(source); },
  detachArrayBuffer: function (buffer) {
    // `ArrayBuffer.prototype.transfer` performs DetachArrayBuffer on its receiver as a
    // side effect, which is exactly the operation wanted here.
    //
    // Guarded, because `DetachArrayBuffer` has "Assert: IsDetachedBuffer is false" as a
    // precondition and the tests do call the host function on a buffer that is already
    // gone: `ArrayBuffer/prototype/immutable/return-immutable` runs `transferToImmutable`
    // (which detaches the source) and *then* detaches that same source. An unguarded
    // `transfer` throws "already detached" there, which reads as an engine failure for a
    // step the spec calls a no-op.
    if (!buffer.detached) buffer.transfer();
  },
  // The engine reclaims by reference counting, so this only has to break cycles and give
  // `FinalizationRegistry` its safe point. `__gc` is the engine's non-standard hook for it.
  gc: function () { __gc(); }
};
"#;

/// Where the `"use strict"` directive has to go, as `(prefix, skip)`.
///
/// Normally the directive goes in front of everything and `skip` is 0. A file that starts
/// with a **hashbang** is the exception: `#!` is only a comment at the very first two
/// characters of a source text (§Hashbang Comments), so anything inserted before it turns
/// the line into a syntax error. That is why `comments/hashbang/not-empty` failed in the
/// strict run and passed in the sloppy one — `variable name expected`, at the `!`.
///
/// Putting the directive *after* the hashbang line is the only arrangement that keeps both
/// properties: the hashbang stays first, and the directive still opens the body, where a
/// directive prologue begins. `skip` is then the length of that line, so the caller writes
/// the rest of the source itself rather than a duplicate.
///
/// The terminator may be any of the four the grammar allows — `\n`, `\r`, `\u{2028}`,
/// `\u{2029}` — which is exactly what `hashbang/line-terminator-*` measure.
fn strict_pieces(source: &str) -> (String, usize) {
    let plain = "\"use strict\";\n".to_string();
    let Some(rest) = source.strip_prefix("#!") else {
        return (plain, 0);
    };
    let end = match rest.find(['\n', '\r', '\u{2028}', '\u{2029}']) {
        Some(index) => index + 2,
        // A file that is nothing but a hashbang: keep it, then the directive.
        None => source.len(),
    };
    let mut prefix = source[..end].to_string();
    if !prefix.ends_with(['\n', '\r', '\u{2028}', '\u{2029}']) {
        prefix.push('\n');
    }
    prefix.push_str(&plain);
    (prefix, end)
}

/// How long one test may take before it is called a hang.
///
/// Generous, because a few tests legitimately do heavy work (large string builds, deep
/// recursion). Anything slower than this is a loop the engine failed to break out of.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Address-space ceiling for one test's process, in KiB.
///
/// Enforced by the shell that spawns the engine (`ulimit -v`), because the engine's own
/// `--memory-limit` is accepted and ignored. Sized to be unreachable by a legitimate
/// test and still small enough that a runaway one cannot exhaust the host.
const ADDRESS_SPACE_LIMIT_KB: usize = 512 * 1024;

/// Upper bound on the default job count.
///
/// The harness runs one process per test, so the default used to scale with the machine:
/// on a 28-core host that meant 28 concurrent engines, and a single unbounded allocation
/// in one of them was enough to take the session down. A number this small is plenty,
/// since the work is dominated by the minority of hangs, which are wall clock.
const MAX_DEFAULT_JOBS: usize = 8;

/// Marks the constructor name of the value a `negative: runtime` test threw.
///
/// test262 judges those by the thrown *value*, not by what a runner prints: run-test262.c
/// catches the exception and compares `error.constructor.name` with `negative.type`. This
/// runner only sees a child process's output, so the name has to be printed — and it
/// cannot be recovered from the printed exception, because the reference writes an object
/// the way `JS_PrintValue` does (`throw new Test262Error()` prints `{ message: "" }`, and
/// `Test262Error` appears nowhere). The wrapper that prints this line is added only for
/// `negative: runtime` tests, where the whole file is expected to throw, so the extra
/// block scope cannot be observed.
const THREW: &str = "Test262:Threw:";

/// Wrap a `negative: runtime` test so the constructor name of what it threw is reported.
///
/// The appended single line of output is the only way this runner can see the value;
/// see [`THREW`]. `var` stays script-scoped inside a `try` block, so a test that inspects
/// its own globals observes no difference — and these tests throw before they get the
/// chance. Deliberately not applied to modules (the source would stop being a module) or
/// to `raw` tests (no harness, so nothing guarantees the file is a plain script).
fn wrap_to_report_throw(source: &str) -> String {
    format!(
        "try {{\n{source}\n}} catch (thrown) {{\n\
         \x20 var name = (thrown !== null && typeof thrown === \"object\")\n\
         \x20   ? (thrown.constructor && thrown.constructor.name) || \"\"\n\
         \x20   : typeof thrown;\n\
         \x20 print(\"{THREW}\" + name);\n\
         \x20 throw thrown;\n\
         }}\n"
    )
}

/// The module a `negative: runtime` module test is run *through*, so the rejection value
/// can be reported by its constructor name.
///
/// A module cannot be wrapped in `try`/`catch` (a static `import`/`export` may not appear
/// inside a block), but it can be *imported*: a dynamic `import()` of a module whose
/// evaluation throws rejects with exactly the value that module threw. The probe is written
/// next to the test so `./` resolves, and it awaits, so a module with top-level `await`
/// settles before the marker is printed.
fn module_probe(test_file: &str) -> String {
    format!(
        "try {{\n\
         \x20 await import(\"./{test_file}\");\n\
         \x20 print(\"{THREW}none\");\n\
         }} catch (thrown) {{\n\
         \x20 var name = (thrown !== null && typeof thrown === \"object\")\n\
         \x20   ? (thrown.constructor && thrown.constructor.name) || \"\"\n\
         \x20   : typeof thrown;\n\
         \x20 print(\"{THREW}\" + name);\n\
         }}\n"
    )
}

/// How a test that was still running at the deadline is recorded.
///
/// Separate from `Fail` on purpose: a hang means the engine failed to break out of a loop
/// the spec bounds (usually an unchecked `length`), which is a different defect from a
/// wrong value — and it is the one that costs a run minutes of wall clock.
const HANG: &str = "hang (still running at the deadline)";

/// Runs test262 tests by invoking the built `qjs`.
pub struct Runner {
    /// The test262 checkout.
    root: PathBuf,
    /// The `qjs` binary under test.
    engine: PathBuf,
    /// Where prepared test sources are written.
    scratch: PathBuf,
    /// How long one test may run.
    timeout: Duration,
}

impl Runner {
    /// A runner over the checkout at `root` using `engine`.
    pub fn new(root: impl Into<PathBuf>, engine: impl Into<PathBuf>, timeout: Duration) -> Runner {
        let scratch = std::env::temp_dir().join("qjs-test262");
        let _ = std::fs::create_dir_all(&scratch);
        Runner {
            root: root.into(),
            engine: engine.into(),
            scratch,
            timeout,
        }
    }

    /// Every test file under `dir`, sorted, skipping `_FIXTURE` files.
    pub fn collect(&self, dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(path) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "js")
                    && !path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            name.contains("_FIXTURE") || name.starts_with(RUNNER_PREFIX)
                        })
                {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }

    /// Read and parse one test.
    pub fn load(&self, path: &Path) -> Option<Test> {
        let source = std::fs::read_to_string(path).ok()?;
        let name = path
            .strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        Some(Test::parse(name, path.to_path_buf(), source))
    }

    /// Run one test, at every strictness its flags call for.
    pub fn run(&self, test: &Test) -> Outcome {
        if let Some(reason) = test.known_defect() {
            return Outcome::Unsupported(reason);
        }
        if let Some(reason) = test.runner_gap() {
            return Outcome::Unsupported(reason);
        }
        if let Some(reason) = test.unsupported_reason() {
            return Outcome::Unsupported(reason);
        }
        let harness = match self.harness_for(test) {
            Ok(harness) => harness,
            Err(reason) => return Outcome::Unsupported(reason),
        };
        let is_module = test.flags.iter().any(|flag| flag == "module");
        // `onlyStrict` runs once with the directive, `noStrict` once without, and a test
        // with neither must pass *both* — that is what its absence means.
        //
        // A module has no second mode to run in (§Strict Mode of INTERPRETING.md is about
        // the *source text* mode, and module code is strict by definition), so the pair
        // would evaluate identical bytes twice. The harness prelude is a script, and it
        // runs in the mode a global script has by default.
        // A `raw` test whose file opens with a hashbang has no second mode either, for a
        // reason that is the test's own subject: `#!` is a comment only at the very start
        // of a source text, so inserting `"use strict"` anywhere keeps it a hashbang but
        // changes what the file *means* — `comments/hashbang/use-strict` exists precisely
        // to assert that the hashbang line is not a directive prologue, and it fails the
        // moment the body really is strict (its `with` becomes a `SyntaxError`). The file
        // asks to be used as-is (`raw`), so it is.
        let hashbang_raw =
            test.source.starts_with("#!") && test.flags.iter().any(|flag| flag == "raw");
        let strictness: &[bool] = if is_module || hashbang_raw {
            &[false]
        } else if test.flags.iter().any(|flag| flag == "onlyStrict") {
            &[true]
        } else if test.flags.iter().any(|flag| flag == "noStrict") {
            &[false]
        } else {
            &[false, true]
        };
        for &strict in strictness {
            let mut outcome = self.run_once(test, &harness, is_module, strict, true);
            // The wrapper that makes a runtime-negative test's thrown *value* observable is
            // a `try` block, and a block turns the source's top-level `let`/`const`/`class`
            // into block-scoped declarations. That changes exactly the tests whose subject
            // is `GlobalDeclarationInstantiation`: `let undefined;` has to raise a
            // `SyntaxError` as a *global* declaration, and inside a block it is legal
            // (`global-code/decl-lex-restricted-global`). A test that finished normally
            // under the wrapper is therefore retried with the source as written.
            if outcome != Outcome::Pass
                && !is_module
                && matches!(&test.negative, Some((phase, _)) if phase == "runtime")
            {
                outcome = self.run_once(test, &harness, is_module, strict, false);
            }
            if outcome != Outcome::Pass {
                return outcome;
            }
        }
        Outcome::Pass
    }

    /// The concatenated harness text for `test`, or the name of a missing file.
    fn harness_for(&self, test: &Test) -> Result<String, String> {
        // INTERPRETING.md §flags/async: `doneprintHandle.js` is added by the runner rather
        // than listed in the test, and it goes *after* the always-included files and
        // before the test's own `includes`.
        let async_handle: &[&str] = if test.is_async() {
            std::slice::from_ref(&ASYNC_HANDLE)
        } else {
            &[]
        };
        let mut out = String::new();
        for name in ALWAYS_INCLUDED
            .iter()
            .chain(async_handle.iter())
            .map(|name| name.to_string())
            .chain(test.includes.iter().cloned())
        {
            match std::fs::read_to_string(self.root.join("harness").join(&name)) {
                Ok(text) => {
                    out.push_str(&text);
                    out.push('\n');
                }
                Err(_) => return Err(format!("harness file missing: {name}")),
            }
        }
        Ok(out)
    }

    /// One execution of one test at one strictness, as a child process.
    fn run_once(
        &self,
        test: &Test,
        harness: &str,
        is_module: bool,
        strict: bool,
        wrap_negative: bool,
    ) -> Outcome {
        // Where the file is written decides what a relative specifier means. A module
        // resolves `./x_FIXTURE.js` against its own directory, and so does a *dynamic*
        // `import()` in a script — so both have to sit next to the test they came from.
        // Writing a script into the scratch directory instead made every `await
        // import('./module-code_FIXTURE.js')` fail with "could not load module filename",
        // 106 tests, for a reason that had nothing to do with the engine.
        //
        // Static `import` is a syntax error in a script, so `import(` is the only way a
        // script can name another module. The scan is over the *source*, before the harness
        // has been prepended, so a harness that happens to contain `import(` cannot drag a
        // test out of the scratch directory.
        let needs_real_directory = is_module || test.source.contains("import(");
        let path = if needs_real_directory {
            let file = test
                .path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "test.js".to_string());
            test.path.with_file_name(format!("{RUNNER_PREFIX}{file}"))
        } else {
            let safe = test.name.replace('/', "__");
            self.scratch.join(format!("{safe}.js"))
        };
        // A module cannot see a binding another *module* declared, so the harness cannot be
        // concatenated into a module the way it is concatenated into a script. The
        // reference's answer is `-I`: evaluate each file as a *global script* in the same
        // realm, before the main file. Global `var`/`function` declarations become
        // properties of the global object, and module code resolves free names against the
        // global scope — so `assert` and `$262` are visible, which concatenation cannot
        // achieve and which self-importing tests make impossible to fake.
        let mut prelude: Option<PathBuf> = None;
        let mut source = String::new();
        if is_module {
            // Modules are strict by definition; nothing to add.
            source.push_str(&test.source);
            let file = self
                .scratch
                .join(format!("{}__prelude.js", test.name.replace('/', "__")));
            let text = format!("{HOST_OBJECT}{harness}");
            if let Err(error) = std::fs::write(&file, text) {
                return Outcome::Unsupported(format!("cannot write harness prelude: {error}"));
            }
            prelude = Some(file);
        } else {
            // §Strict Mode of INTERPRETING.md: to run a test strict, the directive "must
            // be inserted as the initial character sequence of the file ... This must
            // precede any additional text modifications."
            //
            // That means it comes *before* the harness, and the harness runs strict too.
            // Putting it after the harness — which is what this runner used to do — makes
            // it a no-op: a directive prologue only exists at the start of a source text,
            // so `"use strict"` in the middle is just an expression statement and every
            // `onlyStrict` test was silently running in sloppy mode. The harness is
            // written to work either way, so hoisting the directive costs nothing.
            let raw = test.flags.iter().any(|flag| flag == "raw");
            // `skip` is non-zero only for a hashbang in a `raw` test, and only a `raw` test
            // can have one: a harness written in front would already have destroyed it.
            let mut skip = 0;
            if strict {
                let (prefix, consumed) = strict_pieces(&test.source);
                source.push_str(&prefix);
                skip = consumed;
            }
            // A `raw` test gets no harness at all.
            if !raw {
                source.push_str(HOST_OBJECT);
                source.push_str(harness);
            }
            // A `negative: runtime` test is judged on *what it threw*, which a child
            // process can only report by printing. See [`THREW`]. A `raw` test gets no
            // harness and therefore no `print`, so there is nothing to report with.
            let reports_throw = wrap_negative
                && matches!(&test.negative, Some((phase, _)) if phase == "runtime")
                && !test.flags.iter().any(|flag| flag == "raw");
            if reports_throw {
                source.push_str(&wrap_to_report_throw(&test.source));
            } else {
                source.push_str(&test.source[skip..]);
            }
        }
        if let Err(error) = std::fs::write(&path, source) {
            return Outcome::Unsupported(format!("cannot write test source: {error}"));
        }

        // A `negative: runtime` module is run *through* a probe rather than directly: see
        // `module_probe`. The marker it prints is how `judge` sees the constructor name of
        // the value the module's evaluation rejected with, which no printed exception can
        // carry (`throw new Test262Error("x")` prints `{ message: "x" }`, on both engines).
        let mut probe: Option<PathBuf> = None;
        let mut entry = path.clone();
        if is_module && matches!(&test.negative, Some((phase, _)) if phase == "runtime") {
            let file = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let probe_path = path.with_file_name(format!("{RUNNER_PREFIX}probe_{file}"));
            if let Err(error) = std::fs::write(&probe_path, module_probe(&file)) {
                return Outcome::Unsupported(format!("cannot write probe module: {error}"));
            }
            entry = probe_path.clone();
            probe = Some(probe_path);
        }

        let mut command = Command::new("sh");
        // Each test gets a hard address-space limit. Without it a single test that
        // allocates in a loop takes the whole machine down: test262 has tests that build
        // huge arrays on purpose. Measured consequence: running the suite with the default
        // job count logged the user out of the machine.
        //
        // `qjs` is not asked to enforce this itself. It now refuses `--memory-limit`
        // outright rather than accepting a limit it does not honour, and this harness has
        // no business depending on a limit the engine cannot deliver. `ulimit` in the
        // child shell holds regardless of what the engine implements.
        command
            .arg("-c")
            .arg(format!(
                "ulimit -v {} 2>/dev/null || true; exec \"$0\" \"$@\"",
                ADDRESS_SPACE_LIMIT_KB
            ))
            .arg(&self.engine)
            // `$262.evalScript` needs a real global-script evaluation, which the host
            // `std` module provides (`std.evalScript`). See `HOST_OBJECT`.
            .arg("--std");
        // `Intl` / `Temporal` are behind a *runtime* flag as well as a compile-time feature, so
        // a runner measuring them has to pass it. Opt-in through the environment rather than
        // always on: the default suite (`built-ins`, `language`) must keep measuring the same
        // binary the default build produces, and `typeof Intl === "undefined"` is part of what
        // it measures.
        if std::env::var_os("QJS_EXPERIMENTAL").is_some() {
            command.arg("--experimental");
        }
        if is_module {
            command.arg("-m");
        }
        if let Some(prelude) = &prelude {
            command.arg("-I").arg(prelude);
        }
        // A stray rejection is a *host* report, not a thrown exception: INTERPRETING.md
        // judges a non-async test by whether the code completed, and the canonical runner
        // (`d8`) does not report unhandled rejections at all. The engine's exit status
        // would otherwise fold that policy into the score — and would do so *worse* the
        // more faithful the `Promise` implementation gets, because a correct
        // `IfAbruptRejectPromise` really does leave a rejection nobody listens to.
        //
        // The CLI keeps the reference's default; only the ruler turns it off.
        command.arg("--no-unhandled-rejection");
        // The test was written under a prefixed name so it would sit next to its fixtures, so
        // a test that imports *itself* would otherwise load a second module record from the
        // original path — two sets of bindings, and a live-binding check through a
        // self-import would read the copy that never changed
        // (`dynamic-import/imported-self-update`). Registering the original path as an alias
        // makes self-import land on this very module.
        if needs_real_directory {
            let canonical = test.path.to_string_lossy().to_string();
            command.arg("--module-name").arg(canonical);
        }
        command
            .arg(&entry)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let result = run_with_timeout(command, self.timeout);
        // Whatever was written into the test262 checkout has to go: the directory is
        // scanned for tests on the next run, so a leftover is picked up as a test of its
        // own and re-prefixed (`__qjs_runner___qjs_runner_…`). That is not hypothetical —
        // it produced a whole failure signature reading "could not load module filename
        // 'true'" before the condition below matched the write condition.
        if needs_real_directory {
            let _ = std::fs::remove_file(&path);
        }
        if let Some(probe) = &probe {
            let _ = std::fs::remove_file(probe);
        }
        if let Some(prelude) = &prelude {
            let _ = std::fs::remove_file(prelude);
        }
        match result {
            RunResult::Timeout => Outcome::Fail(HANG.to_string()),
            RunResult::SpawnError(error) => {
                Outcome::Unsupported(format!("cannot spawn engine: {error}"))
            }
            RunResult::Done {
                code,
                stdout,
                stderr,
            } => judge(test, code, &stdout, &stderr, is_module),
        }
    }
}

/// What a child process did.
enum RunResult {
    /// It finished.
    Done {
        code: i32,
        stdout: String,
        stderr: String,
    },
    /// It was still running at the deadline and was killed.
    Timeout,
    /// It could not be started.
    SpawnError(String),
}

/// Run `command`, killing it if it outlives `limit`.
///
/// `std` has no `wait_timeout`, so this polls `try_wait`. A 5ms poll is far below the
/// per-test cost and keeps the timeout honest without a thread per test.
fn run_with_timeout(mut command: Command, limit: Duration) -> RunResult {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return RunResult::SpawnError(error.to_string()),
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stdout);
                }
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
                }
                return RunResult::Done {
                    code: status.code().unwrap_or(-1),
                    stdout,
                    stderr,
                };
            }
            Ok(None) => {
                if started.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return RunResult::Timeout;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return RunResult::SpawnError(error.to_string()),
        }
    }
}

/// Decide a test's outcome from how the child finished.
///
/// The three `negative` phases are different observations: `parse` is "it refused to
/// compile", `resolution` is "the module graph could not be linked", `runtime` is "it
/// threw while running". This engine reports a compile error with a non-zero exit code and
/// a message containing the constructor name, so the phase is inferred from that.
fn judge(test: &Test, code: i32, stdout: &str, stderr: &str, is_module: bool) -> Outcome {
    let _ = is_module;
    // A positive test that needs a syntax proposal, and that our parser rejected, is
    // *unsupported* rather than failing — the distinction `unimplemented_syntax` explains.
    // A `SyntaxError` is the shape a missing grammar rule takes, and it is the only shape
    // accepted here: a test that parses and then throws stays a failure, so this cannot
    // quietly absorb a real bug.
    if let Some(proposal) = test.unimplemented_syntax()
        && code != 0
        && format!("{stderr}\n{stdout}")
            .lines()
            .any(|line| line.trim_start().starts_with("SyntaxError:"))
    {
        return Outcome::Unsupported(format!("feature:{proposal}"));
    }
    // The same verdict for an async test, which reports its trouble through `$DONE`
    // instead of an exit status: `import-source.js` (static `import source x from "m"`)
    // parses the outer module fine and rejects inside a dynamically imported one, so the
    // process exits 0 with no `SyntaxError:` line for the branch above to find. The
    // reference implementation rejects that syntax too — this is a gap in the *proposal*,
    // not something this engine could pass without implementing it.
    if test.is_async()
        && let Some(proposal) = test.unimplemented_syntax()
        && (!stdout.contains("Test262:AsyncTestComplete") || code != 0)
    {
        return Outcome::Unsupported(format!("feature:{proposal}"));
    }
    // An `async` test passes only if the run *said so*: INTERPRETING.md requires judging
    // on `$DONE`, not on the exit status. A test that never calls `$DONE` (because an
    // assertion threw, or a promise never settled) is a failure, and stderr alone would
    // miss the second case entirely — the process exits 0 having done nothing.
    if test.is_async() {
        const COMPLETE: &str = "Test262:AsyncTestComplete";
        const FAILURE: &str = "Test262:AsyncTestFailure";
        if let Some(line) = stdout.lines().find(|line| line.contains(FAILURE)) {
            return Outcome::Fail(line.trim().to_string());
        }
        if stdout.lines().any(|line| line.contains(COMPLETE)) {
            return Outcome::Pass;
        }
        let detail = stderr
            .lines()
            .chain(stdout.lines())
            .find(|line| !line.trim().is_empty())
            .unwrap_or("<no output>");
        return Outcome::Fail(format!("$DONE was never called: {}", detail.trim()));
    }
    match &test.negative {
        None => {
            if code == 0 {
                Outcome::Pass
            } else {
                let detail = stderr
                    .lines()
                    .chain(stdout.lines())
                    .next()
                    .unwrap_or("<no output>")
                    .to_string();
                Outcome::Fail(detail)
            }
        }
        Some((phase, kind)) => {
            let all = format!("{stderr}\n{stdout}");
            // The marker is consulted before the exit status, because a module negative is
            // run through a probe that *catches* the rejection — so the process exits 0 by
            // construction while still having seen the value. `Test262:Threw:none` means the
            // probe's `import()` resolved, i.e. the module did not throw at all.
            if all.contains(&format!("{THREW}{kind}")) {
                return Outcome::Pass;
            }
            if all.contains(&format!("{THREW}none")) {
                return Outcome::Fail(format!(
                    "expected a {phase}-time {kind}, but the module finished normally"
                ));
            }
            if code == 0 {
                return Outcome::Fail(format!(
                    "expected a {phase}-time {kind}, but it finished normally"
                ));
            }
            // The printed exception is what the reference writes, which for a test-defined
            // error names nothing (`{ message: "" }`). `negative: runtime` is defined on the
            // thrown *value*, so the wrapper's marker is consulted first.
            if all.contains(kind.as_str()) {
                Outcome::Pass
            } else {
                let detail = all
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("<no output>")
                    .to_string();
                Outcome::Fail(format!("expected a {phase}-time {kind}, got: {detail}"))
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut root = PathBuf::from("/tmp/tc39-test262");
    let mut dir: Option<String> = None;
    let mut show_failures = 15usize;
    let mut timeout = TIMEOUT;
    let mut engine_path: Option<PathBuf> = None;
    let mut outcomes_path: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = PathBuf::from(args.next().expect("--root needs a path")),
            "--dir" => dir = Some(args.next().expect("--dir needs a path")),
            "--engine" => {
                engine_path = Some(PathBuf::from(args.next().expect("--engine needs a path")))
            }
            "--timeout" => {
                let secs: f64 = args.next().and_then(|n| n.parse().ok()).unwrap_or(10.0);
                timeout = Duration::from_secs_f64(secs);
            }
            "--show-failures" => {
                show_failures = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(show_failures);
            }
            // One line per test, sorted by name: the machine-readable form of the run.
            // A summary alone cannot answer "did this change break anything", because
            // two runs can pass the same number of tests with different test names, and
            // the aggregate hides exactly the swap that matters.
            "--outcomes" => {
                outcomes_path = Some(PathBuf::from(args.next().expect("--outcomes needs a path")))
            }
            other => {
                eprintln!("unknown option: {other}");
                std::process::exit(2);
            }
        }
    }
    let engine = engine_path.unwrap_or_else(|| PathBuf::from("target/release/qjs"));
    if !root.join("harness").is_dir() {
        eprintln!("no test262 checkout at {root:?} (--root)");
        std::process::exit(2);
    }
    if !engine.is_file() {
        eprintln!("no engine at {engine:?} (--engine)");
        std::process::exit(2);
    }
    let search = root.join(dir.unwrap_or_else(|| "test/built-ins".to_string()));
    let runner = Runner::new(&root, &engine, timeout);
    let files = runner.collect(&search);
    if files.is_empty() {
        eprintln!("no tests under {search:?}");
        std::process::exit(2);
    }

    // Tests are independent and a fresh process each, so they parallelise trivially. The
    // work is dominated by a minority of hangs, which are wall clock, not CPU — threads
    // overlap them rather than waiting on them one at a time.
    let jobs: usize = std::env::var("TEST262_JOBS")
        .ok()
        .and_then(|n| n.parse().ok())
        .or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .map(|n| n.get().min(MAX_DEFAULT_JOBS))
        })
        .unwrap_or(4);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut pass = 0usize;
    let mut failures: Vec<(String, String)> = Vec::new();
    let mut hangs = 0usize;
    let mut unsupported: BTreeMap<String, usize> = BTreeMap::new();
    let total = files.len();
    let progress = std::env::var_os("TEST262_PROGRESS").is_some();
    // A per-test record is only worth its allocations when someone asked for it.
    let record = outcomes_path.is_some();
    let mut batches = Vec::new();
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 0..jobs {
            handles.push(scope.spawn(|| {
                let mut local_pass = 0usize;
                let mut local_failures: Vec<(String, String)> = Vec::new();
                let mut local_hangs = 0usize;
                let mut local_unsupported: BTreeMap<String, usize> = BTreeMap::new();
                let mut local_outcomes: Vec<(String, Outcome)> = Vec::new();
                loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(path) = files.get(index) else {
                        break;
                    };
                    if progress && index.is_multiple_of(500) {
                        eprintln!("[{index}/{total}] {}", path.display());
                    }
                    let Some(test) = runner.load(path) else {
                        continue;
                    };
                    let outcome = runner.run(&test);
                    if record {
                        local_outcomes.push((test.name.clone(), outcome.clone()));
                    }
                    match outcome {
                        Outcome::Pass => local_pass += 1,
                        Outcome::Fail(detail) => {
                            if detail == HANG {
                                local_hangs += 1;
                            }
                            local_failures.push((test.name.clone(), detail));
                        }
                        Outcome::Unsupported(reason) => {
                            *local_unsupported.entry(reason).or_default() += 1;
                        }
                    }
                }
                (
                    local_pass,
                    local_failures,
                    local_hangs,
                    local_unsupported,
                    local_outcomes,
                )
            }));
        }
        for handle in handles {
            batches.push(handle.join().expect("test worker panicked"));
        }
    });
    let mut outcomes_all: Vec<(String, Outcome)> = Vec::new();
    for (local_pass, mut local_failures, local_hangs, local_unsupported, local_outcomes) in batches
    {
        pass += local_pass;
        hangs += local_hangs;
        failures.append(&mut local_failures);
        outcomes_all.extend(local_outcomes);
        for (reason, count) in local_unsupported {
            *unsupported.entry(reason).or_default() += count;
        }
    }
    failures.sort();
    outcomes_all.sort_by(|left, right| left.0.cmp(&right.0));
    if let Some(path) = outcomes_path.as_ref() {
        // Tab separated and sorted by test name, so two runs diff as sets and nothing
        // here depends on the order the workers happened to finish in.
        let mut file = match std::fs::File::create(path) {
            Ok(file) => std::io::BufWriter::new(file),
            Err(error) => {
                eprintln!("cannot write outcomes to {path:?}: {error}");
                std::process::exit(2);
            }
        };
        for (name, outcome) in &outcomes_all {
            let line = match outcome {
                Outcome::Pass => format!("PASS\t{name}"),
                Outcome::Fail(_) => format!("FAIL\t{name}"),
                Outcome::Unsupported(reason) => format!("SKIP\t{name}\t{reason}"),
            };
            let _ = writeln!(file, "{line}");
        }
    }
    let unsupported_total: usize = unsupported.values().sum();
    let runnable = pass + failures.len();
    println!("== test262 {}", search.display());
    println!(
        "{pass}/{runnable} runnable pass ({:.1}%), {} fail, {unsupported_total} unsupported of {total} total",
        percent(pass, runnable),
        failures.len(),
    );
    if hangs > 0 {
        println!(
            "  of the failures, {hangs} are hangs (the engine never terminated), {} are wrong answers",
            failures.len() - hangs
        );
    }
    if !unsupported.is_empty() {
        println!("\n-- unsupported, by reason:");
        for (reason, count) in &unsupported {
            println!("  {count:6}  {reason}");
        }
    }
    if std::env::var_os("TEST262_GROUP").is_some() {
        let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for (name, _) in &failures {
            groups.entry(group_of(name)).or_default().0 += 1;
        }
        for (name, _) in files
            .iter()
            .filter_map(|path| runner.load(path))
            .map(|t| (t.name, ()))
        {
            groups.entry(group_of(&name)).or_default().1 += 1;
        }
        let mut rows: Vec<(String, usize, usize)> = groups
            .into_iter()
            .map(|(group, (failed, total))| (group, failed, total))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        // The denominator is every test in the area, unsupported included, so the ratio
        // reads as "how much of this area is broken" rather than flattering it.
        println!("\n-- failures by built-in (worst first):");
        for (group, failed, total) in rows.iter().take(40) {
            if *failed == 0 {
                continue;
            }
            println!("  {failed:6} of {total:<6} failing  {group}");
        }
    }
    if std::env::var_os("TEST262_SIGNATURES").is_some() {
        let mut signatures: BTreeMap<String, usize> = BTreeMap::new();
        for (_, detail) in &failures {
            *signatures.entry(signature(detail)).or_default() += 1;
        }
        let mut rows: Vec<(String, usize)> = signatures.into_iter().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        println!("\n-- most common failure shapes:");
        // One example per shape: a count says how much a shape is worth, an example says
        // what to look at. Without it "245 Expected SameValue(" is a number nobody can act
        // on, and finding an instance means re-running the suite for minutes.
        let mut example: BTreeMap<String, &str> = BTreeMap::new();
        for (name, detail) in &failures {
            example.entry(signature(detail)).or_insert(name.as_str());
        }
        for (shape, count) in rows.iter().take(30) {
            println!("  {count:6}  {shape}");
            if let Some(name) = example.get(shape) {
                println!("            e.g. {name}");
            }
        }
    }
    if !failures.is_empty() {
        println!(
            "\n-- first {} of {} failures:",
            show_failures.min(failures.len()),
            failures.len()
        );
        for (name, detail) in failures.iter().take(show_failures) {
            println!("  {name}\n      {detail}");
        }
    }
    let _ = std::io::stderr().flush();
    std::process::exit(if failures.is_empty() { 0 } else { 1 });
}

/// Which built-in a test belongs to: `test/built-ins/Array/prototype/map/x.js` -> `Array`.
///
/// The point of grouping is to turn "10338 failures" into a map of what is broken, so the
/// next milestone can be chosen from evidence rather than from a checklist.
fn group_of(name: &str) -> String {
    let parts: Vec<&str> = name.split('/').collect();
    match parts.iter().position(|part| *part == "built-ins") {
        Some(index) => parts
            .get(index + 1)
            .map(|part| part.to_string())
            .unwrap_or_else(|| "<root>".to_string()),
        None => parts
            .get(1)
            .map(|part| part.to_string())
            .unwrap_or_else(|| "<root>".to_string()),
    }
}

/// The shape of a failure, with the specific values elided.
///
/// `Expected SameValue(«false», «true»)` and `Expected SameValue(«1», «2»)` are the same
/// defect; grouping by the message without its payload is what makes a histogram useful.
fn signature(detail: &str) -> String {
    let head = detail.lines().next().unwrap_or("").trim();
    let head = match head.find('«') {
        Some(index) => &head[..index],
        None => head,
    };
    let head = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if head.chars().count() > 90 {
        format!("{}…", head.chars().take(90).collect::<String>())
    } else {
        head
    }
}

fn percent(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        100.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both spellings of a YAML sequence, which is one fact in two notations.
    ///
    /// The block form was unparsed for as long as this runner existed, and it is not
    /// self-announcing: a `flags:` key with its items on the following lines reads as an
    /// empty list, so the flag simply does not apply. 360 files under `test/staging` use
    /// it, and the 26 `with`-statement tests among them were reported as engine failures
    /// (`SyntaxError: invalid keyword: with`) when they were a runner gap. The numbers in
    /// the comment on [`sequence`] came from a `grep` over the pinned checkout.
    #[test]
    fn metadata_sequences_are_read_in_both_spellings() {
        let flow = Test::parse(
            "t".into(),
            PathBuf::from("t.js"),
            "/*---\nflags: [noStrict, async]\nfeatures: [Symbol]\n---*/\n".into(),
        );
        assert_eq!(flow.flags, ["noStrict", "async"]);
        assert_eq!(flow.features, ["Symbol"]);

        let block = Test::parse(
            "t".into(),
            PathBuf::from("t.js"),
            "/*---\nflags:\n  - noStrict\n  - async\nfeatures:\n  - Symbol\n---*/\n".into(),
        );
        assert_eq!(block.flags, ["noStrict", "async"]);
        assert_eq!(block.features, ["Symbol"]);

        // An *empty* block sequence ends at the next key, and a key whose value is a
        // scalar is not a sequence at all — so `description: |` and everything under it
        // must not be swallowed as items.
        let empty = Test::parse(
            "t".into(),
            PathBuf::from("t.js"),
            "/*---\nflags:\ndescription: |\n  - not a flag\n---*/\n".into(),
        );
        assert!(empty.flags.is_empty());

        // A key with a scalar value keeps working.
        let single = Test::parse(
            "t".into(),
            PathBuf::from("t.js"),
            "/*---\nfeatures: Symbol\n---*/\n".into(),
        );
        assert_eq!(single.features, ["Symbol"]);
    }
}
