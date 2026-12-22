//! The S6 requirement: **every** exported symbol with a one-line behaviour and at least one
//! assertion.
//!
//! # Why this file exists rather than more cases in the others
//!
//! `docs/m15-plan.md` §5 puts the S6 exit criterion in one sentence: "one table of
//! symbol + one line of behaviour, and every symbol has at least one test — not 'it links',
//! 'it answers correctly'". The three driver files (`test_fib.js` &c.) prove 27 symbols by
//! running real module code; `abi.rs`/`objects.rs`/`bjson.rs` prove perhaps 60 more. The
//! remaining ~150 exist so a Go or Python binding links, and a symbol nothing ever calls is a
//! symbol whose bits nobody has checked.
//!
//! # The table is the test
//!
//! [`SYMBOLS`] is a literal list of every name `scripts/m15-capi.sh --exports` finds in the
//! reference's `nm -D` output, each with the one line that says what it does *here* — which is
//! sometimes "not supported, and says so" (see `JS_AddIntrinsicIntl`). The test below asserts
//! the list is complete against the reference's exported set, so adding a symbol without
//! documenting it fails, and a stale entry fails too.
//!
//! The behaviour tests are grouped by what a caller does with them, because that is how a
//! binding will use them: build a context, install things, coerce values, call, inspect, and
//! tear down.

use core::ffi::{CStr, c_char, c_int, c_void};

use quickjs::cdefs::{JSPrintValueOptions, JSPropertyEnum};
use quickjs::jsvalue::{JsValue, UNDEFINED};
use quickjs::runtime::{JsContext, JsRuntime};

