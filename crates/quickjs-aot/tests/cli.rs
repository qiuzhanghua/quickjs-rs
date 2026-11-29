//! `qjsc`'s command line: the three output shapes and the paths that must not silently
//! produce something wrong.
//!
//! Products are built here as source files (`-c`, `-e`) or rejected (modules, bad syntax),
//! which is everything that does not need a link step. The link step and the behaviour of
//! the resulting binary are in `quickjs-cli`'s `aot.rs`, because the comparison there is
//! against `qjs` on a whole process.

use std::path::{Path, PathBuf};
use std::process::Command;

fn qjsc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qjsc"))
}

fn scratch(tag: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("qjsc-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch directory");
    dir
}

fn write(dir: &Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, source).expect("write input");
    path
}

fn run(args: &[&str]) -> (String, String, i32) {
    run_in(None, args)
}

/// Run `qjsc` from `dir`, which matters for every case whose names are relative: a module's
/// registry name is the textual resolution of a specifier, so `./dep.js` from `main.js` is
/// `dep.js` only because both are relative.
fn run_in(dir: Option<&Path>, args: &[&str]) -> (String, String, i32) {
    let mut command = Command::new(qjsc());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = command.args(args).output().expect("run qjsc");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// `-c` writes a Rust source file holding the blob, and nothing else.
#[test]
fn dash_c_writes_only_the_bytecode() {
    let dir = scratch("c");
    let input = write(&dir, "hello.js", "print('hi');\n");
    let output = dir.join("hello.rs");
    let (_, stderr, code) = run(&[
        "-c",
        &input.display().to_string(),
        "-o",
        &output.display().to_string(),
    ]);
    assert_eq!((stderr.as_str(), code), ("", 0));
    let text = std::fs::read_to_string(&output).expect("read the product");
    assert!(text.contains("pub static qjsc_hello: &[u8] = &["), "{text}");
    assert!(
        !text.contains("fn main"),
        "-c must not add a main(): {text}"
    );
    // The blob starts with the format's magic number, `QJSB`, written as bytes.
    assert!(text.contains("0x51, 0x4a, 0x53, 0x42"), "{text}");
}

/// `-e` writes the same blob plus a `main()`.
#[test]
fn dash_e_adds_a_main() {
    let dir = scratch("e");
    let input = write(&dir, "hello.js", "print('hi');\n");
    let output = dir.join("hello.rs");
    let (_, stderr, code) = run(&[
        "-e",
        &input.display().to_string(),
        "-o",
        &output.display().to_string(),
    ]);
    assert_eq!((stderr.as_str(), code), ("", 0));
    let text = std::fs::read_to_string(&output).expect("read the product");
    assert!(
        text.contains("fn main() -> std::process::ExitCode"),
        "{text}"
    );
    assert!(text.contains("context.eval_bytecode(qjsc_hello)"), "{text}");
}

/// `-N` renames the array, and the `main()` refers to the new name — a rename that only
/// half-applied would produce a product that does not compile.
#[test]
fn dash_n_renames_the_data() {
    let dir = scratch("n");
    let input = write(&dir, "hello.js", "print('hi');\n");
    let output = dir.join("hello.rs");
    let (_, _, code) = run(&[
        "-e",
        "-N",
        "MY_DATA",
        &input.display().to_string(),
        "-o",
        &output.display().to_string(),
    ]);
    assert_eq!(code, 0);
    let text = std::fs::read_to_string(&output).expect("read the product");
    assert!(text.contains("pub static MY_DATA: &[u8]"), "{text}");
    assert!(text.contains("context.eval_bytecode(MY_DATA)"), "{text}");
}

/// `-m` bundles the entry *and its imports* into one source file: two blobs and a
/// registration table, with the dependency's name in it.
#[test]
fn dash_m_bundles_the_imports() {
    let dir = scratch("module");
    write(&dir, "dep.js", "export const x = 1;\n");
    write(
        &dir,
        "main.js",
        "import { x } from \"./dep.js\";\nconsole.log(x);\n",
    );
    // Relative names, from the directory that holds them: that is what makes the
    // dependency's registry name `dep.js` rather than an absolute path.
    let (_, stderr, code) = run_in(Some(&dir), &["-m", "-c", "main.js", "-o", "main.rs"]);
    assert_eq!((stderr.as_str(), code), ("", 0));
    let text = std::fs::read_to_string(dir.join("main.rs")).expect("read the product");
    // Both blobs, and one registration entry naming the dependency the way the loader
    // would: `./dep.js` resolved against `main.js` is `dep.js`.
    assert_eq!(text.matches("pub static qjsc_").count(), 2, "{text}");
    assert!(text.contains("(\"dep.js\", qjsc_mod_dep_js_0)"), "{text}");
    assert!(text.contains("pub static MODULES:"), "{text}");
}

/// `-D` on a *script* entry: the module travels, and a script reaches it with `import()`.
#[test]
fn dash_d_works_for_a_script_entry() {
    let dir = scratch("script-d");
    write(&dir, "extra.js", "export const tag = 'extra';\n");
    let entry = write(&dir, "s.js", "print('script');\n");
    let output = dir.join("s.rs");
    let (_, stderr, code) = run(&[
        "-c",
        "-D",
        &dir.join("extra.js").display().to_string(),
        &entry.display().to_string(),
        "-o",
        &output.display().to_string(),
    ]);
    assert_eq!((stderr.as_str(), code), ("", 0));
    let text = std::fs::read_to_string(&output).expect("read the product");
    assert!(text.contains("pub static MODULES:"), "{text}");
}

/// `-D ./dep.js` registers exactly that name, while a relative import from the entry
/// resolves to `dep.js` — the reference's rule, and a footgun worth a warning rather than
/// a silent run-time failure.
#[test]
fn a_dash_d_name_that_will_not_match_is_flagged() {
    let dir = scratch("d-warn");
    write(&dir, "dep.js", "export const x = 1;\n");
    write(&dir, "main.js", "import './dep.js';\n");
    let (_, stderr, code) = run_in(
        Some(&dir),
        &["-m", "-c", "-D", "./dep.js", "main.js", "-o", "main.rs"],
    );
    assert_eq!(code, 0, "a warning must not fail the build: {stderr}");
    assert!(
        stderr.contains("warning") && stderr.contains("resolves to 'dep.js'"),
        "{stderr}"
    );
}

/// `-M` initialises a *C* module, which needs a linker and the C ABI: that is M15, and
/// saying so is better than accepting the option and producing a product without it.
#[test]
fn dash_m_uppercase_is_refused() {
    let (_, stderr, code) = run(&["-M", "std", "x.js"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("external C module"), "{stderr}");
}

/// A syntax error names the file and exits 1, without writing a product.
#[test]
fn a_syntax_error_names_the_file() {
    let dir = scratch("syntax");
    let input = write(&dir, "bad.js", "print(1 +);\n");
    let output = dir.join("bad.rs");
    let (_, stderr, code) = run(&[
        "-c",
        &input.display().to_string(),
        "-o",
        &output.display().to_string(),
    ]);
    assert_eq!(code, 1);
    assert!(stderr.contains("bad.js"), "{stderr}");
    assert!(
        !output.exists(),
        "a failed compile must not leave a product"
    );
}

/// An unknown option is an error, not something to ignore: `qjsc` is used from build
/// scripts, where a typo that is silently dropped produces a binary that does the wrong
/// thing rather than no binary at all.
#[test]
fn an_unknown_option_is_an_error() {
    let (_, stderr, code) = run(&["--nonsense", "x.js"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("unknown option"), "{stderr}");
}

/// `-x` (byte-swapped output) is accepted by the reference and meaningless for a format
/// that is fixed big-endian, so it is refused rather than ignored.
#[test]
fn dash_x_is_refused() {
    let (_, stderr, code) = run(&["-x", "x.js"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("byte-swapped"), "{stderr}");
}
