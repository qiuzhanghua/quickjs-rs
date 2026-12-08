//! `--dump-bytecode`: the CLI's half of NFR-9's debug surface.
//!
//! The reference `qjs` has no such switch — it dumps bytecode from a `qjsc` built with
//! `-DDUMP_BYTECODE=1` — so this is not a conformance feature and its absence from `--help`
//! is deliberate (see `docs/compatibility.md`). What it *is* is the tool the last three
//! releases kept reaching for: `crates/quickjs-compile/tests/disasm_diff.rs` compares our
//! dump against the reference compiler's, and a dump that is only reachable from a Rust test
//! is a dump nobody debugging a script can use. (The handoff records an example-dump tool
//! being written and deleted twice for exactly this reason.)
//!
//! These tests check the four things that can be wrong here:
//!
//! * it prints the bytecode and **evaluates nothing** (a dump that runs the script would be
//!   a very strange `-e` with extra output);
//! * it prints **the reference's own text**, byte for byte, where the two compilers agree —
//!   which is what makes the dump readable with reference docs in hand;
//! * it picks the **same grammar** a run would (`--module`/`--script`/autodetect);
//! * it needs **no runtime**, which is why it works on a file when the engine itself is what
//!   is being debugged.

use std::path::PathBuf;
use std::process::Command;

fn qjs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qjs"))
}

