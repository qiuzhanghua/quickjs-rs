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
    let output = Command::new(qjsc()).args(args).output().expect("run qjsc");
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

/// A module cannot be a product yet, and a half-built one would fail at run time instead of
/// at build time. The message has to say so and name the file.
#[test]
fn a_module_input_is_refused() {
    let dir = scratch("module");
    let input = write(&dir, "m.js", "export const x = 1;\n");
    let (_, stderr, code) = run(&[&input.display().to_string(), "-o", "/tmp/never"]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("module input is not supported yet") && stderr.contains("m.js"),
        "{stderr}"
    );
    assert!(!Path::new("/tmp/never").exists());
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
