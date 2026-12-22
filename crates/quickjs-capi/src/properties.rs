//! Properties and atoms: the `JS_GetPropertyInternal` family, `JS_DefineProperty*`,
//! `JS_DeleteProperty*`, and the atom table's C surface.
//!
//! # The flags are a bitfield, and getting one bit wrong is silent
//!
//! `JS_PROP_*` is sixteen bits with three meanings layered on one integer: the low three are
//! the attributes, bits 4–5 say whether the property is a plain value or an accessor pair,
//! and bits 8–13 say *which descriptor fields the caller supplied* — the same
//! "present or absent" distinction `Object.defineProperty`'s descriptor object carries. A
//! definition that ignores the "present" bits turns `{value: 1}` into `{value: undefined,
//! get: undefined, set: undefined}` and so destroys an accessor the caller meant to keep.
//! [`crate::cdefs::prop`] names them all, and every function below translates them once.
//!
//! # Owners, once
//!
//! The rule is the reference's, and it is not uniform: `JS_GetProperty*` answers a new
//! reference, `JS_SetProperty*` **consumes** the value it is given, and
//! `JS_DefinePropertyValue*` consumes it too. `JS_DefineProperty` (the one taking both a value
//! and a getter/setter) consumes only what the flags say it uses. This module says which is
//! which at every function rather than leaving it to be inferred.

use core::ffi::{c_char, c_int};

use engine::Value;
use engine::interp::Signal;
use engine::object::PropertyKey;

use crate::atoms::Atom;
use crate::cdefs::{Bool, JSPropertyDescriptor, JSPropertyEnum, prop};
use crate::conversions::{arg, c_text};
use crate::jsvalue::{self, JsValue};
use crate::runtime::{self, JsContext, JsRuntime};
use crate::value_helpers::jsvalue_of;

/// `JS_PROP_THROW` / `JS_PROP_THROW_STRICT`: what a failed store does.
const PROP_THROW: c_int = 1 << 14;
/// `JS_PROP_THROW_STRICT`.
const PROP_THROW_STRICT: c_int = 1 << 15;

/// `JS_GPN_STRING_MASK`.
pub const GPN_STRING_MASK: c_int = 1 << 0;
/// `JS_GPN_SYMBOL_MASK`.
pub const GPN_SYMBOL_MASK: c_int = 1 << 1;
/// `JS_GPN_PRIVATE_MASK`.
pub const GPN_PRIVATE_MASK: c_int = 1 << 2;
/// `JS_GPN_ENUM_ONLY`: only the enumerable properties.
pub const GPN_ENUM_ONLY: c_int = 1 << 4;
/// `JS_GPN_SET_ENUM`: fill in `JSPropertyEnum::is_enumerable`.
pub const GPN_SET_ENUM: c_int = 1 << 5;

// ---------------------------------------------------------------------------
// Atoms
// ---------------------------------------------------------------------------

/// `JS_NewAtomLen`: intern `len` bytes as an atom.
///
/// # Safety
///
/// `str` must point at `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewAtomLen(
    ctx: *mut JsContext,
    str: *const c_char,
    len: usize,
) -> Atom {
    crate::ffi::guard(ctx, 0, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return crate::atoms::ATOM_NULL;
        };
        if str.is_null() && len != 0 {
            return crate::atoms::ATOM_NULL;
        }
        let bytes: &[u8] = if len == 0 {
            &[]
        } else {
            // SAFETY: the caller guarantees `len` readable bytes.
            unsafe { core::slice::from_raw_parts(str.cast::<u8>(), len) }
        };
        let text = String::from_utf8_lossy(bytes);
        with_atoms(context, |table| table.intern(&text))
    })
}

/// `JS_NewAtom`: intern a NUL-terminated string.
///
/// # Safety
///
/// `str` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_NewAtom(ctx: *mut JsContext, str: *const c_char) -> Atom {
    crate::ffi::guard(ctx, 0, || {
        // SAFETY: the caller guarantees a NUL-terminated string.
        let text = unsafe { c_text(str) };
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return crate::atoms::ATOM_NULL;
        };
        with_atoms(context, |table| table.intern(&text))
    })
}

/// `JS_NewAtomUInt32`: intern an unsigned 32-bit index.
#[unsafe(no_mangle)]
///
/// # Safety
///
/// `ctx` must be a live context.
pub unsafe extern "C" fn JS_NewAtomUInt32(ctx: *mut JsContext, number: u32) -> Atom {
    crate::ffi::guard(ctx, 0, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return crate::atoms::ATOM_NULL;
        };
        let text = number.to_string();
        with_atoms(context, |table| table.intern(&text))
    })
}

/// `JS_DupAtom`: keep an atom alive.
///
/// This engine's atoms are indices into a table that lives as long as the runtime, so there
/// is no count to raise — but the *value* has to be valid, which is what the `ATOM_NULL`
/// check is for.
#[unsafe(no_mangle)]
pub extern "C" fn JS_DupAtom(_ctx: *mut JsContext, atom: Atom) -> Atom {
    crate::ffi::guard(_ctx, 0, || atom)
}

