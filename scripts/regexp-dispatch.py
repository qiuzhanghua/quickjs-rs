#!/usr/bin/env python3
"""The `@@` dispatch gate: what `String.prototype` hands to `RegExp.prototype`.

Why a separate script: three different runners each look past this family.

  * test262 *does* cover it — that is how the bug was found — but it takes minutes,
    needs a checkout, and is deliberately not in `check.sh`;
  * `lang-diff.py` runs the upstream files in `tests/`, none of which exercise `@@match`
    on a *string* pattern;
  * `check.sh`'s Rust tests are per-builtin unit tests, written by whoever just fixed the
    bug, so they cover what that person thought of.

So `RegExp.prototype[Symbol.matchAll]` was missing outright while `[...s.matchAll(/x/g)]`
threw a `TypeError` that blamed the caller's regexp, and it stayed missing. A gate is the
only thing that turns "someone should look at this" into "it cannot pass unnoticed".

**The expected answers are not transcribed.** For each probe `EXPECTED` holds the
reference's own output, recorded with `--record`, and when a reference build is present
it is re-derived and compared. A hand-written expectation is a second place for a bug to
live: this repository has already shipped a harness whose own data was wrong
(`docs/handoff.md` §5: `bench.sh` read the first table in the file, so every case
passed), and the fix there was the same — ask the reference.

    ./scripts/regexp-dispatch.py             # the gate
    ./scripts/regexp-dispatch.py -v          # print every probe, passing or not
    ./scripts/regexp-dispatch.py --record    # re-record EXPECTED from the reference
"""

import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ORACLE = os.environ.get("QJS_ORACLE_DIR", os.path.join(ROOT, "oracle", "quickjs-master"))
REF_QJS = os.path.join(ORACLE, "qjs")
OURS = os.path.join(ROOT, "target", "release", "qjs")

VERBOSE = "-v" in sys.argv or "--verbose" in sys.argv
RECORD = "--record" in sys.argv
TIMEOUT = 30

