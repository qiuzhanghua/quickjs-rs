#!/bin/sh
# Every milestone must leave the tree green: this is the gate run before a
# `git commit`.
#
#   ./scripts/check.sh            # fmt + clippy + tests
#   ./scripts/check.sh --fast     # tests only
set -eu
cd "$(dirname "$0")/.."

# 提交信息闸门的第一道：本地钩子（`.githooks/commit-msg`）。`core.hooksPath` 是本地配置，
# 不进仓库，所以每次跑闸门都幂等地把它接上 —— 跑过一次 check.sh，新 clone 也就有钩子了。
./scripts/install-hooks.sh

if [ "${1:-}" != "--fast" ]; then
    echo "== cargo fmt --check"
    cargo fmt --all -- --check
    echo "== cargo clippy -D warnings"
    cargo clippy --all-targets --offline -- -D warnings
    # P5 S3.1: `intl` and `temporal` are off by default, so the run above sees one feature
    # combination. The three others each had warnings that no gate could see — a dead
    # function that only one combination calls, a field read only under the other feature,
    # the `from_str` trait lint on the ICU-backed enums. All four are checked rather than
    # one default plus one experimental, and none is dropped silently: adding a feature
    # combination is a change to this list.
    echo "== cargo clippy -D warnings (feature combinations: intl, temporal, both)"
    for combo in intl temporal intl,temporal; do
        echo "   --features $combo"
        cargo clippy --workspace --all-targets --offline --features "$combo" -- -D warnings
    done
fi

echo "== cargo test"
cargo test --offline

# `Intl` sits behind a feature flag, so the run above compiles none of it: `quickjs-intl`'s 46
# unit tests — CLDR composition, the `Dec` rounding pipeline, the casemap conditions — were
# invisible to the gate and only ever ran when someone typed `--features intl` by hand. The
# three tests that pin composite-unit wording (`3分/km`, `時速 … キロメートル`, `percent` long)
# are the reason this line exists.
echo "== cargo test --features intl"
cargo test --offline --features intl -p quickjs-intl -p quickjs-pure

# The same argument one combination further: `intl` alone leaves `Temporal` out, and
# `crates/quickjs-pure/tests/intl402_fixes.rs` — the five fixes for what the test262 pin
# swap exposed (`docs/test262-status.md` §4.74) — needs both namespaces at once, so a gate
# that stopped at `--features intl` would compile it to nothing and still print green.
echo "== cargo test --features intl,temporal"
cargo test --offline --features intl,temporal -p quickjs-intl -p quickjs-pure

# NFR-7: the engine has no third-party crates, the host layer has only the agreed ones.
# A requirement nobody checks is a requirement nobody has, and this one decides whether the
# interpreter can be embedded without dragging an async runtime along.
# P5 S3.2: `Interp::execute` is one giant `match`; its layout is shared by every opcode,
# so a line added to one arm slows down programs that never run it (v0.17.47: 3-6% on
# cases with no property access at all) and nothing noticed. The size of the dispatch
# loop in the release binary is stable byte-for-byte across rebuilds and moves when an
# arm grows, so it is gated here at +2% (scripts/execute-size.txt carries the baseline
# and the compiler version it was recorded with; the script prints how to re-record and
# skips loudly where `nm`/ELF symbols are unavailable).
echo "== scripts/execute-size.py (Interp::execute hot-path layout)"
python3 ./scripts/execute-size.py

echo "== scripts/check-unsafe.sh (NFR-6)"
./scripts/check-unsafe.sh

echo "== scripts/check-no-engine-deps.sh (NFR-7)"
./scripts/check-no-engine-deps.sh

# The host layer: `import * as std from "std"`, `std`'s export surface, `os.seek` with a
# BigInt offset, and the `-d` memory report. None of these is visible to test262 (it only
# runs `test/built-ins`) or to `lang-diff.py` (which excluded `tests/test_std.js`) — which
# is exactly how four hard gaps survived while five milestones were declared done
# (docs/test262-status.md §4.37). Each probe is either a `must` or a declared gap, and a
# declared gap that starts passing fails: a gap list nobody prunes stops describing the
# tree.
echo "== scripts/host-gaps.py (host layer: std/os modules, os.seek, -d)"
python3 ./scripts/host-gaps.py

# The engine's *own* builtin surface, diffed against the reference property by property.
# `host-gaps.py` covers the host modules' exports and nothing covered the intrinsics, which
# is how three separate "the whole property does not exist" gaps survived a release each:
# `RegExp.prototype[Symbol.matchAll]` (§4.39), `Promise.allKeyed` and
# `String.prototype.toLocaleLowerCase` (52 test262 cases behind one `TypeError`). The
# snapshot is recorded from the reference (`--record`) rather than transcribed, and the gap
# table is pruned by a staleness check.
echo "== scripts/builtin-surface.py (intrinsic surface vs the reference)"
python3 ./scripts/builtin-surface.py

