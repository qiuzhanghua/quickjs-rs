#!/bin/sh
# M15 acceptance harness: the C ABI layer, measured against the reference build.
#
# The whole of FR-13's acceptance surface is three C files (there are only two .c
# files in examples/, plus tests/bjson.c) and three JS drivers. This script
#
#   --symbols    print the external symbols those three files need, split into
#                "we must export this" vs "the C compiler inlines it into the caller"
#                vs "not a JS_* symbol at all" (js_malloc/js_free live in
#                quickjs-libc and are lowercase; easy to miss)
#   --abi        compile a C program against the *reference* header and link it
#                against OUR libquickjs.so, then run it. This is the only check that
#                proves the ABI from the C side: the header's inline constructors
#                expand in that translation unit, and the js_malloc/__JS_FreeValue
#                symbols resolve from our library at link time.
#   --baseline   build the reference .so modules and record what the reference qjs
#                prints for each driver. Run once per oracle build; committed nowhere
#                (the output lives in target/m15/baseline, which is gitignored).
#   --header     compile and run a C host against the header this crate *ships*
#                (crates/quickjs-capi/include/quickjs.h) and nothing from the oracle
#                tree. Every other mode is a differential and skips when no reference
#                build is present; this one has nothing to compare, so it runs anywhere,
#                and it is the check that a host installing the package gets a header.
#   (default)    run the same three drivers on OUR qjs and diff stdout/stderr/exit
#                code against the baseline, byte for byte.
#
# See docs/m15-plan.md. The plan's S1..S5 are what makes the default mode pass;
# until they land it reports the gap instead of pretending.
#
#   ./scripts/m15-capi.sh --symbols
#   ./scripts/m15-capi.sh --abi
#   ./scripts/m15-capi.sh --header
#   ./scripts/m15-capi.sh --baseline
#   ./scripts/m15-capi.sh
#
# ORACLE=/path/to/quickjs-master and OUR_QJS=/path/to/qjs override the defaults.
set -eu
cd "$(dirname "$0")/.."
ROOT=$(pwd)

ORACLE=${ORACLE:-$ROOT/oracle/quickjs-master}
REF_QJS=$ORACLE/qjs
OUR_QJS=${OUR_QJS:-$ROOT/target/release/qjs}
WORK=$ROOT/target/m15
MODULES=$WORK/modules
BASELINE=$WORK/baseline
CASE=$WORK/case

# The acceptance surface. Three .c files, three drivers, nothing else.
CSRC="examples/fib.c examples/point.c tests/bjson.c"
DRIVERS="test_fib.js test_point.js test_bjson.js"

die() { echo "m15-capi: $*" >&2; exit 2; }

# This suite is ELF-only, and says so instead of dying with a message that reads like a
# broken build. Every one of its four checks names an ELF artifact or tool:
#
#   libquickjs.so   a `cdylib` is `libquickjs.dylib` on macOS and `quickjs.dll` on Windows
#   nm -D           GNU/ELF dynamic symbol listing; macOS spells it `nm -gU`
#   -rdynamic       an ELF linker flag; the Mach-O equivalent is `-Wl,-export_dynamic`
#   *.so            native modules as built by the reference's own Makefile on Linux
#
# Before this guard existed, `./scripts/check.sh` on macOS died at the first of the four
# with `m15-capi: no libquickjs.so in target/debug` (exit 2) — the gate was red on a
# supported platform, for a reason that had nothing to do with the commit being gated.
# Skipping loudly is the same policy the oracle-dependent steps already use: the number
# of checks that ran drops, and the drop is printed. The CI matrix (`.github/workflows/
# ci.yml`) runs the gate on ubuntu-latest, which is where this suite actually executes.
#
# `M15_PLATFORM` overrides the detection so `scripts/check.sh` can exercise the *other*
# skip guards on any host. It exists because of a real miss: the oracle guard below was
# broken on ELF for two commits, and this machine is Darwin, so the ELF guard fired first
# every time and the broken guard was never reached. Forcing the platform is what makes
# "every oracle-dependent step exits 0 without an oracle" a property this tree can test
# where it is developed, instead of a property only CI learns.
PLATFORM=${M15_PLATFORM:-$(uname -s)}
case "$PLATFORM" in
    Linux) ;;
    *)
        # `--header` is the one mode that is not ELF-specific: it compiles a C program against
        # a header and links a `cdylib`, and neither names a platform artifact except in the
        # file extension. Letting it through keeps the skip honest for the four modes that
        # really are ELF-only without also suppressing the one that is not.
        if [ "${1-}" = "--header" ]; then
            :
        else
            echo "m15-capi: SKIPPED (the C ABI acceptance needs ELF: .so, nm -D, -rdynamic; on $PLATFORM run it in the ubuntu CI job)" >&2
            exit 0
        fi
        ;;
esac