# Each probe is a question with one line of answer. Everything prints through `print`, and
# the whole answer is the last line of stdout, so a probe that throws is visible as a
# different answer rather than as a silent empty string.
#
# The comments say *what breaks* if the probe is wrong — that is what a gate is for. None
# of them restate the answer; the answer lives in `EXPECTED`.
PROBES = [
    # -- the string fast paths that are not fast, they are wrong ------------------
    (
        "match:string-pattern-is-a-pattern",
        # `"a.b".match(".")` must compile `"."` as a regexp, so `"."` is "any character"
        # and the match is at index 0. A literal search answers `"."` at index 1.
        'var m = "a.b".match(".");\n'
        'print(JSON.stringify([m[0], m.index, m.input]));',
    ),
    (
        "match:string-pattern-syntax-error",
        # `"["` is a broken pattern, not a literal. Answering `null` hides the mistake.
        'try { print(JSON.stringify("ab".match("["))); } catch (e) { print("throws " + e.name); }',
    ),
    (
        "match:undefined-is-the-empty-pattern",
        # `RegExpCreate(undefined, "")` is the *empty* pattern, which matches at 0 and is
        # `""` — not "the string undefined", and not `null`.
        'var m = "abc".match();\n'
        'print(JSON.stringify([m[0], m.index, m.length]));',
    ),
    (
        "match:global-yields-strings",
        # The global branch collects `ToString(result[0])`. Pushing the `exec` array instead
        # makes every element a nested array, which no `===` against a string can survive.
        'print(JSON.stringify("343443444".match(/34/g)));',
    ),
    (
        "match:global-dot-splits-surrogate-pairs",
        # Without `u` the pattern consumes code units, so `.` matches one half of a
        # surrogate pair and the result has two elements.
        'print(JSON.stringify(RegExp.prototype[Symbol.match].call(/./g, "\\u{20BB7}a")));',
    ),
    (
        "match:global-dot-under-u",
        # …and with `u` it consumes a code point.
        'print(JSON.stringify(RegExp.prototype[Symbol.match].call(/./gu, "\\u{20BB7}a")));',
    ),
    (
        "search:string-pattern-is-a-pattern",
        # Same fast path as `match`. The literal answer is 1; the pattern answer is 0.
        'print(String("a.b".search(".")));',
    ),
    (
        "search:undefined-is-the-empty-pattern",
        # The empty pattern matches at 0.
        'print(String("abc".search()));',
    ),
    # -- matchAll ---------------------------------------------------------------
    (
        "matchAll:property-exists",
        # The bug that started this: the property was `undefined`, and the string method
        # answered with a hardcoded `TypeError` that blamed the caller.
        "print(typeof RegExp.prototype[Symbol.matchAll]);",
    ),
    (
        "matchAll:string-pattern",
        # §22.2.6.9 forces the `g` flag on the regexp it creates from a string pattern.
        'print(JSON.stringify([..."a1b2".matchAll("\\\\d")].map(m => m[0])));',
    ),
    (
        "matchAll:requires-g",
        # `String.prototype.matchAll` checks `g` *before* it looks up `@@matchAll`. The
        # message names the flag; it must not name the caller.
        'try { [..."a1".matchAll(/\\d/)]; print("no throw"); }\n'
        'catch (e) { print(e.name + ": " + e.message); }',
    ),
    (
        "matchAll:symbol-accepts-non-global",
        # `RegExp.prototype[@@matchAll]` itself has no `g` requirement — it yields one match.
        # Requiring it here would be a different bug from requiring it in the string method.
        'print(JSON.stringify([.../\\d/[Symbol.matchAll]("a1b2")].map(m => m[0])));',
    ),
    (
        "matchAll:iterator-tag",
        # `%RegExpStringIteratorPrototype%` has to be a real iterator prototype: it inherits
        # from `Iterator.prototype`, so `Object.prototype.toString` names it.
        'print(Object.prototype.toString.call(/./[Symbol.matchAll]("")));',
    ),
    (
        "matchAll:iterator-tag-attributes",
        # `{writable: false, enumerable: false, configurable: true}`. `with_attributes` ties
        # `configurable` to `writable`, so this pair is the one that catches a lazy helper.
        'var p = Object.getPrototypeOf(/./[Symbol.matchAll](""));\n'
        'var d = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);\n'
        'print([d.writable, d.enumerable, d.configurable].join());',
    ),
    (
        "matchAll:lastIndex-is-read-once",
        # MatchAllIterator reads `lastIndex` at creation and copies it onto the clone, so
        # reassigning the original afterwards changes nothing.
        'var r = /./g; r.lastIndex = { valueOf() { return 2; } };\n'
        'var it = r[Symbol.matchAll]("abcd"); r.lastIndex = 0;\n'
        'print(JSON.stringify([...it].map(m => m.index)));',
    ),
    (
        "matchAll:empty-match-advances-by-code-point",
        # `AdvanceStringIndex` strides one code point under `u`; a unit stride stops inside
        # the surrogate pair and the indices go 0,1,2,3 instead of 0,2,4.
        'var it = /(?:)/gu[Symbol.matchAll]("\\u{1F431}\\u{1F431}");\n'
        'print(JSON.stringify([...it].map(m => m.index)));',
    ),
    (
        "matchAll:empty-match-advances-by-unit",
        # …and one code unit without `u`.
        'var it = /(?:)/g[Symbol.matchAll]("ab");\n'
        'print(JSON.stringify([...it].map(m => m.index)));',
    ),
    (
        "matchAll:iterator-rejects-inherited-slots",
        # The slots must be *own*. `Object.create(iterator)` inherits all of them, so without
        # the own-property check it walks the original's state and answers `{done: false}`.
        'var it = /./[Symbol.matchAll]("");\n'
        'try { Object.create(it).next(); print("no throw"); }\n'
        'catch (e) { print(e.name); }',
    ),
    (
        "matchAll:iterator-state-is-not-enumerable",
        # The state lives in non-enumerable properties, so it does not leak into `keys`.
        'print(JSON.stringify(Object.keys(/./[Symbol.matchAll](""))));',
    ),
    (
        "matchAll:isregexp-read-once",
        # `IsRegExp` runs the pattern's `@@match` getter. Doing it twice is observable, and
        # this probe is the one that caught it happening twice in this tree.
        'var calls = [];\n'
        'var o = { get [Symbol.match]() { calls.push("@@match"); return false; },\n'
        '          get flags() { calls.push("flags"); return ""; } };\n'
        'RegExp.prototype[Symbol.matchAll].call(o, { toString() { calls.push("arg"); } });\n'
        'print(JSON.stringify(calls));',
    ),
    # -- flags are properties, not slots ---------------------------------------
    (
        "flags:canonical-order",
        # §22.2.4.8 reads each flag with `Get(R, name)` in `dgimsuvy` order and concatenates
        # the truthy ones.
        'print(/a/dgimsuy.flags);',
    ),
    (
        "flags:v-flag-is-reported",
        # `v` needs its own `unicodeSets` getter. When `flags` started reading properties,
        # a missing getter silently dropped `v` from the string.
        'print([/a/v.flags, /a/v.unicodeSets, /a/u.unicodeSets].join("|"));',
    ),
    (
        "flags:reads-the-property-not-the-slot",
        # A regexp whose `global` property was redefined must follow the property, because
        # `@@match` derives `global` from this string. Reading the slot ignores it.
        'var r = /b/g; Object.defineProperty(r, "global", { value: false });\n'
        'print(String(r[Symbol.match]("abc")) + "|" + r.lastIndex);',
    ),
    (
        "flags:throwing-getter-is-reached",
        # …and a throwing getter must be reached rather than bypassed.
        'var r = /./; Object.defineProperty(r, "global", { get() { throw new Error("boom"); } });\n'
        'try { RegExp.prototype[Symbol.match].call(r); print("no throw"); }\n'
        'catch (e) { print(e.message); }',
    ),
    # -- the constructor and the other two @@ methods ---------------------------
    (
        "ctor:asks-isregexp",
        # §22.2.3.1 step 2 is `IsRegExp(pattern)`, so the `@@match` getter runs. Probing the
        # internal slot instead treats such an object as a string pattern.
        'var o = { get [Symbol.match]() { throw new Error("boom"); } };\n'
        'try { new RegExp(o, ""); print("no throw"); } catch (e) { print(e.message); }',
    ),
    (
        "ctor:copies-source-and-flags",
        # …and a genuine regexp is still copied, flags from the property.
        'var r = new RegExp(/ab/gi);\n'
        'print([r.source, r.flags, new RegExp(/ab/g, "i").flags].join("|"));',
    ),
    (
        "dispatch:subclass-override-is-reached",
        # The point of `RegExpCreate` + `Invoke` is that a subclass's own `@@match` wins.
        # A builtin that calls `exec` directly never reaches it.
        'class R extends RegExp { [Symbol.match](s) { return "override:" + s; } }\n'
        'print("abc".match(new R("b")));',
    ),
    (
        "dispatch:replace-and-split-still-route",
        # Neighbours of the methods that changed: if `RegExpCreate` is wired into `match` but
        # not these, this is where it shows.
        'var out = ["a1b2".replace(/\\d/g, "X"), JSON.stringify("a1b2".split(/\\d/))];\n'
        'print(out.join("|"));',
    ),
]

