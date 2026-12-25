//! `quickjs` — an embeddable JavaScript engine written in pure Rust.
//!
//! The crate is being built as a drop-in replacement for
//! [bellard/quickjs](https://github.com/bellard/quickjs); the language level
//! tracked is the upstream release whose version string is
//! [`COMPAT_VERSION`].
//!
//! # Current state (v0.16.0 — milestones M0–M12a)
//!
//! Source is parsed, compiled to bytecode and executed: [`Context::eval`] runs a
//! script and returns its completion value, and [`Context::output`] holds whatever
//! `print` wrote.
//!
//! ```
//! let rt = quickjs::Runtime::new();
//! let mut ctx = quickjs::Context::new(&rt);
//! ctx.eval("print(1 + 1)").expect("runs");
//! assert_eq!(ctx.output(), "2\n");
//! ```
//!
//! The standard library covers `Object`, `Function`, `Array`, `String`, `Number`,
//! `Math`, `JSON`, `Reflect`, `Date`, `RegExp`, `Symbol`, `Map`/`Set`, `BigInt`,
//! TypedArray, `DataView`, the error classes and the `Iterator` helpers; the ES6+
//! runtime is in place (class including private fields, destructuring, generators,
//! `Proxy`, `Promise`/async, `for await`); and ES modules run through
//! [`Context::eval_module`], or as precompiled bytecode through
//! [`Context::eval_bytecode`] with no parser at hand.
//!
//! The host can call into the script and the script back into Rust:
//! [`Context::set_global_function`], [`Context::set_global_constructor`],
//! [`Context::call`], [`Context::new_object`], [`Context::set_property`].
//!
//! Resource limits are enforced rather than merely accepted:
//! [`Runtime::set_memory_limit`] counts the payload *inside* containers (string
//! encodings, array elements, `Map`/`Set` entries, `ArrayBuffer`), not just the GC
//! boxes, and [`Runtime::set_stack_size`] bounds recursion by frame size. Both raise
//! a catchable `InternalError` — `out of memory` and `stack overflow`, the
//! reference's wording and class.
//!
//! # Not there yet
//!
//! Every gap below is a loud failure rather than a wrong answer:
//!
//! * `std`/`os` and the event loop live in `quickjs-host`, not here, so `setTimeout`
//!   is undefined in a bare [`Context`]. The same goes for the other host-provided
//!   globals — `queueMicrotask`, `structuredClone`, `performance` — and for `Intl`,
//!   which is ECMA-402 rather than ECMA-262;
//! * `Function.prototype.toString` answers with the original source for a function
//!   written in source, but a *method* (`m(){}`, `get x(){}`) still reports the
//!   `[native code]` form, and so does `TypedArray.prototype.toSpliced`, which the C
//!   reference does not have either;
//! * performance is **0.04×–0.18×** the C reference on the twelve measured cases
//!   (`scripts/bench.sh` in the repository); there is no NaN boxing and no
//!   superinstruction dispatch yet;
//! * a handful of `Array` methods bound how many elements they will walk one at a time
//!   (`MAX_ARRAY_LIKE`, `2^26`). The spec sets no such bound, but `{length: 2**53-1}` is
//!   legal and a `fill`/`indexOf`/`copyWithin` over it would never return, so the range is
//!   refused with a `RangeError` instead. Narrowing the range with `start`/`end` — which
//!   is what test262's own near-integer-limit cases do — stays unaffected.
//!
//! Where the spec *does* set a bound, it is enforced and the error class matters:
//! `push`, `unshift`, `splice` and `concat` throw a `TypeError` when the result length
//! would pass `2^53 - 1` (§23.1.3.24 step 6 and siblings). Those checks were missing
//! until v0.15.1, and their absence was not a wrong answer but a hang — `push` wrote a
//! `length` past the exact-integer range and `unshift` fell into a `2^53`-iteration loop.
//!
//! Iteration is bounded where the spec has no bound, and the two cases are different:
//! [`Interp::collect_iterable`] refuses past `MAX_ITEMS`, and `Array.from` counts as it
//! walks. `Array.from` had neither until v0.15.2 — it drained the iterator into a `Vec`
//! and only then ran the mapper, so `Array.from(neverEnding, () => { throw x })` hung
//! instead of throwing `x`, and an endless iterator with no mapper hung outright.
//! §23.1.2.1 interleaves the three steps for exactly this reason.
//!
//! One detail of the iterator protocol is easy to get wrong and worth naming: §7.4.3 reads
//! `value` **only** when `done` is false. Reading it unconditionally ran a `value` getter on
//! the terminal step, which made `AggregateError/errors-iterabletolist` collect three values
//! where two exist and made every `Iterator.prototype` helper fail
//! `next-method-returns-throwing-value-done`; fixing it cleared nineteen tests at once.
//!
//! See `docs/requirements.md` in the repository for the milestone plan and
//! `docs/test262-status.md` for the measured language coverage.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub use js_compile;
pub use js_gc::{AllocEvent, AllocTrace, CollectStats, Gc, Heap, Trace, Tracer, WeakGc};
pub use js_parse;

mod bignum;

pub mod bigint;
pub mod builtins;
#[doc(hidden)]
pub mod insn;
pub mod interp;
/// Which ECMA-402 / `Temporal` support this build contains. See the module docs for why
/// "compiled in" and "switched on" are separate questions.
pub mod intl_support;
pub mod memory;
pub mod module;
#[doc(hidden)]
pub mod normalize;
mod normalize_tables;
pub mod object;
/// The reference's `JS_PrintValue`, which lives in the *engine* (`quickjs.c`) and not in
/// the host library. `std.__printObject` is a one-line wrapper over it, and so is the
/// reporting of an uncaught exception — which is why this belongs here rather than in
/// `quickjs-host`.
pub mod print;
// The engine lives in its own crate so that `quickjs-compile` can validate a `/…/u`
// literal at parse time without depending on this one.
pub use quickjs_regexp as regexp;
mod tzif;
pub mod value;

pub use interp::{FdInterest, Interp, JsResult, Signal, Task, Turn};
pub use memory::{ClassCensus, MemoryUsage};
pub use object::{Callable, ClassDef, ClassId, Exotic, JsObject, ObjectKind, Opaque, Property};
pub use value::{Cell, JsString, Value};

/// Version string of the upstream QuickJS release this port tracks.
pub const COMPAT_VERSION: &str = "2026-06-04";

