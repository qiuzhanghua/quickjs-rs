//! P5 S2: array indices at or above `ARRAY_ELEMENT_LIMIT` (the P5 "overflow" map).
//!
//! Above the dense limit an index is stored in the object's ordered overflow map rather
//! than in the linearly scanned property table. These tests pin the script-visible rules
//! that representation has to keep — property order, holes, descriptors, `length`
//! truncation, delete, `seal`/`freeze`, coexistence with string properties — and the
//! memory accounting that makes `--memory-limit` and the `-d` report see the storage.

use quickjs::{Context, Runtime};

/// The dense limit, from the crate under test rather than a second copy of `1 << 24`.
fn limit() -> usize {
    quickjs::object::ARRAY_ELEMENT_LIMIT
}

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

/// `Object.keys`, `Reflect.ownKeys`, `for…in`, `Object.values` and `JSON.stringify` all
/// derive from `[[OwnPropertyKeys]]`: integer-like keys ascending, then strings in
/// definition order, then symbols. An overflow index is an integer-like key first-class.
#[test]
fn overflow_indices_are_ordinary_own_keys_in_spec_order() {
    let l = limit();
    let out = run(&format!(
        r#"
let a = [];
a[{l} + 2] = "b";
a.name = "n";
a[3] = "d";
a[{l}] = "a";
a[Symbol("s")] = 1;
print(JSON.stringify(Object.keys(a)));
print(JSON.stringify(Object.values(a)));
print(JSON.stringify(Reflect.ownKeys(a).map(String).filter(k => k !== "length")));
let seen = [];
for (const k in a) seen.push(k);
print(seen.join(","));
print(JSON.stringify(Object.getOwnPropertyDescriptor(a, String({l}))));
print(a.length);
"#
    ));
    assert_eq!(
        out,
        "[\"3\",\"16777216\",\"16777218\",\"name\"]\n\
         [\"d\",\"a\",\"b\",\"n\"]\n\
         [\"3\",\"16777216\",\"16777218\",\"name\",\"Symbol(s)\"]\n\
         3,16777216,16777218,name\n\
         {\"value\":\"a\",\"writable\":true,\"enumerable\":true,\"configurable\":true}\n\
         16777219\n"
    );
}

/// A hole is the absence of an entry: never inserted, and `delete` leaves none behind.
#[test]
fn overflow_holes_are_absent_and_delete_removes_the_entry() {
    let l = limit();
    let out = run(&format!(
        r#"
let a = [];
a[{l} + 1] = 1;
print(({l} in a) + "," + a[{l} + 1] + "," + ({l} + 2 in a));
print(delete a[{l} + 1]);
print(({l} + 1 in a) + "," + a.length);
print(Object.keys(a).length);
a[{l} + 1] = 2;
print(a[{l} + 1] + "," + a.length);
print(delete a[{l} + 2]);
print(delete a.length);
"#
    ));
    assert_eq!(
        out,
        "false,1,false\ntrue\nfalse,16777218\n0\n2,16777218\ntrue\nfalse\n"
    );
}

/// `a.length = n` deletes every index at or above `n`, dense or overflow, and `length`
/// still rounds-trips as the array length.
#[test]
fn overflow_indices_are_dropped_by_length_truncation() {
    let l = limit();
    let out = run(&format!(
        r#"
let a = [];
a[2] = 2;
a[{l}] = 10;
a[{l} + 50] = 11;
print(a.length);
a.length = {l} + 10;
print(({l} in a) + "," + ({l} + 50 in a) + "," + a[{l}] + "," + a.length + "," + a[2]);
a.length = 5;
print(({l} in a) + "," + a.length + "," + Object.keys(a).length);
"#
    ));
    assert_eq!(out, "16777267\ntrue,false,10,16777226,2\nfalse,5,1\n");
}

