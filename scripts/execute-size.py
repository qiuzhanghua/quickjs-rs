#!/usr/bin/env python3
"""Gate on the machine-code size of `Interp::execute` and its hot callees.

`Interp::execute` is one huge `match` and `execute_instruction` is the dispatch loop
under it. Adding a line to a loop arm changes the layout of the whole hot path: v0.17.47
measured 3-6% slowdown on cases that never touch the arm that changed, and nothing
failed. This script turns "the dispatch loop grew" into a failing check.

Measured and recorded 2026-12-28 (docs/p5-plan.md S3.2, handoff.md §10):

  * the metric is the ELF symbol size of four functions in the release `qjs` binary,
    read from `nm -C -S --defined-only`;
  * repeated builds of the same tree are byte-identical (3 rebuilds, `interp.rs`
    touched between them) -- the numbers do not jitter;
  * the metric is not saturated: inlining one more call (`fast_field_get` ->
    `#[inline(always)]`) grew `execute_bytecode` 10406 -> 11135 (+729, the v0.17.47
    shape), and a realistic arm body added to `Nop` grew `execute_instruction` by 53
    bytes. Unrelated edits do not move it;
  * a toolchain bump moves it by ~1% (1.102.0-nightly: 10406 -> 10314, 44163 -> 44163).
    The tolerance below absorbs that, and the baseline records the compiler version so
    a mismatch is printed, not silently accepted.

Usage:
    scripts/execute-size.py            # check against scripts/execute-size.txt
    scripts/execute-size.py --record   # rewrite the baseline from this build

The check skips loudly (exit 0) when the tool cannot measure at all -- no `nm`, no ELF
symbols (stripped target, macOS `_`-prefixed mangling is still fine) -- because a gate
that fails on the developer's environment is not a gate.
"""
from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASELINE = os.path.join(ROOT, "scripts", "execute-size.txt")
BIN = os.path.join(ROOT, "target", "release", "qjs")

# The four functions whose size is gated, in the order the report prints them.
# `execute_instruction` is the dispatch `match`; `execute_bytecode` is the loop around
# it that also does the fused-op fast path; `execute_fused` is that fast path;
# `execute` is the entry. The demangled names carry a leading `<...>` prefix in current
# rustc (`<quickjs::interp::Interp>::execute`), and older ones did not, so both match.
SYMBOLS = [
    "execute_instruction",
    "execute_bytecode",
    "execute_fused",
    "execute",
]

# Percent ceiling on growth. Repeated builds move 0 bytes and a toolchain bump moves
# ~1%, while the regressions this is here for are +7% (the inlined call) and up. Two
# percent catches a real growth and never fires on a rebuild or a compiler update.
TOLERANCE_PERCENT = 2.0


def rustc_version() -> str:
    try:
        out = subprocess.run(
            ["rustc", "--version"], capture_output=True, text=True, check=True
        ).stdout.strip()
        return out
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def build() -> None:
    print("== cargo build --release --offline -p quickjs-cli")
    subprocess.run(
        ["cargo", "build", "--release", "--offline", "-p", "quickjs-cli"],
        cwd=ROOT,
        check=True,
    )


