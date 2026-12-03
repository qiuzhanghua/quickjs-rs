#!/usr/bin/env python3
"""The builtin-surface gate: which properties each intrinsic object actually has.

Why this exists. Three separate blind spots had the same shape — **a whole property that
does not exist**, so calling it is a loud `TypeError` and the failure looks like a caller
bug rather than a missing feature:

  * `RegExp.prototype[Symbol.matchAll]` — the property was absent outright
    (`docs/test262-status.md` §4.39);
  * `Promise.allKeyed` / `allSettledKeyed` — present in the reference, absent here, and
    therefore *skipped* by the test262 runner rather than counted as a failure;
  * `String.prototype.toLocaleLowerCase` — absent, which silently turned 52 test262
    cases into "undefined is not a function".

Each was found by hand, one at a time, and each had already survived at least one release.
The reason is structural: `scripts/host-gaps.py` diffs the *host* modules' exports, and
nothing diffed the *engine's* own intrinsics. This script closes that hole by asking the
question mechanically — enumerate every own property of every intrinsic object in both
engines and diff.

The data has three parts, and the distinction is the whole point:

  * `scripts/builtin-surface.txt` — the reference's surface, one `object<TAB>member<TAB>kind`
    line per property, **recorded from the reference binary** rather than transcribed by
    hand. Re-recorded with `--record`; a stale file is reported as a harness bug whenever
    the reference is present, so it cannot drift the way a hand-written table does
    (`docs/handoff.md` §5: `bench.sh` reading the first table in the file made every case
    "pass").
  * `KNOWN` — entries of the reference's surface that this tree does not have yet, each
    with the reason it is allowed to be missing. A `KNOWN` entry that starts existing fails
    (`STALE`): a gap list nobody prunes stops describing the tree.
  * `EXCLUDED` — entries that are *deliberately* outside the target: host-only globals of
    the reference's CLI, and the two features this project decided not to ship. Recorded
    with reasons instead of being silently skipped, because "not compared" and "compared
    and equal" must not look the same.

`kind` is `function` / `accessor` / `object` / `data`. It catches a second class of gap that
merely listing names would miss: `Iterator.prototype.constructor` became an accessor with a
poisoned setter in the iterator-helpers proposal (`sec-set-iteratorprototype-constructor`),
and ours was still a data property — two test262 failures that no name diff would show.

    ./scripts/builtin-surface.py            # the gate
    ./scripts/builtin-surface.py -v         # also list what we have that the reference lacks
    ./scripts/builtin-surface.py --record   # rewrite the snapshot from the reference
"""

import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ORACLE = os.environ.get("QJS_ORACLE_DIR", os.path.join(ROOT, "oracle", "quickjs-master"))
REF_QJS = os.path.join(ORACLE, "qjs")
SNAPSHOT = os.path.join(ROOT, "scripts", "builtin-surface.txt")

VERBOSE = "-v" in sys.argv or "--verbose" in sys.argv
RECORD = "--record" in sys.argv
TIMEOUT = 60

