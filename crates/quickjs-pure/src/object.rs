//! The object model: property tables, arrays, functions, and the prototype chain.
//!
//! QuickJS splits an object into a *shape* (the property names and their
//! attributes, shared between objects with the same layout) and a *property
//! vector* (the values). That split is a performance feature, not a semantic one,
//! and it only pays off once objects are created in bulk; this model keeps the
//! property table per object, in insertion order, and therefore reproduces the
//! ordering rules directly.
//!
//! Insertion order is load-bearing: `for (k in o)` and `Object.keys` iterate in the
//! order properties were defined, with integer-like keys first in ascending order.

use std::cell::RefCell;

use js_compile::bytecode::Function as CompiledFunction;
use js_gc::{Gc, Trace, Tracer, WeakGc};

use std::fmt;
use std::rc::Rc;

use crate::value::{Cell, JsSymbol, Value};

/// A collection's `[[MapData]]` with its positions and tombstones.
type CollectionSlots = Vec<Option<(Value, Value)>>;

/// An internal dense-array operation could not allocate.
///
/// Public array methods keep their historical infallible signatures; their internal
/// fallible counterparts use this type so engine call sites can turn it into the
/// catchable `InternalError: out of memory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArrayAllocError {
    /// The allocator refused a growth request.
    OutOfMemory,
}

fn abort_on_array_alloc_failure<T>(result: Result<T, ArrayAllocError>) -> T {
    match result {
        Ok(value) => value,
        Err(ArrayAllocError::OutOfMemory) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<Value>())
        }
    }
}

/// Abort in the historical way when a public property-table method cannot allocate.
///
/// The public `define*` methods have total signatures (they predate the fallible
/// engine-internal counterparts); the crate-private `try_define*` /
/// `try_create_data_key_fallible` pair reports the refusal instead so a script can catch
/// `InternalError: out of memory`.
fn abort_on_prop_alloc_failure<T>(result: Result<T, std::collections::TryReserveError>) -> T {
    match result {
        Ok(value) => value,
        Err(_) => {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<(PropertyKey, Property)>())
        }
    }
}

fn try_resize_elements(elements: &mut Vec<Value>, needed: usize) -> Result<(), ArrayAllocError> {
    if needed > elements.len() {
        elements
            .try_reserve(needed - elements.len())
            .map_err(|_| ArrayAllocError::OutOfMemory)?;
        elements.resize(needed, Value::Hole);
    }
    Ok(())
}

/// The bytes an `ArrayBuffer` owns, plus whether they have been detached.
///
/// `transfer()` moves the bytes to a new buffer and leaves this one empty and detached; a
/// view of a detached buffer reads `undefined` from every index.
pub struct BufferStorage {
    /// The bytes, in memory order.
    ///
    /// `bytes.len()` *is* the byte length: resizing is `Vec::resize`, which is what keeps the
    /// length, the capacity and the pointer from ever disagreeing.
    pub bytes: Vec<u8>,
    /// Whether `transfer()` has taken the bytes away.
    pub detached: bool,
    /// The most bytes this buffer may grow to, or `None` when it cannot grow at all.
    ///
    /// `Some(max)` is what `new ArrayBuffer(n, {maxByteLength: max})` asks for: `resizable`
    /// answers `true`, `maxByteLength` answers `max`, and `resize` may move the length
    /// anywhere up to it. A fixed-length buffer answers `false`/the byte length.
    pub max_byte_length: Option<usize>,
    /// Whether the bytes are immutable — the `immutable` ArrayBuffer proposal's flag.
    ///
    /// An immutable buffer may be read from but never written through: every element store,
    /// every `fill`/`set`/`sort`/`copyWithin`, every DataView setter and every base64/hex
    /// decode into it is a `TypeError`. It is also fixed-length and cannot be detached, so
    /// `resize`, `transfer` and `transferToFixedLength` reject it rather than merely having
    /// nothing to do.
    pub immutable: bool,
    /// A host's "release this block" callback, run when the storage dies.
    ///
    /// This is what lets the C API's `JS_NewArrayBuffer` honour its `free_func` contract: the
    /// header says the block is released when the buffer is collected, not when it is built,
    /// and a host that counts allocations sees the difference. The bytes themselves are
    /// *copied* — this engine's storage is a `Vec<u8>` and cannot alias a foreign pointer
    /// without a second representation of every typed-array operation — so the callback
    /// releases the host's original block while the storage keeps its own copy. Writes the
    /// host makes to its block after the call are therefore not visible to script, which is
    /// the one documented difference.
    pub release: Option<Box<dyn FnOnce()>>,
}

impl BufferStorage {
    /// Storage for a fixed-length buffer, which is what every caller but a resizable
    /// constructor wants.
    pub fn fixed(bytes: Vec<u8>) -> BufferStorage {
        BufferStorage {
            bytes,
            detached: false,
            max_byte_length: None,
            immutable: false,
            release: None,
        }
    }

    /// Storage for a fixed-length buffer whose origin block has to be released at collection.
    ///
    /// The C API's `JS_NewArrayBuffer(ctx, buf, len, free_func, opaque, …)`: the bytes are a
    /// copy, and `release` is the closure that calls `free_func(opaque, buf)` when this
    /// storage is dropped. Keeping the closure here rather than calling it at construction is
    /// the whole difference between honouring the header and approximating it.
    pub fn fixed_with_release(bytes: Vec<u8>, release: Box<dyn FnOnce()>) -> BufferStorage {
        BufferStorage {
            bytes,
            detached: false,
            max_byte_length: None,
            immutable: false,
            release: Some(release),
        }
    }

    /// Storage for a resizable buffer of `bytes` bytes that may grow to `max`.
    pub fn resizable(bytes: Vec<u8>, max: usize) -> BufferStorage {
        BufferStorage {
            bytes,
            detached: false,
            max_byte_length: Some(max),
            immutable: false,
            release: None,
        }
    }

    /// Whether `resize` can change this buffer's length.
    pub fn is_resizable(&self) -> bool {
        self.max_byte_length.is_some()
    }

    /// Storage for a fixed-length buffer that script may not write through.
    ///
    /// What `sliceToImmutable` and `transferToImmutable` build. `max_byte_length` stays
    /// `None` but is unreachable through `resize`, which rejects on `immutable` first: an
    /// immutable buffer is fixed-length by construction, not by coincidence.
    pub fn immutable(bytes: Vec<u8>) -> BufferStorage {
        BufferStorage {
            bytes,
            detached: false,
            max_byte_length: None,
            immutable: true,
            release: None,
        }
    }

    /// What `maxByteLength` reports: the ceiling for a resizable buffer, and the current
    /// length for a fixed one — which is what the getter's `IsDetachedBuffer`/`IsFixedLength`
    /// split in the spec amounts to once the length stops changing.
    pub fn max_byte_length(&self) -> usize {
        match self.max_byte_length {
            Some(max) => max,
            None => self.bytes.len(),
        }
    }
}

impl Drop for BufferStorage {
    fn drop(&mut self) {
        // The host's callback runs here rather than in the constructor: that is the contract
        // `JS_NewArrayBuffer`'s `free_func` states, and the difference is observable to a
        // host that counts how many blocks it owns at any moment.
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// How long a view is, which for a resizable buffer is not a constant.
///
/// `new Uint8Array(resizableBuffer)` with no length argument is **length-tracking**
/// (§23.2.5.1 step 8: the length comes out `auto`): the view has no length of its own, it
/// has a rule for computing one from the buffer's *current* byte length. Growing the
/// buffer therefore grows the view, and shrinking it to nothing empties the view without
/// detaching anything. An explicit length — or a view of a fixed-length buffer — is the
/// other case, and its length stays put while the buffer may not fit it any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ViewLength {
    /// The length the view was created with, in its own units.
    Fixed(usize),
    /// Recomputed from the buffer's byte length on every access.
    Tracking,
}

impl ViewLength {
    /// The length as an integer, for the paths that know the view is in bounds.
    pub fn stored(self) -> usize {
        match self {
            ViewLength::Fixed(length) => length,
            // Only reachable for a view whose length was just computed; `geometry` is the
            // one place that knows what a tracking view currently measures.
            ViewLength::Tracking => 0,
        }
    }

    /// Whether the length follows the buffer rather than being fixed at construction.
    pub fn is_tracking(self) -> bool {
        matches!(self, ViewLength::Tracking)
    }
}

/// A view's geometry at this instant: its byte offset, its length in its own units, and
/// whether it is out of bounds.
///
/// This is the whole of §10.4.5.12 (`IsTypedArrayOutOfBounds`, `TypedArrayLength`,
/// `TypedArrayByteOffset`) shared between typed arrays and `DataView`, which differ only in
/// what one unit is. Nothing is cached on the view: the same view goes out of bounds when
/// its buffer shrinks and back in bounds when it grows again, and every read has to ask.
///
/// Out of bounds answers `(0, 0, true)` rather than the last good numbers, because that is
/// what the spec's accessors report — `ta.byteOffset` is `0`, not the offset it was built
/// with, once the buffer can no longer hold the view.
fn view_geometry(
    offset: usize,
    length: ViewLength,
    unit: usize,
    buffer_bytes: usize,
    detached: bool,
) -> (usize, usize, bool) {
    if detached {
        return (0, 0, true);
    }
    match length {
        // A tracking view only falls out of bounds when its *offset* alone is past the end;
        // otherwise a partial element is simply not an element.
        ViewLength::Tracking => {
            if offset > buffer_bytes {
                (0, 0, true)
            } else {
                (offset, (buffer_bytes - offset) / unit, false)
            }
        }
        ViewLength::Fixed(count) => {
            if offset.saturating_add(count.saturating_mul(unit)) > buffer_bytes {
                (0, 0, true)
            } else {
                (offset, count, false)
            }
        }
    }
}

impl JsObject {
    /// The storage of this object, when it is an `ArrayBuffer`.
    pub fn array_buffer_storage(&self) -> Option<Rc<RefCell<BufferStorage>>> {
        match &self.data.borrow().kind {
            ObjectKind::ArrayBuffer(storage) => Some(storage.clone()),
            _ => None,
        }
    }

    /// Make this object an `ArrayBuffer` owning `storage`.
    pub fn set_array_buffer(&self, storage: Rc<RefCell<BufferStorage>>) {
        self.data.borrow_mut().kind = ObjectKind::ArrayBuffer(storage);
    }

    /// Make this object an `ArrayBuffer` and report its bytes to `heap`.
    ///
    /// [`set_array_buffer`](Self::set_array_buffer) cannot do this itself because it has no
    /// heap handle, and the bytes become part of the heap's accounting only when the object
    /// is registered.  A buffer is registered as an ordinary object first and turned into an
    /// `ArrayBuffer` afterwards, so without this second step the backing store would be
    /// missing from `allocated` until collection, while collection still subtracts it.
    ///
    /// The capacity (not the length) is charged, matching [`JsObject::external_bytes`].
    pub fn set_array_buffer_accounted(
        &self,
        heap: &js_gc::Heap,
        storage: Rc<RefCell<BufferStorage>>,
    ) {
        let before = self
            .array_buffer_storage()
            .map_or(0, |old| old.borrow().bytes.capacity());
        let after = storage.borrow().bytes.capacity();
        self.set_array_buffer(storage);
        heap.adjust_payload(after as isize - before as isize);
    }

    /// The live entries of this object, when it is a `Map` or a `Set`.
    ///
    /// Tombstones are skipped, so this is what every *reader* wants. A live iterator must
    /// not use it — see [`JsObject::collection_slots`].
    pub fn collection_entries(&self) -> Option<Vec<(Value, Value)>> {
        match &self.data.borrow().kind {
            ObjectKind::Collection { entries, .. } => {
                Some(entries.iter().flatten().cloned().collect())
            }
            _ => None,
        }
    }

    /// [`JsObject::collection_entries`] with a fallible snapshot allocation.
    ///
    /// Map/Set builtins use this instead of the public infallible helper so a
    /// script-sized collection can fail as a catchable `InternalError` instead of aborting
    /// in the middle of a method.
    pub(crate) fn try_collection_entries(
        &self,
    ) -> Result<Option<Vec<(Value, Value)>>, std::collections::TryReserveError> {
        match &self.data.borrow().kind {
            ObjectKind::Collection { entries, .. } => {
                let live = entries.iter().flatten().count();
                let mut result = Vec::new();
                result.try_reserve_exact(live)?;
                for entry in entries.iter().flatten() {
                    result.push(entry.clone());
                }
                Ok(Some(result))
            }
            _ => Ok(None),
        }
    }

    /// The entries **with their positions**, tombstones included.
    ///
    /// This is `[[MapData]]`, and the reason a `Map`/`Set` iterator can be live: the spec
    /// deletes by emptying a slot rather than by shifting the list, so an index a running
    /// iterator holds keeps pointing at the same entry. With `retain`-style deletion,
    /// `new Set([a,b,c])` walked by `forEach` skipped `b` as soon as the callback removed
    /// `a` (`Map/prototype/forEach/deleted-values-during-foreach`).
    pub fn collection_slots(&self) -> Option<Vec<Option<(Value, Value)>>> {
        match &self.data.borrow().kind {
            ObjectKind::Collection { entries, .. } => Some(entries.clone()),
            _ => None,
        }
    }

    /// [`JsObject::collection_slots`] with a fallible snapshot allocation.
    pub(crate) fn try_collection_slots(
        &self,
    ) -> Result<Option<CollectionSlots>, std::collections::TryReserveError> {
        match &self.data.borrow().kind {
            ObjectKind::Collection { entries, .. } => {
                let mut result = Vec::new();
                result.try_reserve_exact(entries.len())?;
                for entry in entries {
                    result.push(entry.clone());
                }
                Ok(Some(result))
            }
            _ => Ok(None),
        }
    }

    /// Whether this object owns a property whose key is an **array index**.
    ///
    /// The array methods' element fast paths write straight into the element vector, which
    /// skips the prototype walk `[[Set]]` and `HasProperty` would do. That is equivalent
    /// only while no prototype can intercept an index — `Array.prototype[0]` with a setter
    /// must run (`Array/prototype/push/set-length-array-is-frozen`), and a
    /// prototype-supplied index is a present element to `reverse`
    /// (`S15.4.4.8_A4_T1`).
    pub fn has_indexed_own_property(&self) -> bool {
        let data = self.data.borrow();
        // An array prototype keeps its indices in the dense vector instead, and that answer
        // is O(1) — so it is computed every time rather than memoized. Memoizing it would
        // mean bumping an epoch on every dense store, which is the one thing this whole
        // fast path exists to keep cheap.
        if matches!(&data.kind, ObjectKind::Array { length, .. } if *length > 0) {
            return true;
        }
        // The table scan below is what `Array.prototype.push` used to pay **per element**,
        // because §10.4.4.3's `Set` asks this of every object on the chain before writing
        // an index that is a hole, and `push` always writes at `length`. On
        // `Array.prototype` and `Object.prototype` that is a scan of every builtin plus an
        // `array_index` parse per key, twice per push: measured at 2× the whole case
        // (`array:push` 160 → 314 ms between v0.14.2 and v0.17.45).
        //
        // A prototype's table changes almost never, so the answer is memoized against a
        // per-object epoch that every mutation of the table bumps. Getting this wrong is a
        // silent wrong answer (a setter on `Array.prototype[0]` would not fire), so the
        // debug build re-scans and compares: `cargo test` therefore exercises both.
        let epoch = data.props_epoch.get();
        let memo = data.indexed_memo.get();
        if memo != 0 && memo >> 1 == epoch {
            let answer = memo & 1 != 0;
            debug_assert_eq!(answer, data.scan_indexed_own_property());
            return answer;
        }
        let answer = data.scan_indexed_own_property();
        data.indexed_memo.set((epoch << 1) | u32::from(answer));
        answer
    }

    /// Whether this function's body is **strict**, which decides what `caller` and
    /// `arguments` do.
    ///
    /// §10.2.5/§10.2.4: a sloppy function answers `undefined` for both; a strict one
    /// reaches the `%ThrowTypeError%` pair on `Function.prototype` and throws. The
    /// distinction is exactly the body's own mode — `function f(){"use strict";}` is
    /// strict even at the top of a sloppy script — so it has to be read off the compiled
    /// code rather than off the enclosing context.
    pub fn function_is_strict(&self) -> bool {
        match &self.data.borrow().kind {
            ObjectKind::Function(Callable::Bytecode(function)) => function.code.code.strict,
            _ => false,
        }
    }

    /// What this object is a Reference to, when it is one.
    ///
    /// A Reference never escapes to script — it lives on the operand stack between the
    /// `make_*_ref` that builds it and the `get_ref_value`/`put_ref_value` that consume it
    /// — so nothing but the reference opcodes should ever see `Some`.
    pub fn reference(&self) -> Option<RefTarget> {
        // Cloned rather than borrowed: the borrow guard would have to be held while the
        // opcode runs script (a getter, a `ReferenceError`), and a reference is two words.
        let data = self.data.borrow();
        match &data.kind {
            ObjectKind::Reference(target) => Some(target.clone()),
            _ => None,
        }
    }

    /// Turn this object into a Reference.
    pub fn set_reference(&self, target: RefTarget) {
        self.data.borrow_mut().kind = ObjectKind::Reference(target);
    }

    /// Whether this object is a `Set` rather than a `Map`.
    pub fn collection_is_set(&self) -> Option<bool> {
        match &self.data.borrow().kind {
            ObjectKind::Collection { is_set, .. } => Some(*is_set),
            _ => None,
        }
    }

    /// Make this object a `Map` or `Set` holding `entries`, with no tombstones.
    ///
    /// The whole-list form: for the callers that rebuild the collection (species results,
    /// `Set` operations). A method that must *preserve* the positions a running iterator
    /// depends on uses [`JsObject::set_collection_slots`].
    pub fn set_collection(&self, heap: &js_gc::Heap, entries: Vec<(Value, Value)>, is_set: bool) {
        let slots: Vec<Option<(Value, Value)>> = entries.into_iter().map(Some).collect();
        self.set_collection_slots(heap, slots, is_set);
    }

    /// [`JsObject::set_collection`] with a fallible conversion to explicit slots.
    ///
    /// The public method keeps its historical infallible signature; Map/Set builtins use
    /// this crate-private form so a bulk rebuild cannot abort on allocation failure.
    pub(crate) fn try_set_collection(
        &self,
        heap: &js_gc::Heap,
        entries: Vec<(Value, Value)>,
        is_set: bool,
    ) -> Result<(), std::collections::TryReserveError> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(entries.len())?;
        for entry in entries {
            slots.push(Some(entry));
        }
        self.set_collection_slots(heap, slots, is_set);
        Ok(())
    }

    /// [`JsObject::set_collection`] with explicit positions, tombstones included.
    pub fn set_collection_slots(
        &self,
        heap: &js_gc::Heap,
        entries: Vec<Option<(Value, Value)>>,
        is_set: bool,
    ) {
        let mut data = self.data.borrow_mut();
        let before = match &data.kind {
            ObjectKind::Collection { entries, .. } => entries.capacity(),
            _ => 0,
        };
        let after = entries.capacity();
        data.kind = ObjectKind::Collection { entries, is_set };
        charge_capacity::<Option<(Value, Value)>>(heap, before, after);
    }

    /// This object's weak entries, when it is a `WeakMap` or `WeakSet`.
    ///
    /// Expired handles are filtered out here rather than at the call site, so every reader
    /// sees the same live view of the map and a dead key can never be observed.
    pub fn weak_entries(&self) -> Option<Vec<(Value, Value)>> {
        match &self.data.borrow().kind {
            ObjectKind::WeakCollection { entries, .. } => Some(
                entries
                    .iter()
                    .filter_map(|(key, value)| key.upgrade().map(|key| (key, value.clone())))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// Whether this object is a `WeakSet` rather than a `WeakMap`.
    pub fn weak_is_set(&self) -> Option<bool> {
        match &self.data.borrow().kind {
            ObjectKind::WeakCollection { is_set, .. } => Some(*is_set),
            _ => None,
        }
    }

    /// Make this object a `WeakMap` or `WeakSet`, replacing any entries it had.
    pub fn set_weak_collection(
        &self,
        heap: &js_gc::Heap,
        entries: Vec<(WeakKey, Value)>,
        is_set: bool,
    ) {
        let mut data = self.data.borrow_mut();
        let before = match &data.kind {
            ObjectKind::WeakCollection { entries, .. } => entries.capacity(),
            _ => 0,
        };
        let after = entries.capacity();
        data.kind = ObjectKind::WeakCollection { entries, is_set };
        charge_capacity::<(WeakKey, Value)>(heap, before, after);
    }

    /// Store one entry in a weak collection, replacing the value for a live equal key.
    ///
    /// The comparison is pointer identity: a weak key has to be an object, and two objects
    /// are the same key exactly when they are the same object. Expired entries are dropped
    /// on the way through, which keeps the vector from growing without bound in a program
    /// that churns keys.
    pub fn weak_set(&self, key: WeakKey, value: Value) {
        let mut data = self.data.borrow_mut();
        let ObjectKind::WeakCollection { entries, .. } = &mut data.kind else {
            return;
        };
        entries.retain(|(existing, _)| !existing.is_expired());
        for (existing, slot) in entries.iter_mut() {
            if existing.same(&key) {
                *slot = value;
                return;
            }
        }
        entries.push((key, value));
    }

    /// Remove `key` from a weak collection, answering whether it was there.
    pub fn weak_delete(&self, key: &Value) -> bool {
        let mut data = self.data.borrow_mut();
        let ObjectKind::WeakCollection { entries, .. } = &mut data.kind else {
            return false;
        };
        let before = entries.len();
        entries.retain(|(existing, _)| !existing.is_expired() && !existing.matches(key));
        entries.len() != before
    }

    /// The target of a `WeakRef`, when this object is one.
    pub fn weak_ref_target(&self) -> Option<WeakKey> {
        match &self.data.borrow().kind {
            ObjectKind::WeakRef { target } => Some(target.clone()),
            _ => None,
        }
    }

    /// Make this object a `WeakRef` to `target`.
    pub fn set_weak_ref(&self, target: WeakKey) {
        self.data.borrow_mut().kind = ObjectKind::WeakRef { target };
    }

    /// The registry state, when this object is a `FinalizationRegistry`.
    pub fn finalization_state(&self) -> Option<Box<FinalizationState>> {
        match &self.data.borrow().kind {
            ObjectKind::Finalization(state) => Some(Box::new(FinalizationState {
                registrations: state
                    .registrations
                    .iter()
                    .map(|registration| Registration {
                        target: registration.target.clone(),
                        held_value: registration.held_value.clone(),
                        token: registration.token.clone(),
                    })
                    .collect(),
                cleanup: state.cleanup.clone(),
            })),
            _ => None,
        }
    }

    /// Replace a registry's state.
    pub fn set_finalization_state(&self, state: FinalizationState) {
        self.data.borrow_mut().kind = ObjectKind::Finalization(Box::new(state));
    }

    /// `(buffer, element, offset, length)`, when this object is a typed-array view.
    ///
    /// The offset and length are **effective**: a view whose buffer has been resized out
    /// from under it answers `(0, 0)`, and a length-tracking view answers what the buffer
    /// measures now — see [`view_geometry`].
    pub fn typed_array_parts(
        &self,
    ) -> Option<(
        Gc<JsObject>,
        crate::builtins::typedarray::ElementType,
        usize,
        usize,
    )> {
        self.typed_array_geometry()
            .map(|(buffer, element, offset, length, _)| (buffer, element, offset, length))
    }

    /// As [`JsObject::typed_array_parts`], plus whether the view is out of bounds.
    ///
    /// The extra flag cannot be recovered from the length: an empty view that legitimately
    /// sits at the end of its buffer is in bounds and answers `0`, while a view that shrank
    /// away is out of bounds and *also* answers `0`. Every method that runs
    /// `ValidateTypedArray` has to tell them apart, since one is allowed to return and the
    /// other has to throw.
    pub fn typed_array_geometry(
        &self,
    ) -> Option<(
        Gc<JsObject>,
        crate::builtins::typedarray::ElementType,
        usize,
        usize,
        bool,
    )> {
        let (buffer, element, offset, length) = match &self.data.borrow().kind {
            ObjectKind::TypedArray {
                buffer,
                element,
                offset,
                length,
            } => (buffer.clone(), *element, *offset, *length),
            _ => return None,
        };
        let storage = buffer.array_buffer_storage()?;
        let storage = storage.borrow();
        let (offset, length, oob) = view_geometry(
            offset,
            length,
            element.size(),
            storage.bytes.len(),
            storage.detached,
        );
        Some((buffer, element, offset, length, oob))
    }

    /// The view's **stored** geometry: `(buffer, element, offset, length)` as it was built,
    /// with no collapse for an out-of-bounds buffer.
    ///
    /// Apart from [`JsObject::typed_array_geometry`], which reports what a script sees, this
    /// is what `subarray` needs: §23.2.3.30 computes `beginByteOffset` from
    /// `O.[[ByteOffset]]`, and that slot keeps its value when the buffer shrinks — so
    /// `oobView.subarray(1)` still starts at the original offset once the buffer grows back
    /// (`subarray/result-byteOffset-from-out-of-bounds`).
    pub fn typed_array_stored(
        &self,
    ) -> Option<(
        Gc<JsObject>,
        crate::builtins::typedarray::ElementType,
        usize,
        ViewLength,
    )> {
        match &self.data.borrow().kind {
            ObjectKind::TypedArray {
                buffer,
                element,
                offset,
                length,
            } => Some((buffer.clone(), *element, *offset, *length)),
            _ => None,
        }
    }

    /// Whether this view's length follows its buffer rather than being fixed.
    pub fn typed_array_tracks_length(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::TypedArray {
                length: ViewLength::Tracking,
                ..
            }
        )
    }

    /// Whether this callable is a native function rather than compiled JavaScript.
    ///
    /// `construct` uses it to decide who builds the instance: a native constructor creates
    /// its own, after validating its arguments.
    pub fn is_native_function(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::Function(Callable::Native { .. })
        )
    }

    /// Whether this native constructor builds its own instance, so `new` must not pass one.
    pub fn native_creates_own_instance(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::Function(Callable::Native {
                own_instance: true,
                ..
            })
        )
    }

