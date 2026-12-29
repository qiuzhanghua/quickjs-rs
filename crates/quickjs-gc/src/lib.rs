//! `quickjs-gc` — reference counting with cycle collection.
//!
//! QuickJS frees memory by reference counting and removes reference cycles with a
//! periodic collector (see `JS_RunGC` / `JS_SetGCThreshold` in the C API). Its
//! observable behaviour — an object is released as soon as the last reference
//! goes away, finalizers run at that moment, and cycles are reclaimed only when
//! the collector runs — is part of the semantics we have to reproduce, so we use
//! the same algorithm instead of a tracing GC.
//!
//! This crate provides:
//!
//! * [`Heap`] — one per [`Runtime`]-equivalent; owns the registry of live boxes,
//!   the allocation accounting and the collector.
//! * [`Gc<T>`] — a strong, reference-counted handle. Cheap to clone, derefs to
//!   `T`, releases the value deterministically when the last handle dies.
//! * [`WeakGc<T>`] — a non-owning handle that does not keep the value alive and
//!   does not participate in cycle detection (used by `WeakRef`, `WeakMap` and
//!   `FinalizationRegistry`).
//! * [`Trace`] — implemented by every type that can own `Gc` handles, so the
//!   collector can walk the object graph.
//!
//! # The collector
//!
//! `Heap::collect` implements trial deletion (Bacon–Rajan "synchronous cycle
//! collection"):
//!
//! 1. Every live box starts with `gc_refs = strong_count`.
//! 2. Every internal edge (a `Gc` field inside another box) decrements the
//!    child's `gc_refs`. After this pass `gc_refs > 0` means "at least one
//!    reference lives outside the heap", i.e. the box is a root.
//! 3. Mark everything reachable from the roots.
//! 4. Unmarked boxes are only reachable from garbage: their values are dropped
//!    (which releases the handles they hold) and the boxes themselves are freed
//!    once their strong count reaches zero.
//!
//! # Contract
//!
//! * A [`Heap`] must outlive every [`Gc`] created from it. Dropping a heap with
//!   live boxes leaks them; it is not undefined behaviour.
//! * [`Trace::trace`] must not mutate the object graph, allocate, or panic:
//!   it runs while the collector holds a snapshot of the heap.
//! * `Gc<T>`/`WeakGc<T>` are `!Send + !Sync`: a heap is single threaded, which
//!   matches a QuickJS `JSRuntime` (`JS_SetSharedArrayBufferFunctions` is the
//!   only cross-thread escape hatch and it is handled in `js-value`).

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

use std::alloc::{Layout, alloc, dealloc};
use std::any::Any;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::fmt;
use std::ops::Deref;
use std::ptr::NonNull;

// ---------------------------------------------------------------------------
// Trace / Tracer
// ---------------------------------------------------------------------------

/// Types that may own [`Gc`] handles.
///
/// Implementations must visit *every* `Gc` field, directly or through another
/// type that implements `Trace`. Missing an edge makes the collector treat the
/// object as unreachable from that side, which only costs memory (a cycle that
/// is never reclaimed), never safety — but it is still a bug.
pub trait Trace {
    /// Report every `Gc` owned by `self` to `tracer`.
    fn trace(&self, tracer: &mut Tracer);

    /// Bytes this value owns *outside* its own box: a string's buffer, an array's element
    /// vector, a buffer's bytes.
    ///
    /// Without this, a memory limit would be counting the box a container lives in and
    /// missing everything inside it — `var a = []; for (;;) a.push(1.5)` allocates one box
    /// and then gigabytes of element slots, so the limit would never trip. The default is
    /// zero, which is right for everything that is only a box: numbers, symbols, cells,
    /// compiled code.
    ///
    /// Read in three places, all of them at allocation boundaries rather than in a loop: on
    /// allocation (added), on free (subtracted, so nothing leaks out of the accounting) and
    /// when a container grows or shrinks in place (adjusted by the container itself).
    fn external_bytes(&self) -> usize {
        0
    }
}

/// The visitor [`Heap::for_each_live`] drives: one `&dyn Any` per live box, which the caller
/// downcasts to whatever it recognises.
pub type LiveVisitor<'f> = dyn FnMut(&dyn Any) + 'f;

/// How a box hands its value to a [`LiveVisitor`]: the monomorphised shim stored in each
/// [`Header`].
type VisitFn = unsafe fn(NonNull<Header>, &mut LiveVisitor<'_>);

/// Visitor used by [`Trace`] implementations.
///
/// The collector drives this; user code only calls [`Tracer::visit`] (usually
/// through `#[derive]`-style impls for containers).
pub struct Tracer<'a> {
    out: &'a mut Vec<NonNull<Header>>,
}

impl Tracer<'_> {
    /// Record that `gc` is owned by the object currently being traced.
    #[inline]
    pub fn visit<T: Trace + 'static>(&mut self, gc: &Gc<T>) {
        self.out.push(gc.header());
    }
}

macro_rules! trace_noop {
    ($($t:ty),* $(,)?) => {$(
        impl Trace for $t {
            #[inline]
            fn trace(&self, _tracer: &mut Tracer) {}
        }
    )*};
}

trace_noop!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    f32,
    f64,
    String,
    &'static str,
);

impl<T: Trace + ?Sized> Trace for &T {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        (**self).trace(tracer);
    }

    /// Forwarded, and not for symmetry: without this, `value.external_bytes()` inside
    /// [`payload_impl`] — where `value: &T` — resolves to *this* impl and answers the
    /// default 0, silently. A 2 MB string then reported 0 bytes and the memory limit did
    /// not exist. Every blanket impl below forwards for the same reason.
    #[inline]
    fn external_bytes(&self) -> usize {
        (**self).external_bytes()
    }
}

