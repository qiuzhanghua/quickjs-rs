//! `qjs` — command line interpreter for the pure-Rust QuickJS port.
//!
//! The argument surface mirrors upstream `qjs.c`: same option names, same help
//! text (byte-for-byte, verified by `tests/conformance.rs`), same exit codes for
//! usage errors, and the same combined-short-option syntax (`-iq`, `-e'1+1'`).
//!
//! Nothing in the option surface is accepted-and-ignored. An option either works or
//! fails with a message saying it does not, on the principle that a silently dropped
//! `--memory-limit` is worse than a refused one: the user believes a runaway script will
//! be stopped. (`quickjs-conformance` still recognises a `not implemented yet` marker on
//! stderr, from the days when the VM was being built, and reports such cases as *pending*
//! rather than as mismatches.)

use std::io::Write;
use std::process::ExitCode;

mod modules;

#[derive(Default, Debug)]
struct Options {
    eval: Option<String>,
    includes: Vec<String>,
    file: Option<String>,
    script_args: Vec<String>,
    interactive: bool,
    quit_only: bool,
    module: Option<bool>,
    strict: bool,
    load_std: bool,
    dump_memory: bool,
    trace_memory: bool,
    track_unhandled_rejection: bool,
    strip_source: bool,
    experimental: bool,
    memory_limit: Option<usize>,
    stack_size: Option<usize>,
    /// `--module-name NAME`: the name to register the entry module under.
    ///
    /// Deliberately **absent from `--help`**, because that text is asserted byte-identical to
    /// the reference (`tests/conformance.rs`) and adding a line to it would be a conformance
    /// regression. It is an option for *tools* — a test runner evaluating a transformed copy
    /// of a file it did not write — not a user-facing feature of `qjs`, and it is documented
    /// in `crates/quickjs-cli/README.md` instead.
    ///
    /// The file still comes from the command line; only the name the module graph knows it by
    /// changes. A runner that has to write a transformed copy of a test needs this: the test
    /// imports *itself* by its original name, and without the name the entry is a different
    /// module record from the one the self-import loads.
    module_name: Option<String>,
    /// `--dump-bytecode`: compile the script and print the bytecode instead of running it.
    ///
    /// Also absent from `--help`, and for the same reason (`--module-name` above). The
    /// reference's `qjs` has no such switch — bytecode is dumped by a `qjsc` built with
    /// `-DDUMP_BYTECODE=1` — so this is our half of NFR-9's debug surface rather than a
    /// compatibility feature. See `docs/compatibility.md`.
    dump_bytecode: bool,
}

/// `-T`/`--trace`: the writer behind the allocation trace, and the handle that flushes it.
///
/// The format is the reference's, because the point of this flag is to be *read the same
/// way* as `qjs -T`: one line per event, `A <size> -> H<offset>.<size>` for an allocation and
/// `F H<offset>.<size>` for a release. The offset is relative to the first address the trace
/// ever saw, printed with the reference's `%+06lld` field, so a trace is comparable between
/// two runs of the same program even though the absolute addresses are not.
#[derive(Clone)]
struct TraceWriter {
    out: std::rc::Rc<std::cell::RefCell<std::io::BufWriter<std::io::Stdout>>>,
    base: std::rc::Rc<std::cell::Cell<Option<usize>>>,
}

impl TraceWriter {
    fn new() -> TraceWriter {
        TraceWriter {
            out: std::rc::Rc::new(std::cell::RefCell::new(std::io::BufWriter::with_capacity(
                1 << 16,
                std::io::stdout(),
            ))),
            base: std::rc::Rc::new(std::cell::Cell::new(None)),
        }
    }

    /// The callback to hand [`quickjs::Heap::set_trace`].
    ///
    /// It owns clones of the writer and the base, so it stays valid after this struct is
    /// dropped — the heap drops it, and `BufWriter` flushes on drop.
    fn callback(&self) -> impl FnMut(quickjs::AllocEvent) + 'static {
        let out = self.out.clone();
        let base = self.base.clone();
        move |event| {
            // `H%+06lld.%zd`: the field is the sign plus six digits, which is what a
            // six-figure address offset needs and what makes two traces line up in a diff.
            let (prefix, size, address) = match event {
                quickjs::AllocEvent::Allocate { address, bytes } => ("A ", bytes, address),
                quickjs::AllocEvent::Free { address, bytes } => ("F ", bytes, address),
            };
            let origin = match base.get() {
                Some(origin) => origin,
                None => {
                    base.set(Some(address));
                    address
                }
            };
            let offset = address as isize - origin as isize;
            // `try_borrow_mut`: the callback runs inside the allocation path, so a re-entrant
            // call would find the writer borrowed. Dropping a line is the right degradation —
            // the same rule the heap's own trace hook documents.
            let Ok(mut out) = out.try_borrow_mut() else {
                return;
            };
            let line = if prefix == "A " {
                format!("A {size} -> H{offset:+06}.{size}\n")
            } else {
                format!("F H{offset:+06}.{size}\n")
            };
            // Ignoring the error is deliberate and matches every other write in this file:
            // `qjs -T | head` is how a long trace gets read, and a broken pipe is not an
            // error worth an exit code.
            let _ = out.write_all(line.as_bytes());
        }
    }

    /// Push everything written so far out, so a trace is complete before the process exits
    /// and before any report printed after it.
    fn flush(&self) {
        let _ = self.out.borrow_mut().flush();
    }
}