def measure() -> dict[str, int] | None:
    """Return {symbol: bytes}, or None when the binary has no ELF symbols to read."""
    if shutil.which("nm") is None:
        return None
    proc = subprocess.run(
        ["nm", "-C", "-S", "--defined-only", BIN],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        return None
    sizes: dict[str, int] = {}
    # One line is: <addr> <size in hex> <type> <demangled name>
    pat = re.compile(r"^(?:0[0-9a-f]*\s+)?([0-9a-f]+)\s+([a-zA-Z])\s+(.*)$")
    for line in proc.stdout.splitlines():
        m = pat.match(line)
        if not m:
            continue
        size = int(m.group(1), 16)
        if m.group(2).lower() not in ("t", "w"):
            continue
        name = m.group(3)
        for sym in SYMBOLS:
            # `quickjs::interp::Interp>::execute` is the entry; `execute_instructions`
            # (plural) is a different function, so the suffix must be exact.
            if name.endswith(("::" + sym, ">::" + sym)) and "interp" in name:
                sizes[sym] = size
    if len(sizes) != len(SYMBOLS):
        return None
    return sizes


def read_baseline() -> tuple[str, dict[str, int]]:
    version = ""
    sizes: dict[str, int] = {}
    with open(BASELINE, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                if line.startswith("# rustc:"):
                    version = line.split(":", 1)[1].strip()
                continue
            parts = line.split()
            if len(parts) == 2 and parts[0] in SYMBOLS:
                sizes[parts[0]] = int(parts[1])
    return version, sizes


def write_baseline(version: str, sizes: dict[str, int]) -> None:
    lines = [
        "# Interp::execute hot-path sizes (bytes), recorded by scripts/execute-size.py --record",
        "# See docs/p5-plan.md S3.2 and handoff.md §10 for why these are the numbers and",
        "# why the ceiling is +2%.",
        f"# rustc: {version}",
        "# profile: release, -p quickjs-cli, symbol sizes from nm -C -S --defined-only",
    ]
    for sym in SYMBOLS:
        lines.append(f"{sym} {sizes[sym]}")
    with open(BASELINE, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--record",
        action="store_true",
        help="rewrite scripts/execute-size.txt from this build",
    )
    ap.add_argument(
        "--tolerance",
        type=float,
        default=TOLERANCE_PERCENT,
        help=f"allowed growth in percent (default {TOLERANCE_PERCENT})",
    )
    args = ap.parse_args()

    if not shutil.which("cargo"):
        print("SKIP execute-size: cargo not found; the hot-path size gate did not run")
        return 0

    build()
    sizes = measure()
    if sizes is None:
        print(
            "SKIP execute-size: no ELF symbol sizes in target/release/qjs "
            "(nm missing, or the binary is stripped / not ELF); the hot-path size gate "
            "did not run"
        )
        return 0

    version = rustc_version()

    if args.record:
        write_baseline(version, sizes)
        print(f"recorded {BASELINE} with {version}:")
        for sym in SYMBOLS:
            print(f"  {sym:22} {sizes[sym]:8}")
        return 0

    if not os.path.exists(BASELINE):
        print(f"FAIL execute-size: no baseline at {BASELINE}; run --record", file=sys.stderr)
        return 1

    base_version, base = read_baseline()
    if len(base) != len(SYMBOLS):
        print(
            f"FAIL execute-size: baseline {BASELINE} is missing symbols; run --record",
            file=sys.stderr,
        )
        return 1

    if base_version and base_version != version:
        print(
            f"note: baseline was recorded with `{base_version}`, this build is `{version}`"
        )

    over = []
    print("== Interp::execute hot-path symbol sizes")
    for sym in SYMBOLS:
        old, new = base[sym], sizes[sym]
        pct = (new - old) * 100.0 / old if old else 0.0
        mark = "ok"
        if pct > args.tolerance:
            mark = "OVER"
            over.append((sym, old, new, pct))
        print(f"  {sym:22} {new:8}  (baseline {old:8}, {pct:+.2f}%)  {mark}")

    if over:
        print(
            "\nFAIL execute-size: the dispatch loop grew past the ceiling "
            f"(+{args.tolerance}%).",
            file=sys.stderr,
        )
        for sym, old, new, pct in over:
            print(
                f"  {sym}: {old} -> {new} bytes ({new - old:+d}, {pct:+.2f}%)",
                file=sys.stderr,
            )
        print(
            "\nThe whole hot path shares one layout: a change that looks local slows down "
            "cases\nthat never run it (v0.17.47: 3-6%). Move the new work out of the loop "
            "arm (a\nnon-inlined helper is the usual fix). If the growth is deliberate and "
            "measured\n(bench ① still passes), re-record the baseline:\n\n"
            "    scripts/execute-size.py --record\n\n"
            "and say in the commit what grew it and why. (`nm` sizes are not a benchmark: "
            "`bench.sh`\n① checksums and ratios are what prove the speed did not move.)",
            file=sys.stderr,
        )
        return 1

    print("   all four functions within tolerance")
    return 0


if __name__ == "__main__":
    sys.exit(main())
