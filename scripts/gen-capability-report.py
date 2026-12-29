#!/usr/bin/env python3
r"""Generate the capability numbers every crate README publishes, from measurement.

Why this exists. Each crate has a README that crates.io shows as its landing page, and each
one published a hand-written "what works" table. They rotted exactly the way hand-written
tables do: `quickjs-pure` was still saying *"class, generators, Promise, BigInt … do not work
yet"* fifteen minor versions after they all worked, and `quickjs-regexp` still said lookbehind
was *"rejected at compile time"* a release after it was implemented. Understating is as wrong
as overstating, and it is harder to notice — nobody files a bug about a page that lists too
few features.

So the numbers stop being prose. This script measures them and writes them into markers:

    <!-- generated:capability -->
    …measurement…
    <!-- /generated:capability -->

and `--check` (what `scripts/check.sh` runs) fails when a file on disk disagrees with what the
measurement says today. The prose around the markers stays hand-written, because the *reasons*
are the valuable part and no generator writes those; only the counts are generated.

Every number comes from a committed artifact or from the tree itself, never from this file:

  * test262 — `docs/test262-baseline.txt.gz`, the committed outcome file, so the README and
    `docs/test262-status.md` cannot disagree.
  * the builtin surface — `scripts/builtin-surface.txt` (the reference's surface, recorded from
    the reference binary) against `KNOWN`/`EXCLUDED` in `scripts/builtin-surface.py`.
  * the C ABI — the `SYMBOLS` table in `crates/quickjs-capi/tests/symbols.rs`, which a test
    already pins to the reference's export list.
  * crate order and which crates are published — the workspace `Cargo.toml`.

Usage:
    scripts/gen-capability-report.py            # rewrite the markers in place
    scripts/gen-capability-report.py --check    # exit 1 if any file is stale
"""

import gzip
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Two suites, two files, and never one number for both. `test/built-ins` is the standard
# library and `test/language` is the language itself, and they are at very different places;
# a single aggregate would let the stronger half carry the weaker one, which is what the
# "99.99%" on these pages used to do while only `built-ins` was being run at all.
BASELINE = ROOT / "docs/test262-baseline.txt.gz"
BASELINE_LANGUAGE = ROOT / "docs/test262-language-baseline.txt.gz"
SYMBOLS = ROOT / "crates/quickjs-capi/tests/symbols.rs"
REPORT = ROOT / "docs/capability-report.md"

BEGIN = "<!-- generated:capability -->"
END = "<!-- /generated:capability -->"
DEFECT_PREFIX = "test262-defect:"


# ---------------------------------------------------------------------------
# Measurements
# ---------------------------------------------------------------------------


def test262(path=BASELINE):
    """Counts from the committed outcome file: the same numbers `docs/test262-status.md` shows."""
    outcome = {}
    with gzip.open(path, "rt") as handle:
        for line in handle:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 2:
                continue
            outcome[parts[1]] = (parts[0], parts[2] if len(parts) > 2 else "")

    pass_n = sum(1 for v, _ in outcome.values() if v == "PASS")
    fail_n = sum(1 for v, _ in outcome.values() if v == "FAIL")
    # A skip is either our own gap (a feature the engine lacks, a harness capability the
    # runner lacks) or a test defect. Only the first two leave the engine unmeasured.
    defect_n = sum(1 for v, why in outcome.values() if v == "SKIP" and why.startswith(DEFECT_PREFIX))
    skip_n = sum(1 for v, why in outcome.values() if v == "SKIP" and not why.startswith(DEFECT_PREFIX))

    feature = {}
    runner = {}
    for value, why in outcome.values():
        if value != "SKIP":
            continue
        kind, _, name = why.partition(":")
        bucket = feature if kind == "feature" else runner if kind == "runner" else None
        if bucket is not None:
            name = name.strip()
            bucket[name] = bucket.get(name, 0) + 1

    # Per-area, for the crates whose README talks about one area. `test/built-ins/RegExp` and
    # its children are one area; `test/language` is its own.
    areas = {}
    for path, (value, why) in outcome.items():
        if value == "SKIP" and why.startswith(DEFECT_PREFIX):
            continue
        if value not in ("PASS", "FAIL"):
            continue
        parts = path.split("/")
        if len(parts) < 3:
            continue
        area = parts[2] if parts[1] == "built-ins" else f"{parts[0]}/{parts[1]}"
        total, passed = areas.get(area, (0, 0))
        areas[area] = (total + 1, passed + (1 if value == "PASS" else 0))

    return {
        "pass": pass_n,
        "fail": fail_n,
        "skip": skip_n,
        "defect": defect_n,
        "runnable": pass_n + fail_n,
        "total": pass_n + fail_n + skip_n + defect_n,
        "feature": feature,
        "runner": runner,
        "areas": areas,
    }


