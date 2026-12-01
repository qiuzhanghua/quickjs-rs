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
#   (default)    run the same three drivers on OUR qjs and diff stdout/stderr/exit
#                code against the baseline, byte for byte.
#
# See docs/m15-plan.md. The plan's S1..S5 are what makes the default mode pass;
# until they land it reports the gap instead of pretending.
#
#   ./scripts/m15-capi.sh --symbols
#   ./scripts/m15-capi.sh --abi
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

need_reference() {
    [ -x "$REF_QJS" ] || die "no reference qjs at $REF_QJS (run ./scripts/setup-oracle.sh)"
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

    echo "linking against ${lib#$ROOT/}/libquickjs.so"
    gcc -O1 -Wall -Wextra -Wno-unused-parameter -o "$dir/smoke" "$dir/smoke.c" \
        -I"$ORACLE" -L"$lib" -lquickjs -Wl,-rpath,"$lib" ||
        die "could not compile/link the C smoke test"
    "$dir/smoke"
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

cmd_accept() {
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

case "${1-}" in
--symbols) shift || true; cmd_symbols "${1-}" ;;
--abi) cmd_abi ;;
--baseline) cmd_baseline ;;
--help | -h)
    sed -n '2,30p' "$0" | sed 's/^# \?//'
    ;;
"") cmd_accept ;;
*) die "unknown option '$1' (try --help)" ;;
esac
