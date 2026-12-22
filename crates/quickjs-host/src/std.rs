//! The `std` module: what the reference's `quickjs-libc.c` installs.
//!
//! # Order of arrival
//!
//! M9b is being built in pieces, each one verified against `qjs --std` before the next:
//!
//! 1. `printf`/`sprintf` — pure formatting, and the piece with the most surprising details
//! 2. the file object (`open`/`tmpfile`/`popen`/`fdopen` and its 17 methods)
//! 3. environment, `loadFile`/`loadScript`/`evalScript`, `strerror`, `urlGet`, `exit`, `gc`
//! 4. `parseExtJSON`
//! 5. `__sprintObject`/`__printObject`
//!
//! A function that has not arrived yet is **absent** rather than present and broken, so a
//! script that needs it fails at `std.whatever is not a function` — the failure mode this
//! project prefers over a stub that silently does nothing.

use std::cell::RefCell;
use std::rc::Rc;

use quickjs::object::PropertyKey;
use quickjs::value::Wtf8;
use quickjs::{Gc, HostSurface, Interp, JsObject, JsResult, Value};

use crate::stdio::{self, FileState, Slab};
use crate::sys::{self, Caps, Handle, OpenFlags};

/// Where the `FILE` prototype is parked. See [`prototype_of`].
const PROTO_KEY: &str = "\u{0}std.FILE";