def surface():
    """The intrinsic surface gate: reference entries, and the gaps it records.

    The gap *reasons* are read too. They are the only place in the tree where "`Atomics` is
    absent because there are no threads" is written down next to the entry it describes, so
    a README that restated them by hand would be a second copy of the same claim — and the
    copy is the one that goes stale, which is how `quickjs-pure`'s old README ended up
    listing `Promise` as unimplemented two years after it worked.
    """
    # The script is a flat program, not a module; read its tables as source rather than
    # executing it, so this generator works without the reference binary present.
    source = (ROOT / "scripts/builtin-surface.py").read_text()
    recorded = (ROOT / "scripts/builtin-surface.txt").read_text().splitlines()
    entries = [line for line in recorded if line and not line.startswith("#")]
    known = _pairs(_block(source, "KNOWN"))
    excluded = _pairs(_block(source, "EXCLUDED"))
    kind_gaps = len(re.findall(r"^\s+'[^']+':", _block(source, "KIND_GAPS"), re.M))
    return {
        "entries": len(entries),
        "known": len(known),
        "excluded": len(excluded),
        "kind_gaps": kind_gaps,
        "covered": len(entries) - len(known) - len(excluded),
        "gaps": known,
        "outside": excluded,
    }


def _block(source, name):
    """The source text of a top-level ``NAME = {...}`` / ``NAME = [`` literal."""
    start = source.index(f"\n{name} = ")
    # An empty table is written on one line (`KIND_GAPS = {}`), so there is no closing brace
    # on a line of its own to find. Take the line in that case.
    try:
        end = source.index("\n}", start)
    except ValueError:
        end = source.index("\n", source.index("=", start))
    return source[start:end]


def _pairs(block):
    """``'object<TAB>member': 'reason',`` lines as ``(object.member, reason)``."""
    out = []
    # Both quote styles: `KNOWN` is written with single quotes, `EXCLUDED` with double ones,
    # and matching only one of them silently reported zero gaps — which is exactly the
    # failure mode this whole generator exists to prevent, so both are accepted explicitly.
    for quoted in re.findall(r"^\s+(?:'([^']+)'|\"([^\"]+)\")\s*:\s*(?:'([^']*)'|\"([^\"]*)\")", block, re.M):
        entry = quoted[0] or quoted[1]
        reason = quoted[2] or quoted[3]
        out.append((entry.replace("\\t", "."), reason))
    return out


def capi():
    """The C ABI surface, counted from the verdict table a test already pins to the reference.

    The table is written two ways — a row may sit on one line or be spread over several — so
    the parse looks for the *pair* rather than for a line shape. Counting verdict strings at
    line starts reported 146 of 223 the first time this was written, which is the sort of
    quiet undercount that makes a README claim less than the truth.
    """
    source = SYMBOLS.read_text()
    table = source[source.index("pub const SYMBOLS") :]
    table = table[: table.index("\n];")]
    tally = {"yes": 0, "partly": 0, "no": 0}
    total = 0
    for _, verdict in re.findall(
        r'\(\s*"((?:__)?(?:JS_|js_)[A-Za-z0-9_]*)"\s*,\s*"(yes|partly|no)\b',
        table,
    ):
        tally[verdict] += 1
        total += 1
    return {"total": total, **tally}


# ---------------------------------------------------------------------------
# Rendering
# ---------------------------------------------------------------------------


def pct(passed, total):
    # Two decimals, not one: after the test262 re-pin `test/built-ins` is 18497/18506 and
    # `test/language` 23893/23895. One decimal printed both as "100.0%" while nine and two
    # runnable cases fail, which is the exact kind of rounding that turns a measured number
    # into a false claim. The counts are printed next to the percentage either way.
    return "—" if total == 0 else f"{100.0 * passed / total:.2f}%"


