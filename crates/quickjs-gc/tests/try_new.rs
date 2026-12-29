//! `Gc::try_new`: a refusal at either allocation leaves the heap untouched and the value
//! dropped once.
//!
//! The refusal is injected by a test-only [`GlobalAlloc`] wrapper, which is what makes the
//! box and registry paths reachable without a real out-of-memory. The injector fails exactly
//! one qualifying allocation per armed window and disarms itself, so the assertions after
//! the failed call run with a normal allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use js_gc::{Gc, GcAllocError, Heap, Trace, Tracer};

static FAIL_ENABLED: AtomicBool = AtomicBool::new(false);
static FAIL_MIN_SIZE: AtomicUsize = AtomicUsize::new(0);
static FAIL_AFTER: AtomicUsize = AtomicUsize::new(0);

/// The allocator policy is process-global, so the tests that arm it take turns.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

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

// SAFETY: forwards to `System` with the same layout except when the test policy answers
// null; `dealloc` never fails.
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
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if should_fail(new_size) {
            return std::ptr::null_mut();
        }
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: FailingAllocator = FailingAllocator;

/// A traceable payload that counts its own drops. The `[u64; 8]` padding makes the box a
/// large request, far above the harness's own small allocations in the armed window.
struct Payload {
    drops: Rc<Cell<usize>>,
    #[allow(dead_code)]
    bytes: [u64; 8],
}

impl Payload {
    fn new() -> (Payload, Rc<Cell<usize>>) {
        let drops = Rc::new(Cell::new(0));
        (
            Payload {
                drops: Rc::clone(&drops),
                bytes: [0; 8],
            },
            drops,
        )
    }
}

impl Drop for Payload {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl Trace for Payload {
    fn trace(&self, _tracer: &mut Tracer) {}
}

/// `GcBox<Payload>` is 168 bytes here; 128 is above every harness allocation in the window
/// and below the box request.
const BOX_FLOOR: usize = 128;

#[test]
fn a_refused_box_leaves_the_heap_untouched_and_drops_the_value_once() {
    let _turn = serial();
    let heap = Heap::new();
    let (payload, drops) = Payload::new();

    arm(BOX_FLOOR, 0);
    let result = Gc::try_new(&heap, payload);
    assert_eq!(result.unwrap_err(), GcAllocError::BoxAllocation);
    assert_eq!(drops.get(), 1, "the value must be dropped exactly once");
    assert_eq!(heap.live_count(), 0);
    assert_eq!(heap.used_bytes(), 0);

    // The heap is still usable: a later allocation succeeds and accounts normally.
    let (payload, drops) = Payload::new();
    let gc = Gc::try_new(&heap, payload).expect("the disarmed allocator serves the box");
    assert_eq!(heap.live_count(), 1);
    assert!(heap.used_bytes() >= std::mem::size_of::<Payload>());
    assert_eq!(drops.get(), 0);
    drop(gc);
    assert_eq!(drops.get(), 1);
    assert_eq!(heap.live_count(), 0);
    assert_eq!(heap.used_bytes(), 0);
}

#[test]
fn a_refused_registry_slot_leaves_counters_unchanged() {
    let _turn = serial();
    let heap = Heap::new();
    // Fill the registry to a power-of-two capacity, so the next growth doubles to 1024
    // slots — an 8 KiB request, well above the box's 168 bytes and the harness's own.
    let mut keepalive = Vec::with_capacity(512);
    for _ in 0..512 {
        let (payload, _drops) = Payload::new();
        keepalive.push(Gc::new(&heap, payload));
    }
    assert_eq!(heap.live_count(), 512);
    let used_before = heap.used_bytes();

    let (payload, drops) = Payload::new();
    // One qualifying allocation is allowed through (the box); the next — the registry's
    // `try_reserve` growth — is refused.
    arm(BOX_FLOOR, 1);
    let result = Gc::try_new(&heap, payload);
    assert_eq!(result.unwrap_err(), GcAllocError::HeapRegistry);
    assert_eq!(drops.get(), 1, "the value must be dropped exactly once");
    assert_eq!(heap.live_count(), 512, "no slot was taken");
    assert_eq!(heap.used_bytes(), used_before, "nothing was accounted");

    // The disarmed allocator serves the next box, and the registry grows normally.
    let (payload, drops) = Payload::new();
    let gc = Gc::try_new(&heap, payload).expect("the disarmed allocator serves the box");
    assert_eq!(heap.live_count(), 513);
    assert!(heap.used_bytes() > used_before);
    drop(gc);
    assert_eq!(drops.get(), 1);
    assert_eq!(heap.live_count(), 512);
    drop(keepalive);
    assert_eq!(heap.live_count(), 0);
    assert_eq!(heap.used_bytes(), 0);
}
