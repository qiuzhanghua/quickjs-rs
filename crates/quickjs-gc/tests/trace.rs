//! The allocation trace `qjs -T` prints: `Heap::set_trace` and `AllocEvent`.
//!
//! Two things are checked, and they are different claims:
//!
//! * **reconciliation** — every allocation is released exactly once, by address. A trace that
//!   loses an event or reports a release twice is a trace that cannot be read, and the bug
//!   would be in the hook rather than in the engine.
//! * **safety of the callback itself** — it runs inside `Gc::new` and inside the drop path, so
//!   a callback that allocates, or that re-enters the trace, must not deadlock, panic or
//!   abort. Those are the two ways a diagnostic turns into an outage.

use js_gc::{AllocEvent, Gc, Heap, Trace, Tracer};
use std::cell::RefCell;
use std::rc::Rc;

/// `Rc<RefCell<Vec<_>>>` rather than a channel: the callback runs on the same thread, and the
/// tests read the log after the fact.
type Log = Rc<RefCell<Vec<AllocEvent>>>;

fn install(heap: &Heap) -> Log {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&log);
    heap.set_trace(Some(Box::new(move |event| sink.borrow_mut().push(event))));
    log
}

struct Leaf(#[expect(dead_code, reason = "a payload large enough to be worth counting")] u32);

impl Trace for Leaf {
    fn trace(&self, _tracer: &mut Tracer) {}
}

#[test]
fn every_allocation_is_freed_once() {
    let heap = Heap::new();
    let log = install(&heap);
    {
        let held: Vec<Gc<Leaf>> = (0..64).map(|n| Gc::new(&heap, Leaf(n))).collect();
        assert_eq!(held.len(), 64);
        // Dropping the vector releases all 64 through the reference-counting path.
    }
    heap.collect();

    let events = log.borrow().clone();
    assert!(!events.is_empty(), "the trace produced nothing at all");

    // Walk the log, keeping a count per address. An `Allocate` must be at +1 and a `Free` back
    // to 0; a `Free` with no live `Allocate` means a double release, and any address left at +1
    // means an allocation that was released without being reported.
    let mut live: std::collections::HashMap<usize, i32> = std::collections::HashMap::new();
    for event in &events {
        match *event {
            AllocEvent::Allocate { address, bytes } => {
                assert!(bytes > 0, "an allocation of {bytes} bytes");
                *live.entry(address).or_default() += 1;
            }
            AllocEvent::Free { address, bytes } => {
                assert!(bytes > 0, "a release of {bytes} bytes");
                let count = live
                    .get_mut(&address)
                    .unwrap_or_else(|| panic!("released {address:#x} without allocating it"));
                *count -= 1;
                assert_eq!(*count, 0, "{address:#x} was released twice");
            }
        }
    }
    let leaked: Vec<usize> = live
        .iter()
        .filter(|(_, count)| **count != 0)
        .map(|(address, _)| *address)
        .collect();
    assert!(
        leaked.is_empty(),
        "allocated but never released: {leaked:x?}"
    );
    assert_eq!(heap.live_count(), 0, "every box should be gone");
}

/// A box whose payload the heap can measure, like a real container: the payload is the
/// vector's **capacity**, which is the quantity `charge_capacity` reports as a delta.
struct Bag(std::cell::RefCell<Vec<u32>>);

impl Trace for Bag {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }

    fn external_bytes(&self) -> usize {
        self.0.borrow().capacity() * std::mem::size_of::<u32>()
    }
}

#[test]
fn growth_in_place_is_taken_back_at_release() {
    // Payloads move, and the trace says so: `Free` reports the payload as it is *at release*,
    // so a box that grew in place reports more on the way out than on the way in. That is the
    // documented asymmetry, and it is also what makes the heap's own total balance to zero —
    // if `release_payload` reported an allocation-time size instead, every `a.push(x)` would
    // leave bytes on the books for ever and the memory limit would drift low.
    let heap = Heap::new();
    let log = install(&heap);

    let boxed = Gc::new(&heap, Bag(std::cell::RefCell::new(Vec::with_capacity(4))));
    let before = boxed.external_bytes();
    // Grow in place, then charge the delta exactly the way `charge_capacity` does. Order
    // matters and is the mirror of the engine's: the box exists first, the growth second, the
    // charge third.
    boxed.0.borrow_mut().extend(0u32..200);
    let grown = boxed.external_bytes() - before;
    assert!(grown > 0, "the vector should have re-allocated");
    heap.adjust_payload(grown as isize);
    drop(boxed);

    let events = log.borrow().clone();
    let allocated = events
        .iter()
        .find_map(|event| match event {
            AllocEvent::Allocate { bytes, .. } => Some(*bytes),
            _ => None,
        })
        .expect("one allocation");
    let freed = events
        .iter()
        .find_map(|event| match event {
            AllocEvent::Free { bytes, .. } => Some(*bytes),
            _ => None,
        })
        .expect("one release");
    assert_eq!(
        freed,
        allocated + grown,
        "the release must carry the bytes the growth added: {allocated} + {grown}"
    );
    assert_eq!(
        heap.used_bytes(),
        0,
        "growth reported as a delta and read back at release must cancel exactly"
    );
}

#[test]
fn a_callback_that_allocates_neither_deadlocks_nor_crashes() {
    // The worst case for a diagnostic: someone's callback reaches back into the heap. The hook
    // uses `try_borrow_mut`, so the re-entrant event is dropped rather than panicking — and the
    // outer trace still finishes.
    //
    // `Rc<Heap>` rather than a raw pointer, deliberately: this test lives in a crate whose
    // `unsafe` budget is spent on the garbage collector, and NFR-6 (`scripts/check-unsafe.sh`)
    // would refuse to let a test spend more of it.
    let heap = std::rc::Rc::new(Heap::new());
    let seen: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let live = Rc::clone(&heap);
        let sink = Rc::clone(&seen);
        heap.set_trace(Some(Box::new(move |event| {
            if let AllocEvent::Allocate { address, .. } = event {
                sink.borrow_mut().push(address);
                // Re-enter: allocate from the heap whose trace is running. This must be
                // ignored, not fatal.
                drop(Gc::new(&live, Leaf(0)));
            }
        })));
    }
    for n in 0..8 {
        let boxed = Gc::new(&heap, Leaf(n));
        drop(boxed);
        heap.collect();
    }
    let recorded = seen.borrow().len();
    heap.set_trace(None);
    // The outer allocation is always recorded; the re-entrant one is dropped wherever the
    // borrow is still held. What matters is that the loop finished and the trace kept working.
    assert!(recorded >= 8, "only {recorded} events were recorded");
}

#[test]
fn tracing_off_costs_a_load_and_says_so() {
    let heap = Heap::new();
    assert!(!heap.is_tracing());
    install(&heap);
    assert!(heap.is_tracing());
    heap.set_trace(None);
    assert!(!heap.is_tracing());
}
