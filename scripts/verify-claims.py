#!/usr/bin/env python3
"""Check the numbers `README.md` publishes against what the suites actually measure.

Why this exists: the "与 C 版的一致性验证" table used to be maintained by hand, and by the
time anyone looked, six of its numbers had drifted from reality — 35 literals where the
corpus held 36, 41 declaration-conflict cases where it held 59, 365 bytecode cases where
366 were compared. Every one of those was a claim nobody could check, which is the same
failure mode as a strip of green tests that never ran.

So each row gets a source of truth:

  * bytecode rows  — counted at runtime by the test itself (`QUICKJS_CASE_COUNTS`),
                     so the number is what was *compared*, not what was listed;
  * everything else — counted from the corpora and the test sources by parsing the same
                     constructs the tests use.

    ./scripts/verify-claims.py          # exit 0 when every published number is right
    ./scripts/verify-claims.py -v       # print every row, matching or not
"""

import gzip
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
README = ROOT / "README.md"
STATUS = ROOT / "docs" / "test262-status.md"

VERBOSE = "-v" in sys.argv or "--verbose" in sys.argv

problems = []
checked = 0


def check(name, published, measured, where="README"):
    """Compare one published number with its measurement.

    `where` names the document the number was read from. It is not cosmetic: a failure that
    says "README says X" when the number came from `docs/test262-status.md` sends the reader
    to a file that does not contain it.
    """
    global checked
    checked += 1
    ok = published == measured
    if not ok:
        problems.append(f"{name}: {where} says {published}, measured {measured}")
    if VERBOSE or not ok:
        mark = "ok  " if ok else "FAIL"
        print(f"  {mark} {name}: {where} {published}, measured {measured}")
    return ok


def read(path):
    return path.read_text(encoding="utf-8")


def array_items(source, name, occurrence=1):
    """The string literals of the `let <name> = [ … ];` array in `source`.

    Handles both plain and raw string literals, and stops at the `];` that closes the
    array. Comments are dropped first so a quoted example in a comment is not counted.
    """
    pattern = rf"let {name}\s*(?::[^=]+)?=\s*\["
    matches = list(re.finditer(pattern, source))
    if len(matches) < occurrence:
        return None
    match = matches[occurrence - 1]
    start = match.end()
    depth = 1
    index = start
    while index < len(source) and depth:
        char = source[index]
        if char == "[":
            depth += 1
        elif char == "]":
            depth -= 1
        index += 1
    body = source[start:index - 1]
    items = []
    position = 0
    while position < len(body):
        if body.startswith('r#"', position):
            end = body.find('"#', position + 3)
            items.append(body[position + 3:end])
            position = end + 2
        elif body[position] == '"':
            end = position + 1
            while end < len(body) and body[end] != '"':
                end += 2 if body[end] == "\\" else 1
            items.append(body[position + 1:end])
            position = end + 1
        else:
            position += 1
    return items


def const_array_body(source, name):
    """The text between `const <name> … = &[` and the bracket that closes it.

    The redeclaration tables hold tuples rather than bare strings, so `array_items` cannot
    read them; what is counted here is the number of *rows*, which is also what a test
    failure reports ("63 of 82 checks disagree").
    """
    match = re.search(rf"const {name}\s*(?::[^=]+)?=\s*&?\s*\[", source)
    if match is None:
        return None
    start = match.end()
    depth = 1
    index = start
    while index < len(source) and depth:
        char = source[index]
        if char == "[":
            depth += 1
        elif char == "]":
            depth -= 1
        index += 1
    return source[start:index - 1]


def rows_starting_with(body, prefix):
    """How many rows of `body` open with `prefix` (`"` for a string, `("` for a tuple)."""
    return len(re.findall(rf"^\s*{re.escape(prefix)}", body or "", re.M))


ORACLE = ROOT / "oracle" / "quickjs-master"


