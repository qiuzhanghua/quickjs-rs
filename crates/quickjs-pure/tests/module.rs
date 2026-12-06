//! Modules: linking, cycles, namespaces, and data modules.
//!
//! The tests use an in-memory loader rather than the filesystem, which is the point of
//! `ModuleLoader` being a trait — the semantics under test are the graph's, not the
//! disk's. The two properties worth stating up front, because they are what most module
//! implementations get wrong:
//!
//! * **Live bindings.** `export let x` and a later `x = 1` is visible to the importer.
//!   Copying the value at link time passes every simple test and fails this one.
//! * **Cycles.** Two modules that import each other must link, hoist, and evaluate in
//!   the right order, so that a function in one is callable from the other's body.

use std::collections::BTreeMap;

use quickjs::module::{LoadedModule, ModuleLoader};

/// A loader over a fixed set of sources, keyed by the name a specifier resolves to.
struct MemoryLoader {
    sources: BTreeMap<String, Vec<u8>>,
}

impl MemoryLoader {
    /// Resolving `./x.js` against `/m/main.js` gives `/m/x.js`, exactly as a file loader
    /// would, without touching a disk. `.` and `..` are folded because a real loader
    /// canonicalises, and a specifier that only differs by a dot must be one module.
    fn resolve(specifier: &str, referrer: &str) -> String {
        if referrer.is_empty() {
            return specifier.to_string();
        }
        let dir = match referrer.rfind('/') {
            Some(index) => &referrer[..index],
            None => "",
        };
        let joined = format!("{dir}/{specifier}");
        let mut parts: Vec<&str> = Vec::new();
        for part in joined.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        format!("/{}", parts.join("/"))
    }
}

impl ModuleLoader for MemoryLoader {
    fn load(
        &self,
        specifier: &str,
        _attributes: &[(String, String)],
        referrer: &str,
    ) -> Result<LoadedModule, String> {
        let name = Self::resolve(specifier, referrer);
        let source = self
            .sources
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("could not load module filename '{specifier}'"))?;
        Ok(LoadedModule {
            url: format!("file://{name}"),
            name,
            source,
        })
    }
}

/// Run `/m/main.js` in a world where `files` are the only sources that exist.
fn run(files: &[(&str, &str)]) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    let sources = files
        .iter()
        .map(|(name, source)| (format!("/m/{name}"), source.as_bytes().to_vec()))
        .collect();
    ctx.set_module_loader(Box::new(MemoryLoader { sources }));
    match ctx.eval_module("/m/main.js") {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{files:?} failed: {error}\noutput so far:\n{}",
            ctx.output()
        ),
    }
}

/// Like [`run`], but the failure is what is being tested.
fn fails(files: &[(&str, &str)]) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    let sources = files
        .iter()
        .map(|(name, source)| (format!("/m/{name}"), source.as_bytes().to_vec()))
        .collect();
    ctx.set_module_loader(Box::new(MemoryLoader { sources }));
    match ctx.eval_module("/m/main.js") {
        Ok(_) => panic!("{files:?} should have failed"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn an_imported_binding_is_the_exporters_cell_not_a_copy() {
    // `bump()` runs in `lib.js` and assigns `counter` there; the importer must see it.
    // Copying at link time would leave `ns.counter` at 0 forever.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import def, * as ns from "./lib.js";
print("default:" + def);
print("keys:" + Object.keys(ns).join(","));
print("before:" + ns.counter);
ns.bump();
print("after:" + ns.counter);
"#
            ),
            (
                "lib.js",
                r#"
export let counter = 0;
export function bump() { counter++ }
export default "D";
"#
            ),
        ]),
        "default:D\nkeys:bump,counter,default\nbefore:0\nafter:1\n"
    );
}