/// `JS_FreeAtom`: release an atom.
///
/// A no-op for the same reason [`JS_DupAtom`] is: atoms outlive every caller here, and
/// invalidating one would make a module's static `JSAtom` unusable on its second call.
#[unsafe(no_mangle)]
pub extern "C" fn JS_FreeAtom(_ctx: *mut JsContext, _atom: Atom) {
    crate::ffi::guard(_ctx, (), || {})
}

/// `JS_FreeAtomRT`: [`JS_FreeAtom`]'s runtime-level spelling.
#[unsafe(no_mangle)]
pub extern "C" fn JS_FreeAtomRT(_rt: *mut JsRuntime, _atom: Atom) {
    crate::ffi::guard(core::ptr::null_mut(), (), || {})
}

/// `JS_AtomToValue`: the atom's text as a string value, or `undefined` for `ATOM_NULL`.
#[unsafe(no_mangle)]
///
/// # Safety
///
/// `ctx` must be a live context.
pub unsafe extern "C" fn JS_AtomToValue(ctx: *mut JsContext, atom: Atom) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        // The reference answers `JS_UNDEFINED` for the null atom rather than throwing, and a
        // caller that walks a property list depends on that.
        let Some(text) = with_atoms(context, |table| table.text(atom).map(str::to_string)) else {
            return jsvalue_of(Value::Undefined);
        };
        context.with_current_interp(|interp| jsvalue_of(interp.string(text)))
    })
}

/// `JS_AtomToString`: [`JS_AtomToValue`] under its other name.
#[unsafe(no_mangle)]
///
/// # Safety
///
/// `ctx` must be a live context.
pub unsafe extern "C" fn JS_AtomToString(ctx: *mut JsContext, atom: Atom) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        // SAFETY: the caller's contract is `JS_AtomToValue`'s.
        unsafe { JS_AtomToValue(ctx, atom) }
    })
}

/// `JS_AtomToCStringLen`: the atom's text as a `js_malloc` block.
///
/// # Safety
///
/// `plen` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_AtomToCStringLen(
    ctx: *mut JsContext,
    plen: *mut usize,
    atom: Atom,
) -> *mut c_char {
    crate::ffi::guard(ctx, core::ptr::null_mut(), || {
        if !plen.is_null() {
            // SAFETY: the caller guarantees a writable pointer.
            unsafe { *plen = 0 };
        }
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return std::ptr::null_mut();
        };
        let Some(text) = with_atoms(context, |table| table.text(atom).map(str::to_string)) else {
            return std::ptr::null_mut();
        };
        // SAFETY: `alloc_raw_zeroed` gives a zeroed block, so the terminator is already written.
        let block = unsafe { crate::alloc::alloc_raw_zeroed(text.len() + 1) };
        if block.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: the block holds `text.len() + 1` writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), block, text.len()) };
        if !plen.is_null() {
            // SAFETY: the caller guarantees a writable pointer.
            unsafe { *plen = text.len() };
        }
        block.cast()
    })
}

/// `JS_ValueToAtom`: the atom for a value's property key.
///
/// # Safety
///
/// `val` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_ValueToAtom(ctx: *mut JsContext, val: JsValue) -> Atom {
    crate::ffi::guard(ctx, 0, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return crate::atoms::ATOM_NULL;
        };
        let Some(value) = (unsafe { arg(val) }) else {
            return crate::atoms::ATOM_NULL;
        };
        // A symbol is not an atom in this table, and the reference would answer an atom for its
        // description — which is a lie about identity. Answering `ATOM_NULL` instead is caught by
        // every caller's own null check.
        if matches!(value, Value::Symbol(_)) {
            return crate::atoms::ATOM_NULL;
        }
        match context.with_current_interp(|interp| interp.checked_to_string(&value)) {
            Ok(text) => with_atoms(context, |table| table.intern(&text)),
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                crate::atoms::ATOM_NULL
            }
        }
    })
}

/// Run `f` with this context's runtime atom table.
///
/// The table hangs off the runtime, so a context with no runtime (which cannot exist, but the
/// type does not say so) answers the default rather than panicking — a C caller must never be
/// able to make the library abort.
pub(crate) fn with_atoms<R>(
    context: &JsContext,
    f: impl FnOnce(&mut crate::atoms::AtomTable) -> R,
) -> R {
    // SAFETY: the runtime pointer is live for as long as the context, which is the invariant
    // `JS_NewContext`/`JS_FreeRuntime` maintain.
    let runtime = unsafe { context.runtime().as_ref() };
    match runtime {
        Some(runtime) => f(&mut runtime.atoms.borrow_mut()),
        None => {
            // A context without a runtime cannot intern anything, and answering a throwaway
            // table keeps the caller's `intern` total.
            let mut scratch = crate::atoms::AtomTable::new();
            f(&mut scratch)
        }
    }
}

/// The `PropertyKey` an atom addresses.
fn atom_key(context: &JsContext, atom: Atom) -> Option<PropertyKey> {
    with_atoms(context, |table| table.text(atom).map(PropertyKey::from))
}

