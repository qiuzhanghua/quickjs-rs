#!/bin/sh
# NFR-6: `unsafe` lives in the four engine modules plus exactly one host module.
#
# The rule is a sentence in docs/requirements.md, and a sentence is not a gate. This turns
# it into one: every `crates/*` file is scanned, and a file that mentions `unsafe` has to be
# on the list below. A new exception therefore fails the build instead of quietly joining
# the codebase, and the exception that exists is visible in one place.
set -eu
cd "$(dirname "$0")/.."

# The engine modules NFR-6 allows. `quickjs-parse/src/wtf8.rs` is the string
# representation: `Wtf8::as_str` calls `from_utf8_unchecked` behind a flag the encoder alone
# sets, which is exactly the kind of invariant NFR-6 keeps `unsafe` for — and validating on
# every access instead would put a scan in the hot path of every property read. It moved
# there from `quickjs-pure/src/value.rs` when the lexer needed to build strings: the type
# belongs below the parser, and the exception moved with it rather than being duplicated.
#
# `interp.rs` joined on 2026-12-01 as a *pre-authorisation*: it holds zero `unsafe` blocks
# today. The entry exists so the operand stack's unchecked write has a place to live without
# a second rules debate, and every use has to carry a `// SAFETY:` argument. It is
# deliberately the only plausible `unsafe` site in the file — the interpreter's control flow
# stays safe, which is what the two failed bare-pointer attempts in
# docs/nfr-6-discussion.md §2 got wrong.
allowed="
crates/quickjs-gc/src/lib.rs
crates/quickjs-pure/src/builtins/atomics.rs
crates/quickjs-pure/src/builtins/typedarray.rs
crates/quickjs-pure/src/capi.rs
crates/quickjs-parse/src/wtf8.rs
crates/quickjs-pure/src/interp.rs
"

# `quickjs-capi` 是 NFR-6 的第四个引擎侧例外，理由是这一层的**全部内容**就是 `unsafe`：
# C 侧内联的 `JS_DupValue` / `JS_FreeValue` 通过裸指针直接读写 `payload - 4` 的
# `ref_count`，而 `JS_WriteObject` 交回来的缓冲区也是裸指针。这不是"顺手用了 unsafe"，
# 是一个必须在 Rust 之外被读写的 ABI。每个文件都逐块写了 SAFETY 论证：
#
#   src/alloc.rs   — magic-header 分配器：块头布局、`ref_count` 在 `+4`、按 kind 释放。
#   src/lib.rs     — `js_malloc` 家族与 `__JS_FreeValue` 的 extern "C" 入口。
#   src/convert.rs — `decode` 从裸载荷指针还原 `Value`，前提由调用方给出。
#   src/runtime.rs — 线程局部的解释器指针（C 回调回到引擎的唯一通道）、finalizer
#                    哨兵值、以及 `JS_Eval` 这类入口对 `Context<'static>` 的借用。
#   src/objects.rs — `*mut JSContext` 的裸指针解引用，和 C 函数指针的 transmute。
#   src/cdefs.rs  — 读 C 的结构体/联合体字段（`JSCFunctionListEntry` 的 `u`），
#                    以及调用 C 传进来的 finalizer/gc_mark 函数指针。
#   src/modules.rs — `dlopen`/`dlsym`、调用模块的 `js_init_module` 函数指针。
#   src/host.rs   — 把 `&mut Interp` 的生命周期擦除后交给 C 回调（守卫保证不越界）。
#   src/value_helpers.rs — 转调 `convert` 的安全封装；本身只有一处 SAFETY 注释里的 unsafe。
#   src/bjson.rs  — 序列化器的两个 C 入口（`JS_WriteObject`/`JS_ReadObject`）要接裸指针，
#                    `JS_GetArrayBuffer` 还要把缓冲区里的字节借出去。
#   src/ffi.rs    — panic barrier 报告 pending exception 时要解引用调用方交来的
#                    `*mut JSContext`；每次访问都带 SAFETY 说明。
#
# 位编码（src/jsvalue.rs）是**零 unsafe**的：它只做整数运算，能不要 unsafe 就不要。
#
# 测试文件也在扫描范围内，所以 `tests/abi.rs` 和 `tests/bjson.rs` 单独列出来：它们的职责
# 就是按 C 的方式调用（前者做位算术，后者拿 `JS_WriteObject` 的裸指针），
# （`(uint32_t *)payload - 4` 的读写、`__JS_FreeValue` 的调用），不做这些就证明不了
# 布局对得上。把测试排除在扫描外会让这条规则对测试失效。
allowed="$allowed
crates/quickjs-capi/src/alloc.rs
crates/quickjs-capi/src/atoms.rs
crates/quickjs-capi/src/convert.rs
crates/quickjs-capi/src/bjson.rs
crates/quickjs-capi/src/buffers.rs
crates/quickjs-capi/src/builtins_typed.rs
crates/quickjs-capi/src/calls.rs
crates/quickjs-capi/src/conversions.rs
crates/quickjs-capi/src/intrinsics.rs
crates/quickjs-capi/src/module_api.rs
crates/quickjs-capi/src/properties.rs
crates/quickjs-capi/src/state.rs
crates/quickjs-capi/src/cdefs.rs
crates/quickjs-capi/src/host.rs
crates/quickjs-capi/src/lib.rs
crates/quickjs-capi/src/modules.rs
crates/quickjs-capi/src/ffi.rs
crates/quickjs-capi/src/value_helpers.rs
crates/quickjs-capi/src/objects.rs
crates/quickjs-capi/src/runtime.rs
crates/quickjs-capi/tests/abi.rs
crates/quickjs-capi/tests/bjson.rs
crates/quickjs-capi/tests/objects.rs
crates/quickjs-capi/tests/symbols.rs
"