impl<T: Trace + ?Sized> Trace for Box<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        (**self).trace(tracer);
    }

    #[inline]
    fn external_bytes(&self) -> usize {
        (**self).external_bytes()
    }
}

impl<T: Trace> Trace for Option<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(v) = self {
            v.trace(tracer);
        }
    }
}

impl<T: Trace> Trace for Vec<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        for v in self {
            v.trace(tracer);
        }
    }
}

impl<T: Trace, const N: usize> Trace for [T; N] {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        for v in self {
            v.trace(tracer);
        }
    }
}

impl<T: Trace, U: Trace> Trace for (T, U) {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
        self.1.trace(tracer);
    }
}

impl<T: Trace> Trace for std::rc::Rc<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        (**self).trace(tracer);
    }
}

impl<T: Trace> Trace for RefCell<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        // A cell that is mutably borrowed while the collector runs would make
        // tracing panic; skipping the edge is the safe degradation (worst case:
        // we fail to reclaim a cycle, never a use-after-free).
        if let Ok(v) = self.try_borrow() {
            v.trace(tracer);
        }
    }
}

impl<T: Trace> Trace for Cell<T>
where
    T: Copy,
{
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        self.get().trace(tracer);
    }
}

// ---------------------------------------------------------------------------
// Header / box
// ---------------------------------------------------------------------------

/// Type-erased box header. Every `GcBox<T>` starts with one, so a
/// `NonNull<Header>` can identify, trace and free any box without knowing `T`.
struct Header {
    strong: Cell<usize>,
    weak: Cell<usize>,
    /// Scratch space for the collector: `strong` minus internal edges.
    gc_refs: Cell<isize>,
    marked: Cell<bool>,
    /// Index into [`Heap::boxes`], `usize::MAX` when not registered.
    slot: Cell<usize>,
    heap: NonNull<Heap>,
    trace_fn: unsafe fn(NonNull<Header>, &mut Tracer),
    drop_fn: unsafe fn(NonNull<Header>),
    /// Hands the value out as `&dyn Any`, which is how [`Heap::for_each_live`] can look at
    /// what a box holds without knowing its type.
    ///
    /// One function pointer per box is what it costs, and it is worth it: without it the heap
    /// can count boxes but cannot say what they are, and a memory report that can only say
    /// "1151 blocks" is a report nobody can act on. The reference has the same shape for the
    /// same reason — `JS_ComputeMemoryUsage` walks `gc_obj_list` and switches on
    /// `gc_obj_type`.
    visit_fn: VisitFn,
    /// [`Trace::external_bytes`] for the concrete type, so the heap can subtract a box's
    /// payload on the free path without knowing what it is.
    payload_fn: unsafe fn(NonNull<Header>) -> usize,
    size: usize,
    align: usize,
}

#[repr(C)]
struct GcBox<T: Trace + 'static> {
    header: Header,
    value: UnsafeCell<Option<T>>,
}

unsafe fn trace_impl<T: Trace + 'static>(h: NonNull<Header>, tracer: &mut Tracer) {
    let b = h.cast::<GcBox<T>>();
    // SAFETY: `h` came from a `GcBox<T>` allocation and the value is only
    // mutated by `drop_impl` / construction, never while tracing.
    let value = unsafe { &*(*b.as_ptr()).value.get() };
    if let Some(v) = value {
        v.trace(tracer);
    }
}

/// Hand the box's value to `f` as `&dyn Any`.
///
/// The downcast is what makes a memory report possible: `quickjs-gc` cannot name a
/// `JsObject`, and should not have to.
unsafe fn visit_impl<T: Trace + 'static>(h: NonNull<Header>, f: &mut LiveVisitor<'_>) {
    let b = h.cast::<GcBox<T>>();
    // SAFETY: `h` came from a `GcBox<T>` allocation, and the caller of `for_each_live`
    // promises not to free anything while it walks.
    let value = unsafe { &*(*b.as_ptr()).value.get() };
    if let Some(value) = value {
        f(value as &dyn Any);
    }
}

unsafe fn drop_impl<T: Trace + 'static>(h: NonNull<Header>) {
    let b = h.cast::<GcBox<T>>();
    // Take the value out before dropping it so that re-entrant `Gc` releases
    // (this drop can free other boxes) never observe a borrowed cell.
    // SAFETY: `h` came from a `GcBox<T>` allocation; the value is dropped once.
    let taken = unsafe { (*b.as_ptr()).value.get().as_mut() }.and_then(Option::take);
    drop(taken);
}

/// [`Trace::external_bytes`] for `T`, reached through a box header.
///
/// Takes a header rather than a `&T` because the heap has to subtract a box's payload on
/// the free path, where all it has is the header — the value has no type any more.
///
/// # Safety
///
/// `h` must be a live `GcBox<T>` that has not yet had its value taken.
unsafe fn payload_impl<T: Trace + 'static>(h: NonNull<Header>) -> usize {
    let b = h.cast::<GcBox<T>>();
    // The deref-and-match matters: `Option<&Option<T>>::as_ref` would bind `value` to
    // `&Option<T>`, and `Trace::external_bytes` on *that* answers the default 0 — silently,
    // because `Option<T>` is traceable too. The measurement then reported nothing and the
    // memory limit did not exist.
    //
    // SAFETY: the caller guarantees the box is live and still holds its value.
    match unsafe { &*(*b.as_ptr()).value.get() } {
        Some(value) => Trace::external_bytes(value),
        None => 0,
    }
}

// ---------------------------------------------------------------------------
// Heap
// ---------------------------------------------------------------------------

