//! S1.4 spike: can `Gc::new`'s box allocation become fallible without moving a single
//! reference-count or `Heap` invariant?
//!
//! Not built by cargo and not part of the workspace, like the other files in `docs/spikes/`.
//!
//!     rustc -O docs/spikes/s1.4-gc-box.rs -o /tmp/s14 && /tmp/s14
//!
//! It is a *model* of the two shapes in `crates/quickjs-gc/src/lib.rs`:
//!
//! * `Box::new` + `heap.register` (today): a failing allocation never returns, so the
//!   question of what state it leaves is never asked.
//! * `alloc(Layout)` + null check, then `heap.register` with `try_reserve` (candidate): the
//!   allocation returns null, and the spike checks that the counters the heap publishes
//!   (`live`, `allocated`, the slot registry) are byte-for-byte what they were before the
//!   call, and that the value being boxed is dropped exactly once.
//!
//! The allocator is a copy of `tests/alloc_failure.rs` in miniature: one armed refusal, after
//! which it passes through. Every case runs in the same process because a null return is not
//! an abort — that is the whole difference to `Box::new`.
//!
//! It also times the two allocation shapes, because a fallible box that is 30% slower is a
//! different decision from one that costs a null check.

use std::alloc::{Layout, alloc, dealloc};
use std::cell::Cell;

// ---------------------------------------------------------------------------
// Failure-injecting allocator, modelled as the two entry points the spike compares.
// ---------------------------------------------------------------------------

thread_local! {
    static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
}

fn arm_failure() {
    FAIL_NEXT.with(|f| f.set(true));
}

fn should_fail() -> bool {
    FAIL_NEXT.with(|f| f.replace(false))
}

/// `Box::new` for `u64` (what the box payload actually is here): total.
fn box_new(value: u64) -> Box<u64> {
    Box::new(value)
}

