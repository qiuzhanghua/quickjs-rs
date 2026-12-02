#!/bin/sh
# NFR-8, the half that can be checked without a Windows machine.
#
# `requirements.md` NFR-8 says "macOS / Linux / Windows(msvc)" and names a CI matrix as the
# verification. Until the Windows branch existed there was nothing to run there, so the
# requirement sat unverified for two releases while `quickjs-host` was 40 compile errors
# deep (`docs/test262-status.md` §4.38). This script is the local counterpart of the CI job:
# `cargo check` against a Windows target, for every crate.
#
#   ./scripts/check-windows.sh            # uses whichever Windows target is installed
#   ./scripts/check-windows.sh --quiet    # one line when it passes
#
# It **skips loudly** when no Windows target is installed, which is the shape
# `scripts/m15-capi.sh` uses for the C ABI checks: a gate that cannot run must say so, not
# report success. The difference matters — "not checked" and "checked and fine" are the two
# states this project keeps confusing (`docs/test262-status.md` §4.37).
set -eu
cd "$(dirname "$0")/.."

quiet=0
for arg in "$@"; do
    case "$arg" in
        --quiet) quiet=1 ;;
        *)
            echo "usage: $0 [--quiet]" >&2
            exit 2
            ;;
    esac
done

# MSVC is what NFR-8 names, so it is preferred. `gnullvm` is the MinGW-flavoured target,
# which is what the reference implementation itself cross-compiles with (`Makefile:92`:
# `CROSS_PREFIX?=x86_64-w64-mingw32-`) — so it is a fine fallback and, on a machine without
# the MSVC toolchain, the only one available. Both are "Windows compiles", which is what this
# script is about; which one is used is printed either way.
target=""
for candidate in x86_64-pc-windows-msvc x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm; do
    if rustc --print target-list | grep -qx "$candidate" 2>/dev/null &&
        rustup target list --installed 2>/dev/null | grep -qx "$candidate"; then
        target="$candidate"
        break
    fi
done

if [ -z "$target" ]; then
    echo "windows: SKIPPED — no Windows target installed"
    echo "  Install one to check NFR-8 locally:"
    echo "    rustup target add x86_64-pc-windows-msvc        # what NFR-8 names"
    echo "    rustup target add x86_64-pc-windows-gnullvm     # what upstream cross-compiles with"
    echo "  CI runs this on windows-latest regardless (.github/workflows/ci.yml),"
    echo "  so the requirement is verified there even when this skips."
    exit 0
fi

# `--all-targets` so the test modules are type-checked too: a `#[cfg(unix)]` test that calls
# a function only Unix has would otherwise stay invisible until someone built on Windows.
#
# Two passes, because they catch different things and the first CI run proved it:
#
#   clippy   lints the *Windows-only* code paths. `cargo check` on the host target never
#            compiles them at all, so `transmute from a type to itself` in the console
#            handler (a real CI failure) was invisible locally.
#   check    with `RUSTFLAGS=-D warnings`, because clippy does not imply every rustc lint
#            and a foreign target is cheap to type-check twice.
if ! output=$(cargo clippy --target "$target" --workspace --all-targets 2>&1); then
    echo "windows: FAILED clippy ($target)"
    echo "$output" | grep -E '^(error|warning)' -A 6 | head -60
    exit 1
fi
if ! output=$(RUSTFLAGS="-D warnings" cargo check --target "$target" --workspace --all-targets 2>&1); then
    echo "windows: FAILED check ($target)"
    echo "$output" | grep -E '^(error|warning)' -A 6 | head -60
    exit 1
fi

if [ "$quiet" -eq 0 ]; then
    crates=$(ls crates | wc -l | tr -d ' ')
    echo "windows: ok ($target) — $crates crates pass clippy and type-check with warnings denied"
fi
exit 0