# The reference's own answers, filled in by `--record`. Keyed by probe name; a probe with
# no entry here is a harness error, not a pass, because an unrecorded probe compares
# nothing.
EXPECTED = {
    'match:string-pattern-is-a-pattern':
        '["a",0,"a.b"]',
    'match:string-pattern-syntax-error':
        'throws SyntaxError',
    'match:undefined-is-the-empty-pattern':
        '["",0,1]',
    'match:global-yields-strings':
        '["34","34","34"]',
    'match:global-dot-splits-surrogate-pairs':
        '["\\ud842","\\udfb7","a"]',
    'match:global-dot-under-u':
        '["𠮷","a"]',
    'search:string-pattern-is-a-pattern':
        '0',
    'search:undefined-is-the-empty-pattern':
        '0',
    'matchAll:property-exists':
        'function',
    'matchAll:string-pattern':
        '["1","2"]',
    'matchAll:requires-g':
        "TypeError: regexp must have the 'g' flag",
    'matchAll:symbol-accepts-non-global':
        '["1"]',
    'matchAll:iterator-tag':
        '[object RegExp String Iterator]',
    'matchAll:iterator-tag-attributes':
        'false,false,true',
    'matchAll:lastIndex-is-read-once':
        '[2,3]',
    'matchAll:empty-match-advances-by-code-point':
        '[0,2,4]',
    'matchAll:empty-match-advances-by-unit':
        '[0,1,2]',
    'matchAll:iterator-rejects-inherited-slots':
        'TypeError',
    'matchAll:iterator-state-is-not-enumerable':
        '[]',
    'matchAll:isregexp-read-once':
        '["arg","flags","@@match"]',
    'flags:canonical-order':
        'dgimsuy',
    'flags:v-flag-is-reported':
        'v|true|false',
    'flags:reads-the-property-not-the-slot':
        'b|2',
    'flags:throwing-getter-is-reached':
        'boom',
    'ctor:asks-isregexp':
        'boom',
    'ctor:copies-source-and-flags':
        'ab|gi|i',
    'dispatch:subclass-override-is-reached':
        'override:abc',
    'dispatch:replace-and-split-still-route':
        'aXbX|["a","b",""]',
}



