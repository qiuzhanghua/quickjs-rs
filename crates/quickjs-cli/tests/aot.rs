//! Ahead-of-time compilation, end to end: `qjsc` produces a binary, and the binary behaves
//! like `qjs script.js` did.
//!
//! The comparison is a whole process — stdout, stderr, exit status — because that is what a
//! user sees, and because three of the four things an AOT product can get wrong show up
//! only there:
//!
//! * the file name and position table (a stack frame prints `file:line:col`),
//! * the error path (an uncaught throw must exit 1 and print the same text),
//! * `scriptArgs` (element 0 is the program, the rest are the caller's).
//!
//! Building a product runs `cargo build` for a generated crate, so the products share one
//! target directory: the engine compiles once and each case after that is a link.

use std::path::{Path, PathBuf};
use std::process::Command;

use quickjs_aot::emit::{self, Product};

fn qjs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_qjs"))
}

/// The repository's `quickjs-pure`, which is what a product built *here* must link: the
/// published crate does not have `Context::eval_bytecode` unless this tree has been
/// released, and a test against the registry version would test the wrong engine.
fn engine_path() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop();
    path.push("quickjs-pure");
    path
}

/// A directory of inputs and products, removed when dropped.
struct Workspace {
    dir: PathBuf,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Workspace {
    fn new(tag: &str) -> Workspace {
        let mut dir = std::env::temp_dir();
        dir.push(format!("quickjs-rs-aot-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the scratch directory");
        Workspace { dir }
    }

    fn script(&self, name: &str, source: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, source).expect("write the script");
        path
    }

    /// Compile `script` into a binary, the way `qjsc script.js -o <name>` does.
    fn product(&self, script: &Path) -> PathBuf {
        // The same call the `qjsc` binary makes, so the test covers the real path.
        let compiled = quickjs_aot::compile_file(script, false).expect("compile the script");
        let program = emit::Program {
            entry_symbol: emit::symbol_for(script),
            entry_bytes: compiled.bytes,
            modules: Vec::new(),
        };
        self.build(&program, script)
    }

    /// Compile a *module* entry and everything it imports, the way `qjsc -m` does.
    fn module_product(&self, entry: &Path, extra: &[PathBuf]) -> (PathBuf, Vec<String>) {
        let bundle = quickjs_aot::bundle::bundle(entry, false, extra).expect("bundle");
        let modules = bundle
            .modules
            .into_iter()
            .enumerate()
            .map(|(index, module)| match module {
                quickjs_aot::bundle::Bundled::Script { name, bytes } => emit::Blob {
                    symbol: emit::symbol_for_module(&name, index),
                    name,
                    bytes,
                    kind: emit::BlobKind::Script,
                    attributes: Vec::new(),
                },
                quickjs_aot::bundle::Bundled::Data {
                    name,
                    source,
                    attributes,
                } => emit::Blob {
                    symbol: emit::symbol_for_module(&name, index),
                    name,
                    bytes: source,
                    kind: emit::BlobKind::Data,
                    attributes,
                },
            })
            .collect();
        let program = emit::Program {
            entry_symbol: emit::symbol_for(entry),
            entry_bytes: bundle.entry_bytes,
            modules,
        };
        let warnings = bundle.warnings;
        (self.build(&program, entry), warnings)
    }

    fn build(&self, program: &emit::Program, source: &Path) -> PathBuf {
        let output = self.dir.join(format!(
            "{}-product",
            source.file_stem().unwrap().to_string_lossy()
        ));
        emit::build_executable(&Product {
            program,
            output: &output,
            crate_version: env!("CARGO_PKG_VERSION"),
            lib_path: Some(&engine_path()),
            // Every product in this run shares one target directory, so the engine is
            // compiled once instead of once per case.
            target_dir: Some(&shared_target_dir()),
        })
        .expect("build the product");
        output
    }
}

/// One build directory for every product in this run.
fn shared_target_dir() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("quickjs-rs-aot-target");
    path
}