# "The reference build is not here" and "the reference build is here but incomplete" are
# different situations and must not share an exit code.
#
#   absent      → skip loudly (exit 0). `scripts/check.sh` runs every command in this
#                 script unconditionally, and `oracle/` is a build product that is never
#                 committed — so in CI the reference is *always* absent, and dying here made
#                 the gate red on ubuntu and macos for a suite that never had a chance to
#                 run. That is exactly what the first CI run of this repository reported.
#   incomplete  → die. A missing `.o`, a missing `--baseline`, a missing gcc: those mean
#                 somebody ran `setup-oracle.sh` and it half-worked, which is worth an error.
#
# `cmd_abi` and `cmd_exports` already made this split by hand; this is the same rule moved
# to the one guard the rest of the script calls.
need_reference() {
    if [ ! -x "$REF_QJS" ] || [ ! -f "$ORACLE/quickjs.h" ]; then
        echo "m15-capi: SKIPPED (no reference build at $ORACLE; run ./scripts/setup-oracle.sh)" >&2
        exit 0
    fi
}

# Compile the three shared modules. They are compiled WITHOUT -lquickjs on purpose:
# upstream's rule is
#
#     tests/bjson.so: $(OBJDIR)/tests/bjson.pic.o
#             $(CC) $(LDFLAGS) -shared -o $@ $^ $(LIBS)
#
# so every JS_* symbol stays undefined and is resolved at dlopen() time from the
# host process. That is the whole point: our qjs has to be the thing that resolves
# them, which means it has to export them (-rdynamic) and offer the same ABI.
#
# Built into target/m15/modules, never into the oracle checkout: the oracle tree is
# also the corpus for crates/quickjs-cli/tests/conformance.rs, and dropping a
# bjson.so there would turn an M15 staging step into a conformance regression.
build_reference_modules() {
    need_reference
    mkdir -p "$MODULES"
    for src in examples/fib examples/point tests/bjson; do
        name=$(basename "$src")
        [ -f "$MODULES/$name.so" ] && continue
        gcc -c -fPIC -O2 -DJS_SHARED_LIBRARY -I"$ORACLE" \
            -o "$MODULES/$name.pic.o" "$ORACLE/$src.c" ||
            die "could not compile $src.c"
        gcc -shared -o "$MODULES/$name.so" "$MODULES/$name.pic.o" ||
            die "could not link $name.so"
    done
}