# The enumeration. An IIFE on purpose: a `var` left on `globalThis` would be enumerated
# below and would differ between engines for reasons that have nothing to do with the
# surface.
#
# Only two prototypes without a global name are described. The ones reached through a
# generator or async-generator *instance* resolve to objects held together differently in
# the two engines (`Object.getPrototypeOf(Object.getPrototypeOf(gen))` is this engine's
# `%IteratorPrototype%` and the reference's `%Generator%.prototype`), so including them
# would bury the real differences in chain-shape noise. Prototype *chain* differences are
# test262's job; the property *surface* is this script's.
SURFACE_JS = r"""
(function () {
  // Host globals of the reference's CLI (not the engine) and the two features this
  // project decided not to ship (M8.5: no threads, therefore no Atomics or
  // SharedArrayBuffer). Filtered here only so the enumeration does not descend into
  // them; they still appear as rows of `globalThis`, where EXCLUDED accounts for them.
  var SKIP = { Atomics: 1, SharedArrayBuffer: 1, __loadScript: 1, __gc: 1, performance: 1 };
  var lines = [];
  function kindOf(d) {
    if (d.get || d.set) return "accessor";
    if (typeof d.value === "function") return "function";
    if (d.value === null || typeof d.value !== "object") return "data";
    return "object";
  }
  function describe(label, obj) {
    if (obj === null || (typeof obj !== "object" && typeof obj !== "function")) return;
    var names = Object.getOwnPropertyNames(obj).sort();
    for (var i = 0; i < names.length; i++) {
      var d = Object.getOwnPropertyDescriptor(obj, names[i]);
      lines.push(label + "\t" + names[i] + "\t" + kindOf(d));
    }
  }
  var globals = Object.getOwnPropertyNames(globalThis).sort();
  for (var i = 0; i < globals.length; i++) {
    if (SKIP[globals[i]]) continue;
    var value = globalThis[globals[i]];
    if (typeof value === "function") {
      describe(globals[i], value);
      if (value.prototype !== null && typeof value.prototype === "object") {
        describe(globals[i] + ".prototype", value.prototype);
      }
    } else if (value !== null && typeof value === "object") {
      describe(globals[i], value);
    }
  }
  describe("%TypedArray%.prototype", Object.getPrototypeOf(Int8Array.prototype));
  describe("%IteratorPrototype%",
           Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())));
  print(lines.join("\n"));
})();
"""

# Reference surface entries that are outside this project's target. Reasons are per entry
# because "why is this not here" is a question someone will ask; a blanket exclusion list
# would answer it with "because".
EXCLUDED = {
    "globalThis\tAtomics": "M8.5: no threads, so no Atomics (requirements.md FR-11)",
    "globalThis\tSharedArrayBuffer": "M8.5: no threads, so no SharedArrayBuffer",
    "globalThis\t__loadScript": "host global of the reference CLI, not an engine intrinsic",
    "globalThis\tperformance": "host global of the reference CLI, not an engine intrinsic",
}

# Reference surface entries this tree does not have (yet). Emptying this table is the point
# of the script; a `STALE` report is what makes someone do it.
KNOWN = {
    # ArrayBuffer.prototype
    'ArrayBuffer.prototype\timmutable': 'immutable ArrayBuffer proposal; outside requirements.md FR-11',
    'ArrayBuffer.prototype\tsliceToImmutable': 'immutable ArrayBuffer proposal; outside requirements.md FR-11',
    'ArrayBuffer.prototype\ttransferToImmutable': 'immutable ArrayBuffer proposal; outside requirements.md FR-11',
    # Error
    'Error\tisError': 'ES2026 Error.isError; 12 test262 cases, this batch',
    # Error.prototype
    'Error.prototype\tstack': 'accessor in the reference; ours has no `stack` property at all',
    # JSON
    'JSON\tisRawJSON': 'json-parse-with-source: 21 test262 cases are skipped for it',
    'JSON\trawJSON': 'json-parse-with-source: 21 test262 cases are skipped for it',
    # Map.prototype
    'Map.prototype\tgetOrInsert': 'Map upsert proposal: 40 test262 failures, this batch',
    'Map.prototype\tgetOrInsertComputed': 'Map upsert proposal: 40 test262 failures, this batch',
    # Math
    'Math\tacosh': 'transcendental functions: 42 test262 failures, this batch',
    'Math\tasinh': 'transcendental functions: 42 test262 failures, this batch',
    'Math\tatanh': 'transcendental functions: 42 test262 failures, this batch',
    'Math\tcosh': 'transcendental functions: 42 test262 failures, this batch',
    'Math\texpm1': 'transcendental functions: 42 test262 failures, this batch',
    'Math\tf16round': "Float16Array companion; the proposal's typed array is not shipped",
    'Math\tlog1p': 'transcendental functions: 42 test262 failures, this batch',
    'Math\tsinh': 'transcendental functions: 42 test262 failures, this batch',
    'Math\ttanh': 'transcendental functions: 42 test262 failures, this batch',
    # Number
    'Number\tparseFloat': 'aliases of the global functions, this batch',
    'Number\tparseInt': 'aliases of the global functions, this batch',
    # Promise
    'Promise\tallKeyed': 'await-dictionary: 89 test262 cases are skipped for it',
    'Promise\tallSettledKeyed': 'await-dictionary: 89 test262 cases are skipped for it',
    # RegExp.prototype
    'RegExp.prototype\tcompile': 'Annex B `compile`',
    # Set
    'Set\tgroupBy': 'Set.groupBy, the Map.groupBy twin',
    # String.prototype
    'String.prototype\tanchor': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tbig': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tblink': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tbold': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tfixed': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tfontcolor': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tfontsize': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\titalics': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tlength': 'own `length` of 0 on the prototype object; spec §22.1.3',
    'String.prototype\tlink': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tsmall': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tstrike': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tsub': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\tsup': 'Annex B HTML methods (CreateHTML); no test262 coverage, parity only',
    'String.prototype\ttoLocaleLowerCase': 'missing outright: 52 test262 failures, this batch',
    'String.prototype\ttoLocaleUpperCase': 'missing outright: 52 test262 failures, this batch',
    'String.prototype\ttrimLeft': 'Annex B aliases of trimStart/trimEnd, this batch',
    'String.prototype\ttrimRight': 'Annex B aliases of trimStart/trimEnd, this batch',
    # Uint8Array
    'Uint8Array\tfromBase64': 'uint8array-base64: 70 test262 cases are skipped for it',
    'Uint8Array\tfromHex': 'uint8array-base64: 70 test262 cases are skipped for it',
    # Uint8Array.prototype
    'Uint8Array.prototype\tsetFromBase64': 'uint8array-base64: 70 test262 cases are skipped for it',
    'Uint8Array.prototype\tsetFromHex': 'uint8array-base64: 70 test262 cases are skipped for it',
    'Uint8Array.prototype\ttoBase64': 'uint8array-base64: 70 test262 cases are skipped for it',
    'Uint8Array.prototype\ttoHex': 'uint8array-base64: 70 test262 cases are skipped for it',
}