    /// Make this object a `DataView` over `buffer`.
    pub fn set_data_view(&self, buffer: Gc<JsObject>, offset: usize, length: ViewLength) {
        self.data.borrow_mut().kind = ObjectKind::DataView {
            buffer,
            offset,
            length,
        };
    }

    /// Whether this object has a `[[ViewedArrayBuffer]]` internal slot.
    ///
    /// Deliberately *not* `typed_array_parts().is_some() || data_view_parts().is_some()`
    /// written at each call site: `ArrayBuffer.isView` must answer `false` for a Proxy
    /// whose target is a view, because a Proxy has no such slot and `[[Get]]` is never
    /// reached. Keeping the predicate here means the "no proxy, no prototype" rule lives
    /// in one place.
    pub fn is_array_buffer_view(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::TypedArray { .. } | ObjectKind::DataView { .. }
        )
    }

    /// The `(buffer, offset, length)` of a `DataView`, or `None` when this is not one.
    ///
    /// Like [`JsObject::typed_array_parts`], the offset and length are effective: a
    /// `DataView` whose buffer shrank under it answers `(0, 0)`.
    pub fn data_view_parts(&self) -> Option<(Gc<JsObject>, usize, usize)> {
        self.data_view_geometry()
            .map(|(buffer, offset, length, _)| (buffer, offset, length))
    }

    /// As [`JsObject::data_view_parts`], plus whether the view is out of bounds.
    pub fn data_view_geometry(&self) -> Option<(Gc<JsObject>, usize, usize, bool)> {
        let (buffer, offset, length) = match &self.data.borrow().kind {
            ObjectKind::DataView {
                buffer,
                offset,
                length,
            } => (buffer.clone(), *offset, *length),
            _ => return None,
        };
        let storage = buffer.array_buffer_storage()?;
        let storage = storage.borrow();
        // A `DataView`'s unit is the byte, so the typed-array rule applies unchanged.
        let (offset, length, oob) =
            view_geometry(offset, length, 1, storage.bytes.len(), storage.detached);
        Some((buffer, offset, length, oob))
    }

    /// Whether this `DataView`'s length follows its buffer.
    pub fn data_view_tracks_length(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::DataView {
                length: ViewLength::Tracking,
                ..
            }
        )
    }

    /// Make this object a typed-array view of `length` elements.
    pub fn set_typed_array(
        &self,
        buffer: Gc<JsObject>,
        element: crate::builtins::typedarray::ElementType,
        offset: usize,
        length: ViewLength,
    ) {
        self.data.borrow_mut().kind = ObjectKind::TypedArray {
            buffer,
            element,
            offset,
            length,
        };
    }

    /// The element type, when this object is a typed-array view.
    pub fn typed_array_element_type(&self) -> Option<crate::builtins::typedarray::ElementType> {
        self.typed_array_parts().map(|(_, element, _, _)| element)
    }

    /// How many elements the view exposes, or `None` when this is not a view.
    ///
    /// A detached or resized-away buffer reports `0`: there is nothing to index. A
    /// length-tracking view reports what its buffer measures *now*, which is why this is
    /// computed rather than read.
    pub fn typed_array_length(&self) -> Option<usize> {
        self.typed_array_geometry()
            .map(|(_, _, _, length, _)| length)
    }

    /// Read one view element.
    ///
    /// Out-of-range and out-of-bounds reads are `undefined` rather than an error, which is
    /// what makes `a[999]`, `a[0]` after the buffer shrank, and every read of a detached
    /// view behave the way the language says.
    pub fn typed_array_element(&self, index: usize) -> Option<Value> {
        let (buffer, element, offset, length) = self.typed_array_parts()?;
        let storage = buffer.array_buffer_storage()?;
        let storage = storage.borrow();
        if storage.detached || index >= length {
            return Some(Value::Undefined);
        }
        // The buffer's own handle is where the heap comes from, so a BigInt element can be
        // allocated without every caller having to thread one through.
        Some(element.read(
            buffer.heap(),
            &storage.bytes,
            offset + index * element.size(),
        ))
    }

    /// Whether this view's buffer is immutable — the `immutable` ArrayBuffer proposal's
    /// flag, as seen through the view.
    ///
    /// Three internal methods consult it and nothing else does, which is why it is a
    /// question asked of the *buffer* rather than a field on the view: `[[GetOwnProperty]]`
    /// (a fixed index is non-writable and non-configurable), `[[DefineOwnProperty]]` (only
    /// a no-change descriptor is accepted) and `[[Set]]` (a store is *refused*, not
    /// performed), each with its own test262 directory under
    /// `TypedArrayConstructors/internals/`.
    pub fn typed_array_is_immutable(&self) -> bool {
        self.typed_array_parts()
            .and_then(|(buffer, _, _, _)| buffer.array_buffer_storage())
            .is_some_and(|storage| storage.borrow().immutable)
    }

    /// Store one view element, applying the type's wrap or clamp.
    ///
    /// `Some(Ok(()))` stored, `Some(Err(()))` refused the *value* — a Number into a BigInt
    /// view, which the caller turns into a `TypeError` — and `None` when this is not a
    /// view at all or the index is out of range, which is a silent no-op.
    pub fn typed_array_set(&self, index: usize, value: Value) -> Option<Result<(), &'static str>> {
        let (buffer, element, offset, length) = self.typed_array_parts()?;
        if index >= length {
            return Some(Ok(()));
        }
        let storage = buffer.array_buffer_storage()?;
        let mut storage = storage.borrow_mut();
        if storage.detached {
            return Some(Ok(()));
        }
        // `[[Set]]` on an immutable buffer is a **refusal**, not a silent no-op — that is
        // the whole difference from a detached buffer, and it is what makes a strict-mode
        // assignment throw and `Reflect.set` answer `false`
        // (`TypedArrayConstructors/internals/Set/immutable-buffer-key-is-canonical-strict`).
        // The reasons are `&'static str`s like the element-write failures, so the caller
        // decides whether to turn this into an exception.
        if storage.immutable {
            return Some(Err("ArrayBuffer is immutable"));
        }
        let stored = element.write(&mut storage.bytes, offset + index * element.size(), &value);
        Some(stored)
    }
}

/// A property of an object.
#[derive(Clone, Default)]
pub struct Property {
    /// The value of a data property.
    pub value: Option<Value>,
    /// The getter of an accessor property.
    pub getter: Option<Value>,
    /// The setter of an accessor property.
    pub setter: Option<Value>,
    /// Whether the value can be replaced.
    pub writable: bool,
    /// Whether `for`/`Object.keys` sees the property.
    pub enumerable: bool,
    /// Whether the property can be deleted or redefined.
    pub configurable: bool,
    /// Which of the four fields a *descriptor* names, when it is not all of them.
    ///
    /// `None` means "all of them", which is what a whole property looks like and what
    /// every existing caller hands over. The one producer of the partial shape is
    /// `SetIntegrityLevel`: §7.3.3 step 3.a builds `{ [[Configurable]]: false }`, plus
    /// `{ [[Writable]]: false }` at `Frozen`, and a proxy's `defineProperty` trap has to
    /// see *exactly* those fields — `proxy-with-defineProperty-handler` asserts
    /// `descriptor.value === undefined` and `descriptor.enumerable === undefined`.
    ///
    /// It rides on `Property` rather than becoming a second descriptor type because
    /// `[[DefineOwnProperty]]` already takes a `Property` and threads it through six
    /// internal methods; splitting the type would touch every one of them for a single
    /// caller. `None` is the default, so nothing else changes.
    pub descriptor_fields: Option<DescriptorFields>,
}

/// Which fields of a [`Property`] a descriptor names.
///
/// **Packed into one byte, on purpose.** It was six `bool`s, which made
/// `Option<DescriptorFields>` six bytes and pushed [`Property`](#) from 56 to 64 — and a
/// property is what every object literal, every array element write and every class field
/// copies. `{a:1,b:2}` in a loop measured 271 → 409 ms per million for that alone
/// (`object:allocate` 0.19x → 0.12x against the reference).
///
/// The `NonZeroU8` inner type is what keeps `Option` at one byte: a packed value always has
/// the "partial" bit set, so zero is not a valid `DescriptorFields` and the compiler can use
/// it as the `None` niche. Reading is `has_value()` and friends — named that way because the
/// setters are builders, and `value(true)`/`value()` cannot share a name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DescriptorFields(std::num::NonZeroU8);

impl DescriptorFields {
    /// `[[Value]]` is named.
    const VALUE: u8 = 1 << 0;
    /// `[[Writable]]` is named.
    const WRITABLE: u8 = 1 << 1;
    /// `[[Enumerable]]` is named.
    const ENUMERABLE: u8 = 1 << 2;
    /// `[[Configurable]]` is named.
    const CONFIGURABLE: u8 = 1 << 3;
    /// `[[Get]]` is named. Needed to know that the descriptor is an *accessor* one: without
    /// it, forwarding a partial `{set: f}` to a target that owns a data property merged the
    /// generic fields and dropped the accessor half, so `Object.defineProperty(new
    /// Proxy(function(){}, {}), "prototype", {set: f})` reported success where the same call
    /// on the function refuses — and the proxy is required to refuse too.
    const GET: u8 = 1 << 4;
    /// `[[Set]]` is named. See [`DescriptorFields::GET`].
    const SET: u8 = 1 << 5;
    /// Set on every value; it is what makes the byte non-zero, and therefore what gives
    /// `Option<DescriptorFields>` its one-byte niche.
    const PARTIAL: u8 = 1 << 7;

    /// A partial descriptor that names nothing yet.
    pub fn new() -> DescriptorFields {
        DescriptorFields(std::num::NonZeroU8::new(Self::PARTIAL).expect("PARTIAL is non-zero"))
    }

    fn with(self, bit: u8, named: bool) -> DescriptorFields {
        let bits = if named {
            self.0.get() | bit
        } else {
            self.0.get() & !bit
        };
        DescriptorFields(std::num::NonZeroU8::new(bits).expect("the PARTIAL bit is never cleared"))
    }

    /// `[[Value]]` is (or is not) named.
    pub fn value(self, named: bool) -> DescriptorFields {
        self.with(Self::VALUE, named)
    }

    /// `[[Writable]]` is (or is not) named.
    pub fn writable(self, named: bool) -> DescriptorFields {
        self.with(Self::WRITABLE, named)
    }

    /// `[[Enumerable]]` is (or is not) named.
    pub fn enumerable(self, named: bool) -> DescriptorFields {
        self.with(Self::ENUMERABLE, named)
    }

    /// `[[Configurable]]` is (or is not) named.
    pub fn configurable(self, named: bool) -> DescriptorFields {
        self.with(Self::CONFIGURABLE, named)
    }

    /// `[[Get]]` is (or is not) named.
    pub fn get(self, named: bool) -> DescriptorFields {
        self.with(Self::GET, named)
    }

    /// `[[Set]]` is (or is not) named.
    pub fn set(self, named: bool) -> DescriptorFields {
        self.with(Self::SET, named)
    }

    /// Whether `[[Value]]` is named.
    pub fn has_value(self) -> bool {
        self.0.get() & Self::VALUE != 0
    }

    /// Whether `[[Writable]]` is named.
    pub fn has_writable(self) -> bool {
        self.0.get() & Self::WRITABLE != 0
    }

    /// Whether `[[Enumerable]]` is named.
    pub fn has_enumerable(self) -> bool {
        self.0.get() & Self::ENUMERABLE != 0
    }

    /// Whether `[[Configurable]]` is named.
    pub fn has_configurable(self) -> bool {
        self.0.get() & Self::CONFIGURABLE != 0
    }

    /// Whether `[[Get]]` is named.
    pub fn has_get(self) -> bool {
        self.0.get() & Self::GET != 0
    }

    /// Whether `[[Set]]` is named.
    pub fn has_set(self) -> bool {
        self.0.get() & Self::SET != 0
    }
}

impl Default for DescriptorFields {
    /// A partial descriptor that names nothing — which is what the caller wants when the
    /// `Option` was `None` and the code only ever asks `whole || named.has_…()`.
    fn default() -> DescriptorFields {
        DescriptorFields::new()
    }
}

impl Property {
    /// A writable, enumerable, configurable data property.
    ///
    /// This is what a plain assignment or an object literal creates, and the
    /// attributes only differ for built-ins and `Object.defineProperty`.
    pub fn data(value: Value) -> Property {
        Property {
            value: Some(value),
            writable: true,
            enumerable: true,
            configurable: true,
            ..Property::default()
        }
    }

    /// A data property with explicit attributes.
    ///
    /// `configurable` is derived from `writable`, because that derivation is right for the
    /// case this is overwhelmingly used for: a built-in method or constructor, which the
    /// spec gives `{writable: true, enumerable: false, configurable: true}`.
    ///
    /// It is *not* right for the two other shapes the spec uses on functions, and both were
    /// wrong here for a long time — `name`/`length` are `{writable: false, enumerable:
    /// false, configurable: true}`, and a function's `prototype` is `{writable: true,
    /// enumerable: false, configurable: false}`. Use [`Property::name_or_length`] and
    /// [`Property::prototype_of`] for those rather than spelling them out, so that the two
    /// exceptions to the rule stay in one place.
    pub fn with_attributes(value: Value, writable: bool, enumerable: bool) -> Property {
        Property {
            value: Some(value),
            writable,
            enumerable,
            configurable: writable,
            ..Property::default()
        }
    }

    /// `{ value, writable: false, enumerable: false, configurable: true }`.
    ///
    /// [`Self::with_attributes`] ties `configurable` to `writable`, which is right for the
    /// `@@` methods (writable *and* configurable) but wrong for `@@toStringTag`, which is
    /// configurable and **not** writable — `RegExpStringIteratorPrototype/Symbol.toStringTag`
    /// checks exactly that pair.
    pub fn configurable_only(value: Value) -> Property {
        Property {
            value: Some(value),
            writable: false,
            enumerable: false,
            configurable: true,
            ..Property::default()
        }
    }

    /// `{ value, writable: false, enumerable: false, configurable: false }`.
    ///
    /// The fully locked-down data property. `%ThrowTypeError%`'s `length` and `name` are
    /// the reason it exists: every other shape the spec uses leaves at least one attribute
    /// `true`, and `Object.isFrozen` on that function is what notices.
    pub fn frozen(value: Value) -> Property {
        Property {
            value: Some(value),
            writable: false,
            enumerable: false,
            configurable: false,
            ..Property::default()
        }
    }

    /// A `name` or `length` property: writable and enumerable are false, configurable true.
    ///
    /// Every function has both, and the spec makes them configurable so that a definition
    /// can replace them (`Object.defineProperty(f, "length", {value: 0})`, and
    /// `Function.prototype.bind` renaming its result). With them non-configurable, those
    /// definitions throw and about five hundred conformance tests fail.
    pub fn name_or_length(value: Value) -> Property {
        Property {
            value: Some(value),
            writable: false,
            enumerable: false,
            configurable: true,
            ..Property::default()
        }
    }

    /// A function's `prototype`: not configurable, and writable only for user functions.
    ///
    /// A built-in constructor's `prototype` is read-only — assigning to `Object.prototype`
    /// must not stick — while a user function's is writable, since that is how
    /// `Ctor.prototype.method = f` sets up inheritance. Neither is configurable, so
    /// `delete Ctor.prototype` fails in both cases.
    pub fn prototype_of(value: Value, writable: bool) -> Property {
        Property {
            value: Some(value),
            writable,
            enumerable: false,
            configurable: false,
            ..Property::default()
        }
    }

    /// An accessor property.
    /// An accessor property with explicit `enumerable`/`configurable` flags, which is
    /// what `Symbol.prototype.description` needs: it is enumerable: false in the spec.
    pub fn accessor_with(
        getter: Option<Value>,
        setter: Option<Value>,
        enumerable: bool,
    ) -> Property {
        Property {
            getter,
            setter,
            enumerable,
            configurable: true,
            ..Property::default()
        }
    }

    /// An accessor property with the default `enumerable`/`configurable` flags.
    pub fn accessor(getter: Option<Value>, setter: Option<Value>) -> Property {
        Property {
            getter,
            setter,
            enumerable: true,
            configurable: true,
            ..Property::default()
        }
    }

    /// Whether this is an accessor rather than a data property.
    pub fn is_accessor(&self) -> bool {
        self.getter.is_some() || self.setter.is_some()
    }
}

impl Trace for Property {
    fn trace(&self, tracer: &mut Tracer) {
        self.value.trace(tracer);
        self.getter.trace(tracer);
        self.setter.trace(tracer);
    }
}

// ---------------------------------------------------------------------------
// Host classes
// ---------------------------------------------------------------------------

/// The id a host class is registered under: what `JS_NewClassID` hands out.
///
/// Zero means "no class" (`JS_INVALID_CLASS_ID`), which is why allocation starts at one:
/// `JS_GetOpaque(val, 0)` has to match nothing, or every object in the realm would answer
/// for a class that was never registered.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ClassId(u32);

impl ClassId {
    /// The id that matches no object (`JS_INVALID_CLASS_ID`).
    pub const INVALID: ClassId = ClassId(0);

    /// The id as the integer the C API speaks.
    pub fn get(self) -> u32 {
        self.0
    }

    /// Whether this id could name a registered class.
    pub fn is_valid(self) -> bool {
        self.0 != ClassId::INVALID.0
    }

    /// Build one from the integer a host kept on its side.
    pub fn from_raw(raw: u32) -> ClassId {
        ClassId(raw)
    }
}

impl fmt::Display for ClassId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A pointer the engine never dereferences.
///
/// This is the payload of `JS_SetOpaque`: the host owns whatever it points at, and the
/// engine's whole involvement is handing it back unchanged, showing it to `gc_mark`, and
/// passing it to the finalizer. Storing, copying and comparing a raw pointer are safe
/// operations in Rust — only the host's own code ever dereferences it — which is what lets
/// this live in `quickjs-pure` without the crate growing an `unsafe` block.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Opaque(*mut ());

impl Opaque {
    /// The "nothing is set" pointer: what `JS_GetOpaque` answers for a host object whose
    /// `JS_SetOpaque` never ran.
    pub const NULL: Opaque = Opaque(std::ptr::null_mut());

    /// Wrap a pointer the host owns.
    pub fn new(pointer: *mut ()) -> Opaque {
        Opaque(pointer)
    }

    /// The pointer back, for the host to dereference.
    pub fn as_ptr(self) -> *mut () {
        self.0
    }

    /// Whether nothing has been stored.
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }
}

impl fmt::Debug for Opaque {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Opaque({:p})", self.0)
    }
}

