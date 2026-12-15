#!/usr/bin/env python3
"""Generate `crates/quickjs-intl/src/intl/plural_data.rs`.

The CLDR plural rules, in the shape this engine needs them: one rule set per
locale group, and the plural *range* table per range group.

Why the data is generated rather than taken from ICU4X
-------------------------------------------------------
ICU4X bakes CLDR's plural rules, but two of the things ECMA-402 needs it cannot
express:

* **`e` is signed.**  CLDR's `fr` rule reads `e != 0..5`, and `e` is the exponent
   the value was scaled by — negative when the value is below one.  ICU4X's
   `RawPluralOperands` has an unsigned `c`, so `5E-1` cannot be represented.
* **The categories are tried in alphabetical order.**  `fr`'s `one` (`i = 0..1`)
   and `many` (`e != 0..5`) both match `5E-1`, and the answer is `"many"` — which
   is the alphabetical order, not the UTS 35 order (`one` before `many`).

So the rules are evaluated by this engine's own interpreter
(`quickjs_intl::intl::plural`), and the rules themselves come from CLDR.

Inputs (from the CLDR release-49 tree):
  * common/supplemental/plurals.xml
  * common/supplemental/ordinals.xml
  * common/supplemental/pluralRanges.xml
"""
import re
import sys
import xml.etree.ElementTree as ET

# The categories, in UTS 35's order — the order `pluralCategories` is reported in.
CATEGORY_ORDER = ["zero", "one", "two", "few", "many", "other"]


def canonical(locale: str) -> str:
    return locale.replace("_", "-")


def read_rules(path: str, kind: str):
    """Yield `(locale, [(category, condition)])` for one rule type."""
    root = ET.parse(path).getroot()
    out = []
    for plural in root.iter("plurals"):
        if plural.get("type") != kind:
            continue
        for rules in plural.findall("pluralRules"):
            entries = []
            for rule in rules.findall("pluralRule"):
                text = (rule.text or "").strip()
                # The condition is everything before the `@integer`/`@decimal`
                # samples; the samples are documentation, not part of the rule.
                condition = re.split(r"@integer|@decimal", text)[0].strip()
                condition = re.sub(r"\s+", " ", condition)
                entries.append((rule.get("count"), condition))
            for locale in rules.get("locales").split():
                out.append((canonical(locale), entries))
    return out


def rust_string(text: str) -> str:
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def group_by_rules(entries):
    """Group the locales that share a rule set."""
    groups = {}
    for locale, rules in entries:
        key = tuple(rules)
        groups.setdefault(key, []).append(locale)
    return groups


def emit_rules(groups, prefix: str) -> list[str]:
    """Emit the rule sets and the locale lists that serve them."""
    lines = []
    index = 0
    for rules, locales in sorted(groups.items(), key=lambda kv: -len(kv[1])):
        name = f"{prefix}_{index}"
        index += 1
        body = ", ".join(
            f'("{cat}", Some({rust_string(cond)}))' if cond else f'("{cat}", None)'
            for cat, cond in rules
            if cat != "other"
        )
        lines.append(
            f"/// `{prefix}` rule set {index}: " + ", ".join(sorted(locales))
        )
        lines.append(f"const {name}: &[(&str, Option<&str>)] = &[{body}];")
        lines.append(
            f"const {name}_LOCALES: &[&str] = &["
            + ", ".join(rust_string(l) for l in sorted(locales))
            + "];"
        )
        lines.append("")
    return lines, index


def main() -> None:
    plurals_path, ordinals_path, ranges_path, out_path = sys.argv[1:5]

    cardinal = group_by_rules(read_rules(plurals_path, "cardinal"))
    ordinal = group_by_rules(read_rules(ordinals_path, "ordinal"))

    cardinal_lines, cardinal_count = emit_rules(cardinal, "CARDINAL")
    ordinal_lines, ordinal_count = emit_rules(ordinal, "ORDINAL")

    # Plural ranges, keyed by CLDR's locale group.
    root = ET.parse(ranges_path).getroot()
    range_lines = []
    range_index = 0
    for group in root.iter("pluralRanges"):
        locales = [canonical(l) for l in group.get("locales").split()]
        entries = []
        for entry in group.findall("pluralRange"):
            entries.append((entry.get("start"), entry.get("end"), entry.get("result")))
        name = f"RANGES_{range_index}"
        range_index += 1
        range_lines.append(
            f"/// Plural ranges for "
            + ", ".join(sorted(locales))
            + " (CLDR group: "
            + group.get("locales")
            + ")."
        )
        body = ", ".join(f'("{s}", "{e}", "{r}")' for s, e, r in entries)
        range_lines.append(f"const {name}: &[(&str, &str, &str)] = &[{body}];")
        range_lines.append(
            f"const {name}_LOCALES: &[&str] = &["
            + ", ".join(rust_string(l) for l in sorted(locales))
            + "];"
        )
        range_lines.append("")

    with open(out_path, "w") as handle:
        handle.write(
            """// The CLDR plural rules.
//
// Generated by `crates/quickjs-intl/tools/gen_plural_data.py`; do not edit by
// hand.  The rule *syntax* is CLDR's own ("`i = 1 and v = 0`"), evaluated by
// [`super::plural::eval_rule`]; the samples CLDR attaches to each rule are
// documentation and are not carried over.
//
// The categories are tried in **alphabetical** order, which is what ICU4C's
// rule chain does: `fr`'s `one` (`i = 0..1`) and `many` (`e != 0..5`) both
// match `5E-1`, and the answer is `"many"`.

"""
        )
        handle.write("\n".join(cardinal_lines))
        handle.write("\n".join(ordinal_lines))
        handle.write("\n".join(range_lines))
        handle.write(
            """
/// The cardinal rule sets, with the locales each serves.
pub(crate) static CARDINAL_RULES: &[(&[(&str, Option<&str>)], &[&str])] = &[
"""
        )
        for index in range(cardinal_count):
            handle.write(f"    (CARDINAL_{index}, CARDINAL_{index}_LOCALES),\n")
        handle.write("];\n\n")
        handle.write(
            """/// The ordinal rule sets, with the locales each serves.
pub(crate) static ORDINAL_RULES: &[(&[(&str, Option<&str>)], &[&str])] = &[
"""
        )
        for index in range(ordinal_count):
            handle.write(f"    (ORDINAL_{index}, ORDINAL_{index}_LOCALES),\n")
        handle.write("];\n\n")
        handle.write(
            """/// The plural *range* tables, with the locales each serves.
pub(crate) static RANGE_TABLES: &[(&[(&str, &str, &str)], &[&str])] = &[
"""
        )
        for index in range(range_index):
            handle.write(f"    (RANGES_{index}, RANGES_{index}_LOCALES),\n")
        handle.write("];\n")


if __name__ == "__main__":
    main()
