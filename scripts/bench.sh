#!/bin/sh
# Runs the microbenchmarks on both engines and prints the ratio.
#
# The requirement is ">= 0.5x the C reference" (NFR-3), which is a claim about *this*
# machine at *this* commit. So this script measures both engines in the same run, in the
# same shape, and prints a table — no stored numbers, nothing to go stale.
#
# Verification comes before speed. Every case prints a checksum, and a case whose two
# checksums differ is reported as a **mismatch** and fails the run: a benchmark that is fast
# because it computes the wrong thing (or skips the work) must not be able to win.
#
#   ./scripts/bench.sh                 # every case, default iteration counts
#   ./scripts/bench.sh property        # only cases whose name contains "property"
#   BENCH_SCALE=0.2 ./scripts/bench.sh # 5x fewer iterations, for a slower machine
#   BENCH_REPEAT=3 ./scripts/bench.sh  # best of 3 runs per case, per engine
#
# Needs the reference built (`./scripts/setup-oracle.sh`); without it this reports SKIPPED
# rather than passing vacuously, for the same reason the other differential scripts do.
set -eu
cd "$(dirname "$0")/.."

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BENCH="$REPO_ROOT/scripts/bench/microbench.js"
OURS="${QJS_OURS:-$REPO_ROOT/target/release/qjs}"
ORACLE="${QJS_ORACLE:-$REPO_ROOT/oracle/quickjs-master/qjs}"
SCALE="${BENCH_SCALE:-1}"
REPEAT="${BENCH_REPEAT:-1}"
FILTER="${1:-}"

if [ ! -x "$OURS" ]; then
    echo "no release build at $OURS — run: cargo build --release -p quickjs-cli" >&2
    exit 1
fi
if [ ! -x "$ORACLE" ]; then
    for candidate in "$REPO_ROOT"/oracle/quickjs-master/qjs /tmp/quickjs-master/qjs /opt/quickjs/qjs; do
        if [ -x "$candidate" ]; then
            ORACLE="$candidate"
            break
        fi
    done
fi
if [ ! -x "$ORACLE" ]; then
    echo "SKIPPED: no reference build (run ./scripts/setup-oracle.sh)" >&2
    exit 0
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

# One timed run: prints `ms checksum`, or fails with the engine's own output as context.
#
# The four fields are checked rather than assumed: a case that did not run at all (a
# syntax error in the benchmark, a missing case name) prints something else, and a harness
# that parses "the last field as milliseconds" would then divide by garbage.
one_run() {
    engine="$1"
    case_name="$2"
    iterations="$3"
    if ! out=$("$engine" "$BENCH" "$case_name" "$iterations" 2>&1 | tail -1); then
        echo "FAIL $case_name ($engine): $out" >&2
        return 1
    fi
    # shellcheck disable=SC2086 # deliberate word splitting of four fields
    set -- $out
    if [ "$#" -ne 4 ] || [ "$1" != "$case_name" ]; then
        echo "FAIL $case_name ($engine): unexpected output '$out'" >&2
        return 1
    fi
    echo "$4 $3"
}