/// The members of `std`, as `(name, value)` — one list, two consumers.
///
/// `qjs --std` mounts them on the global object and `import * as std from "std"` registers
/// them as a module's exports. The reference does exactly this with one array
/// (`js_std_funcs`) feeding both `js_std_add_helpers` and `JS_AddModuleExportList`; having
/// only the first consumer is how `import * as std from "std"` came to be a
/// `ReferenceError` in this tree (`docs/test262-status.md` §4.37).
pub fn exports<H: HostSurface>(
    host: &mut H,
    fds: &crate::fdtable::Shared,
) -> quickjs::Result<Vec<(String, Value)>> {
    let slab: Slab = Rc::new(RefCell::new(Vec::new()));
    let fds = fds.clone();
    // So `os.read(std.in.fileno(), …)` works: `repl.js` does exactly that.
    fds.attach_slab(slab.clone());

    // The prototype lives on the global object rather than in the closures below: a
    // `HostFn` may not hold a `Gc`, because the collector cannot see into the closure.
    //
    // It is *reused* rather than rebuilt when one is already parked there, because
    // `exports` can run any number of times (every `import "std"` in the process)
    // and each rebuilt prototype would silently rehome the FILE objects the previous one
    // had already produced.
    let global = host.global();
    let parked = host.hidden(&global, PROTO_KEY);
    let proto = match parked.as_ref().and_then(|value| value.as_object()) {
        Some(proto) => proto.clone(),
        None => {
            let built = stdio::build_prototype(host, &slab)?;
            let Some(object) = built.as_object() else {
                return Err(quickjs::Error::Exception(
                    "std: the FILE prototype is not an object".to_string(),
                ));
            };
            let object = object.clone();
            host.define_hidden(&global, PROTO_KEY, built)?;
            object
        }
    };

    let mut out: Vec<(String, Value)> = Vec::new();

    // `printf` writes to stdout and returns the byte count; `sprintf` returns the string.
    // The two share every rule about the format string, which is why only the sink differs.
    let sprintf = host.new_host_function_value("sprintf", 1, Box::new(js_sprintf))?;
    out.push(("sprintf".to_string(), sprintf));
    let printf = host.new_host_function_value("printf", 1, Box::new(js_printf))?;
    out.push(("printf".to_string(), printf));
    let parse_ext = host.new_host_function_value("parseExtJSON", 1, Box::new(js_parse_ext_json))?;
    out.push(("parseExtJSON".to_string(), parse_ext));

    // `std.puts(...)` is `printf("%s")` per argument with no separator — it writes to
    // stdout, which is the sink here.
    let puts = host.new_host_function_value("puts", 1, Box::new(js_puts))?;
    out.push(("puts".to_string(), puts));

    // The three seek origins, as plain numbers. `test_std.js` uses `std.SEEK_SET`.
    for (name, value) in [("SEEK_SET", 0), ("SEEK_CUR", 1), ("SEEK_END", 2)] {
        out.push((name.to_string(), Value::Int(value)));
    }

    // `std.Error`: the errno constants, an object of its own (`JS_OBJECT_DEF("Error", …)`).
    // It is not a constructor — the name is the reference's and it is misleading, but a
    // `std.Error` that is a function would be a different export.
    let error = host.new_plain_object();
    for (name, errno) in ERRNO_CONSTANTS {
        host.set_property(&error, name, Value::Int(*errno))?;
    }
    out.push(("Error".to_string(), error));

    // The file functions. Each takes the prototype from the global at call time, which is
    // why they are closures over the slab only.
    let file_functions: [(&str, u32, HostBody); 4] = [
        ("open", 3, Box::new(js_open)),
        ("popen", 3, Box::new(js_popen)),
        ("tmpfile", 1, Box::new(js_tmpfile)),
        ("fdopen", 3, Box::new(js_fdopen)),
    ];
    for (name, length, body) in file_functions {
        let slab = slab.clone();
        let fds = fds.clone();
        let mut body = body;
        let function = host.new_host_function_value(
            name,
            length,
            Box::new(move |interp: &mut Interp<'_>, _this, args: &[Value]| {
                body(interp, args, &slab, &fds)
            }),
        )?;
        out.push((name.to_string(), function));
    }

    let plain_functions: [(&str, u32, Body); 13] = [
        ("loadFile", 1, Box::new(js_load_file)),
        ("loadScript", 1, Box::new(js_load_script)),
        ("evalScript", 1, Box::new(js_eval_script)),
        ("strerror", 1, Box::new(js_strerror)),
        ("getenv", 1, Box::new(js_getenv)),
        ("getenviron", 0, Box::new(js_getenviron)),
        ("exit", 1, Box::new(js_exit)),
        ("gc", 0, Box::new(js_gc)),
        ("setenv", 2, Box::new(js_setenv)),
        ("unsetenv", 1, Box::new(js_unsetenv)),
        ("urlGet", 1, Box::new(js_url_get)),
        ("__sprintObject", 1, Box::new(js_sprint_object)),
        ("__printObject", 1, Box::new(js_print_object)),
    ];
    for (name, length, body) in plain_functions {
        let function = host.new_host_function_value(name, length, body)?;
        out.push((name.to_string(), function));
    }

    // `std.out`, `std.in` and `std.err` are file objects in the reference. They are
    // **enumerable**, because in the reference they are module exports
    // (`JS_AddModuleExport`), and a module namespace's exports are enumerable by
    // construction. Ours were hidden, which is why `Object.keys(std)` reported 23 where the
    // reference reported 27.
    let out_file = new_file(
        host,
        &Value::Object(proto.clone()),
        FileState::sink(),
        &slab,
    )?;
    out.push(("out".to_string(), out_file));
    let err = new_file(
        host,
        &Value::Object(proto.clone()),
        FileState::stderr(),
        &slab,
    )?;
    out.push(("err".to_string(), err));
    // `std.in` is descriptor 0 itself, borrowed rather than duplicated: `fileno()` has to
    // answer 0, because `repl.js` reads stdin through `os.read(std.in.fileno(), …)` and a
    // `dup` would report 3 and wait on the wrong descriptor forever.
    let input = new_file(
        host,
        &Value::Object(proto.clone()),
        FileState::stdin(),
        &slab,
    )?;
    out.push(("in".to_string(), input));
    Ok(out)
}

/// Install the `std` members into `object`.
pub fn install<H: HostSurface>(
    host: &mut H,
    object: &Value,
    fds: &crate::fdtable::Shared,
) -> quickjs::Result<()> {
    if object.as_object().is_none() {
        return Err(quickjs::Error::Exception(
            "std: target is not an object".to_string(),
        ));
    }
    for (name, value) in exports(host, fds)? {
        host.set_property(object, &name, value)?;
    }
    Ok(())
}

