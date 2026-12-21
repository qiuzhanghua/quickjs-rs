#!/usr/bin/env python3
"""Classify the test/staging failures against the reference interpreter.

The staging suite is where this project keeps the long tail: tests from the
proposal, SpiderMonkey's non262 tree, and old engine regressions. A raw failure
count hides the question that matters for prioritisation -- *which of these does
the reference QuickJS pass?* A test the C reference passes and we fail is a
parity gap; a test both engines fail is usually a test newer than the pinned
reference (or a deliberate difference) and is not the next thing to fix.

This script runs the same suite twice -- once with our qjs and once with the
reference qjs -- and reports the two sets separately, plus the tests only we
pass. It writes the outcome files under `target/staging-parity/` so a failure
name can be looked up afterwards without rerunning the suite.

    ./scripts/staging-parity.py
    ./scripts/staging-parity.py --list 200
    ./scripts/staging-parity.py --ours /path/to/qjs --reference /path/to/oracle/qjs

Exit status is 0 when both runs completed, even when parity gaps exist: this is
a prioritisation tool, not a regression gate. Use `test262-diff.py` against a
stored outcome file for a gate.
"""

import argparse
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent


def read_outcomes(path: Path):
    outcomes = {}
    with path.open("r", encoding="utf-8") as handle:
        for line in handle:
            parts = line.rstrip("\n").split("\t")
            if len(parts) >= 2:
                outcomes[parts[1]] = parts[0]
    return outcomes


def counts(outcomes):
    passed = sum(1 for value in outcomes.values() if value == "PASS")
    failed = sum(1 for value in outcomes.values() if value == "FAIL")
    skipped = sum(1 for value in outcomes.values() if value == "SKIP")
    runnable = passed + failed
    rate = 100.0 * passed / runnable if runnable else 100.0
    return passed, failed, skipped, runnable, rate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(REPO / "tc39" / "test262"),
                        help="test262 checkout (default: tc39/test262)")
    parser.add_argument("--runner", default=str(REPO / "target" / "release" / "test262"),
                        help="test262 runner binary")
    parser.add_argument("--ours", default=str(REPO / "target" / "release" / "qjs"),
                        help="engine under test")
    parser.add_argument("--reference", default=str(REPO / "oracle" / "quickjs-master" / "qjs"),
                        help="reference engine")
    parser.add_argument("--out-dir", default=str(REPO / "target" / "staging-parity"),
                        help="where the two outcome files are written")
    parser.add_argument("--list", type=int, default=200,
                        help="how many parity gaps to print (0 for none)")
    args = parser.parse_args()

    root = Path(args.root)
    runner = Path(args.runner)
    ours_engine = Path(args.ours)
    ref_engine = Path(args.reference)
    for path, what in ((runner, "runner"), (ours_engine, "ours engine"),
                       (ref_engine, "reference engine")):
        if not path.is_file():
            print(f"missing {what} at {path}", file=sys.stderr)
            return 2
    if not (root / "harness").is_dir():
        print(f"no test262 checkout at {root}", file=sys.stderr)
        return 2

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    ours_path = out_dir / "ours.txt"
    ref_path = out_dir / "reference.txt"

    for engine, out_path, label in (
        (ours_engine, ours_path, "ours"),
        (ref_engine, ref_path, "reference"),
    ):
        print(f"== staging: {label} ({engine})", flush=True)
        command = [
            str(runner), "--root", str(root), "--dir", "test/staging",
            "--engine", str(engine), "--show-failures", "0",
            "--outcomes", str(out_path),
        ]
        # The runner exits non-zero when any runnable test fails; that is expected
        # here, so only a missing/broken run is an error (the outcome file is the
        # result we read below).
        result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True)
        if result.returncode not in (0, 1) or not out_path.is_file():
            print(result.stdout, file=sys.stderr)
            print(f"{label} run failed (exit {result.returncode})", file=sys.stderr)
            return 2

    ours = read_outcomes(ours_path)
    ref = read_outcomes(ref_path)
    shared = set(ours) & set(ref)
    ours_pass = {name for name in shared if ours[name] == "PASS"}
    ref_pass = {name for name in shared if ref[name] == "PASS"}
    gaps = sorted(ref_pass - ours_pass)
    ahead = sorted(ours_pass - ref_pass)
    both_fail = sorted(name for name in shared
                       if ours[name] == "FAIL" and ref[name] == "FAIL")

    ours_stats = counts(ours)
    ref_stats = counts(ref)
    print()
    print(f"ours       {ours_stats[0]}/{ours_stats[3]} runnable pass "
          f"({ours_stats[4]:.1f}%), {ours_stats[1]} fail, {ours_stats[2]} skip")
    print(f"reference  {ref_stats[0]}/{ref_stats[3]} runnable pass "
          f"({ref_stats[4]:.1f}%), {ref_stats[1]} fail, {ref_stats[2]} skip")
    print()
    print(f"parity gaps (reference PASS, ours not PASS): {len(gaps)}")
    print(f"ours ahead (ours PASS, reference not PASS):  {len(ahead)}")
    print(f"both fail:                                   {len(both_fail)}")
    if only_difference := sorted(set(ours) ^ set(ref)):
        print(f"only in one run (excluded):                  {len(only_difference)}")
    if gaps and args.list > 0:
        print()
        print(f"-- {min(args.list, len(gaps))} of {len(gaps)} parity gaps:")
        for name in gaps[: args.list]:
            print(f"  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