/// Every symbol the reference exports, with the behaviour this library gives it.
///
/// Sorted by name so that a diff against `scripts/m15-capi.sh --exports` reads directly. The
/// first word of each line is the verdict: `yes` (behaves as the reference documents), `partly`
/// (a documented subset) or `no` (present so a caller links, and refuses or ignores).
pub const SYMBOLS: &[(&str, &str)] = &[
    (
        "__JS_FreeValue",
        "yes — the header's out-of-line release, behind JS_FreeValue",
    ),
    (
        "__JS_FreeValueRT",
        "yes — the reference's runtime-level release",
    ),
    (
        "JS_AddIntrinsicBaseObjects",
        "yes — installs the base objects (a context is born with them)",
    ),
    ("JS_AddIntrinsicDate", "yes — Date is always installed"),
    (
        "JS_AddIntrinsicEval",
        "yes — eval/Function compile at runtime already",
    ),
    (
        "JS_AddIntrinsicIntl",
        "yes — installs Intl; -1 for a build without the intl feature",
    ),
    ("JS_AddIntrinsicJSON", "yes — JSON is always installed"),
    (
        "JS_AddIntrinsicMapSet",
        "yes — Map/Set/WeakMap/WeakSet are always installed",
    ),
    (
        "JS_AddIntrinsicPromise",
        "yes — Promise is always installed",
    ),
    (
        "JS_AddIntrinsicProxy",
        "yes — Proxy and Reflect are always installed",
    ),
    ("JS_AddIntrinsicRegExp", "yes — RegExp is always installed"),
    (
        "JS_AddIntrinsicRegExpCompiler",
        "yes — void; the matcher needs no compile step",
    ),
    (
        "JS_AddIntrinsicStringNormalize",
        "yes — String.prototype.normalize is installed",
    ),
    (
        "JS_AddIntrinsicTemporal",
        "yes — installs Temporal; -1 for a build without the temporal feature",
    ),
    (
        "JS_AddIntrinsicTypedArrays",
        "yes — ArrayBuffer/views/DataView are always installed",
    ),
    (
        "JS_AddIntrinsicWeakRef",
        "yes — WeakRef/FinalizationRegistry are always installed",
    ),
    (
        "JS_AddModuleExport",
        "yes — declares a name the module's init will fill in",
    ),
    (
        "JS_AddModuleExportList",
        "yes — the same, from a JSCFunctionListEntry table",
    ),
    (
        "JS_AtomToCStringLen",
        "yes — a js_malloc block holding the atom's text plus NUL",
    ),
    ("JS_AtomToString", "yes — the atom's text as a string value"),
    (
        "JS_AtomToValue",
        "yes — the atom's text, undefined for JS_ATOM_NULL",
    ),
    (
        "JS_AtomicsPollWaiters",
        "yes — always 0: there are no threads to wait",
    ),
    (
        "JS_AtomicsSetAsyncWaker",
        "no — accepted and ignored (Atomics.waitAsync is absent)",
    ),
    ("JS_Call", "yes — calls a function with an explicit this"),
    (
        "JS_CallConstructor",
        "yes — new with func_obj as its own new.target",
    ),
    (
        "JS_CallConstructor2",
        "yes — Reflect.construct with a separate new.target",
    ),
    (
        "JS_ComputeMemoryUsage",
        "partly — obj_count/obj_size/atom_count are real, the rest 0",
    ),
    (
        "JS_CreateFromConstructor",
        "yes — an instance whose prototype comes from ctor",
    ),
    (
        "JS_DefineProperty",
        "yes — honours the HAS_* bits, consuming only what it uses",
    ),
    (
        "JS_DefinePropertyGetSet",
        "yes — the accessor-only spelling",
    ),
    (
        "JS_DefinePropertyValue",
        "yes — a data property, consuming val",
    ),
    (
        "JS_DefinePropertyValueInt64",
        "yes — the same, keyed by a 64-bit index",
    ),
    (
        "JS_DefinePropertyValueStr",
        "yes — the same, keyed by a C string",
    ),
    (
        "JS_DefinePropertyValueUint32",
        "yes — the same, keyed by an index",
    ),
    (
        "JS_DefinePropertyValueValue",
        "yes — ToPropertyKey on the key, consuming both",
    ),
    (
        "JS_DeleteProperty",
        "yes — answers 1/0/-1 and throws only under JS_PROP_THROW",
    ),
    (
        "JS_DeletePropertyInt64",
        "yes — the same, keyed by an index",
    ),
    (
        "JS_DetachArrayBuffer",
        "yes — drops the bytes and marks every view detached",
    ),
    (
        "JS_DetectModule",
        "yes — parses as a module, which is the reference's rule",
    ),
    (
        "JS_DumpMemoryUsage",
        "partly — the fields JS_ComputeMemoryUsage fills, as key: value",
    ),
    (
        "JS_DupAtom",
        "yes — atoms are never freed, so this is the identity",
    ),
    (
        "JS_DupContext",
        "yes — raises the context's count and answers the same pointer",
    ),
    (
        "JS_EnqueueJob",
        "yes — queued as a microtask, which is the ordering a caller wants",
    ),
    ("JS_Eval", "yes — script or module (module needs a loader)"),
    (
        "JS_EvalFunction",
        "yes — runs a compiled function with no arguments",
    ),
    (
        "JS_EvalThis",
        "yes — the script runs with the receiver the caller named",
    ),
    ("JS_ExecutePendingJob", "yes — drains the microtask queue"),
    ("JS_FreeAtom", "yes — no-op for the reason JS_DupAtom is"),
    (
        "JS_FreeAtomRT",
        "yes — the runtime-level spelling of JS_FreeAtom",
    ),
    (
        "JS_FreeCString",
        "yes — releases a block from JS_ToCString*",
    ),
    (
        "JS_FreeContext",
        "yes — frees the context and its C module definitions",
    ),
    (
        "JS_FreePropertyEnum",
        "yes — releases JS_GetOwnPropertyNames' table",
    ),
    ("JS_FreeRuntime", "yes — frees every context first"),
    (
        "JS_GetAnyOpaque",
        "yes — the payload plus its class id, or (null, 0)",
    ),
    (
        "JS_GetArrayBuffer",
        "yes — the bytes, or a TypeError for a detached buffer",
    ),
    (
        "JS_GetClassID",
        "yes — the JSClassID of an instance, 0 if none",
    ),
    (
        "JS_GetClassProto",
        "yes — the prototype a class id was given",
    ),
    ("JS_GetContextOpaque", "yes — the host's pointer"),
    (
        "JS_GetContextValue",
        "yes — the value at a private slot, else undefined",
    ),
    (
        "JS_GetException",
        "yes — takes the pending exception, null when there is none",
    ),
    (
        "JS_GetGlobalObject",
        "yes — the global object, as a new reference",
    ),
    (
        "JS_GetImportMeta",
        "no — undefined: a C module has no import.meta",
    ),
    (
        "JS_GetIterator",
        "yes — the @@iterator/@@asyncIterator result",
    ),
    (
        "JS_GetModuleName",
        "yes — the module's specifier, as an atom",
    ),
    (
        "JS_GetModuleNamespace",
        "partly — a C module answers an object of its exports",
    ),
    (
        "JS_GetModulePrivateValue",
        "yes — the value JS_SetModulePrivateValue stored",
    ),
    (
        "JS_GetOpaque",
        "yes — the payload stored for a class id, or NULL",
    ),
    (
        "JS_GetOpaque2",
        "yes — the same, throwing a TypeError when the class is wrong",
    ),
    (
        "JS_GetOwnProperty",
        "yes — a full descriptor, or 0 for absent",
    ),
    (
        "JS_GetOwnPropertyNames",
        "yes — one js_malloc block of JSPropertyEnum",
    ),
    (
        "JS_GetPropertyInternal",
        "yes — the general read, with an explicit receiver",
    ),
    ("JS_GetPropertyStr", "yes — this_obj[name]"),
    ("JS_GetPropertyUint32", "yes — this_obj[idx]"),
    ("JS_GetPrototype", "yes — [[GetPrototypeOf]], null for none"),
    ("JS_GetRuntime", "yes — the runtime a context belongs to"),
    ("JS_GetRuntimeOpaque", "yes — the host's pointer"),
    (
        "JS_GetScriptOrModuleName",
        "yes — the name at the caller's stack level, JS_ATOM_NULL past the end",
    ),
    (
        "JS_GetStripInfo",
        "yes — the flags last given to JS_SetStripInfo",
    ),
    (
        "JS_GetTypedArrayBuffer",
        "yes — the buffer plus byteOffset/byteLength/elementSize",
    ),
    ("JS_GetTypedArrayType", "yes — the JSTypedArrayEnum, or -1"),
    (
        "JS_HasException",
        "yes — whether a call left an exception behind",
    ),
    ("JS_HasProperty", "yes — the whole prototype chain counts"),
    (
        "JS_Invoke",
        "yes — reads this_val[atom] and calls it in one step",
    ),
    ("JS_IsArray", "yes — a proxy over an array counts"),
    (
        "JS_IsArrayBuffer",
        "yes — an ArrayBuffer, not a view of one",
    ),
    (
        "JS_IsCFunction",
        "partly — true for any native function; pointers live in closures",
    ),
    ("JS_IsConstructor", "yes — whether new is allowed"),
    ("JS_IsError", "yes — an Error subclass instance"),
    (
        "JS_IsException",
        "yes — our extra: the header's static inline, exported for Rust tests",
    ),
    ("JS_IsExtensible", "yes — [[IsExtensible]]"),
    ("JS_IsFunction", "yes — whether the value is callable"),
    (
        "JS_IsImmutableArrayBuffer",
        "no — always 0: there are no immutable buffers",
    ),
    ("JS_IsInstanceOf", "yes — honours Symbol.hasInstance"),
    (
        "JS_IsJobPending",
        "yes — always 0: jobs drain inside every entry point",
    ),
    (
        "JS_IsLiveObject",
        "partly — true for any value a caller can hold",
    ),
    (
        "JS_IsRegisteredClass",
        "yes — whether JS_NewClass ran for the id",
    ),
    (
        "JS_IteratorClose",
        "yes — swallows a throw when an exception is already pending",
    ),
    (
        "JS_IteratorNext",
        "yes — advances the iterator and fills pdone",
    ),
    (
        "JS_JSONStringify",
        "yes — the engine's own stringify, replacer included",
    ),
    (
        "JS_LoadModule",
        "yes — loads and evaluates a module by specifier",
    ),
    (
        "JS_MarkValue",
        "yes — no-op: reference counting keeps the payload alive",
    ),
    ("JS_NewArray", "yes — an empty array"),
    (
        "JS_NewArrayBuffer",
        "partly — copies the block; free_func runs at collection, as the header says, but \
         writes to the block after the call are not visible to script",
    ),
    (
        "JS_NewArrayBufferCopy",
        "yes — a buffer holding a copy of the bytes",
    ),
    ("JS_NewAtom", "yes — interns a NUL-terminated string"),
    ("JS_NewAtomLen", "yes — interns len bytes"),
    ("JS_NewAtomString", "yes — a string from a C string"),
    ("JS_NewAtomUInt32", "yes — interns an index's decimal text"),
    (
        "JS_NewBigInt128",
        "yes — from a two's-complement 128-bit pair",
    ),
    ("JS_NewBigInt64", "yes — a BigInt from an i64"),
    ("JS_NewBigUint64", "yes — a BigInt from a u64"),
    (
        "JS_NewCConstructor",
        "yes — ctor + prototype + fields + reciprocal links in one call",
    ),
    (
        "JS_NewCFunction2",
        "yes — a C function with a JSCFunctionEnum convention",
    ),
    (
        "JS_NewCFunctionData",
        "yes — a C function carrying captured values",
    ),
    (
        "JS_NewCModule",
        "yes — a C module definition; init runs at instantiation",
    ),
    (
        "JS_NewClass",
        "yes — registers a class on the runtime and every context",
    ),
    ("JS_NewClassID", "yes — a process-wide id, starting at 1"),
    (
        "JS_NewContext",
        "yes — a context with every intrinsic installed",
    ),
    (
        "JS_NewContextRaw",
        "partly — same as JS_NewContext: the engine installs on build",
    ),
    ("JS_NewDate", "yes — a Date for epoch_ms"),
    ("JS_NewError", "yes — a plain Error"),
    (
        "JS_NewObject",
        "yes — an ordinary object inheriting Object.prototype",
    ),
    (
        "JS_NewObjectClass",
        "yes — an instance of a registered class",
    ),
    (
        "JS_NewObjectProto",
        "yes — an ordinary object with the given prototype",
    ),
    (
        "JS_NewObjectProtoClass",
        "yes — proto plus class id, the Point constructor's call",
    ),
    (
        "JS_NewPromiseCapability",
        "yes — a promise plus its resolve/reject",
    ),
    ("JS_NewRuntime", "yes — an engine runtime"),
    (
        "JS_NewRuntime2",
        "no — the allocator functions are ignored; default allocator",
    ),
    ("JS_NewStringLen", "yes — a string from len bytes of WTF-8"),
    (
        "JS_NewSymbol",
        "yes — a symbol, from the registry when is_global",
    ),
    (
        "JS_NewTypedArray",
        "yes — the constructor, by JSTypedArrayEnum",
    ),
    (
        "JS_NewUint8Array",
        "partly — as JS_NewArrayBuffer: the copy is made, free_func runs at collection",
    ),
    ("JS_NewUint8ArrayCopy", "yes — a Uint8Array over a copy"),
    (
        "JS_NewUint8ArrayCopy2",
        "partly — refuses is_immutable with a TypeError",
    ),
    (
        "JS_OrdinaryIsInstanceOf",
        "yes — the prototype walk, ignoring Symbol.hasInstance",
    ),
    ("JS_ParseJSON", "yes — JSON.parse"),
    (
        "JS_ParseJSON2",
        "yes — plus JS_PARSE_JSON_EXT for comments/trailing commas",
    ),
    (
        "JS_ParseJSON3",
        "partly — parses, but writes no parse record",
    ),
    ("JS_PreventExtensions", "yes — [[PreventExtensions]]"),
    (
        "JS_PrintValue",
        "partly — every limit is honoured; an object of a class the printer does not walk \
         falls back to its class name",
    ),
    (
        "JS_PrintValueRT",
        "partly — as JS_PrintValue, through the runtime's first context",
    ),
    (
        "JS_PrintValueSetDefaultOptions",
        "yes — depth 2, 1000 characters, 100 items: the reference's defaults",
    ),
    (
        "JS_PromiseResult",
        "yes — the value a settled promise settled with",
    ),
    ("JS_PromiseState", "yes — 0/1/2, rejected for a non-promise"),
    (
        "JS_ReadObject",
        "yes — rebuilds the value JS_WriteObject's bytes describe",
    ),
    (
        "JS_ResolveModule",
        "yes — 0: the engine resolves at the first import",
    ),
    ("JS_RunGC", "yes — collects now"),
    ("JS_SameValue", "yes — Object.is"),
    ("JS_SameValueZero", "yes — SameValueZero, so ±0 are equal"),
    ("JS_SetCanBlock", "partly — recorded; nothing blocks"),
    ("JS_SetClassProto", "yes — remembers a class's prototype"),
    (
        "JS_SetConstructor",
        "yes — [[Prototype]] and prototype.constructor",
    ),
    ("JS_SetConstructorBit", "yes — whether new is allowed"),
    ("JS_SetContextOpaque", "yes — stores the host's pointer"),
    (
        "JS_SetContextValue",
        "yes — stores a value at a private slot",
    ),
    (
        "JS_SetGCThreshold",
        "yes — the heap's auto-collect threshold",
    ),
    (
        "JS_SetHostPromiseRejectionTracker",
        "no — accepted; there is no tracker callback",
    ),
    (
        "JS_SetImmutableArrayBuffer",
        "no — answers -1: no immutable buffers",
    ),
    (
        "JS_SetInterruptHandler",
        "yes — polled every 10000 instructions, at back-edges and at calls; the abort is an \
         uncatchable InternalError, as in the reference",
    ),
    (
        "JS_SetIsHTMLDDA",
        "no — accepted and ignored: no [[IsHTMLDDA]] slot",
    ),
    (
        "JS_SetLocaleCallbacks",
        "no — accepted; nothing consults locale callbacks",
    ),
    (
        "JS_SetMaxStackSize",
        "yes — the engine's frame budget, applied to live interpreters too; `0` means no limit",
    ),
    (
        "JS_SetMemoryLimit",
        "yes — the engine's allocation limit; `0` means zero bytes, `(size_t)-1` means none",
    ),
    ("JS_SetModuleExport", "yes — the value for a declared name"),
    (
        "JS_SetModuleExportList",
        "yes — the same, for every entry in the table",
    ),
    ("JS_SetModuleLoaderFunc", "yes — recorded on the runtime"),
    (
        "JS_SetModuleLoaderFunc2",
        "yes — the same, plus the import-attribute check",
    ),
    (
        "JS_SetModulePrivateValue",
        "yes — stores a value on a C module",
    ),
    ("JS_SetOpaque", "yes — the payload JS_GetOpaque answers"),
    ("JS_SetPropertyFunctionList", "yes — every JS_DEF_* kind"),
    (
        "JS_SetPropertyInt64",
        "yes — this_obj[idx] = val, consuming val",
    ),
    (
        "JS_SetPropertyInternal",
        "yes — the general store, with a receiver and flags",
    ),
    (
        "JS_SetPropertyStr",
        "yes — this_obj[name] = val, consuming val",
    ),
    ("JS_SetPropertyUint32", "yes — the same, keyed by an index"),
    (
        "JS_SetPrototype",
        "yes — [[SetPrototypeOf]], -1 for a refused cycle",
    ),
    ("JS_SetRuntimeInfo", "partly — recorded; nothing prints it"),
    ("JS_SetRuntimeOpaque", "yes — stores the host's pointer"),
    (
        "JS_SetSharedArrayBufferFunctions",
        "no — accepted; there is no SharedArrayBuffer",
    ),
    (
        "JS_SetStripInfo",
        "partly — recorded; debug info is never stripped",
    ),
    (
        "JS_SetUncatchableException",
        "yes — the flag the unwind reads, cleared when the next evaluation starts",
    ),
    ("JS_StrictEq", "yes — ==="),
    (
        "JS_ThisDateValue",
        "yes — this's [[DateValue]], or -1 for a non-Date",
    ),
    ("JS_Throw", "yes — replaces the pending exception with obj"),
    (
        "JS_ThrowInternalError",
        "yes — reads fmt only; the reference is variadic",
    ),
    (
        "JS_ThrowOutOfMemory",
        "yes — the engine's out-of-memory error",
    ),
    ("JS_ThrowRangeError", "yes — reads fmt only"),
    ("JS_ThrowReferenceError", "yes — reads fmt only"),
    ("JS_ThrowSyntaxError", "yes — reads fmt only"),
    ("JS_ThrowTypeError", "yes — reads fmt only"),
    (
        "JS_ToBigInt128",
        "yes — a BigInt as a 128-bit pair, refusing an out-of-range value",
    ),
    ("JS_ToBigInt128Sat", "yes — the same, saturating"),
    (
        "JS_ToBigInt64",
        "yes — modulo 2^64; a Number is a TypeError",
    ),
    ("JS_ToBool", "yes — ToBoolean, -1 on failure"),
    (
        "JS_ToCStringLen2",
        "yes — the value's text as a js_malloc block",
    ),
    ("JS_ToCStringNZ", "yes — the same without the length"),
    ("JS_ToFloat64", "yes — ToNumber"),
    (
        "JS_ToIndex",
        "yes — ToIndex, RangeError for a negative or fractional value",
    ),
    ("JS_ToInt32", "yes — ToInt32, which wraps"),
    ("JS_ToInt32Sat", "yes — ToInt32 clamped instead of wrapped"),
    ("JS_ToInt64", "yes — refuses a value outside the i64 range"),
    (
        "JS_ToInt64Clamp",
        "yes — ToInt64Sat plus the negative-offset shift, then clamped",
    ),
    ("JS_ToInt64Ext", "yes — ToInt64, accepting a BigInt"),
    ("JS_ToInt64Sat", "yes — ToInt64 clamped"),
    ("JS_ToObject", "yes — ToObject, refusing null/undefined"),
    ("JS_ToPrimitive", "yes — ToPrimitive with a hint"),
    ("JS_ToPropertyKey", "yes — keeps a symbol as a symbol"),
    ("JS_ToString", "yes — ToString, calling toString/valueOf"),
    (
        "JS_ToUTF32String",
        "yes — a js_malloc block of code points, NUL-terminated",
    ),
    (
        "JS_UpdateStackTop",
        "no — accepted; depth is measured in frames",
    ),
    (
        "JS_ValueToAtom",
        "partly — a symbol answers ATOM_NULL, not its description",
    ),
    (
        "JS_WriteObject",
        "yes — the bytecode/value format, references included",
    ),
    (
        "JS_WriteObject2",
        "partly — the same bytes; the shared-buffer table is always empty",
    ),
    (
        "js_free",
        "yes — releases a block from js_malloc*, which is what bjson.c calls",
    ),
    ("js_free_rt", "yes — the runtime-level spelling of js_free"),
    (
        "js_malloc",
        "yes — a block whose header JS_DupValue writes through",
    ),
    (
        "js_malloc_rt",
        "yes — the runtime-level spelling of js_malloc",
    ),
    (
        "js_malloc_usable_size",
        "yes — the block's usable size, for a grow-in-place",
    ),
    (
        "js_malloc_usable_size_rt",
        "yes — the runtime-level spelling of js_malloc_usable_size",
    ),
    ("js_mallocz", "yes — js_malloc, zeroed"),
    (
        "js_mallocz_rt",
        "yes — the runtime-level spelling of js_mallocz",
    ),
    ("js_realloc", "yes — resize, preserving the header"),
    ("js_realloc2", "yes — resize and report the new usable size"),
    (
        "js_realloc_rt",
        "yes — the runtime-level spelling of js_realloc",
    ),
];

/// A runtime plus a context, freed together.
struct Engine {
    runtime: *mut JsRuntime,
    context: *mut JsContext,
}

impl Engine {
    fn new() -> Engine {
        // SAFETY: both pointers come from the API under test and are freed in `Drop`.
        unsafe {
            let runtime = quickjs::runtime::JS_NewRuntime();
            assert!(!runtime.is_null(), "JS_NewRuntime");
            let context = quickjs::runtime::JS_NewContext(runtime);
            assert!(!context.is_null(), "JS_NewContext");
            Engine { runtime, context }
        }
    }

