# quickjs-capi

The QuickJS C API, on top of the pure-Rust engine. This is M15 in
[`docs/m15-plan.md`](https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m15-plan.md):
the library that makes `libquickjs.so` replaceable at link time, so the existing Go, Python
and Rust bindings — and every C module written against `quickjs.h` — keep working.

**Status: in progress.** S1 (host classes, in the engine) through S5 (binary JSON) are done:
56 of the reference's 211 symbols are exported, a real C class — `Point`, with an opaque
payload, magic accessors and a finalizer — compiles against the reference header and links
against this library, and `qjs -m` loads `fib.so`/`point.so`/`bjson.so` with output
**byte-identical** to the reference. All three acceptance drivers pass. The crate is
`publish = false` until the surface is complete: a `libquickjs` missing three quarters of its
symbols is worse than no `libquickjs`.

## Why this is not a shim

`quickjs.h` ships 119 of its "functions" as `static inline`, and they run in *the caller's*
translation unit:

```c
static inline void JS_FreeValue(JSContext *ctx, JSValue v) {
    if (JS_VALUE_HAS_REF_COUNT(v)) {
        JSRefCountHeader *p = __js_rc(JS_VALUE_GET_PTR(v));  /* (uint32_t *)ptr - 1 */
        if (--p->ref_count <= 0) __JS_FreeValue(ctx, v);
    }
}
```

Compiled C never asks the library how a `JSValue` is laid out — it decodes the bits and
writes through a raw pointer. So the boundary cannot be a conversion layer, and a handle
table (a `JSValue` that is really an index) segfaults on the first `JS_DupValue`. Two things
have to be bit-compatible:

| | what it is | where |
|---|---|---|
| `JSValue` | 8 bytes, NaN-boxed: tag in bits 47..64, payload below | `src/jsvalue.rs` |
| reference counts | an `int` at `payload - 4`, written by the caller | `src/alloc.rs` |

## The parts

* `src/jsvalue.rs` — tags, `encode`/`decode` of the bit patterns, and the constructors.
  Pure integer arithmetic, no `unsafe`. `tests/abi.rs` pins every constant against what
  `gcc` printed for the same expression in the reference header.
* `src/alloc.rs` — the magic-header allocator. Every block is
  `[u32 kind+size][i32 ref_count][payload]`, so `payload - 4` is the count and `payload` is
  what `JS_VALUE_GET_PTR` returns. `js_malloc`/`js_free` use the same allocator as the value
  boxes, because `bjson.c` frees a `JS_WriteObject` buffer we allocated.
* `src/convert.rs` — engine `Value` ⇄ `JsValue`. Primitives map to bits; anything with a
  reference count is boxed with a count of one, and the last `JS_FreeValue` drops the box
  and with it the engine's handle. That is where a host class's `finalizer` runs.
* `src/cdefs.rs` — the C structs C fills in and we read (`JSCFunctionListEntry`,
  `JSClassDef`, the exotic traps), every offset asserted against `offsetof` on this
  platform.
* `src/runtime.rs` — `JSRuntime`/`JSContext`, `JS_Eval`, pending exceptions, and the
  thread-local that lets a C callback find the live interpreter it was called from.
* `src/objects.rs` — the object/property/function/class API.
* `src/modules.rs` — `JS_NewCModule` and friends, and the `dlopen`/`dlsym` that finds a
  `.so`'s `js_init_module`.
* `src/host.rs` — the host session: publishes the running interpreter so a C function
  called from a script can reach the API.
* `src/bjson.rs` — `JS_WriteObject`/`JS_ReadObject` (a format of this crate's own; see the
  module docs for why that is legitimate) and the `ArrayBuffer` bridge.

## The re-entrancy channel

A C function installed by a module is called with nothing but a `JSContext *`, and the
engine is *inside* a call while it runs — it holds the `&mut Interp` that `JS_ToInt32` has
to use. There is no second interpreter to hand out, so a callback reaches the live one
through a thread-local raw pointer that every entry point installs and every API function
reads. Miss that and the failure looks like a broken module: each API call answers an
exception with no message, because there is no current context to describe it.

## Checking it

```sh
cargo test -p quickjs-capi                 # bit encoding, allocator, C's own arithmetic
./scripts/m15-capi.sh --abi                # a C program linked against libquickjs.so
./scripts/m15-capi.sh --symbols            # what the acceptance files need vs what we export
```

`--abi` is the one that matters for the ABI: it compiles a C file against the *reference*
`quickjs.h` and links it against *our* library, so the header's inline constructors expand in
that translation unit and `js_mallocz` resolves from our `.so`. It is part of
`scripts/check.sh`.