/// stdout, stderr and exit code of one process.
fn run(binary: &Path, args: &[&str]) -> (String, String, i32) {
    let output = Command::new(binary).args(args).output().expect("run");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// The whole point: the product and the interpreter must be indistinguishable.
///
/// `scriptArgs[0]` differs between the two by construction — it is the program that was
/// run — so the cases that print arguments print `slice(1)`.
fn assert_same_as_qjs(tag: &str, source: &str, args: &[&str]) {
    let workspace = Workspace::new(tag);
    let script = workspace.script("case.js", source);
    let product = workspace.product(&script);

    let script_path = script.display().to_string();
    let mut interpreter_args: Vec<&str> = vec![&script_path];
    interpreter_args.extend_from_slice(args);
    let from_source = run(&qjs(), &interpreter_args);
    let from_product = run(&product, args);

    assert_eq!(from_product.0, from_source.0, "stdout: {tag}");
    assert_eq!(from_product.1, from_source.1, "stderr: {tag}");
    assert_eq!(from_product.2, from_source.2, "exit status: {tag}");
}

#[test]
fn a_product_prints_what_the_interpreter_prints() {
    assert_same_as_qjs(
        "prints",
        r#"
        print("hello");
        const xs = [3, 1, 2];
        print(xs.sort((a, b) => a - b).join(","));
        function f(a = 10) { return a + 1 }
        print(f(), f(1));
        class C { #x = 1; get x() { return this.#x } }
        print(new C().x);
        "#,
        &[],
    );
}

#[test]
fn a_thrown_error_exits_the_same_way() {
    assert_same_as_qjs(
        "throws",
        r#"
        print("before");
        function boom() { throw new Error("bad") }
        boom();
        "#,
        &[],
    );
}

#[test]
fn stack_frames_keep_the_compiled_file_name() {
    assert_same_as_qjs(
        "frames",
        r#"
        function inner() { throw new TypeError("deep") }
        function outer() { inner() }
        try { outer() } catch (e) { print(e.stack) }
        "#,
        &[],
    );
}

#[test]
fn script_arguments_reach_the_product() {
    assert_same_as_qjs(
        "args",
        r#"print(JSON.stringify(scriptArgs.slice(1)))"#,
        &["alpha", "beta"],
    );
}

#[test]
fn a_direct_eval_works_from_a_product() {
    assert_same_as_qjs(
        "eval",
        r#"
        var x = 1;
        print(eval("x + 1"));
        function outer() { let y = 2; return eval("y * 2") }
        print(outer());
        "#,
        &[],
    );
}

/// A module program: the product must behave like `qjs -m entry.js`.
///
/// Compared the same way as a script — whole process — because a module can get one extra
/// thing wrong: its imports. A product that carries a module but registers it under a
/// different name than the loader would have used fails with "could not load module
/// filename" for a module it is holding, which is why names are the loader's rule.
fn assert_module_same_as_qjs(tag: &str, files: &[(&str, &str)], entry: &str) {
    let workspace = Workspace::new(tag);
    for (name, source) in files {
        workspace.script(name, source);
    }
    let entry_path = workspace.dir.join(entry);
    let (product, _) = workspace.module_product(&entry_path, &[]);

    let from_source = run(&qjs(), &["-m", &entry_path.display().to_string()]);
    let from_product = run(&product, &[]);

    assert_eq!(from_product.0, from_source.0, "stdout: {tag}");
    assert_eq!(from_product.1, from_source.1, "stderr: {tag}");
    assert_eq!(from_product.2, from_source.2, "exit status: {tag}");
}

#[test]
fn a_module_product_imports_what_it_carries() {
    assert_module_same_as_qjs(
        "module-basic",
        &[
            (
                "dep.js",
                "export const x = 42;\nexport function bump() { return x + 1 }\n",
            ),
            (
                "main.js",
                "import { x, bump } from \"./dep.js\";\n\
                 console.log(\"x =\", x, \"bump =\", bump());\n\
                 console.log(\"name:\", import.meta.url.split(\"/\").pop());\n",
            ),
        ],
        "main.js",
    );
}

/// A cycle among modules that are *both* carried: linking has to wire cells before either
/// body runs, exactly as it does for source files.
#[test]
fn a_cyclic_import_links_the_same_way() {
    assert_module_same_as_qjs(
        "module-cycle",
        &[
            (
                "a.js",
                "import { b } from \"./b.js\";\n\
                 export const a = \"a\";\n\
                 export function fromA() { return \"a\" + b }\n\
                 console.log(\"a body, b is\", typeof b);\n",
            ),
            (
                "b.js",
                "import { a } from \"./a.js\";\n\
                 export const b = \"b\";\n\
                 export function fromB() { return \"b\" + a }\n\
                 console.log(\"b body, a is\", typeof a);\n",
            ),
            (
                "main.js",
                "import { fromA } from \"./a.js\";\n\
                 import { fromB } from \"./b.js\";\n\
                 console.log(fromA(), fromB());\n",
            ),
        ],
        "main.js",
    );
}

/// A data module is a value, not code: the bundle keeps its bytes and the product registers
/// them, so a JSON import works without the file.
///
/// This is a place the reference cannot follow: `qjsc` there emits the data module but the
/// product still reports "could not load module filename 'data.json'". We bundle it, which
/// is what makes `qjs -m` and the product agree.
#[test]
fn data_modules_travel_with_the_program() {
    assert_module_same_as_qjs(
        "module-data",
        &[
            ("data.json", "{\"a\": 1, \"b\": [2, 3]}\n"),
            ("note.txt", "hello text\n"),
            (
                "main.js",
                "import data from \"./data.json\" with { type: \"json\" };\n\
                 import note from \"./note.txt\" with { type: \"text\" };\n\
                 console.log(\"a =\", data.a, \"sum =\", data.b.join(\"+\"));\n\
                 console.log(\"note =\", JSON.stringify(note.trim()));\n",
            ),
        ],
        "main.js",
    );
}

/// `-D`: a module nothing imports statically, reached by name at run time.
///
/// The name given to `-D` *is* the registry name (the reference's rule), so the test passes
/// `extra.js` — which is what `import("./extra.js")` from `main.js` resolves to.
#[test]
fn a_dash_d_module_is_reachable_by_name() {
    let workspace = Workspace::new("module-d");
    workspace.script("extra.js", "export const tag = \"extra\";\n");
    workspace.script(
        "main.js",
        "const name = \"./extra.js\";\n\
         const m = await import(name);\n\
         console.log(\"dynamic:\", m.tag);\n",
    );
    let entry = workspace.dir.join("main.js");
    let extra = workspace.dir.join("extra.js");
    let (product, warnings) = workspace.module_product(&entry, std::slice::from_ref(&extra));

    // No warning: the `-D` name is an absolute path, and so is the entry's, so a relative
    // specifier from the entry resolves to exactly that path.
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    let from_source = run(&qjs(), &["-m", &entry.display().to_string()]);
    let from_product = run(&product, &[]);
    assert_eq!(
        from_product.0, "dynamic: extra\n",
        "the module must come from the bundle; stderr was {:?}",
        from_product.1
    );
    assert_eq!(from_product.0, from_source.0, "stdout");
    assert_eq!(from_product.2, from_source.2, "exit status");
}

#[test]
fn a_syntax_error_never_becomes_a_product() {
    let workspace = Workspace::new("syntax");
    let script = workspace.script("bad.js", "print(1 +);");
    let error = quickjs_aot::compile_file(&script, false).expect_err("must not compile");
    assert!(
        error.contains("SyntaxError") || error.contains("unexpected"),
        "the failure must name the problem: {error}"
    );
}
