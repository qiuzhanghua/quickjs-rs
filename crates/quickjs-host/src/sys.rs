//! The platform layer beneath `os`: one handle type, one errno vocabulary, one flag set.
//!
//! # Why this module exists
//!
//! `os` is the reference's `js_os_*` family, and the reference has **two** implementations
//! of it: the POSIX one and the `#ifdef _WIN32` one. Writing two here would mean duplicating
//! forty functions whose differences are almost entirely in *three* places:
//!
//! * what a descriptor is (an `int` on Unix, a `HANDLE` on Windows),
//! * what an errno is (`errno` on Unix, a CRT `errno` over a Win32 error code on Windows),
//! * what `O_RDONLY`/`O_CREAT`/`O_APPEND` are worth (different bits, same meanings).
//!
//! So those three live here and everything above them is written once. `std::fs::File` is
//! what makes the first one cheap: it *is* an `OwnedFd` on Unix and an `OwnedHandle` on
//! Windows, and it implements `Read`, `Write` and `Seek` on both, so a descriptor that needs
//! to be read, written or seeked has no platform-specific code at all.
//!
//! # What is still per platform
//!
//! Anything with no portable spelling: `dup`, `pipe`, `isatty`, termios, `lstat`, `symlink`,
//! `readlink`, `exec`/`waitpid`/`getpid`/`kill`. Those are `#[cfg]`-ed per *function* rather
//! than per *module*, which is the whole point: a module-level `cfg` makes "what Windows
//! lacks" invisible, and `docs/test262-status.md` §4.38 is the record of how invisible it
//! was.
//!
//! # The three Windows semantics the reference pins down
//!
//! `docs/m16-plan.md` §2.3 lists them, and they are reproduced here rather than in `os`:
//!
//! * **binary mode by default** — `os.open` sets `O_BINARY` unless `O_TEXT` was asked for,
//!   because the CRT's `open` otherwise folds `\r\n` to `\n` and `os.read` stops agreeing
//!   with what was written;
//! * **64-bit seek** — the CRT's `lseek` is 32-bit; `SetFilePointerEx` (behind
//!   `File::seek`) is not;
//! * **errno values are the CRT's**, not Win32's — see [`errno`].

use std::io::{Read, Seek, SeekFrom, Write};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

// ---------------------------------------------------------------------------
// errno
// ---------------------------------------------------------------------------

/// `ENOENT`-style constants, taken from the platform's own headers on Unix.
///
/// Two spellings because the sources are genuinely different: on Unix `rustix` already has
/// the number, and re-typing it would break macOS-vs-Linux; on Windows the CRT's numbers are
/// stable across every MSVC version since 1997 and there is nothing to ask.
#[cfg(unix)]
macro_rules! platform_errno {
    ($crt:ident, $rustix:ident, $windows:expr) => {
        rustix::io::Errno::$rustix.raw_os_error()
    };
}

#[cfg(windows)]
macro_rules! platform_errno {
    ($crt:ident, $rustix:ident, $windows:expr) => {
        $windows
    };
}