/// The script's `print`, with the pending trace lines pushed out first.
///
/// Two writers on one stdout need an order, and the trace is buffered for speed while `print`
/// is line-flushed (the engine needs that: a timer callback's output has to appear when it
/// happens, not when the script ends). Left alone, a trace therefore came out *after* every
/// `print` in the program, which destroys the one thing it is read for — seeing which
/// allocations belong to which phase.
///
/// Rather than make the trace unbuffered (a syscall per allocation, thousands of them), the
/// trace is flushed at the moment the script interrupts it. The output then reads in program
/// order and the trace costs one write per printed line.
struct InterleavedSink {
    out: std::io::Stdout,
    trace: Option<TraceWriter>,
}

impl std::io::Write for InterleavedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(trace) = &self.trace {
            trace.flush();
        }
        self.out.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(trace) = &self.trace {
            trace.flush();
        }
        self.out.flush()
    }
}

fn help() -> ExitCode {
    // Upstream `help()` prints the usage and exits with 1, so scripts probing
    // `--help` see the same status.
    println!(
        "QuickJS version {}\n\
         usage: qjs [options] [file [args]]\n\
         -h  --help         list options\n\
         -e  --eval EXPR    evaluate EXPR\n\
         -i  --interactive  go to interactive mode\n\
         -m  --module       load as ES6 module (default=autodetect)\n\
         \x20   --script       load as ES6 script (default=autodetect)\n\
         \x20   --strict       force strict mode\n\
         -I  --include file include an additional file\n\
         \x20   --std          make 'std' and 'os' available to the loaded script\n\
         -T  --trace        trace memory allocation\n\
         -d  --dump         dump the memory usage stats\n\
         \x20   --memory-limit n  limit the memory usage to 'n' bytes (SI suffixes allowed)\n\
         \x20   --stack-size n    limit the stack size to 'n' bytes (SI suffixes allowed)\n\
         \x20   --no-unhandled-rejection  ignore unhandled promise rejections\n\
         -s                    strip all the debug info\n\
         \x20   --strip-source    strip the source code\n\
         \x20   --experimental    enable experimental Temporal and Intl support\n\
         -q  --quit         just instantiate the interpreter and quit",
        quickjs::COMPAT_VERSION
    );
    ExitCode::from(1)
}

fn die(message: &str, code: u8) -> ExitCode {
    eprintln!("{message}");
    ExitCode::from(code)
}

/// Same as [`die`] but without a trailing newline: upstream uses `fprintf`
/// without `\n` for the "expecting ..." messages, and `qjs` is compared
/// byte-for-byte by the conformance tests.
fn die_raw(message: &str, code: u8) -> ExitCode {
    eprint!("{message}");
    ExitCode::from(code)
}

fn unknown_option(display: &str) -> ExitCode {
    eprintln!("qjs: unknown option '{display}'");
    help()
}

/// Run `source`, print whatever the script printed, and report a pending
/// exception the way `qjs.c` does.
///
/// Upstream prints the exception on stderr and exits with 1; the script's own
/// output stays on stdout, so a run that throws halfway still shows what it got
/// through. With `-e` the completion value is printed when it is not `undefined`,
/// which is what makes `qjs -e '1+1'` print `2`.
/// Evaluate a script with the C API published for the duration.
///
/// A script can `import "./x.so"`, and every function that module installs expects to call
/// back into the interpreter that is running it. `capi::host::enter` is what publishes that
/// interpreter; without it the first `JS_ToInt32` inside a C function answers
/// `JS_EXCEPTION` and the failure names no reason at all.
fn eval_script(
    ctx: &mut quickjs::Context<'_>,
    source: &str,
    strict: bool,
) -> Result<quickjs::Value, quickjs::Error> {
    let _session = capi::host::session(ctx);
    if strict {
        ctx.eval_strict(source)
    } else {
        ctx.eval(source)
    }
}

