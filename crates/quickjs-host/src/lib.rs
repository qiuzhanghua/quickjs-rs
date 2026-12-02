//! Host modules and the event loop for the pure-Rust QuickJS port.
//!
//! This crate is the moral equivalent of `quickjs-libc.c`: it sits *beside* the engine, not
//! inside it. `quickjs-pure` has an empty dependency closure on purpose (NFR-7, checked by
//! `scripts/check-no-engine-deps.sh`), because an embedder wants an interpreter and not an
//! async runtime. Everything platform-shaped lives here instead.
//!
//! # Why `poll(2)` and not an async runtime
//!
//! The reference implementation's `js_std_loop` is one `poll(2)` over the registered file
//! descriptors plus the nearest timer. M9 planned to get that from tokio; the implementation
//! ended up calling `rustix::event::poll` directly, which *is* `poll(2)`, and the tokio
//! dependency sat unused until it was removed.
//!
//! The reason it could be dropped is the reason it was never needed: `poll` only *queries*
//! readiness and never changes a descriptor's mode, whereas `tokio::io::unix::AsyncFd`
//! requires every registered fd to be non-blocking first — and setting `O_NONBLOCK` needs
//! `fcntl`, which is the `unsafe`/`libc` layer this crate exists to keep out of the engine.
//! The reference agrees: `quickjs-libc.c` sets `O_NONBLOCK` only on its *own* wake pipe
//! (`js_waker_init`), never on a script's fd. See `docs/m9-plan.md`.
//!
//! **Windows** is the other half of the story and tokio never helped there either:
//! `AsyncFd` is `cfg(unix)` only, and `tokio::net::windows::named_pipe` covers *named* pipes
//! while `os.pipe()` makes anonymous ones. So the Windows path uses `windows-sys` and
//! `WaitForMultipleObjects`, and only for `stdin` — which is exactly what the reference does:
//! its `js_os_poll` Windows branch puts `fd == 0` in the handle array and nothing else, and
//! its `Makefile` excludes `tests/test_rw_handler.js` from Windows builds altogether.
//!
//! So the target is parity with upstream, not parity-plus.

pub mod env;
pub mod eventloop;
pub mod fds;
pub mod fdtable;
// `std`/`os` on both platforms. This used to be `#[cfg(unix)]`, which made "what Windows
// lacks" invisible: the whole module disappeared rather than the nine functions that have
// no Windows equivalent, and `docs/test262-status.md` §4.38 is the record of how long that
// stayed unnoticed. The split is now per function (`docs/m16-plan.md` §2.2), and the
// platform layer beneath it is [`sys`].
#[cfg(any(unix, windows))]
pub mod os;
pub mod printf;
pub mod signal;
pub mod std;
pub mod stdio;
pub mod sys;
pub mod timers;

pub use eventloop::{RunError, run_repl, run_until_idle, run_until_idle_with};