/// The errno values `std.Error` and the `os` functions speak.
///
/// On Unix these are the kernel's, and a literal table would be right on exactly one of
/// them: `ENOSYS` is 78 on macOS and 38 on Linux. That is why they are computed rather than
/// written down.
///
/// On Windows they are the **CRT's** values, which is what the reference reports: it calls
/// `_open`/`_read`/`_close` and reads `errno`. Rust's `io::Error::raw_os_error` answers a
/// *Win32* code there instead (`ERROR_ACCESS_DENIED` = 5, not `EACCES` = 13), so
/// [`errno`] translates. Without that translation a script comparing against
/// `std.Error.EACCES` would never match, which is worse than a wrong number: it is a wrong
/// number that looks right.
pub mod errno {
    /// Invalid argument.
    pub const EINVAL: i32 = platform_errno!(EINVAL, INVAL, 22);
    /// Input/output error.
    pub const EIO: i32 = platform_errno!(EIO, IO, 5);
    /// Permission denied.
    pub const EACCES: i32 = platform_errno!(EACCES, ACCESS, 13);
    /// File exists.
    pub const EEXIST: i32 = platform_errno!(EEXIST, EXIST, 17);
    /// No space left.
    pub const ENOSPC: i32 = platform_errno!(ENOSPC, NOSPC, 28);
    /// Function not implemented.
    pub const ENOSYS: i32 = platform_errno!(ENOSYS, NOSYS, 40);
    /// Device or resource busy.
    pub const EBUSY: i32 = platform_errno!(EBUSY, BUSY, 16);
    /// No such file or directory.
    pub const ENOENT: i32 = platform_errno!(ENOENT, NOENT, 2);
    /// Operation not permitted.
    pub const EPERM: i32 = platform_errno!(EPERM, PERM, 1);
    /// Broken pipe.
    pub const EPIPE: i32 = platform_errno!(EPIPE, PIPE, 32);
    /// Bad file descriptor.
    pub const EBADF: i32 = platform_errno!(EBADF, BADF, 9);
    /// Illegal seek — a pipe is not seekable.
    pub const ESPIPE: i32 = platform_errno!(ESPIPE, SPIPE, 29);
    /// Is a directory.
    pub const EISDIR: i32 = platform_errno!(EISDIR, ISDIR, 21);
    /// Not a directory.
    pub const ENOTDIR: i32 = platform_errno!(ENOTDIR, NOTDIR, 20);
    /// Directory not empty.
    pub const ENOTEMPTY: i32 = platform_errno!(ENOTEMPTY, NOTEMPTY, 41);
    /// Out of memory.
    pub const ENOMEM: i32 = platform_errno!(ENOMEM, NOMEM, 12);
    /// Invalid cross-device link.
    pub const EXDEV: i32 = platform_errno!(EXDEV, XDEV, 18);
    /// Interrupted system call — the one errno a retry loop must recognise.
    pub const EINTR: i32 = platform_errno!(EINTR, INTR, 4);
}

/// The errno a failed `io::Error` reports to script.
///
/// On Unix the OS number *is* the errno. On Windows it is a Win32 code and has to be
/// translated to the CRT's, because that is the vocabulary `std.Error` exports (see the
/// module docs).
pub fn errno(error: &std::io::Error) -> i32 {
    #[cfg(unix)]
    {
        error.raw_os_error().unwrap_or(errno::EIO)
    }
    #[cfg(windows)]
    {
        win32_to_crt(error.raw_os_error().unwrap_or(0))
    }
}

/// Win32 error code → CRT errno, the way the CRT itself does it.
///
/// The table stops where the reference's own errno list stops (`js_std_error_props`): a
/// script can only usefully compare against the constants in `std.Error`, so a code outside
/// the list collapsing to `EIO` loses nothing a script could have told apart. `EIO` rather
/// than `ENOSYS` because "the operation failed for a reason we cannot name" is exactly
/// `EIO`; `ENOSYS` would claim the call is unimplemented, which it is not.
#[cfg(windows)]
fn win32_to_crt(code: i32) -> i32 {
    use errno::*;
    match code {
        0 => 0,
        2 | 3 => ENOENT,    // FILE_NOT_FOUND, PATH_NOT_FOUND
        5 => EACCES,        // ACCESS_DENIED
        6 => EBADF,         // INVALID_HANDLE
        8 | 14 => ENOMEM,   // NOT_ENOUGH_MEMORY, OUTOFMEMORY
        13 | 116 => EINVAL, // INVALID_DATA, INVALID_FLAGS
        15 | 108 => EACCES, // INVALID_DRIVE, DRIVE_LOCKED
        17 => EXDEV,        // NOT_SAME_DEVICE
        19 | 21 => EBUSY,   // WRITE_PROTECT, NOT_READY
        32 | 33 => EBUSY,   // SHARING_VIOLATION, LOCK_VIOLATION
        39 | 112 => ENOSPC, // HANDLE_DISK_FULL, DISK_FULL
        50 | 120 => ENOSYS, // NOT_SUPPORTED, CALL_NOT_IMPLEMENTED
        80 | 183 => EEXIST, // FILE_EXISTS, ALREADY_EXISTS
        87 => EINVAL,       // INVALID_PARAMETER
        109 => EPIPE,       // BROKEN_PIPE
        145 => ENOTEMPTY,   // DIR_NOT_EMPTY
        232 => EPIPE,       // NO_DATA
        // Below 100 the CRT and Win32 code spaces do not overlap in practice for the
        // codes we reach, but `EIO` is the honest answer for anything unlisted.
        _ => EIO,
    }
}

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

