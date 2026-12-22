//! `ArrayBuffer` and the typed-array views, from C.
//!
//! # Ownership, which is the whole difficulty here
//!
//! `JS_NewArrayBuffer(ctx, buf, len, free_func, opaque, is_shared)` takes ownership of a
//! *C* block and calls `free_func` when the buffer dies. `JS_NewUint8Array` does the same for
//! a view. So a buffer built this way cannot wrap an engine `Vec<u8>` without one of two
//! losses: either the C block is copied (and `free_func` has to be called immediately, which
//! contradicts the header) or the buffer holds a foreign pointer and every read goes through
//! it.
//!
//! This layer takes the first option and is explicit about it: the bytes are copied into the
//! engine's storage. What it does **not** do any more is call `free_func` right away — the
//! block is released when the buffer is collected, which is what the header says and what a
//! host that counts its own allocations can observe. The copy stays, because the alternative —
//! a foreign-pointer storage kind threaded through every typed-array operation — would be a
//! second representation of the same thing, and the callers of `JS_NewArrayBuffer` in the
//! acceptance surface (`tests/bjson.c`) hand over a block they never touch again.
//!
//! The one difference left: a host that keeps writing into its block after the call does not
//! see those writes in script, because script reads the copy. `JS_NewArrayBufferCopy` is the
//! spelling that admits the copy; the plain one now at least releases at the documented time.
//!
//! # Detachment
//!
//! `JS_DetachArrayBuffer` zeroes the storage and sets the flag, which every view reads: a
//! detached view answers `0` bytes and `undefined` elements. That is what
//! `structuredClone`'s transfer path and `postMessage` rely on.

use core::ffi::{c_int, c_void};

use engine::Value;
use engine::interp::{JsResult, Signal};

use crate::atoms::Atom;
use crate::builtins_typed;
use crate::cdefs::Bool;
use crate::conversions::arg;
use crate::jsvalue::{self, JsValue};
use crate::runtime::{self, JsContext};
use crate::value_helpers::jsvalue_of;

/// `JSFreeArrayBufferDataFunc`: called when a C-supplied block is released.
pub type FreeArrayBufferDataFunc = Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>;

/// The `JSTypedArrayEnum` values, in the header's order.
///
/// Kept as plain constants rather than an enum because the C side passes an `int` and the
/// reference's own values are what a module's `JSTypedArrayEnum` argument already holds.
pub mod typed_array_kind {
    /// `JS_TYPED_ARRAY_UINT8C`.
    pub const UINT8C: i32 = 0;
    /// `JS_TYPED_ARRAY_INT8`.
    pub const INT8: i32 = 1;
    /// `JS_TYPED_ARRAY_UINT8`.
    pub const UINT8: i32 = 2;
    /// `JS_TYPED_ARRAY_INT16`.
    pub const INT16: i32 = 3;
    /// `JS_TYPED_ARRAY_UINT16`.
    pub const UINT16: i32 = 4;
    /// `JS_TYPED_ARRAY_INT32`.
    pub const INT32: i32 = 5;
    /// `JS_TYPED_ARRAY_UINT32`.
    pub const UINT32: i32 = 6;
    /// `JS_TYPED_ARRAY_BIG_INT64`.
    pub const BIG_INT64: i32 = 7;
    /// `JS_TYPED_ARRAY_BIG_UINT64`.
    pub const BIG_UINT64: i32 = 8;
    /// `JS_TYPED_ARRAY_FLOAT16`.
    pub const FLOAT16: i32 = 9;
    /// `JS_TYPED_ARRAY_FLOAT32`.
    pub const FLOAT32: i32 = 10;
    /// `JS_TYPED_ARRAY_FLOAT64`.
    pub const FLOAT64: i32 = 11;
}