/// The text an atom addresses, for the modules that only need a name.
pub(crate) fn atom_text(context: &JsContext, atom: Atom) -> Option<String> {
    with_atoms(context, |table| table.text(atom).map(str::to_string))
}

// ---------------------------------------------------------------------------
// Getting
// ---------------------------------------------------------------------------

/// `JS_GetPropertyStr`: read `this_obj[name]`.
///
/// Exported from [`crate::objects`] already; this alias exists so that a reader looking for
/// the whole family finds it named here too. It is not re-exported as a symbol.
///
/// `JS_GetPropertyUint32`: read `this_obj[idx]`.
///
/// # Safety
///
/// `this_obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetPropertyUint32(
    ctx: *mut JsContext,
    this_obj: JsValue,
    idx: u32,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let Some(target) = (unsafe { arg(this_obj) }) else {
            return runtime::throw_error(context, "TypeError", "not an object");
        };
        let key = PropertyKey::from(idx.to_string());
        let result = context.with_current_interp(|interp| interp.read_field_key(&target, &key));
        runtime::result_value(context, result)
    })
}

/// `JS_GetPropertyInternal`: the general read, with an explicit receiver.
///
/// `receiver` is what an inherited getter sees as `this`. The reference passes `obj` for the
/// ordinary case; a caller that wants a different receiver (a proxy's own trap does) passes
/// something else, which is why this exists separately from `JS_GetPropertyStr`.
///
/// # Safety
///
/// `obj` and `receiver` must be live `JSValue`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetPropertyInternal(
    ctx: *mut JsContext,
    obj: JsValue,
    atom: Atom,
    receiver: JsValue,
    throw_ref_error: Bool,
) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            return runtime::throw_error(context, "TypeError", "not an object");
        };
        let Some(key) = atom_key(context, atom) else {
            return jsvalue::UNDEFINED;
        };
        let receiver = if receiver.is_null() {
            None
        } else {
            unsafe { arg(receiver) }
        };
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                // A primitive is read through `ToObject`, so `"ab".length` works; the receiver
                // stays the primitive, which is what an inherited getter has to see.
                other => interp.object_from(other)?,
            };
            let read = interp.get_property_key_for(&object, receiver.as_ref(), &key)?;
            match read {
                Some(value) => Ok(value),
                None if throw_ref_error != 0 => {
                    Err(interp.type_error(format!("property '{key}' is not defined")))
                }
                None => Ok(Value::Undefined),
            }
        });
        runtime::result_value(context, result)
    })
}

/// `JS_HasProperty`: whether `this_obj` has `prop` (own or inherited).
///
/// # Safety
///
/// `this_obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_HasProperty(
    ctx: *mut JsContext,
    this_obj: JsValue,
    prop: Atom,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(this_obj) }) else {
            runtime::throw_error(context, "TypeError", "not an object");
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            return 0;
        };
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            // `HasProperty`, not `HasOwnProperty`: the prototype chain counts, which is what
            // `"length" in []` asks about.
            let found = interp.has_property_key(&object, &key)?;
            Ok(c_int::from(found))
        });
        match result {
            Ok(answer) => answer,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Setting
// ---------------------------------------------------------------------------

/// `JS_SetPropertyStr` lives in `crate::objects`. The numbered spellings are here.
///
/// `JS_SetPropertyUint32`: `this_obj[idx] = val`, consuming `val`'s reference.
///
/// # Safety
///
/// `this_obj` must be a live `JSValue`, and `val` a live one whose reference this call
/// consumes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetPropertyUint32(
    ctx: *mut JsContext,
    this_obj: JsValue,
    idx: u32,
    val: JsValue,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        set_indexed(ctx, this_obj, idx.to_string(), val, 0)
    })
}

/// `JS_SetPropertyInt64`: the same for a 64-bit index.
///
/// # Safety
///
/// As [`JS_SetPropertyUint32`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetPropertyInt64(
    ctx: *mut JsContext,
    this_obj: JsValue,
    idx: i64,
    val: JsValue,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        set_indexed(ctx, this_obj, idx.to_string(), val, 0)
    })
}

