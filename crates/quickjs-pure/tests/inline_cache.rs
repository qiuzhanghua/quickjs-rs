//! The property inline cache must never answer a value the slow path would not.
//!
//! `Interp::read_field_cached` remembers own data properties *and* prototype hits. The
//! second kind is what makes `a.push(i)` cheap — `push` lives on `Array.prototype`, so
//! without it every method call walked the chain and compared ~40 names.
//!
//! A cache is a wrong-answer machine unless every way the answer can change invalidates
//! it, so each test below changes something *between* two lookups that hit the same cache
//! entry. Every expected value was taken from the reference implementation
//! (`oracle/quickjs-master/qjs`) on the release this port tracks.
//!
//! ## Why the shape of these tests matters
//!
//! The cache slot is derived from the object's address, the key **and the bytecode site**
//! (`Interp::field_cache_slot`). Two syntactically separate `o.x` expressions are two
//! sites and two slots, so priming one and reading the other would pass even with the
//! invalidation guard removed entirely — the second read would simply miss. Each test
//! therefore reads through *one* function, called many times, which is the only shape
//! that can observe a stale hit. (Verified by breaking the guard on purpose: with a
//! one-level-only check and separate sites, all of these still passed.)

fn eval(source: &str) -> String {
    let rt = quickjs::Runtime::new();
    let mut ctx = quickjs::Context::new(&rt);
    match ctx.eval(source) {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{source:?} failed: {error}\noutput so far:\n{}",
            ctx.output()
        ),
    }
}

/// Prime one property site `n` times, run `mutate`, then read through the *same* site.
///
/// `setup` must define whatever `read_expr` and `mutate` refer to. The read expression
/// lives inside one function, so that every call — priming and final — executes one
/// `get_field` at one bytecode site, and therefore one cache slot.
fn probe_after(setup: &str, prime: usize, mutate: &str, read_expr: &str) -> String {
    eval(&format!(
        "{setup}
         function probe() {{ return {read_expr}; }}
         for (var i = 0; i < {prime}; i++) probe();
         {mutate}
         print(probe());"
    ))
}

#[test]
fn a_shadowing_property_on_an_intermediate_prototype_is_seen() {
    // The cached entry says "level 2 answers"; adding `m` to level 1 must shadow it.
    // This is the case a single-level guard misses, and the reason the cache records the
    // whole walked chain rather than only the object that answered.
    assert_eq!(
        probe_after(
            "function f(){ return 1; }
             var base = { m: f };
             var mid = Object.create(base);
             var leaf = Object.create(mid);",
            200,
            "mid.m = function () { return 2; };",
            "leaf.m()"
        ),
        "2\n"
    );
}

#[test]
fn deleting_the_shadowing_property_falls_back_to_the_cached_one() {
    let source = "var base = { m: function () { return 1; } };\n\
         var mid = Object.create(base);\n\
         var leaf = Object.create(mid);\n\
         function probe() { return leaf.m(); }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         mid.m = function () { return 2; };\n\
         probe();\n\
         delete mid.m;\n\
         print(probe());";
    assert_eq!(eval(source), "1\n");
}

#[test]
fn replacing_a_data_property_with_an_accessor_runs_the_getter() {
    // A same-length redefinition does *not* move `props_len`, so the length guard alone
    // would keep serving the old value. `cached_data_property` refusing an accessor is
    // what saves it.
    assert_eq!(
        probe_after(
            "var proto = { m: function () { return 1; } };
             var o = Object.create(proto);",
            200,
            "Object.defineProperty(proto, 'm', { get: function () { return 99; } });",
            "o.m"
        ),
        "99\n"
    );
}

#[test]
fn a_getter_caches_nothing_and_receives_the_receiver_as_this() {
    let source = "var proto = { get v() { return this.tag; } };\n\
         var o = Object.create(proto);\n\
         o.tag = 'mine';\n\
         function probe() { return o.v; }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         print(probe());";
    assert_eq!(eval(source), "mine\n");
}

#[test]
fn overriding_array_prototype_push_is_seen() {
    // The real-world shape `array:push` exercises: the cache entry points at
    // `Array.prototype`'s `push`, and replacing it must not keep calling the old one.
    // Both loops call `push` from the same site inside `fill`.
    let source = "function fill(a, n) { for (var i = 0; i < n; i++) a.push(i); }\n\
         var a = []; fill(a, 200);\n\
         var original = Array.prototype.push;\n\
         Array.prototype.push = function (v) { return original.call(this, v * 2); };\n\
         var b = []; fill(b, 200);\n\
         Array.prototype.push = original;\n\
         print(b[3]);";
    assert_eq!(eval(source), "6\n");
}

#[test]
fn a_missing_property_is_not_cached_as_undefined() {
    let source = "var o = {};\n\
         function probe() { return o.nope; }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         Object.setPrototypeOf(o, { nope: 'now' });\n\
         print(probe());";
    assert_eq!(eval(source), "now\n");
}

#[test]
fn a_chain_deeper_than_the_cache_holds_still_answers() {
    // Five links, the cache remembers three: the lookup is simply never recorded, and
    // every read walks. Correctness must not depend on the chain fitting.
    let source = "var a = { k: 'A' };\n\
         var b = Object.create(a), c = Object.create(b),\n\
             d = Object.create(c), e = Object.create(d);\n\
         function probe() { return e.k; }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         print(probe());";
    assert_eq!(eval(source), "A\n");
}

#[test]
fn own_properties_still_shadow_the_prototype_and_cache() {
    let source = "var proto = { tag: 'proto' };\n\
         var o = Object.create(proto);\n\
         o.tag = 'own';\n\
         function probe() { return o.tag; }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         o.tag = 'changed';\n\
         print(probe());";
    assert_eq!(eval(source), "changed\n");
}

#[test]
fn changing_the_prototype_itself_invalidates_the_entry() {
    // `Object.setPrototypeOf` swaps the whole link, which must not leave the old
    // prototype's answer in place.
    let source = "var first = { m: function () { return 1; } };\n\
         var second = { m: function () { return 2; } };\n\
         var o = Object.create(first);\n\
         function probe() { return o.m(); }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         Object.setPrototypeOf(o, second);\n\
         print(probe());";
    assert_eq!(eval(source), "2\n");
}

#[test]
fn array_elements_do_not_go_through_the_property_cache() {
    // `a[i]` has its own fast path (`Interp::fast_array_get`); this pins that the two
    // paths agree, including on a hole falling through to the prototype.
    let source = "var a = [7, 8, 9];\n\
         Array.prototype[0] = 'proto';\n\
         var b = []; b[1] = 1;\n\
         function probe() { return a[1] + ',' + b[0]; }\n\
         for (var i = 0; i < 200; i++) probe();\n\
         print(probe());\n\
         delete Array.prototype[0];";
    assert_eq!(eval(source), "8,proto\n");
}