/// `JS_NewArrayBuffer`: an `ArrayBuffer` over `buf`, taking ownership of it.
///
/// `buf` may be null, which asks for a zero-filled buffer of `len` bytes — the reference's
/// behaviour, and the only way to build a buffer whose contents C fills in later.
///
/// `free_func` is called immediately after the bytes are copied; see the module docs for why.
///
/// # Safety
///
/// `buf` must be null or point at `len` readable bytes it is safe to release through
/// `free_func`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewArrayBuffer(
    ctx: *mut JsContext,
    buf: *mut u8,
    len: usize,
    free_func: FreeArrayBufferDataFunc,
    opaque: *mut c_void,
    is_shared: Bool,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(_context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        if is_shared != 0 {
            // A shared buffer needs `SharedArrayBuffer`, which this engine installs only when a
            // host asks for atomics; the C API's `is_shared` is honoured by answering the plain
            // buffer, and the README records the gap.
            let _ = is_shared;
        }
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        // The callback is attached to the storage and runs when *that* dies, which is when the
        // reference runs it too. The closure captures the raw pointers, and the C API's contract
        // is what makes that sound: `buf` belongs to the library from this call until `free_func`
        // runs, so nothing else may release it in between.
        let release: Option<Box<dyn FnOnce()>> = free_func.map(|free_func| {
            let buf = buf.cast::<c_void>();
            Box::new(move || {
                // SAFETY: `free_func` and `opaque` are the caller's, and the block is still
                // ours — this closure runs exactly once, from the storage's `Drop`.
                unsafe { free_func(opaque, buf) };
            }) as Box<dyn FnOnce()>
        });
        let result = context.with_current_interp(move |interp| -> JsResult<Value> {
            if len > i32::MAX as usize {
                return Err(interp.range_error("invalid array buffer length"));
            }
            // A C caller can pass a length the machine cannot serve; `vec![0; len]` and
            // `to_vec` abort in that case, so both the runtime limit and the allocator are
            // asked first. The C ABI reports this as the exception `JS_NewArrayBuffer` owes.
            interp.reserve(len)?;
            let mut bytes: Vec<u8> = Vec::new();
            if bytes.try_reserve_exact(len).is_err() {
                return Err(Signal::Throw(
                    interp.make_error("InternalError", "out of memory"),
                ));
            }
            if buf.is_null() {
                bytes.resize(len, 0);
            } else {
                // SAFETY: the caller guarantees `len` readable bytes.
                bytes.extend_from_slice(unsafe { core::slice::from_raw_parts(buf, len) });
            }
            let buffer = match release {
                Some(release) => {
                    builtins_typed::new_array_buffer_with_release(interp, bytes, release)
                }
                None => builtins_typed::new_array_buffer(interp, bytes),
            };
            Ok(Value::Object(buffer))
        });
        runtime::result_value(context, result)
    })
}

/// `JS_DetachArrayBuffer`: take the storage away, leaving an empty detached buffer.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DetachArrayBuffer(ctx: *mut JsContext, obj: JsValue) {
    crate::ffi::guard(ctx, (), || {
        let Some(_context) = (unsafe { ctx.as_ref() }) else {
            return;
        };
        let Some(Value::Object(object)) = (unsafe { arg(obj) }) else {
            return;
        };
        let Some(storage) = object.array_buffer_storage() else {
            return;
        };
        let before = {
            let mut storage = storage.borrow_mut();
            // `transfer()`'s semantics: the bytes stop being reachable through this buffer, and
            // every view over it starts answering zero length. Freeing them here rather than
            // clearing is what makes the detach observable as an allocation drop.
            let before = storage.bytes.capacity();
            storage.bytes = Vec::new();
            storage.detached = true;
            before
        };
        // Detaching drops the bytes, so the payload the heap was charged for them has to go
        // with them; otherwise `JS_MemoryUsage` drifts upwards after every detach.
        object.heap().adjust_payload(-(before as isize));
    })
}