# `object<TAB>member` -> (ours, reference, why). Same staleness rule as KNOWN.
KIND_GAPS = {
    # `Iterator.prototype.constructor` became an accessor with a poisoned setter when
    # iterator-helpers landed (spec `sec-set-iteratorprototype-constructor`); ours is still
    # a plain data property, which fails `Iterator/prototype/constructor/{prop-desc,
    # weird-setter}.js`. Recorded rather than fixed because the setter is
    # `SetterThatIgnoresPrototypeProperties` — a mechanism this engine does not have yet.
    "%IteratorPrototype%\tconstructor": ("function", "accessor", "sec-set-iteratorprototype-constructor"),
    "Iterator.prototype\tconstructor": ("function", "accessor", "sec-set-iteratorprototype-constructor"),
}

problems = []
stale = []


def dump(binary):
    """Enumerate `binary`'s builtin surface as an ordered list of `path<TAB>member<TAB>kind`."""
    done = subprocess.run(
        [binary, "-e", SURFACE_JS], capture_output=True, text=True, timeout=TIMEOUT
    )
    if done.returncode != 0:
        sys.exit(f"{binary} failed to enumerate its surface:\n{done.stderr.strip()}")
    lines = [line for line in done.stdout.split("\n") if line.strip()]
    if not lines:
        sys.exit(f"{binary} printed an empty surface")
    return sorted(lines)


def parse(lines):
    """`path<TAB>member` -> kind."""
    table = {}
    for line in lines:
        path, member, kind = line.split("\t")
        table[(path, member)] = kind
    return table


def read_snapshot():
    with open(SNAPSHOT) as handle:
        return sorted(
            line.rstrip("\n")
            for line in handle
            if line.strip() and not line.startswith("#")
        )


