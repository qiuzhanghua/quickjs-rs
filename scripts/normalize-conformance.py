#!/usr/bin/env python3
"""Run the Unicode Consortium's `NormalizationTest.txt` against the four forms.

This is the conformance suite for UAX #15 itself: 20034 lines, each giving five strings
`c1..c5` whose normalization is pinned by the file's own rules. Twenty assertions per line,
400680 in total.

It is *not* `scripts/check.sh` material, for the same reason `scripts/test262.sh` is not:
the data file comes from outside the repository. The file is fetched on first use and cached,
like the test262 checkout, and the run is reported by hand.

The harness is also run through **node** when it is available. That is not there to compare
the two engines — it is to prove the harness itself: a harness that mis-encodes the data
would report a clean run against a broken engine, and node's `normalize` is ICU's.

Usage:
    ./scripts/normalize-conformance.py                # fetch if needed, then check
    ./scripts/normalize-conformance.py path/to/NormalizationTest.txt
    ./scripts/normalize-conformance.py -v             # print every mismatch

The assertions are the ones NormalizationTest.txt's header states:

    NFC:  c2 == toNFC(c1) == toNFC(c2) == toNFC(c3),  c4 == toNFC(c4) == toNFC(c5)
    NFD:  c3 == toNFD(c1) == toNFD(c2) == toNFD(c3),  c5 == toNFD(c4) == toNFD(c5)
    NFKC: c4 == toNFKC(c1) == toNFKC(c2) == toNFKC(c3) == toNFKC(c4) == toNFKC(c5)
    NFKD: c5 == toNFKD(c1) == toNFKD(c2) == toNFKD(c3) == toNFKD(c4) == toNFKD(c5)
"""

import json
import os
import subprocess
import sys
import tempfile
import urllib.request

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CACHE_DIR = os.environ.get("NORMALIZATION_CACHE", os.path.join(tempfile.gettempdir(), "ucd-normalization"))
CACHE_FILE = os.path.join(CACHE_DIR, "NormalizationTest.txt")
URL = "https://www.unicode.org/Public/17.0.0/ucd/NormalizationTest.txt"
OURS = os.path.join(REPO_ROOT, "target/release/qjs")


def locate(verbose):
    """The data file, fetched into the cache when it is not there yet."""
    if len(sys.argv) > 1 and not sys.argv[1].startswith("-"):
        return sys.argv[1]
    if os.path.exists(CACHE_FILE):
        return CACHE_FILE
    os.makedirs(CACHE_DIR, exist_ok=True)
    print(f"== fetching {URL}")
    with urllib.request.urlopen(URL) as response, open(CACHE_FILE, "wb") as handle:
        handle.write(response.read())
    return CACHE_FILE


def read_cases(path):
    """`[(line_number, [c1, c2, c3, c4, c5])]`, each `c` a list of code points."""
    cases = []
    with open(path, encoding="utf-8") as handle:
        for number, line in enumerate(handle, start=1):
            line = line.split("#", 1)[0].strip()
            if not line or line.startswith("@"):
                continue
            fields = [field.strip() for field in line.split(";")]
            if len(fields) < 5:
                continue
            columns = []
            for field in fields[:5]:
                columns.append([int(part, 16) for part in field.split()] if field else [])
            cases.append((number, columns))
    return cases


HARNESS = r"""
// The data and the checks, verbatim from NormalizationTest.txt's header.
// The literal *is* the array: JSON is a subset of JavaScript, so `JSON.parse` would only
// have stringified it and parsed the digits back.
const cases = SOURCE_DATA;
const FORMS = ["NFC", "NFD", "NFKC", "NFKD"];
// Which of the five columns each form's result must equal.
const EXPECTED = { NFC: [1, 1, 1, 3, 3], NFD: [2, 2, 2, 4, 4],
                   NFKC: [3, 3, 3, 3, 3], NFKD: [4, 4, 4, 4, 4] };

// The same script runs on both engines: this engine has a global `print`, node does not.
function emit(line) {
    if (typeof print === "function") {
        print(line);
    } else {
        console.log(line);
    }
}

function build(points) {
    return String.fromCodePoint.apply(null, points);
}
function hex(text) {
    let out = [];
    for (let i = 0; i < text.length; i++) {
        out.push(text.charCodeAt(i).toString(16).padStart(4, "0"));
    }
    return out.join(" ");
}

let checks = 0;
let failures = [];
for (let index = 0; index < cases.length; index++) {
    const line = cases[index][0];
    const columns = cases[index][1].map(build);
    for (const form of FORMS) {
        const expected = EXPECTED[form];
        for (let column = 0; column < 5; column++) {
            const want = columns[expected[column]];
            const got = columns[column].normalize(form);
            checks++;
            if (got !== want) {
                if (failures.length < LIMIT) {
                    failures.push(line + " " + form + " c" + (column + 1) +
                        " want [" + hex(want) + "] got [" + hex(got) + "]");
                }
            }
        }
    }
}
for (const failure of failures) {
    emit("FAIL " + failure);
}
emit("checks=" + checks + " failures=" +
    (checks === 0 ? 0 : failures.length > LIMIT ? LIMIT + "+" : failures.length));
"""


def run(engine, cases, limit):
    """Run the harness on one engine; return (checks, failure lines)."""
    with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False, encoding="utf-8") as handle:
        handle.write(HARNESS.replace("SOURCE_DATA", json.dumps(cases)).replace("LIMIT", str(limit)))
        path = handle.name
    try:
        result = subprocess.run([engine, path], capture_output=True, text=True)
    finally:
        os.unlink(path)
    if result.returncode != 0:
        raise SystemExit(f"{engine} exited {result.returncode}:\n{result.stderr}")
    failures = [line for line in result.stdout.splitlines() if line.startswith("FAIL ")]
    summary = [line for line in result.stdout.splitlines() if line.startswith("checks=")]
    if not summary:
        raise SystemExit(f"{engine} printed no summary:\n{result.stdout}\n{result.stderr}")
    total = int(summary[0].split()[0].split("=")[1])
    return total, failures, summary[0]


def find_node():
    for name in ("node", "nodejs"):
        try:
            subprocess.run([name, "--version"], capture_output=True, check=True)
            return name
        except (OSError, subprocess.CalledProcessError):
            continue
    return None


def main():
    verbose = "-v" in sys.argv
    path = locate(verbose)
    cases = read_cases(path)
    if not cases:
        raise SystemExit(f"no test cases in {path}")
    rows = [[number, columns] for number, columns in cases]
    print(f"== {path}: {len(rows)} lines, {len(rows) * 20} assertions")

    limit = len(rows) * 20 if verbose else 20
    failed = False

    # The harness first, on an implementation that is known to be conformant. Without this a
    # mistake in the harness would look like a clean run.
    node = find_node()
    if node:
        total, failures, summary = run(node, rows, limit)
        print(f"== node (harness self-check): {summary}")
        for failure in failures[:limit]:
            print("   " + failure)
        if failures:
            print("   the harness disagrees with ICU — fix the harness, not the engine")
            return 1
    else:
        print("== node not found; the harness is unverified")

    if not os.path.exists(OURS):
        raise SystemExit(f"{OURS} not built: cargo build --release -p quickjs-cli")
    total, failures, summary = run(OURS, rows, limit)
    print(f"== {os.path.relpath(OURS, REPO_ROOT)}: {summary}")
    for failure in failures:
        print("   " + failure)
    if failures:
        failed = True

    if failed:
        print("== FAILED")
        return 1
    print(f"== PASSED: all {total} assertions")
    return 0


if __name__ == "__main__":
    sys.exit(main())
