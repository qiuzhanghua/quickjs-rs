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
const PAD_LENGTH: usize = 1 << 21;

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

/// The child entry point. In the parent it is a no-op; the parent invokes this binary with
/// `--exact child_case_driver`, so this is the only test that runs in the child.
#[test]
fn child_case_driver() {
    let Ok(case) = std::env::var(CHILD_ENV) else {
        return;
    };
    match case.as_str() {
        "caught" => child_caught(),
        "array" => child_array(),
        "repeat" => child_repeat(),
        "pad-tail" => child_pad_tail(),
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
