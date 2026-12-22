//! `JS_AddIntrinsic*`: installing the built-in objects a context needs.
//!
//! # The one structural fact
//!
//! This engine installs every intrinsic when a context's interpreter is built
//! (`builtins::install`), so a context that exists at all already has them. The reference
//! splits installation into sixteen calls because it wants a *reduced* context — `JS_NewContextRaw`
//! plus a chosen subset — and because a context it never evaluates in must cost nothing.
//!
//! So these functions are all the same function, and they answer `0` (success). That is not a
//! stub: it is what "the intrinsic is installed" means here, and the alternative — a
//! lazily-filled realm that can be half-installed — would add a state to the engine that no
//! script can observe and that every builtin would have to check.
//!
//! # `JS_AddIntrinsicIntl` and `JS_AddIntrinsicTemporal` are the two real ones
//!
//! Everything else is installed with the realm, but `Intl` and `Temporal` are *features*
//! (M14 and M13) and are on only when the library was built with them **and** the host asked:
//! the reference splits it the same way, with `CONFIG_TEMPORAL_INTL=y` and a runtime call.
//!
//! So these two answer `-1` for a build that has no such tables — a host is told now rather
//! than at the first `new Intl.NumberFormat`, whose `TypeError` would look like a bug in the
//! host — and `0` otherwise, having switched the namespace on for that context. A context
//! whose realm has already been built cannot be retrofitted (the namespace is installed while
//! the realm is constructed), and that is also `-1`: the honest answer to "is it on now".

use crate::runtime::JsContext;

/// The answer every installed intrinsic gives: `0`, meaning success.
fn installed(_ctx: *mut JsContext) -> core::ffi::c_int {
    0
}

/// `JS_AddIntrinsicBaseObjects`: `Object`, `Function`, `Array`, `String`, `Number`, …
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicBaseObjects(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicDate`: `Date`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicDate(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicEval`: `eval` and `Function`'s runtime compilation.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicEval(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicStringNormalize`: `String.prototype.normalize`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicStringNormalize(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicRegExp`: `RegExp`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicRegExp(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicRegExpCompiler`: the regexp-to-bytecode compiler.
///
/// Void because the reference has no way to fail it; the engine's regexp engine is a
/// backtracking matcher over the parsed pattern, so there is nothing to compile.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicRegExpCompiler(_ctx: *mut JsContext) {
    crate::ffi::guard(_ctx, (), || {})
}

/// `JS_AddIntrinsicJSON`: `JSON`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicJSON(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicProxy`: `Proxy` and `Reflect`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicProxy(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicMapSet`: `Map`, `Set`, `WeakMap`, `WeakSet`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicMapSet(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicTypedArrays`: `ArrayBuffer`, the views and `DataView`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicTypedArrays(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicPromise`: `Promise`, and `Symbol.asyncIterator`'s machinery.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicPromise(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicWeakRef`: `WeakRef` and `FinalizationRegistry`.
#[unsafe(no_mangle)]
pub extern "C" fn JS_AddIntrinsicWeakRef(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || installed(ctx))
}

/// `JS_AddIntrinsicIntl`: `Intl` — `NumberFormat`, `DateTimeFormat`, `Collator`, …
///
/// `0` when this library was built with the `intl` feature (and the realm has not been built
/// yet without it), `-1` otherwise.
///
/// # Safety
///
/// `ctx` must be a live context from [`crate::runtime::JS_NewContext`], or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_AddIntrinsicIntl(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || {
        // SAFETY: the caller's contract is that `ctx` is live or null; a null one has nothing to
        // install into, which is the same answer as a build without the tables.
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        c_int_of(context.enable_intl())
    })
}

/// `JS_AddIntrinsicTemporal`: `Temporal` — `Instant`, `PlainDate`, `ZonedDateTime`, …
///
/// `0` when this library was built with the `temporal` feature, `-1` otherwise.
///
/// # Safety
///
/// As [`JS_AddIntrinsicIntl`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_AddIntrinsicTemporal(ctx: *mut JsContext) -> core::ffi::c_int {
    crate::ffi::guard(ctx, -1, || {
        // SAFETY: as [`JS_AddIntrinsicIntl`].
        let Some(context) = (unsafe { ctx.as_ref() }) else {
            return -1;
        };
        c_int_of(context.enable_temporal())
    })
}

/// `0` for "installed", `-1` for "this build/context does not have it" — the reference's
/// success and failure answers.
fn c_int_of(installed: bool) -> core::ffi::c_int {
    if installed { 0 } else { -1 }
}

/// `JS_SetLocaleCallbacks`: install a locale implementation.
///
/// There is no place to put one — nothing in the engine consults locale callbacks, because
/// there is no `Intl` and `toLocaleString` falls back to `toString` — so the pointer is
/// accepted and dropped. A host that installs one gets the default behaviour, which the README
/// records next to `JS_AddIntrinsicIntl`.
///
/// # Safety
///
/// `callbacks` is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JS_SetLocaleCallbacks(
    _ctx: *mut JsContext,
    _callbacks: *const core::ffi::c_void,
) {
    crate::ffi::guard(_ctx, (), || {})
}