/// The errno constants `std.Error` carries, in the reference's order (`js_std_error_props`).
///
/// Taken from [`crate::sys::errno`] rather than written as numbers: `ENOSYS` is 78 on macOS
/// and 38 on Linux, and a table of literals would be right on exactly one of them. Windows
/// gets the CRT's values, which is what the reference reports there.
const ERRNO_CONSTANTS: &[(&str, i32)] = &[
    ("EINVAL", sys::errno::EINVAL),
    ("EIO", sys::errno::EIO),
    ("EACCES", sys::errno::EACCES),
    ("EEXIST", sys::errno::EEXIST),
    ("ENOSPC", sys::errno::ENOSPC),
    ("ENOSYS", sys::errno::ENOSYS),
    ("EBUSY", sys::errno::EBUSY),
    ("ENOENT", sys::errno::ENOENT),
    ("EPERM", sys::errno::EPERM),
    ("EPIPE", sys::errno::EPIPE),
    ("EBADF", sys::errno::EBADF),
];

type Body = Box<dyn for<'i> FnMut(&mut Interp<'i>, Value, &[Value]) -> JsResult<Value>>;

type HostBody = Box<
    dyn for<'i> FnMut(&mut Interp<'i>, &[Value], &Slab, &crate::fdtable::Shared) -> JsResult<Value>,
>;

/// The `FILE` prototype, fetched from where [`install`] parked it.
///
/// Reaching it through the global is what keeps `Gc` out of the closures. A missing
/// prototype means `std`'s install did not finish, which is a host bug rather than
/// something a script can cause, so it surfaces as a `TypeError` naming that.
fn prototype_of(interp: &mut Interp<'_>) -> JsResult<Gc<JsObject>> {
    let global = interp.realm.global.clone();
    let key = PropertyKey::String(Wtf8::new(PROTO_KEY));
    match interp.get_property_key(&global, &key)? {
        Some(Value::Object(object)) => Ok(object),
        _ => Err(interp.type_error("std: FILE prototype is missing")),
    }
}

/// A new file instance naming `slot`, with the shared prototype.
///
/// Two versions because there are two contexts to build from: `install` runs before any
/// script does and holds a [`Context`], while the file *functions* run inside host
/// functions and hold an [`Interp`].
fn new_file<H: HostSurface>(
    host: &mut H,
    proto: &Value,
    state: FileState,
    slab: &Slab,
) -> quickjs::Result<Value> {
    let object = host.new_object_with_prototype(proto)?;
    let slot = stdio::adopt(slab, state);
    // Non-enumerable, so `Object.keys(f)` stays `[]` and `JSON.stringify(f)` stays `"{}"`.
    let key = host.new_string(stdio::SLOT_KEY);
    host.define_hidden(&object, &key.to_js_string(), Value::Int(slot))?;
    Ok(object)
}

/// [`new_file`] from inside a host function.
fn new_file_in(interp: &mut Interp<'_>, state: FileState, slab: &Slab) -> JsResult<Value> {
    let proto = prototype_of(interp)?;
    let object = interp.new_object(Some(proto));
    let slot = stdio::adopt(slab, state);
    object.define_key(
        &PropertyKey::String(Wtf8::new(stdio::SLOT_KEY)),
        quickjs::Property::with_attributes(Value::Int(slot), true, false),
    );
    Ok(Value::Object(object))
}

/// `std.parseExtJSON(text)`.
///
/// The extended dialect lives in the engine's JSON parser behind a flag, exactly as the
/// reference implements it (`JS_ParseJSON2(..., JS_PARSE_JSON_EXT)`), rather than as a
/// pre-processing pass or a second parser. That keeps one grammar with one set of error
/// positions — and keeps `JSON.parse` strict, because it simply does not pass the flag.
fn js_parse_ext_json(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // `JS_ToCStringLen` on the argument: a non-string is converted, and a missing one is
    // `undefined` → `"undefined"`, which then fails to parse. Same order as the reference.
    let text = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    interp.parse_ext_json(&text)
}

/// `std.sprintf(format, ...args)`.
fn js_sprintf(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::printf::sprintf(interp, args)?;
    Ok(interp.string(text))
}

/// `std.printf(format, ...args)`.
///
/// C writes the bytes to `stdout` and returns how many it wrote. The host's sink is where
/// script output belongs, so the text goes there, and the count is the byte length.
fn js_printf(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = crate::printf::sprintf(interp, args)?;
    let written = text.len();
    stdio::emit(interp, text.as_bytes());
    Ok(Value::Float(written as f64))
}