/// `JS_NewTypedArray`: a view, built the way `new Uint8Array(...)` would be.
///
/// The arguments are the script constructor's, which is why this is one entry point rather
/// than one per element type: `argc`/`argv` are passed straight to the constructor.
///
/// # Safety
///
/// `argv` must point at `argc` live `JSValue`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewTypedArray(
    ctx: *mut JsContext,
    argc: c_int,
    argv: *const JsValue,
    array_type: c_int,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let element = match builtins_typed::element_from_kind(array_type) {
            Some(element) => element,
            None => {
                return runtime::throw_error(context, "TypeError", "unknown typed array kind");
            }
        };
        // SAFETY: the caller's contract on `argv`.
        let args = unsafe { crate::calls::decode_args(argc, argv) };
        let result = context.with_current_interp(|interp| {
            builtins_typed::construct_typed_array(interp, element, args)
        });
        runtime::result_value(context, result)
    })
}

/// `JS_NewUint8Array`: a `Uint8Array` over a C block, taking ownership of it.
///
/// # Safety
///
/// `buf` must be null or point at `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewUint8Array(
    ctx: *mut JsContext,
    buf: *mut u8,
    len: usize,
    free_func: FreeArrayBufferDataFunc,
    opaque: *mut c_void,
    is_shared: Bool,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        // SAFETY: the caller's contract is `JS_NewArrayBuffer`'s.
        let buffer = unsafe { JS_NewArrayBuffer(ctx, buf, len, free_func, opaque, is_shared) };
        if buffer.is_exception() {
            return buffer;
        }
        // The view covers the whole buffer, which is what the reference builds.
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        context.with_current_interp(|interp| match unsafe { arg(buffer) } {
            Some(Value::Object(object)) => {
                let view = builtins_typed::new_view(interp, &object, builtins_typed::UINT8, 0, len);
                jsvalue_of(Value::Object(view))
            }
            _ => jsvalue::EXCEPTION,
        })
    })
}

/// `JS_NewUint8ArrayCopy`: a `Uint8Array` holding a copy of `buf`.
///
/// # Safety
///
/// `buf` must be null or point at `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewUint8ArrayCopy(
    ctx: *mut JsContext,
    buf: *const u8,
    len: usize,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        // SAFETY: the caller's contract is `JS_NewArrayBufferCopy`'s.
        let buffer = unsafe { crate::bjson::JS_NewArrayBufferCopy(ctx, buf, len) };
        if buffer.is_exception() {
            return buffer;
        }
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        context.with_current_interp(|interp| match unsafe { arg(buffer) } {
            Some(Value::Object(object)) => {
                let view = builtins_typed::new_view(interp, &object, builtins_typed::UINT8, 0, len);
                jsvalue_of(Value::Object(view))
            }
            _ => jsvalue::EXCEPTION,
        })
    })
}

/// `JS_NewUint8ArrayCopy2`: the same, optionally immutable.
///
/// This engine has no immutable-buffer extension, so `is_immutable` is refused rather than
/// silently ignored — a caller that needs the guarantee must not believe it got it.
///
/// # Safety
///
/// As [`JS_NewUint8ArrayCopy`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewUint8ArrayCopy2(
    ctx: *mut JsContext,
    buf: *const u8,
    len: usize,
    is_immutable: Bool,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        if is_immutable != 0 {
            let Some(context) = (unsafe { ctx.as_ref() }) else {
                return jsvalue::EXCEPTION;
            };
            return runtime::throw_error(
                context,
                "TypeError",
                "immutable ArrayBuffers are not supported",
            );
        }
        // SAFETY: the caller's contract is `JS_NewUint8ArrayCopy`'s.
        unsafe { JS_NewUint8ArrayCopy(ctx, buf, len) }
    })
}

