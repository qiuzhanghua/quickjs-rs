//! The `os` module: the file, directory and process surface.
//!
//! # The error protocol is not exceptions
//!
//! The reference has **two** failure conventions and both are load-bearing. It is worth
//! stating both plainly, because a single consistent one is the obvious "improvement" and
//! it is wrong.
//!
//! **Pair functions** return `[value, errno]` with a **positive** errno, built by
//! `make_obj_error`/`make_string_error` in `quickjs-libc.c`:
//!
//! ```text
//! os.stat os.lstat os.readlink os.realpath os.readdir os.getcwd os.utimes
//! ```
//!
//! **Bare functions** return the value itself, and a **negative** errno on failure — that
//! is `js_get_errno`, which is `if (ret == -1) ret = -errno;`:
//!
//! ```text
//! os.open os.close os.seek os.read os.write os.mkdir os.remove os.rename os.chdir
//! ```
//!
//! ```text
//! > os.stat("/nonexistent")     [null, 2]     // positive errno, in a pair
//! > os.mkdir("/tmp", 0o755)     -17           // negative errno, bare
//! > os.open("/tmp", os.O_RDONLY) 3            // the fd itself, bare
//! ```
//!
//! Two more asymmetries in the same spirit: `os.isatty` returns a bare Boolean, and
//! `os.pipe` returns a bare `[read_fd, write_fd]` (a `null` on failure, not a pair). The
//! per-function expectations live in `crates/quickjs-host/tests/os_diff.rs`, generated from
//! `qjs --std` rather than from this comment.
//!
//! # Why `rustix`, and where `unsafe` would otherwise have gone
//!
//! NFR-6 confines `unsafe` to four engine modules. Two things here would have broken that:
//! calling `libc` directly, and turning a script-supplied fd number back into a descriptor
//! (`BorrowedFd::borrow_raw` is `unsafe`). `rustix` covers the first; [`crate::fdtable`]
//! covers the second by keeping the `OwnedFd` on the host side. So this module has no
//! `unsafe` at all.
//!
//! # Descriptors the host does not own
//!
//! `os.read(0, …)` and `os.write(1, …)` reach the real standard streams through
//! `std::io::stdin()`/`stdout()`, which are safe. Anything else the script did not open
//! through `os.open`/`os.pipe` reports `EBADF`, because this process genuinely does not own
//! it — and saying so is better than guessing.

use quickjs::{HostSurface, Interp, JsResult, Value};

use crate::fdtable::{FdTable, Shared};
use crate::sys;

/// Convenience: `(value, errno)` pairs and the bare-errno conventions all take this.
use std::io;

/// How often a path argument is read.
fn path(interp: &mut Interp<'_>, args: &[Value], index: usize) -> JsResult<String> {
    match args.get(index) {
        Some(value) => interp.to_js_string(value),
        None => Ok(String::new()),
    }
}

/// `[value, errno]`.
fn pair(interp: &mut Interp<'_>, value: Value, errno: i32) -> Value {
    Value::Object(interp.new_array(vec![value, Value::Int(errno)]))
}

fn ok_pair(interp: &mut Interp<'_>, value: Value) -> Value {
    pair(interp, value, 0)
}

/// The errno a failed `io::Error` reports, in the vocabulary `std.Error` exports.
///
/// A named function rather than `sys::errno` at each call site because this is the one place
/// the platform difference lives, and `os` should read as if there were none.
fn errno_of(error: &io::Error) -> i32 {
    sys::errno(error)
}

/// The bare convention for a call that already answers an errno.
///
/// Two spellings of `signed`/`signed_zero` exist because there are two sources: an
/// `io::Result` from `std`, whose error still has to be translated ([`errno_of`]), and an
/// errno the descriptor table already resolved. Converting the second into an `io::Error`
/// just so this could re-translate it is what produced a real bug — `errno(9)` on Windows
/// means `ERROR_INVALID_HANDLE`, not `EBADF`, so a manufactured `EBADF` came back as `EIO`.
/// Keep the two paths apart instead.
fn signed_errno(result: Result<i64, i32>) -> Value {
    match result {
        Ok(value) => Value::Float(value as f64),
        Err(errno) => Value::Int(-errno),
    }
}

/// [`signed_errno`] for functions whose success value is an errno-shaped zero.
fn signed_zero_errno(result: Result<(), i32>) -> Value {
    match result {
        Ok(()) => Value::Int(0),
        Err(errno) => Value::Int(-errno),
    }
}

/// `dup(2)` against the descriptor table.
///
/// `None` when the number is not something this host owns, which every caller turns into
/// `EBADF` — the same answer `os.read` gives, for the same reason.
#[cfg(unix)]
fn duplicate(table: &FdTable, fd: i32) -> Option<io::Result<sys::Handle>> {
    table.with_mut(fd, |handle| handle.try_clone())
}

/// The descriptor behind a duplicated handle, for handing to a child's stdio.
#[cfg(unix)]
fn owned_fd(handle: sys::Handle) -> Option<std::os::fd::OwnedFd> {
    match handle {
        sys::Handle::File(file, _) => Some(file.into()),
        // `try_clone` always answers a `File`; the standard variants cannot appear here.
        _ => None,
    }
}

/// The bare convention for functions whose success value is itself an errno-shaped zero.
fn signed_zero(result: io::Result<()>) -> Value {
    match result {
        Ok(()) => Value::Int(0),
        Err(error) => Value::Int(-errno_of(&error)),
    }
}

/// `EBADF`, reported for a descriptor this process does not own.
#[cfg(unix)]
const EBADF: i32 = sys::errno::EBADF;
/// `EINVAL`, reported for an argument of the wrong shape.
const EINVAL: i32 = sys::errno::EINVAL;

/// The members of `os`, as `(name, value)` — one list, two consumers.
///
/// `qjs --std` mounts them on the global object; `import * as os from "os"` registers them
/// as a module's exports (`docs/test262-status.md` §4.37). Both have to see the *same*
/// members, and until this function existed there was only one consumer, so the second one
/// silently did not exist at all.
///
/// The table is the caller's because `std.fdopen` has to see the descriptors `os.open` and
/// `os.pipe` produced. See [`crate::fdtable::Shared`].
pub fn exports<H: HostSurface>(
    host: &mut H,
    table: &Shared,
) -> quickjs::Result<Vec<(String, Value)>> {
    let mut out = Vec::with_capacity(functions(table).len() + constants().len() + 1);
    for (name, length, body) in functions(table) {
        let function = host.new_host_function_value(name, length, body)?;
        out.push((name.to_string(), function));
    }
    for (name, value) in constants() {
        out.push((name.to_string(), Value::Int(value)));
    }
    // `os.setTimeout`/`clearTimeout` live here in the reference too (`js_os_funcs`); they
    // are in their own module because the engine owns the timer queue, not because they
    // belong anywhere but `os`.
    out.extend(crate::timers::exports(host)?);
    // `os.platform` is a string property in the reference, not a function.
    out.push(("platform".to_string(), host.new_string(PLATFORM)));
    Ok(out)
}

/// Install `os` into `object`, sharing `table` with `std`.
pub fn install<H: HostSurface>(
    host: &mut H,
    object: &Value,
    table: &Shared,
) -> quickjs::Result<()> {
    if object.as_object().is_none() {
        return Err(quickjs::Error::Exception(
            "os: target is not an object".to_string(),
        ));
    }
    for (name, value) in exports(host, table)? {
        host.set_property(object, &name, value)?;
    }
    Ok(())
}