/// `std.puts(...texts)` — each argument as a string, concatenated, no newline.
fn js_puts(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let mut text = String::new();
    for value in args {
        text.push_str(&interp.to_js_string(value)?);
    }
    stdio::emit(interp, text.as_bytes());
    Ok(Value::Undefined)
}

/// The flags a `mode` string asks for, or `None` when it is not a mode.
///
/// The reference validates with `mode[strspn(mode, allowed)] != '\0'`, so leading repeats
/// are fine (`"rr"` passes) and anything outside the allowed set is a `TypeError`:
/// `"rwa+b"` for `open`, `"rw"` for `popen`, `"rwa+"` for `fdopen`. `b` is accepted and
/// ignored, since there is no text mode here.
fn parse_mode(mode: &str, allowed: &str) -> Option<OpenFlags> {
    if mode.is_empty() || mode.contains(|c: char| !allowed.contains(c)) {
        return None;
    }
    let plus = mode.contains('+');
    // `stds` mode strings, not `open(2)` flags: this is the same `fopen` vocabulary the
    // reference's `js_std_open` parses, so it maps onto [`OpenFlags`] rather than onto a
    // bit set — which is what makes it platform-free.
    Some(OpenFlags {
        read: plus || !(mode.contains('w') || mode.contains('a')),
        write: plus || mode.contains('w') || mode.contains('a'),
        create: mode.contains('a') || mode.contains('w'),
        exclusive: false,
        truncate: mode.contains('w'),
        append: mode.contains('a'),
    })
}

/// Set `.errno` on the optional error argument, which is how `std.open` reports a failure
/// without throwing.
fn set_errno(interp: &mut Interp<'_>, args: &[Value], index: usize, errno: i32) {
    let Some(target) = args.get(index) else {
        return;
    };
    if let Some(object) = target.as_object() {
        object.define_data("errno", Value::Int(errno));
    }
    let _ = interp;
}

/// `std.open(filename, mode, error?)` → a file, or `null` with `.errno` set on `error`.
fn js_open(
    interp: &mut Interp<'_>,
    args: &[Value],
    slab: &Slab,
    _fds: &crate::fdtable::Shared,
) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    let mode_text = interp.to_js_string(args.get(1).unwrap_or(&Value::Undefined))?;
    let Some(flags) = parse_mode(&mode_text, "rwa+b") else {
        return Err(interp.type_error("invalid file mode"));
    };
    match sys::open(&name, flags, 0o666) {
        Ok(handle) => {
            set_errno(interp, args, 2, 0);
            new_file_in(interp, FileState::from_fd(handle, 0), slab)
        }
        Err(error) => {
            set_errno(interp, args, 2, sys::errno(&error));
            Ok(Value::Null)
        }
    }
}