/// A stream the host can read, write and seek: the cross-platform stand-in for a POSIX fd.
///
/// The `File` variant is the whole portability story. `std::fs::File` is an `OwnedFd` on
/// Unix and an `OwnedHandle` on Windows, implements `Read`/`Write`/`Seek` on both, and its
/// `seek` is 64-bit on both — `SetFilePointerEx` on Windows, `lseek` on a 64-bit target
/// elsewhere. `docs/m16-plan.md` §2.3(b) asks for exactly that and this is where it comes
/// from.
///
/// The three standard-stream variants exist because the process's stdin/stdout/stderr are
/// not ours to own: taking ownership would let a script's `os.close` shut down the host's
/// own output, and `std::io::stdin()` hands out a `'static` lock guard rather than a
/// descriptor. Routing through them also keeps `fileno()` answering 0/1/2, which `repl.js`
/// depends on (`os.setReadHandler(std.in.fileno(), …)`).
pub enum Handle {
    /// A descriptor this host owns, whatever the platform calls it, plus the directions it
    /// was opened for.
    ///
    /// The directions are carried rather than asked of the OS because asking gives a
    /// *platform-specific wrong answer*: `read(2)` on a write-only Unix descriptor says
    /// `EBADF`, which is what the reference reports, but `ReadFile` on a Windows handle
    /// opened `GENERIC_WRITE` fails with `ERROR_ACCESS_DENIED` and would surface as
    /// `EACCES`. The CRT does not have that problem — `_read` checks its own `_IOREAD` bit
    /// first and answers `EBADF` — so this carries the same bit. A CI run on
    /// windows-latest found it (`fs_portable::failures_report_the_platform_errno`).
    File(std::fs::File, Caps),
    /// The process's stdin, borrowed.
    Stdin,
    /// The process's stdout.
    Stdout,
    /// The process's stderr.
    Stderr,
}

/// Which directions a [`Handle::File`] was opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// Reading is allowed.
    pub read: bool,
    /// Writing is allowed.
    pub write: bool,
}

impl Caps {
    /// Both directions.
    pub const RW: Caps = Caps {
        read: true,
        write: true,
    };
    /// Read only.
    pub const READ: Caps = Caps {
        read: true,
        write: false,
    };
    /// Write only.
    pub const WRITE: Caps = Caps {
        read: false,
        write: true,
    };
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `File`'s own `Debug` prints the handle, which is meaningless in a test failure and
        // noisy in a log. The variant name is what a reader needs.
        let name = match self {
            Handle::File(..) => "File",
            Handle::Stdin => "Stdin",
            Handle::Stdout => "Stdout",
            Handle::Stderr => "Stderr",
        };
        f.write_str(name)
    }
}

impl Handle {
    /// Read up to `buf.len()` bytes. A zero-length answer is end of file.
    ///
    /// `Result<_, i32>` rather than `std::io::Result`: the `Err` case is an **errno in the
    /// script's vocabulary**, and returning an `io::Error` forced every caller to translate
    /// it through [`errno`] — which then translated *manufactured* errors too. That is not
    /// hypothetical: `read` on a write-only descriptor returned
    /// `io::Error::from_raw_os_error(EBADF)`, [`errno`] read the 9 as a Win32
    /// `ERROR_INVALID_HANDLE`, found no mapping and answered `EIO`. windows-latest caught it
    /// (`read-write-only -5`, where the reference answers `-9`). Saying "errno" in the type
    /// makes that class of mistake impossible.
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, i32> {
        match self {
            Handle::File(file, caps) => {
                // `EBADF`, not the OS's answer: see the variant's comment.
                if !caps.read {
                    return Err(errno::EBADF);
                }
                file.read(buf).map_err(errno_of)
            }
            Handle::Stdin => std::io::stdin().lock().read(buf).map_err(errno_of),
            // Reading stdout/stderr is `EBADF` at the OS level on Unix, and the reference
            // would report the same. Reporting it here rather than letting the CRT decide
            // keeps the two platforms agreeing.
            Handle::Stdout | Handle::Stderr => Err(errno::EBADF),
        }
    }