# One directory holding the modules and the drivers, so both engines see exactly
# the same relative paths and the same cwd.
stage_case() {
    build_reference_modules
    rm -rf "$CASE"
    mkdir -p "$CASE"
    cp "$MODULES"/*.so "$CASE/"
    cp "$ORACLE/examples/test_fib.js" "$ORACLE/examples/test_point.js" \
       "$ORACLE/tests/test_bjson.js" "$CASE/"
}

# run_case <qjs> <outdir> <driver>
run_case() {
    qjs=$1 outdir=$2 driver=$3
    mkdir -p "$outdir"
    rc=0
    if command -v timeout >/dev/null 2>&1; then
        ( cd "$CASE" && timeout 120 "$qjs" -m "$driver" \
            >"$outdir/$driver.out" 2>"$outdir/$driver.err" ) || rc=$?
    else
        ( cd "$CASE" && "$qjs" -m "$driver" \
            >"$outdir/$driver.out" 2>"$outdir/$driver.err" ) || rc=$?
    fi
    printf '%s\n' "$rc" >"$outdir/$driver.code"
}

cmd_baseline() {
    stage_case
    echo "reference: $REF_QJS"
    for d in $DRIVERS; do
        run_case "$REF_QJS" "$BASELINE" "$d"
        printf '  %-16s exit %s  %s bytes stdout\n' "$d" \
            "$(cat "$BASELINE/$d.code")" "$(wc -c <"$BASELINE/$d.out" | tr -d ' ')"
    done
    echo "recorded in ${BASELINE#$ROOT/}"
}

# A C program compiled against the reference header and linked against OUR library.
# This is the only check that proves the ABI from the C side: the header's inline
# JS_NewInt32 / JS_VALUE_GET_TAG expand in *this* translation unit, and js_mallocz /
# js_free / js_malloc_usable_size are resolved from libquickjs.so at link time.
#
# It covers what S2 delivers (docs/m15-plan.md §5). Once S3-S5 land, the three real
# drivers in the default mode are the acceptance; this stays as the fast check.
cmd_abi() {
    # Skipped loudly rather than failed: `scripts/check.sh` runs this, and the reference
    # header is an oracle checkout that is not committed. lang-diff.py does the same.
    if [ ! -f "$ORACLE/quickjs.h" ] || ! command -v gcc >/dev/null 2>&1; then
        echo "m15-capi abi: SKIPPED (need gcc and $ORACLE/quickjs.h)" >&2
        exit 0
    fi
    cargo build -q -p quickjs-capi || die "could not build quickjs-capi"
    lib=$ROOT/target/debug
    [ -f "$lib/libquickjs.so" ] || die "no libquickjs.so in target/debug"

    dir=$WORK/abi
    mkdir -p "$dir"
    cat >"$dir/smoke.c" <<'C'
#include <stdio.h>
#include <string.h>
#include "quickjs.h"

static int failures;

static void check(int ok, const char *what)
{
    if (!ok) {
        printf("  FAIL %s\n", what);
        failures++;
    }
}

int main(void)
{
    /* The three offsets every other assertion rests on. */
    check(sizeof(JSValue) == 8, "sizeof(JSValue) == 8");
    check(sizeof(JSRefCountHeader) == 4, "sizeof(JSRefCountHeader) == 4");

    /* Inline constructors: no symbol of ours is involved, so these can only pass if
       our bits match the header's decoding. */
    check(JS_VALUE_GET_TAG(JS_UNDEFINED) == JS_TAG_UNDEFINED, "JS_UNDEFINED tag");
    check(JS_IsNumber(JS_NewInt32(NULL, 42)), "JS_NewInt32 is a number");
    check(JS_VALUE_GET_INT(JS_NewInt32(NULL, -1)) == -1, "JS_NewInt32(-1)");
    check(JS_NewFloat64(NULL, 1.5) == 0xbffc000000000000ULL, "JS_NewFloat64(1.5) bits");
    check(JS_VALUE_GET_FLOAT64(JS_NewFloat64(NULL, 1.5)) == 1.5, "float round trip");

    /* js_mallocz: allocated by us, readable and freeable from C. */
    unsigned char *p = js_mallocz(NULL, 64);
    check(p != NULL, "js_mallocz(64)");
    if (p) {
        int zeroed = 1;
        for (int i = 0; i < 64; i++)
            zeroed &= p[i] == 0;
        check(zeroed, "js_mallocz zeroes");
        check(js_malloc_usable_size(NULL, p) == 64, "usable size is 64");
        check((uintptr_t)p % 8 == 0, "payload is 8-byte aligned");
    }

    /* js_realloc keeps the contents and moves the size. */
    if (p) {
        p[0] = 0x5a;
        unsigned char *q = js_realloc(NULL, p, 4096);
        check(q != NULL, "js_realloc(4096)");
        if (q) {
            check(q[0] == 0x5a, "js_realloc keeps the contents");
            check(js_malloc_usable_size(NULL, q) == 4096, "usable size follows realloc");
            js_free(NULL, q);
        }
    }

    /* Null is a no-op in both directions, and a zero-byte block still round trips. */
    js_free(NULL, NULL);
    unsigned char *z = js_mallocz(NULL, 0);
    check(z != NULL, "js_mallocz(0) answers a pointer");
    js_free(NULL, z);

    /* __JS_FreeValue on a primitive: nothing to release, nothing to crash. */
    __JS_FreeValue(NULL, JS_UNDEFINED);
    __JS_FreeValue(NULL, JS_NewInt32(NULL, 7));

    printf(failures ? "abi: %d failure(s)\n" : "abi: %d failure(s)\n", failures);
    return failures != 0;
}
C

    # A second program, this one doing what `point.c` does without the module layer: a C
    # class with opaque payload, magic getters/setters and a finalizer, driven by JS eval'd
    # through JS_Eval. Everything in it is the reference's own `quickjs.h` inlines and our
    # exported symbols, so it is the S3 acceptance.
    cat >"$dir/klass.c" <<'C'
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include "quickjs.h"

#define countof(x) (sizeof(x) / sizeof((x)[0]))

typedef struct {
    int x;
    int y;
} PointData;

static JSClassID point_class_id;
static int finalized;

static void point_finalizer(JSRuntime *rt, JSValue val)
{
    PointData *s = JS_GetOpaque(val, point_class_id);
    finalized++;
    js_free_rt(rt, s);
}

static JSValue point_ctor(JSContext *ctx, JSValueConst new_target,
                          int argc, JSValueConst *argv)
{
    PointData *s;
    JSValue obj = JS_UNDEFINED, proto;

    s = js_mallocz(ctx, sizeof(*s));
    if (!s)
        return JS_EXCEPTION;
    if (JS_ToInt32(ctx, &s->x, argv[0]) < 0 || JS_ToInt32(ctx, &s->y, argv[1]) < 0)
        goto fail;
    proto = JS_GetPropertyStr(ctx, new_target, "prototype");
    if (JS_IsException(proto))
        goto fail;
    obj = JS_NewObjectProtoClass(ctx, proto, point_class_id);
    JS_FreeValue(ctx, proto);
    if (JS_IsException(obj))
        goto fail;
    JS_SetOpaque(obj, s);
    return obj;
 fail:
    js_free(ctx, s);
    return JS_EXCEPTION;
}

static JSValue point_get(JSContext *ctx, JSValueConst this_val, int magic)
{
    PointData *s = JS_GetOpaque2(ctx, this_val, point_class_id);
    if (!s)
        return JS_EXCEPTION;
    return JS_NewInt32(ctx, magic == 0 ? s->x : s->y);
}