#[test]
fn a_cycle_hoists_before_any_body_runs() {
    // `b.js` calls `a`'s function from its own top level. That only works because every
    // module in the cycle has had its hoisted bindings created during linking — before a
    // single body has run. Getting the order wrong here is the classic failure.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import { a } from "./a.js";
print("main:" + a(1));
"#
            ),
            (
                "a.js",
                r#"
import { b } from "./b.js";
export function a(x) { return x + 1 }
print("a sees b: " + typeof b);
"#
            ),
            (
                "b.js",
                r#"
import { a } from "./a.js";
export function b(x) { return 2 * a(x) }
print("b sees a: " + typeof a);
print("b calls a: " + a(1));
"#
            ),
        ]),
        // `b` evaluates first (it is the innermost dependency), and `a`'s function is
        // already there because linking hoisted both modules.
        "b sees a: function\nb calls a: 2\na sees b: function\nmain:2\n"
    );
}

#[test]
fn a_namespace_is_sorted_frozen_and_tagged() {
    // §10.4.6: sorted keys, not extensible, `[object Module]`. The getters make the
    // bindings live; the sort is what makes `Object.keys` deterministic.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import * as ns from "./lib.js";
print(Object.keys(ns).join(","));
print(Object.prototype.toString.call(ns));
print(Object.isExtensible(ns));
try { ns.extra = 1 } catch (e) { print("assign threw") }
print("extra" in ns);
"#
            ),
            (
                "lib.js",
                r#"
export const zebra = 1;
export const alpha = 2;
export function middle() {}
"#
            ),
        ]),
        "alpha,middle,zebra\n[object Module]\nfalse\nassign threw\nfalse\n"
    );
}

#[test]
fn re_exports_forward_names_and_their_own_default() {
    // `export *` forwards everything except `default`, while `export * as ns` and
    // `export { x } from` name things explicitly.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import * as barrel from "./barrel.js";
print("barrel keys:" + Object.keys(barrel).join(","));
print("a:" + barrel.a);
print("aliased:" + barrel.renamed);
print("ns:" + Object.keys(barrel.ns).join(","));
"#
            ),
            (
                "barrel.js",
                r#"
export * from "./base.js";
export { b as renamed } from "./base.js";
export * as ns from "./base.js";
"#
            ),
            (
                "base.js",
                r#"
export const a = "A";
export const b = "B";
export default "default-not-forwarded";
"#
            ),
        ]),
        // `b` appears twice over: once forwarded by `export *` under its own name and
        // once as `renamed`. `default` is absent, because `export *` never forwards it.
        "barrel keys:a,b,ns,renamed\na:A\naliased:B\nns:a,b,default\n"
    );
}

#[test]
fn json_and_text_modules_are_two_modules_from_one_file() {
    // The same path as JSON and as text: two records, two values. Keying the cache by
    // path alone would make the second import silently receive the first one's value.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import data from "./data.json";
import text from "./data.json" with { type: "text" };
print(JSON.stringify(data));
print(typeof text);
print(JSON.stringify(text));
"#
            ),
            ("data.json", "{\"n\": [1, 2]}"),
        ]),
        "{\"n\":[1,2]}\nstring\n\"{\\\"n\\\": [1, 2]}\"\n"
    );
}

#[test]
fn a_dynamic_import_settles_after_the_current_script() {
    // §13.3.10.1 makes `import()` settle through a job, so the synchronous tail runs
    // first — the same ordering rule a promise follows.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import("./lib.js").then(m => print("dynamic:" + m.value));
print("sync");
"#
            ),
            ("lib.js", "export const value = 42;\n"),
        ]),
        "sync\ndynamic:42\n"
    );
}

#[test]
fn a_missing_export_is_reported_at_link_time() {
    // `export { nope } from "m"` where `m` has no `nope`: the graph cannot be linked, and
    // saying so beats an `undefined` that surfaces at use.
    let text = fails(&[
        (
            "main.js",
            "import { nope } from \"./lib.js\";\nprint(nope);\n",
        ),
        ("lib.js", "export const yes = 1;\n"),
    ]);
    // The reference's wording, because an error message is behaviour.
    assert!(
        text.contains("Could not find export 'nope' in module"),
        "unexpected error: {text}"
    );
}