    /// Write `buf`, reporting a short write rather than retrying.
    pub fn write(&mut self, buf: &[u8]) -> Result<usize, i32> {
        match self {
            Handle::File(file, caps) => {
                if !caps.write {
                    return Err(errno::EBADF);
                }
                file.write(buf).map_err(errno_of)
            }
            Handle::Stdout => std::io::stdout().lock().write(buf).map_err(errno_of),
            Handle::Stderr => std::io::stderr().lock().write(buf).map_err(errno_of),
            Handle::Stdin => Err(errno::EBADF),
        }
    }

    /// Move the read/write position, or `ESPIPE` when the stream is not seekable.
    pub fn seek(&mut self, from: SeekFrom) -> Result<u64, i32> {
        match self {
            Handle::File(file, _) => file.seek(from).map_err(errno_of),
            // A terminal is not seekable, and neither is a redirected pipe. This is what
            // `lseek` answers for every one of them, so no special case is invented.
            Handle::Stdin | Handle::Stdout | Handle::Stderr => Err(errno::ESPIPE),
        }
    }

    /// Whether the stream can seek, asked without moving it.
    ///
    /// `SEEK_CUR` with offset zero is the POSIX idiom: a pipe answers `ESPIPE` and stays put.
    pub fn is_seekable(&mut self) -> bool {
        self.seek(SeekFrom::Current(0)).is_ok()
    }

    /// The number `fileno()` reports.
    ///
    /// Only meaningful for 0/1/2 on every platform and for a real descriptor on Unix. On
    /// Windows a `File` has no fd number at all — see [`crate::fdtable`], which assigns slot
    /// numbers — so this answers `-1` and the table overrides it.
    pub fn number(&self) -> i32 {
        match self {
            #[cfg(unix)]
            Handle::File(file, _) => {
                use std::os::fd::AsRawFd;
                file.as_raw_fd()
            }
            #[cfg(windows)]
            Handle::File(..) => -1,
            Handle::Stdin => 0,
            Handle::Stdout => 1,
            Handle::Stderr => 2,
        }
    }
}

/// [`errno`] as a plain function, for `Result::map_err`.
fn errno_of(error: std::io::Error) -> i32 {
    errno(&error)
}

// ---------------------------------------------------------------------------
// Open flags
// ---------------------------------------------------------------------------

/// The `O_*` bits `os.open` accepts, with each platform's own values.
///
/// The values are not portable and the *meanings* are: `O_CREAT` is 0o100 on POSIX and 0x100
/// on the Windows CRT, `O_APPEND` is 0o2000 against 0x8, `O_EXCL` 0o200 against 0x400. A
/// single table with POSIX values would make every Windows script that passes
/// `os.O_CREAT` open the wrong thing — silently, since the wrong bits are still *some*
/// flags.
///
/// `O_BINARY`/`O_TEXT` exist only on Windows, which is exactly what the reference does
/// (`docs/m16-plan.md` §2.2).
#[cfg(unix)]
pub mod oflag {
    /// Read only.
    pub const RDONLY: u32 = 0;
    /// Write only.
    pub const WRONLY: u32 = 1;
    /// Read and write.
    pub const RDWR: u32 = 2;
    /// Create if absent.
    pub const CREAT: u32 = 0o100;
    /// Fail if it exists (with [`CREAT`]).
    pub const EXCL: u32 = 0o200;
    /// Truncate to zero length.
    pub const TRUNC: u32 = 0o1000;
    /// Append writes.
    pub const APPEND: u32 = 0o2000;
}