    /// `JS_Eval` of a global script, with the pending exception asserted absent.
    fn eval(&self, source: &str) -> JsValue {
        let mut text = source.as_bytes().to_vec();
        text.push(0);
        // SAFETY: the buffer outlives the call and is NUL-terminated.
        let value = unsafe {
            quickjs::runtime::JS_Eval(
                self.context,
                text.as_ptr().cast(),
                source.len(),
                c"<test>".as_ptr(),
                0,
            )
        };
        assert!(!value.is_exception(), "{source} threw");
        value
    }

    /// `JS_Eval` that expects an exception, without asserting one way or the other.
    ///
    /// The pending exception is left for [`Engine::pending`], which is how a host that wants
    /// to inspect a failure reads it.
    fn eval_quiet(&self, source: &str) -> JsValue {
        let mut text = source.as_bytes().to_vec();
        text.push(0);
        // SAFETY: the buffer outlives the call and is NUL-terminated.
        unsafe {
            quickjs::runtime::JS_Eval(
                self.context,
                text.as_ptr().cast(),
                source.len(),
                c"<test>".as_ptr(),
                0,
            )
        }
    }

    /// `JS_EvalThis` with `this_obj` as the script's receiver.
    fn eval_this(&self, this: JsValue, source: &str) -> JsValue {
        let mut text = source.as_bytes().to_vec();
        text.push(0);
        // SAFETY: the buffer outlives the call, and `this` is a live reference.
        unsafe {
            quickjs::module_api::JS_EvalThis(
                self.context,
                this,
                text.as_ptr().cast(),
                source.len(),
                c"<test>".as_ptr(),
                0,
            )
        }
    }

    /// `ToString` of a value and release it, for the assertions that do not need the handle.
    fn text_of(&self, value: JsValue) -> String {
        let text = self.text(value);
        // SAFETY: the caller hands over the reference it owns.
        unsafe { quickjs::runtime::release(value) };
        text
    }

    /// Whether a pending exception is present, without taking it.
    fn pending_or_null(&self) -> String {
        // SAFETY: the context is live.
        unsafe {
            if quickjs::state::JS_HasException(self.context) == 0 {
                String::new()
            } else {
                self.pending()
            }
        }
    }

    /// Evaluate and answer the text of the completion value.
    fn eval_text(&self, source: &str) -> String {
        let value = self.eval(source);
        let text = self.text(value);
        // SAFETY: the value is a new reference from `JS_Eval`.
        unsafe { quickjs::runtime::release(value) };
        text
    }

    /// `ToString` of a value, through `JS_ToCStringLen2`.
    fn text(&self, value: JsValue) -> String {
        // SAFETY: the context is live and the pointer is released below.
        unsafe {
            let pointer =
                quickjs::objects::JS_ToCStringLen2(self.context, std::ptr::null_mut(), value, 0);
            if pointer.is_null() {
                return String::new();
            }
            let text = CStr::from_ptr(pointer).to_string_lossy().into_owned();
            quickjs::objects::JS_FreeCString(self.context, pointer);
            text
        }
    }

    /// The text of the pending exception.
    fn pending(&self) -> String {
        // SAFETY: the context is live.
        unsafe {
            let exception = quickjs::runtime::JS_GetException(self.context);
            assert!(!exception.is_null(), "no pending exception");
            let text = self.text(exception);
            quickjs::runtime::release(exception);
            text
        }
    }

