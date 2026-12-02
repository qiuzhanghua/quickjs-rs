//! The file surface that is the same on every platform, tested on every platform.
//!
//! # Why this file exists
//!
//! Every other integration test in this crate starts with `#![cfg(unix)]`, and there was a
//! reason each time: `os.pipe`, `os.exec`, `std.popen`, a `SIGPIPE` expectation. The cost of
//! that reason was invisible until the Windows branch was written
//! (`docs/test262-status.md` §4.38): the whole of `sys.rs`, `fdtable.rs` and the
//! platform-neutral half of `stdio.rs` had **no test that ran on Windows at all**, so
//! `cargo test -p quickjs-host` on windows-latest proved nothing about them.
//!
//! So this file is the complement: everything below runs on both platforms, and asserts only
//! behaviour the reference itself fixes — no errno numbers that differ, no descriptors with
//! platform-specific meanings, no `fork`. It is deliberately the tests that would have caught
//! the mistakes the Windows port could plausibly make:
//!
//! * a **binary-mode round trip** — `\r\n` written has to come back as two bytes, which is
//!   the one thing `docs/m16-plan.md` §2.3(a) warns about;
//! * a **64-bit seek** — `os.seek(fd, 3_000_000_000, SEEK_SET)` must not truncate to `i32`;
//! * the **descriptor-number round trip** — what `os.open` returns has to be what
//!   `os.read`/`os.write`/`os.seek`/`os.close` accept, which on Windows is a slot number this
//!   host assigns rather than the CRT's `int`;
//! * **errno identity** — `read` on a write-only descriptor, `read` on a closed one, `open`
//!   of a missing file: the *constant*, not the number, so the CRT's numbering is exercised
//!   through the same expectations as POSIX's.
//!
//! Nothing here needs the oracle. That is on purpose: the oracle is a Unix build, and the
//! point of this file is to be runnable where there is no Unix.

use quickjs::{Context, Runtime};

/// Run `source` with `std`/`os` mounted, returning what it printed.
fn run(source: &str) -> String {
    let runtime = Runtime::new();
    let mut ctx = Context::new(&runtime);
    let fds = quickjs_host::fdtable::FdTable::shared();
    let os = ctx.new_object();
    quickjs_host::timers::install(&mut ctx, &os).expect("timers");
    quickjs_host::os::install(&mut ctx, &os, &fds).expect("os");
    ctx.set_global("os", os).expect("mount os");
    let std = ctx.new_object();
    quickjs_host::std::install(&mut ctx, &std, &fds).expect("std");
    ctx.set_global("std", std).expect("mount std");
    ctx.eval(source).expect("script runs");
    ctx.output().to_string()
}

/// A scratch directory that removes itself, without needing a `tempfile` dependency.
///
/// The name carries the process id and a counter so two test binaries running at once — which
/// `cargo test` does — cannot collide.
struct Scratch {
    path: std::path::PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("qjs-portable-{tag}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&path).expect("scratch directory");
        Scratch { path }
    }

    /// A path inside the scratch directory, with the separators escaped for a JS string.
    ///
    /// `\` is a Windows separator and a JS escape at once, so it has to be doubled — this is
    /// the one place this file has to think about the platform at all, and a naive
    /// `format!("{path}")` would produce a syntax error there rather than a wrong answer.
    fn file(&self, name: &str) -> String {
        let path = self.path.join(name);
        path.to_string_lossy().replace('\\', "\\\\")
    }