/// The property behaviour a host class may override: the exotic half of `JSClassDef`.
///
/// Every method's default is "no opinion", so an implementation names only the traps it
/// actually wants and everything else keeps the ordinary algorithm. That is what makes
/// `point.c`'s class — which has no exotic methods at all — work with an empty impl.
///
/// The `Option` in each answer is the same two-level question `JSClassExoticMethods` asks:
///
/// * outer `None` — not my business, run the ordinary algorithm;
/// * outer `Some(None)` — this object has no such property;
/// * outer `Some(Some(x))` — here is the answer.
///
/// # Re-entrancy
///
/// A trap receives the interpreter and may call back into it, because a host property can
/// be a JavaScript getter or a function on another object. It must not re-enter the *same*
/// operation on the *same* object (`get_property` calling `interp.get_property(object, …)`
/// for the key it was asked about), which recurses until the stack ends. The C API has the
/// identical hazard.
pub trait Exotic: 'static {
    /// `[[GetOwnProperty]]` (`JSClassExoticMethods::get_own_property`).
    fn get_own_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
    ) -> crate::interp::JsResult<Option<Option<Property>>> {
        Ok(None)
    }

    /// `[[DefineOwnProperty]]` (`JSClassExoticMethods::define_own_property`).
    fn define_own_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
        _property: &Property,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[HasProperty]]` (`JSClassExoticMethods::has_property`).
    fn has_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[Delete]]` (`JSClassExoticMethods::delete_property`).
    fn delete_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[Get]]` (`JSClassExoticMethods::get_property`).
    ///
    /// Answers the *value*, and does its own prototype walk if it wants one; returning
    /// `None` leaves the read to the ordinary algorithm.
    fn get_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
        _receiver: &Value,
    ) -> crate::interp::JsResult<Option<Value>> {
        Ok(None)
    }

    /// `[[Set]]` (`JSClassExoticMethods::set_property`).
    ///
    /// `Some(false)` is a refusal, which the caller turns into a `TypeError` in strict code
    /// and silence in sloppy code — exactly like a proxy's `set` trap.
    fn set_property(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _key: &PropertyKey,
        _value: &Value,
        _receiver: &Value,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[GetPrototypeOf]]` (`JSClassExoticMethods::get_prototype`).
    fn get_prototype(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
    ) -> crate::interp::JsResult<Option<Option<Gc<JsObject>>>> {
        Ok(None)
    }

    /// `[[SetPrototypeOf]]` (`JSClassExoticMethods::set_prototype`).
    fn set_prototype(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
        _proto: Option<Gc<JsObject>>,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[IsExtensible]]` (`JSClassExoticMethods::is_extensible`).
    fn is_extensible(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }

    /// `[[PreventExtensions]]` (`JSClassExoticMethods::prevent_extensions`).
    fn prevent_extensions(
        &self,
        _interp: &mut crate::interp::Interp<'_>,
        _object: &Gc<JsObject>,
    ) -> crate::interp::JsResult<Option<bool>> {
        Ok(None)
    }
}

/// A host class's finalizer: `JSClassDef::finalizer`.
///
/// Receives the class id and the payload, and nothing else — no interpreter, no context —
/// because it runs from [`Drop`], at which point there may be neither.
pub type HostFinalizer = Box<dyn Fn(ClassId, Opaque)>;

/// A host class's `gc_mark` callback: `JSClassDef::gc_mark`.
pub type HostGcMark = Box<dyn Fn(Opaque, &mut Tracer)>;

/// What every instance of one host class shares: the engine's half of `JSClassDef`.
///
/// Shared by `Rc` with each instance rather than looked up in a table when needed, because
/// the finalizer runs from `Drop` — at which point there is no interpreter, and often no
/// `Context`, left to look anything up in.
pub struct ClassDef {
    /// The class name (`JSClassDef::class_name`). Used in diagnostics.
    ///
    /// It is deliberately *not* the `Object.prototype.toString` tag: the reference answers
    /// `[object Object]` for a host object named `Point`, and only names its own built-in
    /// class ids. Making this the tag would be a visible difference.
    pub name: String,
    /// Run once when an instance is released (`JSClassDef::finalizer`).
    ///
    /// Called from `Drop`, so it must not touch the object being destroyed and must not
    /// allocate JavaScript values — it is not given an interpreter, which is what makes
    /// both mistakes impossible rather than merely discouraged.
    pub finalizer: Option<HostFinalizer>,
    /// Report the JavaScript values an instance's opaque state points at
    /// (`JSClassDef::gc_mark`).
    ///
    /// An instance whose Rust state holds a [`Gc`] has to say so here. The collector cannot
    /// see inside an opaque pointer, so a hidden handle counts as a reference from *outside*
    /// the heap — which makes the object it holds look like a root, and every garbage cycle
    /// closed through it immortal. It is a leak rather than a use-after-free (an invisible
    /// reference is still a reference), but it is a leak a host class creates without
    /// noticing, which is why the C API makes the callback part of the class definition.
    ///
    /// The callback must only report edges: it runs from [`Trace::trace`], which the
    /// collector calls while it holds a snapshot of the heap.
    pub gc_mark: Option<HostGcMark>,
    /// Property behaviour (`JSClassDef::exotic`).
    pub exotic: Option<Rc<dyn Exotic>>,
}

impl ClassDef {
    /// A class with no behaviour beyond being its own class id.
    pub fn new(name: impl Into<String>) -> ClassDef {
        ClassDef {
            name: name.into(),
            finalizer: None,
            gc_mark: None,
            exotic: None,
        }
    }

    /// Attach the finalizer `JSClassDef::finalizer` would carry.
    pub fn with_finalizer(mut self, finalizer: impl Fn(ClassId, Opaque) + 'static) -> ClassDef {
        self.finalizer = Some(Box::new(finalizer));
        self
    }

    /// Attach the `gc_mark` callback.
    pub fn with_gc_mark(mut self, mark: impl Fn(Opaque, &mut Tracer) + 'static) -> ClassDef {
        self.gc_mark = Some(Box::new(mark));
        self
    }

    /// Attach the exotic methods.
    pub fn with_exotic(mut self, exotic: Rc<dyn Exotic>) -> ClassDef {
        self.exotic = Some(exotic);
        self
    }
}

impl fmt::Debug for ClassDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassDef")
            .field("name", &self.name)
            .field("finalizer", &self.finalizer.is_some())
            .field("gc_mark", &self.gc_mark.is_some())
            .field("exotic", &self.exotic.is_some())
            .finish()
    }
}

/// One instance of a host class: the class id, the class, and the host's payload.
///
/// Boxed inside [`ObjectKind`] because every `ObjectKind` is stored inline in the object
/// header: an unboxed `Rc` plus a pointer plus an id would widen *every* object in the
/// realm to no purpose.
/// The implementation behind an opaque host value.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct HostData {
    /// Which class this is an instance of.
    pub class_id: ClassId,
    /// The class's shared behaviour.
    pub class: Rc<ClassDef>,
    /// The host's payload. See [`Opaque`].
    pub opaque: Opaque,
}

impl Drop for HostData {
    /// The finalizer's one and only call site.
    ///
    /// `HostData` is owned by exactly one `ObjectKind`, which is owned by exactly one
    /// `ObjectData`, so this runs exactly once — when the last strong reference goes away
    /// or when the cycle collector reclaims an unreachable object, which is the same two
    /// moments the reference implementation runs `JSClassDef::finalizer`.
    fn drop(&mut self) {
        if let Some(finalizer) = &self.class.finalizer {
            finalizer(self.class_id, self.opaque);
        }
    }
}

impl Trace for HostData {
    fn trace(&self, tracer: &mut Tracer) {
        // Nothing in the opaque state is visible to the collector unless the class says
        // so: `gc_mark` is the host's declaration that its Rust state holds `Gc` handles.
        if let Some(mark) = &self.class.gc_mark {
            mark(self.opaque, tracer);
        }
    }
}

/// A host function: a native function plus the state it captured.
///
/// `NativeFn` is a bare `fn` pointer, so a builtin that needs state (an open-file table,
/// a timer queue, a sink to write to) has nowhere to put it. `HostFn` boxes the closure
/// instead, and [`Callable::Host`] keeps it on the function object.
///
/// # Why the closure must not capture a `Gc`
///
/// The collector finds live objects by walking the object graph through [`Trace`]. A
/// closure is opaque Rust, so nothing inside it is walked: a `Gc<JsObject>` captured here
/// would be invisible to the collector and could be freed while the closure still holds
/// it — a use-after-free.
///
/// Keep Rust-side state (file descriptors, timer ids, deadlines) in the closure, and keep
/// every JavaScript value somewhere the collector already scans: a property of a real JS
/// object, or a table hanging off [`Interp`]. `os.setTimeout(fn, ms)` stores `fn` in the
/// interpreter's timer table for exactly this reason.
///
/// [`Trace`]: js_gc::Trace
/// [`Interp`]: crate::interp::Interp
pub type HostFn = Box<
    dyn for<'i> FnMut(
        &mut crate::interp::Interp<'i>,
        Value,
        &[Value],
    ) -> crate::interp::JsResult<Value>,
>;

/// A native (Rust) function reachable from JavaScript.
///
/// It receives the interpreter so a builtin can allocate (which needs the heap),
/// call back into JavaScript (which needs the frame stack) and raise exceptions.
pub type NativeFn =
    fn(&mut crate::interp::Interp<'_>, Value, &[Value]) -> crate::interp::JsResult<Value>;

/// What a compiled JavaScript function consists of: its bytecode and the environment
/// captured when the function object was created.
///
/// Kept together because every caller that needs one needs the other: a call roots both
/// for the duration of the frame, and tracing the pair as one `Gc` is both cheaper and
/// harder to get wrong than two independent references.
#[derive(Debug)]
pub struct BytecodeFunction {
    /// The bytecode and slot mapping.
    pub code: Gc<CompiledCode>,
    /// The captured environment.
    pub env: Gc<ClosureEnv>,
}

impl Trace for BytecodeFunction {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.visit(&self.code);
        tracer.visit(&self.env);
    }
}

/// The body of a callable object.
#[non_exhaustive]
pub enum Callable {
    /// A function compiled from JavaScript source.
    ///
    /// The bytecode and its captured environment are roots of the same allocation, so
    /// a call site (and a frame) needs one reference rather than two. Both are immutable
    /// once compiled, so this is also one `Gc` bump instead of two on every call.
    Bytecode(Gc<BytecodeFunction>),
    /// A function produced by `Function.prototype.bind`.
    ///
    /// This is a variant rather than a native function carrying the state in
    /// properties because the state is not observable: `bind` has to remember its
    /// target, `this` and leading arguments, and a native trampoline cannot capture
    /// them.
    Bound {
        /// The function being called.
        target: Value,
        /// The `this` every call uses.
        this: Value,
        /// Arguments prepended to every call's own.
        args: Vec<Value>,
    },
    /// A built-in implemented in Rust.
    ///
    /// The `name` and `length` a script observes are ordinary properties on the
    /// function object, not fields here: they are writable (`f.name = "x"` works)
    /// and would otherwise be two sources of truth.
    Native {
        /// The implementation.
        func: NativeFn,
        /// Whether this constructor builds its own instance instead of being handed one.
        ///
        /// The spec has a constructor validate its arguments *before*
        /// `OrdinaryCreateFromConstructor` reads `new.target.prototype`, and only the ones
        /// with real validation need to: `new Promise(nonCallable)` and `new DataView(…)`
        /// must refuse the argument before a throwing `prototype` getter can run. The rest
        /// keep the simpler shape where `new` has already made the object.
        own_instance: bool,
    },
    /// A host function: a native closure that carries its own state.
    ///
    /// Behind an `Rc<RefCell<…>>` because the closure has to be *called* with
    /// `&mut Interp`, and the call site would otherwise still be holding a borrow of this
    /// object's data — the closure itself may reach the same object. Cloning the `Rc` out
    /// and dropping the borrow first is what keeps that from panicking.
    Host {
        /// The body, with whatever it captured.
        func: std::rc::Rc<std::cell::RefCell<HostFn>>,
        /// Whether this constructor builds its own instance; see [`Callable::Native`].
        own_instance: bool,
    },
    /// The `revoke` function `Proxy.revocable` hands back.
    ///
    /// It is a variant rather than a `Native` with the slots in a property because a
    /// `NativeFn` is a plain function pointer: it cannot capture, and the slots are
    /// precisely what this function exists to hold. Keeping them here also means the
    /// collector sees them, so a proxy stays alive while only its `revoke` is reachable.
    Revoker(crate::object::ProxyRef),
    /// The `resolve` a `Promise` executor receives.
    ///
    /// Like [`Callable::Revoker`], this cannot be a plain `Native` with the state in a
    /// property: a `NativeFn` is a function pointer and cannot capture, and the promise
    /// it settles is exactly what it has to remember. Both are one-shot per §27.2.1.3.1 —
    /// the second call is a no-op rather than a second settlement.
    ///
    /// The promise object is held directly rather than the state behind its `Rc`, because
    /// settling has to run *that object's* reactions.
    PromiseResolve(Gc<JsObject>),
    /// The `reject` half of that pair.
    PromiseReject(Gc<JsObject>),
    /// The executor handed to a *user* promise constructor by `NewPromiseCapability(C)`.
    ///
    /// `Promise.all.call(MyPromise, …)` has to let `MyPromise` decide what a capability is,
    /// so the executor cannot be a Rust closure: it has to be a function object the script
    /// can call, and it records whatever `resolve`/`reject` it is given into `state` so the
    /// combinator can read them back after the constructor returns.
    CapabilityExecutor {
        /// The hidden object the pair is recorded on.
        state: Gc<JsObject>,
    },
    /// One of the two continuations an `await` parks on.
    ///
    /// Reached through the ordinary reaction machinery, which is why it has to be a
    /// callable object rather than a queue entry: `await x` is specified as
    /// `PerformPromiseThen(x, resume, rethrow)`.
    AwaitResume {
        /// The body to continue.
        coroutine: Gc<JsObject>,
        /// The promise the async function returned.
        promise: Gc<JsObject>,
        /// Whether this continuation delivers the value or raises the reason.
        kind: crate::interp::ResumeKind,
    },
    /// One element of `Promise.all`/`allSettled`/`any`/`race` settling.
    CombinatorSettle {
        /// The hidden object holding the results array, the remaining count and the
        /// combinator's own resolve/reject pair.
        state: Gc<JsObject>,
        /// Which element this callback belongs to.
        index: usize,
        /// Whether the element fulfilled or rejected.
        fulfilled: bool,
    },
    /// One leg of a `then` that answers through a *user* capability.
    ///
    /// `promise.then(f, g)` builds its result from `SpeciesConstructor(promise)`, so the
    /// settlement has to go through whatever `resolve`/`reject` that constructor produced.
    /// The user's handler therefore cannot be attached to `perform_then` directly — that
    /// would settle the engine's own derived promise — so it rides here and the shim calls
    /// it, then hands the result (or the throw) to the capability.
    ThenShim {
        /// The script's `onFulfilled`/`onRejected`, or `None` for a pass-through.
        handler: Option<Value>,
        /// `capability.[[Resolve]]`.
        resolve: Value,
        /// `capability.[[Reject]]`.
        reject: Value,
        /// Whether this leg delivers the value or the reason.
        fulfilled: bool,
    },
    /// A thunk that answers a fixed value, for `finally`'s `valueThunk`.
    ///
    /// `finally` has to hand `Promise.prototype.then` a function that re-delivers the
    /// original outcome, and a `NativeFn` is a bare pointer that cannot carry it.
    ReturnValue(Value),
    /// A thunk that throws a fixed value, for `finally`'s `thrower`.
    ThrowValue(Value),
    /// Settle a promise with a fixed outcome when called.
    SettlePromise {
        /// The promise to settle.
        promise: Gc<JsObject>,
        /// The outcome to settle it with, which is the *original* one.
        value: Value,
        /// Whether that outcome is a rejection.
        rejected: bool,
    },
    /// One continuation of an `await` inside an async generator.
    GeneratorResume {
        /// The async generator to continue.
        generator: Gc<JsObject>,
        /// The promise the pending `next`/`return`/`throw` returned.
        promise: Gc<JsObject>,
        /// Whether this delivers the value or raises the reason.
        kind: crate::interp::ResumeKind,
    },
    /// §16.2.1.5.3.1 `AsyncModuleExecutionFulfilled(module)`, as a promise reaction.
    ///
    /// The settle handler on a module body that had a top-level `await`. A `Callable`
    /// rather than a `Job` because the promise machinery is what decides when it runs, and
    /// because a body that fulfils synchronously must not be finished before its caller has
    /// had the chance to see it as `evaluating-async`.
    ModuleEvaluationFulfilled {
        /// The module whose body settled.
        module: Gc<crate::module::ModuleRecord>,
    },
    /// §16.2.1.5.3.1 `AsyncModuleExecutionRejected(module, error)`.
    ModuleEvaluationRejected {
        /// The module whose body rejected; the reason is the call's first argument.
        module: Gc<crate::module::ModuleRecord>,
    },
    /// §16.2.1.5.4 `FinishDynamicImport`'s fulfilment: resolve a pending `import()` with
    /// the namespace of the module it waited for.
    ModuleNamespaceForImport {
        /// The module whose evaluation just finished.
        module: Gc<crate::module::ModuleRecord>,
        /// The promise `import()` handed back.
        promise: Gc<JsObject>,
    },
    /// Reads a module namespace's binding out of the cell it is stored in.
    ///
    /// A namespace object is an ordinary object whose exports are getters, so a getter
    /// is what `ns.x` calls — and it has to be a callable object carrying the cell, for
    /// the same reason `PromiseResolve` carries its promise.
    ModuleBinding {
        /// The binding's cell, shared with the exporting module.
        cell: Gc<Cell>,
    },
    /// Finish a completed async generator's `return(v)` once `v` has settled.
    CompletedReturn {
        /// The generator, so settling this request can start the next one.
        generator: Gc<JsObject>,
        /// The promise the `return` answered.
        promise: Gc<JsObject>,
        /// Whether the value rejected instead of settling.
        rejected: bool,
    },
    /// Answer a pending async-generator method with `{value, done: false}`.
    ///
    /// `yield v` in an async generator awaits `v` first, so the value can arrive after
    /// the body has already parked; this is what turns it into the result object.
    YieldResult {
        /// The generator, so settling this request can start the next one.
        generator: Gc<JsObject>,
        /// The promise the pending method returned.
        promise: Gc<JsObject>,
        /// Whether this answers a completed generator rather than a `yield`.
        done: bool,
    },
    /// One step of `AsyncDisposableStack.disposeAsync`.
    ///
    /// The remaining resources ride along as a JS array so the collector can see them:
    /// `disposeAsync` awaits each disposer in turn, which means the list has to survive
    /// across microtasks rather than living on the Rust stack.
    DisposeStep {
        /// Pairs of `[resource, disposeMethod]`, consumed from the end.
        remaining: Gc<JsObject>,
        /// The promise `disposeAsync` returned.
        promise: Gc<JsObject>,
        /// The `SuppressedError` chain built so far, or `Uninitialized` for none.
        error: Value,
        /// Whether this continuation is being called with a rejection reason.
        rejected: bool,
        /// Whether any disposer has actually been awaited so far.
        awaited: bool,
        /// Whether §24.4.3.5's closing `Await(undefined)` still has to happen.
        needs_await: bool,
    },
    /// One of the two shims `Promise.prototype.finally` installs.
    FinallyShim {
        /// The script's callback, or `None` to pass the outcome straight through.
        callback: Option<Value>,
        /// Whether this is the fulfil side.
        fulfilled: bool,
        /// `C` from §27.2.5.3: the constructor whose `PromiseResolve` the callback's
        /// result goes through, so `mp1.finally(() => mp2)` reuses `mp2` rather than
        /// wrapping it in another capability.
        constructor: Value,
    },
}

impl Trace for Callable {
    fn trace(&self, tracer: &mut Tracer) {
        match self {
            Callable::Bytecode(function) => tracer.visit(function),
            Callable::Bound { target, this, args } => {
                target.trace(tracer);
                this.trace(tracer);
                for argument in args {
                    argument.trace(tracer);
                }
            }
            Callable::Native { .. } => {}
            // Nothing to trace, by construction: the closure must not hold a `Gc`. See
            // `HostFn`'s documentation.
            Callable::Host { .. } => {}
            Callable::Revoker(slots) => slots.borrow().trace(tracer),
            Callable::CapabilityExecutor { state } => tracer.visit(state),
            Callable::ThenShim {
                handler,
                resolve,
                reject,
                fulfilled: _,
            } => {
                if let Some(handler) = handler {
                    handler.trace(tracer);
                }
                resolve.trace(tracer);
                reject.trace(tracer);
            }
            Callable::PromiseResolve(promise) | Callable::PromiseReject(promise) => {
                tracer.visit(promise)
            }
            Callable::AwaitResume {
                coroutine, promise, ..
            } => {
                tracer.visit(coroutine);
                tracer.visit(promise);
            }
            Callable::CombinatorSettle { state, .. } => tracer.visit(state),
            Callable::GeneratorResume {
                generator, promise, ..
            } => {
                tracer.visit(generator);
                tracer.visit(promise);
            }
            Callable::CompletedReturn {
                generator, promise, ..
            }
            | Callable::YieldResult {
                generator, promise, ..
            } => {
                tracer.visit(generator);
                tracer.visit(promise);
            }
            Callable::ModuleBinding { cell } => tracer.visit(cell),
            Callable::ModuleEvaluationFulfilled { module }
            | Callable::ModuleEvaluationRejected { module } => tracer.visit(module),
            Callable::ModuleNamespaceForImport { module, promise } => {
                tracer.visit(module);
                tracer.visit(promise);
            }
            Callable::DisposeStep {
                remaining,
                promise,
                error,
                ..
            } => {
                tracer.visit(remaining);
                tracer.visit(promise);
                error.trace(tracer);
            }
            Callable::ReturnValue(value) => value.trace(tracer),
            Callable::ThrowValue(value) => value.trace(tracer),
            Callable::SettlePromise { promise, value, .. } => {
                tracer.visit(promise);
                value.trace(tracer);
            }
            Callable::FinallyShim {
                callback,
                constructor,
                ..
            } => {
                if let Some(callback) = callback {
                    callback.trace(tracer);
                }
                constructor.trace(tracer);
            }
        }
    }
}

/// The bytecode of one function, plus the slot-to-cell mapping.
///
/// This is a separate GC object from the closure so that a frame can hold a handle
/// to it and read it while the function object itself is free to be borrowed.
/// Holding a `RefCell` borrow across a call would deadlock the moment a function
/// referred to itself.
pub struct CompiledCode {
    /// The resolved bytecode.
    pub code: CompiledFunction,
    /// For each argument slot, the index of its reference cell, or `-1` when the
    /// slot holds its value directly.
    ///
    /// A captured binding lives in a cell so that closures outlive the frame; every
    /// other slot is a plain value. Precomputing the mapping keeps the hot
    /// `get_arg`/`put_arg` paths to one array read instead of a lookup.
    pub arg_cell: Vec<i32>,
    /// The same, for local slots.
    pub loc_cell: Vec<i32>,
    /// The bytecode decoded once, into fixed-width records.
    ///
    /// Decoding is per instruction and never changes its answer — the bytecode is
    /// immutable once compiled — so doing it at compile time is free and doing it on
    /// every dispatch is not. See [`crate::insn`].
    pub insns: Vec<crate::insn::Insn>,
    /// The atom table as property keys, built once.
    ///
    /// `get_field x` needs `x` as a [`PropertyKey`], and building one per access meant
    /// `Wtf8::from_rc_str`, which allocates a fresh `Rc<[u8]>` and copies the bytes —
    /// despite its name, it does not share the atom's storage. That put a `malloc` on
    /// every property read: 5.3% of `property:monomorphic`, plus 1.6% in the `memmove`
    /// inside it.
    ///
    /// Built here instead, so a lookup clones an `Rc` — a pointer bump — rather than
    /// allocating. Same trick, and the same reason, as `arg_cell` and `insns`.
    pub atom_keys: Vec<PropertyKey>,
}

impl CompiledCode {
    /// Build the slot-to-cell mapping for `code`.
    ///
    /// Cells are numbered the way [`CompiledFunction::var_ref_count`] counts them:
    /// the captured arguments first, then the captured locals, each in slot order.
    pub fn new(code: CompiledFunction) -> CompiledCode {
        let mut next = 0i32;
        let mut arg_cell = vec![-1; code.args.len()];
        for (slot, arg) in code.args.iter().enumerate() {
            if arg.is_captured {
                arg_cell[slot] = next;
                next += 1;
            }
        }
        let mut loc_cell = vec![-1; code.vars.len()];
        for (slot, local) in code.vars.iter().enumerate() {
            if local.is_captured {
                loc_cell[slot] = next;
                next += 1;
            }
        }
        let insns = crate::insn::predecode_with_capture(&code.code, &loc_cell, &arg_cell);
        let atom_keys = code.atoms.iter().map(atom_key_of).collect();
        CompiledCode {
            code,
            arg_cell,
            loc_cell,
            insns,
            atom_keys,
        }
    }
}

impl Trace for CompiledCode {
    fn trace(&self, _tracer: &mut Tracer) {}

    /// The decoded instruction array, which is the one thing here that is not shared
    /// with the compiler's own table.
    ///
    /// Counted because `--memory-limit` has to see it: twenty bytes per instruction
    /// for every function in the program, and a program with ten thousand small
    /// functions is a few megabytes that used to be invisible.
    fn external_bytes(&self) -> usize {
        self.insns.len() * std::mem::size_of::<crate::insn::Insn>()
            + self.atom_keys.len() * std::mem::size_of::<PropertyKey>()
    }
}

/// One atom of a compiled function's atom table, as the property key a lookup needs.
///
/// Kept beside [`CompiledCode::new`] rather than inline in it so the three `Atom`
/// variants are matched in one place: `Str` shares its bytes through the `Rc` in
/// [`Wtf8::from_rc_str`], and `Index` formats the number once instead of once per read.
fn atom_key_of(atom: &js_compile::bytecode::Atom) -> PropertyKey {
    use js_compile::bytecode::Atom;
    PropertyKey::String(match atom {
        // Already a `Wtf8`, and cloning one is a refcount bump, so the atom's bytes are
        // shared rather than re-scanned the way `from_rc_str` would.
        Atom::Str(text) => text.clone(),
        Atom::Index(value) => crate::value::Wtf8::new(value.to_string()),
        // `JS_ATOM_NULL`: no name. The opcodes that take one never read it.
        Atom::Null => crate::value::Wtf8::new(String::new()),
    })
}

/// The reference cells a closure captured from enclosing scopes.
/// The closure environment a function captures; the engine builds it, a caller only passes one along.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct ClosureEnv {
    /// Indexed the way the bytecode's closure-variable table indexes them.
    pub cells: Vec<Gc<Cell>>,
    /// The `eval` scope this closure was created in, if any.
    ///
    /// A function built by `eval` has to keep seeing the caller's bindings after the
    /// eval has returned — `for (let i …) eval("push(() => i)")` collects closures that
    /// read `i` later. Those bindings live in the *caller's* frame, which is long gone
    /// by then, so the environment carries them by name instead. Ordinary closures leave
    /// this `None` and resolve globals exactly as before.
    pub eval_scope: Option<Gc<EvalScope>>,
    /// Variables a direct `eval` declared in the frame this closure was created in, and
    /// how much of that frame it may see.
    ///
    /// A closure is created at a *place* in a function, and a direct `eval` can add
    /// variables after that point. Those variables belong to the variable environment
    /// that was current at the closure's creation — the parameter list or the body — which
    /// is what `local_phase` records.
    pub local_vars: Option<Gc<LocalVars>>,
    /// `0` for a closure created in a parameter list, `1` for one in a body. A parameter
    /// list's closure must not see variables a later `eval` in the body declared:
    /// `function f(a, p = () => c) { eval("var c = 1") }` has `p()` resolve `c` outside
    /// the function entirely.
    pub local_phase: u8,
}

/// Variables a direct `eval` declared in one function call.
///
/// A sloppy `eval` declares its `var`s in the caller's variable environment, not on the
/// global object: `function f() { eval("var x = 1") } f(); x` is a `ReferenceError`, and
/// two calls to `f` get two `x`s. Each entry therefore records the phase it was declared
/// in, so a lookup from the parameter list cannot see a body declaration.
/// The per-activation local slots.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct LocalVars {
    names: std::cell::RefCell<Vec<LocalVar>>,
}

/// One binding an `eval` put in the caller's variable environment.
struct LocalVar {
    /// The name it answers to.
    name: String,
    /// Where the value lives.
    cell: Gc<Cell>,
    /// The phase it was declared in, so a lookup from the parameter list cannot see a body
    /// declaration.
    phase: u8,
    /// §19.2.1.3's `CreateMutableBinding(name, *true*)`.
    ///
    /// A binding an `eval` creates can be deleted, and one the caller declared itself
    /// cannot. Both kinds land in this one list, so the flag lives on the entry rather than
    /// being inferred from anything.
    deletable: bool,
}

impl Default for LocalVars {
    fn default() -> LocalVars {
        LocalVars::new()
    }
}

impl LocalVars {
    /// An empty set.
    pub fn new() -> LocalVars {
        LocalVars {
            names: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// The cell `name` resolves to, when it was declared in `phase` or earlier.
    pub fn get(&self, name: &str, phase: u8) -> Option<Gc<Cell>> {
        self.names
            .borrow()
            .iter()
            .find(|var| var.name == name && var.phase <= phase)
            .map(|var| var.cell.clone())
    }

    /// The cell for `name`, declaring it if this is the first time.
    pub fn declare(&self, name: &str, phase: u8, cell: Gc<Cell>) -> Gc<Cell> {
        self.declare_with(name, phase, cell, false)
    }

    /// The same, for a binding `delete` may remove — what an `eval` creates.
    pub fn declare_deletable(&self, name: &str, phase: u8, cell: Gc<Cell>) -> Gc<Cell> {
        self.declare_with(name, phase, cell, true)
    }

    fn declare_with(&self, name: &str, phase: u8, cell: Gc<Cell>, deletable: bool) -> Gc<Cell> {
        let mut names = self.names.borrow_mut();
        if let Some(existing) = names.iter().find(|var| var.name == name) {
            return existing.cell.clone();
        }
        names.push(LocalVar {
            name: name.to_string(),
            cell: cell.clone(),
            phase,
            deletable,
        });
        cell
    }

    /// Whether `name` has been declared at all.
    pub fn contains(&self, name: &str) -> bool {
        self.names.borrow().iter().any(|var| var.name == name)
    }

    /// `delete name`: `None` when this set does not bind the name at all.
    ///
    /// `Some(true)` removes the entry, so a later read falls through to the global object
    /// and, finding nothing there, is a `ReferenceError` — which is exactly what
    /// `eval("var x; delete x; x")` has to be.
    pub fn delete(&self, name: &str) -> Option<bool> {
        let mut names = self.names.borrow_mut();
        let index = names.iter().position(|var| var.name == name)?;
        if !names[index].deletable {
            return Some(false);
        }
        names.remove(index);
        Some(true)
    }
}

impl Trace for LocalVars {
    fn trace(&self, tracer: &mut Tracer) {
        for var in self.names.borrow().iter() {
            tracer.visit(&var.cell);
        }
    }
}

impl Trace for ClosureEnv {
    fn trace(&self, tracer: &mut Tracer) {
        for cell in &self.cells {
            tracer.visit(cell);
        }
        if let Some(scope) = &self.eval_scope {
            tracer.visit(scope);
        }
        if let Some(local_vars) = &self.local_vars {
            tracer.visit(local_vars);
        }
    }
}

/// The bindings a direct `eval` made visible, as name → cell.
///
/// Only bindings that already live in a cell appear here, because sharing their
/// identity is the point: a closure created by the eval must observe later writes to
/// the same variable, and a copy would not. The compiler puts every binding of a
/// function that contains a direct `eval` into a cell, so in practice that is all of
/// them.
/// The `eval` scope chain a closure carries.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct EvalScope {
    /// In lookup order: the innermost binding for a name first.
    ///
    /// A `RefCell` because a strict `eval` **declares** into its own scope while its body
    /// runs: `eval("var x = 1")` creates the binding at declaration time and the
    /// initialiser stores into the cell afterwards. The scope has to be shareable by `Gc`
    /// — a closure the eval builds keeps a handle to it — and a shared value cannot be
    /// grown without interior mutability.
    pub names: std::cell::RefCell<Vec<(String, Gc<Cell>)>>,
    /// The scope this one is nested in, if any.
    ///
    /// Two things chain here. An eval's own variables sit inside the bindings of the frame
    /// that called it, and a strict eval nested in another one also sees the outer eval's
    /// `var`s. Chaining *shares* those bindings instead of copying them, which is the
    /// point: `eval("var n = 0; (() => ++n)")` has to advance one cell, whichever end of
    /// the chain reaches it.
    pub parent: Option<Gc<EvalScope>>,
}

impl EvalScope {
    /// A scope with no bindings of its own, nested in `parent`.
    pub fn new(parent: Option<Gc<EvalScope>>) -> EvalScope {
        EvalScope {
            names: std::cell::RefCell::new(Vec::new()),
            parent,
        }
    }

    /// The cell `name` resolves to in **this** scope, ignoring the chain.
    ///
    /// The interpreter's `eval_scope` is a stack of scopes and walks that stack itself, so
    /// a lookup that also followed `parent` would resolve a name one scope too far out.
    /// [`EvalScope::get`] is the version that does follow it.
    pub fn get_own(&self, name: &str) -> Option<Gc<Cell>> {
        self.names
            .borrow()
            .iter()
            .find(|(bound, _)| bound == name)
            .map(|(_, cell)| cell.clone())
    }

    /// Whether this scope itself binds `name`.
    pub fn contains_own(&self, name: &str) -> bool {
        self.names.borrow().iter().any(|(bound, _)| bound == name)
    }

    /// Bind `name` in this scope, replacing the cell if it is already here.
    pub fn insert(&self, name: String, cell: Gc<Cell>) {
        let mut names = self.names.borrow_mut();
        match names.iter_mut().find(|(bound, _)| *bound == name) {
            Some(slot) => slot.1 = cell,
            None => names.push((name, cell)),
        }
    }

    /// The cell `name` resolves to, following `parent` outwards.
    ///
    /// This is what a closure created by an `eval` uses: it carries the *innermost* scope
    /// only, and everything that eval could see lives along the chain.
    pub fn get(&self, name: &str) -> Option<Gc<Cell>> {
        self.get_own(name)
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.get(name)))
    }
}

impl Trace for EvalScope {
    fn trace(&self, tracer: &mut Tracer) {
        for (_, cell) in self.names.borrow().iter() {
            tracer.visit(cell);
        }
        if let Some(parent) = &self.parent {
            tracer.visit(parent);
        }
    }
}

/// What kind of object this is.
pub enum ObjectKind {
    /// An ordinary object: only its property table.
    Ordinary,
    /// An array: a dense element vector plus a property table for everything else.
    ///
    /// `length` is stored **separately** rather than derived from `elements.len()`, so a
    /// sparse array costs nothing to poke at a far index: the reference answers
    /// `a = []; a.length = 4294967295` instantly, while deriving the length from a dense
    /// vector meant allocating one `Value` per slot — 62 GB and 24 seconds for that one
    /// statement. An index past the vector is a hole, and `length` alone records how many
    /// holes there are at the end.
    ///
    /// Invariant: `elements.len() <= length`. A truncation drops both, so the reverse
    /// (`length < elements.len()`) never holds.
    Array {
        /// The dense prefix: everything before the first trailing hole.
        elements: Vec<Value>,
        /// The logical length, which may exceed `elements.len()`.
        length: usize,
    },
    /// A function or a class constructor.
    Function(Callable),
    /// A regular expression: the compiled pattern, plus `lastIndex` as a property.
    RegExp(crate::builtins::regexp::RegExpData),
    /// A `DisposableStack` or `AsyncDisposableStack`: the resources it holds.
    DisposableStack(crate::builtins::disposable::StackState),
    /// An `ArrayBuffer`: a byte range that typed-array views share.
    ///
    /// The bytes sit behind an `Rc<RefCell<…>>` rather than in the object so that every view
    /// of the buffer sees the same storage; the *views* hold the `Gc<JsObject>` of this
    /// buffer, which is what keeps it alive and what the collector traces.
    ArrayBuffer(std::rc::Rc<std::cell::RefCell<BufferStorage>>),
    /// A `Map` or a `Set`: insertion-ordered entries with `SameValueZero` key equality.
    ///
    /// One variant for both, because a `Set` is exactly a `Map` whose value is unused — the
    /// difference is a flag, and `is_set` is what makes `entries` yield `[v, v]` pairs.
    Collection {
        /// The entries, in insertion order.
        ///
        /// A deleted entry leaves `None` behind instead of shifting its neighbours down.
        /// That is the specification's own model (`[[MapData]]` is a list whose deletions
        /// write an *empty* marker), and it is load-bearing: a live iterator holds an
        /// index into this list, so compacting it would make the iterator revisit one entry
        /// and skip another. `None` slots are reclaimed only when the whole list is
        /// rebuilt by `clear` or by a `Set` operation.
        entries: Vec<Option<(Value, Value)>>,
        /// Whether this is a `Set` rather than a `Map`.
        is_set: bool,
    },
    /// A `DataView`: a byte-oriented window onto an `ArrayBuffer`.
    ///
    /// Separate from `TypedArray` because the two index differently: a typed array has an
    /// element type and counts *elements*, while a `DataView` is untyped and every accessor
    /// names its own width and byte offset. Sharing one variant would mean carrying an
    /// element type that is always "bytes" and a length that means something else.
    DataView {
        /// The buffer whose bytes this view reads.
        buffer: Gc<JsObject>,
        /// Byte offset of the view's first byte.
        offset: usize,
        /// How many bytes the view exposes, or that it follows the buffer.
        length: ViewLength,
    },
    /// A typed-array view: a window onto an `ArrayBuffer`.
    TypedArray {
        /// The buffer whose bytes this view reads.
        buffer: Gc<JsObject>,
        /// What one element is.
        element: crate::builtins::typedarray::ElementType,
        /// Byte offset of element zero.
        offset: usize,
        /// How many elements the view exposes, or that it follows the buffer.
        length: ViewLength,
    },
    /// A generator object: a detached frame plus how far it got.
    ///
    /// The frame lives here rather than in the interpreter because a suspended generator
    /// has to keep its locals and operand stack alive for as long as the script can reach
    /// the generator object — and the collector has to see them, which it only does for
    /// things hanging off a `Gc`.
    Generator(Box<crate::interp::GeneratorState>),
    /// A `Proxy`: a stand-in that forwards every internal method to a target through a
    /// handler's traps.
    ///
    /// The state sits behind an `Rc` because `Proxy.revocable` hands the script a
    /// `revoke` function that has to reach *this* proxy's two slots later, from a call
    /// site that has no pointer to the object. Revoking clears them, which also drops
    /// the collector's references to the target and the handler.
    Proxy(ProxyRef),
    /// A `Promise`.
    ///
    /// The state sits behind an `Rc` for the same reason a proxy's slots do: the
    /// `resolve`/`reject` pair handed to an executor has to settle *this* promise later,
    /// and those are function objects with no pointer back to it otherwise.
    Promise(PromiseRef),
    /// A `WeakMap` or `WeakSet`: like a collection, but the *keys* are weak.
    ///
    /// The distinction lives entirely in [`Trace`]: a `Collection` traces its keys, a
    /// `WeakCollection` does not. An entry keyed by an otherwise-unreachable object is
    /// therefore reclaimed together with that object instead of keeping it alive, and the
    /// entry simply stops being found — `upgrade` fails and a liveness sweep drops the
    /// pair. That is the "ephemeron" behaviour `WeakMap` promises, and it falls out of
    /// reference counting rather than needing a second collection pass.
    WeakCollection {
        /// The entries, in insertion order, keyed by a non-owning handle.
        entries: Vec<(WeakKey, Value)>,
        /// Whether this is a `WeakSet` rather than a `WeakMap`.
        is_set: bool,
    },
    /// A `WeakRef`: one non-owning handle to a target object.
    WeakRef {
        /// The target. Once `upgrade` fails the reference is dead for good, because a box
        /// whose strong count reached zero never comes back.
        ///
        /// A `WeakKey` rather than a `WeakGc<JsObject>`, because a symbol is a valid target
        /// too — `new WeakRef(Symbol())` works and `deref` has to answer it back.
        target: WeakKey,
    },
    /// A `FinalizationRegistry`: the cleanup callback and its live registrations.
    Finalization(Box<FinalizationState>),
    /// An instance of a class the host registered (`JS_NewObjectProtoClass`).
    ///
    /// Deliberately not folded into `Ordinary` with the payload in a private property:
    /// `JS_GetOpaque` has to be a class check as well as a pointer read, so that handing a
    /// `Date` to a method expecting a `Point` is a `TypeError` rather than a reinterpreted
    /// pointer.
    HostClass(Box<HostData>),
    /// A **specification Reference** (§6.2.5), held as a value so that an lvalue can be
    /// resolved once and used twice.
    ///
    /// `x *= f()` must read `x` before `f()` runs and store to the *same* binding
    /// afterwards (§13.15.3 steps 1–7). Re-resolving the name after the right-hand side
    /// gives a different binding when `f` runs a direct `eval("var x")`, which creates a
    /// shadowing local — that is exactly what `compound-assignment/S11.13.2_A6.*` check.
    ///
    /// A reference never escapes to script: it lives on the operand stack between the
    /// `make_*_ref` that builds it and the `get_ref_value`/`put_ref_value` that consume it,
    /// which is why it can be an ordinary object rather than a new `Value` variant.
    Reference(RefTarget),
}

/// What a [`ObjectKind::Reference`] points at.
#[derive(Clone)]
#[non_exhaustive]
pub enum RefTarget {
    /// A binding in a reference cell: a captured local, a closure variable, or a declared
    /// global.
    ///
    /// `read_only` is the binding's `const`-ness (and, in strict code, a named function
    /// expression's own name). A store through the reference has to honour it: the checks
    /// live in the resolved *slot* forms, and a pinned reference bypasses those, so the flag
    /// travels with the reference instead.
    Cell {
        /// Where the value lives.
        cell: Gc<Cell>,
        /// Whether the binding refuses assignment.
        read_only: bool,
    },
    /// `base[name]`, resolved through `[[Get]]`/`[[Set]]` when the value is read or stored.
    ///
    /// A `base` of `undefined` is an **unresolvable** reference — a name that is on neither
    /// the global binding table nor the global object. §6.2.5.5 makes reading one a
    /// `ReferenceError` and writing one, in sloppy code, a new global property.
    Property {
        /// The object to read from or write to — normally the global object. `undefined`
        /// marks an unresolvable reference.
        base: Value,
        /// The property key on that object.
        name: PropertyKey,
    },
    /// A binding of the **variable environment of the eval currently running**.
    ///
    /// A strict `eval`'s `var`s live in a scope of their own (§19.2.1.3), which is a plain
    /// name→value map rather than a set of reference cells, so a pinned reference to one
    /// cannot be a [`RefTarget::Cell`]. `scope` indexes the interpreter's `eval_scope`
    /// stack, and the name is what the read or the store addresses.
    EvalScope {
        /// Which entry of the `eval_scope` stack — `0` is the innermost.
        depth: usize,
        /// The binding's name.
        name: String,
    },
}

impl ObjectKind {
    /// This variant's name, for the memory report's per-class census.
    ///
    /// Not `Debug`: the census groups and sorts by these strings, so they have to be stable
    /// and human-readable, and several variants carry payloads that `Debug` would print.
    pub fn variant_name(&self) -> &'static str {
        match self {
            ObjectKind::Ordinary => "Object",
            ObjectKind::Reference(_) => "Reference",
            ObjectKind::Array { .. } => "Array",
            ObjectKind::Function(_) => "Function",
            ObjectKind::RegExp(_) => "RegExp",
            ObjectKind::DisposableStack(_) => "DisposableStack",
            ObjectKind::ArrayBuffer(_) => "ArrayBuffer",
            ObjectKind::Collection { is_set, .. } => {
                if *is_set {
                    "Set"
                } else {
                    "Map"
                }
            }
            ObjectKind::DataView { .. } => "DataView",
            ObjectKind::TypedArray { .. } => "TypedArray",
            ObjectKind::Generator(_) => "Generator",
            ObjectKind::Proxy(_) => "Proxy",
            ObjectKind::Promise(_) => "Promise",
            ObjectKind::WeakCollection { .. } => "WeakCollection",
            ObjectKind::WeakRef { .. } => "WeakRef",
            ObjectKind::Finalization(_) => "Finalization",
            ObjectKind::HostClass(_) => "HostClass",
        }
    }
}

/// The mutable half of a `FinalizationRegistry`.
///
/// Boxed inside the [`ObjectKind`] variant because it holds a vector plus a value, and every
/// `ObjectKind` is stored inline in the object header — an unboxed field this wide would
/// make *every* object in the realm that much larger.
/// A `FinalizationRegistry` cell’s bookkeeping.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct FinalizationState {
    /// One entry per successful `register` call.
    pub registrations: Vec<Registration>,
    /// The cleanup callback, validated as callable when the registry was built.
    pub cleanup: Value,
}

/// A key that can be held weakly: an object, or a symbol.
///
/// Both are heap allocations in this engine (`Value::Symbol` carries a `Gc<JsSymbol>`), so a
/// `WeakGc` holds either one just as well. Symbols became valid keys with the
/// `symbols-as-weakmap-keys` proposal, which is what test262 already tests.
#[derive(Clone)]
#[non_exhaustive]
pub enum WeakKey {
    /// An object target.
    Object(WeakGc<JsObject>),
    /// A symbol target.
    Symbol(WeakGc<JsSymbol>),
}

impl WeakKey {
    /// Whether the allocation behind this key has been released.
    pub fn is_expired(&self) -> bool {
        match self {
            WeakKey::Object(handle) => handle.is_expired(),
            WeakKey::Symbol(handle) => handle.is_expired(),
        }
    }

    /// Whether two weak keys are the same allocation.
    pub fn same(&self, other: &WeakKey) -> bool {
        match (self, other) {
            (WeakKey::Object(left), WeakKey::Object(right)) => left.ptr_eq(right),
            (WeakKey::Symbol(left), WeakKey::Symbol(right)) => left.ptr_eq(right),
            _ => false,
        }
    }

    /// Whether this key is the same allocation as `value`, without upgrading it.
    ///
    /// Upgrading would resurrect the key, which for a `WeakMap` lookup is exactly what must
    /// not happen — a dead key has to compare equal to nothing.
    pub fn matches(&self, value: &Value) -> bool {
        match (self, value) {
            (WeakKey::Object(handle), Value::Object(object)) => object.upgrades_to(handle),
            (WeakKey::Symbol(handle), Value::Symbol(symbol)) => symbol.upgrades_to(handle),
            _ => false,
        }
    }

    /// The key as a strong value, when it is still alive.
    pub fn upgrade(&self) -> Option<Value> {
        match self {
            WeakKey::Object(handle) => handle.upgrade().map(Value::Object),
            WeakKey::Symbol(handle) => handle.upgrade().map(Value::Symbol),
        }
    }
}

impl Trace for WeakKey {
    fn trace(&self, _tracer: &mut Tracer) {}
}

/// Turn a script value into a weak key, if `CanBeHeldWeakly` allows it.
///
/// The rule is "an object, or a symbol that is not in the registry". A registered symbol —
/// one from `Symbol.for` — is refused on purpose: it lives in the realm's registry for the
/// lifetime of the realm, so it never dies, and a weak entry keyed by it could never be
/// observed to be collected. A plain `Symbol()` is a fresh allocation each time and so has
/// a lifetime worth observing.
pub fn weak_key(value: &Value) -> Option<WeakKey> {
    match value {
        Value::Object(object) => Some(WeakKey::Object(object.downgrade())),
        Value::Symbol(symbol) if symbol.registry_key().is_none() => {
            Some(WeakKey::Symbol(symbol.downgrade()))
        }
        _ => None,
    }
}

/// One `FinalizationRegistry.register` call.
///
/// `token` is compared with `SameValue`, not `SameValueZero`, which is why it is kept as
/// the original `Value` rather than normalised into a key.
pub struct Registration {
    /// The handle whose death fires the callback.
    pub target: WeakKey,
    /// What the callback receives: the script's held value, kept alive until it fires.
    pub held_value: Value,
    /// The cancellation token, if one was given.
    pub token: Option<Value>,
}

/// The two slots of a proxy, shared with its `revoke` function.
///
/// `None` in both slots means revoked: every operation then throws a `TypeError`, and
/// the target and handler are no longer reachable — which is the whole point of
/// `Proxy.revocable`.
#[derive(Default)]
/// A proxy’s target/handler pair.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct ProxyState {
    /// The object the traps receive, or `None` once revoked.
    pub target: Option<Gc<JsObject>>,
    /// The trap table, or `None` once revoked.
    pub handler: Option<Value>,
    /// Whether this proxy has a `[[Call]]`, decided once when it is created.
    ///
    /// Revoking drops the target but does not take `[[Call]]` away, so this cannot be
    /// re-derived from `target` being `Some`: `typeof p.proxy` has to stay `"function"`
    /// after `Proxy.revocable(function(){}, {}).revoke()`, and the reference agrees.
    pub callable: bool,
    /// Whether this proxy has a `[[Construct]]`, decided once when it is created.
    ///
    /// Same reasoning as [`ProxyState::callable`], and the two are genuinely independent:
    /// `Proxy.revocable(function(){}, {})` is both callable and constructible, while a
    /// proxy over an arrow function is callable and not constructible.
    pub constructible: bool,
}

/// A `Promise`'s state, shared between the promise object and its resolve/reject
/// functions.
///
/// Behind an `Rc` for the same reason a proxy's slots are: the `resolve` and `reject`
/// functions handed to an executor have to settle *this* promise later, from a call site
/// that only has the function.
/// A promise’s internal state cell.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub struct PromiseState {
    /// Pending, or the value it settled with.
    pub status: PromiseStatus,
    /// The `then` reactions waiting on it, in registration order.
    pub reactions: Vec<PromiseReaction>,
    /// Whether a rejection has been seen by a handler.
    ///
    /// A rejection that never is becomes an unhandled-rejection report, which the
    /// reference makes fatal at the end of the job queue.
    pub handled: bool,
    /// `[[AlreadyResolved]]`, the record the resolving functions share.
    ///
    /// It is **not** the status: resolving with a thenable leaves the promise `Pending`
    /// while the adoption job is queued, yet a later `reject` from the same pair must be a
    /// no-op (`Promise/exception-after-resolve-in-executor`).
    pub resolved: bool,
}

impl Default for PromiseState {
    fn default() -> Self {
        PromiseState {
            status: PromiseStatus::Pending,
            reactions: Vec::new(),
            handled: false,
            resolved: false,
        }
    }
}

/// What a `Promise` combinator does when its elements settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Which `Promise` combinator is running.
///
/// Internal: no caller outside this workspace names it, and nothing in a *promised*
/// signature requires it to be nameable. `pub` only because the engine is split across
/// crates. See `docs/api-surface.txt`.
#[doc(hidden)]
pub enum CombinatorKind {
    /// The first rejection wins, otherwise an array in input order.
    All,
    /// Never rejects; each entry is `{status, value}` or `{status, reason}`.
    AllSettled,
    /// The first fulfilment wins, otherwise an `AggregateError`.
    Any,
    /// Whichever element settles first.
    Race,
    /// `Promise.allKeyed`: the first rejection wins, otherwise a null-prototype object
    /// keyed like the input. Identical to [`Self::All`] except for the result's shape.
    AllKeyed,
    /// `Promise.allSettledKeyed`: never rejects, and each entry records what happened —
    /// [`Self::AllSettled`] with the keyed result object.
    AllSettledKeyed,
}

/// Which of §27.2.1.2's three states a promise is in.
#[derive(Clone, Default)]
pub enum PromiseStatus {
    /// Neither settled: reactions queue up.
    #[default]
    Pending,
    /// Settled with a value, which no further settle may change.
    Fulfilled(Value),
    /// Settled with a reason.
    Rejected(Value),
}

/// One `then` registration.
#[derive(Clone)]
pub struct PromiseReaction {
    /// Called with the value if the promise fulfils.
    pub on_fulfilled: Option<Value>,
    /// Called with the reason if it rejects.
    pub on_rejected: Option<Value>,
    /// The promise to settle with whatever the handler returns.
    pub promise: Gc<JsObject>,
}

impl Trace for PromiseState {
    fn trace(&self, tracer: &mut Tracer) {
        match &self.status {
            PromiseStatus::Pending => {}
            PromiseStatus::Fulfilled(value) | PromiseStatus::Rejected(value) => value.trace(tracer),
        }
        for reaction in &self.reactions {
            if let Some(on_fulfilled) = &reaction.on_fulfilled {
                on_fulfilled.trace(tracer);
            }
            if let Some(on_rejected) = &reaction.on_rejected {
                on_rejected.trace(tracer);
            }
            tracer.visit(&reaction.promise);
        }
    }
}

/// A promise's shareable state.
pub type PromiseRef = std::rc::Rc<std::cell::RefCell<PromiseState>>;

/// A proxy's mutable state, shared between the proxy object and its `revoke`.
pub type ProxyRef = std::rc::Rc<std::cell::RefCell<ProxyState>>;

impl Trace for ProxyState {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(target) = &self.target {
            tracer.visit(target);
        }
        if let Some(handler) = &self.handler {
            handler.trace(tracer);
        }
    }
}

impl Trace for ObjectKind {
    fn trace(&self, tracer: &mut Tracer) {
        match self {
            // Nothing in a compiled pattern is a GC value: it holds characters and
            // integers only.
            ObjectKind::RegExp(_) => {}
            ObjectKind::DisposableStack(state) => state.trace(tracer),
            // A buffer's bytes are plain bytes and hold no GC values; a view keeps its
            // buffer alive through the `Gc` it carries.
            ObjectKind::ArrayBuffer(_) => {}
            ObjectKind::TypedArray { buffer, .. } | ObjectKind::DataView { buffer, .. } => {
                tracer.visit(buffer)
            }
            ObjectKind::Collection { entries, .. } => {
                for slot in entries.iter().flatten() {
                    slot.0.trace(tracer);
                    slot.1.trace(tracer);
                }
            }
            ObjectKind::Ordinary => {}
            // The cell is a GC value; a `Property` reference's base may be an object.
            ObjectKind::Reference(RefTarget::Cell { cell, .. }) => tracer.visit(cell),
            ObjectKind::Reference(RefTarget::Property { base, .. }) => base.trace(tracer),
            ObjectKind::Reference(RefTarget::EvalScope { .. }) => {}
            ObjectKind::Array { elements, .. } => {
                for element in elements {
                    element.trace(tracer);
                }
            }
            ObjectKind::Function(callable) => callable.trace(tracer),
            ObjectKind::Generator(state) => state.trace(tracer),
            ObjectKind::Proxy(state) => state.borrow().trace(tracer),
            ObjectKind::Promise(state) => state.borrow().trace(tracer),
            // The *keys* are deliberately not visited: that absence is what makes the
            // collection weak, and it is also why a `WeakMap` cannot keep its key alive
            // through a cycle that only the map closes. The values are traced, so
            // `wm.set(k, v)` keeping `v` alive while `k` is reachable is the right half of
            // the ephemeron rule to get right here — the other half (dropping the pair once
            // the key dies) needs no liveness test, because `upgrade` on a dead key fails.
            ObjectKind::WeakCollection { entries, .. } => {
                for (_, value) in entries {
                    value.trace(tracer);
                }
            }
            // A `WeakRef` owns nothing at all: that is its whole purpose.
            ObjectKind::WeakRef { .. } => {}
            // A registry keeps its held values and its callback alive — the held value has
            // to survive until the callback can run — but not the targets, which is the
            // handle type's job rather than the tracer's.
            ObjectKind::Finalization(state) => {
                state.cleanup.trace(tracer);
                for registration in &state.registrations {
                    registration.held_value.trace(tracer);
                    registration.token.trace(tracer);
                }
            }
            // An instance's own state is invisible unless the class declared a `gc_mark`.
            ObjectKind::HostClass(data) => data.trace(tracer),
        }
    }
}

/// The mutable half of an object.
/// What a property is keyed by.
///
/// A string and a symbol are separate key spaces even when they look alike: `o["a"]`
/// and `o[Symbol("a")]` are two properties, and `o[Symbol("a")]` is not reachable by
/// any string. Symbols are also invisible to `for`/`Object.keys`/`JSON.stringify`,
/// which is the whole point of them, so the distinction has to survive into the
/// property table rather than being flattened into a name.
#[derive(Clone)]
pub enum PropertyKey {
    /// An ordinary string key, held as WTF-8 so a key containing an unpaired surrogate
    /// addresses one property rather than colliding with its `U+FFFD` replacement.
    String(crate::value::Wtf8),
    /// A symbol key.
    Symbol(Gc<JsSymbol>),
}

impl PropertyKey {
    /// A cheap hash of this key, for an inline cache's slot choice.
    ///
    /// Not a hash of the whole string: a long property name would make the cache slower than
    /// the lookup it is caching. Mixing the length with the first and last byte is enough to
    /// separate the names that appear on one object (`x`/`y`, `value`/`add`), and a
    /// collision only costs a miss.
    pub fn hash_code(&self) -> usize {
        match self {
            PropertyKey::String(text) => {
                let bytes = text.as_bytes();
                let mut hash = bytes.len();
                for &byte in bytes.iter().take(4).chain(bytes.iter().rev().take(2)) {
                    hash = hash.wrapping_mul(31).wrapping_add(byte as usize);
                }
                hash
            }
            // A symbol's identity is its allocation, which is exactly what the cache needs —
            // two symbols with the same description are two keys.
            PropertyKey::Symbol(symbol) => symbol.identity(),
        }
    }
}

impl PropertyKey {
    /// The key as a string, for the operations that only accept one.
    ///
    /// A symbol has no string form that would address it, so this answers `None` —
    /// which is what makes `get_field` on a symbol key fall through to the general
    /// path instead of silently reading a same-named string property.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PropertyKey::String(text) => text.as_str(),
            PropertyKey::Symbol(_) => None,
        }
    }

    /// The key's bytes, which a string key always has and a symbol never does.
    pub fn as_wtf8(&self) -> Option<&crate::value::Wtf8> {
        match self {
            PropertyKey::String(text) => Some(text),
            PropertyKey::Symbol(_) => None,
        }
    }

    /// Whether this is an ordinary string key.
    pub fn is_symbol(&self) -> bool {
        matches!(self, PropertyKey::Symbol(_))
    }
}

impl fmt::Display for PropertyKey {
    /// How a key reads inside an error message: strings bare, symbols in their
    /// `Symbol(description)` form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PropertyKey::String(text) => write!(f, "{}", text.to_string_lossy()),
            PropertyKey::Symbol(symbol) => write!(f, "{}", symbol.to_display_string()),
        }
    }
}

impl PartialEq for PropertyKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (PropertyKey::String(a), PropertyKey::String(b)) => a == b,
            // Symbols compare by identity, never by description.
            (PropertyKey::Symbol(a), PropertyKey::Symbol(b)) => a.ptr_eq(b),
            _ => false,
        }
    }
}

impl From<&str> for PropertyKey {
    fn from(text: &str) -> PropertyKey {
        PropertyKey::String(crate::value::Wtf8::new(text))
    }
}

impl From<String> for PropertyKey {
    fn from(text: String) -> PropertyKey {
        PropertyKey::String(crate::value::Wtf8::new(text))
    }
}

impl From<crate::value::Wtf8> for PropertyKey {
    fn from(text: crate::value::Wtf8) -> PropertyKey {
        PropertyKey::String(text)
    }
}

impl Trace for PropertyKey {
    fn trace(&self, tracer: &mut Tracer) {
        if let PropertyKey::Symbol(symbol) = self {
            tracer.visit(symbol);
        }
    }
}

/// Where [`ObjectData::prop_index`] starts being worth its memory.
///
/// Below it every lookup is a linear scan of at most 31 slots, which is cheaper than
/// hashing a key — and most objects in a program have a handful of properties, so they
/// must not pay for an index they never use.
const PROP_INDEX_THRESHOLD: usize = 32;

/// Hash index over an object's property table: key to slot.
///
/// `props` has to keep definition order (a `Vec`), so it cannot itself be a map, and
/// looking a key up by scanning it is what made *inserting* N keys O(N²) — every
/// assignment checks whether the key is already there, `delete`/`defineProperty` do the
/// same, and `Object.freeze` re-defines every key it just read. The index is a second view
/// used only to find a key's slot, and it is trusted only while its key count equals the
/// table's length (`ObjectData::prop_index`), so any change it did not see is caught by
/// that check before it can answer.
///
/// Built lazily (`ObjectData::prop_index`) once the table reaches
/// [`PROP_INDEX_THRESHOLD`]. A single *deletion* renumbers its entries in place
/// (`ObjectData::prop_index_after_removal`) rather than dropping them, since a delete is
/// often followed by another insert; a bulk edit (`retain`, an array truncation) drops the
/// index and lets the next lookup rebuild it.
#[derive(Default)]
struct PropIndex {
    /// String keys, hashed by their WTF-8 bytes (see `impl Hash for Wtf8`). The key is an
    /// `Rc` clone of the table's own, so an index entry does not copy the name.
    strings: std::collections::HashMap<crate::value::Wtf8, usize>,
    /// Symbol keys, hashed by identity — the allocation address, which is what makes two
    /// symbols with the same description two distinct keys.
    symbols: std::collections::HashMap<usize, usize>,
}

impl PropIndex {
    /// Index `props` in one pass, or `None` when the allocator refuses the reservation.
    ///
    /// Fallible because a property table big enough to need an index is big enough that
    /// the reservation can be a large request; the caller then simply keeps the linear
    /// scan rather than aborting.
    fn build(props: &[(PropertyKey, Property)]) -> Option<PropIndex> {
        let strings_count = props.iter().filter(|(key, _)| !key.is_symbol()).count();
        let symbols_count = props.len() - strings_count;
        let mut strings: std::collections::HashMap<crate::value::Wtf8, usize> =
            std::collections::HashMap::new();
        let mut symbols: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        if strings.try_reserve(strings_count).is_err()
            || symbols.try_reserve(symbols_count).is_err()
        {
            return None;
        }
        for (slot, (key, _)) in props.iter().enumerate() {
            match key {
                // First slot wins, matching `Vec::iter().position(..)` — the table holds no
                // duplicate keys, but the two answers have to agree if one ever appears.
                PropertyKey::String(text) => {
                    strings.entry(text.clone()).or_insert(slot);
                }
                PropertyKey::Symbol(symbol) => {
                    symbols.entry(symbol.identity()).or_insert(slot);
                }
            }
        }
        Some(PropIndex { strings, symbols })
    }

    /// How many keys the index holds; compared with `props.len()` to spot a table that
    /// changed without the index seeing it.
    fn len(&self) -> usize {
        self.strings.len() + self.symbols.len()
    }

    /// The slot `key` was indexed at, if it was indexed at all.
    fn slot(&self, key: &PropertyKey) -> Option<usize> {
        match key {
            PropertyKey::String(text) => self.strings.get(text).copied(),
            PropertyKey::Symbol(symbol) => self.symbols.get(&symbol.identity()).copied(),
        }
    }

    /// Record a key that has just been appended at `slot`.
    ///
    /// Fallible for the same reason as [`PropIndex::build`], and the caller reserves
    /// before appending so a refusal leaves the table untouched.
    fn insert(
        &mut self,
        key: &PropertyKey,
        slot: usize,
    ) -> Result<(), std::collections::TryReserveError> {
        match key {
            PropertyKey::String(text) => {
                self.strings.try_reserve(1)?;
                self.strings.insert(text.clone(), slot);
            }
            PropertyKey::Symbol(symbol) => {
                self.symbols.try_reserve(1)?;
                self.symbols.insert(symbol.identity(), slot);
            }
        }
        Ok(())
    }

    /// Bytes the two maps hold, by the same capacity model the property report uses for
    /// the table itself.
    fn modeled_bytes(&self) -> usize {
        self.strings.capacity() * std::mem::size_of::<(crate::value::Wtf8, usize)>()
            + self.symbols.capacity() * std::mem::size_of::<(usize, usize)>()
    }
}

/// An object's mutable state: its prototype, property table and internal slots.
pub struct ObjectData {
    /// The prototype, or `None` for `Object.prototype` and for a null-prototype
    /// object created with `Object.create(null)`.
    pub proto: Option<Gc<JsObject>>,
    /// Properties in definition order, string and symbol keys interleaved.
    pub props: Vec<(PropertyKey, Property)>,
    /// Array indices at or above [`ARRAY_ELEMENT_LIMIT`], keyed by index in ascending
    /// order (P5 S2).
    ///
    /// Only arrays use this; every other object keeps numeric keys in `props`. It exists
    /// because a high index in `props` is found by a linear scan, so a loop of such stores
    /// was quadratic. `BTreeMap` gives O(log n) lookup, insertion and deletion, and its
    /// iteration order is the ascending numeric order `OwnPropertyKeys` requires. Crate-
    /// private so it is not part of the promised API surface.
    pub(crate) overflow: std::collections::BTreeMap<u32, Property>,
    /// What kind of object this is.
    pub kind: ObjectKind,
    /// Whether new properties may be added. `Object.preventExtensions`, `seal` and
    /// `freeze` clear it, and nothing clears it back.
    pub extensible: bool,
    /// Whether array elements may be replaced.
    ///
    /// Elements are not in the property table, so their attributes need somewhere to
    /// live; `Object.freeze` clears this and `Object.isFrozen` reads it. A *single*
    /// non-writable element is recorded in the property table instead, which is what
    /// `Object.defineProperty(a, "3", {configurable: false})` does.
    pub elements_writable: bool,
    /// Whether array elements may be deleted or re-described.
    ///
    /// Kept apart from [`ObjectData::elements_writable`] because the two integrity levels
    /// differ exactly there: `Object.seal` clears *this* one and leaves the values
    /// writable, while `Object.freeze` clears both. Conflating them is what made
    /// `Object.seal([3,1,2]).sort()` a `TypeError`.
    ///
    /// `pub(crate)` rather than `pub`: unlike the flags above it, this one is not part of
    /// the published surface — nothing an embedder does needs to ask how sealing differs
    /// from freezing, and adding it as promised API for an internal mechanism is a promise
    /// with no caller. The older flags stay `pub` because they already are.
    pub(crate) elements_configurable: bool,
    /// Whether any element of this array has a descriptor of its own — an accessor, or a
    /// `writable`/`enumerable`/`configurable` that is not the default.
    ///
    /// An array with none has nothing in its property table that a direct slot write could
    /// shadow, which is what makes the dense store path safe. Set once and never cleared:
    /// `delete` leaves a hole but not the attributes, and a flag that went back to `false`
    /// would have to prove the table is clean again.
    pub element_descriptors: bool,
    /// Whether an array's `length` may be changed.
    ///
    /// `Object.defineProperty(a, "length", {writable: false})` makes it read-only without
    /// touching the elements, so it cannot share `elements_writable`: the two mean
    /// different things and `Object.freeze` sets both.
    pub length_writable: bool,
    /// The object a method was defined on, which is what `super` resolves against.
    ///
    /// Kept here rather than as a property because it is not observable: the spec calls
    /// it `[[HomeObject]]` and no script can read it, so putting it in the property
    /// table would leak it to `Object.getOwnPropertyNames` and `JSON.stringify`.
    pub home_object: Option<Gc<JsObject>>,
    /// The brand symbol this object *owns*, when it is the home object of a class.
    ///
    /// The reference keeps two separate things under private names it never exposes. The
    /// first is `[[PrivateBrand]]`: one symbol per class, stored on the home object — the
    /// prototype for the instance brand, the constructor for the static one. Creating it the
    /// first time and reusing it after is what ties a prototype, its instances and the class
    /// itself to one identity.
    ///
    /// Kept off the property table for the same reason as `home_object`: a property would be
    /// reachable from `Object.getOwnPropertyNames`.
    pub private_brand: Option<Gc<crate::value::JsSymbol>>,
    /// The brand symbols this object *carries*, as an instance of one or more classes.
    ///
    /// A list rather than one symbol because brands accumulate down an inheritance chain:
    /// `class D extends C` with a private method in each means a `D` instance carries both,
    /// since `C`'s field initialiser runs on it and so does `D`'s. Membership is what
    /// `check_brand` — and so `#m()` and `#a` — tests before it runs.
    pub brands: Vec<Gc<crate::value::JsSymbol>>,
    /// Whether this function is a class constructor, which may not be called without
    /// `new`.
    pub class_constructor: bool,
    /// For a sloppy-mode `arguments` object, the reference cell behind each mapped
    /// index, or `None` where the index is an ordinary data property.
    ///
    /// ES §10.4.4 makes a mapped index behave as a data property that happens to
    /// alias the parameter. The aliasing is implemented with an accessor, because
    /// that is the only way to write through to the cell; this table is what lets the
    /// object report the index back as the *data* property the spec describes, so
    /// `Object.getOwnPropertyDescriptor` does not expose the plumbing.
    pub mapped_arguments: Option<Vec<Option<Gc<crate::value::Cell>>>>,
    /// Whether this is a module namespace exotic object (§10.4.6).
    ///
    /// Same kind of marker as `mapped_arguments` and for the same reason: the bindings are
    /// stored as accessors (a live binding cannot be a data property), while the descriptor
    /// script can observe is a data descriptor. This is what lets
    /// `[[GetOwnProperty]]` tell the two apart without guessing from the property table.
    pub module_namespace: bool,
    /// The module a *deferred* namespace stands for, if this is one.
    ///
    /// `Some` only for the object `import defer * as ns` binds: reading it has to evaluate
    /// the module first (import-defer's `[[Deferred]]`). It stays `None` for an ordinary
    /// namespace, so the check on the hot path is one `Option`.
    pub deferred_namespace_module: Option<Gc<crate::module::ModuleRecord>>,
    /// Whether this function has a `[[Construct]]`, i.e. may appear as the target of
    /// `new` or `Reflect.construct`.
    ///
    /// Not derivable from being callable, and that is the whole point: an ordinary
    /// method, an arrow function, a generator, an async function and most built-in
    /// methods are all callable and none of them may be constructed (§10.2.1,
    /// §15.3.1). Deriving it from `is_callable` made `new (Array.prototype.map)` succeed,
    /// which test262 checks for every built-in (`not-a-constructor.js`, 515 files).
    pub constructible: bool,
    /// Bumped on every change to the property table, to invalidate [`ObjectData::indexed_memo`].
    ///
    /// Only [`JsObject::has_indexed_own_property`] reads it. It is bumped by the three
    /// places that mutate `props` — insert, remove, and the sparse-index drop that shrinking
    /// an array's `length` performs — and by nothing else, because a needless bump only
    /// costs a re-scan while a missed one would be a wrong answer.
    /// Packed as `epoch << 1 | answer`, with `0` meaning "nothing memoized yet" — which is
    /// why the epoch starts at 1 and never wraps onto 0. Two `u32`s rather than a `u64` and an
    /// `Option<(u64, bool)>` because this struct is allocated once per JavaScript object, and
    /// 24 extra bytes per object was itself measurable.
    pub props_epoch: std::cell::Cell<u32>,
    /// The memoized answer, as described on [`ObjectData::props_epoch`].
    pub indexed_memo: std::cell::Cell<u32>,
    /// Key-to-slot index over `props`, built once the table is large enough to make the
    /// linear scan the bottleneck. See [`PropIndex`].
    ///
    /// Private, not `pub`: an internal accelerator, not part of the promised surface — and
    /// an embedder touching `props` directly through `with_mut` is still correct, because
    /// every lookup that trusts the index checks the slot against the table first and the
    /// index is rebuilt when its key count disagrees with the table's length.
    prop_index: Option<PropIndex>,
}