def conformance_rows(t, lang):
    """Both suites, each labelled with what it covers. Never summed."""
    return [
        f"| conformance | test262 `test/built-ins` (the standard library) | "
        f"**{t['pass']}/{t['runnable']}** ({pct(t['pass'], t['runnable'])}) |",
        f"| conformance | test262 `test/language` (the language) | "
        f"**{lang['pass']}/{lang['runnable']}** ({pct(lang['pass'], lang['runnable'])}) |",
    ]


def render_pure(t, s, lang):
    lines = [
        "| | measured | value |",
        "|---|---|---|",
        *conformance_rows(t, lang),
        f"| surface | properties of intrinsics the reference has | **{s['covered']}/{s['entries'] - s['excluded']}** in scope |",
        "",
        "Both conformance rows are test262, and they are deliberately separate. `test/built-ins`",
        "is the standard library; `test/language` is the language itself — parsing, scoping,",
        "closures, classes, `async` — and it is the harder half. Adding them together would",
        "let the stronger one hide the weaker, which is exactly the mistake this page made when",
        "it published a 99.99% that only ever ran `built-ins`.",
        "",
        "### What is not here",
        "",
        "Every entry below is a property the reference interpreter owns and this engine does",
        "not. The list is generated from `scripts/builtin-surface.py`, which enumerates both",
        "engines, so it cannot say a feature is missing after it starts existing:",
        "",
        "| | why |",
        "|---|---|",
        *[f"| `{entry}` | {reason} |" for entry, reason in s["gaps"]],
        *[f"| `{entry}` | {reason} |" for entry, reason in s["outside"]],
        "",
        "Two of those are real compatibility losses — the reference has `Atomics` and",
        "`SharedArrayBuffer` and this engine does not, because it is single-threaded and has",
        "nothing to wait on. The rest are outside the target.",
    ]
    return lines


def area_line(t, area):
    total, passed = t["areas"].get(area, (0, 0))
    return f"**{passed}/{total}** ({pct(passed, total)})"


def render_regexp(t, s, lang):
    # Only the `regexp` feature is this crate's business. `Temporal` having 4634 skipped cases
    # is true and belongs in the engine's report, but printing it on a regular expression's
    # page would suggest it has something to do with regular expressions.
    mine = {name: count for name, count in t["feature"].items() if name.startswith("regexp")}
    lines = [
        "| | measured | value |",
        "|---|---|---|",
        f"| test262 `RegExp` | runnable | {area_line(t, 'RegExp')} |",
        f"| intrinsic surface | properties the reference has, engine-wide | **{s['covered']}/{s['entries'] - s['excluded']}** in scope |",
    ]
    if mine:
        lines += [
            "",
            "The one `RegExp` feature the suite skips, and why it is skipped rather than",
            "counted as a failure:",
            "",
            "| feature | test262 cases |",
            "|---|---|",
            *[f"| `{name}` | {count} |" for name, count in sorted(mine.items())],
            "",
            "Skipped, not passed: a duplicate group name across alternatives is still rejected",
            "here, so the negative cases in that set would pass for the wrong reason and the",
            "positive ones cannot pass at all. Un-skipping it is a feature, and until it lands",
            "the count says so. Every other skipped case in the suite belongs to an unrelated",
            "area and is listed in `docs/capability-report.md`.",
        ]
    return lines


def render_parse(t, s, lang):
    """Verdict agreement is what a parser can be judged on, and `test/language` is where the
    suite asserts it: the negative cases demand a `SyntaxError` for exactly the early errors a
    parser can get wrong (duplicate declarations, a `const` with no initialiser, `let` as a
    name in strict mode), and a parser that refuses too much fails the positive ones."""
    return [
        "| | measured | value |",
        "|---|---|---|",
        f"| test262 `test/language` (syntax, early errors, evaluation) | runnable | {area_line(lang, 'test/language')} |",
    ]


def render_compile(t, s, lang):
    """The compiler's own arithmetic, plus the suite that exercises it end to end. A bytecode
    diff against the reference needs the oracle built, so it lives in `tests/` and in
    `scripts/lang-diff.py`; what is countable here is the instruction set itself."""
    opcodes = (ROOT / "crates/quickjs-compile/src/opcode.rs").read_text()
    enum = opcodes[opcodes.index("pub enum Opcode") :]
    enum = enum[: enum.index("\n}")]
    count = len(re.findall(r"^\s{4}([A-Z][A-Za-z0-9]*)\s*=\s*\d+,", enum, re.M))
    return [
        "| | measured | value |",
        "|---|---|---|",
        f"| opcodes in the instruction set | counted from `src/opcode.rs` | **{count}** |",
        f"| test262 `test/language` (what the compiler emits) | runnable | {area_line(lang, 'test/language')} |",
        f"| test262 `test/built-ins` | runnable | **{t['pass']}/{t['runnable']}** ({pct(t['pass'], t['runnable'])}) |",
        "| bytecode vs the reference, instruction for instruction | needs the oracle built | `cargo test -p quickjs-compile` |",
    ]