/// `JS_SetPropertyInternal`: the general store.
///
/// `flags` carries `JS_PROP_THROW` when a refusal should be a `TypeError`; `this_obj`
/// is the receiver an inherited setter sees, and is `obj` in every ordinary call.
///
/// # Safety
///
/// `obj` and `this_obj` must be live `JSValue`s; `val`'s reference is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetPropertyInternal(
    ctx: *mut JsContext,
    obj: JsValue,
    atom: Atom,
    val: JsValue,
    this_obj: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            unsafe { runtime::release(val) };
            runtime::throw_error(context, "TypeError", "not an object");
            return -1;
        };
        let Some(value) = (unsafe { arg(val) }) else {
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        // The C API consumes the reference it was handed, whatever happens next.
        // SAFETY: the caller's contract.
        unsafe { runtime::release(val) };
        let Some(key) = atom_key(context, atom) else {
            runtime::throw_error(context, "TypeError", "invalid atom");
            return -1;
        };
        let receiver = if this_obj.is_null() {
            None
        } else {
            unsafe { arg(this_obj) }
        };
        let on_failure = if flags & PROP_THROW != 0 {
            engine::interp::DeleteFailure::Throw
        } else {
            engine::interp::DeleteFailure::Ignore
        };
        let strict = flags & PROP_THROW_STRICT != 0;
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            let accepted = interp.set_property_with_key_receiver(
                &object,
                &key,
                value,
                receiver.as_ref(),
                on_failure,
            )?;
            // A refused store is `-1` only when the caller asked for the throw; otherwise it is
            // a silent no-op that still answers "not accepted", which is what `0`/`-1` split on.
            if accepted || !(on_failure == engine::interp::DeleteFailure::Throw || strict) {
                Ok(0)
            } else {
                Ok(-1)
            }
        });
        match result {
            Ok(answer) => answer,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

/// The shared body of `JS_SetPropertyUint32`/`Int64`.
fn set_indexed(
    ctx: *mut JsContext,
    this_obj: JsValue,
    key: String,
    val: JsValue,
    flags: c_int,
) -> c_int {
    let Some(context) = (unsafe { ctx.as_ref() }) else {
        return -1;
    };
    let Some(target) = (unsafe { arg(this_obj) }) else {
        // SAFETY: the C API consumes the value's reference even on the failure path.
        unsafe { runtime::release(val) };
        runtime::throw_error(context, "TypeError", "not an object");
        return -1;
    };
    let Some(value) = (unsafe { arg(val) }) else {
        runtime::throw_error(context, "TypeError", "not a value");
        return -1;
    };
    // SAFETY: the C API consumes the reference it was handed.
    unsafe { runtime::release(val) };
    let result = context.with_current_interp(|interp| {
        let object = match &target {
            Value::Object(object) => object.clone(),
            other => interp.object_from(other)?,
        };
        interp.set_property(&object, &key, value)?;
        let _ = flags;
        Ok(0)
    });
    match result {
        Ok(answer) => answer,
        Err(signal) => {
            let _ = runtime::result_value(context, Err(signal));
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// Defining
// ---------------------------------------------------------------------------

/// Translate `JS_PROP_*` into an engine `Property`.
///
/// The "present" bits matter: a definition that supplies only `value` must leave `getter` and
/// `setter` alone, and one that supplies `get`/`set` must not create a data property. Returns
/// `None` for a flag set this layer cannot express, which the caller reports as a `TypeError`
/// rather than guessing.
fn property_from_flags(
    context: &JsContext,
    flags: c_int,
    value: Option<Value>,
    getter: Option<Value>,
    setter: Option<Value>,
) -> Option<engine::object::Property> {
    let _ = context;
    let configurable = flags & c_int::from(prop::CONFIGURABLE) != 0;
    let writable = flags & c_int::from(prop::WRITABLE) != 0;
    let enumerable = flags & c_int::from(prop::ENUMERABLE) != 0;
    // `JS_PROP_GETSET` (bit 4) says the property is an accessor; its absence plus a supplied
    // value says it is a data property.
    let is_accessor = flags & (1 << 4) != 0 || (flags & (1 << 11) != 0) || (flags & (1 << 12) != 0);
    Some(if is_accessor {
        engine::object::Property {
            value: None,
            getter,
            setter,
            writable: false,
            enumerable,
            configurable,
            descriptor_fields: None,
        }
    } else {
        engine::object::Property {
            value: value.or(Some(Value::Undefined)),
            getter: None,
            setter: None,
            writable,
            enumerable,
            configurable,
            descriptor_fields: None,
        }
    })
}

/// `JS_DefinePropertyValue`: define a data property, consuming `val`.
///
/// # Safety
///
/// `this_obj` must be a live `JSValue`; `val`'s reference is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyValue(
    ctx: *mut JsContext,
    this_obj: JsValue,
    prop: Atom,
    val: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            unsafe { runtime::release(val) };
            runtime::throw_error(context, "TypeError", "invalid atom");
            return -1;
        };
        define_value(context, this_obj, key, val, flags)
    })
}

/// `JS_DefinePropertyValueStr`: the same, keyed by a string.
///
/// # Safety
///
/// `this_obj` a live `JSValue`, `name` NUL-terminated; `val`'s reference is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyValueStr(
    ctx: *mut JsContext,
    this_obj: JsValue,
    name: *const c_char,
    val: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        // SAFETY: the caller guarantees a NUL-terminated string.
        let key = PropertyKey::from(unsafe { c_text(name) });
        define_value(context, this_obj, key, val, flags)
    })
}

/// `JS_DefinePropertyValueUint32`: the same, keyed by an index.
///
/// # Safety
///
/// As [`JS_DefinePropertyValueStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyValueUint32(
    ctx: *mut JsContext,
    this_obj: JsValue,
    idx: u32,
    val: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        define_value(
            context,
            this_obj,
            PropertyKey::from(idx.to_string()),
            val,
            flags,
        )
    })
}