/// Why [`Context::eval_detailed`] failed, keeping the thrown value intact.
///
/// The distinction from [`Error`] is the whole reason this type exists: an embedding has to
/// hand the thrown object back to its caller (the C API's `JS_GetException`), and once it
/// has been turned into text that is no longer possible.
#[derive(Debug, Clone)]
pub enum EvalError {
    /// The source did not compile. The text is already a rendered `SyntaxError`, because a
    /// compile error has no object behind it — nothing ran, so there is nothing to throw.
    Syntax(String),
    /// The script threw this value.
    Throw(Value),
    /// The runtime ran out of memory.
    OutOfMemory,
}

/// Error raised by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The source did not parse, or did not compile.
    Syntax(String),
    /// The script threw, or the engine raised while running it.
    Exception(String),
    /// The feature/entry point exists in the API but is not implemented yet.
    NotImplemented(&'static str),
    /// The runtime exceeded its memory limit (`--memory-limit`).
    OutOfMemory,
    /// The runtime exceeded its stack limit (`--stack-size`).
    StackOverflow,
}

impl Error {
    /// A compile error, rendered the way the reference prints one.
    ///
    /// `SyntaxError: <message>` and, when the error has a position,
    /// `    at <file>:<line>:<column>` on the next line. The reference gets this shape
    /// from `js_std_dump_error` printing an exception object whose `stack` is those two
    /// lines; we have no object yet (nothing has run), so the text is built directly.
    ///
    /// A parse error is not "`file: SyntaxError: L:C: message`", which is what the CLI
    /// used to print: that put the file name where the reference puts nothing, and the
    /// position where the reference puts the file name.
    fn syntax(error: &js_parse::SyntaxError, file: &str) -> Error {
        if error.positionless {
            Error::Syntax(error.message.clone())
        } else {
            Error::Syntax(format!(
                "{}\n    at {}:{}:{}",
                error.message, file, error.span.start.line, error.span.start.column
            ))
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotImplemented(what) => write!(f, "not implemented yet: {what}"),
            // A compile error is a `SyntaxError` in the language, and saying so is not
            // cosmetic: the conformance runner classifies a `negative:` test by the
            // constructor name in the message, and the reference prints the same prefix.
            Error::Syntax(what) => write!(f, "SyntaxError: {what}"),
            Error::Exception(what) => write!(f, "{what}"),
            Error::OutOfMemory => write!(f, "out of memory"),
            Error::StackOverflow => write!(f, "stack overflow"),
        }
    }
}

impl std::error::Error for Error {}

/// Convenience alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// [`js_parse::is_module_source`], which is the rule `qjs` uses to decide module mode.
///
/// It lives in the parser because it is a question about source text, not about the
/// engine: `qjsc` needs the same answer and has no business linking an interpreter to
/// get it.
pub use js_parse::is_module_source;

/// The bytecode [`Context::eval`] (or a module's compile step) would run, as text.
///
/// This is NFR-9's "bytecode disassembly" surface. It is a *free function* rather than a
/// method because it needs nothing from a runtime: no heap, no realm, no globals. That is a
/// property worth keeping — a dump of a file that does not run is a thing you want when the
/// engine itself is what you are debugging, and requiring a runtime (with its memory limit
/// and its host modules) to print a function's instructions would make the tool useless in
/// exactly that case.
///
/// The text is the reference's own `js_dump_function_bytecode` format, byte for byte:
/// `crates/quickjs-compile/tests/disasm_diff.rs` compares our dump against a
/// `-DDUMP_BYTECODE=1` build over several hundred programs, so what a reader sees here is
/// what `qjsc-dump` would print for the same source. `as_module` picks the module grammar
/// (`import`/`export`, top-level `await`, `import.meta`); `strict` is `qjs --strict`, which
/// is a *parse* mode, not a prepended `"use strict"` (that would move every column).
pub fn disassemble_source(
    source: &str,
    name: &str,
    as_module: bool,
    strict: bool,
) -> Result<String> {
    let parsed = if as_module {
        js_parse::parse_module_fallible(source)
    } else if strict {
        js_parse::parse_script_strict_fallible(source)
    } else {
        js_parse::parse_script_fallible(source)
    };
    let program = parsed.map_err(|fail| match fail {
        js_parse::ParseFail::Syntax(error) => Error::syntax(&error, name),
        js_parse::ParseFail::OutOfMemory => Error::OutOfMemory,
    })?;
    let compiled = if as_module {
        js_compile::compile_module_with_source_fallible(&program, source)
    } else {
        js_compile::compile_script_with_source_fallible(&program, source)
    };
    let mut code = compiled.map_err(|fail| match fail {
        js_parse::ParseFail::Syntax(error) => Error::syntax(&error, name),
        js_parse::ParseFail::OutOfMemory => Error::OutOfMemory,
    })?;
    // The dump prints positions, and the file name is the host's to supply — the parser
    // never sees it. Same call the two eval paths make for the same reason.
    code.set_filename(name);
    Ok(js_compile::disassemble(&code))
}

/// A JavaScript runtime: one heap, one memory limit, one set of host hooks.
///
/// Mirrors the role of `JSRuntime` in the QuickJS C API.
pub struct Runtime {
    heap: Heap,
    memory_limit: Option<usize>,
    stack_size: Option<usize>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    /// Create a runtime with default limits.
    pub fn new() -> Runtime {
        Runtime {
            heap: Heap::new(),
            memory_limit: None,
            stack_size: None,
        }
    }

    /// The runtime's object heap.
    pub fn heap(&self) -> &Heap {
        &self.heap
    }

    /// Equivalent of `JS_SetMemoryLimit`.
    ///
    /// Applied to the heap as well as recorded, because the heap is what enforces it and it
    /// outlives every interpreter a context creates. Recording alone was a real bug: a host
    /// that called `JS_SetMemoryLimit` *after* its first evaluation had no limit at all, and
    /// `tests/c/embed.c` caught it by printing a 64 MiB array the limit should have refused.
    pub fn set_memory_limit(&mut self, limit: Option<usize>) {
        self.memory_limit = limit;
        self.heap.set_memory_limit(limit);
    }

    /// Configured memory limit, if any.
    pub fn memory_limit(&self) -> Option<usize> {
        self.memory_limit
    }

    /// Equivalent of `JS_SetMaxStackSize`.
    pub fn set_stack_size(&mut self, limit: Option<usize>) {
        self.stack_size = limit;
    }

    /// Configured stack size limit, if any.
    pub fn stack_size(&self) -> Option<usize> {
        self.stack_size
    }

    /// Equivalent of `JS_RunGC`.
    pub fn run_gc(&self) -> CollectStats {
        self.heap.collect()
    }
}

