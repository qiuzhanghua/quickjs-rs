//! Descriptor ownership for the `os` module.
//!
//! # Why a table
//!
//! A script asks for `os.open(...)` and gets back a number. Turning that number back into a
//! descriptor needs `BorrowedFd::borrow_raw`, which is `unsafe` — and NFR-6 confines
//! `unsafe` to four engine modules. Rather than break that, the host keeps the handle and
//! hands out only the number:
//!
//! * `open`/`pipe` create a [`Handle`] and record it here.
//! * `read`/`write`/`seek` look it up and operate on it, which is safe.
//! * `close` removes it, and dropping the handle closes the descriptor.
//!
//! A number not in the table and not one of 0/1/2 names a descriptor this process does not
//! own, and every operation on it reports `EBADF` — which is what the reference does, and
//! without ever asserting an invariant that is not true.
//!
//! # 0, 1 and 2
//!
//! `stdin`/`stdout`/`stderr` belong to the process, not to the script, so they are never in
//! the table. They are reached through [`Handle`]'s own standard-stream variants, which is
//! also why a script closing `std.in` cannot take the process's stdin with it.
//!
//! # The number is the table's, not the handle's
//!
//! On Unix a handle's number is the descriptor itself, so `os.read(0, …)` keeps working
//! against the real standard streams and `fileno()` matches the reference exactly.
//!
//! **On Windows a `HANDLE` has no descriptor number**, so numbers are assigned here: the
//! first `os.open` in a process answers 3, the next 4, and so on, skipping 0/1/2 forever.
//! That is a deliberate deviation from the reference, which hands out the CRT's own `int`
//! descriptors. It is invisible to a script — `os.open` returns an integer and the only
//! thing anyone does with it is pass it back to `os.read`/`os.write`/`os.seek`/`os.close`
//! or to `std.fdopen` — and it is the only way to have `os.read` work without owning the
//! CRT's descriptor table, which Rust does not expose.
//!
//! The cost is the two functions that special-case 0/1/2: `os.isatty`,
//! `os.ttyGetWinSize` and `os.ttySetRaw` treat the slot 3 as an ordinary file on both
//! platforms, and on Unix 0/1/2 keep their real meaning. A script that opens a file and
//! asks whether *it* is a tty gets "no" on both platforms, so nothing observable differs.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::SeekFrom;
use std::rc::Rc;

use crate::sys::{Handle, errno};

/// The descriptors the script owns, keyed by the number it was given.
pub struct FdTable {
    inner: RefCell<BTreeMap<i32, Handle>>,
    /// The next number to hand out on Windows, where a handle has no number of its own.
    ///
    /// Unused on Unix, where [`Handle::number`] answers the descriptor itself.
    next_number: Cell<i32>,
    /// Descriptors owned by `std`'s file objects, so `os.read(std.in.fileno(), …)` works.
    ///
    /// The two modules have to see each other's descriptors in both directions: `std.fdopen`
    /// takes one out of this table, and `os.read` reaches one this table does not own. Without
    /// the second half, `repl.js` would read `-EBADF` from `std.in` forever, because a
    /// `FILE`'s descriptor lives in the stdio slab, not here.
    slab: RefCell<Option<SlabRef>>,
}

impl Default for FdTable {
    fn default() -> Self {
        FdTable {
            inner: RefCell::new(BTreeMap::new()),
            // 0/1/2 are the standard streams on every platform; a script's first descriptor
            // is 3, which is also where a Unix process's first `open` lands.
            next_number: Cell::new(3),
            slab: RefCell::new(None),
        }
    }
}

impl FdTable {
    /// A fresh table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Give this table a view of `std`'s file objects, so their descriptors are visible.
    pub fn attach_slab(&self, slab: SlabRef) {
        *self.slab.borrow_mut() = Some(slab);
    }

    /// A table ready to share between `os` and `std`.
    ///
    /// The table also registers itself as **the** table for this thread, because the event
    /// loop needs it and the loop is handed a `Context`, not the host modules. `poll(2)` is
    /// the reason: it needs every descriptor borrowed at once, which only the table can do
    /// (see [`FdTable::with_all`]).
    ///
    /// One table per thread is the same assumption the interpreter already makes — it is
    /// single-threaded by construction — and making it here, at the single construction
    /// point, is what keeps it from being an unstated invariant at the call sites.
    pub fn shared() -> Shared {
        let table = Rc::new(Self::default());
        CURRENT.with(|current| *current.borrow_mut() = Some(table.clone()));
        table
    }