impl ObjectData {
    /// The index over `props` if it is present and current, building it if the table has
    /// grown past [`PROP_INDEX_THRESHOLD`].
    ///
    /// A length mismatch means the table was changed behind the index (an embedder's
    /// `with_mut`, or a site that mutated `props` directly), so the index is rebuilt
    /// rather than trusted. `None` means "the table is small, or the allocator refused the
    /// index": the caller scans `props`, which is always correct.
    fn prop_index(&mut self) -> Option<&PropIndex> {
        let needed = self.props.len() >= PROP_INDEX_THRESHOLD;
        let stale = self
            .prop_index
            .as_ref()
            .is_some_and(|index| index.len() != self.props.len());
        if stale || (needed && self.prop_index.is_none()) {
            self.prop_index = if needed {
                PropIndex::build(&self.props)
            } else {
                None
            };
        }
        self.prop_index.as_ref()
    }

    /// The slot of `key` in `props`, through the index when there is one and a linear scan
    /// otherwise.
    ///
    /// With a current index "absent" is an answer too: the table has N keys and the index
    /// indexes all N of them, so a key the index does not name is not in the table and the
    /// scan is unnecessary. That is what makes an *insert* O(1) — every insert first asks
    /// whether the key is already there.
    ///
    /// A hit is re-checked against the table (`props[slot].0 == key`), so a stale index can
    /// only cost a scan it was meant to avoid, never a wrong answer.
    fn prop_slot(&mut self, key: &PropertyKey) -> Option<usize> {
        if let Some(index) = self.prop_index() {
            return index.slot(key).filter(|&slot| {
                self.props
                    .get(slot)
                    .is_some_and(|(existing, _)| existing == key)
            });
        }
        self.props.iter().position(|(existing, _)| existing == key)
    }

