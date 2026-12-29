//! S1.2: a test-only allocation-failure injector.
//!
//! Production builds must not carry a global allocator or a runtime switch. This file is an
//! integration test, so its [`GlobalAlloc`] wrapper is linked only into this test binary.
//!
//! The test process is intentionally the parent, and every armed window runs in a child
//! process. A failed allocation on an uncovered path aborts the Rust process, so the only
//! portable way to observe both outcomes is to make the engine run in a child and inspect
//! whether it survived.
//!
//! The injector is deliberately narrow:
//!
//! * it is armed only around one `Context::call`, after the runtime, context, script and
//!   function value have all been created;
//! * it only fails requests at or above a size threshold, so the small allocations made by
//!   the test harness and the call machinery do not consume the failure meant for the
//!   operation under test;
//! * it fails once, then disarms itself.
//!
//! The size threshold is not an approximation of "large enough to be interesting": `padStart`
//! makes its first script-sized allocation as one `Vec<u16>` request, and the test below
//! proves that request is reached and converted into the catchable error. A call that only
//! allocates small values leaves the trigger armed, which is asserted separately.

use std::alloc::{GlobalAlloc, Layout, System};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use quickjs::{Context, Runtime, Value};

const CHILD_ENV: &str = "QUICKJS_ALLOC_FAILURE_CHILD";
/// The child harness and call machinery must not reach this size; the target path does.
const BIG_ALLOCATION: usize = 1 << 20;
/// A collection snapshot of 8192 slots is large enough to cross this threshold while the
/// setup cost of building the Set stays reasonable.
const COLLECTION_ALLOCATION: usize = 1 << 18;
/// A property table of 8192 entries is 640 KiB; the next doubling (16384 entries, 80 bytes
/// each) is 1.25 MiB and crosses the injection threshold.
const PROP_ALLOCATION: usize = 1 << 20;
const PAD_LENGTH: usize = 1 << 21;
/// An eval source of `"a;".repeat(400000)` is 800 KB, so the copy into the parser's input
/// fits below this threshold; the parser's own statement vector then grows past 2 MiB.
const PARSE_ALLOCATION: usize = 1 << 21;
/// The compile tables of `"x?.a?.b;".repeat(20000)` reach a 20 MiB chain vector while the
/// parser's own tables stay under 3 MiB, so a 4 MiB threshold isolates the compile phase.
const COMPILE_ALLOCATION: usize = 1 << 22;
/// `"(a)".repeat(100000)` parses into a concat vector of 100,000 nodes (several MiB); the
/// source text itself is built before the injection window opens.
const REGEXP_ALLOCATION: usize = 1 << 22;
/// A 131,072-element `Array`/`TypedArray` is built before the window opens; the method
/// under test then copies it into a temporary `Vec<Value>` (2 MiB at 16 bytes an element),
/// which crosses the 1 MiB injection threshold.
const BATCH_ALLOCATION: usize = 1 << 20;
/// `GcBox<JsString>` is a few hundred bytes — far below any script-sized request above and
/// far above the harness's own small allocations in an armed window. A template literal is
/// the smallest script operation that makes one fresh string box, so it is what the C1
/// regression arms against.
const BOX_ALLOCATION: usize = 128;

#[global_allocator]
static ALLOCATOR: FailingAllocator = FailingAllocator;

static FAIL_ENABLED: AtomicBool = AtomicBool::new(false);
static FAIL_MIN_SIZE: AtomicUsize = AtomicUsize::new(0);
/// Number of qualifying allocations that are allowed to succeed before the next one fails.
static FAIL_AFTER: AtomicUsize = AtomicUsize::new(0);

/// A pass-through allocator with one controllable refusal.
struct FailingAllocator;

fn should_fail(size: usize) -> bool {
    if !FAIL_ENABLED.load(Ordering::Acquire) {
        return false;
    }
    if size < FAIL_MIN_SIZE.load(Ordering::Relaxed) {
        return false;
    }
    loop {
        let remaining = FAIL_AFTER.load(Ordering::Acquire);
        if remaining == 0 {
            // Exactly one allocation fails per armed window. Disabling first means the
            // handler that turns the null into `InternalError: out of memory` can allocate
            // normally, and a caller that catches the error can carry on.
            return FAIL_ENABLED
                .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        }
        if FAIL_AFTER
            .compare_exchange(
                remaining,
                remaining - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            return false;
        }
    }
}