/// Windows CRT's `_O_*` values. See the Unix table for why these differ.
#[cfg(windows)]
pub mod oflag {
    /// Read only.
    pub const RDONLY: u32 = 0;
    /// Write only.
    pub const WRONLY: u32 = 1;
    /// Read and write.
    pub const RDWR: u32 = 2;
    /// Create if absent.
    pub const CREAT: u32 = 0x100;
    /// Fail if it exists (with [`CREAT`]).
    pub const EXCL: u32 = 0x400;
    /// Truncate to zero length.
    pub const TRUNC: u32 = 0x200;
    /// Append writes.
    pub const APPEND: u32 = 8;
    /// Binary mode — the default here, and the reason `os.read` returns the bytes written.
    pub const BINARY: u32 = 0x8000;
    /// Text mode, which `os.open` honours only when asked for explicitly.
    pub const TEXT: u32 = 0x4000;
}

// ---------------------------------------------------------------------------
// Opening
// ---------------------------------------------------------------------------

/// The `os.open` flags, parsed out of the platform's bit values.
///
/// One struct for both platforms because the *meanings* are portable even though the bits
/// are not; see [`oflag`]. `access` is kept raw rather than mapped to an enum so that a
/// caller passing nonsense (3) is rejected the way `open(2)` rejects it, instead of being
/// silently rounded to one of the three valid modes.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenFlags {
    /// Read access (`O_RDONLY` or better).
    pub read: bool,
    /// Write access (`O_WRONLY` or `O_RDWR`).
    pub write: bool,
    /// Create if absent.
    pub create: bool,
    /// Fail if it exists, together with `create`.
    pub exclusive: bool,
    /// Truncate to zero length.
    pub truncate: bool,
    /// Every write goes to the end.
    pub append: bool,
}

impl OpenFlags {
    /// Parse the bits a script passed to `os.open`.
    pub fn from_bits(bits: u32) -> OpenFlags {
        // The low two bits are the access mode on both platforms, and 0/1/2 are the only
        // legal values — the same on POSIX and on the Windows CRT.
        OpenFlags {
            read: matches!(bits & 3, oflag::RDONLY | oflag::RDWR),
            write: matches!(bits & 3, oflag::WRONLY | oflag::RDWR),
            create: bits & oflag::CREAT != 0,
            exclusive: bits & oflag::EXCL != 0,
            truncate: bits & oflag::TRUNC != 0,
            append: bits & oflag::APPEND != 0,
        }
    }
}

/// `open(2)` for a script: create the handle, with `mode` applied when the file is new.
///
/// # Binary mode on Windows
///
/// The CRT's `open` defaults to *text* mode, which folds `\r\n` to `\n` on read and expands
/// `\n` on write — so `os.read` stops returning the bytes `os.write` was given. The
/// reference forces `O_BINARY` unless the script asked for `O_TEXT`
/// (`docs/m16-plan.md` §2.3a), and this does not need to: `std::fs::File` on Windows is
/// already raw, and `SetFilePointerEx`/`ReadFile` do no translation. The behaviour the
/// reference is *aiming at* is what `std` gives for free, which is why there is no flag
/// plumbing here — but `O_BINARY` and `O_TEXT` still exist as constants on Windows so a
/// script that passes them (as `quickjs-libc.c`'s own examples do) does not get an error.
pub fn open(path: &str, flags: OpenFlags, mode: u32) -> std::io::Result<Handle> {
    let mut options = std::fs::OpenOptions::new();
    options.read(flags.read);
    options.write(flags.write);
    if flags.exclusive && flags.create {
        options.create_new(true);
    } else {
        options.create(flags.create);
    }
    // `truncate` needs write access; asking for both is what `open(2)` does implicitly and
    // `OpenOptions` refuses to do on the caller's behalf.
    options.truncate(flags.truncate && flags.write);
    options.append(flags.append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The mode is what `creat`'s second argument means: it applies only when the file is
        // new, which is the kernel's rule, not ours to re-implement.
        options.mode(mode);
    }
    #[cfg(windows)]
    {
        let _ = mode;
    }
    let caps = Caps {
        read: flags.read,
        write: flags.write,
    };
    options.open(path).map(|file| Handle::File(file, caps))
}

