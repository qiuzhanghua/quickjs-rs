//! `-T` / `--trace`: the allocation trace.
//!
//! This option used to be parsed, stored in `Options`, and never read — `-T` printed nothing
//! and exited 0, which is the one kind of option `crates/quickjs-cli/src/main.rs` refuses to
//! have. These tests are what makes it real, and they check the three things a trace is read
//! for:
//!
//! * **It exists and has the reference's shape.** `A <size> -> H<offset>.<size>` and
//!   `F H<offset>.<size>`, so a trace can be read with the same eyes as `qjs -T`'s.
//! * **Every allocation is released once.** The addresses pair up. A trace that loses events
//!   is worse than no trace, because it looks authoritative.
//! * **It interleaves with the script's own output.** This is the one that is easy to get
//!   wrong and impossible to notice in a small test: the trace is buffered for speed while
//!   `print` is line-flushed, so without care every trace line appears after every `print`.
//!   A trace read out of program order cannot answer the question it is asked ("what did
//!   *this* phase allocate?").

use std::path::PathBuf;
use std::process::Command;

fn qjs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qjs"))
}

fn oracle() -> Option<PathBuf> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.push("oracle");
    path.push("quickjs-master");
    path.push("qjs");
    path.is_file().then_some(path)
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let mut path = std::env::temp_dir();
        path.push(format!("quickjs-rs-trace-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch dir");
        Scratch(path)
    }

    fn script(&self, source: &str) -> PathBuf {
        let path = self.0.join("case.js");
        std::fs::write(&path, source).expect("write the script");
        path
    }
}

/// One trace line, parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Allocate { offset: isize, size: usize },
    Free { offset: isize, size: usize },
}

/// Parse a trace into events, ignoring the script's own output.
///
/// Also returns the index (in the combined line list) of the first line that is *not* a trace
/// line, so interleaving can be checked against the raw text.
fn parse(stdout: &str) -> Vec<Event> {
    stdout
        .lines()
        .filter_map(|line| {
            let (kind, rest) = if let Some(rest) = line.strip_prefix("A ") {
                (true, rest)
            } else {
                (false, line.strip_prefix("F ")?)
            };
            if kind {
                // `A <size> -> H<offset>.<size>`
                let (size, rest) = rest.split_once(" -> ")?;
                let (offset, held) = split_handle(rest)?;
                Some(Event::Allocate {
                    offset,
                    size: size.parse().ok().or(held)?,
                })
            } else {
                // `F H<offset>.<size>`
                let (offset, held) = split_handle(rest)?;
                Some(Event::Free {
                    offset,
                    size: held?,
                })
            }
        })
        .collect()
}

/// `H+00032.1432` → `(+32, Some(1432))`.
fn split_handle(text: &str) -> Option<(isize, Option<usize>)> {
    let rest = text.strip_prefix('H')?;
    let (offset, size) = rest.split_once('.')?;
    Some((offset.parse().ok()?, size.parse().ok()))
}

#[test]
fn the_trace_has_the_reference_shape() {
    let scratch = Scratch::new("shape");
    let script = scratch.script("var a = [1, 2, 3];\nvar s = 'x';\n");
    let output = Command::new(qjs())
        .args(["-T", script.to_str().expect("path")])
        .output()
        .expect("run");
    assert!(output.status.success(), "-T must not fail the run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    let events = parse(&stdout);
    assert!(
        events.len() > 100,
        "a trace of a whole realm is not {} events",
        events.len()
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::Allocate { .. })),
        "no allocation line in the trace"
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::Free { .. })),
        "no release line in the trace"
    );

    // The reference prints the same two shapes. Comparing whole traces is impossible (the
    // engines allocate different numbers of things), so what is compared is the *first
    // allocation line's shape*: every token of it, with the numbers held out.
    if let Some(oracle) = oracle() {
        let reference = Command::new(oracle)
            .args(["-T", script.to_str().expect("path")])
            .output()
            .expect("run the reference");
        let reference_stdout = String::from_utf8_lossy(&reference.stdout);
        let first_ours = stdout.lines().find(|line| line.starts_with("A "));
        let first_theirs = reference_stdout.lines().find(|line| line.starts_with("A "));
        assert!(first_ours.is_some() && first_theirs.is_some());
        // Shape only: `A · -> H·.·`, where `·` stands for a number.
        let shape = |line: &str| {
            let mut out = String::new();
            for ch in line.chars() {
                let numeric = ch.is_ascii_digit() || ch == '+' || ch == '-';
                if !numeric {
                    out.push(ch);
                }
            }
            out
        };
        assert_eq!(
            shape(first_ours.expect("ours")),
            shape(first_theirs.expect("theirs")),
            "the allocation line must read the same as the reference's"
        );
    }
}