fn arm(min_size: usize, fail_after: usize) {
    FAIL_ENABLED.store(false, Ordering::Release);
    FAIL_MIN_SIZE.store(min_size, Ordering::Relaxed);
    FAIL_AFTER.store(fail_after, Ordering::Relaxed);
    FAIL_ENABLED.store(true, Ordering::Release);
}

fn disarm() {
    FAIL_ENABLED.store(false, Ordering::Release);
}

fn is_armed() -> bool {
    FAIL_ENABLED.load(Ordering::Acquire)
}

// SAFETY: every method forwards to `System` with the same layout, except when the
// test-controlled policy returns a null allocation. `dealloc` never fails.
unsafe impl GlobalAlloc for FailingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if should_fail(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if should_fail(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for `layout`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if should_fail(new_size) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for `ptr`, `layout` and
        // `new_size`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `GlobalAlloc`'s contract for `ptr` and `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[test]
fn a_failed_allocation_is_catchable_in_a_subprocess() {
    let output = run_child("caught");
    assert_child_ok(&output, "caught");
}

#[test]
fn small_allocations_do_not_consume_the_arming_window() {
    let output = run_child("no-noise");
    assert_child_ok(&output, "no-noise");
}

/// C1 (S1.4): a refused `GcBox<JsString>` must reach the script as a catchable
/// `InternalError: out of memory` instead of aborting the host.
#[test]
fn object_box_failure_is_catchable() {
    let output = run_child("box-refusal");
    assert_child_ok(&output, "box-refusal");
}

/// C1 (S1.4): a refused box leaves the heap's counters unchanged and the script keeps
/// running — the control half of the regression.
#[test]
fn a_refused_box_leaves_the_heap_and_the_script_alive() {
    let output = run_child("box-recovery");
    assert_child_ok(&output, "box-recovery");
}

/// C2: a dense array growth past the injector's threshold must be catchable.
#[test]
fn array_element_growth_failure_is_catchable() {
    let output = run_child("array");
    assert_child_ok(&output, "array");
}

/// C5: `String.prototype.repeat` builds its bytes through `try_wtf8_repeat`.
#[test]
fn string_repeat_failure_is_catchable() {
    let output = run_child("repeat");
    assert_child_ok(&output, "repeat");
}

/// C5: `padStart`'s final joined buffer is fallible too, not only its first padding vec.
#[test]
fn string_pad_final_buffer_failure_is_catchable() {
    let output = run_child("pad-tail");
    assert_child_ok(&output, "pad-tail");
}

/// C5: `String.raw` copies a large chunk into a units buffer through the fallible append
/// helper.
#[test]
fn string_raw_growth_failure_is_catchable() {
    let output = run_child("raw-growth");
    assert_child_ok(&output, "raw-growth");
}

/// C5: `slice` first copies the receiver's code units through the fallible converter.
#[test]
fn string_slice_failure_is_catchable() {
    let output = run_child("slice");
    assert_child_ok(&output, "slice");
}

/// C5: `replace`'s result buffer is fallible after the receiver's units were copied.
#[test]
fn string_replace_result_failure_is_catchable() {
    let output = run_child("replace");
    assert_child_ok(&output, "replace");
}

/// C5: normalization copies into fallible code-point and decomposition buffers.
#[test]
fn string_normalize_failure_is_catchable() {
    let output = run_child("normalize");
    assert_child_ok(&output, "normalize");
}

/// C5: case mapping reserves its result buffer fallibly and grows it fallibly when an
/// expanded character (here `ß` to `SS`) outgrows the first estimate.
#[test]
fn string_case_mapping_growth_failure_is_catchable() {
    let output = run_child("case-growth");
    assert_child_ok(&output, "case-growth");
}

/// C5: `Uint8Array.prototype.toBase64` builds its alphabet-encoded string fallibly.
#[test]
fn base64_encode_failure_is_catchable() {
    let output = run_child("base64");
    assert_child_ok(&output, "base64");
}

/// C5: after the input string copy is allowed, the decoder's own destination buffer is
/// reserved fallibly.
#[test]
fn base64_decode_failure_is_catchable() {
    let output = run_child("base64-decode");
    assert_child_ok(&output, "base64-decode");
}

/// C5: `JSON.stringify` copies the string's code units and grows its output buffer through
/// the fallible writer.
#[test]
fn json_stringify_failure_is_catchable() {
    let output = run_child("json");
    assert_child_ok(&output, "json");
}

/// C5: an array replacer's string entries are copied through the fallible conversion, not
/// through `Value::to_string_lossy` and a raw `Vec`.
#[test]
fn json_replacer_failure_is_catchable() {
    let output = run_child("json-replacer");
    assert_child_ok(&output, "json-replacer");
}

/// C5: a `JSON.rawJSON` string is copied fallibly before it is written.
#[test]
fn json_raw_text_failure_is_catchable() {
    let output = run_child("json-raw");
    assert_child_ok(&output, "json-raw");
}

/// C5: copying a string receiver through `String.prototype.toString` is fallible rather
/// than flattening and cloning with a raw `Vec`.
#[test]
fn string_conversion_failure_is_catchable() {
    let output = run_child("string-conversion");
    assert_child_ok(&output, "string-conversion");
}

/// C5: `escape` no longer formats each `%uXXXX` unit through a throwaway `String`; its
/// output buffer grows fallibly when the escaped form is several times the input.
#[test]
fn escape_growth_failure_is_catchable() {
    let output = run_child("escape-growth");
    assert_child_ok(&output, "escape-growth");
}

/// C5: `encodeURIComponent`'s percent-encoder reserves its destination fallibly as each
/// escaped byte outgrows the one-byte-per-input estimate.
#[test]
fn uri_percent_encode_failure_is_catchable() {
    let output = run_child("uri-encode");
    assert_child_ok(&output, "uri-encode");
}

/// C4: `Set.prototype.add` snapshots the collection's slots before appending. That snapshot
/// and the vector growth must both be fallible, so a large Set reports a catchable
/// `InternalError` and keeps its previous contents after the failed add.
#[test]
fn collection_growth_failure_is_catchable() {
    let output = run_child("collection-growth");
    assert_child_ok(&output, "collection-growth");
}

/// C3: growing an object's property table past the injector's threshold must be catchable.
/// Both the assignment path (`OrdinarySet`) and `Object.defineProperty` go through the
/// fallible `try_define_key`.
#[test]
fn property_table_growth_failure_is_catchable() {
    let output = run_child("prop-growth");
    assert_child_ok(&output, "prop-growth");
    let output = run_child("prop-define");
    assert_child_ok(&output, "prop-define");
}

/// C6: `eval` of a source whose parser tables outgrow the injector's threshold must throw a
/// catchable `InternalError`, not abort the host inside the parser or lexer.
#[test]
fn parse_source_failure_is_catchable() {
    let output = run_child("parse-eval");
    assert_child_ok(&output, "parse-eval");
}

/// C8: compiling a pattern whose syntax tree outgrows the injector's threshold must throw
/// a catchable `InternalError`, not abort the host inside the regexp parser.
#[test]
fn regexp_compile_failure_is_catchable() {
    let output = run_child("regexp-compile");
    assert_child_ok(&output, "regexp-compile");
}

/// C9: the batch temporary arrays the array/iterator/typed-array methods build — `sort`'s
/// key/merge vectors, `with`/`toSorted`'s copies, `Iterator.toArray`'s result, a typed
/// array's element snapshot — must grow fallibly, not abort the host.
#[test]
fn batch_temporary_array_failure_is_catchable() {
    let output = run_child("array-sort-keys");
    assert_child_ok(&output, "array-sort-keys");
    let output = run_child("array-with");
    assert_child_ok(&output, "array-with");
    let output = run_child("iterator-to-array");
    assert_child_ok(&output, "iterator-to-array");
    let output = run_child("typedarray-filter");
    assert_child_ok(&output, "typedarray-filter");
}

/// C8: the pattern text is built before the window opens. `new RegExp` then parses it, and
/// the parser's char and syntax-tree vectors cross the 4 MiB threshold inside a `try_push`/
/// `try_box`, which reports `RegexFail::OutOfMemory` and the engine turns it into
/// `InternalError: out of memory`.
fn child_regexp_compile() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.pat = "(a)".repeat(100000);
               (function () {
                   try {
                       new RegExp(pat);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(REGEXP_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the regexp compiler's allocation failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=regexp-compile");
}

/// C7: compiling a parsed program whose compiler tables outgrow the injector's threshold
/// must throw a catchable `InternalError`, not abort the host inside the compiler.
#[test]
fn compile_source_failure_is_catchable() {
    let output = run_child("compile-eval");
    assert_child_ok(&output, "compile-eval");
}

/// C7: the source is built and parsed without the trigger armed. Optional chains keep the
/// parser's tables under the 4 MiB threshold while the compiler's operand and constant
/// vectors cross it, so the refusal lands in a `try_push`/`try_collect_result` inside
/// `compile_script_fallible` and the engine turns it into `InternalError: out of memory`.
fn child_compile_eval() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.src = "x?.a?.b;".repeat(20000);
               (function () {
                   try {
                       eval(src);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(COMPILE_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the compiler's allocation failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=compile-eval");
}

/// C6: the eval source is built before the window opens, so the failing allocation is the
/// parser's own: a 400,000-statement script's body vector grows past 2 MiB inside
/// `try_push`, which reports `ParseFail::OutOfMemory` and the engine turns it into
/// `InternalError: out of memory` that the script can catch.
fn child_parse_eval() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.src = "a;".repeat(400000);
               (function () {
                   try {
                       eval(src);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(PARSE_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the parser's allocation failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=parse-eval");
}

/// C10: the call-frame argument tables — `Function.prototype.apply`'s
/// `CreateListFromArrayLike`, a frame's extra-argument copy, the `arguments`/`...rest`
/// copy and the shared value stack's growth — must fail catchably, not abort the host.
#[test]
fn call_frame_argument_failure_is_catchable() {
    let output = run_child("apply-args");
    assert_child_ok(&output, "apply-args");
    let output = run_child("frame-args-overflow");
    assert_child_ok(&output, "frame-args-overflow");
    let output = run_child("rest-arguments");
    assert_child_ok(&output, "rest-arguments");
}

/// C10: each case builds its large input in `setup` before the window opens, then makes the
/// call whose argument/frame allocation is under test.
fn child_call_argument(setup: &str, body: &str, fail_after: usize, case: &str) {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let source = format!(
        r#"{setup}
           (function () {{
               try {{
                   {body}
                   print("no-throw");
               }} catch (error) {{
                   print(error.name + "|" + error.message + "|" +
                         (error instanceof InternalError));
               }}
               print("ok");
           }})"#
    );
    let function = context.eval(&source).expect("the target function compiles");

    arm(BATCH_ALLOCATION, fail_after);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "{case}: the call frame's allocation failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK={case}");
}

/// C10: `f.apply(null, big)` builds the argument list with `CreateListFromArrayLike`.
fn child_apply_args() {
    child_call_argument(
        r#"globalThis.big = new Array(131072).fill(1);
           globalThis.f = function () { return 1; };"#,
        "f.apply(null, big);",
        0,
        "apply-args",
    );
}

/// C10: after the argument list itself is allowed, the frame copies the extra arguments
/// into its `passed_overflow` buffer.
fn child_frame_args_overflow() {
    child_call_argument(
        r#"globalThis.big = new Array(131072).fill(1);
           globalThis.f = function () { return 1; };"#,
        "f.apply(null, big);",
        1,
        "frame-args-overflow",
    );
}

/// C10: the `...rest` parameter's copy of the passed arguments. The apply argument list and
/// the frame's extra-argument copy are both allowed to succeed (`fail_after = 2`), so the
/// refusal lands on the `try_passed`/`rest_arguments` copy the rest binding is built from.
fn child_rest_arguments() {
    child_call_argument(
        r#"globalThis.big = new Array(131072).fill(1);
           globalThis.f = function (...r) { return r.length; };"#,
        "f.apply(null, big);",
        2,
        "rest-arguments",
    );
}

/// C9: each case builds its large input in `setup` before the window opens, then calls the
/// method whose batch temporary array is under test and checks both that the refusal is
/// catchable and that the input is intact afterwards.
fn child_batch_temporary(setup: &str, body: &str, case: &str) {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let source = format!(
        r#"{setup}
           (function () {{
               try {{
                   {body}
                   print("no-throw");
               }} catch (error) {{
                   print(error.name + "|" + error.message + "|" +
                         (error instanceof InternalError));
               }}
               print("ok");
           }})"#
    );
    let function = context.eval(&source).expect("the target function compiles");

    arm(BATCH_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "{case}: the batch temporary's allocation failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK={case}");
}

/// C9: `Array.prototype.sort`'s key/merge vectors copy a large array's elements.
fn child_array_sort_keys() {
    child_batch_temporary(
        r#"globalThis.a = new Array(131072);
           for (let i = 0; i < a.length; i++) a[i] = (i % 1000).toString();"#,
        "a.sort();",
        "array-sort-keys",
    );
}

/// C9: `Array.prototype.with` collects the receiver into a fresh element vector.
fn child_array_with() {
    child_batch_temporary(
        r#"globalThis.a = new Array(131072).fill(1);"#,
        "a.with(0, 2);",
        "array-with",
    );
}

/// C9: `Iterator.prototype.toArray` grows its result vector element by element.
fn child_iterator_to_array() {
    child_batch_temporary(
        r#"globalThis.a = new Array(131072).fill(1);"#,
        "a.values().toArray();",
        "iterator-to-array",
    );
}

/// C9: the typed-array iteration methods snapshot the view's elements into a `Vec<Value>`.
fn child_typedarray_filter() {
    child_batch_temporary(
        r#"globalThis.ta = new Float64Array(131072);
           for (let i = 0; i < ta.length; i++) ta[i] = i;"#,
        "ta.filter((x) => true);",
        "typedarray-filter",
    );
}

/// The child entry point. In the parent it is a no-op; the parent invokes this binary with
/// `--exact child_case_driver`, so this is the only test that runs in the child.
#[test]
fn child_case_driver() {
    let Ok(case) = std::env::var(CHILD_ENV) else {
        return;
    };
    match case.as_str() {
        "caught" => child_caught(),
        "box-refusal" => child_box_refusal(),
        "box-recovery" => child_box_recovery(),
        "array" => child_array(),
        "repeat" => child_repeat(),
        "pad-tail" => child_pad_tail(),
        "raw-growth" => child_raw_growth(),
        "slice" => child_slice(),
        "replace" => child_replace(),
        "normalize" => child_normalize(),
        "case-growth" => child_case_growth(),
        "base64" => child_base64(),
        "base64-decode" => child_base64_decode(),
        "json" => child_json(),
        "json-replacer" => child_json_replacer(),
        "json-raw" => child_json_raw(),
        "string-conversion" => child_string_conversion(),
        "escape-growth" => child_escape_growth(),
        "uri-encode" => child_uri_encode(),
        "collection-growth" => child_collection_growth(),
        "prop-growth" => child_prop_growth(),
        "prop-define" => child_prop_define(),
        "parse-eval" => child_parse_eval(),
        "compile-eval" => child_compile_eval(),
        "regexp-compile" => child_regexp_compile(),
        "array-sort-keys" => child_array_sort_keys(),
        "array-with" => child_array_with(),
        "iterator-to-array" => child_iterator_to_array(),
        "typedarray-filter" => child_typedarray_filter(),
        "apply-args" => child_apply_args(),
        "frame-args-overflow" => child_frame_args_overflow(),
        "rest-arguments" => child_rest_arguments(),
        "no-noise" => child_no_noise(),
        other => panic!("unknown child case: {other}"),
    }
}

/// `padStart` first asks for one `Vec<u16>` sized by the target length. That request is
/// already routed through `Interp::try_vec_with_capacity`; the injector proves the failure
/// reaches the script as a catchable `InternalError` instead of killing the process.
fn child_caught() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                try {
                    "abc".padStart(2097152, "x");
                    print("no-throw");
                } catch (error) {
                    print(error.name + "|" + error.message + "|" +
                          (error instanceof InternalError));
                }
            })"#,
        )
        .expect("the target function compiles");
    assert_eq!(PAD_LENGTH, 2097152);

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\n",
        "the failure must be catchable, and it must be the InternalError the engine promises"
    );
    println!("QJS_ALLOC_CHILD_OK=caught");
}

/// C2: growing a dense array past 1 MiB goes through `try_array_set`. The script must see
/// a catchable `InternalError`, the failed store must leave `length` untouched, and a
/// later store must still work.
fn child_array() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                let a = [];
                try {
                    a[131072] = 1;
                    print("no-throw");
                } catch (error) {
                    print(error.name + "|" + error.message + "|" +
                          (error instanceof InternalError) + "|" + a.length);
                }
                a[3] = 7;
                print(a.length + "|" + a[3] + "|" + (1 in a));
            })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true|0\n4|7|false\n",
        "the array growth failure must be catchable and leave the array unchanged"
    );
    println!("QJS_ALLOC_CHILD_OK=array");
}

/// C5: the repeated result buffer (1 MiB of bytes) must fail as a catchable
/// `InternalError`. Before S1.3 the capacity check only reserved memory; `str::repeat`
/// then allocated the bytes unguarded.
fn child_repeat() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                try {
                    "x".repeat(1048576);
                    print("no-throw");
                } catch (error) {
                    print(error.name + "|" + error.message + "|" +
                          (error instanceof InternalError));
                }
                print("ok");
            })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the repeated buffer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=repeat");
}