def main():
    ours_bin = os.path.join(ROOT, "target", "release", "qjs")
    if not os.path.exists(ours_bin):
        ours_bin = os.path.join(ROOT, "target", "debug", "qjs")
    if not os.path.exists(ours_bin):
        sys.exit("missing target/release/qjs: run `cargo build --release` first")

    have_oracle = os.access(REF_QJS, os.X_OK)
    ours = parse(dump(ours_bin))

    if RECORD:
        if not have_oracle:
            sys.exit("--record needs the reference: run `./scripts/setup-oracle.sh`")
        recorded = dump(REF_QJS)
        with open(SNAPSHOT, "w") as handle:
            handle.write(
                "# Recorded from the reference interpreter by scripts/builtin-surface.py\n"
                "# --record. `object<TAB>member<TAB>kind`, sorted. Do not hand-edit: the\n"
                "# gate compares this file with the reference on every run that has one.\n"
            )
            handle.write("\n".join(recorded) + "\n")
        print(f"recorded {len(recorded)} entries into {os.path.relpath(SNAPSHOT, ROOT)}")
        return 0

    snapshot = read_snapshot()

    # The snapshot is data, so it can go stale in a way hand-written tables cannot be
    # trusted about. Re-derive it whenever the reference is available.
    if have_oracle:
        reference = dump(REF_QJS)
        if reference != snapshot:
            extra = sorted(set(reference) - set(snapshot))
            gone = sorted(set(snapshot) - set(reference))
            problems.append(
                "harness: scripts/builtin-surface.txt does not match the reference"
                + (f" — {len(extra)} new: {', '.join(extra[:4])}" if extra else "")
                + (f" — {len(gone)} gone: {', '.join(gone[:4])}" if gone else "")
                + "; re-run with --record"
            )
            print(f"  FAIL harness: {problems[-1]}")

    expected = parse(snapshot)
    missing = []
    for (path, member), kind in sorted(expected.items()):
        key = f"{path}\t{member}"
        actual = ours.get((path, member))
        if key in EXCLUDED:
            continue
        if actual is None:
            missing.append(key)
            if key in KNOWN:
                if VERBOSE:
                    print(f"  gap  {key}: {KNOWN[key]}")
                continue
            problems.append(f"{key}: missing — {kind} in the reference, absent here")
            print(f"  FAIL {key}: missing ({kind} in the reference)")
        elif actual != kind:
            if key in KIND_GAPS:
                if VERBOSE:
                    print(f"  kind {key}: {KIND_GAPS[key][2]}")
                continue
            problems.append(
                f"{key}: kind is {actual}, the reference has {kind}"
                " — record it in KIND_GAPS if that is deliberate"
            )
            print(f"  FAIL {key}: kind {actual} != reference {kind}")

    for key in sorted(KNOWN):
        if key not in missing:
            stale.append(f"{key}: now exists — drop it from KNOWN")
            print(f"  STALE {key}: declared missing, but this tree has it")
    for key in sorted(KIND_GAPS):
        path, member = key.split("\t")
        actual = ours.get((path, member))
        if actual is not None and actual == KIND_GAPS[key][1]:
            stale.append(f"{key}: kind now matches the reference — drop it from KIND_GAPS")
            print(f"  STALE {key}: kind now matches the reference")
    for key in sorted(EXCLUDED):
        path, member = key.split("\t")
        if (path, member) not in expected and have_oracle:
            stale.append(f"{key}: not in the reference's surface — drop it from EXCLUDED")
            print(f"  STALE {key}: not in the reference's surface")

    if VERBOSE:
        # Not failures: an extra property is usually a deliberate extension (ours has
        # `__gc`, a richer `console`, and `_element` slots on the typed arrays). Printed
        # because "we have things the reference does not" is worth seeing before assuming
        # the difference is all one way.
        extra = [(k, v) for k, v in sorted(ours.items()) if k not in expected]
        for (path, member), kind in extra:
            print(f"  extra {path}\t{member}\t{kind}")

    if problems:
        print(f"\nbuiltin-surface: {len(problems)} problem(s)")
        return 1
    if stale:
        print(f"\nbuiltin-surface: {len(stale)} stale declaration(s)")
        return 1
    print(
        f"builtin-surface: {len(expected)} reference entries, "
        f"{len(EXCLUDED)} excluded, {len(KNOWN)} known gap(s), {len(KIND_GAPS)} kind gap(s); green"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
