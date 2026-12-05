#!/bin/sh
# Fetch and build the C reference implementation of QuickJS, used as the
# differential-test oracle by `quickjs-conformance`.
#
#   ./scripts/setup-oracle.sh [target-dir]
#
# Default target directory: <repo>/oracle/quickjs-master, which `.gitignore` keeps out of
# the tree (override with an argument or $QJS_ORACLE_DIR). It lives in the repository rather
# than under /tmp so the oracle survives a reboot: without it `scripts/lang-diff.py` only
# prints SKIPPED, and every "byte-for-byte identical" claim becomes unverifiable.
#
# Building this is not optional decoration: without it `scripts/lang-diff.py`
# measures nothing and only prints SKIPPED, so every "byte-for-byte identical"
# claim in the README is unverifiable on that machine. It needs network access
# once, and a C toolchain.
set -eu

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="${1:-$REPO_ROOT/oracle/quickjs-master}"
PARENT="$(dirname "$DEST")"
TARBALL="$PARENT/quickjs-master.tar.gz"
LOG="$PARENT/quickjs-oracle-build.log"

if [ -x "$DEST/qjs" ] && [ -x "$DEST/qjsc" ] && [ -x "$DEST/qjsc-dump" ]; then
    echo "oracle already built: $DEST/qjs ($("$DEST/qjs" --help | head -1))"
    exit 0
fi

NPROC="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)"

# `extra` is passed as an *environment* CFLAGS, never as a command-line one.
#
# This distinction is the whole reason this script used to fail. On the command
# line, `make CFLAGS=...` overrides the Makefile's own `CFLAGS+=$(DEFINES)`, and
# `DEFINES` is where `-DCONFIG_VERSION=\"$(cat VERSION)\"` comes from. Without it
# the preprocessor sees `-DCONFIG_VERSION=2026-06-04`, which is the arithmetic
# expression `2026 - 6 - 4`, and the build dies with
#
#     qjsc.c:417: error: expected ')' before numeric constant
#
# In the environment the Makefile appends its own flags to ours, so both the
# extra define and the version string survive with their quoting intact.
build() {
    extra="$1"
    shift
    CFLAGS="$extra" make -C "$DEST" -j"$NPROC" "$@" >>"$LOG" 2>&1 || {
        echo "build failed: $*" >&2
        echo "  full log: $LOG" >&2
        tail -20 "$LOG" >&2
        exit 1
    }
}

clean() {
    make -C "$DEST" clean >>"$LOG" 2>&1 || true
}

# The reference is pinned, not floating. `scripts/oracle-pin.txt` names the commit and the
# `VERSION` it carries, and both are checked below: every "compatible with QuickJS" claim in
# this repository, the 223-row symbol table and the shipped `quickjs.h` are statements about
# *that* build, and `refs/heads/master` would make them statements about nothing in
# particular.
PIN="$REPO_ROOT/scripts/oracle-pin.txt"
[ -f "$PIN" ] || {
    echo "missing $PIN; it names the reference commit to fetch" >&2
    exit 1
}
PIN_COMMIT=$(sed -n 's/^commit //p' "$PIN")
PIN_VERSION=$(sed -n 's/^version //p' "$PIN")
[ -n "$PIN_COMMIT" ] && [ -n "$PIN_VERSION" ] || {
    echo "$PIN must contain 'commit <sha>' and 'version <VERSION>'" >&2
    exit 1
}

echo "downloading bellard/quickjs $PIN_COMMIT (VERSION $PIN_VERSION) -> $TARBALL"
# `oracle/` is git-ignored, so a fresh clone does not have it and `curl -o` would fail
# with error 23 ("Failure writing output to destination") before downloading anything.
mkdir -p "$PARENT"
curl -fsSL -o "$TARBALL" "https://codeload.github.com/bellard/quickjs/tar.gz/$PIN_COMMIT"

# A pre-existing `$DEST` whose binaries failed the check above is in the way: a stale or
# half-built tree. Say so rather than deleting it, so a botched build cannot destroy the
# previous one without the caller's say-so.
if [ -e "$DEST" ] && [ "$DEST" != "$PARENT/quickjs-master" ]; then
    echo "refusing to overwrite $DEST: remove it yourself, or pass another target" >&2
    exit 1
fi
# The archive's top-level directory is not a constant: `refs/heads/master` produced
# `quickjs-master`, while a *commit* archive produces `quickjs-<sha>`. Its name is read out of
# the archive rather than guessed — and read *before* unpacking, because discovering it
# afterwards means `find`-ing in `$PARENT`, which silently finds nothing when `$PARENT` is a
# symlink (macOS's `/tmp` is one, and `find` does not follow it).
TOP=$(tar tzf "$TARBALL" | head -1 | cut -d/ -f1)
[ -n "$TOP" ] || {
    echo "the archive $TARBALL is empty or unreadable" >&2
    exit 1
}
if [ -e "$PARENT/$TOP" ]; then
    echo "refusing to unpack over $PARENT/$TOP: remove it yourself" >&2
    exit 1
fi
tar xzf "$TARBALL" -C "$PARENT"
if [ "$DEST" != "$PARENT/$TOP" ]; then
    mv "$PARENT/$TOP" "$DEST"
fi
# The download is a commit archive, so a wrong or moved pin shows up here rather than as a
# mysterious diff three scripts later.
GOT_VERSION=$(cat "$DEST/VERSION" 2>/dev/null || echo missing)
if [ "$GOT_VERSION" != "$PIN_VERSION" ]; then
    echo "$PIN_COMMIT carries VERSION $GOT_VERSION, but $PIN says $PIN_VERSION" >&2
    echo "  update scripts/oracle-pin.txt, then re-run the symbol table and re-copy the header" >&2
    exit 1
fi
echo "oracle pinned: $PIN_COMMIT, VERSION $GOT_VERSION"
: >"$LOG"

echo "building reference qjsc, then qjs (-j$NPROC, ~1 min)"
# Two invocations rather than one: `qjs` links `repl.o`, and `repl.c` is
# *generated* by `qjsc` (`repl.c: $(QJSC) repl.js`). Naming both goals on one
# command line makes the generator a sibling of the target that consumes it.
build "" qjsc
build "" qjs

# `qjsc-dump` is the bytecode oracle: the disassembler is a compile-time option
# in the reference implementation, so the compiler has to be rebuilt to get it.
if [ ! -x "$DEST/qjsc-dump" ]; then
    echo "building the bytecode-disassembling qjsc (second build, ~1 min)"
    clean
    build "-DDUMP_BYTECODE=1" qjsc
    cp "$DEST/qjsc" "$DEST/qjsc-dump"
    # Rebuild the plain pair, so `qjsc` stays the parse-only oracle that
    # `quickjs-parse`'s tests compare against.
    clean
    build "" qjsc
    build "" qjs
fi

echo "oracle ready:"
echo "  $DEST/qjs         reference interpreter"
echo "  $DEST/qjsc        parse-only oracle (exit status = accept/reject)"
echo "  $DEST/qjsc-dump   bytecode disassembler (compile oracle)"
"$DEST/qjs" -e 'print("QuickJS", typeof BigInt, typeof Iterator)'
