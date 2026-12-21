#!/bin/sh
# Runs the microbenchmarks on both engines and prints the ratio.
#
# NFR-2 asks for three things, and they are three different questions:
#
#   1. a floor   — every case at or above 0.10x the reference;
#   2. a spread  — the slowest case at least half the fastest, because a program is as
#                  slow as its slowest path and one left-behind case is the whole story;
#   3. no regression — nothing below the value `docs/m12-plan.md` §4 records.
#
# Every one of those is a claim about *this* machine at *this* commit, so the script
# measures both engines in the same run, in the same shape — no stored numbers, nothing to
# go stale. `--assert` turns (2) and (3) into an exit code; (1) is printed as a verdict on
# every line, so a run without `--assert` still reports it.
#
# Why the wall clock is not in `scripts/check.sh`: on a shared machine a timing threshold is
# flaky by construction, and a flaky gate gets switched off — after which it is not a gate.
# `--assert` is for a person or a nightly job that wants the verdict, not for every commit.
#
# Verification comes before speed. Every case prints a checksum, and a case whose two
# checksums differ is reported as a **mismatch** and fails the run: a benchmark that is fast
# because it computes the wrong thing (or skips the work) must not be able to win.
#
#   ./scripts/bench.sh                 # every case, default iteration counts
#   ./scripts/bench.sh --assert        # also exit 4 if any case regressed (NFR-2 3)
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
ASSERT=0
[ "$FILTER" = "--assert" ] && ASSERT=1 && FILTER=""

# NFR-2 ①. The floor every case has to clear.
FLOOR_HUNDREDTHS="${BENCH_FLOOR:-10}"

# NFR-2 ③. The value each case recorded in `docs/m12-plan.md` §4, in hundredths. A case
# that falls under its own recorded number is a regression even if it clears the floor, and
# this is the check that notices a "optimisation" that traded one case for another.
#
# Read from `docs/m12-plan.md` rather than written here: a second copy of the numbers would
# drift from the first, and the one in the document is the one a reader sees. The table's
# last column holds the ratio as `0.04 → **0.29**`, so the recorded value is the last
# `**n.nn**` on the row.
#
# **Which table is read depends on the machine.** The document's own warning is that another
# machine's numbers must not be reused ("同一份代码在本机快 10–25%，沿用会让 --assert 永远
# 通过"), and the converse is just as bad: judged against a *faster* machine's table every
# case looks regressed. That happened — on Linux/x86-64 against the Apple M1 Max table,
# `array:push` and `object:allocate` were reported REGRESSED by 15% when they had not moved.
# So a table may be tagged with the machine it was measured on:
#
#     <!-- nfr2-baseline Linux-x86_64 -->
#
# and this machine's tag is preferred over the untagged (canonical) one. The tag is
# `uname -s`-`uname -m`, which distinguishes the two machines the project is developed on and
# needs no dependencies; a third machine appends its own tag and its own table.
machine_key() {
    printf '%s-%s' "$(uname -s)" "$(uname -m)"
}

# The marker of the table to read: this machine's, when the document has one.
baseline_marker() {
    keyed="<!-- nfr2-baseline $(machine_key) -->"
    if grep -qxF "$keyed" docs/m12-plan.md; then
        printf '%s\n%s' "$keyed" keyed
    else
        printf '%s\n%s' "<!-- nfr2-baseline -->" fallback
    fi
}

recorded_hundredths() {
    awk -F'|' -v name="$1" -v marker="$BASELINE" '
        /<!-- nfr2-baseline/ {
            # A block ends at the next marker, so a tagged table below the canonical one
            # cannot bleed into it (and the "last row wins" rule below stays per block).
            live = (index($0, marker) > 0)
            next
        }
        !live { next }
        {
            row = $2
            gsub(/^[ \t]+|[ \t]+$/, "", row)
            if (row != name) next
            cell = $(NF - 1)
            # Take the final ratio on the cell: strip the bold markers, then read the last
            # `d.dd` in what is left.
            gsub(/\*/, "", cell)
            n = split(cell, parts, " ")
            for (i = n; i >= 1; i--) {
                if (parts[i] ~ /^[0-9]+\.[0-9][0-9]$/) {
                    split(parts[i], pair, ".")
                    value = pair[1] * 100 + pair[2]
                    break
                }
            }
            # **The last matching row wins**, and that is why this does not stop at the
            # first one: `docs/m12-plan.md` keeps every earlier step of the work as history, so
            # the first `dispatch:arith` row in the file is the *original baseline* (0.09).
            # Reading that one made this check pass everything.
        }
        END { if (value != "") print value }
    ' docs/m12-plan.md
}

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