    /// Take ownership of `handle` and return the number the script should see.
    ///
    /// On Unix the number is the descriptor's own, so `os.read(0, …)` and `os.write(1, …)`
    /// keep working against the real standard streams alongside these. On Windows it is a
    /// slot allocated here — see the module docs.
    pub fn adopt(&self, handle: Handle) -> i32 {
        let number = self.number_for(&handle);
        self.inner.borrow_mut().insert(number, handle);
        number
    }

    /// What number `handle` should be given.
    fn number_for(&self, handle: &Handle) -> i32 {
        let own = handle.number();
        if own >= 0 {
            return own;
        }
        // No number of its own (a Windows handle): allocate one, skipping anything already
        // taken. A slot can only collide if a caller adopted a specific number by hand.
        loop {
            let candidate = self.next_number.get();
            self.next_number.set(candidate.saturating_add(1));
            if !self.inner.borrow().contains_key(&candidate) && !(0..=2).contains(&candidate) {
                return candidate;
            }
        }
    }

    /// Close a descriptor, reporting the errno when it is not one this host owns.
    ///
    /// `EBADF` for anything unknown, including 0/1/2: the standard streams belong to the
    /// process, and letting a script close them would take the host's own output with it.
    pub fn close(&self, fd: i32) -> i32 {
        match self.inner.borrow_mut().remove(&fd) {
            // Dropping the handle is what closes it.
            Some(_) => 0,
            None => errno::EBADF,
        }
    }

    /// Run `f` with the handle behind `fd`.
    ///
    /// Returns `None` when the number is not one this host owns, which the caller turns into
    /// `EBADF`. For 0/1/2 the handle is a local, which outlives `f`.
    ///
    /// `&mut` rather than `&` because reading and writing a `std::fs::File` need it. Nothing
    /// called from `f` may re-enter the table: the borrow is held for the duration.
    pub fn with_mut<T>(&self, fd: i32, f: impl FnOnce(&mut Handle) -> T) -> Option<T> {
        if self.inner.borrow().contains_key(&fd) {
            let mut table = self.inner.borrow_mut();
            let handle = table.get_mut(&fd)?;
            return Some(f(handle));
        }
        // The standard streams, which are variants rather than entries.
        let mut standard = match fd {
            0 => Handle::Stdin,
            1 => Handle::Stdout,
            2 => Handle::Stderr,
            // Not ours, and not a standard stream: `std` may own it.
            _ => {
                let slab = self.slab.borrow();
                let slab = slab.as_ref()?;
                let mut files = slab.borrow_mut();
                let state = files
                    .iter_mut()
                    .flatten()
                    .find(|state| !state.closed() && state.file_number() == fd)?;
                return Some(f(state.handle_mut()?));
            }
        };
        Some(f(&mut standard))
    }

    /// Read into `buffer` from `fd`, in one call.
    ///
    /// A convenience over [`FdTable::with_mut`] because five call sites want exactly this
    /// shape and threading a closure through each of them is what made the platform specific
    /// code leak upwards in the first place.
    pub fn read(&self, fd: i32, buffer: &mut [u8]) -> Result<usize, i32> {
        match self.with_mut(fd, |handle| handle.read(buffer)) {
            Some(Ok(count)) => Ok(count),
            Some(Err(error)) => Err(crate::sys::errno(&error)),
            None => Err(errno::EBADF),
        }
    }

    /// Write `bytes` to `fd`, in one call.
    pub fn write(&self, fd: i32, bytes: &[u8]) -> Result<usize, i32> {
        match self.with_mut(fd, |handle| handle.write(bytes)) {
            Some(Ok(count)) => Ok(count),
            Some(Err(error)) => Err(crate::sys::errno(&error)),
            None => Err(errno::EBADF),
        }
    }

    /// Move `fd`'s position, reporting the new one or the errno.
    pub fn seek(&self, fd: i32, from: SeekFrom) -> Result<u64, i32> {
        match self.with_mut(fd, |handle| handle.seek(from)) {
            Some(Ok(position)) => Ok(position),
            Some(Err(error)) => Err(crate::sys::errno(&error)),
            None => Err(errno::EBADF),
        }
    }

    /// Whether `fd` names something this host can operate on.
    pub fn is_seekable(&self, fd: i32) -> bool {
        self.with_mut(fd, Handle::is_seekable).unwrap_or(false)
    }