    /// The slot of `key` in `props`, read-only: the index when it is present and current,
    /// else `props.iter().position(..)`.
    fn prop_slot_ref(&self, key: &PropertyKey) -> Option<usize> {
        if let Some(index) = &self.prop_index
            && index.len() == self.props.len()
        {
            return index.slot(key).filter(|&slot| {
                self.props
                    .get(slot)
                    .is_some_and(|(existing, _)| existing == key)
            });
        }
        self.props.iter().position(|(existing, _)| existing == key)
    }

    /// Append `key` to `props`, keeping the index in step.
    ///
    /// The table's own reservation is the fallible part: a refused growth leaves the table
    /// untouched, which is what the catchable `InternalError: out of memory` for a growing
    /// object depends on. A refused *index* growth only drops the accelerator — the table
    /// entry is still pushed and a lookup then scans, which is slower but correct.
    fn push_prop(
        &mut self,
        key: PropertyKey,
        property: Property,
    ) -> Result<(), std::collections::TryReserveError> {
        if self.props.len() == self.props.capacity() {
            self.props.try_reserve(1)?;
        }
        let slot = self.props.len();
        if let Some(index) = self.prop_index.as_mut()
            && index.insert(&key, slot).is_err()
        {
            self.prop_index = None;
        }
        self.props.push((key, property));
        if self.prop_index.is_none() && self.props.len() >= PROP_INDEX_THRESHOLD {
            self.prop_index = PropIndex::build(&self.props);
        }
        Ok(())
    }

    /// Record that the entry at `slot` was removed from `props`, and that every later slot
    /// therefore moved down by one.
    ///
    /// Done in place rather than by dropping the index: `delete` on a large object is
    /// followed by another insert as often as not (a cache, a map emulated with an
    /// object), and rebuilding the whole index on the next insert would make each delete
    /// cost a full rehash. The renumbering pass is the same O(N) the `Vec::remove` that
    /// caused it already paid.
    fn prop_index_after_removal(&mut self, slot: usize) {
        let Some(index) = self.prop_index.as_mut() else {
            return;
        };
        index.strings.retain(|_, position| {
            if *position == slot {
                false
            } else {
                if *position > slot {
                    *position -= 1;
                }
                true
            }
        });
        index.symbols.retain(|_, position| {
            if *position == slot {
                false
            } else {
                if *position > slot {
                    *position -= 1;
                }
                true
            }
        });
    }

    /// Drop the index, after a bulk edit (`retain` of a symbol key, an array truncation)
    /// renumbered an unknown number of slots.
    ///
    /// The next lookup or insert rebuilds it if the table is still large.
    fn drop_prop_index(&mut self) {
        self.prop_index = None;
    }

    /// Does any own property of this object have an array index as its key?
    ///
    /// The `props` scan that [`JsObject::has_indexed_own_property`] memoizes. Kept as its own
    /// method so the debug assertion there can compare the memo against the truth.
    fn scan_indexed_own_property(&self) -> bool {
        if !self.overflow.is_empty() {
            return true;
        }
        self.props.iter().any(|(key, _)| match key {
            PropertyKey::String(text) => text
                .as_str()
                .is_some_and(|text| array_index(text).is_some()),
            PropertyKey::Symbol(_) => false,
        })
    }

    /// Invalidate the memoized answer; call after any change to `props`.
    fn bump_props(&mut self) {
        // Skip 0 on the way round: it is the "no memo" marker.
        let next = self.props_epoch.get().wrapping_add(1);
        self.props_epoch.set(if next == 0 { 1 } else { next });
    }
}

impl Trace for ObjectData {
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(proto) = &self.proto {
            tracer.visit(proto);
        }
        if let Some(home) = &self.home_object {
            tracer.visit(home);
        }
        if let Some(brand) = &self.private_brand {
            tracer.visit(brand);
        }
        for brand in &self.brands {
            tracer.visit(brand);
        }
        for (key, property) in &self.props {
            key.trace(tracer);
            property.trace(tracer);
        }
        // An overflow entry's value can hold objects and accessors, so the collector has
        // to see them too; the `u32` key is not a GC value.
        for property in self.overflow.values() {
            property.trace(tracer);
        }
        // A mapped `arguments` index writes through to its cell, so the cell is
        // reachable from here and has to be kept alive with the object.
        if let Some(mapped) = &self.mapped_arguments {
            for cell in mapped.iter().flatten() {
                tracer.visit(cell);
            }
        }
        if let Some(module) = &self.deferred_namespace_module {
            tracer.visit(module);
        }
        self.kind.trace(tracer);
    }
}

/// A JavaScript object.
///
/// The interior mutability is what makes `const o = {}; o.x = 1` work: the handle
/// is immutable, the object it points at is not.
pub struct JsObject {
    data: RefCell<ObjectData>,
}

impl JsObject {
    fn new(kind: ObjectKind, proto: Option<Gc<JsObject>>) -> JsObject {
        JsObject {
            data: RefCell::new(ObjectData {
                proto,
                props: Vec::new(),
                overflow: std::collections::BTreeMap::new(),
                kind,
                extensible: true,
                elements_writable: true,
                elements_configurable: true,
                element_descriptors: false,
                length_writable: true,
                home_object: None,
                private_brand: None,
                brands: Vec::new(),
                class_constructor: false,
                constructible: false,
                mapped_arguments: None,
                module_namespace: false,
                deferred_namespace_module: None,
                props_epoch: std::cell::Cell::new(1),
                indexed_memo: std::cell::Cell::new(0),
                prop_index: None,
            }),
        }
    }