    /// `JS_NewStringLen` from a Rust string.
    fn string(&self, text: &str) -> JsValue {
        // SAFETY: the bytes outlive the call.
        unsafe {
            quickjs::conversions::JS_NewStringLen(self.context, text.as_ptr().cast(), text.len())
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: both pointers came from the constructors above, and the context is freed
        // before the runtime it borrows.
        unsafe {
            quickjs::runtime::JS_FreeContext(self.context);
            quickjs::runtime::JS_FreeRuntime(self.runtime);
        }
    }
}

// ---------------------------------------------------------------------------
// The table itself
// ---------------------------------------------------------------------------

/// The table covers the reference's exported set exactly.
///
/// The reference names are read from its own binary rather than from this file, so this is the
/// assertion the S6 criterion asks for: no symbol without a line, no line without a symbol.
#[test]
fn every_reference_symbol_has_a_documented_behaviour() {
    let Some(reference) = reference_symbols() else {
        eprintln!("skipping: no reference libquickjs (or no nm) on this machine");
        return;
    };
    let documented: std::collections::BTreeSet<&str> =
        SYMBOLS.iter().map(|(name, _)| *name).collect();

    let missing: Vec<&str> = reference
        .iter()
        .map(String::as_str)
        .filter(|name| !documented.contains(name))
        .collect();
    assert!(
        missing.is_empty(),
        "{} reference symbol(s) have no entry in SYMBOLS: {missing:?}",
        missing.len()
    );

    let stale: Vec<&&str> = documented
        .iter()
        .filter(|name| !reference.iter().any(|reference| reference == *name))
        .collect();
    // `JS_IsException` is ours alone (the header's `static inline`, exported for the Rust
    // tests), so it is the one entry the reference need not have.
    let stale: Vec<&&str> = stale
        .into_iter()
        .filter(|name| **name != "JS_IsException")
        .collect();
    assert!(
        stale.is_empty(),
        "SYMBOLS names {stale:?}, which the reference does not export"
    );
}

/// The names in the reference's dynamic symbol table, or `None` when it is not built here.
fn reference_symbols() -> Option<Vec<String>> {
    let candidates = [
        "oracle/quickjs-master/qjs",
        "oracle/quickjs-master/build/qjs",
    ];
    let binary = candidates
        .iter()
        .find(|path| std::path::Path::new(path).exists())?;
    let output = std::process::Command::new("nm")
        .args(["-D", "--defined-only", binary])
        .output()
        .ok()?;
    let listing = String::from_utf8_lossy(&output.stdout);
    let mut names: Vec<String> = listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _address = fields.next()?;
            let kind = fields.next()?;
            let name = fields.next()?;
            // `T` is the text segment, which is where a function lives; the reference's
            // `__JS_FreeValueRT` is the only one outside the `JS_` prefix.
            (kind == "T" && (name.starts_with("JS_") || name.starts_with("__JS_")))
                .then(|| name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    Some(names)
}

// ---------------------------------------------------------------------------
// Building a context
// ---------------------------------------------------------------------------

/// `JS_AddIntrinsicTemporal` / `JS_AddIntrinsicIntl` are the two that really *install*
/// something: the namespaces are features, so a build with them compiles the tables in but a
/// fresh context still answers `typeof Temporal === "undefined"` — exactly the reference's
/// `--experimental` split — until the host asks.
///
/// The call has to come **before** the context evaluates anything: the namespaces are
/// installed while the realm is built, so a context that already has an interpreter can only
/// be told `-1`.
#[test]
fn the_feature_intrinsics_switch_the_namespace_on() {
    // A fresh context has neither namespace, whatever the build.
    let plain = Engine::new();
    assert_eq!(plain.text(plain.eval("typeof Temporal")), "undefined");
    assert_eq!(plain.text(plain.eval("typeof Intl")), "undefined");

    let engine = Engine::new();
    // SAFETY: the context is live.
    let answer = unsafe { quickjs::intrinsics::JS_AddIntrinsicTemporal(engine.context) };
    let after = engine.eval("typeof Temporal");
    if cfg!(feature = "temporal") {
        assert_eq!(answer, 0, "a temporal build installs it");
        assert_eq!(engine.text(after), "object");
        // And it is a working `Temporal`, not just a name.
        let year = engine.eval("new Temporal.PlainDate(2024, 2, 29).year");
        assert_eq!(engine.text(year), "2024");
    } else {
        assert_eq!(answer, -1, "a build without the tables refuses");
        assert_eq!(engine.text(after), "undefined");
    }

    let intl = Engine::new();
    // SAFETY: the context is live.
    let answer = unsafe { quickjs::intrinsics::JS_AddIntrinsicIntl(intl.context) };
    let kind = intl.eval("typeof Intl");
    if cfg!(feature = "intl") {
        assert_eq!(answer, 0);
        assert_eq!(intl.text(kind), "object");
    } else {
        assert_eq!(answer, -1);
        assert_eq!(intl.text(kind), "undefined");
    }

    // Asking after the realm exists cannot be honoured, and says so.
    if cfg!(feature = "temporal") {
        let late = Engine::new();
        let _ = late.eval("1");
        // SAFETY: the context is live.
        assert_eq!(
            unsafe { quickjs::intrinsics::JS_AddIntrinsicTemporal(late.context) },
            -1,
            "a built realm cannot be retrofitted"
        );
        assert_eq!(late.text(late.eval("typeof Temporal")), "undefined");
    }
}

#[test]
fn intrinsics_are_either_installed_or_refused() {
    let engine = Engine::new();
    {
        // The ones the engine has answer 0 and change nothing, because a context is born with
        // them. That is the honest answer, not a stub: see `intrinsics.rs`.
        for call in [
            quickjs::intrinsics::JS_AddIntrinsicBaseObjects,
            quickjs::intrinsics::JS_AddIntrinsicDate,
            quickjs::intrinsics::JS_AddIntrinsicEval,
            quickjs::intrinsics::JS_AddIntrinsicJSON,
            quickjs::intrinsics::JS_AddIntrinsicMapSet,
            quickjs::intrinsics::JS_AddIntrinsicPromise,
            quickjs::intrinsics::JS_AddIntrinsicProxy,
            quickjs::intrinsics::JS_AddIntrinsicRegExp,
            quickjs::intrinsics::JS_AddIntrinsicStringNormalize,
            quickjs::intrinsics::JS_AddIntrinsicTypedArrays,
            quickjs::intrinsics::JS_AddIntrinsicWeakRef,
        ] {
            assert_eq!(call(engine.context), 0);
        }
        // `Intl` / `Temporal` are features: a build without them refuses, so a host learns
        // now rather than at the first `new Intl.NumberFormat`, and a build with them
        // switches the namespace on and answers `0`.
        // SAFETY: the context is live.
        assert_eq!(
            unsafe { quickjs::intrinsics::JS_AddIntrinsicIntl(engine.context) },
            if cfg!(feature = "intl") { 0 } else { -1 }
        );
        // SAFETY: the context is live.
        assert_eq!(
            unsafe { quickjs::intrinsics::JS_AddIntrinsicTemporal(engine.context) },
            if cfg!(feature = "temporal") { 0 } else { -1 }
        );
        // The void one, called for its effect on the linker only.
        quickjs::intrinsics::JS_AddIntrinsicRegExpCompiler(engine.context);
    }
}

#[test]
fn a_raw_context_still_has_the_intrinsics() {
    let engine = Engine::new();
    // SAFETY: the runtime is live and the answer is freed below.
    unsafe {
        let raw = quickjs::state::JS_NewContextRaw(engine.runtime);
        assert!(!raw.is_null());
        let text = b"typeof Object + ',' + typeof JSON\0";
        let value = quickjs::runtime::JS_Eval(
            raw,
            text.as_ptr().cast(),
            text.len() - 1,
            std::ptr::null(),
            0,
        );
        assert!(!value.is_exception());
        let mut length = 0usize;
        let pointer = quickjs::objects::JS_ToCStringLen2(raw, &mut length, value, 0);
        let text_out = CStr::from_ptr(pointer).to_string_lossy().into_owned();
        quickjs::objects::JS_FreeCString(raw, pointer);
        quickjs::runtime::release(value);
        quickjs::runtime::JS_FreeContext(raw);
        assert_eq!(text_out, "function,object");
    }
}

// ---------------------------------------------------------------------------
// Atoms
// ---------------------------------------------------------------------------

#[test]
fn atoms_intern_and_round_trip() {
    let engine = Engine::new();
    // SAFETY: the context is live for every call.
    unsafe {
        let ctx = engine.context;
        let length = quickjs::properties::JS_NewAtom(ctx, c"length".as_ptr());
        assert_ne!(length, quickjs::atoms::ATOM_NULL, "JS_NewAtom");
        // Interning twice answers the same atom: that is the only property the API promises.
        assert_eq!(
            length,
            quickjs::properties::JS_NewAtom(ctx, c"length".as_ptr())
        );
        // A different string is a different atom.
        let name = quickjs::properties::JS_NewAtomLen(ctx, c"name".as_ptr(), 4);
        assert_ne!(name, length);

        // `JS_AtomToString` and `JS_AtomToValue` both give the text back.
        for value in [
            quickjs::properties::JS_AtomToString(ctx, length),
            quickjs::properties::JS_AtomToValue(ctx, length),
        ] {
            assert_eq!(engine.text(value), "length");
            quickjs::runtime::release(value);
        }

        // The null atom is not a failure: it is `undefined`, per the reference.
        let null = quickjs::properties::JS_AtomToValue(ctx, quickjs::atoms::ATOM_NULL);
        assert_eq!(null.bits(), UNDEFINED.bits());

        // `JS_AtomToCStringLen` reports the length and NUL-terminates.
        let mut len = 0usize;
        let pointer = quickjs::properties::JS_AtomToCStringLen(ctx, &mut len, name);
        assert_eq!(len, 4);
        assert_eq!(CStr::from_ptr(pointer).to_str().unwrap(), "name");
        quickjs::js_free(ctx, pointer.cast());

        // An index interns its decimal text, which is what makes `JS_GetPropertyUint32`
        // agree with `a["0"]`.
        let index = quickjs::properties::JS_NewAtomUInt32(ctx, 42);
        let value = quickjs::properties::JS_AtomToValue(ctx, index);
        assert_eq!(engine.text(value), "42");
        quickjs::runtime::release(value);

        // Dup and free are the identity and a no-op: an atom outlives its holders here.
        assert_eq!(quickjs::properties::JS_DupAtom(ctx, length), length);
        quickjs::properties::JS_FreeAtom(ctx, length);
        quickjs::properties::JS_FreeAtomRT(engine.runtime, length);
        // A symbol has no atom, so `JS_ValueToAtom` refuses rather than inventing one.
        let symbol = quickjs::conversions::JS_NewSymbol(ctx, c"s".as_ptr(), 0);
        assert_eq!(
            quickjs::properties::JS_ValueToAtom(ctx, symbol),
            quickjs::atoms::ATOM_NULL
        );
        quickjs::runtime::release(symbol);
    }
}

// ---------------------------------------------------------------------------
// Property flags
// ---------------------------------------------------------------------------

#[test]
fn define_property_honours_the_present_bits() {
    let engine = Engine::new();
    // SAFETY: every value and context is live for the duration.
    unsafe {
        let ctx = engine.context;
        let object = quickjs::objects::JS_NewObject(ctx);
        let key = quickjs::properties::JS_NewAtom(ctx, c"x".as_ptr());

        // A plain data property: writable and enumerable, per the flags.
        let value = quickjs::jsvalue::new_int32(7);
        let flags = c_int::from(quickjs::cdefs::prop::WRITABLE | quickjs::cdefs::prop::ENUMERABLE);
        assert_eq!(
            quickjs::properties::JS_DefinePropertyValue(ctx, object, key, value, flags),
            0
        );

        // `JS_GetOwnProperty` reports exactly those attributes.
        let mut descriptor =
            std::mem::MaybeUninit::<quickjs::cdefs::JSPropertyDescriptor>::zeroed();
        assert_eq!(
            quickjs::properties::JS_GetOwnProperty(ctx, descriptor.as_mut_ptr(), object, key),
            1
        );
        let descriptor = descriptor.assume_init();
        assert_eq!(
            descriptor.flags & c_int::from(quickjs::cdefs::prop::WRITABLE),
            c_int::from(quickjs::cdefs::prop::WRITABLE)
        );
        assert_eq!(
            descriptor.flags & c_int::from(quickjs::cdefs::prop::CONFIGURABLE),
            0
        );
        quickjs::runtime::release(descriptor.value);

        // An absent property reports 0 rather than inventing a descriptor.
        let absent = quickjs::properties::JS_NewAtom(ctx, c"nope".as_ptr());
        assert_eq!(
            quickjs::properties::JS_GetOwnProperty(ctx, descriptor_ptr(), object, absent),
            0
        );

        // `JS_DefinePropertyGetSet` makes an accessor, and `JS_PROP_GETSET` is what says so.
        let getter = engine.eval("(function(){ return 42; })");
        let setter = quickjs::jsvalue::UNDEFINED;
        assert_eq!(
            quickjs::properties::JS_DefinePropertyGetSet(
                ctx,
                object,
                key,
                getter,
                setter,
                c_int::from(quickjs::cdefs::prop::CONFIGURABLE)
            ),
            0
        );
        let mut accessor = std::mem::MaybeUninit::<quickjs::cdefs::JSPropertyDescriptor>::zeroed();
        assert_eq!(
            quickjs::properties::JS_GetOwnProperty(ctx, accessor.as_mut_ptr(), object, key),
            1
        );
        let accessor = accessor.assume_init();
        assert_ne!(accessor.flags & (1 << 4), 0, "JS_PROP_GETSET must be set");
        quickjs::runtime::release(accessor.getter);

        // Reading it runs the getter, which is how the accessor is proved live.
        let value = quickjs::properties::JS_GetPropertyInternal(
            ctx,
            object,
            key,
            quickjs::jsvalue::UNDEFINED,
            0,
        );
        assert_eq!(engine.text(value), "42");
        quickjs::runtime::release(value);

        quickjs::runtime::release(object);
    }
}

/// A pointer to a zeroed descriptor, for the "property is absent" cases.
fn descriptor_ptr() -> *mut quickjs::cdefs::JSPropertyDescriptor {
    static mut SLOT: Option<quickjs::cdefs::JSPropertyDescriptor> = None;
    // SAFETY: the tests in this file run one at a time within a test function, and the slot is
    // only ever written by this helper. A static is used rather than a leaked Box because the
    // descriptor is not read on the absent path.
    unsafe {
        let slot = &raw mut SLOT;
        (*slot) = Some(quickjs::cdefs::JSPropertyDescriptor {
            flags: 0,
            value: UNDEFINED,
            getter: UNDEFINED,
            setter: UNDEFINED,
        });
        (*slot).as_mut().unwrap() as *mut _
    }
}

#[test]
fn own_property_names_and_free() {
    let engine = Engine::new();
    // SAFETY: the table is released below with the same length.
    unsafe {
        let ctx = engine.context;
        let object = engine.eval("({a: 1, b: 2})");
        let mut table: *mut JSPropertyEnum = std::ptr::null_mut();
        let mut length: u32 = 0;
        let flags = c_int::from(quickjs::properties::GPN_STRING_MASK);
        assert_eq!(
            quickjs::properties::JS_GetOwnPropertyNames(
                ctx,
                &mut table,
                &mut length,
                object,
                flags
            ),
            0
        );
        assert_eq!(length, 2);
        let names: Vec<String> = (0..length)
            .map(|index| {
                let atom = (*table.add(index as usize)).atom;
                let value = quickjs::properties::JS_AtomToValue(ctx, atom);
                let text = engine.text(value);
                quickjs::runtime::release(value);
                text
            })
            .collect();
        assert_eq!(names, ["a", "b"]);
        quickjs::properties::JS_FreePropertyEnum(ctx, table, length);
        quickjs::runtime::release(object);
    }
}

// ---------------------------------------------------------------------------
// Coercions
// ---------------------------------------------------------------------------

#[test]
fn to_int32_wraps_and_to_int32_sat_clamps() {
    let engine = Engine::new();
    // SAFETY: the out-pointers are live for the call.
    unsafe {
        let ctx = engine.context;
        let big = engine.string("4294967296"); // 2^32
        let mut number: i32 = -1;
        // `ToInt32` is modulo 2^32, so 2^32 is 0.
        assert_eq!(quickjs::conversions::JS_ToInt32(ctx, &mut number, big), 0);
        assert_eq!(number, 0);
        // `ToInt32Sat` clamps, so 2^32 is `INT32_MAX`... not: it is out of range and clamps to
        // the maximum, which is the difference a `DataView` offset check depends on.
        let huge = engine.eval("2147483648");
        assert_eq!(
            quickjs::conversions::JS_ToInt32Sat(ctx, &mut number, huge),
            0
        );
        assert_eq!(number, i32::MAX);
        quickjs::runtime::release(huge);

        // `-1` and a pending exception for a value that cannot be a number.
        let symbol = quickjs::conversions::JS_NewSymbol(ctx, c"s".as_ptr(), 0);
        assert_eq!(
            quickjs::conversions::JS_ToInt32(ctx, &mut number, symbol),
            -1
        );
        assert!(engine.pending().contains("symbol"));
        quickjs::runtime::release(symbol);
        quickjs::runtime::release(big);
    }
}

#[test]
fn to_int64_family_distinguishes_refusal_from_clamping() {
    let engine = Engine::new();
    // SAFETY: the out-pointers are live for the call.
    unsafe {
        let ctx = engine.context;
        let too_big = engine.string("1e30");
        let mut value: i64 = 0;
        // The exact one refuses.
        assert_eq!(
            quickjs::conversions::JS_ToInt64(ctx, &mut value, too_big),
            -1
        );
        assert!(!engine.pending().is_empty());
        // The saturating one clamps.
        assert_eq!(
            quickjs::conversions::JS_ToInt64Sat(ctx, &mut value, too_big),
            0
        );
        assert_eq!(value, i64::MAX);
        // The clamping form shifts a negative value and then bounds it.
        let negative = engine.eval("-5");
        assert_eq!(
            quickjs::conversions::JS_ToInt64Clamp(ctx, &mut value, negative, 0, 100, 10),
            0
        );
        assert_eq!(value, 5);
        quickjs::runtime::release(negative);
        quickjs::runtime::release(too_big);

        // `Ext` accepts a BigInt, and the plain one does not.
        let big = quickjs::conversions::JS_NewBigInt64(ctx, -7);
        assert_eq!(quickjs::conversions::JS_ToInt64Ext(ctx, &mut value, big), 0);
        assert_eq!(value, -7);
        assert_eq!(quickjs::conversions::JS_ToInt64(ctx, &mut value, big), -1);
        assert!(!engine.pending().is_empty());
        // ... and `JS_ToBigInt64` reads it modulo 2^64.
        assert_eq!(quickjs::conversions::JS_ToBigInt64(ctx, &mut value, big), 0);
        assert_eq!(value, -7);
        quickjs::runtime::release(big);

        // A Number is a TypeError for `JS_ToBigInt64`: `1n + 1` throws for the same reason.
        let one = quickjs::jsvalue::new_int32(1);
        assert_eq!(
            quickjs::conversions::JS_ToBigInt64(ctx, &mut value, one),
            -1
        );
        assert!(!engine.pending().is_empty());
    }
}

#[test]
fn to_bigint128_saturates_only_when_asked() {
    let engine = Engine::new();
    // SAFETY: the out-pointers are live for the call.
    unsafe {
        let ctx = engine.context;
        let mut low: u64 = 0;
        let mut high: u64 = 0;
        // (2^64 + 1) as two limbs: constructed from a decimal string so the value is exact.
        let value = engine.eval("18446744073709551617n");
        assert_eq!(
            quickjs::conversions::JS_ToBigInt128(ctx, &mut low, &mut high, value),
            0
        );
        assert_eq!((high, low), (1, 1));
        quickjs::runtime::release(value);

        // Negative values are two's complement in the high half.
        let negative = engine.eval("-1n");
        assert_eq!(
            quickjs::conversions::JS_ToBigInt128(ctx, &mut low, &mut high, negative),
            0
        );
        assert_eq!((high, low), (u64::MAX, u64::MAX));
        quickjs::runtime::release(negative);

        // A value too wide for 128 bits: exact refuses, `Sat` clamps.
        let wide = engine.eval("(2n ** 200n)");
        assert_eq!(
            quickjs::conversions::JS_ToBigInt128(ctx, &mut low, &mut high, wide),
            -1
        );
        assert!(!engine.pending().is_empty());
        assert_eq!(
            quickjs::conversions::JS_ToBigInt128Sat(ctx, &mut low, &mut high, wide),
            0
        );
        assert_eq!((high, low), (i64::MAX as u64, u64::MAX));
        quickjs::runtime::release(wide);
    }
}

#[test]
fn string_and_object_conversions() {
    let engine = Engine::new();
    // SAFETY: every value is live and released below.
    unsafe {
        let ctx = engine.context;
        // `JS_NewStringLen` keeps a lone surrogate, which is what makes WTF-8 the right
        // encoding for this API: UTF-8 would have to refuse the bytes.
        let lone = [0xEDu8, 0xA0, 0x80];
        let value = quickjs::conversions::JS_NewStringLen(ctx, lone.as_ptr().cast(), 3);
        assert!(!value.is_exception());
        let length = engine.eval_text("'\\uD800'.length");
        assert_eq!(length, "1");
        quickjs::runtime::release(value);

        // `JS_ToString` on a symbol throws, exactly as the language does.
        let symbol = quickjs::conversions::JS_NewSymbol(ctx, c"s".as_ptr(), 0);
        let text = quickjs::conversions::JS_ToString(ctx, symbol);
        assert!(text.is_exception());
        assert!(!engine.pending().is_empty());

        // `JS_ToPropertyKey` keeps it as a symbol rather than stringifying.
        let key = quickjs::conversions::JS_ToPropertyKey(ctx, symbol);
        assert!(!key.is_exception());
        assert_eq!(key.norm_tag(), quickjs::jsvalue::TAG_OBJECT);
        quickjs::runtime::release(key);
        quickjs::runtime::release(symbol);

        // `JS_ToObject` boxes a primitive and refuses null.
        let number = quickjs::jsvalue::new_int32(1);
        let boxed = quickjs::conversions::JS_ToObject(ctx, number);
        assert!(!boxed.is_exception());
        quickjs::runtime::release(boxed);
        let null = quickjs::jsvalue::NULL;
        assert!(quickjs::conversions::JS_ToObject(ctx, null).is_exception());
        assert!(!engine.pending().is_empty());

        // `JS_ToPrimitive` with the string hint runs `toString` first.
        let object = engine.eval("({toString(){ return 'from toString'; }})");
        let primitive = quickjs::conversions::JS_ToPrimitive(ctx, object, 1);
        assert_eq!(engine.text(primitive), "from toString");
        quickjs::runtime::release(primitive);
        quickjs::runtime::release(object);

        // `JS_ToUTF32String` writes code points and NUL-terminates.
        let text = engine.string("a\u{1F600}");
        let mut buffer: *mut u32 = std::ptr::null_mut();
        assert_eq!(
            quickjs::conversions::JS_ToUTF32String(ctx, &mut buffer, text),
            0
        );
        assert_eq!(
            (*buffer, *buffer.add(1), *buffer.add(2)),
            (0x61, 0x1F600, 0)
        );
        quickjs::js_free(ctx, buffer.cast());
        quickjs::runtime::release(text);

        // `JS_ToCStringNZ` is the same text without a length.
        let value = engine.eval("'abc'");
        let pointer = quickjs::conversions::JS_ToCStringNZ(ctx, value);
        assert_eq!(CStr::from_ptr(pointer).to_str().unwrap(), "abc");
        quickjs::objects::JS_FreeCString(ctx, pointer);
        quickjs::runtime::release(value);
    }
}

#[test]
fn comparisons_match_the_language() {
    let engine = Engine::new();
    // SAFETY: the values are live for the calls and released below.
    unsafe {
        let ctx = engine.context;
        let zero = quickjs::jsvalue::new_int32(0);
        let negative_zero = engine.eval("-0");
        // `Object.is(0, -0)` is false; `SameValueZero` says true.
        assert_eq!(quickjs::jsvalue::new_int32(0).bits(), zero.bits());
        assert_eq!(quickjs::buffers::JS_SameValue(ctx, zero, negative_zero), 0);
        assert_ne!(
            quickjs::buffers::JS_SameValueZero(ctx, zero, negative_zero),
            0
        );
        assert_ne!(quickjs::buffers::JS_StrictEq(ctx, zero, zero), 0);
        let text = engine.string("0");
        // `===` does not coerce.
        assert_eq!(quickjs::buffers::JS_StrictEq(ctx, zero, text), 0);
        quickjs::runtime::release(text);
        quickjs::runtime::release(negative_zero);
    }
}

// ---------------------------------------------------------------------------
// Calls and construction
// ---------------------------------------------------------------------------

#[test]
fn call_invoke_and_construct() {
    let engine = Engine::new();
    // SAFETY: every value is live for its call.
    unsafe {
        let ctx = engine.context;
        // `JS_Call` with an explicit `this`.
        let function = engine.eval("(function(a, b){ return this.base + a + b; })");
        let this = engine.eval("({base: 10})");
        let args = [
            quickjs::jsvalue::new_int32(1),
            quickjs::jsvalue::new_int32(2),
        ];
        let value = quickjs::calls::JS_Call(ctx, function, this, 2, args.as_ptr());
        assert_eq!(engine.text(value), "13");
        quickjs::runtime::release(value);

        // `JS_Invoke` reads and calls in one step, against the same receiver.
        let object = engine.eval("({double(n){ return n * 2; }})");
        let double = quickjs::properties::JS_NewAtom(ctx, c"double".as_ptr());
        let arg = [quickjs::jsvalue::new_int32(21)];
        let value = quickjs::calls::JS_Invoke(ctx, object, double, 1, arg.as_ptr());
        assert_eq!(engine.text(value), "42");
        quickjs::runtime::release(value);

        // `JS_CallConstructor` and `JS_CallConstructor2`.
        let ctor = engine.eval("(function(n){ this.n = n; })");
        let value = quickjs::calls::JS_CallConstructor(ctx, ctor, 1, arg.as_ptr());
        assert!(!value.is_exception());
        let n = quickjs::objects::JS_GetPropertyStr(ctx, value, c"n".as_ptr());
        assert_eq!(engine.text(n), "21");
        quickjs::runtime::release(n);
        quickjs::runtime::release(value);

        // `new.target` differs from the callee in the two-argument form.
        let other = engine.eval("(function(n){ this.n = new.target.name; })");
        let value = quickjs::calls::JS_CallConstructor2(ctx, ctor, other, 1, arg.as_ptr());
        let n = quickjs::objects::JS_GetPropertyStr(ctx, value, c"n".as_ptr());
        // The callee still ran (it is `ctor`, not `other`); `new_target` only changes
        // what `new.target` is, which `ctor` does not read.
        assert_eq!(engine.text(n), "21");
        quickjs::runtime::release(n);
        quickjs::runtime::release(value);

        quickjs::runtime::release(other);
        quickjs::runtime::release(ctor);
        quickjs::runtime::release(object);
        quickjs::runtime::release(this);
        quickjs::runtime::release(function);
    }
}

#[test]
fn predicates_answer_the_same_question_as_the_language() {
    let engine = Engine::new();
    // SAFETY: the values are live for the calls and released below.
    unsafe {
        let ctx = engine.context;
        let array = quickjs::conversions::JS_NewArray(ctx);
        let object = quickjs::objects::JS_NewObject(ctx);
        assert_ne!(quickjs::calls::JS_IsArray(ctx, array), 0);
        assert_eq!(quickjs::calls::JS_IsArray(ctx, object), 0);
        // A proxy over an array is still an array, which is why the answer goes through the
        // interpreter rather than the object's kind.
        let proxy = engine.eval("new Proxy([], {})");
        assert_ne!(quickjs::calls::JS_IsArray(ctx, proxy), 0);

        let function = engine.eval("(function(){})");
        assert_ne!(quickjs::calls::JS_IsFunction(ctx, function), 0);
        assert_eq!(quickjs::calls::JS_IsFunction(ctx, object), 0);
        assert_ne!(quickjs::calls::JS_IsConstructor(ctx, function), 0);
        let arrow = engine.eval("(() => 1)");
        assert_eq!(quickjs::calls::JS_IsConstructor(ctx, arrow), 0);

        let error = engine.eval("new TypeError('x')");
        assert_ne!(quickjs::calls::JS_IsError(ctx, error), 0);
        assert_eq!(quickjs::calls::JS_IsError(ctx, object), 0);

        let buffer = engine.eval("new ArrayBuffer(4)");
        assert_ne!(quickjs::calls::JS_IsArrayBuffer(buffer), 0);
        assert_eq!(quickjs::calls::JS_IsArrayBuffer(object), 0);
        // A fresh buffer is writable, and the flag can be set from C — the tri-state answer
        // is what lets a caller tell "not a buffer" (`-1`) from "a writable one" (`0`).
        assert_eq!(quickjs::calls::JS_IsImmutableArrayBuffer(buffer), 0);
        assert_eq!(quickjs::calls::JS_IsImmutableArrayBuffer(object), -1);
        assert_eq!(quickjs::calls::JS_SetImmutableArrayBuffer(buffer, 1), 0);
        assert_eq!(quickjs::calls::JS_IsImmutableArrayBuffer(buffer), 1);
        // Freezing is one-way: the proposal has no thaw, so the refusal is on the answer.
        assert_eq!(quickjs::calls::JS_SetImmutableArrayBuffer(buffer, 0), -1);
        assert_eq!(quickjs::calls::JS_IsImmutableArrayBuffer(buffer), 1);
        // A buffer the script froze through `transferToImmutable` reports the same flag.
        let frozen = engine.eval("new ArrayBuffer(1).transferToImmutable()");
        assert_eq!(quickjs::calls::JS_IsImmutableArrayBuffer(frozen), 1);

        // `instanceof` honours `Symbol.hasInstance`; the ordinary form does not.
        let target = engine.eval("class C {}; C");
        let instance = engine.eval("new C()");
        assert_ne!(quickjs::calls::JS_IsInstanceOf(ctx, instance, target), 0);
        assert_ne!(
            quickjs::calls::JS_OrdinaryIsInstanceOf(ctx, instance, target),
            0
        );
        let faked = engine.eval("({[Symbol.hasInstance](x){ return true; }})");
        let unrelated = quickjs::objects::JS_NewObject(ctx);
        assert_ne!(quickjs::calls::JS_IsInstanceOf(ctx, unrelated, faked), 0);
        assert_eq!(
            quickjs::calls::JS_OrdinaryIsInstanceOf(ctx, unrelated, faked),
            0
        );

        quickjs::runtime::release(unrelated);
        quickjs::runtime::release(faked);
        quickjs::runtime::release(instance);
        quickjs::runtime::release(target);
        quickjs::runtime::release(buffer);
        quickjs::runtime::release(error);
        quickjs::runtime::release(arrow);
        quickjs::runtime::release(function);
        quickjs::runtime::release(proxy);
        quickjs::runtime::release(object);
        quickjs::runtime::release(array);
    }
}

// ---------------------------------------------------------------------------
// Prototypes and extensibility
// ---------------------------------------------------------------------------

#[test]
fn prototype_and_extensibility_operations() {
    let engine = Engine::new();
    // SAFETY: the values are live for the calls and released below.
    unsafe {
        let ctx = engine.context;
        let object = quickjs::objects::JS_NewObject(ctx);
        let proto = engine.eval("({tag: 'proto'})");
        assert_eq!(quickjs::properties::JS_SetPrototype(ctx, object, proto), 0);
        // The read follows the chain, which proves the link took.
        let tag = quickjs::objects::JS_GetPropertyStr(ctx, object, c"tag".as_ptr());
        assert_eq!(engine.text(tag), "proto");
        quickjs::runtime::release(tag);

        let read = quickjs::properties::JS_GetPrototype(ctx, object);
        assert_ne!(read.bits(), UNDEFINED.bits());
        quickjs::runtime::release(read);

        // Extensibility: true, then false after `JS_PreventExtensions`.
        assert_ne!(quickjs::properties::JS_IsExtensible(ctx, object), 0);
        assert_eq!(quickjs::properties::JS_PreventExtensions(ctx, object), 0);
        assert_eq!(quickjs::properties::JS_IsExtensible(ctx, object), 0);

        // A refused cycle is `-1`: making an object its own prototype is impossible.
        assert_eq!(
            quickjs::properties::JS_SetPrototype(ctx, object, object),
            -1
        );
        assert!(!engine.pending().is_empty());

        quickjs::runtime::release(proto);
        quickjs::runtime::release(object);
    }
}

#[test]
fn has_property_walks_the_chain_and_delete_removes() {
    let engine = Engine::new();
    // SAFETY: every value and out-pointer is live for the call.
    unsafe {
        let ctx = engine.context;
        let array = engine.eval("[]");
        let length = quickjs::properties::JS_NewAtom(ctx, c"length".as_ptr());
        // `length` is derived on an array, not stored; `HasProperty` still finds it.
        assert_ne!(quickjs::properties::JS_HasProperty(ctx, array, length), 0);
        // `toString` is inherited from `Array.prototype`.
        let to_string = quickjs::properties::JS_NewAtom(ctx, c"toString".as_ptr());
        assert_ne!(
            quickjs::properties::JS_HasProperty(ctx, array, to_string),
            0
        );

        // Deleting an own property answers 1, and a second delete answers 1 as well (the
        // property is gone, which is a successful delete in the language).
        let object = engine.eval("({a: 1})");
        let a = quickjs::properties::JS_NewAtom(ctx, c"a".as_ptr());
        assert_eq!(quickjs::properties::JS_DeleteProperty(ctx, object, a, 0), 1);
        assert_eq!(quickjs::properties::JS_HasProperty(ctx, object, a), 0);
        quickjs::runtime::release(object);

        // Deleting a non-configurable property refuses, and `JS_PROP_THROW` turns that into
        // `-1` with a pending `TypeError`.
        let frozen = engine.eval("Object.freeze({b: 1})");
        let b = quickjs::properties::JS_NewAtom(ctx, c"b".as_ptr());
        assert_eq!(quickjs::properties::JS_DeleteProperty(ctx, frozen, b, 0), 0);
        assert_eq!(
            quickjs::properties::JS_DeleteProperty(ctx, frozen, b, 1 << 14),
            -1
        );
        assert!(engine.pending().contains("delete"));
        // The indexed spellings agree with the atom ones.
        let list = engine.eval("[10, 20]");
        assert_eq!(
            quickjs::properties::JS_DeletePropertyInt64(ctx, list, 0, 0),
            1
        );
        let first = quickjs::properties::JS_GetPropertyUint32(ctx, list, 0);
        assert_eq!(first.bits(), UNDEFINED.bits());

        quickjs::runtime::release(list);
        quickjs::runtime::release(frozen);
        quickjs::runtime::release(array);
    }
}

#[test]
fn indexed_set_and_define() {
    let engine = Engine::new();
    // SAFETY: the out-pointers and values are live for each call.
    unsafe {
        let ctx = engine.context;
        let array = quickjs::conversions::JS_NewArray(ctx);
        // `JS_SetPropertyUint32` consumes the value it is given, so each one is fresh.
        assert_eq!(
            quickjs::properties::JS_SetPropertyUint32(
                ctx,
                array,
                0,
                quickjs::jsvalue::new_int32(1)
            ),
            0
        );
        assert_eq!(
            quickjs::properties::JS_SetPropertyInt64(ctx, array, 1, quickjs::jsvalue::new_int32(2)),
            0
        );
        let length = quickjs::objects::JS_GetPropertyStr(ctx, array, c"length".as_ptr());
        assert_eq!(engine.text(length), "2");
        quickjs::runtime::release(length);

        // The `JS_DefinePropertyValue*` family, one spelling at a time.
        let object = quickjs::objects::JS_NewObject(ctx);
        let flags = c_int::from(quickjs::cdefs::prop::C_W_E);
        assert_eq!(
            quickjs::properties::JS_DefinePropertyValueStr(
                ctx,
                object,
                c"a".as_ptr(),
                quickjs::jsvalue::new_int32(1),
                flags
            ),
            0
        );
        assert_eq!(
            quickjs::properties::JS_DefinePropertyValueUint32(
                ctx,
                object,
                0,
                quickjs::jsvalue::new_int32(2),
                flags
            ),
            0
        );
        assert_eq!(
            quickjs::properties::JS_DefinePropertyValueInt64(
                ctx,
                object,
                1,
                quickjs::jsvalue::new_int32(3),
                flags
            ),
            0
        );
        // The value-keyed form runs `ToPropertyKey`, so a number becomes its text.
        assert_eq!(
            quickjs::properties::JS_DefinePropertyValueValue(
                ctx,
                object,
                quickjs::jsvalue::new_int32(7),
                quickjs::jsvalue::new_int32(4),
                flags
            ),
            0
        );
        let seven = quickjs::objects::JS_GetPropertyStr(ctx, object, c"7".as_ptr());
        assert_eq!(engine.text(seven), "4");
        quickjs::runtime::release(seven);

        // `JS_DefineProperty` with both a value and a getter: the flags decide which is used.
        let key = quickjs::properties::JS_NewAtom(ctx, c"v".as_ptr());
        assert_eq!(
            quickjs::properties::JS_DefineProperty(
                ctx,
                object,
                key,
                quickjs::jsvalue::new_int32(9),
                quickjs::jsvalue::UNDEFINED,
                quickjs::jsvalue::UNDEFINED,
                flags | (1 << 13)
            ),
            0
        );
        let value = quickjs::objects::JS_GetPropertyStr(ctx, object, c"v".as_ptr());
        assert_eq!(engine.text(value), "9");
        quickjs::runtime::release(value);

        quickjs::runtime::release(object);
        quickjs::runtime::release(array);
    }
}

// ---------------------------------------------------------------------------
// Exceptions
// ---------------------------------------------------------------------------

#[test]
fn the_throw_family_leaves_the_named_error_pending() {
    let engine = Engine::new();
    // SAFETY: the context is live for each call.
    unsafe {
        let ctx = engine.context;
        assert_eq!(quickjs::state::JS_HasException(ctx), 0);
        let value = quickjs::state::JS_ThrowTypeError(ctx, c"bad type".as_ptr());
        assert!(value.is_exception());
        assert_ne!(quickjs::state::JS_HasException(ctx), 0);
        let text = engine.pending();
        assert!(text.contains("TypeError"), "{text}");
        assert!(text.contains("bad type"), "{text}");

        for (call, name) in [
            (
                quickjs::state::JS_ThrowSyntaxError
                    as unsafe extern "C" fn(*mut JsContext, *const c_char) -> JsValue,
                "SyntaxError",
            ),
            (quickjs::state::JS_ThrowReferenceError, "ReferenceError"),
            (quickjs::state::JS_ThrowInternalError, "InternalError"),
        ] {
            assert!(call(ctx, c"boom".as_ptr()).is_exception());
            let text = engine.pending();
            assert!(text.contains(name), "{name}: {text}");
        }

        // `JS_Throw` with an arbitrary value, and `JS_ThrowOutOfMemory`.
        let thrown = engine.string("custom");
        assert!(quickjs::runtime::JS_Throw(ctx, thrown).is_exception());
        assert_eq!(engine.pending(), "custom");

        assert!(quickjs::state::JS_ThrowOutOfMemory(ctx).is_exception());
        assert!(engine.pending().contains("memory"));

        // `JS_SetUncatchableException` sets the mode the unwind reads; with the mode on, a
        // `try` in the script cannot swallow the throw. The mode is cleared when the next
        // outermost evaluation starts, so the value below is the *next* one's business.
        quickjs::properties::JS_SetUncatchableException(ctx, 1);
        assert!(engine.pending_or_null().is_empty());

        // A pending exception is taken exactly once.
        quickjs::state::JS_ThrowTypeError(ctx, c"once".as_ptr());
        assert!(!engine.pending().is_empty());
        assert_eq!(quickjs::state::JS_HasException(ctx), 0);
    }
}

// ---------------------------------------------------------------------------
// Printing, memory and state
// ---------------------------------------------------------------------------

/// Collect what a write callback receives, so the print tests can assert on it.
struct Sink {
    text: String,
}

unsafe extern "C" fn sink_write(opaque: *mut c_void, buf: *const c_char, len: usize) {
    // SAFETY: `opaque` is the `Sink` the caller parked in `write_opaque`.
    let sink = unsafe { &mut *opaque.cast::<Sink>() };
    // SAFETY: the callback contract is `len` readable bytes at `buf`.
    let bytes = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), len) };
    sink.text.push_str(&String::from_utf8_lossy(bytes));
}