# Best of `REPEAT` runs: `ms checksum`. The minimum is the right statistic — a scheduler
# hiccup can only add time, so the fastest run is the closest to what the code costs.
best_of() {
    engine="$1"
    case_name="$2"
    iterations="$3"
    best_ms=""
    best_sum=""
    i=0
    while [ "$i" -lt "$REPEAT" ]; do
        result=$(one_run "$engine" "$case_name" "$iterations") || return 1
        ms=${result%% *}
        sum=${result##* }
        if [ -z "$best_ms" ] || [ "$ms" -lt "$best_ms" ]; then
            best_ms="$ms"
            best_sum="$sum"
        fi
        i=$((i + 1))
    done
    echo "$best_ms $best_sum"
}

# The default iteration count for each case, as the benchmark itself defines it. Asked for
# once, up front: two copies of "how much work is one iteration" would drift, and the drift
# would show up as a wrong ratio rather than as an error.
default_iterations() {
    "$OURS" "$BENCH" defaults >"$scratch/defaults"
}

case_iterations() {
    awk -v name="$1" '$1 == name { print $2 }' "$scratch/defaults"
}

echo "== microbench (ours: $OURS)"
echo "==            (reference: $ORACLE)"
echo

check_mode=0
[ "${BENCH_MODE:-timing}" = "check" ] && check_mode=1
checked=0

if [ "$check_mode" -eq 0 ]; then
    printf '%-26s %10s %10s %10s %8s %s\n' \
        "case" "iters" "ours(ms)" "ref(ms)" "ref/ours" "verdict"
    printf '%-26s %10s %10s %10s %8s %s\n' \
        "--------------------------" "----------" "----------" "----------" "--------" "-------"
fi

: >"$scratch/cases"
"$OURS" "$BENCH" list >"$scratch/cases"
default_iterations

mismatches=0
slow=0
while read -r case_name; do
    [ -n "$case_name" ] || continue
    case "$case_name" in
        *"$FILTER"*) ;;
        *) continue ;;
    esac

    iterations=$(case_iterations "$case_name")
    if [ -z "$iterations" ]; then
        echo "FAIL $case_name: no default iteration count" >&2
        exit 1
    fi
    if [ "${BENCH_MODE:-timing}" = "check" ]; then
        # Checksum-only mode for `scripts/check.sh`: enough work for the answer to be the
        # real answer, little enough that the whole suite is a couple of seconds. Capped
        # rather than scaled because `call:recursion` takes the *depth* as its count —
        # scaling it down to 2 would stop measuring recursion at all, and scaling it up
        # would ask for fib(200000).
        iterations=$(awk -v n="$iterations" 'BEGIN { printf "%d", (n < 200 ? n : 200) }')
    else
        # `BENCH_SCALE` scales the count for a slower machine; both engines get the same one.
        iterations=$(awk -v n="$iterations" -v s="$SCALE" 'BEGIN { printf "%d", n * s }')
    fi

    ours=$(best_of "$OURS" "$case_name" "$iterations") || exit 1
    ours_ms=${ours%% *}
    ours_sum=${ours##* }
    ref=$(best_of "$ORACLE" "$case_name" "$iterations") || exit 1
    ref_ms=${ref%% *}
    ref_sum=${ref##* }

    if [ "$ours_sum" != "$ref_sum" ]; then
        printf '%-26s %10s %10s %10s %8s %s\n' \
            "$case_name" "$iterations" "$ours_ms" "$ref_ms" "-" "MISMATCH"
        echo "  checksums differ: ours=$ours_sum ref=$ref_sum" >&2
        mismatches=$((mismatches + 1))
        continue
    fi

    # Both engines at 0ms means the case is too fast to time, not that it is fast: the
    # millisecond clock cannot see it. Reported as such rather than as a ratio, because
    # `ref/0` is infinite and an "ok" from an infinity is meaningless.
    checked=$((checked + 1))
    if [ "$check_mode" -eq 1 ]; then
        # Only the checksum matters here; the times are a few milliseconds and the ratio
        # would be noise. The comparison above already failed the run if they differed.
        continue
    fi
    if [ "$ours_ms" -eq 0 ] && [ "$ref_ms" -eq 0 ]; then
        printf '%-26s %10s %10s %10s %8s %s\n' \
            "$case_name" "$iterations" "$ours_ms" "$ref_ms" "-" "TOO FAST TO TIME"
        echo "  raise BENCH_SCALE to time this case" >&2
        continue
    fi

    # Ratio as an integer of hundredths, so the table needs no floating point; the verdict
    # is computed here rather than re-parsed out of the printed line (parsing `$NF` turned
    # "VERY SLOW" into "SLOW" and the summary then claimed everything was fine).
    hundredths=$((ref_ms * 100 / (ours_ms == 0 ? 1 : ours_ms)))
    ratio="$((hundredths / 100)).$(printf '%02d' $((hundredths % 100)))"
    if [ "$hundredths" -ge 50 ]; then
        verdict="ok"
    elif [ "$hundredths" -ge 25 ]; then
        verdict="slow"
        slow=$((slow + 1))
    else
        verdict="VERY SLOW"
        slow=$((slow + 1))
    fi
    printf '%-26s %10s %10s %10s %8s %s\n' \
        "$case_name" "$iterations" "$ours_ms" "$ref_ms" "$ratio" "$verdict"
done <"$scratch/cases"

echo
if [ "$mismatches" -gt 0 ]; then
    echo "$mismatches case(s) computed different answers on the two engines" >&2
    exit 3
fi
if [ "$check_mode" -eq 1 ]; then
    echo "$checked microbench case(s) agree on both engines (checksums only)"
    exit 0
fi
if [ "$slow" -gt 0 ]; then
    echo "$slow case(s) below the 0.5x target (NFR-3)"
else
    echo "every case is at or above 0.5x the reference"
fi