/// Statistics returned by [`Heap::collect`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollectStats {
    /// Boxes registered before the collection.
    pub before: usize,
    /// Boxes reclaimed by this collection.
    pub collected: usize,
    /// Boxes still alive afterwards.
    pub after: usize,
    /// Collection passes performed (always 1 today; kept for API stability).
    pub passes: usize,
}

/// One allocation or release, as `qjs -T` reports it.
///
/// The invariant is **by address**, not by byte count: every `Allocate` is followed by
/// exactly one `Free` of the same address, and never the reverse. That is what
/// `every_allocation_is_freed_once` checks, and it is the property a trace is actually read
/// for — "did this object ever go away, and when".
///
/// Byte counts deliberately do *not* reconcile to [`Heap::used_bytes`]. A `Free` reports the
/// payload as it was **when the box went away**, while its `Allocate` reported it at birth, so
/// a container that grew in between (`a.push(x)`, `adjust_payload`) reports more on the way out
/// than on the way in. Making the pair symmetric would mean tracing every payload adjustment,
/// which is one event per array append — a trace that says nothing about allocations and
/// everything about mutation. The asymmetry is the right trade and is worth knowing about
/// before reading a trace as a balance sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocEvent {
    /// A box was allocated.
    Allocate {
        /// The box's address, which is what makes a trace readable as a sequence: the same
        /// address appearing twice is the allocator reusing a slot.
        address: usize,
        /// Bytes this box accounts for: the box itself plus the payload it reported.
        bytes: usize,
    },
    /// A box was released, with the byte count its `Allocate` reported.
    Free {
        /// The address the box was allocated at.
        address: usize,
        /// The same byte count the matching `Allocate` carried.
        bytes: usize,
    },
}

/// The callback `qjs -T` installs: one call per allocation and per release.
///
/// A named alias rather than the spelled-out type because it appears in a field, a setter and
/// a doc link, and `RefCell<Option<Box<dyn FnMut(AllocEvent)>>>` in all three is noise.
pub type AllocTrace = Box<dyn FnMut(AllocEvent)>;