/// An execution context: a global object plus the builtins installed on it.
///
/// Mirrors the role of `JSContext` in the QuickJS C API.
pub struct Context<'rt> {
    runtime: &'rt Runtime,
    /// The interpreter, created on first use.
    interp: Option<Interp<'rt>>,
    /// A loader the host installed, handed to the interpreter when it is built.
    module_loader: Option<Box<dyn module::ModuleLoader>>,
    /// The value of the last script, as `qjs` reports it.
    last_value: Value,
    /// The name a top-level script is compiled under, which is what `error.stack`
    /// prints: `<cmdline>` for `-e`, a path for a file, `None` for `<input>`.
    script_name: Option<String>,
    /// The script arguments, as `qjs` exposes them through `scriptArgs`.
    ///
    /// Kept here and installed into the realm on first use, because the interpreter (and
    /// so the global object) does not exist until something runs.
    script_args: Option<Vec<String>>,
    /// Whether a rejection nobody handled is reported as an error.
    ///
    /// The reference's `--no-unhandled-rejection` clears the host's rejection tracker, so
    /// this is a *context* setting there — not a decision the CLI makes after the fact.
    /// It has to be that way round: `eval` reports an unhandled rejection as an error the
    /// moment the script returns, long before any event loop sees it.
    track_unhandled_rejection: bool,
    /// Whether `Intl` and `Temporal` get installed into the realm.
    ///
    /// `qjs --experimental`, and the reference's `JS_AddIntrinsicIntl` +
    /// `JS_AddIntrinsicTemporal`. Off by default: the C reference has
    /// `CONFIG_TEMPORAL_INTL=y` — the code is compiled in — but `qjs` still answers
    /// `typeof Intl === "undefined"` until the flag is passed, and this has to match.
    ///
    /// This is a *runtime* switch on top of the compile-time one. A build without the
    /// `intl` / `temporal` features has nothing to install, so setting this is a no-op
    /// rather than an error — asking for a namespace the binary does not contain is a
    /// build configuration question, and this crate has no opinion about the host's
    /// command line.
    ///
    /// Two flags rather than one because the C API's `JS_AddIntrinsicIntl` and
    /// `JS_AddIntrinsicTemporal` are two entry points: a host that asked for `Temporal` has
    /// not asked for `Intl`. `--experimental` sets both.
    intl: bool,
    temporal: bool,
}

impl<'rt> Context<'rt> {
    /// Create a context on `runtime`.
    pub fn new(runtime: &'rt Runtime) -> Context<'rt> {
        Context {
            runtime,
            interp: None,
            module_loader: None,
            last_value: Value::Undefined,
            script_name: None,
            script_args: None,
            track_unhandled_rejection: true,
            intl: false,
            temporal: false,
        }
    }

    /// `qjs --experimental`: make `Intl` and `Temporal` visible in the realm.
    ///
    /// The flag exists in the reference because `CONFIG_TEMPORAL_INTL` compiles the code in
    /// unconditionally while the namespaces stay hidden: `qjs -e 'typeof Intl'` prints
    /// `undefined`, `qjs --experimental -e 'typeof Intl'` prints `object`. This mirrors it
    /// exactly, including for a build where the features are off — there the realm simply
    /// has nothing to install and the namespaces stay `undefined`, which is the same answer
    /// a reference build with `CONFIG_TEMPORAL_INTL=n` gives.
    ///
    /// It was parsed by the CLI and never read for the whole life of the option, so
    /// `--experimental` was a silent no-op. Wiring it here is what makes the flag mean
    /// something; the realm side lands with `docs/m14-plan.md` phase A.
    pub fn set_experimental(&mut self, experimental: bool) {
        self.intl = experimental;
        self.temporal = experimental;
    }

    /// The C API's `JS_AddIntrinsicIntl`: make `Intl` visible in this realm.
    ///
    /// Answers whether it now is — `false` for a build without the `intl` feature, and
    /// `false` for a realm that has already been built without it (the namespace is
    /// installed during realm construction, so there is nothing to retrofit).
    #[must_use]
    pub fn set_intl(&mut self, on: bool) -> bool {
        if !crate::intl_support::has_intl() {
            return false;
        }
        if self.interp.is_none() {
            self.intl = on;
        }
        self.intl
    }

    /// The C API's `JS_AddIntrinsicTemporal`. See [`Context::set_intl`].
    #[must_use]
    pub fn set_temporal(&mut self, on: bool) -> bool {
        if !crate::intl_support::has_temporal() {
            return false;
        }
        if self.interp.is_none() {
            self.temporal = on;
        }
        self.temporal
    }

    /// Whether `Intl` / `Temporal` will be installed. See [`Context::set_experimental`].
    ///
    /// A build with neither feature reports `false` regardless of the flag, because the
    /// namespaces genuinely cannot be installed — and reporting the flag instead would make
    /// `qjs --experimental -e 'typeof Intl'` print `object` while the realm has no `Intl`.
    pub fn is_experimental(&self) -> bool {
        (self.intl || self.temporal) && crate::intl_support::any_compiled_in()
    }

    /// Whether `Intl` will be installed. See [`Context::set_intl`].
    pub fn is_intl_enabled(&self) -> bool {
        self.intl && crate::intl_support::has_intl()
    }

    /// Whether `Temporal` will be installed. See [`Context::set_temporal`].
    pub fn is_temporal_enabled(&self) -> bool {
        self.temporal && crate::intl_support::has_temporal()
    }

    /// `qjs --no-unhandled-rejection`: forget unhandled rejections instead of failing.
    ///
    /// Off means a rejection nobody listened to is neither printed nor reported — the
    /// script's outcome is what it would have been had the promise been handled. This is
    /// the reference's semantics, and it is what a conformance runner wants: test262 judges
    /// a test by what it asserts, and the policy on stray rejections is the host's.
    pub fn set_track_unhandled_rejection(&mut self, track: bool) {
        self.track_unhandled_rejection = track;
    }

    /// Whether unhandled rejections are reported. See
    /// [`Context::set_track_unhandled_rejection`].
    pub fn tracks_unhandled_rejection(&self) -> bool {
        self.track_unhandled_rejection
    }

    /// Install how module specifiers are resolved and read.
    ///
    /// Without one, importing is a clear error rather than a silent failure: the engine
    /// cannot guess whether `./x.js` means a file, and the host is what knows.
    pub fn set_module_loader(&mut self, loader: Box<dyn module::ModuleLoader>) {
        // A context that has already run something owns a live interpreter, so the loader
        // goes to whichever exists.
        if let Some(interp) = self.interp.as_mut() {
            interp.module_loader = Some(loader);
        } else {
            self.module_loader = Some(loader);
        }
    }

    /// Name the scripts this context evaluates, for stack traces.
    ///
    /// Mirrors what `qjs` passes to `JS_Eval`: `-e` code is `<cmdline>`, a script file
    /// is its own path. Without a name, frames print `<input>`, which is what the
    /// reference uses for code with no file behind it.
    pub fn set_script_name(&mut self, name: impl Into<String>) {
        self.script_name = Some(name.into());
    }

    /// Set the arguments `scriptArgs` should hold.
    ///
    /// Element 0 is the script itself, matching `qjs`: `qjs f.js a b` gives
    /// `["f.js", "a", "b"]`. With `-e` there is no script, so the array is just the
    /// trailing arguments and `-e`'s own text never appears in it.
    ///
    /// This was parsed by the CLI and then dropped on the floor: `opts.script_args` was
    /// assigned in two places and read in none, so `scriptArgs` was simply undeclared.
    /// An ordinary script's `if (typeof scriptArgs != "undefined")` branch therefore never
    /// ran, and `examples/pi_bigint.js` printed a thousand digits of pi where the
    /// reference printed `usage: pi n_digits`.
    ///
    /// Works whether or not the interpreter exists yet. The realm is built on first use,
    /// so a host that installs something *else* first (an output sink, a host function)
    /// would otherwise create it early and have these arguments silently dropped — which
    /// is exactly what `print(JSON.stringify(scriptArgs))` caught.
    pub fn set_script_args(&mut self, args: Vec<String>) {
        if let Some(interp) = self.interp.as_mut() {
            install_script_args(interp, &args);
        } else {
            self.script_args = Some(args);
        }
    }

    /// The runtime this context belongs to.
    pub fn runtime(&self) -> &'rt Runtime {
        self.runtime
    }

