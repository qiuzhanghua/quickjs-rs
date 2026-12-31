//! Own-property enumeration of a plain object with many string keys.
//!
//! `Object.keys`/`values`/`entries`, `Object.assign`, object spread, `JSON.stringify`,
//! `Object.freeze`/`isFrozen` and `Object.getOwnPropertyDescriptors` all walk
//! `[[OwnPropertyKeys]]` and then ask `[[GetOwnProperty]]` for every key as they reach
//! it. Before the property-table snapshot (`PropertySnapshot`), each of those asks was a
//! linear scan of the `props` vector, so walking an object with N string properties was
//! O(N²): `Object.keys` over 8k/16k/32k keys measured 73 / 260 / 1306 ms (and `values`,
//! `entries`, `JSON.stringify` about twice that). These tests pin the two things that
//! fix has to keep:
//!
//! * the answer — enumerability is still decided **per key as it is reached**, so a
//!   getter that deletes or makes a later key non-enumerable must not be papered over; and
//! * the cost — growing the object 4× must not grow any of those walks ~16×.

use quickjs::{Context, Runtime};

fn run(source: &str) -> String {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    match ctx.eval(source) {
        Ok(_) => ctx.output().to_string(),
        Err(error) => panic!(
            "{source:?} failed: {error}\noutput so far: {}",
            ctx.output()
        ),
    }
}