type Body = Box<dyn for<'i> FnMut(&mut Interp<'i>, Value, &[Value]) -> JsResult<Value>>;

fn functions(table: &Shared) -> Vec<(&'static str, u32, Body)> {
    let mut out: Vec<(&'static str, u32, Body)> = Vec::new();
    macro_rules! add {
        ($name:literal, $length:expr, $body:expr) => {{
            let table = table.clone();
            out.push((
                $name,
                $length,
                Box::new(move |interp, this, args| $body(interp, this, args, &table)),
            ));
        }};
    }
    // The portable half. Everything below the `cfg(unix)` marker is absent on Windows for
    // the same reason it is absent from the reference's `_WIN32` branch: `fork`/`execve`
    // do not exist there, and a symlink needs a privilege most users do not have. Gating per
    // *function* rather than wrapping the whole module is what keeps the difference visible
    // (`docs/m16-plan.md` §2.2).
    add!("open", 3, os_open);
    add!("close", 1, os_close);
    add!("seek", 3, os_seek);
    add!("read", 4, os_read);
    add!("write", 4, os_write);
    add!("remove", 1, os_remove);
    add!("rename", 2, os_rename);
    add!("stat", 1, os_stat);
    add!("utimes", 3, os_utimes);
    add!("realpath", 1, os_realpath);
    add!("mkdir", 1, os_mkdir);
    add!("readdir", 1, os_readdir);
    add!("chdir", 1, os_chdir);
    add!("getcwd", 0, os_getcwd);
    add!("isatty", 1, os_isatty);
    #[cfg(unix)]
    {
        add!("pipe", 0, os_pipe);
        add!("lstat", 1, os_lstat);
        add!("symlink", 2, os_symlink);
        add!("readlink", 1, os_readlink);
        add!("getpid", 0, os_getpid);
        add!("exec", 1, os_exec);
        add!("waitpid", 2, os_waitpid);
        add!("kill", 2, os_kill);
        add!("dup", 1, os_dup);
        add!("dup2", 2, os_dup2);
    }
    add!("now", 0, os_now);
    add!("sleep", 1, os_sleep);
    add!("sleepAsync", 1, os_sleep_async);
    add!("ttyGetWinSize", 1, os_tty_get_win_size);
    add!("ttySetRaw", 1, os_tty_set_raw);
    add!("setReadHandler", 2, os_set_read_handler);
    add!("setWriteHandler", 2, os_set_write_handler);
    add!("signal", 2, os_signal);
    out
}

/// The `O_*`, `S_IF*` and `SIG*` constants.
///
/// They land as plain `Int32` properties (`JS_PROP_INT32_DEF` in the reference), so
/// `os.O_RDWR` is `2` rather than an opaque flag object.
///
/// The list is the reference's `js_os_funcs[]` minus what each platform lacks — see
/// `docs/m16-plan.md` §2.2. The split is per *constant*, not per table, so "Windows has no
/// `SIGQUIT`" is one line here instead of an invisible difference between two tables.
fn constants() -> Vec<(&'static str, i32)> {
    let mut out = open_flags();
    out.extend(file_type_bits());
    out.extend(signal_bits());
    out
}

/// `O_*`, including the two Windows-only members.
fn open_flags() -> Vec<(&'static str, i32)> {
    use sys::oflag;
    #[allow(unused_mut)]
    let mut out = vec![
        ("O_RDONLY", oflag::RDONLY as i32),
        ("O_WRONLY", oflag::WRONLY as i32),
        ("O_RDWR", oflag::RDWR as i32),
        ("O_APPEND", oflag::APPEND as i32),
        ("O_CREAT", oflag::CREAT as i32),
        ("O_EXCL", oflag::EXCL as i32),
        ("O_TRUNC", oflag::TRUNC as i32),
    ];
    // `O_BINARY`/`O_TEXT` exist only on Windows, and only because the CRT's `open` needs
    // telling. They are still exported so a script written against `qjs.exe` keeps working;
    // see `sys::open` for why they change nothing here.
    #[cfg(windows)]
    out.extend([
        ("O_BINARY", oflag::BINARY as i32),
        ("O_TEXT", oflag::TEXT as i32),
    ]);
    out
}

/// The `st_mode` bits `os.stat` reports.
///
/// `S_SEEK_SET` and friends are **not** here: the reference defines them in `js_std_funcs`
/// only (`std.SEEK_SET`), and `os` has never had them. We used to export all three from
/// `os` too, which is one of the two differences `docs/test262-status.md` §4.37 counted.
#[cfg(unix)]
fn file_type_bits() -> Vec<(&'static str, i32)> {
    use rustix::fs::{FileType, Mode};
    // `rustix` models the `S_IF*` values as `FileType` discriminants rather than `Mode`
    // bits: the same numbers in a different shape.
    let f = |kind: FileType| kind as isize as i32;
    vec![
        // POSIX fixes the file-type mask at 0170000; Linux and macOS agree.
        ("S_IFMT", 0o170000),
        ("S_IFIFO", f(FileType::Fifo)),
        ("S_IFCHR", f(FileType::CharacterDevice)),
        ("S_IFDIR", f(FileType::Directory)),
        ("S_IFBLK", f(FileType::BlockDevice)),
        ("S_IFREG", f(FileType::RegularFile)),
        ("S_IFLNK", f(FileType::Symlink)),
        ("S_IFSOCK", f(FileType::Socket)),
        ("S_ISUID", Mode::SUID.bits() as i32),
        ("S_ISGID", Mode::SGID.bits() as i32),
    ]
}

/// The same bits on Windows, where half of them do not exist.
///
/// The values are MinGW's `sys/stat.h`, which is what the reference compiles against
/// (`Makefile:92` cross-compiles with `x86_64-w64-mingw32-`). MinGW's `S_IF*` happen to
/// coincide with POSIX's for the five it keeps, which is why the numbers below look
/// familiar — and why a script that compares `os.stat(p).mode & os.S_IFMT` against
/// `os.S_IFDIR` keeps working on both platforms.
#[cfg(windows)]
fn file_type_bits() -> Vec<(&'static str, i32)> {
    vec![
        ("S_IFMT", 0o170000),
        ("S_IFIFO", 0o010000),
        ("S_IFCHR", 0o020000),
        ("S_IFDIR", 0o040000),
        ("S_IFBLK", 0o060000),
        ("S_IFREG", 0o100000),
    ]
}

/// The signal numbers `os.signal` accepts.
///
/// Six on Windows and seventeen on Unix, which is the reference's own split: the `_WIN32`
/// branch of `js_os_funcs` lists exactly `SIGINT`/`SIGABRT`/`SIGFPE`/`SIGILL`/`SIGSEGV`/
/// `SIGTERM`, because those are the ones the CRT's `signal()` understands. Exporting
/// `SIGSTOP` there would be a constant no call could honour.
#[cfg(unix)]
fn signal_bits() -> Vec<(&'static str, i32)> {
    use rustix::process::Signal as S;
    vec![
        ("SIGINT", S::INT.as_raw()),
        ("SIGABRT", S::ABORT.as_raw()),
        ("SIGALRM", S::ALARM.as_raw()),
        ("SIGCHLD", S::CHILD.as_raw()),
        ("SIGCONT", S::CONT.as_raw()),
        ("SIGFPE", S::FPE.as_raw()),
        ("SIGILL", S::ILL.as_raw()),
        ("SIGPIPE", S::PIPE.as_raw()),
        ("SIGQUIT", S::QUIT.as_raw()),
        ("SIGSEGV", S::SEGV.as_raw()),
        ("SIGSTOP", S::STOP.as_raw()),
        ("SIGTERM", S::TERM.as_raw()),
        ("SIGTSTP", S::TSTP.as_raw()),
        ("SIGTTIN", S::TTIN.as_raw()),
        ("SIGTTOU", S::TTOU.as_raw()),
        ("SIGUSR1", S::USR1.as_raw()),
        ("SIGUSR2", S::USR2.as_raw()),
        // `waitpid`'s "do not block" flag, which `test_os_exec()` passes directly.
        (
            "WNOHANG",
            rustix::process::WaitOptions::NOHANG.bits() as i32,
        ),
    ]
}

/// The CRT's six, with the CRT's numbers.
///
/// These are `signal.h`'s values on every MSVC since 1997 and on MinGW, so they are written
/// down: there is no runtime to ask, and a table of one platform's constants is exactly what
/// the reference's `_WIN32` branch is too.
#[cfg(windows)]
fn signal_bits() -> Vec<(&'static str, i32)> {
    vec![
        ("SIGINT", 2),
        ("SIGABRT", 22),
        ("SIGFPE", 8),
        ("SIGILL", 4),
        ("SIGSEGV", 11),
        ("SIGTERM", 15),
    ]
}

/// `os.platform`, matching the reference's `OS_PLATFORM` macro.
///
/// The four branches are the reference's own (`quickjs-libc.c:4001`), including the two that
/// look odd until read against it: `_WIN32` answers `"win32"` — not `"windows"` — and
/// anything that is not Windows or Apple answers `"linux"`, because that macro's `#else` is
/// where Linux, the BSDs and every other Unix landed. Emscripten's `"js"` is not reproduced:
/// this engine does not target wasm.
pub const PLATFORM: &str = if cfg!(windows) {
    "win32"
} else if cfg!(target_os = "macos") {
    "darwin"
} else {
    "linux"
};

/// `os.open(path, flags, mode)` → `[fd, errno]`.
fn os_open(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    let flags = sys::OpenFlags::from_bits(args.get(1).map_or(0, |v| v.to_number() as u32));
    let mode = args.get(2).map_or(0o666, |v| v.to_number() as u32);
    // Bare, not a pair: `js_os_open` ends with `return JS_NewInt32(ctx, ret)`.
    match sys::open(&name, flags, mode) {
        Ok(handle) => Ok(Value::Int(table.adopt(handle))),
        Err(error) => Ok(Value::Int(-errno_of(&error))),
    }
}

/// `os.close(fd)` → `errno`.
fn os_close(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let _ = interp;
    // The table reports a positive errno internally (it is not a syscall); the script sees
    // the negative form, like every other bare function.
    let fd = args.first().map_or(-1, |v| v.to_number() as i32);
    let errno = table.close(fd);
    Ok(Value::Int(if errno == 0 { 0 } else { -errno }))
}

/// `os.seek(fd, offset, whence)` → `[position, errno]`.
fn os_seek(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |v| v.to_number() as i32);
    // `js_os_seek` reads the offset twice: `is_bigint = JS_IsBigInt(ctx, argv[1])` *before*
    // `JS_ToInt64Ext`, and the answer's type mirrors that flag — a BigInt in, a BigInt out.
    // Folding the argument through `to_number()` (which answers `0` for a BigInt) is what
    // made `os.seek(fd, BigInt(6), 0)` answer `0` where the reference answers `6n`.
    let offset_arg = args.get(1);
    let is_bigint = matches!(offset_arg, Some(Value::BigInt(_)));
    let offset = offset_arg.map_or(0, to_int64_ext);
    let whence = args.get(2).map_or(0, |v| v.to_number() as i32);
    // Bare: `js_os_seek` ends with `JS_NewInt64`, or `JS_NewBigInt64` for a BigInt offset.
    // The error path goes through the same call in C — `ret = -errno`, one shared return —
    // so a failure has to carry the type too: `6n`-style offsets fail as `-9n`, not `-9`.
    let answer = |result: i64| {
        if is_bigint {
            interp.bigint(quickjs::bigint::BigInt::from_i64(result))
        } else {
            // `JS_NewInt64`: an int32 when it fits, a double otherwise.
            match i32::try_from(result) {
                Ok(small) => Value::Int(small),
                Err(_) => Value::Float(result as f64),
            }
        }
    };
    let from = match whence {
        0 => io::SeekFrom::Start(offset.max(0) as u64),
        1 => io::SeekFrom::Current(offset),
        2 => io::SeekFrom::End(offset),
        // `lseek` reports `EINVAL` for any other origin. This used to seek from the end,
        // which is a wrong answer rather than an error — and on macOS `lseek` really does
        // accept 3/4 (`SEEK_DATA`/`SEEK_HOLE`), so there is no portable number to copy;
        // `rustix`'s `SeekFrom` cannot express them either.
        _ => return Ok(answer(-EINVAL as i64)),
    };
    let result = match table.seek(fd, from) {
        Ok(position) => position as i64,
        Err(errno) => -i64::from(errno),
    };
    Ok(answer(result))
}