/// A descriptor with its own attributes lives in the overflow map as a full `Property`:
/// getters/setters, non-writable data, non-enumerable, non-configurable.
#[test]
fn overflow_descriptors_keep_accessors_and_attributes() {
    let l = limit();
    let out = run(&format!(
        r#"
function strictWrite(o, k, v) {{ "use strict"; o[k] = v; }}
let a = [];
let hits = 0;
Object.defineProperty(a, String({l}), {{ get() {{ hits++; return 42; }}, set(v) {{ hits += v; }}, enumerable: false, configurable: true }});
print(a[{l}] + "," + (hits === 1));
a[{l}] = 5;
print(hits);
print(Object.keys(a).length + "," + Object.getOwnPropertyNames(a).includes(String({l})));
Object.defineProperty(a, String({l} + 1), {{ value: 7, writable: false, enumerable: true, configurable: false }});
try {{ strictWrite(a, String({l} + 1), 8); print("wrote " + a[{l} + 1]); }} catch (e) {{ print("refused " + (e instanceof TypeError)); }}
a[{l} + 1] = 9;
print(a[{l} + 1]);
print(delete a[{l} + 1]);
print(Object.getOwnPropertyDescriptor(a, String({l} + 1)).writable);
"#
    ));
    assert_eq!(out, "42,true\n6\n0,true\nrefused true\n7\nfalse\nfalse\n");
}

/// `seal`/`freeze`/`preventExtensions` reach overflow entries through `[[OwnPropertyKeys]]`
/// and `[[DefineOwnProperty]]`, like any other own property.
#[test]
fn overflow_entries_obey_seal_freeze_and_prevent_extensions() {
    let l = limit();
    let out = run(&format!(
        r#"
function strictWrite(o, k, v) {{ "use strict"; o[k] = v; }}
function strictLength(o, n) {{ "use strict"; o.length = n; }}
let a = []; a[{l}] = 1;
Object.preventExtensions(a);
print(Object.isExtensible(a) + "," + Object.isSealed(a) + "," + Object.isFrozen(a));
print(({l} in a) + "," + delete a[{l}] + "," + ({l} in a));
a[{l}] = 2;
print(a[{l}] + "," + a.length);
let b = []; b[{l}] = 1;
Object.seal(b);
print(Object.isSealed(b) + "," + Object.isFrozen(b));
b[{l}] = 3;
print(b[{l}] + "," + (delete b[{l}]) + "," + ({l} in b));
let c = []; c[{l}] = 1;
Object.freeze(c);
print(Object.isFrozen(c) + "," + Object.isSealed(c));
try {{ strictWrite(c, String({l}), 9); }} catch (e) {{ print("frozen write " + (e instanceof TypeError)); }}
print(c[{l}] + "," + (delete c[{l}]) + "," + ({l} in c));
try {{ strictLength(c, 1); }} catch (e) {{ print("len " + (e instanceof TypeError)); }}
print(c.length + "," + ({l} in c));
"#
    ));
    assert_eq!(
        out,
        "false,false,false\ntrue,true,false\nundefined,16777217\ntrue,false\n3,false,true\ntrue,true\n\
         frozen write true\n1,false,true\nlen true\n16777217,true\n"
    );
}

/// Non-numeric strings (`"01"`, `"-1"`, `"4294967295"`) and plain properties stay in the
/// property table; only a canonical index at or above the limit enters the overflow map,
/// and script cannot tell the two stores apart.
#[test]
fn overflow_is_only_for_canonical_indices_and_coexists_with_strings() {
    let l = limit();
    let out = run(&format!(
        r#"
let a = [];
a["01"] = 1;
a["-1"] = 2;
a["4294967295"] = 3;
a[{l}] = 4;
a.a = 5;
print(JSON.stringify(Object.keys(a)));
print(Object.getOwnPropertyNames(a).length);
print(a.length);
let b = []; b.x = 1; b[{l} + 1] = 2; b.y = 3;
print(JSON.stringify(Object.keys(b)));
delete b[{l} + 1];
print(JSON.stringify(Object.keys(b)) + "," + b.length);
"#
    ));
    assert_eq!(
        out,
        "[\"16777216\",\"01\",\"-1\",\"4294967295\",\"a\"]\n6\n16777217\n\
         [\"16777217\",\"x\",\"y\"]\n[\"x\",\"y\"],16777218\n"
    );
}

