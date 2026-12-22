//! The unwind barrier every C ABI export goes through.
//!
//! A Rust panic must not cross `extern "C"`. Each export in this crate wraps its body in
//! [`guard`], which catches a panic, leaves the default hook free to print the diagnostic,
//! records an `InternalError` when there is a context to carry it, and answers the API's
//! failure value.
//!
//! The barrier is deliberately narrow. Engine bugs are still bugs: the panic hook prints
//! them as usual. The fallback only turns "Rust unwound" into a value the C caller can
//! test, so a failed call does not take down a host process.

use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;

use crate::runtime::JsContext;

/// Catch a panic from an export body and answer `fallback`.
pub(crate) fn guard<T>(context: *mut JsContext, fallback: T, body: impl FnOnce() -> T) -> T {
    let result = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        if take_injected_panic() {
            panic!("injected panic at the C ABI boundary");
        }
        body()
    }));
    match result {
        Ok(value) => value,
        Err(_) => {
            report_panic(context);
            fallback
        }
    }
}

/// Make the panic visible through the context's pending exception.
///
/// Reporting is best-effort and runs inside its own barrier: if building the error itself
/// panics, the export still has to return its fallback. An already-pending exception is
/// left alone; it is the more precise error for the operation that failed.
fn report_panic(context: *mut JsContext) {
    if context.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: every export's contract keeps its `ctx` alive for the duration of the
        // call. `JS_FreeContext` is the one destructor that can invalidate it while
        // unwinding, so that export deliberately passes no context to the barrier.
        let Some(context) = (unsafe { context.as_ref() }) else {
            return;
        };
        if context.has_pending() {
            return;
        }
        let _ = crate::runtime::throw_error(context, "InternalError", "native API call panicked");
    }));
}

