//! Differential test: parameter handling, run against the reference.
//!
//! A function *with* a default or a nested pattern in its parameter list has two variable
//! environments: the parameter list's own, and the body's. Almost everything interesting
//! about parameters follows from that split, and each consequence fails differently:
//!
//! * the parameter list is in the temporal dead zone, so `f(a = a)` throws where a single
//!   shared environment would answer `undefined`;
//! * an assignment inside a default does **not** reach the body, because the body reads the
//!   argument slot, which the list kept in step only up to the point of substitution;
//! * `arguments` becomes unmapped, since no parameter can be reflected into it;
//! * a block inside the body still shadows a parameter.
//!
//! Every case is compared as a whole `qjs` run — stdout, stderr and exit status.

use quickjs_conformance::{Case, Engine, Harness, locate_oracle};
use std::path::PathBuf;

fn candidate() -> Engine {
    Engine::new("rust", env!("CARGO_BIN_EXE_qjs"))
}

/// A directory of script cases, removed when dropped.
struct Scripts(Vec<Case>, PathBuf);

impl Drop for Scripts {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn scripts(tag: &str, sources: &[&str]) -> Scripts {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "quickjs-rs-parameters-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let cases = sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let path = dir.join(format!("case{index}.js"));
            std::fs::write(&path, source).expect("write the case");
            Case::script(path)
        })
        .collect();
    Scripts(cases, dir)
}

fn compare(tag: &str, cases: &[&str]) {
    let Some(oracle_path) = locate_oracle() else {
        eprintln!("skipping: no reference qjs found (run scripts/setup-oracle.sh)");
        return;
    };
    let scripts = scripts(tag, cases);
    let harness = Harness::new(candidate(), Engine::new("reference", oracle_path));
    let report = harness.run(&scripts.0);
    assert!(!report.has_failures(), "{}", report.summary());
}

/// The parameter list has its own environment, and it starts in the dead zone.
#[test]
fn the_parameter_list_is_its_own_scope() {
    compare(
        "tdz",
        &[
            // A default that reads its own parameter: uninitialised, not `undefined`.
            "function f(a = a){ return a } try { f() } catch (e) { print(e.constructor.name) }",
            // …and neither does a *later* parameter exist yet.
            "function f(x = y, y){ return x } try { f() } catch (e) { print(e.constructor.name) }",
            // An earlier parameter is initialised by the time a later default runs.
            "function f(a = 1, b = a){ return b } print(f())",
            "function f(a = 1, p = () => a){ return [a, p()] } print(JSON.stringify(f()))",
            // A default may reference an enclosing binding of the same name.
            "var a = 5; function f(b = a){ return b } print(f())",
            // A write inside a default reaches the parameter, not the body — the body still
            // sees the argument it was given.
            "function f(a = 1, b = (a = 5)){ return a } print(f())",
            // The body's own writes do reach the argument the caller passed.
            "function f(a = 1){ a = 9; return a } print(f())",
            // A pattern default counts as a parameter expression, so the same rules apply.
            "function f({a = a}) { return a } try { f({}) } catch (e) { print(e.constructor.name) }",
            "function f([a = b]) { var b = 2; return a } try { f([]) } catch (e) { print(e.constructor.name) }",
        ],
    );
}

/// `.length` stops at the first substitutable parameter.
#[test]
fn length_counts_required_parameters() {
    compare(
        "length",
        &[
            "print((function(a){}).length)",
            "print((function(a = 1){}).length)",
            "print((function(a, b = 1){}).length)",
            "print((function(a = 1, b){}).length)",
            "print((function({a}){}).length)",
            "print((function({a} = {}){}).length)",
            "print((function(...a){}).length)",
            "print((function(a, ...b){}).length)",
            "print(((a = 1) => 0).length)",
        ],
    );
}

/// A block in the body still shadows a parameter; `var` of the same name does not.
#[test]
fn a_block_shadows_the_parameter() {
    compare(
        "shadow",
        &[
            "function f(a){ { let a = 2; print(a) } return a } print(f(1))",
            "function f(a = 1){ { let a = 2; print(a) } return a } print(f())",
            "function f(a = 1){ var a; return a } print(f())",
            "function f(a){ var a = 3; return a } print(f(1))",
            "function f(a = 1){ function a(){} return typeof a } print(f())",
        ],
    );
}

/// `arguments` is unmapped when the list has parameter expressions.
#[test]
fn arguments_is_unmapped_with_parameter_expressions() {
    compare(
        "arguments",
        &[
            "function f(a = 1){ a = 2; return arguments[0] } print(f(7))",
            // The *mapped* case — a plain sloppy parameter reflecting into `arguments` — is
            // not tested: the mapping is not implemented, and it is a separate gap from
            // anything to do with the parameter scope.
            "function f(a = 1){ return arguments.length } print(f())",
            "function f(a = 1){ return Object.prototype.toString.call(arguments) } print(f())",
        ],
    );
}

/// A default that is a named-evaluation form takes the parameter's name; a sequence does not.
#[test]
fn a_parameter_default_names_the_value() {
    compare(
        "names",
        &[
            "function f(a = function(){}){ return a.name } print(f())",
            "function f(a = () => {}){ return a.name } print(f())",
            "function f(a = class {}){ return a.name } print(f())",
            "function f(a = (function(){})){ return a.name } print(f())",
            "function f(a = (0, function(){})){ return JSON.stringify(a.name) } print(f())",
            "function f({a = function(){}}){ return a.name } print(f({}))",
            "function f([a = function(){}]){ return a.name } print(f([]))",
        ],
    );
}