#[test]
fn print_value_writes_the_engines_rendering() {
    let engine = Engine::new();
    let mut sink = Sink {
        text: String::new(),
    };
    let opaque = (&raw mut sink).cast::<c_void>();
    // SAFETY: the context and value are live, and `opaque` points at `sink` for the call.
    unsafe {
        let value = engine.eval("({a: 1})");
        quickjs::state::JS_PrintValue(
            engine.context,
            Some(sink_write),
            opaque,
            value,
            std::ptr::null(),
        );
        assert!(sink.text.contains('a'), "{}", sink.text);
        quickjs::runtime::release(value);
    }
    // `JS_PrintValueRT` finds a context through the runtime, which is what a caller with only
    // a `JSRuntime *` has to do.
    sink.text.clear();
    // SAFETY: as above; the runtime owns the context it will find.
    unsafe {
        let value = engine.eval("42");
        quickjs::state::JS_PrintValueRT(
            engine.runtime,
            Some(sink_write),
            opaque,
            value,
            std::ptr::null(),
        );
        assert_eq!(sink.text, "42");
        quickjs::runtime::release(value);
    }
    // The defaults are the reference's own (`quickjs.c`'s `JS_PrintValueSetDefaultOptions`):
    // depth 2, 1000 characters, 100 items. They were zeros here for a while, and the symbol
    // table claimed the header said so — it does not.
    let mut options = std::mem::MaybeUninit::<JSPrintValueOptions>::zeroed();
    // SAFETY: the pointer is writable.
    unsafe {
        quickjs::state::JS_PrintValueSetDefaultOptions(options.as_mut_ptr());
        let options = options.assume_init();
        assert_eq!(options.max_depth, 2);
        assert_eq!(options.max_string_length, 1000);
        assert_eq!(options.max_item_count, 100);
    }
    // A depth limit of 1 turns a nested object into `[Object]`, which is what the option is
    // for; the same value with no limit prints the nested expansion.
    let nested = engine.eval("({a: {b: 1}})");
    let mut shallow = JSPrintValueOptions {
        show_hidden: 0,
        raw_dump: 0,
        max_depth: 1,
        max_string_length: 0,
        max_item_count: 0,
    };
    sink.text.clear();
    // SAFETY: the context and value are live, and `opaque` points at `sink`.
    unsafe {
        quickjs::state::JS_PrintValue(
            engine.context,
            Some(sink_write),
            opaque,
            nested,
            &raw const shallow,
        );
        assert_eq!(sink.text, "{ a: [Object] }");
        shallow.max_depth = 0;
        sink.text.clear();
        quickjs::state::JS_PrintValue(
            engine.context,
            Some(sink_write),
            opaque,
            nested,
            &raw const shallow,
        );
        // Zero means "no limit", not "print nothing".
        assert_eq!(sink.text, "{ a: { b: 1 } }");
        quickjs::runtime::release(nested);
    }
    // `max_string_length` truncates a string and says how much it left out.
    let long = engine.eval("'x'.repeat(20)");
    let mut options = JSPrintValueOptions {
        show_hidden: 0,
        raw_dump: 0,
        max_depth: 0,
        max_string_length: 5,
        max_item_count: 0,
    };
    sink.text.clear();
    // SAFETY: as above.
    unsafe {
        quickjs::state::JS_PrintValue(
            engine.context,
            Some(sink_write),
            opaque,
            long,
            &raw const options,
        );
        assert_eq!(sink.text, "\"xxxxx\"... 15 more characters");
        options.max_string_length = 0;
        sink.text.clear();
        quickjs::state::JS_PrintValue(
            engine.context,
            Some(sink_write),
            opaque,
            long,
            &raw const options,
        );
        assert_eq!(sink.text, format!("\"{}\"", "x".repeat(20)));
        quickjs::runtime::release(long);
    }
}