/// `JS_GetTypedArrayBuffer`: the view's buffer and its geometry.
///
/// # Safety
///
/// The three out-pointers must be null or writable; `obj` a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetTypedArrayBuffer(
    ctx: *mut JsContext,
    obj: JsValue,
    pbyte_offset: *mut usize,
    pbyte_length: *mut usize,
    pbytes_per_element: *mut usize,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let Some(Value::Object(object)) = (unsafe { arg(obj) }) else {
            return runtime::throw_error(context, "TypeError", "not a typed array");
        };
        let Some((buffer, element, offset, length)) = object.typed_array_parts() else {
            return runtime::throw_error(context, "TypeError", "not a typed array");
        };
        let size = element.size();
        if !pbyte_offset.is_null() {
            // SAFETY: the caller guarantees a writable pointer.
            unsafe { *pbyte_offset = offset * size };
        }
        if !pbyte_length.is_null() {
            // SAFETY: as above.
            unsafe { *pbyte_length = length * size };
        }
        if !pbytes_per_element.is_null() {
            // SAFETY: as above.
            unsafe { *pbytes_per_element = size };
        }
        jsvalue_of(Value::Object(buffer))
    })
}

/// `JS_GetTypedArrayType`: the view's `JSTypedArrayEnum`, or `-1`.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetTypedArrayType(obj: JsValue) -> c_int {
    crate::ffi::guard(core::ptr::null_mut(), -1, || {
        let Some(Value::Object(object)) = (unsafe { arg(obj) }) else {
            return -1;
        };
        match object.typed_array_element_type() {
            Some(element) => builtins_typed::kind_from_element(element),
            None => -1,
        }
    })
}

/// `JS_AtomicsPollWaiters`: how many waiters a `SharedArrayBuffer` has.
///
/// Atomics on a shared buffer need threads this engine does not have
/// (`docs/m15-plan.md` §5 rejects the worker model), so there is never a waiter.
///
/// # Safety
///
/// `ctx` is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_AtomicsPollWaiters(_ctx: *mut JsContext) -> i64 {
    crate::ffi::guard(_ctx, 0, || 0)
}

/// `JS_AtomicsSetAsyncWaker`: register a wake-up callback for `Atomics.waitAsync`.
///
/// # Safety
///
/// The arguments are ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_AtomicsSetAsyncWaker(_cb: *const c_void, _opaque: *mut c_void) {
    crate::ffi::guard(core::ptr::null_mut(), (), || {})
}

/// `JS_SetSharedArrayBufferFunctions`: install the host's shared-memory allocator.
///
/// # Safety
///
/// `sf` is copied field-wise by the reference; here it is only recorded as "not supported".
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetSharedArrayBufferFunctions(
    _rt: *mut runtime::JsRuntime,
    _sf: *const c_void,
) {
    crate::ffi::guard(core::ptr::null_mut(), (), || {})
}

/// `JS_JSONStringify`: `JSON.stringify(obj, replacer, space)`.
///
/// The engine's own `JSON.stringify` is reached through the global object rather than through
/// a Rust entry point, because the replacer can be an arbitrary script function and the
/// engine's implementation already handles every shape of it.
///
/// # Safety
///
/// All three values must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_JSONStringify(
    ctx: *mut JsContext,
    obj: JsValue,
    replacer: JsValue,
    space0: JsValue,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let value = unsafe { arg(obj) }.unwrap_or(Value::Undefined);
        let replacer = unsafe { arg(replacer) }.unwrap_or(Value::Undefined);
        let space = unsafe { arg(space0) }.unwrap_or(Value::Undefined);
        let result = context.with_current_interp(|interp| {
            let global = Value::Object(interp.realm.global.clone());
            let json = interp.read_field(&global, "JSON")?;
            let stringify = interp.read_field(&json, "stringify")?;
            interp.call_value(stringify, json, vec![value, replacer, space])
        });
        runtime::result_value(context, result)
    })
}

/// `JS_ParseJSON`: parse `buf_len` bytes as JSON.
///
/// # Safety
///
/// `buf` must point at `buf_len` readable bytes; `filename` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_ParseJSON(
    ctx: *mut JsContext,
    buf: *const core::ffi::c_char,
    buf_len: usize,
    filename: *const core::ffi::c_char,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        // SAFETY: the caller's contract is `JS_ParseJSON2`'s with `flags == 0`.
        unsafe { JS_ParseJSON2(ctx, buf, buf_len, filename, 0) }
    })
}

