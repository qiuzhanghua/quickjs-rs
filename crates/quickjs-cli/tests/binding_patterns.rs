//! Differential test: binding patterns, run against the reference.
//!
//! A pattern binds values in three different places — a declaration, a parameter list and a
//! `catch` clause — and each one has quirks that only show up when you look at the value
//! being bound, not merely at whether the binding happened:
//!
//! * a default's value is *named* (`[f = function(){}]` leaves `f.name === "f"`), which is
//!   `NamedEvaluation` and applies to an assignment pattern as well as a binding one;
//! * a `catch` parameter may itself be a pattern, and the names then behave like `let`s;
//! * a member expression is a legal target inside a *destructuring assignment*, including
//!   one in a `for … of` head.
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
        "quickjs-rs-binding-patterns-{tag}-{}",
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

/// An anonymous function or class given as a default takes the name of the target.
#[test]
fn a_default_names_the_value_it_binds() {
    compare(
        "names",
        &[
            // A binding pattern.
            "var { e = function(){} } = {}; print(e.name)",
            "var [ f = function(){} ] = []; print(f.name)",
            "var [ a = () => {} ] = []; print(a.name)",
            "var { c = class {} } = {}; print(c.name)",
            "var { d = function*(){} } = {}; print(d.name)",
            // …and an *assignment* pattern, which does the same since ES2018.
            "var g; [ g = function(){} ] = []; print(g.name)",
            "var h; ({ h = () => {} } = {}); print(h.name)",
            // A member target has no name to give.
            "var o = {}; var { p: o.x = function(){} } = {}; print(JSON.stringify(o.x.name))",
            // A parameter default.
            "function f(a = function(){}) { return a } print(f().name)",
            "function f({a = function(){}} = {}) { return a } print(f().name)",
            "function f([a = () => {}] = []) { return a } print(f().name)",
            // A named function keeps its own name.
            "var i = function j(){}; print(i.name)",
            // The name is not enumerable, writable or configurable.
            "var k = function(){}; var d = Object.getOwnPropertyDescriptor(k, 'name'); print(d.enumerable, d.writable, d.configurable)",
        ],
    );
}

/// A `catch` parameter is a pattern, and its names are ordinary bindings.
#[test]
fn catch_parameters_destructure() {
    compare(
        "catch",
        &[
            "try { throw {a: 1, b: 2} } catch ({a, b: c}) { print(a, c) }",
            "try { throw [1, 2, 3] } catch ([x, ...r]) { print(x, JSON.stringify(r)) }",
            "try { throw {} } catch ({q = 5}) { print(q) }",
            // Note: `catch ({q = 5} = {})` is not tested. A `CatchParameter` takes a
            // pattern but no initialiser, so this compiler rejects it and the reference
            // accepts it; where the reference is more permissive than the grammar, the
            // grammar wins.
            // A name bound by the pattern is visible to a closure the handler creates.
            "try { throw {a: 7} } catch ({a}) { print((() => a)()) }",
            // …and it does not leak into the enclosing scope.
            "try { throw {} } catch ({z}) {} try { z } catch (e) { print(e.constructor.name) }",
            // A bare `catch` and a plain binding still work.
            "try { throw 1 } catch { print('bare') }",
            "try { throw 1 } catch (e) { print('plain', e) }",
            // A destructuring failure inside the handler is reported, not swallowed.
            "try { try { throw null } catch ({a}) {} } catch (e) { print(e.constructor.name) }",
        ],
    );
}

/// A member expression is a legal target in a destructuring *assignment*.
#[test]
fn a_member_expression_can_be_a_pattern_target() {
    compare(
        "member",
        &[
            "var o = {}; [o.x] = [1]; print(o.x)",
            "var o = {}; ({p: o.y} = {p: 2}); print(o.y)",
            "var o = {}; [o.z = 3] = []; print(o.z)",
            "var o = { set w(v) { print('set', v) } }; [o.w = 42] = [23]",
            "var o = {}; for ([o.k = 1] of [[]]) ; print(o.k)",
            "var a = [0, 0]; [a[0], a[1]] = [1, 2]; print(a.join(','))",
        ],
    );
}