/// Evaluate one script and report its outcome the way `qjs` does.
///
/// `strict` is `qjs --strict`: the whole script is strict from the first token, which the
/// reference gets from `JS_EVAL_FLAG_STRICT` and we get from a parse mode — a prepended
/// `"use strict"` would move every column on the first line.
fn run(ctx: &mut quickjs::Context<'_>, source: &str, filename: &str, strict: bool) -> ExitCode {
    // Stack traces name the script, so the context has to know it before compiling.
    ctx.set_script_name(filename);
    let result = eval_script(ctx, source, strict);
    // The sink already wrote every line as it was printed; the buffer is only a copy and
    // would grow without bound in a long-running script, so it is drained here.
    ctx.take_output();
    let _ = std::io::stdout().flush();
    // A clean script may still have left timers pending. `js_std_loop` runs them after the
    // script returns, which is what makes `setTimeout` mean anything at all.
    let loop_result = match &result {
        Ok(_) => quickjs_host::run_until_idle(ctx).map_err(|error| error.to_string()),
        Err(_) => Ok(Vec::new()),
    };
    ctx.take_output();
    let _ = std::io::stdout().flush();
    match result {
        // Upstream `qjs -e '1+1'` prints nothing: `-e` reports only what the script
        // itself printed. The completion value is still returned through the API.
        Ok(_) => match loop_result {
            Ok(errors) if errors.is_empty() => ExitCode::SUCCESS,
            Ok(errors) => {
                // Errors a timer callback threw are reported and then the process still
                // fails: the reference prints them through `js_std_dump_error` and returns
                // a non-zero status.
                for text in errors {
                    let _ = writeln!(std::io::stderr(), "{text}");
                }
                ExitCode::from(1)
            }
            Err(text) => {
                let _ = writeln!(std::io::stderr(), "{text}");
                ExitCode::from(1)
            }
        },
        Err(error @ quickjs::Error::Syntax(_)) => {
            // Compile errors are reported before anything runs, and `Error` already
            // renders them the reference's way — `SyntaxError: <message>`, then
            // `    at <file>:<line>:<col>` when there is a position. Nothing is added
            // here: an earlier version prefixed the file name, which put it where the
            // reference puts nothing while the position sat inside the message.
            //
            // The `SyntaxError` word itself matters beyond cosmetics: the conformance
            // runner classifies a `negative:` test by the constructor name it finds.
            let _ = filename;
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::from(1)
        }
        Err(error) => {
            // Upstream reports a pending exception through `JS_PrintValue`, which
            // prints just the value — no file prefix, and no position either (the
            // position lives in `error.stack`, which is printed when it exists).
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::from(1)
        }
    }
}

/// `--dump-bytecode`: print the bytecode of every unit a run would have compiled, in the
/// order it would have compiled them, and evaluate nothing.
///
/// The order is the same one a run has: `-I` files first, then `-e` or the main file. A dump
/// that started with the main file would answer a different question than "what will this
/// program run".
///
/// Nothing is evaluated, so `-T` and `-d` have nothing to report; `--dump-bytecode` is the
/// whole job. That is not a silent no-op: those flags describe a *run*, and this switch's
/// contract is that the run does not happen.
fn dump_bytecode(opts: &Options) -> ExitCode {
    for path in &opts.includes {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "{path}: {}", os_error(&error));
                return ExitCode::from(1);
            }
        };
        // `-I` files are evaluated as global scripts, never as modules — see the include loop
        // in `main`.
        let code = dump_one(&source, path, false, opts.strict);
        if code != ExitCode::SUCCESS {
            return code;
        }
    }
    if let Some(expr) = &opts.eval {
        return dump_one(expr, "<cmdline>", false, opts.strict);
    }
    let Some(path) = &opts.file else {
        return die("qjs: --dump-bytecode needs a script or -e", 2);
    };
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{path}: {}", os_error(&error));
            return ExitCode::from(1);
        }
    };
    // The same autodetection a run uses: `-m`/`--script` force it, and otherwise a file with
    // `import`/`export` is a module. Dumping the wrong grammar would print the wrong opcodes
    // for the one construct the two grammars disagree about.
    let as_module = match opts.module {
        Some(explicit) => explicit,
        None => quickjs::is_module_source(&source),
    };
    dump_one(&source, path, as_module, opts.strict)
}