/// Owns the live-object registry for one JavaScript runtime.
pub struct Heap {
    boxes: RefCell<Vec<Option<NonNull<Header>>>>,
    free_slots: RefCell<Vec<usize>>,
    live: Cell<usize>,
    allocated: Cell<usize>,
    threshold: Cell<usize>,
    /// Where allocation events go, when something is watching (`qjs -T`).
    ///
    /// A `RefCell<Option<…>>` rather than a plain `Option` because the heap is shared as
    /// `&Heap` everywhere: adding a `&mut` accessor would thread a second borrow through
    /// every allocation site in the engine. Off by default, so the cost when nobody is
    /// watching is one `Cell`-sized load per allocation.
    trace: RefCell<Option<AllocTrace>>,
    /// The memory limit in bytes, or `None` for "no limit".
    ///
    /// A `Cell` because a limit is set once by the host and read on every allocation, and
    /// because [`Heap::fits`] may need to collect, which takes `&self`.
    memory_limit: Cell<Option<usize>>,
    /// Boxes whose last strong handle has gone, waiting to be finalized.
    ///
    /// Finalizing a chain of values used to recurse through the Rust stack: dropping a
    /// parent dropped its `Gc` fields, which finalized their pointees, and so on. A deep
    /// (but ordinary) object chain therefore overflowed the host stack while being freed,
    /// even though the collector itself marks iteratively. The queue turns that recursion
    /// into one loop.
    pending_releases: RefCell<Vec<NonNull<Header>>>,
    /// Whether [`Heap::drain_releases`] is already on the stack, so nested drops only
    /// append and the outermost one keeps draining.
    releasing: Cell<bool>,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl Heap {
    /// Create an empty heap. Runs the collector only when asked
    /// (see [`Heap::set_threshold`]).
    pub fn new() -> Heap {
        Heap {
            boxes: RefCell::new(Vec::new()),
            free_slots: RefCell::new(Vec::new()),
            live: Cell::new(0),
            allocated: Cell::new(0),
            threshold: Cell::new(usize::MAX),
            memory_limit: Cell::new(None),
            trace: RefCell::new(None),
            pending_releases: RefCell::new(Vec::new()),
            releasing: Cell::new(false),
        }
    }

    /// Watch every allocation and release from this heap, or stop watching with `None`.
    ///
    /// This is what `qjs -T` installs, and it is the only way to see the engine's own
    /// allocation pattern — [`Heap::used_bytes`] is a running total with no history.
    ///
    /// The callback runs **inside** `Gc::new` and inside the drop path, so it must not
    /// allocate from this heap, free anything, or panic: a trace that can itself allocate
    /// would recurse, and one that can panic would abort a program that was only being
    /// observed. A callback that does re-enter is skipped rather than deadlocking or
    /// panicking (see `Heap::note`), which loses one event and keeps the program alive.
    pub fn set_trace(&self, trace: Option<AllocTrace>) {
        *self.trace.borrow_mut() = trace;
    }

    /// Whether anything is watching.
    pub fn is_tracing(&self) -> bool {
        self.trace.borrow().is_some()
    }

    /// Deliver one event, if anything is watching.
    ///
    /// `try_borrow_mut`, not `borrow_mut`: the callback may reach `Gc::new` (it is ordinary
    /// user code from the heap's point of view), and that would find this `RefCell` already
    /// borrowed. Panicking there would turn "someone turned on tracing" into a crash in the
    /// allocator, which is the worst possible place for one.
    #[inline]
    fn note(&self, event: AllocEvent) {
        if let Ok(mut slot) = self.trace.try_borrow_mut()
            && let Some(callback) = slot.as_mut()
        {
            callback(event);
        }
    }

    /// Queue a box whose strong count has just reached zero and finalize it iteratively.
    ///
    /// `releasing` makes the queue re-entrant: a value being finalized can drop `Gc`
    /// fields, and those drops only enqueue their own pointees while the outermost loop
    /// continues. That is what keeps a deep object chain from recursing through Rust.
    fn defer_release(&self, h: NonNull<Header>) {
        self.pending_releases.borrow_mut().push(h);
        if self.releasing.replace(true) {
            return;
        }
        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _reset = Reset(&self.releasing);
        loop {
            let next = self.pending_releases.borrow_mut().pop();
            let Some(next) = next else {
                break;
            };
            // SAFETY: the box's last strong handle was dropped and the queue holds the
            // finalization; no other code can reach the value while it is being released.
            unsafe { release(next) };
        }
    }

    /// Cap the heap at `limit` bytes of GC-managed objects, or remove the cap with `None`.
    ///
    /// This is what `qjs --memory-limit` sets. It is checked by [`Heap::fits`], which the
    /// engine calls before an allocation whose size it can predict (`new Array(n)`,
    /// `s.repeat(n)`) and at its own checkpoints.
    pub fn set_memory_limit(&self, limit: Option<usize>) {
        self.memory_limit.set(limit);
    }

    /// The current limit, if any.
    pub fn memory_limit(&self) -> Option<usize> {
        self.memory_limit.get()
    }

    /// Measure what the heap really holds: every live box plus its payload.
    ///
    /// O(live boxes), so it is not something to do per instruction — but it is the only
    /// number that cannot drift, and the engine calls it on a schedule (see
    /// `Interp::check_memory`) rather than tracking every mutation. Tracking would mean a
    /// `&Heap` threaded through every array and map mutator in the engine, and one forgotten
    /// call site would make the limit quietly wrong; measuring cannot forget.
    pub fn measure_used(&self) -> usize {
        let boxes = self.boxes.borrow();
        let mut total = 0;
        for &h in boxes.iter().flatten() {
            // SAFETY: `boxes` only ever holds live, registered boxes, and a registered box
            // still holds its value.
            let header = unsafe { h.as_ref() };
            total += header.size + unsafe { (header.payload_fn)(h) };
        }
        total
    }

    /// Whether `payload` more bytes fit under the limit.
    ///
    /// `payload` is what the caller is *about to hold* — the length of a string it is
    /// building, the element vector a container is growing into — not the increment.
    /// Passing the increment would check every push against a fresh budget and never trip.
    ///
    /// A failed check collects once and asks again. That is not politeness: a script that
    /// fills the limit, catches the error and drops the reference must be able to carry on,
    /// and the reference behaves that way (`js_malloc` triggers a GC and retries).
    pub fn fits(&self, payload: usize) -> bool {
        let Some(limit) = self.memory_limit.get() else {
            return true;
        };
        if self.allocated.get().saturating_add(payload) <= limit {
            return true;
        }
        self.collect();
        self.allocated.get().saturating_add(payload) <= limit
    }

    /// Bytes the heap accounts for: live boxes plus the payloads they reported.
    pub fn used_bytes(&self) -> usize {
        self.allocated.get()
    }

    /// Record that a live box grew or shrank by `delta` bytes of payload.
    ///
    /// Containers call this when they change in place — `a.push(x)` grows an element vector
    /// without allocating a box — so that the running total stays equal to what
    /// [`Trace::external_bytes`] will report when the box is freed. The two must agree
    /// exactly, or the subtraction at free time would leave the counter permanently wrong.
    pub fn adjust_payload(&self, delta: isize) {
        let current = self.allocated.get() as isize;
        let next = current.saturating_add(delta);
        self.allocated.set(next.max(0) as usize);
    }

    /// Subtract the payload of a box that is about to be dropped.
    ///
    /// Separated from [`Heap::deregister`] because of ordering: on the reference-counting
    /// path the value is dropped *before* deregistering, and once the value is gone its
    /// payload cannot be measured any more.
    ///
    /// # Safety
    ///
    /// `h` must be a live box whose value has not been taken.
    unsafe fn release_payload(&self, h: NonNull<Header>) {
        // SAFETY: the caller guarantees a live box; both readers below need only that.
        let (payload, size) = unsafe {
            let header = h.as_ref();
            ((header.payload_fn)(h), header.size)
        };
        self.allocated
            .set(self.allocated.get().saturating_sub(payload));
        // The `Free` half of the pair `register` reported. It is emitted here rather than in
        // `deregister` because the payload is only measurable while the value is still
        // there — and this is the one call site both the reference-counting path and the
        // collector go through, exactly once each.
        self.note(AllocEvent::Free {
            address: h.as_ptr() as usize,
            bytes: size + payload,
        });
    }

    /// Whether the heap is over its limit right now, collecting first if it might be.
    ///
    /// The interpreter asks this at its checkpoints — a call, a backward branch — which is
    /// as often as it can cheaply ask, and often enough that a loop allocating an object per
    /// iteration stops within a few allocations of the limit.
    pub fn over_limit(&self) -> bool {
        !self.fits(0)
    }

    /// Trigger a collection automatically when more than `n` boxes are live.
    /// `usize::MAX` disables automatic collection (the default).
    pub fn set_threshold(&self, n: usize) {
        self.threshold.set(n);
    }

    /// Current automatic-collection threshold.
    pub fn threshold(&self) -> usize {
        self.threshold.get()
    }

    /// Number of live boxes.
    pub fn live_count(&self) -> usize {
        self.live.get()
    }

    /// Visit every live box's value as `&dyn Any`.
    ///
    /// This is what a memory report is built from: the heap knows how many boxes it holds
    /// and how big they are, but only the types themselves know what is inside them, so the
    /// caller downcasts. The reference's `JS_ComputeMemoryUsage` does the same thing by
    /// walking `gc_obj_list` and switching on each entry's `gc_obj_type`.
    ///
    /// `f` **must not allocate from this heap or free anything**: the walk holds no borrow
    /// (the box pointers are snapshotted first) but a value released mid-walk would leave a
    /// dangling entry in that snapshot. Inspection only.
    ///
    /// O(live boxes), so this belongs behind a debug flag, not in a script-visible loop.
    pub fn for_each_live(&self, f: &mut LiveVisitor<'_>) {
        let snapshot: Vec<NonNull<Header>> =
            self.boxes.borrow().iter().flatten().copied().collect();
        for header in snapshot {
            // SAFETY: the pointer came from the live registry and `f` may not free anything,
            // so the box is still there and still holds its value.
            unsafe { (header.as_ref().visit_fn)(header, f) };
        }
    }

    /// Approximate number of bytes held by live boxes (excluding external
    /// allocations made by the values themselves).
    pub fn allocated_bytes(&self) -> usize {
        self.allocated.get()
    }

    /// Register a freshly allocated box, answering `false` when the registry cannot grow.
    ///
    /// No counter and no header field is written until the registry slot is secured: a
    /// failed registration leaves `boxes`, `free_slots`, `live` and `allocated` exactly as
    /// they were, which is what lets [`Gc::try_new`] hand the caller an error instead of
    /// aborting.
    fn try_register(&self, h: NonNull<Header>) -> bool {
        let mut boxes = self.boxes.borrow_mut();
        let slot = match self.free_slots.borrow_mut().pop() {
            Some(slot) => {
                boxes[slot] = Some(h);
                slot
            }
            None => {
                // `try_reserve` precedes every write: a refusal here leaves the registry
                // and every counter untouched.
                if boxes.try_reserve(1).is_err() {
                    return false;
                }
                boxes.push(Some(h));
                boxes.len() - 1
            }
        };
        // SAFETY: `h` points at a live box we just allocated.
        let header = unsafe { h.as_ref() };
        header.slot.set(slot);
        self.live.set(self.live.get() + 1);
        // The payload is counted from the start, not when it first changes: a string's
        // bytes never change, and they are the whole reason the counter exists.
        // SAFETY: the box is live and holds its value.
        let payload = unsafe { (header.payload_fn)(h) };
        let bytes = header.size + payload;
        self.allocated.set(self.allocated.get() + bytes);
        // Last, and after every borrow above has been released: the callback is ordinary
        // user code and may do anything except allocate from this heap.
        drop(boxes);
        self.note(AllocEvent::Allocate {
            address: h.as_ptr() as usize,
            bytes,
        });
        true
    }

    fn deregister(&self, h: NonNull<Header>) {
        // SAFETY: `h` points at a live box (we are on its release path).
        let header = unsafe { h.as_ref() };
        let slot = header.slot.get();
        if slot == usize::MAX {
            return;
        }

        header.slot.set(usize::MAX);
        {
            let mut boxes = self.boxes.borrow_mut();
            boxes[slot] = None;
        }
        self.free_slots.borrow_mut().push(slot);
        self.live.set(self.live.get() - 1);
        // Saturating, not `-`: the counter is maintained by the containers that grow their
        // payload in place, and a container that reports a shrink it never reported as a
        // growth would take the counter below zero and abort the process *during* a drop —
        // the worst place for a panic, because it runs while other boxes are being
        // released. Drifting low costs a limit that is slightly generous; drifting into a
        // panic costs the program. `payload_accounting_returns_to_zero` in the tests is
        // what keeps the drift from going unnoticed.
        self.allocated
            .set(self.allocated.get().saturating_sub(header.size));
    }

    /// Run the cycle collector.
    ///
    /// Objects that are only reachable from garbage are dropped and freed;
    /// everything reachable from a handle living outside the heap survives.
    pub fn collect(&self) -> CollectStats {
        let snapshot: Vec<NonNull<Header>> =
            self.boxes.borrow().iter().flatten().copied().collect();
        let before = snapshot.len();
        if before == 0 {
            return CollectStats {
                before: 0,
                collected: 0,
                after: 0,
                passes: 1,
            };
        }

        // 1. gc_refs = strong.
        for &h in &snapshot {
            // SAFETY: every pointer in the snapshot came from a registered box
            // that cannot be freed while we hold no handles to it... see note
            // below: no user code runs between snapshot and marking, and boxes
            // are only freed once their strong count reaches zero, which cannot
            // happen without user code.
            let header = unsafe { h.as_ref() };
            header.gc_refs.set(header.strong.get() as isize);
            header.marked.set(false);
        }

        // 2. Subtract internal edges.
        let mut buf: Vec<NonNull<Header>> = Vec::new();
        for &h in &snapshot {
            buf.clear();
            // SAFETY: see above; `trace` is a pure read of the graph.
            unsafe { trace_children(h, &mut buf) };
            for &child in &buf {
                // SAFETY: children are live boxes (they are referenced by a
                // live box, so their strong count is >= 1).
                let child = unsafe { child.as_ref() };
                child.gc_refs.set(child.gc_refs.get() - 1);
            }
        }

        // 3. Mark from roots (`gc_refs > 0` == referenced from outside the heap).
        let mut stack: Vec<NonNull<Header>> = Vec::new();
        for &h in &snapshot {
            // SAFETY: see above.
            let header = unsafe { h.as_ref() };
            if header.gc_refs.get() > 0 && !header.marked.get() {
                header.marked.set(true);
                stack.push(h);
            }
        }
        while let Some(h) = stack.pop() {
            buf.clear();
            // SAFETY: see above.
            unsafe { trace_children(h, &mut buf) };
            for &child in &buf {
                // SAFETY: see above.
                let header = unsafe { child.as_ref() };
                if !header.marked.get() {
                    header.marked.set(true);
                    stack.push(child);
                }
            }
        }

        // 4. Drop the unmarked boxes. Bump every one of them first so that
        //    releasing handles inside them cannot free a box we are still
        //    iterating over.
        let dead: Vec<NonNull<Header>> = snapshot
            .iter()
            .copied()
            .filter(|h| {
                // SAFETY: see above.
                !unsafe { h.as_ref() }.marked.get()
            })
            .collect();

        for &h in &dead {
            // SAFETY: see above.
            let header = unsafe { h.as_ref() };
            header.strong.set(header.strong.get() + 1);
        }
        for &h in &dead {
            // The payload goes with the value, and it has to be subtracted before the value
            // is dropped — afterwards there is nothing left to measure.
            // SAFETY: the box is live and still holds its value.
            unsafe { self.release_payload(h) };
            // SAFETY: `drop_fn` only touches this box's own value.
            unsafe { (h.as_ref().drop_fn)(h) };
            // The value is gone, so the object left the object graph; do it now
            // so that a (later) collection never sees a value-less box.
            self.deregister(h);
        }
        for &h in &dead {
            // SAFETY: see above.
            let header = unsafe { h.as_ref() };
            let strong = header.strong.get();
            header.strong.set(strong - 1);
            if strong == 1 && header.weak.get() == 0 {
                // SAFETY: no strong or weak references remain.
                unsafe { dealloc_box(h) };
            }
        }

        let after = self.live_count();
        CollectStats {
            before,
            collected: before - after,
            after,
            passes: 1,
        }
    }
}

/// # Safety
/// `h` must point at a live box.
unsafe fn trace_children(h: NonNull<Header>, out: &mut Vec<NonNull<Header>>) {
    // SAFETY: caller guarantees `h` is live; `trace_fn` only reads the value.
    let trace_fn = unsafe { h.as_ref().trace_fn };
    let mut tracer = Tracer { out };
    // SAFETY: as above.
    unsafe { trace_fn(h, &mut tracer) };
}

/// # Safety
/// `h` must point at a box that has already been deregistered and whose strong
/// and weak counts both reached zero.
unsafe fn dealloc_box(h: NonNull<Header>) {
    // SAFETY: caller guarantees the header is still allocated.
    let (size, align) = {
        let header = unsafe { h.as_ref() };
        (header.size, header.align)
    };
    // SAFETY: the allocation was made with this exact layout.
    unsafe {
        dealloc(
            h.as_ptr() as *mut u8,
            Layout::from_size_align_unchecked(size, align),
        )
    };
}

// ---------------------------------------------------------------------------
// Gc
// ---------------------------------------------------------------------------

/// Why [`Gc::try_new`] could not build a handle.
///
/// The two variants are the two allocations on the path: the object box itself, and the
/// heap's slot registry. Both leave the heap exactly as it was — no counter moves, no slot
/// is taken, and the value is dropped once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GcAllocError {
    /// The `GcBox<T>` allocation returned null.
    BoxAllocation,
    /// The heap's registry of live boxes could not grow.
    HeapRegistry,
}