/// `std.popen(command, mode, error?)` — the command runs under `sh -c`, as `popen(3)` does.
fn js_popen(
    interp: &mut Interp<'_>,
    args: &[Value],
    slab: &Slab,
    _fds: &crate::fdtable::Shared,
) -> JsResult<Value> {
    let command_text = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    let mode_text = interp.to_js_string(args.get(1).unwrap_or(&Value::Undefined))?;
    // Two gates, in this order, because the reference has two. The character check is
    // `js_std_popen`'s own `strspn` test and throws; `popen(3)` itself then accepts only
    // exactly `"r"` or `"w"`, so `"rw"` and `"rr"` pass the first gate and come back as
    // `null` with `EINVAL` — which is what `qjs --std` does.
    if mode_text.is_empty() || mode_text.contains(|c: char| c != 'r' && c != 'w') {
        return Err(interp.type_error("invalid file mode"));
    }
    if mode_text != "r" && mode_text != "w" {
        set_errno(interp, args, 2, 22);
        return Ok(Value::Null);
    }
    let reading = mode_text == "r";
    // The shell is the platform's, not `sh`. The reference calls `popen(3)`, and the CRT's
    // `_popen` on Windows runs `cmd.exe /c <command>`; hard-coding `sh` there spawns
    // nothing, because stock Windows has no `sh` in `PATH`. That was a real hole: the
    // function type-checked on Windows and every call failed with `ENOENT`, which
    // `std.popen` reports as `null` + `.errno` — a wrong answer rather than a missing
    // feature.
    //
    // `sh -c` and `cmd /c` differ in more than the program name (quoting, `&&` chaining,
    // variable syntax), and this does not pretend otherwise: the command text is passed
    // through verbatim, so a script written for one platform's shell gets that shell's
    // rules. That is exactly what `popen` does on each platform in the reference too.
    #[cfg(not(windows))]
    let mut command = {
        let mut command = std::process::Command::new("sh");
        command.arg("-c").arg(&command_text);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.arg("/c").arg(&command_text);
        command
    };
    if reading {
        command.stdout(std::process::Stdio::piped());
    } else {
        command.stdin(std::process::Stdio::piped());
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            set_errno(interp, args, 2, error.raw_os_error().unwrap_or(0));
            return Ok(Value::Null);
        }
    };
    // The two ends are different types, so they cannot meet in one `if`; both become a
    // `Handle::File`, which is what the file state wants anyway. There is no
    // `From<ChildStdout> for File`; the portable route is through the platform's owned
    // descriptor, which `File` does convert from.
    //
    // The capabilities are the *mode*'s, not "both": `popen`'s end is one-directional, and
    // reading the write end has to answer `EBADF` the way the reference does.
    let caps = if reading { Caps::READ } else { Caps::WRITE };
    #[cfg(unix)]
    let pipe: Option<Handle> = if reading {
        use std::os::fd::OwnedFd;
        child
            .stdout
            .take()
            .map(|end| Handle::File(OwnedFd::from(end).into(), caps))
    } else {
        use std::os::fd::OwnedFd;
        child
            .stdin
            .take()
            .map(|end| Handle::File(OwnedFd::from(end).into(), caps))
    };
    #[cfg(windows)]
    let pipe: Option<Handle> = if reading {
        use std::os::windows::io::OwnedHandle;
        child
            .stdout
            .take()
            .map(|end| Handle::File(OwnedHandle::from(end).into(), caps))
    } else {
        use std::os::windows::io::OwnedHandle;
        child
            .stdin
            .take()
            .map(|end| Handle::File(OwnedHandle::from(end).into(), caps))
    };
    let Some(pipe) = pipe else {
        set_errno(interp, args, 2, 0);
        return Ok(Value::Null);
    };
    set_errno(interp, args, 2, 0);
    new_file_in(interp, FileState::from_child(child, pipe), slab)
}

/// `std.tmpfile(error?)` — an anonymous seekable file.
///
/// `tmpfile(3)` unlinks the file as it creates it, so nothing is left behind even when the
/// script exits without closing. That is done here with an explicit unlink rather than
/// `memfd_create`, which is Linux-only.
fn js_tmpfile(
    interp: &mut Interp<'_>,
    args: &[Value],
    slab: &Slab,
    _fds: &crate::fdtable::Shared,
) -> JsResult<Value> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("qjs-tmpfile-{}-{nonce}", std::process::id()));
    let flags = OpenFlags {
        read: true,
        write: true,
        create: true,
        exclusive: true,
        truncate: false,
        append: false,
    };
    let handle = match sys::open(&path.to_string_lossy(), flags, 0o600) {
        Ok(handle) => handle,
        Err(error) => {
            set_errno(interp, args, 0, sys::errno(&error));
            return Ok(Value::Null);
        }
    };
    // From here the file has a descriptor and no name; a failure to remove leaves it
    // behind, so it is reported rather than ignored.
    //
    // `remove_file` rather than `unlink`: on Windows a file that is still open cannot be
    // deleted, so `tmpfile` there leaves the name behind and the file disappears when the
    // handle closes. That is the same trade the CRT's `tmpfile` makes.
    let unlinked = std::fs::remove_file(&path);
    #[cfg(unix)]
    if let Err(error) = unlinked {
        set_errno(interp, args, 0, sys::errno(&error));
        return Ok(Value::Null);
    }
    #[cfg(windows)]
    let _ = unlinked;
    set_errno(interp, args, 0, 0);
    new_file_in(interp, FileState::from_fd(handle, 0), slab)
}