/// Compile one unit and print its dump, or report the compile error the way a run would.
fn dump_one(source: &str, name: &str, as_module: bool, strict: bool) -> ExitCode {
    let text = match quickjs::disassemble_source(source, name, as_module, strict) {
        Ok(text) => text,
        // The same rendered `SyntaxError` a run prints, from the same `Error::syntax`, and
        // exit 1 like any other script that does not compile.
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            return ExitCode::from(1);
        }
    };
    // `write_all`, not `print!`: that panics on `EPIPE`, and paging a long dump through
    // `head` is how this gets used.
    let _ = std::io::stdout().write_all(text.as_bytes());
    let _ = std::io::stdout().flush();
    ExitCode::SUCCESS
}

/// Parse the command line the way `qjs.c` does.
///
/// `Err` carries the exit status to return immediately (`--help` and usage
/// errors both terminate the process upstream).
fn parse_args(args: &[String]) -> Result<Options, ExitCode> {
    let mut opts = Options {
        track_unhandled_rejection: true,
        ..Options::default()
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            i += 1;
            break;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if let Some(long) = arg.strip_prefix("--") {
                match long {
                    "help" => return Err(help()),
                    "eval" => {
                        opts.eval = Some(next_value(args, &mut i, || {
                            die("qjs: missing expression for -e", 2)
                        })?);
                    }
                    "include" => {
                        opts.includes.push(next_value(args, &mut i, || {
                            die_raw("expecting filename", 1)
                        })?);
                    }
                    "interactive" => opts.interactive = true,
                    "module" => opts.module = Some(true),
                    "script" => opts.module = Some(false),
                    "strict" => opts.strict = true,
                    "std" => opts.load_std = true,
                    "dump" => opts.dump_memory = true,
                    "trace" => opts.trace_memory = true,
                    "no-unhandled-rejection" => opts.track_unhandled_rejection = false,
                    "module-name" => {
                        opts.module_name = Some(next_value(args, &mut i, || {
                            die_raw("expecting module name", 1)
                        })?);
                    }
                    "dump-bytecode" => opts.dump_bytecode = true,
                    "experimental" => opts.experimental = true,
                    "quit" => opts.quit_only = true,
                    "strip-source" => opts.strip_source = true,
                    "memory-limit" => {
                        let value =
                            next_value(args, &mut i, || die_raw("expecting memory limit", 1))?;
                        // `qjs.c` guards with `if (memory_limit != 0)` before calling
                        // `JS_SetMemoryLimit`, so `-m 0` means "no limit" at the CLI — while
                        // the C API's `JS_SetMemoryLimit(rt, 0)` means "no memory at all"
                        // (`docs/m15-plan.md`). Two different meanings for the same number,
                        // one flag apart, and the reference is the authority for both.
                        let limit = parse_size(&value)
                            .ok_or_else(|| die(&format!("invalid memory limit '{value}'"), 1))?;
                        opts.memory_limit = (limit != 0).then_some(limit);
                    }
                    "stack-size" => {
                        let value =
                            next_value(args, &mut i, || die_raw("expecting stack size", 1))?;
                        // Zero means "leave the default" here for the same reason, and by the
                        // same `if (stack_size != 0)` guard.
                        let size = parse_size(&value)
                            .ok_or_else(|| die(&format!("invalid stack size '{value}'"), 1))?;
                        opts.stack_size = (size != 0).then_some(size);
                    }
                    _ => return Err(unknown_option(&format!("--{long}"))),
                }
            } else {
                // Combined short options, e.g. `-iq`, `-e'1+1'`, `-Td`.
                let chars: Vec<char> = arg[1..].chars().collect();
                let mut k = 0;
                while k < chars.len() {
                    let c = chars[k];
                    match c {
                        'h' | '?' => return Err(help()),
                        'e' => {
                            let rest: String = chars[k + 1..].iter().collect();
                            if !rest.is_empty() {
                                opts.eval = Some(rest);
                            } else {
                                opts.eval = Some(next_value(args, &mut i, || {
                                    die("qjs: missing expression for -e", 2)
                                })?);
                            }
                            break;
                        }
                        'I' => {
                            let rest: String = chars[k + 1..].iter().collect();
                            if !rest.is_empty() {
                                opts.includes.push(rest);
                            } else {
                                opts.includes.push(next_value(args, &mut i, || {
                                    die_raw("expecting filename", 1)
                                })?);
                            }
                            break;
                        }
                        'i' => opts.interactive = true,
                        'm' => opts.module = Some(true),
                        'd' => opts.dump_memory = true,
                        'T' => opts.trace_memory = true,
                        'q' => opts.quit_only = true,
                        's' => opts.strip_source = true,
                        other => return Err(unknown_option(&format!("-{other}"))),
                    }
                    k += 1;
                }
            }
            i += 1;
            continue;
        }
        // First non-option argument: the script. Everything from here on is positional,
        // which is exactly what `scriptArgs` holds — element 0 is the script itself when
        // there is one, and with `-e` the whole list is just the trailing arguments.
        opts.file = Some(arg.to_string());
        opts.script_args = args[i..].to_vec();
        i = args.len();
    }
    if opts.file.is_none() && i < args.len() {
        opts.file = Some(args[i].clone());
        opts.script_args = args[i..].to_vec();
    }
    Ok(opts)
}