    /// Take a descriptor out of the table, transferring ownership to the caller.
    ///
    /// `std.fdopen(fd, mode)` is the caller: `fdopen(3)` hands the descriptor to the
    /// `FILE`, which owns it from then on and closes it at `fclose`. Keeping the table
    /// entry as well would close the same number twice.
    pub fn take(&self, fd: i32) -> Option<Handle> {
        self.inner.borrow_mut().remove(&fd)
    }

    /// Replace the handle behind `fd` with `replacement`, closing the old one.
    ///
    /// This is `dup2(3)`: the target is closed first, which is what dropping the stored
    /// handle does. Only a number this table owns can be replaced — the standard streams
    /// belong to the process, so a script redirecting fd 1 is refused rather than allowed
    /// to take the host's own output with it.
    pub fn replace(&self, fd: i32, replacement: Handle) -> Result<(), i32> {
        let mut table = self.inner.borrow_mut();
        match table.get_mut(&fd) {
            Some(slot) => {
                *slot = replacement;
                Ok(())
            }
            None => Err(errno::EBADF),
        }
    }

    /// Run `f` with a borrowed descriptor for each number in `fds`.
    ///
    /// This exists because `poll(2)` needs every descriptor at once: a [`FdTable::with_mut`]
    /// per entry cannot work, because the borrow for 0/1/2 comes from a local handle that
    /// would die before the list was complete. Holding them for the whole call is what makes
    /// one `poll` over mixed standard and script-owned descriptors possible without
    /// `BorrowedFd::borrow_raw`.
    ///
    /// A number this table does not own yields `None`, which the caller reports as
    /// "not ready" rather than failing the whole poll.
    ///
    /// Unix only: Windows has no `poll`, and its readiness wait only ever looks at stdin
    /// (`docs/m16-plan.md` §2.3c), which needs no borrowed descriptor list.
    #[cfg(unix)]
    pub fn with_all<T>(
        &self,
        fds: &[i32],
        f: impl FnOnce(&[Option<std::os::fd::BorrowedFd<'_>>]) -> T,
    ) -> T {
        use std::os::fd::AsFd;

        let table = self.inner.borrow();
        // The standard descriptors are `'static` borrows rather than locals, which is what
        // lets them sit in the same slice as the table's.
        let borrowed: Vec<Option<std::os::fd::BorrowedFd<'_>>> = fds
            .iter()
            .map(|fd| match fd {
                0 => Some(rustix::stdio::stdin()),
                1 => Some(rustix::stdio::stdout()),
                2 => Some(rustix::stdio::stderr()),
                other => table.get(other).and_then(|handle| match handle {
                    Handle::File(file, _) => Some(file.as_fd()),
                    _ => None,
                }),
            })
            .collect();
        f(&borrowed)
    }

    /// Whether `fd` is one this host can operate on.
    pub fn contains(&self, fd: i32) -> bool {
        self.inner.borrow().contains_key(&fd) || matches!(fd, 0..=2)
    }
}

thread_local! {
    /// The table the event loop should poll descriptors through.
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

/// Run `f` with this thread's table, if one has been created.
pub fn current<T>(f: impl FnOnce(Option<&FdTable>) -> T) -> T {
    CURRENT.with(|current| f(current.borrow().as_deref()))
}

/// A table shared by `os` and `std`.
///
/// The two modules have to agree, because a script does `var p = os.pipe();
/// std.fdopen(p[0], "r")` — the reference's own `test_os_exec()` does exactly that. One
/// table also means one answer to "does the script own this descriptor".
pub type Shared = Rc<FdTable>;

/// A handle on `std`'s descriptor table, for the fallback lookup above.
pub type SlabRef = Rc<RefCell<Vec<Option<crate::stdio::FileState>>>>;

/// Give up ownership so a descriptor can be handed to a `Command`'s stdio.
///
/// Used by `os.exec`, which needs to pass a descriptor to a child. The table entry is
/// removed first, so the same number is never owned twice.
#[cfg(unix)]
pub fn release(table: &FdTable, fd: i32) -> Option<std::os::fd::OwnedFd> {
    match table.take(fd)? {
        Handle::File(file, _) => Some(file.into()),
        // 0/1/2 are never in the table, so the standard variants cannot appear here.
        _ => None,
    }
}

/// The number of descriptors the script currently owns. For tests and diagnostics.
pub fn owned_count(table: &FdTable) -> usize {
    table.inner.borrow().len()
}
