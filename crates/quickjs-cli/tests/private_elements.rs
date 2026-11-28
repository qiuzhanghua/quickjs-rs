//! Differential test: private class elements, run against the reference.
//!
//! A `#name` is an ordinary own property whose key is a symbol nothing outside the class can
//! name. That makes three separate claims testable, and each one fails differently:
//!
//! * **it works** — reads, writes, `#x in o`, fields initialised per instance and per class;
//! * **it is invisible** — `Object.getOwnPropertySymbols`, `Reflect.ownKeys`,
//!   `JSON.stringify`, spread and `Object.assign` must not report it;
//! * **it is enforced** — a receiver that is not this class's throws `TypeError`, and the
//!   message names the field.
//!
//! Private *methods* and accessors (brand checks) are a separate mechanism and are not
//! covered here yet; see `docs/m10-plan.md` §2.3.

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
    dir.push(format!("quickjs-rs-private-{tag}-{}", std::process::id()));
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

/// The field exists, per instance and per class, with and without an initialiser.
#[test]
fn a_private_field_is_an_own_property() {
    compare(
        "fields",
        &[
            "class C { #x = 1; get() { return this.#x } } print(new C().get())",
            "class C { #x; set(v) { this.#x = v } get() { return this.#x } } var c = new C(); print(c.get()); c.set(2); print(c.get())",
            // A field with no initialiser is `undefined`, not absent.
            "class C { #x; get() { return this.#x } } print(new C().get())",
            // Two instances get two properties: the value is per object.
            "class C { #x; constructor(v) { this.#x = v } get() { return this.#x } } print(new C(1).get(), new C(2).get())",
            // A static private field lives on the constructor.
            "class C { static #s = 7; static get() { return this.#s } } print(C.get())",
            // Assignment is an expression and yields the value.
            "class C { #x; set(v) { return (this.#x = v) } } print(new C().set(3))",
            // Compound and logical forms read through the same key.
            "class C { #x = 1; bump() { this.#x += 2; return this.#x } } print(new C().bump())",
            "class C { #x = 0; or() { this.#x ||= 5; return this.#x } } print(new C().or())",
            "class C { #x = 1; nullish() { this.#x ??= 5; return this.#x } } print(new C().nullish())",
            // `#x in o`, including on an object that is not this class's.
            "class C { #x = 1; has(o) { return #x in o } } var c = new C(); print(c.has(c), c.has({}))",
        ],
    );
}

/// Nothing outside the class can name the key, so nothing outside can see it.
#[test]
fn a_private_field_is_invisible() {
    compare(
        "invisible",
        &[
            "class C { #x = 1 } var c = new C(); print(Object.getOwnPropertySymbols(c).length)",
            "class C { #x = 1 } var c = new C(); print(Reflect.ownKeys(c).length)",
            "class C { #x = 1 } var c = new C(); print(Object.getOwnPropertyNames(c).length)",
            "class C { #x = 1 } var c = new C(); print(JSON.stringify(c))",
            "class C { #x = 1 } var c = new C(); print(JSON.stringify({...c}))",
            "class C { #x = 1 } var c = new C(); print(Object.keys(Object.assign({}, c)).length)",
            "class C { #x = 1 } var c = new C(); for (var k in c) print('key', k); print('done')",
            // A public field next to it is still visible, so the filter is not blanket.
            "class C { #x = 1; y = 2 } var c = new C(); print(JSON.stringify(c))",
            // A symbol a script *can* name is unaffected.
            "var s = Symbol('s'); class C { [s] = 1 } var c = new C(); print(Object.getOwnPropertySymbols(c).length, c[s])",
        ],
    );
}

/// A receiver that is not this class's throws, and the message names the field.
#[test]
fn the_receiver_is_enforced() {
    compare(
        "enforced",
        &[
            "class C { #x = 1; get() { return this.#x } } try { new C().get.call({}) } catch (e) { print(e.name, e.message) }",
            // Not even a subclass instance that skipped the initialiser: `#x` is only
            // created by `C`'s own field initialiser.
            "class C { #x = 1; get() { return this.#x } } class D extends C { constructor() { super() } } try { new C().get.call(Object.create(D.prototype)) } catch (e) { print(e.name, e.message) }",
            // Writing to an object without the field throws too.
            "class C { #x = 1; set(v) { this.#x = v } } try { new C().set.call({}, 1) } catch (e) { print(e.name, e.message) }",
            // `#x in` on a non-object is a TypeError about the `in` operand, not the field.
            "class C { #x = 1; has(o) { return #x in o } } try { new C().has(1) } catch (e) { print(e.name, e.message) }",
        ],
    );
}

/// The class-scope binding is per class body, so two classes with the same `#name` are
/// independent — which is the point of keying on a symbol rather than a string.
#[test]
fn same_name_in_two_classes_is_two_fields() {
    compare(
        "independent",
        &[
            "class A { #x = 1; get() { return this.#x } } class B { #x = 2; get() { return this.#x } } print(new A().get(), new B().get())",
            // And a subclass' `#x` is a different field from its parent's.
            "class A { #x = 1; a() { return this.#x } } class B extends A { #x = 2; b() { return this.#x } } var b = new B(); print(b.a(), b.b())",
            // `#x in o` answers about *this* class's `#x` only.
            "class A { #x = 1; hasX(o) { return #x in o } } class B { #x = 1 } print(new A().hasX(new A()), new A().hasX(new B()))",
        ],
    );
}

/// The early errors a private name adds.
#[test]
fn the_early_errors_hold() {
    compare(
        "early-errors",
        &[
            "class C { #x; #x }",
            "class C { #x(); }",
            "class C { m() { return this.#missing } }",
            "class C { m() { return #missing in {} } }",
            "#x in {}",
            "class C { m() { return this.#x } }",
            "class C { #x } this.#x",
        ],
    );
}

/// Private fields coexist with an ordinary constructor, `super()` and static blocks.
#[test]
fn fields_meet_the_rest_of_the_class() {
    compare(
        "integration",
        &[
            "class C { #x = 1; constructor() { print('ctor sees', this.#x) } } new C()",
            "class B {} class C extends B { #x = 1; constructor() { super(); print('after super', this.#x) } } new C()",
            "class C { static #s = 1; static { this.t = this.#s } } print(C.t)",
            "class C { #x = 1; static y = 2; get() { return this.#x } } print(new C().get(), C.y)",
        ],
    );
}