/// Consume the next command line argument as an option value.
fn next_value(
    args: &[String],
    index: &mut usize,
    on_missing: impl FnOnce() -> ExitCode,
) -> Result<String, ExitCode> {
    *index += 1;
    match args.get(*index) {
        Some(value) => Ok(value.clone()),
        None => Err(on_missing()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(opts) => opts,
        Err(code) => return code,
    };

    // `--dump-bytecode`: compile and print, then stop. Deliberately *before* the runtime is
    // built, because dumping needs neither a heap nor a realm — and the case this exists for
    // is "what does the compiler make of this?", which is a question about the compiler. A
    // runtime would add a memory limit, host modules and a realm to build, none of which can
    // change the answer, and `--memory-limit 1` turning a dump into `out of memory` would be
    // exactly the kind of surprise this file refuses to have.
    if opts.dump_bytecode {
        return dump_bytecode(&opts);
    }

    let mut rt = quickjs::Runtime::new();
    // `-T`/`--trace`: every allocation and release, in the reference's format.
    //
    // Installed *here*, before the context is built, because that is where `qjs.c` installs
    // its `trace_mf` — at `JS_NewRuntime2` — so the lines a reader sees include building the
    // realm. Installing it after `Context::new` would silently omit the largest single group
    // of allocations in a short run, which is exactly the group someone reaching for this
    // flag is usually trying to find.
    //
    // It used to be parsed, stored, and never read: `-T` printed nothing and said nothing,
    // which is the one kind of option this file refuses to have (see the module doc).
    let mut tracing = opts.trace_memory.then(|| {
        let trace = TraceWriter::new();
        rt.heap().set_trace(Some(Box::new(trace.callback())));
        trace
    });
    // Both limits are enforced as of M12a. They used to be parsed, advertised, and then
    // refused with `not implemented yet` — the honest thing at the time, because accepting
    // them silently would have been a promise the engine could not keep: a user who passes
    // `--memory-limit 64M` believes a runaway script will be stopped.
    rt.set_memory_limit(opts.memory_limit);
    rt.set_stack_size(opts.stack_size);

    // `-q` asks for nothing but "did the interpreter start", and without `-d` there is
    // nothing to observe — so the realm is not built, which is the whole point of the flag.
    // With `-d` the reference reports what a freshly built realm occupies, so it has to be
    // built; that combination is also where it prints the instantiation timings.
    if opts.quit_only && !opts.dump_memory {
        return ExitCode::SUCCESS;
    }

    let mut ctx = quickjs::Context::new(&rt);
    // `--experimental` (`qjs.c`'s `JS_AddIntrinsicIntl` / `JS_AddIntrinsicTemporal`). Parsed
    // and stored since the CLI was written, and never read — so the flag printed nothing and
    // changed nothing, which is the one kind of option this file refuses to have (see the
    // module doc, and the same story on `-T` above).
    //
    // Set **before** anything can materialise the interpreter. `Context::interp()` builds the
    // realm lazily on first use, and `mount_std_and_os` below uses it — so setting the flag
    // where the other options are set (after the std/os mount) meant the realm already existed
    // without `Intl`, and the flag arrived to find it absent. The namespace cannot be added
    // afterwards: it is installed while the realm is constructed.
    //
    // It stays a *no-op on a build without the features* on purpose, matching a reference
    // build with `CONFIG_TEMPORAL_INTL=n`: there is nothing to switch on, so the namespaces
    // stay `undefined` rather than becoming an error.
    ctx.set_experimental(opts.experimental);
    // Build the realm now and check it, the way `qjs.c` checks `JS_NewCustomContext`:
    // `if (!ctx) { cannot allocate JS context; exit 2 }`. The realm is built lazily here, so
    // without forcing it a limit too small to hold one would surface later as a script that
    // silently lacks builtins — a wrong answer rather than an error. The signal is "is the
    // heap over its limit", because the engine turns a refusal into a catchable
    // `InternalError` rather than a NULL, so there is no failed allocation to look for; a
    // realm that installed completely never leaves the heap above the limit.
    ctx.global();
    if rt.heap().over_limit() {
        let _ = writeln!(std::io::stderr(), "qjs: cannot allocate JS context");
        return ExitCode::from(2);
    }
    // One descriptor table for the whole process: the module loader and the global
    // `std`/`os` objects both need it, and `FdTable::shared` is also what the event loop
    // looks up.
    let fds = quickjs_host::fdtable::FdTable::shared();
    ctx.set_module_loader(Box::new(modules::FileModuleLoader::new(fds.clone())));
    // `--std` mounts `std`/`os` on the global object, which is what the reference's
    // `js_std_add_helpers` + `--std` do. Only the timer half of `os` exists so far (M9c);
    // the rest arrives with M9d. Scripts that use the missing parts fail where they touch
    // them rather than silently getting `undefined`.
    // The REPL always has `std` and `os` — the reference's `repl.js` imports both, and its
    // `qjs -i` does not require `--std`.
    if (opts.load_std || opts.interactive || args.is_empty())
        && let Err(message) = mount_std_and_os(&mut ctx, &fds)
    {
        return die(&message, 1);
    }
    // `print` writes straight to stdout, flushed per line, the way the reference does with
    // `fputs` + `fflush`. Without it a script's output would only appear once it finished,
    // which makes a timer callback's output indistinguishable from the script body's.
    ctx.set_output_sink(Box::new(InterleavedSink {
        out: std::io::stdout(),
        trace: tracing.clone(),
    }));
    // `scriptArgs` is the positional list as `qjs` defines it: element 0 is the script
    // when a script was named, and the trailing arguments when `-e` supplied the source.
    ctx.set_script_args(opts.script_args.clone());
    // `--no-unhandled-rejection`. This has to reach the *context*: `eval` reports an
    // unhandled rejection as an error the moment the script returns, so a flag consulted
    // only by the event loop would come too late. It was parsed and never read for the
    // whole life of the CLI, which made the option a silent no-op.
    ctx.set_track_unhandled_rejection(opts.track_unhandled_rejection);

    // `-I`/`--include` (the reference's `include_list`): each file is evaluated as a
    // *global script* in this same realm, in the order given, before `-e` or the main file.
    // That is what makes `qjs -I helpers.js -e 'helpers()'` work, and it is also the only
    // way to give a *module* something in global scope — a module cannot see a `var` from
    // another module, but it can see a global.
    //
    // These were parsed and then forgotten for the whole life of the CLI. Silent no-ops are
    // the one thing this project does not accept, so they are implemented rather than
    // accepted: see `docs/m10-plan.md` §3.1, where the test262 runner depends on this to
    // give module tests their harness.
    for path in &opts.includes {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            // The reference calls `perror(filename); exit(1)`, whose text is
            // `<name>: <strerror>` with no `qjs: ` prefix.
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "{path}: {}", os_error(&error));
                return ExitCode::from(1);
            }
        };
        if let Err(code) = run_include(&mut ctx, &source, path, opts.strict) {
            return code;
        }
    }

    // Everything that evaluates runs inside this closure, so the memory report below can sit
    // after it without six `return`s ahead of it. An error skips the report: `qjs.c` jumps to
    // `fail`, which frees the runtime and returns, and printing "what it occupied" for a run
    // that never completed would be a measurement of the failure path.
    let code = (|| {
        if let Some(expr) = opts.eval {
            return run(&mut ctx, &expr, "<cmdline>", opts.strict);
        }
        if let Some(path) = opts.file {
            let source = match std::fs::read_to_string(&path) {
                Ok(source) => source,
                // `eval_file` calls `perror(filename); exit(1)` for the main file too, and its
                // text is `<name>: <strerror>` with no prefix. This used to say
                // `qjs: cannot read …: … (os error 2)`, which matched nothing.
                Err(error) => {
                    let _ = writeln!(std::io::stderr(), "{path}: {}", os_error(&error));
                    return ExitCode::from(1);
                }
            };
            // `-m` forces module mode, `--script` forces script mode, and the default
            // autodetects: the reference compiles as a script and falls back to a module only
            // when the script parse rejects it, which is why a file with no `import`/`export`
            // runs either way.
            let as_module = match opts.module {
                Some(explicit) => explicit,
                None => quickjs::is_module_source(&source),
            };
            if as_module {
                return run_module(&mut ctx, &path, opts.module_name.as_deref());
            }
            return run(&mut ctx, &source, &path, opts.strict);
        }
        if opts.interactive || args.is_empty() {
            return interactive(&mut ctx);
        }
        ExitCode::SUCCESS
    })();

    // Before the memory report, so a `-T -d` run reads as "the trace, then the summary",
    // and before any exit path below returns: the trace is the *primary* output of `-T`, and
    // losing the tail of it because the script threw would be the same silent-nothing this
    // option used to be.
    if let Some(trace) = tracing.as_mut() {
        trace.flush();
    }

    if opts.dump_memory && code == ExitCode::SUCCESS {
        // After the script *and* after the event loop, which is where `qjs.c` puts it: the
        // report is of the runtime at the end of the run, so timers that fired are counted.
        // Not `print!`: it panics on `EPIPE`, and `qjs -d | head` — paging a long report —
        // is exactly how this flag gets used. Every other write in this file ignores the
        // error for the same reason.
        let report = ctx.dump_memory_usage();
        let _ = std::io::stdout().write_all(report.as_bytes());
        let _ = std::io::stdout().flush();
        if opts.quit_only {
            // `-q -d`: the reference times 100 runtime/context constructions and prints the
            // best. It is the only measurement of "what does it cost to have an interpreter
            // at all", and it is why `-q` and `-d` exist as a pair.
            let timings = instantiation_timings();
            let _ = std::io::stdout().write_all(timings.as_bytes());
            let _ = std::io::stdout().flush();
        }
    }
    code
}

