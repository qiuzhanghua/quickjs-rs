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
//! Private *methods* and accessors are a fourth claim: they are not properties at all. The
//! class keeps each body in a class-scope binding and marks the instances it builds with a
//! *brand*; a use site checks the receiver for that brand before running. So the tests below
//! also cover "an object that never ran the class's initialiser cannot use them", including
//! an object built from the class's own prototype.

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

/// A private method is a class-scope function, not a property: reading it yields the
/// function, calling it binds `this`, and nothing enumerable appears anywhere.
#[test]
fn a_private_method_is_a_scope_binding() {
    compare(
        "methods",
        &[
            "class C { #m() { return 1 } call() { return this.#m() } } print(new C().call())",
            // `this.#m` without a call is the function itself, and it is the *same* function
            // for every instance: there is one body, not one per object.
            "class C { #m() {} get() { return this.#m } } var a = new C(), b = new C(); print(typeof a.get(), a.get() === b.get())",
            "class C { #m() {} get() { return this.#m } } print(new C().get().name)",
            // `this` inside the body is the receiver, so a private method is a real method.
            "class C { #m() { return this.v } constructor() { this.v = 7 } call() { return this.#m() } } print(new C().call())",
            // Async, generator and async-generator private methods.
            "class C { async #m() { return 1 } call() { return this.#m() } } new C().call().then(v => print('async', v))",
            "class C { *#g() { yield 1 } call() { return this.#g().next().value } } print(new C().call())",
            // A static private method lives on the class, not on instances.
            "class C { static #m() { return 1 } static call() { return this.#m() } } print(C.call())",
            // `#m in o` asks the brand question, not the property question.
            "class C { #m() {} has(o) { return #m in o } } var c = new C(); print(c.has(c), c.has({}))",
            // Recursion through a private method keeps the one binding.
            "class C { #down(n) { return n <= 0 ? 0 : 1 + this.#down(n - 1) } depth(n) { return this.#down(n) } } print(new C().depth(4))",
        ],
    );
}

/// A private accessor is a pair of scope bindings, and reading or writing it is a call.
#[test]
fn a_private_accessor_is_a_call() {
    compare(
        "accessors",
        &[
            "class C { #v = 1; get #a() { return this.#v } set #a(x) { this.#v = x } get() { return this.#a } set(x) { this.#a = x } } var c = new C(); print(c.get()); c.set(5); print(c.get())",
            // A getter alone is readable and not writable.
            "class C { get #a() { return 1 } get() { return this.#a } } print(new C().get())",
            "class C { get #a() { return 1 } set(x) { this.#a = x } } try { new C().set(1) } catch (e) { print(e.name, e.message) }",
            // A setter alone is writable and not readable.
            "class C { #v = 0; set #a(x) { this.#v = x } get() { return this.#v } set(x) { this.#a = x } } var c = new C(); c.set(3); print(c.get())",
            "class C { set #a(x) {} get() { return this.#a } } try { new C().get() } catch (e) { print(e.name, e.message) }",
            // Assignment yields the value and compound forms read through the getter.
            "class C { #v = 1; get #a() { return this.#v } set #a(x) { this.#v = x } set(x) { return (this.#a = x) } } print(new C().set(9))",
            "class C { #v = 1; get #a() { return this.#v } set #a(x) { this.#v = x } bump() { this.#a += 2; return this.#a } } print(new C().bump())",
            "class C { #v = 0; get #a() { return this.#v } set #a(x) { this.#v = x } or() { this.#a ||= 4; return this.#a } } print(new C().or())",
            "class C { #v = 1; get #a() { return this.#v } set #a(x) { this.#v = x } inc() { this.#a++; return this.#a } } print(new C().inc())",
            // Static private accessors live on the class.
            "class C { static #v = 2; static get #a() { return this.#v } static get() { return this.#a } } print(C.get())",
        ],
    );
}

/// The brand is what makes `#m()` refuse an object the class did not build.
#[test]
fn the_brand_is_required() {
    compare(
        "brand",
        &[
            "class C { #m() { return 1 } call() { return this.#m() } } try { new C().call.call({}) } catch (e) { print(e.name, e.message) }",
            // Not even the class's own prototype, which carries the brand *symbol* but has
            // never run the initialiser — the mark is on instances.
            "class C { #m() { return 1 } call() { return this.#m() } } try { new C().call.call(C.prototype) } catch (e) { print(e.name, e.message) }",
            "class C { static #m() { return 1 } static call() { return this.#m() } } try { C.call.call(C.prototype) } catch (e) { print(e.name, e.message) }",
            // A subclass instance carries its parent's brand too, so the parent's private
            // members still work on it.
            "class B { #m() { return 'b' } call() { return this.#m() } } class D extends B {} print(new D().call())",
            // Two classes with the same private name have two brands.
            "class A { #m() { return 'a' } call() { return this.#m() } } class B { #m() { return 'b' } call() { return this.#m() } } var b = new B(); try { new A().call.call(b) } catch (e) { print(e.name, e.message) }",
            // An object that is not extensible cannot be branded.
            "class C { #m() {} } var o = Object.preventExtensions({}); try { C.prototype.constructor.call(o) } catch (e) { print('ctor', e.name) }",
        ],
    );
}

/// Private methods and accessors coexist with an ordinary constructor, `super()` and static blocks.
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
