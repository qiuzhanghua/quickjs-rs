#!/usr/bin/env python3
"""Mutate test262 sources and check that the parser/compiler never aborts.

This is the growable campaign behind the deterministic smoke test in
`crates/quickjs-parse/tests/panic_fuzz.rs`. Each case takes a real test262
language or built-ins source, applies a few seeded character edits, and runs
`qjs --dump-bytecode` on it. Success can be exit 0 (accepted) or exit 1 (a
syntax error); a signal, an abort, or a Rust panic report is a finding.

The campaign is deliberately not part of `scripts/check.sh`: it needs a
test262 checkout and runs thousands of subprocesses. The seed and the corpus
selection are deterministic, so a reported case can be regenerated.

    ./scripts/fuzz-compile.py --cases 10000 --seed 1
    ./scripts/fuzz-compile.py --cases 200 --jobs 2
"""

import argparse
import random
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

ALPHABET = (
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
    "{}()[];,.=+-*/%&|^!<>?:\\\"'` \n\t@#"
)


def mutate(source: str, rng: random.Random) -> str:
    for _ in range(rng.randint(1, 8)):
        if not source:
            source = rng.choice(ALPHABET)
            continue
        kind = rng.randrange(6)
        index = rng.randrange(len(source))
        if kind == 0:
            source = source[:index] + source[index + 1:]
        elif kind == 1:
            source = source[:index] + rng.choice(ALPHABET) + source[index:]
        elif kind == 2:
            end = min(len(source), index + rng.randint(1, 40))
            source = source[:index] + source[end:]
        elif kind == 3:
            end = min(len(source), index + rng.randint(1, 40))
            source = source[:index] + source[index:end] + source[index:end] + source[end:]
        elif kind == 4:
            source = source[:index] + rng.choice(ALPHABET) + source[index + 1:]
        else:
            end = min(len(source), index + rng.randint(1, 200))
            fill = rng.choice(ALPHABET) * rng.randint(1, 20)
            source = source[:index] + fill + source[end:]
    return source


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(REPO / "tc39" / "test262"),
                        help="test262 checkout (default: tc39/test262)")
    parser.add_argument("--qjs", default=str(REPO / "target" / "release" / "qjs"),
                        help="engine built with the parser and compiler")
    parser.add_argument("--cases", type=int, default=10000,
                        help="number of mutated sources to try")
    parser.add_argument("--seed", type=int, default=1,
                        help="seed for the mutation stream")
    parser.add_argument("--jobs", type=int, default=4,
                        help="concurrent qjs processes")
    parser.add_argument("--timeout", type=float, default=5.0,
                        help="seconds allowed for one --dump-bytecode run")
    args = parser.parse_args()

    root = Path(args.root)
    qjs = Path(args.qjs)
    if not qjs.is_file():
        print(f"missing qjs at {qjs}", file=sys.stderr)
        return 2
    if not (root / "harness").is_dir():
        print(f"no test262 checkout at {root}", file=sys.stderr)
        return 2

    files = []
    for area in ("language", "built-ins"):
        for path in (root / "test" / area).rglob("*.js"):
            try:
                if path.stat().st_size < 8000:
                    files.append(path)
            except OSError:
                pass
    if not files:
        print(f"no small .js files under {root / 'test'}", file=sys.stderr)
        return 2
    files.sort()
    print(f"== {len(files)} corpus files, {args.cases} cases, seed {args.seed}, "
          f"{args.jobs} jobs", flush=True)

    findings = Path(tempfile.mkdtemp(prefix="quickjs-fuzz-"))
    work = Path(tempfile.mkdtemp(prefix="quickjs-fuzz-cases-"))

    def run_one(case: int):
        rng = random.Random(f"{args.seed}:{case}")
        source_path = rng.choice(files)
        try:
            source = source_path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:
            return ("read", case, source_path, 0, str(error))
        if len(source) > 8000:
            source = source[:8000]
        mutated = mutate(source, rng)
        case_path = work / f"case-{case}.js"
        case_path.write_text(mutated, encoding="utf-8")
        try:
            result = subprocess.run(
                [str(qjs), "--dump-bytecode", str(case_path)],
                capture_output=True, text=True, timeout=args.timeout,
            )
        except subprocess.TimeoutExpired:
            return ("timeout", case, source_path, 0, "timeout")
        stderr = result.stderr
        abnormal = (
            result.returncode not in (0, 1)
            or "panicked at" in stderr
            or "fatal runtime error" in stderr
        )
        if abnormal:
            return ("crash", case, source_path, result.returncode, stderr[-2000:])
        return None

    failures = 0
    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        futures = [pool.submit(run_one, case) for case in range(args.cases)]
        for future in as_completed(futures):
            outcome = future.result()
            if outcome is None:
                continue
            kind, case, source_path, code, detail = outcome
            failures += 1
            print(f"FINDING [{kind}] case {case} ({source_path}): exit {code}",
                  file=sys.stderr, flush=True)
            if detail:
                print(detail, file=sys.stderr, flush=True)
            # Save the exact bytes; the next run with the same seed and case
            # reproduces them from the corpus.
            saved = findings / f"{kind}-{case}.js"
            try:
                saved.write_text((work / f"case-{case}.js").read_text(
                    encoding="utf-8", errors="replace"), encoding="utf-8")
                print(f"  saved {saved}", file=sys.stderr, flush=True)
            except OSError:
                pass
            if failures >= 10:
                print("stopping after 10 findings", file=sys.stderr)
                break

    print(f"done: {args.cases} cases, {failures} findings", flush=True)
    if any(findings.iterdir()):
        print(f"findings saved under {findings}", flush=True)
    else:
        shutil.rmtree(findings, ignore_errors=True)
    shutil.rmtree(work, ignore_errors=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