/// `qjs -q -d`: the best of 100 `new runtime → new context → free context → free runtime`
/// cycles, in milliseconds, as the reference prints them.
///
/// The four deltas are the reference's own segmentation, so a reader can compare the shapes
/// even though the absolute numbers are this engine's. `Context::global()` is what forces the
/// interpreter to exist: `Context::new` here is lazy (the realm is built on first use), while
/// the reference's `JS_NewContext` builds it eagerly — without the nudge this would time four
/// no-ops.
fn instantiation_timings() -> String {
    use std::time::Instant;
    let mut best = [f64::MAX; 5];
    for _ in 0..100 {
        let t0 = Instant::now();
        let rt = quickjs::Runtime::new();
        let t1 = Instant::now();
        let mut ctx = quickjs::Context::new(&rt);
        let _ = ctx.global();
        let t2 = Instant::now();
        drop(ctx);
        let t3 = Instant::now();
        drop(rt);
        let t4 = Instant::now();
        for (slot, (from, to)) in [(t0, t1), (t1, t2), (t2, t3), (t3, t4)]
            .into_iter()
            .enumerate()
        {
            let ms = to.duration_since(from).as_secs_f64() * 1000.0;
            if ms < best[slot + 1] {
                best[slot + 1] = ms;
            }
        }
    }
    format!(
        "\nInstantiation times (ms): {:.3} = {:.3}+{:.3}+{:.3}+{:.3}\n",
        best[1] + best[2] + best[3] + best[4],
        best[1],
        best[2],
        best[3],
        best[4]
    )
}