static JSValue point_set(JSContext *ctx, JSValueConst this_val, JSValueConst val, int magic)
{
    PointData *s = JS_GetOpaque2(ctx, this_val, point_class_id);
    int v;
    if (!s)
        return JS_EXCEPTION;
    if (JS_ToInt32(ctx, &v, val) < 0)
        return JS_EXCEPTION;
    if (magic == 0) s->x = v; else s->y = v;
    return JS_UNDEFINED;
}

static JSValue point_norm(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv)
{
    PointData *s = JS_GetOpaque2(ctx, this_val, point_class_id);
    if (!s)
        return JS_EXCEPTION;
    return JS_NewFloat64(ctx, sqrt((double)s->x * s->x + (double)s->y * s->y));
}

static JSClassDef point_class = {
    "Point", .finalizer = point_finalizer,
};

static const JSCFunctionListEntry point_proto_funcs[] = {
    JS_CGETSET_MAGIC_DEF("x", point_get, point_set, 0),
    JS_CGETSET_MAGIC_DEF("y", point_get, point_set, 1),
    JS_CFUNC_DEF("norm", 0, point_norm),
};

static int failures;

static void check(int ok, const char *what)
{
    if (!ok) {
        printf("  FAIL %s\n", what);
        failures++;
    }
}

/* Evaluate and hand back the completion value, or NULL after printing the exception. */
static JSValue run(JSContext *ctx, const char *source)
{
    JSValue v = JS_Eval(ctx, source, strlen(source), "<klass>", JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException(v)) {
        JSValue e = JS_GetException(ctx);
        const char *text = JS_ToCString(ctx, e);
        printf("  JS threw: %s\n", text ? text : "?");
        JS_FreeCString(ctx, text);
        JS_FreeValue(ctx, e);
        failures++;
        return JS_NULL;
    }
    return v;
}

static double number(JSContext *ctx, const char *source)
{
    JSValue v = run(ctx, source);
    double d = -12345;
    if (JS_IsNumber(v))
        JS_ToFloat64(ctx, &d, v);
    JS_FreeValue(ctx, v);
    return d;
}

int main(void)
{
    JSRuntime *rt = JS_NewRuntime();
    JSContext *ctx = JS_NewContext(rt);
    JSValue proto, ctor, global;

    JS_NewClassID(&point_class_id);
    check(JS_NewClass(rt, point_class_id, &point_class) == 0, "JS_NewClass");
    check(JS_IsRegisteredClass(rt, point_class_id), "JS_IsRegisteredClass");

    proto = JS_NewObject(ctx);
    check(JS_SetPropertyFunctionList(ctx, proto, point_proto_funcs,
                                     countof(point_proto_funcs)) == 0,
          "JS_SetPropertyFunctionList");
    ctor = JS_NewCFunction2(ctx, point_ctor, "Point", 2, JS_CFUNC_constructor, 0);
    check(!JS_IsException(ctor), "JS_NewCFunction2");
    check(JS_SetConstructor(ctx, ctor, proto) == 0, "JS_SetConstructor");
    JS_SetClassProto(ctx, point_class_id, JS_DupValue(ctx, ctor));
    global = JS_GetGlobalObject(ctx);
    check(JS_SetPropertyStr(ctx, global, "Point", ctor) == 0, "JS_SetPropertyStr");
    JS_FreeValue(ctx, global);
    JS_FreeValue(ctx, proto);

    check(number(ctx, "var p = new Point(2, 3); p.x") == 2, "constructor stored x");
    check(number(ctx, "p.y") == 3, "constructor stored y");
    check(number(ctx, "p.x = 4; p.x") == 4, "magic setter");
    check(number(ctx, "p.norm()") == 5, "norm()");
    check(number(ctx, "p instanceof Point ? 1 : 0") == 1, "instanceof");
    check(number(ctx,
                 "class C extends Point { constructor(x, y) { super(x, y); } }\n"
                 "var c = new C(6, 8); c.norm()") == 10, "subclass via new.target");
    check(number(ctx, "Object.keys(p).length") == 0, "prototype methods are not enumerable");
    check(number(ctx,
                 "try { new Point(Symbol(), 0); 0 } catch (e) { e.name === 'TypeError' ? 1 : 0 }")
          == 1, "ToInt32 propagates a TypeError");
    check(number(ctx,
                 "try { Point.prototype.x.call({}); 0 } catch (e) { /Point/.test(e.message) ? 1 : 0 }")
          == 1, "JS_GetOpaque2 names the class");

    /* Drop every instance and confirm the finalizer ran once per instance. */
    run(ctx, "p = null;");
    if (finalized != 1)
        printf("  (finalized = %d)\n", finalized);
    check(finalized == 1, "the finalizer ran once");

    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);
    printf("klass: %d failure(s)\n", failures);
    return failures != 0;
}
C

    echo "linking against ${lib#$ROOT/}/libquickjs.so"
    gcc -O1 -Wall -Wextra -Wno-unused-parameter -Wno-unused-function -o "$dir/smoke" \
        "$dir/smoke.c" -I"$ORACLE" -L"$lib" -lquickjs -Wl,-rpath,"$lib" ||
        die "could not compile/link the C smoke test"
    "$dir/smoke"

    gcc -O1 -Wall -Wextra -Wno-unused-parameter -Wno-unused-function -o "$dir/klass" \
        "$dir/klass.c" -I"$ORACLE" -L"$lib" -lquickjs -lm -Wl,-rpath,"$lib" ||
        die "could not compile/link the C class test"
    "$dir/klass"

    native_module_stage
}