# The `@@` dispatch family: what `String.prototype.{match,matchAll,search}` hand to
# `RegExp.prototype`. test262 covers it in minutes and is deliberately out of `check.sh`;
# `lang-diff.py` runs upstream files none of which pass a *string* to `match`; and the
# Rust unit tests only cover what the person who fixed the bug happened to think of.
# `RegExp.prototype[Symbol.matchAll]` was missing outright — the property did not exist —
# while `[...s.matchAll(/x/g)]` threw a `TypeError` blaming the caller's regexp. Every
# expected answer here is the reference's own output, recorded and re-derived on each run
# (docs/test262-status.md §4.39).
echo "== scripts/regexp-dispatch.py (@@ dispatch: match/matchAll/search, flags)"
python3 ./scripts/regexp-dispatch.py

# NFR-8: "macOS / Linux / Windows(msvc)", verified by a CI matrix. The CI half lives in
# `.github/workflows/ci.yml`; this is the half that can run on any machine with a Windows
# target installed, and it skips loudly when there is none. It is here because the Windows
# branch was 40 compile errors deep for two releases while every gate was green — a
# requirement whose verification only exists in a file nobody opens is not verified
# (docs/test262-status.md §4.38).
echo "== scripts/check-windows.sh (NFR-8: the Windows branch type-checks)"
./scripts/check-windows.sh

# Every oracle-dependent step must *skip*, not fail, when the oracle is absent — because in
# CI it always is (`oracle/` is a build product, never committed). This is asserted rather
# than assumed: the first CI run of this repository was red on ubuntu and macos for exactly
# this reason, in a guard that no local run could reach (`m15-capi.sh` exits at its ELF
# check first on macOS, one line above the broken guard). `M15_PLATFORM=linux` gets past
# that check so the oracle guard below it is actually executed.
#
# What is being tested is a *policy*, not a feature: "the number of checks that ran drops,
# and the drop is printed". A step that cannot run must say so and exit 0, or the gate
# measures the developer's environment instead of the commit.
echo "== scripts/m15-capi.sh without an oracle (all four modes must skip, exit 0)"
for mode in "" --abi --exports --embed --symbols; do
    if ! M15_PLATFORM=linux ORACLE=/nonexistent ./scripts/m15-capi.sh $mode >/dev/null 2>&1; then
        echo "  FAIL  '$mode' exits non-zero without an oracle (CI runs with no oracle)" >&2
        exit 1
    fi
done
echo "   all four modes skipped cleanly"

# The C ABI from the C side: a C program compiled against the reference `quickjs.h` and
# linked against our `libquickjs.so`. It is cheap and it is the only thing that proves the
# header's inline constructors decode our bits (docs/m15-plan.md §2). Skips loudly when
# gcc or the oracle checkout is missing.
echo "== scripts/m15-capi.sh --abi (C ABI smoke test)"
./scripts/m15-capi.sh --abi

# The three acceptance drivers, whole-process: `qjs -m` against the reference `qjs -m`,
# with the `.so` modules built here and *not* linked against our library. This is the
# real acceptance test from docs/m15-plan.md §1 — exit code, stdout and stderr all have to
# match byte for byte, which is why it is separate from the smoke test above.
echo "== scripts/m15-capi.sh (native modules, three drivers)"
./scripts/m15-capi.sh

# The complete symbol surface, not just what the three drivers use. A Go or Python binding
# links against whatever its cgo/cffi preamble names, so the check that we can support one is
# that our `nm -D` listing is a superset of the reference's -- name for name, 211 of them.
echo "== scripts/m15-capi.sh --exports (the 211-symbol surface)"
./scripts/m15-capi.sh --exports

# A C program that builds the engine itself — the path a Go or Python binding takes, and the
# one thing the three acceptance drivers cannot prove: they are scripts run by `qjs -m`, so
# they never call JS_NewRuntime. Compiled twice (reference objects, our .so) and compared.
echo "== scripts/m15-capi.sh --embed (a from-scratch C host)"
./scripts/m15-capi.sh --embed

# The only mode here that is not a differential, and therefore the only one that still runs
# on a machine with no reference build: does the header this crate *ships* compile and run a
# C host? A package whose README says "the C API" and which ships no header is a package a
# host cannot use, and nothing above would notice that on its own.
echo "== scripts/m15-capi.sh --header (the shipped include/quickjs.h)"
./scripts/m15-capi.sh --header

# The upstream suite, test by test. This is the step that used to be ad hoc, and the
# reason `test_loop.js` and `test_bigint.js` went unmeasured: it is skipped, loudly,
# when the reference interpreter is not built.
echo "== scripts/lang-diff.py (upstream differential suite)"
python3 ./scripts/lang-diff.py

# Ordinary program-shaped code, diffed against the reference. Upstream's own suite is
# small and single-purpose; three of v0.4.0's wrong answers (the `Set` default iterator,
# `Array.from(Set)`, `break label` inside `for…of`) were found by running code shaped
# like this and by nothing else. Skips loudly when the reference is not built.
echo "== scripts/realworld.sh (real-world corpus)"
./scripts/realworld.sh