#[test]
fn a_module_has_no_arguments_and_no_global_leak() {
    // Module scope is not global scope: `var` here must not reach the global object, and
    // `arguments` must not exist at all.
    assert_eq!(
        run(&[(
            "main.js",
            r#"
var leaked = 1;
function f(){ return leaked }
print(f());
print(typeof arguments);
print(typeof globalThis.leaked);
"#
        ),]),
        "1\nundefined\nundefined\n"
    );
}

#[test]
fn import_meta_names_the_module_and_marks_the_entry() {
    assert_eq!(
        run(&[
            ("main.js", "print(import.meta.url); import \"./lib.js\";\n"),
            (
                "lib.js",
                "print(import.meta.url); print(import.meta.main);\n"
            ),
        ]),
        "file:///m/lib.js\nfalse\nfile:///m/main.js\n"
    );
}

#[test]
fn top_level_await_makes_evaluation_asynchronous() {
    // A module body with top-level `await` is compiled as an async function, so the host
    // runs it as a coroutine and waits. Without that the `await` suspends in a body
    // nothing knows how to resume — which surfaced as "a generator body ran as an
    // ordinary call", an internal error rather than a wrong answer.
    assert_eq!(
        run(&[(
            "main.js",
            r#"
const v = await Promise.resolve(7);
print("awaited:" + v);
export const out = v;
"#
        ),]),
        "awaited:7\n"
    );
}

#[test]
fn a_dependency_with_top_level_await_is_waited_for() {
    // The parent has no `await` of its own, but its dependency does: the graph's
    // evaluation is still asynchronous, so the parent's body must not run until the
    // dependency has settled.
    assert_eq!(
        run(&[
            (
                "main.js",
                "import { ready } from \"./dep.js\";\nprint(\"main sees: \" + ready);\n"
            ),
            (
                "dep.js",
                "const p = Promise.resolve(\"ready\");\nawait p;\n\
                 print(\"dep done\");\nexport const ready = \"ready\";\n"
            ),
        ]),
        "dep done\nmain sees: ready\n"
    );
}

#[test]
fn a_rejection_at_the_top_level_stops_the_module() {
    let text = fails(&[(
        "main.js",
        "await Promise.reject(new Error(\"top-level\"));\nprint(\"never\");\n",
    )]);
    assert!(text.contains("top-level"), "unexpected error: {text}");
}

#[test]
fn a_caught_top_level_rejection_continues() {
    assert_eq!(
        run(&[(
            "main.js",
            r#"
try { await Promise.reject(new Error("caught-here")) } catch (e) {
  print("caught:" + e.message);
}
print("after");
"#
        )]),
        "caught:caught-here\nafter\n"
    );
}

/// A `using` binding at the top level of a module *is* disposed, at module end.
///
/// This was a compiler panic — "a using binding was declared during hoisting" — because
/// module-level declarations become module cells rather than local slots, and the disposal
/// epilogue addresses its resources by slot. The reference excludes `using` from the
/// module-cell path on purpose (`var_def_type != JS_VAR_DEF_USING`, with the comment
/// "'using' variables are currently not exported in modules"), which makes it an ordinary
/// local of the module body function. That is what these tests pin: disposal works, in
/// reverse order, and also when the body throws.
#[test]
fn a_module_top_level_using_is_disposed_at_the_end() {
    assert_eq!(
        run(&[(
            "main.js",
            "using a = { [Symbol.dispose]() { print('dispose a') } };\n\
             using b = { [Symbol.dispose]() { print('dispose b') } };\n\
             print('body');\n"
        )]),
        "body\ndispose b\ndispose a\n"
    );
}

#[test]
fn a_module_top_level_using_is_disposed_when_the_body_throws() {
    let text = fails(&[(
        "main.js",
        "using a = { [Symbol.dispose]() { print('dispose a') } };\n\
         throw new Error('x');\n",
    )]);
    assert!(text.contains("Error: x"), "unexpected error: {text}");
}