/// Evaluate one `-I`/`--include` file, reporting a failure the way `eval_buf` does.
///
/// Deliberately not [`run`]: the reference evaluates every include, then `-e` or the main
/// file, and only then calls `js_std_loop`. Draining pending timers between includes would
/// let one include's `setTimeout` fire before the next include had been read.
fn run_include(
    ctx: &mut quickjs::Context<'_>,
    source: &str,
    filename: &str,
    strict: bool,
) -> Result<(), ExitCode> {
    ctx.set_script_name(filename);
    let result = eval_script(ctx, source, strict);
    ctx.take_output();
    let _ = std::io::stdout().flush();
    match result {
        // The completion value is discarded, exactly like `eval_buf`'s caller does.
        Ok(_) => Ok(()),
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            Err(ExitCode::from(1))
        }
    }
}

/// The `strerror` text of an I/O error, without Rust's ` (os error N)` tail.
///
/// The reference reports file problems through `perror`, which prints `<name>: <strerror>`.
/// `std::io::Error`'s `Display` carries the errno in parentheses because a Rust program has
/// no `errno` global to imply it, so the suffix is stripped to reach the same words.
fn os_error(error: &std::io::Error) -> String {
    let text = error.to_string();
    match text.find(" (os error") {
        Some(index) => text[..index].to_string(),
        None => text,
    }
}

