# quickjs-capi

The QuickJS C API, on top of the pure-Rust engine. This is M15 in
[`docs/m15-plan.md`](https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m15-plan.md):
the library that makes `libquickjs.so` replaceable at link time, so the existing Go, Python
and Rust bindings — and every C module written against `quickjs.h` — keep working.

**Status: in progress.** S1 (host classes, in the engine) and S2 (the value/allocator
layer, below) are done. S3–S7 are the remaining 184 symbols. The crate is
`publish = false` until the surface is complete: a `libquickjs` missing half its symbols is
worse than no `libquickjs`.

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