/// A strong, reference-counted handle to a heap value.
///
/// `Gc<T>` is a pointer-sized handle: cloning is cheap, [`Deref`] gives `&T`,
/// and the value is released as soon as the last handle is gone (cycles need
/// [`Heap::collect`]).
pub struct Gc<T: Trace + 'static> {
    ptr: NonNull<GcBox<T>>,
}

impl<T: Trace + 'static> Gc<T> {
    /// Allocate `value` on `heap` and return a handle to it.
    ///
    /// Total: when the allocator refuses, this aborts through the standard allocation-error
    /// handler, the way `Box::new` always has. A caller that has to turn a refusal into an
    /// error uses [`Gc::try_new`].
    pub fn new(heap: &Heap, value: T) -> Gc<T> {
        match Gc::try_new(heap, value) {
            Ok(gc) => gc,
            Err(_) => std::alloc::handle_alloc_error(Layout::new::<GcBox<T>>()),
        }
    }

    /// Allocate `value` on `heap`, answering an error when the allocator refuses.
    ///
    /// The two allocations on the path are the box itself and the heap's registry slot; a
    /// refusal at either one leaves the heap untouched — `live_count`, `used_bytes` and the
    /// slot table do not move, and `value` is dropped exactly once.
    pub fn try_new(heap: &Heap, value: T) -> Result<Gc<T>, GcAllocError> {
        let layout = Layout::new::<GcBox<T>>();
        // SAFETY: `GcBox<T>` holds a `Header`, so `layout` has non-zero size as `alloc`
        // requires. The allocation is freed with this same layout on every failure path
        // below, or by `dealloc_box` once the box is registered.
        let raw = unsafe { alloc(layout) as *mut GcBox<T> };
        let Some(raw) = NonNull::new(raw) else {
            // `value` drops here, exactly once; nothing in the heap was written.
            return Err(GcAllocError::BoxAllocation);
        };
        // SAFETY: `raw` is a fresh allocation of exactly `GcBox<T>`'s layout and holds no
        // initialised bytes, so the write initialises it without owing a drop.
        unsafe {
            raw.as_ptr().write(GcBox {
                header: Header {
                    strong: Cell::new(1),
                    weak: Cell::new(0),
                    gc_refs: Cell::new(1),
                    marked: Cell::new(false),
                    slot: Cell::new(usize::MAX),
                    heap: NonNull::from(heap),
                    trace_fn: trace_impl::<T>,
                    drop_fn: drop_impl::<T>,
                    visit_fn: visit_impl::<T>,
                    payload_fn: payload_impl::<T>,
                    size: std::mem::size_of::<GcBox<T>>(),
                    align: std::mem::align_of::<GcBox<T>>(),
                },
                value: UnsafeCell::new(Some(value)),
            });
        }
        // The header pointer is built by hand rather than through a `Gc`: a handle has a
        // `Drop` that would release a box the registry never took.
        // SAFETY: `Header` is the first field of `GcBox<T>` (`#[repr(C)]`).
        let header = unsafe { NonNull::new_unchecked(raw.as_ptr().cast::<Header>()) };
        if !heap.try_register(header) {
            // Take the value out before freeing: it is dropped once, here, and the box
            // itself is freed with the layout it was allocated with.
            let taken = unsafe { (*raw.as_ptr()).value.get().as_mut() }.and_then(Option::take);
            drop(taken);
            // SAFETY: the allocation came from `alloc(layout)` above, was never registered
            // and no handle to it exists.
            unsafe { dealloc(raw.as_ptr() as *mut u8, layout) };
            return Err(GcAllocError::HeapRegistry);
        }
        if heap.live_count() > heap.threshold() {
            heap.collect();
        }
        Ok(Gc { ptr: raw })
    }

    /// The heap this value lives on.
    pub fn heap(&self) -> &Heap {
        // SAFETY: the heap outlives the box (documented contract).
        unsafe { self.ptr.as_ref().header.heap.as_ref() }
    }

    /// Number of strong handles (including internal edges).
    pub fn strong_count(&self) -> usize {
        // SAFETY: the handle keeps the box alive.
        unsafe { self.ptr.as_ref().header.strong.get() }
    }

    /// Whether two handles point at the same box.
    pub fn ptr_eq(&self, other: &Gc<T>) -> bool {
        self.ptr == other.ptr
    }

    /// A stable identity for the box, for tables keyed by "which object is this".
    ///
    /// Only meaningful while some handle keeps the box alive, which is the case for every
    /// caller: a live `Gc` is what is being hashed.
    pub fn identity(&self) -> usize {
        self.ptr.as_ptr() as *const () as usize
    }

    /// A mutable borrow of the value, when this handle is its *only* owner.
    ///
    /// This is what lets a string grow in place: `s += "abc"` in a loop is a copy of the
    /// whole string per iteration without it, and an amortised append with it. The
    /// reference does the same thing under the same condition (`JS_ConcatStringInPlace`
    /// checks `ref_count == 1`), so the two engines make the same trade.
    ///
    /// `None` whenever anyone else could be looking:
    ///
    /// * `strong > 1` — another [`Gc`] handle, or an edge from a live object.
    /// * `weak > 0` — a [`WeakGc`] can call [`WeakGc::upgrade`] through a *shared*
    ///   borrow, so a strong count of one is not enough to rule out a handle appearing
    ///   while the returned borrow is alive. This is the condition `Rc::get_mut` gets for
    ///   free and a split strong/weak count does not.
    ///
    /// The caller must also not run the collector — or allocate, which can trigger one —
    /// while the borrow is alive: marking calls [`Trace::trace`] through a shared borrow.
    /// Every use in the engine is a `Vec` append that allocates no box, which is why the
    /// rule is stated rather than enforced.
    pub fn get_mut(&mut self) -> Option<&mut T> {
        // SAFETY: the handle keeps the box alive; `strong == 1` says no other strong
        // handle exists, and `weak == 0` says neither does one that could be upgraded
        // while the borrow is alive.
        let boxed = unsafe { self.ptr.as_ref() };
        if boxed.header.strong.get() != 1 || boxed.header.weak.get() != 0 {
            return None;
        }
        // SAFETY: the counts above rule out every other access path, so this is the sole
        // live reference to the value. `UnsafeCell::get` is the documented door.
        unsafe { (*boxed.value.get()).as_mut() }
    }

    /// Whether this handle points at the box `other` refers to, expired or not.
    ///
    /// A `WeakMap` stores weak handles but compares against live keys, so the comparison
    /// has to span both handle types without upgrading (which would resurrect the key).
    pub fn upgrades_to(&self, other: &WeakGc<T>) -> bool {
        self.ptr == other.ptr
    }

    /// Create a non-owning handle.
    pub fn downgrade(&self) -> WeakGc<T> {
        // SAFETY: the handle keeps the box alive.
        let header = unsafe { &self.ptr.as_ref().header };
        header.weak.set(header.weak.get() + 1);
        WeakGc { ptr: self.ptr }
    }

    #[inline]
    fn header(&self) -> NonNull<Header> {
        // SAFETY: `Header` is the first field of `GcBox<T>` (`#[repr(C)]`).
        unsafe { NonNull::new_unchecked(self.ptr.as_ptr().cast::<Header>()) }
    }
}