    /// An ordinary object with the given prototype.
    pub fn ordinary(heap: &js_gc::Heap, proto: Option<Gc<JsObject>>) -> Gc<JsObject> {
        match JsObject::try_ordinary(heap, proto) {
            Ok(object) => object,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<JsObject>()),
        }
    }

    /// [`JsObject::ordinary`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_ordinary(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        Gc::try_new(heap, JsObject::new(ObjectKind::Ordinary, proto))
    }

    /// An array with the given prototype and initial capacity.
    /// An empty array with room for `capacity` elements.
    ///
    /// The length starts at 0: `capacity` is a `Vec` hint, not a length. Callers that want
    /// holes use [`Self::array_set_length`], which no longer allocates them.
    pub fn array(heap: &js_gc::Heap, proto: Option<Gc<JsObject>>, capacity: usize) -> Gc<JsObject> {
        match JsObject::try_array(heap, proto, capacity) {
            Ok(object) => object,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<JsObject>()),
        }
    }

    /// [`JsObject::array`], answering an error when the box cannot be allocated.
    ///
    /// The element vector's own growth is a separate allocation through
    /// `Vec::with_capacity`, so a huge `capacity` is still the caller's to reserve.
    #[doc(hidden)]
    pub fn try_array(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        capacity: usize,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        Gc::try_new(
            heap,
            JsObject::new(
                ObjectKind::Array {
                    elements: Vec::with_capacity(capacity),
                    length: 0,
                },
                proto,
            ),
        )
    }

    /// An array from an existing dense element vector, without a second allocation.
    ///
    /// The internal constructor avoids the `Vec::with_capacity` + per-element
    /// `array_set` copy that [`crate::Interp::new_array`] used to do. The element vector is
    /// already allocated; the box it goes into is what this can still fail on, which is why
    /// it answers `Result` rather than aborting.
    pub(crate) fn try_array_from_elements(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        elements: Vec<Value>,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let length = elements.len();
        Gc::try_new(
            heap,
            JsObject::new(ObjectKind::Array { elements, length }, proto),
        )
    }

    /// An instance of a host class (`JS_NewObjectProtoClass`).
    ///
    /// The opaque starts null; the host fills it with [`JsObject::set_host_opaque`], which
    /// is the order `point.c` uses (create the object, then hand it the payload) and the
    /// order that makes a finalizer's "the opaqued may still be null" note true.
    pub fn host_object(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        class_id: ClassId,
        class: Rc<ClassDef>,
    ) -> Gc<JsObject> {
        match JsObject::try_host_object(heap, proto, class_id, class) {
            Ok(object) => object,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<JsObject>()),
        }
    }

    /// [`JsObject::host_object`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_host_object(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        class_id: ClassId,
        class: Rc<ClassDef>,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        Gc::try_new(
            heap,
            JsObject::new(
                ObjectKind::HostClass(Box::new(HostData {
                    class_id,
                    class,
                    opaque: Opaque::NULL,
                })),
                proto,
            ),
        )
    }

    /// Whether this object is an instance of a host class.
    pub fn is_host_class(&self) -> bool {
        matches!(self.data.borrow().kind, ObjectKind::HostClass(_))
    }

    /// This object's class id, when it is a host class instance.
    pub fn host_class_id(&self) -> Option<ClassId> {
        match &self.data.borrow().kind {
            ObjectKind::HostClass(data) => Some(data.class_id),
            _ => None,
        }
    }

    /// The class definition this object belongs to, when it is a host class instance.
    pub fn host_class(&self) -> Option<Rc<ClassDef>> {
        match &self.data.borrow().kind {
            ObjectKind::HostClass(data) => Some(data.class.clone()),
            _ => None,
        }
    }

    /// The exotic methods of this object's class, if it has a class and the class has any.
    ///
    /// Cloned out of the object's data rather than borrowed, because every caller is about
    /// to call back into the interpreter and the trap may reach this very object.
    pub fn exotic(&self) -> Option<Rc<dyn Exotic>> {
        match &self.data.borrow().kind {
            ObjectKind::HostClass(data) => data.class.exotic.clone(),
            _ => None,
        }
    }

    /// The opaque payload, when this object is a host instance.
    ///
    /// `None` distinguishes "not a host instance" from an instance whose `JS_SetOpaque`
    /// never ran, which is the distinction `JS_GetOpaque` versus `JS_GetOpaque2` exists
    /// for: the first answers `NULL` for both, the second raises a `TypeError` for the
    /// class mismatch.
    pub fn host_opaque(&self) -> Option<Opaque> {
        match &self.data.borrow().kind {
            ObjectKind::HostClass(data) => Some(data.opaque),
            _ => None,
        }
    }

    /// Store the opaque payload (`JS_SetOpaque`). Answers whether the object is a host
    /// instance at all.
    pub fn set_host_opaque(&self, opaque: Opaque) -> bool {
        match &mut self.data.borrow_mut().kind {
            ObjectKind::HostClass(data) => {
                data.opaque = opaque;
                true
            }
            _ => false,
        }
    }

    /// A callable object.
    pub fn function(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        callable: Callable,
    ) -> Gc<JsObject> {
        match JsObject::try_function(heap, proto, callable) {
            Ok(object) => object,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<JsObject>()),
        }
    }

    /// [`JsObject::function`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_function(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
        callable: Callable,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        Gc::try_new(heap, JsObject::new(ObjectKind::Function(callable), proto))
    }

    /// Run `f` with the object's data borrowed.
    pub fn with<R>(&self, f: impl FnOnce(&ObjectData) -> R) -> R {
        f(&self.data.borrow())
    }

    /// Run `f` with the object's data mutably borrowed.
    ///
    /// The key index is dropped on the way in and on the way out: `f` can rename, remove
    /// or reorder `props` entries directly, and the index is only allowed to answer "this
    /// key is absent" when it was kept in step with every mutation — which is true for
    /// everything the engine does through [`JsObject`]'s own methods and cannot be assumed
    /// for a closure that was handed the table itself.
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut ObjectData) -> R) -> R {
        let mut data = self.data.borrow_mut();
        data.prop_index = None;
        let result = f(&mut data);
        data.prop_index = None;
        result
    }

    /// Whether this object can be called.
    ///
    /// Covers every [`Callable`] variant, `Bound` included: `typeof bound ===
    /// "function"` and `bound()` works, so from a script's point of view a bound
    /// function is a function.
    pub fn is_callable(&self) -> bool {
        match &self.data.borrow().kind {
            ObjectKind::Function(_) => true,
            // A proxy is callable exactly when its target was when the proxy was built.
            // Not "when its target still is": revoking drops the target but leaves
            // `[[Call]]` in place, so a revoked proxy over a function stays a function.
            // This is what makes `typeof proxyOfFunction === "function"` survive revoke.
            ObjectKind::Proxy(state) => state.borrow().callable,
            _ => false,
        }
    }

    /// Whether this is a `bind`-produced function.
    ///
    /// Needed by the `caller`/`arguments` short-circuit, which applies to *ordinary*
    /// constructible functions only: a bound function over an ordinary function is itself
    /// constructible, so `is_constructor` alone cannot tell them apart, and a bound function
    /// must throw where the ordinary one answers `undefined`.
    pub fn is_bound_function(&self) -> bool {
        matches!(
            &self.data.borrow().kind,
            ObjectKind::Function(Callable::Bound { .. })
        )
    }

    /// The `([[BoundTargetFunction]], [[BoundThis]])` pair, for `OrdinaryHasInstance`'s
    /// bound-function step (§10.3.1 step 3) — the only caller that needs to look *into* a
    /// bound function rather than just call it.
    ///
    /// `None` for anything that is not a bound function.
    pub fn bound_target_and_this(&self) -> Option<(Value, Value)> {
        match &self.data.borrow().kind {
            ObjectKind::Function(Callable::Bound { target, this, .. }) => {
                Some((target.clone(), this.clone()))
            }
            _ => None,
        }
    }

    /// Whether this object has a `[[Construct]]`, i.e. may be the target of `new` or
    /// `Reflect.construct`.
    pub fn is_constructor(&self) -> bool {
        let data = self.data.borrow();
        match &data.kind {
            // The flag, not "is a function": a plain method is a function and is not a
            // constructor. Set at creation by whoever knows what was built.
            ObjectKind::Function(_) => data.constructible,
            // Recorded at creation for the same reason as callability: revoking drops the
            // target without taking `[[Construct]]` away.
            ObjectKind::Proxy(state) => state.borrow().constructible,
            _ => false,
        }
    }

    /// Give this function a `[[Construct]]`.
    ///
    /// Only for callables that are constructors by definition: ordinary functions, class
    /// constructors, and the built-in constructors. Everything else — methods, arrows,
    /// generators, async functions — keeps the default `false`.
    pub fn set_constructible(&self, yes: bool) {
        self.data.borrow_mut().constructible = yes;
    }

    /// This object's proxy slots, when it is one (revoked or not).
    pub fn proxy_state(&self) -> Option<ProxyRef> {
        match &self.data.borrow().kind {
            ObjectKind::Proxy(state) => Some(state.clone()),
            _ => None,
        }
    }

    /// A proxy over `target` reading its traps from `handler`.
    ///
    /// The prototype stays empty on purpose: `[[GetPrototypeOf]]` on a proxy forwards to
    /// the target through the `getPrototypeOf` trap, so copying the target's prototype
    /// here would be a second, disagreeing source of truth.
    pub fn proxy(heap: &js_gc::Heap, target: Gc<JsObject>, handler: Value) -> Gc<JsObject> {
        match JsObject::try_proxy(heap, target, handler) {
            Ok(object) => object,
            Err(_) => std::alloc::handle_alloc_error(std::alloc::Layout::new::<JsObject>()),
        }
    }

    /// [`JsObject::proxy`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_proxy(
        heap: &js_gc::Heap,
        target: Gc<JsObject>,
        handler: Value,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        // Read callability from the target *now*: it is the one moment the answer is
        // available, and it outlives revocation.
        let callable = target.is_callable();
        let constructible = target.is_constructor();
        Gc::try_new(
            heap,
            JsObject::new(
                ObjectKind::Proxy(std::rc::Rc::new(std::cell::RefCell::new(ProxyState {
                    callable,
                    constructible,
                    target: Some(target),
                    handler: Some(handler),
                }))),
                None,
            ),
        )
    }

    /// The prototype.
    pub fn proto(&self) -> Option<Gc<JsObject>> {
        self.data.borrow().proto.clone()
    }

    /// Replace the prototype.
    pub fn set_proto(&self, proto: Option<Gc<JsObject>>) {
        self.data.borrow_mut().proto = proto;
    }

    /// The object a method was defined on, for `super` to resolve against.
    pub fn home_object(&self) -> Option<Gc<JsObject>> {
        self.data.borrow().home_object.clone()
    }

    /// Record the object a method was defined on.
    ///
    /// A method has no `[[Construct]]` (§10.2.1): `new (o.m)` is a `TypeError` even
    /// though `o.m` is a function. Acquiring a home object is exactly the moment a
    /// function becomes a method, so the flag is cleared here rather than left to every
    /// method-defining call site to remember.
    pub fn set_home_object(&self, home: Option<Gc<JsObject>>) {
        let mut data = self.data.borrow_mut();
        data.home_object = home.clone();
        // A **generator** method keeps its `prototype`: §27.3.3 `GeneratorFunctionCreate`
        // gives every generator function one (`{writable: true, enumerable: false,
        // configurable: false}`) and `MakeMethod` does not take it away, while an ordinary
        // method has none. Removing it unconditionally made `{ *m(){} }.m.prototype`
        // `undefined` (`expressions/object/method-definition/generator-prototype-prop`).
        let is_generator = match &data.kind {
            ObjectKind::Function(Callable::Bytecode(function)) => {
                function.code.code.kind.is_generator()
            }
            _ => false,
        };
        if home.is_some() && !is_generator {
            data.constructible = false;
            // §15.4 / §10.2.1: a method has **no own `prototype`** — it is created with
            // `OrdinaryFunctionCreate` and no `MakeConstructor` call. The function object is
            // built before it is known to be a method (that is what this call marks), so the
            // property installed back then has to come off here.
            //
            // Leaving it on made `{ m() {} }.m` report `length,name,prototype` where the
            // reference reports `length,name`, and — because the property is
            // non-configurable — made `Object.defineProperty(m, "prototype", …)` throw
            // "cannot redefine property", which is the first thing
            // `Function/prototype/Symbol.hasInstance/this-val-poisoned-prototype.js` does.
            data.props
                .retain(|(key, _)| key.as_str() != Some("prototype"));
            // A `retain` renumbers every later slot, so the key index can no longer be
            // trusted; the next insert rebuilds it if the table is still large.
            data.drop_prop_index();
        }
    }

    /// Record the object a class constructor's `super` resolves against.
    ///
    /// §15.7.14 evaluates the `constructor` element through `DefineMethod` with the class
    /// prototype, so that prototype *is* the constructor's `[[HomeObject]]`. It is not a
    /// method, though: it keeps `[[Construct]]` and its own `prototype` property, which is
    /// why this does not go through [`JsObject::set_home_object`] — that one marks the
    /// function as a method and would make `new C` a `TypeError`.
    pub fn set_constructor_home_object(&self, home: Gc<JsObject>) {
        self.data.borrow_mut().home_object = Some(home);
    }

    /// The brand symbol this object owns as a class home object, if it is one.
    pub fn private_brand(&self) -> Option<Gc<crate::value::JsSymbol>> {
        self.data.borrow().private_brand.clone()
    }

    /// Record `symbol` as the brand this object owns.
    pub fn set_private_brand(&self, symbol: Gc<crate::value::JsSymbol>) {
        self.data.borrow_mut().private_brand = Some(symbol);
    }

    /// Whether this object carries `symbol` among its brands.
    ///
    /// This is the question `check_brand` asks of the receiver, and the one `add_brand`
    /// asks before adding — a second `add_brand` with the same symbol is the reference's
    /// "private method is already present".
    pub fn carries_brand(&self, symbol: &Gc<crate::value::JsSymbol>) -> bool {
        self.data
            .borrow()
            .brands
            .iter()
            .any(|own| Gc::ptr_eq(own, symbol))
    }

    /// Give this object the brand `symbol`.
    pub fn add_brand(&self, symbol: Gc<crate::value::JsSymbol>) {
        self.data.borrow_mut().brands.push(symbol);
    }

    /// Whether this is a class constructor.
    pub fn is_class_constructor(&self) -> bool {
        self.data.borrow().class_constructor
    }

    /// Mark this function as a class constructor.
    pub fn set_class_constructor(&self, yes: bool) {
        self.data.borrow_mut().class_constructor = yes;
    }

    /// The elements of an array object, if this is one.
    pub fn array_elements(&self) -> Option<Vec<Value>> {
        match &self.data.borrow().kind {
            ObjectKind::Array { elements, .. } => Some(elements.clone()),
            _ => None,
        }
    }

    /// The same snapshot as [`Self::array_elements`], with a fallible reservation.
    ///
    /// `elements.clone()` reserves the whole length with a raw `Vec::with_capacity`, so a
    /// builtin that snapshots a script-sized array would abort rather than let the caller
    /// turn the refusal into `InternalError: out of memory`. The public method keeps its
    /// total signature for direct callers.
    pub(crate) fn try_array_elements(
        &self,
    ) -> Result<Option<Vec<Value>>, std::collections::TryReserveError> {
        let data = self.data.borrow();
        let ObjectKind::Array { elements, .. } = &data.kind else {
            return Ok(None);
        };
        let mut out = Vec::new();
        out.try_reserve_exact(elements.len())?;
        out.extend(elements.iter().cloned());
        Ok(Some(out))
    }

    /// Every own key with its descriptor, array indices included.
    ///
    /// [`JsObject::own_property_keys`] answers the same question without the
    /// descriptors; a proxy invariant needs both at once, because it has to check the
    /// *value* of a key it is told about and the presence of a key it is not.
    pub fn property_entries(&self) -> Vec<(PropertyKey, Property)> {
        let data = self.data.borrow();
        let mut out: Vec<(PropertyKey, Property)> = data.props.to_vec();
        // P5 S2: indices at or above the dense limit live in the overflow map; present them
        // as ordinary data-property entries, skipping any index the legacy `props` table
        // already shadows. Only `props` is scanned for the shadow — the `out` vector this
        // loop appends to is not: scanning it made an array with N overflow entries O(N²),
        // which `Object.keys` on such an array promptly was.
        //
        // The shadow test is one pass over `props` into a set, not one `props` scan per
        // element: an array with N elements and M string properties was O(N·M) here, and
        // `Object.keys` on a big array reads this list.
        let shadowed: std::collections::HashSet<u32> = data
            .props
            .iter()
            .filter_map(|(key, _)| key.as_str().and_then(array_index))
            .collect();
        for (index, property) in &data.overflow {
            if !shadowed.contains(index) {
                out.push((PropertyKey::from(index.to_string()), property.clone()));
            }
        }
        // An array's elements live in their own vector rather than the property table, so
        // they have to be synthesized — with the attributes an ordinary element has. Same
        // rule: the only entries that can shadow a dense index are the ones in `props`.
        if let ObjectKind::Array { elements, .. } = &data.kind {
            for (index, element) in elements.iter().enumerate() {
                if matches!(element, Value::Hole) {
                    continue;
                }
                if !shadowed.contains(&(index as u32)) {
                    out.push((
                        PropertyKey::from(index.to_string()),
                        Property::data(element.clone()),
                    ));
                }
            }
        }
        // `length` is own on an array without being in the property table either. It is
        // writable, non-enumerable and — the part proxy invariants care about —
        // non-configurable, so leaving it out let a handler hide or redefine it.
        if matches!(data.kind, ObjectKind::Array { .. })
            && let Some(length) = self.array_length()
        {
            let key = PropertyKey::from("length");
            if !out.iter().any(|(existing, _)| *existing == key) {
                out.push((
                    key,
                    Property {
                        value: Some(length_value(length)),
                        writable: self.length_writable(),
                        enumerable: false,
                        configurable: false,
                        getter: None,
                        setter: None,
                        descriptor_fields: None,
                    },
                ));
            }
        }
        out
    }

    /// Whether this object has array elements at all.
    pub fn is_array(&self) -> bool {
        match &self.data.borrow().kind {
            ObjectKind::Array { .. } => true,
            // `Array.isArray` is specified to see *through* a proxy: it forwards
            // `[[Get]]`/prototype checks to the target, and the answer for a proxy of an
            // array is yes.
            ObjectKind::Proxy(state) => state
                .borrow()
                .target
                .as_ref()
                .is_some_and(|target| target.is_array()),
            _ => false,
        }
    }

    /// `length` for an array, reading it out of the element vector.
    /// The compiled pattern, when this object is a `RegExp`.
    pub fn regexp(&self) -> Option<crate::builtins::regexp::RegExpData> {
        match &self.data.borrow().kind {
            ObjectKind::RegExp(data) => Some(data.clone()),
            _ => None,
        }
    }

    /// The held resources, when this object is a `DisposableStack`.
    pub fn disposable_stack(&self) -> Option<crate::builtins::disposable::StackState> {
        match &self.data.borrow().kind {
            ObjectKind::DisposableStack(state) => Some(state.clone()),
            _ => None,
        }
    }

    /// Make this object a `DisposableStack` holding `state`.
    pub fn set_disposable_stack(&self, state: crate::builtins::disposable::StackState) {
        self.data.borrow_mut().kind = ObjectKind::DisposableStack(state);
    }

    /// Make this object a `RegExp` carrying `data`.
    pub fn set_regexp(&self, data: crate::builtins::regexp::RegExpData) {
        self.data.borrow_mut().kind = ObjectKind::RegExp(data);
    }

    /// Whether this object is a `RegExp`.
    pub fn is_regexp(&self) -> bool {
        matches!(self.data.borrow().kind, ObjectKind::RegExp(_))
    }

    /// An array's element count, when this object is an array.
    pub fn array_length(&self) -> Option<usize> {
        match &self.data.borrow().kind {
            ObjectKind::Array { length, .. } => Some(*length),
            _ => None,
        }
    }

    /// How many elements are actually allocated, which is at most the length.
    ///
    /// Distinct from [`Self::array_length`] on purpose: `new Array(5)` has a length of 5
    /// and nothing allocated, and the difference is what tells a store that fills a hole
    /// (it has to grow the vector) from one that overwrites an existing element.
    pub fn array_allocated(&self) -> usize {
        match &self.data.borrow().kind {
            ObjectKind::Array { elements, .. } => elements.len(),
            _ => 0,
        }
    }

    /// Read one array element.
    pub fn array_get(&self, index: usize) -> Option<Value> {
        match &self.data.borrow().kind {
            ObjectKind::Array { elements, .. } => elements.get(index).cloned(),
            _ => None,
        }
    }

    /// Append to an array and return the new length.
    ///
    /// This is the public API as it has always been. Engine callers that can report an
    /// allocation failure use [`Self::try_array_push`]; the wrapper preserves the
    /// historical abort-on-OOM behaviour for outside callers.
    pub fn array_push(&self, heap: &js_gc::Heap, value: Value) -> usize {
        abort_on_array_alloc_failure(self.try_array_push(heap, value))
    }

    /// Fallible counterpart of [`Self::array_push`].
    pub(crate) fn try_array_push(
        &self,
        heap: &js_gc::Heap,
        value: Value,
    ) -> Result<usize, ArrayAllocError> {
        let mut data = self.data.borrow_mut();
        match &mut data.kind {
            ObjectKind::Array { elements, length } => {
                let before = elements.capacity();
                if elements.len() == elements.capacity() {
                    elements
                        .try_reserve(1)
                        .map_err(|_| ArrayAllocError::OutOfMemory)?;
                }
                elements.push(value);
                *length = elements.len();
                charge_capacity::<Value>(heap, before, elements.capacity());
                Ok(*length)
            }
            _ => Ok(0),
        }
    }

    /// Store into an array, and return whether the write happened.
    ///
    /// The gap an out-of-range store leaves behind is filled with [`Value::Hole`], not
    /// `undefined`: `a = [1]; a[3] = 4` has holes at 1 and 2, which `forEach` skips
    /// and the debug printer reports. A store *of* `undefined` is a real element.
    pub fn array_set(&self, heap: &js_gc::Heap, index: usize, value: Value) -> bool {
        abort_on_array_alloc_failure(self.try_array_set(heap, index, value))
    }

    /// Fallible counterpart of [`Self::array_set`].
    ///
    /// The vector is grown with `try_reserve` before any `resize`/length update, so an
    /// `Err` leaves the array as it was. A sparse index past
    /// [`ARRAY_ELEMENT_LIMIT`] still returns `Ok(false)` for the caller to take the
    /// ordinary-property path.
    pub(crate) fn try_array_set(
        &self,
        heap: &js_gc::Heap,
        index: usize,
        value: Value,
    ) -> Result<bool, ArrayAllocError> {
        let mut data = self.data.borrow_mut();
        let synced = {
            let ObjectData {
                kind,
                props,
                element_descriptors,
                ..
            } = &mut *data;
            let ObjectKind::Array { elements, length } = kind else {
                return Ok(false);
            };
            let before = elements.capacity();
            // Growing has to fill the gap, and filling it means the vector really does
            // hold `index + 1` slots — a store at `2^32-2` is 68 GB whatever the length
            // field says, which is why the reference's allocation fails there. Refuse
            // instead of aborting the process, and let the caller take the sparse path
            // (an ordinary property plus a longer `length`).
            //
            // The bound is checked for *both* branches. It used to be checked only when
            // the index was past `length`, on the reasoning that an index inside the
            // length is at most `length` — true, and useless once `length` is 2^32-1:
            // `a.length` can be set to 4 billion without allocating anything, so the
            // very next store inside it asked for a 68 GB vector. That took eight
            // seconds and tens of gigabytes to discover.
            if index >= ARRAY_ELEMENT_LIMIT {
                return Ok(false);
            }
            if index >= *length {
                try_resize_elements(elements, index + 1)?;
                *length = elements.len();
            } else if index >= elements.len() {
                // Inside the logical length but past the dense prefix: a hole that is
                // being filled, so the vector has to catch up first.
                try_resize_elements(elements, index + 1)?;
            }
            let stored = value.clone();
            elements[index] = value;
            charge_capacity::<Value>(heap, before, elements.capacity());
            // A `defineProperty` that gave this index an attribute of its own left the
            // *table* holding the value and blanked the slot to a hole; the table entry
            // then shadows the vector on every read. Writing only the vector made the two
            // disagree — `a[0] = 99` read back 99 while
            // `getOwnPropertyDescriptor(a, "0").value` still said 10. Only a writable data
            // entry needs the copy: an accessor is not a slot at all (and never reaches
            // here), and a non-writable one has already been refused by the caller.
            //
            // The `Hole` case is excluded on purpose: it is how
            // `[[DefineOwnProperty]]` blanks a slot after moving an index into the table,
            // and copying that into the descriptor would make the element read as `Hole`.
            *element_descriptors
                && !matches!(stored, Value::Hole)
                && sync_element_property(props, index, stored)
        };
        if synced {
            // The value changed in the table, so anything that remembered "the data
            // property at slot N of this object" has to revalidate. `bump_props` is the
            // invalidation every other table mutation uses.
            data.bump_props();
        }
        Ok(true)
    }

    /// Store an element, honouring its attributes, reporting whether it happened.
    ///
    /// Array methods that write back (`sort`, `reverse`, `splice`, …) use this rather
    /// than [`Self::array_set`]: the spec has them go through `[[Set]]`, so a frozen
    /// element makes them throw instead of being quietly overwritten.
    pub fn array_store(&self, heap: &js_gc::Heap, index: usize, value: Value) -> bool {
        abort_on_array_alloc_failure(self.try_array_store(heap, index, value))
    }

    /// Fallible counterpart of [`Self::array_store`].
    pub(crate) fn try_array_store(
        &self,
        heap: &js_gc::Heap,
        index: usize,
        value: Value,
    ) -> Result<bool, ArrayAllocError> {
        // The ordinary array — nothing in it has ever been given an attribute of its own —
        // has no table entry that a slot write could shadow, so the vector is the answer.
        if !self.has_element_descriptors() {
            return if self.elements_writable() {
                self.try_array_set(heap, index, value)
            } else {
                Ok(false)
            };
        }
        // Otherwise this index may be an accessor (which is not a slot at all) or
        // read-only. `false` sends the caller down the slow path, which is the only one
        // that can call a setter or raise the strict-mode `TypeError`.
        if let Some(property) = self.element_attributes(index as u32)
            && (property.is_accessor() || !property.writable)
        {
            return Ok(false);
        }
        if self.elements_writable() {
            self.try_array_set(heap, index, value)
        } else {
            Ok(false)
        }
    }

    /// Store `value` as a plain element without creating holes, used by `push`.
    pub fn array_push_hole(&self, heap: &js_gc::Heap) -> bool {
        abort_on_array_alloc_failure(self.try_array_push_hole(heap))
    }

    /// Fallible counterpart of [`Self::array_push_hole`].
    pub(crate) fn try_array_push_hole(&self, heap: &js_gc::Heap) -> Result<bool, ArrayAllocError> {
        let mut data = self.data.borrow_mut();
        match &mut data.kind {
            ObjectKind::Array { elements, length } => {
                let before = elements.capacity();
                if elements.len() == elements.capacity() {
                    elements
                        .try_reserve(1)
                        .map_err(|_| ArrayAllocError::OutOfMemory)?;
                }
                elements.push(Value::Hole);
                *length = elements.len();
                charge_capacity::<Value>(heap, before, elements.capacity());
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Set the length of an array, truncating or extending with holes.
    ///
    /// `a.length = 5` on a two-element array leaves three holes, so the fill value is
    /// [`Value::Hole`] rather than `undefined`.
    /// Growing only records the new length: the extra slots are holes, and a hole needs
    /// no storage. That is what makes `a = []; a.length = 4294967295` an O(1) operation
    /// instead of a 62 GB allocation.
    pub fn array_set_length(&self, heap: &js_gc::Heap, new_length: usize) -> bool {
        let mut data = self.data.borrow_mut();
        let (is_array, dropped) = {
            let ObjectData {
                kind,
                props,
                overflow,
                ..
            } = &mut *data;
            match kind {
                ObjectKind::Array { elements, length } => {
                    let before = elements.capacity();
                    let mut dropped = false;
                    if new_length < *length {
                        // Shrinking really does drop the trailing elements.
                        elements.truncate(new_length);
                        // …and the sparse ones, which live in the property table: §10.4.2.4
                        // deletes *every* index at or above the new length, not only the dense
                        // prefix. An index past the dense limit is an ordinary property (see
                        // [`Self::array_set`]), so without this `x[4294967294] = 1; x.length = 2`
                        // left the value readable — `S15.4.5.2_A3_T4` is that case.
                        dropped = drop_sparse_indices(props, new_length);
                        // The indices that moved out of the property table into the overflow
                        // map (P5 S2) are dropped the same way, in one split, and their heap
                        // charge goes back with them.
                        let removed = drop_overflow_above(heap, overflow, new_length);
                        dropped |= removed;
                    }
                    *length = new_length;
                    charge_capacity::<Value>(heap, before, elements.capacity());
                    (true, dropped)
                }
                _ => (false, false),
            }
        };
        if dropped {
            data.drop_prop_index();
            data.bump_props();
        }
        is_array
    }

    /// Truncate an array to `length` elements without extending it.
    ///
    /// This is what `arr.length = n` does for `n` smaller than the current length;
    /// it is separate from [`Self::array_set_length`] because growing an array by
    /// assignment produces holes, which are indistinguishable from `undefined`
    /// here.
    pub fn array_truncate(&self, heap: &js_gc::Heap, new_length: usize) -> bool {
        let mut data = self.data.borrow_mut();
        let (is_array, dropped) = {
            let ObjectData {
                kind,
                props,
                overflow,
                ..
            } = &mut *data;
            match kind {
                ObjectKind::Array { elements, length } => {
                    let before = elements.capacity();
                    let mut dropped = false;
                    if new_length < elements.len() {
                        elements.truncate(new_length);
                    }
                    if new_length < *length {
                        *length = new_length;
                        dropped = drop_sparse_indices(props, new_length);
                        let removed = drop_overflow_above(heap, overflow, new_length);
                        dropped |= removed;
                    }
                    charge_capacity::<Value>(heap, before, elements.capacity());
                    (true, dropped)
                }
                _ => (false, false),
            }
        };
        if dropped {
            data.drop_prop_index();
            data.bump_props();
        }
        is_array
    }

    /// The own data property `key`, if there is one.
    pub fn own_property_key(&self, key: &PropertyKey) -> Option<Property> {
        let data = self.data.borrow();
        if let Some(slot) = data.prop_slot_ref(key) {
            return Some(data.props[slot].1.clone());
        }
        let index = overflow_index(key)?;
        data.overflow.get(&index).cloned()
    }

    /// The reference cell behind a mapped `arguments` index, if there is one.
    ///
    /// `None` for every other object, and for an index that is not mapped (a strict
    /// `arguments`, or an index past the parameter list).
    pub fn mapped_argument_cell(&self, index: usize) -> Option<Gc<crate::value::Cell>> {
        self.data
            .borrow()
            .mapped_arguments
            .as_ref()
            .and_then(|mapped| mapped.get(index).cloned().flatten())
    }

    /// Whether this object is a module namespace exotic object (§10.4.6).
    pub fn module_namespace_marker(&self) -> bool {
        self.data.borrow().module_namespace
    }

    /// Mark this object as a module namespace. Called once, by the only constructor that
    /// makes one (`Interp::module_namespace`).
    pub fn set_module_namespace(&self) {
        self.data.borrow_mut().module_namespace = true;
    }

    /// Attach the module a deferred namespace stands for, making reads evaluate it.
    pub fn set_deferred_namespace_module(&self, module: Gc<crate::module::ModuleRecord>) {
        let mut data = self.data.borrow_mut();
        data.module_namespace = true;
        data.deferred_namespace_module = Some(module);
    }

    /// The module a deferred namespace stands for; `None` for every other object.
    pub fn deferred_namespace_module(&self) -> Option<Gc<crate::module::ModuleRecord>> {
        self.data.borrow().deferred_namespace_module.clone()
    }

    /// Stop treating `index` as a mapped `arguments` index, leaving the value it had.
    ///
    /// §10.4.4.2 drops the parameter alias once the property stops being a writable
    /// data property; the index then holds whatever was last mapped into it.
    pub fn drop_mapped_argument(&self, index: usize) {
        if let Some(mapped) = self.data.borrow_mut().mapped_arguments.as_mut()
            && let Some(slot) = mapped.get_mut(index)
        {
            *slot = None;
        }
    }

    /// Record the mapped cells of a sloppy-mode `arguments` object.
    pub fn set_mapped_arguments(&self, mapped: Vec<Option<Gc<crate::value::Cell>>>) {
        self.data.borrow_mut().mapped_arguments = Some(mapped);
    }

    /// The address of this object, for an inline cache's hash.
    ///
    /// Only ever hashed, never dereferenced — and a hash collision is caught by the
    /// re-validation, never trusted. Compare a cached handle instead when identity matters.
    pub fn address(&self) -> usize {
        self as *const JsObject as usize
    }

    /// The data property at `index`, if the table still has `key` there as a plain value.
    ///
    /// This is the read half of an inline cache: the caller remembers *where* a property was
    /// found, and this re-checks the two things that could have changed — the entry moving
    /// (the table is a `Vec`, so a delete shifts it) and the property becoming an accessor.
    /// Re-checking is what makes the cache safe without shape/hidden-class machinery: there
    /// is no pointer arithmetic on a remembered index, only a bounds-checked lookup followed
    /// by an equality test.
    ///
    /// Deliberately **not** checking the table's length: a caller that needs "and nothing was
    /// added that could shadow this" (a prototype hit) checks that per level itself, and an
    /// own hit does not need it — the entry it names cannot be disturbed by a property
    /// somewhere else in the table.
    pub fn cached_data_property(&self, index: usize, key: &PropertyKey) -> Option<Value> {
        let data = self.data.borrow();
        let (existing, property) = data.props.get(index)?;
        if existing != key || property.is_accessor() {
            return None;
        }
        property.value.clone()
    }

    /// The own data property at `index`, if the key there is still `name`.
    ///
    /// The global-variable cache's validation. The caller passes the name it is looking
    /// for and this compares it against *the table's* entry — catching both the property
    /// being replaced by an accessor and the entry moving when a delete shifted the `Vec`.
    ///
    /// It takes a `&str` rather than a `PropertyKey` on purpose: building a key allocates,
    /// and a cache that allocates on every hit is not a cache.
    pub fn data_property_at(&self, index: usize, name: &str) -> Option<Value> {
        let data = self.data.borrow();
        let (existing, property) = data.props.get(index)?;
        if existing.as_str() != Some(name) || property.is_accessor() {
            return None;
        }
        property.value.clone()
    }

    /// Store `value` at the own data property `index`, if the table still has `name`
    /// there as a writable data property.
    ///
    /// The write half of [`Self::data_property_at`], and it exists for the same reason the
    /// read half does: assigning to a global `var` went through `set_property_with`, which
    /// converts the name to a `PropertyKey` (two allocations) and then linearly scans the
    /// global object's table — which holds every builtin. A loop body like `s += 1` paid
    /// that on every iteration: measured with a counter, a 5-million-iteration loop
    /// assigning to a global made 20,000,036 `own_property_key` calls where the same loop
    /// over a local made 32.
    ///
    /// Re-validation is the same pair the read half checks — the entry has not moved and
    /// is still a data property — plus `writable`, because a store has one more way to
    /// fail than a load.
    pub fn write_data_at(&self, index: usize, name: &str, value: Value) -> bool {
        let mut data = self.data.borrow_mut();
        let Some((existing, property)) = data.props.get_mut(index) else {
            return false;
        };
        if existing.as_str() != Some(name) || property.is_accessor() || !property.writable {
            return false;
        }
        property.value = Some(value);
        true
    }

    /// The number of own properties, for an inline cache's invalidation guard.
    ///
    /// A prototype-hit cache records this for every link of the chain it walked: adding or
    /// deleting *any* property moves it, which is what makes a stale entry a miss rather
    /// than a wrong answer.
    pub fn props_len(&self) -> usize {
        let data = self.data.borrow();
        // P5 S2: the overflow map holds own properties too, and the inline cache uses
        // this as its "nothing was added that could shadow" guard — an overflow insert
        // that left the count unchanged would leave a cached inherited hit stale.
        data.props.len() + data.overflow.len()
    }

    /// A counter that changes on every mutation of `props` or the overflow map.
    ///
    /// `for…in` snapshots a slot per key and re-checks the key at the moment it reaches
    /// it; the epoch is what makes that O(1) check safe without shape machinery — if the
    /// epoch is unchanged, no key was added, removed, re-slotted or re-attributed since
    /// the snapshot, so the slot still answers for the key. Any change (including a
    /// prototype gaining a shadowing property) makes the caller fall back to a full
    /// lookup rather than trust a stale slot.
    pub(crate) fn table_epoch(&self) -> u32 {
        self.data.borrow().props_epoch.get()
    }

    /// The property table's allocated slot count.
    ///
    /// The memory report wants capacity rather than length: the difference is memory the
    /// object is holding and nobody can see from `Object.keys`.
    pub fn props_capacity(&self) -> usize {
        self.data.borrow().props.capacity()
    }

    /// Modelled bytes the property-table index holds, for the `-d` report.
    ///
    /// Like the table itself these bytes are not part of the heap's payload accounting
    /// (nothing charges them on growth, so reporting them there would subtract them twice
    /// at free time); the report adds them back beside the table's own slots.
    pub(crate) fn prop_index_bytes(&self) -> usize {
        self.data
            .borrow()
            .prop_index
            .as_ref()
            .map_or(0, |index| index.modeled_bytes())
    }

    /// Run `f` on this object's kind.
    ///
    /// A closure rather than `&ObjectKind`, for the same reason
    /// [`JsString::wtf8`](crate::value::JsString::wtf8) hands out a reference tied to
    /// `&self`: the kind lives behind a `RefCell`, so a borrow cannot outlive this call.
    /// Everything that needs to *inspect* rather than mutate goes through here.
    pub fn with_kind<R>(&self, f: impl FnOnce(&ObjectKind) -> R) -> R {
        f(&self.data.borrow().kind)
    }

    /// The index of the own **data** property `name`, for filling a cache.
    ///
    /// An accessor answers `None` — it must never be cached, because running its getter
    /// is the whole point of not caching it.
    pub fn own_data_index(&self, name: &str) -> Option<usize> {
        let data = self.data.borrow();
        // Scanning rather than going through the key index: the index is keyed by `Wtf8`,
        // and a `&str` lookup would have to build one (an `Rc` allocation) per call. This
        // is the cache-*filling* path, not a hot read.
        let index = data
            .props
            .iter()
            .position(|(existing, _)| existing.as_str() == Some(name))?;
        let (_, property) = &data.props[index];
        if property.is_accessor() || property.value.is_none() {
            return None;
        }
        Some(index)
    }

    /// Where `key` sits in this object's own property table, for caching.
    pub fn own_property_index(&self, key: &PropertyKey) -> Option<(usize, Value)> {
        let data = self.data.borrow();
        let index = data.prop_slot_ref(key)?;
        let (_, property) = &data.props[index];
        if property.is_accessor() {
            return None;
        }
        Some((index, property.value.clone()?))
    }

    /// The own data property `name`, if there is one.
    pub fn own_property(&self, name: &str) -> Option<Property> {
        self.own_property_key(&PropertyKey::from(name))
    }

    /// Whether the object has an own property `key`.
    pub fn has_own_key(&self, key: &PropertyKey) -> bool {
        let data = self.data.borrow();
        if data.prop_slot_ref(key).is_some() {
            return true;
        }
        overflow_index(key).is_some_and(|index| data.overflow.contains_key(&index))
    }

    /// Whether the object has an own property `name`.
    pub fn has_own(&self, name: &str) -> bool {
        self.has_own_key(&PropertyKey::from(name))
    }

    /// Define or replace an own property, keeping the original position when the
    /// key already exists.
    /// `CreateDataPropertyOrThrow`'s inner step, answering `false` where the definition is
    /// not allowed instead of applying it anyway.
    ///
    /// Only one case can fail: an own property that is non-configurable cannot be turned
    /// into a fully-writable, fully-configurable one, and cannot change between data and
    /// accessor. `define_key` skipped the check entirely, so
    /// `class C { static ["prototype"]() {} }` quietly replaced the constructor's
    /// non-writable `prototype` where §15.7.14's `DefineMethod` throws
    /// (`static-method-non-configurable-err` and its three siblings).
    pub fn create_data_property_key(&self, key: &PropertyKey, property: Property) -> bool {
        abort_on_prop_alloc_failure(self.try_create_data_property_key_inner(None, key, property))
    }

    /// The fallible form of [`Self::create_data_property_key`].
    pub(crate) fn try_create_data_property_key(
        &self,
        heap: &js_gc::Heap,
        key: &PropertyKey,
        property: Property,
    ) -> Result<bool, std::collections::TryReserveError> {
        self.try_create_data_property_key_inner(Some(heap), key, property)
    }

    fn try_create_data_property_key_inner(
        &self,
        heap: Option<&js_gc::Heap>,
        key: &PropertyKey,
        property: Property,
    ) -> Result<bool, std::collections::TryReserveError> {
        if let Some(existing) = self.own_property_key(key)
            && !existing.configurable
            && (existing.is_accessor() || !existing.writable)
        {
            return Ok(false);
        }
        self.try_define_key_inner(heap, key, property)?;
        Ok(true)
    }

    /// `CreateDataProperty` for the case that dominates object-literal evaluation: an
    /// extensible ordinary object that does not have `key` yet.
    ///
    /// Answers `false` — with nothing touched — for every other shape, and the caller then
    /// takes the general `[[DefineOwnProperty]]` path. One `RefCell` borrow does all three
    /// questions (`is this a plain insert?`, `is the key absent?`, `push it`) because the
    /// three separate calls cost three borrow/unborrow pairs per literal field, which is
    /// measurable at a million literals.
    pub fn try_create_data_key(&self, key: &PropertyKey, value: Value) -> bool {
        abort_on_prop_alloc_failure(self.try_create_data_key_fallible(key, value))
    }

    /// The fallible form of [`Self::try_create_data_key`]: the same fast path, but a
    /// property-table growth the allocator refuses is reported instead of aborting.
    pub(crate) fn try_create_data_key_fallible(
        &self,
        key: &PropertyKey,
        value: Value,
    ) -> Result<bool, std::collections::TryReserveError> {
        let mut data = self.data.borrow_mut();
        if !data.extensible || !matches!(data.kind, ObjectKind::Ordinary) {
            return Ok(false);
        }
        if data.prop_slot(key).is_some() {
            return Ok(false);
        }
        data.push_prop(key.clone(), Property::data(value))?;
        data.bump_props();
        Ok(true)
    }

    /// Define or replace an own property under an arbitrary key — `[[DefineOwnProperty]]`
    /// with no validation. Use [`Self::create_data_property_key`] where the spec asks for
    /// `CreateDataProperty` and can fail.
    pub fn define_key(&self, key: &PropertyKey, property: Property) {
        abort_on_prop_alloc_failure(self.try_define_key_inner(None, key, property));
    }

    /// The fallible form of [`Self::define_key`], for engine call sites that have to turn
    /// an allocator refusal into a catchable `InternalError`.
    pub(crate) fn try_define_key(
        &self,
        heap: &js_gc::Heap,
        key: &PropertyKey,
        property: Property,
    ) -> Result<(), std::collections::TryReserveError> {
        self.try_define_key_inner(Some(heap), key, property)
    }

    fn try_define_key_inner(
        &self,
        heap: Option<&js_gc::Heap>,
        key: &PropertyKey,
        property: Property,
    ) -> Result<(), std::collections::TryReserveError> {
        let mut data = self.data.borrow_mut();
        // P5 S2: on an array, an index at or above `ARRAY_ELEMENT_LIMIT` goes into the
        // ordered overflow map instead of the linearly scanned `props`. Replacing an
        // existing key keeps its slot, as before. Non-arrays keep every key in `props`.
        //
        // Only a call site that holds the heap may create an overflow entry: every entry
        // is charged to the heap, and the total entry points (`define_key`,
        // `create_data_property_key`) have no heap, so they keep such a key in `props`
        // exactly as before S2. An uncharged entry would be subtracted at free time
        // without ever having been added.
        if matches!(data.kind, ObjectKind::Array { .. })
            && let Some(heap) = heap
            && let Some(index) = overflow_index(key)
        {
            if let Some(position) = data.prop_slot(key) {
                data.props[position].1 = property;
                data.bump_props();
                return Ok(());
            }
            if let Some(slot) = data.overflow.get_mut(&index) {
                *slot = property;
            } else {
                data.overflow.insert(index, property);
                heap.adjust_payload(OVERFLOW_ENTRY_BYTES as isize);
            }
            data.bump_props();
            return Ok(());
        }
        // Replacing the value cannot change the *answer* (the key is the same), but
        // bumping anyway keeps one rule instead of two: every table mutation bumps.
        if let Some(position) = data.prop_slot(key) {
            data.props[position].1 = property;
            data.bump_props();
            return Ok(());
        }
        data.push_prop(key.clone(), property)?;
        data.bump_props();
        Ok(())
    }

    /// Define or replace an own property under a string key.
    pub fn define(&self, name: &str, property: Property) {
        self.define_key(&PropertyKey::from(name), property);
    }

    /// Define an own data property, with the default attributes.
    ///
    /// This *creates*: on an existing property it overwrites the attributes too, so
    /// it is the wrong call for a plain assignment. Use [`Self::write_value`] for that.
    pub fn define_data(&self, name: &str, value: Value) {
        self.define(name, Property::data(value));
    }

    /// Define an own data property under `key`.
    pub fn define_data_key(&self, key: &PropertyKey, value: Value) {
        self.define_key(key, Property::data(value));
    }

    /// The fallible form of [`Self::define_data_key`].
    pub(crate) fn try_define_data_key(
        &self,
        heap: &js_gc::Heap,
        key: &PropertyKey,
        value: Value,
    ) -> Result<(), std::collections::TryReserveError> {
        self.try_define_key(heap, key, Property::data(value))
    }

    /// Store a value into an existing own data property, keeping its attributes.
    ///
    /// Returns `false` when the property is absent, is an accessor, or is not
    /// writable. An assignment has to go through this rather than
    /// [`Self::define_data`], because redefining is how a non-configurable global
    /// silently became configurable again and started answering `delete` with `true`.
    pub fn write_value(&self, name: &str, value: Value) -> bool {
        self.write_value_key(&PropertyKey::from(name), value)
    }

    /// Store a value into an existing own data property under `key`.
    pub fn write_value_key(&self, key: &PropertyKey, value: Value) -> bool {
        let mut data = self.data.borrow_mut();
        if let Some(slot) = data.prop_slot(key) {
            let property = &mut data.props[slot].1;
            if property.is_accessor() || !property.writable {
                return false;
            }
            property.value = Some(value);
            return true;
        }
        let Some(index) = overflow_index(key) else {
            return false;
        };
        let Some(property) = data.overflow.get_mut(&index) else {
            return false;
        };
        if property.is_accessor() || !property.writable {
            return false;
        }
        property.value = Some(value);
        true
    }

    /// Delete an own property, reporting whether it was there and removable.
    pub fn delete(&self, name: &str) -> bool {
        self.delete_key(&PropertyKey::from(name))
    }

    /// Delete an own property under `key`.
    pub fn delete_key(&self, key: &PropertyKey) -> bool {
        self.delete_key_inner(None, key)
    }

    fn delete_key_inner(&self, heap: Option<&js_gc::Heap>, key: &PropertyKey) -> bool {
        let mut data = self.data.borrow_mut();
        match data.prop_slot(key) {
            Some(index) => {
                if data.props[index].1.configurable {
                    data.props.remove(index);
                    data.prop_index_after_removal(index);
                    data.bump_props();
                    true
                } else {
                    false
                }
            }
            None => {
                let Some(index) = overflow_index(key) else {
                    return true;
                };
                let Some(property) = data.overflow.get(&index) else {
                    return true;
                };
                if !property.configurable {
                    return false;
                }
                data.overflow.remove(&index);
                if let Some(heap) = heap {
                    heap.adjust_payload(-(OVERFLOW_ENTRY_BYTES as isize));
                }
                data.bump_props();
                true
            }
        }
    }

    /// Delete an own property, charging the heap back when it was an overflow entry.
    ///
    /// The engine's `[[Delete]]` uses this. The public [`Self::delete_key`] has no heap:
    /// it still removes an overflow entry (so script-visible semantics agree either way)
    /// but cannot give the charge back, which is why every engine path goes through here.
    pub(crate) fn delete_key_accounted(&self, heap: &js_gc::Heap, key: &PropertyKey) -> bool {
        self.delete_key_inner(Some(heap), key)
    }

    /// Bytes the overflow map holds, by the same modelled slot size charged to the heap.
    pub(crate) fn overflow_bytes(&self) -> usize {
        self.data.borrow().overflow.len() * OVERFLOW_ENTRY_BYTES
    }

    /// Whether new properties may be added.
    pub fn is_extensible(&self) -> bool {
        self.data.borrow().extensible
    }

    /// Make the object non-extensible.
    pub fn set_extensible(&self, extensible: bool) {
        self.data.borrow_mut().extensible = extensible;
    }

    /// Whether array elements may be replaced.
    pub fn elements_writable(&self) -> bool {
        self.data.borrow().elements_writable
    }

    /// Whether any element of this array has a descriptor of its own.
    ///
    /// Until something has, [`JsObject::array_store`] may write the element vector
    /// directly; after, every store has to consult the property table for that index.
    pub fn has_element_descriptors(&self) -> bool {
        self.data.borrow().element_descriptors
    }

    /// Record that an element now has a descriptor of its own.
    pub fn note_element_descriptor(&self) {
        self.data.borrow_mut().element_descriptors = true;
    }

    /// Whether an array's `length` may be changed.
    pub fn length_writable(&self) -> bool {
        self.data.borrow().length_writable
    }

    /// Record whether `length` may be changed.
    pub fn set_length_writable(&self, writable: bool) {
        self.data.borrow_mut().length_writable = writable;
    }

    /// Make array elements read-only, as `Object.freeze` does.
    pub fn set_elements_writable(&self, writable: bool) {
        self.data.borrow_mut().elements_writable = writable;
    }

    /// Whether array elements may be deleted — `Object.seal` clears this, `Object.freeze`
    /// clears it too.
    ///
    /// `pub(crate)`: see [`ObjectData::elements_configurable`].
    pub(crate) fn elements_configurable(&self) -> bool {
        self.data.borrow().elements_configurable
    }

    /// Record whether array elements may be deleted.
    pub(crate) fn set_elements_configurable(&self, configurable: bool) {
        self.data.borrow_mut().elements_configurable = configurable;
    }

    /// The attributes recorded for an array index, if `defineProperty` set any.
    pub fn element_attributes(&self, index: u32) -> Option<Property> {
        self.own_property(&index.to_string())
    }

    /// Whether `delete` at `index` would be rejected.
    ///
    /// Separate from [`JsObject::element_is_locked`]: a store needs the element to be
    /// non-writable, but a *delete* — which is what truncating an array does — only needs
    /// it to be non-configurable. `Object.defineProperty(a, "3", {configurable: false})`
    /// leaves `a[3]` writable and yet undeletable, so `a.length = 2` must fail.
    pub fn element_is_undeletable(&self, index: u32) -> bool {
        // A hole is not an own property at all, so deleting it always succeeds — even on a
        // sealed array, where every *existing* element is non-configurable. Treating the
        // flag as "every index is undeletable" made `Object.seal(new Array(3))` refuse
        // `delete a[1]` and refuse `a.length = 2`.
        if !self.element_is_present(index) {
            return false;
        }
        if !self.elements_configurable() {
            return true;
        }
        self.element_attributes(index)
            .is_some_and(|property| !property.configurable)
    }

    /// Whether own element `index` exists. A hole is not an own property, in the vector or
    /// in the table.
    fn element_is_present(&self, index: u32) -> bool {
        if self.has_own_key(&PropertyKey::from(index.to_string())) {
            return true;
        }
        matches!(self.array_get(index as usize), Some(value) if !matches!(value, Value::Hole))
    }

    /// The highest own element in `from..below`, if there is one.
    ///
    /// This is what a shrinking `length` collides with on a sealed or frozen array: every
    /// existing element is non-configurable, but a hole is nothing to delete. The vector
    /// holds the dense prefix and its trailing holes are skipped, so the scan is bounded by
    /// the *stored* slots rather than by `length` — which for a sparse array stays small.
    fn last_present_at_or_above(&self, from: usize, below: usize) -> Option<usize> {
        let top = below.min(self.array_allocated());
        if top > from {
            for index in (from..top).rev() {
                if matches!(self.array_get(index), Some(value) if !matches!(value, Value::Hole)) {
                    return Some(index);
                }
            }
        }
        let data = self.data.borrow();
        let prop_max = data
            .props
            .iter()
            .filter_map(|(key, _)| {
                let index = key.as_str().and_then(array_index)? as usize;
                (index >= from && index < below).then_some(index)
            })
            .max();
        // P5 S2: an index at or above `ARRAY_ELEMENT_LIMIT` lives in the overflow map
        // rather than in `props`; the map is ordered, so the answer in range is its last
        // entry below `below` (O(log n)).
        let lower = u32::try_from(from).unwrap_or(u32::MAX);
        let overflow_max = data.overflow.range(lower..).rev().find_map(|(index, _)| {
            let index = *index as usize;
            (index < below).then_some(index)
        });
        prop_max.max(overflow_max)
    }

    /// The lowest index at or above `from` whose element cannot be deleted.
    ///
    /// Callers use this to refuse a shrinking `length` (§10.4.2.4 deletes every index at or
    /// above the new length, and a non-configurable one makes that impossible). Scanning
    /// `from..length` instead is what a *sparse* array turns into an hour-long loop: after
    /// `x[2**32 - 2] = 1`, `x.length = 2` would ask `element_is_undeletable` four billion
    /// times. Only two things can be undeletable — a frozen object (every element) and an
    /// index with a recorded descriptor (a handful) — so this looks at exactly those.
    pub fn first_undeletable_at_or_above(&self, from: usize) -> Option<usize> {
        if !self.elements_configurable() {
            // Every present element is non-configurable now, but a hole is not an element.
            return self.first_present_at_or_above(from);
        }
        let data = self.data.borrow();
        let prop_min = data
            .props
            .iter()
            .filter_map(|(key, property)| {
                let index = key.as_str().and_then(array_index)? as usize;
                (index >= from && !property.configurable).then_some(index)
            })
            .min();
        // P5 S2: the overflow map is ordered by index, so its first non-configurable entry
        // at or above `from` is found with a range walk (O(log n + scanned entries)).
        let lower = u32::try_from(from).unwrap_or(u32::MAX);
        let overflow_min = data
            .overflow
            .range(lower..)
            .find_map(|(index, property)| (!property.configurable).then_some(*index as usize));
        match (prop_min, overflow_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The lowest own element at or above `from`, if there is one.
    fn first_present_at_or_above(&self, from: usize) -> Option<usize> {
        let allocated = self.array_allocated();
        let dense = (from..allocated).find(
            |index| matches!(self.array_get(*index), Some(value) if !matches!(value, Value::Hole)),
        );
        let sparse = self.lowest_table_index_at_or_above(from);
        match (dense, sparse) {
            (Some(dense), Some(sparse)) => Some(dense.min(sparse)),
            (dense, sparse) => dense.or(sparse),
        }
    }

    fn lowest_table_index_at_or_above(&self, from: usize) -> Option<usize> {
        let data = self.data.borrow();
        let prop_min = data
            .props
            .iter()
            .filter_map(|(key, _)| {
                let index = key.as_str().and_then(array_index)? as usize;
                (index >= from).then_some(index)
            })
            .min();
        // P5 S2: the overflow map is sorted by index, so its first entry at or above `from`
        // is the lowest one, in O(log n) with `BTreeMap::range`.
        let lower = u32::try_from(from).unwrap_or(u32::MAX);
        let overflow_min = data
            .overflow
            .range(lower..)
            .next()
            .map(|(index, _)| *index as usize);
        match (prop_min, overflow_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The highest index in `from..below` whose element cannot be deleted.
    ///
    /// The spec's `ArraySetLength` walks *down* from the current length and stops at the
    /// first element it cannot delete, so the answer it needs is the last one.
    pub fn last_undeletable_at_or_above(&self, from: usize, below: usize) -> Option<usize> {
        if below <= from {
            return None;
        }
        if !self.elements_configurable() {
            // Every *present* element is non-configurable; a hole is nothing to delete.
            return self.last_present_at_or_above(from, below);
        }
        let data = self.data.borrow();
        let prop_max = data
            .props
            .iter()
            .filter_map(|(key, property)| {
                let index = key.as_str().and_then(array_index)? as usize;
                (index >= from && index < below && !property.configurable).then_some(index)
            })
            .max();
        // P5 S2: the overflow map is ordered, so the highest non-configurable entry below
        // `below` is found walking back from the upper bound.
        let lower = u32::try_from(from).unwrap_or(u32::MAX);
        let overflow_max = data
            .overflow
            .range(lower..)
            .rev()
            .find_map(|(index, property)| {
                let index = *index as usize;
                (index < below && !property.configurable).then_some(index)
            });
        match (prop_max, overflow_max) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// Whether a store at `index` would be rejected.
    ///
    /// An element is locked either by `Object.freeze` on the whole object or by a
    /// non-writable descriptor recorded for that one index.
    pub fn element_is_locked(&self, index: u32) -> bool {
        if !self.elements_writable() {
            return true;
        }
        self.element_attributes(index)
            // §10.1.9.2 step 2: *any* non-writable data property refuses `[[Set]]`, whether
            // or not it is also non-configurable. Requiring both let a `{writable: false}`
            // element be overwritten by a plain store, so
            // `Object.defineProperty(a, 0, {writable: false}); a.sort()` succeeded where the
            // specification throws a `TypeError`. An accessor is not locked here — it has a
            // setter to run, and the callers check for one before asking.
            .is_some_and(|property| !property.is_accessor() && !property.writable)
    }

    /// The own property *names*, in definition order. Symbol keys are excluded:
    /// `Object.keys` and `for…in` cannot see them.
    pub fn own_keys(&self) -> Vec<crate::value::Wtf8> {
        let data = self.data.borrow();
        let mut out: Vec<crate::value::Wtf8> = data
            .props
            .iter()
            .filter_map(|(key, _)| key.as_wtf8().cloned())
            .collect();
        // P5 S2: overflow indices are own string keys too, in ascending index order.
        for index in data.overflow.keys() {
            out.push(crate::value::Wtf8::new(index.to_string()));
        }
        out
    }

    /// The own *enumerable* property names, in definition order.
    pub fn own_enumerable_keys(&self) -> Vec<crate::value::Wtf8> {
        let data = self.data.borrow();
        let mut out: Vec<crate::value::Wtf8> = data
            .props
            .iter()
            .filter(|(_, property)| property.enumerable)
            .filter_map(|(key, _)| key.as_wtf8().cloned())
            .collect();
        for (index, property) in &data.overflow {
            if property.enumerable {
                out.push(crate::value::Wtf8::new(index.to_string()));
            }
        }
        out
    }

    /// The own symbol keys, in definition order, for `Object.getOwnPropertySymbols`.
    pub fn own_symbol_keys(&self) -> Vec<Gc<JsSymbol>> {
        self.data
            .borrow()
            .props
            .iter()
            .filter_map(|(key, _)| match key {
                // Private names are invisible to enumeration; see `JsSymbol::is_private`.
                PropertyKey::Symbol(symbol) if !symbol.is_private() => Some(symbol.clone()),
                PropertyKey::Symbol(_) | PropertyKey::String(_) => None,
            })
            .collect()
    }

    /// Every own key, strings first then symbols — the order `Reflect.ownKeys` and
    /// `Object.getOwnPropertyDescriptors` report, and the order `JSON.stringify`
    /// walks before it skips the symbols.
    pub fn own_property_keys(&self) -> Vec<PropertyKey> {
        let data = self.data.borrow();
        let mut strings: Vec<PropertyKey> = Vec::new();
        let mut symbols: Vec<PropertyKey> = Vec::new();
        // P5 S2: the overflow map is keyed by index and sorted, so emitting it before the
        // string keys keeps integer-like keys ahead of strings as the caller expects.
        for index in data.overflow.keys() {
            strings.push(PropertyKey::from(index.to_string()));
        }
        for (key, _) in &data.props {
            if let PropertyKey::Symbol(symbol) = key {
                // A class-private name is not an own key for any observable purpose.
                if !symbol.is_private() {
                    symbols.push(key.clone());
                }
            } else {
                strings.push(key.clone());
            }
        }
        strings.extend(symbols);
        strings
    }

    /// The own **string** keys, each with whether it is enumerable, and for a key held in
    /// `props` the slot it sits at, read in one pass over the property table and the
    /// overflow map.
    ///
    /// `for…in` needs the enumerability of every own key. Looking each key up with
    /// `own_property` is a linear scan of `props`, so one lookup per key made the walk
    /// over an object with N properties O(N²). Reading both tables once is O(N) — and it
    /// compares the key's own WTF-8 rather than a lossy `&str` form, so a key containing
    /// an unpaired surrogate keeps its identity instead of turning into U+FFFD and
    /// matching nothing. The slot is what lets the loop confirm the key is still there
    /// and still enumerable in O(1) when it reaches it.
    pub(crate) fn own_string_key_enumerability(
        &self,
    ) -> Vec<(crate::value::Wtf8, bool, Option<usize>)> {
        let data = self.data.borrow();
        let mut out = Vec::with_capacity(data.overflow.len() + data.props.len());
        let mut shadowed: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for (slot, (key, property)) in data.props.iter().enumerate() {
            if let Some(text) = key.as_wtf8() {
                if let Some(index) = key.as_str().and_then(array_index) {
                    shadowed.insert(index);
                }
                out.push((text.clone(), property.enumerable, Some(slot)));
            }
        }
        // A `props` entry shadows an overflow entry of the same index (see
        // `JsObject::own_property_key`), so only unshadowed overflow entries are reported.
        for (index, property) in &data.overflow {
            if !shadowed.contains(index) {
                out.push((
                    crate::value::Wtf8::new(index.to_string()),
                    property.enumerable,
                    None,
                ));
            }
        }
        out
    }

    /// Whether the `props` entry at `slot` still is `key`, and its enumerability.
    ///
    /// The O(1) check `for…in` makes when it reaches a key: the key may have been deleted
    /// (a `Vec`, so later slots shift) or made non-enumerable since the list was built.
    /// `None` says the slot no longer answers for this key, and the caller falls back to
    /// looking the key up properly.
    pub(crate) fn enumerability_at_slot(
        &self,
        slot: usize,
        key: &crate::value::Wtf8,
    ) -> Option<bool> {
        let data = self.data.borrow();
        let (existing, property) = data.props.get(slot)?;
        match existing {
            PropertyKey::String(text) if text == key => Some(property.enumerable),
            _ => None,
        }
    }

    /// Whether `[[GetOwnProperty]]` on this object is the plain table lookup — no proxy
    /// trap, no host-class hook, no mapped `arguments`, no module namespace — so a
    /// walker may answer keys from a [`JsObject::props_slots_at`] snapshot.
    pub(crate) fn own_property_answers_from_table(&self) -> bool {
        let data = self.data.borrow();
        if data.mapped_arguments.is_some() || data.module_namespace {
            return false;
        }
        !matches!(&data.kind, ObjectKind::Proxy(_) | ObjectKind::HostClass(_))
    }

    /// The property table slot each of `keys` sits at, `-1` for a key that is not a
    /// `props` entry (an overflow index, an array element, `length`, a typed-array
    /// index, a key only a proxy reports), together with the table epoch the slots
    /// were read at.
    ///
    /// One pass over `props` with a hash index rather than one linear scan per key:
    /// [`JsObject::own_property_key`] scans `props`, so asking it for each key of an
    /// object with N properties is O(N²). A walker that re-reads `[[GetOwnProperty]]`
    /// per key (`Object.keys`/`values`/`entries`, `Object.assign`, spread,
    /// `JSON.stringify`, …) captures this once, and uses
    /// [`JsObject::property_at_slot`] while the epoch is unchanged.
    pub(crate) fn props_slots_at(&self, keys: &[PropertyKey]) -> (Vec<i32>, u32) {
        // `borrow_mut` because `prop_slot` may build the table's key index — a snapshot is
        // taken outside any walk, so nothing else holds a borrow here. Each lookup is then
        // a hash hit rather than the per-snapshot `HashMap` of every key this used to build.
        let mut data = self.data.borrow_mut();
        let epoch = data.props_epoch.get();
        let slots = keys
            .iter()
            .map(|key| data.prop_slot(key))
            .map(|slot| slot.map_or(-1, |slot| i32::try_from(slot).unwrap_or(-1)))
            .collect();
        (slots, epoch)
    }

    /// The own property at `slot`, if the table still has exactly `key` there.
    ///
    /// The O(1) half of [`JsObject::props_slots_at`]: a `Vec`, so a delete shifts later
    /// slots, which is why the key is compared and not just the slot read.
    pub(crate) fn property_at_slot(&self, slot: usize, key: &PropertyKey) -> Option<Property> {
        let data = self.data.borrow();
        let (existing, property) = data.props.get(slot)?;
        (existing == key).then(|| property.clone())
    }

    /// The `[Property]` for `key` when it lives in the overflow map, if this object has
    /// one (only arrays do). The table part of `own_property_key` without its `props` scan.
    pub(crate) fn overflow_property(&self, key: &PropertyKey) -> Option<Property> {
        let index = overflow_index(key)?;
        self.data.borrow().overflow.get(&index).cloned()
    }

    /// Own property keys in **definition order**, with symbols interleaved.
    ///
    /// [`JsObject::own_property_keys`] answers in the spec's order — integer-like keys
    /// ascending, then strings, then symbols — because that is what `Reflect.ownKeys` and
    /// `for...in` must do. A dumper has the opposite requirement: quickjs's
    /// `JS_PrintValue` walks the shape, so `{[Symbol("t")]: 1, y: 2}` prints the symbol
    /// first. That is not observable from a script except through such a dump, which is
    /// why this is a separate accessor rather than a change to `own_property_keys`.
    pub fn own_property_keys_in_definition_order(&self) -> Vec<PropertyKey> {
        let data = self.data.borrow();
        let mut out: Vec<PropertyKey> = data.props.iter().map(|(key, _)| key.clone()).collect();
        // P5 S2: overflow entries are kept in index order rather than definition order;
        // the definition order of a high index is not observable through the array paths,
        // which sort numeric keys, so ascending order is the order reported here.
        for index in data.overflow.keys() {
            out.push(PropertyKey::from(index.to_string()));
        }
        out
    }

    /// The prototype chain, starting with the prototypes of this object.
    pub fn chain(&self) -> Vec<Gc<JsObject>> {
        let mut out = Vec::new();
        let mut proto = self.proto();
        while let Some(object) = proto {
            proto = object.proto();
            out.push(object);
        }
        out
    }
}

/// A walker's snapshot of an object's own keys and their `props` table slots.
///
/// `[[OwnPropertyKeys]]` followed by one `[[GetOwnProperty]]` per key is what
/// `Object.keys`/`values`/`entries`, `Object.assign`, object spread, `JSON.stringify`,
/// `Object.freeze` and a dozen other builtins do. Each `[[GetOwnProperty]]` of an
/// ordinary object scans `props` linearly, so asking for N keys of a plain object was
/// O(N²). The snapshot records, for every key that lives in `props`, the slot it sits
/// at, and the `props_epoch` the slots were read at; while the epoch is unchanged a
/// key's descriptor is a slot read.
///
/// Only an object whose `[[GetOwnProperty]]` is the ordinary algorithm is "fast": no
/// proxy, no host-class `get_own_property` hook, no mapped `arguments`, no module
/// namespace. Everything else answers through the interpreter for every key, as before.
/// A key that is not a `props` entry (an array element, an overflow index, `length`, a
/// typed-array index) is answered from those stores directly — none of them is a `props`
/// scan. The per-key epoch check is what keeps a getter that deletes or re-defines a
/// later key observable: once the table changes, every later key takes the full path.
pub(crate) struct PropertySnapshot {
    epoch: u32,
    fast: bool,
    slots: Vec<i32>,
}

impl PropertySnapshot {
    /// Snapshot `keys` (the result of `[[OwnPropertyKeys]]` for `object`) against
    /// `object`'s property table.
    pub(crate) fn new(object: &Gc<JsObject>, keys: &[PropertyKey]) -> PropertySnapshot {
        let fast = object.own_property_answers_from_table();
        if !fast {
            return PropertySnapshot {
                epoch: 0,
                fast: false,
                slots: Vec::new(),
            };
        }
        let (slots, epoch) = object.props_slots_at(keys);
        PropertySnapshot {
            epoch,
            fast: true,
            slots,
        }
    }

    /// Whether this snapshot can answer for `object` at all (an ordinary object).
    pub(crate) fn is_fast(&self) -> bool {
        self.fast
    }

    /// The `props_epoch` the slots were read at.
    pub(crate) fn epoch(&self) -> u32 {
        self.epoch
    }

    /// The `props` slot for the key at `index`, or `None` when it is not a `props` entry.
    pub(crate) fn slot(&self, index: usize) -> Option<usize> {
        let slot = *self.slots.get(index)?;
        usize::try_from(slot).ok()
    }
}

/// Whether two prototypes are the same one, `None` included.
///
/// A proxy's prototype invariants have to compare "no prototype" against "no
/// prototype" without unwrapping either side first.
pub(crate) fn same_proto(a: Option<&Gc<JsObject>>, b: Option<&Gc<JsObject>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.ptr_eq(b),
        _ => false,
    }
}

/// Walk the prototype chain from `object` looking for `name`.
///
/// Returns the object that owns the property along with the property itself. The
/// owner matters for a store: an inherited accessor is invoked on the receiver,
/// while an inherited *data* property is shadowed by a new own property.
/// The own property `key` names on `object`, arrays included.
///
/// An array keeps its elements in an element vector and derives its `length`, so its
/// property table knows about neither: a hole is a slot in the vector, not a missing
/// property, and `length` is not stored at all. `Array.prototype` is itself an array, so
/// every walk down the chain needs this same care — without it `1 in [1,,3]` stayed false
/// with `Array.prototype[1]` defined, `"length" in []` was false outright, and a hole did
/// not read an inherited element.
pub fn own_property_including_array(object: &Gc<JsObject>, key: &PropertyKey) -> Option<Property> {
    if let Some(property) = object.own_property_key(key) {
        return Some(property);
    }
    // A typed array's indices are its elements in the buffer, which the property table
    // does not hold either. Checked before the `is_array` return below, because a typed
    // array is not one.
    if object.typed_array_parts().is_some() {
        // A detached view exposes no indices at all: `Reflect.has(detached, "0")` is false
        // even though index 0 was in range before the buffer went away.
        let index = key.as_str().and_then(array_index)?;
        let in_range = (index as usize) < object.typed_array_length()?;
        return match object.typed_array_element(index as usize) {
            Some(value) if in_range => Some(Property::data(value)),
            _ => None,
        };
    }
    if !object.is_array() {
        return None;
    }
    let text = key.as_str()?;
    // `length` is non-enumerable and non-configurable; `writable` unless a definition
    // turned it off.
    if text == "length" {
        return Some(Property {
            value: Some(length_value(object.array_length()?)),
            writable: object.length_writable(),
            enumerable: false,
            configurable: false,
            getter: None,
            setter: None,
            descriptor_fields: None,
        });
    }
    // An element is a plain writable/enumerable/configurable data property, and a hole is
    // not one at all.
    let index = array_index(text)?;
    match object.array_get(index as usize) {
        Some(Value::Hole) | None => None,
        Some(value) => Some(Property::data(value)),
    }
}

/// Whether `object` has `key` as an *own* property, arrays included.
pub fn has_own(object: &Gc<JsObject>, key: &PropertyKey) -> bool {
    own_property_including_array(object, key).is_some()
}

/// `key` on `object` or anywhere up its prototype chain, with the owner.
///
/// Array-aware at every step: an array's elements and its derived `length` are not in the
/// property table, and `Array.prototype` is itself an array.
pub fn lookup_key(object: &Gc<JsObject>, key: &PropertyKey) -> Option<(Gc<JsObject>, Property)> {
    if let Some(property) = own_property_including_array(object, key) {
        return Some((object.clone(), property));
    }
    lookup_key_above(object, key)
}

/// [`lookup_key`] starting *above* `object`: its prototype and upwards.
///
/// Split out for the exotic `[[GetOwnProperty]]` hook, which can report a key as absent on
/// the object itself — after which the read still has to find it on the prototype.
pub fn lookup_key_above(
    object: &Gc<JsObject>,
    key: &PropertyKey,
) -> Option<(Gc<JsObject>, Property)> {
    for ancestor in object.chain() {
        if let Some(property) = own_property_including_array(&ancestor, key) {
            return Some((ancestor, property));
        }
    }
    None
}

/// [`lookup_key`] for a string key.
pub fn lookup(object: &Gc<JsObject>, name: &str) -> Option<(Gc<JsObject>, Property)> {
    lookup_key(object, &PropertyKey::from(name))
}

/// The array index `key` names when that index belongs in the overflow map, i.e. it is at
/// or above [`ARRAY_ELEMENT_LIMIT`].
fn overflow_index(key: &PropertyKey) -> Option<u32> {
    let index = key.as_str().and_then(array_index)?;
    (index as usize >= ARRAY_ELEMENT_LIMIT).then_some(index)
}

/// Modelled bytes of one overflow-map entry: a `u32` key and a [`Property`].
///
/// `BTreeMap`'s real node overhead is not observable, so this is the same "slot" model the
/// property-table report uses (`props_capacity() * size_of::<(PropertyKey, Property)>()`).
/// The heap charge and the `-d` report use this one constant so they cannot disagree.
pub(crate) const OVERFLOW_ENTRY_BYTES: usize = std::mem::size_of::<(u32, Property)>();

/// Drop overflow entries at or above `length`, charging the heap back for them.
///
/// `BTreeMap::split_off` is O(log n + removed), and the split-off map is the exact set to
/// charge for. Answers whether anything was dropped.
fn drop_overflow_above(
    heap: &js_gc::Heap,
    overflow: &mut std::collections::BTreeMap<u32, Property>,
    length: usize,
) -> bool {
    let boundary = u32::try_from(length).unwrap_or(u32::MAX);
    if boundary == u32::MAX {
        // Every array index is below `u32::MAX` (that value is the length sentinel), so
        // there is nothing at or above `length`.
        return false;
    }
    let removed = overflow.split_off(&boundary);
    if removed.is_empty() {
        return false;
    }
    heap.adjust_payload(-((removed.len() * OVERFLOW_ENTRY_BYTES) as isize));
    true
}

/// The largest array index that may be *stored*, i.e. the largest dense vector this engine
/// will grow to an index for.
///
/// The spec's `length` limit is `2^32-1`, but the elements are a dense `Vec<Value>` here,
/// so a store at index `2^32-2` is a 68 GB reservation. The reference (which keeps
/// elements in a hash map) answers instantly. Refusing past this bound keeps the process
/// alive; the conformance tests that really do store near `2^32` are recorded in
/// `docs/test262-status.md` as a limitation rather than quietly answered wrong.
///
/// **This bound has to sit below the process's own address-space limit, or it never fires
/// in time.** It was `2^26` elements — 1 GiB at 16 bytes per `Value` — while the test262
/// runner gives every engine process `ulimit -v 512MiB`, so a `Vec` of 33 million holes
/// aborted the process before the guard could say `false`. `Array/S15.4_A1.1_T10` grew an
/// array to `2^25` and died with "memory allocation of 536870912 bytes failed".
///
/// So the number is a **byte budget**, not a count: `2^24` elements is 256 MiB, half the
/// runner's ceiling. Two constraints pin it from both sides:
///
/// * *Below* it, a store is one `Value` in a vector — cheap, and its growth is reported to
///   the heap, so a `--memory-limit` stops a runaway loop (`fill` on a 64M-element array
///   must OOM rather than grind).
/// * *Above* it, a store becomes an ordinary property: correct, sparse, but the table is a
///   linear scan, so a loop of such stores is quadratic. Keeping the dense range wide
///   keeps that pathological shape out of programs that were only mildly large.
///
/// Going all the way down to `2^22` (which also fits) was tried and reverted: it pushed a
/// 64M-element `fill` into the property table, where the memory limit cannot see it grow
/// and the linear scan turns the loop into a hang. The bound is a budget, so it has to
/// leave room for the work the dense path exists to do.
pub const ARRAY_ELEMENT_LIMIT: usize = 1 << 24;

/// An array's `length` as a JavaScript number.
///
/// `Value::Int` only holds an `i32`, and an array's length may legitimately reach
/// `2^32-1`, so a plain cast is not enough: `a[2**32-2] = 1; a.length` came back as `-1`,
/// and `Object.getOwnPropertyDescriptor(a, "length").value` with it. Every
/// `LengthOfArrayLike` over such an array then ran to `-1`, and the paths without their
/// own `RangeError` check turned into `memory allocation of 68719476720 bytes failed`.
pub fn length_value(length: usize) -> Value {
    if length <= i32::MAX as usize {
        Value::Int(length as i32)
    } else {
        Value::Float(length as f64)
    }
}

/// An array *index* as a JavaScript number.
///
/// Same problem as [`length_value`] and the same fix: an index may be as large as
/// `2^32-2`, which `Value::Int` cannot hold. `a[2**32-2] = 1; a.indexOf(1)` was answering
/// `-2` because the index was truncated on the way out.
pub fn index_value(index: usize) -> Value {
    length_value(index)
}

/// The array index a property key names, if it names one.
///
/// A key is an index when it is the canonical decimal spelling of an integer below
/// `2^32 - 1` — the same rule the atom table uses to decide whether a key is a
/// tagged index. `"01"` and `"-1"` are ordinary string keys.
impl JsObject {
    /// Every index in `0..count`, read in one pass over the property table.
    ///
    /// `None` when the object cannot be read that way — it is not a plain object (an
    /// exotic one may synthesize indices), or some index is missing or is an accessor.
    /// The caller falls back to per-index `get_property`, which is observable through a
    /// getter and is what a missing index (`undefined`) needs.
    ///
    /// This exists because the table is a `Vec` scanned linearly per lookup: reading
    /// `count` indices one at a time is quadratic, and the TypedArray constructor from an
    /// array-like (`{length: 10000, 0: …}`) does exactly that.
    pub fn indexed_data_snapshot(&self, count: usize) -> Option<Vec<Value>> {
        self.try_indexed_data_snapshot(count).ok().flatten()
    }

    /// The same snapshot as [`Self::indexed_data_snapshot`], with a fallible reservation.
    ///
    /// `count` comes from the source's `length`, so the placeholder vector is a script-sized
    /// allocation: the public snapshot keeps its total signature, and the builtin that needs
    /// the answer turns a refusal into `InternalError: out of memory`.
    pub(crate) fn try_indexed_data_snapshot(
        &self,
        count: usize,
    ) -> Result<Option<Vec<Value>>, std::collections::TryReserveError> {
        if !matches!(self.data.borrow().kind, ObjectKind::Ordinary) {
            return Ok(None);
        }
        // Placeholder keeps the slot assignment below honest: a duplicate index or a hole
        // leaves one behind, and the result is then `None`.
        let missing = Value::Hole;
        let mut out = Vec::new();
        out.try_reserve_exact(count)?;
        out.resize(count, missing);
        let data = self.data.borrow();
        for (key, property) in &data.props {
            let PropertyKey::String(text) = key else {
                continue;
            };
            let Some(index) = array_index(&text.to_string_lossy()) else {
                continue;
            };
            let index = index as usize;
            if index >= count {
                continue;
            }
            // An accessor has to run through `get_property`; a `Hole` value means the
            // table has no real value to hand over.
            if property.getter.is_some() || property.setter.is_some() {
                return Ok(None);
            }
            let Some(value) = property.value.clone() else {
                return Ok(None);
            };
            if matches!(value, Value::Hole) {
                return Ok(None);
            }
            out[index] = value;
        }
        Ok(out
            .iter()
            .any(|value| matches!(value, Value::Hole))
            .then_some(())
            .map_or(Some(out), |_| None))
    }
}

/// Whether `key` is a canonical array index, per §7.1.21.
pub fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 {
        return None;
    }
    let bytes = key.as_bytes();
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() != 1 {
        return None;
    }
    let value: u32 = key.parse().ok()?;
    // `2^32 - 1` is reserved for the array length, so it is not an index.
    (value < u32::MAX).then_some(value)
}

impl Trace for JsObject {
    fn trace(&self, tracer: &mut Tracer) {
        self.data.borrow().trace(tracer);
    }

    /// Everything this object holds that is not its own box: element slots, the property
    /// table, `Map`/`Set` entries, an `ArrayBuffer`'s bytes.
    ///
    /// Counted by **capacity**, not length, because that is what the allocator actually
    /// holds — a 1000-element array with a 1024-slot vector costs 1024 slots, and reporting
    /// 1000 would make the limit wrong by whatever the vectors over-allocate (up to 2×).
    ///
    /// Growth in place is reported to the heap as it happens (see `JsObject::array_push`
    /// and friends) and this same number is subtracted when the object is freed, which is
    /// why the two have to agree.
    ///
    /// `try_borrow` because this can be called from inside the collector, where a mutation
    /// elsewhere in the engine may hold the borrow; a container that is being mutated at
    /// this instant is a container we cannot measure, and answering 0 for it is better than
    /// panicking mid-allocation.
    fn external_bytes(&self) -> usize {
        let Ok(data) = self.data.try_borrow() else {
            return 0;
        };
        // The property table is *not* counted. Every payload reported here is subtracted
        // when the box is freed, so a payload that nothing reports on growth would be
        // taken away twice — that abort is exactly what this comment replaced
        // (`attempt to subtract with overflow` in `Heap::deregister`). Property growth is
        // bounded by distinct keys, each of which is at least one string box that *is*
        // counted, so leaving the table out costs a constant factor rather than the limit.
        let mut total = 0;
        match &data.kind {
            ObjectKind::Array { elements, .. } => {
                total += elements.capacity() * std::mem::size_of::<Value>();
                // P5 S2: the overflow map's entries are array storage too, and every
                // insert/remove already adjusted by this same quantity, so the subtraction
                // at free time takes back exactly what was added.
                total += data.overflow.len() * OVERFLOW_ENTRY_BYTES;
            }
            ObjectKind::Collection { entries, .. } => {
                total += entries.capacity() * std::mem::size_of::<Option<(Value, Value)>>();
            }
            ObjectKind::ArrayBuffer(storage) => {
                if let Ok(storage) = storage.try_borrow() {
                    total += storage.bytes.capacity();
                }
            }
            _ => {}
        }
        total
    }
}

/// Drop the property-table entries whose key is an array index at or above `length`.
///
/// An index past the dense limit is kept as an ordinary property, so shrinking `length` has
/// to look there as well as in the element vector — the spec deletes every index at or above
/// the new length, wherever it was stored.
/// Returns whether anything was dropped, which is what tells the caller to invalidate the
/// memoized [`JsObject::has_indexed_own_property`].
fn drop_sparse_indices(props: &mut Vec<(PropertyKey, Property)>, length: usize) -> bool {
    let before = props.len();
    props.retain(|(key, _)| match key.as_str().and_then(array_index) {
        Some(index) => (index as usize) < length,
        None => true,
    });
    props.len() != before
}

/// Copy a stored element into its own table entry, when the entry is a writable data
/// property for that same index.
///
/// The table entry, not the vector slot, is what every read and every
/// `getOwnPropertyDescriptor` sees once `defineProperty` has given the index attributes of
/// its own — so a store that only wrote the vector left the two disagreeing. Answers
/// whether anything changed.
fn sync_element_property(
    props: &mut [(PropertyKey, Property)],
    index: usize,
    value: Value,
) -> bool {
    let Some((_, property)) = props
        .iter_mut()
        .find(|(key, _)| key.as_str().and_then(array_index) == Some(index as u32))
    else {
        return false;
    };
    if property.is_accessor() || !property.writable {
        return false;
    }
    property.value = Some(value);
    true
}

/// Tell the heap that a container's payload changed in place.
///
/// Reported as a **capacity** delta, the same quantity [`Trace::external_bytes`] reports, so
/// that the subtraction at free time takes back exactly what was added. Reporting length
/// instead would leave the vector's over-allocation — up to 2× — counted for ever.
fn charge_capacity<T>(heap: &js_gc::Heap, before: usize, after: usize) {
    if before == after {
        return;
    }
    let slot = std::mem::size_of::<T>() as isize;
    heap.adjust_payload((after as isize - before as isize) * slot);
}