def render_gc(t, s, lang):
    return [
        "| | measured | value |",
        "|---|---|---|",
        "| dependencies | none outside `std` | asserted by `scripts/check-no-engine-deps.sh` |",
        "| `unsafe` | none | asserted by `scripts/check-unsafe.sh` |",
    ]


def render_capi(t, s, c, lang):
    return [
        "| | measured | value |",
        "|---|---|---|",
        f"| exported symbols | reference's own list | **{c['total']}** |",
        f"| verdicts | exact / partial / refusing | **{c['yes']} / {c['partly']} / {c['no']}** |",
        f"| header | `include/quickjs.h` in this package | **shipped** |",
        f"| engine behind the ABI, `test/built-ins` | test262 runnable | **{t['pass']}/{t['runnable']}** "
        f"({pct(t['pass'], t['runnable'])}) |",
        f"| engine behind the ABI, `test/language` | test262 runnable | **{lang['pass']}/{lang['runnable']}** "
        f"({pct(lang['pass'], lang['runnable'])}) |",
    ]


RENDER = {
    "quickjs-gc": render_gc,
    "quickjs-parse": render_parse,
    "quickjs-regexp": render_regexp,
    "quickjs-compile": render_compile,
    "quickjs-pure": render_pure,
    "quickjs-capi": render_capi,
}


def suite_table(name, t):
    return [
        f"### `{name}`",
        "",
        "| | count |",
        "|---|---|",
        f"| passing | **{t['pass']}** |",
        f"| failing | **{t['fail']}** |",
        f"| runnable (the denominator) | **{t['runnable']}** |",
        f"| skipped — engine feature absent | {sum(t['feature'].values())} |",
        f"| skipped — runner capability absent | {sum(t['runner'].values())} |",
        f"| skipped — test contradicts its own spec citation | {t['defect']} |",
        f"| total | {t['total']} |",
        "",
        f"Pass rate over the runnable set: **{pct(t['pass'], t['runnable'])}**.",
        "",
    ]