/// `JS_ToInt64Ext`: a 64-bit conversion that accepts a `BigInt` and truncates it.
///
/// It is deliberately *not* `to_number()` — that answers `NaN` for a BigInt, and `NaN as
/// i64` is `0`, which is how the offset vanished.
fn to_int64_ext(value: &Value) -> i64 {
    if let Value::BigInt(big) = value {
        return big.to_i64_wrapping();
    }
    let number = value.to_number();
    if number.is_nan() || number.is_infinite() {
        return 0;
    }
    number as i64
}

/// The byte storage behind an `ArrayBuffer`, or behind a typed-array view of one.
///
/// The reference reads through `JS_GetArrayBuffer`, which accepts the buffer a typed array
/// is a view of — so `os.read(fd, buf.buffer, 0, len)` and `os.read(fd, buf, 0, len)` both
/// work there. Following `typed_array_parts` gives the same tolerance here.
pub(crate) fn buffer_storage(
    buffer: &Value,
) -> Option<std::rc::Rc<std::cell::RefCell<quickjs::object::BufferStorage>>> {
    let object = buffer.as_object()?;
    if let Some(storage) = object.array_buffer_storage() {
        return Some(storage);
    }
    let (backing, _, _, _) = object.typed_array_parts()?;
    backing.array_buffer_storage()
}

/// The byte window `(offset, end)` a read or write covers, clamped to the buffer.
fn window(buffer: &Value, args: &[Value]) -> Option<(usize, usize)> {
    let offset = args.get(2).map_or(0, |v| v.to_number() as usize);
    let length = args.get(3).map_or(0, |v| v.to_number() as usize);
    let size = buffer_storage(buffer)?.borrow().bytes.len();
    let end = offset.saturating_add(length).min(size);
    (offset < end).then_some((offset, end))
}