# `crates/quickjs-pure/tests/alloc_failure.rs` is S1.2's test-only allocation-failure
# injector. Its `#[global_allocator]` must be a process-wide allocator to make `alloc`
# return null on a controlled request, so it necessarily contains `unsafe impl
# GlobalAlloc`; the file is compiled only into that integration test, not into the
# library or any production binary.
allowed="$allowed
crates/quickjs-pure/tests/alloc_failure.rs
"

# `crates/quickjs-gc/tests/try_new.rs` is S1.4's `Gc::try_new` regression. It uses the same
# test-only `GlobalAlloc` wrapper as `alloc_failure.rs` — the only way to make the box and
# registry allocations return null on cue — and is likewise compiled only into that
# integration test, never into the library.
allowed="$allowed
crates/quickjs-gc/tests/try_new.rs
"

# The four host exceptions, each with its argument in the file itself:
#
#   env.rs    — `setenv(3)` has no safe wrapper in any available crate.
#   signal.rs — installing a signal handler is FFI to an OS callback; the handler only
#               touches an `AtomicU64`, and the JavaScript call happens on the loop.
#   sys.rs    — the Windows half of the platform layer: `GetStdHandle`, `GetConsoleMode`,
#               `SetConsoleMode`, `GetConsoleScreenBufferInfo`. `windows-sys` exposes all
#               four as `unsafe` because they take a raw handle and write through an
#               out-pointer, and there is no safe crate between here and them — `rustix` is
#               `cfg(unix)`, and the whole point of this module is to be the one place the
#               two platforms meet. Six call sites, all `#[cfg(windows)]`, each with a
#               SAFETY comment naming the handle's provenance.
#   fds.rs    — the same story for descriptor readiness: `GetStdHandle` and
#               `GetNumberOfConsoleInputEvents` are the only way to ask "is there console
#               input waiting", and both are `unsafe` for the same reasons.
#
# `sys.rs`/`fds.rs` are worth the exception rather than working around: the alternative is
# putting the Windows API calls inside `os.rs`, which would spread `unsafe` across forty
# functions instead of confining it to the eight lines that actually need it. Both files are
# single-topic, and both use `unsafe` only under `#[cfg(windows)]` — the Unix build of either
# has none, which `cargo clippy --target aarch64-apple-darwin` confirms.
allowed="$allowed
crates/quickjs-host/src/env.rs
crates/quickjs-host/src/signal.rs
crates/quickjs-host/src/sys.rs
crates/quickjs-host/src/fds.rs
"

# `unsafe_op_in_unsafe_fn` is a lint name, not an unsafe block; the deny attributes are the
# per-crate policy the NFR's verification column already names.
pattern='unsafe[[:space:]]*(\{|fn|impl|extern|trait)'

found=0
for file in $(find crates -name '*.rs' -not -path '*/target/*' | sort); do
    if grep -Eq "$pattern" "$file"; then
        case " $(echo $allowed) " in
        *" $file "*) ;;
        *)
            echo "NFR-6 FAILED: $file contains unsafe but is not on the allowed list"
            found=1
            ;;
        esac
    fi
done

if [ "$found" -eq 0 ]; then
    echo "NFR-6 ok: unsafe is confined to the engine modules, the C ABI layer and the four documented host exceptions"
fi
exit "$found"