def render_report(t, s, c, lang):
    feature_rows = sorted(t["feature"].items(), key=lambda kv: -kv[1])
    runner_rows = sorted(t["runner"].items(), key=lambda kv: -kv[1])
    lines = [
        "# Capability report",
        "",
        "Generated by `scripts/gen-capability-report.py` from the committed measurements; "
        "`scripts/check.sh` fails when this file is stale. Do not hand-edit.",
        "",
        "## test262",
        "",
        "Two suites, reported separately and never summed. `test/built-ins` is the standard",
        "library; `test/language` is the language itself, and it is the harder half. A single",
        "aggregate would let the stronger half carry the weaker one — which is what a published",
        "“99.99%” did here while only `built-ins` was being run at all.",
        "",
        *suite_table("test/built-ins", t),
        *suite_table("test/language", lang),
        "### Why each skip is not a pass",
        "",
        "A skipped case is counted under its reason, so a missing feature cannot turn green by",
        "being skipped. The two skip families are different claims and stay separate:",
        "",
        "**An engine feature the tree does not have.** All of these are also absent from the",
        "reference interpreter's default build, or deliberately out of scope:",
        "",
        "| feature | cases |",
        "|---|---|",
        *[f"| `{name}` | {count} |" for name, count in feature_rows],
        "",
        "**A capability the *runner* does not provide** — not an engine defect:",
        "",
        "| capability | cases |",
        "|---|---|",
        *[f"| {name} | {count} |" for name, count in runner_rows],
        "",
        "**A test that contradicts the specification it cites.** Listed one by one with the",
        "evidence, in `KNOWN_TEST262_DEFECTS` in `crates/quickjs-conformance/src/bin/test262.rs`.",
        "",
        "## Intrinsic surface",
        "",
        f"The reference interpreter owns **{s['entries']}** properties across its intrinsic",
        f"objects. This tree has **{s['covered']}** of the {s['entries'] - s['excluded']} that are in",
        f"scope ({s['excluded']} excluded as host-only or deliberately out of scope), with",
        f"**{s['known']}** recorded gap(s) and **{s['kind_gaps']}** kind mismatch(es).",
        "",
        "Measured by `scripts/builtin-surface.py`, which enumerates both engines rather than",
        "comparing against a transcription.",
        "",
        "## C ABI",
        "",
        f"**{c['total']}** exported symbols: **{c['yes']}** behave as the reference's do, "
        f"**{c['partly']}** implement a documented subset, **{c['no']}** are present and refuse.",
        "The per-symbol verdict is a literal row in `crates/quickjs-capi/tests/symbols.rs`, and a",
        "test fails when the reference exports a symbol that table does not name.",
        "",
        "## What is deliberately absent",
        "",
        "A property the reference interpreter owns and this tree does not, with the reason it",
        "is allowed to be missing. Generated from `scripts/builtin-surface.py`'s `KNOWN` and",
        "`EXCLUDED` tables, which also fail the gate when one of them starts existing.",
        "",
        "| | why |",
        "|---|---|",
        *[f"| `{entry}` | {reason} |" for entry, reason in s["gaps"]],
        *[f"| `{entry}` | {reason} |" for entry, reason in s["outside"]],
        "",
        "`Atomics` and `SharedArrayBuffer` are the two that are a real loss: the reference has",
        "them, this engine does not, and it never will while it is single-threaded.",
        "",
        "Beyond the surface there are whole areas no property-tally can express, and they are",
        "listed with their case counts under *test262* above (`Temporal`, `Atomics`,",
        "`ShadowRealm`, immutable `ArrayBuffer`). The runner capability rows are not engine",
        "gaps at all — `$262.createRealm` is a test-mode API, and one realm is a design",
        "decision, not an omission.",
    ]
    return lines


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------


def splice(text, body):
    """Replace the marked region, or append one if the file has none yet."""
    block = "\n".join([BEGIN, *body, END])
    if BEGIN in text:
        start = text.index(BEGIN)
        end = text.index(END, start) + len(END)
        return text[:start] + block + text[end:]
    return text.rstrip("\n") + "\n\n" + block + "\n"


def workspace_version():
    """The version every published crate carries, from the workspace manifest.

    The `[dependencies]` snippet in each README named a version by hand, and they had all
    drifted — the pages said `0.5` while the workspace was on `0.17`. A snippet a reader
    pastes is the one place a stale number does real damage, so it is generated too.
    """
    manifest = (ROOT / "Cargo.toml").read_text()
    section = manifest[manifest.index("[workspace.package]") :]
    return re.search(r'^version = "([^"]+)"', section, re.M).group(1)


def main(argv):
    check = "--check" in argv
    t, s, c = test262(BASELINE), surface(), capi()
    lang = test262(BASELINE_LANGUAGE)
    version = workspace_version()
    stale = []

    targets = {REPORT: render_report(t, s, c, lang)}
    for crate, render in RENDER.items():
        readme = ROOT / f"crates/{crate}/README.md"
        if crate == "quickjs-capi":
            body = render(t, s, c, lang)
        else:
            body = render(t, s, lang)
        targets[readme] = body

    # The C ABI header has to actually be in the package for the README to claim it.
    if not (ROOT / "crates/quickjs-capi/include/quickjs.h").is_file():
        print("gen-capability-report: quickjs.h is missing from quickjs-capi", file=sys.stderr)
        return 1

    for path, body in targets.items():
        old = path.read_text() if path.is_file() else ""
        new = splice(old, body)
        new = re.sub(
            r'^(quickjs-[a-z]+ = ")[^"]+(")$',
            lambda m: m.group(1) + version + m.group(2),
            new,
            flags=re.M,
        )
        if old == new:
            continue
        if check:
            stale.append(path.relative_to(ROOT))
        else:
            path.write_text(new)

    if check:
        if stale:
            print("gen-capability-report: stale (re-run scripts/gen-capability-report.py):", file=sys.stderr)
            for path in stale:
                print(f"  {path}", file=sys.stderr)
            return 1
        print(f"gen-capability-report: {len(targets)} file(s) match the measurement")
        return 0

    print(f"gen-capability-report: updated {len(targets)} file(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
