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
    # -- @@replace: the family the gate was extended for ------------------------
    (
        "replace:routes-through-exec",
        # §22.2.6.11 step 11.a-11.c calls `RegExpExec`, which reads the `exec` *property*.
        # Scanning with the compiled matcher instead ignores a user `exec` entirely — this is
        # the bug that made 40 of the 70 `Symbol.replace` cases fail.
        'var log = [];\n'
        'var r = /a/; r.exec = function () { log.push("exec"); return null; };\n'
        'print([r[Symbol.replace]("abc", "X"), log.length].join("|"));',
    ),
    (
        "replace:exec-result-is-honoured",
        # A hand-made `exec` result is the answer: `[0]` is the match and `index` its place.
        # Ignoring them would still produce "Xbc" here, so the probe uses a shifted index.
        'var r = /a/;\n'
        'r.exec = function (s) { return { 0: "bc", index: 1, length: 1 }; };\n'
        'print(r[Symbol.replace]("abcd", "X"));',
    ),
    (
        "replace:exec-null-means-no-match",
        # `null` from `exec` ends the loop and the receiver comes back unchanged.
        'var r = /./; r.exec = function () { return null; };\n'
        'print(r[Symbol.replace]("abc", "X"));',
    ),
    (
        "replace:exec-return-type-is-checked",
        # §7.4.14 step 5: anything but an object or `null` is a `TypeError`.
        'var r = /./; r.exec = function () { return 1; };\n'
        'try { r[Symbol.replace]("abc", "X"); print("no throw"); }\n'
        'catch (e) { print(e.name); }',
    ),
    (
        "replace:replacement-coerced-before-flags",
        # Steps 5-7 run before step 9: a throwing `toString` on the replacement must throw
        # without the regexp's `flags` getter ever running. The order is observable.
        'var order = [];\n'
        'var o = { toString() { order.push("repl"); return "X"; } };\n'
        'var r = /a/; Object.defineProperty(r, "flags", { get() { order.push("flags"); return ""; } });\n'
        'RegExp.prototype[Symbol.replace].call(r, "abc", o);\n'
        'print(JSON.stringify(order));',
    ),
    (
        "replace:global-comes-from-the-property",
        # Step 10 is `ToBoolean(Get(rx, "global"))`, not "the pattern has the g flag". All the
        # falsy values below must take the non-global branch.
        'var r = /a/g; Object.defineProperty(r, "global", { writable: true });\n'
        'var out = [];\n'
        'for (var v of [undefined, null, 0, "", NaN]) {\n'
        '  r.global = v; r.lastIndex = 0; out.push(r[Symbol.replace]("aaa", "b"));\n'
        '}\n'
        'print(JSON.stringify(out));',
    ),
    (
        "replace:global-resets-lastindex",
        # Step 11.d writes `lastIndex = 0` before the loop, and each `exec` leaves it past the
        # match, so a global replace ends with `lastIndex` at 0 again after the reset.
        'var r = /a/g; r.lastIndex = 99;\n'
        'var s = r[Symbol.replace]("aa", "b");\n'
        'print(s + "|" + r.lastIndex);',
    ),
    (
        "replace:non-global-keeps-lastindex",
        # A sticky regexp is not global: `lastIndex` is the caller\'s and must not be reset.
        'var r = /a/y; r.lastIndex = 1;\n'
        'print(r[Symbol.replace]("aa", "b") + "|" + r.lastIndex);',
    ),
    (
        "replace:unicode-not-read-when-not-global",
        # Step 11.c reads `unicode` **inside** the global branch. A non-global regexp whose
        # `unicode` getter throws must therefore answer normally — reading the property
        # unconditionally would throw, which is a hole `coerce-unicode.js` cannot see
        # because it only varies the value, never makes the read itself throw.
        'var r = /a/;\n'
        'Object.defineProperty(r, "flags", { value: "" });\n'
        'Object.defineProperty(r, "unicode", { get() { throw new Error("boom"); } });\n'
        'try { print("ok:" + r[Symbol.replace]("a", "X")); } catch (e) { print("threw:" + e.message); }',
    ),
    (
        "replace:unicode-read-when-global",
        # …and on the global path the read does happen, so the same getter throws.
        'var r = /a/g;\n'
        'Object.defineProperty(r, "unicode", { get() { throw new Error("boom"); } });\n'
        'try { print("ok:" + r[Symbol.replace]("a", "X")); } catch (e) { print("threw:" + e.message); }',
    ),
    (
        "replace:empty-match-advances-by-code-point",
        # `AdvanceStringIndex` strides a code point under `u`, so the empty matches land at
        # 0 and 2 rather than 0,1,2,3 for the two halves of one character.
'print(JSON.stringify("\\ud834\\udf06".replace(/(?:)/gu,"-")));',
    ),
    (
        "replace:function-arguments",
        # The callable gets match, groups, position and the whole string, in that order.
        'var got;\n'
        '"a1b".replace(/(\\d)/, function () { got = [].slice.call(arguments); return "X"; });\n'
        'print(JSON.stringify(got));',
    ),
    (
        "replace:function-that-matches-nothing-still-called",
        # A functional replacement runs even when `result` has only element 0, and its own
        # return value is `ToString`-ed.
        'var calls = 0;\n'
        'var s = "ab".replace(/a/, function () { calls += 1; return { toString() { return "Z"; } }; });\n'
        'print(s + "|" + calls);',
    ),
    (
        "replace:dollar-substitutions",
        # The shared `$` expansion: `$&` is the match, `$n` a group, `$<name>` a named group,
        # `$`` and `$\'` the text around it, `$$` a literal dollar.
        'print(JSON.stringify(["abc".replace(/b/, "[$&]"),\n'
        '  "abc".replace(/(b)/, "[$1]"),\n'
        '  "abc".replace(/b/, "$`"),\n'
        '  "abc".replace(/b/, "$\'"),\n'
        '  "abc".replace(/b/, "$$"),\n'
        '  "ab".replace(/(?<x>a)/, "$<x>")]));',
    ),
    (
        "replace:unnamed-dollar-is-literal",
        # `$<y>` with no named groups at all is literal text, not an empty expansion — a
        # different rule from `$n` naming a group that did not participate.
        'print(JSON.stringify(["ab".replace(/a/, "$<y>"), "ab".replace(/(?:a)/, "$<y>")]));',
    ),
    (
        "replace:capture-coercion-throws",
        # Group values are `ToString`-ed lazily, so a throwing group `toString` throws — even
        # though a non-callable replacement already coerced the template.
        'var seen = [];\n'
        'var r = /a/;\n'
        'r.exec = function () { return { 0: "a", 1: { toString() { seen.push("g"); throw new Error("group boom"); } }, index: 0, length: 2 }; };\n'
        'try { r[Symbol.replace]("a", "[$1]"); seen.push("no throw"); } catch (e) { seen.push(e.message); }\n'
        'print(JSON.stringify(seen));',
    ),
    (
        "replace:unmatched-named-group-is-empty",
        # §22.1.3.19.1 step 2.c.d: a group that did not participate is `undefined`, and an
        # undefined named capture expands to the **empty string**, not `"undefined"`. The
        # property does exist on `groups`, so this is a value test rather than a presence
        # test — getting it wrong turned `"abcd"` into `"undefinedcd"` and cost two test262
        # cases (`string-replace-undefined.js`, `groups-object-unmatched.js`).
        'var source = "(?<fst>.)(?<snd>.)|(?<thd>x)";\n'
        'var out = [];\n'
        'for (var f of ["g", "", "u"]) {\n'
        '  out.push("abcd".replace(new RegExp(source, f), "$<thd>"));\n'
        '}\n'
        'print(JSON.stringify(out));',
    ),
    (
        "replace:groups-from-the-result",
        # `namedCaptures` is `Get(result, "groups")`, so an `exec` can invent names that the
        # compiled pattern never had.
        'var r = /a/;\n'
        'r.exec = function () { return { 0: "a", index: 0, length: 1, groups: { x: "INVENTED" } }; };\n'
        'print(r[Symbol.replace]("a", "<$<x>>"));',
    ),
    (
        "replace:get-flags-err-still-throws-when-unused",
        # Step 9 reads `flags` even when the value is only used for `v`/`u`, so a throwing
        # getter throws. Skipping the read because "we do not need it" is a silent hole.
        'var r = /a/; Object.defineProperty(r, "flags", { get() { throw new Error("flags boom"); } });\n'
        'try { r[Symbol.replace]("a", "X"); print("no throw"); } catch (e) { print(e.message); }',
    ),
    (
        "replace:non-object-this-is-a-typeerror",
        # Step 2: `Type(_rx_) is not Object`.
        'try { RegExp.prototype[Symbol.replace].call("abc", "a", "X"); print("no throw"); }\n'
        'catch (e) { print(e.name); }',
    ),
    (
        "split:routes-through-species-and-exec",
        # Neighbour of `@@replace` in the same table. `@@split` clones via SpeciesConstructor
        # and then calls `RegExpExec` on the clone, not on the receiver.
        'var log = [];\n'
        'class R extends RegExp { constructor(p, f) { super(p, f); log.push("ctor"); } }\n'
        'var r = new R("b", ""); log.length = 0; r.exec = function () { log.push("outer-exec"); return null; };\n'
        'print(JSON.stringify(r[Symbol.split]("abc")) + "|" + log.join(","));',
    ),
    (
        "split:limit-is-touint32-not-a-clamp",
        # `limit` is `ToUint32` (§22.2.6.14 step 12), so -1 means 4294967295 and 2**32 means
        # zero. A clamp that maps negatives to zero gets both of these backwards.
        'print(JSON.stringify("a1b2c".split(/(\\d)/, -1)) + "|" +'
        ' JSON.stringify("a1b2c".split(/(\\d)/, 4294967296)) + "|" +'
        ' JSON.stringify("a1b2c".split(/(\\d)/, NaN)) + "|" +'
        ' JSON.stringify("a1b2c".split(/(\\d)/, 1.9)));',
    ),
    (
        "split:exec-is-taken-from-the-clone-not-the-receiver",
        # `exec` is *not* copied from the receiver: step 9 builds a clone through
        # SpeciesConstructor and every match comes from `RegExpExec` on that clone. So an
        # own `exec` on the receiver is invisible to `@@split`, while one on a subclass's
        # prototype is not — the two halves of this probe pin both directions down.
        'var seen = 0; var r = /(?:)/; r.exec = function () { seen++; return null; };'
        ' class R extends RegExp { exec(s) { R.calls++; return super.exec(s); } } R.calls = 0;'
        ' print(JSON.stringify("".split(r)) + "|" + seen + "|" +'
        ' JSON.stringify("".split(new R("x"))) + "|" + R.calls);',
    ),
    (
        "split:lastindex-is-written-through-the-clone",
        # Step 14.a writes `lastIndex` on the *clone* before every `exec`, and step 14.c.vii
        # resumes the scan at `p` (the end of the previous match), not at the match's end.
        # A subclass's prototype-level `exec` is the only way to observe those writes.
        'var seen = []; class R extends RegExp {'
        ' exec(s) { seen.push(this.lastIndex); return super.exec(s); } }'
        ' print(JSON.stringify("abc".split(new R("b"))) + "|" + seen.join(","));',
    ),
    (
        "split:flags-are-read-and-y-appended",
        # Step 8 appends `y` when absent, and `unicodeMatching` comes from the flags
        # *string*. `u` decides whether AdvanceStringIndex steps one or two units.
        'var n = 0; var r = /a/;'
        ' Object.defineProperty(r, "flags", { get: function () { n++; return "g"; } });'
        ' print(JSON.stringify("abc".split(r)) + "|" + n + "|" +'
        ' JSON.stringify("\\u{1F600}a\\u{1F600}".split(/\\u{1F600}/u)));',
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
    'replace:routes-through-exec':
        'abc|1',
    'replace:exec-result-is-honoured':
        'aXd',
    'replace:exec-null-means-no-match':
        'abc',
    'replace:exec-return-type-is-checked':
        'TypeError',
    'replace:replacement-coerced-before-flags':
        '["repl","flags"]',
    'replace:global-comes-from-the-property':
        '["baa","baa","baa","baa","baa"]',
    'replace:global-resets-lastindex':
        'bb|0',
    'replace:non-global-keeps-lastindex':
        'ab|2',
    'replace:unicode-not-read-when-not-global':
        'ok:X',
    'replace:unicode-read-when-global':
        'threw:boom',
    'replace:empty-match-advances-by-code-point':
        '"-𝌆-"',
    'replace:function-arguments':
        '["1","1",1,"a1b"]',
    'replace:function-that-matches-nothing-still-called':
        'Zb|1',
    'replace:dollar-substitutions':
        '["a[b]c","a[b]c","aac","acc","a$c","ab"]',
    'replace:unnamed-dollar-is-literal':
        '["$<y>b","$<y>b"]',
    'replace:capture-coercion-throws':
        '["g","group boom"]',
    'replace:unmatched-named-group-is-empty':
        '["","cd","cd"]',
    'replace:groups-from-the-result':
        '<INVENTED>',
    'replace:get-flags-err-still-throws-when-unused':
        'flags boom',
    'replace:non-object-this-is-a-typeerror':
        'TypeError',
    'split:limit-is-touint32-not-a-clamp':
        '["a","1","b","2","c"]|[]|[]|["a"]',
    'split:exec-is-taken-from-the-clone-not-the-receiver':
        '[]|0|[""]|1',
    'split:empty-subject-probes-exec-once':
        '[]|1|[""]',
    'split:lastindex-is-written-through-the-clone':
        '["a","c"]|0,1,2',
    'split:flags-are-read-and-y-appended':
        '["","bc"]|1|["","a",""]',
    'split:routes-through-species-and-exec':
        '["a","c"]|ctor',
    'dispatch:subclass-override-is-reached':
        'override:abc',
    'dispatch:replace-and-split-still-route':
        'aXbX|["a","b",""]',
}