/// The reference's bytecode-dumping compiler, when this machine has one.
fn disassembler() -> Option<PathBuf> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.push("oracle");
    path.push("quickjs-master");
    path.push("qjsc-dump");
    path.is_file().then_some(path)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let mut path = std::env::temp_dir();
        path.push(format!("quickjs-rs-dump-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch dir");
        Scratch(path)
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("write case");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str]) -> Output {
    let output = Command::new(qjs())
        .args(args)
        .output()
        .expect("run the candidate qjs");
    Output {
        code: output.status.code().expect("exit status"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn it_prints_bytecode_and_evaluates_nothing() {
    let scratch = Scratch::new("nothing-runs");
    let file = scratch.write(
        "case.js",
        "print('RAN');\nfunction f(a) { return a + 1; }\nf(1);\nthrow new Error('boom');\n",
    );
    let output = run(&["--dump-bytecode", file.to_str().unwrap()]);
    // If the script had run, `throw` would make this 1 — nothing below is about the dump's
    // text, which of course *quotes* `RAN` in a `push_atom_value`.
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        !output.stdout.lines().any(|line| line.trim() == "RAN"),
        "the script ran: {}",
        output.stdout
    );
    // The three parts of the dump a reader looks for: which function, its arguments, and the
    // instructions. A dump missing any of them would be a wrong answer, not a short one.
    assert!(
        output.stdout.contains("function: <eval>"),
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("function: f"), "{}", output.stdout);
    assert!(output.stdout.contains("args: a"), "{}", output.stdout);
    assert!(output.stdout.contains("opcodes:"), "{}", output.stdout);
    assert!(output.stdout.contains("return"), "{}", output.stdout);
}

#[test]
fn it_prints_the_reference_compilers_own_text() {
    let Some(oracle) = disassembler() else {
        eprintln!("skipping: no qjsc-dump found (run scripts/setup-oracle.sh)");
        return;
    };
    let scratch = Scratch::new("reference-text");
    // A program the two compilers agree on byte for byte. Deliberately *not* `try`/`catch`:
    // the dumps differ there (our `catch` handler is laid out differently — same semantics,
    // different offsets), and `docs/compatibility.md` records that rather than hiding it
    // behind a test that only picks agreeing programs without saying so.
    let file = scratch.write(
        "case.js",
        "var t = 0;\nfor (var i = 0; i < 10; i++) { t += i; }\nfunction add(a, b) { return a + b; }\nadd(t, 2);\n",
    );
    let expected = Command::new(&oracle)
        .arg("-c")
        .arg("-o")
        .arg(scratch.0.join("out.c"))
        .arg(&file)
        .output()
        .expect("run the reference compiler");
    assert!(
        expected.status.success(),
        "the reference compiler rejected the case: {}",
        String::from_utf8_lossy(&expected.stderr)
    );
    let actual = run(&["--dump-bytecode", file.to_str().unwrap()]);
    assert_eq!(actual.code, 0, "stderr: {}", actual.stderr);
    assert_eq!(
        actual.stdout,
        String::from_utf8_lossy(&expected.stdout),
        "dump differs from the reference compiler's"
    );
}

#[test]
fn a_compile_error_is_reported_like_a_run() {
    let output = run(&["--dump-bytecode", "-e", "var"]);
    assert_eq!(output.code, 1);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    // The same rendered `SyntaxError` a run produces: message, then `at <name>:l:c`.
    assert!(output.stderr.contains("SyntaxError"), "{}", output.stderr);
    assert!(
        output.stderr.contains("at <cmdline>:1:"),
        "{}",
        output.stderr
    );
}

#[test]
fn it_uses_the_same_grammar_a_run_would() {
    let scratch = Scratch::new("grammar");
    let file = scratch.write(
        "module.js",
        "import { x } from './other.js';\nexport const y = x + 1;\n",
    );
    let path = file.to_str().unwrap();

    // Autodetection: a file with `import` is a module, and a module's dump is strict and
    // ends in `return_async` — the two things a reader uses to tell the grammars apart.
    let inferred = run(&["--dump-bytecode", path]);
    assert_eq!(inferred.code, 0, "stderr: {}", inferred.stderr);
    assert!(
        inferred.stdout.contains("mode: strict"),
        "{}",
        inferred.stdout
    );
    assert!(
        inferred.stdout.contains("module_import"),
        "{}",
        inferred.stdout
    );

    // `--script` forces the other grammar, and the same file is then a syntax error — which
    // is exactly what a run would say.
    let forced = run(&["--dump-bytecode", "--script", path]);
    assert_eq!(forced.code, 1);
    assert!(forced.stderr.contains("SyntaxError"), "{}", forced.stderr);

    // …and `-m` forces module mode on a file that would otherwise be a script.
    let plain = scratch.write("plain.js", "var a = 1;\n");
    let as_script = run(&["--dump-bytecode", plain.to_str().unwrap()]);
    let as_module = run(&["--dump-bytecode", "-m", plain.to_str().unwrap()]);
    assert_eq!(as_script.code, 0, "stderr: {}", as_script.stderr);
    assert_eq!(as_module.code, 0, "stderr: {}", as_module.stderr);
    assert!(!as_script.stdout.contains("mode: strict"));
    assert!(
        as_module.stdout.contains("mode: strict"),
        "{}",
        as_module.stdout
    );
}

#[test]
fn it_needs_something_to_compile() {
    // No file and no `-e` is a usage error, not a silent exit 0: this file refuses options
    // that do nothing (`-i` cannot be dumped, and neither can an empty command line).
    let output = run(&["--dump-bytecode"]);
    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    assert!(
        output
            .stderr
            .contains("--dump-bytecode needs a script or -e"),
        "{}",
        output.stderr
    );
}

#[test]
fn includes_are_dumped_in_the_order_a_run_would_compile_them() {
    let scratch = Scratch::new("includes");
    let include = scratch.write("inc.js", "var helper = 1;\n");
    let main = scratch.write("main.js", "helper += 2;\n");
    let output = run(&[
        "--dump-bytecode",
        "-I",
        include.to_str().unwrap(),
        main.to_str().unwrap(),
    ]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let first = output.stdout.find("inc.js").expect("include dump missing");
    let second = output.stdout.find("main.js").expect("main dump missing");
    assert!(
        first < second,
        "includes must come first, as they are evaluated first:\n{}",
        output.stdout
    );
}

#[test]
fn it_does_not_build_a_runtime() {
    // The dump is a question about the compiler, so it happens before a runtime exists. A
    // limit no realm could fit is the probe: if this switch built one, the run would die with
    // `cannot allocate JS context` instead of printing instructions.
    let output = run(&["--dump-bytecode", "--memory-limit", "1", "-e", "1 + 1"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(output.stdout.contains("opcodes:"), "{}", output.stdout);
    assert!(
        !output.stderr.contains("cannot allocate"),
        "{}",
        output.stderr
    );
}