/// `pipe(2)`, for the platforms that have it.
///
/// Windows has `CreatePipe`, but the reference does not use it: `os.pipe` is one of the
/// functions its `_WIN32` branch leaves out (`docs/m16-plan.md` §2.2), because nothing in
/// its test suite needs it and the readiness wait cannot watch a pipe anyway. Matching that
/// is more honest than a pipe whose second half no handler can ever see.
#[cfg(unix)]
pub fn pipe() -> std::io::Result<(Handle, Handle)> {
    let (reader, writer) = rustix::pipe::pipe()?;
    Ok((
        Handle::File(reader.into(), Caps::READ),
        Handle::File(writer.into(), Caps::WRITE),
    ))
}

// ---------------------------------------------------------------------------
// Terminals
// ---------------------------------------------------------------------------

impl Handle {
    /// Whether this stream is a terminal (`isatty`).
    #[cfg(unix)]
    pub fn is_terminal(&self) -> bool {
        use std::os::fd::AsFd;
        match self {
            Handle::File(file, _) => rustix::termios::isatty(file.as_fd()),
            Handle::Stdin => rustix::termios::isatty(rustix::stdio::stdin()),
            Handle::Stdout => rustix::termios::isatty(rustix::stdio::stdout()),
            Handle::Stderr => rustix::termios::isatty(rustix::stdio::stderr()),
        }
    }

    /// Whether this stream is a console.
    ///
    /// `GetConsoleMode` succeeding is the definition Windows uses, and it is what the CRT's
    /// `_isatty` checks too — a handle that is a pipe or a file answers `ERROR_INVALID_HANDLE`
    /// rather than a mode.
    #[cfg(windows)]
    pub fn is_terminal(&self) -> bool {
        console_mode(self).is_ok()
    }

    /// The terminal's `(columns, rows)`, or `None` when this stream is not a terminal.
    #[cfg(unix)]
    pub fn terminal_size(&self) -> Option<(u16, u16)> {
        use std::os::fd::AsFd;
        let size = match self {
            Handle::File(file, _) => rustix::termios::tcgetwinsize(file.as_fd()).ok()?,
            Handle::Stdin => rustix::termios::tcgetwinsize(rustix::stdio::stdin()).ok()?,
            Handle::Stdout => rustix::termios::tcgetwinsize(rustix::stdio::stdout()).ok()?,
            Handle::Stderr => rustix::termios::tcgetwinsize(rustix::stdio::stderr()).ok()?,
        };
        Some((size.ws_col, size.ws_row))
    }

    /// The terminal's `(columns, rows)`, or `None` when this stream is not a console.
    ///
    /// `GetConsoleScreenBufferInfo` reports the *buffer* size, not the window, and the
    /// reference's `js_os_ttyGetWinSize` reports `srWindow` — the visible window — because
    /// that is what a REPL lays out against.
    #[cfg(windows)]
    pub fn terminal_size(&self) -> Option<(u16, u16)> {
        use windows_sys::Win32::System::Console::{
            CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo,
        };
        let handle = console_handle(self)?;
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        // SAFETY: `handle` is a live console handle from `GetStdHandle` or `File`, and
        // `info` is a writable local of the exact type the call fills.
        if unsafe { GetConsoleScreenBufferInfo(handle, &mut info) } == 0 {
            return None;
        }
        let window = info.srWindow;
        // The window is inclusive on both ends, and a 1-column terminal would report 0.
        Some((
            (window.Right - window.Left + 1).max(0) as u16,
            (window.Bottom - window.Top + 1).max(0) as u16,
        ))
    }

    /// Put the terminal into raw mode: no line buffering, no echo, no signal characters.
    ///
    /// Returns `true` when the mode was changed. A stream that is not a terminal is not an
    /// error — the reference ignores `tty_set_raw`'s return value, so a redirected stdout
    /// silently does nothing, and matching that is the point.
    #[cfg(unix)]
    pub fn set_raw(&self) -> bool {
        use std::os::fd::AsFd;
        let borrow = match self {
            Handle::File(file, _) => file.as_fd(),
            Handle::Stdin => rustix::stdio::stdin(),
            Handle::Stdout => rustix::stdio::stdout(),
            Handle::Stderr => rustix::stdio::stderr(),
        };
        let Ok(mut termios) = rustix::termios::tcgetattr(borrow) else {
            return false;
        };
        termios.make_raw();
        rustix::termios::tcsetattr(borrow, rustix::termios::OptionalActions::Now, &termios).is_ok()
    }

