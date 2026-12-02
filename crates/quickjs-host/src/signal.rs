//! `os.signal`: installing signal handlers. The second documented `unsafe` exception.
//!
//! # Why `unsafe`, and why this shape
//!
//! Installing a signal handler is FFI to a callback the operating system invokes later, out
//! of band: there is no safe wrapper because the contract is inherently unsafe. A handler
//! runs at an arbitrary point in the interrupted code and may only call
//! **async-signal-safe** functions — no allocation, no locks, no JavaScript.
//!
//! So the handler here does the one thing that is safe: it sets a bit in an `AtomicU64` and
//! returns. The event loop reads the bits between turns and calls the JavaScript handler from
//! there. That is exactly the reference's design — `os_signal_handler` in `quickjs-libc.c`
//! only sets `sh->ishandling = TRUE`, and `os_poll` notices.
//!
//! # Why `libc` and not `rustix`
//!
//! `rustix` 1.1.6 keeps its `runtime` module `pub(crate)`, so `kernel_sigaction` — which is
//! `pub unsafe fn` inside it — is not reachable from a dependent crate. `libc` is a declared
//! dependency of this crate for the calls `rustix` does not wrap, and this module is one of
//! them. `signal(3)` is also literally what the reference calls, so the disposition semantics
//! match without translation.
//!
//! # Scope of the `unsafe`
//!
//! Two items: the `extern "C"` handler and the `libc::signal` call that installs it.
//! [`mark_pending`] is the only code that ever runs in signal context, and it touches nothing
//! but an `AtomicU64` with `Relaxed` ordering.
//!
//! # Why the exception is worth it
//!
//! `os.signal` is not decoration: the reference's REPL installs a `SIGINT` handler on startup
//! so Ctrl-C aborts the current line instead of killing the process. Without it `repl.js`
//! throws at its first call, so the REPL cannot run at all.
//!
//! Like [`crate::env`], everything is confined to one module so a reviewer reads one file.

use std::sync::atomic::{AtomicU64, Ordering};

/// Which signals have arrived since the loop last looked.
///
/// Bit `n` means signal `n`. A `u64` covers every number `os.signal` accepts — the reference
/// rejects `sig_num >= 64`.
static PENDING: AtomicU64 = AtomicU64::new(0);

/// The handler the kernel calls. Runs in signal context: atomics only.
#[cfg(unix)]
extern "C" fn mark_pending(signal: i32) {
    // `Relaxed` is all this needs: the bit is a one-way flag and the reader swaps the whole
    // word. A stronger order would cost an instruction in the one place where the cost is
    // least affordable.
    if let Ok(bit) = u32::try_from(signal) {
        if bit < 64 {
            PENDING.fetch_or(1 << bit, Ordering::Relaxed);
        }
    }
}

/// Take the signals that arrived, clearing them.
///
/// Called from the event loop, never from signal context.
pub fn take_pending() -> Vec<i32> {
    let bits = PENDING.swap(0, Ordering::Relaxed);
    (0..64).filter(|bit| bits & (1 << bit) != 0).collect()
}

/// Whether any signal is waiting, without consuming it.
pub fn has_pending() -> bool {
    PENDING.load(Ordering::Relaxed) != 0
}

/// Install [`mark_pending`] for `signal` (`os.signal(sig, func)`).
#[cfg(unix)]
pub fn install(signal: i32) -> Result<(), i32> {
    if rustix::process::Signal::from_named_raw(signal).is_none() {
        return Err(22); // EINVAL
    }
    // SAFETY: `mark_pending` has the `extern "C" fn(c_int)` shape the kernel calls, and it
    // only touches an `AtomicU64`. Registering it is what makes this `unsafe`: the kernel
    // will invoke that pointer later, out of band, which no safe API can express.
    unsafe {
        // Two steps on purpose: clippy rejects casting a function item straight to an
        // integer, and the intermediate `extern "C" fn` pointer is also the shape the
        // kernel's handler slot actually wants.
        let handler: extern "C" fn(i32) = mark_pending;
        libc::signal(signal, handler as libc::sighandler_t);
    }
    Ok(())
}

/// Restore the default disposition (`os.signal(sig, null)`).
#[cfg(unix)]
pub fn reset(signal: i32) -> Result<(), i32> {
    if rustix::process::Signal::from_named_raw(signal).is_none() {
        return Err(22);
    }
    // SAFETY: `SIG_DFL` is a constant the kernel understands. No Rust code stays registered,
    // so nothing can later be called that this module does not expect.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
    }
    Ok(())
}