    fn dir(&self) -> String {
        self.path.to_string_lossy().replace('\\', "\\\\")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Best effort: a failed cleanup is not a test failure, and on Windows a file left
        // open by a failed assertion cannot be removed at all.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Bytes written through `os.write` come back unchanged through `os.read`.
///
/// The bytes are `\r\n` on purpose. A text-mode handle folds that pair to a single `\n` on
/// read, so the answer would be 4 instead of 5 — which is exactly the bug
/// `docs/m16-plan.md` §2.3(a) exists to prevent, and the reason the CRT's default mode is
/// overridden.
#[test]
fn binary_mode_round_trip() {
    let scratch = Scratch::new("binary");
    let path = scratch.file("bytes.bin");
    let output = run(&format!(
        r#"
        var fd = os.open({path:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        print("open", fd);
        var src = new Uint8Array([65, 13, 10, 66, 10]);
        var w = os.write(fd, src.buffer, 0, src.length);
        print("write", w);
        os.seek(fd, 0, 0);
        var dst = new Uint8Array(16);
        var r = os.read(fd, dst.buffer, 0, dst.length);
        print("read", r);
        print("bytes", Array.prototype.join.call(dst.slice(0, r), ","));
        os.close(fd);
        "#
    ));
    // `>= 3` rather than `== 3`: on Unix the number is the descriptor the OS handed out, and
    // the test binary has some of its own open by now. What matters — and what the Windows
    // slot allocator has to honour — is that 0/1/2 are never reissued.
    let opened = output
        .lines()
        .find_map(|line| line.trim().strip_prefix("open "))
        .and_then(|n| n.parse::<i32>().ok())
        .unwrap_or_else(|| panic!("no `open` line in:\n{output}"));
    assert!(
        opened >= 3,
        "a script's descriptor must never be 0/1/2, got {opened}:\n{output}"
    );
    assert!(output.contains("write 5"), "five bytes in:\n{output}");
    assert!(
        output.contains("read 5"),
        "a CRLF pair must not be folded — that is text mode:\n{output}"
    );
    assert!(
        output.contains("bytes 65,13,10,66,10"),
        "the bytes have to survive the round trip exactly:\n{output}"
    );
}

/// `os.seek` past 2 GiB, which an `i32` offset would silently truncate.
///
/// The file is sparse — seeking and writing one byte does not allocate four gigabytes on any
/// filesystem this builds on — so the test costs a handle and a page.
#[test]
fn seek_is_64_bit() {
    let scratch = Scratch::new("seek64");
    let path = scratch.file("big.bin");
    let output = run(&format!(
        r#"
        var fd = os.open({path:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        var far = 3 * 1000 * 1000 * 1000;
        var pos = os.seek(fd, far, 0);
        print("seek", pos);
        var one = new Uint8Array([1]);
        print("write", os.write(fd, one.buffer, 0, 1));
        print("size", os.seek(fd, 0, 2));
        os.close(fd);
        "#
    ));
    assert!(
        output.contains("seek 3000000000"),
        "a 64-bit offset must not truncate:\n{output}"
    );
    assert!(
        output.contains("size 3000000001"),
        "the file has to actually be 3 GB long:\n{output}"
    );
}

/// The number `os.open` returns is the number every other call accepts.
///
/// On Unix that is the descriptor itself; on Windows it is a slot this host assigns, because
/// a `HANDLE` has no `int`. The script cannot tell the difference — this is the test that
/// says so, and the one that fails if the assignment skips or repeats a number.
#[test]
fn descriptor_numbers_round_trip() {
    let scratch = Scratch::new("numbers");
    let first = scratch.file("a.txt");
    let second = scratch.file("b.txt");
    let output = run(&format!(
        r#"
        var a = os.open({first:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        var b = os.open({second:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        print("distinct", a !== b);
        var buf = new Uint8Array([1, 2, 3]);
        print("wa", os.write(a, buf.buffer, 0, 3));
        print("wb", os.write(b, buf.buffer, 0, 3));
        print("closea", os.close(a));
        // Closing twice is a bare negative errno, and the second close must not touch `b`:
        // on Windows a slot number that got reused here would close the wrong handle.
        print("closea2", os.close(a));
        print("wb2", os.write(b, buf.buffer, 0, 3));
        print("closeb", os.close(b));
        "#
    ));
    assert!(output.contains("distinct true"), "{output}");
    assert!(output.contains("wa 3"), "{output}");
    assert!(output.contains("wb 3"), "{output}");
    assert!(output.contains("closea 0"), "{output}");
    assert!(
        output.contains(&format!("closea2 -{}", quickjs_host::sys::errno::EBADF)),
        "a double close reports EBADF, the platform's own number:\n{output}"
    );
    assert!(
        output.contains("wb2 3"),
        "the surviving descriptor must still work after its neighbour closed:\n{output}"
    );
}

/// Failures report the platform's errno *constants*, through the same script.
///
/// The expectations are built from [`quickjs_host::sys::errno`] rather than written as
/// numbers, so this test asserts "the same constant" on POSIX and on the CRT — which is the
/// whole content of the Windows translation table in `sys::win32_to_crt`. A literal `-2`
/// would pass on Linux, pass on macOS by luck, and mean something else on Windows.
#[test]
fn failures_report_the_platform_errno() {
    let scratch = Scratch::new("errno");
    let missing = scratch.file("does-not-exist.txt");
    let write_only = scratch.file("w.txt");
    let output = run(&format!(
        r#"
        var bad = os.open({missing:?}, os.O_RDONLY, 0o666);
        print("missing", bad);
        var fd = os.open({write_only:?}, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666);
        var dst = new Uint8Array(4);
        print("read-write-only", os.read(fd, dst.buffer, 0, 4));
        os.close(fd);
        print("read-closed", os.read(fd, dst.buffer, 0, 4));
        print("seek-closed", os.seek(fd, 0, 0));
        "#
    ));
    let want = |name: &str, errno: i32, output: &str| {
        let line = format!("{name} -{errno}");
        assert!(
            output.lines().any(|l| l.trim() == line),
            "expected `{line}` in:\n{output}"
        );
    };
    // `os.open` is bare-negative; `os.read`/`os.seek` are the same on failure.
    want("missing", quickjs_host::sys::errno::ENOENT, &output);
    want("read-write-only", quickjs_host::sys::errno::EBADF, &output);
    want("read-closed", quickjs_host::sys::errno::EBADF, &output);
    want("seek-closed", quickjs_host::sys::errno::EBADF, &output);
}

/// `os.stat` answers the size and mode bits a script actually reads.
///
/// The mode is asserted through the constants rather than as a number: `os.stat(p).mode &
/// os.S_IFMT` compared against `os.S_IFREG` is what `test_std.js` does, and it is the only
/// comparison that means the same thing on both platforms.
#[test]
fn stat_reports_size_and_type() {
    let scratch = Scratch::new("stat");
    let file = scratch.file("five.bin");
    let dir = scratch.dir();
    let output = run(&format!(
        r#"
        var fd = os.open({file:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        var buf = new Uint8Array([1, 2, 3, 4, 5]);
        os.write(fd, buf.buffer, 0, 5);
        os.close(fd);
        var [st, err] = os.stat({file:?});
        print("err", err);
        print("size", st.size);
        print("regular", (st.mode & os.S_IFMT) === os.S_IFREG);
        var [dirSt, dirErr] = os.stat({dir:?});
        print("direrr", dirErr);
        print("directory", (dirSt.mode & os.S_IFMT) === os.S_IFDIR);
        "#
    ));
    assert!(output.contains("err 0"), "{output}");
    assert!(output.contains("size 5"), "{output}");
    assert!(output.contains("regular true"), "{output}");
    assert!(output.contains("direrr 0"), "{output}");
    assert!(output.contains("directory true"), "{output}");
}

/// `os.lstat` on a symbolic link reports the *link's* mode, not its target's.
///
/// `test_std.js`'s `test_os` asserts `os.lstat(link).mode & os.S_IFMT === os.S_IFLNK`, and
/// this engine got it wrong in exactly the way that test description does not reveal: it
/// derived the file type from `is_dir()` alone, so every link reported `S_IFREG`. Found by
/// `lang-diff.py` (90/97, one GAP), fixed by taking Unix's `MetadataExt::mode()` instead of
/// synthesising it.
///
/// Unix only, because `os.symlink` is: the reference's `_WIN32` branch omits it (a symlink
/// there needs `SeCreateSymbolicLinkPrivilege`), and so does this one.
#[cfg(unix)]
#[test]
fn lstat_reports_the_links_own_mode() {
    let scratch = Scratch::new("lstat");
    let dir = scratch.dir();
    let output = run(&format!(
        r#"
        print("mkdir", os.mkdir({dir:?}, 0o755));
        var fd = os.open({dir:?} + "/target", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666);
        os.close(fd);
        print("symlink", os.symlink("target", {dir:?} + "/link"));
        var [link, err] = os.lstat({dir:?} + "/link");
        print("lstat-err", err);
        print("is-link", (link.mode & os.S_IFMT) === os.S_IFLNK);
        var [target, _] = os.stat({dir:?} + "/link");
        print("follows-to-regular", (target.mode & os.S_IFMT) === os.S_IFREG);
        "#
    ));
    assert!(output.contains("symlink 0"), "{output}");
    assert!(output.contains("lstat-err 0"), "{output}");
    assert!(
        output.contains("is-link true"),
        "`lstat` must not follow the link:\n{output}"
    );
    assert!(
        output.contains("follows-to-regular true"),
        "`stat` must follow it:\n{output}"
    );
}

/// `os.mkdir` / `os.readdir` / `os.remove` round-trip, sorted.
///
/// `readdir` sorts because two listings of one directory have to compare equal in a script,
/// and the order `FindFirstFile` returns is not the order `readdir` does.
#[test]
fn directories_round_trip() {
    let scratch = Scratch::new("dirs");
    let dir = format!("{}/nutshell", scratch.dir());
    let output = run(&format!(
        r#"
        print("mkdir", os.mkdir({dir:?}));
        var fd, i;
        for (i = 0; i < 3; i++) {{
            fd = os.open({dir:?} + "/f" + (3 - i) + ".txt",
                         os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666);
            os.close(fd);
        }}
        var [names, err] = os.readdir({dir:?});
        print("err", err);
        print("names", names.join(","));
        print("rm", os.remove({dir:?} + "/f1.txt"));
        var [after, _] = os.readdir({dir:?});
        print("after", after.join(","));
        "#
    ));
    assert!(output.contains("mkdir 0"), "{output}");
    assert!(output.contains("err 0"), "{output}");
    assert!(
        output.contains("names f1.txt,f2.txt,f3.txt"),
        "the listing has to be sorted:\n{output}"
    );
    assert!(output.contains("rm 0"), "{output}");
    assert!(output.contains("after f2.txt,f3.txt"), "{output}");
}

/// `os.rename` and `os.getcwd`/`os.chdir` — the two calls that most obviously differ
/// underneath and least obviously differ from a script's point of view.
#[test]
fn rename_and_cwd() {
    let scratch = Scratch::new("cwd");
    let from = scratch.file("from.txt");
    let to = scratch.file("to.txt");
    let dir = scratch.dir();
    let original = std::env::current_dir().expect("cwd");
    let output = run(&format!(
        r#"
        var fd = os.open({from:?}, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666);
        os.close(fd);
        print("rename", os.rename({from:?}, {to:?}));
        print("gone", os.open({from:?}, os.O_RDONLY, 0o666));
        print("chdir", os.chdir({dir:?}));
        var [cwd, err] = os.getcwd();
        print("err", err);
        print("basename", cwd.split("/").pop().split("\\").pop());
        "#
    ));
    assert!(output.contains("rename 0"), "{output}");
    assert!(
        output.contains(&format!("gone -{}", quickjs_host::sys::errno::ENOENT)),
        "the old name has to be gone:\n{output}"
    );
    assert!(output.contains("chdir 0"), "{output}");
    assert!(output.contains("basename qjs-portable-cwd-"), "{output}");
    // `os.chdir` moves the whole process, so the test has to put it back or every later
    // test in this binary runs from the scratch directory.
    std::env::set_current_dir(original).expect("restore cwd");
}

/// `std.open` and `std.fdopen` reach the same bytes through the `FILE` layer.
///
/// This is `test_file1` of the reference's own suite, reduced to the parts that hold on both
/// platforms: write, seek to end, `tell` agrees, seek back, read out.
///
/// `tell()`, not `seek()`'s return value: `js_std_file_seek` returns `fseek`'s `0` or
/// `-errno`, and the reference's own test asserts the size through `tell` for exactly that
/// reason. Getting this wrong is easy — the first version of this test asserted
/// `seek(0, SEEK_END) === 12` and the reference answers `0` too.
#[test]
fn file_object_round_trip() {
    let scratch = Scratch::new("file");
    let path = scratch.file("file.txt");
    let output = run(&format!(
        r#"
        var f = std.open({path:?}, "w");
        f.puts("hello world\n");
        f.close();
        var g = std.open({path:?}, "r");
        g.seek(0, std.SEEK_END);
        print("size", g.tell());
        g.seek(0, std.SEEK_SET);
        print("text", g.readAsString());
        print("close", g.close());
        "#
    ));
    assert!(
        output.contains("size 12"),
        "eleven characters plus the newline:\n{output}"
    );
    assert!(
        output.contains("text hello world"),
        "the bytes have to come back:\n{output}"
    );
}

/// `std.fdopen` takes a descriptor `os.open` produced, and closes it exactly once.
///
/// The reference's own `test_os_exec` does `var p = os.pipe(); std.fdopen(p[0], "r")`, so the
/// hand-off is part of the contract. `pipe` is Unix-only, so the descriptor here comes from
/// `os.open` — same table entry, same transfer of ownership, and a path that exists on both
/// platforms.
#[test]
fn fdopen_takes_ownership_of_an_os_descriptor() {
    let scratch = Scratch::new("fdopen");
    let path = scratch.file("shared.txt");
    let output = run(&format!(
        r#"
        var fd = os.open({path:?}, os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o666);
        var f = std.fdopen(fd, "w");
        f.puts("through FILE\n");
        f.close();
        // The descriptor went with the FILE: `os.close` must not close it a second time,
        // which on Windows would be a slot number reused by the next `os.open`.
        print("os-close", os.close(fd));
        var g = std.open({path:?}, "r");
        print("text", g.readAsString());
        g.close();
        "#
    ));
    assert!(
        output.contains(&format!("os-close -{}", quickjs_host::sys::errno::EBADF)),
        "the table entry has to be gone after `fdopen`:\n{output}"
    );
    assert!(output.contains("text through FILE"), "{output}");
}

/// `os.utimes` sets the modification time a script then reads back through `os.stat`.
///
/// Asserted as a one-second window rather than an exact value: the filesystems this builds on
/// disagree about sub-second timestamps, and the reference's own tests do not depend on more
/// precision than that.
#[test]
fn utimes_is_visible_through_stat() {
    let scratch = Scratch::new("utimes");
    let path = scratch.file("stamped.txt");
    let output = run(&format!(
        r#"
        var fd = os.open({path:?}, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o666);
        os.close(fd);
        var when = 1000000000000;   // 2001-09-09T01:46:40Z
        print("utimes", os.utimes({path:?}, when, when));
        var [st, _] = os.stat({path:?});
        print("mtime", Math.round(st.mtime / 1000));
        "#
    ));
    assert!(output.contains("utimes 0"), "{output}");
    assert!(
        output.contains("mtime 1000000000"),
        "the timestamp has to land where it was put:\n{output}"
    );
}

/// The three standard streams answer 0/1/2 through the descriptor table.
///
/// `repl.js` does `os.setReadHandler(std.in.fileno(), …)`, so this number is load-bearing.
/// On Windows the slot allocator has to leave 0/1/2 alone forever, which is what the
/// `descriptor_numbers_round_trip` test's `open 3` also checks.
#[test]
fn standard_streams_are_zero_one_two() {
    let output = run(r#"
        print(std.in.fileno(), std.out.fileno(), std.err.fileno());
        print("isatty0", typeof os.isatty(0));
        "#);
    assert!(output.contains("0 1 2"), "{output}");
    assert!(output.contains("isatty0 boolean"), "{output}");
}

/// `os.remove` deletes a directory as well as a file.
///
/// `remove(3)` falls back to `rmdir` when `unlink` refuses a directory, and the reference
/// calls `remove`, not `unlink` — so `os.remove("/tmp/somedir")` succeeds there. The fallback
/// is spelled differently on Windows (`RemoveDirectoryW`), which makes this worth pinning.
#[test]
fn remove_handles_a_directory() {
    let scratch = Scratch::new("remove");
    let dir = format!("{}/empty", scratch.dir());
    let output = run(&format!(
        r#"
        print("mkdir", os.mkdir({dir:?}));
        print("remove", os.remove({dir:?}));
        print("again", os.remove({dir:?}));
        "#
    ));
    assert!(output.contains("mkdir 0"), "{output}");
    assert!(output.contains("remove 0"), "{output}");
    assert!(
        output.contains(&format!("again -{}", quickjs_host::sys::errno::ENOENT)),
        "removing it twice is ENOENT, not a crash:\n{output}"
    );
}

/// `os.setReadHandler` accepts stdin everywhere, and *only* stdin where the host cannot
/// watch other descriptors.
///
/// This one is a deliberate deviation from the reference, and the test exists to keep the
/// deviation visible rather than tidy. `quickjs-libc.c`'s `_WIN32` branch accepts a handler
/// on any `fd` and then puts only `fd == 0` in its `WaitForMultipleObjects` list, so the
/// handler never fires and nothing says why. We answer `TypeError` instead: a script that
/// waits forever and a script that throws both need fixing, but only one of them tells you.
///
/// `crate::fds::ARBITRARY_FDS` is the thing being tested — before this test it was a
/// constant that described an intent no code read.
#[test]
fn set_read_handler_is_stdin_only_where_that_is_the_truth() {
    let output = run(r#"
        print("stdin", (function () {
            try { os.setReadHandler(0, null); return "ok"; }
            catch (e) { return e.name; }
        })());
        print("stdin-write", (function () {
            try { os.setWriteHandler(0, null); return "ok"; }
            catch (e) { return e.name; }
        })());
        print("other", (function () {
            try { os.setReadHandler(3, null); return "ok"; }
            catch (e) { return e.name; }
        })());
        "#);
    assert!(output.contains("stdin ok"), "{output}");
    assert!(output.contains("stdin-write ok"), "{output}");
    let expected = if quickjs_host::fds::ARBITRARY_FDS {
        "other ok"
    } else {
        "other TypeError"
    };
    assert!(
        output.contains(expected),
        "expected `{expected}` from the same constant the host branches on:\n{output}"
    );
}

/// `std.popen` runs the platform's shell, not `sh`.
///
/// The reference calls `popen(3)`; on Windows the CRT's `_popen` runs `cmd.exe /c`. Spawning
/// a hard-coded `sh` there fails with `ENOENT` on a stock install — the function type-checks,
/// every call returns `null`, and `.errno` blames the script.
#[test]
fn popen_uses_the_platform_shell() {
    let output = run(r#"
        var f = std.popen("echo hi", "r");
        print("open", f !== null);
        print("read", f ? f.readAsString().trim() : "");
        if (f) f.close();
        "#);
    assert!(output.contains("open true"), "{output}");
    assert!(output.contains("read hi"), "{output}");
}
