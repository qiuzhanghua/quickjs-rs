#!/usr/bin/env python3
"""The public-API surface gate: what each published crate actually promises.

Why this exists
---------------

`docs/compatibility.md` publishes counts of `pub` items, and those counts had drifted by an
entire crate. The file said "1323 `pub` items, 75 `pub` enums" across the six 1.0 crates, and
1323 is exactly the sum of the *other five*: `quickjs-pure` — the crate almost everyone
embeds — was missing entirely. The cause is a trap this script exists to avoid:

    `quickjs-pure` and `quickjs-capi` both declare `[lib] name = "quickjs"` (the C ABI needs
    `libquickjs.so`), so `cargo rustdoc` writes both to `target/doc/quickjs.json`, and the
    second run silently overwrites the first.

So: one export per **package**, keyed by package name, moved to its own file immediately. No
file name is ever used to identify a crate.

What "the surface" means here
-----------------------------

Grepping `pub struct` counts items no caller can name (a `pub` type in a private module that
is only re-exported under another path) and misses items callers can name (a `pub use`
alias). This walks the rustdoc item tree from the crate root and follows `use` re-exports, so
a line in the snapshot means **a caller can write this path**.

Two sections, because the project has two answers to "may I change this?":

    promised  renaming, removing or changing a signature is a breaking change.
    internal  `pub` only because the workspace splits the engine across crates. Reachable,
              used by the engine, not promised.

The split is derived, not maintained: an item is `internal` when it or any ancestor is
`#[doc(hidden)]`. That is why the marking pass and this snapshot cannot disagree — hiding a
module moves its whole subtree, and the diff says so in both sections at once.

Usage
-----

    scripts/api-surface.py            # rewrite docs/api-surface.txt
    scripts/api-surface.py --check    # exit 1 if the checked-in snapshot is stale

The `--check` half is the point. The 93.1% this repository used to publish drifted for eight
releases because nothing compared it to the code; a count in prose has no such protection.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUTPUT = os.path.join(ROOT, "docs", "api-surface.txt")

# The seven crates `docs/compatibility.md` calls 1.0, in dependency order.
#
# The four unpublished crates (`quickjs-cli`, `quickjs-host`, `quickjs-aot`,
# `quickjs-conformance`) are deliberately absent: they are free to change, and a gate that
# fails on a private tool's refactor is a gate someone turns off.
PACKAGES = [
    "quickjs-gc",
    "quickjs-regexp",
    "quickjs-parse",
    "quickjs-compile",
    "quickjs-pure",
    "quickjs-intl",
    "quickjs-capi",
]

# The rustdoc JSON format this script understands. A rustc upgrade that changes the shape is
# a loud failure rather than a silently smaller snapshot.
FORMAT_VERSION = 61


def export_package(package, workdir):
    """Run rustdoc for one package and return the path to a JSON file named after it."""
    env = dict(os.environ, RUSTC_BOOTSTRAP="1")
    doc = os.path.join(ROOT, "target", "doc")
    os.makedirs(doc, exist_ok=True)
    # Clear the previous crate's output, because two of these crates both write
    # `quickjs.json` (see the module docstring). This is the whole reason the script is
    # careful about file names.
    for stale in os.listdir(doc):
        if stale.endswith(".json"):
            os.remove(os.path.join(doc, stale))
    # `--all-features` because a feature-gated item is still a promise: `quickjs-intl`'s
    # entire public surface sits behind `intl` / `temporal` (both off by default), so a
    # default-features rustdoc would record 5 items and silently omit the rest. The two
    # features are additive and both pure Rust, so turning them all on cannot change what
    # the other crates promise.
    subprocess.run(
        [
            "cargo",
            "rustdoc",
            "-p",
            package,
            "--lib",
            "--all-features",
            "--",
            "-Zunstable-options",
            "--output-format",
            "json",
            # Hidden items have to be *in* the JSON to be classified. Without this flag
            # rustdoc omits them and the `internal` section would come out empty — which
            # would look like the split had already been made.
            "--document-hidden-items",
        ],
        cwd=ROOT,
        env=env,
        check=True,
        capture_output=True,
        text=True,
    )
    produced = [f for f in os.listdir(doc) if f.endswith(".json")]
    if len(produced) != 1:
        raise SystemExit(f"api-surface: {package}: expected one JSON output, got {produced}")
    dest = os.path.join(workdir, f"{package}.json")
    shutil.move(os.path.join(doc, produced[0]), dest)
    return dest


# ---------------------------------------------------------------------------
# Rendering types and signatures
# ---------------------------------------------------------------------------
#
# A snapshot does not need to be pretty; it needs to change when the API changes and stay
# stable when it does not. Every branch below returns a canonical string, and the fallbacks
# include the JSON key names so an unknown shape still changes when the shape does.


def render_ty(ty):
    if ty is None:
        return "()"
    if isinstance(ty, str):
        return ty
    if not isinstance(ty, dict):
        return str(ty)
    for key in ("resolved_path", "borrowed_ref", "raw_pointer", "tuple", "slice", "array",
                "impl_trait", "dyn_trait", "function_pointer", "qualified_path", "pat",
                "generic", "primitive", "infer", "trait"):
        if key in ty:
            break
    else:
        return "{" + ",".join(sorted(ty)) + "}"

    if key == "resolved_path":
        p = ty["resolved_path"]
        out = p["path"]
        args = p.get("args") or {}
        inner = [render_arg(a) for a in args.get("angle_bracketed", {}).get("args", [])]
        inner = [a for a in inner if a]
        if inner:
            out += "<" + ", ".join(inner) + ">"
        return out
    if key == "borrowed_ref":
        r = ty["borrowed_ref"]
        return f"&{'mut ' if r['is_mutable'] else ''}{render_ty(r['type'])}"
    if key == "raw_pointer":
        r = ty["raw_pointer"]
        return f"*{'mut' if r['is_mutable'] else 'const'} {render_ty(r['type'])}"
    if key == "tuple":
        return "(" + ", ".join(render_ty(t) for t in ty["tuple"]) + ")"
    if key == "slice":
        return f"[{render_ty(ty['slice'])}]"
    if key == "array":
        return f"[{render_ty(ty['array']['type'])}; {ty['array']['len']}]"
    if key == "impl_trait":
        return "impl " + " + ".join(render_bound(b) for b in ty["impl_trait"])
    if key == "dyn_trait":
        out = "dyn " + " + ".join(render_bound(b) for b in ty["dyn_trait"]["traits"])
        if ty["dyn_trait"].get("lifetime"):
            out += " + " + quote_lifetime(ty["dyn_trait"]["lifetime"])
        return out
    if key == "trait":
        # The shape a trait *bound* takes inside `dyn_trait`/`impl_trait`. `FnMut(A) -> B`
        # carries its arguments in `parenthesized`, which is where a snapshot of a callback
        # type would otherwise lose everything that matters.
        return render_bound({"trait_bound": {"trait": ty["trait"], "generic_params": []}})
    if key == "function_pointer":
        return "fn(..)"
    if key == "qualified_path":
        q = ty["qualified_path"]
        return f"<{render_ty(q['self_type'])}>::{q['name']}"
    if key == "pat":
        return render_ty(ty["pat"]["type"])
    if key == "generic":
        return ty["generic"]
    if key == "primitive":
        return ty["primitive"]
    return "_"


def quote_lifetime(lifetime):
    """rustdoc reports a lifetime either as `"f"` or as `"'f"` depending on the position."""
    lifetime = lifetime or ""
    return lifetime if lifetime.startswith("'") else "'" + lifetime


def render_bound(b):
    # Two shapes reach here: a `GenericBound` (`{"trait_bound": {...}}`) and the bare
    # `{"trait": ..., "generic_params": [...]}` used inside `dyn Trait`/`impl Trait`.
    if isinstance(b, dict) and "trait" in b:
        b = {"trait_bound": b}
    if isinstance(b, dict) and "trait_bound" in b:
        t = b["trait_bound"]["trait"]
        path = t.get("path", "")
        args = t.get("args") or {}
        if "parenthesized" in args:
            par = args["parenthesized"]
            inputs = ", ".join(render_ty(i) for i in par.get("inputs", []))
            out = "" if not par.get("output") else f" -> {render_ty(par['output'])}"
            return f"{path}({inputs}){out}"
        if "angle_bracketed" in args:
            inner = [render_arg(a) for a in args["angle_bracketed"].get("args", [])]
            inner = [a for a in inner if a]
            if inner:
                path += "<" + ", ".join(inner) + ">"
        return path
    if isinstance(b, dict) and "outlives" in b:
        return quote_lifetime(b["outlives"])
    return "{" + ",".join(sorted(b)) + "}" if isinstance(b, dict) else str(b)


def render_arg(a):
    if isinstance(a, dict):
        if "type" in a:
            return render_ty(a["type"])
        if "lifetime" in a:
            return quote_lifetime(a["lifetime"])
        return "{" + ",".join(sorted(a)) + "}"
    return ""


def render_generics(g):
    parts = []
    for p in g.get("params", []):
        if "type" in p:
            name = p["type"]["name"]
            bounds = [render_bound(b) for b in p["type"].get("bounds", [])
                      if "trait_bound" in b]
            parts.append(f"{name}: {' + '.join(bounds)}" if bounds else name)
        elif "lifetime" in p:
            parts.append(quote_lifetime(p["lifetime"]["name"]))
        elif "const" in p:
            parts.append(f"const {p['const']['name']}: {render_ty(p['const']['type'])}")
    where = [render_where(w) for w in g.get("where_predicates", [])]
    where = [w for w in where if w]
    head = f"<{', '.join(parts)}>" if parts else ""
    return head, where


def render_where(w):
    if "bound_predicate" in w:
        b = w["bound_predicate"]
        bounds = [render_bound(x) for x in b.get("bounds", [])]
        return f"{render_ty(b['type'])}: {' + '.join(bounds)}"
    return ""


def render_fn(item):
    f = item["inner"]["function"]
    sig = f["sig"]
    header = f["header"]
    inputs = []
    for name, ty in sig["inputs"]:
        if name == "self":
            inputs.append(_self_suffix(ty) or "self")
        else:
            inputs.append(f"{name}: {render_ty(ty)}")
    prefix = ""
    if header["is_const"]:
        prefix += "const "
    if header["is_async"]:
        prefix += "async "
    if header["is_unsafe"]:
        prefix += "unsafe "
    out = render_ty(sig["output"]) if sig["output"] else "()"
    generics, where = render_generics(f["generics"])
    returns = "" if out == "()" else f" -> {out}"
    text = f"{prefix}fn{generics}({', '.join(inputs)}){returns}"
    if where:
        text += " where " + ", ".join(where)
    return text


def _self_suffix(ty):
    """`&self` / `&mut self` / `self`, without the duplicated parameter name."""
    if isinstance(ty, dict) and "borrowed_ref" in ty:
        return "&mut self" if ty["borrowed_ref"]["is_mutable"] else "&self"
    return "self"


def render_markers(item):
    """Attributes that change what a caller may do, and nothing else.

    `non_exhaustive` is the one that matters for semver: it is the difference between "adding
    a variant is a patch" and "adding a variant is a major". Recording it here is what makes
    the promise auditable instead of remembered.
    """
    out = []
    for attr in item.get("attrs", []):
        text = attr if isinstance(attr, str) else attr.get("other", "")
        if "non_exhaustive" in text:
            out.append("non_exhaustive")
        elif text.startswith("#[must_use") or "must_use" in text:
            out.append("must_use")
        elif "deprecated" in text:
            out.append("deprecated")
    inner = item.get("inner", {})
    if "enum" in inner and inner["enum"].get("has_stripped_variants"):
        out.append("stripped_variants")
    return (" [" + ",".join(out) + "]") if out else ""


def describe(item):
    if item is None:
        # A re-export may name an item in a *dependency* crate, which rustdoc leaves out of
        # this crate's `index` but does record in `paths`. Falling back to the path kind keeps
        # the line meaningful; `?` used to appear here for exactly this case.
        return "external"
    inner = item["inner"]
    markers = render_markers(item)
    if "function" in inner:
        return render_fn(item) + markers
    if "struct" in inner:
        kind = inner["struct"]["kind"]
        shape = "tuple struct" if "tuple" in kind else "unit struct" if "unit" in kind \
            else "struct"
        return shape + markers
    if "enum" in inner:
        return "enum" + markers
    if "trait" in inner:
        return "trait" + (" unsafe" if inner["trait"]["is_unsafe"] else "") + markers
    if "constant" in inner:
        return "const " + render_ty(inner["constant"]["type"]) + markers
    if "type_alias" in inner:
        return "type " + render_ty(inner["type_alias"]["type"]) + markers
    if "union" in inner:
        return "union" + markers
    if "assoc_const" in inner:
        return "assoc const " + render_ty(inner["assoc_const"]["type"])
    if "assoc_type" in inner:
        return "assoc type" + markers
    if "macro" in inner:
        return "macro"
    return "{" + ",".join(sorted(inner)) + "}"


def is_doc_hidden(item):
    for attr in item.get("attrs", []):
        text = attr if isinstance(attr, str) else attr.get("other", "")
        if "doc(hidden)" in text.replace(" ", ""):
            return True
    return False


# ---------------------------------------------------------------------------
# The walk
# ---------------------------------------------------------------------------


def walk(data):
    """Every path a caller can name, rendered as `(path, description, internal)`.

    `internal` is inherited: a `pub` item under a `#[doc(hidden)]` module is reachable but not
    promised, at any depth.
    """
    index = data["index"]
    # `path -> (description, hidden)`. Last writer wins, and a path written twice (once via
    # its definition, once via a re-export) must produce the same description or the snapshot
    # would flap between runs; `add` asserts that.
    lines = {}

    def add(path, desc, hidden):
        previous = lines.get(path)
        if previous is not None:
            if previous != (desc, hidden):
                raise SystemExit(
                    f"api-surface: {path} described two ways: {previous} vs {(desc, hidden)}"
                )
            return
        lines[path] = (desc, hidden)
    # Keyed by (item, path) rather than by item: a type that is re-exported at the crate root
    # and also reachable at its definition path is written by callers under *both* names, and
    # its methods have to appear under both, or the root alias reads as a type with no API.
    # The path-set guard below is what keeps a re-export cycle from recursing.
    seen = set()

    def visit(item_id, parent_path, hidden):
        if parent_path.count("::") > 8:
            return
        key = (str(item_id), parent_path)
        if key in seen:
            return
        seen.add(key)
        item = index.get(str(item_id))
        if item is None:
            return
        inner = item["inner"]
        hidden = hidden or is_doc_hidden(item)

        # A `use` is a name for another item, not an item. Follow it so the alias is recorded
        # (`quickjs::Value` and `quickjs::value::Value` are both writable, and renaming only
        # the re-export would break callers who wrote the short one).
        if "use" in inner:
            target = inner["use"].get("id")
            name = inner["use"].get("name")
            source = inner["use"].get("source", "")
            if target is not None and name:
                # The alias inherits `hidden` from where *this* `use` sits, and the target
                # was already visited with its own ancestors' state. So hiding the module a
                # type is defined in moves both the type and every alias of it, which is the
                # behaviour a curated facade needs: `#[doc(hidden)] pub mod object` should
                # make `quickjs::object::JsObject` internal *and* the root `quickjs::JsObject`
                # re-export that sits next to it — unless that re-export is the promise.
                visit(target, parent_path, hidden)
                path = f"{parent_path}::{name}" if parent_path else name
                target_item = index.get(str(target))
                if target_item is not None:
                    add(path, describe(target_item), hidden)
                else:
                    # The name points at an item in *another* crate. That item is
                    # snapshotted under its own crate, so this line only has to record that
                    # the alias exists and where it points — which is exactly what a caller
                    # depended on. (Rendering it as "external" alone lost the source.)
                    add(path, f"re-export of {source}", hidden)
            return

        name = item.get("name")
        if not name:
            return
        path = f"{parent_path}::{name}" if parent_path else name

        if "module" in inner:
            # The crate root module is named after the lib target; it is not a path segment
            # a caller writes, so it is not recorded.
            if parent_path:
                add(path, "mod", hidden)
            for child in inner["module"]["items"]:
                visit(child, path, hidden)
            return

        if item.get("visibility") != "public":
            return
        add(path, describe(item), hidden)

        # Public children are part of the promise: a field's name is API (renaming it breaks
        # callers that use it), and an enum variant is API by construction.
        if "enum" in inner:
            for variant_id in inner["enum"]["variants"]:
                variant = index.get(str(variant_id))
                if variant is None:
                    continue
                vname = variant["name"]
                vpath = f"{path}::{vname}"
                add(vpath, "variant" + render_markers(variant), hidden)
                kind = variant["inner"]["variant"]["kind"]
                if "struct" in kind:
                    for field_id in kind["struct"]["fields"]:
                        field = index.get(str(field_id))
                        if field is not None and field.get("visibility") == "public":
                            add(f"{vpath}::{field['name']}", "field " + render_ty(field["inner"]["struct_field"]), hidden)
                elif "tuple" in kind:
                    for n, field_id in enumerate(kind["tuple"]):
                        field = index.get(str(field_id))
                        if field is not None and field.get("visibility") == "public":
                            add(f"{vpath}.{n}", "field " + render_ty(field["inner"]["struct_field"]), hidden)
        if "struct" in inner:
            kind = inner["struct"]["kind"]
            if "plain" in kind:
                for field_id in kind["plain"]["fields"]:
                    field = index.get(str(field_id))
                    if field is not None and field.get("visibility") == "public":
                        add(f"{path}.{field['name']}", "field " + render_ty(field["inner"]["struct_field"]), hidden)
            elif "tuple" in kind:
                for n, field_id in enumerate(kind["tuple"]):
                    field = index.get(str(field_id))
                    if field is not None and field.get("visibility") == "public":
                        add(f"{path}.{n}", "field " + render_ty(field["inner"]["struct_field"]), hidden)
        # Inherent methods live in an impl, not in the type's item list. They are the bulk of
        # what a caller writes (`heap.alloc(..)`, `context.eval(..)`), so a snapshot without
        # them would miss almost every signature change that matters.
        impls = []
        if "struct" in inner:
            impls = inner["struct"].get("impls", [])
        elif "enum" in inner:
            impls = inner["enum"].get("impls", [])
        elif "union" in inner:
            impls = inner["union"].get("impls", [])
        for impl_id in impls:
            impl = index.get(str(impl_id))
            if impl is None:
                continue
            body = impl["inner"]["impl"]
            # `trait: null` is an inherent impl. A trait impl is not API here: the trait's
            # own definition is where its methods are snapshotted.
            if body.get("trait") is not None or body.get("is_synthetic"):
                continue
            impl_generics, impl_where = render_generics(body["generics"])
            for item_id2 in body["items"]:
                member = index.get(str(item_id2))
                if member is None or member.get("visibility") != "public":
                    continue
                mname = member.get("name")
                if not mname:
                    continue
                mdesc = describe(member)
                if impl_generics or impl_where:
                    # An impl-level generic parameter is part of the method's signature even
                    # though it is written on the impl block.
                    suffix = impl_generics
                    if impl_where:
                        suffix += " where " + ", ".join(impl_where)
                    mdesc += " [" + suffix + "]"
                # `()` and `.field` keep a method and a same-named field apart: rust allows
                # both on one type, and two identical paths in a snapshot are two lines a
                # reader cannot tell apart.
                #
                # `is_doc_hidden(member)` matters on its own: `#[doc(hidden)]` on one method
                # is how the engine's `try_*` constructors stay out of the promise while
                # their total counterparts remain in it. Inheriting only the type's flag
                # would file every one of them as promised.
                add(f"{path}::{mname}()", mdesc, hidden or is_doc_hidden(member))

        if "trait" in inner:
            for assoc_id in inner["trait"]["items"]:
                assoc = index.get(str(assoc_id))
                if assoc is None:
                    continue
                aname = assoc.get("name")
                if not aname:
                    continue
                kind = ",".join(sorted(assoc["inner"]))
                add(f"{path}::{aname}()", describe(assoc), hidden)
                del kind

    visit(data["root"], "", False)
    return {(p, d, h) for p, (d, h) in lines.items()}


def render(crates):
    """`crates` is `[(package, lib_name, [(path, description, internal)])]`."""
    promised = sum(1 for _, _, rows in crates for r in rows if not r[2])
    internal = sum(1 for _, _, rows in crates for r in rows if r[2])
    out = [
        "// The published API surface of the seven 1.0 crates.",
        "//",
        "// Generated by scripts/api-surface.py. Do not edit.",
        "//",
        "// `scripts/check.sh` runs `--check`, so this file and the code cannot disagree: a",
        "// `pub` item that appears, disappears, or changes its signature shows up as a diff",
        "// here before it reaches a release.",
        "//",
        "// That gate is not decoration. docs/compatibility.md used to publish \"1323 pub",
        "// items, 75 pub enums\", and 1323 was the sum of five crates: quickjs-pure was",
        "// missing, because its lib target is also named `quickjs` and quickjs-capi's rustdoc",
        "// output had overwritten it. A number in prose that nothing computes will drift.",
        "//",
        "// Two sections per crate, and the difference is the semver promise:",
        "//",
        "//   promised — renaming, removing or changing a signature is a breaking change.",
        "//   internal — `pub` only because the workspace splits the engine across crates.",
        "//              Reachable, used by the engine, not promised.",
        "//",
        "// An item lands in `internal` when it or any ancestor is `#[doc(hidden)]`, so the",
        "// classification follows the code instead of a second list that could disagree.",
        "//",
        f"// Totals: {promised} promised, {internal} internal, {promised + internal} reachable.",
        "//",
        "// Format: `path | kind and signature [markers]`.",
        "",
    ]
    for package, lib_name, rows in crates:
        sub_promised = sum(1 for r in rows if not r[2])
        sub_internal = sum(1 for r in rows if r[2])
        out.append(f"# {package} (lib `{lib_name}`) — "
                   f"{sub_promised} promised, {sub_internal} internal")
        out.append("")
        for section, want in (("promised", False), ("internal", True)):
            chosen = sorted((p, d) for p, d, internal_flag in rows if internal_flag is want)
            out.append(f"## {section} ({len(chosen)} items)")
            out.append("")
            for path, desc in chosen:
                out.append(f"{path} | {desc}")
            out.append("")
    return "\n".join(out).rstrip("\n") + "\n"


def main(argv):
    check = "--check" in argv
    workdir = tempfile.mkdtemp(prefix="api-surface.")
    try:
        crates = []
        for package in PACKAGES:
            path = export_package(package, workdir)
            with open(path) as handle:
                data = json.load(handle)
            version = data["format_version"]
            if version != FORMAT_VERSION:
                raise SystemExit(
                    f"api-surface: {package}: rustdoc JSON format {version}, this script "
                    f"knows {FORMAT_VERSION}. A rustc upgrade changed the shape, so the "
                    "snapshot would silently change meaning. Update the script first."
                )
            lib_name = data["paths"][str(data["root"])]["path"][0] \
                if str(data["root"]) in data["paths"] else package
            crates.append((package, lib_name, walk(data)))
    finally:
        shutil.rmtree(workdir, ignore_errors=True)

    text = render(crates)
    if check:
        current = ""
        if os.path.exists(OUTPUT):
            with open(OUTPUT) as handle:
                current = handle.read()
        if current != text:
            print("api-surface: docs/api-surface.txt is stale")
            print("  run scripts/api-surface.py and review the diff:")
            print("  a `-` in `promised` is a promise being withdrawn.")
            return 1
        promised = sum(1 for _, _, rows in crates for r in rows if not r[2])
        internal = sum(1 for _, _, rows in crates for r in rows if r[2])
        print(f"api-surface: {promised} promised + {internal} internal items, as recorded")
        return 0

    with open(OUTPUT, "w") as handle:
        handle.write(text)
    promised = sum(1 for _, _, rows in crates for r in rows if not r[2])
    internal = sum(1 for _, _, rows in crates for r in rows if r[2])
    print(f"api-surface: wrote {os.path.relpath(OUTPUT, ROOT)} "
          f"({promised} promised, {internal} internal)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
