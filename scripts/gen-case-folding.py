#!/usr/bin/env python3
r"""Generate `crates/quickjs-regexp/src/casefolding_tables.rs` from the UCD.

`Canonicalize` (§22.2.2.9) is one sentence: *"If the file `CaseFolding.txt` of the Unicode
Character Database provides a simple or common case folding mapping for **ch**, return the
result of applying that mapping."* So the engine needs exactly the `C` and `S` statuses:

* `C` — common: one code point maps to one code point, and the mapping is used by both the
  simple and the full algorithm.
* `S` — simple: this code point **also** has a full mapping (to more than one code point,
  e.g. `ß` → `ss`), and the simple form is the one listed with `S`.

`F` (full, possibly multi-character) is deliberately **not** read. Applying it would make
`/ß/iu` match `"ss"`, which the spec's `Canonicalize` does not do — it maps one code point to
one code point, or leaves it alone. `T` is the Turkish locale variant and is not what a
locale-independent engine wants.

Data source: the UCD, not test262's expectations. Deriving this table from the tests would
make them agree by construction and prove nothing.

Usage:
    scripts/gen-case-folding.py /path/to/ucd > crates/quickjs-regexp/src/casefolding_tables.rs
"""

import sys
import os

WANTED = {"C", "S"}


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: gen-case-folding.py <ucd-dir>")
    path = os.path.join(sys.argv[1], "CaseFolding.txt")
    mappings = {}
    version = "unknown"
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            if "CaseFolding-" in line and version == "unknown":
                version = line.split("CaseFolding-", 1)[1].split(".txt", 1)[0].strip()
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            fields = [field.strip() for field in line.split(";")]
            if len(fields) < 3:
                continue
            code, status, mapping = fields[0], fields[1], fields[2]
            if status not in WANTED:
                continue
            source = int(code, 16)
            # A `C`/`S` mapping is always exactly one code point; anything else would be a
            # full mapping misfiled, and silently taking its first code point would invent a
            # folding the file does not spell.
            targets = [int(part, 16) for part in mapping.split()]
            assert len(targets) == 1, f"{code} {status} {mapping}"
            mappings[source] = targets[0]

    out = sys.stdout
    out.write(
        "//! Simple case folding, for `Canonicalize` under `u`/`v` with `i`.\n"
        "//!\n"
        "//! Produced by `scripts/gen-case-folding.py` from Unicode {v}'s `CaseFolding.txt`;\n"
        "//! do not edit by hand. Only the `C` and `S` statuses are here — see that script\n"
        "//! for why the `F` and `T` ones are not.\n".format(v=version)
    )
    out.write("\n/// `(code point, simple case folding)` pairs, sorted by code point.\n")
    out.write("pub static SIMPLE: &[(u32, u32)] = &[\n")
    for source in sorted(mappings):
        out.write(f"    (0x{source:04x}, 0x{mappings[source]:04x}),\n")
    out.write("];\n")


if __name__ == "__main__":
    main()