/// `os.read(fd, buffer, offset, length)` → `[bytes_read, errno]`.
///
/// The buffer is a `Uint8Array` (or any typed array) and the offsets are bytes, which is
/// what makes `os.read(fd, buf.buffer, 0, buf.length)` the idiom it is.
fn os_read(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |v| v.to_number() as i32);
    let Some(buffer) = args.get(1).cloned() else {
        return Ok(pair(interp, Value::Null, EINVAL));
    };
    let Some(bytes) = buffer_storage(&buffer) else {
        return Ok(pair(interp, Value::Null, EINVAL));
    };
    let Some((offset, end)) = window(&buffer, args) else {
        return Ok(Value::Int(0));
    };
    let mut chunk = vec![0u8; end - offset];
    // Bare: `js_os_read_write` ends with `JS_NewInt64(ctx, ret)`.
    match table.read(fd, &mut chunk) {
        Ok(count) => {
            bytes.borrow_mut().bytes[offset..offset + count].copy_from_slice(&chunk[..count]);
            // Reaching end of file on the process's stdin is what tells the REPL there are
            // no more lines. It is reported here rather than in `stdin.rs` because `os.read`
            // reaches descriptor 0 through the descriptor table's own standard-stream path,
            // so a `std.in` file object never sees the read.
            if count == 0 && fd == 0 {
                crate::stdio::note_stdin_eof();
            }
            Ok(Value::Float(count as f64))
        }
        Err(errno) => Ok(Value::Int(-errno)),
    }
}

/// `os.write(fd, buffer, offset, length)` → `[bytes_written, errno]`.
fn os_write(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |v| v.to_number() as i32);
    let Some(buffer) = args.get(1).cloned() else {
        return Ok(pair(interp, Value::Null, EINVAL));
    };
    let Some(bytes) = buffer_storage(&buffer) else {
        return Ok(pair(interp, Value::Null, EINVAL));
    };
    let Some((offset, end)) = window(&buffer, args) else {
        return Ok(Value::Int(0));
    };
    let chunk = bytes.borrow().bytes[offset..end].to_vec();
    let _ = interp;
    Ok(signed_errno(
        table.write(fd, &chunk).map(|count| count as i64),
    ))
}

/// `os.pipe()` → `[read_fd, write_fd]`.
///
/// Not a `[value, errno]` pair: the reference returns the two descriptors directly, and a
/// failure is a `TypeError` rather than an errno.
#[cfg(unix)]
fn os_pipe(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    match sys::pipe() {
        Ok((reader, writer)) => {
            let read = table.adopt(reader);
            let write = table.adopt(writer);
            Ok(Value::Object(
                interp.new_array(vec![Value::Int(read), Value::Int(write)]),
            ))
        }
        // `js_os_pipe` returns `JS_NULL` on failure, not a pair and not an exception.
        Err(_) => Ok(Value::Null),
    }
}

/// `os.remove(path)` → `errno`.
fn os_remove(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    // `unlink`, not `rmdir`: the reference reports EPERM/EISDIR for a directory rather than
    // falling back, so a script that passes one gets the same answer as upstream.
    // `remove(3)`, which unlinks a file *or* rmdirs a directory — the reference calls
    // `remove`, not `unlink`, so `os.remove("/tmp/somedir")` succeeds there.
    let removed = match std::fs::remove_file(&name) {
        Ok(()) => Ok(()),
        // `remove(3)` falls back to `rmdir` when `unlink` refuses a directory.
        Err(_) => std::fs::remove_dir(&name),
    };
    Ok(match removed {
        Ok(()) => Value::Int(0),
        Err(error) => Value::Int(-error.raw_os_error().unwrap_or(EINVAL)),
    })
}

/// `os.rename(from, to)` → `errno`.
fn os_rename(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let from = path(interp, args, 0)?;
    let to = path(interp, args, 1)?;
    // `std::fs::rename` is `rename(2)` on Unix and `MoveFileExW` with
    // `MOVEFILE_REPLACE_EXISTING` on Windows, which is what the CRT's `rename` does too.
    Ok(signed_zero(std::fs::rename(&from, &to)))
}

/// `os.stat(path)` → `[stat, errno]`.
fn os_stat(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    stat_into(interp, std::fs::metadata(&name))
}

/// `os.lstat(path)` → `[stat, errno]`, not following a final symlink.
///
/// Unix only: the reference's `_WIN32` branch has no `lstat`, and neither does the CRT. A
/// symlink on Windows is a different kind of object (a reparse point), and `std` has no
/// "do not follow" metadata call on either platform — `symlink_metadata` is the portable
/// spelling of exactly this, so the function would work if the reference offered it.
#[cfg(unix)]
fn os_lstat(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    stat_into(interp, std::fs::symlink_metadata(&name))
}

/// Build the JS object for a `struct stat`, in the reference's field order.
///
/// `mode` is an `Int32` while the rest are numbers, and `atime`/`mtime`/`ctime` are
/// **milliseconds** because scripts compare them against `Date.now()`.
///
/// `std::fs::Metadata` is the portable source: it is `stat(2)` on Unix and
/// `GetFileInformationByHandle` on Windows. What it cannot answer — device numbers, inodes,
/// link counts, owners, block counts — is filled with the values the CRT's `stat` fills on
/// Windows (zero for all of them, one for `nlink`), so a script reading those fields gets a
/// defined answer on both platforms rather than different nonsense.
fn stat_into(interp: &mut Interp<'_>, result: io::Result<std::fs::Metadata>) -> JsResult<Value> {
    let meta = match result {
        Ok(meta) => meta,
        Err(error) => return Ok(pair(interp, Value::Null, errno_of(&error))),
    };
    let object = interp.new_object(None);
    let millis = |time: io::Result<std::time::SystemTime>| Value::Float(millis_of(time));
    #[cfg(unix)]
    let (dev, ino, nlink, uid, gid, rdev, blocks) = {
        use std::os::unix::fs::MetadataExt;
        (
            meta.dev(),
            meta.ino(),
            meta.nlink(),
            meta.uid(),
            meta.gid(),
            meta.rdev(),
            meta.blocks(),
        )
    };
    // Windows has no inode, owner or block count. Zero is what the CRT's `stat` reports and
    // what the reference therefore passes to a script; `nlink` is 1 because every Windows
    // file has one name as far as the CRT is concerned.
    #[cfg(windows)]
    let (dev, ino, nlink, uid, gid, rdev, blocks) = (0u64, 0u64, 1u64, 0u32, 0u32, 0u64, 0u64);
    let fields: [(&str, Value); 12] = [
        ("dev", Value::Float(dev as f64)),
        ("ino", Value::Float(ino as f64)),
        ("mode", Value::Int(stat_mode(&meta))),
        ("nlink", Value::Float(nlink as f64)),
        ("uid", Value::Float(uid as f64)),
        ("gid", Value::Float(gid as f64)),
        ("rdev", Value::Float(rdev as f64)),
        ("size", Value::Float(meta.len() as f64)),
        ("blocks", Value::Float(blocks as f64)),
        ("atime", millis(meta.accessed())),
        ("mtime", millis(meta.modified())),
        ("ctime", millis(meta.created())),
    ];
    let _ = interp;
    for (name, value) in fields {
        object.define_data(name, value);
    }
    Ok(ok_pair(interp, Value::Object(object)))
}

/// `st_mode`.
///
/// Unix answers with the metadata's own `mode()`, which is `stat(2)`'s field: every
/// permission bit and the file-type bits. Synthesising it was the first version's mistake —
/// the file type came from `is_dir()` alone, so `os.lstat` on a symbolic link reported
/// `S_IFREG` and `test_std.js`'s `test_os` caught it:
///
/// ```text
/// assertion failed: got |32768|, expected |40960|      (S_IFREG vs S_IFLNK)
/// ```
///
/// It also dropped the real permission bits, and with them `os.S_ISUID`/`os.S_ISGID`, which
/// this engine exports.
#[cfg(unix)]
fn stat_mode(meta: &std::fs::Metadata) -> i32 {
    use std::os::unix::fs::MetadataExt;
    meta.mode() as i32
}

