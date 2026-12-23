#!/usr/bin/env python3
"""Per-iteration cost measurements for the P4 S2 go/no-go.

For each S2 case this runs, on one pinned core and in the same build tree:

  * perf stat (instructions, cycles, branches, branch-misses), three times,
    and subtracts the n=0 process baseline;
  * for ours, the LD_PRELOAD allocation counter in scripts/s2-mcount.c,
    likewise subtracting n=0;
  * for the reference, logical allocator requests from the instrumented
    oracle named by S2_REF_ALLOC_BIN. Its arena-backed allocator does not
    issue one libc malloc per JavaScript allocation, so LD_PRELOAD counting
    is not comparable there. Without that input the reference allocation
    columns are reported as "-", not as a misleading zero;
  * when S2_RECORDS_BIN names a temporary instrumented qjs, the number of
    dispatched records. That binary is a measurement-only worktree build; it
    is not part of the engine or of this script's required inputs.

The default iteration count is the one microbench.js itself defines. For
call:recursion the unit is one fib call, C(n) = 2*Fib(n+1)-1, not an outer
iteration. Output is TSV; use scripts/bench.sh for the wall-clock ratio.
"""

from __future__ import annotations

import os
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
OURS = ROOT / "target" / "release" / "qjs"
ORACLE = ROOT / "oracle" / "quickjs-master" / "qjs"
BENCH = ROOT / "scripts" / "bench" / "microbench.js"
CPU = os.environ.get("S2_CPU", "2")
REPEAT = int(os.environ.get("S2_REPEAT", "3"))
RECORDS_BIN = os.environ.get("S2_RECORDS_BIN")
REF_ALLOC_BIN = os.environ.get("S2_REF_ALLOC_BIN")

CASES = [
    "dispatch:arith",
    "property:monomorphic",
    "property:polymorphic",
    "property:method-call",
    "global:read",
    "global:write",
    "array:indexed",
    "array:push",
    "array:map",
    "call:recursion",
    "call:loop",
]

EVENTS = [
    "cpu_core/instructions/",
    "cpu_core/cycles/",
    "cpu_core/branches/",
    "cpu_core/branch-misses/",
]


def fib(n: int) -> int:
    a, b = 0, 1
    for _ in range(n):
        a, b = b, a + b
    return a


def run(cmd: list[str], env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=ROOT, env=env, text=True, capture_output=True)


def default_counts(engine: Path) -> dict[str, int]:
    result = run([str(engine), str(BENCH), "defaults"])
    if result.returncode != 0:
        sys.exit(f"defaults failed for {engine}:\n{result.stderr}")
    counts = {}
    for line in result.stdout.splitlines():
        fields = line.split()
        if len(fields) == 2:
            counts[fields[0]] = int(fields[1])
    missing = [case for case in CASES if case not in counts]
    if missing:
        sys.exit(f"{engine} did not report defaults for {missing}")
    return counts


def measure_perf(engine: Path, case: str, n: int) -> dict[str, int]:
    cmd = [
        "taskset", "-c", CPU,
        "perf", "stat", "-x,", "-e", ",".join(EVENTS), "--",
        str(engine), str(BENCH), case, str(n),
    ]
    result = run(cmd)
    if result.returncode != 0:
        sys.exit(f"perf stat failed for {engine} {case} n={n}:\n{result.stderr}")
    values: dict[str, int] = {}
    for line in result.stderr.splitlines():
        fields = line.split(",")
        if len(fields) < 3 or fields[2] not in EVENTS:
            continue
        values[fields[2]] = int(fields[0])
    missing = [event for event in EVENTS if event not in values]
    if missing:
        sys.exit(f"perf stat omitted {missing} for {engine} {case} n={n}")
    return values


def parse_mcount(path: Path) -> dict[str, int]:
    return {
        fields[0]: int(fields[1])
        for fields in (line.split() for line in path.read_text().splitlines())
        if len(fields) == 2
    }


def measure_alloc(shim: Path, engine: Path, case: str, n: int) -> dict[str, int]:
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "mcount.txt"
        env = os.environ.copy()
        env["LD_PRELOAD"] = str(shim)
        env["MCOUNT_OUT"] = str(out)
        result = run(
            ["taskset", "-c", CPU, str(engine), str(BENCH), case, str(n)], env=env
        )
        if result.returncode != 0 or not out.exists():
            sys.exit(f"allocator count failed for {engine} {case} n={n}:\n{result.stderr}")
        return parse_mcount(out)


def measure_records(engine: Path, case: str, n: int) -> int:
    env = os.environ.copy()
    env["QJS_RECORDS"] = "1"
    result = run([str(engine), str(BENCH), case, str(n)], env=env)
    if result.returncode != 0:
        sys.exit(f"record count failed for {engine} {case} n={n}:\n{result.stderr}")
    for line in result.stderr.splitlines():
        if line.startswith("QJS_RECORDS="):
            return int(line.split("=", 1)[1])
    sys.exit(f"instrumented {engine} printed no QJS_RECORDS for {case} n={n}")