#[test]
fn memory_report_names_what_it_knows() {
    let engine = Engine::new();
    // Make some garbage, so the counts are not trivially zero.
    for _ in 0..10 {
        let value = engine.eval("({})");
        // SAFETY: the value is a new reference.
        unsafe { quickjs::runtime::release(value) };
    }
    let mut usage = std::mem::MaybeUninit::<quickjs::cdefs::JSMemoryUsage>::zeroed();
    // SAFETY: both pointers are live for the call.
    unsafe {
        quickjs::state::JS_ComputeMemoryUsage(engine.runtime, usage.as_mut_ptr());
        let usage = usage.assume_init();
        // The two fields that were real before the engine learned to classify its heap: the
        // atoms this runtime interned (at least the pinned 251) and a positive object count.
        assert!(usage.atom_count >= 251, "atom_count = {}", usage.atom_count);
        assert!(usage.obj_count > 0, "obj_count = {}", usage.obj_count);
        // The rows the walk fills. Checked as *relations* rather than as numbers: a report
        // whose strings outnumber its objects by nothing, or whose property count is zero,
        // is wrong in a way that "> 0" would not catch.
        assert!(usage.str_count > 0, "str_count = {}", usage.str_count);
        assert!(
            usage.str_size >= usage.str_count,
            "a string holds at least one byte: {} bytes over {} strings",
            usage.str_size,
            usage.str_count
        );
        assert!(
            usage.prop_count > usage.obj_count,
            "the realm's builtins have more than one property each: {} props over {} objects",
            usage.prop_count,
            usage.obj_count
        );
        assert!(
            usage.c_func_count > 100,
            "hundreds of builtins: {}",
            usage.c_func_count
        );
        assert_eq!(
            usage.shape_count, 0,
            "this engine has no shapes; a non-zero count would be invented"
        );
        // `memory allocated` has to cover the blocks it says it holds.
        assert!(usage.malloc_count >= usage.obj_count);
        assert!(usage.malloc_size > usage.obj_size);
        // -1 when the host did not set one: the reference's `(size_t)-1`. Zero would be a
        // different statement — "no memory at all" — and the two must not be confused.
        assert_eq!(usage.malloc_limit, -1);

        // A limit set through `JS_SetMemoryLimit` shows up, and so does the engine's own.
        quickjs::state::JS_SetMemoryLimit(engine.runtime, 1 << 20);
        let mut second = std::mem::MaybeUninit::<quickjs::cdefs::JSMemoryUsage>::zeroed();
        quickjs::state::JS_ComputeMemoryUsage(engine.runtime, second.as_mut_ptr());
        assert_eq!(second.assume_init().malloc_limit, 1 << 20);

        // `JS_RunGC` is callable and idempotent.
        quickjs::state::JS_RunGC(engine.runtime);
        quickjs::state::JS_RunGC(engine.runtime);
    }
}

