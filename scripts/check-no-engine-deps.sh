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
    cargo tree "$@" -e normal --prefix none 2>/dev/null | third_party_from
}

# The same filtering, applied to a tree that was already captured. Section 2 needs the raw
# output too: an empty *filtered* list is the goal there, so "did cargo tree succeed" has to
# be asked of the command itself rather than of its output.
third_party_from() {
    grep -v '^quickjs-' \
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
#
# **Judged per target, because the answer depends on it.** `cc`/`bindgen`/`libc` are a
# failure wherever they appear: a C toolchain is a C toolchain on every platform, and
# `libc` is the engine reaching the platform directly. A `*-sys` crate is different — it can
# be this platform's own bindings to an **OS-provided** library, which needs no C compiler and
# vendors nothing. That is not hypothetical: `core-foundation-sys ← iana-time-zone ←
# temporal_rs` appears on apple targets only (M13 A 期, `Temporal.Now`), and the linux and
# windows closures have nothing C-flavoured at all. Before this, `check.sh` was red on every
# macOS machine and green on every Linux one, for the same tree.
#
# So the rule is: a `*-sys` crate that follows the engine to **more than one** target is a
# dependency of the engine and fails; one that appears on a single target is allowed **and
# printed on every run**, so "allowed" never turns into "invisible". The narrowing is written
# down in docs/requirements.md NFR-7 ② — it is a documented criterion change, not a silenced
# check.
host=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
# `native` is this machine; the other three are what an embedder takes the engine to. A triple
# equal to the host is dropped — `native` already speaks for it, and counting it twice would
# turn every host-conditional dependency into a "two-target" one.
targets="native"
for triple in x86_64-unknown-linux-gnu x86_64-pc-windows-msvc aarch64-apple-darwin; do
    [ "$triple" = "$host" ] || targets="$targets $triple"
done

# Judge one closure for C-flavoured dependencies, per target. `$1` is the label used in the
# messages; the rest is handed to `cargo tree` (package + features). Sets `fail`.
#
# `cargo tree` has to *succeed*: an empty filtered list is the goal (the engine with no
# features has a closure of zero third-party crates), so emptiness cannot be the failure
# signal — the command's own exit status is.
judge_no_c() {
    label=$1
    shift
    found_sys=""
    for target in $targets; do
        if [ "$target" = native ]; then
            raw=$(cargo tree "$@" -e normal --prefix none 2>/dev/null) && ok=1 || ok=0
        else
            raw=$(cargo tree "$@" --target "$target" -e normal --prefix none 2>/dev/null) && ok=1 || ok=0
        fi
        if [ "$ok" -ne 1 ]; then
            echo "NFR-7 FAILED: $label did not resolve on $target"
            echo "  A target that cannot be resolved is a hole in the rule, not a pass."
            fail=1
            continue
        fi
        deps=$(printf '%s\n' "$raw" | third_party_from)
        for dep in $deps; do
            case "$dep" in
                cc|cc-*|bindgen)
                    echo "NFR-7 FAILED: $label pulls in '$dep' ($target)"
                    echo "  That is a C compiler or libclang at build time, on any target."
                    fail=1
                    ;;
                libc|libc-*)
                    echo "NFR-7 FAILED: $label pulls in '$dep' ($target)"
                    echo "  Platform syscalls belong behind a host boundary, not in the engine."
                    fail=1
                    ;;
                *-sys|*-sys-*)
                    found_sys="$found_sys $dep:$target"
                    ;;
            esac
        done
    done

    [ -n "$found_sys" ] || return 0
    for dep in $(printf '%s\n' $found_sys | cut -d: -f1 | sort -u); do
        where=$(printf '%s\n' $found_sys | grep "^$dep:" | cut -d: -f2 \
            | sort -u | tr '\n' ' ' | sed 's/ *$//')
        count=$(printf '%s\n' $found_sys | grep "^$dep:" | cut -d: -f2 \
            | sort -u | wc -l | tr -d ' ')
        if [ "$count" -gt 1 ]; then
            echo "NFR-7 FAILED: $label pulls in '$dep' on more than one target ($where)"
            echo "  That is a dependency of the engine, not one platform's bindings."
            fail=1
        else
            echo "NFR-7 note: $label pulls in '$dep' on $where only."
            echo "  Bindings to an OS-provided library on that platform: no C compiler, nothing"
            echo "  vendored. Named here on every run so it cannot become invisible."
        fi
    done
    return 0
}

for features in "" "--features intl" "--features temporal" "--all-features"; do
    # shellcheck disable=SC2086 # the empty case must expand to no argument at all
    judge_no_c "quickjs-pure${features:+ ($features)}" -p quickjs-pure $features
done
[ "$fail" -eq 0 ] && echo "NFR-7 ok: no cc/bindgen/libc in quickjs-pure, and no *-sys on more than one target"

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
# changed: ICU4X is pure Rust today, and that is the property being pinned. Same per-target
# judgement as the engine: `temporal` reaches `iana-time-zone`, which reaches
# `core-foundation-sys` on apple targets, and that one is named rather than failed.
for features in intl temporal; do
    judge_no_c "quickjs-intl --features $features" -p quickjs-intl --features "$features"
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