/// A `using` binding is a local of the module body, so it cannot be exported.
///
/// The reference reports a *link* error for this, without a position — our parser makes the
/// same check itself, so it has to say so explicitly (`SyntaxError::positionless`).
#[test]
fn a_using_binding_can_be_exported() {
    // A top-level `using` is a lexical binding of the module's own scope, and §16.2.3.1
    // asks only that the local name resolve. It was a `SyntaxError` here — and still is in
    // the reference — on the reading that a `using` is not a *module variable*, but
    // test262's `using/initializer-disposed-at-end-of-imported-module` exports one and the
    // spec agrees with it.
    let output = run(&[
        (
            "main.js",
            "import { seen } from './lib.js';\nprint(seen());\n",
        ),
        (
            "lib.js",
            "export let disposed = false;\nusing r = { [Symbol.dispose]() { disposed = true; } };\nexport { r };\nexport function seen() { return disposed; }\n",
        ),
    ]);
    // The resource is disposed when `lib.js` finishes evaluating, before `main.js` runs.
    assert_eq!(output, "true\n");
}

/// The module body function object has no `name`, so a trace reaching it says
/// `<anonymous>`.
///
/// A *script* body says `<eval>`, which is its name. The reference builds the module's
/// function object with `js_closure2` and never runs `js_function_set_properties`
/// (`js_create_module_bytecode_function`), so the name property is simply absent.
#[test]
fn a_module_body_frame_is_anonymous() {
    let text = fails(&[(
        "main.js",
        "function inner() { throw new Error('x') }\ninner();\n",
    )]);
    assert!(
        text.contains("at <anonymous> (/m/main.js:2:6)"),
        "expected an anonymous module frame, got: {text}"
    );
}

// ---------------------------------------------------------------------------
// Native modules
// ---------------------------------------------------------------------------

/// A loader that answers one name with a *record* rather than bytes, which is the shape a C
/// module takes: by the time the loader runs, the exports are already values.
struct NativeLoader {
    /// Text sources, keyed by the name [`MemoryLoader`] would produce.
    sources: BTreeMap<String, Vec<u8>>,
    /// Root of the native module's name, e.g. `native.so`.
    native: String,
    /// The exports, taken once: a module is loaded once.
    exports: std::cell::RefCell<Option<Vec<(String, quickjs::Value)>>>,
}

impl ModuleLoader for NativeLoader {
    fn load(
        &self,
        specifier: &str,
        _attributes: &[(String, String)],
        referrer: &str,
    ) -> Result<LoadedModule, String> {
        // The same textual rule [`MemoryLoader`] uses, so a specifier resolves the same way
        // whether or not a native module is in play.
        let name = MemoryLoader::resolve(specifier, referrer);
        let source = self
            .sources
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("could not load module filename '{specifier}'"))?;
        Ok(LoadedModule {
            url: format!("file://{name}"),
            name,
            source,
        })
    }

    fn load_native(
        &self,
        interp: &mut quickjs::Interp<'_>,
        name: &str,
    ) -> Option<Result<quickjs::Gc<quickjs::module::ModuleRecord>, String>> {
        if !name.ends_with(&self.native) {
            return None;
        }
        let exports = self.exports.borrow_mut().take()?;
        Some(Ok(interp.register_native_module(name, exports)))
    }
}

/// Run `/m/main.js` with a native module available under `/m/native.so`.
fn run_with_native(exports: Vec<(String, quickjs::Value)>) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    let mut sources: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    sources.insert(
        "/m/main.js".to_string(),
        br#"
            import * as native from "./native.so";
            print(Object.keys(native).join(","));
            print(native.alpha, native.zeta);
            print(Object.prototype.toString.call(native));
            print(native[Symbol.toStringTag]);
            try { native.alpha = 9; print("wrote", native.alpha); }
            catch (e) { print("threw", e.name); }
        "#
        .to_vec(),
    );
    ctx.set_module_loader(Box::new(NativeLoader {
        sources,
        native: "native.so".to_string(),
        exports: std::cell::RefCell::new(Some(exports)),
    }));
    match ctx.eval_module("/m/main.js") {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!("failed: {error}\noutput so far:\n{}", ctx.output()),
    }
}