# A real `.so` module loaded by `qjs -m`, which is the whole point of the C ABI layer.
#
# The module is compiled WITHOUT -lquickjs, so its JS_* symbols resolve from the *host's*
# dynamic symbol table — which means this stage failing is the honest signal that `qjs`
# stopped exporting the C API (a missing `-rdynamic`, or a symbol nobody implemented).
#
# All three: fib and point are plain C modules, bjson is the one that needs the object
# reader/writer — so this stage is also the S5 check, in the place a user would hit it.
native_module_stage() {
    command -v cargo >/dev/null 2>&1 || die "no cargo"
    cargo build -q -p quickjs-cli || die "could not build qjs"
    qjs=$ROOT/target/debug/qjs
    [ -x "$qjs" ] || die "no qjs at $qjs"

    dir=$WORK/native
    rm -rf "$dir"
    mkdir -p "$dir"
    for src in examples/fib examples/point tests/bjson; do
        name=$(basename "$src")
        gcc -c -fPIC -O2 -DJS_SHARED_LIBRARY -I"$ORACLE" -o "$dir/$name.pic.o" \
            "$ORACLE/$src.c" || die "could not compile $src.c"
        gcc -shared -o "$dir/$name.so" "$dir/$name.pic.o" -lm || die "could not link $name.so"
    done
    cp "$ORACLE/examples/test_fib.js" "$ORACLE/examples/test_point.js" \
       "$ORACLE/tests/test_bjson.js" "$dir/"

    fail=0
    for name in fib point bjson; do
        driver="test_$name.js"
        if ! ( cd "$dir" && "$qjs" -m "$driver" >"$dir/$driver.ours" 2>&1 ); then
            printf '  FAIL %s\n' "$driver"
            sed 's/^/       /' "$dir/$driver.ours" | head -10
            fail=1
            continue
        fi
        if [ -x "$REF_QJS" ]; then
            ( cd "$dir" && "$REF_QJS" -m "$driver" >"$dir/$driver.ref" 2>&1 )
            if diff -u "$dir/$driver.ref" "$dir/$driver.ours" >/dev/null; then
                printf '  ok   %s (native .so, byte-identical to the reference)\n' "$driver"
            else
                printf '  FAIL %s\n' "$driver"
                diff -u "$dir/$driver.ref" "$dir/$driver.ours" | sed 's/^/       /' | head -20
                fail=1
            fi
        else
            printf '  ok   %s (native .so, exit 0)\n' "$driver"
        fi
    done
    [ "$fail" -eq 0 ] || die "a native module did not run"
    echo "native: fib, point and bjson modules loaded by qjs"
}