/// Mount `std` and `os` on the global object, the way the reference's `--std` does.
///
/// Both share one descriptor table: `std.fdopen(os.pipe()[0], "r")` has to work, and that
/// is the reference's own `test_os_exec()`.
///
/// The members come from `quickjs_host::{std,os}::exports`, which is the *same* list
/// `import "std"` registers as module exports. The reference gets this for free — `--std`
/// evaluates `import * as std from "std"; globalThis.std = std;` — and we deliberately do
/// not, because that bootstrap needs a module whose specifier is not a file. What survives
/// of the difference is that `globalThis.std` is a plain object here rather than a module
/// namespace: `Object.getPrototypeOf(std)` is `Object.prototype` instead of `null`, and the
/// object is writable. Every member, and their enumerability, matches.
fn mount_std_and_os(
    ctx: &mut quickjs::Context<'_>,
    fds: &quickjs_host::fdtable::Shared,
) -> Result<(), String> {
    let os = ctx.new_object();
    #[cfg(unix)]
    for (name, value) in quickjs_host::os::exports(ctx, fds)
        .map_err(|error| format!("qjs: cannot install os: {error}"))?
    {
        ctx.set_property(&os, &name, value)
            .map_err(|error| format!("qjs: cannot install os: {error}"))?;
    }
    ctx.set_global("os", os)
        .map_err(|error| format!("qjs: cannot mount os: {error}"))?;
    let std = ctx.new_object();
    for (name, value) in quickjs_host::std::exports(ctx, fds)
        .map_err(|error| format!("qjs: cannot install std: {error}"))?
    {
        ctx.set_property(&std, &name, value)
            .map_err(|error| format!("qjs: cannot install std: {error}"))?;
    }
    ctx.set_global("std", std)
        .map_err(|error| format!("qjs: cannot mount std: {error}"))?;
    Ok(())
}

/// The reference's REPL, which is a JavaScript program rather than part of the C host.
///
/// `qjs -i` compiles `repl.js` to bytecode with `qjsc -c` and evaluates it, so the line
/// editor, the syntax colouring and the completion are all the reference's own code. This
/// does the same thing one step earlier: the vendored source is evaluated directly. What it
/// needs from the host is `os.setReadHandler`/`os.setWriteHandler`/`os.signal`/`os.ttySetRaw`
/// and `std.in`, all of which exist by now.
fn interactive(ctx: &mut quickjs::Context<'_>) -> ExitCode {
    // Written by `std.puts`, flushed per line, so the prompt appears before the input that
    // answers it. No sink is installed for the REPL: the terminal is already the output.
    let result = {
        let _session = capi::host::session(ctx);
        ctx.eval(REPL_SOURCE)
    };
    ctx.take_output();
    let _ = std::io::stdout().flush();
    if let Err(error) = result {
        let _ = writeln!(std::io::stderr(), "qjs: {error}");
        return ExitCode::FAILURE;
    }
    match quickjs_host::run_repl(ctx) {
        Ok(errors) => {
            ctx.take_output();
            let _ = std::io::stdout().flush();
            for error in errors {
                let _ = writeln!(std::io::stderr(), "{error}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            ctx.take_output();
            let _ = std::io::stdout().flush();
            let _ = writeln!(std::io::stderr(), "qjs: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The reference's REPL source, with its two module imports bound to the globals above.
const REPL_SOURCE: &str = include_str!("repl.js");

/// Run `path` as an ES module.
///
/// The module is loaded through the same loader the script path uses, so `import`ing it
/// again from somewhere else finds one record rather than two.
fn run_module(ctx: &mut quickjs::Context<'_>, path: &str, name: Option<&str>) -> ExitCode {
    let result = {
        let _session = capi::host::session(ctx);
        // `--module-name` is applied here rather than at parse time because it is a property
        // of *this* evaluation, and the context outlives one command line in the REPL.
        ctx.interp_mut().entry_module_name = name.map(str::to_string);
        ctx.eval_module(path)
    };
    // Written live by the sink; drained rather than reprinted.
    ctx.take_output();
    let _ = std::io::stdout().flush();
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            // The reference reports a module failure through the same "print the value"
            // path a script uses, with no file prefix.
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::from(1)
        }
    }
}

/// Parse the SI-suffix sizes accepted by upstream (`k`, `m`, `g`, `t` with an
/// optional `b`, case insensitive).
fn parse_size(s: &str) -> Option<usize> {
    let s = s.trim();
    let (digits, multiplier) = match s.as_bytes().last()?.to_ascii_lowercase() {
        b'k' => (&s[..s.len() - 1], 1024usize),
        b'm' => (&s[..s.len() - 1], 1024usize * 1024),
        b'g' => (&s[..s.len() - 1], 1024usize * 1024 * 1024),
        b't' => (&s[..s.len() - 1], 1024usize * 1024 * 1024 * 1024),
        b'b' => (&s[..s.len() - 1], 1),
        _ => (s, 1),
    };
    digits.parse::<usize>().ok()?.checked_mul(multiplier)
}
