# Compatibility and the 1.0 question

What this project promises, what it explicitly does not, and which crates the promise is
about. Written because a version number is a promise, and a promise nobody wrote down is one
nobody can rely on.

## Is this 1.0?

**Not yet, and the engine is not the reason.** The standard library is at 100% of test262's
`test/built-ins` and the C ABI is 223 symbols with a per-symbol verdict. What holds 1.0 back is
the part a version number actually describes: the `pub` Rust surface still moves, and 0.x
minor releases have made breaking changes to it more than once (a method signature taking a
`&JsObject` argument, for instance).

A 1.0 says "I will not break you in a patch or a minor". That is achievable, and the intent is
to say it — but only after the surface has been quiet for a while and the crates that are
supposed to be 1.0 are named. This document names them, so the decision is visible rather
than implied by whatever happened to be published last.

## The crates, and what each one is for

| crate | intended for 1.0 | what it is |
|---|---|---|
| [`quickjs-pure`](https://crates.io/crates/quickjs-pure) | **yes** | the engine; the crate almost everyone wants |
| [`quickjs-capi`](https://crates.io/crates/quickjs-capi) | **yes** | the C ABI, for hosts written in C or bound from Go/Python |
| [`quickjs-regexp`](https://crates.io/crates/quickjs-regexp) | **yes** | `RegExp`; usable alone, and the reason the compiler can validate a literal |
| [`quickjs-parse`](https://crates.io/crates/quickjs-parse) | **yes** | lexer, AST and parser |
| [`quickjs-compile`](https://crates.io/crates/quickjs-compile) | **yes** | AST to bytecode |
| [`quickjs-gc`](https://crates.io/crates/quickjs-gc) | **yes** | reference counting with cycle collection |
| `quickjs-host` | no — not published | the `std`/`os` module layer of the CLI |
| `quickjs-aot` | no — not published | ahead-of-time bytecode, unfinished |
| `quickjs-cli` | no — not published | the `qjs` stand-in |
| `quickjs-conformance` | no — not published | the test262 runner and the differential harnesses |

The six published crates are the ones the promise covers. The four unpublished ones are in the
workspace and are free to change.

## What each kind of stability means here

Two surfaces, and they are independent: a program can embed the Rust API, or link the C ABI,
and each has its own promise.

### The Rust API

- **Semver from 1.0.** A breaking change to a `pub` item is a major version. Today, pre-1.0,
  0.x minors have carried breaking changes and that is what the 0.x range means.
- **What counts as breaking**: removing or renaming a `pub` item, adding a required argument, a
  new `pub` enum variant on an enum with no `#[non_exhaustive]`, tightening a bound, changing a
  returned error type.
- **What does not**: adding a method, adding a newtype, adding an inherent impl, adding a
  variant to a `#[non_exhaustive]` enum, or fixing behaviour to match the specification. The
  last one is the interesting case and is addressed below.
- **Behaviour changes are not breaking changes.** This crate's purpose is agreement with
  ECMAScript; when the engine disagrees with the specification, the engine changes. A program
  that depended on the wrong answer is the thing that was broken.

### The C ABI

The ABI is the reference interpreter's, not ours, which changes what "stable" means:

- **The header is the reference's**, byte for byte from the include guard onward, shipped as
  `crates/quickjs-capi/include/quickjs.h` with its MIT notice. `tests/header.rs` fails if it
  ever drifts.
- **`JSValue` is 8 bytes, NaN-boxed, with reference counts at `payload - 4`.** This is frozen
  by the header itself: `JS_FreeValue` and friends are `static inline` and expand in the
  *caller's* translation unit, so C code compiled against the reference header decodes our
  values directly. It cannot be changed without breaking every existing binary, which is why
  it will not be.
- **The 223 exported symbols will not be removed or renamed.** Adding is allowed; subtracting
  is not.
- **Per-symbol behaviour is pinned in `crates/quickjs-capi/tests/symbols.rs`** — 194 exact, 17
  partial, 12 present and refusing. The three counts are in that table, and a test fails when
  a symbol lacks a row or a row outlives its symbol.
- **A `partly` or `no` verdict may improve** — a partial implementation becoming exact is not a
  breaking change for a host, because the host was already handling the subset.

### What is not promised

- **`Intl` and locale data.** No database is shipped; `toLocaleString` is `toString`. That is
  visible, and it is not going to be fixed by a patch.
- **`Temporal`.** Out of scope. The reference does not build it by default either.
- **`Atomics` and `SharedArrayBuffer`.** This engine is single-threaded; there is nothing to
  wait on. These are the two real losses against the reference and they are permanent.
- **`ShadowRealm`**, the immutable-`ArrayBuffer` proposal, `regexp-duplicate-named-groups`, and
  the source-phase-imports proposal: outside the target.

  `import defer` is *not* in that list any more, and neither is the module ordering it depends
  on. The phase, the deferred namespace object and the evaluation trigger are implemented, and
  **all 103** of the proposal's test262 cases pass. `module-code/top-level-await` is **251/251**:
  a module with a top-level `await` now parks in `~evaluating-async~` and is finished by
  `AsyncModuleExecutionFulfilled` rather than blocking its whole graph, and the order modules
  become ready in follows `[[AsyncEvaluationOrder]]`.

  What is still absent is `$262.AbstractModuleSource`, which keeps three runner-capability
  skips on the books. The static form of source-phase imports (`import source x from "m"`) is
  rejected, so its 243 tests continue to be judged "positive test + parser refusal =
  unsupported"; the *dynamic* form parses and rejects per §16.2.1.7.2.
- **A specific bytecode format.** `quickjs-compile`'s instruction set is not frozen; a new
  syntax form sometimes needs a new instruction. The serialized form is for the unfinished AOT
  milestone, not a stable interchange format.
- **Panic-freedom.** Not claimed. A malformed input should produce a `SyntaxError`, and the
  test suite looks for that, but no formal guarantee is made.

## Conformance, measured

The numbers that back all of the above are generated rather than transcribed:
[`docs/capability-report.md`](capability-report.md) is produced by
`scripts/gen-capability-report.py` from committed artifacts, and `scripts/check.sh` fails when
it is stale.

Two test262 suites are reported separately and never summed, because they are at very
different places and an aggregate would let the stronger one carry the weaker:

- `test/built-ins` — the standard library, **100%** of what the runner can execute;
- `test/language` — the language itself, **93.1%**, which is where the remaining work is.

Quoting only the first number would be true and misleading, which is why both are on every
page that quotes either.

## The reference this is compatible with

"QuickJS-compatible" is a claim about a moving target unless it names one. The ABI in
`quickjs-capi` targets **bellard/quickjs commit `3d5e064`, `VERSION` 2026-06-04**, recorded in
`scripts/oracle-pin.txt`:

- The 223-symbol table in `tests/symbols.rs` is pinned to that build's export list, and a test
  fails when the reference exports something the table does not name.
- The header is that release's, compared byte for byte.
- `scripts/setup-oracle.sh` fetches that commit — not `refs/heads/master` — and fails when the
  archive's `VERSION` disagrees with the pin. The differential harnesses
  (`scripts/m15-capi.sh`, `scripts/lang-diff.py`, `scripts/realworld.sh`) compare against it.

A later reference release may add symbols. Those are not a compatibility break — they are a new
surface, and adding them is a minor version.

## `--module-name`, and why it is not in `--help`

`qjs --module-name NAME file.js` registers the entry module under `NAME` instead of the path
it was read from. The bytes still come from `file.js`; only the name the module graph knows
them by changes.

It exists for tools, not for people. A test runner that has to evaluate a transformed copy of
a file — test262's runner prepends a harness and writes `<original>.js` next to its fixtures —
otherwise gets two module records for one module: the entry under the temp name, and a second
copy when the file imports *itself* by its original name. The observable consequence is a live
binding read through the self-import returning the copy that never changed
(`dynamic-import/imported-self-update`).

It is deliberately **absent from `--help`**, because that text is asserted byte-identical to
the reference's (`crates/quickjs-cli/tests/conformance.rs`) and documentation output is part
of a CLI's compatibility surface. A tool that needs it knows where to look; that is this
section.