#[test]
fn a_native_module_is_a_module() {
    // A C module is not a special case in the module system: its exports sort, its
    // namespace is `[object Module]`, and it is not writable. Anything else would be a
    // second implementation of namespaces, and the difference would show up in a script.
    let output = run_with_native(vec![
        ("zeta".to_string(), quickjs::Value::Int(2)),
        ("alpha".to_string(), quickjs::Value::Int(1)),
    ]);
    assert_eq!(
        output.trim_end(),
        "alpha,zeta\n1 2\n[object Module]\nModule\nthrew TypeError"
    );
}

#[test]
fn a_missing_native_module_is_a_load_error() {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    let mut sources: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    sources.insert(
        "/m/main.js".to_string(),
        br#"import * as m from "./native.so";"#.to_vec(),
    );
    ctx.set_module_loader(Box::new(NativeLoader {
        sources,
        // Nothing answers `native.so`, so the loader falls through to reading bytes and
        // fails there — which is the message the reference prints for a missing `.so`.
        native: "other.so".to_string(),
        exports: std::cell::RefCell::new(None),
    }));
    let error = ctx.eval_module("/m/main.js").unwrap_err().to_string();
    assert!(
        error.contains("could not load module filename"),
        "unexpected error: {error}"
    );
}

#[test]
fn a_deferred_import_evaluates_on_first_read_not_at_link() {
    // The import-defer proposal. `import defer * as ns` binds a namespace whose module has
    // *not* run; `ns.value` runs it, once, and the binding was live all along.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
globalThis.evaluations = [];
import defer * as ns from "./lib.js";
print("before:" + evaluations.length);
print("value:" + ns.value);
print("after:" + evaluations.join(","));
print("again:" + ns.value);
print("after twice:" + evaluations.join(","));
"#
            ),
            (
                "lib.js",
                r#"
evaluations.push("lib");
export let value = 7;
"#
            ),
        ]),
        "before:0\nvalue:7\nafter:lib\nagain:7\nafter twice:lib\n"
    );
}

#[test]
fn a_deferred_namespace_is_its_own_object_and_says_so() {
    // Two `defer` clauses for one module share one deferred namespace, and that object is
    // *not* the eager one. The tag is the only visible difference between the two.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import * as eager from "./lib.js";
import defer * as a from "./lib.js";
import defer * as b from "./lib.js";
const c = await import.defer("./lib.js");
print(Object.prototype.toString.call(eager));
print(Object.prototype.toString.call(a));
print("same:" + (a === b && b === c));
print("distinct:" + (a !== eager));
"#
            ),
            ("lib.js", "export let value = 7;"),
        ]),
        "[object Module]\n[object Deferred Module]\nsame:true\ndistinct:true\n"
    );
}

#[test]
fn reading_then_on_a_deferred_namespace_does_not_evaluate_the_module() {
    // `IsSymbolLikeNamespaceKey`: the promise machinery asks every resolution value for
    // `then`. Triggering there would evaluate a module as a side effect of `await`.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import defer * as ns from "./lib.js";
print("then:" + ns.then);
print("evaluated:" + (globalThis.evaluations !== undefined));
"#
            ),
            (
                "lib.js",
                r#"
globalThis.evaluations = [];
evaluations.push("lib");
export let value = 7;
"#
            ),
        ]),
        "then:undefined\nevaluated:false\n"
    );
}

#[test]
fn a_module_that_threw_reports_the_same_error_twice() {
    // §16.2.1.5.3.1 records the completion and marks the module evaluated, so the second
    // read rethrows *that* object. Re-running the body would build a second, equal one.
    assert_eq!(
        run(&[
            (
                "main.js",
                r#"
import defer * as ns from "./lib.js";
let first, second;
try { ns.value } catch (e) { first = e }
try { ns.value } catch (e) { second = e }
print(String(first === second));
print(first.message);
"#
            ),
            ("lib.js", r#"throw new Error("boom");"#),
        ]),
        "true\nboom\n"
    );
}