impl<T: Trace + 'static> Clone for Gc<T> {
    fn clone(&self) -> Gc<T> {
        // SAFETY: the handle keeps the box alive.
        let header = unsafe { &self.ptr.as_ref().header };
        header.strong.set(header.strong.get() + 1);
        Gc { ptr: self.ptr }
    }
}

impl<T: Trace + 'static> Drop for Gc<T> {
    fn drop(&mut self) {
        dec_strong(self.header());
    }
}

impl<T: Trace + 'static> Deref for Gc<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the handle keeps the box and its value alive.
        unsafe {
            (*self.ptr.as_ptr())
                .value
                .get()
                .as_ref()
                .expect("UnsafeCell pointer is never null")
                .as_ref()
                .expect("Gc value accessed after it was dropped")
        }
    }
}

impl<T: Trace + 'static> fmt::Debug for Gc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Gc({:p}, strong={})",
            self.ptr.as_ptr(),
            self.strong_count()
        )
    }
}

impl<T: Trace + 'static> Trace for Gc<T> {
    #[inline]
    fn trace(&self, tracer: &mut Tracer) {
        tracer.visit(self);
    }

    /// What the *pointee* owns, which is counted against the pointee's own box.
    ///
    /// Forwarded so that `gc.external_bytes()` is not a silent zero, but a container must
    /// never add this to its own total: it would count the child's payload twice, once here
    /// and once when the child's box is registered.
    #[inline]
    fn external_bytes(&self) -> usize {
        (**self).external_bytes()
    }
}