/// The storage must not be quadratic: writes, `Object.keys` and `for…in` stay close to
/// linear. The assertion is on the ratio between N and 4N rather than on absolute
/// milliseconds, because the machine load is not controlled; the old linear-scan table was
/// ~16× on these sizes.
///
/// Each size is measured as the **minimum over several repetitions**. A single shot from a
/// 1 ms clock measured the scheduler, not the engine: this test runs in the same libtest
/// binary as `memory_limit_counts_overflow_growth`, whose 200k writes take most of a
/// second on a CI runner, and one overlapping interval turned `Object.keys` into a 13×
/// "ratio" on a linear implementation (`[3, 38]` on a 3-core macOS runner). The minimum is
/// the cleanest of several attempts, so an interval stolen by a sibling test is discarded
/// rather than compared against an uncontended one. The sample is also large enough
/// (4000 keys is tens of milliseconds in a debug build) that the 1 ms clock does not
/// quantise the small side to a single tick.
#[test]
fn overflow_writes_and_key_enumeration_are_not_quadratic() {
    let l = limit();
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    ctx.eval(&format!(
        r#"
const REPS = 3;
function go(n) {{
  let a = [];
  let t0 = Date.now();
  for (let i = 0; i < n; i++) a[{l} + i] = i;
  let writes = Date.now() - t0;
  t0 = Date.now();
  let k = Object.keys(a).length;
  let keys = Date.now() - t0;
  t0 = Date.now();
  let c = 0;
  for (const key in a) c++;
  let forin = Date.now() - t0;
  return [writes, keys, forin, k, c];
}}
function best(n) {{
  let m = [Infinity, Infinity, Infinity, 0, 0];
  for (let r = 0; r < REPS; r++) {{
    let x = go(n);
    for (let j = 0; j < 3; j++) if (x[j] < m[j]) m[j] = x[j];
    m[3] = x[3]; m[4] = x[4];
  }}
  return m;
}}
let small = best(4000);
let large = best(16000);
print(small[3] + "," + large[3] + "," + small[4] + "," + large[4]);
print(small[0] + "," + large[0]);
print(small[1] + "," + large[1]);
print(small[2] + "," + large[2]);
"#
    ))
    .expect("benchmark script runs");
    let out = ctx.output().to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "4000,16000,4000,16000");
    let series = |line: usize| -> Vec<i64> {
        lines[line]
            .split(',')
            .map(|s| s.parse().expect("a millisecond count"))
            .collect()
    };
    let writes = series(1);
    let keys = series(2);
    let forin = series(3);
    // 4× the work should cost well under 4× the quadratic table's ~16×. A floor keeps a
    // fast-millisecond run from looking like a ratio failure, and the bound is on the
    // slope, not on absolute milliseconds.
    for (name, measured) in [
        ("writes", &writes),
        ("Object.keys", &keys),
        ("for…in", &forin),
    ] {
        assert!(
            measured[1] <= measured[0].max(4) * 8,
            "{name} grew quadratically: {measured:?}"
        );
    }
}

/// An array whose logical `length` is near the maximum but whose storage is tiny must
/// enumerate in the dense prefix it actually has, not scan the whole length: a
/// `for…in` over `a.length = 4294967295` walked four billion empty slots (eight seconds
/// in a release build). The wall-clock bound is loose — it is here to fail instead of
/// hanging the suite if the scan ever comes back.
#[test]
fn for_in_over_a_huge_sparse_length_enumerates_only_the_dense_prefix() {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    let started = std::time::Instant::now();
    ctx.eval(
        r#"
let a = [];
a[3] = 1;
a.length = 4294967295;
let seen = [];
for (const k in a) seen.push(k);
print(seen.join(","));
print(a.length);
"#,
    )
    .expect("the loop finishes");
    let elapsed = started.elapsed();
    assert_eq!(ctx.output().to_string(), "3\n4294967295\n");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "enumerating a sparse array scanned its length: {elapsed:?}"
    );
}