def run(binary, source):
    """Run one probe, returning (ok, last-line-of-stdout, detail)."""
    try:
        done = subprocess.run(
            [binary, "-e", source], capture_output=True, text=True, timeout=TIMEOUT
        )
    except subprocess.TimeoutExpired:
        return False, "", "TIMEOUT"
    if done.returncode != 0:
        detail = (done.stderr or done.stdout).strip().split("\n")[0][:160]
        return False, "", f"exit {done.returncode}: {detail}"
    lines = [line for line in done.stdout.split("\n") if line.strip()]
    if not lines:
        return False, "", "printed nothing"
    return True, lines[-1], ""


def main():
    if not os.path.exists(OURS):
        debug = os.path.join(ROOT, "target", "debug", "qjs")
        if os.path.exists(debug):
            globals()["OURS"] = debug
        else:
            sys.exit("missing target/release/qjs: run `cargo build --release` first")

    have_oracle = os.access(REF_QJS, os.X_OK)

    if RECORD:
        if not have_oracle:
            sys.exit(f"--record needs a reference build at {REF_QJS}")
        print("EXPECTED = {")
        for name, source in PROBES:
            ok, answer, detail = run(REF_QJS, source)
            if not ok:
                sys.exit(f"the reference itself could not answer {name!r}: {detail}")
            print(f"    {name!r}:")
            print(f"        {answer!r},")
        print("}")
        return 0

    problems = []
    checked = 0

    # The self-check that stops the recorded table from rotting: when a reference build is
    # present, every recorded answer is re-derived. A mismatch means the table describes a
    # different version of the reference, and every comparison below is suspect.
    if have_oracle:
        for name, source in PROBES:
            ok, answer, detail = run(REF_QJS, source)
            if not ok:
                problems.append(f"harness: the reference could not answer {name!r} — {detail}")
            elif EXPECTED.get(name) != answer:
                problems.append(
                    f"harness: {name!r} is recorded as {EXPECTED.get(name)!r} but the "
                    f"reference answers {answer!r} — re-run with --record"
                )
        print(f"  ok   harness: {len(PROBES)} recorded answers still match {REF_QJS}")
    else:
        print("  (no reference build; the recorded answers went unchecked)")

    for name, source in PROBES:
        if name not in EXPECTED:
            problems.append(f"harness: {name!r} has no recorded answer — run --record")
            continue
        checked += 1
        ok, answer, detail = run(OURS, source)
        want = EXPECTED[name]
        if ok and answer == want:
            if VERBOSE:
                print(f"  ok   {name}: {want}")
            continue
        problems.append(
            f"{name}: want {want!r}, got {answer!r}" + (f" ({detail})" if detail else "")
        )
        print(f"  FAIL {name}: want {want!r}, got {answer!r}")

    print(
        f"\nregexp-dispatch: {checked} probes; "
        f"{'green' if not problems else 'RED'}"
    )
    for line in problems:
        print(f"FAIL   {line}")
    return 0 if not problems else 1


if __name__ == "__main__":
    sys.exit(main())