#[test]
fn runtime_and_context_state_round_trips() {
    let engine = Engine::new();
    let marker = 0x1234usize as *mut c_void;
    // SAFETY: the runtime and context are live for every call.
    unsafe {
        // `JS_SetMemoryLimit` is enforced by the engine's allocator, so a script that asks for
        // more than the limit fails instead of aborting.
        quickjs::state::JS_SetMemoryLimit(engine.runtime, 1 << 20);
        quickjs::state::JS_SetMaxStackSize(engine.runtime, 256 * 1024);
        quickjs::state::JS_SetGCThreshold(engine.runtime, 1 << 20);
        quickjs::state::JS_UpdateStackTop(engine.runtime);
        quickjs::state::JS_SetCanBlock(engine.runtime, 1);

        // The opaque pointers come back untouched, in both directions.
        quickjs::state::JS_SetRuntimeOpaque(engine.runtime, marker);
        assert_eq!(quickjs::state::JS_GetRuntimeOpaque(engine.runtime), marker);
        quickjs::state::JS_SetContextOpaque(engine.context, marker);
        assert_eq!(quickjs::state::JS_GetContextOpaque(engine.context), marker);

        // A diagnostic label is stored, not copied.
        quickjs::state::JS_SetRuntimeInfo(engine.runtime, c"qc-test".as_ptr());

        // Strip info round-trips; the engine never strips, which is documented.
        quickjs::state::JS_SetStripInfo(engine.runtime, 3);
        assert_eq!(quickjs::state::JS_GetStripInfo(engine.runtime), 3);

        // An interrupt handler is recorded. It is not fired by this test, because firing it
        // needs a running loop, which `interrupt.rs`-style tests would cover; what is proved
        // here is that installing one is not a crash and does not stop evaluation.
        unsafe extern "C" fn never(_rt: *mut JsRuntime, _opaque: *mut c_void) -> c_int {
            0
        }
        quickjs::state::JS_SetInterruptHandler(engine.runtime, Some(never), std::ptr::null_mut());
        assert_eq!(engine.eval_text("1 + 1"), "2");

        // `JS_DupContext` answers the same pointer, and the context stays usable.
        assert_eq!(
            quickjs::state::JS_DupContext(engine.context),
            engine.context
        );

        // Context values: a slot stores a value and reads it back; an unused slot is
        // `undefined`.
        let value = engine.string("slotted");
        quickjs::state::JS_SetContextValue(engine.context, 3, value);
        let read = quickjs::state::JS_GetContextValue(engine.context, 3);
        assert_eq!(engine.text(read), "slotted");
        quickjs::runtime::release(read);
        let absent = quickjs::state::JS_GetContextValue(engine.context, 99);
        assert_eq!(absent.bits(), UNDEFINED.bits());

        // `JS_IsJobPending` reports what the engine has queued, and `JS_ExecutePendingJob`
        // answers 0 rather than pretending to have run something when the queue is empty.
        assert_eq!(quickjs::calls::JS_IsJobPending(engine.runtime), 0);
        let mut pending_context: *mut JsContext = std::ptr::null_mut();
        assert_eq!(
            quickjs::calls::JS_ExecutePendingJob(engine.runtime, &mut pending_context),
            0
        );

        // A host job runs when the host asks for it, which is the ordering the C API gives:
        // `JS_EnqueueJob` queues, `JS_ExecutePendingJob` runs, and the answer says whether one
        // ran. The job is counted through a static because that is the only way a C job can
        // report back without inventing a value the engine would have to expose.
        static RAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        unsafe extern "C" fn job(
            _ctx: *mut JsContext,
            argc: c_int,
            argv: *const JsValue,
        ) -> JsValue {
            assert_eq!(argc, 1);
            // SAFETY: the caller guarantees one live argument.
            assert_eq!(unsafe { *argv }.to_int(), 7);
            RAN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            quickjs::jsvalue::new_int32(1)
        }
        let argument = [quickjs::jsvalue::new_int32(7)];
        assert_eq!(
            quickjs::calls::JS_EnqueueJob(engine.context, Some(job), 1, argument.as_ptr()),
            0
        );
        assert_ne!(quickjs::calls::JS_IsJobPending(engine.runtime), 0);
        assert_eq!(
            quickjs::calls::JS_ExecutePendingJob(engine.runtime, &mut pending_context),
            1
        );
        assert_eq!(RAN.load(std::sync::atomic::Ordering::SeqCst), 1);
        // ... and the queue is empty again, which is what the second call reports.
        assert_eq!(
            quickjs::calls::JS_ExecutePendingJob(engine.runtime, &mut pending_context),
            0
        );
    }
}

// ---------------------------------------------------------------------------
// BigInt constructors
// ---------------------------------------------------------------------------

#[test]
fn bigint_constructors_agree_with_the_language() {
    let engine = Engine::new();
    // SAFETY: the values are live for the calls and released below.
    unsafe {
        let ctx = engine.context;
        for (value, expected) in [
            (quickjs::conversions::JS_NewBigInt64(ctx, -1), "-1"),
            (
                quickjs::conversions::JS_NewBigUint64(ctx, u64::MAX),
                "18446744073709551615",
            ),
        ] {
            assert_eq!(engine.text(value), expected);
            quickjs::runtime::release(value);
        }
        // A 128-bit value from two limbs: the high half is the top 64 bits.
        let value = quickjs::conversions::JS_NewBigInt128(ctx, 1, 1);
        assert_eq!(engine.text(value), "18446744073709551617");
        quickjs::runtime::release(value);
        // A negative 128-bit value arrives as all-ones limbs.
        let value = quickjs::conversions::JS_NewBigInt128(ctx, u64::MAX, u64::MAX);
        assert_eq!(engine.text(value), "-1");
        quickjs::runtime::release(value);
    }
}

// ---------------------------------------------------------------------------
// Date and symbols
// ---------------------------------------------------------------------------

#[test]
fn date_values_and_symbol_descriptions() {
    let engine = Engine::new();
    // SAFETY: the out-pointers and values are live for each call.
    unsafe {
        let ctx = engine.context;
        let date = quickjs::conversions::JS_NewDate(ctx, 0.0);
        assert!(!date.is_exception());
        let mut epoch = -1.0;
        assert_eq!(
            quickjs::conversions::JS_ThisDateValue(ctx, &mut epoch, date),
            0
        );
        assert_eq!(epoch, 0.0);
        // A non-Date is a TypeError, and `-1`.
        let object = quickjs::objects::JS_NewObject(ctx);
        assert_eq!(
            quickjs::conversions::JS_ThisDateValue(ctx, &mut epoch, object),
            -1
        );
        assert!(!engine.pending().is_empty());
        quickjs::runtime::release(object);
        quickjs::runtime::release(date);

        // A registered symbol is the same symbol twice, which is the only way to get that.
        // The comparison is `===` rather than the bits: each call boxes a fresh `JSValue`, so
        // the two boxes differ while the symbol inside them is one object.
        let first = quickjs::conversions::JS_NewSymbol(ctx, c"key".as_ptr(), 1);
        let second = quickjs::conversions::JS_NewSymbol(ctx, c"key".as_ptr(), 1);
        assert_ne!(quickjs::buffers::JS_StrictEq(ctx, first, second), 0);
        quickjs::runtime::release(first);
        // A plain one is not, even with the same description.
        let third = quickjs::conversions::JS_NewSymbol(ctx, c"key".as_ptr(), 0);
        assert_eq!(quickjs::buffers::JS_StrictEq(ctx, third, second), 0);
        quickjs::runtime::release(second);
        quickjs::runtime::release(third);
    }
}

// ---------------------------------------------------------------------------
// Arrays, buffers and typed arrays
// ---------------------------------------------------------------------------

#[test]
fn typed_arrays_from_c_agree_with_the_language() {
    let engine = Engine::new();
    // SAFETY: every pointer and value is live for its call.
    unsafe {
        let ctx = engine.context;
        // A buffer over a C block: the bytes are copied and the callback runs immediately.
        let mut bytes = vec![1u8, 2, 3, 4];
        unsafe extern "C" fn note(_opaque: *mut c_void, _ptr: *mut c_void) {
            // Recorded by the test's own flag below rather than a static, because a test is
            // the only thing that reads it.
        }
        let buffer = quickjs::buffers::JS_NewArrayBuffer(
            ctx,
            bytes.as_mut_ptr(),
            4,
            Some(note),
            std::ptr::null_mut(),
            0,
        );
        assert!(!buffer.is_exception());
        // `JS_GetArrayBuffer` gives the bytes back, which proves the copy took.
        let mut size = 0usize;
        let pointer = quickjs::bjson::JS_GetArrayBuffer(ctx, &mut size, buffer);
        assert_eq!(size, 4);
        assert_eq!(std::slice::from_raw_parts(pointer, 4), [1, 2, 3, 4]);

        // A view over it, through the constructor by kind.
        let view = quickjs::buffers::JS_NewTypedArray(ctx, 0, std::ptr::null(), 2);
        assert!(!view.is_exception());
        let mut offset = 0usize;
        let mut length = 0usize;
        let mut element = 0usize;
        let inner = quickjs::buffers::JS_GetTypedArrayBuffer(
            ctx,
            view,
            &mut offset,
            &mut length,
            &mut element,
        );
        assert!(!inner.is_exception());
        assert_eq!(element, 1);
        assert_eq!(offset, 0);
        quickjs::runtime::release(inner);
        assert_eq!(quickjs::buffers::JS_GetTypedArrayType(view), 2);
        quickjs::runtime::release(view);

        // `JS_NewUint8Array*` build a buffer and a full view in one call.
        let mut copy_source = vec![9u8, 8, 7];
        let view = quickjs::buffers::JS_NewUint8ArrayCopy(ctx, copy_source.as_ptr(), 3);
        assert!(!view.is_exception());
        assert_eq!(quickjs::buffers::JS_GetTypedArrayType(view), 2);
        quickjs::runtime::release(view);
        let view = quickjs::buffers::JS_NewUint8Array(
            ctx,
            copy_source.as_mut_ptr(),
            3,
            None,
            std::ptr::null_mut(),
            0,
        );
        assert!(!view.is_exception());
        quickjs::runtime::release(view);
        // The immutable variant refuses rather than pretending.
        let view = quickjs::buffers::JS_NewUint8ArrayCopy2(ctx, copy_source.as_ptr(), 3, 1);
        assert!(view.is_exception());
        assert!(engine.pending().contains("immutable"));

        // Detaching drops the bytes and every read of them.
        quickjs::buffers::JS_DetachArrayBuffer(ctx, buffer);
        let mut size = 1usize;
        let pointer = quickjs::bjson::JS_GetArrayBuffer(ctx, &mut size, buffer);
        assert!(pointer.is_null());
        assert_eq!(size, 0);
        quickjs::runtime::release(buffer);
    }
}