#[cfg(test)]
thread_local! {
    static INJECT_PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn arm_injected_panic() {
    INJECT_PANIC.with(|armed| armed.set(true));
}

#[cfg(test)]
fn take_injected_panic() -> bool {
    INJECT_PANIC.with(|armed| armed.replace(false))
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::arm_injected_panic;
    use crate::cdefs::{ClassId, JSClassDef};
    use crate::jsvalue;
    use crate::runtime::{self, JsContext, JsRuntime};

    struct Engine {
        runtime: *mut JsRuntime,
        context: *mut JsContext,
    }

    impl Engine {
        fn new() -> Self {
            let runtime = runtime::JS_NewRuntime();
            assert!(!runtime.is_null());
            // SAFETY: the runtime was just created and is freed in `drop`.
            let context = unsafe { runtime::JS_NewContext(runtime) };
            assert!(!context.is_null());
            Self { runtime, context }
        }

        fn eval(&self, source: &str) -> crate::JsValue {
            // SAFETY: `source` is valid for the length passed, the filename is a static
            // NUL-terminated string, and the context is live for this test.
            let value = unsafe {
                runtime::JS_Eval(
                    self.context,
                    source.as_ptr().cast(),
                    source.len(),
                    c"panic-boundary-test".as_ptr(),
                    0,
                )
            };
            assert!(!value.is_exception(), "{source} threw");
            value
        }

        fn assert_usable(&self) {
            let value = self.eval("1 + 1");
            // SAFETY: the value was returned as a new reference and is not used again.
            unsafe { runtime::release(value) };
        }

        fn take_pending_error(&self) -> String {
            // SAFETY: the context is live and this test owns its pending exception.
            assert_eq!(unsafe { crate::state::JS_HasException(self.context) }, 1);
            // SAFETY: the context is live; taking the pending exception transfers it here.
            let value = unsafe { runtime::JS_GetException(self.context) };
            assert!(!value.is_exception());
            // SAFETY: `value` is a live `JSValue` for the duration of this call.
            assert_ne!(unsafe { crate::calls::JS_IsError(self.context, value) }, 0);
            // SAFETY: `value` is live and the returned string is owned until freed below.
            let text = unsafe { crate::conversions::JS_ToCStringNZ(self.context, value) };
            assert!(!text.is_null());
            // SAFETY: `JS_ToCStringNZ` returned a live NUL-terminated string.
            let message = unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned();
            // SAFETY: `text` came from `JS_ToCStringNZ` and is not used afterwards.
            unsafe { crate::objects::JS_FreeCString(self.context, text) };
            // SAFETY: `value` came from `JS_GetException` and is not used afterwards.
            unsafe { runtime::release(value) };
            message
        }

        fn assert_pending_internal_error(&self) {
            let message = self.take_pending_error();
            assert!(
                message.contains("InternalError"),
                "pending error was {message:?}"
            );
        }
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: both pointers came from the constructors in `new` and are freed once.
            unsafe {
                runtime::JS_FreeContext(self.context);
                runtime::JS_FreeRuntime(self.runtime);
            }
        }
    }

    #[test]
    fn jsvalue_fallback_is_an_exception() {
        let engine = Engine::new();
        arm_injected_panic();
        // SAFETY: the context is live for the call.
        let value = unsafe { crate::objects::JS_NewObject(engine.context) };
        assert!(value.is_exception());
        engine.assert_pending_internal_error();
        engine.assert_usable();
    }

    #[test]
    fn integer_fallback_is_minus_one() {
        let engine = Engine::new();
        let array = engine.eval("[]");
        arm_injected_panic();
        // SAFETY: the context and array value are live.
        let answer = unsafe { crate::calls::JS_IsArray(engine.context, array) };
        assert_eq!(answer, -1);
        engine.assert_pending_internal_error();
        // SAFETY: the context and array value are still live; the pending value is gone.
        assert_eq!(
            unsafe { crate::calls::JS_IsArray(engine.context, array) },
            1
        );
        // SAFETY: the array is an owned reference and is not used again.
        unsafe { runtime::release(array) };
        engine.assert_usable();
    }

    #[test]
    fn boolean_fallback_is_false() {
        let engine = Engine::new();
        let function = engine.eval("(function () {})");
        arm_injected_panic();
        // SAFETY: the context and function value are live.
        let answer = unsafe { crate::calls::JS_IsFunction(engine.context, function) };
        assert_eq!(answer, 0);
        engine.assert_pending_internal_error();
        // SAFETY: the context and function value are still live.
        assert_eq!(
            unsafe { crate::calls::JS_IsFunction(engine.context, function) },
            1
        );
        // SAFETY: the function is an owned reference and is not used again.
        unsafe { runtime::release(function) };
        engine.assert_usable();
    }

    #[test]
    fn pointer_fallbacks_are_null() {
        let engine = Engine::new();
        arm_injected_panic();
        // SAFETY: the context is live.
        let runtime = unsafe { crate::objects::JS_GetRuntime(engine.context) };
        assert!(runtime.is_null());
        engine.assert_pending_internal_error();
        // SAFETY: the context is live.
        assert!(!unsafe { crate::objects::JS_GetRuntime(engine.context) }.is_null());

        arm_injected_panic();
        // SAFETY: the context is live and the size is a plain allocation request.
        let allocation = unsafe { crate::js_malloc(engine.context, 16) };
        assert!(allocation.is_null());
        engine.assert_pending_internal_error();
        // SAFETY: the context is live and the size is a plain allocation request.
        let allocation = unsafe { crate::js_malloc(engine.context, 16) };
        assert!(!allocation.is_null());
        // SAFETY: `allocation` came from `js_malloc` and is not used afterwards.
        unsafe { crate::js_free(engine.context, allocation) };

        let text = engine.eval("'boundary'");
        arm_injected_panic();
        // SAFETY: the context and string value are live.
        let c_string = unsafe { crate::conversions::JS_ToCStringNZ(engine.context, text) };
        assert!(c_string.is_null());
        engine.assert_pending_internal_error();
        // SAFETY: the context and string value are still live.
        let c_string = unsafe { crate::conversions::JS_ToCStringNZ(engine.context, text) };
        assert!(!c_string.is_null());
        // SAFETY: `c_string` came from `JS_ToCStringNZ`.
        assert_eq!(
            unsafe { CStr::from_ptr(c_string) }.to_str().unwrap(),
            "boundary"
        );
        // SAFETY: `c_string` came from `JS_ToCStringNZ` and is not used afterwards.
        unsafe { crate::objects::JS_FreeCString(engine.context, c_string) };
        // SAFETY: the string is an owned reference and is not used again.
        unsafe { runtime::release(text) };
        engine.assert_usable();
    }

    #[test]
    fn atom_fallback_is_zero() {
        let engine = Engine::new();
        arm_injected_panic();
        // SAFETY: the context is live and the static string is NUL-terminated.
        let atom = unsafe { crate::properties::JS_NewAtom(engine.context, c"boundary".as_ptr()) };
        assert_eq!(atom, 0);
        engine.assert_pending_internal_error();
        // SAFETY: the context is live and the static string is NUL-terminated.
        let atom = unsafe { crate::properties::JS_NewAtom(engine.context, c"boundary".as_ptr()) };
        assert_ne!(atom, 0);
        // SAFETY: `atom` came from `JS_NewAtom` and is not used afterwards.
        crate::properties::JS_FreeAtom(engine.context, atom);
        engine.assert_usable();
    }

    #[test]
    fn class_id_fallback_is_zero() {
        let engine = Engine::new();
        let mut class_id: ClassId = 0;
        arm_injected_panic();
        // SAFETY: `class_id` is writable for the duration of the call.
        let answer = unsafe { crate::objects::JS_NewClassID(&mut class_id) };
        assert_eq!(answer, 0);
        assert_eq!(class_id, 0);
        // SAFETY: `class_id` is writable for the duration of the call.
        let answer = unsafe { crate::objects::JS_NewClassID(&mut class_id) };
        assert_ne!(answer, 0);
        assert_eq!(answer, class_id);
        engine.assert_usable();
    }

    #[test]
    fn size_fallback_is_zero() {
        let engine = Engine::new();
        // SAFETY: the context is live and the size is a plain allocation request.
        let allocation = unsafe { crate::js_malloc(engine.context, 16) };
        assert!(!allocation.is_null());
        arm_injected_panic();
        // SAFETY: `allocation` is a live allocation from `js_malloc`.
        let size = unsafe { crate::js_malloc_usable_size(engine.context, allocation) };
        assert_eq!(size, 0);
        engine.assert_pending_internal_error();
        // SAFETY: `allocation` is still live.
        assert!(unsafe { crate::js_malloc_usable_size(engine.context, allocation) } > 0);
        // SAFETY: `allocation` came from `js_malloc` and is not used afterwards.
        unsafe { crate::js_free(engine.context, allocation) };
        engine.assert_usable();
    }

    #[test]
    fn int64_fallback_is_zero() {
        let engine = Engine::new();
        arm_injected_panic();
        // SAFETY: the context is live; this API only ignores it normally.
        let waiters = unsafe { crate::buffers::JS_AtomicsPollWaiters(engine.context) };
        assert_eq!(waiters, 0);
        engine.assert_pending_internal_error();
        // SAFETY: the context is live.
        assert_eq!(
            unsafe { crate::buffers::JS_AtomicsPollWaiters(engine.context) },
            0
        );
        engine.assert_usable();
    }

    #[test]
    fn void_fallback_still_reports_the_panic() {
        let engine = Engine::new();
        arm_injected_panic();
        crate::intrinsics::JS_AddIntrinsicRegExpCompiler(engine.context);
        engine.assert_pending_internal_error();
        engine.assert_usable();
    }

    #[test]
    fn strip_info_keeps_its_stored_value_when_the_fallback_is_used() {
        let engine = Engine::new();
        // SAFETY: the runtime is live.
        unsafe { crate::state::JS_SetStripInfo(engine.runtime, 7) };
        // SAFETY: the runtime is live.
        assert_eq!(unsafe { crate::state::JS_GetStripInfo(engine.runtime) }, 7);
        arm_injected_panic();
        // SAFETY: the runtime is live.
        assert_eq!(unsafe { crate::state::JS_GetStripInfo(engine.runtime) }, 0);
        // SAFETY: the runtime is live.
        assert_eq!(unsafe { crate::state::JS_GetStripInfo(engine.runtime) }, 7);
        engine.assert_usable();
    }

    #[test]
    fn registered_class_fallback_is_false() {
        let engine = Engine::new();
        let mut class_id: ClassId = 0;
        // SAFETY: `class_id` is writable for the duration of the call.
        let class_id = unsafe { crate::objects::JS_NewClassID(&mut class_id) };
        let class_def = JSClassDef {
            class_name: c"panic-boundary-class".as_ptr(),
            finalizer: None,
            gc_mark: None,
            call: None,
            exotic: core::ptr::null(),
        };
        // SAFETY: the runtime is live and the static name outlives the class.
        assert_eq!(
            unsafe { crate::objects::JS_NewClass(engine.runtime, class_id, &class_def) },
            0
        );
        // SAFETY: the runtime is live.
        assert_eq!(
            unsafe { crate::objects::JS_IsRegisteredClass(engine.runtime, class_id) },
            1
        );
        arm_injected_panic();
        // SAFETY: the runtime is live.
        assert_eq!(
            unsafe { crate::objects::JS_IsRegisteredClass(engine.runtime, class_id) },
            0
        );
        // SAFETY: the runtime is live.
        assert_eq!(
            unsafe { crate::objects::JS_IsRegisteredClass(engine.runtime, class_id) },
            1
        );
        engine.assert_usable();
    }

    #[test]
    fn exception_test_fallback_is_true() {
        arm_injected_panic();
        assert_eq!(crate::runtime::JS_IsException(jsvalue::UNDEFINED), 1);
        assert_eq!(crate::runtime::JS_IsException(jsvalue::UNDEFINED), 0);
    }

    #[test]
    fn has_exception_fallback_is_true() {
        let engine = Engine::new();
        // SAFETY: the context is live.
        assert_eq!(unsafe { crate::state::JS_HasException(engine.context) }, 0);
        arm_injected_panic();
        // SAFETY: the context is live.
        assert_eq!(unsafe { crate::state::JS_HasException(engine.context) }, 1);
        engine.assert_pending_internal_error();
        // SAFETY: the context is live and the pending exception was consumed above.
        assert_eq!(unsafe { crate::state::JS_HasException(engine.context) }, 0);
        engine.assert_usable();
    }

    #[test]
    fn promise_state_fallback_is_rejected() {
        let engine = Engine::new();
        let promise = engine.eval("new Promise(function () {})");
        // SAFETY: the context and promise value are live.
        assert_eq!(
            unsafe { crate::calls::JS_PromiseState(engine.context, promise) },
            0
        );
        arm_injected_panic();
        // SAFETY: the context and promise value are live.
        assert_eq!(
            unsafe { crate::calls::JS_PromiseState(engine.context, promise) },
            2
        );
        engine.assert_pending_internal_error();
        // SAFETY: the context and promise value are still live.
        assert_eq!(
            unsafe { crate::calls::JS_PromiseState(engine.context, promise) },
            0
        );
        // SAFETY: the promise is an owned reference and is not used again.
        unsafe { runtime::release(promise) };
        engine.assert_usable();
    }

    #[test]
    fn an_existing_pending_error_is_not_replaced() {
        let engine = Engine::new();
        let source = c"throw new Error('original failure')";
        // SAFETY: the source and filename are live, and the context is live.
        let thrown = unsafe {
            runtime::JS_Eval(
                engine.context,
                source.as_ptr(),
                source.to_bytes().len(),
                c"panic-boundary-test".as_ptr(),
                0,
            )
        };
        assert!(thrown.is_exception());

        arm_injected_panic();
        // SAFETY: the context is live.
        let value = unsafe { crate::objects::JS_NewObject(engine.context) };
        assert!(value.is_exception());
        let message = engine.take_pending_error();
        assert!(
            message.contains("original failure"),
            "pending error was {message:?}"
        );
        assert!(!message.contains("InternalError"));
        engine.assert_usable();
    }

    #[test]
    fn every_export_is_behind_the_guard() {
        let source_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let marker = format!("#[unsafe({}no_mangle)]", "");
        let mut files: Vec<_> = std::fs::read_dir(&source_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("rs"))
            .collect();
        files.sort();
        let mut exports = 0;
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let mut rest = source.as_str();
            while let Some(position) = rest.find(&marker) {
                let after_attribute = &rest[position + marker.len()..];
                let function = after_attribute
                    .find("extern \"C\" fn")
                    .unwrap_or_else(|| panic!("attribute without an export in {}", path.display()));
                let signature = &after_attribute[function..];
                let brace = signature
                    .find('{')
                    .unwrap_or_else(|| panic!("export without a body in {}", path.display()));
                assert!(
                    signature[brace..].starts_with("{\n    crate::ffi::guard("),
                    "{} has an export without the panic boundary",
                    path.display()
                );
                exports += 1;
                rest = after_attribute;
            }
        }
        assert_eq!(exports, 223, "the C ABI export inventory changed");
    }
}