/// The synthesis Windows needs, because `Metadata` there has no `mode`.
///
/// Three file types are expressible — directory, symlink (a reparse point), regular — and
/// only one attribute, read-only, so the permission bits are the CRT's `_S_IREAD |
/// _S_IWRITE` unless the file is read-only. That is what `_stat` reports too.
#[cfg(windows)]
fn stat_mode(meta: &std::fs::Metadata) -> i32 {
    use std::os::windows::fs::MetadataExt;
    // `FILE_ATTRIBUTE_REPARSE_POINT` is what a symlink or a junction carries; `std`'s
    // `is_symlink` is the same test on both.
    let file_type = if meta.is_symlink() {
        0o120000 // S_IFLNK
    } else if meta.is_dir() {
        0o040000 // S_IFDIR
    } else {
        0o100000 // S_IFREG
    };
    let permissions = if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    };
    let _ = meta.file_attributes();
    file_type | permissions
}

/// The milliseconds-since-epoch `os.stat` reports, or `-1` when the platform omits the time.
fn millis_of(time: io::Result<std::time::SystemTime>) -> f64 {
    match time
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    {
        Some(since) => since.as_secs_f64() * 1000.0,
        None => -1.0,
    }
}

/// `os.utimes(path, atime_ms, mtime_ms)` → `errno`.
///
/// Two implementations because the platforms genuinely differ in what is reachable: Unix has
/// `utimensat` with nanoseconds and no need to open the file, while Windows has to open it
/// for writing attributes and set the times on the handle.
fn os_utimes(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    let milliseconds = |index: usize| args.get(index).map_or(0.0, Value::to_number);
    #[cfg(unix)]
    {
        let to_timespec = |ms: f64| rustix::fs::Timespec {
            tv_sec: (ms / 1000.0) as i64,
            tv_nsec: ((ms % 1000.0) * 1e6) as i64,
        };
        let times = rustix::fs::Timestamps {
            last_access: to_timespec(milliseconds(1)),
            last_modification: to_timespec(milliseconds(2)),
        };
        Ok(signed_zero_errno(
            rustix::fs::utimensat(rustix::fs::CWD, &name, &times, rustix::fs::AtFlags::empty())
                .map_err(|error| errno_of(&error.into())),
        ))
    }
    #[cfg(windows)]
    {
        // `SetFileTime` needs a handle with `FILE_WRITE_ATTRIBUTES`, which `OpenOptions`
        // asks for when `write` is set. Opening for write is therefore unavoidable here and
        // is not a difference in intent: the reference's `utimes` goes through the CRT,
        // which does the same thing internally.
        let set = || -> io::Result<()> {
            let file = std::fs::OpenOptions::new().write(true).open(&name)?;
            let mut times = std::fs::FileTimes::new();
            // `-1` (or anything below zero) means "leave this one alone", which is what
            // `utimes` does with a null `timeval`.
            if milliseconds(1) >= 0.0 {
                times = times.set_accessed(epoch_plus(milliseconds(1)));
            }
            if milliseconds(2) >= 0.0 {
                times = times.set_modified(epoch_plus(milliseconds(2)));
            }
            file.set_times(times)
        };
        Ok(signed_zero(set()))
    }
}

/// A `SystemTime` `ms` milliseconds after the epoch, saturating at the epoch for negatives.
#[cfg(windows)]
fn epoch_plus(ms: f64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(ms.max(0.0) as u64))
        .unwrap_or(std::time::UNIX_EPOCH)
}

/// `os.realpath(path)` → `[path, errno]`.
fn os_realpath(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    // `realpath` is not in `rustix`; `std`'s is the same call behind a safe signature.
    match std::fs::canonicalize(&name) {
        Ok(resolved) => {
            let text = resolved.to_string_lossy().into_owned();
            Ok(ok_pair(interp, interp.string(text)))
        }
        // An empty string, for the same reason as `readlink`.
        Err(error) => Ok(pair(
            interp,
            interp.string(""),
            error.raw_os_error().unwrap_or(EINVAL),
        )),
    }
}

/// `os.symlink(target, path)` → `errno`.
///
/// Unix only. Windows has symlinks, but creating one needs `SeCreateSymbolicLinkPrivilege`
/// (or Developer Mode), and the reference's `_WIN32` branch omits the function entirely
/// rather than offering one that fails for most users.
#[cfg(unix)]
fn os_symlink(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let target = path(interp, args, 0)?;
    let name = path(interp, args, 1)?;
    Ok(Value::Int(match rustix::fs::symlink(&target, &name) {
        Ok(()) => 0,
        Err(error) => errno_of(&error.into()),
    }))
}

/// `os.readlink(path)` → `[target, errno]`. Unix only, for the same reason as `os.symlink`.
#[cfg(unix)]
fn os_readlink(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    match rustix::fs::readlink(&name, Vec::new()) {
        Ok(target) => {
            let text = target.to_string_lossy().into_owned();
            Ok(ok_pair(interp, interp.string(text)))
        }
        // `make_string_error` puts an *empty string* in the value slot, not `null`.
        Err(error) => Ok(pair(interp, interp.string(""), errno_of(&error.into()))),
    }
}