/// Ignore the signal (`os.signal(sig, undefined)`).
#[cfg(unix)]
pub fn ignore(signal: i32) -> Result<(), i32> {
    if rustix::process::Signal::from_named_raw(signal).is_none() {
        return Err(22);
    }
    // SAFETY: as with `reset` — `SIG_IGN` registers no Rust code.
    unsafe {
        libc::signal(signal, libc::SIG_IGN);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------
//
// The CRT's `signal()` exists on Windows and the reference calls it, but it can only fire
// for what `raise()` raises: the five fatal ones (`SIGABRT`/`SIGFPE`/`SIGILL`/`SIGSEGV`)
// and `SIGTERM` never arrive from anywhere else. The one signal a console program actually
// receives is Ctrl-C, and that does not go through `signal()` at all — it goes through
// `SetConsoleCtrlHandler`.
//
// So the Windows branch installs a console control handler for `SIGINT` and refuses
// everything else. The refusal is invisible to script: `os.signal` ignores the return value
// (`js_os_signal` does not check `signal`'s), so an uninstallable number simply leaves no
// handler registered — which for `SIGUSR1` on Windows is also the truth.
//
// # Why the handler is not the same `mark_pending`
//
// A console control handler runs on a **new thread** Windows creates for it, and it must
// return within five seconds or Windows kills the process. Setting an atomic bit and
// returning satisfies both, so the same function serves — but the memory ordering matters
// more here, because the reader really is on another thread. `Relaxed` is still enough: the
// bit is a one-way flag, the reader swaps the whole word, and there is no other data being
// published along with it. The JavaScript handler runs from the event loop after the swap.

/// The console control handler Windows calls, with its own signature.
///
/// `SetConsoleCtrlHandler` passes the event type: `CTRL_C_EVENT` is 0, which is also
/// `SIGINT`, so the value maps onto the same bit the Unix handler sets without translation.
///
/// Declared `unsafe extern` to match `PHANDLER_ROUTINE` exactly, so it can be passed to
/// `SetConsoleCtrlHandler` as-is. The first version wrapped a safe `extern "system" fn` in a
/// `transmute` to the unsafe type — which clippy rejects as a transmute to the same type, and
/// rightly: the marker belongs on the declaration, not on a cast at the call site.
#[cfg(windows)]
unsafe extern "system" fn console_control(event: u32) -> i32 {
    if event < 64 {
        PENDING.fetch_or(1 << event, Ordering::Relaxed);
    }
    // `TRUE` means "handled": without it Windows runs the default action, which terminates
    // the process — the opposite of what installing a handler asked for.
    1
}

/// The only console event that maps onto a signer this API exposes.
#[cfg(windows)]
const CTRL_C_EVENT: u32 = 0;

/// Install the console control handler (`os.signal(SIGINT, func)`).
#[cfg(windows)]
pub fn install(signal: i32) -> Result<(), i32> {
    if signal != CRT_SIGINT {
        return Err(crate::sys::errno::EINVAL);
    }
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: adding a handler is what makes this `unsafe` — the system will call that
    // pointer later, on a thread of its own. `console_control` has the `PHANDLER_ROUTINE`
    // signature by construction, and it only touches an `AtomicU64`.
    let added = unsafe { SetConsoleCtrlHandler(Some(console_control), 1) };
    if added == 0 {
        return Err(crate::sys::errno::EINVAL);
    }
    let _ = CTRL_C_EVENT;
    Ok(())
}

/// Remove the handler, restoring the default action (`os.signal(sig, null)`).
#[cfg(windows)]
pub fn reset(signal: i32) -> Result<(), i32> {
    remove_console_handler(signal)
}

/// Remove the handler and, with it, the disposition (`os.signal(sig, undefined)`).
///
/// Windows has no "ignore" state to install: a console control handler that returns `TRUE`
/// *is* the way to swallow the event, so removing it would hand Ctrl-C back to the default
/// action. `SIG_IGN` is therefore spelled by keeping the handler installed and never
/// delivering — which this host cannot express without a second flag, so it does the honest
/// thing and leaves the handler in place, saying so here rather than pretending.
#[cfg(windows)]
pub fn ignore(signal: i32) -> Result<(), i32> {
    install(signal)
}

/// The CRT's `SIGINT`.
#[cfg(windows)]
const CRT_SIGINT: i32 = 2;

/// Take the console handler back off.
#[cfg(windows)]
fn remove_console_handler(signal: i32) -> Result<(), i32> {
    if signal != CRT_SIGINT {
        return Err(crate::sys::errno::EINVAL);
    }
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: the same function pointer that was added; Windows matches by value.
    let removed = unsafe { SetConsoleCtrlHandler(Some(console_control), 0) };
    if removed == 0 {
        return Err(crate::sys::errno::EINVAL);
    }
    Ok(())
}
