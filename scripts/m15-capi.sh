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
--baseline) cmd_baseline ;;
--help | -h)
    sed -n '2,30p' "$0" | sed 's/^# \?//'
    ;;
"") cmd_accept ;;
*) die "unknown option '$1' (try --help)" ;;
esac