    /// The console-mode equivalent: clear `ENABLE_LINE_INPUT` and `ENABLE_ECHO_INPUT`.
    ///
    /// Raw mode has no exact Windows spelling — the console keeps its own input processing
    /// rather than a `termios` struct — so the two flags the reference's `tty_set_raw` turns
    /// off (`ICANON` and `ECHO`) are the two turned off here.
    #[cfg(windows)]
    pub fn set_raw(&self) -> bool {
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, SetConsoleMode,
        };
        let (handle, mode) = match console_mode(self) {
            Ok(pair) => pair,
            Err(()) => return false,
        };
        let raw = mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT);
        // SAFETY: `handle` is a live console handle and `raw` came from `GetConsoleMode`.
        unsafe { SetConsoleMode(handle, raw) != 0 }
    }
}

/// The console mode of `handle`'s console, or the reason there is none.
#[cfg(windows)]
fn console_mode(handle: &Handle) -> Result<(HANDLE, u32), ()> {
    use windows_sys::Win32::System::Console::{CONSOLE_MODE, GetConsoleMode};
    let raw = console_handle(handle).ok_or(())?;
    let mut mode: CONSOLE_MODE = 0;
    // SAFETY: `raw` is a live handle and `mode` is a writable local of the right type.
    if unsafe { GetConsoleMode(raw, &mut mode) } == 0 {
        return Err(());
    }
    Ok((raw, mode))
}