def have_disassembler():
    """Whether the reference's disassembling `qjsc` is available.

    The bytecode rows are the only ones measured by *running* something (the rest are
    counted by parsing the corpora), and that something needs the reference build.
    `crates/quickjs-compile/tests/disasm_diff.rs` skips without it, which writes no counts
    file — so this script has to ask the same question the test asks, or it reports a skip
    as a failure. It did exactly that in CI, where `oracle/` is never present.
    """
    # Mirrors `quickjs_conformance::locate_disassembler` exactly, because asking a
    # *different* question than the test asks is how the two drifted apart in the first
    # place: `$QJSC_DUMP_ORACLE`, else `qjsc-dump` in the reference checkout. `qjsc` is
    # deliberately not accepted — it does not disassemble, so its presence says nothing.
    if os.environ.get("QJSC_DUMP_ORACLE"):
        return Path(os.environ["QJSC_DUMP_ORACLE"]).is_file()
    return any((ORACLE / name).is_file() for name in ("qjsc-dump", "qjsc-dump.exe"))


def bytecode_counts():
    """Ask the disassembly tests how many cases they actually compared.

    Returns `(counts, why)`. `counts` is `None` when no counts file appeared, and `why` then
    says **which way** the tests failed to get that far — because there are two, and they used
    to be reported as one:

      cargo never built the test   → a cold cache plus the `--offline` in this script dies with
                                     `failed to download … --offline was specified`. The counter
                                     is fine; the dependency cache is empty. `cargo fetch` once.
      the test ran and wrote nothing → *that* is a broken counter.

    Reporting the first as the second sends the reader into `disasm_diff.rs` looking for a bug
    that is not there (v0.22.0, first `check.sh` on a machine that had never built `intl`).
    """
    with tempfile.TemporaryDirectory() as scratch:
        env = dict(os.environ, QUICKJS_CASE_COUNTS=scratch)
        run = subprocess.run(
            ["cargo", "test", "--offline", "-q", "-p", "quickjs-compile",
             "--test", "disasm_diff"],
            cwd=ROOT, env=env, capture_output=True, check=False, text=True,
        )
        counts_file = Path(scratch) / "disasm-cases.txt"
        if not counts_file.is_file():
            stderr = [line.strip() for line in (run.stderr or "").splitlines() if line.strip()]
            first_error = next((line for line in stderr if line.startswith("error")), "")
            if run.returncode == 0:
                return None, "the tests passed but recorded nothing (the counting is broken)"
            detail = f" ({first_error})" if first_error else ""
            return None, f"cargo test exited {run.returncode} before the tests ran{detail}"
        counts = {}
        for line in counts_file.read_text().splitlines():
            name, given, compared = line.split("\t")
            counts[name] = (int(given), int(compared))
        return counts, None


def consistency_table():
    """The lines of the `## 与 C 版的一致性验证` table.

    Restricted to that section on purpose: `字节码` and several other row labels also appear
    in the milestone table, and matching the first occurrence picked up the wrong row.
    """
    lines = read(README).splitlines()
    start = next(i for i, line in enumerate(lines) if line.startswith("## 与 C 版的一致性验证"))
    end = next(i for i, line in enumerate(lines[start + 1:], start + 1)
               if line.startswith("## ") or line.startswith("### "))
    return lines[start:end]


def readme_row(label):
    """Every number in the consistency-table row whose first cell contains `label`."""
    for line in consistency_table():
        if line.startswith("|") and label in line.split("|")[1]:
            # Drop backtick spans first: the tool column names commands like
            # `-DDUMP_BYTECODE=1`, whose "1" is not a count. Everything else in the row
            # is prose that may carry a number (`同上 + **27** 条不变量测试`).
            without_code = re.sub(r"`[^`]*`", "", line)
            numbers = re.findall(r"\*\*(\d+)\*\*|(?<![\w.])(\d+)(?![\w.])", without_code)
            return [int(one or two) for one, two in numbers]
    return None