    /// Everything `print` has written.
    pub fn output(&self) -> &str {
        self.interp.as_ref().map_or("", |interp| &interp.output)
    }

    /// The interpreter, for a host layer that has to run JavaScript from inside a native
    /// callback.
    ///
    /// This is the same interpreter [`Context::interp`] builds on first use; it is public
    /// because a callback C code re-enters (the C ABI layer's `JS_GetPropertyStr` and
    /// friends) needs a `&mut Interp` that outlives the one closure invocation it was
    /// handed. The interpreter's address is stable — the `Context` owns it behind an
    /// `Option` in a boxed struct, so it never moves once created — and that is exactly the
    /// property the C side depends on.
    pub fn interp_mut(&mut self) -> &mut Interp<'rt> {
        self.interp()
    }

    /// The interpreter, creating it and its realm on first use.
    fn interp(&mut self) -> &mut Interp<'rt> {
        let heap: &'rt Heap = &self.runtime.heap;
        let loader = self.module_loader.take();
        let script_args = self.script_args.take();
        let memory_limit = self.runtime.memory_limit;
        let stack_size = self.runtime.stack_size;
        let intl = self.intl;
        let temporal = self.temporal;
        self.interp.get_or_insert_with(|| {
            // The switch goes in at construction: `Intl` is installed while the realm is
            // built, so setting it afterwards would find the namespace already absent.
            let mut interp = Interp::with_namespaces(heap, intl, temporal);
            interp.module_loader = loader;
            // The limits are the runtime's, and the interpreter is created lazily on first
            // use — so they have to be handed over here rather than in `Runtime`. `None`
            // means the defaults, which are the reference's: no memory cap, and
            // `JS_DEFAULT_STACK_SIZE`.
            heap.set_memory_limit(memory_limit);
            if let Some(size) = stack_size {
                interp.stack_limit = size;
            }
            if let Some(args) = script_args {
                install_script_args(&mut interp, &args);
            }
            interp
        })
    }
    /// Evaluate `specifier` as the entry module, the way `qjs -m` does.
    ///
    /// The microtask queue is drained afterwards, so a module whose top level launched an
    /// async task has finished it by the time this returns.
    pub fn eval_module(&mut self, specifier: &str) -> Result<Value> {
        let loader = self.module_loader.take();
        let track = self.track_unhandled_rejection;
        let interp = self.interp();
        if interp.module_loader.is_none() {
            interp.module_loader = loader;
        }
        match interp.run_main_module(specifier) {
            Ok(value) => {
                let drained = interp.drain_jobs();
                let unhandled = reported_unhandled(interp, track);
                if let Err(Signal::Throw(reason)) = drained {
                    let text = interp.describe_exception(&reason);
                    return Err(Error::Exception(text));
                }
                if !unhandled.is_empty() {
                    return Err(Error::Exception(unhandled.join("\n")));
                }
                self.last_value = value.clone();
                Ok(value)
            }
            Err(Signal::Throw(value)) => {
                let text = interp.describe_exception(&value);
                Err(Error::Exception(text))
            }
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Evaluate an already-compiled bytecode blob, as an AOT binary does.
    ///
    /// Nothing is parsed and nothing is compiled: the input is
    /// [`js_compile::serialize::serialize`]'s output, which carries the file name, the
    /// optional source text and the module tables alongside the code. A blob with module
    /// tables is run the way `qjs -m` runs a file — its requests are resolved through the
    /// installed module loader, so a precompiled entry module can still import ordinary
    /// source files.
    ///
    /// A blob is only accepted when its format *version* matches this build. Bytecode and
    /// the opcode table are one unit, so a stale blob is rejected instead of being read
    /// as different instructions.
    pub fn eval_bytecode(&mut self, bytes: &[u8]) -> Result<Value> {
        let code = js_compile::serialize::deserialize(bytes)
            .map_err(|error| Error::Syntax(format!("invalid bytecode: {error}")))?;
        let is_module = code.module.is_some();
        let loader = self.module_loader.take();
        let track = self.track_unhandled_rejection;
        let interp = self.interp();
        if interp.module_loader.is_none() {
            interp.module_loader = loader;
        }
        let outcome = if is_module {
            interp.run_precompiled_module(code)
        } else {
            interp.run_script(code)
        };
        match outcome {
            Ok(value) => {
                // An unhandled rejection is fatal *after* the body finishes, which is when
                // the reference decides nothing else will claim it. The body's own output
                // has already been buffered, so it still prints first.
                let drained = interp.drain_jobs();
                let unhandled = reported_unhandled(interp, track);
                if let Err(Signal::Throw(reason)) = drained {
                    let text = interp.describe_exception(&reason);
                    return Err(Error::Exception(text));
                }
                if !unhandled.is_empty() {
                    return Err(Error::Exception(unhandled.join("\n")));
                }
                self.last_value = value.clone();
                Ok(value)
            }
            Err(Signal::Throw(value)) => {
                let text = interp.describe_exception(&value);
                Err(Error::Exception(text))
            }
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Register a module from bytecode, so an import of it never reaches the loader.
    ///
    /// This is the second half of AOT for modules: `qjsc` compiles every module the program
    /// can reach into a blob, and the product registers them all before running the entry
    /// one. The name comes from the blob (`qjsc` stamped it), and it is the name the loader
    /// would have produced, so `import "./dep.js"` finds it.
    pub fn register_module(&mut self, bytes: &[u8]) -> Result<String> {
        let code = js_compile::serialize::deserialize(bytes)
            .map_err(|error| Error::Syntax(format!("invalid bytecode: {error}")))?;
        if code.module.is_none() {
            return Err(Error::Syntax(
                "invalid bytecode: this blob is a script, not a module".to_string(),
            ));
        }
        let interp = self.interp();
        match interp.register_module(code) {
            Ok(name) => Ok(name),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Register a JSON, text or bytes module from its bytes, by name.
    ///
    /// `attributes` is the module's `with { type: … }` list, or empty for the name's
    /// extension to decide — the same rule the loader applies.
    pub fn register_data_module(
        &mut self,
        name: &str,
        source: Vec<u8>,
        attributes: &[(String, String)],
    ) -> Result<()> {
        let interp = self.interp();
        match interp.register_data_module(name, source, attributes) {
            Ok(()) => Ok(()),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Evaluate `source` as a global script and return its completion value.
    ///
    /// The value is reported the way `qjs -e` reports it: a string for anything the
    /// script leaves on the stack, and nothing at all for `undefined`.
    pub fn eval(&mut self, source: &str) -> Result<Value> {
        self.eval_in(source, false)
    }

    /// [`Context::eval`] with the whole script strict from its first token.
    ///
    /// This is `qjs --strict`, and the reason it is a parse *mode* rather than a prepended
    /// `"use strict"`: a directive shifts every column on the first line, and those
    /// columns are what a stack trace reports. The reference does the same thing one level
    /// down, with `JS_EVAL_FLAG_STRICT`.
    pub fn eval_strict(&mut self, source: &str) -> Result<Value> {
        self.eval_in(source, true)
    }

    /// Evaluate a global script, keeping the thrown *value* rather than a rendering of it.
    ///
    /// [`Context::eval`] answers an [`Error`] whose exception case is already text — that is
    /// what a CLI prints. An embedding needs the value itself: the C API's `JS_Eval` stores
    /// it as the context's pending exception and `JS_GetException` hands the very object a
    /// script threw to C, which then reads `.name`, `.message` or any custom property off
    /// it.
    ///
    /// `name` becomes the script name, which is what stack frames and syntax errors report;
    /// it is scoped to this call so two `JS_Eval`s with different names do not leak into
    /// each other's traces.
    pub fn eval_detailed(
        &mut self,
        source: &str,
        name: &str,
    ) -> std::result::Result<Value, EvalError> {
        let program = js_parse::parse_script_fallible(source).map_err(|fail| match fail {
            js_parse::ParseFail::Syntax(error) => {
                EvalError::Syntax(Error::syntax(&error, name).to_string())
            }
            js_parse::ParseFail::OutOfMemory => EvalError::OutOfMemory,
        })?;
        let mut code =
            js_compile::compile_script_with_source_fallible(&program, source).map_err(|fail| {
                match fail {
                    js_parse::ParseFail::Syntax(error) => {
                        EvalError::Syntax(Error::syntax(&error, name).to_string())
                    }
                    js_parse::ParseFail::OutOfMemory => EvalError::OutOfMemory,
                }
            })?;
        code.set_filename(name);
        let interp = self.interp();
        match interp.run_script(code) {
            Ok(value) => {
                self.last_value = value.clone();
                Ok(value)
            }
            Err(Signal::Throw(value)) => Err(EvalError::Throw(value)),
            Err(Signal::OutOfMemory) => Err(EvalError::OutOfMemory),
        }
    }

    fn eval_in(&mut self, source: &str, strict: bool) -> Result<Value> {
        let script_name = self
            .script_name
            .clone()
            .unwrap_or_else(|| "<input>".to_string());
        let parsed = if strict {
            js_parse::parse_script_strict_fallible(source)
        } else {
            js_parse::parse_script_fallible(source)
        };
        let program = parsed.map_err(|fail| match fail {
            js_parse::ParseFail::Syntax(error) => Error::syntax(&error, &script_name),
            js_parse::ParseFail::OutOfMemory => Error::OutOfMemory,
        })?;
        let mut code =
            js_compile::compile_script_with_source_fallible(&program, source).map_err(|fail| {
                match fail {
                    js_parse::ParseFail::Syntax(error) => {
                        Error::syntax(&error, self.script_name.as_deref().unwrap_or("<input>"))
                    }
                    js_parse::ParseFail::OutOfMemory => Error::OutOfMemory,
                }
            })?;
        // Position information travels with the code, but the file name is the host's
        // to supply — the parser never sees it.
        code.set_filename(self.script_name.as_deref().unwrap_or("<input>"));
        let track = self.track_unhandled_rejection;
        let interp = self.interp();
        match interp.run_script(code) {
            Ok(value) => {
                // An unhandled rejection is fatal *after* the script finishes, which is
                // when the reference decides nothing else will claim it. The script's own
                // output has already been buffered, so it still prints first.
                let unhandled = reported_unhandled(interp, track);
                if !unhandled.is_empty() {
                    return Err(Error::Exception(unhandled.join("\n")));
                }
                self.last_value = value.clone();
                Ok(value)
            }
            Err(Signal::Throw(value)) => {
                let text = interp.describe_exception(&value);
                Err(Error::Exception(text))
            }
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// The value of the script that ran last.
    pub fn last_value(&self) -> &Value {
        &self.last_value
    }

    // -----------------------------------------------------------------------
    // Host surface: what an embedding needs to expose its own functions.
    //
    // These are narrow on purpose. Handing the host `&mut Interp` would let it hold a
    // borrow that outlives the `Context`, and every method here would have to be
    // re-derived at each call site. Each one below is a single well-defined operation.
    // -----------------------------------------------------------------------

    /// A host function as a value, for putting on an object rather than the global.
    ///
    /// [`Context::set_global_function`] is this plus the install; a host *module* needs the
    /// function first and the install second, on its own object.
    pub fn new_host_function_value(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<Value> {
        let interp = self.interp();
        Ok(Value::Object(interp.new_host_function(name, length, f)))
    }

    /// Install `value` on the global object as `name`.
    ///
    /// A host module is one object with functions on it, so mounting `std` is a single
    /// `set_global` rather than a function per name — which is what
    /// [`Context::set_global_function`] does.
    pub fn set_global(&mut self, name: &str, value: Value) -> Result<()> {
        let global = self.interp().realm.global.clone();
        global.define(name, Property::with_attributes(value, true, false));
        Ok(())
    }

    /// Install `f` on the global object as `name`.
    ///
    /// This is how a host module is built: `std.loadFile` is a global function the host
    /// registers before the script runs. The closure may capture Rust state but **must
    /// not capture a [`Gc`]** — see [`crate::object::HostFn`].
    pub fn set_global_function(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<()> {
        let interp = self.interp();
        let function = interp.new_host_function(name, length, f);
        let global = interp.realm.global.clone();
        global.define(
            name,
            Property::with_attributes(Value::Object(function), true, false),
        );
        Ok(())
    }

    /// Install `f` on the global object as the constructor `name`.
    ///
    /// Unlike [`Context::set_global_function`] this one gets a `prototype` object, which
    /// it owns and which `new` uses — the shape a host class like `std.File` needs.
    /// Returns the constructor so the host can put methods on its `prototype`.
    pub fn set_global_constructor(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<Value> {
        let interp = self.interp();
        let function = interp.new_host_ctor(name, length, f);
        let global = interp.realm.global.clone();
        global.define(
            name,
            Property::with_attributes(Value::Object(function.clone()), true, false),
        );
        Ok(Value::Object(function))
    }

    /// Call a JavaScript function from Rust.
    ///
    /// A thrown value comes back as [`Error::Exception`], so a host callback can report
    /// the script's own error rather than swallowing it.
    pub fn call(&mut self, function: Value, this: Value, args: Vec<Value>) -> Result<Value> {
        let interp = self.interp();
        match interp.call_value(function, this, args) {
            Ok(value) => Ok(value),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// A fresh empty object, for the host to hand back to a script.
    pub fn new_object(&mut self) -> Value {
        let interp = self.interp();
        let proto = interp.realm.object_proto.clone();
        Value::Object(interp.new_object(Some(proto)))
    }

    /// Set `name` on `object` to `value`, as a plain writable property.
    pub fn set_property(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        let Some(object) = object.as_object() else {
            return Err(Error::Exception("set_property on a non-object".to_string()));
        };
        object.define(name, Property::with_attributes(value, true, true));
        Ok(())
    }

    /// Define `name` on `object` as a **non-enumerable** data property.
    ///
    /// [`Context::set_property`] writes an enumerable property, which is right for the
    /// members of a host module — `Object.keys(std)` should list them. A method on a host
    /// class prototype is the opposite: `quickjs-libc.c` defines the seventeen `FILE`
    /// methods with `JS_CFUNC_DEF`, whose flags leave `enumerable` off, so
    /// `Object.keys(std.out)` is `[]` in the reference. A host class needs the same.
    pub fn define_hidden(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        let Some(object) = object.as_object() else {
            return Err(Error::Exception(
                "define_hidden on a non-object".to_string(),
            ));
        };
        object.define(name, Property::with_attributes(value, true, false));
        Ok(())
    }

    /// A new ordinary object whose prototype is `proto`.
    ///
    /// [`Context::new_object`] gives an object whose prototype is `Object.prototype`; a
    /// host class needs instances that inherit from its own prototype instead.
    pub fn new_object_with_prototype(&mut self, proto: &Value) -> Result<Value> {
        let Some(proto) = proto.as_object() else {
            return Err(Error::Exception("prototype is not an object".to_string()));
        };
        let proto = proto.clone();
        let interp = self.interp();
        Ok(Value::Object(interp.new_object(Some(proto))))
    }

    /// The global object, for a host module that has to keep something reachable from
    /// every host function it installs.
    ///
    /// A [`HostFn`](crate::object::HostFn) closure may not hold a `Gc` — the collector
    /// cannot see into it — so a shared JavaScript value (a class prototype, say) has to
    /// live where the collector already scans. The global object is the one object every
    /// interpreter has.
    pub fn global(&mut self) -> Value {
        let interp = self.interp();
        Value::Object(interp.realm.global.clone())
    }

    // -----------------------------------------------------------------------
    // Host classes: the `JS_NewClass` / `JS_NewObjectProtoClass` / `JS_GetOpaque`
    // surface an embedding needs to expose its own native object types.
    // -----------------------------------------------------------------------

    /// Register a class and get the id its instances will answer to (`JS_NewClassID` +
    /// `JS_NewClass`).
    ///
    /// The definition carries the finalizer, the `gc_mark` callback and the exotic
    /// methods; instances carry their own opaque payload from then on.
    pub fn register_class(&mut self, def: crate::object::ClassDef) -> crate::object::ClassId {
        self.interp().register_host_class(def)
    }

    /// Install the prototype that [`Context::new_class_instance`] uses when the host does
    /// not name one (`JS_SetClassProto`).
    pub fn set_class_proto(&mut self, id: crate::object::ClassId, proto: &Value) -> Result<()> {
        let Some(proto) = proto.as_object() else {
            return Err(Error::Exception(
                "class prototype is not an object".to_string(),
            ));
        };
        let proto = proto.clone();
        self.interp().set_host_class_proto(id, proto);
        Ok(())
    }

    /// A new instance of class `id` (`JS_NewObjectProtoClass`).
    ///
    /// `proto` is the `new.target.prototype` a constructor pass-through would use; `None`
    /// takes the registered prototype. An id that was never registered is an error: the C
    /// API answers an exception there, and quietly making an ordinary object instead would
    /// move the failure to the first `JS_GetOpaque` that no longer matches.
    pub fn new_class_instance(
        &mut self,
        id: crate::object::ClassId,
        proto: Option<&Value>,
    ) -> Result<Value> {
        let proto = match proto {
            None => None,
            Some(value) => match value.as_object() {
                Some(object) => Some(object.clone()),
                None => return Err(Error::Exception("prototype is not an object".to_string())),
            },
        };
        self.interp()
            .new_host_object(proto, id)
            .map(Value::Object)
            .ok_or_else(|| Error::Exception(format!("class {id} is not registered")))
    }

    /// `JS_GetOpaque`: the payload of `value` when it is an instance of `id`.
    pub fn class_opaque(
        &mut self,
        value: &Value,
        id: crate::object::ClassId,
    ) -> Option<crate::object::Opaque> {
        self.interp().host_opaque(value, id)
    }

    /// `JS_SetOpaque`: store a payload on `value`, answering whether it is an instance of
    /// *some* host class.
    pub fn set_class_opaque(&mut self, value: &Value, opaque: crate::object::Opaque) -> bool {
        self.interp().set_host_opaque(value, opaque)
    }

    /// A string value.
    pub fn new_string(&mut self, text: &str) -> Value {
        let interp = self.interp();
        interp.string(text)
    }

    /// A number value.
    pub fn new_number(&mut self, number: f64) -> Value {
        Value::Float(number)
    }

    /// A boolean value.
    pub fn new_boolean(&mut self, value: bool) -> Value {
        Value::Bool(value)
    }

    /// Route `print`'s output to `sink` as it happens, in addition to the buffer
    /// [`Context::output`] reads.
    ///
    /// Without a sink a script's output appears only when it finishes. A timer callback
    /// printing *after* earlier output has to be observably later, which needs the write
    /// to go out at the moment `print` runs.
    pub fn set_output_sink(&mut self, sink: Box<dyn std::io::Write>) {
        self.interp().output_sink = Some(sink);
    }

    /// Parse `text` in the extended JSON dialect: comments, unquoted keys, single quotes,
    /// trailing commas, `+1`/`.1`/`0o10`/`0xa0`, and `Infinity`/`NaN`.
    ///
    /// This is what backs `std.parseExtJSON`. It is a separate entry point rather than a
    /// flag on `JSON.parse` because the two must never share behaviour: a relaxed
    /// `JSON.parse` would silently accept documents the standard rejects.
    pub fn parse_ext_json(&mut self, text: &str) -> Result<Value> {
        let interp = self.interp();
        match interp.parse_ext_json(text) {
            Ok(value) => Ok(value),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Schedule `callback` to run after `delay_ms` milliseconds; returns the timer id.
    pub fn schedule_timer(&mut self, callback: Value, delay_ms: f64) -> i32 {
        self.interp().schedule_timer(callback, delay_ms)
    }

    /// A promise that resolves after `delay_ms` — `os.sleepAsync`.
    pub fn sleep_async(&mut self, delay_ms: f64) -> Result<Value> {
        let interp = self.interp();
        match interp.sleep_async(delay_ms) {
            Ok(value) => Ok(value),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Register or clear an `os.signal` handler.
    pub fn set_signal_handler(&mut self, signal: i32, handler: Option<Value>) {
        self.interp().set_signal_handler(signal, handler);
    }

    /// Run the handler for `signal`. `false` when none is registered.
    pub fn fire_signal(&mut self, signal: i32) -> Result<bool> {
        let interp = self.interp();
        match interp.fire_signal(signal) {
            Ok(ran) => Ok(ran),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Register or clear an `os.setReadHandler`/`os.setWriteHandler` callback.
    pub fn set_fd_handler(&mut self, fd: i32, readable: bool, callback: Option<Value>) {
        self.interp().set_fd_handler(fd, readable, callback);
    }

    /// The descriptors the host must poll, and in which direction.
    pub fn pending_fds(&self) -> Vec<FdInterest> {
        // An interpreter that has not been created cannot have handlers: nothing has run.
        self.interp
            .as_ref()
            .map(Interp::pending_fds)
            .unwrap_or_default()
    }

    /// Report descriptor readiness, calling the handler. `false` when none was registered.
    pub fn fire_fd(&mut self, fd: i32, readable: bool, writable: bool) -> Result<bool> {
        let interp = self.interp();
        match interp.fire_fd(fd, readable, writable) {
            Ok(ran) => Ok(ran),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Cancel a pending timer. `false` when the id is unknown or already fired.
    pub fn cancel_timer(&mut self, id: i32) -> bool {
        self.interp().cancel_timer(id)
    }

    /// Run one turn of the event loop, reporting what the caller should do next.
    ///
    /// [`crate::Turn::Wait`] carries the delay to block for; this method never blocks, so
    /// an embedder decides what "wait" means (a thread sleep, a tokio timer, a test clock).
    pub fn run_one_turn(&mut self) -> Result<crate::Turn> {
        let interp = self.interp();
        match interp.run_one_turn() {
            Ok(turn) => Ok(turn),
            Err(Signal::Throw(value)) => Err(Error::Exception(interp.describe_exception(&value))),
            Err(Signal::OutOfMemory) => Err(Error::OutOfMemory),
        }
    }

    /// Whether any microtask or timer is still pending.
    pub fn has_pending_work(&self) -> bool {
        self.interp.as_ref().is_some_and(Interp::has_pending_work)
    }

    /// Whether a timer or a microtask is pending, ignoring registered descriptors.
    ///
    /// A REPL whose stdin is at end of file still has a read handler registered, and that
    /// handler will keep firing without ever producing another line — so "there is work"
    /// has to mean something narrower than [`Context::has_pending_work`] there.
    pub fn has_pending_timers_or_jobs(&self) -> bool {
        self.interp
            .as_ref()
            .is_some_and(Interp::has_pending_timers_or_jobs)
    }

    /// Rejections nobody handled, drained.
    ///
    /// [`Context::eval`] turns these into an error, but an event loop needs them *after*
    /// every turn rather than at the end of one script: a promise may only become
    /// unhandled later.
    ///
    /// Empty when [`Context::set_track_unhandled_rejection`] is off — the entries are still
    /// drained, so a later turn cannot report one either.
    pub fn take_unhandled_rejections(&mut self) -> Vec<String> {
        let track = self.track_unhandled_rejection;
        match self.interp.as_mut() {
            Some(interp) => reported_unhandled(interp, track),
            None => Vec::new(),
        }
    }

    /// Errors that timer callbacks threw, drained.
    pub fn take_timer_errors(&mut self) -> Vec<String> {
        match self.interp.as_mut() {
            Some(interp) => interp.take_timer_errors(),
            None => Vec::new(),
        }
    }

    /// Measure what this context occupies, as `qjs -d` and `JS_ComputeMemoryUsage` report it.
    ///
    /// O(live heap blocks): it walks the registry rather than reading counters, so it cannot
    /// drift the way a counter incremented at two hundred call sites can. Call it behind a
    /// debug flag, not in a loop.
    pub fn memory_usage(&mut self) -> (MemoryUsage, ClassCensus) {
        // The interpreter has to exist for the realm's own objects to be in the measurement
        // — building it here is the difference between "an empty heap" and "a realm".
        self.interp();
        memory::compute(&self.runtime.heap)
    }

    /// The same measurement, rendered as the report `qjs -d` prints.
    pub fn dump_memory_usage(&mut self) -> String {
        let (usage, census) = self.memory_usage();
        memory::dump(&usage, &census)
    }

    /// Take the buffered output, leaving the buffer empty.
    ///
    /// For a host that keeps running turns: [`Context::output`] grows without bound, so
    /// draining after each turn bounds the memory without changing what any one
    /// assertion sees.
    pub fn take_output(&mut self) -> String {
        match self.interp.as_mut() {
            Some(interp) => std::mem::take(&mut interp.output),
            None => String::new(),
        }
    }
}

/// What a host module needs from the engine, whichever way the engine was reached.
///
/// A host module (`std`, `os`) is installed from two different places, and until this trait
/// existed the two could not share one implementation:
///
/// * `qjs --std` installs at startup, holding a [`Context`] — that is what every host
///   function value is created through;
/// * `import * as std from "std"` installs *inside a running interpreter*, because
///   [`module::ModuleLoader::load_native`] is handed `&mut Interp` and nothing else. A
///   `Context` cannot be conjured from an `Interp`: the `Context` owns the interpreter.
///
/// So the handful of operations a host module actually performs are named here, and both
/// types provide them. Keeping the five methods rather than "just call the interpreter"
/// preserves the reason [`Context`]'s host surface exists at all: a `HostFn` closure may
/// not capture a [`Gc`](crate::Gc), so host code reaches shared values through the global
/// object, and that is one of the five.
pub trait HostSurface {
    /// A host function as a value, for putting on an object rather than the global.
    fn new_host_function_value(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<Value>;

    /// A string value.
    fn new_string(&mut self, text: &str) -> Value;

    /// A fresh empty object whose prototype is `Object.prototype`.
    ///
    /// Named `new_plain_object` rather than `new_object` because [`Interp`] already has a
    /// `new_object(Option<Gc<JsObject>>)`; two methods of the same name on one type would
    /// make every call site ambiguous.
    fn new_plain_object(&mut self) -> Value;

    /// A fresh empty object whose prototype is `proto`.
    fn new_object_with_prototype(&mut self, proto: &Value) -> Result<Value>;

    /// The global object — where a host module parks what its closures cannot capture.
    fn global(&mut self) -> Value;

    /// Define `name` on `object` as a **non-enumerable** data property.
    fn define_hidden(&mut self, object: &Value, name: &str, value: Value) -> Result<()>;

    /// Define `name` on `object` as an **enumerable** data property.
    fn set_property(&mut self, object: &Value, name: &str, value: Value) -> Result<()>;

    /// The own data property `name` of `object`, if it has one.
    fn hidden(&mut self, object: &Value, name: &str) -> Option<Value>;
}

impl HostSurface for Context<'_> {
    fn new_host_function_value(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<Value> {
        Context::new_host_function_value(self, name, length, f)
    }

    fn new_string(&mut self, text: &str) -> Value {
        Context::new_string(self, text)
    }

    fn new_plain_object(&mut self) -> Value {
        Context::new_object(self)
    }

    fn new_object_with_prototype(&mut self, proto: &Value) -> Result<Value> {
        Context::new_object_with_prototype(self, proto)
    }

    fn global(&mut self) -> Value {
        Context::global(self)
    }

    fn define_hidden(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        Context::define_hidden(self, object, name, value)
    }

    fn set_property(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        Context::set_property(self, object, name, value)
    }

    fn hidden(&mut self, object: &Value, name: &str) -> Option<Value> {
        let object = object.as_object()?;
        object.own_property(name)?.value
    }
}

impl HostSurface for Interp<'_> {
    fn new_host_function_value(
        &mut self,
        name: &str,
        length: u32,
        f: crate::object::HostFn,
    ) -> Result<Value> {
        Ok(Value::Object(self.new_host_function(name, length, f)))
    }

    fn new_string(&mut self, text: &str) -> Value {
        self.string(text)
    }

    fn new_plain_object(&mut self) -> Value {
        let proto = self.realm.object_proto.clone();
        Value::Object(self.new_object(Some(proto)))
    }

    fn new_object_with_prototype(&mut self, proto: &Value) -> Result<Value> {
        let Some(proto) = proto.as_object() else {
            return Err(Error::Exception("prototype is not an object".to_string()));
        };
        let proto = proto.clone();
        Ok(Value::Object(self.new_object(Some(proto))))
    }

    fn global(&mut self) -> Value {
        Value::Object(self.realm.global.clone())
    }

    fn define_hidden(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        let Some(object) = object.as_object() else {
            return Err(Error::Exception(
                "define_hidden on a non-object".to_string(),
            ));
        };
        object.define(name, Property::with_attributes(value, true, false));
        Ok(())
    }

    fn set_property(&mut self, object: &Value, name: &str, value: Value) -> Result<()> {
        let Some(object) = object.as_object() else {
            return Err(Error::Exception("set_property on a non-object".to_string()));
        };
        object.define(name, Property::with_attributes(value, true, true));
        Ok(())
    }

    fn hidden(&mut self, object: &Value, name: &str) -> Option<Value> {
        let object = object.as_object()?;
        object.own_property(name)?.value
    }
}

/// Put `scriptArgs` on the global object.
///
/// `scriptArgs` is a host addition, like `print`, so it is installed from the host side
/// rather than by the realm's builtins. `qjs` defines it only when there is something to
/// put in it, which is why `-e` with no trailing arguments still leaves an empty array
/// rather than an absent binding.
fn install_script_args(interp: &mut Interp<'_>, args: &[String]) {
    let elements = args
        .iter()
        .map(|arg| interp.string(arg.clone()))
        .collect::<Vec<_>>();
    let array = interp.new_array(elements);
    interp
        .realm
        .global
        .clone()
        .define_data("scriptArgs", Value::Object(array));
}

/// The rejections to report, honouring the tracking switch.
///
/// A free function rather than a method because the call sites hold a mutable borrow of the
/// interpreter — `self.interp()` — and `&self` cannot be taken while that is alive.
fn reported_unhandled(interp: &mut Interp<'_>, track: bool) -> Vec<String> {
    let unhandled = interp.take_unhandled_rejections();
    if track { unhandled } else { Vec::new() }
}