# The microbenchmarks, for *correctness* only: every case computes a checksum and the two
# engines have to agree on it. Speed is deliberately not gated here — a shared machine makes
# a wall-clock threshold flaky, and a flaky gate gets disabled. `scripts/bench.sh` is where
# the ratio is reported, and it is run by hand when measuring.
#
# The iteration counts are scaled right down: this is checking that the benchmark cases are
# still measuring the same program, not that they are fast.
echo "== scripts/bench.sh (microbench checksums)"
BENCH_MODE=check ./scripts/bench.sh >/dev/null

# Every count README.md publishes, checked against what the suites measure. Six of them
# had drifted while they were maintained by hand (35 vs 36 literals, 41 vs 59
# declaration-conflict cases, 365 vs 366 bytecode cases); a number in a table is a claim,
# so it gets a test.
echo "== scripts/verify-claims.py (numbers README.md publishes)"
python3 ./scripts/verify-claims.py

# The crate READMEs are the crates.io landing pages, and theirs are the numbers a user reads
# before deciding to add the dependency. They were hand-written prose tables and had rotted
# fifteen minor versions behind the engine; this regenerates them from the committed
# measurements and fails when a file on disk disagrees with today's measurement.
echo "== scripts/gen-capability-report.py --check (crate README numbers vs the measurement)"
python3 ./scripts/gen-capability-report.py --check

# The two JavaScript builtins are compiled at *build* time into checked-in blobs
# (`builtins/builtin_bytecode.rs`). Compiling them during `install` cost every process start
# the parse and compile of ~19 KB of source — 79% of `qjs -e '1+1'`'s instructions
# (docs/m12-plan.md, 指纹 D 续 2). A stale blob is not a silent failure: the bytecode format
# is versioned, so a mismatch is a loud internal error at run time. This check is what makes
# it a *build* error instead, and what keeps the `.js` sources and the blobs describing the
# same program.
echo "== scripts/gen-builtin-bytecode.py --check (precompiled builtin blobs are current)"
python3 ./scripts/gen-builtin-bytecode.py --check

# What each published crate actually promises. `docs/compatibility.md` published
# "1323 pub items, 75 pub enums" for eight releases, and 1323 was the sum of five crates:
# `quickjs-pure` was missing, because its lib target is named `quickjs` too and
# `quickjs-capi`'s rustdoc output had overwritten it. A number in prose that nothing
# computes drifts; this one is computed, and `--check` fails when the code and the snapshot
# disagree in either direction. A `-` line in the `promised` section is a promise being
# withdrawn — a question for a reviewer, not a mechanical edit.
#
# Needs rustdoc's JSON output, which is nightly-only; the script sets `RUSTC_BOOTSTRAP=1`.
echo "== scripts/api-surface.py --check (published API surface: promised vs internal)"
python3 ./scripts/api-surface.py --check

# Every internal dependency names the version this tree publishes. A stale `^0.16.1` pin
# is satisfied by the already-published 0.16.2, so `cargo publish` verifies the tarball
# against the registry copy instead of this tree — and the failure lands in a crate whose
# own source is fine. That happened twice (0.7.0 and 0.16.2) before this check existed.
echo "== scripts/check-versions.py (internal dependency pins)"
python3 ./scripts/check-versions.py

# 提交信息里不许有 `Co-Authored-By:` 之类的 AI 署名 trailer（README「提交约定」）。
# 用户 2026-12-15 定的规矩，当天把 v0.18.0–v0.24.0 之间那 7 条连历史一起改写了
# （7cb2e48、36e9244、9341b56、7164778、94a1bda、ac4df8c、29a73ea 是旧号）。
# `.githooks/commit-msg` 在本地拒收得更早，但它靠 `git config core.hooksPath`，
# 也绕得过 `--no-verify`；这条扫遍 HEAD 的全部可达提交，绕不过。
echo "== 提交信息：没有 AI 署名 trailer"
if git rev-parse --verify -q HEAD >/dev/null 2>&1; then
    pattern='^[[:space:]]*(co-authored-by|ai-assisted-by|generated-by|assisted-by):'
    # `--all` 而不是 `HEAD`：坏提交停在分支上也算。tag 的消息不在 `git log` 里，单独扫。
    offenders=$(git log --all --format='%h %s' -i -E \
        --grep="$pattern" --grep='noreply@anthropic\.com' || true)
    for t in $(git for-each-ref --format='%(refname)' refs/tags); do
        if git cat-file -p "$t" | grep -qEi -e "$pattern" -e 'noreply@anthropic\.com'; then
            offenders=$(printf '%s\n%s' "$offenders" "tag $t")
        fi
    done
    if [ -n "$(printf '%s' "$offenders" | tr -d '[:space:]')" ]; then
        echo "这些 ref 的消息里有 AI 署名 trailer（README「提交约定」）：" >&2
        printf '%s\n' "$offenders" | sed '/^$/d' >&2
        exit 1
    fi
fi
