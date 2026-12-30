# quickjs-regexp

A regular expression engine written from scratch, as used by [`quickjs-compile`] and
[`quickjs-pure`].

It has **no dependencies**, and that is why it is its own crate rather than a module inside
the interpreter. A `/…/u` literal is an *early error* when the pattern is invalid (the spec
says so for `RegularExpressionLiteral`), so the compiler has to be able to check one while it
is still parsing. The compiler sits below the interpreter and so cannot reach the
interpreter's code; both reach this crate instead.

```toml
[dependencies]
quickjs-regexp = "1.1.1"
```

## How much of `RegExp` works

<!-- generated:capability -->
| | measured | value |
|---|---|---|
| test262 `RegExp` | runnable | **1864/1872** (99.57%) |
| intrinsic surface | properties the reference has, engine-wide | **802/802** in scope |

The one `RegExp` feature the suite skips, and why it is skipped rather than
counted as a failure:

| feature | test262 cases |
|---|---|
| `regexp-duplicate-named-groups` | 15 |

Skipped, not passed: a duplicate group name across alternatives is still rejected
here, so the negative cases in that set would pass for the wrong reason and the
positive ones cannot pass at all. Un-skipping it is a feature, and until it lands
the count says so. Every other skipped case in the suite belongs to an unrelated
area and is listed in `docs/capability-report.md`.
<!-- /generated:capability -->

`RegExp` is one area where the count is nearly complete rather than representative: the suite
has no case the engine cannot run. The 8 failures are one new proposal,
`regexp-buffer-boundaries` (`\A`, `\z`, `\Z`), which is not implemented here **or** in the C
reference the compatibility target is pinned to — they are counted, not skipped. Everything
else passes, including the parts that are easy to skip — `lookbehind`, `v`-mode set algebra,
the string properties, and the `d`-flag match indices.

## The parts that are not obvious

**Input is `&[u32]`, not `&str`.** A JavaScript string may contain an unpaired surrogate:
`String.fromCharCode(0xD800)` is one code unit long and perfectly legal. `\p{Cs}` has to
match it, and no Rust `char` can hold it. Matching therefore works on code points, and the
caller supplies them; the engine never converts the text itself.

**A lookbehind is matched backwards, because the spec compiles it that way.** §22.2.2.1's
`CompilePattern` takes a *direction*, and a lookbehind body is compiled with `-1`. That is
not an implementation detail — it decides which iteration a capture keeps and which
decomposition of the body the matcher prefers. `(?<=(b+))c` on `"abbbbbbc"` leaves
`"bbbbbb"`, not `"b"`, because reading right to left lets the greedy `b+` run to the far
end. The same single parameter makes `(?<=\1(\w+))c` work: matched right to left, the group
is filled before the backreference is reached. Treating the direction as a parameter of the
matcher, rather than as a flag, is what removed three special cases that used to approximate
it.

**Case folding is a table from the UCD, not `to_lowercase`.** §22.2.2.9 `Canonicalize` says:
if `CaseFolding.txt` provides a *simple or common* mapping for the character, apply it;
otherwise return the character. That is `scripts/gen-case-folding.py`, which reads only the
`C` and `S` statuses — the `F` (full) mappings are multi-character and deliberately not used,
because applying them would make `/ß/iu` match `"ss"`, which is not what the step says. Using
Rust's `to_lowercase` instead is wrong in both directions: it expands `İ` to two code points,
and it leaves `U+1FD3` distinct from `U+0390` even though they fold to each other.

**Every property table is generated from the Unicode Character Database**, by
`scripts/gen-unicode-tables.py` — not from any test's expected output. Deriving tables from
the expectations they are meant to satisfy would make the tests agree with the data by
construction and prove nothing. The tables cover the `General_Category` values, `Script` and
`Script_Extensions`, and the binary properties the grammar permits, including the
*string-valued* ones (`Basic_Emoji`, `RGI_Emoji`), which match sequences rather than single
code points.

**The set of property names is closed.** `\p{Expands_On_NFC}` and `\p{Hyphen}` exist in the
UCD but are deprecated, `\p{Block=Adlam}` is not a property the grammar exposes, and
`\p{Greek}` (a bare script name) is not one either. All of them are `SyntaxError`s, which is
why the generator drops everything outside the grammar's list instead of harvesting whatever
it finds.

[`quickjs-compile`]: https://crates.io/crates/quickjs-compile
[`quickjs-pure`]: https://crates.io/crates/quickjs-pure