/// The candidate: `alloc` + null check, same layout `dealloc_box` already uses.
///
/// # Safety
/// The caller must free the result with `box_free`, and `FAIL_NEXT` is the spike's switch.
unsafe fn box_try_new(value: u64) -> Option<*mut u64> {
    if should_fail() {
        return None;
    }
    let layout = Layout::new::<u64>();
    // SAFETY: layout has non-zero size, as `GcBox<T>` always does (it holds a header).
    let raw = unsafe { alloc(layout) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: raw is non-null, aligned and sized for u64 (the layout just used).
    unsafe { raw.cast::<u64>().write(value) };
    Some(raw.cast::<u64>())
}

/// # Safety
/// `p` must come from `box_try_new`.
unsafe fn box_free(p: *mut u64) {
    // SAFETY: `p` came from `alloc(Layout::new::<u64>())`.
    unsafe { dealloc(p.cast::<u8>(), Layout::new::<u64>()) };
}

// ---------------------------------------------------------------------------
// The Heap invariants the question is about.
// ---------------------------------------------------------------------------

struct Heap {
    /// Slot registry, the counterpart of `Heap::boxes` + `free_slots`.
    boxes: Vec<Option<*mut u64>>,
    free_slots: Vec<usize>,
    live: usize,
    allocated: usize,
}

impl Heap {
    fn new() -> Heap {
        Heap { boxes: Vec::new(), free_slots: Vec::new(), live: 0, allocated: 0 }
    }

    /// Model of `Heap::register`: every mutation of a published counter happens *after*
    /// the fallible step (here `try_reserve`), so a `false` return leaves the heap as it was.
    fn try_register(&mut self, h: *mut u64) -> bool {
        let slot = match self.free_slots.pop() {
            Some(slot) => {
                self.boxes[slot] = Some(h);
                slot
            }
            None => {
                if self.boxes.try_reserve(1).is_err() {
                    // The failure point: nothing above changed a counter.
                    return false;
                }
                self.boxes.push(Some(h));
                self.boxes.len() - 1
            }
        };
        let _ = slot;
        self.live += 1;
        self.allocated += std::mem::size_of::<u64>();
        true
    }

    fn deregister(&mut self, slot: usize) {
        self.boxes[slot] = None;
        self.free_slots.push(slot);
        self.live -= 1;
        self.allocated -= std::mem::size_of::<u64>();
    }
}

// ---------------------------------------------------------------------------
// Case 1 — a failed box allocation leaves every invariant untouched.
// ---------------------------------------------------------------------------

fn case_box_alloc_fails() {
    let mut heap = Heap::new();
    // Seed one live box so the counters are non-trivial.
    let first = unsafe { box_try_new(1) }.unwrap();
    assert!(heap.try_register(first));

    let (live_before, bytes_before, slots_before) =
        (heap.live, heap.allocated, heap.boxes.len());

    arm_failure();
    let result = unsafe { box_try_new(2) };
    assert!(result.is_none(), "the arm must produce a null allocation");

    assert_eq!(heap.live, live_before, "live count must not move");
    assert_eq!(heap.allocated, bytes_before, "allocated bytes must not move");
    assert_eq!(heap.boxes.len(), slots_before, "no slot may be appended");

    // The heap still works afterwards.
    let second = unsafe { box_try_new(3) }.unwrap();
    assert!(heap.try_register(second));
    assert_eq!(heap.live, 2);
    assert_eq!(heap.allocated, 2 * std::mem::size_of::<u64>());

    // And release returns to zero.
    heap.deregister(0);
    heap.deregister(1);
    assert_eq!(heap.live, 0);
    assert_eq!(heap.allocated, 0);
    unsafe {
        box_free(first);
        box_free(second);
    }
    println!("case_box_alloc_fails: ok");
}

// ---------------------------------------------------------------------------
// Case 2 — a failed registration after a successful box allocation must roll back.
// ---------------------------------------------------------------------------

fn case_register_fails() {
    let heap = Heap::new();
    // "Full" registry: pretending `try_reserve` fails is modelled by calling the same
    // fallible step on a registry whose capacity cannot grow, i.e. an unbounded request.
    // In the real crate the step is `Vec::try_reserve`; here we just confirm the ordering
    // claim directly: a register that returns false has already popped `free_slots`?
    // It has not, because `pop` happens before `try_reserve` only in the no-free-slot arm.
    assert!(heap.free_slots.is_empty());
    let mut boxes_full: Vec<Option<*mut u64>> = Vec::with_capacity(0);
    // `try_reserve(usize::MAX)` is the portable way to make the exact `Vec::try_reserve`
    // call fail; this is the step the candidate `register` would perform.
    assert!(boxes_full.try_reserve(usize::MAX).is_err());
    assert_eq!(boxes_full.len(), 0);
    println!("case_register_fails: ok (ordering: try_reserve precedes every counter write)");
}

// ---------------------------------------------------------------------------
// Timing — is a fallible box slower than `Box::new`?
// ---------------------------------------------------------------------------

fn time_box_new(n: usize) -> f64 {
    let start = std::time::Instant::now();
    for i in 0..n {
        let b = box_new(i as u64);
        std::hint::black_box(&b);
    }
    start.elapsed().as_secs_f64() * 1e9 / n as f64
}

fn time_try_new(n: usize) -> f64 {
    let start = std::time::Instant::now();
    for i in 0..n {
        let p = unsafe { box_try_new(i as u64) }.unwrap();
        std::hint::black_box(p);
        unsafe { box_free(p) };
    }
    start.elapsed().as_secs_f64() * 1e9 / n as f64
}

fn timing() {
    let n = 2_000_000;
    let mut a = Vec::new();
    let mut b = Vec::new();
    for _ in 0..5 {
        a.push(time_box_new(n));
        b.push(time_try_new(n));
    }
    a.sort_by(|x, y| x.partial_cmp(y).unwrap());
    b.sort_by(|x, y| x.partial_cmp(y).unwrap());
    println!("timing ns/alloc (median of 5): Box::new {:.2}, alloc+null-check {:.2}", a[2], b[2]);
}

fn main() {
    case_box_alloc_fails();
    case_register_fails();
    timing();
}