cmd_symbols() {
    need_reference
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT

    # 1. the reference's own dynamic symbol table: what a compatible library exports.
    nm -D --defined-only "$REF_QJS" | awk '$2=="T"{print $3}' |
        grep -E '^(JS_|__JS_FreeValue)' | sort -u >"$tmp/exported"

    # 2. what the acceptance files actually reference.
    for f in $CSRC; do
        gcc -c -I"$ORACLE" -o "$tmp/$(basename "$f" .c).o" "$ORACLE/$f" ||
            die "could not compile $f"
    done
    nm -u "$tmp"/*.o |
        grep -oE '\b(JS_[A-Za-z0-9_]+|__JS_[A-Za-z0-9_]+|js_[a-z_]+)' |
        sort -u >"$tmp/needed"

    # 3. classify. Two different questions:
    #    (a) what must we EXPORT -- the undefined symbols in the objects that the
    #        reference itself exports;
    #    (b) what does the source mention that never reaches the linker at all.
    #        Those are macros, enumerators and `static`/`js_force_inline` functions:
    #        the C compiler expands them into the caller's own code. They need no
    #        symbol from us -- they need our BIT LAYOUT to match, which is the
    #        expensive half (docs/m15-plan.md 2.1).
    grep -E '^(JS_|__JS_)' "$tmp/needed" >"$tmp/needed_js" || true
    grep -vE '^(JS_|__JS_)' "$tmp/needed" >"$tmp/needed_other" || true
    comm -12 "$tmp/needed_js" "$tmp/exported" >"$tmp/must_export"

    # Every JS_* token the sources spell out, then subtract what the reference
    # exports: the remainder cannot need a symbol, because the reference links
    # these very files without one.
    ( cd "$ORACLE" && cat $CSRC ) | grep -oE '\bJS_[A-Za-z0-9_]+' | sort -u >"$tmp/mentioned"
    comm -23 "$tmp/mentioned" "$tmp/exported" >"$tmp/inlined"

    echo "reference exports:      $(wc -l <"$tmp/exported" | tr -d ' ') symbols"
    echo "acceptance files need:  $(wc -l <"$tmp/needed" | tr -d ' ') symbols"
    echo

    echo "must export ($(wc -l <"$tmp/must_export" | tr -d ' ')):"
    sed 's/^/  /' "$tmp/must_export"
    echo
    echo "header-inline, no symbol of ours involved ($(wc -l <"$tmp/inlined" | tr -d ' ')):"
    sed 's/^/  /' "$tmp/inlined"
    echo
    echo "not JS_*, still required at link time ($(wc -l <"$tmp/needed_other" | tr -d ' ')):"
    sed 's/^/  /' "$tmp/needed_other"
    echo
    echo "left to implement for the full 211, not needed by the acceptance files:"
    comm -23 "$tmp/exported" "$tmp/needed_js" >"$tmp/rest"
    echo "  $(wc -l <"$tmp/rest" | tr -d ' ') symbols (full list with: $0 --symbols -v)"
    if [ "${1-}" = "-v" ] || [ "${VERBOSE-}" = 1 ]; then
        sed 's/^/  /' "$tmp/rest"
    fi
}

# Compare our exported symbol table against the reference's, name for name.
#
# `--symbols` answers "what do the acceptance files need", which is a different question from
# "what does a third-party binding need". A Go or Python binding links against whatever its
# cgo/cffi preamble names, and the only honest check that we can support one is that the two
# `nm -D` listings agree.
# A C host that builds the engine itself: runtime, context, limits, interrupt, evaluation,
# a C function, a host class, JSON, teardown. `tests/c/embed.c` is that program.
#
# This is the S7 exit criterion, and it is deliberately *not* one of the acceptance drivers:
# those are scripts run by `qjs -m`, so they never exercise `JS_NewRuntime` — the CLI already
# did. A Go or Python binding starts exactly where embed.c starts.
#
# The program is compiled twice and the outputs compared, byte for byte:
#
#   * against the reference: the reference has no `libquickjs.so`, but its `qjs` build leaves
#     `.obj/*.o` behind, so the same object files are linked into a standalone executable;
#   * against ours: the reference `quickjs.h` plus `-lquickjs` from `target/debug`.
#
# Using the reference's own header for both is the point: a host links against *a* header and
# *our* library, and if our ABI disagreed with the header the program would answer nonsense.
cmd_embed() {
    need_reference
    command -v gcc >/dev/null 2>&1 ||
        die "no gcc; an embedded host is a C program"
    objdir=$ORACLE/.obj
    if [ ! -f "$objdir/quickjs.o" ]; then
        echo "m15-capi embed: SKIPPED (no $objdir/quickjs.o; run ./scripts/setup-oracle.sh)" >&2
        exit 0
    fi
    cargo build -q -p quickjs-capi || die "could not build quickjs-capi"
    lib=$ROOT/target/debug/libquickjs.so
    [ -f "$lib" ] || die "no libquickjs.so in target/debug"
    src=$ROOT/crates/quickjs-capi/tests/c/embed.c
    [ -f "$src" ] || die "no $src"

    dir=$WORK/embed
    mkdir -p "$dir"
    # The reference's objects need the same libraries `qjs` links: intl and temporal are
    # part of its build (M13/M14 are cancelled here, but the reference has them), and
    # `-ldl -lpthread` is what quickjs-libc.o asks for.
    gcc -O1 -Wall -Wextra -Wno-unused-parameter -o "$dir/embed-reference" "$src" \
        -I"$ORACLE" "$objdir"/quickjs.o "$objdir"/dtoa.o "$objdir"/libregexp.o \
        "$objdir"/libunicode.o "$objdir"/cutils.o "$objdir"/quickjs-libc.o \
        "$objdir"/intl/*.o "$objdir"/temporal/*.o -lm -ldl -lpthread ||
        die "could not link embed.c against the reference objects"

    # Ours compiles against **this crate's shipped header**, not the oracle's. The two are
    # byte-identical from the include guard onward (`tests/header.rs` asserts it), so this
    # changes nothing about the program — and that is the point: if the diff is identical,
    # the package's own header is sufficient for a C host, which is what a host installing
    # `quickjs-capi` actually gets.
    gcc -O1 -Wall -Wextra -Wno-unused-parameter -o "$dir/embed-ours" "$src" \
        -I"$ROOT/crates/quickjs-capi/include" -L"$ROOT/target/debug" -lquickjs -lm \
        -Wl,-rpath,"$ROOT/target/debug" ||
        die "could not link embed.c against our libquickjs.so using the shipped header"

    # A runaway loop is what the interrupt step exists for; the timeout is the belt to that
    # braces, so a regression is a failure rather than a hung CI job.
    ref_rc=0 our_rc=0
    ( cd "$dir" && timeout 120 ./embed-reference >reference.out 2>reference.err ) || ref_rc=$?
    ( cd "$dir" && timeout 120 ./embed-ours >ours.out 2>ours.err ) || our_rc=$?

    fail=0
    if [ "$ref_rc" != "$our_rc" ]; then
        printf '  FAIL exit %s vs %s\n' "$our_rc" "$ref_rc"
        fail=1
    fi
    for stream in out err; do
        if ! diff -q "$dir/reference.$stream" "$dir/ours.$stream" >/dev/null; then
            printf '  FAIL %s differs\n' "$stream"
            diff -u "$dir/reference.$stream" "$dir/ours.$stream" | sed 's/^/       /' | head -30
            fail=1
        fi
    done
    [ "$fail" -eq 0 ] ||
        die "embed.c differs from the reference (files in ${dir#$ROOT/})"
    # The transcript is short and says what was proved; printing it makes a silent change to
    # what the driver checks visible in the gate's own output.
    sed 's/^/  /' "$dir/ours.out"
    echo "m15-capi embed ok: a from-scratch C host behaves identically on both libraries"
}

cmd_exports() {
    # Skipped loudly, like --abi: the reference build is an oracle checkout that is not
    # committed, and a machine without it still has to be able to run the rest of check.sh.
    if [ ! -x "$REF_QJS" ]; then
        echo "m15-capi exports: SKIPPED (need $REF_QJS; run ./scripts/setup-oracle.sh)" >&2
        exit 0
    fi
    cargo build -q -p quickjs-capi || die "could not build quickjs-capi"
    lib=$ROOT/target/debug/libquickjs.so
    [ -f "$lib" ] || die "no libquickjs.so in target/debug"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    nm -D --defined-only "$REF_QJS" | awk '$2=="T"{print $3}' |
        grep -E '^(JS_|__JS_FreeValue)' | sort -u >"$tmp/reference"
    nm -D --defined-only "$lib" | awk '$2=="T"{print $3}' |
        grep -E '^(JS_|__JS_FreeValue)' | sort -u >"$tmp/ours"

    echo "reference exports: $(wc -l <"$tmp/reference" | tr -d ' ')"
    echo "our exports:       $(wc -l <"$tmp/ours" | tr -d ' ')"

    comm -23 "$tmp/reference" "$tmp/ours" >"$tmp/missing"
    comm -13 "$tmp/reference" "$tmp/ours" >"$tmp/extra"
    if [ -s "$tmp/missing" ]; then
        echo
        echo "missing ($(wc -l <"$tmp/missing" | tr -d ' ')):"
        sed 's/^/  /' "$tmp/missing"
    fi
    if [ -s "$tmp/extra" ]; then
        # Extra symbols are harmless (a superset still links), but they are printed so a
        # typo in an `#[unsafe(no_mangle)]` name shows up as one.
        echo
        echo "extra ($(wc -l <"$tmp/extra" | tr -d ' ')):"
        sed 's/^/  /' "$tmp/extra"
    fi
    [ ! -s "$tmp/missing" ] ||
        die "missing $(wc -l <"$tmp/missing" | tr -d ' ') symbol(s)"
    echo "exports ok: every symbol the reference exports is present"
}

cmd_accept() {
    # Skips when the reference is absent; a missing baseline with a *present* reference is a
    # developer mistake and stays an error. See `need_reference` for why the two differ.
    need_reference
    [ -f "$BASELINE/test_fib.js.code" ] ||
        die "no baseline; run '$0 --baseline' first (it needs the reference build)"
    [ -x "$OUR_QJS" ] || die "no qjs at $OUR_QJS (cargo build --release)"

    stage_case
    # `import * as bjson from "./bjson.so"` is a native module: our CLI only knows
    # how to do this once S4 lands (-rdynamic + a dlopen branch in the loader).
    if ! nm -D --defined-only "$OUR_QJS" 2>/dev/null | grep -q 'JS_NewCModule'; then
        echo "m15-capi: FAILED" >&2
        echo "  $OUR_QJS does not export the C API, so the .so modules cannot resolve" >&2
        echo "  their symbols. That is docs/m15-plan.md S2..S4:" >&2
        echo "    S2  quickjs-capi skeleton (JSValue bit layout + magic-header allocator)" >&2
        echo "    S3  values/objects/properties (JS_NewObjectProtoClass, JS_SetPropertyFunctionList)" >&2
        echo "    S4  -rdynamic on qjs + a dlopen branch in the module loader" >&2
        exit 1
    fi

    ours=$WORK/ours
    rm -rf "$ours"
    fail=0
    for d in $DRIVERS; do
        run_case "$OUR_QJS" "$ours" "$d"
        if diff -q "$BASELINE/$d.code" "$ours/$d.code" >/dev/null &&
           diff -q "$BASELINE/$d.out" "$ours/$d.out" >/dev/null &&
           diff -q "$BASELINE/$d.err" "$ours/$d.err" >/dev/null; then
            printf '  ok   %s\n' "$d"
        else
            printf '  FAIL %s (exit %s vs %s)\n' "$d" \
                "$(cat "$ours/$d.code")" "$(cat "$BASELINE/$d.code")"
            diff -u "$BASELINE/$d.out" "$ours/$d.out" | sed 's/^/       /' | head -20 || true
            diff -u "$BASELINE/$d.err" "$ours/$d.err" | sed 's/^/       /' | head -20 || true
            fail=1
        fi
    done
    [ "$fail" -eq 0 ] || { echo "m15-capi FAILED" >&2; exit 1; }
    echo "m15-capi ok: three drivers byte-identical to the reference"
}

cmd_help() {
    sed -n '2,30p' "$0" | sed 's/^# \?//'
}

# `--header`: the package is enough for a C host, with no oracle on the machine at all.
#
# Every other mode here is a *differential* — it needs a reference build to compare against,
# which means the check silently skips on a machine that has none. This one has nothing to
# compare: it asks the only question a host installing `quickjs-capi` actually asks, which is
# whether `#include <quickjs.h>` plus `-lquickjs` compiles and runs. The header it uses is the
# one inside the crate's own `include/`, so a header that fails to ship, or ships without a
# declaration the library exports, fails here.
cmd_header() {
    command -v gcc >/dev/null 2>&1 ||
        die "no gcc; a C host is a C program"
    cargo build -q -p quickjs-capi || die "could not build quickjs-capi"
    lib=$ROOT/target/debug
    # A `cdylib` is named for the platform, so the check is for "the library exists", not for
    # an ELF spelling of it. `--header` runs on macOS for exactly this reason.
    so=$lib/libquickjs.so
    [ -f "$so" ] || so=$lib/libquickjs.dylib
    [ -f "$so" ] || so=$lib/quickjs.dll
    [ -f "$so" ] || die "no libquickjs shared library in target/debug"
    inc=$ROOT/crates/quickjs-capi/include
    [ -f "$inc/quickjs.h" ] || die "the crate ships no include/quickjs.h"

    dir=$WORK/header
    mkdir -p "$dir"
    cat >"$dir/host.c" <<'EOF'
/* A host written the way the README tells a host to write one: the shipped header, nothing
   from the reference tree, no qjs. It evaluates an expression, reads the result and tears
   down, which is the smallest program that touches the runtime, the context, a value, an
   exception path and teardown. */
#include <stdio.h>
#include <string.h>
#include "quickjs.h"

int main(void)
{
    JSRuntime *rt = JS_NewRuntime();
    if (!rt) return 1;
    JS_SetMemoryLimit(rt, 64 * 1024 * 1024);
    JSContext *ctx = JS_NewContext(rt);
    if (!ctx) return 2;

    const char *src = "1 + 2";
    JSValue v = JS_Eval(ctx, src, strlen(src), "<host>", JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException(v)) return 3;
    int32_t n = 0;
    if (JS_ToInt32(ctx, &n, v) < 0) return 4;
    JS_FreeValue(ctx, v);
    if (n != 3) return 5;

    /* The exception path has to work through the shipped header too: `JS_GetException`
       returns a value the host frees, and the pending flag clears. */
    const char *bad_src = "throw new Error('x')";
    JSValue bad = JS_Eval(ctx, bad_src, strlen(bad_src), "<host>", JS_EVAL_TYPE_GLOBAL);
    if (!JS_IsException(bad)) return 6;
    JSValue exc = JS_GetException(ctx);
    if (JS_IsNull(exc) || JS_IsUndefined(exc)) return 7;
    JS_FreeValue(ctx, exc);
    if (JS_HasException(ctx)) return 8;

    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);
    printf("header ok\n");
    return 0;
}
EOF
    # `-Wno-unused-parameter` and no `-Werror`: the header is the *reference's*, and its inline
    # functions take parameters their bodies do not use (`JS_DupValue`'s `ctx`). That is a
    # warning in someone else's source, and making it fatal would mean the only way to ship
    # their header verbatim is to edit it — which is the one thing this crate must not do.
    # Every other mode here compiles C against that header with the same flag, for the same
    # reason.
    gcc -O1 -Wall -Wextra -Wno-unused-parameter -o "$dir/host" "$dir/host.c" \
        -I"$inc" -L"$lib" -lquickjs -lm -Wl,-rpath,"$lib" ||
        die "the shipped header does not compile a C host"
    out=$(cd "$dir" && ./host) || die "the host built against the shipped header failed"
    [ "$out" = "header ok" ] || die "unexpected host output: $out"
    echo "m15-capi header ok: include/quickjs.h builds and runs a C host with no oracle present"
}

case "${1-}" in
--symbols) shift || true; cmd_symbols "${1-}" ;;
--abi) cmd_abi ;;
--exports) cmd_exports ;;
--embed) cmd_embed ;;
--header) cmd_header ;;
--baseline) cmd_baseline ;;
--help | -h)
    cmd_help
    ;;
"") cmd_accept ;;
*) die "unknown option '$1' (try --help)" ;;
esac