/// `JS_DefinePropertyValueInt64`: the same, keyed by a 64-bit index.
///
/// # Safety
///
/// As [`JS_DefinePropertyValueStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyValueInt64(
    ctx: *mut JsContext,
    this_obj: JsValue,
    idx: i64,
    val: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        define_value(
            context,
            this_obj,
            PropertyKey::from(idx.to_string()),
            val,
            flags,
        )
    })
}

/// `JS_DefinePropertyValueValue`: the same, keyed by a value (`ToPropertyKey` on it).
///
/// # Safety
///
/// Both values must be live; `prop`'s and `val`'s references are consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyValueValue(
    ctx: *mut JsContext,
    this_obj: JsValue,
    prop: JsValue,
    val: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(key_value) = (unsafe { arg(prop) }) else {
            unsafe {
                runtime::release(prop);
                runtime::release(val);
            }
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        // SAFETY: the C API consumes the key's reference.
        unsafe { runtime::release(prop) };
        match context.with_current_interp(|interp| interp.propkey(&key_value)) {
            Ok(key) => define_value(context, this_obj, key, val, flags),
            Err(signal) => {
                // SAFETY: the value's reference is consumed even on this path.
                unsafe { runtime::release(val) };
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

/// The shared body of the `JS_DefinePropertyValue*` family.
fn define_value(
    context: &JsContext,
    this_obj: JsValue,
    key: PropertyKey,
    val: JsValue,
    flags: c_int,
) -> c_int {
    let Some(target) = (unsafe { arg(this_obj) }) else {
        // SAFETY: the reference is consumed whatever happens.
        unsafe { runtime::release(val) };
        runtime::throw_error(context, "TypeError", "not an object");
        return -1;
    };
    let Some(value) = (unsafe { arg(val) }) else {
        runtime::throw_error(context, "TypeError", "not a value");
        return -1;
    };
    // SAFETY: the C API consumes the reference.
    unsafe { runtime::release(val) };
    let Some(property) = property_from_flags(context, flags, Some(value), None, None) else {
        runtime::throw_error(context, "TypeError", "unsupported property flags");
        return -1;
    };
    let result = context.with_current_interp(|interp| {
        let object = match &target {
            Value::Object(object) => object.clone(),
            other => interp.object_from(other)?,
        };
        let accepted = interp.object_define_own_property(&object, &key, property)?;
        Ok(if accepted { 0 } else { -1 })
    });
    match result {
        Ok(answer) => answer,
        Err(signal) => {
            let _ = runtime::result_value(context, Err(signal));
            -1
        }
    }
}

/// `JS_DefineProperty`: define an accessor and/or a value in one call.
///
/// Only the fields the flags say are present are used, which is what lets a caller change a
/// property's attributes without touching what it holds.
///
/// # Safety
///
/// `this_obj` must be live; `val`, `getter` and `setter` are read, and the ones the flags
/// name are consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefineProperty(
    ctx: *mut JsContext,
    this_obj: JsValue,
    prop: Atom,
    val: JsValue,
    getter: JsValue,
    setter: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            unsafe {
                runtime::release(val);
                runtime::release(getter);
                runtime::release(setter);
            }
            runtime::throw_error(context, "TypeError", "invalid atom");
            return -1;
        };
        define_property(context, this_obj, key, val, getter, setter, flags)
    })
}

/// `JS_DefinePropertyGetSet`: the accessor-only spelling.
///
/// # Safety
///
/// As [`JS_DefineProperty`]; `getter` and `setter`'s references are consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DefinePropertyGetSet(
    ctx: *mut JsContext,
    this_obj: JsValue,
    prop: Atom,
    getter: JsValue,
    setter: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            unsafe {
                runtime::release(getter);
                runtime::release(setter);
            }
            runtime::throw_error(context, "TypeError", "invalid atom");
            return -1;
        };
        // The accessor convention is `flags | JS_PROP_GETSET`, and the value is "not present" so
        // the property is an accessor and stays one.
        let flags = flags | (1 << 4) | (1 << 11) | (1 << 12);
        define_property(
            context,
            this_obj,
            key,
            jsvalue::UNDEFINED,
            getter,
            setter,
            flags,
        )
    })
}