/// # Safety
/// `h` must point at a live box.
fn dec_strong(h: NonNull<Header>) {
    // SAFETY: caller guarantees liveness; a handle owns one strong reference.
    let header = unsafe { h.as_ref() };
    let strong = header.strong.get();
    debug_assert!(strong > 0, "Gc strong count underflow");
    if strong == 1 {
        // The box no longer has a strong reference, but it must not be finalized by
        // recursing through this drop: freeing a deep chain would overflow the Rust stack.
        // The heap's release queue drains it iteratively instead. The count stays at one
        // so the queue itself holds the box: a `WeakGc` dropped before the queue drains
        // must not free a header whose value is still waiting to be finalized.
        // SAFETY: caller guarantees the header is live and its heap outlives it.
        let heap = unsafe { header.heap.as_ref() };
        heap.defer_release(h);
    } else {
        header.strong.set(strong - 1);
    }
}

/// # Safety
/// `h` must point at a box whose strong count just reached zero.
unsafe fn release(h: NonNull<Header>) {
    // Hold the allocation for the duration of the drop by pretending one strong reference
    // still exists. Dropping the value can release the *last* `WeakGc` that points at this
    // very box — `Owner { weak: WeakGc<Back> }` inside `Back { owner: Gc<Owner> }` is
    // exactly that shape — and `WeakGc::drop` frees a box whose strong count is zero. The
    // header reads below would then touch freed memory.
    //
    // The collector's step 4 already does this (it bumps every dead box before dropping
    // it); this is the same trick on the reference-counting path.
    let header = unsafe { h.as_ref() };
    header.strong.set(1);
    // SAFETY: the value is still there, and the heap outlives its boxes.
    unsafe {
        header.heap.as_ref().release_payload(h);
        (header.drop_fn)(h);
    }
    // SAFETY: the allocation was held above, so the header is still ours.
    let header = unsafe { h.as_ref() };
    // A box without a value is no longer part of the object graph, so the collector must
    // not see it; weak handles may still point at the header.
    // SAFETY: the heap outlives its boxes (documented contract).
    unsafe { header.heap.as_ref() }.deregister(h);
    header.strong.set(0);
    if header.weak.get() == 0 {
        // SAFETY: no strong or weak references remain.
        unsafe { dealloc_box(h) };
    }
}