def main():
    print("verify-claims: checking every number README.md publishes")

    # -- bytecode rows, counted at runtime ---------------------------------
    #
    # Two kinds of "no counts", and they must not be confused:
    #
    #   no reference build  → the measurement is impossible here. Skip loudly: CI never has
    #                         `oracle/`, and reporting that as a wrong number meant the gate
    #                         was red on every push for a reason no commit could fix.
    #   reference present,
    #   still no counts     → the tests ran and recorded nothing, which is a broken counter,
    #                         not a missing dependency. That stays an error.
    #
    # A third, added when a cold cargo cache made this file blame `disasm_diff.rs`: the test
    # never built (`error: failed to download … --offline was specified`). `bytecode_counts`
    # now hands back the reason, so the message names the right file — and `cargo fetch` is
    # the fix, not an edit to the counter.
    counts, why = bytecode_counts()
    if counts is None and not have_disassembler():
        print("  SKIPPED: bytecode rows need the reference's disassembling qjsc "
              "(run scripts/setup-oracle.sh); every other row is still checked")
    elif counts is None:
        message = (
            f"bytecode counts: the reference build is present but the rows were not measured "
            f"— {why}"
        )
        if "offline" in why or "failed to download" in why:
            message += " (empty cargo cache: `cargo fetch` once, then re-run; the counter is not at fault)"
        problems.append(message)
    else:
        total_given = sum(given for given, _ in counts.values())
        total_compared = sum(compared for _, compared in counts.values())
        rows = {
            "字节码": total_compared,
            "break/continue/标签": counts["loops_and_labels_match_the_reference"][1],
            "switch": counts["switch_matches_the_reference"][1],
            "try/catch/finally": counts["try_catch_finally_matches_the_reference"][1],
            "for-in / for-of": counts["for_in_of_matches_the_reference"][1],
            "对象与数组字面量": counts["literals_build_in_place"][1],
            "赋值": counts["assignments_match_the_reference"][1],
            "方法调用": counts["calls_pass_their_receiver"][1],
            "`??` 与可选链": counts["nullish_and_optional_chains_match_the_reference"][1],
        }
        for label, measured in rows.items():
            numbers = readme_row(label)
            if numbers is None:
                problems.append(f"{label}: no row found in README.md")
                continue
            check(f"README row {label}", numbers[0], measured)

    # -- literal corpora, counted from the test sources --------------------
    lexer = read(ROOT / "crates/quickjs-parse/tests/oracle.rs")
    check("数值字面量", readme_row("数值字面量")[0],
          len(array_items(lexer, "literals")))
    strings = re.search(r"fn string_literals_decode_to_the_same_text.*?let literals = \[(.*?)\n    \];",
                        lexer, re.S)
    check("字符串字面量", readme_row("字符串字面量")[0],
          len(re.findall(r'r#"', strings.group(1))))

    # -- syntax acceptance -------------------------------------------------
    parser = read(ROOT / "crates/quickjs-parse/tests/parse_oracle.rs")
    row = readme_row("语法接受性")
    corpora = re.findall(r"let corpus\s*(?::[^=]+)?=\s*\[", parser)
    # The file holds two `corpus` arrays: the valid scripts and the invalid ones, in that
    # order, plus a `valid`/`invalid` pair for modules.
    arrays = re.findall(r"let (?:corpus|valid|invalid)\s*(?::[^=]+)?=\s*\[", parser)
    sizes = [len(array_items(parser, name) or []) for name in ("corpus",)]
    valid = sizes[0]
    invalid = len(array_items(parser, "corpus", occurrence=2) or [])
    modules_valid = len(array_items(parser, "valid") or [])
    modules_invalid = len(array_items(parser, "invalid") or [])
    check("语法接受性 有效脚本", row[0], valid)
    check("语法接受性 无效脚本", row[1], invalid)
    check("语法接受性 模块用例", row[2], modules_valid + modules_invalid)

    scope = read(ROOT / "crates/quickjs-parse/tests/scope_oracle.rs")
    rejected = array_items(scope, "rejected_by_reference") or []
    accepted = array_items(scope, "accepted_by_reference") or []
    conflicts = rejected + accepted
    check("声明冲突", readme_row("声明冲突")[0], len(conflicts))
    # Each source may appear in only one list: the test now checks that each label matches
    # the reference, so a source in both lists would demand two different verdicts.
    distinct = len(set(conflicts))
    if distinct != len(conflicts):
        problems.append(
            f"声明冲突: {len(conflicts)} cases but only {distinct} distinct — "
            f"the same source is listed twice"
        )

    # -- early errors: redeclarations and duplicate parameters --------------
    redeclaration = read(ROOT / "crates/quickjs-parse/tests/redeclaration.rs")
    row = readme_row("重复声明")
    declarations = rows_starting_with(const_array_body(redeclaration, "REDECLARATIONS"), '"')
    parameters = rows_starting_with(
        const_array_body(redeclaration, "DUPLICATE_PARAMETERS"), '("')
    check("重复声明 用例", row[0], declarations)
    # Every redeclaration source runs twice — once as a script, once as a module.
    check("重复声明 检查项", row[1], declarations * 2)
    check("重复参数 用例", row[2], parameters)

    # -- the TDZ invariants are a separate file ----------------------------
    tdz = read(ROOT / "crates/quickjs-compile/tests/tdz.rs")
    invariants = len(re.findall(r"#\[test\]\s*\nfn ", tdz))
    row = readme_row("TDZ/作用域")
    check("TDZ 不变量测试数", row[0], invariants)

    # -- test262 baselines, from the committed outcome files ----------------
    #
    # Two suites and two files, checked separately. They used to be one number published as
    # "the whole suite" while only `test/built-ins` was ever run; the language suite sat at
    # 93% and nothing said so. Each column of the status table is now checked against the file
    # that measures it, so the aggregate cannot come back.
    #
    # A skipped case is not a runnable one. That is the point of the four buckets: a skipped
    # feature or a defective test leaves the denominator instead of dragging the percentage
    # down, and `runnable == passing + failing` is what holds the two rows together.
    status = read(STATUS)
    for column, name in enumerate(
        ("docs/test262-baseline.txt.gz", "docs/test262-language-baseline.txt.gz")
    ):
        baseline = ROOT / name
        if not baseline.is_file():
            continue
        lines = gzip.open(baseline, "rt").read().splitlines()
        passing = sum(1 for line in lines if line.startswith("PASS"))
        failing = sum(1 for line in lines if line.startswith("FAIL"))
        label = "test/built-ins" if column == 0 else "test/language"
        for row, expected in (("可运行中通过", passing), ("可运行中失败", failing)):
            # The label is bold in the table (`| **可运行中通过** | …`), so the marker is
            # optional emphasis rather than part of the text.
            cells = re.search(rf"\|\s*\**{row}\**[^|]*\|([^|]*)\|([^|]*)\|", status)
            if cells is None:
                continue
            cell = cells.group(column + 1)
            number = re.search(r"\*\*(\d+)", cell) or re.search(r"(?<![\d.])(\d+)(?![\d.%])", cell)
            if number is not None:
                check(f"test262 {label} {row}", int(number.group(1)), expected,
                      where="docs/test262-status.md")

    # -- the 1.0 argument (docs/compatibility.md) --------------------------
    #
    # This file argues whether the project is 1.0 and quotes both pass rates to do it. It said
    # `test/language` was at 93.1% for eight releases after it stopped being true, because
    # nothing checked it — README, the status table and the C ABI counts were all gated and
    # this one was not. A number that argues a decision is exactly the number that must not
    # drift, so it is read back here: the pattern is the bullet list in §Conformance.
    compatibility = ROOT / "docs" / "compatibility.md"
    if compatibility.is_file():
        text = read(compatibility)
        for label, path, column in (
            ("test/built-ins", "docs/test262-baseline.txt.gz", 0),
            ("test/language", "docs/test262-language-baseline.txt.gz", 1),
        ):
            baseline = ROOT / path
            if not baseline.is_file():
                continue
            lines = gzip.open(baseline, "rt").read().splitlines()
            passing = sum(1 for line in lines if line.startswith("PASS"))
            failing = sum(1 for line in lines if line.startswith("FAIL"))
            runnable = passing + failing
            published = re.search(
                rf"^- `{re.escape(label)}` — [^\n]*?\*\*(\d+(?:\.\d+)?)%\*\*", text, re.M
            )
            if published is None:
                continue
            # Compare at the precision the document publishes: the re-pin left 9 and 2
            # runnable failures, so a one-decimal "100.0%" would round a real failure away.
            # The decimals of the published number set how the measurement is rounded.
            digits = len(published.group(1).split(".")[1]) if "." in published.group(1) else 0
            percent = float(published.group(1))
            measured = round(100.0 * passing / runnable, digits) if runnable else 100.0
            check(
                f"compatibility {label} 通过率",
                f"{percent:.{digits}f}",
                f"{measured:.{digits}f}",
                where="docs/compatibility.md",
            )

    # -- the promised surface table, read back from the snapshot ------------
    #
    # compatibility.md publishes one row per 1.0 crate plus a total, and then says "whatever a
    # number here says, that file is the truth" about `api-surface.txt`. Nothing read it back,
    # so by v0.22.0 the table was three releases stale in both directions: `quickjs-pure` had
    # grown 1524 → 1590, and `quickjs-intl` — a published crate the promise covers — was not
    # in the table at all. Same failure as "1323", one indirection further out: the snapshot is
    # generated and gated, the prose summarising it was not.
    surface = ROOT / "docs" / "api-surface.txt"
    if compatibility.is_file() and surface.is_file():
        text = read(compatibility)
        per_crate: dict[str, tuple[int, int]] = {}
        promised_non_exhaustive = 0
        crate = section = None
        for line in read(surface).splitlines():
            header = re.match(
                r"# (quickjs-\S+) \(lib `[^`]+`\) — (\d+) promised, (\d+) internal", line
            )
            if header:
                crate = header.group(1)
                per_crate[crate] = (int(header.group(2)), int(header.group(3)))
                section = None
            elif line.startswith("## promised"):
                section = "promised"
            elif line.startswith("## internal"):
                section = "internal"
            elif "[non_exhaustive]" in line and section == "promised":
                promised_non_exhaustive += 1

        # The 1.0 crate table is the one whose cells are two bare numbers.
        rows = re.findall(
            r"^\s*\|\s*`(quickjs-[a-z]+)`\s*\|\s*(\d+)\s*\|\s*(\d+)\s*\|", text, re.M
        )
        for name, promised, internal in rows:
            if name not in per_crate:
                problems.append(
                    f"compatibility.md lists `{name}` with {promised} promised, but the "
                    "snapshot has no such crate"
                )
                continue
            check(f"compatibility {name} promised", int(promised), per_crate[name][0],
                  where="docs/compatibility.md")
            check(f"compatibility {name} internal", int(internal), per_crate[name][1],
                  where="docs/compatibility.md")

        # A crate the promise covers but the table omits is the "1323" failure again: six
        # crates summed, the seventh invisible. Only the table counts, not any mention of the
        # name elsewhere in the file.
        missing = sorted(set(per_crate) - {name for name, _, _ in rows})
        if missing:
            problems.append(
                f"the promised-surface table in docs/compatibility.md has no row for "
                f"{missing}, which the 1.0 promise covers"
            )

        total = re.search(
            r"\|\s*\*\*total\*\*\s*\|\s*\*\*(\d+)\*\*\s*\|\s*\*\*(\d+)\*\*\s*\|", text
        )
        if total:
            check("compatibility total promised", int(total.group(1)),
                  sum(p for p, _ in per_crate.values()), where="docs/compatibility.md")
            check("compatibility total internal", int(total.group(2)),
                  sum(i for _, i in per_crate.values()), where="docs/compatibility.md")

        written = re.search(r"([A-Za-z-]+) of the promised enums carry it", text)
        if written:
            words = {"thirty-eight": 38, "thirty-seven": 37, "thirty-two": 32}
            number = int(written.group(1)) if written.group(1).isdigit() else words.get(
                written.group(1).lower()
            )
            if number is not None:
                check("compatibility #[non_exhaustive] promised enums", number,
                      promised_non_exhaustive, where="docs/compatibility.md")

    # -- the C ABI surface (M15) -------------------------------------------
    #
    # README publishes "参考实现的 211 个导出符号全部导出" and "30 个是在位但拒绝". Both used to
    # be uncountable claims: the first was written by hand and drifted from 56, the second
    # would need someone to read a test file. The sources of truth are the sources themselves
    # — every `#[unsafe(no_mangle)] extern "C" fn JS_*` is one exported symbol — and the
    # verdict table in `tests/symbols.rs`, which is what the 30 is counted from.
    capi = ROOT / "crates" / "quickjs-capi" / "src"
    exported = set()
    for path in sorted(capi.glob("*.rs")):
        for match in re.finditer(r'pub (?:unsafe )?extern "C" fn (\w+)', read(path)):
            exported.add(match.group(1))
    # The reference's 211 are the `JS_*` names plus its two `__JS_FreeValue*`; our extra
    # `JS_IsException` is the header's `static inline`, which the reference does not export.
    ours = {name for name in exported if name.startswith(("JS_", "__JS_"))}
    ours.discard("JS_IsException")

    symbols_file = read(ROOT / "crates" / "quickjs-capi" / "tests" / "symbols.rs")
    table = symbols_file.split("pub const SYMBOLS", 1)[1].split("\n];", 1)[0]
    # rustfmt splits a long entry over three lines, so the pair is matched with `\s*`
    # between the two literals rather than only on one line.
    entries = re.findall(r'\(\s*"([^"]+)",\s*"([^"]*)",?\s*\)', table)
    documented = {name for name, _ in entries}
    declined = {name for name, verdict in entries if verdict.startswith("no ")}
    partial = {name for name, verdict in entries if verdict.startswith("partly")}

    readme = read(README)
    match = re.search(r"参考实现的 (\d+) 个 `JS_\*` 导出符号全部导出", readme)
    if match:
        # Every symbol of the reference's set has to be both exported and documented, which is
        # what "211 ... 全部导出" means. The count itself is the reference's, so it is checked
        # against our own sources: one `#[unsafe(no_mangle)] extern "C" fn JS_*` is one symbol.
        check("C ABI 导出符号数（无 JS_IsException）", match.group(1), f"{len(ours):d}")
    match = re.search(r"共 (\d+) 个", readme)
    if match:
        check("C ABI 导出符号总数", match.group(1), f"{len(exported):d}")
    match = re.search(r"的 (\d+) 行表里", readme)
    if match:
        check("C ABI 逐符号表条目数", match.group(1), f"{len(entries):d}")
    match = re.search(r"其中 (\d+) 个“在位但拒绝”", readme)
    if match:
        check("C ABI 在位但拒绝的符号数", match.group(1), f"{len(declined):d}")
    match = re.search(r"(\d+) 个“部分实现”", readme)
    if match:
        check("C ABI 部分实现的符号数", match.group(1), f"{len(partial):d}")

    # The table and the exports have to be the same set, in both directions: a symbol nobody
    # wrote a row for is a symbol whose bits nobody checked, and a row whose symbol is gone is
    # a claim about code that no longer exists.
    undocumented = sorted(exported - documented)
    if undocumented:
        problems.append(
            f"C ABI: {len(undocumented)} exported symbol(s) with no row in "
            f"tests/symbols.rs: {undocumented[:5]}"
        )
    phantom = sorted(documented - exported)
    if phantom:
        problems.append(
            f"C ABI: tests/symbols.rs names {len(phantom)} symbol(s) this crate does not "
            f"export: {phantom[:5]}"
        )

    # -- the performance range, against the table `bench.sh --assert` reads -----
    #
    # README publishes "0.06x-0.33x" and `docs/m12-plan.md` holds the per-case table those
    # two numbers come from — the same table NFR-2 3 reads as its baseline. Two documents,
    # one set of numbers, checked here so neither can drift on its own.
    plan = read(ROOT / "docs" / "m12-plan.md")
    # Only the table after the `nfr2-baseline` marker: the file keeps every earlier step's
    # table as history, and the earliest one holds the *original* numbers (0.04x).
    # The **last** marker wins, which is what `bench.sh --assert` does too: the file keeps one
    # table per machine (`A`, `B`, `C` …), and each new machine appends its own marker and
    # table. Splitting on the first marker instead would mix three machines into one range and
    # publish a "0.04×–0.58×" that no single machine ever measured.
    baseline = plan.rsplit("<!-- nfr2-baseline -->", 1)
    if len(baseline) == 2:
        # Stop at the next baseline marker: the document now carries one table per machine
        # (`<!-- nfr2-baseline Linux-x86_64 -->` and friends), and the block this page quotes
        # is only the untagged one. Without the cut, `rsplit`'s tail would contain a *second*
        # machine's numbers and the published range would be a mix of two machines — which is
        # exactly what the comment above says must not happen.
        baseline[1] = baseline[1].split("<!-- nfr2-baseline", 1)[0]
        ratios = [
            float(m.group(1))
            for m in re.finditer(
                r"^\|\s*[a-z][a-z-]*:[a-z-]+\s*\|.*?\*\*([0-9]\.[0-9][0-9])\*\*\s*\|\s*$",
                baseline[1], re.MULTILINE)
        ]
    else:
        ratios = []
    match = re.search(r"性能：14 个用例 \*\*([0-9]\.[0-9][0-9])×–([0-9]\.[0-9][0-9])×", read(README))
    if ratios and match:
        check("性能范围 下界", match.group(1), f"{min(ratios):.2f}")
        check("性能范围 上界", match.group(2), f"{max(ratios):.2f}")

    print()
    if problems:
        print(f"{len(problems)} of {checked} claims are wrong:")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print(f"all {checked} published numbers match what the suites measure")
    return 0


if __name__ == "__main__":
    sys.exit(main())