/// `os.mkdir(path, mode)` → `errno`.
///
/// The reference's `js_os_mkdir` is `mkdir(path, mode)`. `std::fs::create_dir` is the same
/// call on Unix but takes no mode, so the permissions are applied afterwards — and only
/// there, because on Windows a directory's ACL has nothing to do with those bits and the
/// CRT's `_mkdir` ignores the argument too.
fn os_mkdir(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    let mode = args.get(1).map_or(0o777, |v| v.to_number() as u32);
    let created = std::fs::create_dir(&name).map_err(|error| errno_of(&error));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if created.is_ok() {
            // A best-effort chmod: `mkdir(2)`'s mode is filtered through the umask, and a
            // failure here (an exotic filesystem) should not turn a successful mkdir into an
            // error the caller cannot act on.
            let _ = std::fs::set_permissions(&name, std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(windows)]
    let _ = mode;
    Ok(signed_zero_errno(created))
}

/// `os.readdir(path)` → `[names, errno]`, sorted.
///
/// Sorted because two listings of the same directory have to compare equal in a script;
/// the reference sorts for the same reason.
///
/// `std::fs::read_dir` on both platforms: it is `opendir`/`readdir` on Unix (so a regular
/// file still answers `ENOTDIR`, which is the behaviour `rustix`'s `DIRECTORY` flag used to
/// buy) and `FindFirstFile` on Windows. Neither yields `.`/`..`, and the filter below stays
/// because the reference's loop has one.
fn os_readdir(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    let listing = match std::fs::read_dir(&name) {
        Ok(listing) => listing,
        Err(error) => return Ok(pair(interp, Value::Null, errno_of(&error))),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in listing {
        // A damaged entry ends the listing rather than failing the whole call, which is what
        // the reference's `while (readdir(...))` loop does.
        let Ok(entry) = entry else { break };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "." && name != ".." {
            names.push(name);
        }
    }
    names.sort();
    let elements = names.into_iter().map(|name| interp.string(name)).collect();
    let array = interp.new_array(elements);
    Ok(ok_pair(interp, Value::Object(array)))
}

/// `os.chdir(path)` → `errno`.
fn os_chdir(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let name = path(interp, args, 0)?;
    Ok(signed_zero(std::env::set_current_dir(&name)))
}

/// `os.getcwd()` → `[path, errno]`.
fn os_getcwd(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    match std::env::current_dir() {
        Ok(directory) => {
            let text = directory.to_string_lossy().into_owned();
            Ok(ok_pair(interp, interp.string(text)))
        }
        Err(error) => Ok(pair(interp, interp.string(""), errno_of(&error))),
    }
}

/// `os.isatty(fd)` → `bool`.
///
/// A bare Boolean, not a pair — one of the asymmetries that makes this module look
/// inconsistent until it is read against `quickjs-libc.c`.
fn os_isatty(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &FdTable,
) -> JsResult<Value> {
    let _ = interp;
    let fd = args.first().map_or(-1, |v| v.to_number() as i32);
    Ok(Value::Bool(
        table
            .with_mut(fd, |handle| handle.is_terminal())
            .unwrap_or(false),
    ))
}

/// `os.getpid()` → `number`.
///
/// Unix only. Windows has `GetCurrentProcessId`, but the reference's `_WIN32` branch omits
/// the function, and a pid there would be useless to the rest of this API anyway: there is
/// no `os.kill` and no `os.waitpid` for it to pair with.
#[cfg(unix)]
fn os_getpid(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
    _table: &FdTable,
) -> JsResult<Value> {
    let _ = interp;
    Ok(Value::Float(
        rustix::process::getpid().as_raw_nonzero().get() as f64,
    ))
}

// ---------------------------------------------------------------------------
// Processes: `exec`, `waitpid`, `kill`, `dup`, `dup2`.
// ---------------------------------------------------------------------------

/// The `stdin`/`stdout`/`stderr` option names, in the order the descriptors are numbered.
#[cfg(unix)]
const STD_NAMES: [&str; 3] = ["stdin", "stdout", "stderr"];

/// Read `options[name]` as a Boolean, defaulting when the option is absent.
///
/// The reference's `get_bool_option` runs `JS_ToBool` on whatever is there, so `0`, `""`
/// and `null` all turn an option *off* — `{ block: 0 }` is asynchronous, not blocking.
#[cfg(unix)]
fn bool_option(interp: &mut Interp<'_>, options: &Value, name: &str) -> JsResult<Option<bool>> {
    let Some(object) = options.as_object() else {
        return Ok(None);
    };
    let key = quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new(name));
    match interp.get_property_key(object, &key)? {
        None | Some(Value::Undefined) => Ok(None),
        Some(value) => Ok(Some(value.to_boolean())),
    }
}

/// Read `options[name]` as a number when present.
#[cfg(unix)]
fn number_option(interp: &mut Interp<'_>, options: &Value, name: &str) -> JsResult<Option<f64>> {
    let Some(object) = options.as_object() else {
        return Ok(None);
    };
    let key = quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new(name));
    match interp.get_property_key(object, &key)? {
        None | Some(Value::Undefined) => Ok(None),
        Some(value) => Ok(Some(value.to_number())),
    }
}

/// Read `options[name]` as a string, distinguishing absent from empty.
#[cfg(unix)]
fn string_option(interp: &mut Interp<'_>, options: &Value, name: &str) -> JsResult<Option<String>> {
    let Some(object) = options.as_object() else {
        return Ok(None);
    };
    let key = quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new(name));
    match interp.get_property_key(object, &key)? {
        None | Some(Value::Undefined) => Ok(None),
        Some(value) => Ok(Some(interp.to_js_string(&value)?)),
    }
}

/// `os.exec(args, options?)` — run a program.
///
/// Unix only. There is no Windows equivalent of `fork`/`execve`, and the reference's
/// `_WIN32` branch does not offer one either (`docs/m16-plan.md` §5): a Windows program
/// that wants a child uses `CreateProcess` and waits on a handle, which is a different API
/// shape — no descriptor redirection through numbers, no wait status to decode.
///
/// Returns the exit code, or a **negative** signal number when the child was killed, or the
/// pid when `options.block` is false. A program that cannot be started exits 127, which is
/// what the reference's child does after a failed `execve` — so the caller sees 127 rather
/// than an exception.
///
/// # The options
///
/// `stdin`/`stdout`/`stderr` name descriptors this host knows about, which is more
/// restrictive than the reference: it does `dup2(fd, i)` on whatever number it is given, so
/// a script could redirect to a descriptor it opened some other way. Here the number has to
/// be in the shared descriptor table — the same rule `os.read` follows — and an unknown one
/// makes the child fail to start (exit 127) instead of silently redirecting nowhere.
#[cfg(unix)]
fn os_exec(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &Shared,
) -> JsResult<Value> {
    // `args` is array-like: the reference reads `length` and then each index, so anything
    // with those properties works and a plain string is `length`-less (undefined → 0 → the
    // "invalid number of arguments" error below).
    let Some(array) = args.first() else {
        return Err(interp.type_error("invalid number of arguments"));
    };
    let count = match array.as_object() {
        Some(object) => {
            let key = quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new("length"));
            match interp.get_property_key(object, &key)? {
                Some(value) => value.to_number() as i64,
                None => 0,
            }
        }
        None => 0,
    };
    if !(1..=65535).contains(&count) {
        return Err(interp.type_error("invalid number of arguments"));
    }
    let Some(object) = array.as_object() else {
        return Err(interp.type_error("invalid number of arguments"));
    };
    let mut argv: Vec<String> = Vec::with_capacity(count as usize);
    for index in 0..count {
        let key =
            quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new(index.to_string()));
        let value = interp
            .get_property_key(object, &key)?
            .unwrap_or(Value::Undefined);
        argv.push(interp.to_js_string(&value)?);
    }

    let options = args.get(1).cloned().unwrap_or(Value::Undefined);
    let block = bool_option(interp, &options, "block")?.unwrap_or(true);
    let use_path = bool_option(interp, &options, "usePath")?.unwrap_or(true);
    let file = string_option(interp, &options, "file")?;
    let cwd = string_option(interp, &options, "cwd")?;
    // `uid`/`gid` need `setuid`/`setgid`, which are process-wide and unsafe to attempt on a
    // running interpreter. They are read so an unknown value cannot slip through as "unset",
    // and refused explicitly rather than silently ignored.
    if number_option(interp, &options, "uid")?.is_some()
        || number_option(interp, &options, "gid")?.is_some()
    {
        return Err(interp.type_error("os.exec: uid/gid are not supported"));
    }

    let mut command = std::process::Command::new(file.as_deref().unwrap_or(&argv[0]));
    if argv.len() > 1 {
        command.args(&argv[1..]);
    }
    if !use_path {
        // `execve` does not search `PATH`; `Command` does. Naming the program by the exact
        // path the script gave, with an empty `PATH`, reproduces the no-search behaviour
        // without a second exec implementation.
        command.env("PATH", "");
    }
    if let Some(directory) = &cwd {
        command.current_dir(directory);
    }
    // `env` replaces the whole environment rather than adding to it, which is what
    // `build_envp` does in the reference.
    if let Some(env) = options.as_object() {
        let key = quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new("env"));
        if let Some(value) = interp.get_property_key(env, &key)? {
            if !matches!(value, Value::Undefined) {
                let Some(entries) = value.as_object() else {
                    return Err(interp.type_error("env is not an object"));
                };
                command.env_clear();
                for key in entries.own_keys() {
                    let name = key.to_string_lossy().into_owned();
                    let property =
                        quickjs::object::PropertyKey::String(quickjs::value::Wtf8::new(&name));
                    let Some(field) = interp.get_property_key(entries, &property)? else {
                        continue;
                    };
                    command.env(&name, interp.to_js_string(&field)?);
                }
            }
        }
    }

    // The three standard descriptors, defaulting to the real ones.
    let std_fds: [Option<i32>; 3] = [
        number_option(interp, &options, STD_NAMES[0])?.map(|n| n as i32),
        number_option(interp, &options, STD_NAMES[1])?.map(|n| n as i32),
        number_option(interp, &options, STD_NAMES[2])?.map(|n| n as i32),
    ];
    // Each redirect is resolved to an owned duplicate before the spawn, where the table is
    // still borrowable; `Stdio::from` then hands it to the child.
    let mut redirects: [Option<std::os::fd::OwnedFd>; 3] = [None, None, None];
    for (index, wanted) in std_fds.iter().enumerate() {
        let Some(wanted) = *wanted else { continue };
        let duplicated = duplicate(table, wanted);
        let Some(Ok(copy)) = duplicated else {
            // An unknown descriptor is a child that cannot start, which the reference also
            // reports as 127 (its `_exit(127)` after a failed `dup2`).
            return Ok(Value::Int(127));
        };
        let Some(copy) = owned_fd(copy) else {
            return Ok(Value::Int(127));
        };
        redirects[index] = Some(copy);
    }
    if let Some(input) = redirects[0].take() {
        command.stdin(std::process::Stdio::from(input));
    }
    if let Some(output) = redirects[1].take() {
        command.stdout(std::process::Stdio::from(output));
    }
    if let Some(error) = redirects[2].take() {
        command.stderr(std::process::Stdio::from(error));
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        // `fork`/`exec` failing is not an exception in the reference: the child `_exit(127)`s
        // and the parent reports that as the status.
        Err(_) => return Ok(Value::Int(127)),
    };
    if !block {
        let pid = child.id() as i32;
        // The child has to outlive this call for a later `waitpid` to find it. Leaking the
        // handle leaves the process running and unreaped by Rust, which is exactly what the
        // script expects: `os.waitpid(pid, …)` is how it is collected.
        std::mem::forget(child);
        return Ok(Value::Int(pid));
    }
    match child.wait() {
        Ok(status) => Ok(Value::Int(exit_status_of(status))),
        Err(_) => Ok(Value::Int(127)),
    }
}