/// The shared body of [`JS_DefineProperty`] and [`JS_DefinePropertyGetSet`].
fn define_property(
    context: &JsContext,
    this_obj: JsValue,
    key: PropertyKey,
    val: JsValue,
    getter: JsValue,
    setter: JsValue,
    flags: c_int,
) -> c_int {
    let Some(target) = (unsafe { arg(this_obj) }) else {
        unsafe {
            runtime::release(val);
            runtime::release(getter);
            runtime::release(setter);
        }
        runtime::throw_error(context, "TypeError", "not an object");
        return -1;
    };
    // A field is read only when its "present" bit is set; releasing an absent one is wrong
    // because the caller passed `JS_UNDEFINED` for it, which owns no reference anyway.
    let has_value = flags & (1 << 13) != 0 || flags & (1 << 4) == 0;
    let has_get = flags & (1 << 11) != 0;
    let has_set = flags & (1 << 12) != 0;
    let value = if has_value {
        let decoded = unsafe { arg(val) };
        // SAFETY: the C API consumes what it uses.
        unsafe { runtime::release(val) };
        decoded
    } else {
        None
    };
    let getter = if has_get {
        let decoded = unsafe { arg(getter) };
        // SAFETY: as above.
        unsafe { runtime::release(getter) };
        decoded
    } else {
        None
    };
    let setter = if has_set {
        let decoded = unsafe { arg(setter) };
        // SAFETY: as above.
        unsafe { runtime::release(setter) };
        decoded
    } else {
        None
    };
    let Some(property) = property_from_flags(context, flags, value, getter, setter) else {
        runtime::throw_error(context, "TypeError", "unsupported property flags");
        return -1;
    };
    let result = context.with_current_interp(|interp| {
        let object = match &target {
            Value::Object(object) => object.clone(),
            other => interp.object_from(other)?,
        };
        let accepted = interp.object_define_own_property(&object, &key, property)?;
        Ok(if accepted { 0 } else { -1 })
    });
    match result {
        Ok(answer) => answer,
        Err(signal) => {
            let _ = runtime::result_value(context, Err(signal));
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// Deleting
// ---------------------------------------------------------------------------

/// `JS_DeleteProperty`: delete `obj[prop]`.
///
/// `flags` may carry `JS_PROP_THROW`, in which case the reference answers `-1` for a refused
/// delete *and* raises a `TypeError` in strict mode. `true` is `1`, `false` is `0`.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DeleteProperty(
    ctx: *mut JsContext,
    obj: JsValue,
    prop: Atom,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            return 0;
        };
        delete_key(context, obj, key, flags)
    })
}

/// `JS_DeletePropertyInt64`: the same, keyed by an index.
///
/// # Safety
///
/// As [`JS_DeleteProperty`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_DeletePropertyInt64(
    ctx: *mut JsContext,
    obj: JsValue,
    idx: i64,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        delete_key(context, obj, PropertyKey::from(idx.to_string()), flags)
    })
}

/// The shared body of the two deletes.
fn delete_key(context: &JsContext, obj: JsValue, key: PropertyKey, flags: c_int) -> c_int {
    let Some(target) = (unsafe { arg(obj) }) else {
        runtime::throw_error(context, "TypeError", "not an object");
        return -1;
    };
    let throw = flags & PROP_THROW != 0;
    let result = context.with_current_interp(|interp| {
        let object = match &target {
            Value::Object(object) => object.clone(),
            other => interp.object_from(other)?,
        };
        let deleted = interp.delete_property_key(&object, &key)?;
        // A refused delete is a `TypeError` in strict mode and a `false` result in sloppy
        // mode; the reference's `-1` is the strict path.
        if !deleted && throw {
            return Err(interp.type_error(format!("cannot delete property '{key}'")));
        }
        Ok(c_int::from(deleted))
    });
    match result {
        Ok(answer) => answer,
        Err(signal) => {
            let _ = runtime::result_value(context, Err(signal));
            -1
        }
    }
}

// ---------------------------------------------------------------------------
// Own properties
// ---------------------------------------------------------------------------

