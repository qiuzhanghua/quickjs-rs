# Compatibility and the 1.0 question

What this project promises, what it explicitly does not, and which crates the promise is
about. Written because a version number is a promise, and a promise nobody wrote down is one
nobody can rely on.

## Is this 1.0?

**The 1.0 API is frozen as of 2026-12-23, and 1.0.0 was released on that date.** The
frozen baseline is [`api-surface.txt`](api-surface.txt): **4197 promised
items**, SHA-256
`401a7a70389ef515392dffda69b562a77ed70c1f8a481818f7a50db29d90d84b` (at the 1.0.0 cut it was
`b7028bf1…` with 4194; S1.4 was `2ead0513…`). The freeze took effect
that day; **there is no further quiet period to wait out**. Additions remain allowed, but
removing, renaming, or tightening a promised item now needs a major version.

The frozen count was **4194** at the 1.0.0 cut (SHA-256 `b7028bf1…`). One post-1.0 addition
was approved and made under the "additions remain allowed" rule above: P5 S1.4 added
`Gc::try_new`, `GcAllocError` and its two variants (4194 → 4197 promised; the internal half
grew 1180 → 1230 with the `#[doc(hidden)]` `try_*` constructors the engine routes through;
`intl402` fixes after the test262 pin swap added 13 more internal items in `quickjs-intl`,
1230 → 1243, all `#[doc(hidden)]`). Nothing promised was renamed, removed or tightened.

The engine is not the reason 1.0 waited. Both test262 suites are effectively complete —
`test/built-ins` **18497/18506** and `test/language` **23893/23895** on the test262 pin the
baseline is measured on (`3bdf15a6`, swapped from `380d42b7` on 2026-12-29; at the 1.0.0 cut it
was 18406 and 23740 on `380d42b7`). The 9 + 2 runnable failures all come from files that pin
brought in and the C reference fails the same ones (see
[`test262-status.md`](test262-status.md) §4.73) — and the C ABI is 223 `extern "C"`
exports with a per-symbol verdict: the reference's 211 `JS_*` symbols, plus 11 `js_*` allocator
entry points and `JS_IsException`. What used to hold 1.0 back — naming the promised surface and
deciding what to do about one non-functional measurement — is resolved below. The release
chain has been run and verified; its evidence is recorded below and in
[`handoff.md`](../handoff.md).

### What was left at the 1.0 review

The 1.0 review left five closure items. All five are closed as of 2026-12-23; the release
itself was **authorized and completed on 2026-12-23**. Verification is recorded below.