# Probes that are known to fail today, with the reason. A declared gap that *starts*
# passing is an error ("STALE"), because a gap list nobody prunes stops describing the tree
# — the same discipline as `host-gaps.py`'s `GAPS` and `lang-diff.py`'s `skip` entries.
#
# **It is empty, and that is the point.** `@@split` was the last declared gap in the
# `Symbol.*` family: it scanned with the compiled matcher instead of cloning through
# SpeciesConstructor and calling `RegExpExec` on the clone (§22.2.6.14). `@@replace` had
# the same shape of bug (40 failing test262 cases) and was fixed first. If a new gap is
# added here, it needs a reason and a count, the way those two had.
GAPS = {}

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
    stale = []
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
        if name in GAPS:
            if ok and answer == want:
                stale.append(f"{name}: now passes — drop it from GAPS")
                print(f"  STALE {name}: {GAPS[name]}")
            elif VERBOSE:
                print(f"  gap  {name}: {GAPS[name]}")
            continue
        if ok and answer == want:
            if VERBOSE:
                print(f"  ok   {name}: {want}")
            continue
        problems.append(
            f"{name}: want {want!r}, got {answer!r}" + (f" ({detail})" if detail else "")
        )
        print(f"  FAIL {name}: want {want!r}, got {answer!r}")

    known = len(GAPS)
    print(
        f"\nregexp-dispatch: {checked - known} must + {known} known gaps; "
        f"{'green' if not problems and not stale else 'RED'}"
    )
    for line in stale:
        print(f"STALE  {line}")
    for line in problems:
        print(f"FAIL   {line}")
    return 0 if not problems and not stale else 1


if __name__ == "__main__":
    sys.exit(main())
