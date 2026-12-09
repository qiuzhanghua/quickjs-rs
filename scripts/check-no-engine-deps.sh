#!/bin/sh
# NFR-7, as an assertion rather than a promise.
#
# The requirement used to read "runtime zero third-party crates" and nothing checked it,
# which is the same as not having it.
#
# M14 changed the rule. `Intl` cannot be written without CLDR data and `Temporal` cannot be
# written without tzdata, and the reference implementation does not write them either — it
# vendors 1.13 MB of generated locale data in `intl/locale-data.c`. So "zero third-party
# crates in the engine" stopped being true the moment ECMA-402 entered scope. Rather than
# delete the requirement, it is replaced by three narrower ones that can each be checked
# separately:
#
#   1. The core crates (`gc`/`parse`/`compile`/`regexp`) still have an empty closure. An
#      embedder takes those and nothing else, and they must stay portable to anywhere.
#   2. **No C anywhere in the engine.** No `cc`, no `bindgen`, no `*-sys`, no `libc` — in
#      the transitive closure, not just in `Cargo.toml`. This is *stricter* than the old
#      rule, which only looked at the top level: a `-sys` crate that pulled in `libc` was
#      invisible before and is fatal now.
#   3. `quickjs-intl` (the one crate allowed third-party code) is **off by default**: with no
#      features its closure is empty, and a plain `cargo build -p quickjs-pure` pulls in
#      nothing.
#
# Plus the host layer's dependency whitelist, unchanged.
#
#   ./scripts/check-no-engine-deps.sh
set -eu
cd "$(dirname "$0")/.."

fail=0

# --- helper: third-party names in a `cargo tree` closure -----------------------------
#
# `-e normal` drops dev- and build-dependencies, which is what "what an embedder takes"
# means. Workspace crates are dropped by the `quickjs-` prefix; versions, `(*)` dedup marks
# and `(proc-macro)` annotations are stripped so the output is one bare name per line.
third_party() {
    cargo tree "$@" -e normal --prefix none 2>/dev/null \
        | grep -v '^quickjs-' \
        | sed 's/ v[0-9].*//' \
        | sed 's/ (\*)//' \
        | sed 's/ (proc-macro)//' \
        | sort -u \
        | sed '/^$/d'
}

# --- 1. the core crates' closure must be empty ---------------------------------------
core=$(third_party -p quickjs-gc -p quickjs-parse -p quickjs-compile -p quickjs-regexp)

if [ -n "$core" ]; then
    echo "NFR-7 FAILED: a core crate gained third-party dependencies:"
    echo "$core" | sed 's/^/  /'
    echo "  The core must stay dependency-free: it is what an embedder takes, and it has"
    echo "  to build anywhere a Rust compiler runs."
    fail=1
else
    echo "NFR-7 ok: the core crates' dependency closure is empty"
fi

# --- 2. the engine must contain no C -------------------------------------------------
#
# The point of this rule is what it forbids, not what it allows. A `cc` in the tree means a
# build that needs a C compiler; `bindgen` means libclang; `*-sys` means a vendored C
# library; `libc` means the engine reaches the platform directly instead of going through
# `quickjs-host`. All four would make `quickjs-pure` stop being portable-by-construction,
# which is the property NFR-7 was really protecting.
#
# Checked for `quickjs-pure` **with every feature on**, because that is the widest the
# engine ever gets: a feature that is off by default can still be checked in CI, and if it
# is the one that breaks the rule there is no point waiting for a user to discover it.
for features in "" "--features intl" "--features temporal" "--all-features"; do
    # shellcheck disable=SC2086 # the empty case must expand to no argument at all
    engine=$(third_party -p quickjs-pure $features)
    for dep in $engine; do
        case "$dep" in
            cc|cc-*|bindgen|libc|libc-*|*-sys|*-sys-*)
                echo "NFR-7 FAILED: quickjs-pure ($features) pulls in '$dep'"
                echo "  The engine must not need a C compiler, libclang, a vendored C"
                echo "  library, or platform syscalls. Those belong behind a host"
                echo "  boundary, not in the interpreter."
                fail=1
                ;;
        esac
    done
done
[ "$fail" -eq 0 ] && echo "NFR-7 ok: no cc/bindgen/*-sys/libc in quickjs-pure (any feature set)"

# --- 3. quickjs-intl is off by default -----------------------------------------------
#
# This is the crate that holds ICU4X and `temporal_rs`. Its whole justification is that an
# embedder who does not want ECMA-402 does not pay for it — neither in bytes nor in build
# time. So: with no features, its closure must be empty.
intl_default=$(third_party -p quickjs-intl)

if [ -n "$intl_default" ]; then
    echo "NFR-7 FAILED: quickjs-intl has dependencies with no features enabled:"
    echo "$intl_default" | sed 's/^/  /'
    echo "  ECMA-402 and Temporal must be opt-in. A default feature that pulls in ICU4X"
    echo "  would make every build of the workspace pay for a locale database."
    fail=1
else
    echo "NFR-7 ok: quickjs-intl's closure is empty with no features"
fi

# ...and with a feature on it must still be pure Rust. Checked separately from the engine
# above because this is where `cc`/`bindgen` would actually appear if a dependency ever
# changed: ICU4X is pure Rust today, and that is the property being pinned.
for features in intl temporal; do
    deps=$(third_party -p quickjs-intl --features "$features")
    for dep in $deps; do
        case "$dep" in
            cc|cc-*|bindgen|libc|libc-*|*-sys|*-sys-*)
                echo "NFR-7 FAILED: quickjs-intl --features $features pulls in '$dep'"
                echo "  The locale/Temporal layer must stay pure Rust: a C dependency"
                echo "  here would undo the reason for choosing ICU4X and temporal_rs."
                fail=1
                ;;
        esac
    done
done
[ "$fail" -eq 0 ] && echo "NFR-7 ok: quickjs-intl is pure Rust with intl/temporal on"

# --- 4. the host layer's dependencies are the agreed ones ---------------------------
#
# Kept as an explicit list so adding one is a visible edit to this file rather than a
# line that appears in Cargo.toml and nowhere else.
# `rustix` brings `bitflags`, `errno`, `libc` and its per-platform syscall tables
# (`linux-raw-sys`). All of it is the safe-syscall story NFR-6 needs rather than raw
# `libc` in the host layer, so all of it is listed.
#
# `tokio` and its pull-ins (`bytes`, `mio`, `socket2`, `pin-project-lite`) were on this list
# and in `Cargo.toml` from M9 until the `-d` batch: the event loop's readiness wait ended up
# being `rustix::event::poll`, which is `poll(2)` itself, so nothing ever called tokio and
# `cargo` warned about an unused dependency on every build. They are gone from both.
#
# One line on purpose: the loop below matches with surrounding spaces, and a newline
# inside the string silently stopped `windows-sys` from matching.
allowed=" libc rustix bitflags errno linux-raw-sys windows-link windows-sys "

for target in "" "--target x86_64-pc-windows-msvc" "--target x86_64-unknown-linux-gnu"; do
    # shellcheck disable=SC2086 # the empty case must expand to no argument at all
    deps=$(third_party -p quickjs-host $target)
    label=${target:-native}
    for dep in $deps; do
        case "$allowed" in
            *" $dep "*) ;;
            *)
                echo "NFR-7 FAILED: quickjs-host gained '$dep' ($label)"
                echo "  Allowed: $allowed"
                fail=1
                ;;
        esac
    done
done
[ "$fail" -eq 0 ] && echo "NFR-7 ok: quickjs-host's dependencies are the agreed host set"

exit "$fail"