/// `std.fdopen(fd, mode, error?)` — wrap a descriptor the script already has.
///
/// The descriptor is taken **out** of the shared table, because `fdopen(3)` gives it to the
/// `FILE`: from then on the file object owns it and `close()` closes it. Keeping the table
/// entry as well would close the same number twice.
///
/// The standard descriptors are not in the table — they belong to the process — so 0, 1 and
/// 2 are duplicated through their `std` handles instead. That is the case a script reaches
/// with `std.fdopen(1, "w")`.
fn js_fdopen(
    interp: &mut Interp<'_>,
    args: &[Value],
    slab: &Slab,
    fds: &crate::fdtable::Shared,
) -> JsResult<Value> {
    let number = args.first().map_or(-1, |value| value.to_number() as i32);
    let mode_text = interp.to_js_string(args.get(1).unwrap_or(&Value::Undefined))?;
    // `fdopen` accepts only what makes sense on an existing descriptor: no create, no trunc.
    if mode_text.is_empty() || mode_text.contains(|c: char| !"rwa+".contains(c)) {
        return Err(interp.type_error("invalid file mode"));
    }
    // A standard stream is answered with its borrowed variant rather than a `dup`. The
    // reference duplicates because it has no other way to reach an `int` there; here the
    // variant *is* the descriptor, so `std.fdopen(1, "w")` writes to the real stdout without
    // owning it — which also keeps `fileno()` answering 1.
    let taken = match number {
        0 => Ok(Handle::Stdin),
        1 => Ok(Handle::Stdout),
        2 => Ok(Handle::Stderr),
        // Any other number has to be one this host handed out; a number from nowhere is
        // EBADF rather than an assertion about a descriptor the process may not own.
        _ => match fds.take(number) {
            Some(handle) => Ok(handle),
            None => {
                set_errno(interp, args, 2, sys::errno::EBADF);
                return Ok(Value::Null);
            }
        },
    };
    match taken {
        Ok(handle) => {
            set_errno(interp, args, 2, 0);
            new_file_in(interp, FileState::from_fd(handle, 0), slab)
        }
        Err(errno) => {
            set_errno(interp, args, 2, errno);
            Ok(Value::Null)
        }
    }
}

// ---------------------------------------------------------------------------
// The rest of `std`: files by name, the environment, errors, exit and `gc`.
// ---------------------------------------------------------------------------

/// `std.loadFile(filename)` — the whole file as a string, or `null` when it cannot be read.
///
/// `null`, not an exception: the reference calls `js_load_file` and returns `JS_NULL` when
/// it comes back empty. The bytes are decoded as UTF-8 with replacement, which is what
/// `JS_NewStringLen` does — a file that is not UTF-8 still loads, with `U+FFFD` where the
/// bytes were not text.
fn js_load_file(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    match std::fs::read(&name) {
        Ok(bytes) => Ok(interp.string(String::from_utf8_lossy(&bytes).into_owned())),
        Err(_) => Ok(Value::Null),
    }
}

/// `std.strerror(errno)` — the platform's message for an error number.
///
/// The text has to be the platform's, not a table here: `qjs --std` reports
/// `std.strerror(0)` as `"Undefined error: 0"` on macOS, which is `strerror(0)` and not
/// anything a portable table would say. `std::io::Error`'s message *is* `strerror` — Rust
/// gets it from `strerror_r` — with `" (os error N)"` appended, so the suffix is removed.
fn js_strerror(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let errno = args.first().map_or(0, |value| value.to_number() as i32);
    let text = std::io::Error::from_raw_os_error(errno).to_string();
    let message = match text.find(" (os error") {
        Some(at) => text[..at].to_string(),
        None => text,
    };
    Ok(interp.string(message))
}