1. **The `pub` surface is named, measured, gated, and frozen. — closed 2026-12-23.**
   [`api-surface.txt`](api-surface.txt) is the surface, computed by
   `scripts/api-surface.py` from rustdoc's JSON and checked by `scripts/check.sh`. Whatever a
   number here says, that file is the truth. The freeze applies to those promised items
   immediately; it does not wait for another quiet release.

   **The numbers this item used to carry were wrong**, and the way they were wrong is the
   argument for the gate: it said "1323 `pub` items, 75 `pub` enums across the six 1.0 crates",
   and 1323 is exactly the sum of the *other five* — `quickjs-pure`, the crate almost everyone
   embeds, was missing entirely. `quickjs-pure` and `quickjs-capi` both declare
   `[lib] name = "quickjs"` (the C ABI needs `libquickjs.so`), so `cargo rustdoc` wrote both to
   `target/doc/quickjs.json` and the second run overwrote the first. The script now exports per
   **package** and moves each JSON out immediately, so that cannot recur, and `--check` fails
   when the snapshot and the code disagree in either direction.

   The two scope decisions are recorded in the snapshot:

   | crate | promised | internal |
   |---|---|---|
   | `quickjs-pure` | 1615 | 124 |
   | `quickjs-intl` | 1313 | 13 |
   | `quickjs-compile` | 597 | 356 |
   | `quickjs-capi` | 284 | 375 |
   | `quickjs-parse` | 241 | 368 |
   | `quickjs-regexp` | 98 | 7 |
   | `quickjs-gc` | 49 | 0 |
   | **total** | **4197** | **1243** |

   `quickjs-intl` joined the snapshot with M14. It is the one crate allowed third-party code
   (ICU4X, plus `temporal_rs`) and **both of its features are off by default**, so its 1313
   promised items are a surface an embedder opts into, not something the engine now pulls in.

   **What the freeze permits:** adding a `pub` item or an inherent impl, adding a variant to a
   `#[non_exhaustive]` enum, documentation-only changes, and behaviour fixes that move toward
   the specification. Additions grow the snapshot and must be re-recorded by the gate; they do
   not lift the freeze on anything already listed. **What it forbids without a major version:**
   removing or renaming a promised item, adding a required argument, tightening a bound,
   changing a returned error type, or adding a variant to an enum not marked
   `#[non_exhaustive]`. The C ABI has the same rule — see “The C ABI” below.

   The `internal` half is the engine's mechanics: the AST (`js_parse::ast`, 318 items — a
   frozen AST would mean "this language will never gain syntax"), the instruction set
   (`js_compile::opcode`), the compiler's state machine, the VM's `Insn`/`Fused`, and in
   `quickjs-capi` everything that is not the C layout itself — `cdefs` (struct offsets the
   caller's compiler bakes in) and `jsvalue` (the NaN-boxed 8-byte encoding) stay promised;
   the sixteen modules implementing them do not.

   The mechanism is `#[doc(hidden)]`, and it is deliberately *not* `pub(crate)`: these types
   appear in signatures the promise needs (`Context::eval_bytecode` takes `js_compile::bytecode`'s
   output, `JsObject::reference` answers a `RefTarget`), so making them private would have
   turned those methods private too — a real break. Hidden modules keep the code compiling and
   withdraw only the promise. Roots that must stay nameable were re-exported at the crate root
   first, which is what the `pub use` lines in each `lib.rs` now do.
2. **NFR-2 ③ is formally waived as a 1.0 gate. — decided 2026-12-23; it did not pass.**
   NFR-2 ① is met at its 2026-12-21 floor of 0.10× (14/14), ② was abandoned on 2026-12-21, and
   the 0.15× stage of ④ is met. The only unmet measurement is ③, “no case falls below its
   recorded baseline”. The v0.29.19 acceptance recorded `dispatch:empty-loop` 0.75× (baseline
   0.92×), `call:recursion` 0.16× (0.20×), and `string:concat` 0.60× (0.76×); three of fourteen
   fell below the 15% tolerance and `bench.sh --assert` exited 4. Rebuilding the v0.29.18 tag on
   the same machine put `dispatch:empty-loop` at 0.76×, and v0.29.19 changed no engine source.
   So the evidence does not show a v0.29.19 engine regression, but **the recorded baselines are
   not reproducible on this machine** and this document does not claim “no regression”.

   The decision is a formal exemption, not a rewrite of the result: ③ is no longer a 1.0 gate,
   remains diagnostic, and the failed measurements stay in the history above. The rationale —
   including the 2026-12-16 dispatch-shape spikes and the architectural gap that remains — is
   in [`requirements.md`](requirements.md) §4. `bench.sh --assert` still exits 4; the gate
   waiver does not change what that script measures.
3. **`Date.prototype.toTemporalInstant` is implemented. — closed 2026-12-23.**
   It was the eight-case gap in the experimental `test/built-ins` run. The method is installed
   only when the `temporal` feature is compiled in and `--experimental` enabled the namespace,
   so a default build and a default runtime still do not expose it. It reads the Date's
   `[[DateValue]]` (a non-Date or non-object receiver is a `TypeError`), rejects an invalid Date
   with a `RangeError`, converts the integral millisecond value to `epochNanoseconds` exactly,
   and returns a `Temporal.Instant`. The eight dedicated test262 cases pass. This adds no Rust
   API: the helper is `pub(crate)` and the `pub` surface snapshot is unchanged.
4. **The scope exclusions name `decorators` and `tail-call-optimization`. — closed
   2026-12-23.** Both are explicitly **not promised for 1.0**, alongside the items in “What is
   not promised” below. Neither is claimed by the conformance figures; a feature being present
   in a proposal suite is not a 1.0 commitment.
5. **The release chain ran and was verified. — authorized and closed 2026-12-23.**
   Release commit `0345967`, annotated tag `v1.0.0`, and GitHub release
   <https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.0> are in place. All seven
   crates published at `1.0.0`, and a clean-install smoke using those crates (pinned to
   `=1.0.0`, no path dependencies) passed for `quickjs-pure`, `quickjs-capi`, and
   `quickjs-intl`; cargo metadata resolved every `quickjs-*` package from crates.io. Closing
   items 1–4 was not itself the authorization; the go-ahead came separately and explicitly.

The follow-up `1.0.1` release (2026-12-23) is a documentation-only patch. Release commit
`8147aae`, annotated tag `v1.0.1`, and GitHub release
<https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.1> are in place; all seven
crates published at `1.0.1`. It carries the corrected crate READMEs and bench record into the
published packages. It changes no API, C ABI, engine semantics, or test262 numbers; the
`1.0.0` evidence above remains the record for condition 5.

The `1.0.2` release (2026-12-25) is the P5 S1.3 allocation-failure patch. Release commit
`f7c00b3`, annotated tag `v1.0.2`, and GitHub release
<https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.0.2> are in place; all seven
crates published at `1.0.2`. It makes the script-scaled allocations of C2–C10 (dense array
elements, property table, `Map`/`Set` entries, string payloads, lexer/parser, compiler,
RegExp compile/captures, batch temporary arrays, call frames/argument tables) fail as a
catchable `InternalError: out of memory` instead of aborting the host. `Gc::new` (C1) and
C11/C12 remain declared abort boundaries — see
[`s1-allocation-inventory.md`](s1-allocation-inventory.md). It changes no promised API
(**4194** promised items, unchanged; the internal half grew 1125 → 1180), no C ABI (223
exports), and no test262 number; the `1.0.0` evidence above remains the record for
condition 5.

The `1.1.0` release (2026-12-29) is the P5 wrap-up **minor**: it adds public API — `js_gc::Gc::try_new`
and `#[non_exhaustive] GcAllocError` (approved separately in
[`api-proposal-gc-try-new.md`](api-proposal-gc-try-new.md)) — plus the overflow storage for
large-index arrays, two engineering gates, and seven test262 fixes from the re-pin trial (the
pin stays `380d42b7`). A minor is what the promise above allows here: the 1.0 compatibility rule
forbids *removing, renaming or tightening* promised items without a major version, and this
release changes none of the 4194 promised items from 1.0.0 — it only adds. The promised count is
now **4197** and the internal half 1230 (was 1180); the C ABI is still 223 exports, and the
test262 numbers are unchanged from `1.0.2`. `Gc::new` (C1) and C11/C12 remain declared abort
boundaries. Release commit `907effd`, annotated tag `v1.1.0`, and GitHub release
<https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.0> are in place; all seven crates
are published at `1.1.0` and a clean-install smoke passed
(see [`../handoff.md`](../handoff.md)).

The `1.1.1` release (2026-12-30) is a **patch**: the test262 pin moves from `380d42b7` to
`3bdf15a6` with both baselines re-recorded (`test/built-ins` 18497/18506, `test/language`
23893/23895 — the 11 runnable failures are all in new files and the reference implementation
fails the same ones), plus the 29 failures that pin exposed (15 `intl402`, 14
`built-ins/Temporal`: `[[BoundFormat]]` caching, the `islamic` calendar annotation rejected on
Temporal's IXDTF string path, split legacy zones compared by name in
`ZonedDateTime.prototype.equals`, exact-decimal `ToIntlMathematicalValue` for `PluralRules`
and `NumberFormat`, `PlainTime` ambiguity re-judged against the date grammar, `Duration.from`
rejecting out-of-`i64::MAX` components and repeated/out-of-order designators, required-field
`TypeError` before range validation). A patch is what the promise allows: **no promised item
changed** (4197, as in 1.1.0), the C ABI is still 223 exports, and the new surface is 13
`#[doc(hidden)]` internal helpers (internal 1230 → **1243**). Behaviour moving towards the
specification is not a breaking change — see "Behaviour changes" above. Records and the
per-case classification are in [`test262-status.md`](test262-status.md) §4.73–§4.75. Release
commit `bf70c2d`, annotated tag `v1.1.1`, and GitHub release
<https://github.com/qiuzhanghua/quickjs-rs/releases/tag/v1.1.1> are in place; all seven crates
are published at `1.1.1` and a clean-install smoke passed
(see [`../handoff.md`](../handoff.md)).

The older NFR-9 debug-surface item is closed as well: `-T`/`--trace` was wired to
the heap in v0.17.45, and `qjs --dump-bytecode` (v0.17.48) is the bytecode disassembly.
It prints the reference compiler's own text, and
`crates/quickjs-cli/tests/dump_bytecode.rs` compares it against `qjsc-dump` byte for byte.
It is **absent from `--help`** (that text is asserted identical to the reference, which has
no such flag — same rule as `--module-name`, see below), and it is not byte-identical to
the reference everywhere: see "what the bytecode dump disagrees about" at the end of this
file.

## The crates, and what each one is for

The initial 1.0 release was `1.0.0` on 2026-12-23; the current release is `1.1.1`.

| crate | current release | what it is |
|---|---|---|
| [`quickjs-pure`](https://crates.io/crates/quickjs-pure) | **1.1.1** | the engine; the crate almost everyone wants |
| [`quickjs-capi`](https://crates.io/crates/quickjs-capi) | **1.1.1** | the C ABI, for hosts written in C or bound from Go/Python |
| [`quickjs-regexp`](https://crates.io/crates/quickjs-regexp) | **1.1.1** | `RegExp`; usable alone, and the reason the compiler can validate a literal |
| [`quickjs-parse`](https://crates.io/crates/quickjs-parse) | **1.1.1** | lexer, AST and parser |
| [`quickjs-compile`](https://crates.io/crates/quickjs-compile) | **1.1.1** | AST to bytecode |
| [`quickjs-gc`](https://crates.io/crates/quickjs-gc) | **1.1.1** | reference counting with cycle collection |
| [`quickjs-intl`](https://crates.io/crates/quickjs-intl) | **1.1.1** | the locale and `Temporal` data layer; the one crate allowed a third-party dependency, and **both features are off by default** |
| `quickjs-host` | no — not published | the `std`/`os` module layer of the CLI |
| `quickjs-aot` | no — not published | ahead-of-time bytecode, unfinished |
| `quickjs-cli` | no — not published | the `qjs` stand-in |
| `quickjs-conformance` | no — not published | the test262 runner and the differential harnesses |

The seven published crates are the ones the promise covers. The four unpublished ones are in
the workspace and are free to change.

## What each kind of stability means here

Two surfaces, and they are independent: a program can embed the Rust API, or link the C ABI,
and each has its own promise.

### The Rust API

- **Minimum supported Rust version: 1.100**, declared as the workspace `rust-version` and used
  by CI. A future increase is a compatibility event and is recorded here.
- **Semver from 1.0.** A breaking change to a `pub` item is a major version. The 0.x minors
  carried breaking changes and remain outside the 1.0 promise.
- **What counts as breaking**: removing or renaming a `pub` item, adding a required argument, a
  new `pub` enum variant on an enum with no `#[non_exhaustive]`, tightening a bound, changing a
  returned error type.
- **What does not**: adding a method, adding a newtype, adding an inherent impl, adding a
  variant to a `#[non_exhaustive]` enum, or fixing behaviour to match the specification. The
  last one is the interesting case and is addressed below.
- **Behaviour changes are not breaking changes.** This crate's purpose is agreement with
  ECMAScript; when the engine disagrees with the specification, the engine changes. A program
  that depended on the wrong answer is the thing that was broken.

#### Which enums are `#[non_exhaustive]`, and why the rest are not

Thirty-eight of the promised enums carry it (32 when the snapshot was first cut; six more
since — the newest is `js_gc::GcAllocError`, added with `Gc::try_new` in P5 S1.4); the
snapshot records which
(`[non_exhaustive]` in `api-surface.txt`). The split is not "mechanical versus important" —
it is **whether a caller can act on a variant it has never heard of**:

- **Marked: the variant is a report.** `js_gc::GcAllocError` (`BoxAllocation` /
  `HeapRegistry` — a caller that has to name a failure is deciding what to log, not what to
  run), `js_parse::TokenKind`, `Punct`, `Keyword`,
  `js_compile::Opcode`, `js_compile::bytecode::Constant`, `quickjs::Error`,
  `quickjs::interp::Job`… A caller switches on these to describe or classify what the engine
  did, and an unrecognised case has an honest default (`_ => "unknown"`, `_ => return Err`).
  The project grows these routinely, so promising their closure would make every new token
  kind a major version.
- **Not marked: the variant is an instruction.** `quickjs::Turn` is the host's event-loop
  contract — `Ran`, `Done`, `Wait(delay)`, `Poll(timeout)` — and the host has to *do*
  something different for each; a `_` arm there would silently drop a scheduling decision.
  Same for `EvalError` (the C API must decide what to throw), `Signal` (`Throw` or
  `OutOfMemory` become different exceptions), `PromiseStatus` and `PropertyKey` (mapped to C
  enum codes and property tables), `ElementType` (mapped to `JS_TYPED_ARRAY_*`),
  `AllocEvent` (the `-T` trace prints every event), and `js_compile::OpFormat`/`Atom`/
  `FunctionKind`/`ExportEntry`, which the engine's bytecode decoder matches exhaustively —
  a new format there must fail to compile, not fall through. `cdefs::CFunctionEnum` is
  `#[repr(i32)]` and its discriminant *is* the C ABI, and `Value`/`ObjectKind` are excluded
  for the opposite reason: their variant set is ECMAScript's own semantics, so a new one
  should be a major version.

That last group is why this could not be done by adding the attribute everywhere: the
compiler rejected six exhaustive matches inside the workspace, and each rejection was the
question "should a new variant be handled here?" with the answer *yes*.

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
- **The 223 export count is exact.** It is the reference's 211 `JS_*` export symbols, plus 11
  `js_*` allocator entry points and `JS_IsException` (the header's `static inline` helper,
  exported for Rust callers and the one entry the reference need not export). The table in
  `crates/quickjs-capi/tests/symbols.rs` pins all 223.
- **Per-symbol behaviour is pinned in `crates/quickjs-capi/tests/symbols.rs`** — 196 exact, 17
  partial, 10 present and refusing. The three counts are in that table, and a test fails when
  a symbol lacks a row or a row outlives its symbol. `JS_AddIntrinsicIntl` /
  `JS_AddIntrinsicTemporal` are in the *exact* group since v0.23.0: they answer `0` and open
  the namespace when the `intl` / `temporal` feature is compiled in, `−1` when it is not.
- **A `partly` or `no` verdict may improve** — a partial implementation becoming exact is not a
  breaking change for a host, because the host was already handling the subset.

### What is not promised

- **`Intl` and locale data — in a default build.** `intl` is a compile-time feature and it is
  off by default, and a build that has it still answers `typeof Intl === "undefined"` until
  `--experimental` is passed. That two-switch shape is copied from the reference, which is
  `CONFIG_TEMPORAL_INTL=y` plus a runtime flag for the same reason. So a plain `cargo build`
  has no database and `toLocaleString` is `toString`, and no patch will change that — turning
  the feature on is the only way to get it. **With `--features intl` the namespace is real**:
  the ten constructors (`Collator`, `DateTimeFormat`, `DisplayNames`, `DurationFormat`,
  `ListFormat`, `Locale`, `NumberFormat`, `PluralRules`, `RelativeTimeFormat`, `Segmenter`),
  `Intl.supportedValuesOf`, and the locale-sensitive `String`/`Array`/`Date`/`TypedArray`
  methods that delegate to them. `Intl`, `Locale` and `supportedValuesOf` landed in v0.20.0,
  `NumberFormat` in v0.21.0, five formatters in v0.22.0, the last three in v0.24.0, and
  `Intl.Locale`'s `Intl.Locale-info` methods — `getCalendars`, `getCollations`,
  `getHourCycles`, `getNumberingSystems`, `getTextInfo`, `getTimeZones`, `getWeekInfo` — in
  v0.25.0. The locale data is ICU4X `compiled_data` — statically linked, no runtime files,
  no C. M14's E and F phases are closed: `Segmenter` **77/77**, `DisplayNames` **56/56**,
  `DurationFormat` **110/110**, and `intl402` at **3416/3425** (9 failures on the current
  test262 pin `3bdf15a6`; the pin swap first landed at 3402/3425 with 23, the 15 it brought
  are fixed — see [`test262-status.md`](test262-status.md) §4.74; at v0.25.0 it was 3386/3394
  with 8 failures on `380d42b7`).
  What is *still* not promised is the original **8** CLDR-data gaps, and every one of them is a
  piece of CLDR data ICU4X 2.4 does not ship rather than a wrong answer:
  `NumberFormat.prototype.formatRange{,ToParts}` **3** (no number-range patterns: separator,
  `~{0}`, affix collapsing); `DateTimeFormat.prototype.formatRange{,ToParts}` on a pair of
  Temporal objects **2** (ICU4X's time-range pattern drops `second` when only the hour
  differs); `Locale.prototype.getCalendars/region-priority` **1** (only the *first* entry of
  `calendarPreferenceData` per region is shipped, so the list cannot distinguish two regions);
  `Locale.prototype.getTimeZones` **2** (no region→zone table anywhere in ICU4X).
  Three of the seven `Locale-info` methods answer a **shorter list than CLDR would** for the
  same reason, never a wrong one, and `getTimeZones` answers `undefined`.
  Those are listed with their reasons in [`test262-status.md`](test262-status.md) §2.1 — they
  are runnable failures, counted and reported, not hidden. One more joined them on the pin
  swap: `Locale.prototype.getNumberingSystems/selected-outputs` **1** (`ar`'s default
  numbering system; the reference fails it too). The other 15 intl402 failures the pin swap
  brought (5 new string-form `islamic` calendar assertions in old files, 6 new-file tests the
  reference also fails, 4 new-file tests only this engine failed) were fixed on 2026-12-29
  (§4.74), so the remaining set is those 9. They are not part of the promise either way.
- **`Temporal` — the same two switches.** `temporal` is a compile-time feature, off by
  default, and the namespace needs `--experimental` at run time; the reference does not build
  it by default either. With both on it is implemented rather than stubbed — the whole
  `Temporal` namespace: `Instant`, `Now`, `Duration`, the five `Plain*` types and
  `ZonedDateTime` (**M13 A–F, v0.23.0**), with `test/built-ins/Temporal` at **4617/4628** and
  `test/intl402/Temporal` at **2071/2071** on the current pin `3bdf15a6` (the v0.23.0–v0.25.0
  record on `380d42b7` was **4626/4626** and **2051/2051**, i.e. **6677/6677 = 100%**, against
  the reference's 6664; the pin swap added test files and assertions, the 8 intl402/Temporal
  failures it landed with are fixed in [`test262-status.md`](test262-status.md) §4.74 — the
  25 in `built-ins/Temporal` are enumerated in §4.73, and 14 of them are fixed in §4.75 — the
  11 left all fail identically under the reference). The last one,
  `Duration.prototype.toLocaleString`, went green with `Intl.DurationFormat` in v0.24.0.
  `Date.prototype.toTemporalInstant` joined on 2026-12-23 under the same two switches; it is
  the Date-side entry point, not part of the `Temporal` namespace. Because it is a feature,
  the default-build test262 numbers still skip all **4636** feature-gated cases (**4628** under
  `Temporal` plus the eight Date method tests), which is one of the reasons
  [`test262-status.md`](test262-status.md) §2.1 reports those two suites per area instead of as
  a percentage: unlocking a feature moves the denominator, not the engine.
- **`Atomics` and `SharedArrayBuffer`.** This engine is single-threaded; there is nothing to
  wait on. These are the two real losses against the reference and they are permanent.
- **`ShadowRealm`**, `regexp-duplicate-named-groups`, `import-bytes`, the
  source-phase-imports proposal, **`decorators`**, and **`tail-call-optimization`**: outside
  the 1.0 target. Decorators and tail-call optimization are explicit 1.0 scope exclusions,
  not pending work hidden behind a test262 skip.

  The **immutable-`ArrayBuffer` proposal** is *not* in that list any more
  (v0.18.1). `ArrayBuffer.prototype.immutable`, `sliceToImmutable` and `transferToImmutable`
  exist, `IsImmutableBuffer` is enforced on every write path — `TypedArray` element stores,
  `[[Set]]`/`[[DefineOwnProperty]]`/`[[GetOwnProperty]]` on an index, `DataView` setters, and
  `setFromBase64`/`setFromHex` — and the C ABI exposes `JS_IsImmutableArrayBuffer` /
  `JS_SetImmutableArrayBuffer` for real rather than as a stub that always said "no". All 55
  of the proposal's test262 cases pass. `import-bytes` is listed separately because its five
  tests are only readable once the proposal's immutable buffers exist, but `CreateBytesModule`
  itself is a different proposal and is still absent.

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

- `test/built-ins` — the standard library, **99.95%** of what the runner can execute
  (18497/18506; 9 runnable failures, every one of them a new file that the C reference fails
  the same way);
- `test/language` — the language itself, **99.99%** (23893/23895; 2 runnable failures, the
  label-set test the C reference also fails); what is left is the skip list, and every
  entry on it has a reason (see [`test262-status.md`](test262-status.md) and the v0.17.44
  section of the changelog).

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

## What the bytecode dump disagrees about

`qjs --dump-bytecode` prints the reference's own `js_dump_function_bytecode` format, and
`crates/quickjs-compile/tests/disasm_diff.rs` compares our compiler's output against a
`-DDUMP_BYTECODE=1` build over ~450 programs. Two differences are known and deliberate, so
that a reader who diffs a dump by hand knows which ones are old news:

1. **A method whose body uses `this`.** The reference materialises `this` into a local at
   function entry (`locals: 0: var this` / `push_this` / `put_loc0 this` / `get_loc0 this`),
   because in its model `this` must be a binding that a closure or an `eval` can capture. Ours
   reads it straight from the frame (`push_this` at the use site), which is this engine's own
   frame design and not a semantic difference: `test/language` passes every runnable test
   except the two new label-set cases the reference fails as well, including all the
   method/`this`/closure cases.
2. **A hidden local's name.** Where a top-level `finally` saves the completion value, we park
   it in a local named `<finally.ret>`; the reference uses a second local also called `<ret>`.
   The instructions are identical, and the name stays because `completion_slot()` finds the
   real `<ret>` *by name* — two locals with that name would make the lookup ambiguous.

Neither is a wrong answer. A difference that **is** a wrong answer is not on this list;
`try`/`catch` was on it for one afternoon in v0.17.48 — the reference resets the hidden
completion slot when entering a `catch` block, we did not, and
`eval("try { 1; throw 2 } catch (e) { }")` therefore answered `1`. Comparing a dump against
the reference is what found it, and the case is now in `disasm_diff.rs` so it cannot come
back quietly.