/// `JS_ParseJSON2`: parse JSON, optionally as extended JSON.
///
/// `JS_PARSE_JSON_EXT` (bit 0) enables the reference's extension — comments, single quotes,
/// trailing commas and `NaN`/`Infinity` — which the engine has as `parse_ext_json`.
///
/// # Safety
///
/// As [`JS_ParseJSON`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_ParseJSON2(
    ctx: *mut JsContext,
    buf: *const core::ffi::c_char,
    buf_len: usize,
    _filename: *const core::ffi::c_char,
    flags: c_int,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        if buf.is_null() {
            return runtime::throw_error(context, "SyntaxError", "null JSON");
        }
        // SAFETY: the caller guarantees `buf_len` readable bytes.
        let bytes = unsafe { core::slice::from_raw_parts(buf.cast::<u8>(), buf_len) };
        let text = String::from_utf8_lossy(bytes).into_owned();
        const JS_PARSE_JSON_EXT: c_int = 1 << 0;
        let extended = flags & JS_PARSE_JSON_EXT != 0;
        let result = context.with_current_interp(|interp| {
            engine::builtins::json::parse_text(interp, &text, extended)
        });
        runtime::result_value(context, result)
    })
}

/// `JS_ParseJSON3`: the same, plus a record of where each value came from.
///
/// The parse record is a debug/IDE feature (source positions for a JSON document); this layer
/// does not produce one, so it parses and leaves `pr` untouched. A caller that needs the record
/// must not use this library — recorded in the README rather than pretended.
///
/// # Safety
///
/// As [`JS_ParseJSON2`]; `pr` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_ParseJSON3(
    ctx: *mut JsContext,
    buf: *const core::ffi::c_char,
    buf_len: usize,
    filename: *const core::ffi::c_char,
    flags: c_int,
    _pr: *mut c_void,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        // SAFETY: the caller's contract is `JS_ParseJSON2`'s.
        unsafe { JS_ParseJSON2(ctx, buf, buf_len, filename, flags) }
    })
}

/// `JS_SameValue`: `Object.is(a, b)`.
///
/// # Safety
///
/// Both values must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SameValue(_ctx: *mut JsContext, op1: JsValue, op2: JsValue) -> Bool {
    crate::ffi::guard(_ctx, 0, || {
        match (unsafe { arg(op1) }, unsafe { arg(op2) }) {
            (Some(left), Some(right)) => c_int::from(left.same_value(&right)),
            _ => 0,
        }
    })
}

/// `JS_SameValueZero`: `SameValueZero` — `Object.is` except that `±0` are equal.
///
/// # Safety
///
/// Both values must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SameValueZero(
    _ctx: *mut JsContext,
    op1: JsValue,
    op2: JsValue,
) -> Bool {
    crate::ffi::guard(_ctx, 0, || {
        match (unsafe { arg(op1) }, unsafe { arg(op2) }) {
            (Some(left), Some(right)) => c_int::from(left.same_value_zero(&right)),
            _ => 0,
        }
    })
}

/// `JS_StrictEq`: `a === b`.
///
/// # Safety
///
/// Both values must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_StrictEq(_ctx: *mut JsContext, op1: JsValue, op2: JsValue) -> Bool {
    crate::ffi::guard(_ctx, 0, || {
        match (unsafe { arg(op1) }, unsafe { arg(op2) }) {
            (Some(left), Some(right)) => c_int::from(left.strict_equals(&right)),
            _ => 0,
        }
    })
}

/// `JS_NewSymbol`'s atom-keyed cousin: nothing here, but `Atom` is imported so a reader
/// looking for the atom-keyed property family finds the reason it lives next door.
const _: Option<Atom> = None;