// ---------------------------------------------------------------------------
// WeakGc
// ---------------------------------------------------------------------------

/// A non-owning handle to a heap value.
///
/// Keeps the box header (but not the value) alive, so [`WeakGc::upgrade`] can
/// tell whether the value is still there. Weak handles are not traced: they do
/// not keep anything alive and they do not take part in cycle detection, which
/// is what `WeakRef`/`WeakMap` need.
pub struct WeakGc<T: Trace + 'static> {
    ptr: NonNull<GcBox<T>>,
}

impl<T: Trace + 'static> WeakGc<T> {
    /// Try to obtain a strong handle.
    pub fn upgrade(&self) -> Option<Gc<T>> {
        // SAFETY: the weak handle keeps the box allocation alive.
        let header = unsafe { &self.ptr.as_ref().header };
        if header.strong.get() == 0 {
            None
        } else {
            header.strong.set(header.strong.get() + 1);
            Some(Gc { ptr: self.ptr })
        }
    }

    /// Whether the value has been released.
    pub fn is_expired(&self) -> bool {
        // SAFETY: the weak handle keeps the box allocation alive.
        unsafe { self.ptr.as_ref() }.header.strong.get() == 0
    }

    /// Whether two handles point at the same box, live or expired.
    ///
    /// This is the key comparison a `WeakMap` needs: two objects are one key exactly when
    /// they are one allocation, and comparing addresses answers that without upgrading —
    /// so an expired entry still compares equal to nothing and can be swept.
    pub fn ptr_eq(&self, other: &WeakGc<T>) -> bool {
        self.ptr == other.ptr
    }
}

impl<T: Trace + 'static> Clone for WeakGc<T> {
    fn clone(&self) -> WeakGc<T> {
        // SAFETY: the weak handle keeps the box allocation alive.
        let header = unsafe { &self.ptr.as_ref().header };
        header.weak.set(header.weak.get() + 1);
        WeakGc { ptr: self.ptr }
    }
}

impl<T: Trace + 'static> Drop for WeakGc<T> {
    fn drop(&mut self) {
        // SAFETY: this weak handle owns one weak reference.
        let header = unsafe { &self.ptr.as_ref().header };
        let weak = header.weak.get();
        debug_assert!(weak > 0, "WeakGc weak count underflow");
        header.weak.set(weak - 1);
        if weak == 1 && header.strong.get() == 0 {
            // SAFETY: the header keeps its address until both counts are zero,
            // and the last reference of either kind just went away.
            let h = unsafe { NonNull::new_unchecked(self.ptr.as_ptr().cast::<Header>()) };
            unsafe { dealloc_box(h) };
        }
    }
}

impl<T: Trace + 'static> fmt::Debug for WeakGc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "WeakGc({:p}, expired={})",
            self.ptr.as_ptr(),
            self.is_expired()
        )
    }
}

impl<T: Trace + 'static> Trace for WeakGc<T> {
    #[inline]
    fn trace(&self, _tracer: &mut Tracer) {}
}
