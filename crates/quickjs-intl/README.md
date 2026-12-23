# quickjs-intl

Locale data and `Temporal` semantics for the pure-Rust QuickJS port — ECMA-402 and the
`Temporal` proposal, on top of [`icu`] (ICU4X) and [`temporal_rs`].

[`icu`]: https://crates.io/crates/icu
[`temporal_rs`]: https://crates.io/crates/temporal_rs

This is the one crate in the workspace allowed to depend on third-party code that is not
the host syscall layer. Both constraints on it are checked by
`scripts/check-no-engine-deps.sh`:

1. **Off by default.** With no features, this crate is an empty rlib with an empty
   dependency tree.
2. **Pure Rust only.** No `cc`, `bindgen`, `*-sys` or `libc` anywhere in its tree — an
   assertion that covers transitive dependencies, so it is stricter than the rule it
   replaced.

## Features

| feature | brings in | for |
|---|---|---|
| *(none)* | nothing | the default |
| `intl` | `icu` | `Intl.*` |
| `temporal` | `temporal_rs` | `Temporal.*` |

## Status

**ECMA-402 and `Temporal` are implemented and ship from 1.0.0 onward.** Both features are off by
default; when the engine is built with `intl` and/or `temporal` and run with
`--experimental`, the corresponding JS surface is enabled. The plans and completion records
are in [`docs/m14-plan.md`](https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m14-plan.md)
for `Intl` and
[`docs/m13-plan.md`](https://github.com/qiuzhanghua/quickjs-rs/blob/main/docs/m13-plan.md)
for `Temporal`.

With no features this crate compiles to an empty rlib and its dependency closure is empty,
so the default engine build still pulls no third-party crate. Its implementation is not a
stub: the data and semantics are real, and the JS bindings stay behind the feature and
runtime switches above.

## Why not write it

The C reference does: `intl/` is 51,515 lines, of which `locale-data.c` is 33,393. Both
domains have pure-Rust implementations further along than a from-scratch port would get,
and both are used by shipping engines — `icu` by Firefox, `temporal_rs` by Boa and (per
its README) V8.

They are layered, not interchangeable: `temporal_rs` depends on the same version of six
`icu_*` crates, and neither can do the other's job. `Temporal`'s `toLocaleString` is the
seam — `temporal_rs` computes the date in a calendar, `icu::datetime` lays it out for a
locale.
