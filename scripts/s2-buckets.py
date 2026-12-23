#!/usr/bin/env python3
"""Turn the S2 perf self reports into the shared cost-bucket table.

Inputs are produced by perf report (one file per case) and perf annotate
(one sorted source-line summary per case).  The line-number map below is for
the v0.29.18/v0.29.19 interpreter; S2 does not change engine code.  Inline
samples from that symbol are moved out of the dispatch bucket only when their
line is mapped.  Unmapped inline and unresolved samples stay where they are.

Usage:
  ./scripts/s2-buckets.py --profiles /tmp/s2-perf > docs/s2-buckets.tsv
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

CASES = [
    "dispatch:arith",
    "property:monomorphic",
    "property:polymorphic",
    "property:method-call",
    "global:read",
    "global:write",
    "array:indexed",
    "array:push",
    "array:map",
    "call:recursion",
    "call:loop",
]
BUCKETS = [
    "dispatch", "slots", "property", "array", "global",
    "frames", "gc_alloc", "startup", "unknown", "other",
]

# Source lines in <Interp>::execute_bytecode that map to a non-dispatch
# bucket.  Everything else in that symbol remains in dispatch.
LINE_BUCKETS = {
    "12795": "slots",                  # GetLoc
    "12660": "slots",                  # PostIncLoc
    "622": "slots", "632": "slots",    # plain_loc / plain_loc_mut
    "12805": "slots",                  # PutLoc
    "12878": "property", "12879": "property",  # fast field load
    "12893": "property",               # property write over stack top
    "12872": "global",                 # fast_get_plain_global
    "13104": "global",                 # global cache data_property_at
    "13095": "global", "6350": "global", "6756": "global",
    "12833": "array",                 # GetArrayEl -> fast_array_get
    "13155": "array",                 # fast_array_get end / array_get
}


def bucket(name: str, case: str) -> str:
    n = name
    if "execute_bytecode" in n:
        return "dispatch"
    if any(x in n for x in [
        "predecode", "parse_", "Parser", "Lexer", "Compiler", "install",
        "assemble", "FnState", "resolve", "check_match", "do_lookup_x",
        "_dl_", "_start", "drop_glue::<js_parse::ast::ExprKind>",
    ]):
        return "startup"
    if any(x in n for x in [
        "execute_instruction", "Interp>::push", "Interp>::pop",
        "Interp>::peek", "Interp>::pop_n", "arithmetic",
        "Vec<quickjs::value::Value>>::truncate", "to_boolean",
    ]):
        return "dispatch"
    if any(x in n for x in [
        "get_loc", "put_loc", "get_arg", "cell_value",
        "visible_local_vars", "eval_created_local",
    ]):
        return "slots"
    if any(x in n for x in ["memcmp", "strcmp"]):
        return "global" if case in ("global:read", "global:write") else "property"
    if any(x in n for x in [
        "fast_field_get", "cached_data_property", "cached_hit",
        "write_data_at", "data_property_at", "write_value_key",
        "write_field_key", "define_key", "own_property_key",
        "own_property", "JsObject>::define",
        "create_data_property_or_throw", "JsObject>::chain",
        "typed_array_geometry",
    ]):
        if case in ("global:read", "global:write") and (
            "data_property_at" in n or "write_data_at" in n
        ):
            return "global"
        return "property"
    if any(x in n for x in [
        "builtins::array", "array_get", "array_set", "receiver_element",
        "receiver_has", "prototype_chain_has_indexed_property", "length_of",
        "is_array", "array_species_create", "array_index",
    ]):
        return "array"
    if any(x in n for x in [
        "get_property_key_for", "read_property", "own_property_including_array",
        "lookup_key",
    ]):
        return "property"
    if "call_value::{closure#0}" in n:
        return "frames"
    if any(x in n for x in [
        "put_global", "fast_get_plain_global", "get_global", "global_binding",
        "scopes_are_plain",
    ]):
        return "global"
    if any(x in n for x in [
        "push_frame", "pop_frame", "call_value", "call_or_push", "frame_this",
        "extend_with", "memmove", "resize",
        "drop_glue::<quickjs::interp::Frame>", "push_mut", "spec_clone_from",
        "spec_extend",
    ]):
        return "frames"
    if any(x in n for x in [
        "dec_strong", "Value as core::clone::Clone", "malloc", "_int_malloc",
        "_int_free", "cfree", "realloc", "finish_grow", "__rust_alloc",
        "no_alloc_shim", "__rdl_alloc", "__rust_dealloc", "Heap>::register",
        "Gc<", "closure",
        "drop_glue::<core::option::Option<quickjs::value::Value>>",
        "drop_glue::<quickjs::value::Value>",
        "drop_glue::<quickjs::object::ObjectKind>",
        "Rc<alloc::vec::Vec<u8>>>::drop_slow", "object_from",
        "String as core::clone::Clone", "try_allocate_in", "unlink_chunk",
        "Wtf8>::new", "RawVec",
        "Vec<js_compile::bytecode::Atom> as core::clone::Clone",
        "Vec<js_compile::bytecode::ClosureVar> as core::clone::Clone",
        "Vec<js_compile::bytecode::Constant> as core::clone::Clone",
        "Vec<js_compile::bytecode::VarDef> as core::clone::Clone",
        "Constant as core::clone::Clone", "CompiledCode>::new",
        "PropertyKey> as alloc::vec::spec_from_iter_nested",
        "Property as core::clone::Clone", "Heap>::deregister",
        "__brk", "alloc_perturb", "__rdl_dealloc",
        "drop_glue::<alloc::vec::Vec<quickjs::value::Value>>",
        "Gc<quickjs::object::JsString>>::new",
        "Gc<quickjs::object::JsObject>>::new", "payload_impl",
    ]):
        return "gc_alloc"
    if n.startswith("0x"):
        # In array:map the kernel addresses are children of malloc/free.
        return "gc_alloc" if case == "array:map" else "unknown"
    if any(x in n for x in ["__expm1", "__GI___tunables_init"]):
        return "startup"
    return "other"


def parse_full(path: Path) -> list[tuple[float, str]]:
    rows = []
    for line in path.read_text(errors="replace").splitlines():
        m = re.match(r"^\s{1,8}([\d.]+)%\s+\S+\s+\S+\s+\[[.k]\]\s+(.+?)\s*$", line)
        if m:
            rows.append((float(m.group(1)), m.group(2)))
    return rows


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--profiles", type=Path, default=Path("/tmp/s2-perf"))
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not (args.profiles / "full").is_dir():
        sys.exit(f"missing {args.profiles / 'full'}")
    if not (args.profiles / "lines-summary").is_dir():
        sys.exit(f"missing {args.profiles / 'lines-summary'}")

    rows = []
    for case in CASES:
        stem = case.replace(":", "_")
        full = parse_full(args.profiles / "full" / f"{stem}.txt")
        exec_share = next((p for p, n in full if "execute_bytecode" in n), None)
        if exec_share is None:
            sys.exit(f"{case}: no execute_bytecode row")
        totals: dict[str, float] = {}
        for pct, name in full:
            b = bucket(name, case)
            totals[b] = totals.get(b, 0) + pct

        # The annotate percentages are shares of execute_bytecode, not of the
        # program.  Move only mapped line samples out of dispatch.
        inline: dict[str, float] = {}
        for line in (args.profiles / "lines-summary" / f"{stem}.txt").read_text().splitlines()[:45]:
            fields = line.split()
            if len(fields) == 2 and fields[0].replace(".", "", 1).isdigit():
                source = fields[1]
                if source.startswith("interp.rs:"):
                    target = LINE_BUCKETS.get(source.split(":")[1])
                    if target:
                        inline[target] = inline.get(target, 0) + float(fields[0]) * exec_share / 100
        for b, v in inline.items():
            if b != "dispatch":
                totals["dispatch"] -= v
                totals[b] = totals.get(b, 0) + v

        rows.append((case, [totals.get(b, 0.0) for b in BUCKETS]))

    out = ["case\t" + "\t".join(BUCKETS)]
    out += [case + "\t" + "\t".join(f"{v:.2f}" for v in vals) for case, vals in rows]
    text = "\n".join(out) + "\n"
    if args.output:
        args.output.write_text(text)
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