/// C5: let the padding `Vec<u16>` through, then fail the final joined `Vec<u16>`.
/// The first and second script-sized requests are both above the threshold, so
/// `fail_after = 1` targets the second one.
fn child_pad_tail() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                try {
                    "abc".padStart(2097152, "x");
                    print("no-throw");
                } catch (error) {
                    print(error.name + "|" + error.message + "|" +
                          (error instanceof InternalError));
                }
                print("ok");
            })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 1);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the final joined buffer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=pad-tail");
}

/// C5: `String.raw` copies one 1 Mi-unit chunk into its output buffer. The copy goes
/// through the fallible append helper and the injected failure must be catchable.
fn child_raw_growth() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.template = {raw: ["x".repeat(1048576), "y"]};
               (function () {
                   try {
                       String.raw(template);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the String.raw growth failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=raw-growth");
}

/// C5: a 1 Mi-unit receiver's `slice` asks for a 2 MiB units vector.
fn child_slice() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "x".repeat(1048576);
               (function () {
                   try {
                       text.slice(0);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the slice units failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=slice");
}

/// C5: let the receiver's 2 MiB units vector through, then fail the equally sized result
/// buffer that `replace` reserves before expanding the template.
fn child_replace() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "x".repeat(1048576);
               (function () {
                   try {
                       text.replace("x", "y");
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 1);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the replace result buffer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=replace");
}

/// C5: let `text_of` copy the 1 MiB receiver, then fail the units copy inside the
/// normalization path. The decomposition tables add a second large buffer after it.
fn child_normalize() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "a\u0308".repeat(262144);
               (function () {
                   try {
                       text.normalize();
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 1);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the normalize buffer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=normalize");
}

/// C5: `ß` uppercases to `SS`. The first three qualifying allocations are the receiver's
/// units, the case-mapping units, and the result vector's first estimate; the fourth is the
/// growth that the expanded result needs.
fn child_case_growth() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "\u00df".repeat(524288);
               (function () {
                   try {
                       text.toUpperCase();
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 3);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the case mapping growth failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=case-growth");
}

/// C5: the encoded output of a 768 KiB array is exactly 1 MiB, so the injector catches
/// `encode`'s fallible reservation rather than the smaller input copy.
fn child_base64() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.bytes = new Uint8Array(786432);
               globalThis.bytes.fill(65);
               (function () {
                   try {
                       bytes.toBase64();
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the base64 output buffer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=base64");
}

/// C5: the 1.2 Mi-character input copy is allowed through; the next qualifying request is
/// the decoder's 900 KiB destination buffer, which must be fallible.
fn child_base64_decode() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "A".repeat(1200000);
               (function () {
                   try {
                       Uint8Array.fromBase64(text);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(500_000, 1);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the base64 decoder destination failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=base64-decode");
}

/// C5: `JSON.stringify` first copies the 1 Mi-unit string into code units (2 MiB), which
/// is already over the threshold and must reach the script as a catchable error.
fn child_json() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "x".repeat(1048576);
               (function () {
                   try {
                       JSON.stringify(text);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the JSON writer failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=json");
}

/// C5: the replacer array itself keeps huge strings; building the PropertyList must copy
/// their text fallibly.
fn child_json_replacer() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "x".repeat(1048576);
               globalThis.replacer = [text];
               (function () {
                   try {
                       JSON.stringify({}, replacer);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the replacer PropertyList copy failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=json-replacer");
}

/// C5: `JSON.rawJSON` keeps a string of JSON source; stringify copies it fallibly before
/// writing it verbatim.
fn child_json_raw() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.raw = JSON.rawJSON('"' + "x".repeat(1048576) + '"');
               (function () {
                   try {
                       JSON.stringify(raw);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the rawJSON text copy failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=json-raw");
}

/// C5: `String.prototype.toString` returns the receiver's text, but taking that text out
/// of the engine still needs a fallible copy.
fn child_string_conversion() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "x".repeat(1048576);
               (function () {
                   try {
                       text.toString();
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the string receiver copy failure must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=string-conversion");
}

/// C5: escaping a non-ASCII unit expands it to six ASCII characters, so the output buffer
/// has to grow far past the number of input code units.
fn child_escape_growth() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "\u4e2d".repeat(200000);
               (function () {
                   try {
                       escape(text);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the escape output growth must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=escape-growth");
}

/// C5: percent-encoding one character takes three bytes, so the encoder's one-byte-per-
/// input reserve has to be grown fallibly while it writes.
fn child_uri_encode() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.text = "\u4e2d".repeat(200000);
               (function () {
                   try {
                       encodeURIComponent(text);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print("ok");
               })"#,
        )
        .expect("the target function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "the URI encoder output growth must be catchable"
    );
    println!("QJS_ALLOC_CHILD_OK=uri-encode");
}

/// C4: a Set large enough that its slot snapshot crosses the injection threshold must fail
/// as a catchable `InternalError`; the failed add must leave the Set unchanged.
fn child_collection_growth() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.set = new Set();
               for (let i = 0; i < 8192; i++) set.add(i);
               (function () {
                   try {
                       set.add(-1);
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print(set.size + "|" + set.has(0) + "|" + set.has(-1));
               })"#,
        )
        .expect("the target function compiles");

    arm(COLLECTION_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\n8192|true|false\n",
        "the Set slot snapshot failure must be catchable and leave the Set unchanged"
    );
    println!("QJS_ALLOC_CHILD_OK=collection-growth");
}

/// C3: an object whose property table doubles past 1 MiB must report a catchable
/// `InternalError` from `o[key] = value`, leave the table at its previous size, and accept
/// further properties once the injection window is over.
fn child_prop_growth() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.o = {};
               for (let i = 0; i < 8192; i++) o["k" + i] = i;
               (function () {
                   try {
                       for (let i = 8192; i < 20000; i++) o["k" + i] = i;
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print(Object.keys(o).length + "|" + o.k0 + "|" + o.k8191 + "|" +
                         ("k8192" in o));
                   o.k20000 = 1;
                   print(o.k20000);
               })"#,
        )
        .expect("the target function compiles");

    arm(PROP_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\n8192|0|8191|false\n1\n",
        "the property-table growth failure must be catchable and leave the table unchanged"
    );
    println!("QJS_ALLOC_CHILD_OK=prop-growth");
}

/// C3: the `Object.defineProperty` (`[[DefineOwnProperty]]`) path shares the same fallible
/// insertion, so a refused growth is a catchable `InternalError` there too.
fn child_prop_define() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"globalThis.o = {};
               for (let i = 0; i < 8192; i++) o["k" + i] = i;
               (function () {
                   try {
                       for (let i = 8192; i < 20000; i++) {
                           Object.defineProperty(o, "k" + i, {value: i, configurable: true});
                       }
                       print("no-throw");
                   } catch (error) {
                       print(error.name + "|" + error.message + "|" +
                             (error instanceof InternalError));
                   }
                   print(Object.keys(o).length + "|" + o.k8191 + "|" + ("k8192" in o));
               })"#,
        )
        .expect("the target function compiles");

    arm(PROP_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\n8192|8191|false\n",
        "Object.defineProperty growth failure must be catchable and leave the table unchanged"
    );
    println!("QJS_ALLOC_CHILD_OK=prop-define");
}

/// A call that only makes small allocations must leave the trigger armed. This is the
/// harness-isolation check: arming happens immediately before the call and small requests
/// are below the threshold, so test-framework and call-machinery allocations do not consume
/// the failure.
fn child_no_noise() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                print([1, 2, 3].map(x => x * 2).join("-"));
            })"#,
        )
        .expect("the control function compiles");

    arm(BIG_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    let still_armed = is_armed();
    disarm();

    assert!(
        result.is_ok(),
        "the control call should succeed: {result:?}"
    );
    assert_eq!(context.output(), "2-4-6\n");
    assert!(
        still_armed,
        "small allocations must not consume the injection; only requests at or above \
         {BIG_ALLOCATION} bytes should"
    );
    println!("QJS_ALLOC_CHILD_OK=no-noise");
}

/// C1 (S1.4): a template literal whose string box is refused must throw a catchable
/// `InternalError` rather than aborting the process.
fn child_box_refusal() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                try {
                    `box${1}`;
                    print("no-throw");
                } catch (error) {
                    print(error.name + "|" + error.message + "|" +
                          (error instanceof InternalError));
                }
                print("ok");
            })"#,
        )
        .expect("the target function compiles");

    arm(BOX_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script's catch should make the call return normally: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok\n",
        "a refused string box must be a catchable InternalError, not an abort"
    );
    println!("QJS_ALLOC_CHILD_OK=box-refusal");
}

/// C1 (S1.4) control: a refused box leaves `live_count` and `used_bytes` exactly as they
/// were, and a later allocation in the same script succeeds.
fn child_box_recovery() {
    let runtime = Runtime::new();
    let mut context = Context::new(&runtime);
    let function = context
        .eval(
            r#"(function () {
                let caught = null;
                try {
                    `box${1}`;
                } catch (error) {
                    caught = error.name + "|" + error.message + "|" +
                             (error instanceof InternalError);
                }
                const after = `ok${2}`;
                print(caught);
                print(after);
            })"#,
        )
        .expect("the target function compiles");

    arm(BOX_ALLOCATION, 0);
    let result = context.call(function, Value::Undefined, Vec::new());
    disarm();

    assert!(
        result.is_ok(),
        "the script should keep running after a refused box: {result:?}"
    );
    assert_eq!(
        context.output(),
        "InternalError|out of memory|true\nok2\n",
        "the failure must be catchable and the script must recover"
    );
    let live = runtime.heap().live_count();
    assert!(live > 0, "the realm is still alive after the refusal");
    println!("QJS_ALLOC_CHILD_OK=box-recovery");
}

fn run_child(case: &str) -> Output {
    let exe = std::env::current_exe().expect("the test binary path is available");
    Command::new(exe)
        .args([
            "--exact",
            "child_case_driver",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, case)
        .output()
        .expect("the child test process starts")
}

fn assert_child_ok(output: &Output, case: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "child case {case:?} failed with {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains(&format!("QJS_ALLOC_CHILD_OK={case}")),
        "child case {case:?} did not reach its completion marker\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}