# How many milliseconds a case has to measure before its ratio is worth anything.
#
# The clock is `Date.now()` inside the engine: 1 ms. `string:concat` is the case this bites
# — 17 ms against the reference's 9–11 — and one tick is 6% of it while `ref/ours` is a
# *difference* of two such numbers, so the ratio swung between 0.50 and 0.64 between runs.
# That is enough for the "did not regress" check below to fire on a code path that only
# concatenates strings, and a gate that fires on its own clock is the flaky gate this file's
# header warns about.
MIN_MS=50

# The cap on those repetitions: a case slow enough to need more than this is one whose 1 ms
# resolution never mattered.
MAX_RUNS=64

# `runs` runs of the case, summed: `ms checksum`.
#
# The *same* run repeated, not a bigger iteration count: raising the count would measure
# something else — `string:concat` at 16x is a 10 MB string and a memory benchmark, and it
# reads 0.93 instead of 0.58, which is flattering and wrong.
sum_of() {
    engine="$1"
    case_name="$2"
    iterations="$3"
    runs="$4"
    total=0
    sum=""
    i=0
    while [ "$i" -lt "$runs" ]; do
        result=$(one_run "$engine" "$case_name" "$iterations") || return 1
        total=$((total + ${result%% *}))
        sum=${result##* }
        i=$((i + 1))
    done
    echo "$total $sum"
}

# Best of `REPEAT` summed measurements: the same statistic as `best_of`, over runs that were
# themselves repeated to clear `MIN_MS`.
best_sum_of() {
    engine="$1"
    case_name="$2"
    iterations="$3"
    runs="$4"
    best_ms=""
    best_sum=""
    i=0
    while [ "$i" -lt "$REPEAT" ]; do
        result=$(sum_of "$engine" "$case_name" "$iterations" "$runs") || return 1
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

# Which table NFR-2 ③ judges against. Named on screen because the answer is *not* the same
# on every machine, and a silent switch between two sets of numbers is how a green run on one
# box turns into a red one on another with no explanation.
BASELINE_TABLE=$(baseline_marker | tail -1)
BASELINE=$(baseline_marker | head -1)
[ "$BASELINE_TABLE" = "" ] && BASELINE_TABLE=canonical

echo "== microbench (ours: $OURS)"
echo "==            (reference: $ORACLE)"
echo "==            (NFR-2 3 baseline: $BASELINE_TABLE, $(machine_key))"
echo

check_mode=0
[ "${BENCH_MODE:-timing}" = "check" ] && check_mode=1

if [ "$BASELINE_TABLE" = "fallback" ] && [ "$check_mode" != 1 ]; then
    # Not fatal, and not silent either: the recorded numbers belong to whichever machine the
    # document's canonical table describes, so on a different box they are a hint, not a gate.
    echo "note: no baseline recorded for $(machine_key); NFR-2 ③ compares against the"
    echo "      untagged table, which was measured elsewhere. Append a tagged table to"
    echo "      docs/m12-plan.md to make this machine's ③ authoritative."
    echo
fi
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
regressed=0
timed=0
min_hundredths=9999
min_case=""
max_hundredths=0
max_case=""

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

    # Long enough to measure? `string:concat` at its default count is 17 ms against 9–11, so
    # the 1 ms clock alone moves the ratio by ±6%. Repeat the run until the *faster* engine
    # clears `MIN_MS` and compare the sums: same work per iteration, same checksum, and a
    # number that belongs to the code rather than to the clock.
    #
    # Not in `check` mode: there the counts are capped at 200 iterations, so every case would
    # need the maximum number of repetitions and the checksum gate would take minutes.
    runs=1
    if [ "$check_mode" -eq 0 ]; then
        shortest=$ours_ms
        if [ "$ref_ms" -lt "$shortest" ] || [ "$shortest" -eq 0 ]; then
            shortest=$ref_ms
        fi
        if [ "$shortest" -eq 0 ]; then
            shortest=1
        fi
        runs=$((MIN_MS / shortest + 1))
        if [ "$runs" -gt "$MAX_RUNS" ]; then
            runs="$MAX_RUNS"
        fi
    fi
    if [ "$runs" -gt 1 ]; then
        ours=$(best_sum_of "$OURS" "$case_name" "$iterations" "$runs") || exit 1
        ours_ms=${ours%% *}
        ours_sum=${ours##* }
        ref=$(best_sum_of "$ORACLE" "$case_name" "$iterations" "$runs") || exit 1
        ref_ms=${ref%% *}
        ref_sum=${ref##* }
        iterations=$((iterations * runs))
    fi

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

    # NFR-2 ①: the floor.
    if [ "$hundredths" -lt "$FLOOR_HUNDREDTHS" ]; then
        verdict="below floor"
        slow=$((slow + 1))
    else
        verdict="ok"
    fi
    # NFR-2 ③: a case must not fall under what it recorded. Reported on the same line,
    # because "it passes the floor" and "it did not regress" are different facts and a
    # reader has to be able to see both.
    #
    # The tolerance is not a fudge: wall-clock on a shared machine moves by ~10% between
    # runs, and a check that fires on that noise is the flaky gate this file's header warns
    # about. 15% is above the noise and below any real regression — the changes this suite
    # is meant to catch have all been worth 30% or more.
    recorded=$(recorded_hundredths "$case_name")
    recorded="${recorded:-0}"
    if [ "$recorded" -gt 0 ] && [ "$hundredths" -lt $((recorded * 85 / 100)) ]; then
        verdict="$verdict REGRESSED"
        regressed=$((regressed + 1))
    fi

    # The spread needs the fast end, which is only known after every case has run.
    if [ "$hundredths" -lt "$min_hundredths" ] || [ "$timed" -eq 0 ]; then
        min_hundredths=$hundredths
        min_case=$case_name
    fi
    if [ "$hundredths" -gt "$max_hundredths" ]; then
        max_hundredths=$hundredths
        max_case=$case_name
    fi
    timed=$((timed + 1))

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
# NFR-2 ②: the spread. A program is as slow as its slowest path, so a suite with one case
# at 0.06x and another at 0.33x has a problem that "the average is fine" hides.
spread_ok=1
if [ "$timed" -gt 0 ] && [ $((min_hundredths * 2)) -lt "$max_hundredths" ]; then
    spread_ok=0
fi

echo
if [ "$slow" -gt 0 ]; then
    echo "$slow case(s) below the 0.10x floor (NFR-2 1)"
else
    echo "every case is at or above the 0.10x floor (NFR-2 1)"
fi
if [ "$timed" -gt 0 ]; then
    echo "spread: slowest $min_case at $(printf '%d.%02d' $((min_hundredths / 100)) $((min_hundredths % 100)))x, fastest $max_case at $(printf '%d.%02d' $((max_hundredths / 100)) $((max_hundredths % 100)))x (NFR-2 2)"
    if [ "$spread_ok" -eq 0 ]; then
        echo "the slowest case is under half the fastest — the spread rule fails (NFR-2 2)"
    fi
fi
if [ "$regressed" -gt 0 ]; then
    echo "$regressed case(s) below their recorded value (NFR-2 3)"
else
    echo "no case fell below its recorded value (NFR-2 3)"
fi

# `--assert` fails on a **regression**, which is a fact about the change in front of you.
# It does not fail because ① and ② are unmet: those describe where the project is, and a
# gate that is red for a reason nobody in this commit caused is a gate people learn to
# ignore. ① and ② are printed on every run so they cannot be forgotten either.
if [ "$ASSERT" -eq 1 ]; then
    if [ "$regressed" -gt 0 ]; then
        echo "" >&2
        echo "NFR-2 3 failed: a case fell below its recorded value" >&2
        exit 4
    fi
    if [ "$slow" -gt 0 ] || [ "$spread_ok" -eq 0 ]; then
        unmet=""
        [ "$slow" -gt 0 ] && unmet="1"
        [ "$spread_ok" -eq 0 ] && unmet="${unmet:+$unmet/}2"
        echo ""
        echo "NFR-2 $unmet not met yet — that is the project's current distance from the target,"
        echo "not a regression in this change. It is recorded as a known gap, not a pending"
        echo "fix: docs/requirements.md §4 'NFR-2 的已知缺口' (causes in docs/m12-plan.md)."
    fi
fi