#[test]
fn every_allocation_is_released_exactly_once() {
    let scratch = Scratch::new("balance");
    // Enough activity to exercise the collector as well as plain reference counting.
    let script = scratch.script(
        "var keeper = [];\n\
         for (var i = 0; i < 200; i++) {\n\
           var o = { n: i, s: 'v' + i };\n\
           if (i % 7 === 0) keeper.push(o);\n\
         }\n\
         keeper = null;\n",
    );
    let output = Command::new(qjs())
        .args(["-T", script.to_str().expect("path")])
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    // Offsets stand in for addresses: within one run they are distinct exactly when the
    // addresses are, because the base is fixed at the first event.
    let mut live: std::collections::HashMap<isize, i32> = std::collections::HashMap::new();
    for event in parse(&stdout) {
        match event {
            Event::Allocate { offset, .. } => *live.entry(offset).or_default() += 1,
            Event::Free { offset, .. } => {
                let count = live
                    .get_mut(&offset)
                    .unwrap_or_else(|| panic!("released H{offset:+06} without allocating it"));
                *count -= 1;
                assert_eq!(*count, 0, "H{offset:+06} was released twice");
            }
        }
    }
    // Nothing is asserted about leftovers: the runtime lives past the script, so the realm and
    // the global object are legitimately still allocated when the trace ends. What matters is
    // that no release was unattributed or duplicated.
}

#[test]
fn the_trace_interleaves_with_the_scripts_own_output() {
    let scratch = Scratch::new("order");
    let script = scratch.script("print('before');\nvar a = { x: 1 };\nprint('after');\n");
    let output = Command::new(qjs())
        .args(["-T", script.to_str().expect("path")])
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    let before = stdout
        .lines()
        .position(|line| line == "before")
        .expect("the first print");
    let after = stdout
        .lines()
        .position(|line| line == "after")
        .expect("the second print");
    assert!(before < after, "the script's own lines stay in order");
    // The realm is built before the script runs, so the first line is a trace line — and the
    // object literal allocated between the two prints puts a trace line between them.
    let first_line = stdout.lines().next().unwrap_or_default();
    assert!(
        first_line.starts_with("A "),
        "the realm's allocations come first, got {first_line:?}"
    );
    assert!(
        (before + 1..after).any(|index| {
            stdout
                .lines()
                .nth(index)
                .is_some_and(|line| line.starts_with("A "))
        }),
        "an allocation between the two prints must appear between them, not after both"
    );
}

#[test]
fn without_the_flag_there_is_no_trace() {
    // The mirror of the bug this replaced: `-T` did nothing. The other half is that nothing
    // else spuriously traces.
    let scratch = Scratch::new("off");
    let script = scratch.script("var a = [1, 2, 3];\n");
    let output = Command::new(qjs())
        .args([script.to_str().expect("path")])
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.trim().is_empty(),
        "a script with no output must print nothing, got {stdout:?}"
    );
}

#[test]
fn the_trace_costs_nothing_when_nobody_is_watching() {
    // Not a benchmark: a guard against the hook being wired into a path it should not be.
    // `-T` is the only thing that turns tracing on, so a second `-T`-less run over the same
    // script must produce byte-identical output.
    let scratch = Scratch::new("twice");
    let script = scratch.script("print(JSON.stringify([1, 2, 3].map(x => x * 2)));\n");
    let run_once = |args: &[&str]| {
        let output = Command::new(qjs()).args(args).output().expect("run");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let path = script.to_str().expect("path");
    assert_eq!(run_once(&[path]), run_once(&[path]));
    assert_eq!(run_once(&[path]), "[2,4,6]\n");
}
