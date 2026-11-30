#!/usr/bin/env python3
r"""Generate `crates/quickjs-pure/src/normalize_tables.rs` from the UCD.

`String.prototype.normalize` implements the four Unicode Normalization Forms (§22.1.3.13
says "as described in Unicode Standard Annex #15"), so the engine needs four pieces of
data, all of them straight out of the Unicode Character Database:

* **Decomposition mappings** — `UnicodeData.txt` field 5, `NFKD`-style `<compat>` tagged
  mappings included. Stored *single-step*, exactly as the file spells them: expanding a
  chain to its closure is the algorithm's job, and a closure baked into the table would be
  a derived artifact that could drift from the data it came from.
* **Canonical Combining Classes** — `UnicodeData.txt` field 3. Only non-zero classes are
  listed, because class 0 is the starter and the overwhelming majority.
* **Primary composites** — *derived*, not read: a canonical decomposition of exactly two
  code points whose composite is not in `Full_Composition_Exclusion`. That derivation is
  two lines of set difference, and UAX #15 states it as the definition, so it is the one
  place this script computes rather than transcribes.
* **Hangul** is *not* here at all: the syllables compose and decompose arithmetically, so a
  table would be 11172 entries of arithmetic.

`CompositionExclusions.txt` is not read. `DerivedNormalizationProps.txt`'s
`Full_Composition_Exclusion` is the same set plus the script-specific and singleton
exclusions UAX #15 requires, so it is strictly the better source.

Data source: the UCD itself, not any test's expected values — deriving the tables from
`NormalizationTest.txt` would make conformance agree by construction and prove nothing.

Usage:
    scripts/gen-normalize-tables.py /path/to/ucd
"""

import os
import sys

UCD = ""

# Hangul, for the assertion below only: `SBase <= S < SBase + SCount` is the range the
# algorithm handles arithmetically instead of through a table.
SBASE, SCOUNT = 0xAC00, 11172
ASCII_LIMIT = 0x80


def read_lines(path):
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            yield line


def parse_range(field):
    """`0041..005A` or `0041` -> (lo, hi)."""
    if ".." in field:
        lo, hi = field.split("..")
        return int(lo, 16), int(hi, 16)
    value = int(field, 16)
    return value, value


def read_unicode_data(root):
    """Combining classes and both kinds of decomposition mapping.

    One pass, because all three come from the same file and a line that has a
    decomposition always has a combining class.
    """
    combining_class = {}
    canonical = {}
    compatibility = {}
    with open(os.path.join(root, "UnicodeData.txt"), encoding="utf-8") as handle:
        for line in handle:
            fields = line.split(";")
            if len(fields) < 6:
                continue
            code = int(fields[0], 16)
            # Field 3 is `Canonical_Combining_Class`, decimal, empty for 0.
            if fields[3].strip():
                value = int(fields[3])
                if value:
                    combining_class[code] = value
            # Field 5 is the decomposition, with an optional `<tag>` marking the
            # compatibility mappings (`<font>`, `<super>`, `<circle>` …). The tag is the
            # whole difference between NFD and NFKD.
            mapping = fields[5].strip()
            if not mapping:
                continue
            if mapping.startswith("<"):
                _, _, rest = mapping.partition(">")
                compatibility[code] = [int(part, 16) for part in rest.split()]
            else:
                canonical[code] = [int(part, 16) for part in mapping.split()]
    return combining_class, canonical, compatibility


def read_composition_exclusions(root):
    """`Full_Composition_Exclusion`, the set a primary composite must not be in."""
    excluded = set()
    path = os.path.join(root, "DerivedNormalizationProps.txt")
    for line in read_lines(path):
        fields = [field.strip() for field in line.split(";")]
        if len(fields) < 2 or fields[1] != "Full_Composition_Exclusion":
            continue
        lo, hi = parse_range(fields[0])
        excluded.update(range(lo, hi + 1))
    return excluded


def to_ranges(mapping):
    """`{code: value}` -> `[(lo, hi, value)]`, merging runs that share a value."""
    ranges = []
    for code in sorted(mapping):
        value = mapping[code]
        if ranges and ranges[-1][1] == code - 1 and ranges[-1][2] == value:
            ranges[-1] = (ranges[-1][0], code, value)
        else:
            ranges.append((code, code, value))
    return ranges


