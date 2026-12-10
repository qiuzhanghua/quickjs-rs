//! `--experimental`, against the reference.
//!
//! The option was parsed, advertised in `--help`, and stored for the whole life of the CLI
//! while nothing read it — so `qjs --experimental -e 'typeof Intl'` and `qjs -e 'typeof
//! Intl'` printed the same thing, and the flag was a silent no-op. Same story as `-T` before
//! v0.17.45 and `--no-unhandled-rejection` before v0.17.47.
//!
//! Phase 0 of `docs/m14-plan.md` wires the flag through `Context::set_experimental`. There is
//! nothing to install yet (the `Intl`/`Temporal` namespaces land in phase A), so what these
//! tests can assert today is the part that does not depend on them:
//!
//! * the flag is *accepted* and does not change what a script sees when the features are off;
//! * it agrees with the reference on **`--help` text**, which is asserted byte-identical
//!   elsewhere and must not drift because of this;
//! * `Intl` and `Temporal` stay `undefined`, which is also what the reference prints without
//!   the flag.
//!
//! A build **with** `--features intl`/`temporal` is a different answer, and there the
//! assertions below still hold in phase 0: `Context::set_experimental` records the flag but
//! the realm has no namespace to install, so `typeof Intl` remains `undefined`. That is the
//! honest answer — the same one a reference build with `CONFIG_TEMPORAL_INTL=n` gives — and
//! it is what keeps this file from having to be rewritten when phase A lands.

use std::path::PathBuf;
use std::process::{Command, Output};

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

fn run_with(flags: &[&str], script: &str) -> Output {
    Command::new(qjs())
        .args(flags)
        .arg("-e")
        .arg(script)
        .output()
        .expect("run qjs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string()
}

/// The namespaces a script can see, with and without the flag.
///
/// `unknown` is a third answer on purpose: if the value is neither `object` nor `undefined`
/// (say `function`, from a half-installed namespace) the test should say so rather than
/// quietly matching one of the two.
fn namespaces(flags: &[&str]) -> (String, String) {
    let output = run_with(flags, "print(typeof Intl, typeof Temporal)");
    assert!(
        output.status.success(),
        "qjs {flags:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = stdout(&output);
    let mut parts = text.split_whitespace();
    let intl = parts.next().unwrap_or("<none>").to_string();
    let temporal = parts.next().unwrap_or("<none>").to_string();
    (intl, temporal)
}

#[test]
fn the_flag_is_accepted() {
    // The whole point: before the wiring, this still succeeded — the flag was parsed — so a
    // passing test here is only meaningful together with the ones below. Kept anyway because
    // "does the option exist at all" is the first thing that breaks when argument parsing is
    // touched.
    let output = run_with(&["--experimental"], "print(1)");
    assert!(output.status.success());
    assert_eq!(stdout(&output), "1");
}

#[test]
fn help_text_mentions_the_flag() {
    // `--help` is asserted byte-identical to the reference in `conformance.rs`; this is the
    // narrower claim that the line is still there at all, so a failure points at the flag
    // rather than at a 40-line diff.
    let output = Command::new(qjs())
        .arg("--help")
        .output()
        .expect("run qjs --help");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.lines()
            .any(|line| line.contains("--experimental") && line.contains("Intl")),
        "--help lost its --experimental line:\n{text}"
    );
}

#[test]
fn namespaces_stay_undefined_without_the_flag() {
    let (intl, temporal) = namespaces(&[]);
    assert_eq!(intl, "undefined", "Intl must be hidden by default");
    assert_eq!(temporal, "undefined", "Temporal must be hidden by default");
}

/// The flip this file was written to wait for.
///
/// Phase 0's version of this test asserted both namespaces stayed `undefined` under
/// `--experimental`, with a comment saying the assertion would invert when phase A landed.
/// Phase A is in, so `Intl` is now an object — but only when the `intl` cargo feature is
/// compiled in, which is the default for this test binary. `Temporal` is still absent
/// (M13), so it keeps the old expectation and will flip in the same way later.
#[test]
fn the_flag_switches_on_what_is_implemented() {
    let (intl, temporal) = namespaces(&["--experimental"]);
    if cfg!(feature = "intl") {
        assert_eq!(intl, "object", "phase A installs Intl under the flag");
    } else {
        assert_eq!(intl, "undefined", "built without the intl feature");
    }
    assert_eq!(temporal, "undefined", "Temporal waits for M13");
}

#[test]
fn matches_the_reference_without_the_flag() {
    let Some(oracle) = oracle() else {
        eprintln!("skipping: no oracle build at oracle/quickjs-master/qjs");
        return;
    };
    let output = Command::new(&oracle)
        .arg("-e")
        .arg("print(typeof Intl, typeof Temporal)")
        .output()
        .expect("run oracle");
    let expected = stdout(&output);
    let (intl, temporal) = namespaces(&[]);
    assert_eq!(format!("{intl} {temporal}"), expected);
}

#[test]
fn the_flag_does_not_change_a_scripts_behaviour() {
    // A script that touches neither namespace must be unaffected: `--experimental` is a
    // capability switch, not a mode. This is what would catch the flag accidentally being
    // wired to something broader (strict mode, module mode, a different realm).
    let script = r"
        let log = [];
        log.push(typeof Object, typeof Array, typeof JSON, typeof Promise);
        class A { #x = 1; get x() { return this.#x; } }
        log.push(new A().x);
        log.push([3, 1, 2].sort((a, b) => a - b).join(''));
        log.push(String(0.1 + 0.2));
        print(log.join('|'));
    ";
    let plain = run_with(&[], script);
    let experimental = run_with(&["--experimental"], script);
    assert_eq!(stdout(&plain), stdout(&experimental));
    assert_eq!(plain.status.code(), experimental.status.code());
}

#[test]
fn the_flag_is_idempotent() {
    // Passing it twice must not install anything twice or change the answer — an option that
    // is a `bool` rather than a counter behaves that way by construction, and this is the
    // test that says so.
    // Same answer as a single flag: repeating it must not double-install or change the
    // namespace's identity. `Temporal` is still `undefined` because M13 has not landed.
    let (intl, temporal) = namespaces(&["--experimental", "--experimental"]);
    let once = namespaces(&["--experimental"]);
    assert_eq!(intl, once.0, "repeating the flag is idempotent");
    assert_eq!(temporal, once.1);
    assert_eq!(temporal, "undefined", "Temporal waits for M13");
}

#[test]
fn short_and_long_spellings_agree_if_both_exist() {
    // The reference has no short form for this one, so the assertion is that the long form
    // is the only spelling that is *not* rejected as an unknown option. If a short form is
    // ever added, this test should be the one that changes.
    let output = run_with(&["-x"], "print(1)");
    assert!(
        !output.status.success(),
        "-x must not be silently accepted as --experimental"
    );
}