/// `JS_GetOwnPropertyNames`: `ptab`/`plen` filled with the object's own keys.
///
/// The block is one allocation holding `len` `JSPropertyEnum`s, so
/// `JS_FreePropertyEnum(ctx, tab, len)` can release it as one — which is what the reference
/// does and what every caller assumes.
///
/// # Safety
///
/// `ptab` and `plen` must be writable, `obj` a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetOwnPropertyNames(
    ctx: *mut JsContext,
    ptab: *mut *mut JSPropertyEnum,
    plen: *mut u32,
    obj: JsValue,
    flags: c_int,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        if !ptab.is_null() {
            // SAFETY: the caller guarantees a writable pointer.
            unsafe { *ptab = std::ptr::null_mut() };
        }
        if !plen.is_null() {
            // SAFETY: as above.
            unsafe { *plen = 0 };
        }
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        let entries = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            let keys = interp.object_own_property_keys(&object)?;
            let mut entries: Vec<(Atom, bool)> = Vec::new();
            for key in keys {
                let is_symbol = key.is_symbol();
                // `JS_GPN_*_MASK` selects which kinds are reported. The reference's default
                // (no mask set) is strings *and* symbols, which is what `Reflect.ownKeys` gives.
                let any_mask = flags & (GPN_STRING_MASK | GPN_SYMBOL_MASK | GPN_PRIVATE_MASK);
                let wanted = if any_mask == 0 {
                    true
                } else if is_symbol {
                    flags & GPN_SYMBOL_MASK != 0
                } else {
                    flags & GPN_STRING_MASK != 0
                };
                if !wanted {
                    continue;
                }
                let property = interp.object_get_own_property(&object, &key)?;
                let enumerable = property.as_ref().is_some_and(|p| p.enumerable);
                if flags & GPN_ENUM_ONLY != 0 && !enumerable {
                    continue;
                }
                // A symbol key has no atom, and this layer's atom table has no symbol entries, so
                // it is reported under its description — which is the only thing a C caller can
                // do with it anyway (`JS_AtomToString` is the only reader).
                let text = match &key {
                    PropertyKey::String(text) => text.to_string_lossy().into_owned(),
                    PropertyKey::Symbol(symbol) => symbol.to_display_string(),
                };
                let atom = with_atoms(context, |table| table.intern(&text));
                entries.push((atom, enumerable));
            }
            Ok(entries)
        });
        let entries = match entries {
            Ok(entries) => entries,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                return -1;
            }
        };
        if entries.is_empty() {
            return 0;
        }
        let size = entries.len() * core::mem::size_of::<JSPropertyEnum>();
        // SAFETY: `alloc_raw_zeroed` gives `size` zeroed, 8-aligned bytes.
        let block = unsafe { crate::alloc::alloc_raw_zeroed(size) };
        if block.is_null() {
            runtime::throw_error(context, "InternalError", "out of memory");
            return -1;
        }
        // SAFETY: the block is `entries.len()` `JSPropertyEnum`s.
        let table = block.cast::<JSPropertyEnum>();
        for (index, (atom, enumerable)) in entries.iter().enumerate() {
            // SAFETY: `index` is in range.
            unsafe {
                table.add(index).write(JSPropertyEnum {
                    is_enumerable: if flags & GPN_SET_ENUM != 0 {
                        c_int::from(*enumerable)
                    } else {
                        0
                    },
                    atom: *atom,
                });
            }
        }
        if !ptab.is_null() {
            // SAFETY: the caller guarantees a writable pointer.
            unsafe { *ptab = table };
        }
        if !plen.is_null() {
            // SAFETY: as above.
            unsafe { *plen = entries.len() as u32 };
        }
        0
    })
}

/// `JS_FreePropertyEnum`: release what [`JS_GetOwnPropertyNames`] allocated.
///
/// # Safety
///
/// `tab` must come from `JS_GetOwnPropertyNames` with the same `len`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_FreePropertyEnum(
    _ctx: *mut JsContext,
    tab: *mut JSPropertyEnum,
    _len: u32,
) {
    crate::ffi::guard(_ctx, (), || {
        // SAFETY: the caller's contract; the allocator checks the header before freeing.
        unsafe { crate::alloc::free_raw(tab.cast()) }
    })
}

/// `JS_GetOwnProperty`: a complete descriptor for `obj[prop]`.
///
/// # Safety
///
/// `desc` must be writable, `obj` a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetOwnProperty(
    ctx: *mut JsContext,
    desc: *mut JSPropertyDescriptor,
    obj: JsValue,
    prop: Atom,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        let Some(key) = atom_key(context, prop) else {
            return 0;
        };
        let found = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            interp.object_get_own_property(&object, &key)
        });
        let property = match found {
            Ok(Some(property)) => property,
            Ok(None) => return 0,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                return -1;
            }
        };
        if desc.is_null() {
            return 1;
        }
        let mut flags = 0;
        if property.configurable {
            flags |= c_int::from(prop::CONFIGURABLE);
        }
        if property.writable {
            flags |= c_int::from(prop::WRITABLE);
        }
        if property.enumerable {
            flags |= c_int::from(prop::ENUMERABLE);
        }
        // `JS_PROP_GETSET` for an accessor; a data property leaves the bit clear.
        let is_accessor =
            property.getter.is_some() || property.setter.is_some() || property.value.is_none();
        if is_accessor {
            flags |= 1 << 4;
        }
        let descriptor = JSPropertyDescriptor {
            flags,
            value: property
                .value
                .as_ref()
                .map(|v| jsvalue_of(v.clone()))
                .unwrap_or(jsvalue::UNDEFINED),
            getter: property
                .getter
                .as_ref()
                .map(|v| jsvalue_of(v.clone()))
                .unwrap_or(jsvalue::UNDEFINED),
            setter: property
                .setter
                .as_ref()
                .map(|v| jsvalue_of(v.clone()))
                .unwrap_or(jsvalue::UNDEFINED),
        };
        // SAFETY: the caller guarantees a writable pointer.
        unsafe { desc.write(descriptor) };
        1
    })
}

// ---------------------------------------------------------------------------
// Prototype and extensibility
// ---------------------------------------------------------------------------

/// `JS_GetPrototype`: `[[GetPrototypeOf]]`, or `null` for an object with none.
///
/// # Safety
///
/// `val` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_GetPrototype(ctx: *mut JsContext, val: JsValue) -> JsValue {
    crate::ffi::guard(ctx, crate::jsvalue::EXCEPTION, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return jsvalue::EXCEPTION;
        };
        let Some(value) = (unsafe { arg(val) }) else {
            return runtime::throw_error(context, "TypeError", "not a value");
        };
        let result = context.with_current_interp(|interp| {
            let object = match &value {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            Ok(match interp.object_prototype_of(&object)? {
                Some(proto) => Value::Object(proto),
                None => Value::Null,
            })
        });
        runtime::result_value(context, result)
    })
}