def check_ascii_is_invariant(canonical, compatibility, combining_class, composites):
    """ASCII must be in all four normal forms, because `normalize` relies on it.

    The engine's fast path returns an all-ASCII string unchanged. That is only sound while
    no ASCII code point decomposes or carries a combining class, and while no *pair of ASCII
    code points* composes — an ASCII string can never contain a non-ASCII member, so a pair
    like `(U+0041, U+0300)` is harmless here even though it is a primary composite.

    Asserting it at generation time means a future Unicode version that changed it would
    fail loudly rather than make `"A".normalize()` quietly wrong.
    """
    problems = []
    for table, label in (
        (canonical, "canonical decomposition"),
        (compatibility, "compatibility decomposition"),
        (combining_class, "combining class"),
    ):
        for code in table:
            if code < ASCII_LIMIT:
                problems.append(f"0x{code:04X} has a {label}")
    for first, second, _ in composites:
        if first < ASCII_LIMIT and second < ASCII_LIMIT:
            problems.append(f"0x{first:04X} 0x{second:04X} is a primary composite")
    if problems:
        shown = "\n  ".join(problems[:5])
        sys.exit(
            f"ASCII is not normalization-invariant ({len(problems)} cases):\n  {shown}"
        )


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: gen-normalize-tables.py <ucd-dir>")
    root = sys.argv[1]
    combining_class, canonical, compatibility = read_unicode_data(root)
    excluded = read_composition_exclusions(root)

    # A primary composite is a two-code-point canonical decomposition that is not excluded.
    # Every other canonical decomposition is a singleton or excluded, and UAX #15's
    # composition step only ever joins *pairs*.
    composites = [
        (mapping[0], mapping[1], code)
        for code, mapping in canonical.items()
        if len(mapping) == 2 and code not in excluded
    ]
    check_ascii_is_invariant(canonical, compatibility, combining_class, composites)

    out = []
    write = out.append
    write("//! Unicode normalization tables, generated from the UCD.")
    write("//!")
    write("//! Produced by `scripts/gen-normalize-tables.py`; do not edit by hand.")
    write("//!")
    write("//! The generator reads the Unicode Character Database itself, not")
    write("//! `NormalizationTest.txt`, so agreement with that suite is evidence rather than a")
    write("//! tautology.")
    write("")
    write("// The tables are named after the UCD's own concepts, not after Rust conventions.")
    write("#![allow(missing_docs)]")
    write("")

    write("/// Canonical decompositions, one code point to the sequence it decomposes to.")
    write("///")
    write("/// Single-step, exactly as `UnicodeData.txt` spells them: a chain such as")
    write("/// `U+1E0B -> U+0064 U+0307` is stored once, and expanding it to its closure is the")
    write("/// algorithm's job. Baking the closure in would be a derived artifact that no longer")
    write("/// matches the data it came from.")
    write("pub static CANONICAL_DECOMPOSITION: &[(u32, &[u32])] = &[")
    for code in sorted(canonical):
        members = ", ".join(f"0x{member:x}" for member in canonical[code])
        write(f"    (0x{code:x}, &[{members}]),")
    write("];")
    write("")

    write("/// Compatibility decompositions — the `<font>`, `<super>`, `<circle>` … mappings.")
    write("///")
    write("/// Kept apart from the canonical ones because that is the only difference between")
    write("/// `NFKD` and `NFD`: a compatibility mapping applies to the `K` forms and to nothing")
    write("/// else. No code point has both kinds.")
    write("pub static COMPATIBILITY_DECOMPOSITION: &[(u32, &[u32])] = &[")
    for code in sorted(compatibility):
        members = ", ".join(f"0x{member:x}" for member in compatibility[code])
        write(f"    (0x{code:x}, &[{members}]),")
    write("];")
    write("")

    write("/// Canonical combining classes, as inclusive ranges of `(lo, hi, class)`.")
    write("///")
    write("/// Class 0 — the starter — is omitted, which is what makes this a few hundred ranges")
    write("/// instead of an entry per assigned code point. A code point that is absent is class")
    write("/// 0. The class orders the marks that follow a base character; it is what")
    write("/// `CanonicalOrdering` sorts by and what decides whether a mark is blocked from")
    write("/// composing with the starter before it.")
    write("pub static COMBINING_CLASS: &[(u32, u32, u8)] = &[")
    for lo, hi, value in to_ranges(combining_class):
        write(f"    (0x{lo:x}, 0x{hi:x}, {value}),")
    write("];")
    write("")

    write("/// Primary composites, keyed by `(first << 21) | second`.")
    write("///")
    write("/// Sorted by that key, so composition is a binary search rather than a hash. A pair")
    write("/// that is not here does not compose, which includes the singletons, the")
    write("/// script-specific exclusions and the non-starter decompositions — those are exactly")
    write("/// what `Full_Composition_Exclusion` removes.")
    write("pub static COMPOSITION: &[(u64, u32)] = &[")
    for first, second, composite in sorted(composites):
        key = (first << 21) | second
        write(f"    (0x{key:x}, 0x{composite:x}),")
    write("];")
    write("")
    write("/// The first Hangul syllable, `HANGUL_SBASE` in the UCD's own arithmetic.")
    write(f"pub const HANGUL_SBASE: u32 = 0x{SBASE:x};")
    write("/// How many Hangul syllables there are: `LCount * VCount * TCount`.")
    write(f"pub const HANGUL_SCOUNT: u32 = {SCOUNT};")
    write("")

    sys.stdout.write("\n".join(out))
    sys.stderr.write(
        f"canonical={len(canonical)} compatibility={len(compatibility)} "
        f"ccc_ranges={len(to_ranges(combining_class))} composites={len(composites)}\n"
    )


if __name__ == "__main__":
    main()
