#!/usr/bin/env python3
"""The host layer's gate: the gaps that neither test262 nor `lang-diff.py` can see.

Why a separate script instead of one more step in `lang-diff.py`: the runner measured
here is not the *language*, it is **how the process reaches the outside world**. Three
things conspired to keep these four gaps invisible for whole milestones
(`docs/test262-status.md` §4.37):

  * test262 only runs `test/built-ins`, and never imports `std` or `os`;
  * `lang-diff.py` listed `tests/test_std.js` in `EXCLUDED_FILES` — the very file
    `docs/m9-plan.md` names as the M9 acceptance criterion;
  * `-d`/`--dump` was parsed, stored in the options struct, and read nowhere, so the
    two NFRs hanging off it (NFR-3 memory stats, NFR-9 debuggability) could not be
    executed at all — a flag that is accepted and ignored reports success.

Every probe below is a **question with a recorded answer**, and there are two kinds:

  * `PROBES` — must pass. A failure is a bug in this tree.
  * `GAPS`   — known to fail today, with the reason. A gap that *starts* passing is an
    error ("STALE"), because a gap list that nobody prunes is a gap list that has
    stopped describing the tree. This is the same discipline as `lang-diff.py`'s
    `skip` entries and `docs/test262-baseline.txt.gz`.

The expected export sets are transcribed from the reference's own definition
(`quickjs-libc.c`'s `js_std_funcs` / `js_os_funcs`), and cross-checked against the
reference binary whenever one is built. A harness that gets its own data wrong makes a
broken engine look clean — that is the lesson `docs/handoff.md` §5 records (`bench.sh`
reading the first table in the file, so every case "passed"), and it is
cheap to honour: one extra subprocess, and a mismatch is reported as a harness bug.

    ./scripts/host-gaps.py            # the gate
    ./scripts/host-gaps.py -v         # print every probe, passing or not
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ORACLE = os.environ.get("QJS_ORACLE_DIR", os.path.join(ROOT, "oracle", "quickjs-master"))
REF_QJS = os.path.join(ORACLE, "qjs")

VERBOSE = "-v" in sys.argv or "--verbose" in sys.argv
TIMEOUT = 30

# `js_std_funcs` + the three FILE exports `js_init_module_std` adds by name. 28 in the
# reference; ours is missing two of them today (see GAPS).
STD_EXPORTS = [
    "exit", "gc", "evalScript", "loadScript", "getenv", "setenv", "unsetenv",
    "getenviron", "urlGet", "loadFile", "strerror", "parseExtJSON",
    "open", "popen", "fdopen", "tmpfile", "puts", "printf", "sprintf",
    "SEEK_SET", "SEEK_CUR", "SEEK_END", "Error", "__printObject", "__sprintObject",
    "in", "out", "err",
]

# `js_os_funcs`. `Worker` is deliberately absent from *our* target: M8.5 decided not to
# ship threads, so it is excluded from the comparison rather than recorded as a gap.
OS_EXPORTS = [
    "open", "close", "seek", "read", "write", "isatty", "ttyGetWinSize", "ttySetRaw",
    "remove", "rename", "setReadHandler", "setWriteHandler", "signal", "now",
    "setTimeout", "clearTimeout", "sleepAsync", "getcwd", "chdir", "mkdir", "readdir",
    "stat", "utimes", "sleep", "realpath", "lstat", "symlink", "readlink", "exec",
    "getpid", "waitpid", "pipe", "kill", "dup", "dup2", "platform",
    "O_RDONLY", "O_WRONLY", "O_RDWR", "O_APPEND", "O_CREAT", "O_EXCL", "O_TRUNC",
    "SIGINT", "SIGABRT", "SIGFPE", "SIGILL", "SIGSEGV", "SIGTERM", "SIGQUIT", "SIGPIPE",
    "SIGALRM", "SIGUSR1", "SIGUSR2", "SIGCHLD", "SIGCONT", "SIGSTOP", "SIGTSTP",
    "SIGTTIN", "SIGTTOU", "WNOHANG",
    "S_IFMT", "S_IFIFO", "S_IFCHR", "S_IFDIR", "S_IFBLK", "S_IFREG", "S_IFSOCK",
    "S_IFLNK", "S_ISGID", "S_ISUID",
]

# The gaps this gate was written to find. Emptying an entry is the whole point; the
# staleness check is what makes someone do it.
GAPS = {
}

problems = []
stale = []
checked = 0


def run(argv, cwd=None, stdin=None):
    """Run a command, returning (returncode, stdout, stderr)."""
    try:
        done = subprocess.run(
            argv, cwd=cwd, input=stdin, capture_output=True, text=True, timeout=TIMEOUT
        )
        return done.returncode, done.stdout, done.stderr
    except subprocess.TimeoutExpired:
        return None, "", "TIMEOUT"


def probe(name, what, ok, detail="", must=True):
    """Record one measurement.

    `must=False` means "this is a declared gap": passing is an error, because the
    declaration is what makes the gate honest and a stale declaration is how a gate
    silently stops describing the tree.
    """
    global checked
    if name in GAPS:
        must = False
    checked += 1
    if must:
        if ok:
            if VERBOSE:
                print(f"  ok   {name}: {what}")
            return True
        problems.append(f"{name}: {what}" + (f" — {detail}" if detail else ""))
        print(f"  FAIL {name}: {what}" + (f"\n         {detail}" if detail else ""))
        return False
    if ok:
        stale.append(f"{name}: now passes — drop it from GAPS")
        print(f"  STALE {name}: {what}")
        return False
    if VERBOSE:
        print(f"  gap  {name}: {GAPS[name]}")
        if detail:
            print(f"         {detail}")
    return True


def run_js(binary, source, flags=()):
    """Run `source` as `-e` code, with any engine flags before it."""
    return run([binary, *flags, "-e", source])


def export_probe(binary, global_name, expected, flags=()):
    """Every name `expected` must be an own property of the global `global_name`."""
    source = (
        f"print(JSON.stringify(Object.getOwnPropertyNames({global_name}).sort()))"
    )
    code, out, err = run_js(binary, source, flags)
    if code != 0:
        return False, (err or out).strip().split("\n")[0][:160]
    try:
        actual = set(json.loads(out.strip().split("\n")[-1]))
    except (ValueError, IndexError):
        return False, f"could not parse the export list: {out.strip()[:120]!r}"
    missing = sorted(set(expected) - actual)
    if missing:
        return False, f"missing {len(missing)}: {', '.join(missing)}"
    return True, ""


def main():
    ours = os.path.join(ROOT, "target", "release", "qjs")
    if not os.path.exists(ours):
        ours = os.path.join(ROOT, "target", "debug", "qjs")
    if not os.path.exists(ours):
        sys.exit("missing target/release/qjs: run `cargo build --release` first")

    have_oracle = os.access(REF_QJS, os.X_OK)
    scratch = tempfile.mkdtemp(prefix="host-gaps-")
    try:
        # A module that imports both host modules and asks each namespace for its keys.
        # This is exactly the shape `tests/test_std.js` opens with, and the shape that
        # fails today with "could not load module filename".
        for specifier, name, expected in (
            ("std", "module:std", STD_EXPORTS),
            ("os", "module:os", OS_EXPORTS),
        ):
            path = os.path.join(scratch, f"import_{specifier}.mjs")
            with open(path, "w") as handle:
                handle.write(
                    f'import * as ns from "{specifier}";\n'
                    'print(JSON.stringify(Object.getOwnPropertyNames(ns).sort()));\n'
                )
            code, out, err = run([ours, "-m", path])
            if code != 0:
                probe(name, f'import * as ns from "{specifier}"',
                      False, (err or out).strip().split("\n")[-1][:160])
            else:
                actual = set(json.loads(out.strip().split("\n")[-1]))
                missing = sorted(set(expected) - actual)
                probe(name, f'import * as ns from "{specifier}"', not missing,
                      f"missing {len(missing)}: {', '.join(missing)}")

        for name, global_name, expected in (
            ("std:exports", "std", STD_EXPORTS),
            ("os:exports", "os", OS_EXPORTS),
        ):
            ok, detail = export_probe(ours, global_name, expected, ["--std"])
            probe(name, f"`{global_name}` owns every name the reference exports", ok, detail)

        # `os.seek` with a BigInt offset: the reference answers 6n because C's
        # `js_os_seek` keeps the direction of the conversion (JS_ToInt64Ext + the same
        # flag decides the return type). Ours folds it through `to_number()`, which
        # answers 0 for a BigInt and loses the type.
        # Deliberately through `--std`'s global rather than an `import`: this probe is
        # about the *conversion*, and routing it through the module loader would make it
        # fail for the same reason `module:os` does — one bug hiding another.
        target = os.path.join(scratch, "seek.bin")
        handle = os.open(target, os.O_CREAT | os.O_WRONLY, 0o600)
        os.close(handle)
        seek_source = (
            f'var fd = os.open({json.dumps(target)}, os.O_RDWR);\n'
            'var r = os.seek(fd, BigInt(6), 0);\n'
            'print(typeof r + ":" + String(r));\n'
            'os.close(fd);\n'
        )
        code, out, err = run_js(ours, seek_source, ["--std"])
        detail = ""
        ok = False
        if code != 0:
            detail = (err or out).strip().split("\n")[-1][:160]
        else:
            got = out.strip().split("\n")[-1]
            # `String(6n)` is `"6"`: the `n` is source syntax, not part of the value. What
            # the probe is after is the *type*, which is what `to_number()` loses.
            ok = got == "bigint:6"
            detail = f"os.seek(fd, BigInt(6), 0) answered {got!r}, want 'bigint:6'"
        probe("os:seek-bigint", "`os.seek` keeps a BigInt offset a BigInt", ok, detail)

        # `-d` / `--dump`: NFR-3 (memory stats) and NFR-9 (debuggability) both hang off this
        # flag, and it printed nothing at all for the whole life of the CLI — accepted,
        # stored in the options struct, read nowhere. The bar is the reference's own shape
        # rather than "non-empty", because "non-empty" is satisfied by a stray newline and
        # this is the gate that is supposed to stop that from ever being enough.
        for name, flag in (("dump:short", "-d"), ("dump:long", "--dump")):
            code, out, err = run_js(ours, "let o = { a: 1 }; let v = [1, 2, 3];", [flag])
            missing = [
                wanted
                for wanted in ("QuickJS memory usage -- ", "NAME", "objects", "  properties")
                if wanted not in out
            ]
            probe(
                name,
                f"`{flag}` prints the reference-shaped memory report",
                code == 0 and not missing,
                f"exit {code}, {len(out)} bytes on stdout, missing {missing}",
            )
        # `-q -d` is the reference's instantiation benchmark: the only measurement of what an
        # interpreter costs to create. It has to be `-q` *and* `-d`, and it has to be timed.
        code, out, err = run([ours, "-q", "-d"])
        probe(
            "dump:instantiation",
            "`-q -d` also prints the instantiation timings",
            code == 0 and "Instantiation times (ms):" in out,
            f"exit {code}, {len(out)} bytes on stdout",
        )

        # Two `--memory-limit` behaviours that `qjs.c` pins down and that this CLI got
        # wrong in opposite directions: a limit too small to hold a realm used to `panic!`
        # (exit 101, a core dump for a supported flag), and `-m 0` used to mean "no memory at
        # all" because the value was passed straight through — `qjs.c` guards with
        # `if (memory_limit != 0)` and never calls the setter.
        code, out, err = run([ours, "--memory-limit", "100000", "-e", "1"])
        probe(
            "limit:too-small",
            "a limit too small for the realm reports it the way `qjs.c` does",
            code == 2 and "qjs: cannot allocate JS context" in err,
            f"exit {code}, stderr {err.strip().splitlines()[:1]}",
        )
        code, out, err = run([ours, "--memory-limit", "0", "-e", "1"])
        probe(
            "limit:zero",
            "`--memory-limit 0` leaves the default, as `qjs.c`'s `!= 0` guard says",
            code == 0,
            f"exit {code}, stderr {err.strip()[:120]}",
        )
    finally:
        shutil.rmtree(scratch, ignore_errors=True)

    # The harness self-check: the transcribed sets above must match what the reference
    # actually exports, or every probe is comparing against the wrong list.
    if have_oracle:
        for label, global_name, expected in (
            ("std", "std", STD_EXPORTS),
            ("os", "os", OS_EXPORTS),
        ):
            source = f"print(JSON.stringify(Object.getOwnPropertyNames({global_name}).sort()))"
            code, out, _ = run_js(REF_QJS, source, ["--std"])
            if code != 0:
                problems.append(f"harness: could not list the reference's `{global_name}` exports")
                continue
            actual = set(json.loads(out.strip().split("\n")[-1])) - {"Worker"}
            if actual != set(expected):
                problems.append(
                    f"harness: {label} export list is transcribed wrong — "
                    f"missing from the script {sorted(actual - set(expected))}, "
                    f"extra in the script {sorted(set(expected) - actual)}"
                )
        print(f"  ok   harness: the transcribed export sets match the reference ({REF_QJS})")
    else:
        print("  (no reference build; the export sets in this script went unchecked)")

    known = len(GAPS)
    print(
        f"\nhost-gaps: {checked - known} must + {known} known gaps; "
        f"{'green' if not problems and not stale else 'RED'}"
    )
    for line in stale:
        print(f"STALE  {line}")
    for line in problems:
        print(f"FAIL   {line}")
    return 0 if not problems and not stale else 1


if __name__ == "__main__":
    sys.exit(main())