/// An exit status as `os.exec` reports it: the code, or `-signal` when killed.
#[cfg(unix)]
fn exit_status_of(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => code,
        (None, Some(signal)) => -signal,
        (None, None) => 127,
    }
}

/// `os.waitpid(pid, options)` → `[pid, status]`, or `[-errno, 0]` when it fails.
///
/// The status is the **raw** `wait` status, so a script tests it with `status & 0x7f` and
/// `status >> 8` — that is what the reference's own `test_os_exec()` does.
#[cfg(unix)]
fn os_waitpid(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let pid = args.first().map_or(-1, |value| value.to_number() as i32);
    let flags = args.get(1).map_or(0, |value| value.to_number() as u32);
    let target = rustix::process::Pid::from_raw(pid);
    let options = rustix::process::WaitOptions::from_bits_truncate(flags);
    let result = rustix::process::waitpid(target, options);
    let (reported, status) = match result {
        Ok(Some((child, status))) => (child.as_raw_nonzero().get(), status.as_raw()),
        // `WNOHANG` with nothing to report: the reference reports pid 0 and status 0.
        Ok(None) => (0, 0),
        Err(error) => (-errno_of(&error.into()), 0),
    };
    let elements = vec![Value::Int(reported), Value::Int(status)];
    Ok(Value::Object(interp.new_array(elements)))
}

/// `os.kill(pid, signal)` → a bare negative errno on failure.
#[cfg(unix)]
fn os_kill(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let _ = interp;
    let pid = args.first().map_or(0, |value| value.to_number() as i32);
    let signal = args.get(1).map_or(0, |value| value.to_number() as i32);
    // `rustix::process::Signal` is a `NonZeroI32` newtype, so it cannot represent the `0`
    // that `kill(pid, 0)` uses as an existence-and-permission probe; rustix points at
    // `rustix-libc-wrappers` for that. Rather than take a second dependency (or reach for
    // `from_raw_unchecked`, whose own docs say it must not be used to send signals), signal
    // 0 reports EINVAL. Recorded as a gap in `docs/m9-plan.md`; every named signal that
    // `os.SIG*` exposes works.
    if signal == 0 {
        return Ok(Value::Int(-EINVAL));
    }
    let result = match rustix::process::Pid::from_raw(pid) {
        Some(pid) => match rustix::process::Signal::from_named_raw(signal) {
            Some(signal) => rustix::process::kill_process(pid, signal),
            // A number outside the named set (a real-time signal, or nonsense) is refused
            // rather than passed through unchecked.
            None => return Ok(Value::Int(-EINVAL)),
        },
        // A pid of 0 or a negative one means "a process group" to `kill(2)`. `Pid` cannot
        // hold those, and this host cannot deliver to a group it does not track.
        None => return Ok(Value::Int(-EINVAL)),
    };
    match result {
        Ok(()) => Ok(Value::Int(0)),
        Err(error) => Ok(Value::Int(-errno_of(&error.into()))),
    }
}

/// `os.dup(fd)` → the new descriptor number, or a negative errno.
#[cfg(unix)]
fn os_dup(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &Shared,
) -> JsResult<Value> {
    let _ = interp;
    let fd = args.first().map_or(-1, |value| value.to_number() as i32);
    let result = duplicate(table, fd);
    match result {
        Some(Ok(copy)) => Ok(Value::Int(table.adopt(copy))),
        Some(Err(error)) => Ok(Value::Int(-errno_of(&error))),
        None => Ok(Value::Int(-EBADF)),
    }
}

/// `os.dup2(fd, fd2)` → `fd2` on success, or a negative errno.
///
/// The target is a descriptor the script already owns, so the table's entry is replaced:
/// `dup2` closes the old target first, which is what dropping the stored `OwnedFd` does.
#[cfg(unix)]
fn os_dup2(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &Shared,
) -> JsResult<Value> {
    let _ = interp;
    let from = args.first().map_or(-1, |value| value.to_number() as i32);
    let to = args.get(1).map_or(-1, |value| value.to_number() as i32);
    if !table.contains(to) {
        return Ok(Value::Int(-EBADF));
    }
    let copied = duplicate(table, from);
    let copy = match copied {
        Some(Ok(copy)) => copy,
        Some(Err(error)) => return Ok(Value::Int(-errno_of(&error))),
        None => return Ok(Value::Int(-EBADF)),
    };
    // `dup2` into a number this table does not own (0/1/2) cannot be honoured, because
    // closing and replacing the real standard stream is the host's business, not a
    // script's. `replace` reports that as EBADF rather than pretending.
    match table.replace(to, copy) {
        Ok(()) => Ok(Value::Int(to)),
        Err(errno) => Ok(Value::Int(-errno)),
    }
}

// ---------------------------------------------------------------------------
// Time and terminals: `now`, `sleep`, `sleepAsync`, `ttyGetWinSize`, `ttySetRaw`.
// ---------------------------------------------------------------------------