/// `std.urlGet(url[, options])` — fetch a URL by running `curl`, the way the reference does.
///
/// The reference has no HTTP client: `URL_GET_PROGRAM` is `"curl -s -i --"`, `js_std_urlGet`
/// pipes it through `popen`, and then parses the status line and the headers out of that
/// stream. Copying the shape rather than adding a client keeps NFR-7 intact (no TLS stack in
/// the dependency tree) and keeps the behaviour identical — including "a failed request
/// answers `null`" and "`full` turns it into `{response, responseHeaders, status}`".
///
/// `options.binary` gives an `ArrayBuffer` instead of a string; `options.full` lets a
/// non-2xx status through.
///
/// Two deliberate differences from the C code, both unobservable:
///
/// * `curl` is spawned with an argument vector, not through a shell, so a URL can never
///   reach a shell parser. The C version has to single-quote the URL and splice `'\''` for
///   an embedded quote.
/// * `-g` (globoff) replaces C's backslash-escaping of `[`, `]`, `{`, `}` and `\\`, which
///   existed to stop curl reading them as a range or a set specification.
fn js_url_get(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    const BUF_SIZE: usize = 4096;
    let url = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;

    // `get_bool_option`: a missing options object leaves both flags false; anything else is
    // read as a property, so a throwing getter escapes the way it does in the reference.
    let mut binary = false;
    let mut full = false;
    if let Some(object) = args.get(1).and_then(Value::as_object).cloned() {
        if let Some(value) = interp.get_property(&object, "binary")? {
            binary = value.to_boolean();
        }
        if let Some(value) = interp.get_property(&object, "full")? {
            full = value.to_boolean();
        }
    }

    let output = match std::process::Command::new("curl")
        .args(["-s", "-i", "-g", "--"])
        .arg(&url)
        .output()
    {
        Ok(output) => output.stdout,
        // `popen` answering NULL is the reference's "could not start curl".
        Err(_) => return Err(interp.type_error("could not start curl")),
    };

    // Status line, headers up to the first empty line, then the body. Anything wrong in the
    // first two makes the response `null` — and with `full` that is still an object
    // (`{response: null}`), which is what the reference's single `done:` label produces.
    let mut offset = 0;
    let mut status = 0;
    let mut headers = String::new();
    let mut ok = false;
    if let Some(line) = next_line(&output, &mut offset, BUF_SIZE) {
        status = http_status(&line);
        if full || (200..=299).contains(&status) {
            ok = true;
            loop {
                match next_line(&output, &mut offset, BUF_SIZE) {
                    Some(line) if line == "\r\n" || line == "\n" => break,
                    Some(line) => headers.push_str(&line),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
        }
    }
    if ok && headers.ends_with("\r\n") {
        headers.truncate(headers.len() - 2);
    }

    let response = if !ok {
        None
    } else {
        let body = &output[offset.min(output.len())..];
        Some(if binary {
            Value::Object(new_array_buffer(interp, body.to_vec()))
        } else {
            interp.string(String::from_utf8_lossy(body).into_owned())
        })
    };

    if !full {
        return Ok(response.unwrap_or(Value::Null));
    }
    let proto = interp.realm.object_proto.clone();
    let object = interp.new_object(Some(proto));
    object.define_data("response", response.clone().unwrap_or(Value::Null));
    if response.is_some() {
        object.define_data("responseHeaders", interp.string(headers));
        object.define_data("status", Value::Int(status));
    }
    Ok(Value::Object(object))
}

/// An `ArrayBuffer` holding `bytes`, for `urlGet(..., {binary: true})`.
fn new_array_buffer(interp: &mut Interp<'_>, bytes: Vec<u8>) -> Gc<JsObject> {
    let proto = interp
        .realm
        .array_buffer_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let object = interp.new_object(Some(proto));
    object.set_array_buffer_accounted(
        interp.heap,
        Rc::new(RefCell::new(quickjs::object::BufferStorage::fixed(bytes))),
    );
    object
}

/// `http_get_header_line`: one line including its terminator, or `None` at end of stream.
fn next_line(bytes: &[u8], offset: &mut usize, limit: usize) -> Option<String> {
    if *offset >= bytes.len() {
        return None;
    }
    let rest = &bytes[*offset..];
    let end = rest
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(rest.len(), |at| at + 1)
        .min(limit);
    *offset += end;
    Some(String::from_utf8_lossy(&rest[..end]).into_owned())
}

/// `http_get_status`: the three digits after `HTTP/1.x `, or `0` when there are none.
fn http_status(line: &str) -> i32 {
    let mut parts = line.split(' ');
    let _version = parts.next();
    parts
        .next()
        .and_then(|code| code.trim().parse::<i32>().ok())
        .unwrap_or(0)
}

/// `std.getenv(name)` — the value, or `undefined` when the name is not set.
fn js_getenv(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    Ok(match std::env::var(&name) {
        Ok(value) => interp.string(value),
        // `var` fails for a non-UTF-8 value as well as for a missing name. The reference
        // would hand back the bytes; `undefined` is closer than a mangled string.
        Err(_) => Value::Undefined,
    })
}

/// `std.getenviron()` — every variable as one plain object.
fn js_getenviron(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    // A plain object with `Object.prototype`, as `JS_NewObject` makes: `std.getenviron()
    // .hasOwnProperty(...)` is a thing scripts do.
    let proto = interp.realm.object_proto.clone();
    let object = interp.new_object(Some(proto));
    for (name, value) in std::env::vars() {
        object.define_data(&name, interp.string(value));
    }
    Ok(Value::Object(object))
}

/// `std.exit(status)` — terminate the process now.
///
/// The sink is flushed first: `exit(3)` flushes stdio buffers, and a script that ends this
/// way has to leave its output behind or a test that compares output would see nothing.
fn js_exit(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let status = args.first().map_or(0, |value| value.to_number() as i32);
    if let Some(sink) = interp.output_sink.as_mut() {
        let _ = sink.flush();
    }
    std::process::exit(status);
}

/// `std.gc()` — collect now.
fn js_gc(interp: &mut Interp<'_>, _this: Value, _args: &[Value]) -> JsResult<Value> {
    interp.heap.collect();
    Ok(Value::Undefined)
}

/// `std.loadScript(filename)` — run a file as a global script and return its value.
fn js_load_script(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    let source = match std::fs::read_to_string(&name) {
        Ok(source) => source,
        Err(_) => return Ok(Value::Null),
    };
    // Module syntax would need the loader; `loadScript` is the global-script form, as
    // `JS_EVAL_TYPE_GLOBAL` says in the reference.
    let value = interp.eval_in_global(&source)?;
    Ok(value)
}

/// `std.evalScript(source, options)` — evaluate source as a global script.
///
/// `options.backtrace_barrier` is accepted and ignored: this engine has no `js_backtrace`
/// flag to hide frames behind, and a script that passes it is asking for a stack trace
/// shape, not for different evaluation.
/// `std.evalScript(source, options?)`.
///
/// `options.async` switches to the promise-returning form, which is what the reference's
/// REPL uses so that one line's failure cannot escape the read handler. `options
/// .backtrace_barrier` truncates an error's trace at this evaluation, so the REPL reports
/// the line it evaluated without also reporting its own readline loop.
fn js_eval_script(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let source = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    let (asynchronous, barrier) = match args.get(1).and_then(|value| value.as_object()) {
        Some(options) => {
            let flag = |interp: &mut Interp<'_>, name: &str| -> JsResult<bool> {
                Ok(match interp.get_property(options, name)? {
                    Some(value) => value.to_boolean(),
                    None => false,
                })
            };
            (flag(interp, "async")?, flag(interp, "backtrace_barrier")?)
        }
        None => (false, false),
    };
    if asynchronous {
        interp.eval_in_global_async(&source, barrier)
    } else {
        interp.eval_script_in_global(&source, barrier)
    }
}

/// `std.__sprintObject(value)` — the reference's `JS_PrintValue` as a string.
fn js_sprint_object(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = quickjs::print::sprint(interp, args.first().unwrap_or(&Value::Undefined))?;
    Ok(interp.string(text))
}

/// `std.__printObject(value)` — the same text written to stdout.
///
/// No trailing newline, matching the reference: `js_std_file_printObject` is
/// `JS_PrintValue(ctx, js_print_value_write, stdout, …)` and nothing else. The callers that
/// want a line (`repl.js` prints every result this way) add the newline themselves, so
/// adding one here produced a blank line after each of them.
fn js_print_object(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let text = quickjs::print::sprint(interp, args.first().unwrap_or(&Value::Undefined))?;
    stdio::emit(interp, text.as_bytes());
    Ok(Value::Undefined)
}

/// `std.setenv(name, value)` — set an environment variable.
///
/// Returns `undefined` whatever happens, because the reference ignores `setenv`'s return
/// value. The `unsafe` behind it lives in [`crate::env`], with its argument.
fn js_setenv(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    let value = interp.to_js_string(args.get(1).unwrap_or(&Value::Undefined))?;
    crate::env::set(&name, &value);
    Ok(Value::Undefined)
}

/// `std.unsetenv(name)` — remove an environment variable.
fn js_unsetenv(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let name = interp.to_js_string(args.first().unwrap_or(&Value::Undefined))?;
    crate::env::unset(&name);
    Ok(Value::Undefined)
}
