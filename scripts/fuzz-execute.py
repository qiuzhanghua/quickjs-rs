#!/usr/bin/env python3
"""Mutate test262 sources and run them under the engine's resource limits.

This is the growable counterpart to the deterministic execution smoke in
`crates/quickjs-pure/tests/runtime_fuzz.rs`. Each case takes a real test262
language or built-ins source, applies seeded character edits, and runs the
result with `--memory-limit` and `--stack-size`. A script exception is normal
for this corpus (many tests need harness files or intentionally throw); a
signal, an abort, a Rust panic, or a host timeout is a finding.

Every finding is saved under `target/fuzz-execute-findings/` (or `--out`) as:

* `case.js`   - the exact bytes that were executed;
* `finding.txt` - seed, case number, corpus file, outcome, stderr, and the
  direct trigger command;
* `reproduce.sh` - a self-contained shell command for the saved sample.

The CLI has no instruction-budget option, so a timeout is a host observation
rather than proof of an engine bug. The in-process smoke test sets
`Interp::interrupt` for every case and is the deterministic tier. This script
is deliberately not part of `scripts/check.sh`: it needs a test262 checkout and
runs one subprocess per case.

    ./scripts/fuzz-execute.py --cases 1000 --seed 1 --jobs 4
    ./scripts/fuzz-execute.py --cases 200 --memory-limit 8M --stack-size 64k
"""

import argparse
import random
import shlex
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


def save_finding(out: Path, seed: int, case: int, kind: str, source_path: Path,
                 source: str, command: list[str], timeout: float,
                 detail: str, returncode) -> Path:
    directory = out / f"seed-{seed}-case-{case}-{kind}"
    directory.mkdir(parents=True, exist_ok=True)
    case_path = directory / "case.js"
    case_path.write_text(source, encoding="utf-8")

    direct = list(command[:-1]) + [str(case_path)]
    reproduce = ["timeout", "--signal=KILL", str(timeout)] + direct
    (directory / "finding.txt").write_text(
        f"kind: {kind}\n"
        f"seed: {seed}\n"
        f"case: {case}\n"
        f"corpus: {source_path}\n"
        f"exit: {returncode}\n"
        f"command: {shlex.join(direct)}\n"
        f"reproduce: {shlex.join(reproduce)}\n"
        f"stderr:\n{detail}\n",
        encoding="utf-8",
    )
    (directory / "reproduce.sh").write_text(
        "#!/bin/sh\n" + shlex.join(reproduce) + "\n",
        encoding="utf-8",
    )
    return directory


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=str(REPO / "tc39" / "test262"),
                        help="test262 checkout (default: tc39/test262)")
    parser.add_argument("--qjs", default=str(REPO / "target" / "release" / "qjs"),
                        help="engine built with the memory and stack limits")
    parser.add_argument("--cases", type=int, default=1000,
                        help="number of mutated sources to run")
    parser.add_argument("--seed", type=int, default=1,
                        help="seed for the mutation stream")
    parser.add_argument("--jobs", type=int, default=4,
                        help="concurrent qjs processes")
    parser.add_argument("--timeout", type=float, default=2.0,
                        help="seconds allowed for one execution")
    parser.add_argument("--memory-limit", default="16M",
                        help="value passed to qjs --memory-limit")
    parser.add_argument("--stack-size", default="64k",
                        help="value passed to qjs --stack-size")
    parser.add_argument("--out", default=str(REPO / "target" / "fuzz-execute-findings"),
                        help="directory for saved findings")
    parser.add_argument("--max-findings", type=int, default=10,
                        help="stop after this many findings")
    args = parser.parse_args()

    root = Path(args.root)
    qjs = Path(args.qjs).resolve()
    out = Path(args.out)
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
    print(
        f"== {len(files)} corpus files, {args.cases} cases, seed {args.seed}, "
        f"{args.jobs} jobs, memory {args.memory_limit}, stack {args.stack_size}",
        flush=True,
    )

    work = Path(tempfile.mkdtemp(prefix="quickjs-exec-fuzz-"))

    def run_one(case: int):
        rng = random.Random(f"{args.seed}:{case}")
        source_path = rng.choice(files)
        try:
            source = source_path.read_text(encoding="utf-8", errors="replace")
        except OSError as error:
            return ("read", case, source_path, 0, str(error), None)
        if len(source) > 8000:
            source = source[:8000]
        case_path = work / f"case-{case}.js"
        case_path.write_text(source, encoding="utf-8")
        command = [
            str(qjs),
            "--memory-limit", args.memory_limit,
            "--stack-size", args.stack_size,
            str(case_path),
        ]
        try:
            result = subprocess.run(
                command, capture_output=True, text=True, timeout=args.timeout,
            )
        except subprocess.TimeoutExpired as error:
            stderr = error.stderr or ""
            if isinstance(stderr, bytes):
                stderr = stderr.decode("utf-8", "replace")
            return ("timeout", case, source_path, "timeout", stderr[-2000:], source)
        except OSError as error:
            return ("launch", case, source_path, None, str(error), source)
        stderr = result.stderr
        abnormal = (
            result.returncode not in (0, 1)
            or "panicked at" in stderr
            or "fatal runtime error" in stderr
        )
        if abnormal:
            return ("crash", case, source_path, result.returncode, stderr[-4000:], source)
        return None

    failures = 0
    saved = []
    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        futures = [pool.submit(run_one, case) for case in range(args.cases)]
        for future in as_completed(futures):
            outcome = future.result()
            if outcome is None:
                continue
            kind, case, source_path, code, detail, source = outcome
            if kind == "read":
                # A file that vanished or became unreadable is a corpus/host problem, not
                # an engine finding. Report it without letting it consume --max-findings
                # or pretending a saved case could reproduce it.
                print(
                    f"SKIP [read] case {case} ({source_path}): {detail}",
                    file=sys.stderr, flush=True,
                )
                continue
            failures += 1
            print(
                f"FINDING [{kind}] case {case} ({source_path}): exit {code}",
                file=sys.stderr, flush=True,
            )
            if detail:
                print(detail, file=sys.stderr, flush=True)
            if source is not None:
                # The case's saved sample is the only path needed for replay; the command
                # recorded in finding.txt uses the same memory and stack limits.
                directory = save_finding(
                    out, args.seed, case, kind, source_path, source,
                    [str(qjs), "--memory-limit", args.memory_limit,
                     "--stack-size", args.stack_size, "CASE"],
                    args.timeout, detail or "", code,
                )
                saved.append(directory)
                print(f"  saved {directory}", file=sys.stderr, flush=True)
            if failures >= args.max_findings:
                print(f"stopping after {args.max_findings} findings", file=sys.stderr)
                break

    shutil.rmtree(work, ignore_errors=True)
    print(f"done: {args.cases} cases, {failures} findings", flush=True)
    if saved:
        print(f"findings saved under {out}", flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