/// The Win32 handle behind a stream, for the console calls.
#[cfg(windows)]
fn console_handle(handle: &Handle) -> Option<HANDLE> {
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    let standard = match handle {
        // Only the standard streams are consoles. A file this host opened is a file, and
        // `GetConsoleMode` on it fails — but asking about the *standard* console is the
        // answer a script wants when it passes the slot number it got from `os.open`, and
        // it is wrong. So a file answers `None`, which is what `_isatty` does for it too.
        Handle::File(..) => return None,
        Handle::Stdin => STD_INPUT_HANDLE,
        Handle::Stdout => STD_OUTPUT_HANDLE,
        Handle::Stderr => STD_ERROR_HANDLE,
    };
    // SAFETY: `GetStdHandle` takes a constant and returns a handle this process owns.
    let raw = unsafe { GetStdHandle(standard) };
    // `INVALID_HANDLE_VALUE` is every bit set and a null handle is 0; both mean "no such
    // stream", which happens when the process was started with that stream closed.
    (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(raw)
}

impl Handle {
    /// A second handle on the same open file — `dup(2)`.
    ///
    /// Unix only: Windows has `DuplicateHandle`, but nothing would use it. `os.dup` and
    /// `os.dup2` are in the reference's `#if !defined(_WIN32)` block, and `std.fdopen` on a
    /// standard stream answers the borrowed variant directly rather than duplicating.
    #[cfg(unix)]
    pub fn try_clone(&self) -> std::io::Result<Handle> {
        let caps = self.caps();
        let file = match self {
            Handle::File(file, _) => file.try_clone()?,
            // The standard streams are not ours to clone through `File`; `dup` is the only
            // way to get an owned handle on the same description.
            Handle::Stdin => std::fs::File::from(rustix::io::dup(rustix::stdio::stdin())?),
            Handle::Stdout => std::fs::File::from(rustix::io::dup(rustix::stdio::stdout())?),
            Handle::Stderr => std::fs::File::from(rustix::io::dup(rustix::stdio::stderr())?),
        };
        Ok(Handle::File(file, caps))
    }

    /// The directions this handle was opened for.
    ///
    /// A duplicate inherits them, which is what `dup(2)` does to the descriptor's access
    /// mode — it cannot be changed after the fact.
    pub fn caps(&self) -> Caps {
        match self {
            Handle::File(_, caps) => *caps,
            Handle::Stdin => Caps::READ,
            Handle::Stdout | Handle::Stderr => Caps::WRITE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every errno `std.Error` exports is non-zero and distinct on this platform.
    ///
    /// Cheap, and it catches the one way a hand-written table goes wrong: two constants
    /// given the same number, or one left at `0` (which would collide with success).
    #[test]
    fn the_errno_constants_are_distinct() {
        let all = [
            ("EINVAL", errno::EINVAL),
            ("EIO", errno::EIO),
            ("EACCES", errno::EACCES),
            ("EEXIST", errno::EEXIST),
            ("ENOSPC", errno::ENOSPC),
            ("ENOSYS", errno::ENOSYS),
            ("EBUSY", errno::EBUSY),
            ("ENOENT", errno::ENOENT),
            ("EPERM", errno::EPERM),
            ("EPIPE", errno::EPIPE),
            ("EBADF", errno::EBADF),
            ("ESPIPE", errno::ESPIPE),
            ("EISDIR", errno::EISDIR),
            ("ENOTDIR", errno::ENOTDIR),
            ("ENOTEMPTY", errno::ENOTEMPTY),
            ("ENOMEM", errno::ENOMEM),
            ("EXDEV", errno::EXDEV),
            ("EINTR", errno::EINTR),
        ];
        for (name, value) in all {
            assert_ne!(value, 0, "{name} must not be 0 — that is success");
            assert!(value > 0, "{name} = {value} must be a positive errno");
        }
        for (index, (name, value)) in all.iter().enumerate() {
            for (other_name, other) in &all[index + 1..] {
                assert_ne!(
                    value, other,
                    "{name} and {other_name} share the number {value}"
                );
            }
        }
    }

    /// The Win32 → CRT translation table, asserted on the platform that uses it.
    ///
    /// Every entry below is a code a script can actually provoke through `os.open` /
    /// `os.read` / `os.mkdir`, paired with the constant `std.Error` exports for it. This
    /// test only runs on Windows — that is the point: the table is Windows-only code, and
    /// before `fs_portable.rs` existed nothing on any machine executed it.
    #[test]
    #[cfg(windows)]
    fn win32_codes_translate_to_the_crt_errnos_scripts_compare_against() {
        // `ERROR_FILE_NOT_FOUND` / `ERROR_PATH_NOT_FOUND`
        assert_eq!(win32_to_crt(2), errno::ENOENT);
        assert_eq!(win32_to_crt(3), errno::ENOENT);
        // `ERROR_ACCESS_DENIED` — what `ReadFile` on a write-only handle used to leak
        // instead of the CRT's own `EBADF`.
        assert_eq!(win32_to_crt(5), errno::EACCES);
        // `ERROR_INVALID_HANDLE`
        assert_eq!(win32_to_crt(6), errno::EBADF);
        // `ERROR_ALREADY_EXISTS`
        assert_eq!(win32_to_crt(183), errno::EEXIST);
        // `ERROR_DIR_NOT_EMPTY`
        assert_eq!(win32_to_crt(145), errno::ENOTEMPTY);
        // `ERROR_BROKEN_PIPE`, which is a hangup rather than a failure
        assert_eq!(win32_to_crt(109), errno::EPIPE);
        // Success stays success.
        assert_eq!(win32_to_crt(0), 0);
    }

    /// An `io::Error` carrying an OS number keeps that number on Unix.
    ///
    /// The Windows half of this is in `win32_to_crt`, and the reason this test exists is the
    /// bug that made it necessary: `errno` used to be applied to errors that were *already*
    /// errnos, and a manufactured `EBADF` (9) came back as `EIO` because 9 is a Win32
    /// `ERROR_INVALID_HANDLE` with no CRT mapping. The types now separate the two paths —
    /// [`Handle::read`] answers `Result<_, i32>` — so this asserts the remaining leg: a real
    /// OS error passes through unchanged where the OS speaks errno.
    #[test]
    #[cfg(unix)]
    fn an_os_error_keeps_its_errno_on_unix() {
        let error = std::io::Error::from_raw_os_error(errno::ENOENT);
        assert_eq!(errno(&error), errno::ENOENT);
        let error = std::io::Error::from_raw_os_error(errno::EACCES);
        assert_eq!(errno(&error), errno::EACCES);
    }
}