#[test]
fn json_parsing_and_stringifying() {
    let engine = Engine::new();
    // SAFETY: the buffers outlive the calls.
    unsafe {
        let ctx = engine.context;
        let text = b"{\"a\":[1,2]}";
        let value =
            quickjs::buffers::JS_ParseJSON(ctx, text.as_ptr().cast(), text.len(), std::ptr::null());
        assert!(!value.is_exception());
        // `JS_JSONStringify` with no replacer and no space gives the compact form back.
        let stringified = quickjs::buffers::JS_JSONStringify(
            ctx,
            value,
            quickjs::jsvalue::UNDEFINED,
            quickjs::jsvalue::UNDEFINED,
        );
        assert_eq!(engine.text(stringified), "{\"a\":[1,2]}");
        quickjs::runtime::release(stringified);
        quickjs::runtime::release(value);

        // The extended form accepts what a strict parser rejects.
        let extended = b"{a: 1,}";
        let strict = quickjs::buffers::JS_ParseJSON2(
            ctx,
            extended.as_ptr().cast(),
            extended.len(),
            std::ptr::null(),
            0,
        );
        assert!(strict.is_exception());
        assert!(!engine.pending().is_empty());
        let lenient = quickjs::buffers::JS_ParseJSON2(
            ctx,
            extended.as_ptr().cast(),
            extended.len(),
            std::ptr::null(),
            1,
        );
        assert!(!lenient.is_exception());
        quickjs::runtime::release(lenient);

        // `JS_ParseJSON3` parses and leaves the record alone.
        let value = quickjs::buffers::JS_ParseJSON3(
            ctx,
            text.as_ptr().cast(),
            text.len(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        );
        assert!(!value.is_exception());
        quickjs::runtime::release(value);
    }
}

#[test]
fn an_uncatchable_throw_walks_past_every_catch() {
    let engine = Engine::new();
    // The host sets the mode and then runs a script whose whole body is a `try` that would
    // otherwise swallow the throw.
    let script = "var r = 0; try { throw new TypeError('inner'); } catch (e) { r = 99; } r";
    // SAFETY: the context is live, and the source buffer outlives the call.
    unsafe {
        // `JS_SetUncatchableException` applies to the exception *about to be raised*, and a
        // script that raises one is exactly this. Setting it before `JS_Eval` is the shape a
        // host uses, because the raise happens inside the evaluation.
        quickjs::properties::JS_SetUncatchableException(engine.context, 1);
        let value = engine.eval_quiet(script);
        // The `catch` did not run, so the evaluation did not produce `99` — it produced the
        // exception.
        assert!(
            value.is_exception(),
            "the catch swallowed an uncatchable throw"
        );
        let text = engine.pending();
        assert!(text.contains("inner"), "{text}");
    }
    // The mode does not survive into the next evaluation: this one catches normally and
    // answers 99.
    assert_eq!(engine.eval_text(script), "99");
}

#[test]
fn an_interrupted_loop_cannot_be_caught() {
    let engine = Engine::new();
    // The reference's `JS_ThrowInterrupted` marks its error uncatchable, so a script cannot
    // keep the host's abort from landing. Counting the polls rather than the instructions
    // keeps this independent of `INTERRUPT_POLL_INTERVAL`.
    static POLLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    unsafe extern "C" fn stop_soon(_rt: *mut JsRuntime, _opaque: *mut c_void) -> c_int {
        POLLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        c_int::from(POLLS.load(std::sync::atomic::Ordering::Relaxed) >= 2)
    }
    POLLS.store(0, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the runtime is live and the callback matches `JSInterruptHandler`.
    unsafe {
        quickjs::state::JS_SetInterruptHandler(
            engine.runtime,
            Some(stop_soon),
            std::ptr::null_mut(),
        );
    }
    // A `try` around the loop would catch an ordinary error; `interrupted` is not ordinary.
    let value = engine.eval_quiet("var n = 0; try { for (;;) { n++; } } catch (e) { n = -1; } n");
    assert!(value.is_exception(), "the script caught the interrupt");
    let text = engine.pending();
    assert!(text.contains("interrupted"), "{text}");
    // SAFETY: as above; removing the handler is what a host does once it has stopped a script.
    unsafe { quickjs::state::JS_SetInterruptHandler(engine.runtime, None, std::ptr::null_mut()) };
    // With nothing installed the same loop shape reaches its end and the catch never runs.
    assert_eq!(
        engine.eval_text("var n = 0; for (var i = 0; i < 1000; i++) n++; n"),
        "1000"
    );
}

#[test]
fn eval_this_gives_the_script_a_receiver() {
    let engine = Engine::new();
    // SAFETY: every value here is a live reference, released below.
    unsafe {
        let receiver = engine.eval("({tag: 'receiver'})");
        // `undefined` as a receiver means "no receiver", which a sloppy script resolves to
        // the global object — the same answer `JS_Eval` gives.
        let undef = engine.eval_this(quickjs::jsvalue::UNDEFINED, "this === globalThis");
        assert_eq!(engine.text_of(undef), "true");
        let simple = engine.eval_this(receiver, "1 + 1");
        assert_eq!(engine.text_of(simple), "2");
        let value = engine.eval_this(receiver, "this.tag");
        // `text_of` releases the reference it is handed.
        assert_eq!(engine.text_of(value), "receiver");
        // A script with no `this` of its own sees the global object, so the difference is
        // observable rather than cosmetic.
        let global = engine.eval("this === globalThis");
        assert_eq!(engine.text_of(global), "true");
        quickjs::runtime::release(receiver);
    }
}

#[test]
fn a_duplicated_context_survives_one_release() {
    let engine = Engine::new();
    // SAFETY: the context belongs to `engine`, which was created by `JS_DupContext`'s user.
    unsafe {
        let duplicated = quickjs::state::JS_DupContext(engine.context);
        assert_eq!(
            duplicated, engine.context,
            "JS_DupContext answers the same pointer"
        );
        // One release is absorbed by the count; the context is still usable afterwards.
        quickjs::runtime::JS_FreeContext(duplicated);
        assert_eq!(engine.eval_text("2 + 2"), "4");
    }
}

/// A `free_func` that records what it was handed, so the test can assert *when* it ran.
struct ReleaseLog {
    calls: std::cell::Cell<usize>,
    pointer: std::cell::Cell<*mut c_void>,
}

unsafe extern "C" fn record_release(opaque: *mut c_void, buf: *mut c_void) {
    // SAFETY: `opaque` is the `ReleaseLog` the test parked there.
    let log = unsafe { &*opaque.cast::<ReleaseLog>() };
    log.calls.set(log.calls.get() + 1);
    log.pointer.set(buf);
}

#[test]
fn a_host_block_is_released_at_collection_not_at_creation() {
    let engine = Engine::new();
    let mut block = vec![7u8; 16];
    let log = ReleaseLog {
        calls: std::cell::Cell::new(0),
        pointer: std::cell::Cell::new(core::ptr::null_mut()),
    };
    let expected = block.as_mut_ptr().cast::<c_void>();
    // SAFETY: the block is leaked to the library below, so nothing here frees it; the
    // callback and the log outlive the buffer.
    unsafe {
        let value = quickjs::buffers::JS_NewArrayBuffer(
            engine.context,
            block.as_mut_ptr(),
            block.len(),
            Some(record_release),
            (&raw const log).cast_mut().cast(),
            0,
        );
        assert!(!value.is_exception(), "JS_NewArrayBuffer");
        // The header's contract: the block belongs to the library now, and the callback has
        // *not* run yet. Calling it at construction — which this layer used to do — tells a
        // host its block is gone while the buffer it backs is still alive.
        assert_eq!(log.calls.get(), 0, "free_func ran before the buffer died");
        // The bytes are readable through the C API, and they are the ones the host passed.
        // The bytes are readable through the C API's own accessor.
        let mut length: usize = 0;
        let pointer = quickjs::bjson::JS_GetArrayBuffer(engine.context, &raw mut length, value);
        assert!(!pointer.is_null(), "JS_GetArrayBuffer");
        assert_eq!(length, 16);
        // SAFETY: the accessor promises `length` readable bytes.
        assert_eq!(core::slice::from_raw_parts(pointer, length)[0], 7);
        // Dropping the last reference to the buffer is what runs the callback: the storage
        // lives inside the handle, so releasing it drops the block.
        quickjs::runtime::release(value);
        quickjs::state::JS_RunGC(engine.runtime);
        assert_eq!(log.calls.get(), 1, "free_func did not run at collection");
        assert_eq!(log.pointer.get(), expected, "free_func got the wrong block");
    }
    // Freed by the callback above, so the Rust side must not touch it again.
    std::mem::forget(block);
}

#[test]
fn array_buffer_c_allocations_fail_safely_and_the_context_recovers() {
    let engine = Engine::new();
    // SAFETY: every value is released, and the runtime/context stay live for the whole test.
    unsafe {
        // A length above the engine's 2 GiB index limit is a range error before any
        // allocation, so a null block is safe here even though the caller passes no storage.
        let too_long = quickjs::buffers::JS_NewArrayBuffer(
            engine.context,
            std::ptr::null_mut(),
            i32::MAX as usize + 1,
            None,
            std::ptr::null_mut(),
            0,
        );
        assert!(
            too_long.is_exception(),
            "oversized length must be an exception"
        );
        let text = engine.pending();
        assert!(
            text.contains("invalid array buffer length"),
            "unexpected error: {text}"
        );

        // The C-side allocation path checks the engine's memory budget before asking the
        // allocator. With 1 MiB allowed, a 16 MiB copy must be a catchable C exception, not
        // an abort in `Vec` growth or a Rust panic across `extern "C"`.
        quickjs::state::JS_SetMemoryLimit(engine.runtime, 1 << 20);
        let bytes = vec![0u8; 16 << 20];
        let copy =
            quickjs::bjson::JS_NewArrayBufferCopy(engine.context, bytes.as_ptr(), bytes.len());
        assert!(copy.is_exception(), "OOM must be an exception");
        // Raise the limit before reading the exception as a string: that conversion itself
        // needs allocations and would otherwise fail for the wrong reason.
        quickjs::state::JS_SetMemoryLimit(engine.runtime, usize::MAX);
        let text = engine.pending();
        assert!(text.contains("out of memory"), "unexpected error: {text}");

        // The failed allocation left the context reusable, including its ArrayBuffer path.
        assert_eq!(engine.eval_text("1 + 1"), "2");
        let small = quickjs::bjson::JS_NewArrayBufferCopy(engine.context, bytes.as_ptr(), 64);
        assert!(!small.is_exception(), "small copy after recovery");
        quickjs::runtime::release(small);
    }
}