def measure_ref_alloc(engine: Path, case: str, n: int) -> dict[str, int]:
    result = run(
        ["taskset", "-c", CPU, str(engine), str(BENCH), case, str(n)]
    )
    if result.returncode != 0:
        sys.exit(f"reference allocator count failed for {case} n={n}:\n{result.stderr}")
    for line in result.stderr.splitlines():
        if line.startswith("S2_ALLOC "):
            return {
                fields[0]: int(fields[1])
                for fields in (field.split("=") for field in line.split()[1:])
                if len(fields) == 2
            }
    sys.exit(f"instrumented reference {engine} printed no S2_ALLOC for {case} n={n}")


def median(values: list[float]) -> float:
    return statistics.median(values)


def main() -> None:
    for required in (OURS, ORACLE, BENCH):
        if not required.exists():
            sys.exit(f"missing {required}; build qjs and the oracle first")

    shim = ROOT / "target" / "s2-mcount.so"
    source = ROOT / "scripts" / "s2-mcount.c"
    if shim.exists() and shim.stat().st_mtime < source.stat().st_mtime:
        shim.unlink()
    if not shim.exists():
        compiled = run(
            ["cc", "-shared", "-fPIC", "-O2", str(source), "-o", str(shim)]
        )
        if compiled.returncode != 0:
            sys.exit(f"could not build {shim}:\n{compiled.stderr}")

    all_counts = {kind: default_counts(path) for kind, path in (("ours", OURS), ("ref", ORACLE))}
    records_bin = Path(RECORDS_BIN) if RECORDS_BIN else None
    if records_bin and not records_bin.exists():
        sys.exit(f"S2_RECORDS_BIN={records_bin} does not exist")
    ref_alloc_bin = Path(REF_ALLOC_BIN) if REF_ALLOC_BIN else None
    if ref_alloc_bin and not ref_alloc_bin.exists():
        sys.exit(f"S2_REF_ALLOC_BIN={ref_alloc_bin} does not exist")

    columns = [
        "case", "engine", "n", "unit", "records", "instructions", "cycles",
        "branches", "branch_misses", "ipc", "allocs", "frees",
    ]
    print("\t".join(columns))

    for case in CASES:
        n = all_counts["ours"][case]
        if all_counts["ref"][case] != n:
            sys.exit(f"default n differs for {case}: ours={n}, ref={all_counts['ref'][case]}")
        if case == "call:recursion":
            unit = "call"
            denominator = 2 * fib(n + 1) - 1
        else:
            unit = "iteration"
            denominator = n

        for engine_name, engine in (("ours", OURS), ("ref", ORACLE)):
            perf = {
                k: [measure_perf(engine, case, value) for _ in range(REPEAT)]
                for k, value in (("n", n), ("zero", 0))
            }
            alloc = None
            if engine_name == "ours":
                alloc = {
                    k: [
                        measure_alloc(shim, engine, case, value)
                        for _ in range(REPEAT)
                    ]
                    for k, value in (("n", n), ("zero", 0))
                }
            elif ref_alloc_bin:
                alloc = {
                    k: [
                        measure_ref_alloc(ref_alloc_bin, case, value)
                        for _ in range(REPEAT)
                    ]
                    for k, value in (("n", n), ("zero", 0))
                }
            records = None
            if engine_name == "ours" and records_bin:
                records = (
                    measure_records(records_bin, case, n)
                    - measure_records(records_bin, case, 0)
                ) / denominator

            def per(event: str) -> float:
                at_n = median([sample[event] for sample in perf["n"]])
                at_zero = median([sample[event] for sample in perf["zero"]])
                return (at_n - at_zero) / denominator

            def alloc_per(key: str) -> float:
                at_n = median([sample[key] for sample in alloc["n"]])
                at_zero = median([sample[key] for sample in alloc["zero"]])
                return (at_n - at_zero) / denominator

            instructions = per("cpu_core/instructions/")
            cycles = per("cpu_core/cycles/")
            branches = per("cpu_core/branches/")
            misses = per("cpu_core/branch-misses/")
            if alloc is None:
                allocs_text = "-"
                frees_text = "-"
            else:
                alloc_keys = (
                    ("malloc", "calloc", "realloc")
                    if engine_name == "ours"
                    else ("malloc", "realloc")
                )
                allocs_text = f"{sum(alloc_per(key) for key in alloc_keys):.4f}"
                frees_text = f"{alloc_per('free'):.4f}"
            records_text = "-" if records is None else f"{records:.4f}"
            print("\t".join([
                case, engine_name, str(n), unit, records_text,
                f"{instructions:.4f}", f"{cycles:.4f}",
                f"{branches:.4f}", f"{misses:.4f}",
                f"{instructions / cycles:.4f}",
                allocs_text, frees_text,
            ]))


if __name__ == "__main__":
    main()
