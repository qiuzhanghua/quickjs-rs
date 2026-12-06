#!/usr/bin/env python3
r"""Generate `crates/quickjs-parse/src/unicode_id_tables.rs`.

An identifier is `IdentifierStart`/`IdentifierPart`, which §12.1 defines with the Unicode
`ID_Start` / `ID_Continue` properties — plus `$`, `_`, and (for `IdentifierPart`) ZWNJ and
ZWJ. Until this table existed the lexer used a hand-written approximation
(`unicode_id.rs`): `char::is_alphabetic()` plus a dozen `Other_ID_*` code points. That
covers every identifier a program realistically contains and is wrong at the edges, which
is exactly what `test/language/identifiers/part-unicode-*.js` measures — 60 cases, one per
Unicode version, each listing the whole of that version's `ID_Continue`.

Data source: the Unicode Character Database, read straight from
`DerivedCoreProperties.txt`. It is deliberately **not** the test262 expected-value files —
deriving the table from the tests would make it agree by construction and prove nothing.

`DerivedCoreProperties.txt` is append-only in practice for these two properties (UAX #31
makes identifier status stable once assigned), so the newest table accepts every code point
an older version's test file lists. A code point *removed* from `ID_Continue` would make the
older test fail, and that is the signal to regenerate with a matching version rather than to
hand-patch this file.

Usage:
    scripts/gen-unicode-id-tables.py /path/to/ucd \
        > crates/quickjs-parse/src/unicode_id_tables.rs

where `<ucd-dir>` holds `DerivedCoreProperties.txt` (from
`https://www.unicode.org/Public/UCD/latest/ucd/`).
"""

import os
import sys

MAX_CP = 0x110000


def read_property(path, wanted):
    """Ranges of one binary property, as sorted, merged `(start, end)` pairs."""
    ranges = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            fields = [f.strip() for f in line.split(";")]
            if len(fields) < 2 or fields[1] != wanted:
                continue
            code = fields[0]
            if ".." in code:
                start, end = code.split("..")
            else:
                start = end = code
            ranges.append((int(start, 16), int(end, 16)))
    ranges.sort()
    # `DerivedCoreProperties.txt` never overlaps within one property, but merging here
    # means the emitted table cannot depend on that staying true.
    merged = []
    for start, end in ranges:
        if merged and start <= merged[-1][1] + 1:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return merged


def version_of(path):
    with open(path, encoding="utf-8") as handle:
        first = handle.readline()
    marker = "DerivedCoreProperties-"
    if marker in first:
        return first.split(marker, 1)[1].split(".txt", 1)[0]
    return "unknown"


def emit(out, name, doc, ranges):
    out.append(f"/// {doc}")
    out.append(f"pub static {name}: &[(u32, u32)] = &[")
    for start, end in ranges:
        out.append(f"    (0x{start:x}, 0x{end:x}),")
    out.append("];")
    out.append("")


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: gen-unicode-id-tables.py <ucd-dir>")
    path = os.path.join(sys.argv[1], "DerivedCoreProperties.txt")
    if not os.path.exists(path):
        sys.exit(f"missing {path}")

    start = read_property(path, "ID_Start")
    cont = read_property(path, "ID_Continue")
    version = version_of(path)

    out = []
    out.append("//! `ID_Start` / `ID_Continue`, generated from the UCD.")
    out.append("//!")
    out.append("//! Produced by `scripts/gen-unicode-id-tables.py`; do not edit by hand.")
    out.append(f"//! Source: `DerivedCoreProperties-{version}.txt`.")
    out.append("//!")
    out.append("//! The generator reads the Unicode Character Database itself, not any test")
    out.append("//! expectation, so agreement with test262 is evidence rather than a tautology.")
    out.append("")
    emit(
        out,
        "ID_START",
        "Binary property `ID_Start`: the code points a `IdentifierStartChar` may be.",
        start,
    )
    emit(
        out,
        "ID_CONTINUE",
        "Binary property `ID_Continue`: the code points an `IdentifierPartChar` may be.",
        cont,
    )

    sys.stdout.write("\n".join(out))


if __name__ == "__main__":
    main()