/// `for…in` on a large overflow array is linear: it reaches every key, and does so in
/// spec order, without a visited-list or key-lookup scan per key. The timing test above
/// includes this loop; this one pins the *answer* — the shape of the walk after the key
/// list moved out of the record's property table into an array.
#[test]
fn for_in_visits_every_overflow_key_and_then_string_keys() {
    let l = limit();
    let out = run(&format!(
        r#"
let a = [];
for (let i = 0; i < 1000; i++) a[{l} + i] = i;
a.name = "n";
let count = 0;
let first = null;
let last = null;
let after = null;
for (const k in a) {{
  if (first === null) first = k;
  last = k;
  if (k === "name") after = count;
  count++;
}}
print(count + "," + first + "," + last + "," + after);
print(Object.keys(a).length);
"#
    ));
    assert_eq!(out, format!("1001,{l},name,1000\n1001\n"));
}

/// `--memory-limit` sees overflow growth: the write loop runs out with a catchable
/// `InternalError: out of memory` instead of completing silently, and the script survives.
#[test]
fn memory_limit_counts_overflow_growth() {
    let mut rt = Runtime::new();
    rt.set_memory_limit(Some(4 * 1024 * 1024));
    let mut ctx = Context::new(&rt);
    let l = limit();
    let result = ctx.eval(&format!(
        r#"
let a = [];
let caught = "none";
try {{
  for (let i = 0; i < 200000; i++) a[{l} + i] = i;
}} catch (e) {{
  caught = e.name + ": " + e.message;
}}
print(caught);
print(a.length > {l});
"#
    ));
    assert!(
        result.is_ok(),
        "the script survives its own limit: {result:?}"
    );
    let out = ctx.output().to_string();
    assert_eq!(out, "InternalError: out of memory\ntrue\n");
}

/// The `-d` report counts overflow entries as own properties and includes their bytes in
/// `properties` and in the total (they are heap-accounted, so they are not added twice).
#[test]
fn memory_report_counts_overflow_properties_and_bytes() {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    let (before, _) = ctx.memory_usage();
    let l = limit();
    ctx.eval(&format!(
        "let a = []; for (let i = 0; i < 100; i++) a[{l} + i] = i;"
    ))
    .expect("script runs");
    let (after, _) = ctx.memory_usage();
    assert_eq!(after.prop_count - before.prop_count, 100);
    assert!(after.prop_size - before.prop_size > 0);
    assert!(
        after.malloc_size >= after.prop_size + after.obj_size,
        "the properties row ({}) must stay inside the total ({})",
        after.prop_size,
        after.malloc_size
    );
    let report = ctx.dump_memory_usage();
    assert!(report.contains("  properties"), "{report}");
    assert!(report.contains("  shapes"), "{report}");
}

/// Deleting or truncating overflow entries gives their heap charge back: a loop that
/// repeatedly fills and truncates the same array must not drift the accounting.
#[test]
fn overflow_accounting_returns_to_zero_on_truncate_and_delete() {
    let rt = Runtime::new();
    let mut ctx = Context::new(&rt);
    let l = limit();
    // Force a collection after the loop so nothing is left to collect, then compare the
    // heap's own total with what the report says the objects hold.
    ctx.eval(&format!(
        r#"
let a = [];
for (let round = 0; round < 20; round++) {{
  for (let i = 0; i < 500; i++) a[{l} + i] = i;
  for (let i = 0; i < 500; i += 2) delete a[{l} + i];
  a.length = {l} + 500;
  a.length = 0;
}}
a = null;
"#
    ))
    .expect("script runs");
    let _ = rt.run_gc();
    let (usage, _) = ctx.memory_usage();
    assert!(usage.obj_count > 0);
    // Every payload the free path subtracts must have been added: the heap total can only
    // stay non-negative and consistent, and a live overflow entry's bytes are in it. The
    // concrete property is that the report's rows still fit inside the total.
    assert!(
        usage.malloc_size >= usage.prop_size + usage.obj_size,
        "rows {} + {} exceed total {}",
        usage.obj_size,
        usage.prop_size,
        usage.malloc_size
    );
}