#[test]
fn enumerable_walks_over_many_string_keys_are_not_quadratic() {
    let out = run(r#"
const REPS = 3;
function go(n) {
  let o = {};
  for (let i = 0; i < n; i++) o["k" + i] = i;
  let t0 = Date.now();
  let a = Object.keys(o).length;
  let keys = Date.now() - t0;
  t0 = Date.now();
  let b = Object.values(o).length;
  let values = Date.now() - t0;
  t0 = Date.now();
  let c = Object.entries(o).length;
  let entries = Date.now() - t0;
  t0 = Date.now();
  let e = JSON.stringify(o).length;
  let json = Date.now() - t0;
  return [keys, values, entries, json, a, b, c, e];
}
function best(n) {
  let m = null;
  for (let r = 0; r < REPS; r++) {
    let x = go(n);
    if (m === null) m = x;
    for (let j = 0; j < 4; j++) if (x[j] < m[j]) m[j] = x[j];
    for (let j = 4; j < x.length; j++) if (m[j] !== x[j]) m[j] = -1;
  }
  return m;
}
let small = best(4000);
let large = best(16000);
print(small.join(","));
print(large.join(","));
"#);
    let lines: Vec<&str> = out.lines().collect();
    let parse = |line: &str| -> Vec<i64> {
        line.split(',')
            .map(|s| s.parse().expect("a number"))
            .collect()
    };
    let small = parse(lines[0]);
    let large = parse(lines[1]);
    // The counts are 4× the small ones at the large size (all equal to N), and the
    // `-1` disagreement marker never fired.
    assert_eq!(&small[4..7], &[4000, 4000, 4000][..]);
    assert_eq!(&large[4..7], &[16000, 16000, 16000][..]);
    assert!(small[7] > 0 && large[7] > 0, "JSON output empty");
    // 4× the work must cost far under the ~16× a per-key linear scan costs. The floor
    // (4 ms) keeps a run below the clock's resolution from failing on the ratio, and
    // the 8× ceiling sits between linear (4×) and quadratic (16×).
    // `Object.assign`/object spread are not timed here: building the *target* object
    // inserts N keys, and inserting one key scans the target's `props` — a separate
    // quadratic (property insertion, not enumeration) that the snapshot does not touch.
    for (name, index) in [
        ("Object.keys", 0),
        ("Object.values", 1),
        ("Object.entries", 2),
        ("JSON.stringify", 3),
    ] {
        let (a, b) = (small[index], large[index]);
        assert!(
            b <= a.max(4) * 8,
            "{name} grew quadratically: {a} -> {b} ms"
        );
    }
}

/// A getter that makes a later key non-enumerable **while the value walk is in
/// progress** still wins: `EnumerableOwnProperties` snapshots the key list and re-asks
/// `[[GetOwnProperty]]` per key as it reaches it. `Object.keys` alone never reads a
/// value, so its answer is taken before the getter runs — the fresh object per line
/// keeps those two cases apart.
#[test]
fn getter_making_a_later_key_non_enumerable_is_observed() {
    let out = run(r#"
const make = () => ({
  a: "A",
  get b() { Object.defineProperty(this, "c", { enumerable: false }); return "B"; },
  c: "C",
});
print(Object.values(make()).length);
print(Object.entries(make()).map(e => e.join("=")).join(","));
print(Object.assign({}, make()).c);
print(({...make()}).c);
const last = make();
Object.values(last);
print(Object.getOwnPropertyDescriptor(last, "c").enumerable);
"#);
    assert_eq!(out, "2\na=A,b=B\nundefined\nundefined\nfalse\n");
}

/// A getter that deletes a later key still removes it from a walk that has already taken
/// its key list. The slot snapshot must not resurrect a key that no longer exists: after
/// the delete the `props` epoch has moved and the key is re-asked for real.
#[test]
fn getter_deleting_a_later_key_removes_it_from_the_walk() {
    let out = run(r#"
const make = () => ({
  a: 1,
  get b() { delete this.c; return 2; },
  c: 3,
  d: 4,
});
print(Object.keys(make()).join(","));
print(Object.values(make()).join(","));
print(Object.assign({}, make()).c, ({...make()}).c, JSON.stringify(make()));
"#);
    assert_eq!(
        out,
        "a,b,c,d\n1,2,4\nundefined undefined {\"a\":1,\"b\":2,\"d\":4}\n"
    );
}

/// A getter that *adds* a key while the walk is in progress does not have that key in the
/// snapshot's key list; the walk still finishes over the original keys, and the added key
/// is reachable afterwards.
#[test]
fn getter_adding_a_key_does_not_extend_the_walk() {
    let out = run(r#"
const make = () => ({ a: 1, get b() { this.z = 9; return 2; }, c: 3 });
const o = make();
print(Object.values(o).join(","), Object.keys(o).join(","), o.z);
"#);
    assert_eq!(out, "1,2,3 a,b,c,z 9\n");
}

/// The snapshot only fast-paths an ordinary object's `props` table. A proxy's traps must
/// still run once per key in the observable order (`ownKeys, getOwnPropertyDescriptor:k,
/// get:k, …`), and `Object.assign` copies symbol keys too.
#[test]
fn proxy_traps_and_symbol_keys_keep_their_order() {
    let out = run(r#"
let log = [];
let target = { a: 1, b: 2 };
let proxy = new Proxy(target, {
  ownKeys() { log.push("ownKeys"); return ["a", "b"]; },
  getOwnPropertyDescriptor(t, k) {
    log.push("gOPD:" + k);
    return Object.getOwnPropertyDescriptor(t, k);
  },
  get(t, k) { log.push("get:" + k); return t[k]; },
});
let values = Object.values(proxy);
print(values.join(","));
print(log.join("|"));
let sym = Symbol("s");
let source = { x: 1, [sym]: 2 };
let copy = Object.assign({}, source);
print(copy.x, copy[sym], Object.keys(source).join(","));
print(Object.keys({...source}).join(","), ({...source})[sym]);
"#);
    assert_eq!(out, "1,2\nownKeys|gOPD:a|get:a|gOPD:b|get:b\n1 2 x\nx 2\n");
}

/// `Object.freeze` / `isFrozen` walk every own key through `[[GetOwnProperty]]` and
/// `[[DefineOwnProperty]]`; the result must still be a frozen object whose every key is
/// non-configurable and non-writable, and an array's elements and `length` must be
/// handled by the elements half of `SetIntegrityLevel`.
#[test]
fn freeze_and_is_frozen_over_many_keys_still_work() {
    let out = run(r#"
let o = {};
for (let i = 0; i < 100; i++) o["k" + i] = i;
Object.freeze(o);
let d = Object.getOwnPropertyDescriptor(o, "k9");
print(Object.isFrozen(o), Object.keys(o).length, d.writable, d.configurable);
let a = [1, 2, 3];
a.extra = 1;
Object.seal(a);
print(Object.isSealed(a), Object.isFrozen(a), Object.keys(a).join(","));
Object.freeze(a);
print(Object.isFrozen(a), Object.keys(a).join(","));
"#);
    assert_eq!(
        out,
        "true 100 false false\ntrue false 0,1,2,extra\ntrue 0,1,2,extra\n"
    );
}

/// `Object.getOwnPropertyDescriptors` reads every descriptor in one walk; its result must
/// hold the same attributes as `getOwnPropertyDescriptor` for a non-enumerable and an
/// accessor property, and an overflow index on an array must appear too (after the dense
/// keys, in ascending index order, with `length` in the string half).
#[test]
fn get_own_property_descriptors_matches_the_single_key_reads() {
    let l = quickjs::object::ARRAY_ELEMENT_LIMIT;
    let out = run(&format!(
        r#"
let o = {{ a: 1, get b() {{ return 2; }} }};
Object.defineProperty(o, "hidden", {{ value: 3, enumerable: false }});
let d = Object.getOwnPropertyDescriptors(o);
print(Object.keys(d).join(","));
print(d.a.value, d.hidden.value, d.hidden.enumerable, typeof d.b.get, "value" in d.b);
let a = [];
a[{l} + 1] = 5;
let da = Object.getOwnPropertyDescriptors(a);
print(Object.keys(da).join(","), da[{l} + 1].value, da.length.writable);
"#
    ));
    assert_eq!(
        out,
        format!(
            "a,b,hidden\n1 3 false function false\n{},length 5 true\n",
            l + 1
        )
    );
}