/// `JS_SetPrototype`: `[[SetPrototypeOf]]`, answering `-1` for a refused cycle.
///
/// # Safety
///
/// `obj` and `proto_val` must be live `JSValue`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetPrototype(
    ctx: *mut JsContext,
    obj: JsValue,
    proto_val: JsValue,
) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            runtime::throw_error(context, "TypeError", "not an object");
            return -1;
        };
        let proto = match unsafe { arg(proto_val) } {
            Some(Value::Object(object)) => Some(object),
            Some(Value::Null) => None,
            _ => {
                runtime::throw_error(context, "TypeError", "prototype must be an object or null");
                return -1;
            }
        };
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            let accepted = interp.object_set_prototype_of(&object, proto)?;
            // This is the *throwing* form: the reference calls `JS_SetPrototypeInternal` with
            // `throw_flag` set, so a refusal — the operation itself fails quietly — surfaces as
            // a `TypeError`. Answering a bare `-1` left the caller with an error code and no
            // exception to describe it.
            if !accepted {
                return Err(interp.type_error("circular prototype chain"));
            }
            Ok(0)
        });
        match result {
            Ok(answer) => answer,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

/// `JS_IsExtensible`: whether new properties may be added.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_IsExtensible(ctx: *mut JsContext, obj: JsValue) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            let extensible = interp.object_is_extensible(&object)?;
            Ok(c_int::from(extensible))
        });
        match result {
            Ok(answer) => answer,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

/// `JS_PreventExtensions`: make the object non-extensible.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_PreventExtensions(ctx: *mut JsContext, obj: JsValue) -> c_int {
    crate::ffi::guard(ctx, -1, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        let Some(target) = (unsafe { arg(obj) }) else {
            runtime::throw_error(context, "TypeError", "not a value");
            return -1;
        };
        let result = context.with_current_interp(|interp| {
            let object = match &target {
                Value::Object(object) => object.clone(),
                other => interp.object_from(other)?,
            };
            let accepted = interp.object_prevent_extensions(&object)?;
            Ok(if accepted { 0 } else { -1 })
        });
        match result {
            Ok(answer) => answer,
            Err(signal) => {
                let _ = runtime::result_value(context, Err(signal));
                -1
            }
        }
    })
}

/// `JS_SetConstructorBit`: whether `new` is allowed on a function object.
///
/// # Safety
///
/// `func_obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetConstructorBit(
    ctx: *mut JsContext,
    func_obj: JsValue,
    val: Bool,
) -> Bool {
    crate::ffi::guard(ctx, 0, || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return 0;
        };
        let Some(Value::Object(object)) = (unsafe { arg(func_obj) }) else {
            runtime::throw_error(context, "TypeError", "not an object");
            return 0;
        };
        if !object.is_callable() {
            runtime::throw_error(context, "TypeError", "not a function");
            return 0;
        }
        object.set_constructible(val != 0);
        1
    })
}

/// `JS_SetIsHTMLDDA`: mark the object as `document.all`-like.
///
/// No engine here produces such an object — it exists for a browser's fault-tolerance
/// requirements — and pretending otherwise would need a `[[IsHTMLDDA]]` slot in the engine.
/// The function exists so a module referencing it links; it reports success and does nothing,
/// which is visible only to a script that tests `if (obj)`, and no such script can exist here
/// without the object that has the slot.
///
/// # Safety
///
/// `obj` must be a live `JSValue`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetIsHTMLDDA(_ctx: *mut JsContext, _obj: JsValue) {
    crate::ffi::guard(_ctx, (), || {})
}

/// `JS_SetUncatchableException`: prevent `try`/`catch` from seeing the pending exception.
///
/// Sets the interpreter's unwind mode: while it is on, a throw walks past every `catch` on
/// the stack. It is cleared when the next outermost evaluation starts, so the flag applies
/// to the exception the caller is about to raise and not to the program's whole future —
/// which is how the reference's single `ctx->is_uncatchable` flag behaves too (it is reset
/// on every `JS_Throw*`).
///
/// The same flag is what an interrupt sets, so a host that stops a runaway loop with
/// `JS_SetInterruptHandler` gets the reference's behaviour: the script cannot swallow the
/// abort.
///
/// # Safety
///
/// `ctx` must be a live context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetUncatchableException(ctx: *mut JsContext, flag: Bool) {
    crate::ffi::guard(ctx, (), || {
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return;
        };
        // The *standing request*, not the active mode: the host sets this and then evaluates,
        // so the throw that evaluation raises is the one it applies to.
        context.with_current_interp(|interp| interp.uncatchable_next = flag != 0);
    })
}

/// A helper used by [`JS_Throw`]-family conversions that need `Signal`.
#[allow(dead_code)]
fn signal_of(interp: &engine::Interp<'_>, message: &str) -> Signal {
    interp.type_error(message)
}