/// `os.now()` — **monotonic** milliseconds, not a wall-clock timestamp.
///
/// This is the reference's `get_time_ns()` on `CLOCK_MONOTONIC`, so the number counts from
/// an unspecified origin (boot, usually) — `qjs --std` reports values like `95607854.675`,
/// roughly a day of uptime, not milliseconds since 1970. Scripts use it for intervals:
/// `var t = os.now(); … ; os.now() - t`. A monotonic clock is what makes that correct
/// across a system clock adjustment.
fn os_now(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let _ = interp;
    Ok(Value::Float(monotonic_ms()))
}

/// Milliseconds on the process's monotonic clock.
fn monotonic_ms() -> f64 {
    // `Instant` is monotonic and has no epoch, which is exactly the contract `os.now()` has.
    // An `Instant` cannot be built from a fixed origin portably, so the elapsed time since
    // the first call is what is reported — the *differences* are what scripts measure.
    use std::sync::OnceLock;
    static ORIGIN: OnceLock<std::time::Instant> = OnceLock::new();
    let origin = ORIGIN.get_or_init(std::time::Instant::now);
    origin.elapsed().as_secs_f64() * 1000.0
}

/// `os.sleep(ms)` — block for that long.
fn os_sleep(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let _ = interp;
    let delay = args.first().map_or(0.0, |value| value.to_number());
    if delay.is_finite() && delay > 0.0 {
        std::thread::sleep(std::time::Duration::from_secs_f64(delay / 1000.0));
    }
    Ok(Value::Undefined)
}

/// `os.sleepAsync(ms)` — a promise that resolves after that long.
///
/// Built on the engine's own timer queue rather than a second mechanism, so the promise is
/// resolved by the same event loop that runs `os.setTimeout` and ordering between the two
/// stays consistent.
fn os_sleep_async(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let delay = args.first().map_or(0.0, |value| value.to_number());
    interp.sleep_async(delay)
}

/// `os.ttyGetWinSize(fd)` → `[width, height]`, or `null` when the descriptor is not a tty.
///
/// `null` rather than an error, matching the reference: it calls `ioctl(TIOCGWINSZ)` and
/// returns `JS_NULL` when that fails, which is also what a redirected stream gives.
fn os_tty_get_win_size(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &Shared,
) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |value| value.to_number() as i32);
    // `tcgetwinsize` only works on a terminal; on anything else the call fails and the
    // answer is `null`, which is the case a script hits when its output is redirected.
    let size = table.with_mut(fd, |handle| handle.terminal_size());
    match size {
        Some(Some((columns, rows))) => {
            let elements = vec![Value::Int(i32::from(columns)), Value::Int(i32::from(rows))];
            Ok(Value::Object(interp.new_array(elements)))
        }
        // `tcgetwinsize` only works on a terminal; on anything else the call fails and the
        // answer is `null`, which is the case a script hits when its output is redirected.
        _ => Ok(Value::Null),
    }
}

/// `os.ttySetRaw(fd)` — put the terminal into raw mode.
///
/// The reference passes the descriptor to `tty_set_raw`, which clears `ICANON`, `ECHO` and
/// the signal characters. There is deliberately no way to restore the mode: the reference
/// does not offer one either (a REPL restores it on exit by holding the old `termios`).
fn os_tty_set_raw(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    table: &Shared,
) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |value| value.to_number() as i32);
    // The reference ignores the return value, so a non-tty is silently a no-op — which is
    // why `set_raw`'s `bool` is dropped rather than turned into an error.
    let _ = table.with_mut(fd, |handle| handle.set_raw());
    let _ = interp;
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------------------
// Descriptor readiness: `os.setReadHandler` / `os.setWriteHandler`.
// ---------------------------------------------------------------------------

/// `os.setReadHandler(fd, func)` — call `func` when `fd` becomes readable.
///
/// `func = null` unregisters, and when neither direction is registered the descriptor
/// leaves the host's watch list. The engine holds the callbacks so the collector walks them;
/// the event loop polls the descriptors and calls [`Interp::fire_fd`] — see
/// [`crate::eventloop`] and [`crate::fds`].
fn os_set_read_handler(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    set_fd_handler(interp, args, true)
}

/// `os.setWriteHandler(fd, func)` — call `func` when `fd` becomes writable.
fn os_set_write_handler(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    set_fd_handler(interp, args, false)
}

/// The body both handlers share; `readable` picks the direction.
fn set_fd_handler(interp: &mut Interp<'_>, args: &[Value], readable: bool) -> JsResult<Value> {
    let fd = args.first().map_or(-1, |value| value.to_number() as i32);
    // A handler this host cannot ever fire is worse than an error: the script waits
    // forever and nothing says why. `crate::fds::ARBITRARY_FDS` exists to make that
    // checkable, and this is the caller that has to check it — the comment there claimed
    // callers did, while nothing read the constant at all.
    //
    // This *deviates* from the reference, deliberately and in the honest direction: its
    // `_WIN32` branch accepts a handler on any `fd` and then only ever puts `fd == 0` in
    // the `WaitForMultipleObjects` list, so the handler silently never runs. A script that
    // relies on that is broken on both engines; the difference is whether it finds out.
    if !crate::fds::ARBITRARY_FDS && fd != 0 {
        return Err(interp
            .type_error("setReadHandler/setWriteHandler on this platform only supports stdin"));
    }
    let callback = args.get(1).cloned().unwrap_or(Value::Undefined);
    match callback {
        // `null` clears the direction. `undefined` is *not* the same thing here: the
        // reference tests `JS_IsNull` only, so `setReadHandler(fd, undefined)` falls through
        // to the function check and throws.
        Value::Null => {
            interp.set_fd_handler(fd, readable, None);
            Ok(Value::Undefined)
        }
        Value::Object(ref object) if object.is_callable() => {
            interp.set_fd_handler(fd, readable, Some(callback));
            Ok(Value::Undefined)
        }
        _ => Err(interp.type_error("not a function")),
    }
}

/// `os.signal(signal, handler)` — install a JavaScript signal handler.
///
/// The three shapes are the reference's: a function registers, `null` restores the default
/// disposition, and `undefined` ignores the signal. The distinction between the last two
/// matters — `os.signal(os.SIGPIPE, undefined)` is how a script asks not to die when a pipe
/// closes.
///
/// Handler numbers must be below 64, which is the reference's `RangeError`.
fn os_signal(
    interp: &mut Interp<'_>,
    _this: Value,
    args: &[Value],
    _table: &Shared,
) -> JsResult<Value> {
    let signal = args.first().map_or(0, |value| value.to_number() as u32);
    if signal >= 64 {
        return Err(interp.range_error("invalid signal number"));
    }
    let signal = signal as i32;
    let handler = args.get(1).cloned().unwrap_or(Value::Undefined);
    // Refusals come from the platform call, and the reference ignores its return value, so
    // these are deliberately silent: an uninstallable signal leaves no handler registered.
    match handler {
        Value::Null => {
            interp.set_signal_handler(signal, None);
            let _ = crate::signal::reset(signal);
        }
        Value::Undefined => {
            interp.set_signal_handler(signal, None);
            let _ = crate::signal::ignore(signal);
        }
        Value::Object(ref object) if object.is_callable() => {
            if crate::signal::install(signal).is_err() {
                return Ok(Value::Undefined);
            }
            interp.set_signal_handler(signal, Some(handler.clone()));
        }
        _ => return Err(interp.type_error("not a function")),
    }
    Ok(Value::Undefined)
}
