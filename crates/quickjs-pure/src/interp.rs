//! The bytecode interpreter.
//!
//! The machine is the same shape as the reference's: a value stack per frame, a
//! program counter into `js_compile`'s resolved bytecode, and a frame chain. Two
//! properties of that design are worth stating up front because they are visible
//! everywhere below.
//!
//! **Frames are explicit, not recursive.** A JavaScript call pushes a frame onto
//! [`Interp::frames`] and the loop continues; it never recurses in Rust. Deep
//! JavaScript recursion therefore costs heap, not C stack, and the depth limit is
//! ours to enforce rather than the host's to crash.
//!
//! **Exceptions live on the value stack.** `catch` pushes a [`Value::CatchOffset`]
//! marker and an exception is found by walking the frame's stack downwards looking
//! for the innermost one. There is no side table, which is why a `try` inside a
//! loop costs nothing until it throws.

use std::collections::{BTreeMap, BTreeSet};

use js_compile::bytecode::{Atom, ClosureType, Constant, Function as CompiledFunction};
use js_compile::opcode::Opcode;
use js_gc::{Gc, Heap, WeakGc};

use crate::object::{
    BytecodeFunction, Callable, ClassDef, ClassId, ClosureEnv, CompiledCode, EvalScope, JsObject,
    LocalVars, NativeFn, ObjectKind, Opaque, Property, PropertyKey, RefTarget, array_index,
    has_own, lookup_key, lookup_key_above, same_proto,
};
use crate::value::{Cell, Value, number_to_string};

/// Why execution stopped.
#[derive(Debug, Clone)]
pub enum Signal {
    /// A JavaScript exception carrying the thrown value.
    Throw(Value),
    /// The runtime ran out of memory.
    OutOfMemory,
}

/// What an execution step produced.
pub type JsResult<T> = std::result::Result<T, Signal>;

/// Abort on a failed object-box allocation in a total constructor.
///
/// The promised `Value::string` / `Interp::new_object` family keeps its total signature and
/// aborts here, the way `Box::new` always has; the engine's own paths use the hidden
/// `try_*` variants and turn the refusal into a catchable `InternalError` instead.
fn out_of_memory_abort<T>() -> T {
    std::alloc::handle_alloc_error(std::alloc::Layout::new::<T>())
}

/// The result of one instruction.
enum Step {
    /// Keep executing the current frame.
    Continue,
    /// The current frame returned this value.
    Return(Value),
    /// The frame parked at a suspension point, with the yielded value on its stack.
    ///
    /// Only a generator or an async function can produce this, and only its own frame —
    /// a nested ordinary call cannot contain a `yield`. The frame is not popped: it is
    /// detached and handed to the generator object, which is what lets it resume later
    /// with its locals and operand stack intact.
    Suspend(SuspendKind),
}

/// Why a frame parked, which decides how the resumption is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SuspendKind {
    /// `initial_yield`: the body has not started. The first `next()` resumes *after* it
    /// without passing a value, because there is no `yield` expression to receive one.
    Initial,
    /// `yield expr`: the value is on the stack and the caller gets `{value, done:false}`.
    Yield,
    /// `yield* expr` in a *sync* generator: like `Yield`, but the value is already an
    /// `{value, done}` object from the inner iterator and is handed straight back.
    YieldStar,
    /// `yield* expr` in an *async* generator: the compiled shape extracts `.value` first, so
    /// what was yielded is the plain value and still has to be awaited and wrapped —
    /// `AsyncGeneratorYield` does `Await(value)` before handing it out. Sharing `YieldStar`
    /// made it pass a bare value through as if it were an iterator result, so
    /// `async function* g(){ yield* [1] }` answered `{value: {value: 1, done: false}}`.
    AsyncYieldStar,
    /// `await expr`: the value is a promise the async machinery has to settle first.
    Await,
}

/// Everything one JavaScript realm owns.
///
/// A realm is the set of objects a script can reach without naming them: the global
/// object, the prototype chain roots, and the global binding cells.
pub struct Realm {
    /// The global object.
    pub global: Gc<JsObject>,
    /// `Object.prototype`.
    pub object_proto: Gc<JsObject>,
    /// `Function.prototype`, which is itself callable.
    pub function_proto: Gc<JsObject>,
    /// `Array.prototype`.
    pub array_proto: Gc<JsObject>,
    /// The **intrinsic** `%Object.prototype.toString%`.
    ///
    /// Not a lookup on `Object.prototype`: `Array.prototype.toString` names the intrinsic
    /// directly, so `delete Object.prototype.toString` does not change its fallback
    /// (`Array/prototype/toString/non-callable-join-string-tag` deletes it and then calls
    /// `Array.prototype.toString` on a dozen receivers).
    pub object_proto_to_string: Option<Gc<JsObject>>,
    /// The `%Array%` constructor, so `ArraySpeciesCreate` can recognise "the default".
    pub array_constructor: Option<Gc<JsObject>>,
    /// The `%Promise%` constructor, for the same reason in `NewPromiseCapability`.
    pub promise_constructor: Option<Gc<JsObject>>,
    /// Reference cells for globals declared by the script.
    ///
    /// A declared global is read with `get_var` (by name) but written with
    /// `put_var_ref` (through the cell), so the cell is what makes a function
    /// declaration and its uses agree on one binding.
    pub globals: BTreeMap<String, Gc<Cell>>,
    /// Names of the globals that came from a *declaration*, which are
    /// non-configurable properties of the global object.
    pub declared: Vec<String>,
    /// Names among the lexical globals that are `const`.
    ///
    /// `const`-ness cannot be read back off the bytecode in every case: a closure that
    /// refers to a global `const` gets a `GlobalRef` entry whose flags the forwarding
    /// path does not carry, so a store through it would look like a plain `let`. The
    /// realm records it once, at declaration, and answers for every reader.
    pub lexical_consts: BTreeSet<String>,
    /// The error constructors by class name, so a runtime error can throw a real
    /// `TypeError` instance rather than a look-alike object.
    pub errors: BTreeMap<&'static str, Gc<JsObject>>,
    /// `String.prototype`, used by `ToString` on primitives and by the boxing path.
    pub string_proto: Option<Gc<JsObject>>,
    /// `Number.prototype`.
    pub number_proto: Option<Gc<JsObject>>,
    /// `Boolean.prototype`.
    pub boolean_proto: Option<Gc<JsObject>>,
    /// `BigInt.prototype`.
    pub bigint_proto: Option<Gc<JsObject>>,
    /// `Error.prototype`, the prototype of every error instance.
    pub error_proto: Gc<JsObject>,
    /// `Date.prototype`, so the constructor can build an instance in the
    /// function-call form (`Date()` returns a string) without going through `new`.
    pub date_proto: Gc<JsObject>,
    /// `%ThrowTypeError%`, the single frozen thrower behind every restricted property.
    ///
    /// §10.2.4 makes it *one* object per realm, and the identity is observable: test262's
    /// whole `ThrowTypeError/` directory finds it through
    /// `Object.getOwnPropertyDescriptor(function(){"use strict"; return arguments;}(),
    /// "callee").get` and then asserts on its `length`, `name`, prototype and frozenness.
    /// Creating a fresh one per property would make
    /// `getOwnPropertyDescriptor(Function.prototype, "caller").get ===
    /// getOwnPropertyDescriptor(Function.prototype, "arguments").get` false.
    pub throw_type_error: Option<Gc<JsObject>>,
    /// `%GeneratorPrototype%`, the prototype of every generator object.
    pub generator_proto: Gc<JsObject>,
    /// `Promise.prototype`, the prototype of every promise.
    pub promise_proto: Option<Gc<JsObject>>,
    /// `%AsyncGeneratorPrototype%`, the prototype of every `async function*` result.
    pub async_generator_proto: Option<Gc<JsObject>>,
    /// `%AsyncIteratorPrototype%`, the prototype of `%AsyncGeneratorPrototype%`.
    ///
    /// It carries exactly two methods — `@@asyncIterator` and `@@asyncDispose` — and is the
    /// object test262 reaches through
    /// `Object.getPrototypeOf(Object.getPrototypeOf(generator.prototype))`.
    pub async_iterator_proto: Option<Gc<JsObject>>,
    /// `Symbol.prototype`.
    pub symbol_proto: Option<Gc<JsObject>>,
    /// The symbols behind the engine's own hidden slots: `_value`, `_class`,
    /// `_date_value`.
    ///
    /// These are *symbol* keys on purpose. A `"_value"` property is visible to
    /// `Object.getOwnPropertyNames`, so `new Number(1)` reported an own property the
    /// language does not have and `new Error()` listed `_class` beside `message` and
    /// `stack` — and a caller that copies every own property (which
    /// `Object.create(null, props)` effectively does) tried to write an internal name and
    /// threw. A symbol key is invisible to `getOwnPropertyNames`, `Object.keys`, `for…in`
    /// and `JSON.stringify`, while remaining an ordinary traced property.
    ///
    /// `RefCell` because interning is memoisation rather than observable state: filling the
    /// cache through a shared borrow is a detail, not a mutation of the realm. That is what
    /// lets [`Interp::internal_set`] work from `&self`, which `make_error` needs — an error
    /// built while reporting a failure must not require an exclusive borrow.
    pub internal_slots: std::cell::RefCell<BTreeMap<&'static str, Value>>,

    /// The `Symbol.for` registry: `key -> symbol`.
    ///
    /// Scoped to the realm, which is what makes `Symbol.for("k")` answer the same
    /// symbol every time within one script while a fresh realm starts empty.
    pub symbol_registry: BTreeMap<String, Value>,
    /// `RegExp.prototype`, filled in by the `RegExp` builtin.
    pub regexp_proto: Option<Gc<JsObject>>,
    /// The `RegExp` constructor.
    pub regexp_ctor: Option<Gc<JsObject>>,
    /// `SuppressedError.prototype`, which `using` builds its aggregates from.
    ///
    /// The prototype rather than the constructor on purpose: a script that replaces
    /// `SuppressedError.prototype.constructor` must not be able to divert the engine's own
    /// error wrapping, which the `using` test suite checks explicitly.
    pub suppressed_error_proto: Option<Gc<JsObject>>,
    /// The `DisposableStack` prototype, for `move`'s intrinsic construction.
    pub disposable_stack_proto: Option<Gc<JsObject>>,
    /// `Map.prototype`.
    pub map_proto: Option<Gc<JsObject>>,
    /// `Set.prototype`.
    pub set_proto: Option<Gc<JsObject>>,
    /// Every live `FinalizationRegistry`, held weakly.
    ///
    /// The cleanup callback has to run from a *safe point* — a place where script is not
    /// already executing and no engine borrow is held — and the collector cannot enumerate
    /// heap objects by type. Registering each registry here gives the drain a list to walk.
    ///
    /// The handles are weak on purpose: a registry the script dropped must be collectable,
    /// and it must not be resurrected merely because the drain knew about it. Entries whose
    /// target has expired are swept out as the drain walks, so the vector does not grow
    /// without bound in a program that creates many short-lived registries.
    pub finalization_registries: Vec<WeakGc<JsObject>>,
    /// `ArrayBuffer.prototype`.
    pub array_buffer_proto: Option<Gc<JsObject>>,
    /// Whether `Intl` is installed, i.e. the `--experimental` flag was passed to a build that
    /// has the `intl` feature.
    ///
    /// Two switches rather than one, deliberately: the feature decides whether the code and
    /// its ~92 KB of tables are *linked*, and this decides whether a given realm *exposes*
    /// them. The C reference makes the same split (`CONFIG_TEMPORAL_INTL=y` plus a runtime
    /// flag), and the reason is that a build with the tables is still expected to behave like
    /// a build without them until the script asks for them — `typeof Intl` is the observable.
    pub intl_enabled: bool,
    /// Whether `Temporal` is installed, i.e. the `--experimental` flag was passed to a
    /// build that has the `temporal` feature.
    ///
    /// A field of its own rather than a second reading of `intl_enabled`, because the two
    /// features are independent (`quickjs-pure`'s `Cargo.toml` declares them separately):
    /// `cargo build --features temporal` has a `Temporal` and no `Intl`, and
    /// `typeof Temporal` has to answer `object` there while `typeof Intl` stays
    /// `undefined`. Collapsing the two would make `built-ins/Temporal`'s 4,626 cases
    /// unmeasurable in a build that did not also link the ~2.6 MB of CLDR tables they do
    /// not need.
    ///
    /// Both are still gated on the same `--experimental` flag, which is what the
    /// reference does (`qjs -e 'typeof Temporal'` is `undefined`).
    pub temporal_enabled: bool,
    /// `%Locale.prototype%`, so `Intl.Locale`'s `[[Construct]]` has a default prototype
    /// without looking itself up through the global object.
    pub locale_proto: Option<Gc<JsObject>>,
    /// `%Intl.NumberFormat.prototype%`. Needed so `format` can be a bound function over an
    /// instance whose prototype is checked by `instanceof`.
    pub number_format_proto: Option<Gc<JsObject>>,
    /// `%Intl.DateTimeFormat.prototype%`.
    pub date_time_format_proto: Option<Gc<JsObject>>,
    /// `%Intl.Collator.prototype%`.
    pub collator_proto: Option<Gc<JsObject>>,
    /// `%Intl.PluralRules.prototype%`.
    pub plural_rules_proto: Option<Gc<JsObject>>,
    /// `%Intl.ListFormat.prototype%`.
    pub list_format_proto: Option<Gc<JsObject>>,
    /// `%Intl.RelativeTimeFormat.prototype%`.
    pub relative_time_format_proto: Option<Gc<JsObject>>,
    /// `%Intl.Segmenter.prototype%`.
    pub segmenter_proto: Option<Gc<JsObject>>,
    /// `%SegmentsPrototype%`, the prototype every `segment()` result shares.
    ///
    /// Kept per realm rather than rebuilt per call because `instance/prototype.js` compares
    /// two `segment()` results' prototypes by identity.
    pub segments_proto: Option<Gc<JsObject>>,
    /// `%SegmentIteratorPrototype%`, the prototype of every `%Segments%` iterator.
    pub segment_iterator_proto: Option<Gc<JsObject>>,
    /// `%Intl.DisplayNames.prototype%`.
    pub display_names_proto: Option<Gc<JsObject>>,
    /// `%Intl.DurationFormat.prototype%`.
    pub duration_format_proto: Option<Gc<JsObject>>,
    /// `%Intl%.[[FallbackSymbol]]`, the key `Intl.NumberFormat.call(obj)` uses to hang the
    /// real instance off a receiver that is already an `%Intl.NumberFormat.prototype%`
    /// instance (§15.3.1's `ChainNumberFormat`).
    ///
    /// One symbol per realm, created on first use. It is an **ordinary** symbol, not a hidden
    /// one: `intl-legacy-constructed-symbol.js` finds it with `Object.getOwnPropertySymbols`
    /// and reads its `description`, so it has to be visible to the script. Its description
    /// `"IntlLegacyConstructedSymbol"` is asserted by all three `intl-legacy-*` tests.
    pub intl_fallback_symbol: Option<Value>,
    /// `%TypedArray%.prototype`, the prototype every view type inherits from.
    pub typed_array_proto: Option<Gc<JsObject>>,
    /// One prototype per view type, in [`builtins::typedarray::ELEMENT_TYPES`] order.
    ///
    /// A typed array answers `map`/`filter`/`slice` with a *new view of the same type*, and
    /// the result has to carry the per-type prototype — otherwise `r.constructor.name` is
    /// `"Object"` and `r instanceof Int32Array` is false.
    pub typed_array_protos: Vec<Gc<JsObject>>,
    /// `DataView.prototype`.
    pub data_view_proto: Option<Gc<JsObject>>,
    /// The `AsyncDisposableStack` prototype.
    pub async_disposable_stack_proto: Option<Gc<JsObject>>,
    /// `CreateAsyncFromSyncIterator`, as a script function.
    ///
    /// `GetIterator(obj, async)` has to wrap the synchronous iterator it falls back to, and
    /// the wrapper's state machine is written in JavaScript (see
    /// [`crate::builtins::async_from_sync`]). Holding the factory here is what lets the Rust
    /// side call it without a global name a script could shadow.
    pub async_from_sync: Option<Value>,
    /// `Iterator.prototype`.
    pub iterator_proto: Option<Gc<JsObject>>,
    /// The `Iterator` constructor itself.
    ///
    /// `Iterator.prototype.constructor` is an accessor whose getter has to answer this
    /// object, and the getter is a bare `fn` pointer that cannot capture it — so the only
    /// place it can live is the realm.
    pub iterator_ctor: Option<Gc<JsObject>>,
    /// `%IteratorHelperPrototype%`, the prototype every lazy helper object gets.
    ///
    /// It sits between the helper and `Iterator.prototype`, which is how a helper is both
    /// an `Iterator` and recognisable as a helper (`Object.prototype.toString` says
    /// `[object Iterator Helper]`).
    pub iterator_helper_proto: Option<Gc<JsObject>>,
    /// `%WrapForValidIteratorPrototype%`, the prototype `Iterator.from` gives an iterable
    /// that was not already an `Iterator`.
    ///
    /// Distinct from the helper prototype on purpose: it forwards `next` and `return`
    /// untouched and does *not* override `@@toStringTag`, so
    /// `Object.prototype.toString.call(Iterator.from(xs))` says `[object Iterator]`.
    pub iterator_wrap_proto: Option<Gc<JsObject>>,
    /// `%GeneratorFunction.prototype%` — what a generator function inherits from.
    pub generator_function_proto: Option<Gc<JsObject>>,
    /// `%AsyncFunction.prototype%`.
    pub async_function_proto: Option<Gc<JsObject>>,
    /// `%AsyncGeneratorFunction.prototype%`.
    pub async_generator_function_proto: Option<Gc<JsObject>>,
    /// One `%…IteratorPrototype%` per kind, keyed by its `@@toStringTag`.
    ///
    /// Cached because the *identity* is observable: `Object.getPrototypeOf([].values())`
    /// has to equal `Object.getPrototypeOf([][Symbol.iterator]())`, and building a fresh
    /// prototype per iterator made every array iterator's prototype distinct.
    pub iterator_protos: std::collections::BTreeMap<String, Gc<JsObject>>,
    /// `Symbol.iterator`, `Symbol.toPrimitive` and the other well-known symbols.
    ///
    /// Held as plain `Value`s rather than looked up on `Symbol` each time: the runtime
    /// asks for them on every `for…of` and every `ToPrimitive`, and a realm field is
    /// both faster and impossible to break from a script.
    well_known_symbols: WellKnownSymbols,
    /// The classes the host registered, and the prototype each one hands its instances.
    pub host_classes: HostClasses,
    /// `[[TemplateMap]]` — §13.2.8.1 `GetTemplateObject`'s registry, keyed by call site.
    ///
    /// The spec keys it by *parse node*, which the runtime does not have; a compiled code
    /// object plus the index of the `push_const` that names the template is the same
    /// thing, because that pair is exactly one source location. It also gives the answer
    /// the tests demand for `eval`: each `eval` call compiles a fresh code object, so two
    /// calls of `eval("tag`${a}`")` see different objects while two iterations of a loop
    /// *inside* one eval see the same one (`cache-eval-inner-function`).
    template_map: std::collections::HashMap<u32, js_gc::WeakGc<JsObject>>,
}

/// The host's class registry: the `JS_NewClass` / `JS_SetClassProto` half of the class API.
///
/// One per realm, because a class id is only meaningful within the runtime that handed it
/// out — the reference keeps one array per `JSRuntime` for the same reason, so a `Date` and
/// a host class cannot collide.
pub struct HostClasses {
    /// The next id to hand out. Starts at 1: zero is `JS_INVALID_CLASS_ID`, and
    /// `JS_GetOpaque(val, 0)` has to match nothing.
    next_id: u32,
    /// What each registered class does.
    defs: std::collections::BTreeMap<ClassId, std::rc::Rc<ClassDef>>,
    /// The prototype `JS_NewObjectClass` uses for each class, when the host installed one.
    ///
    /// A strong reference, so the prototype a host installed outlives every script
    /// reference to it — which is what `JS_SetClassProto` promises.
    protos: std::collections::BTreeMap<ClassId, Gc<JsObject>>,
}

impl HostClasses {
    fn new() -> HostClasses {
        HostClasses {
            next_id: 1,
            defs: std::collections::BTreeMap::new(),
            protos: std::collections::BTreeMap::new(),
        }
    }

    /// Allocate an id and register `def` under it (`JS_NewClassID` + `JS_NewClass`).
    pub fn register(&mut self, def: ClassDef) -> ClassId {
        let id = ClassId::from_raw(self.next_id);
        self.next_id += 1;
        self.defs.insert(id, std::rc::Rc::new(def));
        id
    }

    /// Register `def` under an id the caller already has (`JS_NewClass`).
    ///
    /// The C API splits "get an id" from "register a class" because a module may be
    /// initialised lazily; registering twice under one id replaces the definition, and an
    /// object created under the old one keeps the old behaviour, since it carries its own
    /// reference.
    pub fn define(&mut self, id: ClassId, def: ClassDef) -> bool {
        if !id.is_valid() {
            return false;
        }
        // Keep the counter past any id handed out explicitly, so a later `register` cannot
        // reuse one.
        self.next_id = self.next_id.max(id.get() + 1);
        self.defs.insert(id, std::rc::Rc::new(def));
        true
    }

    /// What `id` was registered with.
    pub fn def(&self, id: ClassId) -> Option<std::rc::Rc<ClassDef>> {
        self.defs.get(&id).cloned()
    }

    /// Install the prototype instances of `id` inherit (`JS_SetClassProto`).
    pub fn set_proto(&mut self, id: ClassId, proto: Gc<JsObject>) {
        self.protos.insert(id, proto);
    }

    /// The prototype installed for `id`, if the host installed one.
    pub fn proto(&self, id: ClassId) -> Option<Gc<JsObject>> {
        self.protos.get(&id).cloned()
    }

    /// How many classes the host registered.
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    /// Whether no class has been registered.
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

impl Default for HostClasses {
    fn default() -> HostClasses {
        HostClasses::new()
    }
}

/// One binding of the frame that called `eval`, so the eval'd code can read and
/// write it by name.
struct EvalBinding {
    /// The name it was declared with.
    name: String,
    /// Which entry of [`Interp::frames`] owns it. An `eval` sees the whole chain of
    /// calling frames, not only the innermost one: `function f(){ eval("a") }` inside
    /// a function that declares `a` must find that `a`.
    frame: usize,
    /// Which table of that frame it lives in.
    slot: EvalSlot,
    /// The slot index within that table.
    index: usize,
    /// [`js_compile::bytecode::EvalVisible::read_only`] for a [`EvalSlot::Captured`] binding.
    ///
    /// A local reached through its own frame still has the declaration in hand, so its
    /// read-only answer is looked up there. A forwarded one has only the closure entry,
    /// which knows `is_const` but not whether the name was a named function expression's,
    /// so the compiler carries the distinction along.
    read_only: u8,
}

/// Which table of a frame an [`EvalBinding`] indexes.
#[derive(Clone, Copy)]
enum EvalSlot {
    Arg,
    Local,
    /// The calling function's own closure table (`frame.bytecode.env.cells`).
    ///
    /// A binding declared in an *enclosing* function has to outlive that function's
    /// frame, so the compiler forwards it into the closure of the function containing
    /// the `eval` — exactly as a written reference would be. `index` then addresses
    /// that closure table, not a variable table of any frame.
    Captured,
}

/// Where a call's arguments live when its frame is pushed.
///
/// Most calls have them in an owned `Vec` built by the caller. The bytecode fast path
/// leaves them at the top of the shared value stack instead: removing the callee and
/// receiver shifts them down, and the new frame adopts them in place — no allocation,
/// no copy, and no second pass over the arguments.
enum FrameArgs {
    Owned(Vec<Value>),
    /// `count` arguments and how many dead slots sit immediately below them in the
    /// shared stack. A fast call leaves the callee and receiver slots behind (holding
    /// `undefined`) instead of shifting the arguments down; `discard_below` tells
    /// `pop_frame` how far to truncate when the frame returns.
    Stack {
        count: usize,
        discard_below: u8,
    },
}

/// One activation record.
struct Frame {
    /// The bytecode being run and the cells this closure captured.
    ///
    /// One reference roots both: the function object's `Callable::Bytecode` points at
    /// the same allocation, so a frame needs no separate root for either half.
    bytecode: Gc<BytecodeFunction>,
    /// The `this` binding.
    this: Value,
    /// Where this frame's argument slots start in [`Interp::values`].
    ///
    /// Args, locals and the operand stack are three consecutive slices of one shared
    /// value stack; the frame stores only their offsets. A call therefore allocates no
    /// buffers and drops none: pushing a frame appends its slots, popping one truncates
    /// them away.
    values_base: usize,
    /// Where this frame's operand stack starts in [`Interp::values`].
    ///
    /// Kept rather than derived from `values_base + code.args.len() + code.vars.len()`
    /// because it is read on every push and pop.
    operand_base: usize,
    /// How many values the caller actually passed, which is what `arguments.length`
    /// reports and what `...rest` slices from.
    passed_count: usize,
    /// The passed values, **only when the caller supplied more than the declared
    /// parameters**.
    ///
    /// The shared stack holds exactly `arg_count` argument slots, because that is all the
    /// body can address. A call that passed more — `arguments[2]` still has to see them —
    /// keeps its own copy here; `None` means the frame's argument slots are the whole
    /// list, and [`Self::passed`] borrows those. This is rare enough that the copy does
    /// not show up on the hot paths, and boxing keeps the field 8 bytes instead of 24:
    /// `Frame` is 160 bytes and `frames.push` copies it on every call. `Box<[Value]>`
    /// would be a fat pointer (16 bytes), so it has to be `Box<Vec<_>>` — hence the
    /// silenced lint.
    #[allow(clippy::box_collection)]
    passed_overflow: Option<Box<Vec<Value>>>,
    /// Reference cells for this frame's own captured bindings.
    cells: Vec<Gc<Cell>>,
    /// Variables a direct `eval` has declared in this call; see [`LocalVars`].
    local_vars: Option<Gc<LocalVars>>,

    /// Index of the next instruction, not a byte offset.
    ///
    /// Kept as a `usize` even though a jump target is stored as `u32` (see `Insn::a`):
    /// converting these two fields to `u32` was measured *slower* than the 8 bytes it
    /// saved, because every dispatch pays an `as` cast.
    pc: usize,
    /// Byte offset of the instruction being executed, which is what a stack trace
    /// reports. `pc` has already moved past it by the time an instruction runs.
    ///
    /// Kept `usize` for the same reason as `pc`.
    at: usize,
    /// The callee, so a native builtin can tell which constructor it is.
    callee: Value,
    /// `new.target`: the constructor under `new`, `undefined` for a plain call.
    new_target: Value,
    /// What this frame costs against [`Interp::stack_limit`], in bytes.
    ///
    /// Cached rather than recomputed because it is charged on every call and a call is the
    /// hottest thing in the interpreter.
    cost: usize,
    /// [`Interp::stack_used`] before this frame was pushed.
    ///
    /// Stored per frame so that *popping* needs no bookkeeping at all: the total is always
    /// `top.stack_base + top.cost`, so a `pop`, a `truncate` or an unwinding loop cannot
    /// leave the counter wrong. There are eight places that drop frames; one subtraction
    /// forgotten in any of them would leak budget until the depth limit moved.
    stack_base: usize,
    /// How many dead slots (`undefined`) sit directly below this frame's arguments in
    /// the shared stack. A fast call replaces the callee and receiver in place instead
    /// of removing them and shifting the arguments, so the frame has to remember how
    /// far below its `values_base` the caller's stack resumes. Lives in the tail
    /// padding, so it costs no frame bytes.
    discard_below: u8,
    /// Whether this frame's body ended in a `tail_call`.
    ///
    /// The reference's `tail_call` is not a frame-reusing tail call: it calls the callee
    /// with its own frame just like `call` does and only skips storing the result
    /// (`goto done` in `quickjs.c`). So a runaway tail recursion still hits
    /// `InternalError: stack overflow` there, and the flag reproduces that: the frame is
    /// pushed as usual, and this marker makes its return value the *caller's* return
    /// value without running the instructions after the call.
    tail: bool,
}

impl Frame {
    /// Read a local slot, taking the frame as `self`.
    ///
    /// This lives on `Frame` rather than only on `Interp` so that an instruction that reads
    /// **two** slots (`LtLocArgJump` reads the counter and the bound) pays for
    /// `frames.last()` once instead of twice. That lookup is a length load, an `imul` by
    /// `size_of::<Frame>()` and a panic branch; halving it in one fused arm measured 7.5%
    /// on `dispatch:empty-loop`, which is the arm that makes up that whole loop.
    #[inline]
    fn read_loc(&self, values: &[Value], slot: usize) -> Value {
        let cell = self.bytecode.code.loc_cell.get(slot).copied().unwrap_or(-1);
        if cell == -1 {
            let index = self.operand_base - self.bytecode.code.code.vars.len() + slot;
            return values.get(index).cloned().unwrap_or(Value::Undefined);
        }
        match self.cells.get(cell as usize) {
            Some(cell) => cell.get(),
            None => Value::Undefined,
        }
    }

    /// [`Self::read_loc`] for an argument slot.
    #[inline]
    fn read_arg(&self, values: &[Value], slot: usize) -> Value {
        let cell = self.bytecode.code.arg_cell.get(slot).copied().unwrap_or(-1);
        if cell == -1 {
            return values
                .get(self.values_base + slot)
                .cloned()
                .unwrap_or(Value::Undefined);
        }
        match self.cells.get(cell as usize) {
            Some(cell) => cell.get(),
            None => Value::Undefined,
        }
    }

    /// A local slot by reference, for the fused arms.
    ///
    /// **Only valid for a slot the fusion pass proved is not captured**: the pass leaves
    /// any group that touches a captured slot unfused (see [`crate::insn::fuse`]), so the
    /// slot holds its value directly and is one array read with no reference-count bump.
    /// The capture-table check that [`Self::read_loc`] has to make — a bounds check, a
    /// load and a sentinel compare — is 5 of the 52 instructions a record cost, and it
    /// cannot change its answer for a slot the compiler did not put in a cell.
    ///
    /// `None` here therefore means only "slot out of range" (a corrupt stream), which is
    /// what the `debug_assert!` is about: a fused arm must never see a captured slot, and
    /// the debug suites are where that contract is checked.
    #[inline]
    fn plain_loc<'a>(&self, values: &'a [Value], slot: usize) -> Option<&'a Value> {
        debug_assert!(
            matches!(self.bytecode.code.loc_cell.get(slot), Some(&-1)),
            "fused arm read a captured or out-of-range local slot {slot}"
        );
        values.get(self.operand_base - self.bytecode.code.code.vars.len() + slot)
    }

    /// [`Self::plain_loc`] by mutable reference, for the fused read-modify-write arms.
    #[inline]
    fn plain_loc_mut<'a>(&self, values: &'a mut [Value], slot: usize) -> Option<&'a mut Value> {
        debug_assert!(
            matches!(self.bytecode.code.loc_cell.get(slot), Some(&-1)),
            "fused arm wrote a captured or out-of-range local slot {slot}"
        );
        values.get_mut(self.operand_base - self.bytecode.code.code.vars.len() + slot)
    }

    /// [`Self::plain_loc`] for an argument slot.
    #[inline]
    fn plain_arg<'a>(&self, values: &'a [Value], slot: usize) -> Option<&'a Value> {
        debug_assert!(
            matches!(self.bytecode.code.arg_cell.get(slot), Some(&-1)),
            "fused arm read a captured or out-of-range argument slot {slot}"
        );
        values.get(self.values_base + slot)
    }

    /// `left < right` for two values that are already numbers, `None` for anything else.
    ///
    /// `None` is the fused arms' **stop** signal, not an answer: the slow path owns
    /// everything that is not a number, in its real order. The four number shapes are
    /// answered here instead of through `ToNumber` — an out-of-line call the loop header
    /// made twice per iteration (8% of `dispatch:empty-loop`'s cycles) — and `i32` → `f64`
    /// is lossless, so comparing the `Int`s directly is the same answer. The mixed cases
    /// are the common one in practice: a bound read from `scriptArgs`, `JSON.parse` or a
    /// division is a `Float` while the counter is an `Int`.
    #[inline]
    fn numbers_lt(left: &Value, right: &Value) -> Option<bool> {
        Some(match (left, right) {
            (Value::Int(left), Value::Int(right)) => left < right,
            (Value::Int(left), Value::Float(right)) => f64::from(*left) < *right,
            (Value::Float(left), Value::Int(right)) => *left < f64::from(*right),
            (Value::Float(left), Value::Float(right)) => left < right,
            _ => return None,
        })
    }

    /// The values the caller actually passed, which is what `arguments` exposes.
    ///
    /// Borrowed from the shared value stack in the common case; see
    /// [`Self::passed_overflow`]. The copy is fallible because the count comes from the
    /// call's argument count: `arguments`/`...rest` on a call with a huge argument list
    /// would otherwise allocate the whole vector with `Vec::with_capacity`.
    fn try_passed(
        &self,
        values: &[Value],
    ) -> Result<Vec<Value>, std::collections::TryReserveError> {
        let mut out = Vec::new();
        match &self.passed_overflow {
            Some(overflow) => {
                out.try_reserve_exact(overflow.len())?;
                out.extend(overflow.iter().cloned());
            }
            None => {
                let passed = values
                    .get(self.values_base..self.values_base + self.passed_count)
                    .unwrap_or(&[]);
                out.try_reserve_exact(passed.len())?;
                out.extend(passed.iter().cloned());
            }
        }
        Ok(out)
    }

    /// The decoded instructions of the function this frame runs.
    ///
    /// A method rather than `frame.bytecode.code.insns` at the call site so that the borrow is
    /// obviously of the frame — the dispatch loop holds one across a `get`.
    fn insns(&self) -> &[crate::insn::Insn] {
        &self.bytecode.code.insns
    }
}

impl js_gc::Trace for Frame {
    fn trace(&self, tracer: &mut js_gc::Tracer) {
        self.bytecode.trace(tracer);
        self.this.trace(tracer);
        for value in self.passed_overflow.iter().flat_map(|values| values.iter()) {
            value.trace(tracer);
        }
        for cell in &self.cells {
            cell.trace(tracer);
        }
        if let Some(local_vars) = &self.local_vars {
            tracer.visit(local_vars);
        }
        self.callee.trace(tracer);
        self.new_target.trace(tracer);
    }
}

/// A frame parked in a generator: its args, locals and operand stack copied out of the
/// shared value stack, since only the frames on the active call chain live there.
struct DetachedFrame {
    /// The frame itself, with [`Frame::values_base`] and [`Frame::operand_base`] stale
    /// until it is attached again.
    frame: Frame,
    /// Args, then locals, then the operand stack, all consecutive as they were in
    /// [`Interp::values`].
    slots: Vec<Value>,
}

impl DetachedFrame {
    /// Remove `frame`'s slots from the end of the shared stack and keep them here.
    ///
    /// The frame must be the top of `values` (it has just been popped from `frames`).
    fn detach(frame: Frame, values: &mut Vec<Value>) -> Self {
        let slots = values.split_off(frame.values_base);
        DetachedFrame { frame, slots }
    }

    /// Put the frame's slots back at the top of the shared stack and reconnect the offsets.
    ///
    /// The frame must not already be live; `values` is the caller's stack, so the generator
    /// frame's operand stack starts above whatever the resumer left there. The growth is
    /// fallible because the parked frame's slot count can come from script-sized argument
    /// and local counts.
    fn attach(self, values: &mut Vec<Value>) -> Result<Frame, std::collections::TryReserveError> {
        let mut frame = self.frame;
        let args = frame.bytecode.code.code.args.len();
        let vars = frame.bytecode.code.code.vars.len();
        frame.values_base = values.len();
        frame.operand_base = frame.values_base + args + vars;
        values.try_reserve(self.slots.len())?;
        values.extend(self.slots);
        Ok(frame)
    }
}

impl js_gc::Trace for DetachedFrame {
    fn trace(&self, tracer: &mut js_gc::Tracer) {
        self.frame.trace(tracer);
        for value in &self.slots {
            value.trace(tracer);
        }
    }
}

/// The magic number `next()` resumes a `yield` with. `0` is falsy, which is the value the
/// emitted `if_false` treats as "keep going".
/// How many finished calls' extra-argument buffers are kept for reuse.
const RECYCLE_SLOTS: usize = 8;

/// The largest buffer worth keeping. See [`Interp::free_values`].
const RECYCLE_MAX_CAPACITY: usize = 4096;

const RESUME_NEXT: i32 = 0;
/// The magic number `return()` resumes a `yield` with; any non-zero value makes the
/// generator fall into its `return_async`.
const RESUME_RETURN: i32 = 1;
/// The magic number `throw()` resumes a `yield*` with. Unlike `return`, a throw cannot be
/// folded into the same branch: the compiled delegation has to tell `2` apart to know it
/// must forward the exception into the inner iterator rather than finish.
const RESUME_THROW: i32 = 2;

/// One microtask.
///
/// The queue holds *data* rather than closures because its contents are GC values: a
/// closure would be invisible to the collector, and a pending reaction is exactly the
/// kind of thing that must keep its handlers and its promise alive.
#[non_exhaustive]
pub enum Job {
    /// A `then` reaction about to run.
    Reaction {
        /// The `onFulfilled`/`onRejected` to call, or `None` for the pass-through case.
        handler: Option<Value>,
        /// The value or reason to call it with.
        argument: Value,
        /// Whether the source promise rejected, which decides the pass-through kind.
        rejected: bool,
        /// The promise the answer settles.
        promise: Gc<JsObject>,
    },
    /// Adopt a thenable: call its `then` with the adopting promise's resolve/reject.
    Thenable {
        /// The `then` that was found on the value.
        then: Value,
        /// The thenable itself, which becomes `then`'s `this`.
        value: Value,
        /// The promise being resolved.
        promise: Gc<JsObject>,
    },
    /// A pending `import(specifier)`.
    Import {
        /// The specifier, already converted to a string.
        specifier: String,
        /// The module that asked, which the specifier resolves against.
        referrer: String,
        /// The promise `import()` handed back.
        promise: Gc<JsObject>,
        /// Which phase `import`/`import.defer`/`import.source` asked for.
        phase: js_parse::ast::ImportPhase,
        /// The `with { … }` attributes, which decide the module's *kind* (JSON, text,
        /// bytes) and are part of its cache key.
        attributes: Vec<(String, String)>,
    },
    /// An async generator resuming after the value it awaited settled.
    GeneratorResume {
        /// The async generator to continue.
        generator: Gc<JsObject>,
        /// The promise the pending method returned.
        promise: Gc<JsObject>,
        /// Whether this delivers the value or raises the reason.
        kind: ResumeKind,
        /// The settled value, or the rejection reason.
        value: Value,
    },
    /// An async function resuming after the value it awaited settled.
    Resume {
        /// The body, parked in a coroutine.
        coroutine: Gc<JsObject>,
        /// The promise the async function handed its caller.
        promise: Gc<JsObject>,
        /// Whether this resumption delivers a value or raises one.
        kind: ResumeKind,
        /// The settled value, or the rejection reason.
        value: Value,
    },
}

/// One macro-task: work the event loop owes the script but has not run yet.
///
/// The microtask queue ([`Job`]) is different: those run before the host regains control.
/// A timer is the opposite — it is explicitly "later", and only an event loop can honour
/// that. Keeping it here rather than in the host is what lets `run_one_turn` be pure
/// logic: the engine decides *what* is due, the host decides *how to wait*.
///
/// The callback is a [`Value`], so the [`Gc`] inside it keeps the function alive by
/// reference counting even though nothing else references it — the same rule the `HostFn`
/// documentation states from the other side (a host closure must not hold a `Gc`, so the
/// `Gc` lives here instead).
#[non_exhaustive]
pub enum Task {
    /// A `setTimeout` that is due at `due_at`.
    ///
    /// There is no `setInterval` variant because the reference has no `os.setInterval` at
    /// all: `quickjs-libc.c` defines only `setTimeout` and `clearTimeout`, and
    /// `typeof os.setInterval` is `"undefined"` under `qjs --std`. A repeat field here
    /// would give this engine a timer the reference cannot produce, with nothing to
    /// compare it against.
    Timer {
        /// The id `setTimeout` returned, for `clearTimeout`.
        id: i32,
        /// What to call when it fires.
        callback: Value,
        /// When it becomes runnable, as a monotonic instant.
        due_at: std::time::Instant,
    },
}

/// A descriptor the host has to poll, and which directions have a handler.
///
/// The engine cannot poll for itself: `quickjs-pure` has no dependencies and no platform
/// knowledge, and `poll(2)` is neither. So the loop hands this list to the host, the host
/// blocks on it, and the host reports back through [`Interp::fire_fd`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FdInterest {
    /// The descriptor to watch.
    pub fd: i32,
    /// Whether `os.setReadHandler` registered a callback.
    pub read: bool,
    /// Whether `os.setWriteHandler` registered a callback.
    pub write: bool,
}

/// The callbacks registered for one descriptor, per direction.
#[derive(Default)]
pub(crate) struct FdHandlers {
    /// `os.setReadHandler`'s callback.
    pub read: Option<Value>,
    /// `os.setWriteHandler`'s callback.
    pub write: Option<Value>,
}

/// The file name `eval` reports, which the reference does not inherit from the caller.
///
/// Kept distinct from [`EVAL_SCRIPT_FILE`] because the two are named separately in the
/// reference and the names show up in stack traces.
/// The description of the private symbol a class brand is made from.
///
/// The reference builds it from `JS_ATOM_brand`, so it would print as `Symbol(brand)` — in a
/// place no script can reach, since no expression can name a private symbol.
const BRAND_DESCRIPTION: &str = "brand";

/// One validated property lookup.
///
/// Covers both own-property hits and prototype hits. The second kind was deliberately left
/// uncached at first ("a prototype hit depends on more than the object and the name"), and
/// that is true — but it is checkable. What it costs is `array:push`: `a.push` lives on
/// `Array.prototype`, so `get_field2 push` walked the chain and string-compared ~40 property
/// names on every iteration (measured: 100 ns per call over an empty loop).
///
/// **One entry holds both kinds**, and that is what makes it work for both shapes of code:
///
/// * [`Self::own`] — "this table has `key` at `index` as a plain data property". That
///   sentence names the same property on *any* object with the same layout, so it is checked
///   against the table alone, with **no receiver identity**. Literal-heavy code creates a
///   fresh receiver per iteration, and an entry keyed on the receiver's address never hits
///   there — which is why `{a:i, b:i, c:i}; r.a` walked the chain every time.
/// * [`Self::inherited`] — "`key` came from the prototype chain of *this* receiver", which
///   cannot be shared, so it carries the identity and table length of every link it walked.
///
/// Both live in one entry because they are one *site*: `o.x` where one `o` owns `x` and
/// another inherits it must not evict either answer. Giving each kind its own slot does
/// exactly that, and probing two slots per read cost `array:push` 5%.
pub struct FieldCache {
    /// The name, so two different properties of one site do not collide.
    key: PropertyKey,
    /// The property was found in the receiver's own table, at this index.
    own: Option<u32>,
    /// The property was found above the receiver, through this chain.
    inherited: Option<InheritedProperty>,
}

/// The prototype-hit half of a [`FieldCache`]: which link answered, where in its table the
/// property sits, and what the chain looked like when the answer was recorded.
struct InheritedProperty {
    /// Index of the property in the answering link's table.
    index: u32,
    /// Which level of [`Self::chain`] held it: 1 is the receiver's prototype, 2 the one above
    /// that, and so on. (Level 0 — the receiver itself — is [`FieldCache::own`], which needs
    /// none of this.)
    level: u8,
    /// The receiver and every prototype down to (and including) the level that answered,
    /// each with the length of its property table at the time.
    ///
    /// That length is the whole guard for the links that did *not* answer: adding any
    /// property moves it, and a same-length rewrite is caught by `cached_data_property`
    /// re-checking the key and refusing an accessor at the level that did. Storing the
    /// *whole* chain — not just the object that answered — is what catches a property
    /// appearing on an *intermediate* prototype and shadowing the one that was cached.
    ///
    /// Fixed size because a chain longer than this (a deep `extends` hierarchy) simply does
    /// not get cached: a miss costs a walk, which is what the uncached code did anyway.
    chain: [Option<(js_gc::WeakGc<JsObject>, u32)>; MAX_CACHED_CHAIN],
}

/// How many links of a prototype chain a [`FieldCache`] remembers.
///
/// Three covers the shape that matters — receiver → `Array.prototype` → `Object.prototype`
/// — with one to spare. Raising it costs 16 bytes per cache slot (4096 slots), so it stays
/// at three.
const MAX_CACHED_CHAIN: usize = 3;

/// A remembered global-variable lookup.
///
/// A `var` global is an ordinary property of the global object, so reading one walks the
/// prototype chain — and `fib`'s recursive call is `get_var fib`, which made that walk 20%
/// of `call:recursion` (`lookup_key` 19% under it). The binding cannot move: the name is
/// fixed by the bytecode, and the slot in the object's table only changes if the global
/// object is mutated, which the index-and-name check below catches.
pub struct GlobalCache {
    /// The global object the lookup was resolved on, weakly.
    object: js_gc::WeakGc<JsObject>,
    /// Index of the data property in the global object's table.
    index: usize,
}

/// How many global lookups are remembered. Direct-mapped, like [`FieldCache`].
const GLOBAL_CACHE_SLOTS: usize = 1024;

/// How many property lookups are remembered.
///
/// Direct-mapped, so a collision costs a miss and nothing else. 4096 entries is 4096 × (a
/// weak handle, a property key and a `usize`) ≈ 200 KB, which buys a hit rate high enough
/// that `property:monomorphic` is dominated by the loop around the lookup rather than by the
/// lookup itself. Making it bigger stops helping: the working set of a real program's
/// property sites is bounded by its code size.
///
/// **An entry describes a `(name, site)` pair, not an object**: the own half is shared by
/// every receiver with the same layout, so the table's width is the number of property sites
/// a program has executed, not the number of objects. See [`Interp::read_field_cached`].
const FIELD_CACHE_SLOTS: usize = 4096;

/// The odd multiplier the property-cache slot hashes use.
///
/// Any good odd constant spreads the low bits of a name's hash across the table; this is the
/// one already in the tree (`0x9e3779b97f4a7c15`, the golden-ratio odd number) so a reader
/// meets one constant rather than two.
const GOLDEN_RATIO: usize = 0x9e37_79b9_7f4a_7c15;

/// How much the heap may grow past the last `out of memory` before saying it again.
///
/// The point is that the *handler* has to be able to run: `catch (e) { print(e.message) }`
/// allocates a few hundred bytes, and re-throwing on the very next instruction made the
/// error unobservable from script — a `catch` that cannot catch is worse than no limit,
/// because it looks like it works. The reference gets this for free: it fails inside
/// `js_malloc`, and its printing path happens not to allocate.
///
/// 64 KiB is chosen to be far below any limit worth setting (so a script that keeps
/// allocating is stopped within a rounding error of the limit) and far above what a
/// handler needs.
const OOM_HYSTERESIS: usize = 64 * 1024;

/// The stack budget when the host sets none: the reference's `JS_DEFAULT_STACK_SIZE`.
pub const DEFAULT_STACK_SIZE: usize = 1024 * 1024;

/// An address inside the current host stack frame.
///
/// Taking the address of a local is safe and forces it into memory, so the value follows
/// the host stack pointer closely enough to measure native recursion. The comparison uses
/// the absolute distance, which works whether the stack grows up or down.
fn host_stack_pointer() -> usize {
    let probe = 0u8;
    std::ptr::addr_of!(probe) as usize
}

/// How many instructions run between polls of [`Interp::interrupt`].
///
/// The reference's `JS_INTERRUPT_COUNTER_INIT`, so a handler that counts polls sees the same
/// order of magnitude on both implementations — which is what lets a C driver compare its
/// output byte for byte (see `scripts/m15-capi.sh --embed`).
pub const INTERRUPT_POLL_INTERVAL: u32 = 10_000;

/// The frame-count ceiling that backs up [`DEFAULT_STACK_SIZE`].
///
/// Chosen so that the byte budget is what actually decides for every ordinary
/// `--stack-size` (a frame costs a few hundred bytes, so 1 MB buys a few thousand frames and
/// 32 MB buys tens of thousands), while a deliberately huge budget still cannot allocate
/// millions of frames.
pub const MAX_FRAMES: usize = 200_000;

const EVAL_FILE: &str = "<input>";

/// The file name `std.evalScript` reports.
const EVAL_SCRIPT_FILE: &str = "<evalScript>";

/// A delay in milliseconds as a `Duration`, clamped to something `Instant` accepts.
///
/// Negative and `NaN` both mean "as soon as possible": the reference runs the delay through
/// `JS_ToInt64`, so `setTimeout(f, NaN)` fires immediately rather than being rejected.
fn clamp_delay(delay_ms: f64) -> std::time::Duration {
    // `is_nan()` spelled out rather than `!(x > 0.0)`: the latter is a negated comparison
    // on a float, which reads as a typo even when it is deliberate. Both NaN and a
    // non-positive delay mean "due now".
    if delay_ms.is_nan() || delay_ms <= 0.0 {
        return std::time::Duration::ZERO;
    }
    std::time::Duration::from_secs_f64(delay_ms / 1000.0)
}

impl js_gc::Trace for Task {
    fn trace(&self, tracer: &mut js_gc::Tracer) {
        let Task::Timer { callback, .. } = self;
        callback.trace(tracer);
    }
}

/// What one turn of the event loop did, so the caller cannot spin by accident.
///
/// A bare `bool` invites the mistake of looping on it without sleeping, which burns a
/// core until the timer is due. Naming the three cases makes the wait explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Something ran. Call again immediately — there may be more ready work.
    Ran,
    /// Nothing is runnable, but descriptors are registered: the host must poll
    /// [`Interp::pending_fds`] for at most this long, then report readiness with
    /// [`Interp::fire_fd`].
    ///
    /// A separate variant from [`Turn::Wait`] on purpose. Sleeping instead of polling is
    /// the failure this project treats as worst — a handler that silently never fires —
    /// so the two cannot be confused by accident.
    Poll(std::time::Duration),
    /// Nothing is runnable yet, but something is pending. Block at most this long, then
    /// call again.
    Wait(std::time::Duration),
    /// Nothing is pending at all: the loop is done.
    Done,
}

impl js_gc::Trace for Job {
    fn trace(&self, tracer: &mut js_gc::Tracer) {
        match self {
            Job::Reaction {
                handler,
                argument,
                promise,
                ..
            } => {
                if let Some(handler) = handler {
                    handler.trace(tracer);
                }
                argument.trace(tracer);
                tracer.visit(promise);
            }
            Job::Thenable {
                then,
                value,
                promise,
            } => {
                then.trace(tracer);
                value.trace(tracer);
                tracer.visit(promise);
            }
            Job::Resume {
                coroutine,
                promise,
                value,
                ..
            } => {
                tracer.visit(coroutine);
                tracer.visit(promise);
                value.trace(tracer);
            }
            Job::Import { promise, .. } => tracer.visit(promise),
            Job::GeneratorResume {
                generator,
                promise,
                value,
                ..
            } => {
                tracer.visit(generator);
                tracer.visit(promise);
                value.trace(tracer);
            }
        }
    }
}

/// Which of `%GeneratorPrototype%`'s three methods resumed a generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResumeKind {
    /// The generator was just created and is being run to its first suspension.
    Start,
    /// `next(v)`.
    Next,
    /// `return(v)`.
    Return,
    /// `throw(e)`.
    Throw,
}

/// A generator object's saved execution.
///
/// The reference keeps this as a `JSAsyncFunctionState` hanging off the object; the shape
/// here is the same, with a whole [`Frame`] standing in for its `JSStackFrame` plus the
/// separately allocated buffers.
pub struct GeneratorState {
    /// The detached frame, or `None` once the generator has finished or while it runs.
    frame: Option<DetachedFrame>,
    /// How far it got.
    phase: GeneratorPhase,
    /// Whether the last suspension was an `await` rather than a `yield`.
    ///
    /// The two resume with *different stack shapes*: a `yield` is re-entered with the
    /// value and a magic number, because the emitted code branches on which method
    /// resumed it, while an `await` simply continues with its value. Getting this wrong
    /// leaves an extra value on the operand stack that the next instruction then
    /// consumes — a wrong answer rather than a crash.
    parked_on_await: bool,
    /// Whether the last suspension was a `yield*` rather than a plain `yield`.
    ///
    /// It decides what a `throw()` from the caller means. At a plain `yield` the exception
    /// is raised *at* the yield, so the body's own `try`/`catch` sees it. At a `yield*` it
    /// has to be forwarded into the inner iterator's `throw` method instead — which is the
    /// `rethrow` branch the compiled delegation emits — because that is the whole point of
    /// delegating. Tracking it as part of the phase, the way the reference splits
    /// `SUSPENDED_YIELD` from `SUSPENDED_YIELD_STAR`, is what makes the two cases
    /// distinguishable; without it `try { yield* xs } catch (e)` swallowed the caller's
    /// exception and never reached `xs.throw`.
    parked_on_yield_star: bool,
    /// Pending `next`/`return`/`throw` calls, oldest first.
    ///
    /// An async generator is a queue, not a re-entrant function: `it.next(); it.next(v)`
    /// called back to back must answer in that order, with the second call's value
    /// arriving at the *second* `yield`. Running each call straight into the body — which
    /// is what this engine did before — delivered the last queued value to whichever
    /// suspension happened to be live, so `var a = yield 1; var b = yield a` saw
    /// `a === b ===` the final argument.
    ///
    /// The front entry is the one being served; it stays there (with `async_busy` set)
    /// until its promise settles, because an `await` inside the body is a suspension of
    /// the *driver*, not the end of the request.
    requests: std::collections::VecDeque<AsyncRequest>,
    /// Whether the front request is in flight.
    async_busy: bool,
    /// Whether this came from an `async function*`.
    ///
    /// A sync generator and an async one share `ObjectKind::Generator`, so without this
    /// flag `%AsyncGeneratorPrototype%.next` happily ran a sync generator's body:
    /// `AsyncGeneratorValidate` has to tell them apart
    /// (`AsyncGeneratorPrototype/next/this-val-not-async-generator.js`).
    pub is_async: bool,
}

/// How one async-generator request ended.
enum AsyncOutcome {
    /// The method answered this `{value, done}`.
    Value(Value),
    /// The body threw.
    Error(Value),
}

/// One queued `next`/`return`/`throw` on an async generator: the reference's
/// `JSAsyncGeneratorRequest`.
pub struct AsyncRequest {
    /// Which method was called.
    kind: ResumeKind,
    /// Its argument.
    value: Value,
    /// The promise the method answered.
    promise: Gc<JsObject>,
}

/// Which of §27.5.3.3's states a generator is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GeneratorPhase {
    /// Created, `initial_yield` reached, body not entered.
    SuspendedStart,
    /// Parked at a `yield`.
    SuspendedYield,
    /// Between a resume and its suspension, which a re-entrant `next()` must refuse.
    Executing,
    /// Finished; the frame is gone.
    Completed,
}

impl js_gc::Trace for GeneratorState {
    fn trace(&self, tracer: &mut js_gc::Tracer) {
        if let Some(frame) = &self.frame {
            frame.trace(tracer);
        }
        for request in &self.requests {
            request.value.trace(tracer);
            tracer.visit(&request.promise);
        }
    }
}

/// The realm's well-known symbols, indexed by the order [`builtins::symbol`] creates
/// them in.
///
/// Each is a field rather than a map entry because the runtime reads them on hot paths
/// (`for…of`, `ToPrimitive`) and because a missing one would be a bug, not a lookup
/// failure — reaching a default here means the builtin did not install, and every
/// accessor panics rather than silently answering `undefined`.
///
/// [`builtins::symbol`]: crate::builtins::symbol
#[derive(Default)]
pub struct WellKnownSymbols {
    /// The symbol values, positionally. Empty until `Symbol` installs.
    symbols: Vec<Value>,
}

/// Which well-known symbol a caller wants.
///
/// A typed accessor beats passing a name around: a typo is a compile error rather than
/// an `undefined` key that quietly matches nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WellKnown {
    /// `Symbol.toPrimitive`.
    ToPrimitive,
    /// `Symbol.iterator`.
    Iterator,
    /// `Symbol.match`.
    Match,
    /// `Symbol.matchAll`.
    MatchAll,
    /// `Symbol.replace`.
    Replace,
    /// `Symbol.search`.
    Search,
    /// `Symbol.split`.
    Split,
    /// `Symbol.toStringTag`.
    ToStringTag,
    /// `Symbol.isConcatSpreadable`.
    IsConcatSpreadable,
    /// `Symbol.hasInstance`.
    HasInstance,
    /// `Symbol.species`.
    Species,
    /// `Symbol.unscopables`.
    Unscopables,
    /// `Symbol.asyncIterator`.
    AsyncIterator,
    /// `Symbol.dispose` — the well-known name of a disposable resource's disposer.
    Disposable,
    /// `Symbol.asyncDispose` — the awaited form.
    AsyncDisposable,
}

impl WellKnown {
    /// The index `Symbol`'s installer creates this symbol at.
    fn index(self) -> usize {
        match self {
            WellKnown::ToPrimitive => 0,
            WellKnown::Iterator => 1,
            WellKnown::Match => 2,
            WellKnown::MatchAll => 3,
            WellKnown::Replace => 4,
            WellKnown::Search => 5,
            WellKnown::Split => 6,
            WellKnown::ToStringTag => 7,
            WellKnown::IsConcatSpreadable => 8,
            WellKnown::HasInstance => 9,
            WellKnown::Species => 10,
            WellKnown::Unscopables => 11,
            WellKnown::AsyncIterator => 12,
            WellKnown::Disposable => 13,
            WellKnown::AsyncDisposable => 14,
        }
    }
}

impl Realm {
    /// Record the well-known symbols, in the order `Symbol`'s installer made them.
    pub fn set_well_known_symbols(&mut self, symbols: Vec<Value>) {
        self.well_known_symbols.symbols = symbols;
    }

    /// A well-known symbol.
    pub fn well_known(&self, which: WellKnown) -> Value {
        self.well_known_symbols
            .symbols
            .get(which.index())
            .cloned()
            .unwrap_or(Value::Undefined)
    }

    /// The well-known symbol as a property key.
    pub fn well_known_key(&self, which: WellKnown) -> PropertyKey {
        match self.well_known(which) {
            Value::Symbol(symbol) => PropertyKey::Symbol(symbol),
            // Unreachable once `Symbol` has installed; an empty string key matches
            // nothing, which degrades to "the object has no such method".
            _ => PropertyKey::from(String::new()),
        }
    }
}

/// The interpreter: a realm plus a frame stack.
pub struct Interp<'a> {
    /// The heap everything is allocated on.
    pub heap: &'a Heap,
    /// The realm.
    pub realm: Realm,
    /// Active frames, outermost first.
    frames: Vec<Frame>,
    /// The value stack shared by all active frames.
    ///
    /// A frame's args, locals and operand stack are consecutive slices of this one
    /// buffer, described by [`Frame::values_base`] and [`Frame::operand_base`]. Values
    /// above the top frame's operand base are that frame's operand stack.
    values: Vec<Value>,
    /// Extra-argument buffers from finished calls, reused when the next call also passes
    /// more arguments than its body declares.
    ///
    /// Before M17 a call allocated four `Vec`s — argument slots, the `arguments` copy,
    /// locals and the operand stack — and freed all four on return. Now those slots live
    /// on [`Self::values`] and are truncated on return; only a call with *extra* arguments
    /// still needs a buffer of its own.
    ///
    /// Bounded in both directions: a few buffers, and none larger than
    /// [`RECYCLE_MAX_CAPACITY`] — a one-off call with ten thousand arguments should not
    /// pin that memory for the rest of the run.
    free_values: Vec<Vec<Value>>,
    /// A strict-mode `eval`'s own variable scope, while its script runs.
    ///
    /// Strict eval gets a *fresh* variable environment, so a `var` inside it does not
    /// become a global. Name lookups still fall through to the realm, which is why
    /// `eval("a")` sees a global `a` and `eval("a = 3")` writes it.
    /// A **stack**, innermost last, because evals nest: the inner eval of
    /// `eval("var a; eval('a')")` must still see the outer one's `a`, and each strict eval
    /// gets a fresh environment of its own layered over the previous.
    ///
    /// Each entry is an [`EvalScope`] — a name→cell table — rather than a name→value map,
    /// because a closure the eval creates has to reach these bindings and a value map has
    /// no identity to share. With a value map, `eval("var g = 5; (() => g)")` built a
    /// closure that could not see `g` at all (`[null, null]` instead of node's `[5, null]`,
    /// which is what `test/staging`'s exhaustive eval cases report as five separate
    /// failures). `EvalScope::parent` carries the chain the closure needs, so one handle
    /// taken at closure-creation time reaches every scope the eval saw.
    eval_scope: Vec<Gc<EvalScope>>,
    /// How deep the interpreter currently is inside an `eval`, so a `var` it declares can
    /// be created configurable — the distinction `(1, eval)("var g")` exists to exploit.
    eval_depth: usize,
    /// The intrinsic `%eval%` function of this realm, when the global still holds it.
    ///
    /// A syntactic `eval(...)` call is direct only when the *runtime* callee is this
    /// exact intrinsic, not merely when the source has the shape of a direct call. A
    /// bound wrapper around it has that shape but is an ordinary call to the wrapper,
    /// and so is indirect (`staging/sm/global/eval-native-callback-is-indirect`).
    eval_function: Option<Gc<JsObject>>,
    /// How many bound-function calls are currently dispatching to the intrinsic `%eval%`.
    ///
    /// `run_eval_script` sees the syntactic call site in the source, so this counter is
    /// what distinguishes a direct `eval(...)` from the wrapper's `call_value(target,
    /// ...)`: the wrapper invokes the native eval through an ordinary call, which must
    /// not inherit the caller's environment.
    eval_indirect_calls: usize,
    /// Whether the program currently being compiled is an `eval` body rather than a
    /// global script. See [`Compiler::eval_body`].
    compiling_eval_body: bool,
    /// The calling frame's own bindings, which the running `eval` can read and write.
    ///
    /// Held separately from [`Interp::eval_scope`] because these already exist: reads
    /// come from the frame, and a write is applied back to the frame (or to the cell
    /// the frame captured) when the eval finishes. That is what makes
    /// `f("a = 3")` visible to the caller as `a === 3`.
    eval_bindings: Vec<EvalBinding>,
    /// The calling frame's `arguments`, while an `eval` runs.
    ///
    /// Kept apart from [`Interp::eval_scope`] because a sloppy eval has no scope of its
    /// own yet still has to see the caller's `arguments`.
    eval_arguments: Option<Value>,
    /// The `with` objects live at the moment the running `eval` started, innermost first.
    ///
    /// `None` outside an eval, which is what keeps a finished block's object from
    /// shadowing ordinary bytecode reads.
    eval_with: Option<Vec<Gc<JsObject>>>,
    /// The `with` objects a direct `eval` inherits from enclosing eval frames.
    ///
    /// An eval body is a script frame, not a function boundary: `eval('eval("x")')`
    /// inside `with (o)` must still see `o`, even though the inner call's immediate
    /// caller is the outer eval script and that frame has no `with` local of its own.
    /// This is only the part inherited through such transparent frames; its position is
    /// inside the caller's variable environment, so it outranks the caller's locals.
    eval_active_with: Option<Vec<Gc<JsObject>>>,
    /// The subset of [`Interp::eval_active_with`] inherited from an enclosing eval, as
    /// opposed to `with` objects active in the immediate caller frame.
    ///
    /// Kept separately so the immediate caller's `with` stays ahead of its own `var`
    /// declarations while inherited ones only move ahead of transparent eval frames.
    eval_inherited_with: Option<Vec<Gc<JsObject>>>,
    /// The bindings the running direct `eval` makes visible, as name → cell.
    ///
    /// Set for the duration of an eval and then restored, but every closure created
    /// during it keeps a handle (see [`ClosureEnv::eval_scope`]), which is what lets
    /// `eval("f = () => i")` work after the eval has returned.
    active_eval_scope: Option<Gc<EvalScope>>,
    /// The cell an `eval`'s `this` resolves to, while that eval runs.
    ///
    /// §19.2.1 gives the eval'd code the *caller's* `this` binding rather than a copy, so
    /// the compiler emits a name reference for it (`Compiler::this_expression`) — which is
    /// what lets an arrow written inside the eval keep reading the right value after the
    /// eval returns. The binding is a local of the calling function, so the reference has
    /// to find it here rather than on the global object.
    eval_this: Option<Gc<Cell>>,
    /// The frame that called the direct `eval` currently running, if any.
    ///
    /// A sloppy eval declares its `var`s in that frame's variable environment rather than
    /// on the global object, which is what keeps
    /// `function f(){ eval("var x=1") } f(); x` from defining a global `x` — and what
    /// gives each call its own `x`.
    eval_caller: Option<Option<usize>>,
    /// The caller's `new.target`, while an `eval` runs.
    ///
    /// The eval'd code is a script with no constructor of its own, so it inherits the
    /// one the enclosing function was called with. The pair is `(frame index, value)`:
    /// the value belongs to **that one frame** and to nothing it calls. Without the index
    /// every frame reached from inside the eval read the caller's `new.target`, so a
    /// `super()` in a class the eval declared constructed the parent with `undefined` as
    /// the new target — `TypeError: class constructors must be invoked with 'new'` —
    /// instead of with the class being constructed (`staging/sm/class/*` and the
    /// `staging/sm/expressions/destructuring-*` shell, which evals classes into every
    /// expression position).
    eval_new_target: Option<(usize, Value)>,
    /// `new.target` for the frame about to be pushed.
    ///
    /// `construct` parks the constructor here and `push_frame` takes it, which is how the
    /// value reaches the frame without threading a parameter through every call site.
    ///
    /// A **native** has no frame, so `call_value` takes it the same way and moves it to
    /// [`Interp::active_new_target`] for the duration of the call. Without that, a plain
    /// `native()` made from inside a constructor body saw the enclosing `new.target` — the
    /// value was parked for the outer call and never consumed.
    pending_new_target: Option<Value>,
    /// `new.target` of the call currently running, for [`Interp::current_new_target`].
    ///
    /// `undefined` outside a `new` call.
    active_new_target: Value,
    /// Names of the native functions currently executing, outermost first.
    ///
    /// A native has no [`Frame`] — it runs on the Rust stack — but the reference's
    /// trace still names it with `(native)` instead of a position, so the names are
    /// tracked separately and stitched into [`Interp::stack_trace`].
    ///
    /// The third field is how many bytecode frames were live when the native was entered,
    /// which is what places it *among* them rather than before all of them. Native
    /// functions used to be emitted up front on the grounds that they never re-enter
    /// JavaScript; `std.evalScript` does, so that reasoning no longer holds.
    /// The natives currently running, innermost last: the function object and the
    /// depth it was entered at.
    ///
    /// The *name* is deliberately not stored. It used to be, read with
    /// `own_property("name")` plus `to_js_string` on **every** native call, which is a
    /// property lookup and a `String` allocation per `values.push(i)` — 5% of the push
    /// benchmark. A stack trace is built rarely; it can read the name then.
    native_frames: Vec<(Gc<JsObject>, usize)>,
    /// The native function currently executing, for the ones that have to know *which*
    /// function they are — a typed-array constructor reads its element type off itself.
    ///
    /// `current_callee` cannot answer this: a native call pushes no frame of its own, so it
    /// reports whatever the enclosing bytecode frame was called with.
    current_native: Option<Gc<JsObject>>,
    /// Text written by `print` and friends, in order.
    ///
    /// Buffered rather than streamed so a test can inspect it; the CLI flushes it
    /// once at the end, which is also when upstream's line buffering becomes
    /// visible for the cases compared here.
    pub output: String,
    /// Where `print` also writes, as it goes. `output` keeps the full log for
    /// [`crate::Context::output`]; this is the live copy, flushed per line.
    ///
    /// Both exist on purpose. A host that gives a script a sink sees output *when it
    /// happens* — which is what a timer callback's `console.log` has to do, and what the
    /// reference does with `fputs` + `fflush` — while embedders and the 595 assertions in
    /// this repository keep reading the accumulated `String`. Buffering only (no sink)
    /// would show a script's output all at once when it finished.
    pub output_sink: Option<Box<dyn std::io::Write>>,
    /// Where recent property reads found their value.
    ///
    /// An inline cache, in the only form that is safe without hidden classes: a direct-mapped
    /// table remembering *which object* and *which entry of its property table* answered a
    /// given name. The entry is re-validated on every hit (the table is a `Vec`, so an index
    /// can move; the property can become an accessor), which is what makes a stale entry a
    /// miss rather than a wrong answer.
    ///
    /// The object is held weakly: a cache that held it strongly would keep up to
    /// `FIELD_CACHE_SLOTS` objects alive for the life of the interpreter, which is a leak a
    /// program cannot see and cannot work around.
    ///
    /// **Filled eagerly, and that was measured.** A profile of `qjs -e '1+1'` put the
    /// `resize_with` at 11% of samples, which looked like 328 KB of free startup cost; making
    /// it lazy measured *the same* wall clock (1.45 ms vs 1.47 ms, inside noise) and 1% *more*
    /// instructions, because the table is filled on the first property read anyway and the
    /// fast path pays an `Option` per lookup. A share of samples during a 1.4 ms start is a
    /// few tens of microseconds, which is what "11%" meant here
    /// (docs/m12-plan.md, 指纹 D 续 3).
    pub field_cache: Vec<Option<FieldCache>>,
    /// Global lookups, by binding slot. See [`GlobalCache`].
    global_cache: Vec<Option<GlobalCache>>,
    /// The heap total at which `out of memory` was last raised, or 0 when the heap is
    /// under its limit. See [`Interp::check_memory`].
    pub oom_reported_at: usize,
    /// A host hook that may abort execution, polled every [`INTERRUPT_POLL_INTERVAL`]
    /// instructions. `Some` asks for the poll; the closure answers `true` to abort.
    ///
    /// This is where the C API's `JS_SetInterruptHandler` lands. The reference polls the same
    /// way (`js_poll_interrupts`, whose counter starts at 10000) and for the same reason: a
    /// host that wants to stop a runaway script must not have to wait for it to return.
    ///
    /// Two things this cannot do, both of them differences a host can observe:
    ///
    /// * **The abort is catchable.** The reference marks its `InternalError: interrupted`
    ///   uncatchable, so a `catch` cannot swallow it there and can here. Implementing that
    ///   needs a signal that the `catch` machinery does not see, which is a change to
    ///   [`Signal`]'s shape and every handler of it — not worth it while the only caller is
    ///   a host that stops the script itself.
    /// * **The poll is per instruction, not at the sites the reference picks.** The reference
    ///   also polls at calls and at loop back-edges; a counter over the dispatch loop covers
    ///   both, so the difference is when the counter hits zero, not whether it will.
    pub interrupt: Option<Box<dyn FnMut() -> bool>>,
    /// Instructions until the next [`Interp::interrupt`] poll.
    pub interrupt_counter: u32,
    /// A request that the *next* throw be uncatchable: `JS_SetUncatchableException(true)`.
    ///
    /// A separate field from [`Interp::uncatchable`] because the two live for different
    /// spans. This one is the host's standing request; it survives the start of an
    /// evaluation (a host sets it and *then* calls `JS_Eval`), and is consumed by the first
    /// throw, which promotes it to `uncatchable` for the duration of that unwind. One field
    /// for both was the first attempt and it did nothing at all: the outermost `execute`
    /// cleared it before the script it was set for had a chance to throw.
    pub uncatchable_next: bool,
    /// Whether the exception now unwinding may be caught by a `catch`.
    ///
    /// This is what `JS_SetInterruptHandler` needs to match the reference: there, an
    /// interrupted script fails with an `InternalError` that no `try`/`catch` can swallow, so
    /// a host stopping a runaway loop is not fought by the loop.
    ///
    /// Read in exactly one place — the unwind in `execute` — and cleared when the outermost
    /// evaluation starts, so a throw that reaches the host ends the mode. Deliberately not
    /// part of [`Signal::Throw`]: that type is threaded through 115 match arms, and a flag
    /// consulted at that one choke point buys the same behaviour for a fraction of the churn.
    pub uncatchable: bool,
    /// The most stack a JavaScript call chain may use, in bytes of frame state.
    ///
    /// The reference rations the **C stack** here: each call `alloca`s its value slots and
    /// `js_check_stack_overflow` compares the stack pointer against `rt->stack_limit`. This
    /// interpreter does not recurse in Rust — a call pushes a [`Frame`] instead (see the
    /// module comment) — so there is no C stack to run out of, and the C stack is the wrong
    /// thing to measure. What a deep recursion actually costs here is *frame state*, so
    /// that is what the budget counts: `size_of::<Frame>()` plus the frame's own slots.
    ///
    /// The numbers come out close for the same reason a C frame and a heap frame of this
    /// shape cost about the same (both are a few hundred bytes, dominated by the value
    /// slots): `qjs --stack-size 1M` bottoms out at depth 1985 on `function f(){ d++; f() }`
    /// and this engine lands in the same neighbourhood — measured, not fudged, by
    /// `crates/quickjs-cli/tests/limits.rs`.
    pub stack_limit: usize,
    /// Where the host stack pointed while this interpreter was built.
    ///
    /// Ordinary JavaScript calls are frames, not Rust calls, so they never consume this
    /// budget. Generator and async resumption is the exception: `next()`, `yield*`, and
    /// the initial synchronous part of an async call re-enter [`Self::step_generator`]
    /// through native builtins. A chain of those is native recursion, and the frame-cost
    /// budget alone undercounts it. Measuring the host stack keeps the configured limit
    /// tied to what can actually abort the process, the same job the reference gives
    /// `js_check_stack_overflow`.
    native_stack_base: usize,
    /// The most frames that may be live at once, whatever the byte budget says.
    ///
    /// A second bound for a reason the reference does not have: our frames cost less than
    /// its C frames, so a large `--stack-size` would otherwise buy an unbounded number of
    /// them and a `Vec<Frame>` in the hundreds of megabytes. This cap is what keeps
    /// `--stack-size 1G` from being a memory bomb.
    pub max_frames: usize,
    /// The microtask queue, but see `Interp::jobs` — shared with the module machinery.
    ///
    /// Script execution does not return until this has drained, which is what makes
    /// `Promise.resolve().then(f)` run `f` before the next statement of the *host* rather
    /// than never. Reactions append to it while it drains, so the loop is a `while` and
    /// not a `for`.
    pub(crate) jobs: std::collections::VecDeque<Job>,
    /// Macrotasks: the timers an event loop has to wait for. See [`Task`].
    ///
    /// A `Vec` rather than a heap because the queue is short (a script rarely has more than
    /// a handful) and `run_one_turn` has to scan it anyway to find the earliest deadline.
    pub(crate) tasks: Vec<Task>,
    /// Active `backtrace_barrier` depths: how many bytecode frames were live when the
    /// barrier'd evaluation started.
    ///
    /// A trace is truncated to the frames at or inside the innermost barrier, which is what
    /// lets a REPL report an error from the line it just evaluated without also reporting
    /// its own readline loop.
    trace_barriers: Vec<usize>,
    /// `os.signal` handlers, keyed by signal number.
    ///
    /// Kept here for the same reason as `fd_handlers`: the collector walks these values, so
    /// a handler cannot be freed while it is still registered.
    pub(crate) signal_handlers: std::collections::BTreeMap<i32, Value>,
    /// `os.setReadHandler`/`os.setWriteHandler` callbacks, keyed by descriptor.
    ///
    /// Kept here rather than in a closure so the collector walks the callbacks: a handler
    /// that is only reachable from a host closure could be freed while still registered.
    pub(crate) fd_handlers: std::collections::BTreeMap<i32, FdHandlers>,
    /// The next timer id.
    ///
    /// Starts at 1 and wraps back to 1 at `INT32_MAX`, matching `js_os_setTimeout`, because
    /// the id reaches the script as an `Int32` and `clearTimeout(0)` must never match.
    next_timer_id: i32,
    /// Errors thrown by timer callbacks, already rendered.
    ///
    /// Kept apart from `unhandled`: that list is rejected promises, and a timer callback
    /// that throws has no promise behind it. Both are reported by the host at the end of
    /// the loop, but only one is fixed up by a later `.catch`.
    timer_errors: Vec<String>,
    /// The module registry, keyed by canonical name.
    pub modules: std::collections::BTreeMap<String, Gc<crate::module::ModuleRecord>>,
    /// How the host turns a specifier into bytes.
    pub module_loader: Option<Box<dyn crate::module::ModuleLoader>>,
    /// The module the host was asked to run, for `import.meta.main`.
    pub main_module_name: Option<String>,
    /// `[[ModuleAsyncEvaluationCount]]` — the next `[[AsyncEvaluationOrder]]` to hand out.
    ///
    /// Monotonic for the life of the interpreter and never reset: an engine *may* reset it
    /// when nothing is pending (the reset is unobservable), but a counter that only grows
    /// is unobservable for the same reason and cannot get the comparison backwards.
    pub next_module_async_evaluation_order: u64,
    /// The name to register the *entry* module under, when the host supplies one.
    ///
    /// The entry's bytes come from a path on disk; this is the name the module graph should
    /// know it by. They differ for a host that evaluates a file it did not write — a test
    /// runner that prepends a harness, a bundler, a REPL — and getting it wrong is visible:
    /// a module importing *itself* resolves the specifier against the real path, finds no
    /// record under that name, and loads a second copy with its own bindings.
    pub entry_module_name: Option<String>,
    /// Module bodies currently running, innermost last.
    ///
    /// A dynamic `import()` resolves its specifier relative to the module that ran it, and
    /// this is the only place that knows which module that is.
    pub module_stack: Vec<String>,
    /// Rejections that no handler has claimed, with the promise they belong to.
    ///
    /// A `then` registered later prunes its entry, which is why the promise is kept: the
    /// reason alone cannot say whether somebody eventually listened.
    unhandled: Vec<(Gc<JsObject>, Value)>,
}

impl<'a> Interp<'a> {
    /// Build an interpreter over `heap`, with a fresh realm.
    pub fn new(heap: &'a Heap) -> Interp<'a> {
        Self::with_namespaces(heap, false, false)
    }

    /// [`Interp::new`] with the `Intl` / `Temporal` namespaces switched on.
    ///
    /// Separate from `new` because the switch has to be known *before* the intrinsics are
    /// installed: `Intl` is created during realm construction, so a flag set afterwards
    /// would arrive to find the namespace already missing. This is also why it is a
    /// constructor parameter rather than a field a caller assigns — the ordering is the
    /// whole contract, and a parameter cannot be forgotten in the wrong order.
    ///
    /// `intl` is only honoured for a build that compiled the feature in; asking for it in a
    /// build without it installs nothing and leaves `typeof Intl === "undefined"`, which is
    /// the same answer the reference gives with `CONFIG_TEMPORAL_INTL=n`.
    pub fn with_intl(heap: &'a Heap, intl: bool) -> Interp<'a> {
        Self::with_namespaces(heap, intl, intl)
    }

    /// [`Interp::new`] with each namespace switched on **separately**.
    ///
    /// The two features are independent, and so are the reference's two C entry points:
    /// `JS_AddIntrinsicIntl` adds `Intl` and `JS_AddIntrinsicTemporal` adds `Temporal`, and
    /// a host that called one has not asked for the other. `qjs --experimental` passes
    /// `true` to both.
    pub fn with_namespaces(heap: &'a Heap, intl: bool, temporal: bool) -> Interp<'a> {
        let object_proto = JsObject::ordinary(heap, None);
        let function_proto = JsObject::function(
            heap,
            Some(object_proto.clone()),
            Callable::Native {
                func: |_, _, _| Ok(Value::Undefined),
                own_instance: false,
            },
        );
        let array_proto = JsObject::array(heap, Some(object_proto.clone()), 0);
        let global = JsObject::ordinary(heap, Some(object_proto.clone()));
        let mut interp = Interp {
            heap,
            realm: Realm {
                global,
                object_proto,
                function_proto,
                array_proto,
                array_constructor: None,
                promise_constructor: None,
                object_proto_to_string: None,
                globals: BTreeMap::new(),
                declared: Vec::new(),
                lexical_consts: BTreeSet::new(),
                errors: BTreeMap::new(),
                string_proto: None,
                number_proto: None,
                boolean_proto: None,
                bigint_proto: None,
                error_proto: JsObject::ordinary(heap, None),
                date_proto: JsObject::ordinary(heap, None),
                throw_type_error: None,
                generator_proto: JsObject::ordinary(heap, None),
                promise_proto: None,
                async_generator_proto: None,
                async_iterator_proto: None,
                symbol_proto: None,
                symbol_registry: BTreeMap::new(),
                internal_slots: std::cell::RefCell::new(BTreeMap::new()),
                regexp_proto: None,
                regexp_ctor: None,
                suppressed_error_proto: None,
                disposable_stack_proto: None,
                map_proto: None,
                set_proto: None,
                finalization_registries: Vec::new(),
                array_buffer_proto: None,
                intl_enabled: intl && crate::intl_support::has_intl(),
                temporal_enabled: temporal && crate::intl_support::has_temporal(),
                locale_proto: None,
                number_format_proto: None,
                date_time_format_proto: None,
                collator_proto: None,
                plural_rules_proto: None,
                list_format_proto: None,
                relative_time_format_proto: None,
                segmenter_proto: None,
                segments_proto: None,
                segment_iterator_proto: None,
                display_names_proto: None,
                duration_format_proto: None,
                intl_fallback_symbol: None,
                typed_array_proto: None,
                typed_array_protos: Vec::new(),
                data_view_proto: None,
                async_disposable_stack_proto: None,
                async_from_sync: None,
                iterator_proto: None,
                iterator_ctor: None,
                iterator_helper_proto: None,
                iterator_wrap_proto: None,
                generator_function_proto: None,
                async_function_proto: None,
                async_generator_function_proto: None,
                iterator_protos: std::collections::BTreeMap::new(),
                well_known_symbols: WellKnownSymbols::default(),
                host_classes: HostClasses::new(),
                template_map: std::collections::HashMap::new(),
            },
            frames: Vec::new(),
            values: Vec::new(),
            free_values: Vec::new(),
            global_cache: {
                let mut cache = Vec::new();
                cache.resize_with(GLOBAL_CACHE_SLOTS, || None);
                cache
            },
            eval_scope: Vec::new(),
            eval_depth: 0,
            eval_function: None,
            eval_indirect_calls: 0,
            compiling_eval_body: false,
            eval_bindings: Vec::new(),
            eval_arguments: None,
            eval_with: None,
            eval_active_with: None,
            eval_inherited_with: None,
            active_eval_scope: None,
            eval_this: None,
            eval_caller: None,
            pending_new_target: None,
            active_new_target: Value::Undefined,
            eval_new_target: None,
            native_frames: Vec::new(),
            current_native: None,
            output: String::new(),
            output_sink: None,
            field_cache: {
                let mut cache = Vec::new();
                cache.resize_with(FIELD_CACHE_SLOTS, || None);
                cache
            },
            oom_reported_at: 0,
            interrupt: None,
            interrupt_counter: INTERRUPT_POLL_INTERVAL,
            uncatchable_next: false,
            uncatchable: false,
            // `JS_DEFAULT_STACK_SIZE`, which is what `qjs` uses when `--stack-size` is
            // absent.
            stack_limit: DEFAULT_STACK_SIZE,
            native_stack_base: host_stack_pointer(),
            max_frames: MAX_FRAMES,
            jobs: std::collections::VecDeque::new(),
            tasks: Vec::new(),
            trace_barriers: Vec::new(),
            signal_handlers: std::collections::BTreeMap::new(),
            fd_handlers: std::collections::BTreeMap::new(),
            next_timer_id: 1,
            timer_errors: Vec::new(),
            modules: std::collections::BTreeMap::new(),
            module_loader: None,
            main_module_name: None,
            next_module_async_evaluation_order: 0,
            entry_module_name: None,
            module_stack: Vec::new(),
            unhandled: Vec::new(),
        };
        crate::builtins::install(&mut interp);
        // Remember the intrinsic before any user code can replace the global property:
        // a later `eval = other` must not turn a bound wrapper of the original into a
        // direct call, and a replacement `eval` must not make the intrinsic indirect.
        interp.eval_function = interp
            .realm
            .global
            .own_property("eval")
            .and_then(|property| property.value)
            .and_then(|value| value.as_object().cloned());
        interp
    }

    // -- allocation helpers -------------------------------------------------

    /// A new string value.
    /// A `BigInt` value from a computed big integer.
    pub fn bigint(&self, value: crate::bigint::BigInt) -> Value {
        match self.try_bigint(value) {
            Ok(value) => value,
            Err(_) => out_of_memory_abort::<Value>(),
        }
    }

    /// [`Interp::bigint`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_bigint(&self, value: crate::bigint::BigInt) -> Result<Value, js_gc::GcAllocError> {
        Ok(Value::BigInt(Gc::try_new(self.heap, value)?))
    }

    /// A `BigInt` value from an `i128`, which is what `Temporal`'s epoch nanoseconds are.
    ///
    /// A named helper rather than `bigint(BigInt::from_i128(…))` at each site because
    /// `Temporal` produces one on nearly every call — every `Instant` getter, every
    /// `Duration` field — and the two-step form reads like a conversion that might lose.
    pub fn bigint_from_i128(&self, value: i128) -> Value {
        self.bigint(crate::bigint::BigInt::from_i128(value))
    }

    /// [`Interp::bigint_from_i128`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_bigint_from_i128(&self, value: i128) -> Result<Value, js_gc::GcAllocError> {
        self.try_bigint(crate::bigint::BigInt::from_i128(value))
    }

    /// A string value from bytes that are already WTF-8, which is how a string with an
    /// unpaired surrogate reaches a `Value`.
    pub fn string_wtf8(&self, text: crate::value::Wtf8) -> Value {
        match self.try_string_wtf8(text) {
            Ok(value) => value,
            Err(_) => out_of_memory_abort::<Value>(),
        }
    }

    /// [`Interp::string_wtf8`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_string_wtf8(&self, text: crate::value::Wtf8) -> Result<Value, js_gc::GcAllocError> {
        Value::try_string_wtf8(self.heap, text)
    }

    /// A new string value, from text that is valid UTF-8.
    pub fn string(&self, text: impl Into<String>) -> Value {
        match self.try_string(text) {
            Ok(value) => value,
            Err(_) => out_of_memory_abort::<Value>(),
        }
    }

    /// [`Interp::string`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_string(&self, text: impl Into<String>) -> Result<Value, js_gc::GcAllocError> {
        Value::try_string(self.heap, text)
    }

    /// A new ordinary object with the given prototype.
    pub fn new_object(&self, proto: Option<Gc<JsObject>>) -> Gc<JsObject> {
        match self.try_new_object(proto) {
            Ok(object) => object,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_object`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_object(
        &self,
        proto: Option<Gc<JsObject>>,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        JsObject::try_ordinary(self.heap, proto)
    }

    // -- host classes -------------------------------------------------------

    /// Register a class and get its id: `JS_NewClassID` followed by `JS_NewClass`.
    pub fn register_host_class(&mut self, def: ClassDef) -> ClassId {
        self.realm.host_classes.register(def)
    }

    /// Register `def` under an id the host already holds (`JS_NewClass`).
    ///
    /// Answers `false` for [`ClassId::INVALID`], which the C API reports as a failed
    /// `JS_NewClass`.
    pub fn define_host_class(&mut self, id: ClassId, def: ClassDef) -> bool {
        self.realm.host_classes.define(id, def)
    }

    /// Install the prototype instances of `id` inherit (`JS_SetClassProto`).
    pub fn set_host_class_proto(&mut self, id: ClassId, proto: Gc<JsObject>) {
        self.realm.host_classes.set_proto(id, proto);
    }

    /// The prototype installed for `id`, if any.
    pub fn host_class_proto(&self, id: ClassId) -> Option<Gc<JsObject>> {
        self.realm.host_classes.proto(id)
    }

    /// A new instance of `id` (`JS_NewObjectProtoClass`).
    ///
    /// An explicit `proto` wins — that is what makes `class Point extends Base` hand the
    /// subclass's prototype through `new.target.prototype`. With `None` the prototype
    /// installed by [`Interp::set_host_class_proto`] is used, and `Object.prototype` if the
    /// host installed none.
    ///
    /// Answers `None` for an id that was never registered: the C API would return an
    /// exception, and silently making an ordinary object instead would move the failure to
    /// the first `JS_GetOpaque` that no longer matches.
    pub fn new_host_object(
        &mut self,
        proto: Option<Gc<JsObject>>,
        class_id: ClassId,
    ) -> Option<Gc<JsObject>> {
        let class = self.realm.host_classes.def(class_id)?;
        let proto = proto
            .or_else(|| self.realm.host_classes.proto(class_id))
            .or_else(|| Some(self.realm.object_proto.clone()));
        Some(JsObject::host_object(self.heap, proto, class_id, class))
    }

    /// `JS_GetOpaque`: the payload of `value` when it is an instance of `class_id`.
    ///
    /// `None` covers both answers the C API gives as a null pointer — the value is not an
    /// object, it is an object of another class, or the class never got a payload. A host
    /// that has to tell them apart uses [`JsObject::host_class_id`].
    pub fn host_opaque(&self, value: &Value, class_id: ClassId) -> Option<Opaque> {
        let object = value.as_object()?;
        if object.host_class_id()? != class_id {
            return None;
        }
        object.host_opaque()
    }

    /// `JS_SetOpaque`: store `opaque` on `value`, answering whether it worked.
    pub fn set_host_opaque(&self, value: &Value, opaque: Opaque) -> bool {
        match value.as_object() {
            Some(object) => object.set_host_opaque(opaque),
            None => false,
        }
    }

    /// A prototype for a built-in iterator, inheriting from `Iterator.prototype`.
    ///
    /// Every built-in iterator has one — `%ArrayIteratorPrototype%`,
    /// `%StringIteratorPrototype%` and so on — and the whole point of the chain is that
    /// such an iterator *is* an `Iterator`: `[1,2].values().map(f)` resolves `map` by
    /// walking up to `Iterator.prototype`. These used to be plain objects hanging off
    /// `Object.prototype`, so `.map` was `undefined` and `Object.prototype.toString`
    /// said `[object Object]` instead of `[object Array Iterator]`.
    ///
    /// The prototype carries `next`, `[Symbol.iterator]` answering `this`, and the
    /// `@@toStringTag` that names it. `next` is passed in because each iterator kind has
    /// its own.
    pub fn new_iterator_prototype(
        &mut self,
        tag: &str,
        next: crate::object::NativeFn,
    ) -> Gc<JsObject> {
        match self.try_new_iterator_prototype(tag, next) {
            Ok(proto) => proto,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_iterator_prototype`], answering an error when a box cannot be
    /// allocated.
    #[doc(hidden)]
    pub fn try_new_iterator_prototype(
        &mut self,
        tag: &str,
        next: crate::object::NativeFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        if let Some(existing) = self.realm.iterator_protos.get(tag) {
            return Ok(existing.clone());
        }
        let parent = self.realm.iterator_proto.clone();
        let proto = JsObject::try_ordinary(self.heap, parent)?;
        let next = self.try_new_native("next", 0, next)?;
        proto.define(
            "next",
            Property::with_attributes(Value::Object(next), true, false),
        );
        let key = self.realm.well_known_key(WellKnown::Iterator);
        let identity = self.try_new_native("[Symbol.iterator]", 0, self_iterator)?;
        proto.define_key(
            &key,
            Property::with_attributes(Value::Object(identity), true, false),
        );
        let tag_key = self.realm.well_known_key(WellKnown::ToStringTag);
        let tag_value = self.try_string(tag)?;
        // `{ writable: false, enumerable: false, configurable: true }` — `with_attributes`
        // cannot express that pair, and `RegExpStringIteratorPrototype/Symbol.toStringTag`
        // checks it.
        proto.define_key(&tag_key, Property::configurable_only(tag_value));
        self.realm
            .iterator_protos
            .insert(tag.to_string(), proto.clone());
        Ok(proto)
    }

    /// `[[OwnPropertyKeys]]`, with the `ownKeys` trap when there is one.
    ///
    /// A trap's list is used **as returned**: unlike an ordinary object, whose integer
    /// keys the engine sorts, a proxy is specified to hand back exactly what the handler
    /// produced. That is why the two branches are not merged.
    pub fn object_own_property_keys(
        &mut self,
        object: &Gc<JsObject>,
    ) -> JsResult<Vec<PropertyKey>> {
        if let Some(keys) = self.proxy_own_keys(object)? {
            return Ok(keys);
        }
        // §10.4.6.10 `[[OwnPropertyKeys]]`: the list of a namespace's exports is only
        // available once the module is evaluated, so a deferred namespace evaluates here —
        // with no symbol-like exemption, because this operation has no key to exempt.
        if object.module_namespace_marker() {
            self.trigger_deferred_namespace(object)?;
        }
        // Integer-like keys ascending, then the string keys in insertion order, then the
        // symbols — the order every schema that walks an object expects.
        let entries = object.property_entries();
        let mut numeric: Vec<u32> = Vec::new();
        // An integer-indexed exotic object reports its indices as own keys even though they
        // live in the buffer rather than in the property table (§10.4.5.9 step 2: the
        // canonical numeric indices `0..TypedArrayLength-1` come first and in ascending
        // order). The length is asked per call, so a resizable buffer's view reports the
        // indices it has *now* — `OwnPropertyKeys/integer-indexes-resizable-array-buffer-*`.
        if object.typed_array_parts().is_some() {
            for index in 0..object.typed_array_length().unwrap_or(0) {
                // `u32::try_from` cannot fail for a real length, but the length is a
                // `usize` from a `Vec`: a view over 4 GiB of `Int8Array` is representable
                // as an array index and one element beyond is not.
                match u32::try_from(index) {
                    Ok(index) => numeric.push(index),
                    Err(_) => break,
                }
            }
        }
        let mut strings: Vec<PropertyKey> = Vec::new();
        let mut symbols: Vec<PropertyKey> = Vec::new();
        for (key, _) in entries {
            match &key {
                // A class-private name is never reported by any enumeration: that is the
                // whole mechanism behind `#x`. `Object.getOwnPropertySymbols`,
                // `Reflect.ownKeys` and everything built on them (spread, `JSON.stringify`'s
                // symbol skip, `Object.assign`) therefore cannot see it.
                PropertyKey::Symbol(symbol) if symbol.is_private() => {}
                PropertyKey::Symbol(_) => symbols.push(key),
                PropertyKey::String(_) => match key.as_str().and_then(array_index) {
                    Some(index) => numeric.push(index),
                    None => strings.push(key),
                },
            }
        }
        // An array's `length` is an own property from the moment the array exists, so it
        // sits **before** every string key added afterwards — `arr.a = 1; arr.length` lists
        // as `["length", "a"]`, not `["a", "length"]`
        // (`getOwnPropertyNames/order-after-define-property`). It is synthesised rather
        // than stored in the property table, which is why it has to be placed here.
        if object.is_array() && object.proxy_state().is_none() {
            // Unconditionally: `Object.defineProperty(arr, "length", …)` files `length` in
            // the property table, at whatever position the *define* happened, but the key
            // lists it as the array's oldest string property because that is what it is.
            if let Some(position) = strings
                .iter()
                .position(|key| key.as_str() == Some("length"))
            {
                strings.remove(position);
            }
            strings.insert(0, PropertyKey::from("length"));
        }
        numeric.sort_unstable();
        numeric.dedup();
        let mut keys: Vec<PropertyKey> = numeric
            .into_iter()
            .map(|index| PropertyKey::from(index.to_string()))
            .collect();
        keys.extend(strings);
        keys.extend(symbols);
        Ok(keys)
    }

    /// The state behind a promise object, or `None` when `object` is not one.
    pub fn promise_state(&self, object: &Gc<JsObject>) -> Option<crate::object::PromiseRef> {
        object.with(|data| match &data.kind {
            ObjectKind::Promise(state) => Some(state.clone()),
            _ => None,
        })
    }

    /// A new pending promise.
    pub fn new_promise(&mut self) -> Gc<JsObject> {
        // `new.target` when there is one, so `new Sub(executor)` answers a `Sub`: this is
        // the one place every promise is built, and a subclass that builds its instances
        // somewhere else would be invisible to `instanceof`.
        let default = self.realm.promise_proto.clone();
        // A throwing `new.target.prototype` getter cannot be reported from here — this is
        // the raw promise constructor and its result is not `JsResult` — so the rejection is
        // swallowed and the intrinsic prototype is used. `new Sub(…)` with a poisonous
        // `prototype` getter therefore still gets a working promise; the alternative is a
        // panic, and the throwing path is covered by `Promise`'s own argument validation.
        let proto = self.ctor_prototype_opt(default).unwrap_or_default();
        Self::make_promise_object(self.heap, proto)
    }

    /// A promise object with an explicit prototype, and nothing else.
    ///
    /// Separate from [`Interp::new_promise`] for the callers that have to *report* an abrupt
    /// `Get(newTarget, "prototype")` — `new Promise(executor)` is specified as
    /// `OrdinaryCreateFromConstructor`, so a throwing `prototype` getter on `new.target` is an
    /// exception rather than a reason to fall back (`Promise/get-prototype-abrupt`).
    pub fn make_promise_object(heap: &js_gc::Heap, proto: Option<Gc<JsObject>>) -> Gc<JsObject> {
        match Interp::try_make_promise_object(heap, proto) {
            Ok(promise) => promise,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::make_promise_object`], answering an error when the box cannot be
    /// allocated.
    #[doc(hidden)]
    pub fn try_make_promise_object(
        heap: &js_gc::Heap,
        proto: Option<Gc<JsObject>>,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let promise = JsObject::try_ordinary(heap, proto)?;
        promise.with_mut(|data| {
            data.kind = ObjectKind::Promise(std::rc::Rc::new(std::cell::RefCell::new(
                crate::object::PromiseState::default(),
            )));
        });
        Ok(promise)
    }

    /// Fulfil `promise`, unless it has already settled.
    ///
    /// Settling is one-shot, and a script can see that: `resolve` called twice, or called
    /// after `reject`, changes nothing.
    pub fn fulfill_promise(&mut self, promise: &Gc<JsObject>, value: Value) {
        let Some(state) = self.promise_state(promise) else {
            return;
        };
        let reactions = {
            let mut state = state.borrow_mut();
            if !matches!(state.status, crate::object::PromiseStatus::Pending) {
                return;
            }
            state.status = crate::object::PromiseStatus::Fulfilled(value.clone());
            std::mem::take(&mut state.reactions)
        };
        self.queue_reactions(reactions, value, false);
    }

    /// Reject `promise`, unless it has already settled.
    pub fn reject_promise(&mut self, promise: &Gc<JsObject>, reason: Value) {
        let Some(state) = self.promise_state(promise) else {
            return;
        };
        let reactions = {
            let mut state = state.borrow_mut();
            if !matches!(state.status, crate::object::PromiseStatus::Pending) {
                return;
            }
            state.status = crate::object::PromiseStatus::Rejected(reason.clone());
            std::mem::take(&mut state.reactions)
        };
        // Remember it only when nothing is listening *now*; a `then` registered later
        // prunes the entry in `perform_then`.
        if reactions.is_empty() {
            self.unhandled.push((promise.clone(), reason.clone()));
        }
        self.queue_reactions(reactions, reason, true);
    }

    /// Queue one job per reaction.
    ///
    /// This is what makes `then` asynchronous even on an already-settled promise:
    /// `p.then(f); g()` calls `g` first.
    fn queue_reactions(
        &mut self,
        reactions: Vec<crate::object::PromiseReaction>,
        argument: Value,
        rejected: bool,
    ) {
        for reaction in reactions {
            let handler = if rejected {
                reaction.on_rejected.clone()
            } else {
                reaction.on_fulfilled.clone()
            };
            self.jobs.push_back(Job::Reaction {
                handler,
                argument: argument.clone(),
                rejected,
                promise: reaction.promise,
            });
        }
    }

    /// `NewPromiseCapability` as the executor receives it: the promise plus its
    /// resolve/reject pair.
    ///
    /// The pair are callable objects rather than Rust closures, because the script gets
    /// them and may stash them for later.
    pub fn new_promise_capability(&mut self) -> (Gc<JsObject>, Value, Value) {
        let promise = self.new_promise();
        // Both handlers are built-ins with an empty name and length 1, in
        // `length`-then-`name` order — `reject-function-property-order` reads the order back
        // off `Object.getOwnPropertyNames`.
        let resolve = self.builtin_function("", 1, Callable::PromiseResolve(promise.clone()));
        let reject = self.builtin_function("", 1, Callable::PromiseReject(promise.clone()));
        (promise, Value::Object(resolve), Value::Object(reject))
    }

    /// §27.2.1.5 `NewPromiseCapability(C)`.
    ///
    /// The combinator and `Promise.resolve`/`reject` statics are all specified against
    /// `this`, not against the intrinsic: `Promise.all.call(Sub, it)` must let `Sub`
    /// decide what capability it hands back. That is the whole mechanism behind subclassing
    /// `Promise`, and it also means a non-constructor `this` is a `TypeError` rather than a
    /// silently ignored argument.
    ///
    /// The intrinsic `%Promise%` takes the direct path, because `new Promise(executor)` with
    /// the engine's own executor is exactly what `new_promise_capability` builds.
    pub fn new_promise_capability_for(
        &mut self,
        constructor: &Value,
    ) -> JsResult<(Value, Value, Value)> {
        let Some(object) = constructor.as_object().cloned() else {
            return Err(self.type_error("promise constructor is not a constructor"));
        };
        if !object.is_constructor() {
            return Err(self.type_error("promise constructor is not a constructor"));
        }
        if self
            .realm
            .promise_constructor
            .as_ref()
            .is_some_and(|intrinsic| intrinsic.ptr_eq(&object))
        {
            let (promise, resolve, reject) = self.new_promise_capability();
            return Ok((Value::Object(promise), resolve, reject));
        }
        let state = self.box_alloc(self.try_new_object(Some(self.realm.object_proto.clone())))?;
        // §27.2.1.5 `NewPromiseCapability`: `CreateBuiltinFunction(executor, 2, "", …)` —
        // the executor takes `(resolve, reject)`, so its `length` is 2. It was 1 here,
        // which only a *custom* constructor can observe, and none of the combinator tests
        // looked until `allKeyed/ctx-ctor-constructed.js` asserted it.
        let executor = self.box_alloc(self.try_builtin_function(
            "",
            2,
            Callable::CapabilityExecutor {
                state: state.clone(),
            },
        ))?;
        let promise = self.construct(
            Value::Object(object.clone()),
            Value::Object(object),
            vec![Value::Object(executor)],
        )?;
        // The pair is read *after* the constructor returns, so a constructor that never
        // called its executor, or called it with non-callables, is the spec's step 11
        // `TypeError` — not something the engine can paper over.
        let Some(resolve) = state.own_property("resolve").and_then(|p| p.value) else {
            return Err(self.type_error("promise executor never ran"));
        };
        let Some(reject) = state.own_property("reject").and_then(|p| p.value) else {
            return Err(self.type_error("promise executor never ran"));
        };
        for handler in [&resolve, &reject] {
            if !matches!(handler, Value::Object(object) if object.is_callable()) {
                return Err(self.type_error("promise capability handler is not callable"));
            }
        }
        Ok((promise, resolve, reject))
    }

    /// §27.2.3.1 `PromiseResolve(C, x)`.
    ///
    /// `C` is a *constructor*, and the whole point is that `Sub.resolve(x)` answers a `Sub`:
    /// an `x` that is already a promise of exactly this constructor is handed back
    /// unchanged, and anything else gets a fresh capability from `C`.
    pub fn promise_resolve_for(&mut self, constructor: &Value, value: Value) -> JsResult<Value> {
        if let Value::Object(object) = &value
            && self.promise_state(object).is_some()
        {
            // `x.constructor === C` means "already the right kind", so no capability is
            // built — which is observable through a `resolve` that counts its calls.
            let x_constructor = self.get_property(object, "constructor")?;
            let same = match (
                x_constructor.as_ref().and_then(Value::as_object),
                constructor.as_object(),
            ) {
                (Some(x_constructor), Some(constructor)) => x_constructor.ptr_eq(constructor),
                _ => false,
            };
            if same {
                return Ok(value);
            }
        }
        let (promise, resolve, _reject) = self.new_promise_capability_for(constructor)?;
        // §27.2.4.6 step 5: `? Call(resolve, undefined, «x»)` — an exception from a
        // *user* resolve function propagates (`resolve/capability-invocation-error`), while
        // the intrinsic one swallows its own self-resolution error.
        self.call_value(resolve, Value::Undefined, vec![value])?;
        Ok(promise)
    }

    /// `std.evalScript(source, { async: true })`: the completion value delivered through a
    /// promise, as `{ value: completion }`.
    ///
    /// The three cases are the reference's, and they differ on purpose:
    ///
    /// * a **syntax** error throws synchronously — `JS_Eval` reports a parse failure as an
    ///   exception before any promise exists;
    /// * a **runtime** error rejects the returned promise;
    /// * success resolves it with `{ value }`, where the value is the script's completion
    ///   value **literally**. It is not awaited: `std.evalScript("Promise.resolve(7)",
    ///   {async: true})` answers `{value: <the promise>}`, and only an explicit top-level
    ///   `await` produces `{value: 7}`. That is the reference's `JS_Eval` with
    ///   `JS_EVAL_FLAG_ASYNC`, which stores the completion value rather than adopting it.
    ///
    /// # What this does not do
    ///
    /// The reference's `JS_EVAL_FLAG_ASYNC` also permits **top-level `await`**: the script
    /// is evaluated in an async context, so `await` outside a function is legal. That needs
    /// the parser and the suspension machinery to accept a suspended top-level script, and
    /// is not implemented — such source is a syntax error here. Everything else about the
    /// flag is reproduced.
    pub fn eval_in_global_async(&mut self, source: &str, barrier: bool) -> JsResult<Value> {
        // The barrier goes up before compiling: a *parse* failure is reported with a trace
        // too, and the reference truncates that one at the same place as a runtime failure.
        if barrier {
            let depth = self.frames.len();
            self.trace_barriers.push(depth);
        }
        // Compiled before the promise exists, so a parse failure propagates as a throw
        // instead of being folded into a rejection.
        let compiled = match self.compile_global_script(source, EVAL_SCRIPT_FILE, true) {
            Ok(compiled) => compiled,
            Err(error) => {
                if barrier {
                    self.trace_barriers.pop();
                }
                return Err(error);
            }
        };
        // An async body answers its own promise, and that promise is what the reference
        // hands back — the same object, not a wrapper around it. Its resolution value is
        // the `{value}` object the compiled epilogue built.
        if compiled.kind.is_async() {
            let strict = compiled.strict;
            let promise = self.run_eval_script(compiled, strict)?;
            if barrier {
                self.trace_barriers.pop();
            }
            return Ok(promise);
        }
        let (promise, resolve, reject) = self.new_promise_capability();
        let strict = compiled.strict;
        match self.run_eval_script(compiled, strict) {
            Ok(value) => {
                // `{ value }` is a plain object, so resolving with it adopts nothing even
                // when the completion value is itself a promise.
                let wrapped =
                    self.box_alloc(self.try_new_object(Some(self.realm.object_proto.clone())))?;
                self.set_property(&wrapped, "value", value)?;
                self.call_value(resolve, Value::Undefined, vec![Value::Object(wrapped)])?;
            }
            Err(Signal::Throw(error)) => {
                self.call_value(reject, Value::Undefined, vec![error])?;
            }
            Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
        }
        if barrier {
            self.trace_barriers.pop();
        }
        Ok(Value::Object(promise))
    }

    /// A promise that resolves after `delay_ms`, which is `os.sleepAsync`.
    ///
    /// Built on [`Interp::schedule_timer`] rather than a second queue, so the resolution is
    /// ordered against `os.setTimeout` by the same event loop. The resolver is stored in the
    /// timer table, where the collector already scans it.
    pub fn sleep_async(&mut self, delay_ms: f64) -> JsResult<Value> {
        let (promise, resolve, _reject) = self.new_promise_capability();
        let resolve = self.box_alloc(self.try_new_host_function(
            "resolve",
            1,
            Box::new(
                move |interp: &mut Interp<'_>, _this: Value, args: &[Value]| {
                    let value = args.first().cloned().unwrap_or(Value::Undefined);
                    interp.call_value(resolve.clone(), Value::Undefined, vec![value])
                },
            ),
        ))?;
        // The timer keeps the resolver alive: it is a property of the timer entry, and the
        // timer table is part of what the collector walks.
        self.schedule_timer(Value::Object(resolve), delay_ms);
        Ok(Value::Object(promise))
    }

    /// `PromiseResolve(value)`: the value itself when it is already a promise, otherwise a
    /// new promise resolved with it.
    pub fn promise_resolve_value(&mut self, value: Value) -> JsResult<Value> {
        if let Value::Object(object) = &value
            && self.promise_state(object).is_some()
        {
            return Ok(value);
        }
        let promise = self.new_promise();
        self.resolve_promise_with(&promise, value)?;
        Ok(Value::Object(promise))
    }

    /// §27.2.4.7 `PromiseResolve(%Promise%, value)`.
    ///
    /// The difference from [`Interp::promise_resolve_value`] is step 1.a: when `value` is
    /// already a promise, its **`constructor` is read**, and only if that is the intrinsic
    /// `%Promise%` is `value` returned unchanged. A getter placed on `constructor` is
    /// therefore observable — which is exactly what
    /// `AsyncGeneratorPrototype/return/return-*-broken-promise*.js` use to check that the
    /// `AsyncGeneratorAwaitReturn` path goes through `PromiseResolve` rather than a private
    /// shortcut.
    pub fn promise_resolve_intrinsic(&mut self, value: Value) -> JsResult<Value> {
        if let Value::Object(object) = &value
            && self.promise_state(object).is_some()
        {
            let constructor = self.get_property(object, "constructor")?;
            let same = match (&constructor, &self.realm.promise_constructor) {
                (Some(Value::Object(found)), Some(intrinsic)) => found.ptr_eq(intrinsic),
                _ => false,
            };
            if same {
                return Ok(value);
            }
        }
        let promise = self.new_promise();
        self.resolve_promise_with(&promise, value)?;
        Ok(Value::Object(promise))
    }

    /// Claim `[[AlreadyResolved]]` for `promise`: `true` for the first caller, `false` after.
    ///
    /// The pair of resolving functions a promise hands to its executor shares this record, so
    /// whichever runs first wins and the other is a silent no-op. Promise *status* is not a
    /// substitute: resolving with a thenable leaves the promise `Pending` for a whole job.
    pub fn claim_resolution(&mut self, promise: &Gc<JsObject>) -> bool {
        let Some(state) = self.promise_state(promise) else {
            return true;
        };
        let mut state = state.borrow_mut();
        if state.resolved {
            return false;
        }
        state.resolved = true;
        true
    }

    /// Clear `[[AlreadyResolved]]`, for the job that hands out a fresh pair.
    fn forget_resolution(&mut self, promise: &Gc<JsObject>) {
        let Some(state) = self.promise_state(promise) else {
            return;
        };
        state.borrow_mut().resolved = false;
    }

    /// `ResolvePromise`: fulfil, unless the value is a thenable — then follow it.
    pub fn resolve_promise_with(&mut self, promise: &Gc<JsObject>, value: Value) -> JsResult<()> {
        // Resolving a promise with itself is a `TypeError`. The check exists because the
        // alternative is a chain of self-reactions that never settles.
        if let Value::Object(object) = &value
            && object.ptr_eq(promise)
        {
            // The spec rejects *and* throws, so both the promise and the caller see it.
            let thrown = self.type_error("cannot resolve a promise with itself");
            let Signal::Throw(error) = thrown.clone() else {
                unreachable!("type_error always throws")
            };
            self.reject_promise(promise, error);
            return Err(thrown);
        }
        // §27.2.1.3.1 `NewPromiseResolveThenableJob` step 3: `Get(resolution, "then")` is a
        // `Completion`, and an abrupt one **rejects** the promise rather than throwing to
        // whoever resolved it — a poisoned `then` getter is the case every
        // `*-poisoned-then` test is written against.
        let then = match &value {
            Value::Object(object) => match self.get_property(object, "then") {
                Ok(then) => then,
                Err(signal) => {
                    if let Signal::Throw(reason) = signal {
                        self.reject_promise(promise, reason);
                        return Ok(());
                    }
                    return Err(signal);
                }
            },
            _ => None,
        };
        let callable_then = matches!(&then, Some(Value::Object(object)) if object.is_callable());
        if !callable_then {
            // Not a thenable: a non-callable `then` makes the value fulfil as it is.
            self.fulfill_promise(promise, value);
            return Ok(());
        }
        // Adopting a thenable is asynchronous — `then` is called from a job, never from
        // inside `resolve`, so a script cannot make a promise settle synchronously.
        self.jobs.push_back(Job::Thenable {
            then: then.expect("checked callable"),
            value,
            promise: promise.clone(),
        });
        Ok(())
    }

    /// `Invoke(thenable, "then", «onFulfilled, onRejected»)`, for an arbitrary value.
    ///
    /// `C.resolve` is user code and may answer a plain thenable rather than one of this
    /// realm's promises, so the attach cannot assume an `ObjectKind::Promise`.
    ///
    /// The property read is **not** short-circuitable even for a real promise: the spec says
    /// `Invoke`, and `invoke-then-error-close` plants a throwing own `then` on a promise and
    /// expects it to run. Skipping the read for promises not only lost the throw, it made
    /// the combinator's loop infinite — the test's iterator never sets `done`.
    pub fn invoke_then(
        &mut self,
        thenable: Value,
        on_fulfilled: Value,
        on_rejected: Value,
    ) -> JsResult<()> {
        let then = match &thenable {
            Value::Object(object) => self.get_property(object, "then")?,
            primitive => {
                let boxed = self.object_from(primitive)?;
                self.get_property(&boxed, "then")?
            }
        };
        let Some(then) = then else {
            return Err(self.type_error("thenable has no then method"));
        };
        if !matches!(&then, Value::Object(object) if object.is_callable()) {
            return Err(self.type_error("then is not a function"));
        }
        self.call_value(then, thenable, vec![on_fulfilled, on_rejected])?;
        Ok(())
    }

    /// `PerformPromiseThen(promise, onFulfilled, onRejected)`.
    ///
    /// `Promise.prototype.then` in one step: register a reaction and answer the derived
    /// promise.
    pub fn perform_then(
        &mut self,
        promise: &Gc<JsObject>,
        on_fulfilled: Option<Value>,
        on_rejected: Option<Value>,
    ) -> JsResult<Value> {
        let Some(state) = self.promise_state(promise) else {
            return Err(self.type_error("not a promise"));
        };
        // Whether a rejection handler is being attached decides whether a recorded
        // rejection stops being unhandled, so it is read before the values are moved.
        let has_rejection_handler = on_rejected.is_some();
        let derived = self.new_promise();
        let reaction = crate::object::PromiseReaction {
            on_fulfilled,
            on_rejected,
            promise: derived.clone(),
        };
        let settled = {
            let mut state = state.borrow_mut();
            // A rejection somebody reacts to is no longer unhandled.
            state.handled = true;
            match &state.status {
                crate::object::PromiseStatus::Pending => {
                    state.reactions.push(reaction.clone());
                    None
                }
                crate::object::PromiseStatus::Fulfilled(value) => Some((value.clone(), false)),
                crate::object::PromiseStatus::Rejected(reason) => Some((reason.clone(), true)),
            }
        };
        // A `catch`/`then` attached to an already-rejected promise, or to one that rejects
        // later, means somebody is listening after all.
        if has_rejection_handler {
            self.unhandled.retain(|(owner, _)| !owner.ptr_eq(promise));
        }
        if let Some((argument, rejected)) = settled {
            let handler = if rejected {
                reaction.on_rejected
            } else {
                reaction.on_fulfilled
            };
            self.jobs.push_back(Job::Reaction {
                handler,
                argument,
                rejected,
                promise: reaction.promise,
            });
        }
        Ok(Value::Object(derived))
    }

    /// The rejections nobody listened to, formatted the way the reference reports them.
    ///
    /// Each line is `Possibly unhandled promise rejection: <value>` followed by the stack
    /// when there is one. The adjective is the reference's: a rejection is only *possibly*
    /// unhandled at the point the queue drains, because a `then` may still be attached
    /// before the host acts on it.
    pub fn take_unhandled_rejections(&mut self) -> Vec<String> {
        let entries = std::mem::take(&mut self.unhandled);
        // Somebody may have attached a handler after the rejection was recorded, so the
        // promise is the authority rather than the list.
        let still_unhandled: Vec<Value> = entries
            .into_iter()
            .filter_map(|(promise, reason)| {
                let handled = self
                    .promise_state(&promise)
                    .map(|state| state.borrow().handled)
                    .unwrap_or(true);
                (!handled).then_some(reason)
            })
            .collect();
        still_unhandled
            .into_iter()
            .map(|reason| {
                let text = self.describe_exception(&reason);
                let stack = match &reason {
                    Value::Object(object) => self
                        .get_property(object, "stack")
                        .ok()
                        .flatten()
                        .map(|value| value.to_js_string())
                        // `stack` carries a trailing newline of its own, which would leave
                        // a blank line between two reported rejections.
                        .map(|text| text.trim_end().to_string())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                if stack.is_empty() {
                    format!("Possibly unhandled promise rejection: {text}")
                } else {
                    format!("Possibly unhandled promise rejection: {text}\n{stack}")
                }
            })
            .collect()
    }

    /// Run the microtask queue to exhaustion.
    ///
    /// Jobs queued while draining run in the same drain, FIFO, which is what makes
    /// `Promise.resolve().then(f).then(g)` call `f` before `g`.
    /// Parse `text` in the extended dialect that `std.parseExtJSON` exposes.
    ///
    /// Comments, unquoted keys, single quotes, trailing commas, `+` and `.1` numbers,
    /// `Infinity`/`NaN`, and `0x`/`0o`/`0b` literals — the same relaxations the reference
    /// gates behind `JS_PARSE_JSON_EXT`. `JSON.parse` does not see any of them.
    pub fn parse_ext_json(&mut self, text: &str) -> JsResult<Value> {
        crate::builtins::json::parse_text(self, text, true)
    }

    /// Schedule `callback` to run after `delay_ms` milliseconds, returning its id.
    ///
    /// A negative or `NaN` delay runs as soon as possible rather than being rejected: the
    /// reference passes the delay through `JS_ToInt64`, so `setTimeout(f, NaN)` schedules
    /// immediately, and `setTimeout(f, -1)` is ordinary code.
    ///
    /// The callback is called with **no arguments**. The reference stores only the function
    /// (`th->func = JS_DupValue(ctx, func)`) and calls it bare, so the `setTimeout(f, 0, a,
    /// b)` passthrough that browsers offer does not exist here — verified against `qjs`:
    /// extra arguments arrive as `undefined`.
    pub fn schedule_timer(&mut self, callback: Value, delay_ms: f64) -> i32 {
        let id = self.next_timer_id;
        // Wrap rather than grow: the id reaches the script as an `Int32`.
        self.next_timer_id = if self.next_timer_id == i32::MAX {
            1
        } else {
            self.next_timer_id + 1
        };
        let due_at = std::time::Instant::now() + clamp_delay(delay_ms);
        self.tasks.push(Task::Timer {
            id,
            callback,
            due_at,
        });
        id
    }

    /// Cancel a pending timer. `false` when the id is unknown or already fired, which is
    /// not an error — `clearTimeout` on a stale id is a no-op in the reference too.
    pub fn cancel_timer(&mut self, id: i32) -> bool {
        let before = self.tasks.len();
        self.tasks.retain(|task| match task {
            Task::Timer { id: task_id, .. } => *task_id != id,
        });
        self.tasks.len() != before
    }

    /// How long until the earliest pending timer, or `None` when none is pending.
    pub fn next_timeout(&self) -> Option<std::time::Duration> {
        let now = std::time::Instant::now();
        self.tasks
            .iter()
            .map(|task| match task {
                Task::Timer { due_at, .. } => due_at.saturating_duration_since(now),
            })
            .min()
    }

    /// Run one turn of the event loop.
    ///
    /// Structurally this is `js_std_loop`'s body minus the blocking: drain microtasks, then
    /// run at most one due timer, then drain again. The blocking belongs to the caller
    /// because `quickjs-pure` has no dependencies and no platform knowledge — [`Turn::Wait`]
    /// is how it asks.
    ///
    /// One timer per turn rather than all of them: a timer callback may schedule another
    /// timer, and running the whole batch would let a self-rescheduling `setTimeout(f, 0)`
    /// starve the microtask queue.
    pub fn run_one_turn(&mut self) -> JsResult<Turn> {
        self.drain_jobs()?;
        let now = std::time::Instant::now();
        // Earliest due first: timers are not ordered by insertion, and `setTimeout(f, 100)`
        // followed by `setTimeout(g, 1)` must run `g` first.
        let due = self
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| match task {
                Task::Timer { due_at, .. } => *due_at <= now,
            })
            .min_by_key(|(_, task)| match task {
                Task::Timer { due_at, .. } => *due_at,
            })
            .map(|(index, _)| index);
        let Some(index) = due else {
            // The reference caps its wait at `min_delay = 10000` (ten seconds) when a
            // descriptor is registered but no timer is closer, so a script that never
            // touches the descriptor still gets control back. Without a cap a handler on a
            // descriptor that is never ready would block for as long as the host allows.
            let timeout = self
                .next_timeout()
                .unwrap_or(std::time::Duration::from_secs(10))
                .min(std::time::Duration::from_secs(10));
            if !self.fd_handlers.is_empty() {
                // Blocking on a timer while descriptors are registered would starve them,
                // and blocking on the descriptors while a timer is due would delay it; the
                // host polls with the earlier of the two deadlines, which this timeout is.
                return Ok(Turn::Poll(timeout));
            }
            return Ok(match self.next_timeout() {
                Some(wait) => Turn::Wait(wait),
                None => Turn::Done,
            });
        };
        let Task::Timer { callback, .. } = self.tasks.remove(index);
        let this = Value::Undefined;
        // A throwing timer callback must not stop the loop: the reference reports it and
        // keeps going, because the alternative is that one bad timer silently stops every
        // later one.
        // No arguments: see `schedule_timer` — the reference calls the callback bare.
        match self.call_value(callback, this, Vec::new()) {
            Ok(_) => {}
            Err(Signal::Throw(value)) => {
                let text = self.describe_exception(&value);
                self.timer_errors.push(text);
            }
            Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
        }
        self.drain_jobs()?;
        Ok(Turn::Ran)
    }

    /// Register or clear one direction of an `os.setReadHandler`/`os.setWriteHandler` pair.
    ///
    /// `callback` of `None` unregisters that direction, and an entry with neither direction
    /// left is removed — the reference does the same, so a script can rely on
    /// `os.setReadHandler(fd, null)` stopping the loop from waiting on that descriptor.
    pub fn set_fd_handler(&mut self, fd: i32, readable: bool, callback: Option<Value>) {
        let entry = self.fd_handlers.entry(fd).or_default();
        if readable {
            entry.read = callback;
        } else {
            entry.write = callback;
        }
        if entry.read.is_none() && entry.write.is_none() {
            self.fd_handlers.remove(&fd);
        }
    }

    /// Register or clear an `os.signal` handler.
    ///
    /// `None` removes it; the host separately restores the default disposition or sets
    /// ignore, because which of those happened is the script's choice (`null` versus
    /// `undefined`) and not something this table can express.
    pub fn set_signal_handler(&mut self, signal: i32, handler: Option<Value>) {
        match handler {
            Some(handler) => {
                self.signal_handlers.insert(signal, handler);
            }
            None => {
                self.signal_handlers.remove(&signal);
            }
        }
    }

    /// Run the handler for `signal`, reporting whether one ran.
    ///
    /// A throwing handler is reported and the loop continues, like a timer's.
    pub fn fire_signal(&mut self, signal: i32) -> JsResult<bool> {
        let Some(handler) = self.signal_handlers.get(&signal).cloned() else {
            return Ok(false);
        };
        match self.call_value(handler, Value::Undefined, Vec::new()) {
            Ok(_) => {}
            Err(Signal::Throw(value)) => {
                let text = self.describe_exception(&value);
                self.timer_errors.push(text);
            }
            Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
        }
        self.drain_jobs()?;
        Ok(true)
    }

    /// The descriptors the host has to poll, and in which direction.
    ///
    /// Empty means the loop has nothing to wait for on any descriptor. The host turns each
    /// entry into a `pollfd` with `POLLIN`/`POLLOUT` — the same events the reference's
    /// `os_poll` asks for.
    pub fn pending_fds(&self) -> Vec<FdInterest> {
        self.fd_handlers
            .iter()
            .map(|(fd, entry)| FdInterest {
                fd: *fd,
                read: entry.read.is_some(),
                write: entry.write.is_some(),
            })
            .collect()
    }

    /// Call the handler registered for `fd`, reporting whether one ran.
    ///
    /// `readable`/`writable` come from `poll(2)`. The reference calls **one** handler per
    /// poll iteration and then restarts the loop, because the handler may have changed the
    /// registration list underneath it; doing the same here keeps a handler that
    /// unregisters itself from being called with stale state.
    ///
    /// A throwing handler is reported and the loop continues — a bad handler must not stop
    /// every later one, exactly as with timers.
    pub fn fire_fd(&mut self, fd: i32, readable: bool, writable: bool) -> JsResult<bool> {
        let Some(entry) = self.fd_handlers.get(&fd) else {
            return Ok(false);
        };
        let callback = if readable {
            entry.read.clone()
        } else if writable {
            entry.write.clone()
        } else {
            None
        };
        let Some(callback) = callback else {
            return Ok(false);
        };
        self.drain_jobs()?;
        match self.call_value(callback, Value::Undefined, Vec::new()) {
            Ok(_) => {}
            Err(Signal::Throw(value)) => {
                let text = self.describe_exception(&value);
                self.timer_errors.push(text);
            }
            Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
        }
        self.drain_jobs()?;
        Ok(true)
    }

    /// Take the errors timer callbacks threw, leaving the list empty.
    pub fn take_timer_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.timer_errors)
    }

    /// Whether anything is still pending: a microtask or a timer.
    pub fn has_pending_work(&self) -> bool {
        !self.jobs.is_empty() || !self.tasks.is_empty() || !self.fd_handlers.is_empty()
    }

    /// Whether a timer or a microtask is pending, ignoring descriptor handlers.
    pub fn has_pending_timers_or_jobs(&self) -> bool {
        !self.jobs.is_empty() || !self.tasks.is_empty()
    }

    /// Run every queued microtask, including ones queued while draining.
    pub fn drain_jobs(&mut self) -> JsResult<()> {
        // A self-perpetuating chain (`function f(){ Promise.resolve().then(f) } f()`)
        // would spin forever, so the drain is bounded the way the call stack is.
        let mut budget = 1_000_000usize;
        while let Some(job) = self.jobs.pop_front() {
            if budget == 0 {
                return Err(Signal::Throw(
                    self.make_error("InternalError", "promise job queue did not drain"),
                ));
            }
            budget -= 1;
            self.run_job(job)?;
            // `FinalizationRegistry` at the job boundary: this is the safe point where the
            // engine may run script that the script itself did not ask for. Doing it here
            // rather than from a drop hook is what keeps the callback out of arbitrary
            // engine bookkeeping — see `builtins::weak`'s header.
            crate::builtins::weak::drain_finalizers(self)?;
        }
        // A script that queued no jobs may still have dropped targets, so the checkpoint
        // runs once more after the queue empties.
        crate::builtins::weak::drain_finalizers(self)?;
        Ok(())
    }

    /// Every live `FinalizationRegistry`, as `(handle, state)` pairs.
    ///
    /// The registry list is weak, so a registry the script dropped answers `upgrade` with
    /// `None` and is swept out here. This is also where the realm learns that a registry
    /// died, which is why it is a mutation rather than a read.
    pub fn live_registries(&mut self) -> Vec<(Gc<JsObject>, crate::object::FinalizationState)> {
        let handles = std::mem::take(&mut self.realm.finalization_registries);
        let mut live = Vec::with_capacity(handles.len());
        for handle in handles {
            let Some(object) = handle.upgrade() else {
                continue;
            };
            let Some(state) = object.finalization_state() else {
                continue;
            };
            live.push((object.clone(), *state));
            self.realm.finalization_registries.push(object.downgrade());
        }
        live
    }

    /// Run one microtask.
    fn run_job(&mut self, job: Job) -> JsResult<()> {
        match job {
            Job::Reaction {
                handler: None,
                argument,
                rejected,
                promise,
            } => {
                // No handler: the settlement passes straight through to the derived
                // promise, which is why `p.catch(f)` ignores fulfilments.
                if rejected {
                    self.reject_promise(&promise, argument);
                } else {
                    self.fulfill_promise(&promise, argument);
                }
                Ok(())
            }
            Job::Reaction {
                handler: Some(handler),
                argument,
                promise,
                ..
            } => match self.call_value(handler, Value::Undefined, vec![argument]) {
                Ok(answer) => {
                    if let Err(Signal::Throw(error)) = self.resolve_promise_with(&promise, answer) {
                        self.reject_promise(&promise, error);
                    }
                    Ok(())
                }
                Err(Signal::Throw(reason)) => {
                    self.reject_promise(&promise, reason);
                    Ok(())
                }
                Err(other) => Err(other),
            },
            Job::Thenable {
                then,
                value,
                promise,
            } => {
                // §27.2.2.2: call the thenable's `then` with this promise's own pair, so
                // the value it produces settles `promise`.
                // The thenable's `then` gets this promise's own pair, so whatever it
                // produces settles `promise`.
                // `length: 1`, `name: ""` — a resolve/reject function is a
                // `%Promise.prototype.then%`-style pair, not a bare native. Building them
                // with `JsObject::function` left `length` at 0, which a test reads straight
                // off the function (`finally/resolved-observable-then-calls-argument`
                // requires `resolve.length === 1` for the pair handed to a thenable).
                let resolve = self.box_alloc(self.try_builtin_function(
                    "",
                    1,
                    Callable::PromiseResolve(promise.clone()),
                ))?;
                let reject = self.box_alloc(self.try_builtin_function(
                    "",
                    1,
                    Callable::PromiseReject(promise.clone()),
                ))?;
                // §27.2.2.2 step 1: the job builds a **fresh** pair of resolving functions,
                // so the one-shot record starts over. Without the reset the pair above was
                // already spent by the `resolve` that queued this job, and a thenable that
                // calls `reject` left the promise pending forever
                // (`Promise/all/reject-immed`).
                self.forget_resolution(&promise);
                let reject = Value::Object(reject);
                match self.call_value(then, value, vec![Value::Object(resolve), reject.clone()]) {
                    Ok(_) => Ok(()),
                    // Step 3.a is `Call(resolvingFunctions.[[Reject]], …)` — **through** the
                    // reject function, whose one-shot record makes this a no-op once `then`
                    // has already resolved the promise
                    // (`exception-after-resolve-in-thenable-job`).
                    Err(Signal::Throw(reason)) => {
                        self.call_value(reject, Value::Undefined, vec![reason])?;
                        Ok(())
                    }
                    Err(other) => Err(other),
                }
            }
            Job::Resume {
                coroutine,
                promise,
                kind,
                value,
            } => self.drive_async(&coroutine, &promise, kind, value),
            Job::GeneratorResume {
                generator,
                promise,
                kind,
                value,
            } => self.step_async_generator(&generator, &promise, kind, value),
            Job::Import {
                specifier,
                referrer,
                promise,
                phase,
                attributes,
            } => {
                self.run_dynamic_import(&specifier, &referrer, &promise, phase, &attributes);
                Ok(())
            }
        }
    }

    /// One element of a `Promise` combinator settled.
    ///
    /// The shared state object holds the result array, the number still outstanding, and
    /// the combinator's own `resolve`/`reject` **functions** — functions, not a promise:
    /// with a user constructor (`Promise.all.call(Sub, …)`) there is no `ObjectKind::Promise`
    /// to settle, only whatever `Sub` said a capability is.
    ///
    /// The `settled` flag replaces the one-shot rule a real promise gave for free: `race`
    /// and `any` must ignore every later settlement, and `all` must not report a second
    /// rejection after the first.
    fn settle_combinator(
        &mut self,
        state: &Gc<JsObject>,
        index: usize,
        fulfilled: bool,
        value: Value,
    ) -> JsResult<()> {
        let field = |name: &str| state.own_property(name).and_then(|property| property.value);
        // Each element settles at most once: a thenable may call `onFulfilled` twice
        // synchronously, and §27.2.4.1.1's `alreadyCalled` record is what makes the second
        // call a no-op. Without it the second call decremented `remaining` again and settled
        // `all` with a short values array (`call-resolve-element-items`).
        let done = field("done");
        let kind = field("kind").map(|value| value.to_int32()).unwrap_or(0);
        let settled = field("settled").is_some_and(|value| value.to_boolean());
        if settled {
            return Ok(());
        }
        if let Some(Value::Object(done)) = &done {
            if done
                .array_get(index)
                .is_some_and(|value| value.to_boolean())
            {
                return Ok(());
            }
            self.array_alloc(done.try_array_set(self.heap, index, Value::Bool(true)))?;
        }
        let resolve = field("resolve");
        let reject = field("reject");
        let keys = field("keys");
        let results = field("results").and_then(|value| value.as_object().cloned());
        // `Call(capability.[[Resolve]], undefined, «v»)` — `this` is `undefined`, not the
        // promise: the handler is a plain function the constructor chose.
        let settle_with = |interp: &mut Self, handler: Option<Value>, value: Value| {
            if let Some(handler) = handler {
                interp.call_value(handler, Value::Undefined, vec![value])?;
            }
            Ok(())
        };
        match kind {
            // `race`: the first settlement wins and stops the rest.
            3 => {
                state.define_data("settled", Value::Bool(true));
                let handler = if fulfilled { resolve } else { reject };
                settle_with(self, handler, value)?;
                return Ok(());
            }
            // `all`, and `allKeyed` whose rejection handler *is* the capability's reject:
            // the first rejection wins outright.
            0 | 4 if !fulfilled => {
                state.define_data("settled", Value::Bool(true));
                settle_with(self, reject, value)?;
                return Ok(());
            }
            // `any`: the first fulfilment wins.
            2 if fulfilled => {
                state.define_data("settled", Value::Bool(true));
                settle_with(self, resolve, value)?;
                return Ok(());
            }
            _ => {}
        }
        let Some(results) = &results else {
            return Ok(());
        };
        match kind {
            4 => {
                self.array_alloc(results.try_array_set(self.heap, index, value))?;
            }
            0 => {
                self.array_alloc(results.try_array_set(self.heap, index, value))?;
            }
            // `allSettled` (and its keyed twin) never rejects; each slot records what
            // happened.
            1 | 5 => {
                let record =
                    self.box_alloc(self.try_new_object(Some(self.realm.object_proto.clone())))?;
                if fulfilled {
                    record.define_data("status", self.box_alloc(self.try_string("fulfilled"))?);
                    record.define_data("value", value);
                } else {
                    record.define_data("status", self.box_alloc(self.try_string("rejected"))?);
                    record.define_data("reason", value);
                }
                self.array_alloc(results.try_array_set(self.heap, index, Value::Object(record)))?;
            }
            // `any`: a rejection is parked in the errors array and the sweep continues.
            2 => {
                self.array_alloc(results.try_array_set(self.heap, index, value))?;
            }
            _ => {}
        }
        let remaining = field("remaining")
            .map(|value| value.to_int32())
            .unwrap_or(0);
        let left = remaining - 1;
        state.define_data("remaining", Value::Int(left));
        if left != 0 {
            return Ok(());
        }
        state.define_data("settled", Value::Bool(true));
        match kind {
            0 | 1 => settle_with(self, resolve, Value::Object(results.clone()))?,
            // The keyed result: an ordinary object with a **null** prototype, holding the
            // collected entries in input order (`CreateKeyedPromiseCombinatorResultObject`).
            4 | 5 => {
                let keyed = self.keyed_result_object(keys.as_ref(), results)?;
                settle_with(self, resolve, keyed)?;
            }
            2 => {
                // The rejection is an `AggregateError` whose `errors` is the results array
                // itself — the slots are the reasons, in input order.
                let errors = results.array_elements().unwrap_or_default();
                let error = self.aggregate_error(errors, "all promises were rejected");
                settle_with(self, reject, error)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// `CreateKeyedPromiseCombinatorResultObject(keys, values)`.
    ///
    /// A `null` prototype, and every entry created with `CreateDataPropertyOrThrow`
    /// (`{ [[Writable]]: true, [[Enumerable]]: true, [[Configurable]]: true }`). The null
    /// prototype is load-bearing in both directions: a key called `toString` must not
    /// collide with a method, and `result.hasOwnProperty` must be `undefined`
    /// (`resolves-empty-object.js`).
    pub(crate) fn keyed_result_object(
        &mut self,
        keys: Option<&Value>,
        values: &Gc<JsObject>,
    ) -> JsResult<Value> {
        let Some(keys) = keys.and_then(|value| value.as_object().cloned()) else {
            return Ok(Value::Object(self.box_alloc(self.try_new_object(None))?));
        };
        let result = self.box_alloc(self.try_new_object(None))?;
        let count = values.array_length().unwrap_or(0);
        for index in 0..count {
            let Some(key) = keys.array_get(index) else {
                continue;
            };
            let Some(value) = values.array_get(index) else {
                continue;
            };
            let property = Property::with_attributes(value, true, true);
            match &key {
                Value::Symbol(symbol) => {
                    self.prop_alloc(result.try_define_key(
                        self.heap,
                        &PropertyKey::Symbol(symbol.clone()),
                        property,
                    ))?;
                }
                other => {
                    let text = self.to_js_string(other)?;
                    self.prop_alloc(result.try_define_key(
                        self.heap,
                        &PropertyKey::from(text.as_str()),
                        property,
                    ))?;
                }
            }
        }
        Ok(Value::Object(result))
    }

    /// Build an async function's result: a promise whose body runs as a coroutine.
    pub fn new_async_function(
        &mut self,
        function: Value,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Value> {
        let promise = self.new_promise();
        let coroutine = self.new_coroutine(function, this, args)?;
        if let Err(Signal::Throw(reason)) =
            self.drive_async(&coroutine, &promise, ResumeKind::Start, Value::Undefined)
        {
            self.reject_promise(&promise, reason);
        }
        Ok(Value::Object(promise))
    }

    /// The coroutine an async body runs in.
    ///
    /// Generator-shaped and never exposed to the script: what makes `await` work is the
    /// same frame-detach-and-resume the generator protocol uses, so this reuses it rather
    /// than growing a second state machine. The difference is only in the ending — a
    /// `return` fulfils the caller's promise here instead of producing `{value, done}`.
    /// Run `code` as an async function body, answering the promise it settles.
    ///
    /// Used for a module with top-level `await`: its body is an async function whose
    /// caller is the host, so there is no function object to pass through
    /// [`Interp::new_async_function`].
    pub fn run_async_body(
        &mut self,
        code: Gc<CompiledCode>,
        env: Gc<ClosureEnv>,
        this: Value,
    ) -> JsResult<Value> {
        let promise = self.new_promise();
        let bytes = self.box_alloc(Gc::try_new(self.heap, BytecodeFunction { code, env }))?;
        let coroutine = self.new_coroutine_from(bytes, this, Vec::new(), Value::Undefined)?;
        if let Err(Signal::Throw(reason)) =
            self.drive_async(&coroutine, &promise, ResumeKind::Start, Value::Undefined)
        {
            self.reject_promise(&promise, reason);
        }
        Ok(Value::Object(promise))
    }

    fn new_coroutine(
        &mut self,
        function: Value,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Gc<JsObject>> {
        let Some(object) = function.as_object().cloned() else {
            return Err(self.type_error("not a function"));
        };
        let Some(bytes) = bytecode_of(&object) else {
            return Err(self.type_error("not a function"));
        };
        self.new_coroutine_from(bytes, this, args, function)
    }

    /// Build a coroutine over an already-resolved body.
    ///
    /// `callee` is the function object the body belongs to, or `undefined` when there is
    /// none — a module with top-level `await`. It has to be handed over rather than
    /// defaulted: the frame's callee is what `special_object 2` answers, and an async
    /// function's body uses that to initialise its own-name binding. Passing `undefined`
    /// made `var f = async function Binding(){ return typeof Binding }` answer
    /// `"undefined"`, so a named async function expression could not see its own name and
    /// `Binding = 1` inside it silently succeeded (`named-reassign-fn-name-in-body`).
    fn new_coroutine_from(
        &mut self,
        bytecode: Gc<BytecodeFunction>,
        this: Value,
        args: Vec<Value>,
        callee: Value,
    ) -> JsResult<Gc<JsObject>> {
        self.push_frame(bytecode, this, FrameArgs::Owned(args), callee)?;
        let frame = self.frames.pop().expect("push_frame just pushed it");
        let frame = DetachedFrame::detach(frame, &mut self.values);
        let state = GeneratorState {
            frame: Some(frame),
            phase: GeneratorPhase::SuspendedStart,
            parked_on_await: false,
            parked_on_yield_star: false,
            requests: std::collections::VecDeque::new(),
            async_busy: false,
            // An `async function` body is driven by `drive_async`, never by the generator
            // protocol, and the object is not reachable from script.
            is_async: false,
        };
        let coroutine =
            self.box_alloc(self.try_new_object(Some(self.realm.generator_proto.clone())))?;
        coroutine.with_mut(|data| {
            data.kind = ObjectKind::Generator(Box::new(state));
        });
        Ok(coroutine)
    }

    /// Step a coroutine: `(value, done)`, where `done == false` means it parked on an
    /// `await` and `value` is what it awaited.
    fn resume_coroutine(
        &mut self,
        coroutine: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<(Value, bool)> {
        let Some(mut state) = coroutine.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(state) => {
                let is_async = state.is_async;
                Some(std::mem::replace(
                    state.as_mut(),
                    GeneratorState {
                        frame: None,
                        phase: GeneratorPhase::Executing,
                        parked_on_await: false,
                        parked_on_yield_star: false,
                        requests: std::collections::VecDeque::new(),
                        async_busy: false,
                        is_async,
                    },
                ))
            }
            _ => None,
        }) else {
            return Err(self.type_error("not a coroutine"));
        };
        let result = self.step_generator(&mut state, kind, value);
        coroutine.with_mut(|data| {
            data.kind = ObjectKind::Generator(Box::new(state));
        });
        let (value, done, _ready, _reason) = result?;
        Ok((value, done))
    }

    /// Advance an async body and settle its promise with the outcome.
    fn drive_async(
        &mut self,
        coroutine: &Gc<JsObject>,
        promise: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<()> {
        match self.resume_coroutine(coroutine, kind, value) {
            Ok((value, true)) => {
                // `Ok` with `done` means the body finished *normally*, even when it was
                // resumed by a `throw` — `try { await p } catch {}` completes by
                // returning. Only the `Err` arm below is a rejection.
                //
                // Resolving rather than fulfilling matters: `return promise` in an async
                // body adopts the inner promise, so `async function f(){ return
                // Promise.resolve(1) }` answers a promise *of 1*, not a promise of a
                // promise.
                if let Err(Signal::Throw(reason)) = self.resolve_promise_with(promise, value) {
                    self.reject_promise(promise, reason);
                }
                Ok(())
            }
            Ok((value, false)) => {
                // Parked on `await`: follow what it awaited and resume with the outcome.
                //
                // `Await` is `PromiseResolve(%Promise%, value)` (§27.7.5.3), so a value that
                // is already a promise is asked for its **`constructor`** before being used
                // unchanged — a getter there is observable, which is what
                // `for-await-of/ticks-…-constructor-lookup-two` counts. The shortcut this
                // replaced did no read at all.
                let awaited = match self.promise_resolve_intrinsic(value) {
                    Ok(awaited) => awaited,
                    Err(Signal::Throw(error)) => {
                        self.reject_promise(promise, error);
                        return Ok(());
                    }
                    Err(other) => return Err(other),
                };
                self.hook_await(awaited, coroutine, promise)
            }
            Err(Signal::Throw(reason)) => {
                self.reject_promise(promise, reason);
                Ok(())
            }
            Err(other) => Err(other),
        }
    }

    /// Arrange for `coroutine` to resume when `awaited` settles.
    fn hook_await(
        &mut self,
        awaited: Value,
        coroutine: &Gc<JsObject>,
        promise: &Gc<JsObject>,
    ) -> JsResult<()> {
        let resumed = JsObject::function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::AwaitResume {
                coroutine: coroutine.clone(),
                promise: promise.clone(),
                kind: ResumeKind::Next,
            },
        );
        let raised = JsObject::function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::AwaitResume {
                coroutine: coroutine.clone(),
                promise: promise.clone(),
                kind: ResumeKind::Throw,
            },
        );
        // `perform_then` on a non-promise would be wrong, and `promise_resolve_value`
        // guarantees one; the fallback keeps a mis-shaped value from panicking.
        let Value::Object(awaited) = &awaited else {
            self.jobs.push_back(Job::Resume {
                coroutine: coroutine.clone(),
                promise: promise.clone(),
                kind: ResumeKind::Next,
                value: awaited,
            });
            return Ok(());
        };
        self.perform_then(
            awaited,
            Some(Value::Object(resumed)),
            Some(Value::Object(raised)),
        )?;
        Ok(())
    }

    /// `[[GetOwnProperty]]` on an ordinary object: the property table, then the two
    /// things an engine keeps outside it — array elements and an array's `length`.
    fn ordinary_own_property(object: &Gc<JsObject>, key: &PropertyKey) -> Option<Property> {
        if let Some(property) = object.own_property_key(key) {
            return Some(property);
        }
        // A typed array's indices are bytes in its buffer, so a descriptor for one has to
        // be synthesized too — and every one of them is a plain writable, enumerable,
        // configurable data property. `Object.getOwnPropertyDescriptor(ta, "0")` answered
        // `undefined` before this, which made `key-is-numericindex` fail on its own
        // side effect check.
        //
        // The key has to be a *canonical* numeric index: `ta["1.0"]` is an ordinary
        // property that happens not to exist, while `ta["-0"]` and `ta["1.5"]` are
        // likewise not elements however numeric they look.
        if object.typed_array_element_type().is_some()
            && let Some(numeric) = canonical_numeric_index(key)
            && numeric.is_finite()
            && numeric.fract() == 0.0
            && !(numeric == 0.0 && numeric.is_sign_negative())
            && numeric >= 0.0
            && (numeric as usize) < object.typed_array_length().unwrap_or(0)
        {
            let value = object.typed_array_element(numeric as usize)?;
            // §10.4.5.2 step 1.c.iii–v: an **immutable** buffer's indices are the same
            // value with `[[Writable]]` and `[[Configurable]]` false, which is what makes
            // `Object.getOwnPropertyDescriptor(ta, "0")` describe a frozen element and what
            // `Object.defineProperty` then has to accept or refuse on those terms
            // (`TypedArrayConstructors/internals/GetOwnProperty/immutable-buffer`). The
            // check is inside the element branch rather than beside it so that `length`,
            // `byteOffset` and every other property of the view stay ordinary.
            if object.typed_array_is_immutable() {
                return Some(Property {
                    writable: false,
                    configurable: false,
                    ..Property::data(value)
                });
            }
            return Some(Property::data(value));
        }
        // An array's elements live in their own vector rather than the property table, so
        // a descriptor for one has to be synthesized — with the attributes an element has.
        if let Some(index) = key.as_str().and_then(array_index)
            && let Some(value) = object.array_get(index as usize)
            && !matches!(value, Value::Hole)
        {
            return Some(Property::data(value));
        }
        // `length` is an own property of an array that is not in its property table
        // either: `[].hasOwnProperty("length")` is true, and its descriptor is writable
        // and non-enumerable.
        if key.as_str() == Some("length")
            && let Some(length) = object.array_length()
        {
            return Some(Property {
                value: Some(crate::object::length_value(length)),
                writable: object.length_writable(),
                enumerable: false,
                configurable: false,
                getter: None,
                setter: None,
                descriptor_fields: None,
            });
        }
        None
    }

    /// `[[GetOwnProperty]]`, with the `getOwnPropertyDescriptor` trap when there is one.
    pub fn object_get_own_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<Property>> {
        if let Some(answer) = self.proxy_get_own_property(object, key)? {
            return Ok(answer);
        }
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.get_own_property(self, object, key)?
        {
            return Ok(answer);
        }
        // A module namespace's bindings are accessors internally and data properties to
        // script; see `namespace_own_property`.
        //
        // This is also where a *deferred* namespace evaluates its module, and it is the one
        // place that has to be: §10.4.6 answers `[[Get]]`, `[[GetOwnProperty]]` and
        // `[[HasProperty]]` all through `GetModuleExportsList`, and in this engine all three
        // arrive here. `@@…` keys and `"then"` are exempt — see `is_symbol_like_namespace_key`.
        if object.module_namespace_marker() {
            self.trigger_deferred_namespace_for_key(object, key)?;
            return self.namespace_own_property(object, key);
        }
        // A mapped `arguments` index is a data property as far as script can see: the
        // accessor pair that aliases the parameter is plumbing, and exposing it would
        // make `Object.getOwnPropertyDescriptor(arguments, "0").value` undefined and
        // report a `get` where the spec has a `[[Value]]`.
        if let Some(index) = key.as_str().and_then(crate::object::array_index)
            && let Some(cell) = object.mapped_argument_cell(index as usize)
        {
            // Non-configurable is *not* the default: an ordinary mapped index is
            // configurable, and only becomes non-configurable once something
            // redefines it. Preserve whatever the property table currently says.
            // The attributes come from whatever the property table holds, because they
            // can be changed independently of the mapping; only the *value* and the
            // data-property *kind* are the accessor's secret.
            let flags = Self::ordinary_own_property(object, key);
            if let Some(existing) = &flags
                && !existing.is_accessor()
            {
                // Already demapped: the table entry is the answer, not the cell.
                return Ok(flags);
            }
            return Ok(Some(Property {
                value: Some(cell.get()),
                writable: true,
                enumerable: flags.as_ref().is_none_or(|p| p.enumerable),
                configurable: flags.as_ref().is_some_and(|p| p.configurable),
                ..Property::default()
            }));
        }
        Ok(Self::ordinary_own_property(object, key))
    }

    /// Whether `object` is a module namespace exotic object (§10.4.6).
    ///
    /// Recognised by shape rather than by a flag: a namespace is the only object whose
    /// properties are all accessors over a `ModuleBinding` cell. That is the same
    /// identification `Set`/`Add` membership tests use on function objects, and it keeps the
    /// distinction in one place instead of adding a boolean every constructor has to
    /// remember to set.
    pub fn is_module_namespace(&self, object: &Gc<JsObject>) -> bool {
        object.module_namespace_marker()
    }

    /// `IsSymbolLikeNamespaceKey` — the keys a deferred namespace never evaluates for.
    ///
    /// A symbol never triggers, because the namespace machinery itself walks symbols:
    /// `Object.prototype.toString.call(ns)` reads `@@toStringTag` through this very
    /// function, and triggering there would make a mere type inspection run a module.
    ///
    /// `"then"` never triggers when the object is deferred, and that is the subtle half:
    /// the namespace is about to be handed to a promise as a resolution value, and the
    /// promise machinery reads `then` to decide whether it is a thenable. Evaluating a
    /// module as a side effect of *ignoring* a `then` that is not exported would evaluate
    /// it in the middle of `await import.defer(…)`.
    pub(crate) fn is_symbol_like_namespace_key(object: &Gc<JsObject>, key: &PropertyKey) -> bool {
        if key.is_symbol() {
            return true;
        }
        match key.as_str() {
            Some("then") => object.deferred_namespace_module().is_some(),
            _ => false,
        }
    }

    /// Evaluate a deferred namespace before the operation that asked for its exports.
    ///
    /// Every MOP entry point that §10.4.6 sends through `GetModuleExportsList` calls this
    /// with the key it was given, so the symbol-like exemption is applied once rather than
    /// at each site. An ordinary object — a namespace that is not deferred included — costs
    /// one marker test.
    pub(crate) fn trigger_deferred_namespace_for_key(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<()> {
        if object.module_namespace_marker() && !Self::is_symbol_like_namespace_key(object, key) {
            self.trigger_deferred_namespace(object)?;
        }
        Ok(())
    }

    /// `[[GetOwnProperty]]` for a module namespace exotic object.
    ///
    /// The bindings are stored as getters — that is the only way a live binding can be read
    /// through the namespace — but §10.4.6.5 says the *observable* descriptor is a data
    /// descriptor:
    ///
    /// ```text
    /// { [[Value]]: current value, [[Writable]]: true,
    ///   [[Enumerable]]: true, [[Configurable]]: false }
    /// ```
    ///
    /// So `Object.getOwnPropertyDescriptor(ns, "x").writable` is `true`, and `.get` is
    /// `undefined`. Reporting the accessor instead — which is what the property table holds
    /// — made every one of test262's namespace descriptor assertions fail, in both the
    /// `await-ns-*` and `promise-then-ns-*` families.
    ///
    /// `[[Configurable]]: false` is why `Reflect.defineProperty(ns, "x", {value: 1})` answers
    /// `true` only when the new value is `SameValue` the current one (`await-ns-define-own-
    /// property`); the ordinary descriptor machinery derives that from these attributes.
    pub fn namespace_own_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<Property>> {
        let Some(stored) = Self::ordinary_own_property(object, key) else {
            return Ok(None);
        };
        let Some(Property {
            getter: Some(getter),
            ..
        }) = Some(&stored)
        else {
            return Ok(Some(stored));
        };
        // Reading the binding is what a namespace `[[Get]]` does, and it can run script
        // (`export let x` assigned by a getter elsewhere), so the value is materialised here
        // rather than stored.
        let value = self.call_value(getter.clone(), Value::Object(object.clone()), Vec::new())?;
        Ok(Some(Property {
            value: Some(value),
            writable: true,
            enumerable: true,
            configurable: false,
            ..Property::default()
        }))
    }

    /// `[[DefineOwnProperty]]` for a module namespace exotic object (§10.4.6.6).
    ///
    /// Modelled as "does this descriptor describe the property that is already there?",
    /// because a namespace property's attributes are fixed and its value cannot be changed
    /// through the namespace. The three ways to succeed:
    ///
    /// * a descriptor that names no field at all (`Reflect.defineProperty(ns, k, {})`);
    /// * one whose `[[Value]]` is `SameValue` the current binding value;
    /// * one whose attribute fields all restate `{writable: true, enumerable: true,
    ///   configurable: false}`.
    ///
    /// `@@toStringTag` is a real own property of the namespace (a data property, writable
    /// false), so it goes through the same check against its stored value — which is what
    /// makes `{value: "Module", writable: false, enumerable: false, configurable: false}`
    /// answer `true` while `{value: "Other"}` answers `false`.
    fn namespace_define_own_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        property: &Property,
    ) -> JsResult<bool> {
        let Some(current) = self.namespace_own_property(object, key)? else {
            // A name the namespace does not export cannot be added to it.
            return Ok(false);
        };
        // §10.4.6.6: every field the descriptor **names** must restate what the binding
        // already reports, and a field it does not name is not compared. That distinction
        // is what `descriptor_fields` exists for: `SetIntegrityLevel` sends
        // `{[[Configurable]]: false}` (plus `[[Writable]]: false` when freezing), and a
        // namespace must refuse both — its exports are live bindings, so `Object.freeze(ns)`
        // is a `TypeError` (`namespace/internals/define-own-property`). Comparing only the
        // value let the freeze through.
        let named = property.descriptor_fields.unwrap_or_default();
        let whole = property.descriptor_fields.is_none();
        if let Some(value) = &property.value
            && (whole || named.has_value())
        {
            let current_value = current.value.as_ref().unwrap_or(&Value::Undefined);
            if !self.same_value(value, current_value)? {
                return Ok(false);
            }
        }
        for (is_named, want, have) in [
            (
                whole || named.has_writable(),
                property.writable,
                current.writable,
            ),
            (
                whole || named.has_enumerable(),
                property.enumerable,
                current.enumerable,
            ),
            (
                whole || named.has_configurable(),
                property.configurable,
                current.configurable,
            ),
        ] {
            if is_named && want != have {
                return Ok(false);
            }
        }
        // An accessor descriptor can never describe a namespace binding.
        Ok(!((whole && property.is_accessor()) || named.has_get() || named.has_set()))
    }

    /// `[[DefineOwnProperty]]` for a namespace, driven by the *descriptor object*.
    ///
    /// §10.4.6.6 is worded entirely in terms of which fields the descriptor **has**: "If
    /// Desc has [[Value]] and SameValue(Desc.[[Value]], current) is false, return false",
    /// then the same for [[Writable]], [[Enumerable]] and [[Configurable]], then true. A
    /// descriptor with no fields at all therefore succeeds, which is what
    /// `Reflect.defineProperty(ns, k, {})` checks.
    ///
    /// Taking the *merged* `Property` instead cannot work: the merge inherits from the
    /// stored property, and a namespace stores its bindings as accessors, so every
    /// definition looked like "accessor → data kind changed" or carried `writable: false`
    /// from the accessor's own entry. Presence is only available here, before the merge.
    pub fn namespace_define_from_descriptor(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        descriptor: &Gc<JsObject>,
    ) -> JsResult<bool> {
        let Some(current) = self.namespace_own_property(object, key)? else {
            return Ok(false);
        };
        // An accessor descriptor can never describe a namespace binding.
        if self.get_property(descriptor, "get")?.is_some()
            || self.get_property(descriptor, "set")?.is_some()
        {
            return Ok(false);
        }
        if let Some(value) = self.get_property(descriptor, "value")? {
            let current_value = current.value.as_ref().unwrap_or(&Value::Undefined);
            if !self.same_value(&value, current_value)? {
                return Ok(false);
            }
        }
        // The three attribute fields, when named, must restate what the property already
        // has. Not a fixed shape: an exported binding reports
        // `{writable: true, enumerable: true, configurable: false}` while `@@toStringTag`
        // is a real own data property with `{false, false, false}`, and both are namespace
        // properties. Comparing against `current` is what makes one rule cover both.
        for (name, have) in [
            ("writable", current.writable),
            ("enumerable", current.enumerable),
            ("configurable", current.configurable),
        ] {
            if let Some(named) = self.get_property(descriptor, name)?
                && named.to_boolean() != have
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `SameValue` (§7.2.9), exposed because the namespace's `[[DefineOwnProperty]]` needs to
    /// compare a requested value against a live binding.
    pub fn same_value(&mut self, a: &Value, b: &Value) -> JsResult<bool> {
        Ok(a.same_value(b))
    }

    ///
    /// Written for `Error.prototype.stack`'s setter and the exact mechanism
    /// `Iterator.prototype.constructor`'s poisoned setter needs, which is why it is an
    /// abstract operation here rather than a private helper in `error.rs`.
    ///
    /// The name is the whole point: the setter must behave as if the prototype were not
    /// consulted, so `Error.prototype.stack = "x"` **throws** instead of quietly shadowing
    /// the accessor for every error object in the realm. Everything below follows from that:
    ///
    /// 1. `thisValue` must be an object — otherwise `TypeError`.
    /// 2. `thisValue === home` is a `TypeError`. This is what makes an assignment to the
    ///    accessor's own home an error rather than a self-shadow.
    /// 3. `value` must already be a String. There is no `ToString`, deliberately: the caller
    ///    either has a string or has made a mistake.
    /// 4. An existing *own* property decides the path — an own setter is called, an own
    ///    non-writable data property is a `TypeError` — and only a missing own property
    ///    falls through to defining one.
    /// 5. The definition goes through `[[DefineOwnProperty]]`, so a proxy receiver gets its
    ///    traps and a non-extensible receiver is a `TypeError`.
    ///
    /// The installed shape is writable + configurable, not enumerable.
    pub fn setter_that_ignores_prototype_properties(
        &mut self,
        this_value: Value,
        home: &Gc<JsObject>,
        property_key: &str,
        args: &[Value],
    ) -> JsResult<Value> {
        self.setter_that_ignores_prototype_properties_key(
            this_value,
            home,
            &PropertyKey::from(property_key),
            args,
        )
    }

    /// [`Interp::setter_that_ignores_prototype_properties`] for a key that may be a symbol.
    ///
    /// `Iterator.prototype[@@toStringTag]`'s setter is the symbol-keyed caller.
    pub fn setter_that_ignores_prototype_properties_key(
        &mut self,
        this_value: Value,
        home: &Gc<JsObject>,
        key: &PropertyKey,
        args: &[Value],
    ) -> JsResult<Value> {
        let Some(receiver) = this_value.as_object().cloned() else {
            return Err(self.type_error("setter called on a non-object"));
        };
        if Gc::ptr_eq(&receiver, home) {
            return Err(self.type_error("cannot assign to the accessor's own home object"));
        }
        // No type check here: §7.3.40 takes an arbitrary `v`, and
        // `Iterator.prototype.constructor` genuinely accepts any value. The one place that
        // insists on a String is `Error.prototype.stack`'s setter, which does its own check
        // before calling this.
        let value = args.first().cloned().unwrap_or(Value::Undefined);
        // Step 4: an own property on the receiver changes what happens, and there are three
        // distinct paths. `setter-proxy-trap-rejects` spells out the split: the
        // `defineProperty` trap belongs to `CreateDataPropertyOrThrow`, the `set` trap to
        // `Set` with `throw = true`, and a test exists for each.
        if let Some(existing) = self.object_get_own_property(&receiver, key)? {
            if existing.is_accessor() && existing.setter.is_none() {
                // A getter-only own accessor cannot be written through.
                return Err(self.type_error("no setter for the own property"));
            }
            // Everything else — an own data property, or an own accessor *with* a setter —
            // takes the `Set` path with `throw = true`. That is what routes a proxy's own
            // `stack` to its `set` trap (`setter-proxy-trap-rejects`), and it is also how
            // an own user setter receives the value (`setter-own-accessor`), because
            // `[[Set]]` calls it for us. Going through `[[Set]]` instead of calling the
            // setter directly is the difference between one code path and two that can
            // disagree.
            self.set_property_with_key(
                &receiver,
                key,
                value.clone(),
                crate::interp::DeleteFailure::Throw,
            )?;
            return Ok(Value::Undefined);
        }
        let property = Property {
            value: Some(value.clone()),
            writable: true,
            // Enumerable, despite the accessor it shadows not being. The reference installs
            // it that way and six cases check it (`setter-creates-own-property` and friends).
            enumerable: true,
            configurable: true,
            ..Property::default()
        };
        if !self.object_define_own_property(&receiver, key, property)? {
            return Err(self.type_error("the receiver refused the definition"));
        }
        Ok(Value::Undefined)
    }

    /// §10.4.5.1 `IntegerIndexedDefineOwnProperty(O, index, Desc)`.
    ///
    /// The indices of a typed array are not properties at all — they are bytes in the
    /// view's buffer, and `[[GetOwnProperty]]` synthesizes a descriptor for them on the
    /// fly. That makes their descriptor shape fixed: every valid index is writable,
    /// enumerable and configurable, so a definition can only ever change the *value*, and
    /// every other descriptor is refused rather than applied.
    ///
    /// The order of the checks is the spec's, and two of them are load-bearing:
    ///
    /// * the index is validated **before** the value is converted, because the conversion
    ///   itself can resize the buffer out from under the view — `tonumber-value-detached-buffer`
    ///   detaches from a `valueOf` and still expects `true` with no store, which only
    ///   happens when the index was valid on the way in;
    /// * the store is attempted even when the index has gone out of bounds by the time the
    ///   conversion finishes, because the store is a silent no-op rather than a failure —
    ///   the same rule `[[Set]]` follows, and for the same reason: `V` may itself resize
    ///   the buffer back into range (`resized-out-of-bounds-to-in-bounds-index`).
    ///
    /// The descriptor arrives from `define_property_on` *merged* with the attributes of
    /// the existing element, which is harmless here: every valid index is already
    /// writable, enumerable and configurable, so a `false` in the merged property can only
    /// have come from the descriptor having named `false`.
    fn integer_indexed_define_own_property(
        &mut self,
        object: &Gc<JsObject>,
        numeric: f64,
        property: &Property,
    ) -> JsResult<bool> {
        // Step 2: `IsInteger(numericIndex)` must hold. `-0` *is* an integer and *is*
        // canonical, and the spec rejects it by name anyway, so it is tested for sign.
        if !typed_array_index_is_valid(object, numeric) {
            return Ok(false);
        }
        // Step 6: the indices are data properties, so an accessor descriptor is refused
        // rather than converted. `Object.defineProperty` turns the `false` into a
        // `TypeError`; `Reflect.defineProperty` reports it.
        if property.is_accessor() {
            return Ok(false);
        }
        // Steps 7–9: a typed-array index is writable, enumerable and configurable, so a
        // definition that asks for anything else cannot be honoured.
        //
        // §10.4.5.1 step 1.b.ii is the exception, and it comes *before* those three
        // checks: on an immutable buffer the index's own descriptor is already
        // `{[[Writable]]: false, [[Configurable]]: false}`, so the definition is
        // `ValidateAndApplyPropertyDescriptor` against *that* and a descriptor naming the
        // attributes it already has is a successful no-op rather than a refusal. Reading
        // the three checks literally made `{writable: false}` — the value the descriptor
        // already has — report `false`
        // (`TypedArrayConstructors/internals/DefineOwnProperty/immutable-buffer`, whose
        // first loop tries all sixteen subsets of the existing attributes and expects
        // every one of them to succeed).
        if object.typed_array_is_immutable() {
            return Ok(immutable_index_accepts(object, numeric, property));
        }
        if !property.writable || !property.enumerable || !property.configurable {
            return Ok(false);
        }
        // Step 10: only a descriptor that names a value stores anything.
        let Some(value) = property.value.clone() else {
            return Ok(true);
        };
        let Some(element) = object.typed_array_element_type() else {
            return Ok(false);
        };
        let stored = self.element_value(element, value)?;
        if let Some(Err(reason)) = object.typed_array_set(numeric as usize, stored) {
            return Err(self.type_error(reason));
        }
        Ok(true)
    }

    /// `[[DefineOwnProperty]]`, with the `defineProperty` trap when there is one.
    pub fn object_define_own_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        property: Property,
    ) -> JsResult<bool> {
        if let Some(accepted) = self.proxy_define_property(object, key, property.clone())? {
            return Ok(accepted);
        }
        // §10.4.6.6 `[[DefineOwnProperty]]` for a module namespace.
        //
        // The only definitions that can succeed are ones describing the property the
        // namespace *already* has: `Reflect.defineProperty(ns, "x", {})` asks for no change
        // and answers `true`; so does `{value: <SameValue current>}` or the exact attribute
        // set `{writable: true, enumerable: true, configurable: false}`. A different value,
        // `writable: false`, `configurable: true`, or any name the namespace does not
        // export is `false`.
        //
        // The ordinary path gets the no-change case right by accident — it compares against
        // `[[GetOwnProperty]]` — but cannot describe a namespace binding, because the binding
        // is an accessor internally while the definition script writes is a data descriptor.
        // Answering here is what makes that attribute-only definition a no-op rather than a
        // refusal (`namespace/await-ns-define-own-property`).
        if object.module_namespace_marker() {
            self.trigger_deferred_namespace_for_key(object, key)?;
            return self.namespace_define_own_property(object, key, &property);
        }
        // A proxy always answers above — with `Some` from its trap, or with `None` when
        // the trap is absent, and then the definition belongs to the **target**
        // (§10.5.4: `[[DefineOwnProperty]]` forwards to `target.[[DefineOwnProperty]]`
        // when there is no trap). Falling through to the ordinary path here defined the
        // property on the proxy object itself, so `new Proxy({}, {}).x = 1` invented a
        // property the target never saw.
        if object.proxy_state().is_some() {
            let Some((target, _handler)) = self.proxy_parts(object)? else {
                return Err(self.type_error("cannot use a proxy that has been revoked"));
            };
            return self.object_define_own_property(&target, key, property);
        }
        // §10.4.5.1 `IntegerIndexedDefineOwnProperty`: a typed array owns its indices, and
        // they accept exactly one descriptor shape. This has to happen before the
        // ordinary path, which would happily store a data property next to the buffer —
        // 99 cases across `TypedArrayConstructors/internals/{DefineOwnProperty,Set,Delete}`
        // and `TypedArray/prototype/set` are about this section.
        if object.typed_array_element_type().is_some()
            && let Some(index) = canonical_numeric_index(key)
        {
            return self.integer_indexed_define_own_property(object, index, &property);
        }
        // §10.1.6.3 step 2.a: `OrdinaryDefineOwnProperty` refuses to *add* a property to a
        // non-extensible object. The check lives here rather than in the callers because
        // every one of them then has to remember it — `CreateDataPropertyOrThrow` is what
        // `Array.prototype.filter` uses to store its result, and a species object made
        // non-extensible by its own constructor must make that a `TypeError`
        // (`target-array-non-extensible`).
        // Note the `is_none()`: an already-present property may still be **redefined** on a
        // non-extensible object, and only *adding* one is refused (as Distinct from
        // `SetIntegrityLevel`, which prevents extensions and then redefines the existing
        // properties — testing extensibility before looking for the property made every
        // `Object.freeze` of an ordinary object refuse its own second step).
        if !object.is_extensible() && self.object_get_own_property(object, key)?.is_none() {
            return Ok(false);
        }
        // A *partial* descriptor names only some fields, so the ones it omits keep whatever
        // the property already has (§10.1.6.3 `ValidateAndApplyPropertyDescriptor` step 9:
        // an omitted field is left alone). Merging here rather than at each call site is
        // what lets `SetIntegrityLevel` pass `{ [[Configurable]]: false }` and still leave
        // the value and `enumerable` in place.
        //
        // The merge is a no-op when the property is absent: there is nothing to keep.
        let was_partial = property.descriptor_fields.is_some();
        let property = match property.descriptor_fields {
            None => property,
            Some(fields) => {
                let base = self.object_get_own_property(object, key)?;
                let mut merged = base.clone().unwrap_or_default();
                // §10.1.6.3 steps 9–11: the *kind* is decided by which fields the
                // descriptor names, and switching kind discards the other half —
                // `{set: f}` on a data property is an accessor with no getter, not a data
                // property whose `get` happens to be absent.
                let wants_accessor = fields.has_get() || fields.has_set();
                let wants_data = fields.has_value() || fields.has_writable();
                if wants_accessor {
                    merged.value = None;
                    merged.writable = false;
                    merged.getter = property.getter.clone();
                    merged.setter = property.setter.clone();
                } else if wants_data {
                    merged.getter = None;
                    merged.setter = None;
                    if fields.has_value() {
                        merged.value = property.value.clone();
                    }
                    if fields.has_writable() {
                        merged.writable = property.writable;
                    }
                }
                if fields.has_enumerable() {
                    merged.enumerable = property.enumerable;
                }
                if fields.has_configurable() {
                    merged.configurable = property.configurable;
                }
                merged.descriptor_fields = None;
                merged
            }
        };
        // §10.1.6.3 steps 5–8 `ValidateAndApplyPropertyDescriptor`, on the **merged**
        // descriptor. `define_property_on` runs the same check before it calls here, so an
        // ordinary object is already covered; what is *not* is the forwarding a proxy does
        // when it has no `defineProperty` trap (`target.[[DefineOwnProperty]](P, Desc)`
        // lands here directly, because `object_define_own_property` is `[[DefineOwnProperty]]`
        // spelled out). Without it, `Object.defineProperty(new Proxy(new String("str"), {}),
        // "0", {value: "x"})` rewrote a non-writable, non-configurable index — the target's
        // own define would have refused.
        //
        // Only partial descriptors are validated here. A whole `Property` passed by an
        // internal caller (`Property::data(…)`) carries attributes that say nothing about
        // what the descriptor "named", and those callers rely on the write landing.
        if was_partial && let Some(existing) = self.object_get_own_property(object, key)? {
            // Every branch below is gated on `!existing.configurable`: a *configurable*
            // property may be reshaped however the descriptor likes, which is why an
            // ordinary `{value: 2}` redefine of `{writable: false, configurable: true}`
            // must succeed. Testing only `writable` refused that and broke
            // `Object.defineProperty(funcProxy, "name", {value: "foo"})`.
            let same_kind = existing.is_accessor() == property.is_accessor();
            if !same_kind {
                // Step 4: a non-configurable property may not change kind.
                if !existing.configurable {
                    return Ok(false);
                }
            } else if existing.is_accessor() {
                // Step 6: an accessor's halves are its value.
                if !existing.configurable
                    && (!crate::builtins::same_accessor_half(&property.getter, &existing.getter)
                        || !crate::builtins::same_accessor_half(&property.setter, &existing.setter))
                {
                    return Ok(false);
                }
            } else if !existing.configurable && !existing.writable {
                // Step 7: a non-configurable *and* non-writable data property's value is
                // fixed, and it may not become writable again.
                if property.writable {
                    return Ok(false);
                }
                let current = existing.value.clone().unwrap_or(Value::Undefined);
                let requested = property.value.clone().unwrap_or(Value::Undefined);
                if !current.same_value(&requested) {
                    return Ok(false);
                }
            }
            // Step 8: `[[Configurable]]: false` is a one-way door, and `[[Enumerable]]`
            // is frozen with it.
            if !existing.configurable
                && (property.configurable || property.enumerable != existing.enumerable)
            {
                return Ok(false);
            }
        }
        // A host class that intercepts definitions owns the attributes of the properties it
        // defines: `_class`-style storage on the native side is the usual reason.
        if let Some(exotic) = object.exotic()
            && let Some(accepted) = exotic.define_own_property(self, object, key, &property)?
        {
            return Ok(accepted);
        }
        // An array index is stored in the element vector, which can hold a plain value and
        // nothing else. An accessor — or a data property with non-default attributes —
        // therefore has to live in the property table, and the element slot is blanked so
        // the table is what a read finds. Without this `Object.defineProperty(a, "0",
        // {get})` stored the accessor where no read ever looked, and the array kept
        // answering its old value.
        // An array's `length` is not stored in the property table, so defining it has to
        // run `ArraySetLength`: it truncates or extends the element vector and refuses a
        // value that is not a valid index. Without this `Object.defineProperty(a, "length",
        // {value: 1})` reported success and changed nothing.
        if key.as_str() == Some("length") && object.is_array() {
            // `{writable: false}` on `length` does not change the length, but it does make
            // it read-only — after which neither a later `{writable: true}` nor a store
            // past the end may succeed.
            if property.value.is_none() {
                if !object.length_writable() && property.writable {
                    return Ok(false);
                }
                object.set_length_writable(property.writable);
                return Ok(true);
            }
            if !object.length_writable() {
                return Ok(false);
            }
        }
        if key.as_str() == Some("length")
            && object.is_array()
            && let Some(value) = property.value.clone()
        {
            let requested = value.to_number();
            let valid = requested.is_finite()
                && requested >= 0.0
                && requested.fract() == 0.0
                && requested <= u32::MAX as f64;
            if !valid {
                return Err(self.range_error("invalid array length"));
            }
            // Truncating deletes the elements above the new length, and a non-configurable
            // one cannot be deleted: `Object.defineProperty(a, "3", {configurable: false})`
            // makes `a.length = 2` fail rather than quietly drop it.
            let current = object.array_length().unwrap_or(0);
            let requested = requested as usize;
            if requested < current && object.first_undeletable_at_or_above(requested).is_some() {
                // §10.4.2.4 `ArraySetLength` step 3.i.2: the refusal still applies
                // `[[Writable]]: false` when the descriptor asked for it — the length is
                // left at its old value but locked. Returning `false` alone left it
                // writable, which `verifyProperty` catches
                // (`defineProperties/15.2.3.7-6-a-164`).
                if property
                    .descriptor_fields
                    .is_some_and(|fields| fields.has_writable())
                    && !property.writable
                    && object.length_writable()
                {
                    object.set_length_writable(false);
                }
                return Ok(false);
            }
            object.array_set_length(self.heap, requested);
            return Ok(true);
        }
        let plain = property.writable
            && property.enumerable
            && property.configurable
            && !property.is_accessor();
        if let Some(index) = key.as_str().and_then(array_index)
            && object.is_array()
        {
            // Growing the array needs a writable `length`: after
            // `Object.defineProperty(a, "length", {writable: false})` a new index cannot
            // be added.
            if (index as usize) >= object.array_length().unwrap_or(0) && !object.length_writable() {
                return Ok(false);
            }
            if plain && property.value.is_some() {
                // An ordinary element: the vector is where a read looks first, so it has
                // to be the vector that changes — unless the index is too far out to be
                // worth a dense slot. `a[2**32 - 2] = 1` is legal and costs the reference
                // one property, because past its own limit it stores the index as an
                // ordinary key. Falling through to `define_key` below is the same choice,
                // and the alternative was worse: the store used to be *dropped* and the
                // length left at 0, which is a silent wrong answer.
                let value = property.value.clone().unwrap_or(Value::Undefined);
                object.delete_key_accounted(self.heap, key);
                if self.array_alloc(object.try_array_set(self.heap, index as usize, value))? {
                    return Ok(true);
                }
                // Past the dense limit the element lives in the table like any property.
                object.note_element_descriptor();
                self.prop_alloc(object.try_define_key(self.heap, key, property))?;
                // A sparse store past the dense limit still extends `length`, which is what
                // `a[a.length] = v` relies on — but only extends: shortening would delete
                // the sparse properties above the index, including this one.
                if index as usize + 1 > object.array_length().unwrap_or(0) {
                    object.array_set_length(self.heap, index as usize + 1);
                }
                return Ok(true);
            }
            // A non-plain element — an accessor, or an attribute that is not the default —
            // lives in the table while the slot becomes a hole. Recording it keeps every
            // later `a[i] = v` off the dense path, where the write would have shadowed the
            // descriptor: `Object.defineProperty(a, "0", {get(){…}}); a[0] = 1` used to
            // replace the accessor with a plain data property.
            object.note_element_descriptor();
            self.prop_alloc(object.try_define_key(self.heap, key, property))?;
            // The slot stays, so `length` does not shrink; a hole is not an element, so
            // the table entry is now what a read finds.
            self.array_alloc(object.try_array_set(self.heap, index as usize, Value::Hole))?;
            // `ArraySetLength` step 2 of `OrdinaryDefineOwnProperty`'s index branch —
            // `length = index + 1` — applies whatever the descriptor's *attributes* are,
            // not just to a plain one: `Object.defineProperty(a, 4294967294, {value: 100})`
            // makes `a.length` 4294967295 (`defineProperty/15.2.3.6-4-183`).
            if index as usize + 1 > object.array_length().unwrap_or(0) {
                object.array_set_length(self.heap, index as usize + 1);
            }
            return Ok(true);
        }
        self.prop_alloc(object.try_define_key(self.heap, key, property))?;
        Ok(true)
    }

    /// Build a proxy object over `target`, with its traps read from `handler`.
    pub fn new_proxy(&self, target: Gc<JsObject>, handler: Value) -> Gc<JsObject> {
        match self.try_new_proxy(target, handler) {
            Ok(object) => object,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_proxy`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_proxy(
        &self,
        target: Gc<JsObject>,
        handler: Value,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        JsObject::try_proxy(self.heap, target, handler)
    }

    /// The `revoke` function for a proxy's slots.
    pub fn new_revoker(&self, slots: crate::object::ProxyRef) -> Gc<JsObject> {
        match self.try_new_revoker(slots) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_revoker`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_revoker(
        &self,
        slots: crate::object::ProxyRef,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let revoke = JsObject::try_function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::Revoker(slots),
        )?;
        // §27.2.1.2 `Proxy.revocable` steps 6–7: the revoker is built with `length` 0 and
        // `name` `""`, and both are **own** properties, `length` first. Leaving them to be
        // inherited from `Function.prototype` reads the same but fails the three cases that
        // check the own-property list (`revocation-function-{length,name,property-order}`).
        revoke.define("length", Property::name_or_length(Value::Int(0)));
        revoke.define("name", Property::name_or_length(self.try_string("")?));
        Ok(revoke)
    }

    /// A new array.
    pub fn new_array(&self, elements: Vec<Value>) -> Gc<JsObject> {
        match self.try_new_array(elements) {
            Ok(array) => array,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_array`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_array(&self, elements: Vec<Value>) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        JsObject::try_array_from_elements(self.heap, Some(self.realm.array_proto.clone()), elements)
    }

    /// A new native function object.
    ///
    /// The observable `name` and `length` are installed as properties here, which is
    /// what `Function.prototype.name` and `.length` read; nothing else stores them,
    /// so `f.name = "x"` behaves like the writable property it is.
    /// A native constructor that builds its own instance after validating its arguments.
    ///
    /// `new` hands it `this = undefined` rather than a pre-made object, so any argument
    /// check runs before `new.target.prototype` is read.
    pub fn new_native_ctor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: NativeFn,
    ) -> Gc<JsObject> {
        match self.try_new_native_ctor(name, length, func) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_native_ctor`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_native_ctor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: NativeFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function = JsObject::try_function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::Native {
                func,
                own_instance: true,
            },
        )?;
        function.set_constructible(true);
        function.define(
            "length",
            Property::name_or_length(Value::Int(length as i32)),
        );
        function.define("name", Property::name_or_length(self.try_string(name)?));
        Ok(function)
    }

    /// A native constructor that lets `new` build the instance first.
    ///
    /// The ordinary case for a built-in constructor: `new Array(3)` has no argument
    /// validation that must precede reading `new.target.prototype`, so the object can be
    /// created before the implementation runs. Distinct from [`Interp::new_native`],
    /// which makes a *method* and therefore not a constructor at all.
    pub fn new_native_constructor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: NativeFn,
    ) -> Gc<JsObject> {
        match self.try_new_native_constructor(name, length, func) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_native_constructor`], answering an error when a box cannot be
    /// allocated.
    #[doc(hidden)]
    pub fn try_new_native_constructor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: NativeFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function = self.try_new_native(name, length, func)?;
        function.set_constructible(true);
        Ok(function)
    }

    /// A new host function object: a native closure that carries its own state.
    ///
    /// Same observable surface as [`Interp::new_native`] — `name`, `length` and, for a
    /// constructor, `prototype` — but the body is a closure, so it can hold an open-file
    /// table or a timer queue. See [`crate::object::HostFn`] for the one rule that makes
    /// this safe: the closure must not capture a `Gc`.
    pub fn new_host_function(
        &self,
        name: impl Into<String>,
        length: u32,
        func: crate::object::HostFn,
    ) -> Gc<JsObject> {
        match self.try_new_host_function(name, length, func) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_host_function`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_host_function(
        &self,
        name: impl Into<String>,
        length: u32,
        func: crate::object::HostFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        self.new_host_inner(name.into(), length, func, false)
    }

    /// A host constructor: `new` hands it `this = undefined`, so it validates its
    /// arguments before building an instance, exactly like [`Interp::new_native_ctor`].
    pub fn new_host_ctor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: crate::object::HostFn,
    ) -> Gc<JsObject> {
        match self.try_new_host_ctor(name, length, func) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_host_ctor`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_host_ctor(
        &self,
        name: impl Into<String>,
        length: u32,
        func: crate::object::HostFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function = self.new_host_inner(name.into(), length, func, true)?;
        function.set_constructible(true);
        // A constructor needs a `prototype` for `new` and for `instanceof`; the body
        // installs its own methods on it, so it starts as a plain object.
        let proto = JsObject::try_ordinary(self.heap, Some(self.realm.object_proto.clone()))?;
        function.define(
            "prototype",
            Property {
                value: Some(Value::Object(proto)),
                writable: true,
                enumerable: false,
                configurable: false,
                ..Property::default()
            },
        );
        Ok(function)
    }

    fn new_host_inner(
        &self,
        name: String,
        length: u32,
        func: crate::object::HostFn,
        own_instance: bool,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function = JsObject::try_function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::Host {
                func: std::rc::Rc::new(std::cell::RefCell::new(func)),
                own_instance,
            },
        )?;
        function.define(
            "length",
            Property::name_or_length(Value::Int(length as i32)),
        );
        function.define("name", Property::name_or_length(self.try_string(name)?));
        Ok(function)
    }

    /// A callable object with the `length`/`name` a built-in function has, in that order.
    ///
    /// The order is observable: `Object.getOwnPropertyNames(f)` is `["length", "name"]` and
    /// `Promise/all/resolve-element-function-property-order` asserts exactly that adjacency.
    /// [`JsObject::function`] defines neither, which is why every capability helper built
    /// with it reported no own `length` and no own `name` at all.
    ///
    /// The attributes are the spec's for a built-in: not writable, not enumerable,
    /// configurable.
    pub fn builtin_function(&self, name: &str, length: u32, callable: Callable) -> Gc<JsObject> {
        match self.try_builtin_function(name, length, callable) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::builtin_function`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_builtin_function(
        &self,
        name: &str,
        length: u32,
        callable: Callable,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function =
            JsObject::try_function(self.heap, Some(self.realm.function_proto.clone()), callable)?;
        function.define(
            "length",
            Property::name_or_length(Value::Int(length as i32)),
        );
        function.define("name", Property::name_or_length(self.try_string(name)?));
        Ok(function)
    }

    /// A new native function object.
    pub fn new_native(&self, name: impl Into<String>, length: u32, func: NativeFn) -> Gc<JsObject> {
        match self.try_new_native(name, length, func) {
            Ok(function) => function,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_native`], answering an error when a box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_native(
        &self,
        name: impl Into<String>,
        length: u32,
        func: NativeFn,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let function = JsObject::try_function(
            self.heap,
            Some(self.realm.function_proto.clone()),
            Callable::Native {
                func,
                own_instance: false,
            },
        )?;
        // `length` before `name`: `FunctionCreate` sets `[[ParameterCount]]` first, and
        // `Object.getOwnPropertyNames` reports insertion order, so the reference lists
        // `length,name` and this listed `name,length`. A bytecode function already gets it
        // the right way round; only native ones were built backwards.
        function.define(
            "length",
            Property::name_or_length(Value::Int(length as i32)),
        );
        function.define("name", Property::name_or_length(self.try_string(name)?));
        Ok(function)
    }

    /// A new bound function.
    pub fn new_bound(
        &mut self,
        target: Value,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Gc<JsObject>> {
        // §10.4.1.3 BoundFunctionCreate: a bound function has `[[Call]]` because it was
        // made by calling `bind`, and `[[Construct]]` exactly when its target has one.
        // `new (function(){}.bind(null))()` works; `new (()=>{}).bind(null)()` does not.
        //
        // Its prototype is the target's `[[GetPrototypeOf]]`, not always
        // `Function.prototype`: a bound function made from an instance of a `Function`
        // subclass still inherits that subclass's prototype, and a target whose prototype
        // was set to `null` produces a bound function whose prototype is `null` too.
        let constructible = target
            .as_object()
            .is_some_and(|target| target.is_constructor());
        let proto = match target.as_object() {
            Some(object) => self.object_prototype_of(object)?,
            None => Some(self.realm.function_proto.clone()),
        };
        let bound = JsObject::function(self.heap, proto, Callable::Bound { target, this, args });
        bound.set_constructible(constructible);
        Ok(bound)
    }

    /// A new reference cell.
    pub fn new_cell(&self, value: Value) -> Gc<Cell> {
        match self.try_new_cell(value) {
            Ok(cell) => cell,
            Err(_) => out_of_memory_abort::<Gc<Cell>>(),
        }
    }

    /// [`Interp::new_cell`], answering an error when the box cannot be allocated.
    #[doc(hidden)]
    pub fn try_new_cell(&self, value: Value) -> Result<Gc<Cell>, js_gc::GcAllocError> {
        Gc::try_new(self.heap, Cell::new(value))
    }

    // -- running ------------------------------------------------------------

    /// Evaluate `code` as a script body and return its completion value.
    /// Compile and run `source` for the engine's own use, returning its completion value.
    ///
    /// This is how a builtin can be written in JavaScript: [`crate::builtins::from_async`]
    /// needs to be a real async function, and the engine already runs those as coroutines,
    /// so compiling the algorithm is cheaper than rebuilding a coroutine by hand.
    ///
    /// Differences from [`Self::eval_in_global`], both deliberate:
    ///
    /// * It does **not** drain the microtask queue. Install runs while the realm is still
    ///   being built, and the source is an IIFE that only constructs a closure, so there
    ///   is nothing to drain — and draining here would run script-queued jobs in the
    ///   middle of `install`.
    /// * It reports a syntax error as an `InternalError` throw rather than as the usual
    ///   `SyntaxError` with a position: a malformed builtin source is this crate's bug,
    ///   and it should not look like the user wrote something wrong.
    pub fn eval_builtin_source(&mut self, source: &str) -> JsResult<Value> {
        let program = match js_parse::parse_script_fallible(source) {
            Ok(program) => program,
            Err(js_parse::ParseFail::Syntax(error)) => {
                let message = format!("builtin source does not parse: {error}");
                return Err(Signal::Throw(self.make_error("InternalError", &message)));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        let mut code = match js_compile::compile_script_with_source_fallible(&program, source) {
            Ok(code) => code,
            Err(js_parse::ParseFail::Syntax(error)) => {
                let message = format!("builtin source does not compile: {}", error.message);
                return Err(Signal::Throw(self.make_error("InternalError", &message)));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        // The frame has to name something, and `<builtin>` is what a stack trace through
        // this code should say.
        code.set_filename("<builtin>");
        let compiled = self.box_alloc(Gc::try_new(self.heap, CompiledCode::new(code)))?;
        let closure_vars = compiled.code.closure_vars.clone();
        let env = self.global_env(&closure_vars)?;
        let this = Value::Object(self.realm.global.clone());
        self.execute(compiled, env, this, Vec::new(), Value::Undefined)
    }

    /// Run a builtin whose source was compiled at build time.
    ///
    /// This is [`Self::eval_builtin_source`] with the parse and the compile already done by
    /// `scripts/gen-builtin-bytecode.py`. Those two steps used to run on *every process
    /// start*: the JavaScript builtins are ~19 KB of source, and compiling them was 79% of
    /// `qjs -e '1+1'`'s instructions (docs/m12-plan.md, 指纹 D 续 2).
    ///
    /// The blob is versioned bytecode, so a blob from another compiler version is a loud
    /// internal error rather than a misread instruction stream. That can only happen if the
    /// checked-in blob is stale, which `scripts/gen-builtin-bytecode.py --check` catches
    /// first — but a build step is not a law, so it is reported here too.
    ///
    /// Everything else is identical to the source path: `<builtin>` as the file name (a
    /// stack trace through the code says it, and `Function.prototype.toString` answers
    /// `[native code]`), no microtask drain, and the completion value returned.
    pub fn eval_builtin_bytecode(&mut self, bytes: &[u8]) -> JsResult<Value> {
        let code = match js_compile::serialize::deserialize(bytes) {
            Ok(code) => code,
            Err(error) => {
                let message = format!("builtin bytecode is unusable: {error}");
                return Err(Signal::Throw(self.make_error("InternalError", &message)));
            }
        };
        debug_assert_eq!(
            code.filename.as_deref(),
            Some("<builtin>"),
            "a builtin blob must name `<builtin>`: a stack trace and \
             `Function.prototype.toString` both read it"
        );
        let compiled = self.box_alloc(Gc::try_new(self.heap, CompiledCode::new(code)))?;
        let closure_vars = compiled.code.closure_vars.clone();
        let env = self.global_env(&closure_vars)?;
        let this = Value::Object(self.realm.global.clone());
        self.execute(compiled, env, this, Vec::new(), Value::Undefined)
    }

    /// Run an already-parsed script and drain the microtasks it queued.
    ///
    /// The drain is what lets an `async` function's body advance past its first `await`
    /// before the host sees the result: nothing else pumps the job queue.
    pub fn run_script(&mut self, code: CompiledFunction) -> JsResult<Value> {
        let this = Value::Object(self.realm.global.clone());
        self.run_script_with_this(code, this)
    }

    /// [`Interp::run_script`] with an explicit receiver — the C API's `JS_EvalThis`.
    ///
    /// The reference evaluates a global script with whatever `this_obj` the host passed, and
    /// it does so on the *script* path, not on the direct-eval one: a top-level `class` is
    /// script-scoped there, and `var` becomes a global. Sharing `run_script` guarantees that,
    /// where reusing the eval path made `JS_EvalThis` leave the variable environment in a
    /// state the next script evaluation tripped over.
    pub fn run_script_with_this(&mut self, code: CompiledFunction, this: Value) -> JsResult<Value> {
        let compiled = self.box_alloc(Gc::try_new(self.heap, CompiledCode::new(code)))?;
        let closure_vars = compiled.code.closure_vars.clone();
        let env = self.global_env(&closure_vars)?;
        let callee = Value::Undefined;
        let result = self.execute(compiled, env, this, Vec::new(), callee)?;
        // The script is done, so the microtasks it queued run before the host sees the
        // result. Without this an `async` function's body would never advance past its
        // first `await`, because nothing else drains the queue.
        self.drain_jobs()?;
        Ok(result)
    }

    /// Compile and run `source` in global scope, returning its completion value.
    ///
    /// This is what `eval` and `new Function` use. Running it as a script means it
    /// sees the global object and nothing else, which is right for `eval("1+1")` and
    /// for a `Function` body; a *direct* eval that reads a local variable would need
    /// the compiler to hand its variable environment over, which is not implemented.
    pub fn eval_in_global(&mut self, source: &str) -> JsResult<Value> {
        self.eval_in_global_named(source, EVAL_FILE, false, true)
    }

    /// `std.evalScript(source)`: the same evaluation, reported under its own file name.
    ///
    /// The reference names the two separately — `eval` shows `<input>`, `std.evalScript`
    /// shows `<evalScript>` — and the name is visible in every stack trace that passes
    /// through the code, so they cannot share one constant.
    pub fn eval_script_in_global(&mut self, source: &str, barrier: bool) -> JsResult<Value> {
        // *Not* an eval body: `evalScript` evaluates a global script, so its top-level
        // `let`/`const`/`class` are global lexical bindings that outlive the call — which
        // is exactly what `global-code/script-decl-lex*` assert.
        self.eval_in_global_named(source, EVAL_SCRIPT_FILE, barrier, false)
    }

    /// Evaluate `source` as a global script, reported under `file`.
    ///
    /// `barrier` marks the call as a separate evaluation for stack-trace purposes, which is
    /// what `std.evalScript` asks for. Public because the C API's `JS_Eval` needs to reach it
    /// from inside a C callback, where the interpreter is the running one rather than a
    /// context's own.
    pub fn eval_in_global_named(
        &mut self,
        source: &str,
        file: &str,
        barrier: bool,
        is_eval: bool,
    ) -> JsResult<Value> {
        // Marked for the duration, so `declare_var_global` knows a `var` from here is an
        // eval-created global binding — configurable, unlike a script's own `var`. Only a
        // real `eval` counts: `std.evalScript` evaluates a *script*, and §16.1.7's
        // `CreateGlobalVarBinding` for one is non-configurable
        // (`global-code/script-decl-{var,func}` inspect exactly that difference).
        if is_eval {
            self.eval_depth += 1;
        }
        if barrier {
            let depth = self.frames.len();
            self.trace_barriers.push(depth);
        }
        let result = self.eval_in_global_inner(source, file, is_eval);
        if barrier {
            self.trace_barriers.pop();
        }
        if is_eval {
            self.eval_depth -= 1;
        }
        result
    }

    fn eval_in_global_inner(&mut self, source: &str, file: &str, is_eval: bool) -> JsResult<Value> {
        self.compiling_eval_body = is_eval;
        let compiled = self.compile_global_script(source, file, false);
        self.compiling_eval_body = false;
        let compiled = compiled?;
        let strict = compiled.strict;
        self.run_eval_script(compiled, strict)
    }

    /// `JS_EvalThis`: compile `source` as a script and run it with the caller's receiver.
    ///
    /// Compiling is `parse_script` + `compile_script` — the script grammar, not the eval one,
    /// because that is what the reference's `JS_EVAL_TYPE_GLOBAL` means: a top-level `class`
    /// is script-scoped, `var` becomes a global, and the body is not confined the way a
    /// direct eval's is.
    pub fn eval_script_with_this(
        &mut self,
        source: &str,
        file: &str,
        this: Value,
    ) -> JsResult<Value> {
        let program = match js_parse::parse_script_fallible(source) {
            Ok(program) => program,
            Err(js_parse::ParseFail::Syntax(error)) => {
                return Err(Signal::Throw(self.syntax_error_at(
                    file,
                    error.span.start.line,
                    error.span.start.column,
                    &error.message,
                )));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        let mut compiled = match js_compile::compile_script_fallible(&program) {
            Ok(compiled) => compiled,
            Err(js_parse::ParseFail::Syntax(error)) => {
                return Err(Signal::Throw(self.syntax_error_at(
                    file,
                    error.span.start.line,
                    error.span.start.column,
                    &error.message,
                )));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        compiled.set_filename(file);
        self.run_script_with_this(compiled, this)
    }

    /// Parse and compile `source` as a global script, without running it.
    ///
    /// Split out so [`Interp::eval_in_global_async`] can report a syntax error as a throw —
    /// before a promise exists to reject — while still evaluating in the same eval context
    /// (direct-eval strictness, `new.target`, `super`).
    fn compile_global_script(
        &mut self,
        source: &str,
        file: &str,
        async_body: bool,
    ) -> JsResult<CompiledFunction> {
        // Nothing of the caller's is inherited by an *indirect* eval: `(0, eval)('super.x')`
        // and `(0, eval)('arguments')` are both `SyntaxError`s because there is no caller
        // context at all. The site is what tells the two apart — an indirect call leaves no
        // site behind, since only a bare `eval(...)` is recorded.
        let site = self.eval_site_at_cursor();
        // Strictness follows the same rule, and it is *not* a detail: §19.2.1.1 step 4
        // makes the eval code strict when the caller is strict **and the call is direct**.
        // So `var s = eval; s("var eval;")` called from strict code is sloppy — legal —
        // while `eval("var eval;")` there is a `SyntaxError`
        // (`statements/variable/12.2.1-*-s`). Inheriting unconditionally rejected the
        // indirect form. A `"use strict"` prologue in the source still works either way:
        // the parser reads the directive itself, which is how a script becomes strict.
        let strict = site.is_some() && self.current_strict();
        // `eval` runs in the caller's function context, so `new.target` is legal here
        // even though the source is a bare script — and so is `super.x` when the caller
        // is a method. The eval'd code has no `[[HomeObject]]` of its own; it reads the
        // caller's, which is what `special_object 4` already does.
        let private = site
            .map(|site| site.private_names.clone())
            .unwrap_or_default();
        let context = js_parse::EvalContext {
            // What the eval'd source may write is decided **lexically** by the function the
            // call site sits in, not by the frames on the stack at run time: the two agree
            // for ordinary code but not for the shapes that matter here. An arrow borrows
            // all three capabilities from the function it was written in, and an escaped
            // closure has that function nowhere on the stack; a `with`, a callback or a
            // getter called from inside a method has an unrelated frame there. The
            // compiled function therefore carries the answers
            // ([`Function::new_target_allowed`] and friends) and this reads them.
            //
            // A **global** eval has none of them, and an *indirect* one has no caller at
            // all — `site` is `None` for both, since only a bare `eval(...)` callee leaves
            // a site behind.
            in_method: site.is_some()
                && self
                    .eval_caller_function()
                    .is_some_and(|code| code.super_allowed),
            in_derived_constructor: site.is_some()
                && self
                    .eval_caller_function()
                    .is_some_and(|code| code.super_call_allowed),
            // Private names are lexically scoped, so a direct `eval` inside a class body
            // can see them; see `Interp::eval_private_names`.
            private_names: private.iter().map(|entry| entry.name.clone()).collect(),
            arguments_allowed: site.is_none_or(|site| site.arguments_allowed),
            // §19.2.1.1 asks the *caller's* function for `new.target`, and a script or
            // module body is not one: at the top level `eval('new.target')` is a
            // `SyntaxError`, not `undefined` (`eval-code/direct/new.target`).
            new_target_allowed: site.is_some()
                && self
                    .eval_caller_function()
                    .is_some_and(|code| code.new_target_allowed),
        };
        // The same three answers go to the *compiler*, so they land on the eval body's own
        // [`Function`]. That is what lets a nested eval inherit them again: the inner call's
        // caller is this eval body, which has no source position for `eval_site_at_cursor` to
        // consult, only these flags (`staging/sm/class/newTargetEval`).
        let capabilities = js_compile::EvalCapabilities {
            new_target_allowed: context.new_target_allowed,
            super_allowed: context.in_method,
            super_call_allowed: context.in_derived_constructor,
        };
        // A *global* eval is not a function body: `new.target` and `super` are out of
        // reach there. Its `{async: true}` form differs in the other direction — the body
        // may `await` — so the two flags are independent and the reference sets both from
        // the eval type rather than from the caller.
        let parsed = if async_body {
            js_parse::parse_suspensible_global_eval_fallible(source, strict)
        } else {
            js_parse::parse_eval_script_in_fallible(source, strict, context)
        };
        let program = match parsed {
            Ok(program) => program,
            Err(js_parse::ParseFail::Syntax(error)) => {
                // The message is bare: the position lives in `fileName`,
                // `lineNumber`, `columnNumber` and the stack frame above, which is where
                // the reference puts it. An `invalid source: L:C: ` prefix made
                // `e.message` differ from the reference while the stack already agreed.
                return Err(Signal::Throw(self.syntax_error_at(
                    file,
                    error.span.start.line,
                    error.span.start.column,
                    &error.message,
                )));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        let is_eval_body = self.compiling_eval_body;
        let mut compiled = match js_compile::compile_eval_with_private_source_fallible(
            &program,
            &private,
            async_body,
            is_eval_body,
            capabilities,
            Some(source),
        ) {
            Ok(compiled) => compiled,
            // A construct the compiler does not handle yet is reported the same way a
            // parse error is: it happens before anything runs, so the trace is the
            // position in the source followed by the caller.
            Err(js_parse::ParseFail::Syntax(error)) => {
                return Err(Signal::Throw(self.syntax_error_at(
                    file,
                    error.span.start.line,
                    error.span.start.column,
                    &error.message,
                )));
            }
            Err(js_parse::ParseFail::OutOfMemory) => return Err(self.out_of_memory()),
        };
        compiled.set_filename(file);
        Ok(compiled)
    }

    /// The private names the code at the current position can see, innermost first.
    ///
    /// Private names are lexically scoped (§15.10.2 `AllPrivateIdentifiersValid`), and a
    /// direct `eval` runs inside its caller's scope, so
    /// `class C { #m = 44; f() { return eval("this.#m") } }` is legal. The names belong to the
    /// *call site's* compilation unit, so they are recorded on the `EvalSite` and read back
    /// here rather than being derivable from the eval'd source.
    ///
    /// An indirect `eval` gets nothing: `(0, eval)("this.#m")` outside a class is a
    /// `SyntaxError`, and an indirect call leaves no site behind, which is exactly the test
    /// [`Interp::run_eval_script`] uses for "direct".
    fn eval_site_at_cursor(&self) -> Option<&js_compile::bytecode::EvalSite> {
        let frame = self.frames.last()?;
        let (line, column) = frame
            .bytecode
            .code
            .code
            .position_at(frame.at as u32)
            .unwrap_or_default();
        // The nearest site at or before the current position: the recorded position of the
        // `call` instruction is the callee's, which sits a few columns inside the call
        // expression the compiler recorded, so an exact match would never be found.
        if self.eval_indirect_calls > 0 {
            return None;
        }
        frame
            .bytecode
            .code
            .code
            .eval_sites
            .iter()
            .filter(|site| {
                (site.line, site.column) <= (line, column)
                    && (line, column) <= (site.end_line, site.end_column)
            })
            .max_by_key(|site| (site.line, site.column))
    }

    /// Run an `eval`'d script in the caller's scope.
    ///
    /// Three things have to come from the calling frame, because the eval'd code is a
    /// script and would otherwise see only the global object:
    ///
    /// * `this`, so `f.call(1, "this")` evaluates to `1`;
    /// * `arguments`, exposed as a binding of the eval's own scope, so
    ///   `f("arguments.length", 1)` sees the caller's arguments;
    /// * a fresh variable environment for `var`, so a strict `eval` does not leak
    ///   `eval("var v = 1")` into the global object.
    ///
    /// Locals of the calling function are *not* reachable: that needs the compiler to
    /// hand its variable environment over, which this milestone does not do.
    fn run_eval_script(&mut self, code: CompiledFunction, code_strict: bool) -> JsResult<Value> {
        // `this` and `arguments` come from the innermost frame only — those are not
        // lexical — while the name bindings come from the whole chain of frames, part
        // of it being ordinary scope resolution.
        // An arrow has no `this` of its own, so an `eval` inside one inherits the
        // enclosing function's receiver — the lexical `this` the arrow was compiled to
        // read from its closure.
        // `this` and `arguments` come from the innermost *non-arrow* frame, but the
        // variable environment is the innermost frame of all: an arrow's own body is where
        // `var`s declared by an `eval` inside it belong.
        let caller_index = self
            .frames
            .iter()
            .rposition(|frame| !frame.bytecode.code.code.is_arrow)
            .or_else(|| self.frames.len().checked_sub(1));
        // Where `this` comes from, which is a narrower question: an eval body has no `this`
        // of its own, so a **nested** eval must look past its caller's frame to the function
        // that owns one. Without this the inner eval bound a fresh cell holding the
        // `undefined` receiver `run_eval_script` passes, instead of the caller's
        // pending-or-initialised `this`
        // (`staging/sm/class/derivedConstructorArrowEvalNestedSuperCall`).
        let this_index = self
            .frames
            .iter()
            .rposition(|frame| {
                !frame.bytecode.code.code.is_arrow && !frame.bytecode.code.code.is_script_body
            })
            .or(caller_index);
        let env_index = self.frames.len().checked_sub(1);
        // Only `this` is inherited from the frame. The passed values used to be copied out
        // here to build a synthetic `arguments` array; the eval now reads the caller's own
        // arguments object through its binding, so the copy is gone.
        //
        // A **class constructor** keeps `this` in a local, not in the receiver: a derived
        // one starts in the dead zone and only gets a value when `super()` returns, and
        // its `super()` *replaces* whatever `construct` put in the frame. Reading the
        // receiver there handed the eval a different object from the one the constructor
        // is working on — `eval("this") === this` was false and the object was empty, so a
        // property the parent set on the real `this` was invisible
        // (`staging/sm/class/derivedConstructorArrowEvalGetThis.js`). Before `super()`
        // runs the local holds `Uninitialized`, which is exactly the `ReferenceError` the
        // caller itself would get, so the local is the answer in both phases.
        let this = match this_index {
            Some(index) => match self.frames.get(index).and_then(constructor_this_local) {
                Some(local) => self
                    .read_eval_binding(&EvalBinding {
                        name: "this".to_string(),
                        frame: self.frames.len() - 1,
                        slot: EvalSlot::Local,
                        index: local,
                        read_only: 0,
                    })
                    .unwrap_or(Value::Undefined),
                None => self.frame_this(index),
            },
            // No frame at all: the eval is running at the top level, so there is
            // nothing to inherit and the global receiver is right.
            None => Value::Object(self.realm.global.clone()),
        };
        // Innermost frame first, so the first binding found for a name is the one that
        // shadows the rest. A script frame (`<eval>`) contributes nothing.
        let mut bindings: Vec<EvalBinding> = Vec::new();
        // The calling function's own bindings, resolved by the compiler at the call
        // site. That table is the only reliable answer when a name is declared twice in
        // sibling scopes: the flat scan below cannot tell which `i` a `for (let i …)`
        // body means, and guessing by declaration order picks the wrong one as soon as
        // two loops in a row use the same name.
        // Only a *direct* eval sees the caller's scope. The compiler records a site for
        // every direct call — a bare `eval(...)` callee — so finding one at the current
        // position is the test: `(0, eval)(...)` and `f.call(null, ...)` resolve the
        // callee to a value first and leave no site behind.
        let mut direct = false;
        let mut resolved_here = false;
        if self.eval_indirect_calls == 0
            && let Some(frame) = self.frames.last()
        {
            let (line, column) = frame
                .bytecode
                .code
                .code
                .position_at(frame.at as u32)
                .unwrap_or_default();
            // The nearest site at or before the current position, not an exact match:
            // the recorded position of the `call` instruction is the callee's, which
            // sits a few columns inside the call expression the compiler recorded. A
            // site is unique per call, so "the closest one behind us" identifies it.
            if let Some(site) = frame
                .bytecode
                .code
                .code
                .eval_sites
                .iter()
                .filter(|site| {
                    (site.line, site.column) <= (line, column)
                        && (line, column) <= (site.end_line, site.end_column)
                })
                .max_by_key(|site| (site.line, site.column))
            {
                direct = true;
                resolved_here = true;
                for binding in &site.bindings {
                    // A forwarded binding lives in *this* frame's closure, so it survives
                    // the frame that declared it; see `EvalVisible::captured`.
                    if binding.captured {
                        let here = self.frames.len() - 1;
                        let matched = self.frames.get(here).is_some_and(|frame| {
                            frame
                                .bytecode
                                .code
                                .code
                                .closure_vars
                                .get(binding.index as usize)
                                .is_some_and(|closure| closure.name == binding.name)
                        });
                        // The compiler forwards through its own static parent chain, which
                        // a synthetic function (a class field initialiser or static block)
                        // does not share with its run-time one. A mismatched entry falls
                        // back to the by-name scan below rather than reading a cell that
                        // belongs to something else.
                        if matched {
                            bindings.push(EvalBinding {
                                name: binding.name.clone(),
                                frame: here,
                                slot: EvalSlot::Captured,
                                index: binding.index as usize,
                                // The closure entry knows `is_const` but not whether the
                                // name was a named function expression's, and the declaring
                                // frame's variable table is out of reach, so the compiler
                                // carries the distinction along.
                                read_only: binding.read_only,
                            });
                        }
                        continue;
                    }
                    // An enclosing function's frame sits `owner` levels below the one
                    // running the call.
                    let Some(frame) = self.frames.len().checked_sub(1 + binding.owner as usize)
                    else {
                        continue;
                    };
                    // The arithmetic above only holds when the *dynamic* call chain is the
                    // compiler's static one, which it is not for a synthetic function: a
                    // class field initialiser is called by the constructor, so its enclosing
                    // frame at run time is the constructor and not the frame the site was
                    // compiled in. The slot is therefore only believed when it still names
                    // what the compiler said it did; otherwise the by-name scan below finds
                    // the binding in the frame that really has it — which is how
                    // `class C { #m = 44; v = eval("this.#m") }` gets the symbol from the
                    // script's class scope (`private-field-visible-to-direct-eval-on-
                    // initializer`).
                    let names_match = self.frames.get(frame).is_some_and(|owner| {
                        let table = if binding.is_arg {
                            &owner.bytecode.code.code.args
                        } else {
                            &owner.bytecode.code.code.vars
                        };
                        table
                            .get(binding.index as usize)
                            .is_some_and(|def| def.name == binding.name)
                    });
                    if !names_match {
                        continue;
                    }
                    bindings.push(EvalBinding {
                        name: binding.name.clone(),
                        frame,
                        slot: if binding.is_arg {
                            EvalSlot::Arg
                        } else {
                            EvalSlot::Local
                        },
                        index: binding.index as usize,
                        // A binding reached through its own frame still has its
                        // declaration in hand, so the read-only answer is looked up there.
                        read_only: 0,
                    });
                }
            }
        }
        // Only a *direct* eval resolves names in the caller's environment. An indirect
        // eval runs in the global environment (§19.2.1.1 step 2: `varEnv` and `lexEnv`
        // are the global environment record), so none of the caller's frames are
        // visible — not the innermost one, not any enclosing one.
        //
        // Collecting them unconditionally made every `indirect/global-env-rec*` case
        // answer the caller's local instead of the global: `function inner(){ var g =
        // "local"; return (0, eval)("g"); }` answered `"local"`, and the `-with`/`-catch`
        // variants saw through the `with`/`catch` scopes for the same reason.
        let caller_frames = if direct {
            (0..self.frames.len()).rev().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for frame_index in caller_frames {
            // Skip the innermost frame's flat scan when the compiler already answered
            // for it; an enclosing frame still needs one, because the eval resolves
            // those names dynamically.
            if resolved_here && frame_index == self.frames.len() - 1 {
                continue;
            }
            let frame = &self.frames[frame_index];
            for (index, arg) in frame.bytecode.code.code.args.iter().enumerate() {
                bindings.push(EvalBinding {
                    name: arg.name.clone(),
                    frame: frame_index,
                    slot: EvalSlot::Arg,
                    index,
                    read_only: 0,
                });
            }
            for (index, local) in frame.bytecode.code.code.vars.iter().enumerate() {
                bindings.push(EvalBinding {
                    name: local.name.clone(),
                    frame: frame_index,
                    slot: EvalSlot::Local,
                    index,
                    read_only: 0,
                });
            }
        }
        let mut seen = BTreeSet::new();
        bindings.retain(|binding| seen.insert(binding.name.clone()));

        // The caller's `arguments`, as an array-like. Reading `length` and the indexed
        // elements is all the spec's ordinary uses need.
        //
        // The caller's **real** object when it has one. Synthesising a fresh array here
        // made `eval("arguments") === arguments` false and reported `[object Array]`
        // instead of `[object Arguments]`, so a strict eval's `arguments[0] = 17` mutated a
        // copy and the caller's parameter linkage was invisible
        // (`staging/sm/Function/strict-arguments.js`). A local `arguments` binding is
        // exactly the case where the caller has one — `eval` sees the calling
        // environment's `arguments` binding, whether it holds the implicit object or a
        // `var arguments` the script wrote itself.
        let caller_arguments = caller_index.and_then(|index| {
            let binding = bindings.iter().find(|binding| {
                binding.name == "arguments"
                    && binding.frame == index
                    && matches!(binding.slot, EvalSlot::Local | EvalSlot::Captured)
            })?;
            self.read_eval_binding(binding)
        });
        // No such binding, then `arguments` is simply not in scope for the eval — which is
        // what makes `eval("arguments")` at the top level a `ReferenceError` rather than a
        // freshly built empty array.
        let arguments = caller_arguments;

        // Only a *strict* eval gets a variable environment of its own. A sloppy one
        // declares its `var`s in the caller's — which for a top-level eval is the global
        // object, so `eval("var gv=1")` leaves `gv` globally visible. Deciding this on
        // strictness alone is the spec's rule; getting it wrong made every sloppy `var`
        // vanish into a scope nobody reads back from.
        // An **indirect** eval's `lexEnv` is the global environment record, so a scope
        // belonging to an enclosing *direct* eval is not in it either. This stack outlives
        // one eval, which is why the flag has to hide it rather than just not push:
        // `eval("var o = 'str2'; (0, eval)('o')")` must answer the global `o`, not the
        // enclosing eval's (`indirect/global-env-rec-eval`). Taken aside and put back so
        // the enclosing eval still sees its own variables afterwards.
        //
        // This runs **before** the `push` below, so an indirect eval that is itself strict
        // keeps the fresh scope it is about to get — taking the stack afterwards would hide
        // its own variables too, and `(0, eval)('"use strict"; var x = 1; x')` would lose
        // them.
        let hidden_scopes = if direct {
            Vec::new()
        } else {
            std::mem::take(&mut self.eval_scope)
        };
        // The scope the eval's own `var`s land in. It sits *outside* everything the eval can
        // otherwise see: an eval's own declarations shadow the caller's bindings, which is
        // what `(function(){ "use strict"; var v = 0; eval("var v = 1"); return v })()`
        // answering `0` means. The caller's bindings are the `parent` of it, so one handle
        // taken at closure-creation time reaches both.
        let outer = if direct {
            self.active_eval_scope
                .clone()
                .or_else(|| self.frame().bytecode.env.eval_scope.clone())
        } else {
            // An indirect eval runs in the global environment: nothing of the caller's, and
            // no enclosing eval's own scope either.
            None
        };
        let eval_cells = self.eval_cells_for(&bindings);
        let caller_scope = self.box_alloc(Gc::try_new(self.heap, EvalScope::new(outer)))?;
        for (name, cell) in eval_cells {
            caller_scope.insert(name, cell);
        }
        // `this` is not an ordinary binding of the eval'd code — §19.2.1 runs it in the
        // caller's environment — but it has to *behave* like one for every lookup the body
        // performs, because the compiler emits a name reference for it
        // (`Compiler::this_expression`) so that an arrow written in the eval captures a
        // lookup rather than a value (`expressions/arrow-function/arrow/binding-tests-1`).
        // This cell is what that arrow's closure finds: the constructor's own `this` local
        // when the caller is one, so `eval("super(); this")` reads the object `super()`
        // stored and a pending `super()` leaves the dead-zone marker the ordinary read
        // paths already report. Every other function keeps its receiver in the frame, so a
        // fresh cell holding that value is the binding.
        //
        // Direct only: an indirect eval runs in the global environment, where `this` is
        // whatever receiver the frame was given and nothing of the caller's is visible
        // (`eval-code/indirect/this-value-func`).
        if direct {
            let this_cell = this_index
                .and_then(|index| {
                    let frame = self.frames.get(index)?;
                    let slot = constructor_this_local(frame)?;
                    let cell = frame.bytecode.code.loc_cell.get(slot).copied()?;
                    frame.cells.get(usize::try_from(cell).ok()?).cloned()
                })
                .map_or_else(|| self.box_alloc(self.try_new_cell(this.clone())), Ok)?;
            caller_scope.insert("this".to_string(), this_cell);
        }
        // `this` is not an ordinary binding of the eval'd code — §19.2.1 runs it in the
        // caller's environment — but it has to *behave* like one for every lookup the body
        // performs, because the compiler emits a name reference for it
        // (`Compiler::this_expression`) so that an arrow written in the eval captures a
        // lookup rather than a value (`expressions/arrow-function/arrow/binding-tests-1`).
        //
        // The cell is what that lookup finds: the constructor's own `this` local when the
        // caller is one, so `eval("super(); this")` reads the object `super()` stored and a
        // pending `super()` leaves the dead-zone marker the ordinary read paths already
        // report. Every other function keeps its receiver in the frame, so a fresh cell
        // holding that value is the binding.
        //
        // Direct only: an indirect eval runs in the global environment, where `this` is
        // whatever receiver the frame was given and nothing of the caller's is visible
        // (`eval-code/indirect/this-value-func`).
        //
        // Installed in the eval's **innermost** scope rather than the caller's layer: the
        // interpreter consults its own `eval_scope` entries before the outer chain, so a
        // binding only in `caller_scope` would be invisible to a strict eval — which is
        // every eval inside a class constructor. No `var this` can exist, so nothing can
        // collide with it.
        let this_cell = if direct {
            let existing = this_index.and_then(|index| {
                let frame = self.frames.get(index)?;
                let slot = constructor_this_local(frame)?;
                let cell = frame.bytecode.code.loc_cell.get(slot).copied()?;
                frame.cells.get(usize::try_from(cell).ok()?).cloned()
            });
            Some(match existing {
                Some(cell) => cell,
                None => self.box_alloc(self.try_new_cell(this.clone()))?,
            })
        } else {
            None
        };
        let eval_scope = if code_strict {
            // A strict eval gets a variable environment of its own, laid over the scopes it
            // can still see.
            let scope = self.box_alloc(Gc::try_new(
                self.heap,
                EvalScope::new(Some(caller_scope.clone())),
            ))?;
            self.eval_scope.push(scope.clone());
            scope
        } else {
            // A sloppy eval declares into the caller's variable environment instead, so no
            // scope of its own is created and its `var`s are `declare_eval_local`'s job.
            caller_scope.clone()
        };
        // Also in the caller's layer, so a **closure** the eval builds finds it along
        // `ClosureEnv::eval_scope` after the eval — and with it `Interp::eval_this` — has
        // returned.
        if let Some(cell) = &this_cell {
            caller_scope.insert("this".to_string(), cell.clone());
        }
        // Only a *direct* eval inherits the caller's arguments object. An indirect one runs
        // in global scope, where `arguments` means whatever the global object says — which
        // is why `var arguments = 1; class C { x = (0, eval)('arguments;') }` answers `1`
        // (`indirect-eval-contains-arguments`). Binding the caller's array there made it
        // answer the array instead.
        let previous_arguments = if direct {
            std::mem::replace(&mut self.eval_arguments, arguments)
        } else {
            None
        };
        // A `with` in scope is part of the caller's *lexical* environment, so — like the
        // bindings above — it belongs to a direct eval only. An indirect eval runs in the
        // global environment, where the only object in scope is the global one
        // (`indirect/global-env-rec-with`: inside `with (o)`, `(0, eval)(...)` must still
        // see the *global* `__10_4_2_1_4`, not `o`'s).
        let previous_with = self.eval_with.replace(if direct {
            self.with_objects()
        } else {
            Vec::new()
        });
        // A direct eval inside another eval body inherits the outer eval's active
        // `with` scopes. The outer body is a transparent script frame, so its
        // immediate frame has no `with` local to find; without this the inner eval
        // resolved the caller's local variable instead
        // (the upstream `test_closure.js` `test_with` case).
        let caller_is_script = env_index.is_some_and(|index| {
            self.frames
                .get(index)
                .is_some_and(|frame| frame.bytecode.code.code.is_script_body)
        });
        let inherited_with = if direct && caller_is_script {
            self.eval_active_with.clone().unwrap_or_default()
        } else {
            Vec::new()
        };
        let active_with = if direct {
            let mut objects = env_index
                .map(|index| self.with_objects_for_frame(index))
                .unwrap_or_default();
            objects.extend(inherited_with.iter().cloned());
            objects
        } else {
            Vec::new()
        };
        let previous_active_with =
            std::mem::replace(&mut self.eval_active_with, direct.then_some(active_with));
        let previous_inherited_with = std::mem::replace(
            &mut self.eval_inherited_with,
            direct.then_some(inherited_with),
        );
        let inherited_new_target = self
            .frames
            .iter()
            .enumerate()
            .rev()
            .find(|(_, frame)| !frame.bytecode.code.code.is_arrow)
            .map(|(index, frame)| match &self.eval_new_target {
                // A **nested** eval: its caller is another eval body, whose own
                // `new.target` is the inherited one recorded here rather than the
                // `undefined` its frame was pushed with — an eval body is called without
                // `new`, so `frame.new_target` is not the answer for it either.
                Some((frame_index, value)) if *frame_index == index => value.clone(),
                _ => frame.new_target.clone(),
            });
        // The frame the eval's own code runs in is the one `execute` is about to push, and
        // the inherited value belongs to *it alone*: a function or class the eval declares
        // has `new.target` of its own, so `super()` inside a constructor the eval wrote must
        // see the class being constructed, not the caller's new target.
        let eval_frame = self.frames.len();
        let previous_new_target = self
            .eval_new_target
            .replace((eval_frame, inherited_new_target.unwrap_or(Value::Undefined)));
        let previous_bindings = std::mem::replace(&mut self.eval_bindings, bindings);
        // A sloppy direct eval declares its `var`s in the caller's variable environment;
        // `declare_eval_local` needs to know which frame that is.
        // An indirect eval gets the global environment, so nothing of the caller's is
        // recorded as the place its `var`s belong.
        let previous_caller = self
            .eval_caller
            .replace(if direct { env_index } else { None });
        // The cell-based view of the same bindings, which is what a closure created
        // inside the eval keeps. Only cell-backed bindings can be shared, so a frame
        // whose compiler did not put a binding in a cell simply does not appear here —
        // reads and writes still work through `eval_bindings`, they just cannot outlive
        // the eval.
        //
        // For a strict eval this is the *inner* scope: its own `var`s are declared into
        // that one while the body runs, and the caller's bindings hang off it as `parent`.
        // A closure built inside the eval therefore sees both, which is what makes
        // `eval("var g = 5; (() => g)")` answer `5`.
        let previous_eval_scope = self.active_eval_scope.replace(eval_scope);
        let previous_eval_this = std::mem::replace(&mut self.eval_this, this_cell);
        let compiled = self.box_alloc(Gc::try_new(self.heap, CompiledCode::new(code)))?;
        let closure_vars = compiled.code.closure_vars.clone();
        // Everything below runs with the eval's environment installed, so *every* exit —
        // including the error paths — has to put the caller's back. Splitting the run out
        // is what makes that unconditional: the body can raise while its declarations are
        // being instantiated, before a single instruction has executed, and returning
        // through `?` there used to skip the restoration entirely. That left a dead
        // caller's `eval_scope`, `eval_bindings` and `eval_caller` behind for the *next*
        // eval in the process to find, and a strict one left its scope on the stack, so a
        // later sloppy `eval("var v = 1")` declared into a dead eval's scope instead of
        // its caller's.
        let result = self.run_eval_body(compiled, &closure_vars, code_strict, this);
        if code_strict {
            self.eval_scope.pop();
        }
        // Put the enclosing direct eval's scopes back before its own restoration runs.
        if !hidden_scopes.is_empty() {
            self.eval_scope = hidden_scopes;
        }
        self.eval_arguments = previous_arguments;
        self.eval_with = previous_with;
        self.eval_active_with = previous_active_with;
        self.eval_inherited_with = previous_inherited_with;
        self.eval_new_target = previous_new_target;
        self.eval_bindings = previous_bindings;
        self.eval_caller = previous_caller;
        self.active_eval_scope = previous_eval_scope;
        self.eval_this = previous_eval_this;
        result
    }

    /// Run one `eval` body, with its environment already installed.
    ///
    /// Split out of [`Interp::run_eval_script`] only so that the caller's restoration
    /// cannot be skipped: this half is the one that can return early.
    fn run_eval_body(
        &mut self,
        compiled: Gc<CompiledCode>,
        closure_vars: &[js_compile::bytecode::ClosureVar],
        code_strict: bool,
        this: Value,
    ) -> JsResult<Value> {
        // Declaration instantiation is where this belongs: the check needs the caller frame
        // (recorded by the caller) and the eval's own var names, and it raises before any
        // of the eval's code runs.
        self.check_eval_var_named_arguments(closure_vars, code_strict)?;
        let env = self.global_env(closure_vars)?;
        let callee = Value::Undefined;
        // An async body does not run here: it becomes a coroutine and answers a promise,
        // which is what makes `await` legal in it. `this` still has to be the caller's
        // (for a global eval, the global object), because `this` is not part of `await`.
        if compiled.code.kind.is_async() {
            self.run_async_body(compiled, env, this)
        } else {
            self.execute(compiled, env, this, Vec::new(), callee)
        }
    }

    /// The declarations an eval cannot instantiate: they are `SyntaxError`/`TypeError`
    /// rather than bindings.
    ///
    /// Two rules, both from `EvalDeclarationInstantiation` (§19.2.1.3) and both about a
    /// declaration that cannot exist:
    ///
    /// * **`var arguments` in a function's parameter scope.** §10.2.1.3 gives a function with
    ///   parameter expressions a separate parameter environment, and `arguments` is bound
    ///   implicitly there, so a `var` of that name collides. An arrow that binds no
    ///   `arguments` of its own has nothing to collide with and is allowed — see the table in
    ///   [`Interp::check_eval_var_named_arguments`].
    /// * **A global `var` on a non-extensible global object**, where `CanDeclareGlobalVar` is
    ///   false; the operation is a `TypeError`, and `eval("var x")` with
    ///   `Object.preventExtensions(this)` must raise rather than quietly do nothing
    ///   (`non-definable-global-var` and its four siblings).
    fn check_eval_var_named_arguments(
        &self,
        closure_vars: &[js_compile::bytecode::ClosureVar],
        strict: bool,
    ) -> JsResult<()> {
        if strict {
            // A strict eval declares nothing outside itself, so none of the checks below
            // apply — they are all about the environment the declarations land in.
            return Ok(());
        }
        // §19.2.1.3 step 5.a: a `var` name that the *caller's* lexical environment already
        // binds is a `SyntaxError`, because the declaration would have to go into a
        // variable environment that sits inside that binding. `{ let x; eval("var x") }`
        // and a top-level `let x; eval("var x")` are both refused
        // (`var-env-lower-lex-non-strict`, `var-env-global-lex-non-strict`).
        //
        // The realm's `let`/`const`/`class` table is the global case; a caller frame's
        // lexical local is the nested one. `EvalSlot::Local` covers both, so the check has
        // to ask each binding whether it is lexical — which the *compiled code* knows.
        // A **declaration**, not a mention: the closure table carries an entry for every
        // global name the body touches, and only `GlobalDecl` means the eval itself would
        // create the binding. Without this, `for (let a …) eval("() => a")` looked like an
        // eval declaring `a` and was refused.
        let var_names = closure_vars.iter().filter(|var| {
            !var.is_lexical
                // `arguments` is not a lexical declaration wherever it appears: the
                // implicit one is var-like, and a *parameter* named `arguments` is handled
                // by the parameter-scope rule further down. Treating it as lexical made
                // every `eval("var arguments")` inside a nested arrow a `SyntaxError`.
                && var.name != "*default*"
                && var.name != "arguments"
                && matches!(
                    var.closure_type,
                    js_compile::bytecode::ClosureType::GlobalDecl
                )
        });
        for var in var_names {
            if self.realm.globals.contains_key(&var.name) {
                return Err(Signal::Throw(self.make_error(
                    "SyntaxError",
                    &format!(
                        "eval declares '{}', which an enclosing lexical binding also names",
                        var.name
                    ),
                )));
            }
            // Only a *direct* eval has a caller environment to collide with. An indirect
            // one declares into the global environment, whose `thisLex` is already
            // `varEnv`, so the walk in §19.2.1.3 step 5.d has nothing to traverse —
            // `{ let x; (0, eval)("var x") }` is legal
            // (`eval-code/indirect/var-env-lower-lex-non-strict`).
            let lexical = self.eval_caller.flatten().is_some()
                && self.eval_bindings.iter().any(|binding| {
                    binding.name == var.name
                        && matches!(binding.slot, EvalSlot::Local)
                        && self
                            .frames
                            .get(binding.frame)
                            .and_then(|frame| frame.bytecode.code.code.vars.get(binding.index))
                            .is_some_and(|local| local.is_lexical)
                });
            if lexical {
                return Err(Signal::Throw(self.make_error(
                    "SyntaxError",
                    &format!(
                        "eval declares '{}', which an enclosing lexical binding also names",
                        var.name
                    ),
                )));
            }
        }
        // A `var` this eval would declare on the global object, where there is no room for it.
        //
        // Two different rules, and the difference is the whole reason `ClosureVar` carries
        // `is_function_decl`:
        //
        // * `CanDeclareGlobalVar` — `var` — only asks that the global object be extensible
        //   when the property does not exist at all, so `eval("var NaN")` is fine.
        // * `CanDeclareGlobalFunction` also refuses an existing property that is
        //   non-configurable unless it is a writable, enumerable data property, so
        //   `eval("function NaN(){}")` is a `TypeError`
        //   (`non-definable-global-function`).
        let global = &self.realm.global;
        for var in closure_vars {
            if var.is_lexical || var.name == "*default*" {
                continue;
            }
            if !matches!(
                var.closure_type,
                js_compile::bytecode::ClosureType::GlobalDecl
            ) {
                continue;
            }
            match global.own_property(&var.name) {
                None => {
                    if !global.is_extensible() {
                        return Err(Signal::Throw(self.make_error(
                            "TypeError",
                            "cannot declare a global in a non-extensible global object",
                        )));
                    }
                }
                Some(existing) => {
                    if var.is_function_decl
                        && !existing.configurable
                        && !(!existing.is_accessor() && existing.writable && existing.enumerable)
                    {
                        return Err(Signal::Throw(self.make_error(
                            "TypeError",
                            &format!("cannot declare global function '{}'", var.name),
                        )));
                    }
                }
            }
        }
        // Only a *direct* eval declares into a caller's environment; an indirect one gets the
        // global environment, where `var arguments` is an ordinary global.
        let Some(caller) = self.eval_caller.flatten() else {
            return Ok(());
        };
        // §19.2.1.1 step 8: in a sloppy eval, a `var` name that the *running lexical
        // environment* already binds is a `SyntaxError`. While a default expression is being
        // evaluated that environment is the **parameter** scope, so
        // `function(a = eval("var a = 42")){}` throws rather than writing to the parameter —
        // the eval would otherwise declare into an environment that is about to be copied
        // into the body. A *different* name is fine, and so is the same name in a function
        // with a simple parameter list, where there is no separate parameter environment and
        // the `var` belongs to the function's own.
        //
        // The names come from `args`, which is exactly the plain-identifier parameters. A
        // pattern parameter's bindings are also in that scope but are not recoverable from
        // the bytecode, so `function([a] = eval("var a")){}` is still accepted; that gap is
        // narrower than the one this closes and needs the parameter scope published in the
        // compiled function to fix.
        if self.in_parameter_list_at(caller) {
            let parameter_names: Vec<String> = self
                .frames
                .get(caller)
                .map(|frame| {
                    frame
                        .bytecode
                        .code
                        .code
                        .args
                        .iter()
                        .map(|arg| arg.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            let collides = closure_vars.iter().any(|var| {
                !var.is_lexical && var.name != "*default*" && parameter_names.contains(&var.name)
            });
            if collides {
                return Err(Signal::Throw(self.make_error(
                    "SyntaxError",
                    "eval declares a var that the parameter scope already binds",
                )));
            }
        }
        if !closure_vars
            .iter()
            .any(|var| var.name == "arguments" && !var.is_lexical)
        {
            return Ok(());
        }
        // The body of a function is a different environment from its parameter list, and only
        // the parameter list is separate from `arguments`.
        if !self.in_parameter_list_at(caller) {
            return Ok(());
        }
        let caller_is_arrow = self
            .frames
            .get(caller)
            .is_some_and(|frame| frame.bytecode.code.code.is_arrow);
        // A *parameter* named `arguments`, not merely a binding of that name: a body
        // `let arguments` is in the body's environment, which is the one that is separate and
        // therefore cannot collide. The slot tells them apart — an argument lives in
        // `EvalSlot::Arg`, a lexical in `EvalSlot::Local`.
        let parameter_scope_binds_arguments = self.eval_bindings.iter().any(|binding| {
            binding.frame == caller
                && binding.name == "arguments"
                && matches!(binding.slot, EvalSlot::Arg)
        });
        if caller_is_arrow && !parameter_scope_binds_arguments {
            return Ok(());
        }
        Err(Signal::Throw(self.make_error(
            "SyntaxError",
            "eval declares 'arguments' in a function's parameter scope",
        )))
    }

    /// The cell-backed subset of `bindings`, in the same priority order.
    ///
    /// Both lookup routes have to agree — the eval's own reads go through
    /// [`Interp::eval_binding_value`] and the closures it builds go through
    /// [`ClosureEnv::eval_scope`] — so they are derived from one resolution rather than
    /// scanning the frames twice and disagreeing about a shadowed name. A binding that
    /// is not in a cell simply does not appear: reads and writes still work, they just
    /// cannot be handed to a closure that outlives the eval.
    fn eval_cells_for(&self, bindings: &[EvalBinding]) -> Vec<(String, Gc<Cell>)> {
        let mut names: Vec<(String, Gc<Cell>)> = Vec::new();
        for binding in bindings {
            let Some(frame) = self.frames.get(binding.frame) else {
                continue;
            };
            let cell = match binding.slot {
                EvalSlot::Arg => frame
                    .bytecode
                    .code
                    .arg_cell
                    .get(binding.index)
                    .copied()
                    .unwrap_or(-1),
                EvalSlot::Local => frame
                    .bytecode
                    .code
                    .loc_cell
                    .get(binding.index)
                    .copied()
                    .unwrap_or(-1),
                // A forwarded binding is already a cell of this frame's closure.
                EvalSlot::Captured => {
                    if let Some(cell) = frame.bytecode.env.cells.get(binding.index) {
                        names.push((binding.name.clone(), cell.clone()));
                    }
                    continue;
                }
            };
            if cell < 0 {
                continue;
            }
            if let Some(cell) = frame.cells.get(cell as usize) {
                names.push((binding.name.clone(), cell.clone()));
            }
        }
        names
    }

    /// A `SyntaxError` that reports where in the source it happened.
    ///
    /// Compile-time failures never run, so they have no frame of their own; the
    /// reference still puts the position first in the trace, with no function name and
    /// no parentheses, and the caller's frames after it. It also defines `fileName`,
    /// `lineNumber` and `columnNumber` on the object (a SpiderMonkey convention the
    /// reference borrows), which is how a script reads the position without parsing
    /// the trace.
    /// A `SyntaxError` object for a `js_parse`/`js_compile` failure.
    ///
    /// The message is bare and the position goes on `stack`/`fileName`/`lineNumber`/
    /// `columnNumber`, which is how the reference prints one. A positionless error
    /// (`SyntaxError::positionless`) gets neither the trace line nor the position fields —
    /// the reference raises it from `js_resolve_module`, where there is no position.
    pub(crate) fn syntax_error_plain(
        &mut self,
        error: &js_parse::SyntaxError,
        file: &str,
    ) -> Value {
        if error.positionless {
            return self.make_error("SyntaxError", &error.message);
        }
        self.syntax_error_at(
            file,
            error.span.start.line,
            error.span.start.column,
            &error.message,
        )
    }

    fn syntax_error_at(&mut self, file: &str, line: u32, column: u32, message: &str) -> Value {
        let blamed = format!("    at {file}:{line}:{column}\n{}", self.stack_trace());
        let value = self.make_error("SyntaxError", message);
        if let Value::Object(object) = &value {
            let text = self.string(blamed);
            // `stack` is an own data property, and the reference keeps it
            // non-enumerable so it does not leak into `Object.keys`/`JSON.stringify`.
            object.define("stack", Property::with_attributes(text, true, false));
            let name = self.string(file);
            object.define("fileName", Property::with_attributes(name, true, true));
            object.define(
                "lineNumber",
                Property::with_attributes(Value::Int(line as i32), true, true),
            );
            object.define(
                "columnNumber",
                Property::with_attributes(Value::Int(column as i32), true, true),
            );
        }
        value
    }

    /// Run a compiled script whose completion value is a function, returning it.
    ///
    /// `new Function(...)` compiles `(function(params) { body })` and this runs it to
    /// get the closure out, which keeps the constant-pool plumbing in one place.
    pub fn run_function_source(&mut self, code: CompiledFunction) -> JsResult<Value> {
        self.run_script(code)
    }

    /// The environment of a script or of any function compiled at global scope:
    /// every entry is a global binding, so each one resolves to the realm's cell.
    fn global_env(
        &mut self,
        closure_vars: &[js_compile::bytecode::ClosureVar],
    ) -> JsResult<Gc<ClosureEnv>> {
        // §16.1.7's `GlobalDeclarationInstantiation` is **all-or-nothing**: the step-5 loop
        // that checks every `lexNames` name runs to completion before any binding is
        // created, so a rejected script leaves the global environment untouched. Doing the
        // check per-name as the bindings are created let the names that came *before* the
        // offender through, and `assert.throws(ReferenceError, () => x)` after
        // `std.evalScript("var x; let bad;")` failed because `x` had already been
        // declared (`global-code/script-decl-lex-var` and its siblings).
        for closure_var in closure_vars {
            if !closure_var.is_lexical {
                continue;
            }
            if !matches!(
                closure_var.closure_type,
                ClosureType::GlobalDecl | ClosureType::ModuleDecl | ClosureType::ModuleImport
            ) {
                continue;
            }
            self.check_global_lexical_free(&closure_var.name)?;
        }
        let mut cells = self.try_vec_alloc(closure_vars.len())?;
        for closure_var in closure_vars {
            let cell = match closure_var.closure_type {
                ClosureType::GlobalDecl | ClosureType::ModuleDecl | ClosureType::ModuleImport
                    if closure_var.is_lexical =>
                {
                    // A lexical declaration: the cell is created here holding the
                    // dead-zone marker, which is what makes the binding exist and
                    // unreadable before its initialiser runs.
                    self.declare_global(&closure_var.name, closure_var.is_const)?;
                    self.realm.globals[&closure_var.name].clone()
                }
                ClosureType::GlobalDecl | ClosureType::ModuleDecl | ClosureType::ModuleImport => {
                    // A `var` or function declaration becomes a property of the global
                    // object, and it exists from here on — which is why
                    // `print(v); var v = 1` prints `undefined` instead of raising.
                    // Declaring it at instantiation time (rather than at the
                    // initialiser) is also what makes it non-configurable: the store
                    // then lands on an existing property instead of creating one.
                    self.declare_var_global(&closure_var.name, closure_var.is_function_decl);
                    // The cell is a placeholder that nothing indexes; it cannot be
                    // omitted because the slot has to hold something.
                    self.box_alloc(self.try_new_cell(Value::Undefined))?
                }
                _ => {
                    // An undeclared global is read by name; the cell is a
                    // placeholder that nothing indexes.
                    self.box_alloc(self.try_new_cell(Value::Undefined))?
                }
            };
            cells.push(cell);
        }
        self.box_alloc(Gc::try_new(
            self.heap,
            ClosureEnv {
                cells,
                eval_scope: None,
                local_vars: None,
                local_phase: 1,
            },
        ))
    }

    /// Push a frame and run until it returns.
    pub(crate) fn execute(
        &mut self,
        code: Gc<CompiledCode>,
        env: Gc<ClosureEnv>,
        this: Value,
        args: Vec<Value>,
        callee: Value,
    ) -> JsResult<Value> {
        let bytecode = self.box_alloc(Gc::try_new(self.heap, BytecodeFunction { code, env }))?;
        self.execute_bytecode(bytecode, this, args, callee)
    }

    /// [`Self::execute`] for a body whose bytecode and environment are already rooted
    /// together by a function object (or by a caller that has just wrapped them).
    fn execute_bytecode(
        &mut self,
        bytecode: Gc<BytecodeFunction>,
        this: Value,
        args: Vec<Value>,
        callee: Value,
    ) -> JsResult<Value> {
        let depth = self.frames.len();
        if depth == 0 {
            // A throw that reached the host ends the *active* mode: the next one is catchable
            // again. The standing request (`uncatchable_next`) is deliberately untouched — a
            // host that calls `JS_SetUncatchableException(true)` and then `JS_Eval` is asking
            // for the throw that evaluation will raise.
            self.uncatchable = false;
        }
        self.push_frame(bytecode, this, FrameArgs::Owned(args), callee)?;
        loop {
            // The fast loop first: it runs whole runs of records with `pc` in a register.
            //
            // `step`'s `pc` lives in the frame, so every instruction writes it back and
            // reads it again — a store, a load and two bounds checks that a loop body does
            // not need, because nothing outside the loop can run in between. This is the
            // classic split: advance a register, and only spill it when leaving.
            //
            // `Some(value)` means the function ended by running off the end of its
            // instruction array, which is a normal return.
            let step = match self.run_fast() {
                Ok(Some(value)) => Ok(Step::Return(value)),
                Ok(None) => self.step(),
                Err(signal) => Err(signal),
            };
            match step {
                Ok(Step::Continue) => {}
                Ok(Step::Return(value)) => {
                    self.pop_frame();
                    // A frame that ended in a `tail_call` hands its value straight to
                    // its caller: nothing after the call can run, so every frame above
                    // the callee unwinds with the same value. See [`Frame::tail`] —
                    // the reference does not reuse frames either, so recursion depth
                    // and the stack-overflow limit behave the same way.
                    while self.frames.len() > depth && self.frame().tail {
                        self.pop_frame();
                    }
                    if self.frames.len() == depth {
                        return Ok(value);
                    }
                    // The caller resumes with the value on its stack.
                    debug_assert!(self.frames.last().is_some());
                    self.values.push(value);
                }
                Err(Signal::Throw(value)) => {
                    // The host's standing request becomes the active mode for this unwind,
                    // and is consumed here so it does not leak into the next throw.
                    if self.uncatchable_next {
                        self.uncatchable_next = false;
                        self.uncatchable = true;
                    }
                    // An uncatchable throw walks past every `catch` on the way out. The
                    // frames are still popped, because the values they hold have to be
                    // dropped — only the search for a handler is skipped.
                    if self.uncatchable {
                        while self.frames.len() > depth {
                            self.frames.pop();
                        }
                        return Err(Signal::Throw(value));
                    }
                    // A handler lives on the stack of the frame that is throwing —
                    // `catch` pushed it there — so this frame gets the first chance
                    // to catch before it is popped.
                    let mut value = value;
                    loop {
                        if self.frames.len() <= depth {
                            return Err(Signal::Throw(value));
                        }
                        if self.catch_here(&mut value).is_some() {
                            break;
                        }
                        self.frames.pop();
                    }
                }
                // A `yield` in a frame that `execute` is running directly means a
                // generator body was entered as an ordinary call, which only happens if
                // the generator check in `call_or_push` was bypassed.
                Ok(Step::Suspend(_)) => {
                    return Err(Signal::Throw(self.make_error(
                        "InternalError",
                        "a generator body ran as an ordinary call",
                    )));
                }
                Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
            }
        }
    }

    /// Install a handler for `value` if this frame has one, resuming at it.
    ///
    /// The scan is the reference's: walk the frame's stack downwards looking for the
    /// innermost [`Value::CatchOffset`], discarding whatever sat above it. Offset `0` is an
    /// enumerator marker rather than a handler — `for of` keeps one under its record so
    /// that `break` and `return` can find the iterator — and an exception reaching one
    /// **closes that iterator** before the unwinding continues.
    ///
    /// Skipping the marker instead leaked the iterator of every `for of` whose body threw:
    /// `for (const x of xs) { throw new Error }` never called `return`. It was also the
    /// whole of a nineteen-case `dstr` cluster, where `[ {}[thrower()] ] = iterable` has to
    /// close the iterator while the reference to store into is being worked out.
    ///
    /// `value` is `&mut` because closing the iterator may replace it: see
    /// [`Interp::close_iterator_on_throw`] for which of the two exceptions wins.
    fn catch_here(&mut self, value: &mut Value) -> Option<()> {
        loop {
            // Popped one at a time so no frame borrow is held across the close below.
            let top = {
                let frame = self.frames.last()?;
                if self.values.len() <= frame.operand_base {
                    return None;
                }
                self.values.pop()?
            };
            let Value::CatchOffset(offset) = top else {
                continue;
            };
            if offset != 0 {
                let frame = self.frames.last_mut().expect("the frame was just read");
                self.values.push(value.clone());
                frame.pc = offset as usize;
                return Some(());
            }
            // The record's `iter` and `next` sit directly below the marker.
            let close = {
                let frame = self.frames.last().expect("the frame was just read");
                let mut next = None;
                if self.values.len() > frame.operand_base {
                    next = self.values.pop();
                }
                let mut iterator = None;
                if self.values.len() > frame.operand_base {
                    iterator = self.values.pop();
                }
                match (iterator, next) {
                    (Some(iterator), Some(_next)) => Some(iterator),
                    // A malformed record cannot be closed, but unwinding still has to go
                    // on: this is not a handler, so there is nothing to resume at.
                    _ => None,
                }
            };
            if let Some(iterator) = close {
                self.close_iterator_on_throw(iterator);
            }
        }
    }

    /// `IteratorClose` on the exception path — §7.4.6 reached with a *throw* completion.
    ///
    /// Two things differ from the ordinary close, both from the spec's step ordering:
    ///
    /// * the original exception **wins**. Step 4 (`If completion is a throw completion,
    ///   return ? completion`) comes before step 5, so an exception raised by `return()`
    ///   itself — or by reading it — is discarded;
    /// * a non-object result is **not** a `TypeError`, because step 6 is never reached.
    ///
    /// The reference does exactly this in `JS_IteratorClose(…, is_exception_pending=TRUE)`:
    /// it saves the pending exception, clears the slot, and re-throws the saved one from
    /// `done:` no matter what happened in between.
    fn close_iterator_on_throw(&mut self, iterator: Value) {
        if matches!(iterator, Value::Undefined) {
            return;
        }
        let Ok(method) = self.read_field(&iterator, "return") else {
            return;
        };
        if matches!(method, Value::Undefined | Value::Null) {
            return;
        }
        // A throw from `return()` replaces nothing: the exception already being unwound is
        // the one that propagates.
        let _ = self.call_value(method, iterator, Vec::new());
    }

    fn push_frame(
        &mut self,
        bytecode: Gc<BytecodeFunction>,
        this: Value,
        args: FrameArgs,
        callee: Value,
    ) -> JsResult<()> {
        // Two bounds, and the byte budget is the one that decides in practice. The
        // reference's message is `stack overflow` on an `InternalError`, not V8's
        // `Maximum call stack size exceeded` on a *string* — the difference is visible:
        // a script may `catch (e) { e.name }` and only the former answers `InternalError`.
        let frame_cost = Self::frame_cost(&bytecode.code);
        let stack_base = self.stack_used();
        if self.frames.len() >= self.max_frames
            || stack_base.saturating_add(frame_cost) > self.stack_limit
        {
            return Err(Signal::Throw(
                self.make_error("InternalError", "stack overflow"),
            ));
        }
        let arg_count = bytecode.code.code.args.len();
        // How many were actually passed, which `arguments.length` reports and
        // `assert(x)` depends on: a call with one argument must not look like a call
        // with one argument and an explicit `undefined`.
        //
        // Missing arguments are `undefined` in their slots; extra ones are dropped from
        // the slots but still reachable through `arguments`. Both paths first put the
        // arguments (exactly `arg_count` of them) at the top of the shared stack, so the
        // rest of the frame is built the same way regardless of where they came from.
        let (passed, values_base, passed_overflow, discard_below) = match args {
            FrameArgs::Owned(mut args) => {
                let passed = args.len();
                let passed_overflow = if passed > arg_count {
                    let mut values = self.take_values(passed, Value::Undefined)?;
                    values[..passed].clone_from_slice(&args[..passed]);
                    Some(values)
                } else {
                    None
                };
                if passed != arg_count {
                    args.resize(arg_count, Value::Undefined);
                    args.truncate(arg_count);
                }
                let values_base = self.values.len();
                self.try_reserve_values(values_base + arg_count)?;
                self.values.extend(args);
                (passed, values_base, passed_overflow, 0)
            }
            FrameArgs::Stack {
                count,
                discard_below,
            } => {
                // The caller has already removed its callee and receiver, so the top
                // `count` values are precisely this call's arguments and the caller's
                // operand stack ends where they start. Adopting them means `pop_frame`'s
                // truncate restores the caller's stack with nothing copied.
                let passed = count;
                let values_base = self.values.len() - count;
                let passed_overflow = if passed > arg_count {
                    let mut values = self.take_values(passed, Value::Undefined)?;
                    values[..passed]
                        .clone_from_slice(&self.values[values_base..values_base + passed]);
                    Some(values)
                } else {
                    None
                };
                self.try_reserve_values(values_base + arg_count)?;
                self.values
                    .resize(values_base + arg_count, Value::Undefined);
                (passed, values_base, passed_overflow, discard_below)
            }
        };
        let cell_count = bytecode.code.code.var_ref_count as usize;
        let mut cells = self.try_vec_alloc(cell_count)?;
        for _ in 0..cell_count {
            let cell = self.box_alloc(self.try_new_cell(Value::Undefined))?;
            self.try_push(&mut cells, cell)?;
        }
        // A captured argument lives in its cell, not in the argument slot, so the
        // incoming value has to be moved there before the body runs.
        for (slot, cell) in bytecode.code.arg_cell.iter().enumerate() {
            if *cell >= 0
                && let Some(value) = self.values.get(values_base + slot).cloned()
            {
                cells[*cell as usize].set(value);
            }
        }
        // A sloppy function substitutes the global object for a missing receiver and
        // boxes a primitive one, so `function f(){ return typeof this }` called as
        // `f.call(1)` reports `object`. Strict mode passes the value through untouched.
        //
        // The substitution is *lazy*: it happens the first time the body actually reads
        // `this`, and the result is written back here, so repeated reads see the same
        // object. Most functions never read it (every plain recursive helper, for one),
        // and cloning the global object into their frame on every call was pure tax.
        let stack_depth = bytecode.code.code.stack_size as usize + 1;
        // §10.2.1.3 step 31: a non-simple parameter list containing an `eval` gets its
        // variable environment — a declarative record *outside* the parameter scope —
        // before a single default runs. A closure created in the parameter list captures
        // that record, so it has to exist even when the `eval` that fills it runs later:
        // in `function f(a = () => x, b = (eval('var x = "inside"'), 0)) {}` both closures
        // answer `"inside"` (`scope-param-{elem,rest}-var-open`). Created lazily by the
        // `eval` itself, the first closure captured nothing and read the *global* `x`.
        let local_vars = (bytecode.code.code.has_parameter_expressions
            // An arrow gets one too: `(() => { eval('var x = 1') })` declares `x` in the
            // arrow's own variable environment, and the closures created around it have
            // to see it. The record it *inherits* is still consulted — see
            // [`Interp::eval_local_vars`], which walks the chain rather than picking one.
            && bytecode.code.code.body_start != (0, 0)
            && bytecode.code.code.eval_sites
                .iter()
                .any(|site| (site.line, site.column) < bytecode.code.code.body_start))
        .then(|| Gc::try_new(self.heap, LocalVars::new()));
        let local_vars = match local_vars {
            Some(vars) => Some(self.box_alloc(vars)?),
            None => None,
        };
        // The frame's args, locals and operand stack are three consecutive slices of the
        // shared stack. The arguments are already in place; appending locals and the
        // operand region is the only remaining per-call `Vec` work, and it usually grows
        // an existing allocation instead of making one.
        let operand_base = values_base + arg_count + bytecode.code.code.vars.len();
        let values_end = operand_base + stack_depth;
        self.try_reserve_values(values_end)?;
        self.values.resize(values_end, Value::Undefined);
        self.frames
            .try_reserve(1)
            .map_err(|_| self.out_of_memory())?;
        self.frames.push(Frame {
            bytecode,
            this,
            values_base,
            operand_base,
            passed_count: passed,
            passed_overflow: passed_overflow.map(Box::new),
            cells,
            local_vars,
            pc: 0,
            at: 0,
            callee,
            new_target: self.pending_new_target.take().unwrap_or(Value::Undefined),
            cost: frame_cost,
            stack_base,
            discard_below,
            tail: false,
        });
        Ok(())
    }

    /// The receiver of the frame at `index`, applying the sloppy-mode substitution the
    /// first time it is read. The result is cached in the frame, because boxing a
    /// primitive must produce the same object for every read.
    fn frame_this(&mut self, index: usize) -> Value {
        let this = self.frames[index].this.clone();
        if self.frames[index].bytecode.code.code.strict {
            return this;
        }
        let substituted = match &this {
            Value::Object(_) => return this,
            Value::Undefined | Value::Null => Value::Object(self.realm.global.clone()),
            _ => match crate::builtins::this_object(self, &this) {
                Ok(boxed) => Value::Object(boxed),
                // Only nullish receivers fail to box, and those were handled above.
                Err(_) => return this,
            },
        };
        self.frames[index].this = substituted.clone();
        substituted
    }

    /// The receiver of the innermost frame.
    fn current_this(&mut self) -> Value {
        let index = self.frames.len().saturating_sub(1);
        self.frame_this(index)
    }

    /// A value buffer of `len` slots, from the recycle pool when there is one.
    ///
    /// `clear` then `resize` reuses the capacity, so a warm pool allocates nothing.
    fn take_values(&mut self, len: usize, fill: Value) -> JsResult<Vec<Value>> {
        // A frame with no locals asks for nothing, and that is most frames: taking a
        // buffer out of the pool, clearing it and resizing it to zero is four operations
        // and a pool pop for an empty `Vec`, which is free to construct.
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = self.free_values.pop().unwrap_or_default();
        buffer.clear();
        // `len` is a call's argument count; a spread call can make it arbitrarily large.
        // Only the allocator is asked (not `reserve`): a call frame is not heap-accounted,
        // and its budget is the `stack_limit`, which is what rejects a runaway call.
        if buffer.capacity() < len {
            buffer
                .try_reserve_exact(len)
                .map_err(|_| self.out_of_memory())?;
        }
        buffer.resize(len, fill);
        Ok(buffer)
    }

    /// Grow `values` to hold `len` slots, before a `resize`/`extend` that would otherwise
    /// abort on a script-sized call frame.
    ///
    /// Only the allocator is asked: frame slots are not heap-accounted, and a call with a
    /// huge argument list is stopped by the `stack_limit` (`stack overflow`) first.
    fn try_reserve_values(&mut self, len: usize) -> JsResult<()> {
        if len <= self.values.capacity() {
            return Ok(());
        }
        self.values
            .try_reserve(len - self.values.len())
            .map_err(|_| self.out_of_memory())
    }

    /// Pop a finished frame and recycle its extra-argument buffer, if it had one.
    ///
    /// Every place that drops a frame goes through here. Truncating the shared stack
    /// drops the ordinary argument/locals/operand slots; only the boxed copy made when
    /// a call passed more arguments than the body declares belongs to the frame.
    fn pop_frame(&mut self) -> Option<()> {
        // Truncate in place: `Vec::pop` would move the 160-byte `Frame` onto the stack
        // only to take its overflow buffer, whereas `truncate` drops it where it is.
        let last = self.frames.len().checked_sub(1)?;
        let base = self.frames[last].values_base - self.frames[last].discard_below as usize;
        // The frame's args, locals and operand stack are the tail of the shared stack; the
        // caller's own stack ends exactly where they begin.
        self.values.truncate(base);
        // Only the extra-argument copy is still owned by the frame. The common case has
        // none, which is why this is a branch and not a buffer.
        if let Some(buffer) = self.frames[last].passed_overflow.take() {
            let mut buffer = *buffer;
            buffer.clear();
            if self.free_values.len() < RECYCLE_SLOTS
                && buffer.capacity() > 0
                && buffer.capacity() <= RECYCLE_MAX_CAPACITY
            {
                self.free_values.push(buffer);
            }
        }
        self.frames.truncate(last);
        Some(())
    }

    /// Poll the host's interrupt handler, if one is installed.
    ///
    /// The counter is what keeps this off the hot path when nobody asked: the early return is
    /// one `Option` test, and with no handler installed the whole function is that test —
    /// `check_memory` next door already costs more, so this cannot be what shows up in a
    /// benchmark. [`bench.sh`]'s checksums would have caught it if it were.
    #[inline]
    fn check_interrupt(&mut self) -> JsResult<()> {
        if self.interrupt.is_none() {
            return Ok(());
        }
        if self.interrupt_counter > 0 {
            self.interrupt_counter -= 1;
            return Ok(());
        }
        self.interrupt_counter = INTERRUPT_POLL_INTERVAL;
        // The closure is taken out for the duration so that a handler which re-enters the
        // engine (it should not, but a C callback can do anything) cannot alias the `&mut`.
        let mut handler = self.interrupt.take().expect("checked above");
        let abort = handler();
        self.interrupt = Some(handler);
        if abort {
            // The reference marks this one uncatchable (`JS_ThrowInterrupted` calls
            // `JS_SetUncatchableException`), so a script cannot keep the host's abort from
            // landing. Doing the same is what makes `JS_SetInterruptHandler` mean what its
            // documentation says.
            self.uncatchable = true;
            return Err(Signal::Throw(
                self.make_error("InternalError", "interrupted"),
            ));
        }
        Ok(())
    }

    /// A memory checkpoint: does the heap still fit under its limit?
    ///
    /// Called once per instruction (see [`Interp::step`]). The cost when no limit is set is
    /// a `Cell` read and a predictable branch, and the point of asking that often is that
    /// `var a = []; for (;;) a.push({})` allocates one object per iteration — a checkpoint
    /// only at calls would let it run until the machine died, which is the exact failure
    /// `--memory-limit` exists to prevent.
    ///
    /// The failure is a thrown `InternalError`, not a `Signal::OutOfMemory`, because the
    /// reference's `js_throw_out_of_memory` produces a catchable exception — and because a
    /// script that catches it, drops the reference and carries on is legitimate: measured
    /// on `qjs --memory-limit 1M`, the engine recovers.
    fn check_memory(&mut self) -> JsResult<()> {
        self.check_memory_limit()
    }

    /// [`Self::check_memory`], callable from a builtin's own loop.
    ///
    /// The per-instruction checkpoint cannot help a builtin that never returns to the
    /// interpreter: `Array.prototype.fill` on a 64M-element array is one Rust `for` loop,
    /// so `new Array(64 << 20).fill(0)` under `--memory-limit 8M` ran for a minute instead
    /// of reporting `out of memory`. The loop is also where the allocate-and-drop shape
    /// the limit exists for lives, so it has to ask.
    pub(crate) fn check_memory_limit(&mut self) -> JsResult<()> {
        // One `Cell` read and a predictable branch when no limit is set, and an integer
        // compare when one is. Containers report their own growth as it happens
        // (`Heap::adjust_payload`), so this total is up to date without walking the heap —
        // walking it here was the first version and it was O(live) per 256 instructions,
        // which turned a 100k-element push loop into a five-minute one.
        let Some(limit) = self.heap.memory_limit() else {
            return Ok(());
        };
        let used = self.heap.used_bytes();
        if used <= limit {
            // Back under the limit — a collection or a dropped reference did it. The next
            // time it goes over is a new failure, not a repeat of this one.
            self.oom_reported_at = 0;
            return Ok(());
        }
        // Only complain about *growth*. The reference fails in `js_malloc`, so a `catch`
        // block runs normally after `out of memory` — it allocates nothing, so nothing
        // fails. A check that re-fired on every instruction made the handler itself throw,
        // which is a dead end: the error became unobservable from script.
        //
        // Comparing against the total at the last report gives the same behaviour: the
        // handler runs while the total is unchanged, and the very next allocation over the
        // limit fails.
        if self.oom_reported_at != 0 && used <= self.oom_reported_at.saturating_add(OOM_HYSTERESIS)
        {
            return Ok(());
        }
        self.oom_reported_at = used;
        Err(Signal::Throw(
            self.make_error("InternalError", "out of memory"),
        ))
    }

    /// Fail before allocating `payload` bytes, if they would not fit.
    ///
    /// For the allocations whose size comes from script data — `new Array(n)`,
    /// `'x'.repeat(n)`, `new Uint8Array(n)` — a checkpoint is too late: the request itself
    /// is what takes the machine down. The reference has the same shape, with `js_malloc`
    /// answering NULL for the one big request.
    pub fn reserve(&mut self, payload: usize) -> JsResult<()> {
        if self.heap.fits(payload) {
            return Ok(());
        }
        Err(Signal::Throw(
            self.make_error("InternalError", "out of memory"),
        ))
    }

    /// The `InternalError` a failed allocation owes the script.
    ///
    /// Rust's `Vec::with_capacity` and `String::repeat` do not *fail* on a short allocator —
    /// they call `handle_alloc_error`, which aborts the process. A script that asks for a
    /// container that cannot be allocated must get a catchable error instead, so the
    /// script-sized allocations go through [`Self::try_vec_with_capacity`] and
    /// [`Self::reserve`] rather than through the panicking constructors.
    pub(crate) fn out_of_memory(&self) -> Signal {
        Signal::Throw(self.make_error("InternalError", "out of memory"))
    }

    /// Turn a dense-array allocation failure into the script-visible `InternalError`.
    ///
    /// Array growth goes through [`JsObject::try_array_set`] and friends so a script
    /// that asks for an array the host cannot back gets a catchable error instead of
    /// an abort. This is the single conversion point used by the engine call sites.
    pub(crate) fn array_alloc<T>(
        &self,
        result: Result<T, crate::object::ArrayAllocError>,
    ) -> JsResult<T> {
        result.map_err(|_| self.out_of_memory())
    }

    /// Turn a property-table growth failure into the script-visible `InternalError`.
    ///
    /// Property insertion goes through [`JsObject::try_define_key`] and
    /// [`JsObject::try_create_data_key_fallible`] so an object that grows past what the
    /// host can allocate (an object literal built in a loop, `Object.defineProperty`,
    /// `Object.assign`, `Reflect.set`) answers a catchable error instead of aborting.
    pub(crate) fn prop_alloc<T>(
        &self,
        result: Result<T, std::collections::TryReserveError>,
    ) -> JsResult<T> {
        result.map_err(|_| self.out_of_memory())
    }

    /// Turn a refused object-box allocation into the script-visible `InternalError`.
    ///
    /// This is the single conversion point for the hidden `try_*` constructors, the same
    /// way [`Self::array_alloc`] and [`Self::prop_alloc`] are for element and property
    /// growth. A box the allocator refuses is a script that asked for one object too many,
    /// and it must be catchable like every other allocation refusal — C1 was the last one
    /// that aborted instead.
    pub(crate) fn box_alloc<T>(&self, result: Result<T, js_gc::GcAllocError>) -> JsResult<T> {
        result.map_err(|_| self.out_of_memory())
    }

    /// [`Vec::push`] with a fallible growth step.
    ///
    /// `push` calls `handle_alloc_error` when the growth cannot be served, which aborts the
    /// process; this asks the allocator through `try_reserve` first, so the caller can turn
    /// a refusal into `InternalError: out of memory`. The check is a capacity comparison on
    /// the common path.
    pub(crate) fn try_push<T>(&mut self, values: &mut Vec<T>, value: T) -> JsResult<()> {
        if values.len() == values.capacity() {
            values
                .try_reserve(values.capacity().max(16))
                .map_err(|_| self.out_of_memory())?;
        }
        values.push(value);
        Ok(())
    }

    /// An empty `Vec` with room for `capacity` values, as a `JsResult`.
    ///
    /// Two refusals, in this order: the heap's own `--memory-limit`, then the allocator.
    /// `Vec::with_capacity` covers neither — it aborts on a failed allocation, and the
    /// memory limit is only consulted by the per-instruction checkpoint, which a builtin's
    /// own loop never reaches. `capacity` is always a number that came from script.
    pub(crate) fn try_vec_with_capacity<T>(&mut self, capacity: usize) -> JsResult<Vec<T>> {
        self.reserve(capacity.saturating_mul(std::mem::size_of::<T>()))?;
        let mut values: Vec<T> = Vec::new();
        values
            .try_reserve_exact(capacity)
            .map_err(|_| self.out_of_memory())?;
        Ok(values)
    }

    /// An empty `Vec` with room for `capacity` values, asking only the allocator.
    ///
    /// For the call-frame tables, which are not heap-accounted: their bound is the
    /// `stack_limit`, so a call near `--memory-limit` must still be able to run and
    /// return. `Vec::with_capacity` aborts on an allocator refusal; this turns it into
    /// the catchable error without consulting `reserve`.
    pub(crate) fn try_vec_alloc<T>(&mut self, capacity: usize) -> JsResult<Vec<T>> {
        let mut values: Vec<T> = Vec::new();
        values
            .try_reserve_exact(capacity)
            .map_err(|_| self.out_of_memory())?;
        Ok(values)
    }

    /// `vec![value; count]`, with the same two refusals as [`Self::try_vec_with_capacity`].
    pub(crate) fn try_vec_filled<T: Clone>(&mut self, value: T, count: usize) -> JsResult<Vec<T>> {
        let mut values = self.try_vec_with_capacity(count)?;
        values.resize(count, value);
        Ok(values)
    }

    /// A copy of `slice`, with fallible reservation.
    ///
    /// `slice.to_vec()` reserves the whole length with a raw `Vec::with_capacity`, so a
    /// large script-supplied argument list would abort here rather than reach the caller's
    /// `catch`.
    pub(crate) fn try_clone_slice<T: Clone>(&mut self, slice: &[T]) -> JsResult<Vec<T>> {
        let mut values = self.try_vec_with_capacity(slice.len())?;
        values.extend_from_slice(slice);
        Ok(values)
    }

    /// The arguments the innermost frame was called with, as a `JsResult`.
    ///
    /// `arguments` and `...rest` both need this copy, and its length is the call's
    /// argument count, which a spread call can drive arbitrarily high.
    pub(crate) fn passed_arguments(&mut self) -> JsResult<Vec<Value>> {
        let frame = self.frame();
        let values = &self.values;
        let copied = frame.try_passed(values);
        self.prop_alloc(copied)
    }

    /// The arguments from `from` on, for a `...rest` parameter.
    pub(crate) fn rest_arguments(&mut self, from: usize) -> JsResult<Vec<Value>> {
        let frame = self.frame();
        let values = &self.values;
        let copied = frame.try_passed(values);
        let all = self.prop_alloc(copied)?;
        let count = all.len().saturating_sub(from);
        let mut out = self.try_vec_with_capacity(count)?;
        for value in all.into_iter().skip(from) {
            self.try_push(&mut out, value)?;
        }
        Ok(out)
    }

    /// [`JsObject::array_elements`] with a fallible element-vector copy.
    ///
    /// The public snapshot clones a script-sized `Vec<Value>` with a raw allocation; a
    /// builtin that reads one answers `InternalError: out of memory` instead.
    pub(crate) fn try_array_elements(&mut self, object: &JsObject) -> JsResult<Option<Vec<Value>>> {
        let elements = self.prop_alloc(object.try_array_elements())?;
        Ok(elements)
    }

    /// Bytes of frame state the live call chain accounts for.
    pub fn stack_used(&self) -> usize {
        match self.frames.last() {
            Some(frame) => frame.stack_base + frame.cost,
            None => 0,
        }
    }

    /// What one frame of `code` costs: the frame itself plus the slots it allocates.
    ///
    /// The slot formula is the reference's `alloca_size` (`sizeof(JSValue) * (arg_count +
    /// var_count + stack_size) + sizeof(JSVarRef*) * var_ref_count`), plus
    /// `size_of::<Frame>()`, which is the part the reference pays as a C stack frame
    /// instead. That is the whole difference between the two models: it rations C stack, we
    /// ration frame state, and both quantities are dominated by the value slots — which is
    /// why the two depths come out comparable rather than merely proportional.
    fn frame_cost(code: &CompiledCode) -> usize {
        let slots = code.code.args.len() + code.code.vars.len() + code.code.stack_size as usize;
        std::mem::size_of::<Frame>()
            + std::mem::size_of::<Value>() * slots
            + std::mem::size_of::<usize>() * code.code.var_ref_count as usize
    }

    /// The cell a direct `eval` created for the closure entry at `slot`, if any.
    ///
    /// Only names the eval created are here: a name the frame already declared statically
    /// is written through to its own slot instead, so this cannot shadow a real local.
    fn eval_created_local(&self, slot: usize) -> Option<Gc<Cell>> {
        let name = &self.frame().bytecode.code.code.closure_vars.get(slot)?.name;
        // The frame's **own** variable environment only. A `LocalVars` belonging to an
        // enclosing frame is a different environment: `get_var_ref` is already reading the
        // closure cell the compiler resolved, and letting an outer frame's eval-declared
        // name win over it made `function T(){ var c = "global"; f = function(a, b = c){} }`
        // answer the *arrow's* `eval("var c = 1")` (`1`) instead of the closure's value.
        let (local_vars, phase) = self.visible_local_vars()?;
        local_vars.get(name, phase)
    }

    /// The variables a direct `eval` declared, as the code currently running sees them.
    ///
    /// Inside an eval that is the *caller's* set — the eval's own variable environment
    /// is the caller's, which is why `eval("var c = 1")` leaves `c` behind. Everywhere
    /// else it is the current frame's, falling back to the frame the closure was created
    /// in.
    /// Whether [`Self::visible_local_vars`] would find any, without building the handle.
    ///
    /// The only caller that does not need the `LocalVars` itself is `scopes_are_plain`,
    /// which runs on every global read — and the `Option` it was handed cost two `Gc`
    /// refcount operations (the clone out of the frame, the drop at the end of the match)
    /// just to be asked `is_none`.
    fn has_visible_local_vars(&self) -> bool {
        let index = match self.eval_caller.flatten() {
            Some(caller) => caller,
            None => match self.frames.len().checked_sub(1) {
                Some(top) => top,
                None => return false,
            },
        };
        match self.frames.get(index) {
            Some(frame) => frame.local_vars.is_some() || frame.bytecode.env.local_vars.is_some(),
            None => false,
        }
    }

    fn visible_local_vars(&self) -> Option<(Gc<LocalVars>, u8)> {
        // While an `eval` runs, its own frame is on top but its variable environment is
        // the *caller's* — so the caller is what the lookup has to start from.
        let (index, phase) = match self.eval_caller.flatten() {
            Some(caller) => (
                caller,
                if self.in_parameter_list_at(caller) {
                    0
                } else {
                    1
                },
            ),
            None => (
                self.frames.len().checked_sub(1)?,
                if self.in_parameter_list() { 0 } else { 1 },
            ),
        };
        let frame = self.frames.get(index)?;
        // The frame's own variables, or — for an arrow, which has no variable environment
        // of its own — the one it was created in, which `ClosureEnv` carries.
        if let Some(local_vars) = frame.local_vars.clone() {
            return Some((local_vars, phase));
        }
        frame
            .bytecode
            .env
            .local_vars
            .clone()
            .map(|local_vars| (local_vars, frame.bytecode.env.local_phase))
    }

    /// The `LocalVars` that holds `name`, innermost first, with the phase to read it at.
    ///
    /// [`Self::visible_local_vars`] answers with *one* record, which is right for a plain
    /// function and wrong for an **arrow**: an arrow's own record holds only what an
    /// `eval` declared in its own parameter list, and everything else it can see lives in
    /// the record it inherited from the frame it was created in. Looking at only one of the
    /// two hid the outer one — `function f(a = eval("var c = 1"), p = (d = eval("c")) => d)`
    /// answered `ReferenceError` — while looking at only the other lost the arrow's own
    /// (`(() => { eval("var x = 1") })`).
    ///
    /// So the chain is walked: the frame's own record, then the record it inherits, then
    /// the next frame out, and so on.
    fn eval_local_vars(&self, name: &str) -> Option<(Gc<LocalVars>, u8)> {
        let (top, top_phase) = match self.eval_caller.flatten() {
            Some(caller) => (
                caller,
                if self.in_parameter_list_at(caller) {
                    0
                } else {
                    1
                },
            ),
            None => (
                self.frames.len().checked_sub(1)?,
                if self.in_parameter_list() { 0 } else { 1 },
            ),
        };
        for position in (0..=top).rev() {
            let Some(frame) = self.frames.get(position) else {
                continue;
            };
            let phase = if position == top { top_phase } else { 1 };
            if let Some(local_vars) = &frame.local_vars
                && local_vars.get(name, phase).is_some()
            {
                return Some((local_vars.clone(), phase));
            }
            // The record this frame inherited. Its own phase is what was in force when the
            // closure was made: a default expression's declarations are only visible to
            // the closures created while the parameters ran.
            if let Some(local_vars) = &frame.bytecode.env.local_vars
                && local_vars
                    .get(name, frame.bytecode.env.local_phase)
                    .is_some()
            {
                return Some((local_vars.clone(), frame.bytecode.env.local_phase));
            }
        }
        None
    }

    /// The cell of a variable a direct `eval` declared, if one is in scope under `name`.
    fn lookup_eval_local(&self, name: &str) -> Option<Gc<Cell>> {
        let (local_vars, phase) = self.eval_local_vars(name)?;
        local_vars.get(name, phase)
    }

    /// Whether the innermost frame is still evaluating its parameter list.
    ///
    /// A direct `eval` that runs there declares its `var`s in the parameter environment,
    /// and a closure created there may only see that much of [`LocalVars`].
    fn in_parameter_list(&self) -> bool {
        self.in_parameter_list_at(self.frames.len().saturating_sub(1))
    }

    /// [`Interp::in_parameter_list`] for a specific frame.
    fn in_parameter_list_at(&self, frame: usize) -> bool {
        let Some(frame) = self.frames.get(frame) else {
            return false;
        };
        let code = &frame.bytecode.code.code;
        if !code.has_parameter_expressions {
            return false;
        }
        // `(0, 0)` means the compiler did not record a boundary, so treat the whole
        // function as its body and let a direct `eval` act accordingly.
        if code.body_start == (0, 0) {
            return false;
        }
        match code.position_at(frame.at as u32) {
            Some(position) => position < code.body_start,
            None => false,
        }
    }

    #[inline]
    fn frame(&self) -> &Frame {
        self.frames.last().expect("a frame is live")
    }

    #[inline]
    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a frame is live")
    }

    // -- slot access --------------------------------------------------------

    /// Move a local's value out, leaving `undefined` in the slot.
    ///
    /// `None` for a captured slot: its value lives in a cell shared with every closure
    /// that closed over it, so it can never be exclusively ours and must not be taken.
    ///
    /// Taking the value is what makes it uniquely owned. `get_loc` clones, which is right
    /// for every read and fatal for this one — a clone is exactly the second handle that
    /// rules out growing the string in place.
    fn take_loc(&mut self, slot: usize) -> Option<Value> {
        let frame = self.frames.last()?;
        if frame
            .bytecode
            .code
            .loc_cell
            .get(slot)
            .copied()
            .unwrap_or(-1)
            != -1
        {
            return None;
        }
        let index = frame.operand_base - frame.bytecode.code.code.vars.len() + slot;
        self.values
            .get_mut(index)
            .map(|value| std::mem::replace(value, Value::Undefined))
    }

    /// `x += y` for the fused forms: append in place when `x` is the sole owner of its
    /// bytes, otherwise do the ordinary `get_loc`/`add`/`put_loc` sequence.
    ///
    /// The fallback is reached with the slot **exactly as the unfused bytecode would leave
    /// it** — the value is put back before the general path runs — so a `valueOf` that
    /// throws, or a `ToString` that rejects a symbol, sees the same state and the same
    /// error as it would have without the fusion. This is why the in-place attempt is a
    /// `take` and not a `get`: an optimisation that changes what an exception observes is
    /// a wrong answer with a good excuse.
    fn add_into_loc(&mut self, slot: usize, right: Value) -> JsResult<()> {
        // The take is `matches!`-guarded on the *right* operand only, and the taken value
        // is put back on every path that does not append. An earlier version wrote the two
        // conditions as one `if let` chain — `if right is a string && let Some(Value::String
        // (left)) = self.take_loc(slot)` — and a slot holding `5` when `x += "a"` ran fell
        // through with its value already taken and dropped: the general path below then
        // read the `undefined` left behind and answered `"undefineda"` instead of `"5a"`.
        // A wrong answer, from an optimisation, with every test green.
        if matches!(right, Value::String(_))
            && let Some(taken) = self.take_loc(slot)
        {
            if let Value::String(mut left) = taken {
                let appended = match left.get_mut() {
                    Some(string) => string.append_in_place(
                        // The pattern is the one `matches!` just checked.
                        match &right {
                            Value::String(text) => text,
                            _ => unreachable!("guarded above"),
                        },
                    ),
                    None => None,
                };
                self.put_loc(slot, Value::String(left));
                if let Some(added) = appended {
                    // The buffer grew where it stood, so the heap's running total has to
                    // be told: `measure_used` would report the new length, and the two must
                    // agree or the subtraction at free time leaves the counter wrong.
                    self.heap.adjust_payload(added as isize);
                    return Ok(());
                }
            } else {
                self.put_loc(slot, taken);
            }
        }
        // The two-number case, without an operand stack round trip. Everything below
        // this point is the *general* path: push both, call `binary_add`, pop the answer,
        // store it — five operations and two `Value` clones for what is one integer add.
        // `AddImmLoc` already answers this shape that way; the fusion above it was written
        // for string append and never got the numeric half, so `t += i` — a counting loop
        // — was paying more than the unfused `get_loc; get_loc; add; put_loc` it replaced.
        let left = self.get_loc(slot);
        if let (Value::Int(a), Value::Int(b)) = (&left, &right) {
            self.put_loc(
                slot,
                match a.checked_add(*b) {
                    Some(sum) => Value::Int(sum),
                    None => Value::Float(*a as f64 + *b as f64),
                },
            );
            return Ok(());
        }
        self.push(left);
        self.push(right);
        self.binary_add()?;
        let value = self.pop();
        self.put_loc(slot, value);
        Ok(())
    }

    #[inline]
    fn get_arg(&self, slot: usize) -> Value {
        self.frame().read_arg(&self.values, slot)
    }

    fn put_arg(&mut self, slot: usize, value: Value) {
        let frame = self.frames.last().expect("a frame is live");
        let cell = frame
            .bytecode
            .code
            .arg_cell
            .get(slot)
            .copied()
            .unwrap_or(-1);
        if cell == -1 {
            let index = frame.values_base + slot;
            if let Some(slot) = self.values.get_mut(index) {
                *slot = value;
            }
        } else {
            frame.cells[cell as usize].set(value);
        }
    }

    fn get_loc(&self, slot: usize) -> Value {
        // The cell mapping is `-1` for every slot that was not captured — which is all of
        // them in a function that creates no closure. `Frame::read_loc` tests that first,
        // so the common case is one array read and a clone: 20% of every loop iteration
        // used to go through a helper call for it (`get_loc` 10.8% + `read_slot` 6.4% in a
        // sample of `dispatch:arith`).
        self.frame().read_loc(&self.values, slot)
    }

    fn put_loc(&mut self, slot: usize, value: Value) {
        // One borrow instead of three, and the cell check on the frame we already hold.
        let frame = self.frames.last().expect("a frame is live");
        let cell = frame
            .bytecode
            .code
            .loc_cell
            .get(slot)
            .copied()
            .unwrap_or(-1);
        if cell < 0 {
            let index = frame.operand_base - frame.bytecode.code.code.vars.len() + slot;
            if let Some(slot) = self.values.get_mut(index) {
                *slot = value;
            }
        } else if let Some(cell) = frame.cells.get(cell as usize) {
            cell.set(value);
        }
    }

    // -- globals ------------------------------------------------------------

    /// The name a global-slot operand refers to.
    fn global_name(&self, slot: usize) -> String {
        self.frame()
            .bytecode
            .code
            .code
            .closure_vars
            .get(slot)
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }

    /// The facts about a global binding that decide where it lives.
    ///
    /// A script's globals split in two, and the split is observable: `var` and
    /// function declarations become properties of the global object (`globalThis.v`
    /// works, `delete` refuses, `for-in` lists them), while `let`/`const`/`class`
    /// declarations live in the global *lexical* environment and are invisible there
    /// (`"c" in globalThis` is false). Keeping the difference in the closure var's
    /// `is_lexical` flag means the answer is already in the bytecode.
    fn global_binding(&self, slot: usize) -> (String, bool, bool) {
        let name = self.global_name(slot);
        // "Lexical" is *not* read from the closure var's flag: a `GlobalRef` created
        // while forwarding a reference through a nested function is built with the
        // flags cleared, so `const c` would look like an ordinary `var` from inside a
        // closure. Presence in the realm's lexical table is the same fact, recorded
        // once, and every slot sees it.
        let lexical = self.realm.globals.contains_key(&name);
        let is_const = self.realm.lexical_consts.contains(&name);
        (name, lexical, is_const)
    }

    /// The value of `name` in the innermost active `with` object, if any.
    ///
    /// The active objects are the [`VarKind::With`] locals of every frame still running,
    /// innermost frame first and innermost block first within one. Walking frames rather
    /// than keeping a separate stack is what makes a closure called from inside a `with`
    /// see it, and what keeps the object alive only as long as the block is.
    /// The innermost active `with` object that has `name`, if any.
    fn with_owner(&mut self, name: &str) -> Option<Gc<JsObject>> {
        let objects = self.eval_with.clone().unwrap_or_default();
        for object in objects {
            let key = self.string(name.to_string());
            if self
                .has_property(&key, &Value::Object(object.clone()))
                .ok()?
            {
                return Some(object);
            }
        }
        None
    }

    /// The active `with` objects of one frame, innermost block first.
    fn with_objects_for_frame(&self, frame_index: usize) -> Vec<Gc<JsObject>> {
        let mut objects = Vec::new();
        let Some(frame) = self.frames.get(frame_index) else {
            return objects;
        };
        for (index, var) in frame.bytecode.code.code.vars.iter().enumerate().rev() {
            if var.kind != js_compile::VarKind::With {
                continue;
            }
            // A captured binding lives in its cell and not in the slot list, so the
            // cell is consulted first — a closure created inside the block is exactly
            // what makes the object captured. Before the store runs the slot still
            // holds `undefined`, and a `with` object is always boxed, so a non-object
            // entry is simply not in scope yet.
            let value = frame
                .bytecode
                .code
                .loc_cell
                .get(index)
                .copied()
                .filter(|cell| *cell >= 0)
                .and_then(|cell| frame.cells.get(cell as usize))
                .map(|cell| cell.get())
                .or_else(|| {
                    let slot = frame.operand_base - frame.bytecode.code.code.vars.len() + index;
                    self.values.get(slot).cloned()
                });
            if let Some(Value::Object(object)) = value {
                objects.push(object);
            }
        }
        objects
    }

    /// Every active `with` object, innermost frame first.
    fn with_objects(&self) -> Vec<Gc<JsObject>> {
        let mut objects = Vec::new();
        for frame_index in (0..self.frames.len()).rev() {
            objects.extend(self.with_objects_for_frame(frame_index));
        }
        objects
    }

    fn with_lookup_in(
        &mut self,
        objects: Vec<Gc<JsObject>>,
        name: &str,
    ) -> JsResult<Option<Value>> {
        for object in objects {
            let key = self.box_alloc(self.try_string(name.to_string()))?;
            if self.has_property(&key, &Value::Object(object.clone()))? {
                return Ok(Some(self.read_field(&Value::Object(object), name)?));
            }
        }
        Ok(None)
    }

    fn with_lookup(&mut self, name: &str) -> JsResult<Option<Value>> {
        let objects = self.eval_with.clone().unwrap_or_default();
        self.with_lookup_in(objects, name)
    }

    /// Whether every scope between here and the global object is an ordinary one.
    ///
    /// `eval` and `with` install extra scopes, and each of them may shadow the name the
    /// bytecode resolved; when any is live the general path has to run in full order. When
    /// none is — every ordinary program — a global read is a property read and nothing
    /// else, and that is worth caching.
    fn scopes_are_plain(&self) -> bool {
        self.eval_caller.is_none()
            && self.eval_with.is_none()
            && self.eval_arguments.is_none()
            && self.eval_bindings.is_empty()
            && self.eval_scope.is_empty()
            // **Not** `frame().local_vars.is_none()`: a closure created inside a frame
            // that ran a direct `eval("var z = 1")` inherits the eval's variables through
            // its `ClosureEnv`, so the test has to be the same one the general path makes.
            // Asking the frame only was a wrong answer — `test_with` lost `z`, which the
            // upstream corpus caught and no unit test did.
            && !self.has_visible_local_vars()
            && self.frame().bytecode.env.eval_scope.is_none()
    }

    fn get_global(&mut self, slot: usize) -> JsResult<Value> {
        // Borrowed, not copied. `global_binding` builds a `String` for the name, so a
        // `get_var` in a loop was one allocation *and* one `HashMap` hash per read — 17.7%
        // of `global:read` in `global_binding` plus 4.2% in `malloc`, for a name that sits
        // in the code object unchanged. The `Gc` clone is a refcount bump that lets the
        // borrow outlive the `&mut self` the lookup needs.
        //
        // "Lexical" stays the presence test `global_binding` documents — a `GlobalRef`
        // forwarded through a nested function has its flags cleared, so the flag cannot
        // be believed.
        let code = self.frame().bytecode.code.clone();
        let name = code
            .code
            .closure_vars
            .get(slot)
            .map(|c| c.name.as_str())
            .unwrap_or_default();
        // `this` in an `eval` body is a *name* only because the body has no binding
        // environment of its own: the compiler emits an ordinary reference so that an arrow
        // written there captures a live lookup instead of a value
        // (see `Compiler::this_expression`). It therefore must never reach the global
        // object — the answer is the caller's binding, which is a derived constructor's
        // dead-zone local while `super()` is still pending and the frame's receiver
        // everywhere else. An arrow the eval built still finds that binding through its
        // `ClosureEnv`, which is why the cell is installed in the eval's scope chain too.
        if name == "this"
            && let Some(cell) = &self.eval_this
        {
            let value = cell.get();
            if matches!(value, Value::Uninitialized) {
                return Err(Signal::Throw(
                    self.make_error("ReferenceError", "this is not initialized"),
                ));
            }
            return Ok(value);
        }
        // An **indirect** eval has no caller binding to share: §19.2.1 runs it in the
        // global environment, so its `this` is the receiver the eval frame was handed —
        // the global object (`eval-code/indirect/this-value-global`). The compiler still
        // emits a name for it, because the source text is the same either way.
        if name == "this" && self.eval_new_target.is_some() {
            return Ok(self.current_this());
        }
        let lexical = self.realm.globals.contains_key(name);
        // The common case, first: an ordinary global `var`, with a cache in front of the
        // prototype walk. Everything below is the `eval`/`with`/lexical ordering, which
        // cannot apply when `scopes_are_plain` — and when it does not apply we take the
        // cache hit and return without touching any of it.
        if !lexical && self.scopes_are_plain() {
            return self.get_plain_global(name, slot);
        }
        // A `with` block that the eval *caller itself* is executing is the innermost
        // part of the scope the eval sees, so it wins over the caller's own locals:
        // `function f(){ var a = 1; with (o) eval("a") }` reads `o.a`. A `with` that only
        // encloses the caller's *definition* is outside its variable environment, so it
        // is consulted after the caller's bindings below; that is what makes
        // `with (o) { f = function(){ var a = 1; return eval("a") } }` answer `1`, not
        // the stale `o.a` left in the finished block's slot.
        if let Some(caller) = self.eval_caller.flatten() {
            let objects = self.with_objects_for_frame(caller);
            if let Some(value) = self.with_lookup_in(objects, name)? {
                return Ok(value);
            }
        }
        // A nested eval inherits the outer eval's active `with` scopes through the
        // transparent eval frame. They are inner to the enclosing function's locals,
        // so they have to come before the caller bindings below, but a strict eval's
        // own variable environment still sits inside them and wins.
        let inherited_with = self.eval_inherited_with.clone().unwrap_or_default();
        let shadowed_by_eval_scope = self
            .eval_scope
            .iter()
            .rev()
            .any(|scope| scope.get_own(name).is_some());
        if !shadowed_by_eval_scope && let Some(value) = self.with_lookup_in(inherited_with, name)? {
            return Ok(value);
        }
        if name == "arguments"
            && let Some(arguments) = &self.eval_arguments
        {
            return Ok(arguments.clone());
        }
        // A name a **running** eval declared itself outranks the caller's bindings — that
        // is what makes a strict eval's `var` private to it. It has to come first here, and
        // first in `put_global`, or a nested eval would read the caller's variable while
        // writing its own: `eval("var o = 'str2'; eval('o')")` inside a function that also
        // has an `o`.
        for scope in self.eval_scope.iter().rev() {
            if let Some(cell) = scope.get_own(name) {
                let value = cell.get();
                if matches!(value, Value::Uninitialized) {
                    return Err(self.throw_reference(name));
                }
                return Ok(value);
            }
        }
        // A closure created by an `eval` resolves its free names against the bindings
        // that eval saw, even after the eval (and its frames) are gone.
        if let Some(cell) = self
            .frame()
            .bytecode
            .env
            .eval_scope
            .as_ref()
            .and_then(|scope| scope.get(name))
        {
            let value = cell.get();
            if matches!(value, Value::Uninitialized) {
                return Err(self.throw_reference(name));
            }
            return Ok(value);
        }
        // A variable a direct `eval` declared shadows everything the compiler resolved,
        // including an enclosing function's binding: the eval put it in the caller's own
        // variable environment, which is nearer than any captured scope.
        if let Some(cell) = self.lookup_eval_local(name) {
            return Ok(cell.get());
        }
        // The frame that called `eval` is the innermost scope the eval'd code sees, so
        // its local `a` wins over a global `a`.
        if let Some(value) = self.eval_binding_value(name) {
            // A derived constructor's `this` is in the dead zone until `super()` returns,
            // and the eval body reads it as the ordinary name it is — which is exactly the
            // `ReferenceError` the constructor itself would get. The wording is the
            // constructor's rather than `throw_reference`'s, because the dead zone this
            // `this` sits in is the constructor's, not a `let`'s.
            if matches!(value, Value::Uninitialized) {
                return Err(Signal::Throw(self.make_error(
                    "ReferenceError",
                    if name == "this" {
                        "this is not initialized"
                    } else {
                        "the binding is not initialized"
                    },
                )));
            }
            return Ok(value);
        }
        // A `with` around the caller's *definition* is outside the caller's variable
        // environment. It is therefore consulted only after the caller's own bindings:
        // a closure created inside `with (o) { f = function(){ var a = 1; return
        // eval("a") } }` reads its own `a`, not the `o.a` left in the finished block's
        // slot. A `with` that the caller is actually executing was handled above, before
        // `arguments` and the caller's bindings.
        if let Some(value) = self.with_lookup(name)? {
            return Ok(value);
        }
        // A binding declared by the strict `eval` currently running shadows anything
        // further out, so `eval("var v = 1")`'s `v` is found before `globalThis.v`.
        if lexical {
            // A lexical global is a binding in a side table, so the dead zone is
            // visible and it is nowhere on the global object.
            if let Some(cell) = self.realm.globals.get(name) {
                let value = cell.get();
                if matches!(value, Value::Uninitialized) {
                    return Err(self.throw_reference(name));
                }
                return Ok(value);
            }
            return Err(self.throw_reference(name));
        }
        // A `var` global is an ordinary property, so the prototype chain and the
        // global object's own builtins are all reachable through it.
        match self.get_property(&self.realm.global.clone(), name)? {
            Some(value) => Ok(value),
            None => Err(self.throw_reference(name)),
        }
    }

    /// Read a plain global `var`: a cached own data property, or the full lookup.
    ///
    /// Doing it here rather than inline in [`Interp::get_global`] keeps the ordering
    /// — "the cache is only consulted when no `eval`/`with` scope exists" — in one place.
    fn get_plain_global(&mut self, name: &str, slot: usize) -> JsResult<Value> {
        let object = self.realm.global.clone();
        let site = slot & (GLOBAL_CACHE_SLOTS - 1);
        if let Some(cached) = &self.global_cache[site]
            && object.upgrades_to(&cached.object)
            && let Some(value) = object.data_property_at(cached.index, name)
        {
            return Ok(value);
        }
        // A miss: the global is inherited, or is an accessor, or the table moved. Walk the
        // chain exactly as before, then remember the answer if it is worth remembering.
        let Some(value) = self.get_property(&object, name)? else {
            return Err(self.throw_reference(name));
        };
        if let Some(index) = object.own_data_index(name) {
            self.global_cache[site] = Some(GlobalCache {
                object: object.downgrade(),
                index,
            });
        }
        Ok(value)
    }

    /// Store to a global binding.
    ///
    /// Returns a signal when the store is refused: a `const` global may only be
    /// written by its initialiser, and a non-configurable `var` global may not be
    /// deleted but is always writable.
    fn put_global(&mut self, slot: usize, value: Value) -> JsResult<()> {
        // Borrow the name, exactly as `get_global` does. `global_binding` builds a
        // `String` for it on every store; in `global:write` that showed up as
        // `global_binding` (10.9% inclusive) and `String::clone` (1.57% self) plus the
        // matching malloc/free under it. The name is fixed in the code object, so a
        // `Gc` bump lets it outlive the `&mut self` calls below without allocating.
        // An ordinary global `var` still tests `globals` once; `lexical_consts` is
        // checked only when that test says the binding is lexical.
        let code = self.frame().bytecode.code.clone();
        let name = code
            .code
            .closure_vars
            .get(slot)
            .map(|c| c.name.as_str())
            .unwrap_or_default();
        // "Lexical" stays the presence test `global_binding` documents — a `GlobalRef`
        // forwarded through a nested function has its flags cleared, so the flag cannot
        // be believed.
        let lexical = self.realm.globals.contains_key(name);
        let is_const = lexical && self.realm.lexical_consts.contains(name);

        // `this` inside an `eval` is the caller's binding, reached through the cell the
        // eval installed (`Interp::eval_this`); `super()` writes it with `PutVarInit`, so
        // this is the plain-assignment half. It comes first for the same reason as in
        // `init_global`: no `var this` can exist, so nothing of the eval's own can shadow
        // it, and the strict-eval scope below would otherwise swallow the store.
        if name == "this"
            && let Some(cell) = self.eval_this.clone()
        {
            cell.set(value);
            return Ok(());
        }

        // The store half of `get_plain_global`'s cache, reached before the eval/`with`
        // checks when none of those environments exists. Those checks are all empty for
        // an ordinary script, and taking the cache here skips cloning the name, then
        // re-walking every scope before arriving at the same cache entry.
        if !lexical && self.scopes_are_plain() {
            let site = slot & (GLOBAL_CACHE_SLOTS - 1);
            let global = self.realm.global.clone();
            if let Some(cached) = &self.global_cache[site]
                && global.upgrades_to(&cached.object)
                && global.write_data_at(cached.index, name, value.clone())
            {
                return Ok(());
            }
        }

        // An assignment inside a `with` writes through to the object that supplies the
        // name, which for an `eval` means consulting the same chain `get_global` does.
        if let Some(owner) = self.with_owner(name) {
            self.set_property_with(&owner, name, value, DeleteFailure::Ignore)?;
            return Ok(());
        }
        // A *strict* eval has a variable environment of its own, so a name it declared
        // there shadows the caller's binding of the same name: in
        // `function f(){ "use strict"; var v = 0; eval("var v = 1") }` the outer `v` must
        // stay 0 (`eval-code/direct/var-env-var-strict-caller`). `eval_scope` is non-empty
        // only while such an eval runs, and holds only the names it declared, so this is
        // narrower than it looks.
        //
        // It sits ahead of the closure chain below on purpose: that chain is *outer* to the
        // running eval, and the reads take the same order (`get_global`). A store that
        // disagreed with its own read would write somewhere the eval cannot see.
        for scope in self.eval_scope.iter().rev() {
            if let Some(cell) = scope.get_own(name) {
                cell.set(value);
                return Ok(());
            }
        }
        let closure_scope = self
            .frame()
            .bytecode
            .env
            .eval_scope
            .as_ref()
            .and_then(|scope| scope.get(name));
        if let Some(cell) = closure_scope {
            cell.set(value);
            return Ok(());
        }
        // A variable the running eval *declared* takes the write before any caller
        // binding: `eval("var c = 1")` creates `c` in the eval's own variable
        // environment even when an enclosing function has a `var c` of its own.
        if self.eval_caller.flatten().is_some()
            && let Some(cell) = self.lookup_eval_local(name)
        {
            cell.set(value);
            return Ok(());
        }
        // A binding of the frame that called `eval` takes the write, which is what
        // makes `f("a = 3")` change the caller's `a`.
        if self.set_eval_binding(name, &value)? {
            return Ok(());
        }
        // An *assignment* to a name nobody declared is not a declaration, so it falls
        // through to the global: strict mode raises `ReferenceError` for it, which is what
        // `eval("1 + (@not_def = 1)")` has to do.
        if lexical {
            if let Some(cell) = self.realm.globals.get(name).cloned() {
                // A lexical global starts out `Uninitialized` and only `init_global` ends
                // that, so a store reaching here is either a plain assignment to a slot
                // still in its dead zone — `x = 1; let x` at the top level, a
                // `ReferenceError` — or a write to a `const` whose initialiser already ran.
                if matches!(cell.get(), Value::Uninitialized) {
                    return Err(self.dead_zone_global(name));
                }
                if is_const {
                    return Err(self.read_only_global(name));
                }
                cell.set(value);
                return Ok(());
            }
            // Writing an undeclared lexical global is a `ReferenceError` in strict
            // mode and a silent global creation otherwise; creating the cell here
            // keeps both paths from losing the value.
            let cell = self.box_alloc(self.try_new_cell(value))?;
            self.realm.globals.insert(name.to_string(), cell);
            return Ok(());
        }
        // A variable a direct `eval` declared in this call shadows the global object, even
        // when the global already has a property of that name — `var c = "global"` at the
        // top level must not capture `eval("var c = 1")` inside a function.
        if let Some(cell) = self.lookup_eval_local(name) {
            cell.set(value);
            return Ok(());
        }
        // The write half of [`Self::get_plain_global`]'s cache. `get_plain_global` has
        // remembered a global's slot index since M12b, but the *store* side never did: it
        // converted the name to a `PropertyKey` (two allocations) and then scanned the
        // global object's whole table — which holds every builtin — on every assignment to
        // a global `var`. A loop like `for (…) s += o.x` over a global `s` therefore paid a
        // full global lookup per iteration; measured with a counter, `s` as a global made
        // 20,000,036 `own_property_key` calls where the same loop with `s` local made 32.
        //
        // Re-validated exactly like the read: same object, same index, still the name, and
        // — the one extra check a store needs — still writable. A global that is an
        // accessor, non-writable, or inherited fails here and falls through to the full
        // path below, which reports the failure the way it always did.
        let site = slot & (GLOBAL_CACHE_SLOTS - 1);
        let global = self.realm.global.clone();
        if let Some(cached) = &self.global_cache[site]
            && global.upgrades_to(&cached.object)
            && global.write_data_at(cached.index, name, value.clone())
        {
            return Ok(());
        }
        match global.own_property(name) {
            // A `var` global is writable, so the store goes straight through — but
            // through the property, so `globalThis.v = 3` and `v = 3` agree. A failed
            // store (a non-writable or accessor-without-setter global) is a silent
            // no-op in sloppy mode and a `TypeError` in strict mode, which is the same
            // split every other assignment has.
            Some(_) => {
                let on_failure = if self.current_strict() {
                    DeleteFailure::Throw
                } else {
                    DeleteFailure::Ignore
                };
                let result = self.set_property_with(&global, name, value, on_failure);
                // Teach the cache the slot for a plain writable own data property, which is
                // what a declared `var` is. Without this the fast path above could never
                // fire for a global that is only ever *written* — its entry would have to
                // be put there by a read of the same slot, and a write-only loop has none.
                if result.is_ok()
                    && let Some(index) = global.own_data_index(name)
                {
                    self.global_cache[site] = Some(GlobalCache {
                        object: global.downgrade(),
                        index,
                    });
                }
                result
            }
            // Only an implicit global reaches here. In sloppy mode `x = 1` with no
            // declaration creates a *configurable* property, which is what makes it
            // deletable and is the one way a global differs from a declared `var`.
            // In strict mode the same store is a `ReferenceError` instead: that is the
            // whole point of strict mode, and creating the global silently meant
            // `"use strict"; x = 1` looked like it worked.
            None => {
                if self.current_strict() {
                    return Err(self.throw_reference(name));
                }
                // PutValue on an unresolvable reference in sloppy code is
                // `Set(globalObject, name, value, false)` (§6.2.4.9), not a direct
                // definition. Going through Set is observable: a setter or a proxy on the
                // global's prototype must run, and a refusal must be silently ignored.
                // Defining an own property here shadowed both — `global-receiver.js` never
                // saw its proxy `set` trap and `proto-property-change-writability-set.js`
                // kept the `{}` an inherited setter had refused.
                //
                // A `var` an earlier eval declared in that environment has already been
                // found by the `LocalVars` check above, so reaching here means there is no
                // such binding.
                self.set_property_with(&global, name, value, DeleteFailure::Ignore)
            }
        }
    }

    /// The reference cell of a binding of the frame that called `eval`, if it has one,
    /// together with whether the binding refuses assignment.
    fn eval_binding_cell(&self, name: &str) -> Option<(Gc<Cell>, bool)> {
        let binding = self.eval_bindings.iter().find(|b| b.name == name)?;
        let owner = self.frames.get(binding.frame)?;
        let read_only_of = |index: u32| {
            owner
                .bytecode
                .code
                .code
                .vars
                .get(index as usize)
                .is_some_and(|def| def.is_const)
        };
        let (cell, read_only) = match binding.slot {
            EvalSlot::Arg => (
                owner
                    .bytecode
                    .code
                    .arg_cell
                    .get(binding.index)
                    .copied()
                    .unwrap_or(-1),
                false,
            ),
            EvalSlot::Local => (
                owner
                    .bytecode
                    .code
                    .loc_cell
                    .get(binding.index)
                    .copied()
                    .unwrap_or(-1),
                read_only_of(binding.index as u32),
            ),
            // Already a cell of this frame's closure, so no table lookup is needed. The
            // declaring frame's table is gone by the time this can matter, which is why
            // the closure entry carries the const-ness instead.
            //
            // `index` addresses `env.cells`, not `cells`: the frame's own `cells` array is
            // the one `arg_cell`/`loc_cell` point into, and a forwarded binding never
            // lives there.
            EvalSlot::Captured => {
                // `closure_vars[index].is_const` carries the *declaring* function's
                // strictness for a function-expression name (`VarDef::is_const` is
                // `strict` there), which is what decides the answer — not the strictness
                // of the eval's own caller.
                let closure = owner.bytecode.code.code.closure_vars.get(binding.index);
                let read_only = match binding.read_only {
                    js_compile::bytecode::EvalVisible::READ_ONLY_CONST => true,
                    // A named function expression's own name is only immutable in strict
                    // mode (`SetMutableBinding` with `S = false` drops a sloppy store).
                    js_compile::bytecode::EvalVisible::READ_ONLY_FUNCTION_NAME => {
                        closure.is_some_and(|closure| closure.is_const)
                    }
                    _ => false,
                };
                return Some((
                    owner.bytecode.env.cells.get(binding.index).cloned()?,
                    read_only,
                ));
            }
        };
        if cell < 0 {
            return None;
        }
        Some((owner.cells.get(cell as usize).cloned()?, read_only))
    }

    /// The value of a binding of the frame that called `eval`, if there is one.
    fn eval_binding_value(&self, name: &str) -> Option<Value> {
        let binding = self
            .eval_bindings
            .iter()
            .find(|binding| binding.name == name)?;
        self.read_eval_binding(binding)
    }

    /// Read one already-resolved binding.
    ///
    /// Split out of [`Interp::eval_binding_value`] because the eval prologue needs to read a
    /// binding *before* `eval_bindings` is installed: the caller's own `arguments` object is
    /// the one the eval must see, and copying its value out there is what makes
    /// `eval("arguments") === arguments` hold.
    fn read_eval_binding(&self, binding: &EvalBinding) -> Option<Value> {
        let owner = self.frames.get(binding.frame)?;
        let (slot, index) = (binding.slot, binding.index);
        Some(match slot {
            EvalSlot::Arg => match owner
                .bytecode
                .code
                .arg_cell
                .get(index)
                .copied()
                .unwrap_or(-1)
            {
                cell if cell >= 0 => owner
                    .cells
                    .get(cell as usize)
                    .map(|cell| cell.get())
                    .unwrap_or(Value::Undefined),
                _ => self
                    .values
                    .get(owner.values_base + index)
                    .cloned()
                    .unwrap_or(Value::Undefined),
            },
            EvalSlot::Local => match owner
                .bytecode
                .code
                .loc_cell
                .get(index)
                .copied()
                .unwrap_or(-1)
            {
                cell if cell >= 0 => owner
                    .cells
                    .get(cell as usize)
                    .map(|cell| cell.get())
                    .unwrap_or(Value::Undefined),
                _ => self
                    .values
                    .get(owner.operand_base - owner.bytecode.code.code.vars.len() + index)
                    .cloned()
                    .unwrap_or(Value::Undefined),
            },
            // A forwarded binding is a cell of this frame's closure, so the value comes
            // straight out of `env.cells` — whose lifetime is the closure's, not the
            // declaring frame's.
            EvalSlot::Captured => owner
                .bytecode
                .env
                .cells
                .get(index)
                .map(|cell| cell.get())
                .unwrap_or(Value::Undefined),
        })
    }

    /// Write to a binding of the frame that called `eval`.
    ///
    /// `Ok(false)` means no binding matched and the caller should keep looking. A
    /// matched binding can still refuse the store, which is why this is fallible: a
    /// `const` is read-only everywhere, and a named function expression's own name is
    /// read-only in strict mode.
    fn set_eval_binding(&mut self, name: &str, value: &Value) -> JsResult<bool> {
        let Some(binding) = self
            .eval_bindings
            .iter()
            .find(|binding| binding.name == name)
        else {
            return Ok(false);
        };
        let (slot, index, frame, declared_read_only) = (
            binding.slot,
            binding.index,
            binding.frame,
            binding.read_only,
        );
        let strict = self.current_strict();
        // A forwarded binding has only its closure entry, so the reason a store is refused
        // travels with the site rather than coming from the declaring frame's variable
        // table — which can be long gone by the time this runs.
        if matches!(slot, EvalSlot::Captured) {
            let Some(cell) = self
                .frames
                .get(frame)
                .and_then(|owner| owner.bytecode.env.cells.get(index).cloned())
            else {
                return Ok(false);
            };
            // The two read-only reasons answer differently: a `const` is always a
            // `TypeError`, a named function expression's own name is only one in strict
            // mode (`SetMutableBinding` with `S = false` drops a sloppy store silently).
            return match declared_read_only {
                js_compile::bytecode::EvalVisible::READ_ONLY_CONST => {
                    Err(self.read_only_local(name))
                }
                js_compile::bytecode::EvalVisible::READ_ONLY_FUNCTION_NAME if strict => {
                    Err(self.read_only_local(name))
                }
                js_compile::bytecode::EvalVisible::READ_ONLY_FUNCTION_NAME => Ok(true),
                _ => {
                    cell.set(value.clone());
                    Ok(true)
                }
            };
        }
        let Some(owner) = self.frames.get_mut(frame) else {
            return Ok(false);
        };
        match slot {
            EvalSlot::Arg => match owner
                .bytecode
                .code
                .arg_cell
                .get(index)
                .copied()
                .unwrap_or(-1)
            {
                cell if cell >= 0 => {
                    if let Some(cell) = owner.cells.get(cell as usize) {
                        cell.set(value.clone());
                    }
                }
                _ => {
                    if let Some(slot) = self.values.get_mut(owner.values_base + index) {
                        *slot = value.clone();
                    }
                }
            },
            EvalSlot::Local => {
                let declared = owner.bytecode.code.code.vars.get(index);
                // A `const` is read-only even through `eval`. The realm records this for
                // globals (see `lexical_consts`), but a local's `const`-ness is only in
                // the bytecode, so this is where it has to be enforced.
                if declared.is_some_and(|var| var.is_const) {
                    return Err(self.read_only_local(name));
                }
                // The name of a named function expression is read-only too, but only
                // strict mode reports the attempt: a sloppy `eval("m = 1")` where `m` is
                // such a name is ignored, the same as a direct store would be.
                if declared.is_some_and(|var| var.kind == js_compile::VarKind::FunctionName) {
                    return if strict {
                        Err(self.read_only_local(name))
                    } else {
                        Ok(true)
                    };
                }
                match owner
                    .bytecode
                    .code
                    .loc_cell
                    .get(index)
                    .copied()
                    .unwrap_or(-1)
                {
                    cell if cell >= 0 => {
                        if let Some(cell) = owner.cells.get(cell as usize) {
                            cell.set(value.clone());
                        }
                    }
                    _ => {
                        let slot = owner.operand_base - owner.bytecode.code.code.vars.len() + index;
                        if let Some(slot) = self.values.get_mut(slot) {
                            *slot = value.clone();
                        }
                    }
                }
            }
            // Handled above, before the frame is borrowed mutably.
            EvalSlot::Captured => {
                unreachable!("a forwarded binding is stored before the frame borrow")
            }
        }
        Ok(true)
    }

    /// The `TypeError` an assignment to a read-only binding raises.
    fn read_only_local(&self, name: &str) -> Signal {
        Signal::Throw(self.make_error("TypeError", &format!("'{name}' is read-only")))
    }

    /// Declare `name` as a variable of the frame that called the running `eval`.
    ///
    /// `None` when there is no direct eval in progress, or it was called from the top
    /// level — then the caller's variable environment *is* the global one and the
    /// existing path is right.
    fn declare_eval_local(&mut self, name: &str) -> Option<Gc<Cell>> {
        let caller = self.eval_caller.flatten()?;
        // The bottom frame is the top-level script, whose variable environment *is* the
        // global one — so `eval("var x = 1")` at the top level still creates a global.
        if caller == 0 {
            return None;
        }
        // A name the eval's *own* variable environment already binds is not a new
        // variable: `eval("var arguments = 1")` inside a parameter list writes that list's
        // `arguments`, and creating a second binding would leave the first — the one
        // closures read — untouched. A binding of an *outer* frame does not count: a
        // declaration shadows it rather than writing through.
        //
        // A forwarded binding records `frame` as the calling frame too (its cell lives in
        // that frame's closure), but it is an enclosing function's binding, so it takes
        // the shadowing path with the real outer ones: `function t(){ var c = 'outer';
        // function f(a = eval('var c = 1'), p = () => c){} }` must leave `t`'s `c` alone.
        if self.eval_bindings.iter().any(|binding| {
            binding.name == name
                && binding.frame == caller
                && !matches!(binding.slot, EvalSlot::Captured)
        }) {
            return None;
        }
        let phase = if self.in_parameter_list_at(caller) {
            0
        } else {
            1
        };
        self.frame_local_vars(caller)?;
        let local_vars = self.frames.get(caller)?.local_vars.clone()?;
        if let Some(cell) = local_vars.get(name, 1) {
            return Some(cell);
        }
        let cell = self.new_cell(Value::Undefined);
        // §19.2.1.3 `EvalDeclarationInstantiation` creates every binding it adds with
        // `deletable = *true*`. That is the whole of
        // `eval("var x; delete x; x")` being a `ReferenceError`.
        Some(local_vars.declare_deletable(name, phase, cell))
    }

    /// Make sure `frame` has a `LocalVars`, creating it on demand.
    fn frame_local_vars(&mut self, frame: usize) -> Option<Gc<LocalVars>> {
        if let Some(local_vars) = &self.frames.get(frame)?.local_vars {
            return Some(local_vars.clone());
        }
        let local_vars = Gc::new(self.heap, LocalVars::new());
        self.frames.get_mut(frame)?.local_vars = Some(local_vars.clone());
        Some(local_vars)
    }

    /// Whether the code currently running is strict.
    ///
    /// Read off the frame's function, which is where the parser's answer ended up; a
    /// native function never runs strict-only checks, and there is no frame at all
    /// before the first script.
    pub fn current_strict(&self) -> bool {
        self.frames
            .last()
            .is_some_and(|frame| frame.bytecode.code.code.strict)
    }

    /// Initialise a declared global, which is what ends its dead zone.
    ///
    /// A `var` global becomes a property of the global object: writable, so a later
    /// assignment goes through, and non-configurable, so `delete` refuses.
    fn init_global(&mut self, slot: usize, value: Value) -> JsResult<()> {
        let (name, lexical, _) = self.global_binding(slot);
        // A direct `eval` body has no `this` binding of its own: §19.2.1 runs it in the
        // caller's environment, and the compiler emits a name reference for `this` so an
        // arrow built there captures a lookup. This store is what `super()` takes — an
        // *initialisation* rather than an assignment — and it has to land on that same
        // cell or it would define a `globalThis.this` while the constructor's local stayed
        // in the dead zone
        // (`staging/sm/class/derivedConstructorArrowEvalSuperCall.js`).
        //
        // It comes **first**, ahead of the strict-eval scope below: `this` is a reserved
        // word, so no `var this` can exist and a `this` cell in the eval's own scope is
        // never legitimate — creating one (which is what the strict path did, since a
        // class constructor makes every direct eval inside it strict) hid the caller's
        // binding from both this store and the reads that follow.
        //
        // The double-initialisation wording is the one the reference reports for this
        // route; its var-ref form (`put_var_ref_check_init`) uses the same.
        if name == "this"
            && let Some(cell) = self.eval_this.clone()
        {
            if !matches!(cell.get(), Value::Uninitialized) {
                return Err(Signal::Throw(
                    self.make_error("ReferenceError", "this is not initialized"),
                ));
            }
            cell.set(value);
            return Ok(());
        }
        // A `var` declared by a strict `eval` currently running belongs to the eval's
        // scope, not to the global object: `eval("var v = 1")` must not make
        // `typeof v` answer `"number"` afterwards, and `var g = 1; eval("'use strict';
        // var g = 5")` must leave the global `g` alone — the eval declares a *new*
        // binding of its own (`EvalDeclarationInstantiation` gives a strict eval a fresh
        // variable environment). The cell was created by `declare_var_global` at
        // declaration time holding `undefined`; this store is what makes it readable.
        if !lexical && let Some(scope) = self.eval_scope.last() {
            match scope.get_own(&name) {
                Some(cell) => cell.set(value),
                None => scope.insert(name, self.box_alloc(self.try_new_cell(value))?),
            }
            return Ok(());
        }
        // A name an *outer* eval's scope or the caller's frame binds is written through
        // rather than shadowed: nothing was declared into the running eval's own scope, so
        // the binding the read resolves to is the one the store has to reach.
        for scope in self.eval_scope.iter().rev() {
            if let Some(cell) = scope.get_own(&name) {
                cell.set(value);
                return Ok(());
            }
        }
        if lexical {
            // The cell exists (created at declaration time) holding the dead-zone
            // marker; storing the value is what makes the binding readable.
            if let Some(cell) = self.realm.globals.get(&name).cloned() {
                cell.set(value);
                return Ok(());
            }
            let cell = self.box_alloc(self.try_new_cell(value))?;
            self.realm.globals.insert(name, cell);
            return Ok(());
        }
        let global = self.realm.global.clone();
        // Writable and enumerable, but *not* configurable: `delete globalThis.v` has
        // to answer `false` and leave the binding in place. `with_attributes` ties
        // `configurable` to `writable`, so the property is built field by field.
        global.define(
            &name,
            Property {
                value: Some(value),
                writable: true,
                enumerable: true,
                configurable: false,
                ..Property::default()
            },
        );
        Ok(())
    }

    /// The `TypeError` a store to a `const` global raises.
    fn read_only_global(&self, name: &str) -> Signal {
        Signal::Throw(self.make_error("TypeError", &format!("'{name}' is read-only")))
    }

    /// The `ReferenceError` a store to a not-yet-initialised lexical global raises.
    fn dead_zone_global(&self, name: &str) -> Signal {
        Signal::Throw(self.make_error("ReferenceError", &format!("'{name}' is not initialized")))
    }

    // -- properties ---------------------------------------------------------

    /// Read `object[key]`, following the prototype chain.
    ///
    /// An inherited accessor runs with the *receiver* as `this`, which is why the
    /// lookup returns the owner rather than just the value.
    pub fn get_property(&mut self, object: &Gc<JsObject>, key: &str) -> JsResult<Option<Value>> {
        self.get_property_key(object, &PropertyKey::from(key))
    }

    /// [`Interp::get_property`] with a key that may be a symbol.
    pub fn get_property_key(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<Value>> {
        self.get_property_key_for(object, None, key)
    }

    /// [`Interp::get_property_key`], with an explicit `this` for an inherited accessor.
    ///
    /// The receiver matters when the property is found on a *prototype*: a getter has to
    /// see the object the read started from. For a primitive that is the primitive
    /// itself — `Symbol("x").description` runs the getter with the symbol as `this`,
    /// not with `Symbol.prototype` — which is why the receiver cannot be inferred from
    /// the owner.
    pub fn get_property_key_for(
        &mut self,
        object: &Gc<JsObject>,
        receiver: Option<&Value>,
        key: &PropertyKey,
    ) -> JsResult<Option<Value>> {
        // A proxy answers for itself, before any of the shortcuts below: `new
        // Proxy([], {get: …})` must not read `length` out of an element vector it does not
        // have.
        if object.proxy_state().is_some() {
            let receiver = receiver
                .cloned()
                .unwrap_or_else(|| Value::Object(object.clone()));
            return self.proxy_get(object, &receiver, key);
        }
        // A host class's `get_property` trap replaces the whole read, prototype walk
        // included — that is what makes a native accessor free rather than a JavaScript
        // getter call.
        if let Some(exotic) = object.exotic() {
            let receiver_value = receiver
                .cloned()
                .unwrap_or_else(|| Value::Object(object.clone()));
            if let Some(value) = exotic.get_property(self, object, key, &receiver_value)? {
                return Ok(Some(value));
            }
            // With no `get_property` trap, a `get_own_property` trap still answers for the
            // object itself: `[[Get]]` asks each object in the chain for its own descriptor
            // and the hook lives exactly there. A key the trap reports as absent is still
            // looked for on the prototype, which is why the search resumes *above*.
            if let Some(property) = exotic.get_own_property(self, object, key)? {
                return match property {
                    Some(property) => self.read_property(property, object, receiver),
                    None => match lookup_key_above(object, key) {
                        Some((_, property)) => self.read_property(property, object, receiver),
                        None => Ok(None),
                    },
                };
            }
        }
        // `caller`/`arguments` on a **constructible** function are `undefined`, and on every
        // other callable they throw through `%ThrowTypeError%` on `Function.prototype`.
        // The `[[Get]]` short-circuit therefore belongs to this one arm.
        //
        // Constructibility is exactly the split the reference makes: `function f(){}` and
        // `function f(){"use strict"}` both answer `undefined`, while a method, an arrow, a
        // generator and a `bind`-ed function all throw. It is not a proxy for "is a normal
        // function" — it *is* the predicate, which is why no extra marker is needed.
        if let Some(text) = key.as_str()
            && (text == "caller" || text == "arguments")
            && object.is_constructor()
            && object.is_callable()
            && !object.is_bound_function()
            // Built-in functions have no `[[Realm]]`/script body for the legacy
            // `caller`/`arguments` rule; they go to `%ThrowTypeError%` like other
            // non-ECMAScript functions (`extensions/newer-type-functions-caller-arguments`).
            && !object.is_native_function()
            // …and only when the body is **sloppy**. A strict body reaches the
            // `%ThrowTypeError%` pair on `Function.prototype` instead, which is what the
            // whole `Function/15.3.5.4_2-*gs` family is written against
            // (`onlyStrict`, so every function in them is strict).
            && !object.function_is_strict()
            && object.own_property(text).is_none()
        {
            return Ok(Some(Value::Undefined));
        }
        // The element-vector and `length` shortcuts are string-only: an array index
        // has no symbol spelling.
        if let Some(text) = key.as_str() {
            if let Some(value) = self.own_element(object, text) {
                return Ok(Some(value));
            }
            // `length` is not stored as a property: an array's length is its element
            // count, and keeping one copy of it is what makes `push`/`pop` and
            // `a.length = n` agree.
            if let Some(length) = object.array_length()
                && text == "length"
            {
                // Not `Value::Int(length as i32)`: see [`length_value`].
                return Ok(Some(crate::object::length_value(length)));
            }
        }
        // A proxy or a hooked exotic object anywhere above `object` makes the static
        // table walk below wrong: a proxy's own table is *empty by design* (the properties
        // live on its target), so the walk skipped that link entirely and everything behind
        // it read as `undefined`. `Object.create(new Proxy({get x(){return this}}, {})).x`
        // was the smallest case; test262's `Proxy/get/trap-is-{missing,null,undefined}
        // -target-is-proxy.js` are the four.
        if Self::chain_needs_dispatch(object) {
            return self.walk_get(object, receiver, key);
        }
        match lookup_key(object, key) {
            Some((_, property)) => self.read_property(property, object, receiver),
            None => Ok(None),
        }
    }

    /// `[[Get]]` over the prototype chain, one link at a time, with every link allowed to
    /// answer for itself.
    ///
    /// The counterpart of the `lookup_key` shortcut above, used only when a link needs
    /// dispatch. Each step is a real `[[GetOwnProperty]]` (so a proxy traps and an exotic
    /// object hooks) and the read reports to `receiver`, which is what makes `this` inside
    /// an inherited getter the object the read started from.
    fn walk_get(
        &mut self,
        start: &Gc<JsObject>,
        receiver: Option<&Value>,
        key: &PropertyKey,
    ) -> JsResult<Option<Value>> {
        let receiver = receiver
            .cloned()
            .unwrap_or_else(|| Value::Object(start.clone()));
        let mut current = Some(start.clone());
        while let Some(holder) = current {
            // A **proxy** in the chain answers `[[Get]]` itself — trap or not — so the walk
            // has to ask it, not read its (empty) own-property table. `Object.create(new
            // Proxy({}, {get: () => 3})).anything` is 3, and asking for the own property
            // instead found nothing.
            if let Some(value) = self.proxy_get(&holder, &receiver, key)? {
                return Ok(Some(value));
            }
            // A host class's `get_property` trap replaces the whole read for that holder,
            // prototype walk included — the same rule `get_property_key_for` applies to the
            // first object.
            if let Some(exotic) = holder.exotic()
                && let Some(value) = exotic.get_property(self, &holder, key, &receiver)?
            {
                return Ok(Some(value));
            }
            if let Some(property) = self.object_get_own_property(&holder, key)? {
                return self.read_property(property, &holder, Some(&receiver));
            }
            current = self.object_prototype_of(&holder)?;
        }
        Ok(None)
    }

    /// Whether `object` or anything above it has properties that cannot be read out of a
    /// property table — a proxy, or an exotic object with a `get_own_property` hook.
    ///
    /// The static shortcut in [`Interp::get_property_key_for`] is worth keeping because it
    /// is the hot path for every property read; this is the check that decides whether it
    /// is safe to take it.
    fn chain_needs_dispatch(object: &Gc<JsObject>) -> bool {
        // A module namespace answers through `[[GetOwnProperty]]` (§10.4.6), and a
        // *deferred* one evaluates its module there — so the static property-table walk is
        // the wrong shortcut for it. This is the receiver's own marker, checked first: a
        // namespace's `[[Prototype]]` is null, so `chain()` below is empty for it and the
        // loop would never see it. Non-deferred namespaces pay a walk instead of a table
        // lookup; there are never many of them and they are read by importers.
        if object.module_namespace_marker() {
            return true;
        }
        object.chain().iter().any(|ancestor| {
            ancestor.proxy_state().is_some()
                || ancestor.exotic().is_some()
                || ancestor.module_namespace_marker()
        })
    }

    /// The value a property read answers.
    ///
    /// One place rather than three, because an accessor has to run with the *receiver* as
    /// `this` whether the descriptor came from the property table, an exotic
    /// `get_own_property` trap, or a prototype above one.
    fn read_property(
        &mut self,
        property: Property,
        object: &Gc<JsObject>,
        receiver: Option<&Value>,
    ) -> JsResult<Option<Value>> {
        if property.is_accessor() {
            match &property.getter {
                Some(getter) if !matches!(getter, Value::Undefined) => {
                    let receiver = receiver
                        .cloned()
                        .unwrap_or_else(|| Value::Object(object.clone()));
                    self.call_value(getter.clone(), receiver, Vec::new())
                        .map(Some)
                }
                // An accessor with no getter reads as `undefined`.
                _ => Ok(Some(Value::Undefined)),
            }
        } else {
            Ok(property.value)
        }
    }

    /// `super.key` — start the search at `proto`, but report to `receiver`.
    ///
    /// The difference from [`Interp::get_property`] is exactly the receiver: a getter
    /// found on the prototype of a class has to see the *instance* as `this`, and a
    /// plain property read off `proto` would lose that.
    fn super_read(&mut self, receiver: &Value, proto: &Value, key: &Value) -> JsResult<Value> {
        let start = self.require_object(proto)?;
        let key = self.propkey(key)?;
        // `MakeSuperPropertyReference` ends with `RequireObjectCoercible(baseValue)`, so a
        // null base is a `TypeError` here too — `class C extends null { m(){ super.x } }`
        // (`prop-{dot,expr}-cls-null-proto`). The branch below is therefore unreachable for
        // `super`, and kept only because `require_object` is the same gate every other
        // caller goes through.
        if matches!(proto, Value::Null) {
            return Ok(Value::Undefined);
        }
        // `super.x` is `OrdinaryGet` with `startObject` as the base, so a namespace on the
        // way is asked for its exports list — and a deferred one evaluates there, for a
        // name the base does *not* have as much as for one it does.
        self.trigger_deferred_namespace_for_key(&start, &key)?;
        match lookup_key(&start, &key) {
            Some((_, property)) if property.is_accessor() => match &property.getter {
                Some(getter) if !matches!(getter, Value::Undefined) => {
                    self.call_value(getter.clone(), receiver.clone(), Vec::new())
                }
                _ => Ok(Value::Undefined),
            },
            Some((_, property)) => Ok(property.value.unwrap_or(Value::Undefined)),
            None => Ok(Value::Undefined),
        }
    }

    /// `super.key = value` — a store that starts at `proto` but lands on `receiver`.
    ///
    /// A setter found on the prototype runs with `receiver` as `this`; a data property
    /// is shadowed by a new own property on the receiver, the same rule an ordinary
    /// assignment follows.
    fn super_write(
        &mut self,
        receiver: &Value,
        proto: &Value,
        key: &Value,
        value: Value,
    ) -> JsResult<()> {
        // §6.2.3.2 step 6.c: a failed `[[Set]]` is a `TypeError` only when the reference
        // is strict, and a `Super Reference`'s strict flag is the strictness of the code
        // that wrote it (§13.3.7's `super` reference is created with `strict` from the
        // running context). A sloppy method assigning to a frozen `super` property
        // therefore fails *silently* — `super.y = 9` after `Object.freeze(obj)` must not
        // throw, while the same line in a strict method must
        // (`super/prop-{dot,expr}-obj-ref-non-strict` against their strict siblings).
        let strict = self.frame().bytecode.code.code.strict;
        let on_failure = if strict {
            DeleteFailure::Throw
        } else {
            DeleteFailure::Ignore
        };
        let target = self.require_object(receiver)?;
        let key = self.propkey(key)?;
        // §6.2.3.2 step 6.b: `base.[[Set]]` is reached through `RequireObjectCoercible` on
        // the reference's base, and a `super` base can be `null` — `Object.setPrototypeOf(C,
        // null); C.m()` leaves `super` with no base to write through, which is a
        // `TypeError` in **both** modes (it is not a failed `[[Set]]`, it is an unusable
        // reference: `target-super-{identifier,computed}-reference-null`).
        if matches!(proto, Value::Null) || matches!(proto, Value::Undefined) {
            return Err(self.type_error("super has no base object to write through"));
        }
        if !matches!(proto, Value::Null)
            && let Some((owner, property)) = lookup_key(&self.require_object(proto)?, &key)
        {
            // §10.4.6.6 / `OrdinarySetWithOwnDescriptor`: the descriptor is fetched from the
            // prototype before the store, which is where a deferred namespace evaluates.
            self.trigger_deferred_namespace_for_key(&owner, &key)?;
            if property.is_accessor() {
                if let Some(setter) = &property.setter
                    && !matches!(setter, Value::Undefined)
                {
                    self.call_value(setter.clone(), receiver.clone(), vec![value])?;
                }
                return Ok(());
            }
            // A data property on the prototype is writable or not; reading `owner` at
            // all is only for the attribute check.
            if !property.writable {
                return match on_failure {
                    DeleteFailure::Throw => Err(self.type_error(format!("'{key}' is read-only"))),
                    DeleteFailure::Ignore => Ok(()),
                };
            }
            let _ = owner;
        }
        // `OrdinarySetWithOwnDescriptor` reaches the store only after asking the *receiver*
        // for its own descriptor — which is where a deferred namespace evaluates, and the
        // only reason `super[key] = v` runs a module whose `[[Set]]` refuses everything.
        self.trigger_deferred_namespace_for_key(&target, &key)?;
        // The receiver's `[[GetOwnProperty]]` is a real read of the binding, so a name still
        // in its dead zone throws a `ReferenceError` *here*, before the store can refuse
        // anything (`namespace/internals/super-access-to-tdz-binding`). The deferred the
        // trigger above performs is the same read for the deferred kind.
        if target.module_namespace_marker() {
            let _ = self.object_get_own_property(&target, &key)?;
        }
        // §6.2.3.2 step 6.b: the **base** runs `[[Set]]` with the receiver as `actualThis` —
        // `base.[[Set]](P, V, actualThis)`, not `receiver.[[Set]](…)`. Starting the store at
        // the receiver skipped nothing when the chain agreed, and was wrong when it did not:
        // `Object.defineProperty(D.prototype, "x", {writable: false}); super.x = 1` inside a
        // `D` method must create an own property on the instance, because
        // `D.prototype` is not on the base's chain at all — the reference answers 1 where
        // starting at the receiver found the non-writable property and threw
        // (`staging/sm/class/superPropSkips`).
        let receiver_value = Value::Object(target);
        let start = self.require_object(proto)?;
        if self.ordinary_set_with_receiver(&start, &receiver_value, &key, value, on_failure)? {
            return Ok(());
        }
        match on_failure {
            DeleteFailure::Throw => Err(self.type_error(format!("'{key}' is read-only"))),
            DeleteFailure::Ignore => Ok(()),
        }
    }

    /// The object a `super` operation needs, or the `TypeError` the spec raises.
    fn require_object(&self, value: &Value) -> JsResult<Gc<JsObject>> {
        match value.as_object() {
            Some(object) => Ok(object.clone()),
            None => Err(Signal::Throw(
                self.make_error("TypeError", "value is not an object"),
            )),
        }
    }

    /// Build the class object `define_class` produces.
    ///
    /// `[parent, ctor]` becomes `[ctor, proto]`: the constructor becomes a constructor
    /// whose prototype property is a fresh object inheriting from the parent's
    /// prototype, and whose own prototype is the parent constructor — which is what makes
    /// a static method inherited too.
    fn define_class(&mut self, name: &str, flags: u32) -> JsResult<(Value, Gc<JsObject>)> {
        let ctor = self.pop();
        let parent = self.pop();
        let Value::Object(function) = &ctor else {
            return Err(Signal::Throw(
                self.make_error("TypeError", "class constructor must be a function"),
            ));
        };
        // A heritage of `null` keeps `Object.prototype` as the constructor's prototype
        // but gives the instances no prototype at all.
        let (parent_ctor, parent_proto) = if flags & 1 != 0 {
            match &parent {
                Value::Null => (Some(self.realm.function_proto.clone()), None),
                Value::Object(parent_class) => {
                    // `IsConstructor`, not `IsCallable`: §15.7.14 ClassDefinitionEvaluation
                    // step 9 rejects a heritage without `[[Construct]]` *before* reading
                    // `superclass.prototype`, so an arrow function and a generator — both
                    // callable, neither constructible — are a `TypeError` and their
                    // `prototype` getter must never run
                    // (`subclass/superclass-arrow-function`, `…-generator-function`).
                    if !parent_class.is_constructor() {
                        return Err(Signal::Throw(
                            self.make_error("TypeError", "parent class must be constructor"),
                        ));
                    }
                    let proto = self.get_property(parent_class, "prototype")?;
                    match proto {
                        Some(Value::Object(proto)) => (Some(parent_class.clone()), Some(proto)),
                        Some(Value::Null) => (Some(parent_class.clone()), None),
                        _ => {
                            return Err(Signal::Throw(self.make_error(
                                "TypeError",
                                "parent prototype must be an object or null",
                            )));
                        }
                    }
                }
                _ => {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "parent class must be constructor"),
                    ));
                }
            }
        } else {
            (
                Some(self.realm.function_proto.clone()),
                Some(self.realm.object_proto.clone()),
            )
        };
        let proto = self.box_alloc(self.try_new_object(parent_proto))?;
        function.set_proto(parent_ctor);
        // A class is not callable without `new`, and its `prototype` is not writable —
        // both follow from being a class and are what `class A {}; A()` throws on.
        function.set_class_constructor(true);
        // A constructor is evaluated as a method **of the class prototype**
        // (§15.7.14: `ClassElementEvaluation` runs `DefineMethod` with `proto` for the
        // `constructor` element), so that is its `[[HomeObject]]` — which is what makes
        // `super.x` inside a derived constructor look up `B.prototype`'s prototype, i.e.
        // `A.prototype`. Leaving this `None` gave every constructor a `super` base of
        // `null`: `super.x` threw "value is not an object" instead of reading
        // `A.prototype.x` (`super/in-constructor`), and a `super[k] = v` whose receiver
        // is a deferred namespace threw *before* the `[[Set]]` that evaluates it
        // (`import-defer/…-super-property-set-exported`).
        function.set_constructor_home_object(proto.clone());
        self.set_function_name(&ctor, name);
        self.define_class_properties(function, &ctor, &proto)?;
        Ok((ctor, proto))
    }

    /// Give the constructor its `prototype` and `length`, and the prototype its
    /// `constructor` back-pointer.
    fn define_class_properties(
        &mut self,
        function: &Gc<JsObject>,
        ctor: &Value,
        proto: &Gc<JsObject>,
    ) -> JsResult<()> {
        proto.define(
            "constructor",
            Property::with_attributes(ctor.clone(), true, false),
        );
        function.define(
            "prototype",
            Property::prototype_of(Value::Object(proto.clone()), false),
        );
        if let Some(bytes) = bytecode_of(function) {
            let length = bytes.code.code.defined_args;
            function.define(
                "length",
                Property::name_or_length(Value::Int(length as i32)),
            );
        }
        Ok(())
    }

    /// The own array element `key` names, if this object has one.
    fn own_element(&self, object: &Gc<JsObject>, key: &str) -> Option<Value> {
        // A typed array's elements live in its buffer, not in a property list: reading one
        // goes through the view's element type so a bounds check and a detached buffer are
        // both handled there.
        //
        // The key test is `CanonicalNumericIndexString`, not `array_index`, and the
        // difference is the whole of `Get/key-is-out-of-bounds`: `"-1"`, `"1.5"` and
        // `"-0"` are canonical numeric indices of a typed array, so §10.4.5.4 answers them
        // from `IntegerIndexedElementGet` — `undefined` — and the prototype chain is never
        // consulted. Testing with `array_index` rejected all three, which let a throwing
        // getter installed on `TypedArray.prototype["-1"]` run.
        if object.typed_array_parts().is_some() {
            let property_key = PropertyKey::from(key);
            let numeric = canonical_numeric_index(&property_key)?;
            if typed_array_index_is_valid(object, numeric) {
                return object.typed_array_element(numeric as usize);
            }
            // Canonical, but not a valid index: `undefined`, and *final*.
            return Some(Value::Undefined);
        }
        let index = array_index(key)?;
        // A hole answers `None`, not `undefined`: it is *not* an own property, so the read
        // has to continue up the prototype chain. Mapping it to `undefined` here ended the
        // search early, which is why `Array.prototype[1] = 9` could not be seen through
        // `[1,,3][1]`.
        match object.array_get(index as usize) {
            Some(Value::Hole) | None => None,
            other => other,
        }
    }

    /// Store `object[key] = value`, honouring setters and inherited properties.
    pub fn set_property(&mut self, object: &Gc<JsObject>, key: &str, value: Value) -> JsResult<()> {
        self.set_property_with(object, key, value, DeleteFailure::Throw)
    }

    /// Store a property, choosing what to do when the object refuses.
    ///
    /// A rejected store is a `TypeError` in strict mode and a silent no-op in sloppy
    /// mode, which is the one place assignment differs by mode. Native code (the array
    /// methods, `JSON`) always asks for the throw.
    pub fn set_property_with(
        &mut self,
        object: &Gc<JsObject>,
        key: &str,
        value: Value,
        on_failure: DeleteFailure,
    ) -> JsResult<()> {
        self.set_property_with_key(object, &PropertyKey::from(key), value, on_failure)
    }

    /// [`Interp::set_property_with`] with a key that may be a symbol.
    pub fn set_property_with_key(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        value: Value,
        on_failure: DeleteFailure,
    ) -> JsResult<()> {
        // `set_property_with_key_receiver_aware` answers the `[[Set]]` boolean; with
        // `DeleteFailure::Throw` a refusal is already an error, so the only `false` this
        // can see is the sloppy-mode `Ignore` one, which the total store reports as a
        // silent success.
        self.set_property_with_key_receiver_aware(object, key, value, on_failure)
            .map(|_| ())
    }

    /// [`Interp::set_property_with_key`], for a receiver that *is* the object.
    ///
    /// The receiver split lives one level up, in
    /// [`Interp::set_property_with_key_receiver`]: a typed array's canonical index with a
    /// different receiver goes to `OrdinarySetWithOwnDescriptor` on that receiver instead
    /// of ever reaching this function (§10.4.5.5 step 1.b). Everything here therefore
    /// stores into `object` itself, which is why the element branch below converts `V`
    /// before asking whether the index is valid: `V` may put it back in bounds
    /// (`Set/resized-out-of-bounds-to-in-bounds-index`).
    fn set_property_with_key_receiver_aware(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        value: Value,
        on_failure: DeleteFailure,
    ) -> JsResult<bool> {
        // §10.4.6.7: a module namespace's `[[Set]]` **always** returns false — for an
        // exported name, for a name that is not exported, and for `@@toStringTag` alike.
        // Nothing about the receiver or the value changes that, so the whole operation is
        // one answer.
        //
        // Not implementing it explicitly left the ordinary algorithm in charge, and that
        // says "true" for names the namespace does not own as soon as the value matches or
        // the key is writable, so `Reflect.set(ns, 'local1', …)` answered `true` and strict
        // assignment stopped throwing (`await-ns-set-strict`).
        if object.module_namespace_marker() {
            return match on_failure {
                DeleteFailure::Ignore => Ok(false),
                DeleteFailure::Throw => Err(self.type_error(format!(
                    "cannot assign to property '{key}' of a module namespace object"
                ))),
            };
        }
        // A proxy's `set` trap decides, and its `false` means the same thing an
        // ordinary refusal means: a `TypeError` in strict code, nothing in sloppy code.
        if object.proxy_state().is_some() {
            let receiver = Value::Object(object.clone());
            if let Some(accepted) = self.proxy_set(object, key, value.clone(), &receiver)? {
                return match (accepted, on_failure) {
                    (true, _) => Ok(true),
                    (false, DeleteFailure::Ignore) => Ok(false),
                    (false, DeleteFailure::Throw) => {
                        Err(self.type_error(format!("proxy 'set' refused to write '{key}'")))
                    }
                };
            }
        }
        // A host class's `set_property` trap decides for itself. `Some(false)` is a
        // refusal and means exactly what a proxy's `false` means.
        if let Some(exotic) = object.exotic() {
            let receiver = Value::Object(object.clone());
            if let Some(accepted) = exotic.set_property(self, object, key, &value, &receiver)? {
                return match (accepted, on_failure) {
                    (true, _) => Ok(true),
                    (false, DeleteFailure::Ignore) => Ok(false),
                    (false, DeleteFailure::Throw) => {
                        Err(self.type_error(format!("property '{key}' is read-only")))
                    }
                };
            }
        }
        // The element and `length` shortcuts only exist for string keys: an array
        // index has no symbol spelling, and a symbol named `length` is an ordinary
        // property.
        let text = key.as_str();
        // A typed array's elements are a window onto its buffer: the store has to go
        // through the view's element type so the value is wrapped (or clamped) and so an
        // out-of-range or detached write is a silent no-op, as the spec says.
        //
        // The key test is `CanonicalNumericIndexString`, like every other index operation
        // on a view: `ta["-0"] = 1` and `ta["1.5"] = 1` are stores to an *element* that
        // does not exist, so they do nothing and leave no own property behind
        // (`Set/key-is-minus-zero`). Testing with `array_index` sent both to the ordinary
        // path, which created a property named `"-0"`.
        //
        // The conversion comes **first**, before the index is checked at all, and that
        // order is observable twice over:
        //
        // * `V` can put the index back in bounds — `resized-out-of-bounds-to-in-bounds-index`
        //   has a `valueOf` that resizes a 0-byte buffer to 1, and `ta[0] = value` must
        //   then store the converted value;
        // * `Set/tonumber-value-throws` assigns to `ta["1.1"]`, `ta["-0"]`, `ta["-1"]` and
        //   `ta["2"]` — every one of them an invalid index — and expects the `valueOf` to
        //   run and its exception to escape.
        //
        // So this is `IntegerIndexedElementSet`, which is `ToNumber`/`ToBigInt` and then a
        // validity check, not a validity check that skips the conversion. The store itself
        // is a no-op when the index is invalid by then, which is why no extra guard is
        // needed around `typed_array_set`.
        if let Some(element) = object.typed_array_element_type()
            && let Some(numeric) = canonical_numeric_index(key)
        {
            // §10.4.5.5 step 1.b.ii again, on the storing path: an immutable buffer refuses
            // *before* `V` is converted, so `ta[0] = {valueOf(){...}}` never runs the
            // `valueOf` at all. Letting it reach `typed_array_set` would convert first and
            // only then answer the `&'static str` refusal, which is one step too late.
            if object.typed_array_is_immutable() {
                return match on_failure {
                    DeleteFailure::Ignore => Ok(false),
                    DeleteFailure::Throw => Err(self.type_error("ArrayBuffer is immutable")),
                };
            }
            // A BigInt view refuses a Number and a numeric one refuses a Symbol; the spec
            // makes both a `TypeError` rather than a silent skip. The conversion runs here,
            // in `Interp`, because it is script-observable and the storage borrow inside
            // `typed_array_set` must not be held across it.
            let stored = self.element_value(element, value)?;
            if typed_array_index_is_valid(object, numeric)
                && let Some(Err(reason)) = object.typed_array_set(numeric as usize, stored)
            {
                return Err(self.type_error(reason));
            }
            return Ok(true);
        }
        if let Some(text) = text
            && let Some(index) = array_index(text)
            && object.is_array()
        {
            // An accessor defined on an index lives in the property table while the
            // element slot is a hole, so the store has to go through the property first.
            // Writing the vector directly skipped the setter entirely.
            if let Some(existing) = object.own_property_key(key) {
                if existing.is_accessor() {
                    return match existing.setter.clone() {
                        Some(setter) if !matches!(setter, Value::Undefined) => {
                            let receiver = Value::Object(object.clone());
                            self.call_value(setter, receiver, vec![value])?;
                            Ok(true)
                        }
                        _ => match on_failure {
                            DeleteFailure::Throw => Err(self.type_error(format!(
                                "cannot set property '{text}', it has only a getter"
                            ))),
                            DeleteFailure::Ignore => Ok(false),
                        },
                    };
                }
                if !existing.writable {
                    return match on_failure {
                        DeleteFailure::Throw => {
                            Err(self.type_error(format!("'{text}' is read-only")))
                        }
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
            }
            {
                // Growing the array needs a writable `length`.
                if (index as usize) >= object.array_length().unwrap_or(0)
                    && !object.length_writable()
                {
                    return match on_failure {
                        DeleteFailure::Throw => Err(self.type_error("'length' is read-only")),
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
                // Adding an index past the end makes the array longer, which a
                // non-extensible array refuses. Sealing an array does *not* close it to
                // this: `Object.seal([1,2,3]).length = 5` grows it, because `length` stays
                // writable — only `preventExtensions` refuses a new index.
                if index as usize >= object.array_length().unwrap_or(0) && !object.is_extensible() {
                    return match on_failure {
                        DeleteFailure::Throw => Err(self.type_error(format!(
                            "cannot add property '{key}', object is not extensible"
                        ))),
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
                // Filling a hole creates an own element where there was none, which a
                // non-extensible array refuses — the same `CreateDataProperty` step that
                // turns away an index past the end. `Object.seal([1,,3])[1] = 9` stays a
                // hole; `Object.preventExtensions` and sealing both make the object
                // non-extensible.
                if !object.is_extensible()
                    && matches!(object.array_get(index as usize), None | Some(Value::Hole))
                    && !object.has_own_key(key)
                {
                    return match on_failure {
                        DeleteFailure::Throw => Err(self.type_error(format!(
                            "cannot add property '{key}', object is not extensible"
                        ))),
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
                if object.element_is_locked(index) {
                    return match on_failure {
                        DeleteFailure::Throw => {
                            Err(self.type_error(format!("'{key}' is read-only")))
                        }
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
                // The element vector is only half of `[[Set]]` for an index: the
                // prototype chain is consulted first, and a setter there answers instead
                // of the element store. This branch used to write the element directly, so
                // an `Object.defineProperty(Array.prototype, '0', {set})` never ran —
                // `arr[0] = 7` stored 7 in the array and left the setter untouched, where
                // the reference calls the setter and the array keeps no own index.
                //
                // An *exotic* prototype has no entry to find, because its indices live
                // outside the property table — `Object.setPrototypeOf([], typedArray)`
                // then looked like "nothing on the chain" and the store created the
                // element, where the view's `[[Set]]` answers `true` and does nothing for
                // an invalid index (`key-is-canonical-invalid-index-prototype-chain-set`
                // checks the array's `length` stays 0). So the dispatch comes first.
                if !object.has_own_key(key)
                    && let Some(proto) = object.proto()
                    && (proto.typed_array_element_type().is_some() || proto.proxy_state().is_some())
                {
                    let receiver = Value::Object(object.clone());
                    let accepted =
                        self.ordinary_set_with_receiver(&proto, &receiver, key, value, on_failure)?;
                    return if accepted {
                        Ok(true)
                    } else {
                        match on_failure {
                            DeleteFailure::Throw => {
                                Err(self.type_error(format!("'{key}' is read-only")))
                            }
                            DeleteFailure::Ignore => Ok(false),
                        }
                    };
                }
                if let Some((owner, property)) = lookup_key(object, key)
                    && !owner.ptr_eq(object)
                {
                    match &property {
                        property if property.is_accessor() => {
                            match &property.setter {
                                Some(setter) if !matches!(setter, Value::Undefined) => {
                                    let receiver = Value::Object(object.clone());
                                    self.call_value(setter.clone(), receiver, vec![value])?;
                                }
                                _ => {
                                    return match on_failure {
                                        DeleteFailure::Throw => Err(self.type_error(format!(
                                            "cannot set property '{text}', it has only a getter"
                                        ))),
                                        DeleteFailure::Ignore => Ok(false),
                                    };
                                }
                            }
                            return Ok(true);
                        }
                        property if !property.writable => {
                            return match on_failure {
                                DeleteFailure::Throw => {
                                    Err(self.type_error(format!("'{text}' is read-only")))
                                }
                                DeleteFailure::Ignore => Ok(false),
                            };
                        }
                        _ => {}
                    }
                }
                if self.array_alloc(object.try_array_set(
                    self.heap,
                    index as usize,
                    value.clone(),
                ))? {
                    return Ok(true);
                }
                // Past the dense limit the slot is too far out to be worth one `Value`
                // per hole — `a[2**32 - 2] = 1` is legal and the reference answers it in
                // constant time by keeping the index as an ordinary property. The store
                // used to be *dropped* here, leaving `length` at 0: a silent wrong answer
                // to a legal program.
                self.prop_alloc(object.try_define_key(
                    self.heap,
                    key,
                    Property::with_attributes(value, true, true),
                ))?;
                // Extend, never shorten: the index may be *inside* the current length (a
                // huge `length` with a sparse store), and shortening would delete the
                // sparse properties above it — including the one just stored.
                if index as usize + 1 > object.array_length().unwrap_or(0) {
                    object.array_set_length(self.heap, index as usize + 1);
                }
                return Ok(true);
            }
        }
        if text == Some("length") && object.is_array() {
            // §10.4.2.4 steps 3–5: **two** `ToNumber` conversions, then the writability
            // test. A `valueOf` that locks `length` on its second call therefore turns the
            // store into a refused write rather than a silent success
            // (`length/define-own-prop-length-coercion-order-set`).
            //
            // Exactly two, and the answer of the *second* is the one used. A third
            // conversion added here to re-derive the length as an `f64` ran the object's
            // `valueOf` again: `[].length = {valueOf(){count++; return 1}}` answered
            // `count === 3` where the reference — and `sm/Array/length-set-object` —
            // answers 2.
            //
            // `array_length_of` is `ToNumber` followed by the `ToUint32` round-trip, so it
            // already rejects everything `ArraySetLength` step 3 rejects: `a.length =
            // 4294967297` and `a.length = 4.5` are both `RangeError`s, and the old "finite
            // and non-negative then truncate" test let `[].length = 4294967297` produce a
            // length no array can hold (`Array/length/S15.4.5.1_A1.1_T1`).
            let length = self.coerce_array_length_twice(&value)? as usize;
            if !object.length_writable() {
                return match on_failure {
                    DeleteFailure::Throw => Err(self.type_error("'length' is read-only")),
                    DeleteFailure::Ignore => Ok(false),
                };
            }
            {
                // `a.length = n` with `n` below a non-configurable element cannot
                // drop that element, so the whole assignment fails. The spec makes
                // this a `TypeError` rather than a silent no-op, in any mode.
                let current = object.array_length().unwrap_or(0);
                if let Some(blocked) = object.last_undeletable_at_or_above(length, current) {
                    // Sloppy mode stops the truncation at the blocking element
                    // instead of failing; strict mode raises.
                    // Both modes stop at the blocking element; they differ in
                    // whether that is reported. The reference truncates *then*
                    // throws, so the array is left in the shortened state.
                    object.array_truncate(self.heap, blocked + 1);
                    return match on_failure {
                        DeleteFailure::Throw => {
                            Err(self.type_error(format!("cannot delete property '{blocked}'")))
                        }
                        DeleteFailure::Ignore => Ok(false),
                    };
                }
                object.array_set_length(self.heap, length);
                return Ok(true);
            }
        }
        // §10.1.9 `OrdinarySet`, and the *order* of these three steps is the whole
        // point. Step 1 reads the **own** descriptor and acts on it; step 2 **dispatches**
        // to the prototype's `[[Set]]`; and only step 3 creates a property on `object`.
        //
        // The prototype step is a dispatch, not a lookup. Walking the chain here and
        // applying whatever came back is the same thing for an ordinary prototype and
        // completely different for an exotic one: `var p = new Uint8Array(1); var o =
        // Object.create(p); o[0] = v` must ask *the view* to store index 0, and the view
        // answers "not mine, the receiver is not me" without touching the buffer. This
        // code used to find nothing owned by `o`, find no property on the view either,
        // and then create `o[0]` as an ordinary data property — so `o[0]` was the raw
        // object and never converted (`key-is-valid-index-prototype-chain-set`,
        // `key-is-canonical-invalid-index-prototype-chain-set`).
        //
        // The read-only and accessor rules of step 1 are what make
        // `Object.create(Object.freeze({x: 1})).x = 9` a no-op: the *prototype's* own
        // `[[Set]]` is asked, and it refuses on its own non-writable `x`.
        let own = match self.lookup_for_write(object, key)? {
            Some((owner, property)) if owner.ptr_eq(object) => Some(property),
            _ => None,
        };
        if let Some(property) = own {
            if property.is_accessor() {
                return match property.setter.filter(|v| !matches!(v, Value::Undefined)) {
                    Some(setter) => {
                        let receiver = Value::Object(object.clone());
                        self.call_value(setter, receiver, vec![value])?;
                        Ok(true)
                    }
                    // §10.1.9.2 step 3: an accessor with no setter refuses the write.
                    // Sloppy code swallows that refusal, strict code raises — the same
                    // rule the read-only *data* property below follows, and skipping it
                    // made `(function(){"use strict"; o.x = 9})()` on a getter-only `x`
                    // return silently. The reference answers `TypeError: 'x' is
                    // read-only`.
                    None => match on_failure {
                        DeleteFailure::Throw => {
                            Err(self.type_error(format!("'{key}' is read-only")))
                        }
                        DeleteFailure::Ignore => Ok(false),
                    },
                };
            }
            // An own non-writable data property stops here: nothing may change it.
            if !property.writable {
                return match on_failure {
                    DeleteFailure::Throw => Err(self.type_error(format!("'{key}' is read-only"))),
                    DeleteFailure::Ignore => Ok(false),
                };
            }
            // An existing writable own property keeps its attributes: only the value
            // moves. Redefining instead would reset them, which is how a
            // non-configurable global `var` used to become deletable.
            if object.write_value_key(key, value.clone()) {
                return Ok(true);
            }
        }
        // Step 2: hand the store to the prototype, with `object` as the receiver.
        if let Some(proto) = object.proto() {
            let receiver = Value::Object(object.clone());
            let accepted =
                self.ordinary_set_with_receiver(&proto, &receiver, key, value, on_failure)?;
            return if accepted {
                Ok(true)
            } else {
                match on_failure {
                    DeleteFailure::Throw => Err(self.type_error(format!("'{key}' is read-only"))),
                    DeleteFailure::Ignore => Ok(false),
                }
            };
        }
        // Step 3: create one, and a non-extensible object cannot.
        if !object.is_extensible() {
            return match on_failure {
                DeleteFailure::Throw => Err(self.type_error(format!(
                    "cannot add property {key}, object is not extensible"
                ))),
                DeleteFailure::Ignore => Ok(false),
            };
        }
        self.prop_alloc(object.try_define_data_key(self.heap, key, value))?;
        Ok(true)
    }

    /// §10.1.9 `OrdinarySet(O, P, V, Receiver)` when `Receiver` may not be `O`.
    ///
    /// The distinction the fast path above does not need: it is called with the store's
    /// receiver already being the object it writes to. Here `object` is the one whose
    /// **own descriptor** decides what happens, and `receiver` is the one that ends up
    /// holding the value — which is why step 3 is `CreateDataProperty(Receiver, …)`
    /// and not a write to `object`.
    ///
    /// This is what makes a typed array a usable prototype. `var p = new Uint8Array(1);
    /// var o = Object.create(p); o[0] = v` walks to `p`, finds a writable data descriptor
    /// for `0`, and *creates* `o[0]` — the view's buffer is untouched, and that is what
    /// `Set/key-is-valid-index-prototype-chain-set` asserts. A non-writable or accessor
    /// descriptor on the prototype refuses instead, which is the same rule that keeps
    /// `Object.create(Object.freeze({x: 1})).x = 9` a no-op.
    ///
    /// Answers `false` where the spec says `false`; the caller turns that into the
    /// strict-mode `TypeError` or the sloppy-mode silence.
    fn ordinary_set_with_receiver(
        &mut self,
        object: &Gc<JsObject>,
        receiver: &Value,
        key: &PropertyKey,
        value: Value,
        on_failure: DeleteFailure,
    ) -> JsResult<bool> {
        // A proxy's own `[[Set]]` is its `set` trap, and the trap receives the receiver.
        if object.proxy_state().is_some() {
            return Ok(self
                .proxy_set(object, key, value, receiver)?
                .unwrap_or(true));
        }
        // A host class decides for itself, with the receiver the caller named.
        if let Some(exotic) = object.exotic()
            && let Some(accepted) = exotic.set_property(self, object, key, &value, receiver)?
        {
            return Ok(accepted);
        }
        // §10.4.5.5 step 1.b, both halves. This is reached when a view is an ancestor
        // rather than the receiver, but the receiver may still *be* the view:
        // `Reflect.set(Object.create(view), 100, v, view)` delegates down to the view with
        // itself as receiver, and then the first half applies — convert `V` once, store
        // if the index is valid, answer `true` either way. The conversion is the observable
        // part (`key-is-out-of-bounds-receiver-is-proto` counts the `valueOf` calls).
        //
        // Only the second half, a view that is *not* the receiver, skips the conversion
        // (`key-is-canonical-invalid-index-prototype-chain-set` expects `valueOfCalls` to
        // stay 0), and a *valid* index there falls through to `OrdinarySetWithOwnDescriptor`
        // below with the value still unconverted.
        if object.typed_array_element_type().is_some()
            && let Some(numeric) = canonical_numeric_index(key)
        {
            // §10.4.5.5 step 1.b.ii, on the *dispatch* path: an immutable buffer's canonical
            // index refuses for every receiver, and the refusal comes before the validity
            // test and before `V` is converted —
            // `immutable-buffer-key-is-canonical-prototype-chain-strict` assigns to a
            // shadowing receiver with `"10"`, `"-0"` and `"NaN"` alike and expects a
            // `TypeError` from each without a `valueOf` call.
            if object.typed_array_is_immutable() {
                return Ok(false);
            }
            if matches!(receiver, Value::Object(other) if other.ptr_eq(object)) {
                return self.set_property_with_key_receiver_aware(object, key, value, on_failure);
            }
            if !typed_array_index_is_valid(object, numeric) {
                return Ok(true);
            }
        }
        let own = self.object_get_own_property(object, key)?;
        if let Some(own) = own {
            if own.is_accessor() {
                return match own.setter.filter(|v| !matches!(v, Value::Undefined)) {
                    Some(setter) => {
                        self.call_value(setter, receiver.clone(), vec![value])?;
                        Ok(true)
                    }
                    None => Ok(false),
                };
            }
            // A non-writable data descriptor refuses, own or inherited. Either way the
            // receiver must not gain a shadowing property.
            if !own.writable {
                return Ok(false);
            }
            // Step 1.d: the *receiver's* own descriptor decides whether it can be
            // created or written, and it is created as an ordinary data property.
            let Some(receiver_object) = receiver.as_object().cloned() else {
                return Ok(false);
            };
            return match self.object_get_own_property(&receiver_object, key)? {
                Some(existing) if existing.is_accessor() || !existing.writable => Ok(false),
                Some(existing) => self.object_define_own_property(
                    &receiver_object,
                    key,
                    Property {
                        value: Some(value),
                        ..existing
                    },
                ),
                None => {
                    self.object_define_own_property(&receiver_object, key, Property::data(value))
                }
            };
        }
        // Step 2: the proto's own `[[Set]]` answers next, with the same receiver.
        if let Some(proto) = object.proto() {
            return self.ordinary_set_with_receiver(&proto, receiver, key, value, on_failure);
        }
        // Step 3: nowhere above to inherit from. §10.1.9.2 step 1.d.iii substitutes the
        // *default* data descriptor here, so control falls into step 2 exactly as if the
        // target had owned a writable property — which means the **receiver's** own
        // descriptor is asked for before the write. Skipping that question went straight to
        // `CreateDataProperty`, so a proxy receiver's `getOwnPropertyDescriptor` trap never
        // ran on an absent key (`Proxy/set/trap-is-missing-receiver-multiple-calls` counts
        // exactly those calls).
        let Some(receiver_object) = receiver.as_object().cloned() else {
            return Ok(false);
        };
        match self.object_get_own_property(&receiver_object, key)? {
            Some(existing) if existing.is_accessor() || !existing.writable => Ok(false),
            Some(existing) => self.object_define_own_property(
                &receiver_object,
                key,
                Property {
                    value: Some(value),
                    ..existing
                },
            ),
            None => self.object_define_own_property(&receiver_object, key, Property::data(value)),
        }
    }

    /// [`lookup_key`] for a store, with a host class's `get_own_property` trap first.
    ///
    /// The reference's `JS_SetPropertyInternal` asks the exotic `set_property` trap, and
    /// *failing that* asks `get_own_property` for the descriptor — which is how a class with
    /// a virtual accessor gets its setter run without implementing `set_property` at all.
    /// Answering `Some(None)` from the hook does not end the search: the key may still be on
    /// the prototype, so the walk resumes above the object.
    fn lookup_for_write(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<(Gc<JsObject>, Property)>> {
        let Some(exotic) = object.exotic() else {
            return Ok(lookup_key(object, key));
        };
        Ok(match exotic.get_own_property(self, object, key)? {
            Some(Some(property)) => Some((object.clone(), property)),
            Some(None) => lookup_key_above(object, key),
            None => lookup_key(object, key),
        })
    }

    /// Delete `object[key]`.
    pub fn delete_property(&mut self, object: &Gc<JsObject>, key: &str) -> JsResult<bool> {
        self.delete_property_key(object, &PropertyKey::from(key))
    }

    /// [`Interp::delete_property`] with a key that may be a symbol.
    pub fn delete_property_key(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<bool> {
        // A proxy decides for itself, and may even throw; the invariant checks live in
        // `proxy_delete`.
        if let Some(answer) = self.proxy_delete(object, key)? {
            return Ok(answer);
        }
        // A host class's `delete_property` trap decides; `false` is a refusal, which the
        // caller reports as a failed delete.
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.delete_property(self, object, key)?
        {
            return Ok(answer);
        }
        // §10.4.6.9 `[[Delete]]` also asks for the exports list — every export is
        // non-configurable, so the answer is always `false`, but a deferred namespace
        // evaluates first and symbol-like keys are exempt.
        self.trigger_deferred_namespace_for_key(object, key)?;
        // §10.4.5.5 `IntegerIndexedDelete`: a canonical numeric index never reaches the
        // property table. Every *invalid* index — out of range, `"-0"`, `"1.5"`, a
        // detached buffer — answers `true` (there is nothing to delete), and a *valid*
        // one answers `false` because the elements are non-configurable. The prototype
        // chain is not consulted either, which is what makes a throwing getter on
        // `TypedArray.prototype["-1"]` stay unrun.
        if object.typed_array_parts().is_some()
            && object.proxy_state().is_none()
            && let Some(numeric) = canonical_numeric_index(key)
        {
            return Ok(!typed_array_index_is_valid(object, numeric));
        }
        let mapped_index = key.as_str().and_then(array_index);
        if let Some(index) = mapped_index
            && let Some(length) = object.array_length()
            && (index as usize) < length
        {
            // §10.4.4.2/§10.4.4.3 order: `[[GetOwnProperty]]` first, and a non-configurable
            // element refuses the delete *before* anything is removed. Calling
            // `delete_key` first dropped a non-configurable element's table entry and then
            // reported failure — the property survived while the descriptor did not.
            if object.element_is_undeletable(index) {
                return Ok(false);
            }
            // An accessor defined on an index lives in the property table rather than the
            // element vector, so both have to be cleared: `delete` after
            // `Object.defineProperty(a, "1", {get})` used to leave the getter answering.
            object.delete_key_accounted(self.heap, key);
            // A hole rather than a shift: `delete a[0]` leaves `length` alone and the
            // index stops answering `in`.
            // §10.4.4.2 step 3: a *successful* delete of a mapped index ends the alias,
            // so a later `defineProperty(arguments, "0", {value})` writes to the object
            // and no longer through to the parameter. A refused delete leaves the
            // mapping alone.
            object.drop_mapped_argument(index as usize);
            self.array_alloc(object.try_array_set(self.heap, index as usize, Value::Hole))?;
            return Ok(true);
        }
        // An array's `length` is a non-configurable own property that lives outside the
        // property table, so `delete_key` finds nothing and reports success — `Reflect
        // .deleteProperty([1], "length")` answered `true` and left `length` in place.
        // §10.4.4.1 step 3 refuses it.
        if key.as_str() == Some("length") && object.array_length().is_some() {
            return Ok(false);
        }
        // The same for an object that is not an array: only a delete that actually
        // removed the property ends the alias.
        let deleted = object.delete_key_accounted(self.heap, key);
        if deleted && let Some(index) = mapped_index {
            object.drop_mapped_argument(index as usize);
        }
        Ok(deleted)
    }

    // -- proxy traps --------------------------------------------------------
    //
    // A proxy's internal methods all look the same: ask the handler for the trap, call it
    // with the target and the operation's own arguments, then check the answer against
    // the target. The checks are not decoration — they are what stops a proxy from
    // reporting a `non-configurable` property as missing, which would let a frozen object
    // be rewritten by standing in front of it.

    /// The target and handler of `object`, or `None` when it is not a proxy.
    ///
    /// A *revoked* proxy is a `TypeError` rather than `None`, because every operation on
    /// one has to fail: the slots the traps would have been read from are gone.
    pub(crate) fn proxy_parts(
        &mut self,
        object: &Gc<JsObject>,
    ) -> JsResult<Option<(Gc<JsObject>, Value)>> {
        let Some(state) = object.proxy_state() else {
            return Ok(None);
        };
        let state = state.borrow();
        match (&state.target, &state.handler) {
            (Some(target), Some(handler)) => Ok(Some((target.clone(), handler.clone()))),
            _ => Err(self.type_error("cannot use a proxy that has been revoked")),
        }
    }

    /// Call `handler[name]`, or answer `None` when the trap is absent.
    ///
    /// §10.5.1 `GetMethod(handler, name)`: **`null` and `undefined` both mean "no trap"**,
    /// and only a value that is neither is `IsCallable`-checked and refused. Treating
    /// `null` as "present but not callable" made every `{ get: null }` proxy throw
    /// `TypeError`, where the spec says to fall through to the target — 15 test262 cases,
    /// one per trap plus the `target-is-proxy` variants.
    ///
    /// `{ get: 1 }` still throws: that is the `IsCallable` refusal, and it is the reason
    /// this cannot simply be "any non-callable means no trap".
    fn proxy_trap(
        &mut self,
        handler: &Value,
        name: &str,
        args: Vec<Value>,
    ) -> JsResult<Option<Value>> {
        let Value::Object(table) = handler else {
            return Err(self.type_error("proxy handler is not an object"));
        };
        let trap = self.get_property(table, name)?.unwrap_or(Value::Undefined);
        match trap {
            Value::Undefined | Value::Null => Ok(None),
            Value::Object(function) if function.is_callable() => {
                let answer = self.call_value(Value::Object(function), handler.clone(), args)?;
                Ok(Some(answer))
            }
            _ => Err(self.type_error(format!("proxy trap '{name}' is not a function"))),
        }
    }

    /// Whether the target's own property `key` is one it refuses to lose.
    ///
    /// A non-configurable property is fixed: no trap may hide it, delete it, or change
    /// its value behind the target's back.
    ///
    /// A **method**, not a free function, because §10.5.1's invariants say
    /// `target.[[GetOwnProperty]](P)` and the target may itself be a proxy: reading its
    /// property table directly finds nothing (a proxy's table is empty by design), so every
    /// invariant check silently passed for a proxy target. That is what
    /// `Proxy/*/trap-is-*-target-is-proxy.js` are for, and what the batch-B commit fixes.
    /// [`Self::ordinary_own_property`] still does the work for an ordinary target, which is
    /// where an array's elements and its `length` — both fixed, both outside the table —
    /// are covered.
    fn fixed_property(
        &mut self,
        target: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<Property>> {
        Ok(self
            .object_get_own_property(target, key)?
            .filter(|property| !property.configurable))
    }

    /// `[[Get]]` on a proxy. `Some` means the proxy answered, `None` means "not a proxy".
    fn proxy_get(
        &mut self,
        object: &Gc<JsObject>,
        receiver: &Value,
        key: &PropertyKey,
    ) -> JsResult<Option<Value>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let Some(result) = self.proxy_trap(
            &handler,
            "get",
            vec![Value::Object(target.clone()), key_value, receiver.clone()],
        )?
        else {
            // No trap: forward to the target's own `[[Get]]`, keeping the receiver so an
            // inherited getter still sees the proxy.
            return Ok(Some(
                self.get_property_key_for(&target, Some(receiver), key)?
                    .unwrap_or(Value::Undefined),
            ));
        };
        if let Some(fixed) = self.fixed_property(&target, key)? {
            if fixed.is_accessor() {
                // A fixed accessor with no getter must read as `undefined`.
                let has_getter = fixed
                    .getter
                    .as_ref()
                    .is_some_and(|getter| !matches!(getter, Value::Undefined));
                if !has_getter && !matches!(result, Value::Undefined) {
                    return Err(self.type_error(format!(
                        "proxy 'get' must report undefined for the non-configurable property '{key}'"
                    )));
                }
            } else if !fixed.writable {
                let fixed_value = fixed.value.unwrap_or(Value::Undefined);
                if !fixed_value.same_value(&result) {
                    return Err(self.type_error(format!(
                        "proxy 'get' disagrees with the non-configurable property '{key}'"
                    )));
                }
            }
        }
        Ok(Some(result))
    }

    /// `[[Set]]` on a proxy.
    ///
    /// The boolean is the trap's answer: the caller turns `false` into a `TypeError` in
    /// strict mode and a silent no-op in sloppy mode, which is the same split an ordinary
    /// read-only store has.
    fn proxy_set(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        value: Value,
        receiver: &Value,
    ) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let Some(result) = self.proxy_trap(
            &handler,
            "set",
            vec![
                Value::Object(target.clone()),
                key_value,
                value.clone(),
                receiver.clone(),
            ],
        )?
        else {
            // No trap: `[[Set]]` on the target, but with the *receiver* the proxy was
            // given — not the target. `OrdinarySet` step 3 is
            // `CreateDataProperty(Receiver, …)`, so a proxy standing in front of an
            // object whose prototype is a typed array has to reach the proxy's own
            // `defineProperty` trap: `key-is-valid-index-prototype-chain-set` counts the
            // calls and expects exactly one. Storing on the target instead put the value
            // in the target and never consulted the trap.
            let accepted = self.ordinary_set_with_receiver(
                &target,
                receiver,
                key,
                value,
                DeleteFailure::Ignore,
            )?;
            return Ok(Some(accepted));
        };
        if !result.to_boolean() {
            return Ok(Some(false));
        }
        if let Some(fixed) = self.fixed_property(&target, key)? {
            if fixed.is_accessor() {
                let has_setter = fixed
                    .setter
                    .as_ref()
                    .is_some_and(|setter| !matches!(setter, Value::Undefined));
                if !has_setter {
                    return Err(self.type_error(format!(
                        "proxy 'set' succeeded on the non-configurable accessor '{key}', which has no setter"
                    )));
                }
            } else if !fixed.writable {
                let fixed_value = fixed.value.unwrap_or(Value::Undefined);
                if !fixed_value.same_value(&value) {
                    return Err(self.type_error(format!(
                        "proxy 'set' changed the non-configurable property '{key}'"
                    )));
                }
            }
        }
        // A new property cannot appear on a target that refuses new properties.
        if self.object_get_own_property(&target, key)?.is_none()
            && !self.object_is_extensible(&target)?
        {
            return Err(self.type_error(format!(
                "proxy 'set' added '{key}' to a non-extensible target"
            )));
        }
        Ok(Some(true))
    }

    /// `[[HasProperty]]` on a proxy, which is the `in` operator.
    fn proxy_has(&mut self, object: &Gc<JsObject>, key: &PropertyKey) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let Some(result) = self.proxy_trap(
            &handler,
            "has",
            vec![Value::Object(target.clone()), key_value],
        )?
        else {
            return Ok(Some(self.has_own_or_inherited(&target, key)?));
        };
        if !result.to_boolean() && self.fixed_property(&target, key)?.is_some() {
            return Err(self.type_error(format!(
                "proxy 'has' denied the non-configurable property '{key}'"
            )));
        }
        // A non-extensible target cannot grow, so every own property it *has* is fixed.
        if !result.to_boolean()
            && !self.object_is_extensible(&target)?
            && self.object_get_own_property(&target, key)?.is_some()
        {
            return Err(self.type_error(format!(
                "proxy 'has' denied the own property '{key}' of a non-extensible target"
            )));
        }
        Ok(Some(result.to_boolean()))
    }

    /// `[[Delete]]` on a proxy.
    fn proxy_delete(&mut self, object: &Gc<JsObject>, key: &PropertyKey) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let Some(result) = self.proxy_trap(
            &handler,
            "deleteProperty",
            vec![Value::Object(target.clone()), key_value],
        )?
        else {
            return Ok(Some(self.delete_property_key(&target, key)?));
        };
        if result.to_boolean() && self.fixed_property(&target, key)?.is_some() {
            return Err(self.type_error(format!(
                "proxy 'deleteProperty' removed the non-configurable property '{key}'"
            )));
        }
        if result.to_boolean()
            && !self.object_is_extensible(&target)?
            && self.object_get_own_property(&target, key)?.is_some()
        {
            return Err(self.type_error(format!(
                "proxy 'deleteProperty' removed '{key}' from a non-extensible target"
            )));
        }
        Ok(Some(result.to_boolean()))
    }

    /// The own keys a proxy reports, after the `ownKeys` trap and its invariants.
    fn proxy_own_keys(&mut self, object: &Gc<JsObject>) -> JsResult<Option<Vec<PropertyKey>>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let Some(result) =
            self.proxy_trap(&handler, "ownKeys", vec![Value::Object(target.clone())])?
        else {
            // No trap: the target's own keys, already in the order an object reports.
            return Ok(Some(self.object_own_property_keys(&target)?));
        };
        // `CreateListFromArrayLike` with the string-or-symbol restriction.
        let list = self.list_from_array_like(&result, true)?;
        let mut keys: Vec<PropertyKey> = self.try_vec_with_capacity(list.len())?;
        for value in list {
            let key = self.propkey(&value)?;
            if keys.contains(&key) {
                return Err(self.type_error(format!(
                    "proxy 'ownKeys' returned the duplicate key '{key}'"
                )));
            }
            self.try_push(&mut keys, key)?;
        }
        // The invariants are stated over `target.[[OwnPropertyKeys]]()` and
        // `target.[[GetOwnProperty]](key)`, so both have to dispatch: a proxy target's own
        // table is empty, which made every check below vacuous.
        let target_keys = self.object_own_property_keys(&target)?;
        let extensible = self.object_is_extensible(&target)?;
        for key in &target_keys {
            if keys.contains(key) {
                continue;
            }
            if self.fixed_property(&target, key)?.is_some() {
                return Err(self.type_error(format!(
                    "proxy 'ownKeys' dropped the non-configurable key '{key}'"
                )));
            }
            if !extensible {
                return Err(self.type_error(format!(
                    "proxy 'ownKeys' dropped '{key}', which a non-extensible target owns"
                )));
            }
        }
        if !extensible {
            // §10.5.11 step 12: the lists must match one for one, in any order.
            if keys.len() != target_keys.len() || target_keys.iter().any(|key| !keys.contains(key))
            {
                return Err(
                    self.type_error("proxy 'ownKeys' does not match its non-extensible target")
                );
            }
        }
        Ok(Some(keys))
    }

    /// `[[GetOwnProperty]]` on a proxy.
    fn proxy_get_own_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<Option<Option<Property>>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let Some(result) = self.proxy_trap(
            &handler,
            "getOwnPropertyDescriptor",
            vec![Value::Object(target.clone()), key_value],
        )?
        else {
            // No trap: `? target.[[GetOwnProperty]](P)` — the **internal method**, not the
            // property table. Two things ride on that choice: a target that is itself a
            // proxy has to re-dispatch (its own table is empty, so reading it reported
            // `undefined` for every key, `Object.keys` then dropped them all), and an array's
            // indices and `length` live outside the table and need the ordinary synthesis.
            // `object_get_own_property` does both.
            return Ok(Some(self.object_get_own_property(&target, key)?));
        };
        // §10.5.5 step 10: neither `undefined` nor an object is a `TypeError` **before**
        // `ToPropertyDescriptor` runs, because that operation would box the primitive
        // (`ToPropertyDescriptor(1)` is not `ToPropertyDescriptor(Object(1))`) and answer an
        // empty descriptor instead of refusing.
        if !matches!(result, Value::Undefined | Value::Object(_)) {
            return Err(self.type_error(
                "proxy 'getOwnPropertyDescriptor' must return an object or undefined",
            ));
        }
        let target_desc = self.object_get_own_property(&target, key)?;
        let extensible = self.object_is_extensible(&target)?;
        let Some(descriptor) = (match result {
            Value::Undefined => None,
            _ => Some(self.property_from_descriptor(&result)?),
        }) else {
            // Steps 12.a–12.d: reporting absent is allowed only when the target's own
            // descriptor is configurable *and* the target can still grow back.
            if let Some(target_desc) = &target_desc {
                if !target_desc.configurable {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' hid the non-configurable property '{key}'"
                    )));
                }
                if !extensible {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' hid '{key}' from a non-extensible target"
                    )));
                }
            }
            return Ok(Some(None));
        };
        // Steps 15/16: a non-configurable answer has to be *compatible* with the target,
        // which is a stronger requirement than "the target is not contradicting it" — the
        // four branches below are each one test262 case.
        if !descriptor.configurable {
            let Some(target_desc) = &target_desc else {
                return Err(self.type_error(format!(
                    "proxy 'getOwnPropertyDescriptor' invented the non-configurable property '{key}'"
                )));
            };
            if target_desc.configurable {
                return Err(self.type_error(format!(
                    "proxy 'getOwnPropertyDescriptor' made '{key}' non-configurable"
                )));
            }
            // §10.5.5 step 16.b: the descriptor cannot claim the opposite enumerability
            // from the non-configurable target property. `regress-1383630.js` exercises
            // every other invariant too, and this was the one missing.
            if descriptor.enumerable != target_desc.enumerable {
                return Err(self.type_error(format!(
                    "proxy 'getOwnPropertyDescriptor' changed the enumerability of '{key}'"
                )));
            }
            let target_is_data = !target_desc.is_accessor();
            let result_is_data = !descriptor.is_accessor();
            if result_is_data && !target_is_data {
                return Err(self.type_error(format!(
                    "proxy 'getOwnPropertyDescriptor' changed the kind of '{key}'"
                )));
            }
            if target_is_data && !target_desc.writable {
                if !result_is_data {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' changed the kind of '{key}'"
                    )));
                }
                if descriptor.writable {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' made the read-only '{key}' writable"
                    )));
                }
                let fixed_value = target_desc.value.clone().unwrap_or(Value::Undefined);
                let reported = descriptor.value.clone().unwrap_or(Value::Undefined);
                if !fixed_value.same_value(&reported) {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' changed the value of '{key}'"
                    )));
                }
            }
            // Step 16.d: a reported *read-only* data property needs a real read-only data
            // property behind it. Missing this let a trap bolt a frozen property onto a
            // writable target intent (`resultdesc-is-not-configurable-not-writable-
            // targetdesc-is-writable`).
            if result_is_data && !descriptor.writable {
                if !target_is_data {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' changed the kind of '{key}'"
                    )));
                }
                if target_desc.writable {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' made '{key}' read-only"
                    )));
                }
            }
            if descriptor.is_accessor() {
                // Step 16.e: a getter the target does not have may not be invented, and
                // vice versa.
                let same = |a: &Option<Value>, b: &Option<Value>| match (a, b) {
                    (None | Some(Value::Undefined), None | Some(Value::Undefined)) => true,
                    (Some(a), Some(b)) => a.same_value(b),
                    _ => false,
                };
                if !same(&target_desc.getter, &descriptor.getter)
                    || !same(&target_desc.setter, &descriptor.setter)
                {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' changed the accessors of '{key}'"
                    )));
                }
            }
        }
        // Step 18, the mirror of 17.b: a trap may not report a **configurable** property
        // where the target's own is locked. Without it a handler could advertise
        // `{value: 1, configurable: true}` for a non-configurable property, and a caller
        // that believed it would try to redefine something it cannot.
        if descriptor.configurable
            && let Some(target_desc) = &target_desc
            && !target_desc.configurable
        {
            return Err(self.type_error(format!(
                "proxy 'getOwnPropertyDescriptor' made '{key}' configurable"
            )));
        }
        // §10.5.5 step 17: a target that cannot grow may not have a property **appear**
        // through the trap either, however well-formed the descriptor is. This is the
        // `resultdesc-is-invalid-descriptor` case: a perfectly valid descriptor for a key
        // the frozen target does not own.
        if !extensible {
            let Some(target_desc) = &target_desc else {
                return Err(self.type_error(format!(
                    "proxy 'getOwnPropertyDescriptor' invented '{key}' on a non-extensible target"
                )));
            };
            if target_desc.is_accessor() == descriptor.is_accessor() {
                let target_is_data = !target_desc.is_accessor();
                let result_is_data = !descriptor.is_accessor();
                if target_is_data && !target_desc.writable && descriptor.writable {
                    return Err(self.type_error(format!(
                        "proxy 'getOwnPropertyDescriptor' made the read-only '{key}' writable"
                    )));
                }
                if !result_is_data && !target_is_data {
                    let same = |a: &Option<Value>, b: &Option<Value>| match (a, b) {
                        (None | Some(Value::Undefined), None | Some(Value::Undefined)) => true,
                        (Some(a), Some(b)) => a.same_value(b),
                        _ => false,
                    };
                    if !same(&target_desc.getter, &descriptor.getter)
                        || !same(&target_desc.setter, &descriptor.setter)
                    {
                        return Err(self.type_error(format!(
                            "proxy 'getOwnPropertyDescriptor' changed the accessors of '{key}'"
                        )));
                    }
                }
            }
        }
        Ok(Some(Some(descriptor)))
    }

    /// One `[[DefineOwnProperty]]` step of `SetIntegrityLevel` on a proxy (§7.3.3 step 3.a).
    ///
    /// Separate from [`Interp::object_define_own_property`] for one reason: the descriptor
    /// a proxy's `defineProperty` trap receives must be the *partial* one the spec built —
    /// `{ [[Configurable]]: false }`, plus `{ [[Writable]]: false }` at `Frozen` and only
    /// for a data property. `Property` cannot express "this field is absent", so the whole
    /// property path is skipped and the descriptor is assembled here field by field.
    ///
    /// `current` is the property the trap reported, used only to tell a data property from
    /// an accessor.
    pub fn proxy_seal_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        frozen: bool,
        current: &Property,
    ) -> JsResult<bool> {
        let Some((_target, handler)) = self.proxy_parts(object)? else {
            return Err(self.type_error("not a proxy"));
        };
        let descriptor = self.box_alloc(self.try_new_object(None))?;
        descriptor.define_data("configurable", Value::Bool(false));
        if frozen && !current.is_accessor() {
            descriptor.define_data("writable", Value::Bool(false));
        }
        let key_value = self.key_value(key);
        let target = object
            .proxy_state()
            .and_then(|state| state.borrow().target.clone());
        let Some(target) = target else {
            return Err(self.type_error("cannot use a proxy that has been revoked"));
        };
        let Some(result) = self.proxy_trap(
            &handler,
            "defineProperty",
            vec![Value::Object(target), key_value, Value::Object(descriptor)],
        )?
        else {
            // No trap means the definition belongs to the target; `false` is its answer.
            return Ok(false);
        };
        Ok(result.to_boolean())
    }

    /// `[[DefineOwnProperty]]` on a proxy.
    fn proxy_define_property(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        property: Property,
    ) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let key_value = self.key_value(key);
        let descriptor = self.descriptor_from_property(&property);
        let Some(result) = self.proxy_trap(
            &handler,
            "defineProperty",
            vec![Value::Object(target.clone()), key_value, descriptor],
        )?
        else {
            // No trap: `? target.[[DefineOwnProperty]](P, Desc)`, through the target
            // captured before the trap lookup. Returning `None` made the caller re-read
            // the proxy's slots, which throws if reading the trap revoked the proxy
            // (`revoke-as-side-effect.js`); the saved target is still valid.
            return Ok(Some(
                self.object_define_own_property(&target, key, property)?,
            ));
        };
        if !result.to_boolean() {
            return Ok(Some(false));
        }
        // §10.5.4 steps 9–15. Every branch below is keyed on a descriptor field being
        // **named** (`Desc has [[Writable]]`), which is what `descriptor_fields` carries:
        // `{writable: false}` and an omitted `writable` are the same `Property` otherwise,
        // and treating them alike made four cases pass a descriptor the target contradicts.
        let target_desc = self.object_get_own_property(&target, key)?;
        let extensible = self.object_is_extensible(&target)?;
        let named = property.descriptor_fields.unwrap_or_default();
        if named.has_configurable() && !property.configurable {
            let Some(target_desc) = &target_desc else {
                return Err(self.type_error(format!(
                    "proxy 'defineProperty' invented the non-configurable '{key}'"
                )));
            };
            if target_desc.configurable {
                return Err(self.type_error(format!(
                    "proxy 'defineProperty' made '{key}' non-configurable"
                )));
            }
        }
        // §10.5.4 step 9.d: a non-configurable target fixes its enumerability, so a trap
        // claiming success with a different [[Enumerable]] is refused just like the same
        // contradiction reported by `getOwnPropertyDescriptor`.
        if named.has_enumerable()
            && let Some(target_desc) = &target_desc
            && !target_desc.configurable
            && property.enumerable != target_desc.enumerable
        {
            return Err(self.type_error(format!(
                "proxy 'defineProperty' changed the enumerability of '{key}'"
            )));
        }
        // §10.5.4 step 12.c–g: a non-configurable target also fixes whether the property is
        // data or accessor, and — once an accessor — the actual getter and setter pair.
        // `regress-1383630.js` walks each of these as a separate case.
        if let Some(target_desc) = &target_desc
            && !target_desc.configurable
        {
            let target_is_data = !target_desc.is_accessor();
            let desc_is_data = named.has_value() || named.has_writable();
            let desc_is_accessor = named.has_get() || named.has_set();
            if desc_is_accessor && target_is_data {
                return Err(self.type_error(format!(
                    "proxy 'defineProperty' changed the kind of '{key}'"
                )));
            }
            if desc_is_data && !target_is_data {
                return Err(self.type_error(format!(
                    "proxy 'defineProperty' changed the kind of '{key}'"
                )));
            }
            if desc_is_accessor && !target_is_data {
                let same = |a: &Option<Value>, b: &Option<Value>| match (a, b) {
                    (None | Some(Value::Undefined), None | Some(Value::Undefined)) => true,
                    (Some(a), Some(b)) => a.same_value(b),
                    _ => false,
                };
                if named.has_get() && !same(&target_desc.getter, &property.getter) {
                    return Err(self.type_error(format!(
                        "proxy 'defineProperty' changed the getter of '{key}'"
                    )));
                }
                if named.has_set() && !same(&target_desc.setter, &property.setter) {
                    return Err(self.type_error(format!(
                        "proxy 'defineProperty' changed the setter of '{key}'"
                    )));
                }
            }
        }
        // Step 11's other half: reporting that a property was made *configurable* needs a
        // property that is configurable. Without it `Object.defineProperty(proxy, "foo",
        // {value: 1, configurable: true})` claimed success over a non-configurable `foo`
        // and changed nothing (`targetdesc-not-compatible-descriptor-not-configurable-
        // target`).
        if named.has_configurable()
            && property.configurable
            && let Some(target_desc) = &target_desc
            && !target_desc.configurable
        {
            return Err(
                self.type_error(format!("proxy 'defineProperty' made '{key}' configurable"))
            );
        }
        // Step 12: a property cannot be reported *made writable* when the target's copy is
        // read-only. Note the `Some` — an absent target property is *not* a contradiction:
        // the trap is allowed to claim a definition it did not perform, as long as the
        // target can still grow (`{value: 2, writable: true}` on an empty proxy target is
        // legal, and refusing it broke the commonest way to seed a proxy).
        if named.has_writable()
            && property.writable
            && let Some(target_desc) = &target_desc
            && !target_desc.writable
        {
            return Err(self.type_error(format!(
                "proxy 'defineProperty' made the read-only '{key}' writable"
            )));
        }
        // Step 13: making a property read-only needs an existing read-only property.
        if named.has_writable()
            && !property.writable
            && let Some(target_desc) = &target_desc
            && !target_desc.is_accessor()
            && target_desc.writable
        {
            return Err(self.type_error(format!("proxy 'defineProperty' made '{key}' read-only")));
        }
        // Step 14: a non-writable, non-configurable property's value is fixed.
        if named.has_value()
            && let Some(target_desc) = &target_desc
            && !target_desc.is_accessor()
            && !target_desc.writable
            && !target_desc.configurable
        {
            let fixed_value = target_desc.value.clone().unwrap_or(Value::Undefined);
            let reported = property.value.clone().unwrap_or(Value::Undefined);
            if !fixed_value.same_value(&reported) {
                return Err(self.type_error(format!(
                    "proxy 'defineProperty' changed the value of '{key}'"
                )));
            }
        }
        // Step 15: a non-extensible target cannot grow.
        if target_desc.is_none() && !extensible {
            return Err(self.type_error(format!(
                "proxy 'defineProperty' added '{key}' to a non-extensible target"
            )));
        }
        Ok(Some(true))
    }

    /// `[[GetPrototypeOf]]` on a proxy.
    fn proxy_get_prototype_of(
        &mut self,
        object: &Gc<JsObject>,
    ) -> JsResult<Option<Option<Gc<JsObject>>>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let Some(result) = self.proxy_trap(
            &handler,
            "getPrototypeOf",
            vec![Value::Object(target.clone())],
        )?
        else {
            // `? target.[[GetPrototypeOf]]()`. A proxy object stores **no** prototype of its
            // own (`JsObject::proxy` passes `None`), so `target.proto()` answered `None` for
            // a proxy target and the chain ended there — `Object.getPrototypeOf(new
            // Proxy(/(?:)/i, {}))` was `null`, which cost the whole
            // `trap-is-*-target-is-proxy` family in `Proxy/get`.
            return Ok(Some(self.object_prototype_of(&target)?));
        };
        let proto = match &result {
            Value::Null => None,
            Value::Object(proto) => Some(proto.clone()),
            _ => {
                return Err(self.type_error("proxy 'getPrototypeOf' must return an object or null"));
            }
        };
        if !self.object_is_extensible(&target)? {
            let actual = self.object_prototype_of(&target)?;
            if !same_proto(proto.as_ref(), actual.as_ref()) {
                return Err(self.type_error(
                    "proxy 'getPrototypeOf' changed the prototype of a non-extensible target",
                ));
            }
        }
        Ok(Some(proto))
    }

    /// `[[SetPrototypeOf]]` on a proxy.
    fn proxy_set_prototype_of(
        &mut self,
        object: &Gc<JsObject>,
        proto: Option<Gc<JsObject>>,
    ) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let proto_value = match &proto {
            Some(proto) => Value::Object(proto.clone()),
            None => Value::Null,
        };
        let Some(result) = self.proxy_trap(
            &handler,
            "setPrototypeOf",
            vec![Value::Object(target.clone()), proto_value],
        )?
        else {
            // `? target.[[SetPrototypeOf]](V)` — dispatch, so a proxy target keeps its own
            // `setPrototypeOf` trap (and its own non-extensible refusal) instead of having
            // its stored prototype overwritten behind its back.
            return Ok(Some(self.object_set_prototype_of(&target, proto)?));
        };
        if result.to_boolean()
            && !self.object_is_extensible(&target)?
            && !same_proto(
                Some(&proto).and_then(|p| p.clone()).as_ref(),
                self.object_prototype_of(&target)?.as_ref(),
            )
        {
            return Err(self.type_error(
                "proxy 'setPrototypeOf' changed the prototype of a non-extensible target",
            ));
        }
        Ok(Some(result.to_boolean()))
    }

    /// `[[IsExtensible]]` on a proxy.
    fn proxy_is_extensible(&mut self, object: &Gc<JsObject>) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let Some(result) = self.proxy_trap(
            &handler,
            "isExtensible",
            vec![Value::Object(target.clone())],
        )?
        else {
            return Ok(Some(self.object_is_extensible(&target)?));
        };
        // The answer is not the proxy's to invent: it must agree with the target, or a
        // script could learn `false` while the target keeps accepting new properties.
        if result.to_boolean() != self.object_is_extensible(&target)? {
            return Err(self.type_error("proxy 'isExtensible' disagrees with its target"));
        }
        Ok(Some(result.to_boolean()))
    }

    /// `[[PreventExtensions]]` on a proxy.
    fn proxy_prevent_extensions(&mut self, object: &Gc<JsObject>) -> JsResult<Option<bool>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        let Some(result) = self.proxy_trap(
            &handler,
            "preventExtensions",
            vec![Value::Object(target.clone())],
        )?
        else {
            // `? target.[[PreventExtensions]]()` — a proxy target must run *its* trap, and
            // its answer can be `false`.
            return Ok(Some(self.object_prevent_extensions(&target)?));
        };
        if result.to_boolean() && self.object_is_extensible(&target)? {
            return Err(self.type_error(
                "proxy 'preventExtensions' reported success but the target is still extensible",
            ));
        }
        Ok(Some(result.to_boolean()))
    }

    /// `[[Call]]` on a proxy, through the `apply` trap.
    fn proxy_apply(
        &mut self,
        object: &Gc<JsObject>,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Option<Value>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        // The trap gets the arguments as one array, which is the shape the spec passes
        // and the shape `apply` traps are written against (`args[0]` is the first one).
        let arguments = self.box_alloc(self.try_new_array(args.clone()))?;
        let this_for_trap = this.clone();
        let Some(result) = self.proxy_trap(
            &handler,
            "apply",
            vec![
                Value::Object(target.clone()),
                this_for_trap,
                Value::Object(arguments),
            ],
        )?
        else {
            return Ok(Some(self.call_value(Value::Object(target), this, args)?));
        };
        Ok(Some(result))
    }

    /// `[[Construct]]` on a proxy, through the `construct` trap.
    fn proxy_construct(
        &mut self,
        object: &Gc<JsObject>,
        args: Vec<Value>,
        new_target: &Value,
    ) -> JsResult<Option<Value>> {
        let Some((target, handler)) = self.proxy_parts(object)? else {
            return Ok(None);
        };
        if !target.is_callable() {
            return Err(self.type_error("proxy target is not a constructor"));
        }
        let arguments = self.box_alloc(self.try_new_array(args.clone()))?;
        let Some(result) = self.proxy_trap(
            &handler,
            "construct",
            vec![
                Value::Object(target.clone()),
                Value::Object(arguments),
                new_target.clone(),
            ],
        )?
        else {
            return Ok(Some(self.construct(
                Value::Object(target),
                new_target.clone(),
                args,
            )?));
        };
        if !matches!(result, Value::Object(_)) {
            return Err(self.type_error("proxy 'construct' must return an object"));
        }
        Ok(Some(result))
    }

    /// `[[HasProperty]]` on an ordinary object, which the proxy fallback needs.
    pub(crate) fn has_own_or_inherited(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> JsResult<bool> {
        // The object itself first: it may be a proxy, and then the answer is its trap's.
        if let Some(answer) = self.proxy_has(object, key)? {
            return Ok(answer);
        }
        // An integer-indexed exotic object answers a canonical numeric index from
        // `IsValidIntegerIndex` alone (§10.4.5.2 step 1.b) — **without** walking the
        // prototype chain. That is observable twice: a view the buffer has been resized
        // away from has no indices, so `2 in view` is `false` even when
        // `Object.getPrototypeOf(view)[2]` exists (what
        // `TypedArray/out-of-bounds-behaves-like-detached` catches), and a
        // canonical-but-invalid key such as `"-0"` or `"1.5"` answers `false` where the
        // chain would have answered `true`. The `[[HasProperty]]` that `in` compiles to
        // goes through here, which is why the same rule is repeated in `has_property_key`
        // rather than living only there.
        if object.typed_array_parts().is_some()
            && let Some(numeric) = canonical_numeric_index(key)
        {
            return Ok(typed_array_index_is_valid(object, numeric));
        }
        // §10.4.6.4 `[[HasProperty]]` asks for the exports list, so a deferred namespace
        // evaluates its module here — before the own-key test, because the list is what
        // decides the answer. Symbol-like keys are exempt, as everywhere else.
        if object.module_namespace_marker() && !Self::is_symbol_like_namespace_key(object, key) {
            self.trigger_deferred_namespace(object)?;
        }
        // A host class answers `in` for its own keys, which may live nowhere in a property
        // table — `"x" in point` is true because the class says so, not because a property
        // exists.
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.has_property(self, object, key)?
        {
            return Ok(answer);
        }
        // `has_own` rather than `own_property_key`: an array's elements and its derived
        // `length` are invisible to the property table, and `Array.prototype` is an array.
        // A host class's `get_own_property` counts too, because the reference's
        // `JS_HasProperty` asks `JS_GetOwnPropertyInternal`, and that is where the hook
        // lives — a class with only `get_own_property` answers `in` through it.
        if self.exotic_has_own(object, key)? {
            return Ok(true);
        }
        // A hole is *not* the end of the search: the chain may still have the key, which
        // is why `Array.prototype[4] = 5` makes `4 in [1,2,3,4,]` true.
        for ancestor in object.chain() {
            // A namespace further up the chain is still asked for its exports list, so a
            // deferred one evaluates here — `Object.create(ns); key in obj` is the case.
            self.trigger_deferred_namespace_for_key(&ancestor, key)?;
            // A proxy further up the chain answers for itself.
            if let Some(answer) = self.proxy_has(&ancestor, key)? {
                return Ok(answer);
            }
            // Same for a host class: a prototype may be one, and `in` reaches it.
            if let Some(exotic) = ancestor.exotic()
                && let Some(answer) = exotic.has_property(self, &ancestor, key)?
            {
                return Ok(answer);
            }
            if self.exotic_has_own(&ancestor, key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `object` reports `key` as an own property, its class's `get_own_property`
    /// trap included.
    ///
    /// The trap's `Some(Some(_))` means the key exists even though nothing in the property
    /// table has it, which is what makes `"x" in nativeObject` true for a virtual property.
    fn exotic_has_own(&mut self, object: &Gc<JsObject>, key: &PropertyKey) -> JsResult<bool> {
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.get_own_property(self, object, key)?
        {
            return Ok(answer.is_some());
        }
        Ok(has_own(object, key))
    }

    /// `CreateListFromArrayLike`, optionally restricted to property keys.
    ///
    /// The `ownKeys` trap is the one place a script's array reaches the engine this way,
    /// and refusing a non-key element there is what makes `ownKeys: () => [1.5]` a
    /// `TypeError` instead of a property named `"1.5"`.
    fn list_from_array_like(&mut self, value: &Value, keys_only: bool) -> JsResult<Vec<Value>> {
        let object = self.object_from(value)?;
        let length = self
            .get_property(&object, "length")?
            .map(|value| value.to_number())
            .unwrap_or(0.0);
        if !length.is_finite() || length < 0.0 {
            return Err(self.type_error("invalid array-like length"));
        }
        let length = length as usize;
        let mut items = self.try_vec_alloc(length.min(1024))?;
        for index in 0..length {
            let item = self
                .get_property(&object, &index.to_string())?
                .unwrap_or(Value::Undefined);
            if keys_only && matches!(&item, Value::Symbol(_)) {
                self.try_push(&mut items, item)?;
                continue;
            }
            if keys_only && !matches!(&item, Value::String(_)) {
                return Err(self.type_error("proxy 'ownKeys' must return strings and symbols"));
            }
            self.try_push(&mut items, item)?;
        }
        Ok(items)
    }

    /// A `Property` from the descriptor object a trap returned.
    fn property_from_descriptor(&mut self, value: &Value) -> JsResult<Property> {
        let object = self.object_from(value)?;
        // `ToPropertyDescriptor` asks `HasProperty` before `Get` for every field, and its
        // order is observable: `enumerable`, `configurable`, `value`, `writable`, `get`,
        // `set`. The old implementation treated `get_property`'s `Some` as "present",
        // which is false for a proxy whose trap answers `undefined`, so a descriptor
        // carrying only `value` looked like an accessor too
        // (`sm/Iterator/prototype/map/proxy-accesses`).
        let field = |interp: &mut Self, name: &str| -> JsResult<Option<Value>> {
            let key = PropertyKey::from(name);
            if interp.has_property_key(&object, &key)? {
                interp.get_property_key(&object, &key)
            } else {
                Ok(None)
            }
        };
        let boolean = |interp: &mut Self, name: &str| -> JsResult<bool> {
            Ok(field(interp, name)?.is_some_and(|value| value.to_boolean()))
        };
        let enumerable = boolean(self, "enumerable")?;
        let configurable = boolean(self, "configurable")?;
        let data_value = field(self, "value")?;
        let data_writable = field(self, "writable")?;
        let getter = field(self, "get")?;
        let setter = field(self, "set")?;
        let accessor = getter.is_some() || setter.is_some();
        if accessor {
            if data_value.is_some() || data_writable.is_some() {
                return Err(
                    self.type_error("a descriptor cannot be both a data property and an accessor")
                );
            }
            Ok(Property {
                getter: getter.or(Some(Value::Undefined)),
                setter: setter.or(Some(Value::Undefined)),
                enumerable,
                configurable,
                writable: false,
                value: None,
                descriptor_fields: None,
            })
        } else {
            Ok(Property {
                value: Some(data_value.unwrap_or(Value::Undefined)),
                writable: data_writable.is_some_and(|value| value.to_boolean()),
                enumerable,
                configurable,
                getter: None,
                setter: None,
                descriptor_fields: None,
            })
        }
    }

    /// The descriptor object for a `Property`, which the `defineProperty` trap receives.
    fn descriptor_from_property(&mut self, property: &Property) -> Value {
        let object = self.new_object(None);
        // A partial descriptor names only some fields, and the trap must see exactly those:
        // `proxy-with-defineProperty-handler` asserts `descriptor.value === undefined` on
        // the descriptor `Object.freeze` hands over. `None` is the ordinary whole-property
        // case, where every field is present.
        let fields = property.descriptor_fields;
        let names = |field: fn(&crate::object::DescriptorFields) -> bool| {
            fields.is_none_or(|fields| field(&fields))
        };
        // Accessor-ness for a *partial* descriptor is which fields it names, not which
        // halves hold a value: `{configurable: true, set: f}` must not bring a `get` along.
        let accessor = match fields {
            Some(fields) => fields.has_get() || fields.has_set(),
            None => property.is_accessor(),
        };
        if accessor {
            // Only the halves the descriptor actually names. Building both made every
            // accessor descriptor arrive with `get` in front — `{configurable: true,
            // set: f}` reached the trap as `["get", "set", "configurable"]` where the
            // reference answers `["set", "configurable"]`, and
            // `Object.getOwnPropertyNames(desc)` shows the difference
            // (`staging/sm/object/property-descriptor-order.js`). The insertion order here
            // is the spec's: `get`, `set`, then the two generic attributes.
            if names(|fields| fields.has_get()) {
                let getter = property.getter.clone().unwrap_or(Value::Undefined);
                object.define_data("get", getter);
            }
            if names(|fields| fields.has_set()) {
                let setter = property.setter.clone().unwrap_or(Value::Undefined);
                object.define_data("set", setter);
            }
        } else {
            if names(|fields| fields.has_value()) {
                let value = property.value.clone().unwrap_or(Value::Undefined);
                object.define_data("value", value);
            }
            if names(|fields| fields.has_writable()) {
                object.define_data("writable", Value::Bool(property.writable));
            }
        }
        if names(|fields| fields.has_enumerable()) {
            object.define_data("enumerable", Value::Bool(property.enumerable));
        }
        if names(|fields| fields.has_configurable()) {
            object.define_data("configurable", Value::Bool(property.configurable));
        }
        Value::Object(object)
    }

    // -- calling ------------------------------------------------------------

    /// Call `callee` with `this` and `args`.
    pub fn call_value(&mut self, callee: Value, this: Value, args: Vec<Value>) -> JsResult<Value> {
        let Value::Object(function) = &callee else {
            // `typeof x === "function"` is not enough to make `x()` legal: only a
            // callable object is. `null` and `undefined` need no special wording
            // here — their `ToString` already reads the way the reference's does.
            let what = format!("{} is not a function", callee.to_js_string());
            return Err(Signal::Throw(self.make_error("TypeError", &what)));
        };
        // A proxy of a function is called through its `apply` trap. It has no
        // `ObjectKind::Function` of its own, so this has to come before the dispatch
        // below, and a proxy of a non-function has nothing to forward to.
        if function.proxy_state().is_some() {
            return match self.proxy_apply(function, this, args)? {
                Some(result) => Ok(result),
                None => Err(Signal::Throw(
                    self.make_error("TypeError", "proxy target is not callable"),
                )),
            };
        }
        let callable = function.with(|data| match &data.kind {
            ObjectKind::Function(callable) => match callable {
                Callable::Native { func, .. } => Some(NativeCall::Native(*func)),
                // The `Rc` is cloned out so the borrow of this object's data is released
                // before the closure runs: the closure may touch the same object.
                Callable::Host { func, .. } => Some(NativeCall::Host(func.clone())),
                Callable::Bound {
                    target,
                    this,
                    args: leading,
                } => Some(NativeCall::Bound {
                    target: target.clone(),
                    this: this.clone(),
                    leading: leading.clone(),
                }),
                Callable::Bytecode(bytes) => Some(NativeCall::Bytecode(bytes.clone())),
                Callable::Revoker(slots) => Some(NativeCall::Revoker(slots.clone())),
                Callable::PromiseResolve(promise) => {
                    Some(NativeCall::PromiseResolve(promise.clone()))
                }
                Callable::PromiseReject(promise) => {
                    Some(NativeCall::PromiseReject(promise.clone()))
                }
                Callable::CapabilityExecutor { state } => Some(NativeCall::CapabilityExecutor {
                    state: state.clone(),
                }),
                Callable::ThenShim {
                    handler,
                    resolve,
                    reject,
                    fulfilled,
                } => Some(NativeCall::ThenShim {
                    handler: handler.clone(),
                    resolve: resolve.clone(),
                    reject: reject.clone(),
                    fulfilled: *fulfilled,
                }),
                Callable::AwaitResume {
                    coroutine,
                    promise,
                    kind,
                } => Some(NativeCall::AwaitResume {
                    coroutine: coroutine.clone(),
                    promise: promise.clone(),
                    kind: *kind,
                }),
                Callable::CombinatorSettle {
                    state,
                    index,
                    fulfilled,
                } => Some(NativeCall::CombinatorSettle {
                    state: state.clone(),
                    index: *index,
                    fulfilled: *fulfilled,
                }),
                Callable::FinallyShim {
                    callback,
                    fulfilled,
                    constructor,
                } => Some(NativeCall::FinallyShim {
                    callback: callback.clone(),
                    fulfilled: *fulfilled,
                    constructor: constructor.clone(),
                }),
                Callable::ModuleBinding { cell } => Some(NativeCall::ModuleBinding(cell.clone())),
                Callable::CompletedReturn {
                    generator,
                    promise,
                    rejected,
                } => Some(NativeCall::CompletedReturn {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    rejected: *rejected,
                }),
                Callable::YieldResult {
                    generator,
                    promise,
                    done,
                } => Some(NativeCall::YieldResult {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    done: *done,
                }),
                Callable::DisposeStep {
                    remaining,
                    promise,
                    error,
                    rejected,
                    awaited,
                    needs_await,
                } => Some(NativeCall::DisposeStep {
                    remaining: remaining.clone(),
                    promise: promise.clone(),
                    error: error.clone(),
                    rejected: *rejected,
                    awaited: *awaited,
                    needs_await: *needs_await,
                }),
                Callable::GeneratorResume {
                    generator,
                    promise,
                    kind,
                } => Some(NativeCall::GeneratorResume {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    kind: *kind,
                }),
                Callable::ReturnValue(value) => Some(NativeCall::ReturnValue(value.clone())),
                Callable::ThrowValue(value) => Some(NativeCall::ThrowValue(value.clone())),
                Callable::SettlePromise {
                    promise,
                    value,
                    rejected,
                } => Some(NativeCall::SettlePromise {
                    promise: promise.clone(),
                    value: value.clone(),
                    rejected: *rejected,
                }),
                Callable::ModuleEvaluationFulfilled { module } => {
                    Some(NativeCall::ModuleEvaluationFulfilled {
                        module: module.clone(),
                    })
                }
                Callable::ModuleEvaluationRejected { module } => {
                    Some(NativeCall::ModuleEvaluationRejected {
                        module: module.clone(),
                    })
                }
                Callable::ModuleNamespaceForImport { module, promise } => {
                    Some(NativeCall::ModuleNamespaceForImport {
                        module: module.clone(),
                        promise: promise.clone(),
                    })
                }
            },
            _ => None,
        });
        match callable {
            Some(NativeCall::Host(func)) => {
                // Same frame bookkeeping as a `Native`, so a stack trace shows the host
                // function by name rather than stopping at the caller.
                let frame_less = function
                    .own_property("_frame_less")
                    .and_then(|property| property.value)
                    .is_some_and(|value| value.to_boolean());
                let outer = if frame_less {
                    None
                } else {
                    self.native_frames
                        .push((function.clone(), self.frames.len()));
                    Some(self.current_native.replace(function.clone()))
                };
                // Same frame bookkeeping as a `Native`, plus `new.target`: a host
                // constructor reads it through `current_new_target` because it is handed
                // `undefined` for `this`. Taking the parked value here is what stops a
                // *plain* call made from inside a constructor body from seeing the
                // enclosing `new.target`.
                let parked = self.pending_new_target.take();
                let result = {
                    let outer_new_target = std::mem::replace(
                        &mut self.active_new_target,
                        parked.unwrap_or(Value::Undefined),
                    );
                    // A panic in an embedding's closure must not unwind through the
                    // interpreter (or across `extern "C"` in the C ABI). The closure is
                    // host code, so a panic is reported as a catchable `InternalError`
                    // here, the same class the engine uses for its resource limits. The
                    // frame and new.target state restored below is what keeps a caught
                    // panic from leaking into the next call.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let mut body = func.borrow_mut();
                        body(self, this, &args)
                    }))
                    .unwrap_or_else(|_| {
                        Err(Signal::Throw(
                            self.make_error("InternalError", "host function panicked"),
                        ))
                    });
                    self.active_new_target = outer_new_target;
                    result
                };
                if !frame_less {
                    self.native_frames.pop();
                    self.current_native = outer.flatten();
                }
                result
            }
            Some(NativeCall::Native(func)) => {
                // A function marked `_frame_less` is one the reference implements
                // without a call frame — `eval` is the only one so far.
                let frame_less = function
                    .own_property("_frame_less")
                    .and_then(|property| property.value)
                    .is_some_and(|value| value.to_boolean());
                let outer = if frame_less {
                    None
                } else {
                    self.native_frames
                        .push((function.clone(), self.frames.len()));
                    Some(self.current_native.replace(function.clone()))
                };
                let parked = self.pending_new_target.take();
                let outer_new_target = std::mem::replace(
                    &mut self.active_new_target,
                    parked.unwrap_or(Value::Undefined),
                );
                let result = func(self, this, &args);
                self.active_new_target = outer_new_target;
                if !frame_less {
                    self.native_frames.pop();
                    self.current_native = outer.flatten();
                }
                result
            }
            Some(NativeCall::Revoker(slots)) => {
                // Idempotent: revoking twice answers `undefined` again rather than
                // complaining, which is what the spec says and what a `finally` block
                // relies on.
                let mut state = slots.borrow_mut();
                state.target = None;
                state.handler = None;
                Ok(Value::Undefined)
            }
            Some(NativeCall::PromiseResolve(promise)) => {
                // §27.2.1.3.2 step 4: `[[AlreadyResolved]]` is checked **before** anything
                // else, so a resolve after a reject does nothing *and* a resolve after a
                // resolve-with-thenable does nothing — the promise is still `Pending` then,
                // because the adoption is a queued job.
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                if !self.claim_resolution(&promise) {
                    return Ok(Value::Undefined);
                }
                // §27.2.1.3.2 steps 7–8: a self-resolution is **rejected, not thrown** —
                // the resolve function performs `RejectPromise` and returns `undefined`.
                // (`ResolvePromise` itself throws as well, so the engine's own callers see
                // it; only this wrapper swallows it.)
                let _ = self.resolve_promise_with(&promise, value);
                Ok(Value::Undefined)
            }
            Some(NativeCall::PromiseReject(promise)) => {
                let reason = args.first().cloned().unwrap_or(Value::Undefined);
                // §27.2.1.3.1 step 3: same one-shot record as `resolve`.
                if !self.claim_resolution(&promise) {
                    return Ok(Value::Undefined);
                }
                self.reject_promise(&promise, reason);
                Ok(Value::Undefined)
            }
            Some(NativeCall::ThenShim {
                handler,
                resolve,
                reject,
                fulfilled,
            }) => {
                // `PerformPromiseThen` with a capability: run the handler, then settle
                // through the capability's own pair. A throw from the handler is the
                // rejection, and a throw from the capability's `resolve` is not caught —
                // exactly the spec's `?`.
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                match handler {
                    Some(handler) => {
                        match self.call_value(handler, Value::Undefined, vec![value]) {
                            Ok(result) => {
                                self.call_value(resolve, Value::Undefined, vec![result])?;
                            }
                            Err(Signal::Throw(reason)) => {
                                self.call_value(reject, Value::Undefined, vec![reason])?;
                            }
                            Err(signal) => return Err(signal),
                        }
                    }
                    None => {
                        let handler = if fulfilled { resolve } else { reject };
                        self.call_value(handler, Value::Undefined, vec![value])?;
                    }
                }
                Ok(Value::Undefined)
            }
            Some(NativeCall::CapabilityExecutor { state }) => {
                // §27.2.1.5 steps 3–4: the executor may be called again as long as neither
                // slot holds a value yet. The test is on the *values*, not on a call count —
                // `executor()` followed by `executor(f, g)` is legal (`capability-executor-
                // called-twice`'s first case does exactly that), while a second call after a
                // real pair is the `TypeError`.
                let defined = |name: &str| {
                    state
                        .own_property(name)
                        .and_then(|property| property.value)
                        .is_some_and(|value| !matches!(value, Value::Undefined))
                };
                if defined("resolve") || defined("reject") {
                    return Err(self.type_error("promise capability executor called twice"));
                }
                let resolve = args.first().cloned().unwrap_or(Value::Undefined);
                let reject = args.get(1).cloned().unwrap_or(Value::Undefined);
                state.define_data("resolve", resolve);
                state.define_data("reject", reject);
                Ok(Value::Undefined)
            }
            Some(NativeCall::CombinatorSettle {
                state,
                index,
                fulfilled,
            }) => {
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                self.settle_combinator(&state, index, fulfilled, value)?;
                Ok(Value::Undefined)
            }
            Some(NativeCall::AwaitResume {
                coroutine,
                promise,
                kind,
            }) => {
                // Resume *inline*, in the reaction that delivered the value. Deferring it
                // by another job inserts a tick between every `await` and its
                // continuation, which reorders `await` against unrelated `then` chains —
                // `f().then(g)` then runs before `f`'s own next statement.
                self.drive_async(
                    &coroutine,
                    &promise,
                    kind,
                    args.first().cloned().unwrap_or(Value::Undefined),
                )
                .map(|()| Value::Undefined)
            }
            Some(NativeCall::ReturnValue(value)) => Ok(value),
            Some(NativeCall::ThrowValue(value)) => Err(Signal::Throw(value)),
            Some(NativeCall::FinallyShim {
                callback,
                fulfilled,
                constructor,
            }) => {
                // §27.2.5.3's `thenFinally`/`catchFinally`, step for step. The callback's
                // own value is discarded; what the caller sees is the *original* outcome,
                // delayed until `PromiseResolve(C, result)` has settled.
                //
                // Two details are observable and both have a test:
                //
                // * the wait goes through **`Invoke(promise, "then", …)`**, not an internal
                //   `PerformPromiseThen`. A callback that returns a thenable with its own
                //   `then` must have that `then` called
                //   (`resolved-observable-then-calls` counts it);
                // * only the **fulfil** handler is supplied. A returned promise that
                //   *rejects* rejects the whole `finally`, rather than having its failure
                //   swallowed and the original value passed through.
                let original = args.first().cloned().unwrap_or(Value::Undefined);
                let result = match &callback {
                    Some(callback) => {
                        self.call_value(callback.clone(), Value::Undefined, Vec::new())?
                    }
                    None => Value::Undefined,
                };
                // `PromiseResolve(C, result)`: a `result` that is already a promise of this
                // constructor is reused rather than rewrapped, which is what keeps
                // `mp1.finally(() => mp2)` from gaining a layer.
                let resolved = self.promise_resolve_for(&constructor, result)?;
                let thunk = if fulfilled {
                    Callable::ReturnValue(original)
                } else {
                    Callable::ThrowValue(original)
                };
                // `length: 0` and `name: ""`, and **not** a constructor — the three things
                // `resolved-observable-then-calls-argument` reads off the thunk while it has
                // `Promise.prototype.then` replaced. `JsObject::function` on its own gives a
                // function with no `length` at all.
                let thunk = self.box_alloc(self.try_builtin_function("", 0, thunk))?;
                let then = self.read_field(&resolved, "then")?;
                if !matches!(&then, Value::Object(object) if object.is_callable()) {
                    return Err(self.type_error("then is not a function"));
                }
                self.call_value(then, resolved, vec![Value::Object(thunk)])
            }
            Some(NativeCall::DisposeStep {
                remaining,
                promise,
                error,
                rejected,
                awaited,
                needs_await,
            }) => {
                let error = if rejected {
                    let reason = args.first().cloned().unwrap_or(Value::Undefined);
                    self.merge_dispose_error(reason, error)
                } else {
                    error
                };
                self.dispose_step(&remaining, &promise, error, awaited, needs_await)?;
                Ok(Value::Undefined)
            }
            Some(NativeCall::ModuleBinding(cell)) => {
                // §10.4.6.8 `[[Get]]` step 4: a binding that has not been initialised yet
                // throws rather than reading `undefined`. A namespace can be observed
                // before its module has finished evaluating — a cycle, or
                // `Object.freeze(ns)` in the importer — and every read of the still-dead
                // `let` must be a `ReferenceError`
                // (`module-code/namespace/internals/get-str-found-uninit` and seven
                // siblings).
                let value = cell.get();
                if matches!(value, Value::Uninitialized) {
                    return Err(Signal::Throw(
                        self.make_error("ReferenceError", "module binding is not initialized"),
                    ));
                }
                Ok(value)
            }
            Some(NativeCall::CompletedReturn {
                generator,
                promise,
                rejected,
            }) => {
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                let outcome = if rejected {
                    AsyncOutcome::Error(value)
                } else {
                    AsyncOutcome::Value(self.iterator_result(value, true)?)
                };
                self.settle_async_request(&generator, &promise, outcome)?;
                Ok(Value::Undefined)
            }
            Some(NativeCall::YieldResult {
                generator,
                promise,
                done,
            }) => {
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                let result = self.iterator_result(value, done)?;
                self.settle_async_request(&generator, &promise, AsyncOutcome::Value(result))?;
                Ok(Value::Undefined)
            }
            Some(NativeCall::GeneratorResume {
                generator,
                promise,
                kind,
            }) => {
                // Inline for the same reason as `AwaitResume`: a deferred resume adds a
                // tick and reorders the generator against other chains.
                self.step_async_generator(
                    &generator,
                    &promise,
                    kind,
                    args.first().cloned().unwrap_or(Value::Undefined),
                )
                .map(|()| Value::Undefined)
            }
            Some(NativeCall::SettlePromise {
                promise,
                value,
                rejected,
            }) => {
                if rejected {
                    self.reject_promise(&promise, value);
                } else {
                    self.fulfill_promise(&promise, value);
                }
                Ok(Value::Undefined)
            }
            Some(NativeCall::ModuleEvaluationFulfilled { module }) => {
                self.async_module_execution_fulfilled(&module)?;
                Ok(Value::Undefined)
            }
            Some(NativeCall::ModuleEvaluationRejected { module }) => {
                let reason = args.first().cloned().unwrap_or(Value::Undefined);
                self.async_module_execution_rejected_public(&module, reason);
                Ok(Value::Undefined)
            }
            Some(NativeCall::ModuleNamespaceForImport { module, promise }) => {
                let namespace = self.module_namespace(&module)?;
                self.fulfill_promise(&promise, namespace);
                Ok(Value::Undefined)
            }
            Some(NativeCall::Bound {
                target,
                this: bound_this,
                leading,
            }) => {
                let mut all = leading;
                all.extend(args);
                let bound_eval = self
                    .eval_function
                    .as_ref()
                    .zip(target.as_object())
                    .is_some_and(|(eval, object)| eval.ptr_eq(object));
                if bound_eval {
                    self.eval_indirect_calls += 1;
                }
                let result = self.call_value(target, bound_this, all);
                if bound_eval {
                    self.eval_indirect_calls -= 1;
                }
                result
            }
            Some(NativeCall::Bytecode(bytes)) => {
                if bytes.code.code.kind.is_generator() {
                    return self.new_generator(callee, this, args);
                }
                if bytes.code.code.kind.is_async() {
                    // Same coroutine machinery as a generator; the difference is only in
                    // what the completion does — see `new_async_function`.
                    return self.new_async_function(callee, this, args);
                }
                self.execute_bytecode(bytes, this, args, callee)
            }
            None => Err(Signal::Throw(
                self.make_error("TypeError", "not a function"),
            )),
        }
    }

    /// Give a freshly built function its own `prototype` object.
    ///
    /// Every function that can be used with `new` carries one, and its
    /// `constructor` points back at the function — a reference cycle, which is
    /// exactly what the collector's cycle pass exists to reclaim.
    fn install_function_prototype(&mut self, function: &Gc<JsObject>) {
        self.install_function_prototype_with(function, None);
    }

    /// [`Interp::install_function_prototype`] with an explicit parent for the new
    /// `prototype` object.
    ///
    /// A generator function's per-function `prototype` inherits from `%GeneratorPrototype%`
    /// rather than from `Object.prototype` (§27.3.3.1), which is what makes
    /// `Object.getPrototypeOf(Object.getPrototypeOf(g()))` reach `next`/`return`/`throw`.
    /// `None` means `%Object.prototype%`.
    fn install_function_prototype_with(
        &mut self,
        function: &Gc<JsObject>,
        parent: Option<Gc<JsObject>>,
    ) {
        let parent = parent.unwrap_or_else(|| self.realm.object_proto.clone());
        let prototype = self.new_object(Some(parent));
        let constructor = Value::Object(function.clone());
        prototype.define(
            "constructor",
            Property::with_attributes(constructor, true, false),
        );
        let value = Value::Object(prototype);
        function.define("prototype", Property::prototype_of(value, true));
    }

    /// The `prototype` object of a **generator** function: `OrdinaryObjectCreate` with
    /// `%GeneratorPrototype%` (or the async one) as parent, and — unlike
    /// [`Interp::install_function_prototype`] — **no `constructor` property**.
    ///
    /// §27.3.3.1 builds it in two steps (`OrdinaryObjectCreate` then
    /// `DefinePropertyOrThrow(F, "prototype", …)`) and never calls `MakeConstructor`, so
    /// the object is bare. The reference agrees: `Object.getOwnPropertyNames(g.prototype)`
    /// is `[]` there.
    fn install_generator_prototype(&mut self, function: &Gc<JsObject>, parent: Gc<JsObject>) {
        let prototype = self.new_object(Some(parent));
        let value = Value::Object(prototype);
        function.define("prototype", Property::prototype_of(value, true));
    }

    /// The `[[Prototype]]` a newly created generator object gets:
    /// `OrdinaryCreateFromConstructor(genFun, defaultProto)`.
    ///
    /// `genFun.prototype` when that is an object, and the intrinsic otherwise — a generator
    /// function's `prototype` is writable, so a script can replace it with anything, and
    /// only an *object* is consulted.
    fn generator_instance_proto(
        &mut self,
        function: &Gc<JsObject>,
        default: Gc<JsObject>,
    ) -> JsResult<Gc<JsObject>> {
        match self.get_property(function, "prototype")? {
            Some(Value::Object(prototype)) => Ok(prototype),
            _ => Ok(default),
        }
    }

    /// A getter or setter that reads or writes the reference cell behind a mapped
    /// `arguments` index.
    ///
    /// The cell is cloned into the closure, and `Gc::clone` bumps the box's strong
    /// count — which is what the collector treats as "a reference from outside the
    /// heap". The closure therefore keeps the cell alive for exactly as long as the
    /// accessor is reachable, which is the same lifetime the arguments object has.
    ///
    /// The `Gc` is not *traced* from the closure, so a cycle closed only through this
    /// borrow would not be reclaimed; that is acceptable here because the cell holds a
    /// parameter value and the arguments object reaches the closure, never the other
    /// way round. Nothing the collector has to see is hidden.
    fn new_mapped_arguments_accessor(&self, cell: Gc<Cell>, is_setter: bool) -> Gc<JsObject> {
        let name = if is_setter { "set" } else { "get" };
        let func = move |_interp: &mut Interp<'_>, _this: Value, args: &[Value]| {
            if is_setter {
                cell.set(args.first().cloned().unwrap_or(Value::Undefined));
                Ok(Value::Undefined)
            } else {
                Ok(cell.get())
            }
        };
        self.new_host_function(name, 1, Box::new(func))
    }

    /// The object `special_object` builds.
    ///
    /// Only `arguments` is implemented. It is an ordinary object with a `length` and
    /// one property per passed argument, which is what `typeof`, `arguments[i]` and
    /// `arguments.length` observe. Mapped arguments — sloppy mode's aliasing between
    /// `arguments[i]` and the parameter it came from — is *not* implemented, so a
    /// write through `arguments` does not reach the parameter.
    fn special_object(&mut self, magic: u32) -> JsResult<Value> {
        match magic {
            0 | 1 => {
                let args = self.passed_arguments()?;
                let proto = self.realm.object_proto.clone();
                let object = self.box_alloc(self.try_new_object(Some(proto)))?;
                // The marker `Object.prototype.toString` needs: an arguments object is an
                // ordinary object apart from reporting `[object Arguments]`, and that has
                // no `Symbol.toStringTag` of its own. Set before the indices so it does not
                // show up ahead of them in a key listing anyway — it is non-enumerable.
                self.internal_set(
                    &object,
                    "_class",
                    self.box_alloc(self.try_string("Arguments"))?,
                );
                // `length` is writable and configurable but neither enumerable nor a
                // plain data property: `Object.keys(arguments)` lists the indices only,
                // which is how `{...arguments}` copies them without the length.
                self.prop_alloc(object.try_define_key(
                    self.heap,
                    &PropertyKey::from("length"),
                    Property::with_attributes(Value::Int(args.len() as i32), true, false),
                ))?;
                // `magic == 1` is sloppy mode, where each index is *mapped* to the
                // parameter it came from (ES §10.4.4): writing `arguments[0]` has to
                // change `a`, and assigning `a` has to change `arguments[0]`.
                //
                // The shared storage is the parameter's reference cell. The compiler
                // gives every parameter of such a function one (see
                // `provide_body_arguments`), and the cell outlives the frame, so this
                // keeps working after the arguments object escapes.
                //
                // The index becomes an accessor rather than a data property. A mapped
                // index reports as a plain writable/enumerable data property through
                // `Object.getOwnPropertyDescriptor`, which `own_property_key` arranges;
                // the getter/setter pair is only the plumbing underneath.
                let mapped_cells: Vec<Option<Gc<Cell>>> = if magic == 1 {
                    let arg_len = self.frame().bytecode.code.code.args.len();
                    // Reserved up front, so the fills below cannot allocate while the frame
                    // is borrowed.
                    let mut cells = self.try_vec_alloc(arg_len)?;
                    let frame = self.frame();
                    for (arg, cell) in frame
                        .bytecode
                        .code
                        .code
                        .args
                        .iter()
                        .zip(frame.bytecode.code.arg_cell.iter())
                    {
                        // §10.4.4.2 walks the parameter names **backwards** when it
                        // builds `mappedNames`, so a repeated name belongs to its last
                        // occurrence and the earlier slots map nothing. The compiler
                        // marks those by dropping the name (see
                        // `compile_function_with_name`), which is the only way an
                        // argument slot is anonymous in a *simple* parameter list.
                        let named = arg.name != js_compile::bytecode::ANONYMOUS_BINDING;
                        let mapped = named
                            .then(|| {
                                (*cell >= 0)
                                    .then(|| frame.cells.get(*cell as usize).cloned())
                                    .flatten()
                            })
                            .flatten();
                        cells.push(mapped);
                    }
                    cells
                } else {
                    Vec::new()
                };
                // Tell the object which indices are mapped, so
                // `Object.getOwnPropertyDescriptor` can report them as the data
                // properties the spec describes instead of the accessors that
                // implement the aliasing.
                if magic == 1 {
                    let mut table: Vec<Option<Gc<Cell>>> =
                        self.try_vec_alloc(mapped_cells.len())?;
                    for cell in &mapped_cells {
                        self.try_push(&mut table, cell.clone())?;
                    }
                    object.set_mapped_arguments(table);
                }
                for (index, value) in args.into_iter().enumerate() {
                    match mapped_cells.get(index).cloned().flatten() {
                        Some(cell) => {
                            let getter = self.new_mapped_arguments_accessor(cell.clone(), false);
                            let setter = self.new_mapped_arguments_accessor(cell, true);
                            self.prop_alloc(object.try_define_key(
                                self.heap,
                                &PropertyKey::from(index.to_string()),
                                Property::accessor_with(
                                    Some(Value::Object(getter)),
                                    Some(Value::Object(setter)),
                                    true,
                                ),
                            ))?;
                        }
                        None => self.prop_alloc(object.try_define_data_key(
                            self.heap,
                            &PropertyKey::from(index.to_string()),
                            value,
                        ))?,
                    }
                }
                // §10.4.4.6: an *unmapped* (strict) arguments object gets a
                // `callee` **accessor** whose getter and setter are `%ThrowTypeError%`,
                // non-enumerable and non-configurable. It is not a nicety — it is the only
                // documented way to reach `%ThrowTypeError%`:
                //
                //     Object.getOwnPropertyDescriptor(function(){"use strict";
                //         return arguments;}(), "callee").get
                //
                // and the whole `ThrowTypeError/` directory is written against that
                // expression. Without it 13 cases failed with `cannot read property 'get'
                // of undefined`, which reads like a test harness bug rather than a missing
                // accessor.
                //
                // §10.4.4.7: a *mapped* (sloppy) one instead carries `callee` as a
                // writable data property holding the function being called, and
                // `arguments.callee` works. The legacy `S10.6_*` tests ask only that
                // `hasOwnProperty("callee")` hold there.
                if magic == 1 {
                    let callee = self.frame().callee.clone();
                    // `{ DontEnum }`: `for (var x in arguments)` must not list it.
                    self.prop_alloc(object.try_define_key(
                        self.heap,
                        &PropertyKey::from("callee"),
                        Property::with_attributes(callee, true, false),
                    ))?;
                } else if let Some(thrower) = self.realm.throw_type_error.clone()
                    && object.own_property("callee").is_none()
                {
                    self.prop_alloc(object.try_define_key(
                        self.heap,
                        &PropertyKey::from("callee"),
                        Property {
                            getter: Some(Value::Object(thrower.clone())),
                            setter: Some(Value::Object(thrower)),
                            enumerable: false,
                            configurable: false,
                            ..Property::default()
                        },
                    ))?;
                }
                // An arguments object is iterable: `[...arguments]` and
                // `for (const a of arguments)` both work, through the *array* iterator
                // because the object is array-like. Without this the whole spread form
                // reported "not iterable".
                let iterator_key = self.realm.well_known_key(WellKnown::Iterator);
                let values = self
                    .realm
                    .array_proto
                    .own_property("values")
                    .and_then(|property| property.value);
                if let Some(values) = values {
                    self.prop_alloc(object.try_define_key(
                        self.heap,
                        &iterator_key,
                        Property::with_attributes(values, true, false),
                    ))?;
                }
                Ok(Value::Object(object))
            }
            // `this.active_func`: the constructor `super()` resolves against.
            //
            // Only ever asked of a *non-arrow* frame. An arrow has no `[[ThisMode]]` of its
            // own, so it inherits this from the function it was written in along with `this`
            // — and that is a lexical relationship, not a stack one: an arrow that escaped
            // the constructor and is called back later (`iter.return = () => super()`) has
            // the constructor nowhere on the stack. The compiler therefore reads it out of
            // a closure variable of the enclosing function, exactly as the reference does
            // with its `this_active_func` local.
            2 => {
                // A **direct eval** body has no callee of its own — `run_eval_script`
                // passes `undefined` — but it runs inside the caller's constructor, and
                // `eval("super()")` is legal there. `[[GetThisBinding]]` is the caller's,
                // so the constructor `super()` resolves against has to be the caller's too;
                // answering `undefined` made `GetSuper` produce `null` and the call report
                // "not a constructor"
                // (`staging/sm/class/derivedConstructorArrowEvalSuperCall.js`).
                //
                // The test is the same one `special_object 3` uses for an inherited
                // `new.target`: the eval's own frame is the innermost one and it is a
                // script body. A class the eval *declares* has a frame of its own below
                // that, and a top-level script has no inherited value at all.
                let eval_body = self
                    .frames
                    .last()
                    .is_some_and(|frame| frame.bytecode.code.code.is_script_body)
                    && self
                        .eval_new_target
                        .as_ref()
                        .is_some_and(|(frame, _)| *frame + 1 == self.frames.len());
                if eval_body
                    && let Some(callee) = self
                        .frames
                        .iter()
                        .rev()
                        .skip(1)
                        // Neither an arrow nor another eval body has an `active_func` of
                        // its own: both inherit it, so `eval("eval('super()')")` has to walk
                        // past the outer eval body's frame to reach the constructor. That
                        // frame's callee is `undefined` — `run_eval_script` calls it that
                        // way — and answering with it made `GetSuper` produce `null`
                        // (`staging/sm/class/derivedConstructorArrowEvalNestedSuperCall`).
                        .find(|frame| {
                            !frame.bytecode.code.code.is_arrow
                                && !frame.bytecode.code.code.is_script_body
                        })
                        .map(|frame| frame.callee.clone())
                {
                    return Ok(callee);
                }
                Ok(self
                    .current_callee()
                    .map_or(Value::Undefined, Value::Object))
            }
            // `new.target`: set by `construct`, `undefined` for an ordinary call, and
            // inherited from the caller inside an `eval`. An arrow has no `new.target` of
            // its own either, so the lookup walks out to the nearest non-arrow frame for
            // the same reason as `this.active_func` above — without that, `super()` inside
            // an arrow passed `undefined` as the new target and the parent constructor was
            // then rejected for being invoked without `new`.
            3 => Ok(match &self.eval_new_target {
                // Only the frame the eval's own code runs in inherits: one level *deeper*
                // (a function the eval declared, or anything it calls) has a `new.target`
                // of its own. Answering the inherited value there made `super()` in an
                // eval-declared class construct with `undefined` as the new target.
                Some((frame, value)) if *frame + 1 == self.frames.len() => value.clone(),
                _ => self.frame().new_target.clone(),
            }),
            // `[[HomeObject]]` of the function being run: what `super` is relative to.
            // An arrow has none of its own, so the lookup walks out to the enclosing
            // method — which is why `super` works inside an arrow inside a method.
            4 => {
                // A direct `eval` inside an arrow reads the binding the arrow captured:
                // the method that owned the `[[HomeObject]]` may have returned by now, so
                // the frames below cannot answer (`staging/sm/class/
                // superPropEvalInsideArrow.js`).
                if let Some(home) = self
                    .eval_bindings
                    .iter()
                    .find(|binding| binding.name == HOME_OBJECT_BINDING)
                    .and_then(|binding| self.read_eval_binding(binding))
                {
                    return Ok(home);
                }
                Ok(self
                    .frames
                    .iter()
                    .rev()
                    .find_map(|frame| frame.callee.as_object().and_then(|f| f.home_object()))
                    .map_or(Value::Undefined, Value::Object))
            }
            // `import.meta`: the innermost module body's meta object. Outside a module
            // the compiler never emits this, so an empty fallback is unreachable rather
            // than permissive.
            6 => {
                let name = self.module_stack.last().cloned();
                let meta = name
                    .and_then(|name| self.modules.get(&name).cloned())
                    .and_then(|module| module.with(|r| r.import_meta.clone()));
                Ok(meta.map_or(Value::Undefined, Value::Object))
            }
            other => Err(Signal::Throw(self.make_error(
                "InternalError",
                &format!("special_object {other} is not implemented yet"),
            ))),
        }
    }

    ///
    /// The *innermost* frame, arrow or not: an arrow has no capabilities of its own, and
    /// its compiled function inherited them from the function it was written in, so reading
    /// the arrow's own copy is exactly the lexical answer. Nothing deeper than the innermost
    /// frame can be meant — that frame is where the `eval` call is being made.
    fn eval_caller_function(&self) -> Option<&js_compile::bytecode::Function> {
        self.frames.last().map(|frame| &frame.bytecode.code.code)
    }

    /// The dispose method a `using` declaration should snapshot, or an error.
    ///
    /// `await`-using prefers `Symbol.asyncDispose` and falls back to `Symbol.dispose`, which
    /// is what makes a resource that only knows the synchronous protocol usable in both
    /// forms.
    pub fn using_method_for(&mut self, value: &Value, await_form: bool) -> JsResult<Value> {
        // `null` and `undefined` are explicitly allowed and simply dispose to nothing.
        if value.is_nullish() {
            return Ok(Value::Undefined);
        }
        let Some(object) = value.as_object() else {
            return Err(self.type_error("not an object"));
        };
        let mut from_async = false;
        let mut method = if await_form {
            let found = self.get_property_key(
                object,
                &self.realm.well_known_key(WellKnown::AsyncDisposable),
            )?;
            match found {
                Some(found) if !found.is_nullish() => {
                    from_async = true;
                    Some(found)
                }
                _ => self
                    .get_property_key(object, &self.realm.well_known_key(WellKnown::Disposable))?,
            }
        } else {
            self.get_property_key(object, &self.realm.well_known_key(WellKnown::Disposable))?
        };
        let Some(found) = method.take() else {
            return Err(self.type_error("value is not disposable"));
        };
        if found.is_nullish() {
            return Err(self.type_error("value is not disposable"));
        }
        let callable = found.as_object().is_some_and(|object| object.is_callable());
        if !callable {
            return Err(self.type_error("dispose method is not a function"));
        }
        // An async-dispose operation only awaits the result of a method that came from
        // `Symbol.asyncDispose`. Falling back to a synchronous `Symbol.dispose` calls it
        // and discards its result, even when that result is a promise; awaiting it would
        // let a never-settling promise block `disposeAsync` or `await using`
        // (`async-disposal-from-sync-method-returning-a-promise.js`). A small bound native
        // does the call with the resource as `this` and returns `undefined`.
        if await_form && !from_async {
            let discard =
                self.box_alloc(self.try_new_native("usingDispose", 1, using_dispose_sync))?;
            let bound = JsObject::function(
                self.heap,
                Some(self.realm.function_proto.clone()),
                Callable::Bound {
                    target: Value::Object(discard),
                    this: value.clone(),
                    args: vec![found],
                },
            );
            return Ok(Value::Object(bound));
        }
        Ok(found)
    }

    /// Call one resource's disposer, folding a failure into `error_state`.
    ///
    /// The value is read through [`Interp::get_loc`] rather than off `locals` directly,
    /// because a captured `using` binding lives in its reference cell and the local slot is
    /// stale — a closure over the resource is legal and must not change what is disposed.
    fn using_dispose_once(&mut self, slot: usize, error_state: Value) -> JsResult<Value> {
        let value = self.get_loc(slot);
        let method = self.get_loc(slot + 1);
        // A resource that was never initialised — its declaration threw — or that is
        // `null`/`undefined` has nothing to dispose.
        if value.is_nullish() || matches!(value, Value::Uninitialized) {
            return Ok(error_state);
        }
        if matches!(method, Value::Undefined | Value::Uninitialized) {
            return Ok(error_state);
        }
        match self.call_value(method, value, Vec::new()) {
            Ok(_) => Ok(error_state),
            Err(Signal::Throw(thrown)) => Ok(self.merge_dispose_error(thrown, error_state)),
            Err(other) => Err(other),
        }
    }

    /// Combine a disposal failure with whatever was already going wrong.
    pub fn merge_dispose_error(&mut self, new_error: Value, error_state: Value) -> Value {
        if matches!(error_state, Value::Uninitialized) {
            return new_error;
        }
        self.new_suppressed_error(new_error, error_state)
    }

    /// A `SuppressedError` instance built straight from its prototype.
    ///
    /// Not through the constructor: a script that rewrites
    /// `SuppressedError.prototype.constructor` must not be able to divert the engine's own
    /// error wrapping.
    pub fn new_suppressed_error(&mut self, error: Value, suppressed: Value) -> Value {
        let proto = self
            .realm
            .suppressed_error_proto
            .clone()
            .unwrap_or_else(|| self.realm.error_proto.clone());
        let object = self.new_object(Some(proto));
        object.define("error", Property::with_attributes(error, true, true));
        object.define(
            "suppressed",
            Property::with_attributes(suppressed, true, true),
        );
        object.define(
            "message",
            Property::with_attributes(self.string("SuppressedError"), true, true),
        );
        self.internal_set(&object, "_class", self.string("Error"));
        self.add_stack(&object);
        Value::Object(object)
    }

    /// Call `callee`, or push its frame and let the main loop run it.
    ///
    /// This is what keeps deep JavaScript recursion off the Rust stack: a bytecode
    /// callee becomes a frame on [`Interp::frames`] and the instruction loop simply
    /// continues, so `function f(){ return f() }` costs heap and stops at
    /// [`Interp::max_frames`] instead of aborting the process. Only a native callee
    /// is entered directly, and natives do not re-enter JavaScript in this
    /// milestone.
    ///
    /// `Ok(None)` means a frame was pushed: the caller must not push a result,
    /// because the returning frame will.
    /// The elements of an array-like value, as a call argument list.
    ///
    /// `apply` accepts any array-like, not only a real array: the reference reads
    /// `length` and then each index, so `{length: 2, 0: "a", 1: "b"}` works too.
    /// `ToIndex(value)`: `ToIntegerOrInfinity` and then the `2^53 - 1` bound.
    ///
    /// Used by the paths that take a *length* from script data — the typed-array
    /// constructor's array-like argument, `Array.from`. `ToIntegerOrInfinity` runs
    /// `ToNumber`, so a Symbol is a `TypeError`; a value past `2^53 - 1` is a
    /// `RangeError` rather than a silently clamped count.
    pub fn to_index(&mut self, value: &Value) -> JsResult<usize> {
        let number = self.to_js_number(value)?;
        if number.is_nan() {
            return Ok(0);
        }
        let number = number.trunc();
        if number < 0.0 || number > 9_007_199_254_740_991.0 {
            return Err(self.range_error("invalid length"));
        }
        Ok(number as usize)
    }

    /// `CreateListFromArrayLike(value)`: the elements of an array-like, for `apply` and the
    /// other callers that take an argument list from script data.
    ///
    /// The length is `ToLength`, which *clamps* rather than refusing — the typed-array
    /// constructor and `Array.from` need `ToIndex` instead (see
    /// [`Interp::to_index`]), which is why they do not go through here.
    pub fn array_like_to_args(&mut self, value: &Value) -> JsResult<Vec<Value>> {
        let Some(object) = value.as_object().cloned() else {
            if value.is_nullish() {
                // `f.apply(this, null)` passes no arguments at all.
                return Ok(Vec::new());
            }
            return Err(self.type_error("createListFromArrayLike called on non-object"));
        };
        // `ToLength(Get(obj, "length"))`, so the length goes through `ToNumber` — and
        // `ToNumber` of an object runs `ToPrimitive`. Reading it with `Value::to_number`
        // (which answers `NaN` for any object) made `{length: {valueOf(){...}}}` look
        // empty, so `valueOf` never ran: `staging/sm/Function/15.3.4.3-01.js` step 5
        // asserts it did.
        let length = match self.get_property(&object, "length")? {
            Some(length) => self.to_js_number(&length)?,
            None => 0.0,
        };
        if !length.is_finite() || length <= 0.0 {
            return Ok(Vec::new());
        }
        let length = (length as usize).min(1_000_000);
        let mut args = self.try_vec_alloc(length)?;
        for index in 0..length {
            let element = self.get_property(&object, &index.to_string())?;
            let element = element.unwrap_or(Value::Undefined);
            self.try_push(&mut args, element)?;
        }
        Ok(args)
    }

    /// Turn a call to a generator function into a generator object.
    ///
    /// The frame is built exactly as an ordinary call would build it, then detached and
    /// stored in the generator before any body instruction runs — which is what makes
    /// `function* g(){ sideEffect() }` inert until `next()`. The one thing that does run
    /// is `initial_yield`, the first instruction of every suspending body.
    pub fn new_generator(
        &mut self,
        function: Value,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Value> {
        let Some(object) = function.as_object().cloned() else {
            return Err(self.type_error("not a generator function"));
        };
        let Some(bytes) = bytecode_of(&object) else {
            return Err(self.type_error("not a generator function"));
        };
        let is_async = bytes.code.code.kind.is_async();
        self.push_frame(bytes, this, FrameArgs::Owned(args), function)?;
        let frame = self.frames.pop().expect("push_frame just pushed it");
        let frame = DetachedFrame::detach(frame, &mut self.values);
        // A fresh generator is *suspended at start*: the body has not run, so a
        // `return`/`throw` on it finishes without executing anything.
        let mut state = GeneratorState {
            frame: Some(frame),
            phase: GeneratorPhase::SuspendedStart,
            parked_on_await: false,
            parked_on_yield_star: false,
            requests: std::collections::VecDeque::new(),
            async_busy: false,
            is_async,
        };
        // Run to the first suspension. For a generator that is `initial_yield`, so no
        // body code runs; for a malformed body it would be the first `yield`.
        //
        // It happens **before** the generator object exists: §14.4.10 `EvaluateBody` runs
        // `FunctionDeclarationInstantiation` — the parameter list — first and only then
        // `OrdinaryCreateFromConstructor`, so `function* g(a = (g.prototype = null)) {}`
        // builds its generator from the prototype the default just installed
        // (`generator-created-after-decl-inst`). Reading `g.prototype` first also let a
        // throwing default leave a half-made generator behind.
        match self.step_generator(&mut state, ResumeKind::Start, Value::Undefined) {
            Ok(_) => {}
            Err(error) => return Err(error),
        }
        // An `async function*` answers an async generator: same coroutine, but its
        // methods return promises and `for await` reaches it through `Symbol.asyncIterator`.
        let default_proto = if is_async {
            self.realm
                .async_generator_proto
                .clone()
                .unwrap_or_else(|| self.realm.generator_proto.clone())
        } else {
            self.realm.generator_proto.clone()
        };
        // `OrdinaryCreateFromConstructor(genFun, "%GeneratorPrototype%")`: the per-function
        // `prototype` object when it is one, the intrinsic otherwise. Every generator having
        // `%GeneratorPrototype%` as its *direct* prototype put `next` one level too high in
        // the chain and made `Object.getPrototypeOf(g()) === g.prototype` false.
        let proto = self.generator_instance_proto(&object, default_proto)?;
        let generator = self.box_alloc(self.try_new_object(Some(proto)))?;
        generator.with_mut(|data| {
            data.kind = ObjectKind::Generator(Box::new(state));
        });
        Ok(Value::Object(generator))
    }

    /// Advance a generator object, as `%GeneratorPrototype%.next` and friends do.
    ///
    /// Returns the `{value, done}` object itself rather than the pair, because a
    /// `yield*` suspension already has one — the inner iterator's own result — and the
    /// protocol says to hand that straight through rather than nest it.
    /// Advance a generator and report *why* it parked.
    ///
    /// The sync `next()` does not need the reason — a `yield` and an `await` both mean
    /// "hand this value to the caller" — but an async generator does: an `await` has to
    /// settle before it can answer, while a `yield` is the answer.
    fn resume_generator_detailed(
        &mut self,
        generator: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<(Value, bool, bool, Option<SuspendKind>)> {
        let Some(mut state) = generator.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(state) => {
                let is_async = state.is_async;
                Some(std::mem::replace(
                    state.as_mut(),
                    GeneratorState {
                        frame: None,
                        phase: GeneratorPhase::Executing,
                        parked_on_await: false,
                        parked_on_yield_star: false,
                        requests: std::collections::VecDeque::new(),
                        // **Busy while the body runs**, so a `next()` called *from inside*
                        // the body queues instead of being served. §27.6.3.7
                        // `AsyncGeneratorResumeNext` returns immediately for the state
                        // "executing", and the request is served once the body suspends;
                        // with `false` here the re-entrant call found an empty frame and
                        // rejected (`request-queue-order-state-executing`).
                        async_busy: is_async,
                        is_async,
                    },
                ))
            }
            _ => None,
        }) else {
            return Err(self.type_error("not a generator"));
        };
        let result = self.step_generator(&mut state, kind, value);
        // Requests queued *while* the body ran live on the placeholder, because the real
        // state is out of the object for the duration. They have to be folded back in
        // before the placeholder is overwritten, or the promise they carry never settles.
        let queued = generator.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(placeholder) => std::mem::take(&mut placeholder.requests),
            _ => std::collections::VecDeque::new(),
        });
        state.requests.extend(queued);
        generator.with_mut(|data| {
            data.kind = ObjectKind::Generator(Box::new(state));
        });
        result
    }

    /// Advance a generator object, as `%GeneratorPrototype%.next` and friends do.
    ///
    /// Returns the `{value, done}` object itself rather than the pair, because a
    /// `yield*` suspension already has one — the inner iterator's own result — and the
    /// protocol says to hand that straight through rather than nest it.
    pub fn resume_generator(
        &mut self,
        generator: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<Value> {
        let (value, done, ready, _reason) =
            self.resume_generator_detailed(generator, kind, value)?;
        if ready {
            return Ok(value);
        }
        self.iterator_result(value, done)
    }

    /// `next`/`return`/`throw` on an async generator, which answer a promise.
    ///
    /// The body is the same coroutine a sync generator runs; what changes is that an
    /// `await` inside it has to settle before the method can answer, so the step is
    /// driven off the job queue rather than returning inline.
    pub fn resume_async_generator(
        &mut self,
        generator: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<Value> {
        let promise = self.new_promise();
        // Queue, then serve if nothing else is: `it.next(); it.next(v)` has to answer in
        // that order, and the second value must reach the *second* `yield`.
        let idle = generator.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(state) => {
                state.requests.push_back(AsyncRequest {
                    kind,
                    value,
                    promise: promise.clone(),
                });
                !state.async_busy
            }
            _ => false,
        });
        if idle {
            self.next_async_request(generator)?;
        }
        Ok(Value::Object(promise))
    }

    /// Serve the front queued request, if the generator is free to run one.
    ///
    /// A finished generator answers from the queue without running anything:
    /// `next` is `{undefined, done:true}`, `return(v)` is `{v, done:true}` with `v` awaited
    /// first, and `throw(e)` rejects.
    fn next_async_request(&mut self, generator: &Gc<JsObject>) -> JsResult<()> {
        enum Front {
            Idle,
            Run(ResumeKind, Value, Gc<JsObject>),
            Finished(ResumeKind, Value, Gc<JsObject>),
        }
        let front = generator.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(state) => {
                let Some(request) = state.requests.front() else {
                    return Front::Idle;
                };
                // Busy means a request is still in flight — awaiting inside the body, not
                // finished. Serving another now would interleave two requests.
                if state.async_busy && state.phase != GeneratorPhase::Completed {
                    return Front::Idle;
                }
                let kind = request.kind;
                let value = request.value.clone();
                let promise = request.promise.clone();
                state.async_busy = true;
                if state.phase == GeneratorPhase::Completed {
                    Front::Finished(kind, value, promise)
                } else {
                    Front::Run(kind, value, promise)
                }
            }
            _ => Front::Idle,
        });
        match front {
            Front::Idle => Ok(()),
            Front::Run(kind, value, promise) => {
                self.step_async_generator(generator, &promise, kind, value)
            }
            Front::Finished(kind, value, promise) => match kind {
                ResumeKind::Throw => {
                    self.settle_async_request(generator, &promise, AsyncOutcome::Error(value))
                }
                ResumeKind::Next | ResumeKind::Start => {
                    let result = self.iterator_result(Value::Undefined, true)?;
                    self.settle_async_request(generator, &promise, AsyncOutcome::Value(result))
                }
                ResumeKind::Return => {
                    // `js_async_generator_completed_return`: the value is awaited before it
                    // becomes `{value, done: true}`, so `it.return(Promise.resolve(1))` on a
                    // finished generator answers `1`, not a promise.
                    let resolved = match self.promise_resolve_intrinsic(value) {
                        Ok(resolved) => resolved,
                        Err(Signal::Throw(reason)) => {
                            return self.settle_async_request(
                                generator,
                                &promise,
                                AsyncOutcome::Error(reason),
                            );
                        }
                        Err(other) => return Err(other),
                    };
                    let done = JsObject::function(
                        self.heap,
                        Some(self.realm.function_proto.clone()),
                        Callable::CompletedReturn {
                            generator: generator.clone(),
                            promise: promise.clone(),
                            rejected: false,
                        },
                    );
                    let failed = JsObject::function(
                        self.heap,
                        Some(self.realm.function_proto.clone()),
                        Callable::CompletedReturn {
                            generator: generator.clone(),
                            promise: promise.clone(),
                            rejected: true,
                        },
                    );
                    let Value::Object(resolved) = resolved else {
                        return self.settle_async_request(
                            generator,
                            &promise,
                            AsyncOutcome::Error(Value::Undefined),
                        );
                    };
                    self.perform_then(
                        &resolved,
                        Some(Value::Object(done)),
                        Some(Value::Object(failed)),
                    )?;
                    Ok(())
                }
            },
        }
    }

    /// Settle the front request and start the next one.
    ///
    /// Every path out of [`Interp::step_async_generator`] goes through here, so the
    /// "busy" flag and the queue cannot drift: a promise settled without releasing the
    /// generator would strand every later request.
    fn settle_async_request(
        &mut self,
        generator: &Gc<JsObject>,
        promise: &Gc<JsObject>,
        outcome: AsyncOutcome,
    ) -> JsResult<()> {
        let settled = generator.with_mut(|data| match &mut data.kind {
            ObjectKind::Generator(state) => {
                let front = state.requests.front();
                debug_assert!(
                    front.is_some_and(|request| Gc::ptr_eq(&request.promise, promise)),
                    "a request settled outside its turn"
                );
                state.requests.pop_front();
                state.async_busy = false;
                true
            }
            _ => false,
        });
        if settled {
            match outcome {
                AsyncOutcome::Value(value) => self.fulfill_promise(promise, value),
                AsyncOutcome::Error(reason) => self.reject_promise(promise, reason),
            }
        }
        self.next_async_request(generator)
    }

    /// Dispose a list of `(resource, disposeMethod)` pairs, awaiting each disposer.
    ///
    /// Returns the promise `AsyncDisposableStack.disposeAsync` hands back. The first
    /// disposer runs **synchronously** — the reference starts it before returning, which
    /// a test can observe by logging after the call — and the rest follow once their
    /// predecessor settles.
    pub fn dispose_async_all(&mut self, resources: Vec<(Value, Value)>) -> JsResult<Value> {
        let promise = self.new_promise();
        // §24.4.3.6 `DisposeResources` step 1: `needsAwait` is true as soon as the stack holds
        // any resource at all, because every `await using` resource has the async-dispose
        // hint — including the null/undefined ones that have nothing to call. If none of them
        // turned out to be awaitable, step 4 still performs one `Await(undefined)`, which is
        // why `stack.use(null); stack.disposeAsync()` settles one microtask later rather than
        // in the tick it was called from (`disposeAsync/explicit-await-for-null`).
        let needs_await = !resources.is_empty();
        let mut pairs = self.try_vec_alloc(resources.len())?;
        for (value, method) in resources {
            let pair = self.box_alloc(self.try_new_array(vec![value, method]))?;
            self.try_push(&mut pairs, Value::Object(pair))?;
        }
        let remaining = self.box_alloc(self.try_new_array(pairs))?;
        self.dispose_step(
            &remaining,
            &promise,
            Value::Uninitialized,
            false,
            needs_await,
        )?;
        Ok(Value::Object(promise))
    }

    /// One link of the `disposeAsync` chain.
    ///
    /// Loops while the disposers finish synchronously, and parks on the first thenable it
    /// meets — pushing itself back in as the continuation, with the accumulated error
    /// carried along so a later failure can still be folded into the `SuppressedError`.
    fn dispose_step(
        &mut self,
        remaining: &Gc<JsObject>,
        promise: &Gc<JsObject>,
        mut error: Value,
        awaited: bool,
        needs_await: bool,
    ) -> JsResult<()> {
        loop {
            let length = remaining.array_length().unwrap_or(0);
            if length == 0 {
                // Step 4: `needsAwait` true and `hasAwaited` false means one `Await(undefined)`
                // still has to happen. Re-entering this same step past an already-fulfilled
                // promise is exactly one tick, and it keeps the folding of `error` in one place.
                if needs_await && !awaited {
                    let finished = self.box_alloc(self.try_new_array(Vec::new()))?;
                    let thunk = JsObject::function(
                        self.heap,
                        Some(self.realm.function_proto.clone()),
                        Callable::DisposeStep {
                            remaining: finished.clone(),
                            promise: promise.clone(),
                            error,
                            rejected: false,
                            awaited: true,
                            needs_await: false,
                        },
                    );
                    let tick = self.promise_resolve_value(Value::Undefined)?;
                    if let Value::Object(tick) = tick {
                        self.perform_then(
                            &tick,
                            Some(Value::Object(thunk.clone())),
                            Some(Value::Object(thunk)),
                        )?;
                    }
                    return Ok(());
                }
                if matches!(error, Value::Uninitialized) {
                    self.fulfill_promise(promise, Value::Undefined);
                } else {
                    self.reject_promise(promise, error);
                }
                return Ok(());
            }
            let Some(Value::Object(pair)) = remaining
                .array_get(length - 1)
                .filter(|v| !matches!(v, Value::Hole))
            else {
                remaining.array_truncate(self.heap, length - 1);
                continue;
            };
            remaining.array_truncate(self.heap, length - 1);
            let value = pair.array_get(0).unwrap_or(Value::Undefined);
            let Some(Value::Object(method)) = pair.array_get(1) else {
                continue;
            };
            if !method.is_callable() {
                continue;
            }
            match self.call_value(Value::Object(method), value, Vec::new()) {
                Ok(result) => {
                    if !self.is_thenable(&result)? {
                        // Finished synchronously; the next disposer is the next iteration.
                        continue;
                    }
                    let awaited = match self.promise_resolve_value(result) {
                        Ok(awaited) => awaited,
                        Err(Signal::Throw(reason)) => {
                            self.reject_promise(promise, reason);
                            return Ok(());
                        }
                        Err(other) => return Err(other),
                    };
                    let Value::Object(awaited) = awaited else {
                        continue;
                    };
                    let ok = JsObject::function(
                        self.heap,
                        Some(self.realm.function_proto.clone()),
                        Callable::DisposeStep {
                            remaining: remaining.clone(),
                            promise: promise.clone(),
                            error: error.clone(),
                            rejected: false,
                            awaited: true,
                            needs_await,
                        },
                    );
                    let failed = JsObject::function(
                        self.heap,
                        Some(self.realm.function_proto.clone()),
                        Callable::DisposeStep {
                            remaining: remaining.clone(),
                            promise: promise.clone(),
                            error,
                            rejected: true,
                            awaited: true,
                            needs_await,
                        },
                    );
                    self.perform_then(
                        &awaited,
                        Some(Value::Object(ok)),
                        Some(Value::Object(failed)),
                    )?;
                    return Ok(());
                }
                Err(Signal::Throw(thrown)) => {
                    error = self.merge_dispose_error(thrown, error);
                }
                Err(other) => return Err(other),
            }
        }
    }

    /// Whether `value` would be followed by `ResolvePromise` rather than fulfilled as-is.
    /// `Await`'s `PromiseResolve(%Promise%, value)`, reading `then` exactly **once**.
    ///
    /// `Some(promise)` means the value is a thenable and the caller has to wait for that
    /// promise; `None` means it was not, and no round trip is needed at all. The one-read
    /// rule is the spec's: `PromiseResolve` builds a capability and calls its `resolve`
    /// with the value, and *that* is where `Get(resolution, "then")` happens — once.
    /// Asking [`Interp::is_thenable`] first and then resolving read it twice, which a
    /// `get then` counter sees (`…-return-then-getter-ticks`).
    fn await_once(&mut self, value: Value, intrinsic: bool) -> JsResult<Option<Value>> {
        if let Value::Object(object) = &value
            && self.promise_state(object).is_some()
        {
            // Already a promise: `PromiseResolve` answers it unchanged and `then` is never
            // read. The `constructor` check belongs to the intrinsic form only.
            return if intrinsic {
                self.promise_resolve_intrinsic(value).map(Some)
            } else {
                Ok(Some(value))
            };
        }
        let Value::Object(object) = &value else {
            return Ok(None);
        };
        let Some(then) = self.get_property(object, "then")? else {
            return Ok(None);
        };
        if !matches!(&then, Value::Object(function) if function.is_callable()) {
            return Ok(None);
        }
        let promise = self.new_promise();
        self.jobs.push_back(Job::Thenable {
            then,
            value,
            promise: promise.clone(),
        });
        Ok(Some(Value::Object(promise)))
    }

    fn is_thenable(&mut self, value: &Value) -> JsResult<bool> {
        let Value::Object(object) = value else {
            return Ok(false);
        };
        Ok(matches!(
            self.get_property(object, "then")?,
            Some(Value::Object(then)) if then.is_callable()
        ))
    }

    /// One step of an async generator, settling `promise` with an `{value, done}` result.
    fn step_async_generator(
        &mut self,
        generator: &Gc<JsObject>,
        promise: &Gc<JsObject>,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<()> {
        // §27.6.3.4 step 9 → `AsyncGeneratorAwaitReturn` step 6 evaluates
        // `PromiseResolve(%Promise%, value)` **before** the body is resumed. When that read
        // is abrupt — a `constructor` getter that throws — the generator is resumed with a
        // *throw* completion instead, so the body's own `try { yield } catch` sees it:
        // `return-suspendedYield-broken-promise-try-catch.js` asserts exactly that, and the
        // two sibling cases (`…suspendedStart…`, `…state-completed…`) get the same error
        // out of the same read, one as a rejection and one as a rethrow.
        //
        // Narrow on purpose: only a value that is *already a promise* is inspected, so
        // nothing changes for `return 1` and the extra read is a plain data-property
        // lookup on the intrinsic case.
        if kind == ResumeKind::Return
            && let Value::Object(object) = &value
            && self.promise_state(object).is_some()
            && let Err(Signal::Throw(reason)) = self.get_property(object, "constructor")
        {
            return self.step_async_generator(generator, promise, ResumeKind::Throw, reason);
        }
        let stepped = self.resume_generator_detailed(generator, kind, value);
        let (value, done, ready, reason) = match stepped {
            Ok(stepped) => stepped,
            Err(Signal::Throw(reason)) => {
                return self.settle_async_request(generator, promise, AsyncOutcome::Error(reason));
            }
            Err(other) => return Err(other),
        };
        // Only an `await` has to wait before the method can answer.
        if !done && reason == Some(SuspendKind::Await) {
            let awaited = match self.promise_resolve_value(value) {
                Ok(awaited) => awaited,
                Err(Signal::Throw(reason)) => {
                    return self.settle_async_request(
                        generator,
                        promise,
                        AsyncOutcome::Error(reason),
                    );
                }
                Err(other) => return Err(other),
            };
            let Value::Object(awaited) = awaited else {
                return Ok(());
            };
            let resumed = JsObject::function(
                self.heap,
                Some(self.realm.function_proto.clone()),
                Callable::GeneratorResume {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    kind: ResumeKind::Next,
                },
            );
            let raised = JsObject::function(
                self.heap,
                Some(self.realm.function_proto.clone()),
                Callable::GeneratorResume {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    kind: ResumeKind::Throw,
                },
            );
            self.perform_then(
                &awaited,
                Some(Value::Object(resumed)),
                Some(Value::Object(raised)),
            )?;
            return Ok(());
        }
        // `yield v` in an *async* generator awaits `v`, and so does the `return v` that
        // completes it — both arrive as the settled value rather than as the promise
        // object. A plain value skips the round trip, which is also what keeps `yield 1`
        // from costing an extra tick.
        // A resumed body has already awaited it: `yield v` and the `return v` that
        // completes an async generator both compile to `await v` *inside* the body, so the
        // value that comes back here is the settled one. Awaiting it again read the value's
        // `then` a second time, which is visible in the tick order:
        // `it.return({ get then() { log.push("get then") } })` must read `then` exactly once
        // (`async-generator/yield-return-then-getter-ticks`, and the `yield-star` twin).
        // `it.return(v)` on a suspended generator is `AsyncGeneratorAwaitReturn`: the value
        // is awaited by the *machine*, not by the body, because the body has no `return`
        // statement to run. A value that comes from a `yield` or from a source-level
        // `return` was already awaited by the `await` the compiler emits there, so awaiting
        // it again would read its `then` a second time
        // (`async-generator/{yield,yield-star}-return-then-getter-ticks`).
        let awaits_value = kind == ResumeKind::Return;
        if awaits_value {
            // A **completed** generator's value is `AsyncGeneratorAwaitReturn`'s, which
            // says `PromiseResolve(%Promise%, value)` — the `constructor`-reading one. A
            // value that merely gets `yield`ed is awaited by the body's own `Await`, where
            // no `PromiseResolve` appears, so that path keeps the shortcut.
            let plain = value.clone();
            let awaited = match self.await_once(value, done) {
                Ok(Some(awaited)) => awaited,
                Ok(None) => {
                    // Not a thenable: `Await` answers the value itself, and the result is
                    // immediate — `it.return('sent-value')` on a generator that is still
                    // suspended at start resolves with that very string
                    // (`AsyncGeneratorPrototype/return/return-suspendedStart`).
                    let result = if ready {
                        plain
                    } else {
                        self.iterator_result(plain, done)?
                    };
                    return self.settle_async_request(
                        generator,
                        promise,
                        AsyncOutcome::Value(result),
                    );
                }
                Err(Signal::Throw(reason)) => {
                    return self.settle_async_request(
                        generator,
                        promise,
                        AsyncOutcome::Error(reason),
                    );
                }
                Err(other) => return Err(other),
            };
            let Value::Object(awaited) = awaited else {
                return Ok(());
            };
            // A rejected yield throws *at the yield* inside the body, so the rejection
            // resumes the generator rather than the method's promise.
            let answer = JsObject::function(
                self.heap,
                Some(self.realm.function_proto.clone()),
                Callable::YieldResult {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    done,
                },
            );
            let raise = JsObject::function(
                self.heap,
                Some(self.realm.function_proto.clone()),
                Callable::GeneratorResume {
                    generator: generator.clone(),
                    promise: promise.clone(),
                    kind: ResumeKind::Throw,
                },
            );
            self.perform_then(
                &awaited,
                Some(Value::Object(answer)),
                Some(Value::Object(raise)),
            )?;
            return Ok(());
        }
        let result = if ready {
            // `yield*` handed back the inner iterator's own result object.
            value
        } else {
            self.iterator_result(value, done)?
        };
        self.settle_async_request(generator, promise, AsyncOutcome::Value(result))
    }

    /// The `{value, done}` object an iterator method answers with.
    pub fn iterator_result(&mut self, value: Value, done: bool) -> JsResult<Value> {
        let result = self.box_alloc(self.try_new_object(Some(self.realm.object_proto.clone())))?;
        result.define_data("value", value);
        result.define_data("done", Value::Bool(done));
        Ok(Value::Object(result))
    }

    /// Advance a generator, returning the `{value, done}` pair the protocol wants.
    fn step_generator(
        &mut self,
        state: &mut GeneratorState,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<(Value, bool, bool, Option<SuspendKind>)> {
        match state.phase {
            GeneratorPhase::Executing => {
                return Err(self.type_error("cannot invoke a running generator"));
            }
            GeneratorPhase::Completed => {
                // A finished generator answers every resumption without running.
                return Ok(match kind {
                    ResumeKind::Throw => return Err(Signal::Throw(value)),
                    ResumeKind::Return => (value, true, false, None),
                    ResumeKind::Next | ResumeKind::Start => (Value::Undefined, true, false, None),
                });
            }
            GeneratorPhase::SuspendedStart => {
                if kind != ResumeKind::Next && kind != ResumeKind::Start {
                    // The body never started, so there is nothing to unwind or return
                    // from: `return(v)` finishes, `throw(e)` rethrows at the caller.
                    state.frame = None;
                    state.phase = GeneratorPhase::Completed;
                    return Ok(match kind {
                        ResumeKind::Throw => return Err(Signal::Throw(value)),
                        _ => (value, true, false, None),
                    });
                }
            }
            GeneratorPhase::SuspendedYield => {}
        }

        // Resuming a generator can recurse through native builtins (`yield*`, the
        // synchronous prefix of an async call). Those frames already count against the
        // value-slot budget, but that budget is not native stack, and an embedding with a
        // small worker stack must get the same `InternalError` the reference gives rather
        // than an abort. The check is after the completed/start-exception cases so a
        // generator that does no work still answers without touching the native stack.
        if self.native_stack_base.abs_diff(host_stack_pointer()) > self.stack_limit {
            return Err(Signal::Throw(
                self.make_error("InternalError", "stack overflow"),
            ));
        }

        let Some(mut detached) = state.frame.take() else {
            return Ok((Value::Undefined, true, false, None));
        };
        // The resumption value and its magic number are appended below; the parked slot
        // vector may be exactly full, so make room before pushing.
        detached
            .slots
            .try_reserve(2)
            .map_err(|_| self.out_of_memory())?;
        // `next(v)` and `return(v)` re-enter the `yield` with the value *and* the magic
        // number that says which method resumed it; the emitted `if_false` branches on
        // the magic. `initial_yield` reads neither, and a `throw` does not resume at all.
        let mut raised = None;
        match kind {
            ResumeKind::Next | ResumeKind::Start => {
                if state.phase == GeneratorPhase::SuspendedYield {
                    detached.slots.push(value);
                    // An `await` resumes with its value alone; only a `yield` gets the
                    // magic number that says which of `next`/`return` resumed it.
                    if !state.parked_on_await {
                        detached.slots.push(Value::Int(RESUME_NEXT));
                    }
                }
            }
            ResumeKind::Return => {
                // A `return` on a not-yet-started generator is handled above, so this is
                // always a real resumption.
                detached.slots.push(value);
                detached.slots.push(Value::Int(RESUME_RETURN));
            }
            ResumeKind::Throw => {
                // At a `yield*` the exception is *data* for the delegation: the compiled
                // code resumes with the value and magic `2` and calls the inner iterator's
                // `throw`. Everywhere else it is raised at the suspension point, so the
                // body's own handler sees it.
                if state.phase == GeneratorPhase::SuspendedYield && state.parked_on_yield_star {
                    detached.slots.push(value);
                    detached.slots.push(Value::Int(RESUME_THROW));
                } else {
                    raised = Some(value);
                }
            }
        }
        state.phase = GeneratorPhase::Executing;

        let depth = self.frames.len();
        let attached = detached.attach(&mut self.values);
        let frame = self.prop_alloc(attached)?;
        self.frames
            .try_reserve(1)
            .map_err(|_| self.out_of_memory())?;
        self.frames.push(frame);
        // A `throw` unwinds from where the frame parked, exactly as if the exception had
        // happened at the `yield`.
        if let Some(mut exception) = raised
            && self.catch_here(&mut exception).is_none()
        {
            self.pop_frame();
            state.phase = GeneratorPhase::Completed;
            return Err(Signal::Throw(exception));
        }

        // Only the generator's *own* frame ends the generator. The body may call ordinary
        // functions, and those push frames of their own: a `Step::Return` from one of them
        // is a nested call finishing, not the generator completing. Miscounting that is
        // silent — the generator reports the callee's value as its own result and marks
        // itself done — so the depth comparison is load-bearing, not defensive.
        let own_frame = depth + 1;
        loop {
            match self.step() {
                Ok(Step::Continue) => {}
                Ok(Step::Suspend(reason)) if self.frames.len() == own_frame => {
                    let frame = self.frames.pop().expect("a frame is live");
                    // `yield` left the value on the stack; `initial_yield` left nothing.
                    let yielded = if reason == SuspendKind::Initial {
                        Value::Undefined
                    } else {
                        self.values.pop().unwrap_or(Value::Undefined)
                    };
                    state.frame = Some(DetachedFrame::detach(frame, &mut self.values));
                    state.parked_on_await = reason == SuspendKind::Await;
                    state.parked_on_yield_star =
                        matches!(reason, SuspendKind::YieldStar | SuspendKind::AsyncYieldStar);
                    state.phase = if reason == SuspendKind::Initial {
                        GeneratorPhase::SuspendedStart
                    } else {
                        GeneratorPhase::SuspendedYield
                    };
                    // `yield*` hands the inner iterator's own result object straight
                    // back, so the caller sees one `{value, done}` rather than a nested
                    // one — which is why the third field says "already a result".
                    return Ok((
                        yielded,
                        false,
                        reason == SuspendKind::YieldStar,
                        Some(reason),
                    ));
                }
                Ok(Step::Suspend(_)) => {
                    // A `yield` in a frame other than the generator's would mean a
                    // generator body entered as an ordinary call, which
                    // `call_or_push` prevents.
                    self.unwind_to(depth);
                    state.phase = GeneratorPhase::Completed;
                    return Err(Signal::Throw(self.make_error(
                        "InternalError",
                        "a generator body ran as an ordinary call",
                    )));
                }
                Ok(Step::Return(value)) => {
                    self.pop_frame();
                    if self.frames.len() > depth {
                        // A nested call finished: hand the value back to its caller and
                        // keep running the generator body.
                        debug_assert!(self.frames.last().is_some());
                        self.values.push(value);
                        continue;
                    }
                    state.phase = GeneratorPhase::Completed;
                    // The reference closes the generator's closure variables here; ours
                    // live in cells the frame owned, which the drop below releases.
                    return Ok((value, true, false, None));
                }
                Err(Signal::Throw(exception)) => {
                    // The frame that threw gets the first chance to catch, exactly as in
                    // the ordinary call loop; a frame above the generator's is popped and
                    // the exception carries on down.
                    let mut exception = exception;
                    loop {
                        if self.frames.len() <= depth {
                            // The generator's own frame is gone, so nothing here caught it.
                            state.phase = GeneratorPhase::Completed;
                            return Err(Signal::Throw(exception));
                        }
                        if self.catch_here(&mut exception).is_some() {
                            break;
                        }
                        self.pop_frame();
                    }
                }
                Err(Signal::OutOfMemory) => return Err(Signal::OutOfMemory),
            }
        }
    }

    /// Pop frames until `depth` are left, recycling any extra-argument buffers.
    fn unwind_to(&mut self, depth: usize) {
        while self.frames.len() > depth {
            self.pop_frame();
        }
    }
    fn call_or_push(
        &mut self,
        callee: Value,
        this: Value,
        args: Vec<Value>,
    ) -> JsResult<Option<Value>> {
        if let Value::Object(function) = &callee
            && let Some(bytes) = bytecode_of(function)
        {
            // Calling a generator function does not run anything: it captures the
            // arguments in a frame and hands back the generator object.
            if bytes.code.code.kind.is_generator() {
                return self.new_generator(callee, this, args).map(Some);
            }
            // An async function answers a promise and runs its body as a coroutine, so it
            // takes the same path as a plain call into it.
            if bytes.code.code.kind.is_async() {
                return self.new_async_function(callee, this, args).map(Some);
            }
            self.push_frame(bytes, this, FrameArgs::Owned(args), callee)?;
            return Ok(None);
        }
        self.call_value(callee, this, args).map(Some)
    }

    /// `call_or_push` for a call whose arguments are already at the top of the shared
    /// stack, with the callee and receiver removed. A bytecode callee adopts them in
    /// place; anything else (native, host, generator, bound) still needs an owned
    /// `Vec`, so only that fallback pays for one.
    fn call_or_push_stack(
        &mut self,
        callee: Value,
        this: Value,
        argc: usize,
        discard_below: u8,
    ) -> JsResult<Option<Value>> {
        if let Value::Object(function) = &callee
            && let Some(bytes) = bytecode_of(function)
            && !bytes.code.code.kind.is_generator()
            && !bytes.code.code.kind.is_async()
        {
            self.push_frame(
                bytes,
                this,
                FrameArgs::Stack {
                    count: argc,
                    discard_below,
                },
                callee,
            )?;
            return Ok(None);
        }
        let args = self.pop_n(argc)?;
        if discard_below != 0 {
            let keep = self.values.len() - discard_below as usize;
            self.values.truncate(keep);
        }
        self.call_or_push(callee, this, args)
    }

    /// `new callee(args)`.
    ///
    /// A constructor differs from a plain call in three ways: it gets a fresh object
    /// as `this` whose prototype is the constructor's `prototype` property, its
    /// return value is *replaced* by that object unless it returns an object itself,
    /// and a native constructor is expected to initialise the object it is given
    /// rather than build one.
    pub fn construct(
        &mut self,
        callee: Value,
        new_target: Value,
        args: Vec<Value>,
    ) -> JsResult<Value> {
        // `new` on a bound function constructs its *target*, prepending the arguments
        // the bind fixed and ignoring the bound `this` — a bound function is a
        // constructor only when its target is one, and `new` always makes a fresh
        // object of the target's prototype rather than reusing the bound receiver.
        // Without this unwrapping, `constructor1.bind(null, 1)` called under `new`
        // ran the body with `this === null` and threw on `this.x = a`.
        let mut callee = callee;
        let mut new_target = new_target;
        let mut args = args;
        loop {
            let Some(object) = callee.as_object().cloned() else {
                return Err(Signal::Throw(
                    self.make_error("TypeError", "not a constructor"),
                ));
            };
            // A proxy of a function constructs through its `construct` trap, and the
            // trap's answer is the result directly — no fresh object is made here.
            if object.proxy_state().is_some() {
                return match self.proxy_construct(&object, args, &new_target)? {
                    Some(result) => Ok(result),
                    None => Err(Signal::Throw(
                        self.make_error("TypeError", "proxy target is not a constructor"),
                    )),
                };
            }
            // A generator function has no `[[Construct]]`, and the reference names it in
            // the message: `new (function* G(){})()` reports "G is not a constructor".
            if object.with(|data| match &data.kind {
                ObjectKind::Function(Callable::Bytecode(bytes)) => {
                    bytes.code.code.kind.is_generator()
                }
                _ => false,
            }) {
                let name = object
                    .own_property("name")
                    .and_then(|property| property.value)
                    .map(|value| value.to_js_string())
                    .unwrap_or_default();
                return Err(Signal::Throw(
                    self.make_error("TypeError", &format!("{name} is not a constructor")),
                ));
            }
            let bound = object.with(|data| match &data.kind {
                ObjectKind::Function(Callable::Bound {
                    target,
                    args: leading,
                    ..
                }) => Some((target.clone(), leading.clone())),
                _ => None,
            });
            let Some((target, leading)) = bound else {
                // Not a bound function, so this object is the callee. §7.2.4
                // `IsConstructor` decides whether `new` may proceed, and the two ad-hoc
                // refusals above cover only the built-ins the reference also refuses by
                // name. Everything else — a method, an arrow, an async function — has no
                // `[[Construct]]` either, and answering "yes" here made
                // `new (Array.prototype.map)` build an object instead of throwing.
                if !object.is_constructor() {
                    let name = object
                        .own_property("name")
                        .and_then(|property| property.value)
                        .map(|value| value.to_js_string())
                        .unwrap_or_default();
                    return Err(Signal::Throw(
                        self.make_error("TypeError", &format!("{name} is not a constructor")),
                    ));
                }
                break;
            };
            let mut all = leading;
            all.extend(args);
            args = all;
            // A bound function that is its own `new.target` stands in for its target:
            // `new (C.bind(null))()` makes a `C` instance, so the object has to come
            // from `C.prototype`, not from the bound wrapper (which has no `prototype`).
            let same_wrapper = match (new_target.as_object(), callee.as_object()) {
                (Some(new_target), Some(bound)) => new_target.ptr_eq(bound),
                _ => false,
            };
            if same_wrapper {
                new_target = target.clone();
            }
            callee = target;
        }
        let Value::Object(function) = &callee else {
            unreachable!("the loop above only breaks on an object");
        };
        // The fresh object's prototype comes from `new.target`, not from the callee: a
        // derived constructor reaches here through `super()`, and the instance must be a
        // `new.target` instance, so `class D extends C { constructor(){ super() } }` makes
        // an object inheriting `D.prototype` rather than `C.prototype`.
        let prototype_source = match new_target.as_object() {
            Some(target) => target.clone(),
            None => function.clone(),
        };
        // A native constructor builds its own instance, through `new_ctor_instance`, once it
        // has validated its arguments. Pre-building one here would read
        // `new.target.prototype` too early: `Reflect.construct(Promise, [], badTarget)` has
        // to throw `TypeError` for a non-callable executor *before* a throwing `prototype`
        // getter runs, and `new DataView(detached, …)` likewise for the detached check.
        let is_native = function.native_creates_own_instance();
        let this = if is_native {
            Value::Undefined
        } else {
            let prototype = self.get_property(&prototype_source, "prototype")?;
            let prototype = match prototype {
                Some(Value::Object(proto)) => Some(proto),
                // `GetPrototypeFromConstructor`: when the requested `prototype` is not an
                // object, the answer is the realm's *intrinsic* prototype for this
                // constructor, not `%Object.prototype%`.
                _ => {
                    // `GetPrototypeFromConstructor` step 4 is `GetFunctionRealm(constructor)`,
                    // and that is a `TypeError` for a revoked proxy. Without it, `new
                    // revokedProxy()` quietly produced an `%Object.prototype%` instance —
                    // `base-ctor-revoked-proxy` revokes the proxy from inside its own `get`
                    // trap, so it is already revoked when this fallback runs.
                    self.get_function_realm(&prototype_source)?;
                    let fallback = self.get_property(function, "prototype")?;
                    match fallback {
                        Some(Value::Object(proto)) => Some(proto),
                        _ => Some(self.realm.object_proto.clone()),
                    }
                }
            };
            Value::Object(self.box_alloc(self.try_new_object(prototype))?)
        };
        // `new.target` inside the body is the constructor that was written, so a bound
        // function's target sees itself rather than the bound wrapper.
        //
        // The save/restore is not cosmetic: a constructor that *throws* leaves through the
        // `?`, so assigning `None` after the call would be skipped and the failed
        // `new.target` would stay visible to every later native call. The symptom was a
        // native constructor refusing a plain call — `var s = Symbol(); new
        // FinalizationRegistry(1)` (which throws) followed by `Symbol()` reported
        // "FinalizationRegistry is not a constructor".
        let outer_new_target = self.pending_new_target.replace(new_target);
        let callee = callee.clone();
        let result = self.call_value(callee, this.clone(), args);
        self.pending_new_target = outer_new_target;
        let result = result?;
        // A constructor that returns an object overrides `this`; any other return value
        // (including `undefined`) is ignored — **except** in a derived constructor, where
        // §15.7.1 step 12 makes a non-object return a `TypeError`
        // (`Function/internals/Construct/derived-return-val`).
        let derived = function.with(|data| match &data.kind {
            ObjectKind::Function(Callable::Bytecode(bytes)) => {
                bytes.code.code.is_derived_constructor
            }
            _ => false,
        });
        Ok(match result {
            Value::Object(_) => result,
            // A bare `return;` answers `undefined`, which is **legal** even in a derived
            // constructor — §9.2.2 step 12 only refuses a *non-undefined* primitive.
            Value::Undefined => this,
            _ if derived => {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    "derived constructor may only return an object or undefined",
                )));
            }
            _ => this,
        })
    }

    /// `new.target` for the call currently being made.
    ///
    /// A native constructor normally gets it as an argument ([`Interp::construct`] passes
    /// it as `this`), but a *host* constructor that builds its own instance is handed
    /// `undefined` for `this` — which is the shape the C API's `JS_CFUNC_constructor` has.
    /// Its `new_target` is the one thing such a closure cannot otherwise see, so it reads
    /// it here.
    ///
    /// Answers `undefined` outside a `new` call, matching the `this_val` a C function
    /// receives for a plain call.
    pub fn current_new_target(&self) -> Value {
        self.active_new_target.clone()
    }

    /// `new AggregateError(errors, message)`, for `Promise.any`'s rejection.
    ///
    /// Not `make_error`: the rejection carries an `errors` **array**, and `errors` is the
    /// only thing a caller looks at — `Promise/any/*` destructures it in nearly every test.
    pub fn aggregate_error(&mut self, errors: Vec<Value>, message: &str) -> Value {
        let constructor = self.realm.errors.get("AggregateError").cloned();
        let Some(constructor) = constructor else {
            return self.make_error("AggregateError", message);
        };
        let list = self.new_array(errors);
        match self.construct(
            Value::Object(constructor.clone()),
            Value::Object(constructor),
            vec![Value::Object(list), self.string(message)],
        ) {
            Ok(value) => value,
            // A user could have replaced `AggregateError` with something that throws; the
            // engine still owes the caller a rejection, so it falls back rather than
            // turning `Promise.any`'s rejection into a throw.
            Err(_) => self.make_error("AggregateError", message),
        }
    }

    /// A `TypeError`/`ReferenceError`/`RangeError` object, as the value to throw.
    ///
    /// The error classes themselves arrive with the builtins milestone; what
    /// matters here is that the thrown value stringifies the way a script printing
    /// the caught value expects.
    ///
    /// `name` and `message` become own properties, which is what makes `e.name` cheap and
    /// `Error.prototype.name` merely the fallback — the same shape `make_error`'s callers
    /// rely on when they print a caught value.
    pub fn make_error(&self, name: &str, message: &str) -> Value {
        let proto = self
            .realm
            .errors
            .get(name)
            .map(|constructor| self.prototype_of(constructor))
            .unwrap_or_else(|| self.realm.error_proto.clone());
        let error = self.new_object(Some(proto));
        // `name` and `message` are own properties of the instance, which is what
        // makes `e.name` cheap and `Error.prototype.name` the fallback for a plain
        // `Error`.
        error.define(
            "name",
            Property::with_attributes(self.string(name), true, false),
        );
        error.define(
            "message",
            Property::with_attributes(self.string(message), true, false),
        );
        // The internal class, which is what tells a printer this is an error rather than a
        // plain object with `name` and `message` properties. The constructor path sets it
        // (`builtins/error.rs`); without it here an engine-thrown `TypeError` printed as
        // `{ stack: … }` while `new TypeError(...)` printed as `TypeError: …`. It is
        // literally `"Error"` in both places — the *name* is read from `name`, which is why
        // a `RangeError` still prints as `RangeError`.
        self.internal_set(&error, "_class", self.string("Error"));
        // `[[ErrorData]]` as well, and for a while this was missing: an engine-thrown error
        // answered `false` from `Error.isError` while a constructed one answered `true`,
        // because only the constructor set the slot. The reference answers `true` for both
        // (`try { null.x } catch (e) { Error.isError(e) }`), and once `stack` became an
        // accessor gated on this slot the omission stopped being cosmetic: `print_error`
        // tests `typeof stack === "string"` to decide on a trailing newline, so every
        // engine-thrown error lost its blank line.
        self.internal_set(&error, "_error_data", Value::Bool(true));
        // The trace is captured where the error is *made*, which is where the reference
        // captures it too: `JS_ThrowTypeError` and friends call `build_backtrace` on the
        // way out, so a caught engine error already has its stack even if the handler
        // never rethrows it.
        self.add_stack(&error);
        Value::Object(error)
    }

    /// Give an error object its `stack` property, from the current frame stack.
    ///
    /// Only objects get one — `throw 42` has no stack anywhere — and an object that
    /// already has a `stack` keeps it, so an error caught and rethrown, or one whose
    /// `stack` a script set, is not rewritten.
    pub fn add_stack(&self, object: &Gc<JsObject>) {
        self.add_stack_skipping(object, 0);
    }

    /// [`Interp::add_stack`], omitting the `skip` innermost frames.
    ///
    /// An `Error` constructor passes 1: the reference builds those traces with
    /// `JS_BACKTRACE_FLAG_SKIP_FIRST_LEVEL`, so `new Error()` does not report the
    /// constructor itself, while a `RangeError` raised inside `toISOString` does
    /// report `at toISOString (native)`.
    pub fn add_stack_skipping(&self, object: &Gc<JsObject>, skip: usize) {
        if object.has_own("stack") {
            return;
        }
        // The trace is *captured* here but not installed as a property: `stack` is an
        // accessor on `Error.prototype`, and a fresh error has no own `stack` at all
        // (`docs/test262-status.md` §4.45). The frames are only available now, so the text
        // is kept in a hidden slot and the getter materialises it on first read.
        //
        // The slot name is an internal `_`-prefixed key, so `[[OwnPropertyKeys]]` never
        // shows it — this is the same discipline `_error_data` and `_class` follow.
        let trace = self.stack_trace_skipping(skip);
        let text = self.string(trace);
        self.internal_set(object, "_stack_trace", text);
    }

    /// The function object currently being called, if any.
    ///
    /// A native function is a bare `fn` pointer, so it cannot capture which class
    /// it belongs to; it reads that from the callee instead. This is also what a
    /// stack trace would use.
    pub fn current_callee(&self) -> Option<Gc<JsObject>> {
        // A native has no frame of its own — it is recorded in `current_native` — so asking
        // `frames` answered with the *bytecode caller's* callee. `Error`'s constructor reads
        // the class off this, and every plain call therefore built an `Error`:
        // `EvalError(1)` had the name `"Error"` (`try/S12.14_A19_T1`).
        //
        // Only while the native is the innermost thing running. It stays recorded while the
        // native drives *through* user code — `Iterator.prototype.take` calls the `next` a
        // script wrote — and answering with it there gave that user code the native's callee:
        // `super()` looked up the native's prototype instead of its own constructor's.
        // `native_frames` records `frames.len()` from before the native ran, so an equal
        // length means nothing has been pushed since.
        if let Some(native) = &self.current_native
            && self
                .native_frames
                .last()
                .is_some_and(|(_, depth)| *depth == self.frames.len())
        {
            return Some(native.clone());
        }
        match &self.frames.last()?.callee {
            Value::Object(object) => Some(object.clone()),
            _ => None,
        }
    }

    /// The `prototype` property of a constructor, falling back to
    /// `Object.prototype` for anything that is not shaped like one.
    pub fn prototype_of(&self, constructor: &Gc<JsObject>) -> Gc<JsObject> {
        constructor
            .own_property("prototype")
            .and_then(|property| property.value)
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_else(|| self.realm.object_proto.clone())
    }

    /// Throw a `TypeError` carrying `message`.
    pub fn type_error(&self, message: impl AsRef<str>) -> Signal {
        Signal::Throw(self.make_error("TypeError", message.as_ref()))
    }

    /// Throw a `RangeError` carrying `message`.
    pub fn range_error(&self, message: impl AsRef<str>) -> Signal {
        Signal::Throw(self.make_error("RangeError", message.as_ref()))
    }

    /// A `ReferenceError`, as the value to throw.
    ///
    /// `throw` uses it for "called on a disposed stack": `DisposableStack.prototype.defer`
    /// and its siblings report a `ReferenceError` there, which is what
    /// `adopt|defer|move/throws-if-disposed` assert.
    pub fn reference_error(&self, message: impl AsRef<str>) -> Signal {
        Signal::Throw(self.make_error("ReferenceError", message.as_ref()))
    }

    /// The `ReferenceError` a read of an uninitialised binding raises.
    /// The name of the binding `slot` refers to, for an error message.
    fn binding_name(&self, slot: usize, kind: VarSlot) -> String {
        match kind {
            VarSlot::Loc => self
                .frame()
                .bytecode
                .code
                .code
                .vars
                .get(slot)
                .map(|v| v.name.clone()),
            VarSlot::Closure => self
                .frame()
                .bytecode
                .code
                .code
                .closure_vars
                .get(slot)
                .map(|c| c.name.clone()),
        }
        .unwrap_or_default()
    }

    /// Whether `slot` names a `const` binding, which rejects every store after its
    /// initialiser.
    fn is_read_only(&self, slot: usize, kind: VarSlot) -> bool {
        match kind {
            VarSlot::Loc => self
                .frame()
                .bytecode
                .code
                .code
                .vars
                .get(slot)
                .is_some_and(|v| v.is_const),
            VarSlot::Closure => self
                .frame()
                .bytecode
                .code
                .code
                .closure_vars
                .get(slot)
                .is_some_and(|c| c.is_const),
        }
    }

    /// The `TypeError` a store to a `const` binding raises.
    ///
    /// `const` is enforced here rather than at compile time because the binding can be
    /// assigned from a place the compiler cannot classify — `c = 2` inside a closure
    /// is just a `put_var_ref_check`. `PutLocCheck`/`PutVarRefCheck` therefore check
    /// both halves of what "checked store" means: the dead zone is over, and the
    /// binding is writable.
    fn read_only(&self, slot: usize, kind: VarSlot) -> Signal {
        let name = self.binding_name(slot, kind);
        Signal::Throw(self.make_error("TypeError", &format!("'{name}' is read-only")))
    }

    fn dead_zone(&self, slot: usize, kind: VarSlot) -> Signal {
        let name = match kind {
            VarSlot::Loc => self
                .frame()
                .bytecode
                .code
                .code
                .vars
                .get(slot)
                .map(|v| v.name.clone()),
            VarSlot::Closure => self
                .frame()
                .bytecode
                .code
                .code
                .closure_vars
                .get(slot)
                .map(|c| c.name.clone()),
        }
        .unwrap_or_default();
        // The reference has a wording of its own for `this`, because the dead zone it sits
        // in is the derived constructor's rather than a `let`'s: `constructor(){ return; }`
        // reports `this is not initialized`.
        let message = if name == "this" {
            "this is not initialized".to_string()
        } else {
            format!("cannot access '{name}' before initialization")
        };
        Signal::Throw(self.make_error("ReferenceError", &message))
    }

    /// The reference a `make_*_ref` opcode builds, from the object it produced.
    fn reference_target(&mut self, offset: usize) -> JsResult<RefTarget> {
        match self.peek(offset) {
            Value::Object(object) => object.reference().ok_or_else(|| {
                self.type_error("a reference operation on something that is not a reference")
            }),
            _ => Err(self.type_error("a reference operation on a non-object")),
        }
    }

    /// `ResolveBinding(name)` for a name the compiler could only resolve statically as "a
    /// global".
    ///
    /// Three answers, in the order §9.1.1.4 asks them:
    ///
    /// * a local a direct `eval` declared in this frame — the innermost variable
    ///   environment, so it wins;
    /// * an existing global binding or an existing property of the global object;
    /// * nothing, which is an **unresolvable** reference (base `undefined`) rather than a
    ///   failure: reading it throws and a sloppy write creates the global.
    fn global_reference(&mut self, name: &crate::value::Wtf8) -> JsResult<RefTarget> {
        let text = name.to_string_lossy();
        if let Some(cell) = self.lookup_eval_local(&text) {
            return Ok(RefTarget::Cell {
                cell,
                read_only: false,
            });
        }
        // A direct `eval`'s name may be a binding of the frame that called it: inside
        // `function f(){ var a = 2; eval("a = 3") }` the eval'd `a` is `f`'s local, and the
        // reference has to point at *its cell* so the store lands there. Resolving it as a
        // global made a strict caller's store a `ReferenceError`
        // (`'a' is not defined` in the upstream `test_builtin.js`). Every binding of a
        // function containing a direct `eval` is captured, so a cell always exists.
        if let Some((cell, read_only)) = self.eval_binding_cell(&text) {
            return Ok(RefTarget::Cell { cell, read_only });
        }
        // The eval's *own* `var`s (a strict eval gets a variable environment of its own),
        // and those of any enclosing strict eval. They are cell-backed, so the reference is
        // an ordinary cell reference — which is also what `get_global` and `put_global`
        // resolve the name to.
        for scope in self.eval_scope.iter().rev() {
            if let Some(cell) = scope.get_own(&text) {
                return Ok(RefTarget::Cell {
                    cell,
                    read_only: false,
                });
            }
        }
        // A closure created by an `eval` resolves its free names against the cells that
        // eval saw — `get_global` and `put_global` both consult this table before the
        // global object, and a reference has to agree with them or the read and the store
        // would land in different places. Without it a `make_var_ref` (emitted whenever a
        // direct `eval` in the same function could shadow the name) fell all the way
        // through to the global object and *created* a global:
        //
        // ```js
        // function t(){ var x = 4; return eval("function act(){ eval(''); x = 9 } act") }
        // t()()   // `x` stayed 4, and `x = 9` landed on `globalThis`
        // ```
        if let Some(cell) = self
            .frame()
            .bytecode
            .env
            .eval_scope
            .as_ref()
            .and_then(|scope| scope.get(text.as_ref()))
        {
            return Ok(RefTarget::Cell {
                cell,
                read_only: false,
            });
        }
        // A **lexical global** — a script-level `let`/`const`/`class` — is a binding in a
        // side table, not a property of the global object, so the object lookup below would
        // call it unresolvable: `"use strict"; let s = 0; for (… of …) { s += x }` answered
        // `ReferenceError: 's' is not defined`
        // (`statements/for-of/head-let-fresh-binding-per-iteration`, strict half).
        if let Some(cell) = self.realm.globals.get(text.as_ref()).cloned() {
            let read_only = self.realm.lexical_consts.contains(text.as_ref());
            return Ok(RefTarget::Cell { cell, read_only });
        }
        let key = PropertyKey::String(name.clone());
        let global = self.realm.global.clone();
        let has = self.has_own_or_inherited(&global, &key)?;
        Ok(RefTarget::Property {
            base: if has {
                Value::Object(global)
            } else {
                Value::Undefined
            },
            name: key,
        })
    }

    fn throw_reference(&self, name: &str) -> Signal {
        // `this` is never an ordinary unresolvable name: the only way a lookup of it can
        // fail is the derived constructor's dead zone, and the reference reports that in
        // its own words rather than as `'this' is not defined`.
        if name == "this" {
            return Signal::Throw(self.make_error("ReferenceError", "this is not initialized"));
        }
        Signal::Throw(self.make_error("ReferenceError", &format!("'{name}' is not defined")))
    }

    // -- the instruction loop -----------------------------------------------

    // One call site, one exit: this is the dispatch fetch, and `execute` is the loop
    // that wants it inlined. Left as a call it costs a call/ret per *instruction* —
    // measured at 16% of a tight arithmetic loop's total time.
    #[inline(always)]
    fn step(&mut self) -> JsResult<Step> {
        // The instruction is already decoded (see [`crate::insn`]), so this is an index
        // and a `Copy` read rather than a table lookup plus a width switch. Only the
        // borrow lives across the boundary; nothing is cloned.
        // **One** borrow of the frame: fetch the record, then advance in the same scope.
        // The obvious version borrowed it three times (`last` to read, `last_mut` to
        // write, and once more inside the handler), and each is a bounds check plus an
        // `Option` unwrap — on the one path every instruction takes.
        let Some((insn, next)) = ({
            let frame = self
                .frames
                .last_mut()
                .expect("step() is only called with a live frame");
            // Past the last instruction is a normal return: the compiler ends a function
            // with `return`, and a jump to the end of a block lands here.
            let insn = frame.insns().get(frame.pc).copied();
            match insn {
                None => None,
                Some(insn) => {
                    // A fused record stands for the next few instructions, so the next
                    // `pc` is its width ahead — the instructions it replaces are never
                    // dispatched. `at` is the byte offset a stack trace reports; it stays
                    // an offset because the line table is keyed by bytes.
                    frame.at = insn.offset as usize;
                    frame.pc += insn.width();
                    Some((insn, frame.pc))
                }
            }
        }) else {
            return Ok(Step::Return(Value::Undefined));
        };
        self.check_memory()?;
        self.check_interrupt()?;
        if insn.fused == crate::insn::Fused::None {
            self.execute_instruction(insn.op, insn.a, insn.b, next)
        } else {
            self.execute_fused(insn)
        }
    }

    /// Run a fused instruction: several bytecode instructions in one dispatch.
    ///
    /// Each arm is exactly the sequence it replaces. The integer case is the fast one —
    /// it cannot throw and cannot allocate — and anything else falls back to the real
    /// instructions, in their real order, so an exception leaves the operand stack
    /// exactly as it would have been.
    #[inline]
    fn execute_fused(&mut self, insn: crate::insn::Insn) -> JsResult<Step> {
        use crate::insn::Fused;
        let slot = insn.a as usize;
        match insn.fused {
            // `x = k`: `push k; put_loc x`.
            Fused::StoreImm => self.put_loc(slot, Value::Int(insn.b as i32)),
            // `x += k`: `get_loc x; push k; add; put_loc x`.
            Fused::AddImmLoc => {
                let delta = insn.b as i32;
                match self.get_loc(slot) {
                    Value::Int(left) => {
                        // Inline rather than `add_numbers(Value::Int(..), Value::Int(..))`:
                        // that built two `Value`s, called a function, and matched on them
                        // again to reach this same `checked_add`. It is the innermost
                        // operation of every accumulator in every program.
                        let answer = match left.checked_add(delta) {
                            Some(sum) => Value::Int(sum),
                            None => Value::Float(left as f64 + delta as f64),
                        };
                        self.put_loc(slot, answer);
                    }
                    other => {
                        self.push(other);
                        self.push(Value::Int(delta));
                        self.binary_add()?;
                        let value = self.pop();
                        self.put_loc(slot, value);
                    }
                }
            }
            // `x += "literal"` and `x += y`: the two shapes that can append in place.
            Fused::AddAtomLoc => {
                let text = self.atom_wtf8(insn.b as usize);
                let right = self.box_alloc(self.try_string_wtf8(text))?;
                self.add_into_loc(slot, right)?;
            }
            Fused::AddLocLoc => {
                let source = (insn.a & 0xFFFF) as usize;
                let target = (insn.a >> 16) as usize;
                let right = self.get_loc(source);
                self.add_into_loc(target, right)?;
            }
            Fused::AddArgLoc => {
                let source = (insn.a & 0xFFFF) as usize;
                let target = (insn.a >> 16) as usize;
                let right = self.get_arg(source);
                self.add_into_loc(target, right)?;
            }
            // `x++` with the old value dropped: `get_loc x; post_inc; put_loc x; drop`.
            Fused::PostIncLoc => match self.get_loc(slot) {
                Value::Int(left) => {
                    let answer = match left.checked_add(1) {
                        Some(sum) => Value::Int(sum),
                        None => Value::Float(left as f64 + 1.0),
                    };
                    self.put_loc(slot, answer);
                }
                other => {
                    self.push(other);
                    let raw = self.pop();
                    let (old, updated) = self.advance_numeric(raw, true)?;
                    self.push(old);
                    self.push(updated);
                    let value = self.pop();
                    self.put_loc(slot, value);
                    self.pop();
                }
            },
            // `if (!(x < arg)) goto target`: a loop header.
            //
            // The comparison is computed rather than replayed on the operand stack. That
            // is safe even when an operand is an object and `ToNumber` runs a `valueOf`
            // that throws: the effects happen in the same order, and a handler truncates
            // the stack down to its marker, so the intermediate values are unobservable.
            Fused::LtLocArgJump => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let left = self.get_loc(loc);
                let right = self.get_arg(arg);
                let taken = match (&left, &right) {
                    (Value::Int(left), Value::Int(right)) => !(left < right),
                    _ => !self.relational(Opcode::Lt, left, right)?.to_boolean(),
                };
                if taken {
                    self.frame_mut().pc = insn.b as usize;
                }
            }
            // `i < k` in a loop header, where `k` is an integer literal.
            Fused::LtLocImmJump => {
                let left = self.get_loc(insn.a as usize);
                let right = Value::Int(insn.imm as i32);
                let taken = match &left {
                    Value::Int(left) => !(*left < insn.imm as i32),
                    _ => !self.relational(Opcode::Lt, left, right)?.to_boolean(),
                };
                if taken {
                    self.frame_mut().pc = insn.b as usize;
                }
            }
            // The same header for a recursive function's argument base case.
            Fused::LtArgImmJump => {
                let left = self.get_arg(insn.a as usize);
                let right = Value::Int(insn.imm as i32);
                let taken = match &left {
                    Value::Int(left) => !(*left < insn.imm as i32),
                    _ => !self.relational(Opcode::Lt, left, right)?.to_boolean(),
                };
                if taken {
                    self.frame_mut().pc = insn.b as usize;
                }
            }
            Fused::None => unreachable!("only called for a fused record"),
        }
        Ok(Step::Continue)
    }

    /// Run records that cannot call script, cannot throw and cannot change frames.
    ///
    /// Returns `Some(value)` when the function ran off the end of its instructions (a
    /// normal return), and `None` when it stopped in front of an instruction the slow path
    /// has to handle — `pc` is written back either way, so `step` resumes at the right
    /// place.
    ///
    /// **The invariant is the whole point.** Every arm here is restricted to work that
    /// cannot run a getter, a `valueOf`, a `Symbol.toPrimitive`, or anything else in
    /// script: no property access, no `ToPrimitive`, no `ToString`, no call, no allocation
    /// that the memory limit has to see. An opcode whose operands turn out to need any of
    /// that **stops the loop** instead of trying, so the slow path gets the instruction
    /// untouched and with its operands still on the stack. That is why the fallback is a
    /// `break` and not a duplicated slow arm: a second implementation of the same
    /// semantics is how a wrong answer gets in with no test noticing.
    ///
    /// Each arm below is the *same* helper the slow arm calls (`get_loc`, `put_loc`,
    /// `push`, `pop`, `binary_add`), so only the dispatch bookkeeping is new.
    fn run_fast(&mut self) -> JsResult<Option<Value>> {
        use crate::insn::Fused;
        // The outer loop exists only so a `Call` can come back through here: once a
        // bytecode callee's frame is on top, `insns` — which borrows the *caller's*
        // `CompiledCode` — describes the wrong function, and `pc` belongs to that wrong
        // frame. Re-entering re-reads both from whichever frame is now on top. Every
        // other exit from the inner loop returns, so this costs one loop per call.
        'outer: loop {
            // One reference-count bump per *slow* instruction (a call, an allocation, a
            // property access), never one per instruction — that distinction is worth
            // two orders of magnitude and was measured as such.
            let (code, mut pc) = {
                let frame = self.frame();
                (frame.bytecode.code.clone(), frame.pc)
            };
            let insns = &code.insns;
            loop {
                let Some(insn) = insns.get(pc).copied() else {
                    self.frame_mut().pc = pc;
                    return Ok(Some(Value::Undefined));
                };
                match insn.fused {
                    // `x = k`
                    Fused::StoreImm => self.put_loc(insn.a as usize, Value::Int(insn.b as i32)),
                    // `x += k` on an integer. Anything else — a string, a float, a BigInt, an
                    // object — stops the loop so `binary_add` can decide.
                    Fused::AddImmLoc => {
                        let slot = insn.a as usize;
                        let delta = insn.b as i32;
                        // Read-modify-write in place, the same shape as `PostIncLoc`: `get_loc`
                        // plus `put_loc` was two borrows of the frame, two `loc_cell` lookups,
                        // one clone and one **out-of-line call** — 26.6% of this loop's
                        // instructions in a `perf` sample — to add a constant to one slot.
                        //
                        // The record only exists when the slot is a plain one (see
                        // `Frame::plain_loc_mut`), so there is no capture lookup here.
                        let frame = self.frames.last().expect("a frame is live");
                        let Some(target) = frame.plain_loc_mut(&mut self.values, slot) else {
                            return Ok(self.stop(pc));
                        };
                        let Value::Int(left) = *target else {
                            return Ok(self.stop(pc));
                        };
                        *target = match left.checked_add(delta) {
                            Some(sum) => Value::Int(sum),
                            None => Value::Float(left as f64 + delta as f64),
                        };
                    }
                    // `x += "literal"` / `x += y`: the operand is a string, so the append
                    // either allocates one or grows one. Both are the slow path's business;
                    // the fusion's job is only to make the *slot* the sole owner, which is what
                    // `execute_fused` needs and what `get_loc` alone destroys.
                    Fused::AddAtomLoc | Fused::AddLocLoc | Fused::AddArgLoc => {
                        return Ok(self.stop(pc));
                    }
                    // `x++` on an integer, old value dropped.
                    Fused::PostIncLoc => {
                        // One borrow, one `loc_cell` lookup, and no `Value::clone`: the old
                        // value is read in place and overwritten in place, so the reference
                        // count it held is released by the same assignment that stores the
                        // new one. `get_loc` plus `put_loc` did two borrows, two table
                        // lookups and a clone, and this arm is the whole body of a counting
                        // loop's increment — 32% of an empty `for (j = 0; j < n; j++)`.
                        let slot = insn.a as usize;
                        let frame = self.frames.last().expect("a frame is live");
                        let Some(target) = frame.plain_loc_mut(&mut self.values, slot) else {
                            return Ok(self.stop(pc));
                        };
                        let Value::Int(left) = *target else {
                            return Ok(self.stop(pc));
                        };
                        *target = match left.checked_add(1) {
                            Some(sum) => Value::Int(sum),
                            None => Value::Float(left as f64 + 1.0),
                        };
                    }
                    // A loop header, `if (!(x < arg)) goto target`, with both sides already
                    // integers — which is every `for (i = 0; i < n; i++)` whose counter and
                    // bound stayed small integers.
                    Fused::LtLocArgJump => {
                        let loc = (insn.a >> 16) as usize;
                        let arg = (insn.a & 0xFFFF) as usize;
                        // One borrow for both slots: this arm *is* the whole loop of a
                        // `for (i = 0; i < n; i++)` with an argument bound, so a second
                        // `frames.last()` here is paid on every iteration. Measured 7.5% on
                        // `dispatch:empty-loop`.
                        //
                        // Both slots are read **by reference** when neither is captured: the
                        // arm only compares them, so the two clones (`Value::clone` is a jump
                        // table on the tag) and their two drops were pure cost. A captured
                        // slot lives behind a `RefCell` and keeps the cloning read.
                        //
                        // Heavily measured: the bound is very often a `Float` even when the
                        // counter is an `Int` — anything that came from `+scriptArgs[2]`,
                        // `JSON.parse` or a division is one — so requiring both sides to be
                        // `Int` sent every iteration of those loops down the slow path. The
                        // comparison below is the same one `relational` makes for two numbers.
                        let ordered = {
                            let frame = self.frame();
                            match (
                                frame.plain_loc(&self.values, loc),
                                frame.plain_arg(&self.values, arg),
                            ) {
                                (Some(left), Some(right)) => Frame::numbers_lt(left, right),
                                _ => None,
                            }
                        };
                        // `if_false` branches on the comparison being false, which is **not**
                        // `a >= b`: a `NaN` bound makes `<` false, so the loop exits, while
                        // `>=` is also false and would keep it running forever. Clippy wants the
                        // negation folded; that would be a wrong answer.
                        let Some(ordered) = ordered else {
                            return Ok(self.stop(pc));
                        };
                        let take_branch = !ordered;
                        if take_branch {
                            pc = insn.b as usize;
                            continue;
                        }
                    }
                    // The same header with a literal bound: `if (!(x < k)) goto target`.
                    // The bound is an immediate, so only the counter needs a type test.
                    Fused::LtLocImmJump => {
                        let slot = insn.a as usize;
                        let bound = insn.imm as i32;
                        // Read by reference for the same reason as `LtLocArgJump`: the arm
                        // only compares, so the clone and the `ToNumber` call are both cost
                        // with no work behind them. A captured slot keeps the cloning read.
                        let ordered = {
                            let frame = self.frame();
                            match frame.plain_loc(&self.values, slot) {
                                Some(left) => Frame::numbers_lt(left, &Value::Int(bound)),
                                None => None,
                            }
                        };
                        let Some(ordered) = ordered else {
                            return Ok(self.stop(pc));
                        };
                        if !ordered {
                            pc = insn.b as usize;
                            continue;
                        }
                    }
                    // The argument base-case header: `if (!(x < k)) goto target`.
                    Fused::LtArgImmJump => {
                        let arg = insn.a as usize;
                        let bound = insn.imm as i32;
                        let ordered = {
                            let frame = self.frame();
                            match frame.plain_arg(&self.values, arg) {
                                Some(left) => Frame::numbers_lt(left, &Value::Int(bound)),
                                None => None,
                            }
                        };
                        let Some(ordered) = ordered else {
                            return Ok(self.stop(pc));
                        };
                        if !ordered {
                            pc = insn.b as usize;
                            continue;
                        }
                    }
                    Fused::None => match insn.op {
                        // -- branches ---------------------------------------------------
                        // A jump is an assignment now, because the target is an instruction
                        // index. No arithmetic, no resolution table.
                        Opcode::Goto | Opcode::Goto8 | Opcode::Goto16 => {
                            let target = insn.a as usize;
                            // A **back-edge** is a loop, and it is the only place an
                            // instruction-level checkpoint can stop one: `for(;;){}` compiles
                            // to a jump to itself and never leaves this loop, so the
                            // per-instruction checks in `step` never run. That is exactly the
                            // hole this arm closes — a host's `JS_SetInterruptHandler` did
                            // nothing to a `for(;;){}` until it did, which is what
                            // `tests/c/embed.c` is for.
                            //
                            // Polling here rather than on every instruction in this loop is
                            // also the reference's choice (`OP_goto` calls
                            // `js_poll_interrupts`), and it costs one compare per branch
                            // instead of one decrement per instruction.
                            if target <= pc {
                                self.frame_mut().pc = target;
                                self.check_memory()?;
                                self.check_interrupt()?;
                            }
                            pc = target;
                            continue;
                        }
                        // `if_true`/`if_false` pop and test. `to_boolean` cannot run script.
                        Opcode::IfTrue | Opcode::IfTrue8 | Opcode::IfFalse | Opcode::IfFalse8 => {
                            let taken = self.pop().to_boolean();
                            let want = matches!(insn.op, Opcode::IfTrue | Opcode::IfTrue8);
                            if taken == want {
                                pc = insn.a as usize;
                                continue;
                            }
                        }
                        // -- slot access -------------------------------------------------
                        // A load's slot is already an operand (see `insn::implicit_operand`);
                        // a captured one goes through its cell, which runs no script.
                        Opcode::GetLoc
                        | Opcode::GetLoc8
                        | Opcode::GetLoc0
                        | Opcode::GetLoc1
                        | Opcode::GetLoc2
                        | Opcode::GetLoc3 => {
                            let value = self.get_loc(insn.a as usize);
                            self.push(value);
                        }
                        Opcode::PutLoc
                        | Opcode::PutLoc8
                        | Opcode::PutLoc0
                        | Opcode::PutLoc1
                        | Opcode::PutLoc2
                        | Opcode::PutLoc3 => {
                            let value = self.pop();
                            self.put_loc(insn.a as usize, value);
                        }
                        Opcode::GetArg
                        | Opcode::GetArg0
                        | Opcode::GetArg1
                        | Opcode::GetArg2
                        | Opcode::GetArg3 => {
                            let value = self.get_arg(insn.a as usize);
                            self.push(value);
                        }
                        Opcode::PutArg
                        | Opcode::PutArg0
                        | Opcode::PutArg1
                        | Opcode::PutArg2
                        | Opcode::PutArg3 => {
                            let value = self.pop();
                            self.put_arg(insn.a as usize, value);
                        }
                        // `a[i]` with an integer index on a dense array: see `fast_array_get`
                        // for why a non-hole own element is exactly the slow path's answer.
                        // The two operands are *peeked*, so a miss leaves the stack as the
                        // slow path expects to find it.
                        Opcode::GetArrayEl => {
                            // One lookup, not two. The guard used `if …is_some()` and the arm
                            // then called it again to get the value — two `peek`s, two
                            // `array_get`s and two `Value` clones for one element.
                            // `fast_array_get` was 13.1% of `array:indexed`, and the same
                            // double call was the first version of the `get_field` fast path.
                            let Some(value) = self.fast_array_get() else {
                                return Ok(self.stop(pc));
                            };
                            // `a[i]` consumes both operands and leaves the element in their
                            // place: one `truncate` and one write, no `pop`/`push` pair.
                            let len = self.values.len();
                            self.values.truncate(len.saturating_sub(2));
                            self.values.push(value);
                        }
                        // `a[i] = v` on a dense array with an integer index: see
                        // `fast_array_set` for why the whole store is one step.
                        Opcode::PutArrayEl => {
                            if !self.fast_array_set()? {
                                return Ok(self.stop(pc));
                            }
                        }
                        // `o.x` resolved from the inline cache without leaving the loop.
                        //
                        // The cache is keyed by `(receiver identity, atom, site)` and a
                        // monomorphic read re-validates the same chain every iteration, so
                        // each one used to cost a `stop(pc)` — a write of `pc` into the
                        // frame, a return out of this loop, a re-dispatch through `step` and
                        // a re-entry. `property:monomorphic` spent 18% in
                        // `read_field_cached` and 21% in `push`, both across that boundary.
                        //
                        // The site is `pc + width`, which is exactly the `next` the slow arm
                        // passes — the two must agree or every fast lookup misses and
                        // re-records the same entry forever.
                        //
                        // A miss leaves the stack untouched (`fast_field_get` peeks) so the
                        // slow arm finds the receiver where it expects it.
                        // `name` resolved from the global-variable cache inside the loop.
                        //
                        // Same shape as `get_field` above and for the same reason: `get_var`
                        // was not in the fast loop, so reading a global — which `fib` does
                        // once per recursive call, for its own name — cost a `stop(pc)`, a
                        // return out of the loop, a `step` re-dispatch and a re-entry, before
                        // `get_global` even started its `scopes_are_plain` checks.
                        //
                        // Everything here is exactly `get_global`'s first branch: not lexical,
                        // no `eval` scope, cache hit. Anything else leaves the stack untouched
                        // and lets the slow arm decide.
                        Opcode::GetVar => {
                            let Some(value) = self.fast_get_plain_global(insn.a as usize) else {
                                return Ok(self.stop(pc));
                            };
                            self.push(value);
                        }
                        Opcode::GetField | Opcode::GetField2 => {
                            let Some(value) =
                                self.fast_field_get(insn.a as usize, pc + insn.width())
                            else {
                                return Ok(self.stop(pc));
                            };
                            if insn.op == Opcode::GetField2 {
                                // `get_field2` keeps the receiver for the `call_method` that
                                // follows.
                                self.push(value);
                            } else {
                                // `get_field` replaces the receiver, so this is one store over
                                // the top slot rather than a `pop` and a `push`: the length
                                // never changes, so neither `Vec` arm has a capacity check or a
                                // drop to run beyond the one the overwrite itself does.
                                match self.values.last_mut() {
                                    Some(slot) => *slot = value,
                                    None => return Ok(self.stop(pc)),
                                }
                            }
                        }
                        // -- constants ---------------------------------------------------
                        Opcode::PushMinus1
                        | Opcode::Push0
                        | Opcode::Push1
                        | Opcode::Push2
                        | Opcode::Push3
                        | Opcode::Push4
                        | Opcode::Push5
                        | Opcode::Push6
                        | Opcode::Push7
                        | Opcode::PushI8
                        | Opcode::PushI16
                        | Opcode::PushI32 => self.push(Value::Int(insn.a as i32)),
                        // -- stack shuffling ---------------------------------------------
                        Opcode::Drop => {
                            self.pop();
                        }
                        // -- arithmetic on two integers ----------------------------------
                        //
                        // The operands are *looked at* before they are popped, so a non-integer
                        // pair leaves the stack exactly as the slow path expects to find it.
                        Opcode::Add if self.numeric_pair() => {
                            let right = self.pop();
                            let left = self.pop();
                            // Exactly [`add_numbers`], which is what the slow arm reaches.
                            let answer = match (&left, &right) {
                                (Value::Int(a), Value::Int(b)) => match a.checked_add(*b) {
                                    Some(sum) => Value::Int(sum),
                                    None => Value::Float(*a as f64 + *b as f64),
                                },
                                _ => Value::Float(left.to_number() + right.to_number()),
                            };
                            self.push(answer);
                        }
                        Opcode::Sub
                        | Opcode::And
                        | Opcode::Or
                        | Opcode::Xor
                        | Opcode::Shl
                        | Opcode::Sar
                        | Opcode::Shr
                            if self.numeric_pair() =>
                        {
                            let right = self.pop();
                            let left = self.pop();
                            let answer =
                                arithmetic(insn.op, left, right).expect("numbers cannot throw");
                            self.push(answer);
                        }
                        Opcode::Lt | Opcode::Lte | Opcode::Gt | Opcode::Gte
                            if self.numeric_pair() =>
                        {
                            let right = self.pop();
                            let left = self.pop();
                            let answer = self
                                .relational(insn.op, left, right)
                                .expect("numbers cannot throw");
                            self.push(answer);
                        }
                        // -- calls -------------------------------------------------------
                        //
                        // A plain call: `callee(arg0, …, argN) -> result`.
                        //
                        // This arm exists because of one measurement. `call:recursion` had
                        // **20.4% of its profile in `execute_instruction`** — the *slow*
                        // executor — and `fib`'s recursive call is the only thing in that
                        // function which is not a fast arm. Every call therefore left this
                        // loop via `stop()`, went through `step()`'s dispatch and
                        // `execute_instruction`'s match over every opcode, and came back here
                        // by re-reading the frame and re-cloning the `Gc<CompiledCode>`.
                        //
                        // Two things make it safe to do here rather than only in the slow path:
                        //
                        // * the caller's `pc` is stored *before* the call, which is what
                        //   `step` does too — so when the callee returns, the caller resumes
                        //   after the call and not at it;
                        // * `check_memory` runs, because `step` calls it once per instruction
                        //   and a call allocates a frame, its locals and its cells. Skipping
                        //   the checkpoint here would let a `--memory-limit` script overshoot
                        //   by one call per instruction.
                        Opcode::Call
                        | Opcode::Call0
                        | Opcode::Call1
                        | Opcode::Call2
                        | Opcode::Call3 => {
                            let argc = self.argc_operand(insn.op, insn.a);
                            let next = pc + insn.width();
                            {
                                let frame = self
                                    .frames
                                    .last_mut()
                                    .expect("run_fast() is only called with a live frame");
                                // `at` is what a stack trace reports for this frame, so a throw
                                // inside the callee has to see the call site and not whatever
                                // the last `stop()` left there.
                                frame.at = insn.offset as usize;
                                frame.pc = next;
                            }
                            self.check_memory()?;
                            self.check_interrupt()?;
                            // Keep the arguments where they are: the callee slot becomes a
                            // dead `undefined` slot instead of being removed, so the caller's
                            // arguments do not move (see `FrameArgs::Stack`).
                            let callee_index = self.values.len() - argc - 1;
                            let callee =
                                std::mem::replace(&mut self.values[callee_index], Value::Undefined);
                            // A plain call has no receiver; the callee decides what to do with
                            // `undefined` (a sloppy function substitutes the global object).
                            if let Some(result) =
                                self.call_or_push_stack(callee, Value::Undefined, argc, 1)?
                            {
                                // Native, host, generator, async, bound — no frame was pushed,
                                // so this loop is still describing the right function. `pc`
                                // is advanced by the loop tail like every other arm; only the
                                // frame's copy had to be written here, and it already was.
                                self.push(result);
                            } else {
                                // A bytecode callee: its frame is on top now, and `insns` and
                                // `pc` both belong to the caller. Start over on the new frame.
                                continue 'outer;
                            }
                        }
                        // -- return ------------------------------------------------------
                        Opcode::Return => {
                            let value = self.pop();
                            self.frame_mut().pc = pc + insn.width();
                            return Ok(Some(value));
                        }
                        Opcode::ReturnUndef => {
                            self.frame_mut().pc = pc + insn.width();
                            return Ok(Some(Value::Undefined));
                        }
                        // Everything else needs the slow path.
                        _ => return Ok(self.stop(pc)),
                    },
                }
                pc += insn.width();
            }
        }
    }

    /// Whether the top two operand-stack values are both numbers.
    ///
    /// The guard the fast loop uses before it takes an arithmetic record: two numbers
    /// cannot run script, so the arm may not throw and may not change frames.
    #[inline]
    fn numeric_pair(&self) -> bool {
        // Read the two slots straight out of the shared stack instead of cloning them
        // through `peek`: this guard runs before every arithmetic and comparison op in the
        // fast loop, and `call:recursion` reaches it four times per call.
        let frame = self.frame();
        let stack = &self.values[frame.operand_base..];
        stack.len() >= 2 && is_number(&stack[stack.len() - 1]) && is_number(&stack[stack.len() - 2])
    }

    /// `a[i]` for a dense array and an integer index, without the string round trip.
    ///
    /// The slow path answers this by turning `i` into a string (`propkey` →
    /// `number_to_string`) and then parsing it straight back (`read_field_key` →
    /// `array_index`). Measured on `array:indexed`: the element access costs 224ns per
    /// iteration beyond the loop it sits in, and that往返 is the bulk of it — a `String`
    /// key is *slower* still (6.00s vs 5.42s for 5M reads) because it pays the parse
    /// without even the cheap `Int` formatting.
    ///
    /// Returns `None` — leaving the stack untouched for the slow path — unless the answer is
    /// unambiguously the one the slow path would give:
    ///
    /// * the key is a non-negative integer below `2^32-1` (that bound is `array_index`'s:
    ///   `2^32-1` is the length, not an index),
    /// * the receiver is an array's dense prefix (`array_get` answers `None` for a proxy, a
    ///   typed array or an ordinary object, all of which have their own rules),
    /// * the slot holds a real value, not a [`Value::Hole`] — a hole is where the slow path
    ///   starts walking the prototype chain, and `a[i]` on a hole must find
    ///   `Array.prototype[i]` if it exists rather than `undefined`.
    ///
    /// The last condition is the one that makes this safe rather than merely fast: an own
    /// element always wins over the prototype, so a non-hole hit needs no further lookup.
    /// `get_var` answered from the global-variable cache, or `None`.
    ///
    /// The guard is `get_global`'s first branch, inlined and read-only: an ordinary global
    /// `var` (not lexical), no `eval`/`with` in scope, and a live cache entry. A miss
    /// records nothing — the slow arm is about to walk the chain and record it.
    fn fast_get_plain_global(&self, slot: usize) -> Option<Value> {
        let frame = self.frame();
        let name = frame
            .bytecode
            .code
            .code
            .closure_vars
            .get(slot)?
            .name
            .as_str();
        // "Lexical" is presence in the realm's table, not the closure var's flag: a
        // `GlobalRef` forwarded through a nested function has its flags cleared.
        if self.realm.globals.contains_key(name) {
            return None;
        }
        if !self.scopes_are_plain() {
            return None;
        }
        let object = &self.realm.global;
        let site = slot & (GLOBAL_CACHE_SLOTS - 1);
        let cached = self.global_cache[site].as_ref()?;
        if !object.upgrades_to(&cached.object) {
            return None;
        }
        object.data_property_at(cached.index, name)
    }

    /// `o.x` answered entirely from the inline cache, or `None`.
    ///
    /// Read-only on purpose: a miss must not record an entry, because the slow arm is
    /// about to do exactly that and recording it twice would rebuild the chain for every
    /// first access. The hit test is the same one [`Self::read_field_cached`] makes — same
    /// slot, same key, same [`Self::cached_hit`] guard — so a hit here is that answer.
    ///
    /// **Kept out of line deliberately.** This is a handful of instructions that every
    /// `get_field` in the dispatch loop would otherwise carry, and `Interp::execute` is one
    /// enormous `match`: growing it pushes the whole loop past what the front end keeps hot,
    /// which shows up as *other* cases slowing down with the instruction count unchanged.
    /// Measured when this body grew to carry two candidates instead of one: out of line
    /// `174 ms` vs inlined `185 ms` on `array:push`, and `490` vs `508` on `global:write` —
    /// a case that does not read a property at all.
    #[inline(never)]
    fn fast_field_get(&self, atom: usize, site: usize) -> Option<Value> {
        // Borrowed straight out of the operand stack: `peek` clones a `Value`, which for
        // an object receiver is a reference-count bump that the answer never needs.
        let frame = self.frame();
        let object = self.values.get(self.values.len().checked_sub(1)?)?;
        let Value::Object(target) = object else {
            return None;
        };
        // A proxy traps the lookup, so no cache entry ever describes it.
        if target.proxy_state().is_some() {
            return None;
        }
        let key = frame.bytecode.code.atom_keys.get(atom)?;
        let cached = self.field_cache[Self::field_cache_slot(key, site)].as_ref()?;
        if cached.key != *key {
            return None;
        }
        Self::cached_hit(target, cached)
    }

    fn fast_array_get(&self) -> Option<Value> {
        let Value::Int(index) = self.peek(0) else {
            return None;
        };
        // `array_index` rejects `2^32-1` and every negative number; `0..u32::MAX` is that
        // set for an `i32`.
        if index < 0 {
            return None;
        }
        let Value::Object(object) = self.peek(1) else {
            return None;
        };
        match object.array_get(index as usize) {
            Some(value) if !matches!(value, Value::Hole) => Some(value),
            _ => None,
        }
    }

    /// `a[i] = v` on a dense array with an integer index, as one store.
    ///
    /// The slow path for `put_array_el` is `propkey` → `write_field_key`, and `propkey`
    /// turns an integer key into a *string* (`number_to_string`, which is `grisu`'s
    /// shortest-round-trip search) only for `array_index` to parse it back to a `usize`.
    /// That round trip was 20% of `for (a[i] = i)` — the single biggest gap against the
    /// reference at the time it was measured (14.7x).
    ///
    /// Every condition here is one the slow path would also have to satisfy before
    /// storing into the element vector:
    ///
    /// * the key is an `Int` in `0..=u32::MAX-1`, which is exactly what `array_index`
    ///   accepts as an index;
    /// * the target is an array whose elements are writable (`Object.freeze` clears it);
    /// * `array_store` itself decides the rest — an index beyond `ARRAY_ELEMENT_LIMIT`, or
    ///   one inside a recorded descriptor, reports `false` and the caller stops.
    ///
    /// A prototype setter cannot intercept: an *own* element shadows it, and the slow path
    /// writes the own element too once `array_set` says it did.
    fn fast_array_set(&mut self) -> JsResult<bool> {
        // Every test runs *before* anything is popped: a refusal has to leave the stack
        // exactly as the slow path expects to find it. Popping first and reporting the
        // failure afterwards silently emptied the stack — `new Uint8Array(2); a[5] = 1`
        // then ran the slow path with nothing to write.
        let Value::Int(index) = self.peek(1) else {
            return Ok(false);
        };
        // `array_index` accepts `0..u32::MAX`, which for an `i32` is `0..=i32::MAX`.
        if index < 0 {
            return Ok(false);
        }
        // Only a real array: a typed array's elements live in its buffer, a string-like
        // object has no element vector, and `array_set` on either does nothing.
        let Value::Object(object) = self.peek(2) else {
            return Ok(false);
        };
        if !object.is_array() || !object.elements_writable() || object.has_element_descriptors() {
            return Ok(false);
        }
        // A non-extensible array reports `false` here, but the *slow* path has to decide
        // whether that is a silent no-op or a `TypeError` (strict mode), and it can only do
        // that with the key and the stack still intact.
        if !object.is_extensible() {
            return Ok(false);
        }
        // Inside the logical length, so the store cannot change `length`. Combined with
        // extensibility above, the only growth left for `array_set` is filling a hole in
        // the dense prefix — `new Array(n)` followed by `a[0], a[1], …`, which is the
        // shape this fast path exists for. A store past the length would grow the array,
        // and whether that is allowed is the slow path's question.
        if index as usize >= object.array_length().unwrap_or(0) {
            return Ok(false);
        }
        // Only an *own element* can take the inline store. A hole is not an own property,
        // so §10.1.9.2 step 1.d sends the store to the prototype chain — where a `set`
        // trap or a setter decides, and where `new Array(1)` with a proxy above it must
        // fire the trap (`Proxy/set/call-parameters-prototype-index`). Filling holes is
        // the one case this path used to swallow.
        //
        // The cost is small: `array:indexed` only reads after a 64-element fill, and
        // `array:push` appends past the length, which this path already refused.
        if !matches!(object.array_get(index as usize), Some(value) if !matches!(value, Value::Hole))
        {
            return Ok(false);
        }
        // The bound `array_set` refuses past. Checking it here keeps that arm from having
        // to report a failure after the operands are gone.
        if index as usize + 1 > crate::object::ARRAY_ELEMENT_LIMIT {
            return Ok(false);
        }
        let value = self.pop();
        self.pop();
        self.pop();
        self.array_alloc(object.try_array_store(self.heap, index as usize, value))
    }

    /// Leave the fast loop in front of the record at `pc`, having executed nothing of it.
    fn stop(&mut self, pc: usize) -> Option<Value> {
        self.frame_mut().pc = pc;
        None
    }

    #[inline]
    fn push(&mut self, value: Value) {
        self.values.push(value);
    }

    #[inline]
    fn pop(&mut self) -> Value {
        let frame = self.frame();
        if self.values.len() > frame.operand_base {
            self.values.pop().unwrap_or(Value::Undefined)
        } else {
            Value::Undefined
        }
    }

    fn pop_n(&mut self, count: usize) -> JsResult<Vec<Value>> {
        let frame = self.frame();
        let start = self
            .values
            .len()
            .saturating_sub(count)
            .max(frame.operand_base);
        let popped = self.values.len() - start;
        // `split_off` allocates the tail into a fresh vector; a spread call made `count`
        // script-sized. Copy first, truncate after, so the only allocation is the one
        // reserved here. Only the allocator is asked: call arguments are not
        // heap-accounted.
        let mut out = Vec::new();
        out.try_reserve_exact(popped)
            .map_err(|_| self.out_of_memory())?;
        out.extend(self.values[start..].iter().cloned());
        self.values.truncate(start);
        Ok(out)
    }

    #[inline]
    fn peek(&self, back: usize) -> Value {
        let frame = self.frame();
        let len = self.values.len().saturating_sub(frame.operand_base);
        self.values
            .get(frame.operand_base + len.wrapping_sub(1 + back))
            .cloned()
            .unwrap_or(Value::Undefined)
    }

    /// The top frame's operand stack, as a slice of the shared stack.
    fn stack(&self) -> &[Value] {
        let frame = self.frame();
        &self.values[frame.operand_base..]
    }

    #[allow(clippy::too_many_lines)]
    fn execute_instruction(&mut self, op: Opcode, a: u32, b: u32, next: usize) -> JsResult<Step> {
        use Opcode::*;
        match op {
            // -- constants and stack shuffling -----------------------------
            Nop => {}
            PushMinus1 => self.push(Value::Int(-1)),
            Push0 | Push1 | Push2 | Push3 | Push4 | Push5 | Push6 | Push7 => {
                let value = match op {
                    Push0 => 0,
                    Push1 => 1,
                    Push2 => 2,
                    Push3 => 3,
                    Push4 => 4,
                    Push5 => 5,
                    Push6 => 6,
                    _ => 7,
                };
                self.push(Value::Int(value));
            }
            PushI8 | PushI16 | PushI32 => self.push(Value::Int(a as i32)),
            PushBigintI32 => {
                // The immediate form of a `BigInt` literal; the reference has the same
                // split between this and a constant-pool entry.
                let value = crate::bigint::BigInt::from_i64(a as i64);
                self.push(self.box_alloc(self.try_bigint(value))?);
            }
            PushTrue => self.push(Value::Bool(true)),
            PushFalse => self.push(Value::Bool(false)),
            PushEmptyString => self.push(self.box_alloc(self.try_string(""))?),
            Undefined => self.push(Value::Undefined),
            Null => self.push(Value::Null),
            Object => {
                let proto = self.realm.object_proto.clone();
                self.push(Value::Object(
                    self.box_alloc(self.try_new_object(Some(proto)))?,
                ));
            }
            PushThis => {
                let this = self.current_this();
                self.push(this);
            }
            PushConst | PushConst8 => {
                let value = self.constant(a as usize)?;
                self.push(value);
            }
            PushAtomValue => {
                let text = self.atom_wtf8(a as usize);
                self.push(self.box_alloc(self.try_string_wtf8(text))?);
            }
            Dup => {
                let value = self.peek(0);
                self.push(value);
            }
            Dup2 => {
                // `a b -> a b a b`
                let b = self.peek(0);
                let a = self.peek(1);
                self.push(a);
                self.push(b);
            }
            Dup3 => {
                // `a b c -> a b c a b c`, which is how a super store keeps the receiver,
                // prototype and key while reading the current value through them.
                let c = self.peek(0);
                let b = self.peek(1);
                let a = self.peek(2);
                self.push(a);
                self.push(b);
                self.push(c);
            }
            Swap => {
                // `a b -> b a`
                let bottom = self.pop();
                let top = self.pop();
                self.push(bottom);
                self.push(top);
            }
            Perm3 => {
                // `a b c -> b a c`, the reference's reordering for a spread method
                // call: `obj func array` becomes the `func this array` that `apply`
                // takes.
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                self.push(b);
                self.push(a);
                self.push(c);
            }
            Dup1 => {
                let value = self.peek(1);
                self.push(value);
            }
            Drop => {
                self.pop();
            }
            Nip => {
                // `a b -> b`
                let top = self.pop();
                self.pop();
                self.push(top);
            }
            Perm4 => {
                // `obj prop a b -> a obj prop b`, the reference's reordering for a
                // postfix update of a computed element: it puts the *old* value
                // underneath the receiver and key so `put_array_el` can consume them
                // and leave the old value as the expression's result.
                let d = self.pop();
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                self.push(c);
                self.push(a);
                self.push(b);
                self.push(d);
            }
            Perm5 => {
                // `a b c d e -> d a b c e`: the fifth element stays on top and the fourth
                // moves to the bottom. That is the reordering a postfix `super[k]++` needs
                // — the stack holds `receiver proto key old new`, and `put_super_value`
                // consumes the last four while the *old* value has to survive underneath
                // as the expression's result.
                //
                // Unlike `Perm3`/`Perm4`, which are prefix-swaps the reference also has,
                // this one is defined here because the reference folds the whole update
                // into `inc`-style opcodes that this engine does not emit.
                let e = self.pop();
                let d = self.pop();
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                self.push(d);
                self.push(a);
                self.push(b);
                self.push(c);
                self.push(e);
            }
            Insert2 => {
                // `obj a -> a obj a`
                let value = self.pop();
                let object = self.pop();
                self.push(value.clone());
                self.push(object);
                self.push(value);
            }
            Insert3 => {
                // `obj prop a -> a obj prop a`
                let value = self.pop();
                let key = self.pop();
                let object = self.pop();
                self.push(value.clone());
                self.push(object);
                self.push(key);
                self.push(value);
            }
            Insert4 => {
                // `this obj prop a -> a this obj prop a`
                //
                // `put_super_value` consumes all four and yields nothing, so the copy
                // underneath is what leaves the assignment an expression value.
                let value = self.pop();
                let key = self.pop();
                let object = self.pop();
                let receiver = self.pop();
                self.push(value.clone());
                self.push(receiver);
                self.push(object);
                self.push(key);
                self.push(value);
            }
            Swap2 => {
                // `a b c d -> c d a b`
                let d = self.pop();
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                self.push(c);
                self.push(d);
                self.push(a);
                self.push(b);
            }
            Rot3l => {
                // `x a b -> a b x`
                let b = self.pop();
                let a = self.pop();
                let x = self.pop();
                self.push(a);
                self.push(b);
                self.push(x);
            }
            Rot3r => {
                // `a b c -> c a b`
                let c = self.pop();
                let b = self.pop();
                let a_value = self.pop();
                self.push(c);
                self.push(a_value);
                self.push(b);
            }
            // `Rot4l`/`Rot5l` were declared in the opcode table but never implemented, so
            // reaching one was an internal error rather than a wrong answer. They are the
            // counter-clockwise rotations of four and five values, and `rot4l` is what a
            // `super` lvalue stored *without* keeping the value needs: the value comes in
            // under `receiver proto key` and has to move above them.
            Rot4l => {
                // `x a b c -> a b c x`
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                let x = self.pop();
                self.push(a);
                self.push(b);
                self.push(c);
                self.push(x);
            }
            Rot5l => {
                // `x a b c d -> a b c d x`
                let d = self.pop();
                let c = self.pop();
                let b = self.pop();
                let a = self.pop();
                let x = self.pop();
                self.push(a);
                self.push(b);
                self.push(c);
                self.push(d);
                self.push(x);
            }

            Rest => {
                // `...rest` in a parameter list: the arguments from index `a` on, as a
                // real array. It takes nothing off the stack — the arguments are in the
                // frame, not on it.
                let from = a as usize;
                let collected = self.rest_arguments(from)?;
                let array = self.box_alloc(self.try_new_array(collected))?;
                self.push(Value::Object(array));
            }

            // -- slots ------------------------------------------------------
            GetLoc | GetLoc8 | GetLoc0 | GetLoc1 | GetLoc2 | GetLoc3 => {
                let slot = self.slot_operand(op, a);
                let value = self.get_loc(slot);
                self.push(value);
            }
            PutLoc | PutLoc8 | PutLoc0 | PutLoc1 | PutLoc2 | PutLoc3 => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                self.put_loc(slot, value);
            }
            SetLoc | SetLoc8 | SetLoc0 | SetLoc1 | SetLoc2 | SetLoc3 => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                self.put_loc(slot, value.clone());
                self.push(value);
            }
            // The `_check` forms are the temporal dead zone: they throw when the
            // slot still holds [`Value::Uninitialized`]. Only `get_loc_check`
            // *reads*, so only the two writes may pop — mishandling that quietly
            // consumes the value the caller pushed just before.
            GetLocCheck => {
                let slot = self.slot_operand(op, a);
                let value = self.get_loc(slot);
                if matches!(value, Value::Uninitialized) {
                    return Err(self.dead_zone(slot, VarSlot::Loc));
                }
                self.push(value);
            }
            PutLocCheck | SetLocCheck => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                // The dead zone is a property of the **slot**, not of the value being
                // stored: `x = 1; let x` is a `ReferenceError` because `x` has not been
                // initialised yet. Testing the value instead — which is never
                // `Uninitialized` in practice — let every such store through, so the check
                // only ever fired for an explicit `x = undefined`-shaped accident. Reads
                // (`get_loc_check`) were already asking the slot, which is why
                // `print(x); let x` threw while `x = 1; let x` did not.
                if matches!(self.get_loc(slot), Value::Uninitialized) {
                    return Err(self.dead_zone(slot, VarSlot::Loc));
                }
                // The initialiser goes through `put_loc`, not this, so any store that
                // reaches here is a later assignment — which a `const` refuses.
                if self.is_read_only(slot, VarSlot::Loc) {
                    return Err(self.read_only(slot, VarSlot::Loc));
                }
                if op == SetLocCheck {
                    self.put_loc(slot, value.clone());
                    self.push(value);
                } else {
                    self.put_loc(slot, value);
                }
            }
            PutLocCheckInit => {
                // The one store that *initialises* a lexical slot: `this` in a derived
                // constructor, which only exists after `super()` has run. A second
                // initialisation is the error the reference reports as
                // "'this' can be initialized only once".
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                if !matches!(self.get_loc(slot), Value::Uninitialized) {
                    return Err(Signal::Throw(self.make_error(
                        "ReferenceError",
                        "'this' can be initialized only once",
                    )));
                }
                self.put_loc(slot, value);
            }
            CheckCtor => {
                // A class constructor may only run under `new`, which is what makes
                // `class A {}; A()` a TypeError.
                if matches!(self.frame().new_target, Value::Undefined) {
                    return Err(Signal::Throw(self.make_error(
                        "TypeError",
                        "class constructors must be invoked with 'new'",
                    )));
                }
            }
            InitCtor => {
                // The body a derived class gets when it declares no constructor:
                // forward every argument to the parent constructor, keeping `new.target`.
                if matches!(self.frame().new_target, Value::Undefined) {
                    return Err(Signal::Throw(self.make_error(
                        "TypeError",
                        "class constructors must be invoked with 'new'",
                    )));
                }
                let Some(callee) = self.current_callee() else {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "no constructor to inherit from"),
                    ));
                };
                let parent = callee.proto().map_or(Value::Null, Value::Object);
                let new_target = self.frame().new_target.clone();
                let args = self.passed_arguments()?;
                let result = self.construct(parent, new_target, args)?;
                self.push(result);
            }
            SetLocUninitialized => {
                let slot = self.slot_operand(op, a);
                self.put_loc(slot, Value::Uninitialized);
            }
            CloseLoc => {
                // "Close" a binding: give it a *fresh* cell holding the current
                // value. Closures created before this point keep the old cell and the
                // ones created after see the new one, which is what makes every
                // iteration of `for (let i ...)` capture its own `i`, and what freezes
                // a block-scoped binding when the block ends.
                //
                // Clearing the slot instead (which this used to do) broke both: a
                // closure over a captured block variable read `undefined`, and a loop
                // terminated after one iteration.
                let slot = self.slot_operand(op, a);
                let index = self
                    .frame()
                    .bytecode
                    .code
                    .loc_cell
                    .get(slot)
                    .copied()
                    .unwrap_or(-1);
                if index >= 0 {
                    let current = self.frame().cells[index as usize].get();
                    let fresh = self.box_alloc(self.try_new_cell(current))?;
                    if let Some(cell) = self.frame_mut().cells.get_mut(index as usize) {
                        *cell = fresh;
                    }
                }
            }
            GetArg | GetArg0 | GetArg1 | GetArg2 | GetArg3 => {
                let slot = self.slot_operand(op, a);
                let value = self.get_arg(slot);
                self.push(value);
            }
            PutArg | PutArg0 | PutArg1 | PutArg2 | PutArg3 => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                self.put_arg(slot, value);
            }
            SetArg | SetArg0 | SetArg1 | SetArg2 | SetArg3 => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                self.put_arg(slot, value.clone());
                self.push(value);
            }

            // -- closure variables ------------------------------------------
            GetVarRef | GetVarRef0 | GetVarRef1 | GetVarRef2 | GetVarRef3 => {
                let slot = self.slot_operand(op, a);
                // A name a direct `eval` created shadows the binding the compiler chose.
                // `function t(){ var c = "outer"; function f(a = eval("var c = 1")) { } }`
                // leaves `t`'s `c` alone but makes every read inside `f` see the eval's,
                // and only a runtime lookup can know that.
                if let Some(cell) = self.eval_created_local(slot) {
                    self.push(cell.get());
                    return self.step();
                }
                let value = self.cell_value(slot)?;
                self.push(value);
            }
            GetVarRefCheck => {
                let slot = self.slot_operand(op, a);
                let value = self.cell_value(slot)?;
                if matches!(value, Value::Uninitialized) {
                    return Err(self.dead_zone(slot, VarSlot::Closure));
                }
                self.push(value);
            }
            PutVarRefCheckInit => {
                // The captured-form twin of `PutLocCheckInit`. Both exist because `super()`
                // may be written inside an arrow, and there `this` is a var-ref rather than
                // a local.
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                // The wording differs from the local form because the reference reaches
                // this case through `get_var_ref_checkthis`, which reports the dead zone
                // rather than the double initialisation.
                if !matches!(self.cell_value(slot)?, Value::Uninitialized) {
                    return Err(Signal::Throw(
                        self.make_error("ReferenceError", "this is not initialized"),
                    ));
                }
                self.set_cell(slot, value)?;
            }
            PutVarRef | PutVarRef0 | PutVarRef1 | PutVarRef2 | PutVarRef3 | PutVarRefCheck => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                if let Some(cell) = self.eval_created_local(slot) {
                    cell.set(value);
                    return self.step();
                }
                // Same two rules as `PutLocCheck`: a checked store to a captured binding
                // asks the cell about the dead zone, then refuses a `const` whose
                // initialiser has already run.
                if op == PutVarRefCheck {
                    let current = self.cell_value(slot)?;
                    if matches!(current, Value::Uninitialized) {
                        return Err(self.dead_zone(slot, VarSlot::Closure));
                    }
                    if self.is_read_only(slot, VarSlot::Closure) {
                        return Err(self.read_only(slot, VarSlot::Closure));
                    }
                }
                self.set_cell(slot, value)?;
            }
            SetVarRef | SetVarRef0 | SetVarRef1 | SetVarRef2 | SetVarRef3 => {
                let slot = self.slot_operand(op, a);
                let value = self.pop();
                if let Some(cell) = self.eval_created_local(slot) {
                    cell.set(value.clone());
                    self.push(value);
                    return self.step();
                }
                self.set_cell(slot, value.clone())?;
                self.push(value);
            }

            // -- globals ----------------------------------------------------
            GetVar => {
                let value = self.get_global(a as usize)?;
                self.push(value);
            }
            GetVarUndef => {
                let slot = a as usize;
                // `typeof undeclared` answers `"undefined"`; `typeof x` where `x` is in its
                // **dead zone** still throws (§13.5.3 evaluates the operand as a Reference
                // and `GetValue`s it, and only the unresolvable case is forgiven).
                //
                // The distinction is made by asking whether a binding exists at all: a name
                // in the realm's lexical table is declared, so a `ReferenceError` from
                // reading it is the dead zone talking. Swallowing every error made
                // `eval("typeof x; let x;")` print `"undefined"`.
                let declared = self.realm.globals.contains_key(&self.global_name(slot));
                let value = if declared {
                    self.get_global(slot)?
                } else {
                    match self.get_global(slot) {
                        Ok(value) => value,
                        Err(Signal::Throw(_)) => Value::Undefined,
                        Err(other) => return Err(other),
                    }
                };
                self.push(value);
            }
            DeleteVar => {
                // `delete name` for a name that is not a declared binding. A lexical
                // global lives in the reference table and cannot be deleted; anything
                // reachable only as a property of the global object is *implicit* —
                // `x = 1` with no declaration — and goes away if it is configurable,
                // which is what `delete` on an implicit global answers.
                let name = self.atom_text(a as usize);
                // A binding a direct `eval` created in the caller's variable environment
                // comes first: it is deletable, and removing it is what makes the name
                // unbound again.
                let local = match self.eval_local_vars(&name) {
                    Some((local_vars, _)) => local_vars.delete(&name),
                    None => None,
                };
                let global = self.realm.global.clone();
                let deleted = if let Some(deleted) = local {
                    deleted
                } else if self.realm.globals.contains_key(&name) {
                    false
                } else if global.own_property(&name).is_some() {
                    self.delete_property(&global, &name)?
                } else {
                    true
                };
                self.push(Value::Bool(deleted));
            }
            PutVar => {
                let value = self.pop();
                self.put_global(a as usize, value)?;
            }
            PutVarInit => {
                let slot = a as usize;
                let value = self.pop();
                self.init_global(slot, value)?;
            }

            // -- arithmetic -------------------------------------------------
            Add => self.binary_add()?,
            Sub | Mul | Div | Mod | Pow | And | Or | Xor | Shl | Sar | Shr => {
                let raw_right = self.pop();
                let raw_left = self.pop();
                // Two numbers need no `ToPrimitive` at all, which is every `x - y` and
                // `flags | mask` in real code.
                if is_number(&raw_left) && is_number(&raw_right) {
                    self.push(arithmetic(op, raw_left, raw_right)?);
                } else {
                    // `ApplyStringOrNumericBinaryOperator` for every operator but `+` is
                    // two steps, not four: `ToNumeric(lhs)`, then `ToNumeric(rhs)`.
                    // There is **no** separate `ToPrimitive` pass over both operands —
                    // `ToNumeric` does its own, with the "number" hint, and it can throw
                    // (a symbol) or return a bigint.
                    //
                    // Running `ToPrimitive` on both sides first, as this used to, is
                    // observable in two ways, both of them in `order-of-evaluation`:
                    // a `valueOf` log on the right operand ran when it should not have
                    // (trace `1234` where the spec says `123`), and a `TypeError` from
                    // the left operand's own `ToNumeric` was replaced by whatever the
                    // right operand threw on the way.
                    //
                    // `numeric_operand` is exactly that shape: `ToPrimitive(number)` then
                    // either `ToNumber` or keep the bigint. Keeping the bigint matters
                    // for the disjointness check below — `Object(5n) & Object(3n)` has a
                    // bigint on neither side of the stack until each operand has been
                    // converted (`bigint-non-primitive`).
                    let left = self.numeric_operand(raw_left)?;
                    let right = self.numeric_operand(raw_right)?;
                    // BigInt arithmetic is a separate path, and not only for the type of
                    // the result: `ToNumber` of a bigint throws, so mixing the two must be
                    // an error rather than a silent conversion.
                    if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
                        let value = self.bigint_arithmetic(op, left, right)?;
                        self.push(value);
                    } else {
                        self.push(arithmetic(op, left, right)?);
                    }
                }
            }
            Neg => {
                let raw = self.pop();
                match raw {
                    // A bigint negates exactly, however wide it is.
                    Value::BigInt(big) => {
                        let negated = big.negate();
                        self.push(self.box_alloc(self.try_bigint(negated))?);
                    }
                    other => {
                        let value = self.numeric_operand(other)?;
                        if let Value::BigInt(big) = &value {
                            let negated = big.negate();
                            self.push(self.box_alloc(self.try_bigint(negated))?);
                        } else {
                            self.push(negate(value));
                        }
                    }
                }
            }
            Plus => {
                let value = self.pop();
                // `+x` is `ToNumber`, and `ToNumber` refuses a bigint: unlike `++`,
                // unary plus is defined to produce a *number*, which a bigint cannot
                // become without loss. It used to fall through to `NaN`.
                if matches!(value, Value::BigInt(_)) {
                    return Err(self.type_error("cannot convert bigint to number"));
                }
                let numeric = self.numeric_of(value)?;
                self.push(numeric);
            }
            Inc => {
                let raw = self.pop();
                let (_, updated) = self.advance_numeric(raw, true)?;
                self.push(updated);
            }
            Dec => {
                let raw = self.pop();
                let (_, updated) = self.advance_numeric(raw, false)?;
                self.push(updated);
            }
            PostInc | PostDec => {
                // `x -> x x+1`: the *new* value ends up on top, so the store the
                // compiler emits right after (`put_var`) writes the incremented
                // one, while the old value stays underneath for the expression's
                // own result. Getting this backwards makes `i++` a no-op, which
                // turns `while (i < 3)` into an infinite loop.
                let raw = self.pop();
                let (old, updated) = self.advance_numeric(raw, op == PostInc)?;
                self.push(old);
                self.push(updated);
            }
            Not => {
                let raw = self.pop();
                match raw {
                    // `~x` on a bigint is `-x - 1`, exact at any width.
                    Value::BigInt(big) => {
                        let inverted = big.bitnot();
                        self.push(self.box_alloc(self.try_bigint(inverted))?);
                    }
                    other => {
                        let value = self.numeric_operand(other)?;
                        if let Value::BigInt(big) = &value {
                            let inverted = big.bitnot();
                            self.push(self.box_alloc(self.try_bigint(inverted))?);
                        } else {
                            self.push(Value::Int(!value.to_int32()));
                        }
                    }
                }
            }
            Lnot => {
                let value = self.pop();
                self.push(Value::Bool(!value.to_boolean()));
            }

            // -- comparison -------------------------------------------------
            Lt | Lte | Gt | Gte => {
                let right = self.pop();
                let left = self.pop();
                let answer = self.relational(op, left, right)?;
                self.push(answer);
            }
            Eq | Neq => {
                let right = self.pop();
                let left = self.pop();
                let equal = self.abstract_equals(left, right)?;
                self.push(Value::Bool(if op == Eq { equal } else { !equal }));
            }
            StrictEq => {
                let right = self.pop();
                let left = self.pop();
                self.push(Value::Bool(left.strict_equals(&right)));
            }
            StrictNeq => {
                let right = self.pop();
                let left = self.pop();
                self.push(Value::Bool(!left.strict_equals(&right)));
            }
            IsUndefined => {
                // `=== undefined`, which is what a destructuring default tests. It is
                // not `IsUndefinedOrNull`: `[a = 1] = [null]` keeps `null`.
                let value = self.pop();
                self.push(Value::Bool(matches!(value, Value::Undefined)));
            }
            IsUndefinedOrNull => {
                let value = self.pop();
                self.push(Value::Bool(value.is_nullish()));
            }
            Typeof => {
                let value = self.pop();
                self.push(self.box_alloc(self.try_string(value.type_of()))?);
            }
            ToObject => {
                // A destructuring *object* pattern starts here, which is why
                // `var {} = null` throws. Only `undefined` and `null` are refused; a
                // primitive is boxed.
                let value = self.pop();
                let object = self.object_from(&value)?;
                self.push(Value::Object(object));
            }
            Instanceof => {
                let constructor = self.pop();
                let object = self.pop();
                // `InstanceofOperator`, not `OrdinaryHasInstance`: the operator consults
                // `Symbol.hasInstance` first and throws for a right-hand side that is not an
                // object (step 1) or not callable (step 4). Calling `instance_of` directly
                // skipped both the protocol and the two `TypeError`s.
                let answer = self.instance_of_operator(&object, &constructor)?;
                self.push(Value::Bool(answer));
            }
            In => {
                let object = self.pop();
                let key = self.pop();
                let answer = self.has_property(&key, &object)?;
                self.push(Value::Bool(answer));
            }
            WithHasVar => {
                // `obj -> bool`: does this `with` object bind the name?
                //
                // §9.1.1.2.1 `HasBinding` for an Object Environment Record is **not**
                // `HasProperty`: step 2 skips the property entirely when the object's
                // `Symbol.unscopables` lists it. So `globalThis[Symbol.unscopables] = {v:
                // true}` makes `with (globalThis) { v }` read the *outer* `v`, which is what
                // the thirty-odd `unscopables-with` cases assert.
                //
                // One instruction rather than a hand-expanded sequence of `in`, a
                // `Symbol.unscopables` lookup and a second `in`: the same question is asked
                // by both the read/write guard and `delete`, and a compiler-side expansion
                // would be about ten instructions per name per `with` object.
                let object = self.pop();
                let name = self.atom_text(a as usize);
                let bound = self.with_has_binding(&object, &name)?;
                self.push(Value::Bool(bound));
            }
            WithGetVar => {
                // `obj -> value`: the second half of `GetBindingValue`.
                let object = self.pop();
                let name = self.atom_text(a as usize);
                let value = self.with_get_binding(&object, &name)?;
                self.push(value);
            }
            WithPutVar => {
                // `obj value ->`: the second half of `SetMutableBinding`. The operand order
                // is `put_field`'s (value on top), not the reference's, so that the
                // read-modify-write shapes (`perm3`/`insert2`) can be shared with the
                // member-expression forms.
                let value = self.pop();
                let object = self.pop();
                let name = self.atom_text(a as usize);
                self.with_put_binding(&object, &name, value)?;
            }

            // -- control flow -----------------------------------------------
            Goto | Goto8 | Goto16 => {
                self.frame_mut().pc = a as usize;
            }
            IfTrue | IfTrue8 => {
                let value = self.pop();
                if value.to_boolean() {
                    self.frame_mut().pc = a as usize;
                }
            }
            IfFalse | IfFalse8 => {
                let value = self.pop();
                if !value.to_boolean() {
                    self.frame_mut().pc = a as usize;
                }
            }
            Catch => {
                // Pushes the handler target onto the value stack; `unwind` finds it.
                self.push(Value::CatchOffset(a));
            }
            Gosub => {
                self.push(Value::ReturnAddress(next as u32));
                self.frame_mut().pc = a as usize;
            }
            Ret => {
                let value = self.pop();
                match value {
                    Value::ReturnAddress(address) => self.frame_mut().pc = address as usize,
                    _ => {
                        return Err(Signal::Throw(
                            self.make_error("InternalError", "invalid return address"),
                        ));
                    }
                }
            }
            NipCatch => {
                // `catch_offset ... ret_val -> ret_val`: drop everything down to and
                // including the marker, keeping the top value.
                //
                // **Only** a `CatchOffset` ends the scan. An `undefined` sits *above* the
                // marker on the way out of a `try`/`finally` — it is the dummy return value
                // the epilogue hands `gosub` — so stopping at one left the marker, and the
                // `for of` record under it, on the stack. The `rot3r; undefined;
                // iterator_close` that follows then closed the loop's *`next` method*
                // instead of its iterator, and `for (x of y) { try {} finally { return 1 } }`
                // never called the iterator's `return`
                // (`staging/sm/statements/for-inof-finally`). The reference's `OP_nip_catch`
                // scans for `JS_TAG_CATCH_OFFSET` alone.
                let top = self.pop();
                loop {
                    if self.values.len() <= self.frame().operand_base {
                        // The compiler emitted a `nip_catch` with no handler in scope.
                        // That is its own bug rather than the script's, and it must not
                        // quietly eat the frame's stack looking for the marker.
                        self.push(top);
                        return Err(Signal::Throw(
                            self.make_error("InternalError", "no catch offset to nip"),
                        ));
                    }
                    if let Value::CatchOffset(_) = self.pop() {
                        break;
                    }
                }
                self.push(top);
            }
            Throw => {
                let value = self.pop();
                return Err(Signal::Throw(value));
            }
            ThrowError => {
                let name = self.atom_text(a as usize);
                let (class, message) = match b {
                    0 => ("TypeError", format!("'{name}' is read-only")),
                    1 => ("SyntaxError", format!("redeclaration of '{name}'")),
                    2 => ("ReferenceError", format!("'{name}' is not initialized")),
                    // `delete super.x` is a syntax-level mistake the reference reports
                    // with this wording, not a property-access failure.
                    3 => (
                        "ReferenceError",
                        "unsupported reference to 'super'".to_string(),
                    ),
                    4 => (
                        "TypeError",
                        "iterator does not have a throw method".to_string(),
                    ),
                    5 => (
                        "ReferenceError",
                        "invalid assignment left-hand side".to_string(),
                    ),
                    _ => ("TypeError", format!("invalid operation on '{name}'")),
                };
                return Err(Signal::Throw(self.make_error(class, &message)));
            }
            InitialYield => return Ok(Step::Suspend(SuspendKind::Initial)),
            Yield => return Ok(Step::Suspend(SuspendKind::Yield)),
            YieldStar => return Ok(Step::Suspend(SuspendKind::YieldStar)),
            AsyncYieldStar => return Ok(Step::Suspend(SuspendKind::AsyncYieldStar)),
            Await => return Ok(Step::Suspend(SuspendKind::Await)),
            ReturnAsync => {
                // The reference's `return_async` returns `undefined` and lets the resume
                // machinery pick the real value off `sp[-1]`, which is how it tells a
                // completion from a suspension. Carrying the value explicitly says the
                // same thing without the implicit stack slot.
                let value = self.pop();
                return Ok(Step::Return(value));
            }
            Return => {
                let value = self.pop();
                return Ok(Step::Return(value));
            }
            ReturnUndef => return Ok(Step::Return(Value::Undefined)),

            // -- calls ------------------------------------------------------
            Call | Call0 | Call1 | Call2 | Call3 => {
                let argc = self.argc_operand(op, a);
                // See the fast arm: the callee slot is left as a dead `undefined` so the
                // arguments stay put for `FrameArgs::Stack`.
                let callee_index = self.values.len() - argc - 1;
                let callee = std::mem::replace(&mut self.values[callee_index], Value::Undefined);
                // A plain call has no receiver; the callee decides what to do with
                // `undefined` (a sloppy function substitutes the global object).
                if let Some(result) = self.call_or_push_stack(callee, Value::Undefined, argc, 1)? {
                    self.push(result);
                }
            }
            CallConstructor => {
                // `constructor this_obj args… -> object`. The duplicated
                // constructor is `new.target`; this milestone does not expose it,
                // so the extra copy is simply consumed here.
                let argc = a as usize;
                let args = self.pop_n(argc)?;
                let new_target = self.pop();
                let callee = self.pop();
                let result = self.construct(callee, new_target, args)?;
                self.push(result);
            }
            CallMethod => {
                let argc = a as usize;
                // `this callee args…`: both receivers become dead `undefined` slots, so
                // the arguments stay at the top of the shared stack without a memmove.
                let callee_index = self.values.len() - argc - 1;
                let callee = std::mem::replace(&mut self.values[callee_index], Value::Undefined);
                let this = std::mem::replace(&mut self.values[callee_index - 1], Value::Undefined);
                if let Some(result) = self.call_or_push_stack(callee, this, argc, 2)? {
                    self.push(result);
                }
            }
            Apply => {
                // `func this array -> result`, the spread-call form: the compiler
                // builds one array of arguments, and all that is left here is to
                // unpack it. Magic 1 is `new` (`apply 1`), which constructs.
                let array = self.pop();
                let this = self.pop();
                let callee = self.pop();
                let args = self.array_like_to_args(&array)?;
                if a & 1 != 0 {
                    let result = self.construct(callee, this, args)?;
                    self.push(result);
                } else if let Some(result) = self.call_or_push(callee, this, args)? {
                    self.push(result);
                }
            }
            TailCall | TailCallMethod => {
                // `tail_call` is `call` whose result is returned immediately — the
                // reference jumps straight to `done` instead of storing the value and
                // running on. The callee still gets its own frame, so deep tail
                // recursion hits the stack limit exactly like plain recursion does;
                // marking this frame lets the return path unwind without needing
                // instructions after the call.
                let argc = if op == TailCallMethod {
                    a as usize
                } else {
                    self.argc_operand(op, a)
                };
                let args = self.pop_n(argc)?;
                let callee = self.pop();
                let this = if op == TailCallMethod {
                    self.pop()
                } else {
                    Value::Undefined
                };
                if let Value::Object(function) = &callee
                    && let Some(bytes) = bytecode_of(function)
                {
                    // A generator or async body is not run here at all: calling it only
                    // *creates* the generator/coroutine, so it must not inherit this
                    // frame. Doing so made `function f(){ return g() }` push `g`'s body
                    // onto `f`'s frame, and the first `yield`/`await` then reported
                    // "a generator body ran as an ordinary call".
                    if bytes.code.code.kind.is_generator() || bytes.code.code.kind.is_async() {
                        let value = self.call_value(callee, this, args)?;
                        return Ok(Step::Return(value));
                    }
                    self.frame_mut().tail = true;
                    self.push_frame(bytes, this, FrameArgs::Owned(args), callee)?;
                    return Ok(Step::Continue);
                }
                // A native callee has no frame to reuse, so its value is simply
                // returned.
                let value = self.call_value(callee, this, args)?;
                return Ok(Step::Return(value));
            }

            // -- objects ----------------------------------------------------
            SpecialObject => {
                let value = self.special_object(a)?;
                self.push(value);
            }
            PrivateSymbol => {
                // `private_symbol "#x"`: the key a class's `#x` property lives under. A fresh
                // symbol each time it is evaluated, which is why the compiler evaluates it
                // once (at class definition) and stores it in a class-scope binding.
                let name = self.atom_text(a as usize);
                let symbol = self.box_alloc(Gc::try_new(
                    self.heap,
                    crate::value::JsSymbol::new_private(&name),
                ))?;
                self.push(Value::Symbol(symbol));
            }
            GetPrivateField => {
                // `obj symbol -> value`. A missing private field is a TypeError, which is what
                // makes `#x` inaccessible on any object not built by this class.
                let symbol = self.pop();
                let object = self.pop();
                let value = self.read_private_field(&object, &symbol)?;
                self.push(value);
            }
            PutPrivateField => {
                // `obj value symbol ->`, and the store is a plain assignment to a property the
                // class already created, so there is no setter to consult.
                let symbol = self.pop();
                let value = self.pop();
                let object = self.pop();
                self.write_private_field(&object, &symbol, value)?;
            }
            DefinePrivateField => {
                // `obj symbol value -> obj`: a field initialiser creates the property, and
                // redefining one is a TypeError ("already exists").
                let value = self.pop();
                let symbol = self.pop();
                let object = self.pop();
                self.define_private_field(&object, &symbol, value)?;
                self.push(object);
            }
            PrivateIn => {
                // `obj key -> bool`: `#x in o`. The second operand decides which question is
                // being asked, which is the reference's `js_operator_private_in`: a *symbol*
                // is a field, so this is an own-property test; a *function* is a method or
                // accessor, so this is a brand check.
                let key = self.pop();
                let object = self.pop();
                let Some(target) = object.as_object() else {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "invalid 'in' operand"),
                    ));
                };
                let present = match &key {
                    Value::Object(_) => self.check_brand(target, &key)?,
                    _ => target.own_property_key(&self.private_key(&key)?).is_some(),
                };
                self.push(Value::Bool(present));
            }
            AddBrand => {
                // `obj home ->`: create the class brand on `home` if it has none, then give
                // `obj` that brand. `obj` may be `null`, which is the instance-brand case at
                // class definition: only the prototype's copy of the symbol is wanted.
                let home = self.pop();
                let object = self.pop();
                self.add_brand(&object, &home)?;
            }
            CheckBrand => {
                // `obj func -> obj func`: does `obj` carry the brand of `func`'s home object?
                // Both stay, because the caller needs them — `nip` halves a read into its
                // value and `call_method` uses the pair as receiver and callee.
                let function = self.peek(0);
                let object = self.peek(1);
                let Some(target) = object.as_object() else {
                    return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
                };
                if !self.check_brand(target, &function)? {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "invalid brand on object"),
                    ));
                }
            }
            GetLength => {
                // `get_length` is the `.length` read; an array and a string answer
                // from their own length, anything else from the property.
                let target = self.pop();
                let value = match &target {
                    Value::Object(object) => match object.array_length() {
                        Some(length) => crate::object::length_value(length),
                        None => self.read_field(&target, "length")?,
                    },
                    Value::String(text) => Value::Int(text.utf16_len() as i32),
                    _ => self.read_field(&target, "length")?,
                };
                self.push(value);
            }
            GetField | GetField2 => {
                let object = self.pop();
                // Borrowed out of the code object, not cloned: `atom_key` returns an owned
                // `PropertyKey` (an `Rc` bump) and the lookup only reads it. The `Gc` clone
                // just below is what lets the borrow outlive the `&mut self` the lookup
                // needs — one refcount bump instead of a key clone plus its drop, on the
                // hottest property path there is: every `o.x` and every `o.m()` receiver.
                let code = self.frame().bytecode.code.clone();
                let key = &code.atom_keys[a as usize];
                let value = self.read_field_cached(&object, key, next)?;
                if op == GetField2 {
                    self.push(object);
                }
                self.push(value);
            }
            GetArrayEl | GetArrayEl2 | GetArrayEl3 => {
                let key = self.pop();
                let object = self.pop();
                // §7.1.1 `GetValue` step 3 orders these two conversions: `ToObject(V.[[Base]])`
                // first, then `ToPropertyKey(V.[[ReferencedName]])`. So a nullish base is a
                // `TypeError` and the key is **never coerced** — `null[{toString(){throw}}]`
                // throws the TypeError, not the key's exception
                // (`S11.3.1_A6_T1`). A write has the opposite order, which is why
                // `PutArrayEl` deliberately does not do this.
                //
                // Only nullish is checked here, and the full boxing is still left to
                // `read_field_key`: a string base has an index fast path that turning it
                // into a `String` object up front would throw away.
                if object.is_nullish() {
                    return Err(Signal::Throw(self.make_error(
                        "TypeError",
                        &format!("cannot read property of {}", object.to_js_string()),
                    )));
                }
                let key = self.propkey(&key)?;
                let value = self.read_field_key(&object, &key)?;
                if matches!(op, GetArrayEl2 | GetArrayEl3) {
                    self.push(object);
                }
                if op == GetArrayEl3 {
                    // The key goes back in its *value* form, which the compiler stores
                    // into the target of a destructuring assignment.
                    self.push(match &key {
                        PropertyKey::Symbol(symbol) => Value::Symbol(symbol.clone()),
                        PropertyKey::String(text) => {
                            self.box_alloc(self.try_string_wtf8(text.clone()))?
                        }
                    });
                }
                self.push(value);
            }
            PutField => {
                let value = self.pop();
                let object = self.pop();
                // Borrowed, like the `get_field` arm: `atom_key` would return an owned
                // `PropertyKey`, which is an `Rc` bump plus its drop for a key the callee
                // only reads. `this.value = …` is the write half of the hottest loop in
                // `property:method-call`, and `own_property_key` was 4.8% of the case.
                let code = self.frame().bytecode.code.clone();
                let key = &code.atom_keys[a as usize];
                self.write_field_key(&object, key, value)?;
            }
            PutArrayEl => {
                let value = self.pop();
                let key = self.pop();
                let object = self.pop();
                let key = self.propkey(&key)?;
                self.write_field_key(&object, &key, value)?;
            }
            DefineField => {
                let value = self.pop();
                let object = self.pop();
                // `atom_keys`, not `atom_text`: the key may hold an unpaired surrogate
                // (`{ "\uD800": 1 }`), and going through a `String` would turn that into
                // three U+FFFD — a property under a different name from the one
                // `o["\uD800"]` reads.
                let code = self.frame().bytecode.code.clone();
                let key = code.atom_keys[a as usize].clone();
                // No naming here. `{m: function(){}}` is named by the *compiler*, which
                // emits `set_name` — and only where `NamedEvaluation` applies, so
                // `{m: (0, function(){})}` stays anonymous. Naming every function that
                // reaches a property definition got that case wrong, and the compiler is
                // the only place that can tell the two apart.
                self.define_field(&object, &key, value)?;
                self.push(object);
            }
            DefineArrayEl => {
                // `obj key value -> obj key`. The *value* form of the key is what goes
                // back on the stack — the compiler stores it into the pattern's binding —
                // so the symbol is not stringified on the way through.
                //
                // `define_field` and not `write_field_key`: this is `CreateDataProperty`,
                // and only the define algorithm gives `{ ['__proto__']: v }` an ordinary
                // own property. Going through `[[Set]]` found `Object.prototype`'s
                // `__proto__` accessor on the prototype chain and *changed the prototype*
                // instead, and it would have called a user setter from a literal
                // (`computed-__proto__`, `__proto__-duplicate-computed`).
                let value = self.pop();
                let key_value = self.pop();
                let object = self.peek(0);
                let key = self.propkey(&key_value)?;
                self.define_field(&object, &key, value)?;
                self.push(key_value);
            }
            SetHomeObject => {
                // `obj func -> obj func`: records the object a method was defined on so
                // `super` inside it resolves against that object's prototype.
                let function = self.peek(0);
                let home = self.peek(1);
                if let (Value::Object(function), Value::Object(home)) = (&function, &home) {
                    function.set_home_object(Some(home.clone()));
                }
            }
            Regexp => {
                // `pattern flags -> regexp`. A literal compiles here rather than through the
                // constructor, which is both what the reference's dedicated opcode is for
                // and what keeps `/a/g.source` from being affected by a patched `RegExp`.
                let flags = self.pop();
                let pattern = self.pop();
                let pattern = self.checked_to_wtf8(&pattern)?;
                let flags = self.to_js_string(&flags)?;
                let object = crate::builtins::regexp::new_regexp(self, &pattern, &flags)?;
                self.push(Value::Object(object));
            }
            UsingDisposeInit => {
                // The error state a disposal accumulates into. Uninitialised means "no
                // failure yet"; anything else is the exception being propagated.
                self.push(Value::Uninitialized);
            }
            UsingCheck => {
                // `value -> value, method`: validate and snapshot the disposer now, so a
                // later change to `Symbol.dispose` cannot change what gets called, and so a
                // value that is not disposable fails before the body runs.
                let value = self.pop();
                let method = self.using_method_for(&value, a as u8 == 1)?;
                self.push(value);
                self.push(method);
            }
            UsingDispose => {
                // `error_state -> error_state'`: dispose the variable at `slot` — its value
                // is `slot`, its snapshotted method `slot + 1` — folding any failure into
                // the pending error.
                let slot = self.slot_operand(op, a);
                let error_state = self.pop();
                let merged = self.using_dispose_once(slot, error_state)?;
                self.push(merged);
            }
            UsingDisposeMerge => {
                let new_error = self.pop();
                let error_state = self.pop();
                let merged = self.merge_dispose_error(new_error, error_state);
                self.push(merged);
            }
            UsingDisposeEnd => {
                // A disposal that failed replaces the block's normal completion, so the
                // error state becomes a real throw here rather than at the call site.
                let error_state = self.pop();
                if !matches!(error_state, Value::Uninitialized) {
                    return Err(Signal::Throw(error_state));
                }
            }
            // -- references -------------------------------------------------
            //
            // §6.2.5's Reference, as a value the operand stack can carry. Only emitted
            // where a direct `eval` could declare a shadowing `var` between the read and
            // the store (§13.15.3 resolves the lvalue once), so nothing hot goes through
            // here.
            MakeLocRef | MakeArgRef | MakeVarRefRef | MakeVarRef => {
                let name = self.atom_wtf8(a as usize);
                let target = match op {
                    // A *global*: the name is looked up afresh, because an `eval` earlier in
                    // this very function may already have declared it as a local, and
                    // because an implicit global may not exist at all.
                    MakeVarRef => self.global_reference(&name)?,
                    // A slot. `eval_created_local` is the same override an ordinary
                    // `get_var_ref` makes, so `eval("var x = 9"); x *= (…)` reads the eval's
                    // `x` while `x *= (eval("var x = 2"), 4)` reads the outer one — the
                    // difference is only *when* the reference was taken.
                    // A slot. Three cases, and the first two are easy to confuse:
                    //
                    // * a *local* or *argument* — its cell number is in `loc_cell`/`arg_cell`,
                    //   not the slot itself, and `resolve` has already forced it to be
                    //   captured so a cell exists;
                    // * a *global* reached through the closure table — the cell there is a
                    //   placeholder (`is_global_slot`), so the binding has to be reached by
                    //   name after all;
                    // * anything else in the closure table — a real cell, but a direct `eval`
                    //   may have shadowed the name with a fresh local, and that shadow is what
                    //   an ordinary read would find.
                    MakeVarRefRef if self.is_global_slot(b as usize) => {
                        self.global_reference(&name)?
                    }
                    _ => {
                        let slot = b as usize;
                        let code = self.frame().bytecode.code.clone();
                        let (cell, read_only) = match op {
                            MakeLocRef => (
                                code.loc_cell
                                    .get(slot)
                                    .copied()
                                    .filter(|cell| *cell >= 0)
                                    .and_then(|cell| {
                                        self.frame().cells.get(cell as usize).cloned()
                                    }),
                                code.code.vars.get(slot).is_some_and(|def| def.is_const),
                            ),
                            MakeArgRef => (
                                code.arg_cell
                                    .get(slot)
                                    .copied()
                                    .filter(|cell| *cell >= 0)
                                    .and_then(|cell| {
                                        self.frame().cells.get(cell as usize).cloned()
                                    }),
                                false,
                            ),
                            _ => (
                                self.eval_created_local(slot),
                                code.code
                                    .closure_vars
                                    .get(slot)
                                    .is_some_and(|var| var.is_const),
                            ),
                        };
                        match cell.or_else(|| self.frame().bytecode.env.cells.get(slot).cloned()) {
                            Some(cell) => RefTarget::Cell { cell, read_only },
                            None => {
                                return Err(Signal::Throw(self.make_error(
                                    "InternalError",
                                    "a reference to a slot with no cell",
                                )));
                            }
                        }
                    }
                };
                let object = self.box_alloc(self.try_new_object(None))?;
                object.set_reference(target);
                self.push(Value::Object(object));
            }
            GetRefValue => {
                // `[ref] -> [ref, value]`: the reference stays, exactly like a `get_field2`,
                // so a second half can store through it.
                let reference = self.reference_target(0)?;
                let value = match reference {
                    RefTarget::Cell { cell, .. } => cell.get(),
                    RefTarget::EvalScope { depth, name } => self
                        .eval_scope
                        .iter()
                        .rev()
                        .nth(depth)
                        .and_then(|scope| scope.get(&name))
                        .map(|cell| cell.get())
                        .unwrap_or(Value::Undefined),
                    RefTarget::Property { base, name } => {
                        // An unresolvable reference is a name that is on neither the global
                        // binding table nor the global object, and reading one is a
                        // `ReferenceError` in every mode (§6.2.5.5).
                        if matches!(base, Value::Undefined) {
                            return Err(self.throw_reference(
                                &name
                                    .as_wtf8()
                                    .map(|t| t.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                            ));
                        }
                        self.get_property_key(
                            base.as_object().ok_or_else(|| {
                                self.type_error("a reference base must be an object")
                            })?,
                            &name,
                        )?
                        .unwrap_or(Value::Undefined)
                    }
                };
                self.push(value);
            }
            PutRefValue => {
                // `[ref, value] -> []`.
                let value = self.pop();
                let reference = self.reference_target(0)?;
                self.pop();
                match reference {
                    RefTarget::Cell { cell, read_only } => {
                        // A pinned reference bypasses the resolved-slot forms, which are
                        // where both the dead-zone check and the `const` check live. The
                        // dead zone first: `let x; f = () => x = 1` must throw when the store
                        // happens before the initialiser (`statements/let/*-closure-set-
                        // before-initialization`), and writing `Uninitialized` away silently
                        // made the assignment a no-op that then reported success.
                        if matches!(cell.get(), Value::Uninitialized) {
                            return Err(Signal::Throw(self.make_error(
                                "ReferenceError",
                                "cannot access a binding before initialization",
                            )));
                        }
                        // Then `const`: `"use strict"; (function myfunc(){ myfunc = 1 })()` is
                        // a `TypeError`, and a sloppy store is a silent no-op
                        // (`upstream test_language.js`'s `test_function_expr_name`).
                        if read_only {
                            if self.current_strict() {
                                return Err(Signal::Throw(self.make_error(
                                    "TypeError",
                                    "assignment to a constant variable",
                                )));
                            }
                        } else {
                            cell.set(value);
                        }
                    }
                    RefTarget::EvalScope { depth, name } => {
                        // No longer produced — an eval's own scope is cell-backed now, so a
                        // reference to one is a `RefTarget::Cell`. Kept as a variant so the
                        // published surface does not lose one; a store through it still
                        // follows the same stack.
                        if let Some(cell) = self
                            .eval_scope
                            .iter()
                            .rev()
                            .nth(depth)
                            .and_then(|scope| scope.get_own(&name))
                        {
                            cell.set(value);
                        }
                    }
                    RefTarget::Property { base, name } => {
                        if matches!(base, Value::Undefined) {
                            // Sloppy code creates the global; strict code refuses
                            // (§9.1.1.4.6 `SetMutableBinding` on an unresolvable name).
                            if self.current_strict() {
                                return Err(self.throw_reference(
                                    &name
                                        .as_wtf8()
                                        .map(|t| t.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                ));
                            }
                            let global = self.realm.global.clone();
                            self.set_property_with_key(
                                &global,
                                &name,
                                value,
                                DeleteFailure::Ignore,
                            )?;
                        } else {
                            let object = base.as_object().ok_or_else(|| {
                                self.type_error("a reference base must be an object")
                            })?;
                            // The reference was resolved before the right-hand side ran, and
                            // that side may have **deleted** the binding:
                            // `x = (delete global.x, 2)` must throw in strict code rather
                            // than silently recreate `x`. §9.1.1.4.5 `SetMutableBinding` asks
                            // `HasBinding` first and, in strict code, throws a
                            // `ReferenceError` when the binding is gone
                            // (`assignment-operator-calls-putvalue-lref--rval--1`). Sloppy
                            // code creates the property again, which is what it always did.
                            let exists = self.has_own_or_inherited(object, &name)?;
                            if !exists && self.current_strict() {
                                return Err(self.throw_reference(
                                    &name
                                        .as_wtf8()
                                        .map(|t| t.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                ));
                            }
                            self.set_property_with_key(object, &name, value, DeleteFailure::Throw)?;
                        }
                    }
                }
            }
            UsingDisposeAsync => {
                // `…, error_state -> …, error_state, promise`: the disposer is called here
                // and its result wrapped, so the `await` the compiler emits next is what
                // actually waits. Calling it and dropping the result lost every failure
                // from an `async [Symbol.asyncDispose]` — the rejection had no handler and
                // no path back into the error state
                // (`throws-error-as-is-if-only-one-error-during-disposal`).
                //
                // The error state is **not** popped and pushed back around the call: a
                // disposer that throws *synchronously* (a plain `[Symbol.dispose]` on an
                // `await using` binding does exactly that) would take the state with it,
                // and the pending callback marker that sits above it would be gone too — so
                // the failure skipped its own `using_dispose_merge` and the enclosing
                // region saw the body's error alone
                // (`throws-suppressederror-if-multiple-errors-during-disposal`, whose `_2`
                // is a sync disposer).
                let slot = self.slot_operand(op, a);
                let value = self.get_loc(slot);
                let method = self.get_loc(slot + 1);
                let promise = if value.is_nullish()
                    || matches!(value, Value::Uninitialized)
                    || matches!(method, Value::Undefined | Value::Uninitialized)
                {
                    // Nothing to dispose: `await undefined` is a no-op, as it is in the
                    // reference (`sp[0] = JS_UNDEFINED`).
                    Value::Undefined
                } else {
                    let result = self.call_value(method, value, Vec::new())?;
                    self.promise_resolve_value(result)?
                };
                self.push(promise);
            }
            GetSuper => {
                // `obj -> obj's prototype`: the starting point of a `super` lookup.
                let object = self.pop();
                let proto = match &object {
                    Value::Object(object) => object.proto().map_or(Value::Null, Value::Object),
                    _ => Value::Null,
                };
                self.push(proto);
            }
            GetSuperValue => {
                // `receiver proto key -> value`, searching from `proto` but reporting to
                // `receiver`, which is what `super.g` must do for a getter to see `this`.
                //
                // Three values in, one out: the receiver is *consumed*, not left under the
                // result. Leaving it there was invisible for `super.x` in `return` or
                // statement position (the result is what gets popped) and corrupted the
                // frame everywhere else — `print(super.x)` left the class where the call
                // opcode looks for the receiver and called the class itself.
                let key = self.pop();
                let proto = self.pop();
                let receiver = self.pop();
                let value = self.super_read(&receiver, &proto, &key)?;
                self.push(value);
            }
            PutSuperValue => {
                // `receiver proto key value ->`: a store that starts at `proto` but
                // assigns to `receiver`.
                let value = self.pop();
                let key = self.pop();
                let proto = self.pop();
                let receiver = self.pop();
                self.super_write(&receiver, &proto, &key, value)?;
            }
            DefineClass => {
                // `parent ctor -> ctor proto`: the constructor becomes the class and a
                // fresh prototype object lands on top for the methods to go on.
                let name = self.atom_text(a as usize);
                let (ctor, proto) = self.define_class(&name, b)?;
                self.push(ctor);
                self.push(Value::Object(proto));
            }
            DefineClassComputed => {
                // `parent ctor key -> ctor proto key`: the computed name stays put so
                // `define_field`-style consumers can still read it.
                let key = self.pop();
                let name = self.propkey_of(&key)?.to_string_lossy().into_owned();
                let (ctor, proto) = self.define_class(&name, b)?;
                self.push(ctor);
                self.push(Value::Object(proto));
                self.push(key);
            }
            DefineMethod => {
                let function = self.pop();
                let object = self.pop();
                // The exact key, like `define_field`: a quoted method key may hold an
                // unpaired surrogate, and `{ "\uD800"(){} }` has to define the property
                // that `o["\uD800"]` finds.
                let code = self.frame().bytecode.code.clone();
                let key = code.atom_keys[a as usize].clone();
                // A method's `[[HomeObject]]` is the object it was defined on, which is
                // what `super` inside it resolves against.
                if let (Value::Object(function), Value::Object(object)) = (&function, &object) {
                    function.set_home_object(Some(object.clone()));
                }
                let name = match key.as_wtf8() {
                    Some(text) => text.clone(),
                    // A symbol atom — one of the well-known symbols, which the lexer keeps
                    // as an atom rather than a runtime value. Its name is the bracketed
                    // description, like any other symbol key.
                    None => symbol_key_name(&key),
                };
                self.set_function_name_wtf8(&function, &accessor_prefixed(&name, b));
                if let Some(array) = object.as_object()
                    && !self.prop_alloc(define_function_property(
                        self.heap, array, &key, function, b,
                    ))?
                {
                    return Err(self.type_error("property is not configurable"));
                }
                self.push(object);
            }
            DefineMethodComputed => {
                let function = self.pop();
                let key = self.pop();
                let object = self.pop();
                let key = self.propkey(&key)?;
                // Same `[[HomeObject]]` as `define_method`, and it has to be set *before*
                // the name: `super` inside a computed method resolves through it. Without
                // this, `class B extends A { [k]() { return super.m() } }` read the
                // home object as null and threw.
                if let (Value::Object(function), Value::Object(object)) = (&function, &object) {
                    function.set_home_object(Some(object.clone()));
                }
                // A symbol key names the method `[description]`, or `""` without one —
                // §7.3.24, the same rule [`Interp::function_name_from_key`] applies to
                // `set_name_computed`. Falling back to `to_string` here named every
                // `{ [sym](){} }` method `Symbol()` instead.
                match &key {
                    PropertyKey::Symbol(_) => {
                        // The accessor prefix still applies: `get [Symbol.iterator](){}`
                        // is named `"get [Symbol.iterator]"`.
                        let name = accessor_prefixed(&symbol_key_name(&key), a);
                        self.set_function_name_wtf8(&function, &name);
                    }
                    PropertyKey::String(text) => {
                        let name = accessor_prefixed(text, a);
                        self.set_function_name_wtf8(&function, &name);
                    }
                }
                if let Some(array) = object.as_object()
                    && !self.prop_alloc(define_function_property(
                        self.heap, array, &key, function, a,
                    ))?
                {
                    return Err(self.type_error("property is not configurable"));
                }
                self.push(object);
            }
            SetProto => {
                // `{ __proto__: v }` — §13.2.5.1 step 6: nothing is defined and nothing is
                // changed unless `v` is an object or `null`. A primitive was taken as "no
                // prototype" instead, so `{ __proto__: undefined }` came out with `null`
                // where the answer is an ordinary object
                // (`__proto__-value-non-object`).
                let proto = self.pop();
                let object = self.pop();
                if matches!(proto, Value::Null | Value::Object(_))
                    && let Some(target) = object.as_object()
                {
                    target.set_proto(proto.as_object().cloned());
                }
                self.push(object);
            }
            CopyDataProperties => {
                let exclusion = self.pop();
                let source = self.pop();
                let target = self.peek(0);
                self.copy_properties(&target, &source, &exclusion)?;
                self.push(source);
                self.push(exclusion);
            }
            ToPropkey => {
                // A symbol survives unchanged: this is `ToPropertyKey`, not `ToString`,
                // and stringifying here would turn `{[Symbol("b")]: 2}` into an
                // ordinary `"Symbol(b)"` property.
                let value = self.pop();
                let key = match self.propkey(&value)? {
                    PropertyKey::Symbol(symbol) => Value::Symbol(symbol),
                    PropertyKey::String(text) => self.box_alloc(self.try_string_wtf8(text))?,
                };
                self.push(key);
            }
            SetName => {
                let function = self.peek(0);
                let name = self.atom_wtf8(a as usize);
                self.set_function_name_wtf8(&function, &name);
            }
            SetNameComputed => {
                let key = self.peek(1);
                let function = self.peek(0);
                let name = self.function_name_from_key(&key)?;
                self.set_function_name_wtf8(&function, &name);
            }

            // -- arrays -----------------------------------------------------
            ArrayFrom => {
                let count = a as usize;
                let elements = self.pop_n(count)?;
                let array = self.box_alloc(self.try_new_array(elements))?;
                self.push(Value::Object(array));
            }
            Append => {
                // `array index iterable -> array new_index`
                let iterable = self.pop();
                self.pop();
                let array = self.peek(0);
                let added = self.append_enumerate(&array, &iterable)?;
                self.push(Value::Int(added));
            }

            // -- iteration --------------------------------------------------
            ForInStart => {
                let value = self.pop();
                // §14.7.5.6 `ForIn/OfHeadEvaluation` step 5: `ToObject(exprValue)`. Without
                // it a *primitive* string enumerated nothing at all — the index properties
                // it should report live on the boxed wrapper, not in a table the raw
                // primitive has — so `for (var k in "ab")` ran zero iterations instead of
                // yielding `"0"` and `"1"` (`staging/sm/statements/
                // for-inof-name-iteration-expression-contains-index-string`).
                // `undefined`/`null` are handled by step 3, which returns before the
                // conversion: the loop body is simply never entered.
                let record = if value.is_nullish() {
                    None
                } else {
                    let object = self.object_from(&value)?;
                    Some(self.for_in_record(&Value::Object(object))?)
                };
                let record = match record {
                    Some(record) => record,
                    // A record with no keys: one `for_in_next` reports done.
                    None => self.box_alloc(self.try_new_object(None))?,
                };
                self.push(Value::Object(record));
            }
            ForInNext => {
                // `record -> record key done`. The flag is *done*, not "found":
                // the compiler tests it with `if_false` to jump back into the body,
                // so reporting `true` while keys remain would end the loop at once.
                let record = self.peek(0);
                match self.for_in_advance(&record)? {
                    Some(key) => {
                        let text = self.box_alloc(self.try_string(key))?;
                        self.push(text);
                        self.push(Value::Bool(false));
                    }
                    None => {
                        self.push(Value::Undefined);
                        self.push(Value::Bool(true));
                    }
                }
            }
            ForOfStart => {
                let value = self.pop();
                let iterator = self.get_iterator(&value)?;
                self.push(iterator.object);
                self.push(iterator.next);
                self.push(Value::CatchOffset(0));
            }
            ForOfNext => {
                // `iter next catch_offset -> iter next catch_offset value done`.
                //
                // The operand is how many values sit *above* the iterator triple: a
                // destructuring rest element keeps its target array and running index
                // there while draining the iterator, so the triple is not at the top.
                let extra = a as usize;
                let iterator_slot = 2 + extra;
                // An exhausted iterator is replaced by `undefined` (see below), so a
                // second step must not call `next` again — `Array.from` and a
                // destructuring pattern both keep stepping past the end.
                let stepped = if matches!(self.peek(iterator_slot), Value::Undefined) {
                    Ok((Value::Undefined, true))
                } else {
                    let iterator = Iterator {
                        object: self.peek(iterator_slot),
                        next: self.peek(1 + extra),
                    };
                    self.iterator_step(&iterator)
                };
                let (value, done) = match stepped {
                    Ok(stepped) => stepped,
                    Err(signal) => {
                        // An exception from `next()` is not an abrupt completion of the
                        // *body*, so §7.4.6 does not apply and the iterator must not be
                        // closed: `[ , ] = iterable` with a throwing `next` expects
                        // `returnCount === 0`. Clearing the slot is how the reference says
                        // so (`js_for_of_next`: `sp[offset] = JS_UNDEFINED` before it
                        // returns -1), and it is also what makes the destructor below — the
                        // exception path's `catch_offset 0` close — a no-op here.
                        self.clear_iterator_slot(iterator_slot);
                        return Err(signal);
                    }
                };
                if done {
                    // The result's `value` is meaningless once the iterator is done:
                    // `function* g(){ return 0 } var [x] = g()` leaves `x` undefined
                    // rather than binding the generator's return value.
                    let top = self.values.len() - 1 - iterator_slot;
                    self.values[top] = Value::Undefined;
                    self.push(Value::Undefined);
                    self.push(Value::Bool(true));
                } else {
                    self.push(value);
                    self.push(Value::Bool(false));
                }
            }
            IteratorNext => {
                // `iter next catch val -> iter next catch val'`: replace the argument with
                // the result of `next(val)`. The triple below stays put, which is why the
                // three instructions of the `yield*` loop all address the stack the same way.
                let value = self.pop();
                let object = self.peek(2);
                let next = self.peek(1);
                let result = self.call_value(next, object, vec![value])?;
                self.push(result);
            }
            IteratorCall => {
                // `iter next catch val -> iter next catch val' flag`.
                //
                // Bit 0 picks `.throw` over `.return`, bit 1 calls it with no argument.
                // The flag is `true` when the method was missing, which is how the
                // caller learns that the inner iterator cannot take part in the
                // unwinding.
                let value = self.pop();
                let object = self.peek(2);
                let key = if a & 1 != 0 { "throw" } else { "return" };
                let method = self.read_field(&object, key)?;
                if matches!(method, Value::Undefined | Value::Null) {
                    self.push(value);
                    self.push(Value::Bool(true));
                } else {
                    let argument = if a & 2 != 0 { Vec::new() } else { vec![value] };
                    let result = self.call_value(method, object, argument)?;
                    self.push(result);
                    self.push(Value::Bool(false));
                }
            }
            IteratorCheckObject => {
                if !matches!(self.peek(0), Value::Object(_)) {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "iterator must return an object"),
                    ));
                }
            }
            IteratorClose => {
                // `iter_obj next catch_offset ->`: abandon a `for of` loop, which means
                // calling the iterator's `return` so it can release whatever it holds.
                //
                // The catch offset goes first, so an exception from `return` is not caught
                // by the loop being abandoned. This used to pop the three operands and call
                // nothing at all, which made `break` out of a `for of` invisible to an
                // iterator with a `return` method.
                self.pop();
                self.pop();
                let iterator = self.pop();
                if !matches!(iterator, Value::Undefined) {
                    let method = self.read_field(&iterator, "return")?;
                    if !matches!(method, Value::Undefined | Value::Null) {
                        let result = self.call_value(method, iterator.clone(), Vec::new())?;
                        // §7.4.6: a `return` that answers a non-object is a TypeError.
                        if !matches!(result, Value::Object(_)) {
                            return Err(Signal::Throw(
                                self.make_error("TypeError", "iterator must return an object"),
                            ));
                        }
                    }
                }
            }
            Import | ImportDefer | ImportSource => {
                // `import(specifier, options)`: the options slot is on top. Both are
                // `GetValue`-ed by the compiler, which is why this pops values rather than
                // references — and why the validation of `options` (§13.3.10.1 step 10)
                // happens inside `dynamic_import`, where its failures can be turned into a
                // rejection instead of a throw.
                //
                // The proposal forms have the same stack shape and no options bag: the
                // compiler pushes a literal `undefined`, and the phase is the opcode.
                let phase = match op {
                    ImportDefer => js_parse::ast::ImportPhase::Defer,
                    ImportSource => js_parse::ast::ImportPhase::Source,
                    _ => js_parse::ast::ImportPhase::Evaluation,
                };
                let options = self.pop();
                let specifier = self.pop();
                let promise = self.dynamic_import(specifier, options, phase)?;
                self.push(promise);
            }
            ForAwaitOfStart => {
                // Same triple as `for of`, but from `Symbol.asyncIterator` with a
                // `Symbol.iterator` fallback.
                let value = self.pop();
                let iterator = self.get_async_iterator(&value)?;
                self.push(iterator.object);
                self.push(iterator.next);
                self.push(Value::CatchOffset(0));
            }
            ForAwaitOfNext => {
                // `for await` steps the iterator and leaves the *result* wrapped in a
                // promise, so the `await` the compiler emits right after this can suspend
                // on it. Unwrapping happens in `iterator_get_value_done`.
                let extra = a as usize;
                let iterator_slot = 2 + extra;
                // The enumerator marker is **disabled for the step**, and
                // `iterator_get_value_done` puts it back once the result has survived the
                // awaiting. Both halves are load-bearing for the async case:
                //
                // * a rejection is not "the body threw", so the loop must not close the
                //   iterator *again* — the wrapper already did;
                // * but until the result arrives the record is live, so a later failure
                //   still has to close it.
                //
                // The reference says the same in one line each
                // (`js_for_await_of_next`: `sp[-1] = JS_UNDEFINED; /* disable the catch
                // offset so that exceptions do not close the iterator */`).
                self.clear_iterator_slot(extra);
                let result = if matches!(self.peek(iterator_slot), Value::Undefined) {
                    Value::Undefined
                } else {
                    let iterator = Iterator {
                        object: self.peek(iterator_slot),
                        next: self.peek(1 + extra),
                    };
                    let next = iterator.next.clone();
                    self.call_value(next, iterator.object, Vec::new())?
                };
                // The **raw** result, not a promise wrapped around it: the `await` the
                // compiler emits next is `PromiseResolve(%Promise%, result)` itself, and
                // doing the resolution here *and* there read the value's `constructor`
                // twice — once for the wrapper, once for the await
                // (`for-await-of/ticks-with-…-constructor-lookup` counts exactly that).
                self.push(result);
            }
            IteratorGetValueDone => {
                // `result -> value done`. A missing result object means the iterator was
                // already exhausted, which the loop treats as `done`.
                let result = self.pop();
                // Re-arm the marker `for_await_of_next` disabled; the step got this far, so
                // from here on the record is closeable again.
                {
                    let depth = self.stack().len();
                    if depth >= 2 {
                        let index = self.values.len() - 1;
                        self.values[index] = Value::CatchOffset(0);
                    }
                }
                let done = match &result {
                    Value::Object(object) => self
                        .get_property(object, "done")?
                        .is_some_and(|value| value.to_boolean()),
                    _ => true,
                };
                if done {
                    // Clear the iterator object so the `iterator_close` the loop emits on
                    // its way out has nothing to close: `AsyncIteratorClose` must *not* run
                    // on normal completion, and this is where a normal completion is
                    // recognised — the same trick `for_of_next` uses, which also replaces
                    // the slot with `undefined`.
                    //
                    // The layout is fixed because only `for await` emits this opcode:
                    // `iter next catch [result]`, so the iterator is three below the top.
                    let depth = self.stack().len();
                    if depth >= 3 {
                        let index = self.values.len() - 3;
                        self.values[index] = Value::Undefined;
                    }
                    self.push(Value::Undefined);
                    self.push(Value::Bool(true));
                } else {
                    let Value::Object(object) = &result else {
                        self.push(Value::Undefined);
                        self.push(Value::Bool(true));
                        return Ok(Step::Continue);
                    };
                    let value = self
                        .get_property(object, "value")?
                        .unwrap_or(Value::Undefined);
                    self.push(value);
                    self.push(Value::Bool(false));
                }
            }

            Delete => {
                // `delete obj[key]`, where the key was just pushed. Deleting an array
                // index leaves a *hole* rather than closing the gap, and a
                // non-configurable property answers `false` and stays.
                let key = self.pop();
                let target = self.pop();
                let key = self.propkey(&key)?;
                let text_label = key.as_str().unwrap_or("").to_string();
                let deleted = match &target {
                    Value::Object(object) => {
                        let object = object.clone();
                        self.delete_property_key(&object, &key)?
                    }
                    // A string's `length` and its index properties are
                    // non-configurable, so deleting one answers `false`.
                    Value::String(text) => {
                        !(text_label == "length"
                            || array_index(&text_label)
                                .is_some_and(|index| (index as usize) < text.utf16_len()))
                    }
                    // "delete null.a" is a TypeError, not a no-op: the operator needs an
                    // object to delete from, and only a *boxable* primitive has one.
                    Value::Undefined | Value::Null => {
                        return Err(Signal::Throw(
                            self.make_error("TypeError", "cannot convert to object"),
                        ));
                    }
                    // Any other primitive has no own properties; deleting nothing
                    // succeeds.
                    _ => true,
                };
                // §13.5.1.2: in strict mode a `delete` that answers `false` is a
                // `TypeError` rather than a `false` result. Sloppy mode silently reports
                // the refusal, which is why the same statement throws here but not there.
                if !deleted && self.current_strict() {
                    return Err(Signal::Throw(
                        self.make_error("TypeError", "cannot delete property"),
                    ));
                }
                self.push(Value::Bool(deleted));
            }

            // -- exceptions and bookkeeping ---------------------------------
            Fclosure | Fclosure8 => {
                let value = self.closure(a as usize)?;
                self.push(value);
            }

            other => {
                let name = other.info().name;
                return Err(Signal::Throw(self.make_error(
                    "InternalError",
                    &format!("{name} is not implemented yet"),
                )));
            }
        }
        Ok(Step::Continue)
    }

    // -- operand helpers ----------------------------------------------------

    /// The slot index an operand names, taking short forms into account.
    fn slot_operand(&self, op: Opcode, a: u32) -> usize {
        use Opcode::*;
        match op {
            GetLoc0 | PutLoc0 | SetLoc0 | GetArg0 | PutArg0 | SetArg0 | GetVarRef0 | PutVarRef0
            | SetVarRef0 => 0,
            GetLoc1 | PutLoc1 | SetLoc1 | GetArg1 | PutArg1 | SetArg1 | GetVarRef1 | PutVarRef1
            | SetVarRef1 => 1,
            GetLoc2 | PutLoc2 | SetLoc2 | GetArg2 | PutArg2 | SetArg2 | GetVarRef2 | PutVarRef2
            | SetVarRef2 => 2,
            GetLoc3 | PutLoc3 | SetLoc3 | GetArg3 | PutArg3 | SetArg3 | GetVarRef3 | PutVarRef3
            | SetVarRef3 => 3,
            _ => a as usize,
        }
    }

    /// The argument count of a call, taking `call0`…`call3` into account.
    fn argc_operand(&self, op: Opcode, a: u32) -> usize {
        use Opcode::*;
        match op {
            Call0 => 0,
            Call1 => 1,
            Call2 => 2,
            Call3 => 3,
            _ => a as usize,
        }
    }

    /// The atom's name as a property key.
    ///
    /// A `PropertyKey` rather than a `String` because that is what every caller needs, and
    /// because `Wtf8` is reference-counted: building the key is a refcount bump, while
    /// `String::clone` was a heap allocation and a copy — per property access.
    /// The atom at `index`, as a property key.
    ///
    /// Clones out of the prebuilt table, which is an `Rc` bump. Building the key here
    /// instead — as this used to — ran `Wtf8::from_rc_str`, and that *allocates*: it
    /// makes a fresh `Rc<[u8]>` and copies the bytes. A `malloc` per property read was
    /// 5.3% of `property:monomorphic`.
    /// The atom's text, exactly — including an unpaired surrogate.
    ///
    /// Used wherever the atom *is* a string value the script can observe: `push_atom_value`
    /// for a literal, `add_atom_loc` for string concatenation, and `set_name`. The lossy
    /// `atom_text` below is for the other kind of use, where the atom is a key in the
    /// engine's own tables.
    fn atom_wtf8(&self, index: usize) -> crate::value::Wtf8 {
        self.frame()
            .bytecode
            .code
            .code
            .atoms
            .get(index)
            .map(|atom| match atom {
                Atom::Str(text) => text.clone(),
                Atom::Index(value) => crate::value::Wtf8::new(value.to_string()),
                // `JS_ATOM_NULL`: no name, and the opcodes that take one never read it.
                Atom::Null => crate::value::Wtf8::new(String::new()),
            })
            .unwrap_or_default()
    }

    fn atom_text(&self, index: usize) -> String {
        self.frame()
            .bytecode
            .code
            .code
            .atoms
            .get(index)
            .map(|atom| match atom {
                // Lossy on purpose: these callers put the atom in a `HashMap<String, _>` or
                // compare it to an identifier, and a surrogate-bearing name is reachable
                // through `atom_wtf8` where it matters.
                Atom::Str(text) => text.to_string_lossy().into_owned(),
                Atom::Index(value) => value.to_string(),
                // `JS_ATOM_NULL`: no name. The opcodes that take one (the generic
                // `throw_error`, `delete super.x`) never read it.
                Atom::Null => String::new(),
            })
            .unwrap_or_default()
    }

    fn constant(&mut self, index: usize) -> JsResult<Value> {
        let constant = self.frame().bytecode.code.code.cpool.get(index).cloned();
        Ok(match &constant {
            Some(Constant::Number(number)) => Value::Float(*number),
            Some(Constant::String(text)) => self.box_alloc(self.try_string_wtf8(text.clone()))?,
            Some(Constant::BigInt { digits, radix }) => {
                match crate::bigint::BigInt::from_radix(digits, *radix) {
                    Some(big) => self.box_alloc(self.try_bigint(big))?,
                    // A literal the parser accepted is always parseable; a failure here
                    // would be a compiler bug, so it reads as an `InternalError`.
                    None => {
                        return Err(Signal::Throw(
                            self.make_error("InternalError", "unparseable bigint literal"),
                        ));
                    }
                }
            }
            Some(Constant::Function(_)) => {
                return Err(Signal::Throw(
                    self.make_error("InternalError", "a bare function constant"),
                ));
            }
            // A tagged template's call site: a frozen array of the cooked chunks with a
            // frozen `raw` array beside it, which is what `String.raw` reads back.
            //
            // §13.2.8.1 caches it on the realm: `runTemplate()` called twice must hand the
            // tag the *same* object, and only a registry gives that. The site is
            // (code object, constant index) — see [`Realm::template_map`].
            Some(Constant::Template { site, cooked, raw }) => {
                // Weakly held, and reaped when the map gets crowded: a program that calls
                // `eval` with a tagged template in a loop compiles a fresh site each time,
                // and keeping a strong handle would grow this map without bound. Losing an
                // expired entry costs nothing — nothing is using the object it named.
                if let Some(cached) = self
                    .realm
                    .template_map
                    .get(site)
                    .and_then(|weak| weak.upgrade())
                {
                    return Ok(Value::Object(cached));
                }
                let mut cooked_values: Vec<Value> = Vec::new();
                for chunk in cooked.iter() {
                    let value = match chunk {
                        Some(text) => self.box_alloc(self.try_string_wtf8(text.clone()))?,
                        None => Value::Undefined,
                    };
                    cooked_values.push(value);
                }
                let mut raw_values: Vec<Value> = Vec::new();
                for text in raw.iter() {
                    let value = self.box_alloc(self.try_string(text.clone()))?;
                    raw_values.push(value);
                }
                let raw_array = self.box_alloc(self.try_new_array(raw_values))?;
                let template = self.box_alloc(self.try_new_array(cooked_values))?;
                template.define(
                    "raw",
                    Property::with_attributes(Value::Object(raw_array.clone()), false, false),
                );
                // `SetIntegrityLevel(…, frozen)`, not just a refusal of new properties: the
                // template object's indices have to be non-writable and non-configurable, and
                // so does `length`. `set_extensible(false)` alone left every index writable,
                // which is what `template-object` checks with `verifyProperty`.
                // An array of template strings cannot be a proxy, so neither call can be
                // refused — `freeze_object` is `?` rather than best-effort on purpose.
                crate::builtins::object::freeze_object(self, &raw_array)?;
                crate::builtins::object::freeze_object(self, &template)?;
                if self.realm.template_map.len() > 256 {
                    self.realm
                        .template_map
                        .retain(|_, weak| weak.upgrade().is_some());
                }
                self.realm.template_map.insert(*site, template.downgrade());
                Value::Object(template)
            }
            _ => Value::Undefined,
        })
    }

    /// The reference cell a closure-variable slot names.
    ///
    /// Two kinds of binding share this addressing: a genuine closure variable
    /// (captured from an enclosing function) lives in this frame's environment,
    /// while a *declared global* lives in the realm so that a script, a function
    /// declaration and their uses all see one binding. A plain `Global` — an
    /// undeclared name that may be satisfied by the global object — has no cell at
    /// all, which is how `typeof x` still works for a name that does not exist.
    /// The reference cell a closure-variable slot names.
    ///
    /// The environment is resolved once, when the closure is built, and this is
    /// just the lookup afterwards. A *declared global* is in there too, pointing at
    /// the realm's cell, so a script, a hoisted function declaration and their uses
    /// all share one binding. A plain `Global` — a name the script never declared —
    /// is read and written through `get_var`/`put_var` by name instead, which is
    /// what lets the global object satisfy it.
    fn var_ref_cell(&self, slot: usize) -> Option<Gc<Cell>> {
        self.frame().bytecode.env.cells.get(slot).cloned()
    }

    /// Whether `slot` refers to a global binding through the reference table.
    ///
    /// A global's cell in the closure environment only exists so the slot has
    /// something to point at; the binding itself lives on the global object (a `var`)
    /// or in the realm's lexical table (a `let`). Reads and writes therefore have to
    /// be routed, not performed on the placeholder.
    fn is_global_slot(&self, slot: usize) -> bool {
        self.frame()
            .bytecode
            .code
            .code
            .closure_vars
            .get(slot)
            .is_some_and(|c| {
                // A module's declarations and imports are *not* globals: their cells are
                // the module environment's, filled by the host, so the placeholder routing
                // must not apply to them.
                matches!(
                    c.closure_type,
                    ClosureType::GlobalDecl | ClosureType::Global | ClosureType::GlobalRef
                )
            })
    }

    fn cell_value(&mut self, slot: usize) -> JsResult<Value> {
        if self.is_global_slot(slot) {
            return self.get_global(slot);
        }
        Ok(self
            .var_ref_cell(slot)
            .map(|cell| cell.get())
            .unwrap_or(Value::Undefined))
    }

    fn set_cell(&mut self, slot: usize, value: Value) -> JsResult<()> {
        // A function declaration is hoisted by storing into a global reference before
        // the body runs, so this path is also what puts it on the global object.
        if self.is_global_slot(slot) {
            return self.put_global(slot, value);
        }
        if let Some(cell) = self.var_ref_cell(slot) {
            cell.set(value);
        }
        Ok(())
    }

    // -- closures -----------------------------------------------------------

    /// Build the closure for the function constant `index`.
    ///
    /// Every entry in the child's closure table names where its binding lives in
    /// *this* frame: a local or argument slot that was marked captured, or a cell
    /// this frame is itself holding. That is how a variable three functions deep
    /// stays one binding.
    fn closure(&mut self, index: usize) -> JsResult<Value> {
        let Some(Constant::Function(function)) =
            self.frame().bytecode.code.code.cpool.get(index).cloned()
        else {
            return Err(Signal::Throw(
                self.make_error("InternalError", "fclosure of a non-function"),
            ));
        };
        let mut cells = self.try_vec_alloc(function.closure_vars.len())?;
        for closure_var in &function.closure_vars {
            let cell = match closure_var.closure_type {
                ClosureType::Arg => {
                    let slot = closure_var.var_idx as usize;
                    self.frame()
                        .bytecode
                        .code
                        .arg_cell
                        .get(slot)
                        .copied()
                        .unwrap_or(-1)
                }
                ClosureType::Local => {
                    let slot = closure_var.var_idx as usize;
                    self.frame()
                        .bytecode
                        .code
                        .loc_cell
                        .get(slot)
                        .copied()
                        .unwrap_or(-1)
                }
                ClosureType::Ref | ClosureType::GlobalRef => {
                    // A `Ref` names a cell in this frame's own closure table; a
                    // `GlobalRef` also starts there, then resolves by name below.
                    let slot = closure_var.var_idx as usize;
                    if let Some(cell) = self.frame().bytecode.env.cells.get(slot) {
                        cells.push(cell.clone());
                        continue;
                    }
                    -1
                }
                _ => -1,
            };
            if cell >= 0 {
                let cell = self.frame().cells[cell as usize].clone();
                cells.push(cell);
                continue;
            }
            // A global: the cell is created on demand and shared through the realm,
            // so every function sees one binding.
            let name = closure_var.name.clone();
            let cell = match self.realm.globals.get(&name) {
                Some(cell) => cell.clone(),
                None => {
                    let cell = self.box_alloc(self.try_new_cell(Value::Undefined))?;
                    self.realm.globals.insert(name.clone(), cell.clone());
                    cell
                }
            };
            cells.push(cell);
        }
        let name = function.name.clone();
        // `.length` is the arity before any default or rest parameter, not the number
        // of slots a pattern parameter needs.
        let length = function.defined_args;
        // `[[Construct]]` per §10.2.1: an ordinary function has it, a generator, an async
        // function and an arrow function do not. A *method* also does not, but that is not
        // known here — the method is marked when the `[[HomeObject]]` is attached (see
        // `set_home_object`), which is the moment it becomes a method.
        let function_kind = function.kind;
        let constructible =
            !function.is_arrow && function_kind == js_compile::bytecode::FunctionKind::Normal;
        let code = self.box_alloc(Gc::try_new(self.heap, CompiledCode::new(*function)))?;
        // A closure built inside an `eval` inherits the eval's view of the enclosing
        // bindings, so it can still read them once the eval has returned.
        let eval_scope = self
            .active_eval_scope
            .clone()
            .or_else(|| self.frame().bytecode.env.eval_scope.clone());
        // A closure sees the variables a direct `eval` declared in the frame it was
        // created in — the ones declared before *and after* it, so the same object is
        // shared; only the phase bounds which of them are visible.
        let local_vars = self.visible_local_vars().map(|(vars, _)| vars);
        let local_phase = if self.in_parameter_list() { 0 } else { 1 };
        let env = self.box_alloc(Gc::try_new(
            self.heap,
            ClosureEnv {
                cells,
                eval_scope,
                local_vars,
                local_phase,
            },
        ))?;
        // A generator or async function inherits from `%GeneratorFunction.prototype%` or
        // `%AsyncFunction.prototype%`, not straight from `Function.prototype`. That link is
        // the only thing that carries `Symbol.toStringTag`, so without it
        // `delete g.constructor.prototype[Symbol.toStringTag]` has nothing to delete and
        // `Object.prototype.toString` keeps reporting `GeneratorFunction`.
        let proto = match function_kind {
            js_compile::bytecode::FunctionKind::AsyncGenerator => self
                .realm
                .async_generator_function_proto
                .clone()
                .or_else(|| self.realm.function_proto.clone().into()),
            js_compile::bytecode::FunctionKind::Generator => self
                .realm
                .generator_function_proto
                .clone()
                .or_else(|| self.realm.function_proto.clone().into()),
            js_compile::bytecode::FunctionKind::Async => self
                .realm
                .async_function_proto
                .clone()
                .or_else(|| self.realm.function_proto.clone().into()),
            js_compile::bytecode::FunctionKind::Normal => self.realm.function_proto.clone().into(),
        };
        let object = JsObject::function(
            self.heap,
            proto,
            Callable::Bytecode(
                self.box_alloc(Gc::try_new(self.heap, BytecodeFunction { code, env }))?,
            ),
        );
        object.set_constructible(constructible);
        object.define(
            "length",
            Property::name_or_length(Value::Int(length as i32)),
        );
        // Defined even when empty: `(function(){}).name` is `""`, not absent, and a test
        // that checks the own-property descriptor fails if the property is missing.
        object.define(
            "name",
            Property::name_or_length(self.box_alloc(self.try_string(name))?),
        );
        // Only a function that can be constructed has a `prototype`: §10.2.5 makes it
        // when `[[Construct]]` is created, so an async function and an arrow function have
        // none of their own. Installing it unconditionally gave `Array.fromAsync` (an async
        // function) an own `prototype` property, which `builtin.js` checks for absence.
        //
        // A **generator** function is the exception that is not constructible: it still
        // gets a `prototype` field, because that object is what a generator *instance*
        // inherits from (§27.3.3.1 via `OrdinaryCreateFromConstructor`). Leaving it off
        // made `function* g(){}; g.prototype` `undefined` and every generator share
        // `%GeneratorPrototype%` as its direct prototype.
        if constructible {
            self.install_function_prototype(&object);
        } else if matches!(
            function_kind,
            js_compile::bytecode::FunctionKind::Generator
                | js_compile::bytecode::FunctionKind::AsyncGenerator
        ) {
            let parent = if function_kind == js_compile::bytecode::FunctionKind::Generator {
                self.realm.generator_proto.clone()
            } else {
                self.realm
                    .async_generator_proto
                    .clone()
                    .unwrap_or_else(|| self.realm.generator_proto.clone())
            };
            self.install_generator_prototype(&object, parent);
        }
        Ok(Value::Object(object))
    }

    // -- conversions used by the operators ----------------------------------

    fn numeric_of(&mut self, value: Value) -> JsResult<Value> {
        // `+x` is `ToNumber`, which for a string parses it and for an object runs
        // `ToPrimitive` first. Returning a string unchanged would let `+"1"` stay a
        // string, which then behaves differently in every later comparison.
        match value {
            Value::Int(_) | Value::Float(_) => Ok(value),
            other => Ok(Value::Float(self.to_js_number(&other)?)),
        }
    }

    /// `++`/`--`, which step a bigint by `1n` and everything else by `1`.
    ///
    /// Returns the *converted* old value and the new one, because the two callers need
    /// different halves: `++x` yields the new value, while `x++` yields the old one and
    /// still stores the new. The old value is `ToNumeric(x)`, not `x` — `a.x++` where
    /// `a.x` is `true` evaluates to `1`, so returning the raw operand handed back a
    /// boolean.
    ///
    /// A bigint stays a bigint here: `ToNumeric` keeps the type, so routing `i++` through
    /// the number path turned it into `NaN`, and every `for (i = 0n; i < n; i++)` loop in
    /// a bigint algorithm then ran exactly once.
    fn advance_numeric(&mut self, value: Value, up: bool) -> JsResult<(Value, Value)> {
        if let Value::BigInt(big) = &value {
            let one = crate::bigint::BigInt::from_i64(1);
            let next = if up { big.add(&one) } else { big.sub(&one) };
            return Ok((value, self.box_alloc(self.try_bigint(next))?));
        }
        let old = self.numeric_operand(value)?;
        if let Value::BigInt(big) = &old {
            let one = crate::bigint::BigInt::from_i64(1);
            let next = if up { big.add(&one) } else { big.sub(&one) };
            return Ok((old, self.box_alloc(self.try_bigint(next))?));
        }
        let new = if up {
            increment(old.clone())
        } else {
            decrement(old.clone())
        };
        Ok((old, new))
    }

    /// `ToNumeric` for a unary or update operand: `ToPrimitive(number)`, then either branch.
    ///
    /// The unary operators are defined on `Numeric`, not on `Number`: `-x` and `~x` are
    /// `Numeric::unaryMinus`/`bitwiseNOT`, which a bigint answers exactly. [`Interp::numeric`]
    /// is `ToNumber` and collapses a bigint to a float, so an operand that is a *wrapper
    /// object* — `-Object(5n)` — lost its bigint-ness before the operator ever saw it and
    /// raised "cannot convert bigint to number". A primitive bigint never took that path
    /// (`Neg`/`Not` matched `Value::BigInt` first), which is why only the boxed form broke.
    fn numeric_operand(&mut self, value: Value) -> JsResult<Value> {
        let primitive = match value {
            Value::Int(_) | Value::Float(_) | Value::BigInt(_) => value,
            other => self.to_primitive(other, Hint::Number)?,
        };
        match primitive {
            Value::BigInt(_) => Ok(primitive),
            other => self.numeric(other),
        }
    }

    fn numeric(&mut self, value: Value) -> JsResult<Value> {
        // `ToNumber` on an object runs `ToPrimitive` first, which is how
        // `2 * {valueOf(){return 3}}` sees the 3 — and how a `valueOf` that throws is
        // heard at all. Reading the object's own tag instead (`other.to_number()`)
        // turned the whole operand into `NaN` and swallowed the exception.
        match value {
            Value::Int(_) | Value::Float(_) => Ok(value),
            other => Ok(Value::Float(self.to_js_number(&other)?)),
        }
    }

    /// The operand of a `BigInt` operation, or the `TypeError` that mixing raises.
    fn bigint_operand(&self, value: &Value) -> JsResult<crate::bigint::BigInt> {
        match value {
            Value::BigInt(big) => Ok((**big).clone()),
            // The reference words this the same way for every operator, so a failing
            // script reads identically; the operator itself adds nothing a caller can use.
            _ => Err(Signal::Throw(
                self.make_error("TypeError", "cannot convert bigint to number"),
            )),
        }
    }

    /// Arithmetic where at least one operand is a `BigInt`.
    ///
    /// The two numeric types never mix, so a bigint paired with anything else is an error
    /// rather than a conversion: `1n + 1` throws, and so does `1n < 1` only in the sense
    /// that the relational operators handle it separately.
    fn bigint_arithmetic(&mut self, op: Opcode, left: Value, right: Value) -> JsResult<Value> {
        use Opcode::*;
        let a = self.bigint_operand(&left)?;
        let b = self.bigint_operand(&right)?;
        let result = match op {
            Add => a.add(&b),
            Sub => a.sub(&b),
            Mul => a.mul(&b),
            Div | Mod => {
                let Some((quotient, remainder)) = a.div_rem(&b) else {
                    return Err(Signal::Throw(
                        self.make_error("RangeError", "division by zero"),
                    ));
                };
                if op == Div { quotient } else { remainder }
            }
            Pow => {
                let Some(value) = a.pow(&b) else {
                    return Err(Signal::Throw(self.make_error(
                        "RangeError",
                        "BigInt exponent must be non-negative and not absurdly large",
                    )));
                };
                value
            }
            And => a.bitand(&b),
            Or => a.bitor(&b),
            Xor => a.bitxor(&b),
            Shl | Sar => {
                // Both `<<` and `>>` are `BigInt::leftShift(x, y)` — `signedRightShift(x, y)`
                // is *defined* as `leftShift(x, -y)` — and `leftShift` reverses direction
                // for a negative `y` rather than refusing it: `5n >> -1n` is `10n` and
                // `-5n << -1n` is `-3n` (floor division, so it is not `-2n`).
                //
                // Refusing a negative count here was answering
                // "BigInt shift count must be non-negative", a `RangeError` the spec has no
                // such rule for; the *only* bound on a bigint shift is allocation.
                let Some(count) = b.to_i64() else {
                    // A count outside `i64` is at least `2^63` in magnitude, so the
                    // effective direction decides everything: shifting left is
                    // unallocatable, shifting right flushes to `0` or `-1`.
                    let effective_left = (op == Shl) != b.is_negative();
                    if effective_left {
                        return Err(Signal::Throw(
                            self.make_error("RangeError", "BigInt is too large to allocate"),
                        ));
                    }
                    return self.box_alloc(self.try_bigint(if a.is_negative() {
                        crate::bigint::BigInt::from_i64(-1)
                    } else {
                        crate::bigint::BigInt::zero()
                    }));
                };
                let (left, magnitude) = if count < 0 {
                    (op == Sar, count.unsigned_abs())
                } else {
                    (op == Shl, count as u64)
                };
                if left {
                    let Some(shifted) = a.shl_checked(magnitude) else {
                        return Err(Signal::Throw(
                            self.make_error("RangeError", "BigInt is too large to allocate"),
                        ));
                    };
                    shifted
                } else {
                    a.shr(magnitude)
                }
            }
            // `>>>` is defined only for 32-bit integers, so a bigint has no unsigned shift.
            _ => {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    "BigInts have no unsigned right shift, use >> instead",
                )));
            }
        };
        self.box_alloc(self.try_bigint(result))
    }

    /// `<`, `<=`, `>`, `>=`, which accept a `BigInt` and a Number alongside each other.
    ///
    /// Unlike arithmetic, relation is defined across the two numeric types: the comparison
    /// is on the mathematical values, and nothing is rounded first.
    /// `<`, `<=`, `>`, `>=`.
    ///
    /// Both operands go through `ToPrimitive` **before** the comparison, which is what
    /// makes `0 < {valueOf: () => 2}` true and what makes `{valueOf(){throw}} < 1` throw.
    /// It is a `?`-returning function for exactly that reason: an object operand can run
    /// script, and script can throw. The old version compared `to_number` of the raw
    /// values, which answered `false` for every object instead of calling `valueOf` —
    /// a wrong answer, and one that `for (i = 0; i < obj; i++)` turned into a loop that
    /// never ran.
    fn relational(&mut self, op: Opcode, left: Value, right: Value) -> JsResult<Value> {
        // The hot arm first: `i < n` with both sides already integers. No conversion, no
        // call, nothing that can throw.
        if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
            let ordering = Some(left.cmp(right));
            return Ok(ordering_answer(op, ordering));
        }
        // Anything that can run script has to be converted first, in this order.
        let (left, right) = if matches!(left, Value::Object(_)) || matches!(right, Value::Object(_))
        {
            (
                self.to_primitive(left, Hint::Number)?,
                self.to_primitive(right, Hint::Number)?,
            )
        } else {
            (left, right)
        };
        let ordering = match (&left, &right) {
            // The loop condition `i < n` is integer against integer, and it runs once
            // per iteration of every loop in every program. Without this arm it took the
            // `to_number` path twice, which is a `match` plus a conversion each.
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            // **Code unit** order, not code point order. They differ exactly where a
            // surrogate pair meets a BMP character above U+E000: `"\uDC00" > "\uD800"` is
            // true because 0xDC00 > 0xD800, while comparing code points would have turned
            // both lone surrogates into U+FFFD and called them equal
            // (`greater-than/S11.8.2_A4.12_T1`).
            (Value::String(a), Value::String(b)) => Some(compare_code_units(a, b)),
            (Value::BigInt(a), Value::BigInt(b)) => Some(a.cmp(b)),
            // A bigint against a number compares the *mathematical* values, so `2n < 2.5`
            // is true even though `2.5` has no bigint form.
            // §7.2.13 step 3.d-3.e: a bigint against a string goes through
            // `StringToBigInt`, **not** `ToNumber` — `"9007199254740993" > 9007199254740992n`
            // is true because both sides stay exact integers, which converting the string to
            // a double would destroy. A string that is not an integer literal makes the
            // whole comparison `undefined`, i.e. `false` for every relational operator.
            (Value::BigInt(a), Value::String(text)) => {
                string_to_bigint(&text.to_string_lossy()).map(|b| a.cmp(&b))
            }
            (Value::String(text), Value::BigInt(b)) => {
                string_to_bigint(&text.to_string_lossy()).map(|a| b.cmp(&a).reverse())
            }
            (Value::BigInt(a), other) if !matches!(other, Value::BigInt(_)) => {
                let b = self.number_operand(other)?;
                if b.is_nan() {
                    None
                } else {
                    compare_bigint_and_f64(a, b)
                }
            }
            (other, Value::BigInt(b)) if !matches!(other, Value::BigInt(_)) => {
                let a = self.number_operand(other)?;
                if a.is_nan() {
                    None
                } else {
                    compare_bigint_and_f64(b, a).map(std::cmp::Ordering::reverse)
                }
            }
            // `ToNumeric` on the pair, which refuses a Symbol rather than answering `NaN`:
            // `Object(Symbol()) <= ""` is a `TypeError`, and the total `to_number` made it
            // `false` (`Symbol/prototype/Symbol.toPrimitive/…-ordinary-toprimitive`).
            _ => self
                .to_js_number(&left)?
                .partial_cmp(&self.to_js_number(&right)?),
        };
        Ok(ordering_answer(op, ordering))
    }

    /// `ToNumber(V)`, refusing a Symbol instead of answering `NaN`.
    ///
    /// §7.1.4 throws for a Symbol, and the relational operators inherit that: `3n < Symbol()`
    /// is a `TypeError`, not `false`. `Value::to_number` is a total function — it has to be,
    /// because it is also what `Number(x)` uses — so the check lives here.
    fn number_operand(&self, value: &Value) -> JsResult<f64> {
        if matches!(value, Value::Symbol(_)) {
            return Err(self.type_error("cannot convert symbol to number"));
        }
        Ok(value.to_number())
    }

    fn binary_add(&mut self) -> JsResult<()> {
        let right = self.pop();
        let left = self.pop();
        // Two integers add without any of the machinery below: no `ToPrimitive` (an
        // `Int` is already primitive), no string check, no bigint check, no allocation.
        // `x += 1` in a loop is the single most common instruction sequence in real
        // script, and it used to walk every one of those checks before reaching the
        // same `checked_add`.
        if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
            self.push(add_numbers(Value::Int(*left), Value::Int(*right)));
            return Ok(());
        }
        let left = self.primitive_of(left)?;
        let right = self.primitive_of(right)?;
        // `+` concatenates when either operand is a string *after* `ToPrimitive`, and
        // that check comes before the bigint one: `"" + 1n` is a string, not a
        // mixed-type error.
        if matches!(left, Value::String(_)) || matches!(right, Value::String(_)) {
            // `ToString` on both sides, which rejects a symbol: `"" + Symbol()` is a
            // `TypeError`, the one place a symbol and a string do not mix.
            // Keep the operands as strings rather than as bytes: `JsString::concat` decides
            // between a copy and a rope from their lengths, and a rope is what turns
            // `text += "abc"` in a loop from quadratic into linear.
            if let (Value::String(left), Value::String(right)) = (&left, &right) {
                // `None` is the length ceiling (`JS_STRING_LEN_MAX`), which the reference
                // reports as `InternalError: string too long`.
                let Some(joined) = crate::value::JsString::try_concat(self.heap, left, right)
                    .map_err(|_| self.out_of_memory())?
                else {
                    return Err(Signal::Throw(
                        self.make_error("InternalError", "string too long"),
                    ));
                };
                self.push(Value::String(
                    self.box_alloc(Gc::try_new(self.heap, joined))?,
                ));
                return Ok(());
            }
            // At least one operand was not a string, so `ToString` it. This rejects a
            // symbol, which is the one place a symbol and a string do not mix.
            let left = self.checked_to_wtf8(&left)?;
            let right = self.checked_to_wtf8(&right)?;
            // Not `format!`: `Wtf8::concat` is what keeps a surrogate pair split across the
            // join canonical, so `"\uD800" + "\uDC00"` equals `"\u{10000}"`.
            let text =
                crate::value::try_wtf8_concat(&left, &right).map_err(|_| self.out_of_memory())?;
            self.push(self.box_alloc(self.try_string_wtf8(text))?);
            return Ok(());
        }
        // The two numeric types never mix, and `+` is no exception: `1n + 1` is an error,
        // not a conversion.
        if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
            let value = self.bigint_arithmetic(Opcode::Add, left, right)?;
            self.push(value);
            return Ok(());
        }
        let left = self.numeric(left)?;
        let right = self.numeric(right)?;
        self.push(add_numbers(left, right));
        Ok(())
    }

    fn primitive_of(&mut self, value: Value) -> JsResult<Value> {
        self.to_primitive(value, Hint::Default)
    }

    /// `ToPrimitive`, which is what makes `"" + obj` produce `obj.toString()`.
    ///
    /// The order depends on the hint: the "number" order tries `valueOf` first and
    /// `toString` second, the "string" order the other way round, and the default
    /// hint uses the number order. A result that is still an object is a `TypeError`,
    /// because no built-in `valueOf`/`toString` returns one.
    pub fn to_primitive(&mut self, value: Value, hint: Hint) -> JsResult<Value> {
        let Value::Object(object) = &value else {
            return Ok(value);
        };
        // `Symbol.toPrimitive` wins over `valueOf`/`toString` when it exists, and it is
        // handed the hint as a string. This is the hook a Date uses for its default hint
        // (`Date.prototype[@@toPrimitive]` turns it into `"string"`) and a script uses to
        // take over conversion entirely. If a script deletes that method, the ordinary
        // number-hinted order must apply — a built-in Date special case here made `0 + d`
        // still produce the date string instead of calling `valueOf`.
        let key = self.realm.well_known_key(WellKnown::ToPrimitive);
        // `GetMethod`, not "is it a callable object": the property has to be read and then
        // checked, in that order. Matching `Some(Value::Object(function))` instead skipped
        // every non-object `@@toPrimitive` outright, so `{ [Symbol.toPrimitive]: 1 }`
        // converted as if it had no hook at all — `"" + o` gave `"[object Object]"` where
        // the spec (and the reference) raise a `TypeError`. `undefined` and `null` mean
        // "no hook" and fall through to `OrdinaryToPrimitive`; anything else must be
        // callable.
        match self.get_property_key(object, &key)? {
            None | Some(Value::Undefined) | Some(Value::Null) => {}
            Some(Value::Object(function)) if function.is_callable() => {
                let hint = match hint {
                    Hint::String => "string",
                    Hint::Number => "number",
                    Hint::Default => "default",
                };
                let hint = self.box_alloc(self.try_string(hint))?;
                let result = self.call_value(
                    Value::Object(function),
                    Value::Object(object.clone()),
                    vec![hint],
                )?;
                if !matches!(result, Value::Object(_)) {
                    return Ok(result);
                }
                return Err(self.type_error("Symbol.toPrimitive must return a primitive"));
            }
            Some(_) => return Err(self.type_error("Symbol.toPrimitive is not a function")),
        }
        let order: [&str; 2] = match hint {
            Hint::String => ["toString", "valueOf"],
            Hint::Number | Hint::Default => ["valueOf", "toString"],
        };
        let receiver = object.clone();
        for method in order {
            if let Some(function) = self.get_property(&receiver, method)?
                && matches!(&function, Value::Object(object) if object.is_callable())
            {
                let result =
                    self.call_value(function, Value::Object(receiver.clone()), Vec::new())?;
                if !matches!(result, Value::Object(_)) {
                    return Ok(result);
                }
            }
        }
        Err(self.type_error("cannot convert object to primitive value"))
    }

    /// `ToString` with the object case going through `ToPrimitive`.
    pub fn to_js_string(&mut self, value: &Value) -> JsResult<String> {
        if matches!(value, Value::Object(_)) {
            let primitive = self.to_primitive(value.clone(), Hint::String)?;
            return self.primitive_to_js_string(&primitive);
        }
        // `Value::to_js_string` renders a symbol as `"Symbol(desc)"`, which is what
        // `String(sym)` and `sym.toString()` need. The spec's `ToString` raises instead, so
        // callers that want that strictness call [`Interp::to_string_strict`] — putting the
        // check here broke `String(Symbol())` and 45 cases that print a symbol.
        self.primitive_to_js_string(value)
    }

    /// `ToString` for a primitive, with the string receiver copied fallibly.
    fn primitive_to_js_string(&mut self, value: &Value) -> JsResult<String> {
        match value {
            Value::String(text) => {
                let bytes = text.try_wtf8().map_err(|_| self.out_of_memory())?;
                crate::value::try_wtf8_to_string_lossy(bytes).map_err(|_| self.out_of_memory())
            }
            _ => Ok(value.to_js_string()),
        }
    }

    /// `ToString(value)`, with §7.1.19's symbol refusal.
    ///
    /// Every `ToString` in a function signature means this one: `"a".includes(Symbol())` is
    /// a `TypeError` even though `String(Symbol())` is not. The two are genuinely different
    /// operations and conflating them cost 45 cases in one direction and 6 in the other.
    pub fn to_string_strict(&mut self, value: &Value) -> JsResult<String> {
        if matches!(value, Value::Symbol(_)) {
            return Err(self.type_error("cannot convert a Symbol to a string"));
        }
        if matches!(value, Value::Object(_)) {
            let primitive = self.to_primitive(value.clone(), Hint::String)?;
            if matches!(primitive, Value::Symbol(_)) {
                return Err(self.type_error("cannot convert a Symbol to a string"));
            }
            return self.primitive_to_js_string(&primitive);
        }
        self.primitive_to_js_string(value)
    }

    /// `ToString` that keeps the string's code units instead of flattening them.
    ///
    /// This is what `+` needs: `String.fromCharCode(0xD800) + "a"` must keep the unpaired
    /// surrogate, and a lossy `String` in between would turn it into U+FFFD.
    pub fn checked_to_wtf8(&mut self, value: &Value) -> JsResult<crate::value::Wtf8> {
        if matches!(value, Value::Symbol(_)) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "cannot convert symbol to string"),
            ));
        }
        // An object runs `ToPrimitive` first, which may itself produce a symbol.
        let value = self.to_primitive(value.clone(), Hint::String)?;
        match value {
            Value::Symbol(_) => Err(Signal::Throw(
                self.make_error("TypeError", "cannot convert symbol to string"),
            )),
            Value::String(text) => {
                let bytes = text.try_wtf8().map_err(|_| self.out_of_memory())?;
                crate::value::try_wtf8_clone(bytes).map_err(|_| self.out_of_memory())
            }
            other => {
                let text = other.to_js_string();
                crate::value::try_wtf8_from_str(&text).map_err(|_| self.out_of_memory())
            }
        }
    }

    /// `ToNumber` with the object case going through `ToPrimitive`.
    pub fn to_js_number(&mut self, value: &Value) -> JsResult<f64> {
        let value = if matches!(value, Value::Object(_)) {
            self.to_primitive(value.clone(), Hint::Number)?
        } else {
            value.clone()
        };
        // `ToNumber` refuses a BigInt: there is no lossless number for a 2^70 integer, so
        // the spec makes this a `TypeError` rather than `NaN`. `Value::to_number` answers
        // `NaN` to stay total, and the operators check for the bigint themselves — but
        // `Math.max(1n)`, `new Int32Array(1n)` and every other `ToNumber` caller needs to
        // refuse, and answering `NaN` made them silently wrong instead.
        // Both are checked *after* `ToPrimitive`, so a boxed Symbol or BigInt is refused
        // too: `ToNumber(Object(Symbol()))` unwraps to the symbol and then fails.
        match value {
            Value::BigInt(_) => Err(self.type_error("cannot convert bigint to number")),
            Value::Symbol(_) => Err(self.type_error("cannot convert symbol to number")),
            other => Ok(other.to_number()),
        }
    }

    /// `ToNumber` or `ToBigInt`, whichever `element` stores, as a primitive ready for
    /// [`ElementType::write`].
    ///
    /// This is separated from the write because both conversions are observable script —
    /// `ToPrimitive` calls `valueOf` — and a conversion that runs script must not happen
    /// with a buffer's `RefCell` borrowed. Every element-write path calls this first:
    /// the constructor's initialiser list, `fill`/`set`/`sort`'s write-back, `DataView`'s
    /// setters, and a plain `a[i] = v`.
    pub(crate) fn element_value(
        &mut self,
        element: crate::builtins::typedarray::ElementType,
        value: Value,
    ) -> JsResult<Value> {
        // `ToPrimitive` with the number hint, which is what turns `{valueOf(){return 5}}`
        // into `5` and `{valueOf(){return 1n}}` into a BigInt. A primitive passes through.
        let primitive = match &value {
            Value::Object(_) => self.to_primitive(value, Hint::Number)?,
            _ => value,
        };
        if element.is_bigint() {
            let big = crate::builtins::bigint::to_bigint(self, &primitive)?;
            Ok(Value::BigInt(self.box_alloc(Gc::try_new(self.heap, big))?))
        } else {
            // `ToNumber` refuses a BigInt and a Symbol rather than answering `NaN`.
            Ok(Value::Float(self.to_js_number(&primitive)?))
        }
    }

    /// `ToPropertyKey`: what a computed member access uses as its key.
    ///
    /// A symbol is returned as itself, never stringified — that is what keeps
    /// `o[sym]` and `o["Symbol(a)"]` apart. Everything else becomes its string form.
    pub fn propkey(&mut self, value: &Value) -> JsResult<PropertyKey> {
        match value {
            Value::Symbol(symbol) => Ok(PropertyKey::Symbol(symbol.clone())),
            // An object key runs `ToPropertyKey`, which is `ToPrimitive` *then* a symbol
            // check: a wrapper whose `toString` answers a symbol makes a symbol key, not
            // the string `"Symbol()"`. Going through `propkey_of` here would stringify it.
            Value::Object(_) => match self.to_primitive(value.clone(), Hint::String)? {
                Value::Symbol(symbol) => Ok(PropertyKey::Symbol(symbol)),
                Value::String(text) => Ok(PropertyKey::String(text.wtf8().clone())),
                other => Ok(PropertyKey::String(crate::value::Wtf8::new(
                    other.to_js_string(),
                ))),
            },
            _ => Ok(PropertyKey::String(self.propkey_of(value)?)),
        }
    }

    /// `ToPropertyKey` for the callers that can only use a string key.
    ///
    /// Fallible on purpose: an object key runs `ToPrimitive`, and that can throw —
    /// `{ toString(){ throw new Error('ts') } }` used as a template substitution is a
    /// throw, not `[object Object]`. Swallowing it made `` `${o}` `` report the string
    /// `[object Object]` and carry on, which is the worst kind of wrong answer: the
    /// program continues with a value nobody asked for.
    /// `SetFunctionName`'s name for a computed key, which is not `ToPropertyKey`.
    ///
    /// §7.3.24 step 1: when the key is a **Symbol**, the name is `"[" + description + "]"`
    /// — or the empty string when the symbol has no description. Going through
    /// `ToPropertyKey` instead gave `Symbol(test262)` and `Symbol()`, so every
    /// `{ [sym](){} }` method had the wrong `name` (`fn-name-fn` and its generated
    /// relatives, in both `expressions/object` and `statements/class`).
    ///
    /// Everything else is an ordinary `ToPropertyKey` — a string key keeps its code units,
    /// which is what makes `{ "\uD800": function () {} }.name` the lone surrogate.
    fn function_name_from_key(&mut self, value: &Value) -> JsResult<crate::value::Wtf8> {
        if let Value::Symbol(symbol) = value {
            return Ok(match symbol.description() {
                Some(description) => crate::value::Wtf8::new(format!("[{description}]")),
                None => crate::value::Wtf8::default(),
            });
        }
        self.propkey_of(value)
    }

    fn propkey_of(&mut self, value: &Value) -> JsResult<crate::value::Wtf8> {
        use crate::value::Wtf8;
        Ok(match value {
            // A string key keeps its code units. Going through a lossy `String` would make
            // `o["\uD800"]` and `o["\uFFFD"]` the same property.
            Value::String(text) => text.wtf8().clone(),
            Value::Int(_) | Value::Float(_) => Wtf8::new(number_to_string(value.to_number())),
            // An object key runs `ToPropertyKey`, which needs `ToPrimitive` first;
            // falling back to its `ToString` would print `[object Object]`.
            Value::Object(_) => match self.to_primitive(value.clone(), Hint::String)? {
                Value::String(text) => text.wtf8().clone(),
                other => Wtf8::new(other.to_js_string()),
            },
            other => Wtf8::new(other.to_js_string()),
        })
    }

    // -- object operations used by instructions -----------------------------

    /// Read `object[key]`, returning `undefined` when the property is missing.
    ///
    /// Unlike [`Interp::get_property`] this takes a runtime `Value`, so it works on a
    /// primitive (looking through its prototype) as well as an object — which is what
    /// `get_field`/`get_array_el` need and what a builtin reading a property off an
    /// argument needs too.
    pub fn read_field(&mut self, object: &Value, key: &str) -> JsResult<Value> {
        self.read_field_key(object, &PropertyKey::from(key))
    }

    /// [`Interp::read_field`] with a key that may be a symbol.
    ///
    /// A symbol key never reaches the string shortcuts: a string's `length` and its
    /// indices are string properties, and a symbol named `length` is a different
    /// property that a string primitive cannot have.
    /// [`Interp::read_field_key`], with an inline cache in front of it.
    ///
    /// Caches own *data* properties and — since the sixth step of M12b — prototype hits,
    /// which is the case every method call takes: `a.push` lives on `Array.prototype`, so
    /// without this the engine walked the chain and compared ~40 property names on each
    /// iteration of `for (i…) a.push(i)` (measured at 100 ns per call over an empty loop).
    ///
    /// Still never cached: a getter, a proxy, a string primitive, an array index, and a
    /// missing property. Those answers depend on running code or on state the guard below
    /// does not cover, and a wrong answer here is far more expensive than a lookup.
    ///
    /// An **own** hit needs no identity: `(index, key)` names the same property on any object
    /// that has `key` at `index` as a plain data property, so a fresh literal's field hits
    /// the entry an earlier literal recorded. That is what keeps `object:allocate`'s
    /// `{a:i,b:i+1,c:i+2}; r.a` from paying a full walk per iteration — the receiver's
    /// address differs every time, and keying the slot on it left the cache useless for
    /// exactly the shape literal-heavy code has.
    ///
    /// An **inherited** hit is re-validated against the *whole* walked chain: the receiver
    /// and every prototype down to the level that answered must still be the same object
    /// (weakly, so a collected and reallocated object is a miss) with unchanged
    /// property-table *lengths* — which is what catches a property appearing on an
    /// intermediate prototype and shadowing the cached one.
    pub fn read_field_cached(
        &mut self,
        object: &Value,
        key: &PropertyKey,
        slot: usize,
    ) -> JsResult<Value> {
        let Value::Object(target) = object else {
            return self.read_field_key(object, key);
        };
        if target.proxy_state().is_some() {
            return self.read_field_key(object, key);
        }
        let index = Self::field_cache_slot(key, slot);
        if let Some(cached) = &self.field_cache[index]
            && cached.key == *key
            && let Some(value) = Self::cached_hit(target, cached)
        {
            return Ok(value);
        }
        // The old entry is taken, not borrowed: the slow path needs `&mut self`, and a
        // candidate it holds for *this* name is worth keeping — a site that alternates
        // between a receiver that owns the property and one that inherits it would otherwise
        // overwrite one half with the other on every iteration.
        let previous = self.field_cache[index].take();
        let value = self.read_field_key(object, key)?;
        let previous = previous.filter(|previous| previous.key == *key);
        self.field_cache[index] = Self::record_field_lookup(target, key, previous);
        Ok(value)
    }

    /// Whether a cache entry still describes this lookup, and if so the value.
    ///
    /// The guard is the whole point of the entry: identity plus property-table length for
    /// every level walked. Re-checked per level rather than once at the receiving end,
    /// because a shadowing property can appear anywhere along the chain.
    fn cached_hit(target: &Gc<JsObject>, cached: &FieldCache) -> Option<Value> {
        if let Some(index) = cached.own
            // The receiver's own table has `key` at `index` as a plain data property, or it
            // does not: nothing else can change this answer. Not the table's *length* either
            // — a property somewhere else cannot disturb this one — and that is what lets
            // `{a, b, c}` and `{a, x, y}` share the entry for `a`.
            && let Some(value) = target.cached_data_property(index as usize, &cached.key)
        {
            return Some(value);
        }
        let inherited = cached.inherited.as_ref()?;
        // From here down the receiver only has to prove it has not grown a property that
        // would shadow the one that answered: identity plus length, no key check — the key is
        // re-checked at the level that answered, below.
        let (weak, len) = inherited.chain[0].as_ref()?;
        if !target.upgrades_to(weak) || target.props_len() != *len as usize {
            return None;
        }
        let mut level = 1;
        let mut current = target.proto()?;
        loop {
            let (weak, len) = inherited.chain[level].as_ref()?;
            if !current.upgrades_to(weak) || current.props_len() != *len as usize {
                return None;
            }
            if level == inherited.level as usize {
                // The level that answered: the value is only reusable while the key is
                // still there and still a plain data property.
                return current.cached_data_property(inherited.index as usize, &cached.key);
            }
            current = current.proto()?;
            level += 1;
        }
    }

    /// Build a cache entry for a lookup that just went through the slow path.
    ///
    /// Records a candidate only when the answer came from a plain data property at a level
    /// the fixed-size chain can hold; everything else leaves that candidate empty, which
    /// costs the next lookup the walk it would have cost anyway.
    fn record_field_lookup(
        target: &Gc<JsObject>,
        key: &PropertyKey,
        previous: Option<FieldCache>,
    ) -> Option<FieldCache> {
        let mut entry = match previous {
            Some(previous) => previous,
            None => FieldCache {
                key: key.clone(),
                own: None,
                inherited: None,
            },
        };
        if let Some((index, _)) = target.own_property_index(key) {
            // `own_property_index` declines an accessor and a hole, which is exactly the set
            // that must not be cached. Kept even when the previous entry had one: it is
            // validated against the table alone, so it can only ever turn a miss into a hit.
            entry.own = Some(index as u32);
            return Some(entry);
        }
        // The receiver *does* own the key, but not as a plain data property — it is an
        // accessor (or a hole). Nothing may be cached: the walk below would skip the
        // receiver entirely, on the reasoning that the caller already answered "no" for it,
        // and record whatever the prototype chain holds at that name. `class A { static get
        // name(){ return "base" } }` then read `""` from `Function.prototype.name` on the
        // *second* `C.name` through the same site.
        if target.has_own_key(key) {
            return Some(FieldCache {
                key: key.clone(),
                own: None,
                inherited: None,
            });
        }
        // An inherited candidate belongs to *one* receiver, so the previous entry's is kept
        // only while it is this receiver's. Keeping a dead one is not a stale answer — the
        // identity check refuses it — it is worse: the entry still *looks* recorded, so this
        // site would never record the one it needs and would walk on every iteration
        // (`for (k…) { var a = []; for (…) a.push(1) }` did exactly that: 6M pushes, 6M
        // walks, +35% instructions, with the entry pointing at the previous round's array).
        let carries_this_receiver = entry
            .inherited
            .as_ref()
            .and_then(|inherited| inherited.chain[0].as_ref())
            .is_some_and(|(weak, _)| target.upgrades_to(weak));
        if !carries_this_receiver {
            entry.inherited = Self::record_inherited_lookup(target, key);
        }
        if entry.own.is_some() || entry.inherited.is_some() {
            Some(entry)
        } else {
            None
        }
    }

    /// The prototype-walk half of [`Interp::record_field_lookup`].
    fn record_inherited_lookup(
        target: &Gc<JsObject>,
        key: &PropertyKey,
    ) -> Option<InheritedProperty> {
        let mut chain: [Option<(js_gc::WeakGc<JsObject>, u32)>; MAX_CACHED_CHAIN] =
            [None, None, None];
        let mut current = target.clone();
        for level in 0..MAX_CACHED_CHAIN {
            chain[level] = Some((current.downgrade(), current.props_len() as u32));
            // Level 0 is the receiver, which the caller has already answered "no" for.
            if level > 0
                && let Some((found, _)) = current.own_property_index(key)
            {
                return Some(InheritedProperty {
                    index: found as u32,
                    level: level as u8,
                    chain,
                });
            }
            current = current.proto()?;
        }
        None
    }

    /// Which cache slot a lookup uses.
    ///
    /// The name and the site, and **not** the receiver — the whole point of
    /// [`FieldCache::own`] is that an entry outlives the object it was recorded on. An
    /// inherited entry is still pinned to one receiver by its own guard, so a site that
    /// alternates between two receivers' chains keeps only the last one; that is a miss and a
    /// walk per iteration, not a wrong answer.
    fn field_cache_slot(key: &PropertyKey, site: usize) -> usize {
        // Multiplying by the golden ratio spreads both the name's own hash (which is small
        // and shares low bits between similar names) and the site across the whole word, so
        // the slot is taken from the *upper* half: the low bits are still mostly the name's
        // hash, and two names that differ in one character would land on neighbouring slots.
        // `usize::BITS / 2` rather than a literal 32 so a 32-bit target shifts by 16 instead
        // of overflowing.
        let hash = key
            .hash_code()
            .wrapping_add(site.wrapping_mul(31))
            .wrapping_mul(GOLDEN_RATIO);
        (hash >> (usize::BITS / 2)) & (FIELD_CACHE_SLOTS - 1)
    }

    /// Read `key` from `object`, without the inline cache.
    ///
    /// Use [`Interp::read_field_cached`] from an opcode handler: this one always walks the
    /// prototype chain, while the cached form answers an own data property from memory.
    pub fn read_field_key(&mut self, object: &Value, key: &PropertyKey) -> JsResult<Value> {
        let text = key.as_str().unwrap_or("");
        let Value::Object(object) = object else {
            // Reading a property of `undefined`/`null` is the classic TypeError.
            if object.is_nullish() {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("cannot read property '{key}' of {}", object.to_js_string()),
                )));
            }
            // A string has `length` and index access without being boxed.
            if let Value::String(value) = object {
                if text == "length" {
                    return Ok(Value::Int(value.utf16_len() as i32));
                }
                if let Some(index) = array_index(text) {
                    return Ok(match value.wtf8().unit_at(index as usize) {
                        Some(unit) => self.box_alloc(self.try_string_wtf8(unit))?,
                        None => Value::Undefined,
                    });
                }
            }
            // A property of a primitive is looked up on its prototype: this is what
            // makes `"a".toUpperCase()` reach `String.prototype` without boxing.
            let prototype = match object {
                Value::String(_) => self.realm.string_proto.clone(),
                Value::Int(_) | Value::Float(_) => self.realm.number_proto.clone(),
                Value::Bool(_) => self.realm.boolean_proto.clone(),
                // A symbol's methods live on `Symbol.prototype`, reached the same way —
                // `sym.description` reads through the prototype, not off the symbol.
                Value::Symbol(_) => self.realm.symbol_proto.clone(),
                // …and a bigint's on `BigInt.prototype`, which is how
                // `(255n).toString(16)` reaches its method.
                Value::BigInt(_) => self.realm.bigint_proto.clone(),
                _ => None,
            };
            if let Some(prototype) = prototype
                && let Some(value) = self.get_property_key_for(&prototype, Some(object), key)?
            {
                return Ok(value);
            }
            return Ok(Value::Undefined);
        };
        Ok(self
            .get_property_key(object, key)?
            .unwrap_or(Value::Undefined))
    }

    /// The `#name` a private symbol stands for, for error messages.
    ///
    /// The reference reports `#x` (with the `#`), and formats it through the atom the symbol
    /// was made from.
    fn private_name(symbol: &Value) -> Option<String> {
        match symbol {
            Value::Symbol(symbol) if symbol.is_private() => Some(
                symbol
                    .description()
                    .map(|text| text.to_string())
                    .unwrap_or_default(),
            ),
            _ => None,
        }
    }

    /// Resolve the private-key operand to a [`PropertyKey`], or reject it.
    ///
    /// Every private-field opcode takes the symbol the class stored in its own scope; a
    /// non-symbol here would be a compiler bug, and the reference guards it with
    /// `JS_ThrowTypeErrorNotASymbol`.
    fn private_key(&mut self, symbol: &Value) -> JsResult<PropertyKey> {
        match symbol {
            Value::Symbol(symbol) if symbol.is_private() => Ok(PropertyKey::Symbol(symbol.clone())),
            _ => Err(Signal::Throw(self.make_error("TypeError", "not a symbol"))),
        }
    }

    /// `JS_DefinePrivateField`: `obj.#name = value` from a field initialiser.
    ///
    /// Three early errors, all from the reference: a non-object receiver, a non-extensible
    /// one, and a field that already exists — the last is what `class C { #x = 1; #x = 2 }`
    /// would hit if the parser did not reject it first.
    fn define_private_field(
        &mut self,
        object: &Value,
        symbol: &Value,
        value: Value,
    ) -> JsResult<()> {
        let key = self.private_key(symbol)?;
        let Some(target) = object.as_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        if !target.is_extensible() {
            return Err(Signal::Throw(
                self.make_error("TypeError", "object is not extensible"),
            ));
        }
        if target.own_property_key(&key).is_some() {
            let name = Self::private_name(symbol).unwrap_or_default();
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                &format!("private class field '{name}' already exists"),
            )));
        }
        self.prop_alloc(target.try_define_data_key(self.heap, &key, value))?;
        Ok(())
    }

    /// `JS_GetPrivateField`: only an own property, never the prototype chain.
    fn read_private_field(&mut self, object: &Value, symbol: &Value) -> JsResult<Value> {
        let key = self.private_key(symbol)?;
        let Some(target) = object.as_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        match target.own_property_key(&key) {
            Some(property) => Ok(property.value.unwrap_or(Value::Undefined)),
            None => {
                let name = Self::private_name(symbol).unwrap_or_default();
                Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("private class field '{name}' does not exist"),
                )))
            }
        }
    }

    /// `JS_SetPrivateField`: the store half of the same rule.
    fn write_private_field(
        &mut self,
        object: &Value,
        symbol: &Value,
        value: Value,
    ) -> JsResult<()> {
        let key = self.private_key(symbol)?;
        let Some(target) = object.as_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        if target.write_value_key(&key, value) {
            return Ok(());
        }
        let name = Self::private_name(symbol).unwrap_or_default();
        Err(Signal::Throw(self.make_error(
            "TypeError",
            &format!("private class field '{name}' does not exist"),
        )))
    }

    /// The `in` half: does `object` have this private field?
    /// `JS_AddBrand`: make `home` the owner of a brand symbol, and give that symbol to `obj`.
    ///
    /// The symbol is created once per class — the first `add_brand` on a given home object
    /// makes it, every later one reuses it, which is what ties the prototype, the constructor
    /// and each instance to one identity. `obj` being `null` is not an error: the class-level
    /// emit for the *instance* brand passes null because all it wants is the symbol.
    fn add_brand(&mut self, object: &Value, home: &Value) -> JsResult<()> {
        let Some(home_object) = home.as_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        let symbol = match home_object.private_brand() {
            Some(symbol) => symbol,
            None => {
                let symbol = self.box_alloc(Gc::try_new(
                    self.heap,
                    crate::value::JsSymbol::new_private(BRAND_DESCRIPTION),
                ))?;
                home_object.set_private_brand(symbol.clone());
                symbol
            }
        };
        let Some(target) = object.as_object() else {
            // Not an object: nothing to brand. The reference does the same, and `undefined`
            // here would otherwise turn a field initialiser into a TypeError.
            return Ok(());
        };
        if !target.is_extensible() {
            return Err(Signal::Throw(
                self.make_error("TypeError", "object is not extensible"),
            ));
        }
        if target.carries_brand(&symbol) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "private method is already present"),
            ));
        }
        target.add_brand(symbol);
        Ok(())
    }

    /// `JS_CheckBrand`: does `object` carry the brand of `function`'s home object?
    ///
    /// A `false` answer is not an exception — `#m in o` reports it as a value — so the caller
    /// decides whether to throw.
    fn check_brand(&mut self, object: &Gc<JsObject>, function: &Value) -> JsResult<bool> {
        let Some(function) = function.as_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        let Some(home) = function.home_object() else {
            return Err(Signal::Throw(self.make_error("TypeError", "not an object")));
        };
        let Some(brand) = home.private_brand() else {
            return Err(Signal::Throw(
                self.make_error("TypeError", "expecting <brand> private field"),
            ));
        };
        Ok(object.carries_brand(&brand))
    }

    /// `CreateDataPropertyOrThrow(object, key, value)` — §7.3.3.
    ///
    /// What a property definition does: `[[DefineOwnProperty]]` with all three attributes
    /// true. Not `[[Set]]`, which walks the prototype chain and may run a setter there.
    fn define_field(&mut self, object: &Value, key: &PropertyKey, value: Value) -> JsResult<()> {
        if let Some(target) = object.as_object() {
            // The fast path, and it is the common one: every `{a: 1, b: 2}` field on a fresh
            // literal, and every class field on a plain `this`. For an **extensible ordinary
            // object**, `[[DefineOwnProperty]]` of a key it does not have is exactly "insert a
            // writable, enumerable, configurable data property" — no trap to run, no `length`
            // to maintain, nothing to merge — so the general machinery below is pure overhead.
            //
            // It was not free: v0.17.0 moved class-field semantics into this shared helper,
            // which made every object literal pay a `[[GetOwnProperty]]` plus a full
            // `[[DefineOwnProperty]]` per field. `{a:1,b:2}` in a loop measured 271 → 409 ms
            // per million (v0.14.2 → v0.17.45, `object:allocate` 0.19x → 0.12x).
            if self.prop_alloc(target.try_create_data_key_fallible(key, value.clone()))? {
                return Ok(());
            }
            // `CreateDataProperty` cannot reshape a non-configurable own property: its
            // descriptor asks for `writable` and `configurable`, and a non-configurable
            // property may become neither (`class C { static ['prototype'] = 1 }` is a
            // `TypeError`, since the constructor's `prototype` is both). The general define
            // path only validates *partial* descriptors — see the note there — so this has
            // to be said here.
            if self
                .object_get_own_property(target, key)?
                .is_some_and(|existing| {
                    !existing.configurable && (existing.is_accessor() || !existing.writable)
                })
            {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!(
                        "cannot define property '{key}' of {}",
                        Value::Object(target.clone()).to_js_string()
                    ),
                )));
            }
            // Only an *array* stores into the element vector. A numeric key
            // on an ordinary object is an ordinary property, which is what
            // makes `{1: 'a'}` iterate as a key rather than disappear.
            let stored = if target.is_array() {
                match key.as_str().and_then(array_index) {
                    Some(index) => self.array_alloc(target.try_array_set(
                        self.heap,
                        index as usize,
                        value.clone(),
                    ))?,
                    None => false,
                }
            } else {
                false
            };
            if !stored {
                // `CreateDataPropertyOrThrow`, not a raw table insert: a class
                // field is defined with `[[DefineOwnProperty]]`, so a frozen
                // receiver throws (`class Test { f = Object.freeze(this); g = 1 }`
                // must fail on `g`) and a **proxy** receiver runs its
                // `defineProperty` trap (`class-field-is-observable-by-proxy`
                // counts the trap's calls). `define_data_key` writes straight into
                // the table, which did neither.
                // `?` and not `unwrap_or(false)`: a proxy's `defineProperty` trap
                // may *throw*, and that exception is the answer
                // (`public-class-field-initialization-is-visible-to-proxy` throws
                // a `Test262Error` from the trap and expects it, not a `TypeError`).
                let defined =
                    self.object_define_own_property(target, key, Property::data(value))?;
                if !defined {
                    let target = Value::Object(target.clone());
                    return Err(Signal::Throw(self.make_error(
                        "TypeError",
                        &format!(
                            "cannot define property '{key}' of {}",
                            target.to_js_string()
                        ),
                    )));
                }
            }
        }
        Ok(())
    }

    fn write_field_key(&mut self, object: &Value, key: &PropertyKey, value: Value) -> JsResult<()> {
        // `PutValue` on a property whose base is a **primitive** boxes the base first
        // (§6.2.5.6 step 6.a.ii) and then does an ordinary `[[Set]]` on the temporary
        // object — but with the **primitive** as the receiver (step 6.a.iii passes
        // `GetThisValue(V)`, which is the reference's `[[Base]]`, not the box).
        //
        // That distinction is observable three ways:
        //
        // * a *setter* found on the primitive's prototype runs (`0..x = 1` with a proxy
        //   on `Number.prototype` calls its `set` trap), and it is called with the
        //   primitive as `this`;
        // * the write itself lands nowhere, because the box is discarded —
        //   `Symbol/auto-boxing-non-strict`'s `sym.a = 1` leaves `sym.a` `undefined`;
        // * and a **writable data property on the prototype** is *not* written to,
        //   because `OrdinarySetWithOwnDescriptor` step 6 asks the **receiver** for its
        //   own descriptor (§10.1.9.2), and the receiver is a primitive, so the answer
        //   is "receiver is not an Object" → `false` → a `TypeError` in strict code.
        //
        // Passing the *box* as the receiver made that last case succeed: the box has
        // no own property for the key either, but the ordinary path treats "the receiver
        // is the object" as "create the property here", so `"use strict"; (10).x = 1`
        // wrote `x` onto the throwaway wrapper and reported success. The reference
        // refuses it (`staging/sm/strict/primitive-assignment`).
        let boxed = match object {
            Value::Object(object) => object.clone(),
            Value::Null | Value::Undefined => {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("cannot set property '{key}' of {}", object.to_js_string()),
                )));
            }
            // A **Symbol** is the one primitive whose box has no room for the new property:
            // a derived property found on `Symbol.prototype` is set through normally (a
            // proxy there runs its `set` trap), but a property that would only land on the
            // temporary wrapper is refused — a `TypeError` in strict mode and a silent
            // no-op in sloppy (`Symbol/auto-boxing-strict` against `…-non-strict`, and
            // `types/reference/put-value-prop-base-primitive` for the trap half). That is
            // checked *after* the set below, by whether the wrapper gained an own property:
            // deciding before it skipped the trap.
            primitive => crate::builtins::this_object(self, primitive)?,
        };
        let is_symbol_base = matches!(object, Value::Symbol(_));
        let base_is_object = matches!(object, Value::Object(_));
        // The receiver is the reference's `[[Base]]`: the primitive itself when the base
        // was a primitive, the object otherwise. §6.2.5.7 `GetThisValue` returns
        // `V.[[Base]]` unchanged, so it is the primitive that has to be handed on.
        let receiver = if base_is_object {
            Value::Object(boxed.clone())
        } else {
            object.clone()
        };
        let object = &boxed;
        // The write half of the property inline cache, in effect: an own, writable,
        // non-accessor data property already holds this key, so `[[Set]]` has nothing to
        // decide — no prototype walk (an own property shadows the chain before a setter
        // there could matter), no extensibility check (the object already has the key),
        // and no `[[DefineOwnProperty]]`.
        //
        // `this.value = …` inside a method is the whole write side of
        // `property:method-call`, and it was reaching `set_property_with_key` with its
        // proxy test, its typed-array test, its array-index test and finally a linear
        // scan — 5.3% `own_property_key` plus the `memcmp` inside it.
        //
        // Every disqualifier is checked here: a proxy traps the set, an array index and
        // `length` live outside the property table, and a typed array's element is stored
        // through its view's element type.
        if object.proxy_state().is_none()
            && !object.is_array()
            && object.typed_array_element_type().is_none()
            && object.write_value_key(key, value.clone())
        {
            return Ok(());
        }
        // `put_field`/`put_array_el` are plain assignments, so the mode decides.
        let on_failure = if self.frame().bytecode.code.code.strict {
            DeleteFailure::Throw
        } else {
            DeleteFailure::Ignore
        };
        // The store goes through `[[Set]]` with the receiver above, so the prototype
        // walk and the setter call see the primitive. `set_property_with_key` is the
        // "the receiver *is* the object" path, which is the wrong one here: it would ask
        // the boxed wrapper for its own descriptor and then *create* the property on it.
        //
        // Object bases keep the old path: its proxies and host classes answer a refusal
        // with their own diagnostic (`property 'x' is read-only`), which the boolean
        // receiver variant cannot carry.
        let result = if base_is_object {
            self.set_property_with_key(object, key, value, on_failure)
        } else {
            let result = self.set_property_with_key_receiver(
                object,
                key,
                value,
                Some(&receiver),
                on_failure,
            )?;
            // A store that the receiver refused has to be reported the way the reference
            // reports it: a `TypeError` in strict code and a silent no-op in sloppy code.
            // `set_property_with_key_receiver` answers a refusal as `false` rather than
            // raising, because `Reflect.set` needs the boolean.
            if !result {
                return match on_failure {
                    DeleteFailure::Throw => Err(Signal::Throw(self.make_error(
                        "TypeError",
                        &format!("cannot set property '{key}' of {}", receiver.to_js_string()),
                    ))),
                    DeleteFailure::Ignore => Ok(()),
                };
            }
            Ok(())
        };
        // A symbol base that only *gained* an own property on its throwaway wrapper is the
        // refusal described above — the wrapper is discarded, so the store would otherwise
        // report success and change nothing.
        if is_symbol_base && boxed.own_property_key(key).is_some() {
            if self.frame().bytecode.code.code.strict {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("cannot set property '{key}' of a symbol"),
                )));
            }
            return Ok(());
        }
        result
    }

    /// `ToString`, as the spec defines it: a symbol is a `TypeError`.
    ///
    /// [`Value::to_js_string`] cannot fail, so it answers the descriptive form for a
    /// symbol. That is right for `String(sym)` and for error messages, and wrong for
    /// everything the spec routes through `ToString` — `"" + sym`, `${sym}`,
    /// `Number.parseInt(sym)` — so those callers use this instead.
    pub fn checked_to_string(&mut self, value: &Value) -> JsResult<String> {
        if matches!(value, Value::Symbol(_)) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "cannot convert symbol to string"),
            ));
        }
        // An object runs `ToPrimitive` first, which may itself produce a symbol —
        // `({[Symbol.toPrimitive]: () => sym}) + ""` has to throw too.
        let value = self.to_primitive(value.clone(), Hint::String)?;
        if matches!(value, Value::Symbol(_)) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "cannot convert symbol to string"),
            ));
        }
        Ok(value.to_js_string())
    }

    /// `ToPropertyKey` for a builtin that takes a key argument.
    ///
    /// Fallible: a key whose `toString` throws has to propagate that error, both for
    /// `Reflect.get({}, {toString(){ throw 1 }})` (`return-abrupt-from-property-key`) and
    /// for a template substitution. This used to answer `"[object Object]"` on a throw,
    /// which made `` `${o}` `` and the like carry on with a value nobody asked for.
    pub fn property_key(&mut self, value: &Value) -> JsResult<PropertyKey> {
        self.propkey(value)
    }

    /// `ToUint32` with `ArraySetLength`'s refusal, for an array's `length`.
    ///
    /// `ToUint32` is `ToNumber` *then* the modulo, but an object that yields a fraction or
    /// `NaN` falls through to `ToString` and is parsed as decimal digits. That is why
    /// `{toString: () => "2"}` is a legal length while `{valueOf: () => 2.5}` is a
    /// `RangeError` — and why this cannot be a plain `ToNumber`.
    /// `ToNumber(value)` for `ArraySetLength`, which the spec performs **twice**.
    ///
    /// §10.4.2.4 steps 3–5 are `ToUint32(Desc.[[Value]])`, then `ToNumber(Desc.[[Value]])`,
    /// then a `RangeError` when they disagree. Two conversions rather than one is
    /// observable: a `valueOf` that runs the first time can make `length` non-writable
    /// before the second, which turns the store into a refused write
    /// (`length/define-own-prop-length-coercion-order`, `…-set`).
    pub fn coerce_array_length_twice(&mut self, value: &Value) -> JsResult<u32> {
        let first = self.array_length_of(value)?;
        let second = self.array_length_of(value)?;
        debug_assert_eq!(first, second);
        Ok(first)
    }

    /// `ArraySetLength`'s `ToNumber(value)`, then the `ToUint32` round-trip check.
    ///
    /// Separate from [`Interp::coerce_array_length_twice`] so the callers that need one
    /// conversion can say so; a caller that needs the spec's two uses that instead.
    pub fn array_length_of(&mut self, value: &Value) -> JsResult<u32> {
        let number = match value {
            Value::Int(number) => *number as f64,
            Value::Float(number) => *number,
            // `null`/`undefined`/`false` convert through `ToPrimitive` and then arithmetically:
            // `null` is 0, `false` is 0, `true` is 1. Refusing them made
            // `Object.defineProperty(a, "length", {value: null})` a `RangeError` where the
            // reference answers 0.
            Value::Null | Value::Bool(_) | Value::Undefined => value.to_number(),
            // A string goes through the full numeric-literal grammar: `"0x00B"` is 11 and
            // `"  5  "` is 5, which is exactly what `string_to_number` implements.
            Value::String(text) => crate::value::string_to_number(&text.to_string_lossy()),
            _ => {
                // The primitive comes back through this same conversion, so a wrapper of a
                // boolean (`new Boolean(false)`) is `0` rather than the `NaN` that
                // `ToNumber("false")` would give — `S15.4.5.1_A1.3_T1` walks every wrapper.
                let primitive = self.to_primitive(value.clone(), Hint::Number)?;
                return self.array_length_of(&primitive);
            }
        };
        // `ToUint32` of anything outside `0 ..= 2^32-1` that is still an integer is a
        // modulo in the spec, but `ArraySetLength` refuses it outright: `a.length = 2**32`
        // is a `RangeError`, not `0`.
        if !number.is_finite()
            || number.fract() != 0.0
            || !(0.0..=u32::MAX as f64).contains(&number)
        {
            return Err(self.range_error("invalid array length"));
        }
        Ok(number as u32)
    }

    /// A [`PropertyKey`] as the `Value` a script sees — what `Reflect.ownKeys` and
    /// `Object.getOwnPropertySymbols` put in their result array.
    pub fn key_value(&self, key: &PropertyKey) -> Value {
        match key {
            PropertyKey::String(text) => self.string_wtf8(text.clone()),
            PropertyKey::Symbol(symbol) => Value::Symbol(symbol.clone()),
        }
    }

    /// Fill in a String exotic object: `_value`, `length` and the index properties.
    ///
    /// `new String("ab")` used to get only `_value`, so `new String("ab").length` was
    /// `undefined`, `new String("ab")[0]` was `undefined`, and every `Array.prototype`
    /// method called on a box saw an array-like of length 0 — 36 test262 files exercise
    /// exactly that. `ToObject` on a *primitive* string built the indices correctly, so
    /// the two paths had drifted; this is the one both now use.
    ///
    /// The indices are *code units*, so an astral character occupies two of them — the
    /// same rule `s.length` and `s[i]` follow.
    /// Give an already-created object the internal slot that makes it a wrapper of
    /// `value`, so the primitive's prototype methods work on it.
    ///
    /// Used for `%Boolean.prototype%`, `%Number.prototype%` and `%String.prototype%`,
    /// which are wrappers of their own type holding the empty value.
    pub(crate) fn init_primitive_wrapper(&mut self, object: &Gc<JsObject>, value: Value) {
        self.internal_set(object, "_value", value);
    }

    pub(crate) fn init_string_wrapper(
        &mut self,
        object: &Gc<JsObject>,
        text: &Gc<crate::value::JsString>,
    ) -> JsResult<()> {
        self.prop_alloc(object.try_define_key(
            self.heap,
            &PropertyKey::from("length"),
            Property::with_attributes(Value::Int(text.utf16_len() as i32), false, false),
        ))?;
        for index in 0..text.utf16_len() {
            if let Some(unit) = text.wtf8().unit_at(index) {
                self.prop_alloc(object.try_define_key(
                    self.heap,
                    &PropertyKey::String(crate::value::Wtf8::new(index.to_string())),
                    // Own, non-writable, enumerable, non-configurable — §10.4.3.4.
                    Property::with_attributes(
                        self.box_alloc(self.try_string_wtf8(unit))?,
                        false,
                        true,
                    ),
                ))?;
            }
        }
        self.prop_alloc(object.try_define_key(
            self.heap,
            &self.internal_slot("_value"),
            Property::with_attributes(Value::String(text.clone()), false, false),
        ))?;
        Ok(())
    }

    /// `ToObject`: box a primitive, refuse `undefined` and `null`.
    ///
    /// A destructuring *object* pattern starts with this, which is why `var {} = null`
    /// throws. The wrapper carries its primitive in `_value` — the same slot
    /// `new Number(x)` and friends fill in — so `valueOf` and the prototype methods work
    /// on a boxed value no constructor ever built.
    pub fn object_from(&mut self, value: &Value) -> JsResult<Gc<JsObject>> {
        let (prototype, primitive) = match value {
            Value::Object(object) => return Ok(object.clone()),
            Value::String(text) => {
                let object =
                    self.box_alloc(self.try_new_object(self.realm.string_proto.clone()))?;
                self.init_string_wrapper(&object, text)?;
                return Ok(object);
            }
            Value::Int(_) | Value::Float(_) => (self.realm.number_proto.clone(), value.clone()),
            Value::Bool(_) => (self.realm.boolean_proto.clone(), value.clone()),
            // A symbol and a bigint box into wrappers whose methods live on
            // `Symbol.prototype` and `BigInt.prototype` — `Object(sym).description` and
            // `Object(1n).toString(2)` both go through the wrapper. Falling into the
            // branch below instead produced an object with *no* prototype, so those
            // methods were unreachable on a box.
            Value::Symbol(_) => (self.realm.symbol_proto.clone(), value.clone()),
            Value::BigInt(_) => (self.realm.bigint_proto.clone(), value.clone()),
            Value::Undefined | Value::Null => {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("cannot convert {} to object", value.to_js_string()),
                )));
            }
            _ => (None, value.clone()),
        };
        let object = self.box_alloc(self.try_new_object(prototype))?;
        self.internal_set(&object, "_value", primitive);
        Ok(object)
    }

    /// Make `object` a wrapper of `value`, the way [`Interp::object_from`] would build one.
    ///
    /// Split out for a reader that has to create the object *before* it knows what it wraps:
    /// `JS_ReadObject` registers every object in the order it was written, and a wrapper is
    /// written before its primitive, so the placeholder has to exist first and be filled in
    /// afterwards. Doing it here keeps one implementation of "what makes a wrapper" rather
    /// than a second in the deserialiser.
    pub fn fill_wrapper(&mut self, object: &Gc<JsObject>, value: &Value) -> JsResult<()> {
        let prototype = match value {
            Value::String(_) => self.realm.string_proto.clone(),
            Value::Int(_) | Value::Float(_) => self.realm.number_proto.clone(),
            Value::Bool(_) => self.realm.boolean_proto.clone(),
            Value::Symbol(_) => self.realm.symbol_proto.clone(),
            Value::BigInt(_) => self.realm.bigint_proto.clone(),
            _ => {
                return Err(Signal::Throw(self.make_error(
                    "TypeError",
                    &format!("cannot box {}", value.to_js_string()),
                )));
            }
        };
        object.set_proto(prototype);
        if let Value::String(text) = value {
            self.init_string_wrapper(object, text)?;
            return Ok(());
        }
        self.internal_set(object, "_value", value.clone());
        Ok(())
    }

    /// `Symbol.for(key)`: the registered symbol for `key`, created on first use.
    ///
    /// The C API's `JS_NewSymbol(ctx, description, is_global)` needs this without going
    /// through the `Symbol` function object, so the registry is reachable as a method rather
    /// than only from `builtins::symbol`.
    pub fn symbol_for(&mut self, key: &str) -> Value {
        if let Some(existing) = self.realm.symbol_registry.get(key) {
            return existing.clone();
        }
        let symbol = crate::builtins::symbol::symbol_value(
            self,
            crate::value::JsSymbol::registered(key.to_string()),
        );
        self.realm
            .symbol_registry
            .insert(key.to_string(), symbol.clone());
        symbol
    }

    /// `a == b`, the coercing comparison.
    ///
    /// An object operand is converted with `ToPrimitive` *through the interpreter*,
    /// which is what makes `[] == ""` true: `[]` becomes `""` via
    /// `Array.prototype.toString`. [`Value::loose_equals`] cannot do that on its own
    /// because the conversion is allowed to call script code, so the two primitive
    /// operands are handed back to it.
    fn abstract_equals(&mut self, left: Value, right: Value) -> JsResult<bool> {
        if !matches!(left, Value::Object(_)) && !matches!(right, Value::Object(_)) {
            return Ok(left.loose_equals(&right));
        }
        // `null == undefined` holds even though neither is an object.
        if matches!(left, Value::Undefined | Value::Null)
            && matches!(right, Value::Undefined | Value::Null)
        {
            return Ok(true);
        }
        if matches!(left, Value::Undefined | Value::Null)
            || matches!(right, Value::Undefined | Value::Null)
        {
            return Ok(false);
        }
        // Two objects compare by identity. Only an object *against a primitive* is
        // converted, which is why `{} == {}` is false while `[] == ""` is true.
        if let (Value::Object(a), Value::Object(b)) = (&left, &right) {
            return Ok(a.ptr_eq(b));
        }
        let left = self.to_primitive(left, Hint::Default)?;
        let right = self.to_primitive(right, Hint::Default)?;
        Ok(left.loose_equals(&right))
    }

    /// `HasBinding(N)` for an Object Environment Record whose binding object is `object`.
    ///
    /// §9.1.1.2.1: `HasProperty` **and then** not listed in the object's
    /// `Symbol.unscopables`. The `unscopables` object is read with a plain `Get`, so a
    /// getter on it runs exactly once per lookup — `with/with-get-unscopables-once` counts
    /// the calls.
    fn with_has_binding(&mut self, object: &Value, name: &str) -> JsResult<bool> {
        let key = PropertyKey::from(name);
        if !self.has_property_value(object, &key)? {
            return Ok(false);
        }
        let unscopables_key = self.realm.well_known_key(WellKnown::Unscopables);
        let unscopables = self.read_field_key(object, &unscopables_key)?;
        let Value::Object(_) = unscopables else {
            // `undefined` (the usual case) or a primitive: nothing is excluded.
            return Ok(true);
        };
        let excluded = self.read_field_key(&unscopables, &key)?;
        Ok(!excluded.to_boolean())
    }

    /// `GetBindingValue(N, S)` for an Object Environment Record: §9.1.1.2.4.
    ///
    /// `HasProperty` is asked a **second** time — the guard already asked it — because the
    /// object may have changed in between: `GetBindingValue` step 2 is a fresh lookup, and
    /// a proxy sees two `has` traps plus the `get`. The `unscopables` step is *not*
    /// repeated: that belongs to `HasBinding`, not to `GetBindingValue`.
    ///
    /// When the property has gone, strict code throws and sloppy code reads `undefined`
    /// from the environment (step 2's `S` is the strictness of the *running* code, not of
    /// the declaration).
    fn with_get_binding(&mut self, object: &Value, name: &str) -> JsResult<Value> {
        let key = PropertyKey::from(name);
        if !self.has_property_value(object, &key)? {
            if self.frame().bytecode.code.code.strict {
                return Err(self.throw_reference(name));
            }
            return Ok(Value::Undefined);
        }
        self.read_field_key(object, &key)
    }

    /// `SetMutableBinding(N, V, S)` for an Object Environment Record: §9.1.1.2.5.
    ///
    /// Same second `HasProperty`, and the same strict-mode `ReferenceError` when the
    /// property is gone — before the store, which is what makes
    /// `set-mutable-binding-binding-deleted-with-typed-array-in-proto-chain-strict-mode`
    /// a `ReferenceError` rather than whatever the failed store would have thrown.
    fn with_put_binding(&mut self, object: &Value, name: &str, value: Value) -> JsResult<()> {
        let key = PropertyKey::from(name);
        if !self.has_property_value(object, &key)? && self.frame().bytecode.code.code.strict {
            return Err(self.throw_reference(name));
        }
        self.write_field_key(object, &key, value)
    }

    /// `HasProperty(O, P)` on a `Value`, without the `in`-operator error for a primitive.
    fn has_property_value(&mut self, object: &Value, key: &PropertyKey) -> JsResult<bool> {
        match object {
            Value::Object(target) => self.has_property_key(target, key),
            // `with` boxes its object when the statement is entered (`to_object`), so a
            // primitive cannot arrive here; `false` is the honest answer rather than a
            // panic if it ever does.
            _ => Ok(false),
        }
    }

    fn has_property(&mut self, key: &Value, object: &Value) -> JsResult<bool> {
        let Value::Object(object) = object else {
            return Err(Signal::Throw(
                self.make_error("TypeError", "cannot use 'in' on a non-object"),
            ));
        };
        let key = self.propkey(key)?;
        // `in` is `[[HasProperty]]`, over the whole chain and through a proxy's `has`
        // trap. One implementation, so an array's derived `length` and its inherited holes
        // cannot be right in one caller and wrong in another.
        self.has_own_or_inherited(object, &key)
    }

    /// `InstanceofOperator`: `Symbol.hasInstance` first, then the ordinary walk.
    ///
    /// The C API's `JS_IsInstanceOf` must honour a `Symbol.hasInstance` override, which is the
    /// whole reason the operator is a hook rather than a prototype walk.
    ///
    /// §13.10.2 `InstanceofOperator(O, C)`, which is stricter than
    /// [`Interp::ordinary_instance_of`]: step 1 throws when `C` is not an object at all
    /// (`true instanceof true`) and step 4 throws when it is an object but not callable
    /// (`1 instanceof Math`). Both used to answer `false`, which is `OrdinaryHasInstance`'s
    /// rule (its step 2) and not this operator's — so nine `expressions/instanceof` cases
    /// expected a `TypeError` and got a value.
    pub fn instance_of_operator(&mut self, object: &Value, constructor: &Value) -> JsResult<bool> {
        // Step 1, before any method lookup.
        if constructor.as_object().is_none() {
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                "right-hand side of 'instanceof' is not an object",
            )));
        }
        let Value::Object(function) = constructor else {
            unreachable!("just checked");
        };
        // Step 2. A primitive `C` cannot reach here, so `get_property_key` on the object is
        // the whole of it.
        let key = self.realm.well_known_key(WellKnown::HasInstance);
        let method = self.get_property_key(function, &key)?;
        if let Some(method) = method
            && !matches!(method, Value::Undefined)
        {
            let answer = self.call_value(method, constructor.clone(), vec![object.clone()])?;
            return Ok(answer.to_boolean());
        }
        // Step 4.
        if !function.is_callable() {
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                "right-hand side of 'instanceof' is not callable",
            )));
        }
        // Step 5.
        self.instance_of(object, constructor)
    }

    /// `OrdinaryHasInstance`: the prototype walk on its own.
    pub fn ordinary_instance_of(&mut self, object: &Value, constructor: &Value) -> JsResult<bool> {
        self.instance_of(object, constructor)
    }

    /// Whether `prototype` is in `object`'s prototype chain.
    ///
    /// This is `OrdinaryHasInstance` with the `C.prototype` lookup already done — the shape
    /// ECMA-402's `ChainNumberFormat` needs, because it asks `? OrdinaryHasInstance(%Intl.
    /// NumberFormat%, this)` about an intrinsic prototype the runtime holds directly. A
    /// non-object answers `false`, and each step goes through `[[GetPrototypeOf]]`, so a
    /// proxy receiver walks its own chain (its target's).
    pub fn has_prototype_in_chain(
        &mut self,
        object: &Value,
        prototype: &Gc<JsObject>,
    ) -> JsResult<bool> {
        let Value::Object(object) = object else {
            return Ok(false);
        };
        let mut current = Some(object.clone());
        while let Some(object) = current {
            if object.ptr_eq(prototype) {
                return Ok(true);
            }
            current = self.object_prototype_of(&object)?;
        }
        Ok(false)
    }

    /// `IsArray`: an array, or a proxy whose target is one.
    ///
    /// A proxy answers through `get_proxy_target` rather than through its kind, which is what
    /// makes `Array.isArray(new Proxy([], {}))` true.
    pub fn is_array_value(&self, value: &Value) -> bool {
        match value {
            Value::Object(object) => {
                if let Some(state) = object.proxy_state() {
                    return state.borrow().target.as_ref().is_some_and(|t| t.is_array());
                }
                object.is_array()
            }
            _ => false,
        }
    }

    /// Queue one microtask (`Promise` reaction ordering, `JS_EnqueueJob`).
    ///
    /// The queue holds [`Job`]s rather than closures because a job that captured its arguments
    /// in a Rust closure would hide GC values from the collector. A host-supplied job is
    /// therefore wrapped in a native function and queued with `Job::Reaction`-like semantics:
    /// see [`Interp::enqueue_job_function`].
    pub fn enqueue_job_function(&mut self, function: Value) -> JsResult<()> {
        // A settled, already-rejected-on-nothing promise is the carrier so that a throw out of
        // the handler is reported rather than lost — the same reason a `then` reaction needs a
        // promise to settle.
        let promise = self.new_promise();
        self.fulfill_promise(&promise, Value::Undefined);
        self.jobs.push_back(Job::Reaction {
            handler: Some(function),
            argument: Value::Undefined,
            rejected: false,
            promise,
        });
        Ok(())
    }

    /// §10.3.1 `OrdinaryHasInstance(C, O)`, step for step.
    ///
    /// Four of its steps were missing or wrong, and each one is a test262 case in
    /// `Function/prototype/Symbol.hasInstance/`:
    ///
    /// * step 2 — a non-callable `C` answers `false`, not a `TypeError`;
    /// * step 3 — a **bound function** recurses into `[[BoundTargetFunction]]` (with
    ///   `[[BoundThis]]` standing in for the object when that is an object), which is why
    ///   `f.bind()[Symbol.hasInstance](x)` works at all: a bound function has no
    ///   `prototype` of its own, so without this step the walk below gives `false`;
    /// * step 4 — `Get(C, "prototype")` **propagates** a throwing getter;
    /// * step 6 — a non-object `prototype` is a `TypeError`, not `false`.
    fn instance_of(&mut self, object: &Value, constructor: &Value) -> JsResult<bool> {
        let Value::Object(function) = constructor else {
            return Ok(false);
        };
        if !function.is_callable() {
            return Ok(false);
        }
        // Step 2: `C` has `[[BoundTargetFunction]]`, so the answer is
        // `InstanceofOperator(O, BC)` on the **original** `O`. `[[BoundThis]]` plays no
        // part: substituting it made `bound[Symbol.hasInstance](x)` ask whether the bound
        // receiver is an instance, so every `H.call(boundFn, instance)` answered `false`
        // while `instance instanceof boundFn` answered `true`
        // (`staging/sm/Function/has-instance`). `this-val-bound-target.js` is what pins the
        // bound case, and it passes either way — `BC.bind()` binds `undefined`, not an
        // object.
        if let Some((target, _)) = function.bound_target_and_this() {
            return self.instance_of(object, &target);
        }
        let Value::Object(target) = object else {
            return Ok(false);
        };
        let prototype = self.get_property(function, "prototype")?;
        let Some(Value::Object(prototype)) = prototype else {
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                "function has non-object prototype in instanceof check",
            )));
        };
        // `instanceof` walks `[[GetPrototypeOf]]`, so a proxy answers through its trap —
        // which is also what makes `proxyOfInstance instanceof C` work.
        //
        // Step 6 starts at `O.[[GetPrototypeOf]]()`, not at `O` itself: the walk asks
        // whether `C.prototype` is on `O`'s *chain*. Reading `O` first made
        // `A.prototype instanceof A` — and `Function.prototype instanceof Function`,
        // `Date.prototype instanceof Date` — answer `true`, which is the one object that
        // must answer `false`, because it *is* the prototype being looked for
        // (`staging/sm/Date/prototype-is-not-a-date`).
        let mut current = self.object_prototype_of(target)?;
        while let Some(object) = current {
            if object.ptr_eq(&prototype) {
                return Ok(true);
            }
            current = self.object_prototype_of(&object)?;
        }
        Ok(false)
    }

    /// `[[GetPrototypeOf]]`, with the proxy trap when there is one.
    pub fn object_prototype_of(&mut self, object: &Gc<JsObject>) -> JsResult<Option<Gc<JsObject>>> {
        if let Some(proto) = self.proxy_get_prototype_of(object)? {
            return Ok(proto);
        }
        if let Some(exotic) = object.exotic()
            && let Some(proto) = exotic.get_prototype(self, object)?
        {
            return Ok(proto);
        }
        Ok(object.proto())
    }

    /// `[[SetPrototypeOf]]`, with the proxy trap when there is one.
    pub fn object_set_prototype_of(
        &mut self,
        object: &Gc<JsObject>,
        proto: Option<Gc<JsObject>>,
    ) -> JsResult<bool> {
        if let Some(answer) = self.proxy_set_prototype_of(object, proto.clone())? {
            return Ok(answer);
        }
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.set_prototype(self, object, proto.clone())?
        {
            return Ok(answer);
        }
        // `SetImmutablePrototype`: `%Object.prototype%`'s own prototype is fixed. The
        // refusal is `false` rather than a throw — `Object.setPrototypeOf` turns that into
        // the `TypeError`, `Reflect.setPrototypeOf` returns it, and the `__proto__` setter
        // throws it (`Object/prototype/setPrototypeOf-with-non-circular-values`).
        if self
            .internal_get(object, "_immutable_proto")
            .is_some_and(|flag| flag.to_boolean())
            && !same_proto(object.proto().as_ref(), proto.as_ref())
        {
            return Ok(false);
        }
        // `OrdinarySetPrototypeOf` step 6: a prototype chain that loops is a `TypeError`.
        // Without this `Object.setPrototypeOf(o, o)` returned `true` and left the object
        // inheriting from itself, which every later prototype walk then had to defend
        // against — and `Reflect.setPrototypeOf` reported success for an operation the
        // language says is impossible.
        if let Some(proto) = &proto {
            let mut current = Some(proto.clone());
            let mut guard = 0;
            while let Some(node) = current {
                if node.ptr_eq(object) {
                    // §10.1.2.1 step 5.a: a cycle is `return false`, not a throw —
                    // `Object.setPrototypeOf` turns that `false` into the `TypeError`,
                    // while `Reflect.setPrototypeOf` reports it
                    // (`setPrototypeOf/return-false-if-target-is-prototype-of-proto`).
                    return Ok(false);
                }
                guard += 1;
                if guard > 1000 {
                    break;
                }
                current = node.proto();
            }
        }
        // `OrdinarySetPrototypeOf` step 2: a non-extensible object's prototype is fixed, and
        // re-setting it to the *same* one is a no-op `true`. Missing this made
        // `Reflect.setPrototypeOf(Object.preventExtensions({}), null)` answer `true` and
        // actually reparent the object — and it is what
        // `Proxy/setPrototypeOf/trap-is-undefined-target-is-proxy` trips over, because the
        // forwarding path has nothing else left to refuse it.
        if !object.is_extensible() && !same_proto(object.proto().as_ref(), proto.as_ref()) {
            return Ok(false);
        }
        object.set_proto(proto);
        Ok(true)
    }

    /// `[[HasProperty]]` by key: whether `object` or its prototype chain has `key`.
    ///
    /// The C API's `JS_HasProperty` needs this without going through a `Value` key, which is
    /// what `has_property` takes — and going through that would `ToPropertyKey` a key that is
    /// already one.
    /// `HasProperty(O, P)`.
    ///
    /// One implementation, shared with the `in` operator. It used to be a second copy that
    /// walked the chain with `[[GetOwnProperty]]` — which answers a **proxy** through its
    /// `getOwnPropertyDescriptor` trap instead of its `has` trap, so `HasProperty` on a
    /// proxy ran the wrong hook and could even disagree with `in`. The
    /// `length-exceeding-integer-limit-with-proxy` cases read the trap log back and saw
    /// `GetOwnPropertyDescriptor:0` where the spec asks for `Has:0`.
    pub fn has_property_key(&mut self, object: &Gc<JsObject>, key: &PropertyKey) -> JsResult<bool> {
        self.has_own_or_inherited(object, key)
    }

    /// `[[Set]]` with an explicit receiver, which is what a C caller's `this_obj` is.
    ///
    /// Answers whether the store was accepted. The plain [`Interp::set_property_with_key`]
    /// reports a refusal as an error or a no-op depending on `on_failure`; the C API needs the
    /// boolean as well, and it needs the receiver to be the one the caller named.
    pub fn set_property_with_key_receiver(
        &mut self,
        object: &Gc<JsObject>,
        key: &PropertyKey,
        value: Value,
        receiver: Option<&Value>,
        on_failure: DeleteFailure,
    ) -> JsResult<bool> {
        let receiver = receiver
            .cloned()
            .unwrap_or_else(|| Value::Object(object.clone()));
        if object.proxy_state().is_some() {
            return match self.proxy_set(object, key, value, &receiver)? {
                Some(accepted) => Ok(accepted),
                None => Ok(true),
            };
        }
        // §10.4.6.7: a module namespace's `[[Set]]` always answers false, whatever the
        // receiver. This has to be answered here as well as in the storing path below,
        // because `Reflect.set` reports the refusal as a `bool` instead of raising.
        if object.module_namespace_marker() {
            return Ok(false);
        }
        // §10.4.5.5 step 1.b: a canonical numeric index on an integer-indexed exotic object
        // never reaches `OrdinarySet`, so a setter anywhere on the chain — including
        // `Object.defineProperty(%TypedArray%.prototype, "0", {set})` — must not run.
        // `Set/indexed-value` asserts exactly that by installing a throwing setter there.
        //
        // The three sub-cases are the whole of `key-is-valid-index-*` and friends:
        //
        // * `SameValue(O, Receiver)` stores into the buffer, converting first;
        // * an *invalid* index with a different receiver answers `true` and does nothing,
        //   not even converting `V` (`valueOfCalls` stays 0);
        // * a valid index with a different receiver falls through to
        //   `OrdinarySetWithOwnDescriptor` with the element's own descriptor — so the
        //   value lands on the **receiver**, unconverted, and can be refused by a
        //   non-extensible receiver, an accessor, or a read-only index there.
        //
        // The last one used to write into the view itself, which left `target[0]` changed
        // and `receiver[0]` untouched — backwards.
        if object.typed_array_element_type().is_some()
            && let Some(numeric) = canonical_numeric_index(key)
        {
            // §10.4.5.5 step 1.b.ii: an immutable buffer's canonical index is a **refusal**
            // for every receiver — the view itself, a receiver shadowing it, and an invalid
            // index alike — and it comes *before* the index validity check and before `V`
            // is converted (`immutable-buffer-key-is-canonical-*` records only the two
            // `key.toString` calls). `true` here would be `OrdinarySet` reporting success
            // for a store it never performed.
            if object.typed_array_is_immutable() {
                return Ok(false);
            }
            let same = matches!(&receiver, Value::Object(other) if other.ptr_eq(object));
            if same {
                return self.set_property_with_key_receiver_aware(object, key, value, on_failure);
            }
            if !typed_array_index_is_valid(object, numeric) {
                return Ok(true);
            }
            let Some(receiver) = receiver.as_object().cloned() else {
                return Ok(false);
            };
            if let Some(existing) = self.object_get_own_property(&receiver, key)? {
                if existing.is_accessor() || !existing.writable {
                    return Ok(false);
                }
                let property = Property {
                    value: Some(value),
                    ..existing
                };
                return self.object_define_own_property(&receiver, key, property);
            }
            return self.object_define_own_property(&receiver, key, Property::data(value));
        }
        // `OrdinarySet` answers `false` where a plain assignment is a silent no-op or a
        // `TypeError`, and `Reflect.set` is the one caller that needs that answer:
        // `Set/key-is-not-numeric-index` redefines `sample.foo` as read-only and expects
        // `Reflect.set` to *report* the refusal instead of raising.
        //
        // A receiver that is not the object turns the whole operation into
        // `OrdinarySet(O, P, V, Receiver)`, whose step 2 is a *dispatch* to the prototype's
        // `[[Set]]` rather than a lookup — that is what makes
        // `Reflect.set(Object.create(view), 100, v, view)` reach the view again and convert
        // `V` there (`key-is-out-of-bounds-receiver-is-proto`). The plain path below always
        // writes to `object`, so it cannot express that and is only used when the two are
        // the same.
        let same = matches!(&receiver, Value::Object(other) if other.ptr_eq(object));
        if !same {
            return self.ordinary_set_with_receiver(object, &receiver, key, value, on_failure);
        }
        // Same receiver: the plain path below writes into `object`, which is right, but it
        // reports a refusal only by throwing or ignoring. `Reflect.set` asked for the
        // boolean, so the two step-1 refusals have to be read off the own descriptor here.
        if let Some(existing) = self.object_get_own_property(object, key)? {
            if existing.is_accessor() {
                return match existing.setter.filter(|v| !matches!(v, Value::Undefined)) {
                    Some(setter) => {
                        self.call_value(setter, receiver, vec![value])?;
                        Ok(true)
                    }
                    None => Ok(false),
                };
            }
            if !existing.writable {
                return Ok(false);
            }
        }
        // Otherwise it is an ordinary create-or-write into `object` itself.
        self.set_property_with_key_receiver_aware(object, key, value, on_failure)
    }

    /// `[[IsExtensible]]`, with the proxy trap when there is one.
    pub fn object_is_extensible(&mut self, object: &Gc<JsObject>) -> JsResult<bool> {
        if let Some(answer) = self.proxy_is_extensible(object)? {
            return Ok(answer);
        }
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.is_extensible(self, object)?
        {
            return Ok(answer);
        }
        Ok(object.is_extensible())
    }

    /// `[[PreventExtensions]]`, with the proxy trap when there is one.
    pub fn object_prevent_extensions(&mut self, object: &Gc<JsObject>) -> JsResult<bool> {
        if let Some(answer) = self.proxy_prevent_extensions(object)? {
            return Ok(answer);
        }
        // §10.4.5.3 `Integer-Indexed Exotic Objects.[[PreventExtensions]]`:
        //
        // 1. If `IsTypedArrayFixedLength(O)` is **false**, throw a `TypeError`.
        //
        // A view over a *resizable* `ArrayBuffer` is never fixed-length — even when it was
        // created with an explicit length, because the buffer can still move it. That is
        // what makes `Object.freeze` refuse every such view, including a zero-length one
        // (`freeze/typedarray-backed-by-resizable-buffer`), while a zero-length view over a
        // plain buffer is allowed.
        if let Some((buffer, _, _, _, _)) = object.typed_array_geometry()
            && buffer
                .array_buffer_storage()
                .is_some_and(|storage| storage.borrow().is_resizable())
        {
            return Err(
                self.type_error("cannot prevent extensions on a view over a resizable ArrayBuffer")
            );
        }
        if let Some(exotic) = object.exotic()
            && let Some(answer) = exotic.prevent_extensions(self, object)?
        {
            return Ok(answer);
        }
        object.set_extensible(false);
        Ok(true)
    }

    fn copy_properties(
        &mut self,
        target: &Value,
        source: &Value,
        exclusion: &Value,
    ) -> JsResult<()> {
        // `CopyDataProperties` starts with `ToObject(source)`, so a *string* primitive
        // does contribute: its index properties are own, enumerable and writable, which
        // is why `{..."ab"}` is `{"0":"a","1":"b"}`. Numbers and booleans box to objects
        // with no own properties, so they copy nothing, and spreading `undefined`/`null`
        // is a no-op.
        let Some(target) = target.as_object() else {
            return Ok(());
        };
        let source_object = match source {
            Value::Object(object) => object.clone(),
            Value::String(text) => {
                // Untaken keys are the string's indices, which are code units.
                for index in 0..text.utf16_len() {
                    if let Some(unit) = text.wtf8().unit_at(index) {
                        self.record_data(
                            target,
                            &index.to_string(),
                            self.box_alloc(self.try_string_wtf8(unit))?,
                        )?;
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        // An object *rest* element passes the keys already taken by the literal part as
        // an array of **key values**; a spread passes `null`, which excludes nothing. The
        // array is read by its elements rather than by its own property names, and the
        // values stay `PropertyKey`s: a computed key can be a symbol, and
        // `{[sym]: a, ...rest}` has to leave `sym` out of `rest`
        // (`object-rest-proxy-gopd-not-called-on-excluded-keys`). Flattening them to
        // strings made a symbol exclusion a no-op.
        let mut excluded: Vec<PropertyKey> = Vec::new();
        if let Value::Object(list) = exclusion
            && let Some(length) = list.array_length()
        {
            for index in 0..length {
                if let Some(value) = list.array_get(index) {
                    excluded.push(self.propkey(&value)?);
                }
            }
        }
        let source = &source_object;
        // Through `[[OwnPropertyKeys]]` and `[[Get]]`, so `{...proxy}` asks the handler.
        // Reading the property table directly made every spread of a proxy empty.
        let keys = self.object_own_property_keys(source)?;
        for as_key in keys {
            // §7.3.25 step 4 walks `[[OwnPropertyKeys]]`, so **symbol**-keyed properties
            // are copied as well — `{...{[Symbol("s")]: 1}}` has one own symbol key.
            // Skipping them silently lost every symbol on every spread and every object
            // rest element (`obj-rest-order`).
            //
            if excluded.contains(&as_key) {
                continue;
            }
            let enumerable = self
                .object_get_own_property(source, &as_key)?
                .is_some_and(|property| property.enumerable);
            if !enumerable {
                continue;
            }
            let value = self
                .get_property_key(source, &as_key)?
                .unwrap_or(Value::Undefined);
            self.prop_alloc(target.try_define_data_key(self.heap, &as_key, value))?;
        }
        Ok(())
    }

    // -- iteration ---------------------------------------------------------

    /// One object's own keys in enumeration order: array indices ascending, then the
    /// rest in insertion order.
    ///
    /// An index is ASCII, so a key with no `&str` form is never one. The flag says
    /// whether the key is enumerable, which the caller resolves per key because an
    /// array's elements are not in the same store as its named properties.
    fn order_own_keys(own: Vec<(crate::value::Wtf8, bool)>) -> Vec<(crate::value::Wtf8, bool)> {
        // An index can arrive twice, once from the array's element store and once from
        // its property map, so the numeric keys go through a map that keeps the
        // enumerable answer if either source gave one.
        let mut numeric: std::collections::BTreeMap<u32, bool> = std::collections::BTreeMap::new();
        for (key, enumerable) in &own {
            if let Some(index) = key.as_str().and_then(array_index) {
                let entry = numeric.entry(index).or_insert(false);
                *entry = *entry || *enumerable;
            }
        }
        let mut ordered: Vec<(crate::value::Wtf8, bool)> = numeric
            .into_iter()
            .map(|(index, enumerable)| (crate::value::Wtf8::new(index.to_string()), enumerable))
            .collect();
        ordered.extend(
            own.into_iter()
                .filter(|(key, _)| key.as_str().and_then(array_index).is_none()),
        );
        ordered
    }

    /// Build the key list a `for-in` loop walks.
    ///
    /// The order is the specification's: own properties before inherited ones, and
    /// within one object the integer-like keys in ascending numeric order ahead of the
    /// string keys in insertion order. A shadowed key only appears once, and a key that
    /// is a non-enumerable own property anywhere nearer is skipped entirely.
    fn for_in_record(&mut self, value: &Value) -> JsResult<Gc<JsObject>> {
        let record = self.box_alloc(self.try_new_object(None))?;
        let mut keys: Vec<crate::value::Wtf8> = Vec::new();
        // A proxy supplies its own key list, and — the reason this is not just another
        // branch of the ordinary walk — *re-decides* whether each key is enumerable as
        // the loop goes. `record.__proxy` marks that, and `for_in_advance` re-reads the
        // descriptor there.
        if let Value::Object(object) = value
            && object.proxy_state().is_some()
        {
            let own = self
                .proxy_own_keys(object)?
                .unwrap_or_else(|| object.own_property_keys());
            let mut ordered: Vec<PropertyKey> = Vec::with_capacity(own.len());
            let mut numeric: Vec<u32> = Vec::new();
            let mut rest: Vec<PropertyKey> = Vec::new();
            for key in own {
                match key.as_str().and_then(array_index) {
                    Some(index) => numeric.push(index),
                    None => rest.push(key),
                }
            }
            numeric.sort_unstable();
            ordered.extend(
                numeric
                    .into_iter()
                    .map(|index| PropertyKey::from(index.to_string())),
            );
            ordered.extend(rest);
            for (index, key) in ordered.into_iter().enumerate() {
                self.record_data(&record, &index.to_string(), self.key_value(&key))?;
            }
            self.record_data(&record, "__index", Value::Int(0))?;
            // The mark that makes `for_in_advance` re-ask the proxy per key.
            self.record_data(&record, "__proxy", Value::Object(object.clone()))?;
            return Ok(record);
        }
        if let Value::Object(object) = value {
            let mut chain = vec![object.clone()];
            chain.extend(object.chain());
            // Every own string key the walk has seen, enumerable or not. A
            // non-enumerable own property still hides a same-named enumerable one
            // further up the chain, so `Object.defineProperty(a, "x", {value: 1})`
            // keeps `x` out of the loop even when the prototype has one.
            let mut visited: Vec<crate::value::Wtf8> = Vec::new();
            for object in chain {
                // A namespace's bindings are materialised by `[[GetOwnProperty]]`, and a
                // binding still in its dead zone throws there (§10.4.6.8). Enumerating
                // through the raw table skipped that, so `for (var k in ns)` on a namespace
                // whose module was still evaluating saw the keys and read `undefined`
                // (`namespace/internals/enumerate-binding-uninit`).
                if object.module_namespace_marker() {
                    for key in object.own_property_keys() {
                        self.object_get_own_property(&object, &key)?;
                    }
                }
                let mut own: Vec<(crate::value::Wtf8, bool)> = object
                    .own_property_keys()
                    .iter()
                    .filter_map(|key| key.as_wtf8().cloned())
                    .map(|key| {
                        let enumerable = object
                            .own_property(&key.to_string_lossy())
                            .map(|property| property.enumerable)
                            .unwrap_or(false);
                        (key, enumerable)
                    })
                    .collect();
                // A typed array's elements are not in the property table either: they live in
                // the underlying buffer, so the `own_property` filter above reported every
                // index as non-enumerable and `for (const k in new Uint8Array(3))` enumerated
                // nothing while `Object.keys` listed `0,1,2`
                // (`statements/for-in/resizable-buffer`). A length-tracking view asks the
                // buffer for its length, which is what `typed_array_length` does.
                if let Some(length) = object.typed_array_length() {
                    for index in 0..length {
                        own.push((crate::value::Wtf8::new(index.to_string()), true));
                    }
                }
                if let Some(length) = object.array_length() {
                    own.retain(|(key, _)| key.as_str() != Some("length"));
                    for index in 0..length {
                        // A dense element is enumerable; a **hole** is not there at all —
                        // and a hole is also what an index with a recorded descriptor
                        // leaves behind, in which case the table entry above already
                        // carries the real attributes (`defineProperties/15.2.3.7-6-a-198`
                        // defines index 0 non-enumerable and `for…in` must skip it).
                        if let Some(value) = object.array_get(index)
                            && !matches!(value, Value::Hole)
                        {
                            own.push((crate::value::Wtf8::new(index.to_string()), true));
                        }
                    }
                }
                // Integer-like keys come first in ascending order, then the rest in
                // insertion order — and the ordering is *per object*, not for the chain
                // as a whole: one pass over every collected key lifted a prototype's
                // `"4"` above the target's own `x`/`y`, which is not the order
                // `for…in` reports.
                for (key, enumerable) in Self::order_own_keys(own) {
                    if visited.contains(&key) {
                        continue;
                    }
                    visited.push(key.clone());
                    if enumerable {
                        keys.push(key);
                    }
                }
            }
        }
        for (index, key) in keys.into_iter().enumerate() {
            self.record_data(
                &record,
                &index.to_string(),
                self.box_alloc(self.try_string_wtf8(key))?,
            )?;
        }
        self.record_data(&record, "__index", Value::Int(0))?;
        // The object the walk started from, so `for_in_advance` can ask again whether a
        // key is still a live enumerable property. `EnumerateObjectProperties` asks
        // `[[GetOwnProperty]]` as the loop *reaches* each key, which is why deleting a
        // property before its turn drops it from the rest of the iteration
        // (`S12.6.4_A7_T2`: `for (var k in o) { delete o.b; … }` must not visit `b`).
        if let Value::Object(object) = value {
            self.record_data(&record, "__target", Value::Object(object.clone()))?;
        }
        Ok(record)
    }

    /// Add one entry to a `for…in` record object, with the property-table growth mapped to
    /// the script-visible `InternalError`.
    fn record_data(&mut self, record: &Gc<JsObject>, key: &str, value: Value) -> JsResult<()> {
        self.prop_alloc(record.try_define_data_key(self.heap, &PropertyKey::from(key), value))
    }

    /// The next key of a `for…in` record, `None` when the loop is done.
    ///
    /// For a proxy the descriptor is re-read on *every* step rather than filtered once up
    /// front: the spec's `EnumerateObjectProperties` asks `[[GetOwnProperty]]` per key as
    /// the loop reaches it, so a handler that stops reporting a key partway through drops
    /// it from the rest of the iteration. Snapshotting the list instead kept yielding a
    /// key the handler had already withdrawn.
    fn for_in_advance(&mut self, record: &Value) -> JsResult<Option<String>> {
        let Value::Object(record) = record else {
            return Ok(None);
        };
        let proxy = record
            .own_property("__proxy")
            .and_then(|property| property.value);
        loop {
            let index = record
                .own_property("__index")
                .and_then(|property| property.value)
                .map(|value| value.to_int32())
                .unwrap_or(0);
            let Some(candidate) = record
                .own_property(&index.to_string())
                .and_then(|property| property.value)
            else {
                return Ok(None);
            };
            record.define_data("__index", Value::Int(index + 1));
            let text = candidate.to_js_string();
            let Some(Value::Object(proxy)) = &proxy else {
                // Not a proxy: the key list was a snapshot, so the property may have been
                // deleted (or made non-enumerable) since. §14.7.5.9's
                // `EnumerateObjectProperties` asks the object again as each key is
                // reached, and a key that is gone is simply not visited.
                let Some(Value::Object(target)) = record
                    .own_property("__target")
                    .and_then(|property| property.value)
                else {
                    return Ok(Some(text));
                };
                let key = PropertyKey::from(text.as_str());
                if lookup_key(&target, &key).is_some_and(|(_, property)| property.enumerable) {
                    return Ok(Some(text));
                }
                continue;
            };
            // The candidate is already a key string here, so the lookup does not need a
            // second `ToPropertyKey` conversion.
            let key = PropertyKey::from(text.as_str());
            let live = match self.proxy_get_own_property(proxy, &key)? {
                Some(descriptor) => descriptor,
                // Not a proxy after all, or it lost its state: fall back to the target.
                None => proxy.own_property_key(&key),
            };
            if live.is_some_and(|property| property.enumerable) {
                return Ok(Some(text));
            }
            // Withdrawn or non-enumerable: this key is skipped, and the loop looks at the
            // next one.
        }
    }

    /// The iterator for `for-of`: the object and its `next` method.
    ///
    /// An object that already carries a `next` method is used as it is — that is what
    /// `arr.values()` returns — and only arrays and strings get the built-in
    /// sequence iterator.
    /// Whether `value` has a callable `Symbol.iterator`, i.e. `GetMethod` succeeds.
    ///
    /// Callers that must choose between the iterable and the array-like protocol — the
    /// typed-array constructor is the main one — need to ask *before* committing to one.
    pub fn has_iterator(&mut self, value: &Value) -> JsResult<bool> {
        Ok(self.iterator_method(value)?.is_some())
    }

    /// `GetMethod(value, %Symbol.iterator%)`: the method, or `None` when the value is not
    /// iterable.
    ///
    /// Split out from [`Interp::has_iterator`] because a caller that then *walks* the
    /// iterator would read `@@iterator` twice — once to ask whether it is there and once
    /// inside `GetIteratorFromMethod`. That is observable through a getter, and
    /// `%TypedArray%.from` is asserted to read it exactly once
    /// (`TypedArrayConstructors/from/custom-ctor-returns-immutable-arraybuffer`, whose
    /// expected log starts with a single `get source[Symbol.iterator]`).
    pub fn iterator_method(&mut self, value: &Value) -> JsResult<Option<Value>> {
        let key = self.realm.well_known_key(WellKnown::Iterator);
        let method = self.read_field_key(value, &key)?;
        if matches!(method, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        if !matches!(&method, Value::Object(object) if object.is_callable()) {
            return Err(self.type_error("Symbol.iterator is not callable"));
        }
        Ok(Some(method))
    }

    /// Collect everything an iterable yields.
    ///
    /// The cap is a guard against a generator that never ends: an unbounded collect would
    /// be an out-of-memory abort rather than a catchable error. The spec has no such bound,
    /// so exceeding it is a `RangeError` — a deliberate resource limit, the same shape as
    /// `MAX_ARRAY_LIKE` in the `Array` builtins.
    pub fn collect_iterable(&mut self, value: &Value) -> JsResult<Vec<Value>> {
        let method = self
            .iterator_method(value)?
            .ok_or_else(|| self.type_error("value is not iterable"))?;
        self.collect_with_method(value, method)
    }

    /// As [`Interp::collect_iterable`], but with `@@iterator` already in hand.
    ///
    /// `%TypedArray%.from` gets the method here rather than letting `collect_iterable` look
    /// it up again: a getter on `Symbol.iterator` must run exactly once.
    pub fn collect_with_method(&mut self, value: &Value, method: Value) -> JsResult<Vec<Value>> {
        let iterator = self.get_iterator_from_method(value, method)?;
        self.collect_from(iterator)
    }

    /// The walking half of [`Interp::collect_iterable`], from an iterator already started.
    fn collect_from(&mut self, iterator: crate::interp::Iterator) -> JsResult<Vec<Value>> {
        const MAX_ITEMS: usize = 1 << 24;
        let mut out = Vec::new();
        loop {
            let (element, done) = self.iterator_step(&iterator)?;
            if done {
                return Ok(out);
            }
            self.try_push(&mut out, element)?;
            if out.len() > MAX_ITEMS {
                // Close before refusing: the walk is being abandoned, so the iterator's
                // `return` has to run (§7.4.6). Leaving it open left a `finally` block
                // unrun and a locked resource unreleased.
                self.close_iterator_after_throw(&iterator)?;
                return Err(self.range_error("iterable is too long to collect"));
            }
        }
    }

    /// The realm a constructor belongs to, with only its exception behaviour observable
    /// here: every realm in this engine shares its intrinsics, so the useful part of
    /// §10.2.1 `GetFunctionRealm` is unwrapping bound functions and proxies. A revoked
    /// proxy has no `[[ProxyTarget]]` and throws.
    pub(crate) fn get_function_realm(&mut self, function: &Gc<JsObject>) -> JsResult<()> {
        if function.proxy_state().is_some() {
            let Some((target, _handler)) = self.proxy_parts(function)? else {
                unreachable!("a proxy has parts unless it is revoked");
            };
            return self.get_function_realm(&target);
        }
        let bound = function.with(|data| match &data.kind {
            ObjectKind::Function(Callable::Bound { target, .. }) => Some(target.clone()),
            _ => None,
        });
        match bound {
            Some(target) => match target.as_object() {
                Some(target) => self.get_function_realm(target),
                None => Ok(()),
            },
            None => Ok(()),
        }
    }

    /// `OrdinaryCreateFromConstructor(new.target, default_proto)`.
    ///
    /// A native constructor calls this once it has validated its arguments, which is the
    /// order the spec uses for `Promise`, the typed arrays and `DataView`: a bad argument is
    /// a `TypeError` *before* `new.target.prototype` is read, so a throwing getter there is
    /// never reached. The prototype comes from `new.target` when it is an object, and from
    /// `default_proto` otherwise.
    pub fn new_ctor_instance(&mut self, default_proto: Gc<JsObject>) -> JsResult<Gc<JsObject>> {
        let proto = self.ctor_prototype(default_proto)?;
        self.box_alloc(self.try_new_object(Some(proto)))
    }

    /// An **array** whose prototype comes from `new.target`.
    ///
    /// `class A extends Array {}` has to make `new A(3)` an `A` — the reference builds the
    /// instance from `new.target.prototype`, and building a plain array instead made every
    /// subclass lose its identity, which in turn made `ArraySpeciesCreate` useless.
    pub fn new_ctor_array(&mut self) -> JsResult<Gc<JsObject>> {
        let proto = self.ctor_prototype(self.realm.array_proto.clone())?;
        Ok(JsObject::array(self.heap, Some(proto), 0))
    }

    /// `new.target.prototype` when this is a construction, or `None` for a plain call.
    ///
    /// The `Option` form is for the constructors that build their instance in a helper which
    /// also serves internal callers: `new_promise` is reached both from `new Sub(…)` and
    /// from `await`'s internal promise, and only the first has a `new.target`.
    fn ctor_prototype_opt(
        &mut self,
        default_proto: Option<Gc<JsObject>>,
    ) -> JsResult<Option<Gc<JsObject>>> {
        // `active_new_target`: by the time a native constructor runs, `call_value` has
        // already consumed the parked value.
        let Some(target) = self
            .active_new_target
            .as_object()
            .cloned()
            .map(Value::Object)
        else {
            return Ok(default_proto);
        };
        let Some(target) = target.as_object().cloned() else {
            return Ok(default_proto);
        };
        match self.get_property(&target, "prototype")? {
            Some(Value::Object(proto)) => Ok(Some(proto)),
            _ => {
                self.get_function_realm(&target)?;
                Ok(default_proto)
            }
        }
    }

    /// `new.target.prototype`, or `default_proto` when this is a plain call.
    pub(crate) fn ctor_prototype(&mut self, default_proto: Gc<JsObject>) -> JsResult<Gc<JsObject>> {
        let Some(target) = self.active_new_target.as_object().cloned() else {
            return Ok(default_proto);
        };
        match self.get_property(&target, "prototype")? {
            Some(Value::Object(proto)) => Ok(proto),
            _ => {
                self.get_function_realm(&target)?;
                Ok(default_proto)
            }
        }
    }

    /// `CreateDataPropertyOrThrow(O, key, value)`.
    ///
    /// A *definition*, not an assignment. The difference is visible the moment the target
    /// has a non-writable index — `Array.of.call(A, 2)` where `A`'s constructor froze
    /// `"0"` — because `Set` would silently skip the write while `CreateDataProperty`
    /// replaces the descriptor. It is a `TypeError` only when the definition itself is
    /// refused (`configurable: false`).
    ///
    /// The fast path exists because this is called once per element by `map`, `filter`,
    /// `slice` and friends: a plain array with no custom element descriptors and a writable
    /// `length` can store straight into its element vector.
    pub fn create_data_property_or_throw(
        &mut self,
        object: &Gc<JsObject>,
        index: usize,
        value: Value,
    ) -> JsResult<()> {
        // A proxy is excluded on both counts below. `is_array` answers `true` for a proxy of
        // an array (that is what `Array.isArray` must say), so the element fast path would
        // write into the *proxy's* empty vector and skip its `defineProperty` trap; and the
        // `[[GetOwnProperty]]` guard below would run a `getOwnPropertyDescriptor` trap that
        // `CreateDataProperty` never asks for. `splice/property-traps-order-with-species`
        // records the exact trap sequence.
        if object.proxy_state().is_none()
            && object.is_array()
            && object.elements_writable()
            && !object.has_element_descriptors()
            && object.is_extensible()
            && self.array_alloc(object.try_array_set(self.heap, index, value.clone()))?
        {
            return Ok(());
        }
        let key = PropertyKey::from(index.to_string());
        let property = Property {
            value: Some(value),
            writable: true,
            enumerable: true,
            configurable: true,
            ..Property::default()
        };
        // `CreateDataProperty` always asks for the default attributes, so it can only ever
        // replace a property that is already configurable — §10.1.6.3 step 4.a.ii refuses
        // the rest. Checking here rather than inside `object_define_own_property` is
        // deliberate: that function receives a fully-populated `Property` and cannot tell
        // an omitted attribute from an explicit `false`, so the generic check it would need
        // rejects legal partial redefinitions like `{value: 1002}` on a non-configurable
        // writable property (that cost eight `Object/defineProperty` tests).
        if object.proxy_state().is_none()
            && let Some(existing) = self.object_get_own_property(object, &key)?
            && !existing.configurable
        {
            return Err(self.type_error("cannot create the property"));
        }
        if self.object_define_own_property(object, &key, property)? {
            return Ok(());
        }
        Err(self.type_error("cannot create the property"))
    }

    /// `CreateDataPropertyOrThrow(O, P, V)` for a **string** key.
    ///
    /// [`Interp::create_data_property_or_throw`] takes an array index because that is what
    /// its callers have; this is the same operation for the named properties a built-in
    /// defines on a result (`"index"`, `"input"`, `"groups"`). The distinction matters:
    /// `CreateDataProperty` bypasses the prototype chain, so an accessor installed on
    /// `Array.prototype` cannot see it — while `Set` would run that accessor.
    pub fn create_named_data_property_or_throw(
        &mut self,
        object: &Gc<JsObject>,
        key: &str,
        value: Value,
    ) -> JsResult<()> {
        let key = PropertyKey::from(key);
        let property = Property {
            value: Some(value),
            writable: true,
            enumerable: true,
            configurable: true,
            ..Property::default()
        };
        if object.proxy_state().is_none()
            && let Some(existing) = self.object_get_own_property(object, &key)?
            && !existing.configurable
        {
            return Err(self.type_error("cannot create the property"));
        }
        if self.object_define_own_property(object, &key, property)? {
            return Ok(());
        }
        Err(self.type_error("cannot create the property"))
    }

    /// §7.3.20 `SpeciesConstructor(O, defaultConstructor)`.
    ///
    /// `O.constructor[Symbol.species]` decides what a derived array/collection is built
    /// from: `undefined`/`null` falls back to the intrinsic, anything that is not a
    /// constructor is a `TypeError`. A non-object `constructor` is a `TypeError` too, and
    /// note it is `Get` *twice* — once for `constructor`, once for the symbol — so both can
    /// run user code and both can throw.
    pub fn species_constructor(
        &mut self,
        object: &Gc<JsObject>,
        default: Value,
    ) -> JsResult<Value> {
        let Some(constructor) = self.get_property(object, "constructor")? else {
            return Ok(default);
        };
        let constructor = match constructor {
            Value::Undefined => return Ok(default),
            Value::Object(constructor) => constructor,
            _ => return Err(self.type_error("constructor is not an object")),
        };
        let key = self.realm.well_known_key(WellKnown::Species);
        let species = self.get_property_key(&constructor, &key)?;
        match species {
            None | Some(Value::Undefined) | Some(Value::Null) => Ok(default),
            Some(Value::Object(object)) if object.is_constructor() => Ok(Value::Object(object)),
            Some(_) => Err(self.type_error("species is not a constructor")),
        }
    }

    /// §7.3.21 `ArraySpeciesCreate(originalArray, length)`.
    ///
    /// The result is an array of `length` holes whose prototype comes from
    /// `originalArray.constructor[Symbol.species]`. Only an *array* receiver takes the
    /// species route: `Array.prototype.map.call({length: 2}, f)` makes a plain array, which
    /// is why the `IsArray` check is the first step and not an optimisation.
    pub fn array_species_create(
        &mut self,
        original: &Value,
        length: usize,
    ) -> JsResult<Gc<JsObject>> {
        // §23.1.3.1.1 step 3 is `ArrayCreate(length)`, and §10.4.2.2 refuses a length past
        // `2**32 - 1` with a `RangeError` — whatever `original` turns out to be. Checking it
        // on the *default* paths only is not enough: `Array.prototype.slice.call({length:
        // 2**32}, 0)` takes the `!object.is_array()` shortcut straight to
        // `new_array_of_length` (`slice/create-non-array-invalid-len`).
        // `ArrayCreate(length)` is only reached when the result is a **plain array of this
        // realm** — the species may be a user function that ignores the length entirely, and
        // then `2**53 - 1` is not its problem
        // (`splice/create-species-length-exceeding-integer-limit` has a species that answers
        // a short proxy and expects the copy loop to run).
        let default = |interp: &Interp<'_>| -> JsResult<Gc<JsObject>> {
            if length > ARRAY_CREATE_LIMIT {
                return Err(interp.range_error("invalid array length"));
            }
            interp.box_alloc(interp.try_new_array_of_length(length))
        };
        let Some(object) = original.as_object().cloned() else {
            return default(self);
        };
        if !object.is_array() {
            return default(self);
        }
        // A `constructor` that *is* this realm's `Array` means "the default", and skipping
        // it here is what keeps `Array.prototype.map` from calling `Array` at all.
        let Some(constructor) = self.get_property(&object, "constructor")? else {
            return default(self);
        };
        let species = match constructor {
            Value::Undefined => return self.box_alloc(self.try_new_array_of_length(length)),
            Value::Object(constructor) if self.is_intrinsic_array(&constructor) => {
                return default(self);
            }
            Value::Object(constructor) => {
                let key = self.realm.well_known_key(WellKnown::Species);
                match self.get_property_key(&constructor, &key)? {
                    None | Some(Value::Undefined) | Some(Value::Null) => {
                        return default(self);
                    }
                    Some(species) => species,
                }
            }
            // §23.1.3.1.1 step 5: a `constructor` that is neither `undefined` nor an object
            // is a `TypeError`, not "the default". Treating it as the default made
            // `[].constructor = null; [].flat()` answer `[]` where the spec raises —
            // `flat/non-object-ctor-throws`, `flatMap/this-value-ctor-non-object` and
            // `concat/create-ctor-non-object` are the same rule three times.
            _ => return Err(self.type_error("constructor is not an object")),
        };
        // `IsConstructor(species)` decides whether step 7 may construct at all; a species
        // that is merely callable is the `create-species-non-ctor` case.
        if !matches!(&species, Value::Object(object) if object.is_constructor()) {
            return Err(self.type_error("species is not a constructor"));
        }
        // The length goes in as a **Number**: `Value::Int(length as i32)` wrapped at
        // `2**32` and turned `2**53 - 1` into `-1`, which a species reading its argument
        // sees (`splice/create-species-length-exceeding-integer-limit` checks it).
        let created = self.construct(
            species.clone(),
            species,
            vec![crate::object::length_value(length)],
        )?;
        let Some(created) = created.as_object().cloned() else {
            return Err(self.type_error("species constructor did not answer an object"));
        };
        // `ArraySpeciesCreate` does **not** require an array here — that check belongs to
        // `TypedArraySpeciesCreate`. `Array.prototype.concat`'s species may answer a plain
        // object, and `create-species-with-non-writable-property` asserts exactly that.
        // The length is set for the array case; the generic case is the caller's
        // `Set(A, "length", …)`.
        if created.is_array() {
            created.array_set_length(self.heap, length);
        }
        Ok(created)
    }

    /// Whether `object` is this realm's `%Array%`.
    fn is_intrinsic_array(&self, object: &Gc<JsObject>) -> bool {
        self.realm
            .array_constructor
            .as_ref()
            .is_some_and(|array| array.ptr_eq(object))
    }

    /// A fresh `length`-hole array with the intrinsic prototype.
    pub fn new_array_of_length(&self, length: usize) -> Gc<JsObject> {
        match self.try_new_array_of_length(length) {
            Ok(array) => array,
            Err(_) => out_of_memory_abort::<Gc<JsObject>>(),
        }
    }

    /// [`Interp::new_array_of_length`], answering an error when the box cannot be
    /// allocated.
    #[doc(hidden)]
    pub fn try_new_array_of_length(
        &self,
        length: usize,
    ) -> Result<Gc<JsObject>, js_gc::GcAllocError> {
        let array = JsObject::try_array(self.heap, Some(self.realm.array_proto.clone()), 0)?;
        array.array_set_length(self.heap, length);
        Ok(array)
    }

    /// Whether this call is a construction, i.e. `new.target` is defined.
    ///
    /// A native constructor receives `this = undefined` (it builds its own instance), so it
    /// cannot use "`this` is not an object" to tell `Ctor()` from `new Ctor()` — this can.
    /// The native function currently executing, if any.
    pub fn current_native(&self) -> Option<Gc<JsObject>> {
        self.current_native.clone()
    }

    /// Whether this call is a construction, i.e. `new.target` is defined.
    pub fn is_constructing(&self) -> bool {
        // `active_new_target`, not `pending_new_target`: the parked value is consumed by
        // `call_value` before a native runs, so by the time a constructor body asks, the
        // answer is only in the active slot.
        matches!(self.active_new_target, Value::Object(_))
    }

    /// The `TypeError` a constructor too primitive to have a wrapper raises.
    ///
    /// `BigInt` and `Symbol` are *constructors* as far as `[[Construct]]` is concerned —
    /// the reference creates both with `JS_CFUNC_constructor_or_func` — and the refusal
    /// happens inside the native function, which is why the trace carries an
    /// `at BigInt (native)` frame. The message names `new.target`, not the callee: a
    /// `class B extends BigInt {}` constructed as `new B(1)` reports `B is not a
    /// constructor`, and an unnamed one reports the leading space of `" is not a
    /// constructor"` because the reference formats the empty name as it is.
    ///
    /// It is also the answer for a `new.target` that cannot be named at all — not a
    /// function, or a throwing `name` getter — where the reference falls back to the bare
    /// `not a constructor`.
    pub fn not_a_constructor_error(&mut self) -> Signal {
        let target = self.active_new_target.clone();
        self.not_a_constructor_error_for(target)
    }

    /// The same `TypeError` for an explicit target, for the callers that check
    /// `IsConstructor` themselves — `Reflect.construct` does, on its third argument.
    pub fn not_a_constructor_error_for(&mut self, target: Value) -> Signal {
        let target = match target {
            Value::Object(target) if target.is_callable() => target,
            _ => return self.type_error("not a constructor"),
        };
        let name = match self.get_property(&target, "name") {
            Ok(Some(value)) => value.to_js_string(),
            _ => return self.type_error("not a constructor"),
        };
        self.type_error(format!("{name} is not a constructor"))
    }

    /// Whether the pending `new.target` needs its own `prototype` honoured by the constructor.
    ///
    /// True whenever `new.target` is not the callee itself, or when it has no usable
    /// `prototype` — the cases where reading the property is observable at all.
    pub fn new_target_is_custom(&mut self, callee: &Gc<JsObject>) -> bool {
        match &self.active_new_target {
            Value::Object(target) => !target.ptr_eq(callee),
            Value::Undefined => false,
            _ => true,
        }
    }

    /// The symbol key for one of the engine's own hidden slots.
    ///
    /// Cached on the realm, so every object of a kind shares one key and a slot can be
    /// read back by name.
    /// Whether any object on `object`'s **prototype chain** owns an array index.
    ///
    /// The one question the array methods' dense fast paths have to ask before touching the
    /// element vector: `[[Set]]` and `HasProperty` both consult the chain first, so an
    /// `Array.prototype[0]` accessor, or a prototype that supplies an element, makes the
    /// vector an unreliable answer. Walking the chain once per call is cheap because a
    /// prototype almost never holds an index.
    pub fn prototype_chain_has_indexed_property(&self, object: &Gc<JsObject>) -> bool {
        let mut current = object.proto();
        // Bounded, like every other prototype walk here: a proxy can answer a cycle.
        for _ in 0..10_000 {
            let Some(proto) = current else {
                return false;
            };
            if proto.has_indexed_own_property() {
                return true;
            }
            current = proto.proto();
        }
        false
    }

    /// The hidden symbol a named internal slot is keyed by, created on first use.
    ///
    /// One symbol per name per realm, so `internal_set` and `internal_get` agree without
    /// either keeping a table of its own.
    pub fn internal_slot(&self, name: &'static str) -> PropertyKey {
        if let Some(Value::Symbol(symbol)) = self.realm.internal_slots.borrow().get(name) {
            return PropertyKey::Symbol(symbol.clone());
        }
        let symbol = Gc::new(self.heap, crate::value::JsSymbol::hidden(name));
        self.realm
            .internal_slots
            .borrow_mut()
            .insert(name, Value::Symbol(symbol.clone()));
        PropertyKey::Symbol(symbol)
    }

    /// Read a hidden slot, or `None` when the object has none of that name.
    pub fn internal_get(&self, object: &Gc<JsObject>, name: &'static str) -> Option<Value> {
        let slots = self.realm.internal_slots.borrow();
        let Value::Symbol(symbol) = slots.get(name)? else {
            return None;
        };
        object
            .own_property_key(&PropertyKey::Symbol(symbol.clone()))
            .and_then(|property| property.value)
    }

    /// Define a hidden slot.
    pub fn internal_set(&self, object: &Gc<JsObject>, name: &'static str, value: Value) {
        let key = self.internal_slot(name);
        object.define_key(&key, Property::with_attributes(value, false, false));
    }

    /// `GetIterator(value)`: the real `Symbol.iterator` protocol.
    ///
    /// The method is looked up on the value (through its prototype), called with no
    /// arguments, and its result becomes the iterator. A generator gets here through
    /// `%GeneratorPrototype%[Symbol.iterator]`, which answers `this`; an array through
    /// `Array.prototype[Symbol.iterator]`, which builds a one-shot index iterator.
    ///
    /// This used to be a shortcut — "has a callable `next`, or is an array" — because
    /// there were no symbols to key the protocol on. Now that there are, the shortcut is
    /// gone: a `for…of` over `null`, over a plain object, or over an object whose
    /// `Symbol.iterator` is not callable all report the same `TypeError` the reference
    /// does, and a user-defined iterable works without a special case.
    /// `GetIterator(value, async)`: `Symbol.asyncIterator`, falling back to
    /// `Symbol.iterator`.
    ///
    /// The fallback is what makes `for await (x of [1,2])` work: a plain synchronous
    /// iterable is legal there, and each value it produces is simply already settled by
    /// the time the `await` around it runs.
    fn get_async_iterator(&mut self, value: &Value) -> JsResult<Iterator> {
        let async_key = self.realm.well_known_key(WellKnown::AsyncIterator);
        let method = self.read_field_key(value, &async_key)?;
        // §7.4.2 GetIterator with `async` reads `@@asyncIterator` first, and only falls back
        // to the synchronous `@@iterator` when that is `undefined` or `null`. A method that
        // is *present but not callable* is a TypeError — it does not mean "try the other
        // one". Treating it as absent read `Symbol.iterator` too and ran whatever it found,
        // which is the opposite of what the test's `get [Symbol.iterator]() { throw }`
        // guard is there to catch.
        let absent = matches!(method, Value::Undefined | Value::Null);
        if !absent {
            let Value::Object(object) = &method else {
                return Err(Signal::Throw(
                    self.make_error("TypeError", "value is not iterable"),
                ));
            };
            if !object.is_callable() {
                return Err(Signal::Throw(
                    self.make_error("TypeError", "value is not iterable"),
                ));
            }
        }
        if absent {
            // §7.4.2 step 5: the synchronous iterator is **wrapped**. `for await` and an async
            // generator's `yield*` both reach here, and the wrapper is what puts
            // `PromiseResolve(%Promise%, value)` between the sync iterator's `value` and the
            // caller — a poisoned `constructor` on that value rejects instead of being
            // yielded, and a rejection closes the synchronous iterator first.
            let sync = self.get_iterator(value)?;
            return self.async_from_sync_iterator(sync);
        }
        let iterator = self.call_value(method, value.clone(), Vec::new())?;
        if !matches!(iterator, Value::Object(_)) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "iterator is not an object"),
            ));
        }
        let next = self.read_field(&iterator, "next")?;
        Ok(Iterator {
            object: iterator,
            next,
        })
    }

    /// `CreateAsyncFromSyncIterator(syncIteratorRecord)` (§27.1.4.1).
    ///
    /// The wrapper itself is script (see [`crate::builtins::async_from_sync`]); this only
    /// hands it the record and reads back its `next`. Both are properties of the wrapper, so
    /// the returned [`Iterator`] steps through `%AsyncFromSyncIteratorPrototype%.next`.
    fn async_from_sync_iterator(&mut self, sync: Iterator) -> JsResult<Iterator> {
        let Some(factory) = self.realm.async_from_sync.clone() else {
            // No wrapper installed (a realm whose heap refused to hold it): fall back to the
            // raw synchronous iterator rather than refusing to iterate at all.
            return Ok(sync);
        };
        let wrapper = self.call_value(factory, Value::Undefined, vec![sync.object, sync.next])?;
        let next = self.read_field(&wrapper, "next")?;
        Ok(Iterator {
            object: wrapper,
            next,
        })
    }

    /// §7.4.2 `GetIteratorFromMethod`: `value` is already the iterator, so only `next` is
    /// read — `@@iterator` is **not** consulted.
    ///
    /// The distinction is observable and test262 exercises it: a set-like object's `keys`
    /// may return a bare `{ next() {...} }` with no `Symbol.iterator` at all, and
    /// `Set/prototype/*/set-like-class-order` hands back exactly that (an object whose
    /// `next` is a getter recording the read). Routing through [`Interp::get_iterator`]
    /// refused it with "[object Object] is not iterable".
    pub(crate) fn iterator_from_method(&mut self, value: Value) -> JsResult<Iterator> {
        if !matches!(value, Value::Object(_)) {
            return Err(self.type_error("iterator is not an object"));
        }
        let next = self.read_field(&value, "next")?;
        Ok(Iterator {
            object: value,
            next,
        })
    }

    pub(crate) fn get_iterator(&mut self, value: &Value) -> JsResult<Iterator> {
        let key = self.realm.well_known_key(WellKnown::Iterator);
        let method = self.read_field_key(value, &key)?;
        self.get_iterator_from_method(value, method)
    }

    /// `GetIteratorFromMethod(obj, method)`: call an `@@iterator` already in hand.
    ///
    /// Separate from [`Interp::get_iterator`] so a caller that had to read the method to
    /// decide *whether* to iterate does not read it a second time.
    pub(crate) fn get_iterator_from_method(
        &mut self,
        value: &Value,
        method: Value,
    ) -> JsResult<Iterator> {
        let Value::Object(function) = &method else {
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                &format!("{} is not iterable", value.to_js_string()),
            )));
        };
        if !function.is_callable() {
            return Err(Signal::Throw(self.make_error(
                "TypeError",
                &format!("{} is not iterable", value.to_js_string()),
            )));
        }
        let iterator = self.call_value(method, value.clone(), Vec::new())?;
        // The spec requires an object here; a primitive iterator has no `next` to call
        // and would fail one step later with a confusing message.
        if !matches!(iterator, Value::Object(_)) {
            return Err(Signal::Throw(
                self.make_error("TypeError", "iterator is not an object"),
            ));
        }
        let next = self.read_field(&iterator, "next")?;
        Ok(Iterator {
            object: iterator,
            next,
        })
    }

    /// §7.4.6 `IteratorClose` after a **normal** completion: the iterator is being left
    /// early by design (a `break` out of a `for-of`, a search that found its answer), so an
    /// exception from `return` propagates normally instead of being swallowed. That is the
    /// opposite of [`Interp::close_iterator_after_throw`], and the two are separate methods
    /// because confusing them is exactly the bug both exist to avoid.
    pub(crate) fn close_iterator(&mut self, iterator: &Iterator) -> JsResult<()> {
        let method = self.read_field(&iterator.object, "return")?;
        if matches!(method, Value::Undefined | Value::Null) {
            return Ok(());
        }
        if !matches!(&method, Value::Object(object) if object.is_callable()) {
            return Err(self.type_error("iterator return is not a function"));
        }
        self.call_value(method, iterator.object.clone(), Vec::new())?;
        Ok(())
    }

    /// §7.4.6 `IteratorClose` where an error is already propagating, so the `return` result
    /// (and anything raised while obtaining or calling it) cannot replace it.
    pub(crate) fn close_iterator_after_throw(&mut self, iterator: &Iterator) -> JsResult<()> {
        let _ = (|| -> JsResult<()> {
            let method = self.read_field(&iterator.object, "return")?;
            if matches!(method, Value::Undefined | Value::Null) {
                return Ok(());
            }
            if !matches!(&method, Value::Object(object) if object.is_callable()) {
                return Err(self.type_error("iterator return is not a function"));
            }
            self.call_value(method, iterator.object.clone(), Vec::new())?;
            Ok(())
        })();
        Ok(())
    }

    /// One step of an internal iterator: the value and whether it is exhausted.
    /// Replace the iterator slot of an iteration record with `undefined`.
    ///
    /// `slot` counts values above it, the same convention `for_of_next`'s operand uses. An
    /// `undefined` record is what every close path already treats as "nothing to close", so
    /// one store both records "this iterator must not be closed" and keeps
    /// [`Interp::catch_here`] from calling `return` on an iterator whose `next` threw.
    fn clear_iterator_slot(&mut self, slot: usize) {
        let frame = self.frame();
        let depth = self.values.len().saturating_sub(frame.operand_base);
        if depth > slot {
            let index = self.values.len() - 1 - slot;
            self.values[index] = Value::Undefined;
        }
    }

    /// `IteratorStep` and `IteratorComplete` without `IteratorValue`: advance one step and
    /// report whether it is done, **without reading `value` off the result object**.
    ///
    /// `Iterator.prototype.drop` is the caller that needs it: §27.1.5.2 discards the first
    /// `limit` results with `IteratorStep`, not `IteratorStepValue`, so a `value` getter on
    /// a dropped result must never run (`drop/does-not-get-value-of-dropped-results.js`
    /// counts the reads). Going through [`Interp::iterator_step`] read it anyway.
    pub(crate) fn iterator_step_without_value(&mut self, iterator: &Iterator) -> JsResult<bool> {
        if let Value::Object(object) = &iterator.next
            && object.is_callable()
        {
            let result =
                self.call_value(iterator.next.clone(), iterator.object.clone(), Vec::new())?;
            let Some(result) = result.as_object().cloned() else {
                return Err(self.type_error("iterator result is not an object"));
            };
            return Ok(self
                .get_property(&result, "done")?
                .is_some_and(|value| value.to_boolean()));
        }
        Err(Signal::Throw(self.make_error(
            "TypeError",
            "iterator's next method is not callable",
        )))
    }

    pub(crate) fn iterator_step(&mut self, iterator: &Iterator) -> JsResult<(Value, bool)> {
        // §7.4.4 `IteratorNext`: `Call(iteratorRecord.[[NextMethod]], …)` is where a
        // non-callable `next` is rejected — **not** `GetIteratorDirect`, which only reads
        // the property. The difference is observable: `[ …{}[yield] ] = it` suspends
        // before the first step, so an iterator with no `next` still gets its `return`
        // called by `it.return()` instead of failing up front
        // (`array-rest-iter-rtrn-close-err`).
        if let Value::Object(object) = &iterator.next
            && object.is_callable()
        {
            let result =
                self.call_value(iterator.next.clone(), iterator.object.clone(), Vec::new())?;
            let Some(result) = result.as_object().cloned() else {
                return Err(self.type_error("iterator result is not an object"));
            };
            let done = self
                .get_property(&result, "done")?
                .is_some_and(|value| value.to_boolean());
            // §7.4.3 `IteratorComplete`/`IteratorValue`: `value` is read **only** when
            // `done` is false. Reading it unconditionally ran a throwing `value` getter on
            // the terminal step — `AggregateError/errors-iterabletolist` counts the reads
            // and expects `[1, 2]` from a three-step iterator, not `[1, 2, 3]`. It also
            // made an unrelated `value` getter observable after the loop was over.
            if done {
                return Ok((Value::Undefined, true));
            }
            let value = self
                .get_property(&result, "value")?
                .unwrap_or(Value::Undefined);
            return Ok((value, false));
        }
        // §7.4.4: `next` was read by `GetIteratorDirect` but its callability is only
        // tested at the call. Treating a non-callable `next` as "exhausted" instead made
        // `Object.fromEntries({[Symbol.iterator]: () => ({next: null})})` succeed with an
        // empty object, where §21.1.2.2's `? IteratorStepValue` must throw a `TypeError`.
        Err(Signal::Throw(self.make_error(
            "TypeError",
            "iterator's next method is not callable",
        )))
    }

    /// `[...iterable]`: append everything the iterator yields, and answer the next
    /// index.
    ///
    /// This goes through the same iterator machinery `for-of` uses rather than copying
    /// an array's elements, because a spread source is any iterable: a string spreads
    /// into its characters and an array iterator spreads into its results. Handling
    /// only arrays made `[..."ab"]` come out empty with no error at all.
    fn append_enumerate(&mut self, array: &Value, iterable: &Value) -> JsResult<i32> {
        let Some(target) = array.as_object().cloned() else {
            return Ok(0);
        };
        let start = target.array_length().unwrap_or(0);
        let mut added = 0;
        let iterator = self.get_iterator(iterable)?;
        loop {
            let (value, done) = self.iterator_step(&iterator)?;
            if done {
                break;
            }
            self.array_alloc(target.try_array_set(self.heap, start + added, value))?;
            added += 1;
        }
        Ok((start + added) as i32)
    }

    /// How an uncaught exception is reported.
    ///
    /// The reference reports a pending exception with `JS_PrintValue`, the *printer*, not
    /// with `ToString` — `js_std_dump_error` is three lines that end in
    /// `JS_PrintValue(stderr, …)`. The difference is visible for every value that is not
    /// already a string: `throw "s"` prints with its quotes, `throw {a:1}` prints
    /// `{ a: 1 }`, `throw [1,2]` prints `[ 1, 2 ]`, and an error prints its stack.
    ///
    /// `ToString` was the wrong primitive here — it is what `error.message` is for, not
    /// what a reporter is for. An earlier note claimed `JS_PrintValue` "ends up calling
    /// `toString`"; it does call it, but only for objects of a class it does not know how
    /// to walk, and never for errors, arrays or plain objects.
    ///
    /// A printer that fails must not take the reporter down with it, so that case falls
    /// back to the `ToString` rendering.
    pub fn describe_exception(&mut self, value: &Value) -> String {
        match crate::print::sprint(self, value) {
            Ok(text) => text,
            Err(_) => self.to_js_string(value).unwrap_or_else(|_| display(value)),
        }
    }

    /// The file name of whatever is running, innermost frame first.
    ///
    /// The reference's `JS_GetScriptOrModuleName(ctx, 0)`: it walks the stack and returns the
    /// innermost frame's file name, without distinguishing a module body from a plain
    /// script. `import()` uses it as the base for a relative specifier, which is why
    /// `import('./x.js')` inside a script resolves next to the script and not next to the
    /// process's working directory.
    pub fn script_or_module_name(&self) -> Option<String> {
        self.script_or_module_name_at(0)
    }

    /// [`Interp::script_or_module_name`] `level` frames further out.
    ///
    /// The C API's `JS_GetScriptOrModuleName(ctx, n)`: level 0 is the innermost frame, and a
    /// level past the end answers `None` — which is what the reference's `NULL` becomes. A
    /// frame without a file name is skipped rather than counted, because a native call
    /// pushes no frame of its own and so cannot be a level.
    pub fn script_or_module_name_at(&self, level: usize) -> Option<String> {
        self.frames
            .iter()
            .rev()
            .filter_map(|frame| frame.bytecode.code.code.filename.clone())
            .nth(level)
    }

    /// The innermost frame name that could be a *file*, skipping `<eval>`-style pseudo-names.
    ///
    /// `eval` and `std.evalScript` compile their bodies under `<input>` / `<evalScript>`
    /// because that is what a stack trace should print, but §19.2.1.1's
    /// `GetActiveScriptOrModule` makes an eval'd body belong to the script that called it —
    /// never to something called `<input>`. Resolving `import('./x.js')` against a pseudo-name
    /// produced the bare specifier `x.js`, which the loader then looked for in the working
    /// directory instead of beside the file that called `eval`.
    pub fn script_or_module_file_name(&self) -> Option<String> {
        self.frames.iter().rev().find_map(|frame| {
            let name = frame.bytecode.code.code.filename.as_deref()?;
            (!name.starts_with('<')).then(|| name.to_string())
        })
    }

    /// The current call stack, formatted the way `qjs` prints `error.stack`.
    ///
    /// One `    at name (file:line:col)` line per active frame, innermost first. The
    /// position is the one recorded for the instruction each frame is stopped on, which
    /// is why the compiler builds a pc-to-position table per function: without it a
    /// trace could only name the function, not the line inside it.
    ///
    /// A frame whose code has no positions prints just `(file)`, matching the
    /// reference's output for stripped bytecode.
    pub fn stack_trace(&self) -> String {
        self.stack_trace_skipping(0)
    }

    /// [`Interp::stack_trace`] with the `skip` innermost frames left out.
    fn stack_trace_skipping(&self, skip: usize) -> String {
        // One ordered list, innermost first, so `skip` counts the same thing whether the
        // frames it leaves out are native or bytecode. Indices rather than references: a
        // `Frame` borrows from `self`, and a mixed list of borrows cannot name that lifetime.
        let depth = self.frames.len();
        let mut order: Vec<(bool, usize)> = Vec::with_capacity(depth + self.native_frames.len());
        // A native entered while `at` bytecode frames were live was called *from* the
        // innermost of those, so it belongs between frame `at` and frame `at - 1`. Natives
        // entered at the current depth are therefore innermost of all.
        let push_natives = |order: &mut Vec<(bool, usize)>, wanted: usize| {
            for (index, (_, at)) in self.native_frames.iter().enumerate().rev() {
                if *at == wanted {
                    order.push((true, index));
                }
            }
        };
        push_natives(&mut order, depth);
        for index in (0..depth).rev() {
            order.push((false, index));
            push_natives(&mut order, index);
        }
        // A `backtrace_barrier` eval hides its caller: keep only what is at or inside the
        // barrier. Natives entered at exactly the barrier depth are the eval entry point
        // itself (`evalScript (native)`), and the reference leaves those out too.
        if let Some(barrier) = self.trace_barriers.last().copied() {
            order.retain(|(is_native, index)| match is_native {
                true => *index == usize::MAX || self.native_frames[*index].1 > barrier,
                false => *index >= barrier,
            });
        }

        let mut out = String::new();
        for (is_native, index) in order.into_iter().skip(skip) {
            match is_native {
                true => {
                    out.push_str("    at ");
                    let (native, _) = &self.native_frames[index];
                    let name = native
                        .own_property("name")
                        .and_then(|property| property.value)
                        .map(|value| value.to_js_string())
                        .unwrap_or_default();
                    out.push_str(&name);
                    out.push_str(" (native)\n");
                }
                false => {
                    let frame = &self.frames[index];
                    let code = &frame.bytecode.code.code;
                    let file = code.filename.as_deref().unwrap_or("<input>");
                    // The name comes from the function *object*, not from the compiled code:
                    // an anonymous function expression is named by the property it is stored
                    // in (`{valueOf: function(){}}`), which only the object knows.
                    let bound_name = match &frame.callee {
                        Value::Object(object) => {
                            object
                                .own_property("name")
                                .and_then(|property| match property.value {
                                    Some(Value::String(text)) if !text.wtf8().is_empty() => {
                                        Some(text.to_string_lossy().into_owned())
                                    }
                                    _ => None,
                                })
                        }
                        _ => None,
                    };
                    // No callee object means the body was entered by the host, so the
                    // name has to come from the compiled code. Two cases differ:
                    //
                    // * an *unnamed* function of any kind — the reference reads the
                    //   `name` property, finds it empty, and prints `<anonymous>`;
                    // * a *module* body, which has no `name` property at all: the
                    //   reference builds that function object with `js_closure2` and
                    //   never runs `js_function_set_properties` (`js_create_module_bytecode_function`),
                    //   so a trace reaching it also prints `<anonymous>` — while a
                    //   *script* body prints `<eval>`, its `name`.
                    let unnamed = code.name.is_empty() || code.module.is_some();
                    out.push_str("    at ");
                    match bound_name.as_deref() {
                        Some(name) => out.push_str(name),
                        None if unnamed => out.push_str("<anonymous>"),
                        None => out.push_str(&code.name),
                    }
                    match code.position_at(frame.at as u32) {
                        Some((line, column)) => {
                            out.push_str(&format!(" ({file}:{line}:{column})\n"));
                        }
                        None => out.push_str(&format!(" ({file})\n")),
                    }
                }
            }
        }
        out
    }

    /// Give an anonymous function the name of the property it is stored in.
    ///
    /// `{m: function(){}}.m.name` is `"m"`. The name property is not writable, not
    /// enumerable and not configurable, and a function that already has a real name
    /// keeps it.
    ///
    /// "Already named" means a *non-empty* name: every function object is created with
    /// a `name` of `""` so the property exists on all of them, and treating that empty
    /// string as a name left every anonymous function nameless — which is how a stack
    /// trace came out as `at  (file:1:2)` instead of `at valueOf (file:1:2)`.
    /// `SetFunctionName`, for a name that came from source text.
    fn set_function_name(&mut self, function: &Value, name: &str) {
        self.set_function_name_wtf8(function, &crate::value::Wtf8::new(name));
    }

    /// `SetFunctionName` with the exact name, which may hold an unpaired surrogate:
    /// `{ "\uD800": function () {} }.name` is that surrogate, not U+FFFD.
    fn set_function_name_wtf8(&mut self, function: &Value, name: &crate::value::Wtf8) {
        let Value::Object(object) = function else {
            return;
        };
        // `SetFunctionName` applies to *functions* and classes only, and only when they are
        // anonymous. Without the callability guard, `{value: someObject}` renamed
        // `someObject` to `"value"` — silently mutating an unrelated object that merely sat
        // on the right-hand side of a property. That is how a `zipKeyed` result object
        // acquired a `name` property, and it applied to `Object.defineProperty` too, which
        // has no `NamedEvaluation` at all.
        if !object.is_callable() {
            return;
        }
        if let Some(Value::String(existing)) = object.own_property("name").and_then(|p| p.value)
            && !existing.wtf8().is_empty()
        {
            return;
        }
        let text = self.string_wtf8(name.clone());
        object.define("name", Property::name_or_length(text));
    }

    // -- global declarations -----------------------------------------------

    /// Declare a global binding, creating its reference cell.
    /// Declare a `var` or function global, whose home is the global object.
    ///
    /// Writable and enumerable but not configurable: `globalThis.v` reads it,
    /// `for-in` lists it, `delete` refuses. A name that is already there — a built-in
    /// such as `print`, or a redeclaration — is left alone.
    pub fn declare_var_global(&mut self, name: &str, is_function: bool) {
        // A strict `eval`'s `var` belongs to the eval's own scope: declaring it on the
        // global object is exactly the leak `typeof my_var === "undefined"` after
        // `eval("var my_var=2")` rules out.
        if let Some(scope) = self.eval_scope.last() {
            if !scope.contains_own(name) {
                scope.insert(name.to_string(), self.new_cell(Value::Undefined));
            }
            return;
        }
        // A sloppy direct eval declares into its *caller's* variable environment. Doing
        // this on the global object instead made `eval("var c = 1")` inside a parameter
        // list overwrite a global `c`, and made two calls to the same function share one
        // binding.
        if let Some(cell) = self.declare_eval_local(name) {
            cell.set(Value::Undefined);
            return;
        }
        // The caller's frame already binds the name, so the declaration is satisfied by
        // that binding and there is nothing new to create. Without this the fall-through
        // below declared a *global* as well, so `var q; eval("var q = 5")` left a
        // `globalThis.q` behind (`eval-code/direct/var-env-var-init-local-exstng`).
        if self.eval_caller.flatten().is_some_and(|caller| {
            self.eval_bindings
                .iter()
                .any(|binding| binding.name == name && binding.frame == caller)
        }) {
            return;
        }
        let global = self.realm.global.clone();
        // A `var` in a *direct* declaration is non-configurable, but one introduced by an
        // eval — `(1, eval)("var g")` — is created with `configurable: true`, which is the
        // whole point of that trick and what lets `Object.defineProperty` reshape it
        // afterwards. `eval_scope` is `Some` while an eval is running.
        let from_eval = self.eval_depth > 0 || !self.eval_scope.is_empty();
        if let Some(existing) = global.own_property(name) {
            // A **function** declaration goes through `CreateGlobalFunctionBinding`
            // (§9.1.1.4.18), not `CreateGlobalVarBinding`: when the property that is
            // already there is *configurable*, it is redefined with the attributes a
            // declaration has — writable, enumerable, non-configurable — and the incoming
            // function value is stored afterwards. `var` leaves an existing property
            // completely alone. That difference is the whole of
            // `global-code/script-decl-func`'s "like-named configurable property".
            if is_function && existing.configurable {
                global.define(
                    name,
                    Property {
                        value: existing.value.clone(),
                        writable: true,
                        enumerable: true,
                        // `D`: `CreateGlobalFunctionBinding`'s third argument, `false` for
                        // a script and `true` for an eval (§19.2.1.3 asks for `true`, which
                        // is why `eval("function f(){}")` leaves a configurable global).
                        configurable: from_eval,
                        ..Property::default()
                    },
                );
            }
            return;
        }
        global.define(
            name,
            Property {
                value: Some(Value::Undefined),
                writable: true,
                enumerable: true,
                configurable: from_eval,
                ..Property::default()
            },
        );
        // A script's own `var` is recorded so that a *later* script's `let` of the same
        // name can see it: §16.1.7 step 5's `HasVarDeclaration`. An eval-created global
        // does not count — `(1, eval)("var g")` leaves a configurable property, which
        // `HasRestrictedGlobalProperty` does not treat as a declaration, and
        // `var g; eval("let g")` is legal.
        if !from_eval && self.eval_depth == 0 {
            self.realm.declared.push(name.to_string());
        }
    }

    /// Declare a *lexical* global binding, which starts in its dead zone.
    ///
    /// Only `let`/`const`/`class` need this: a `var` global is a property of the
    /// global object and is created when its initialiser runs.
    pub fn declare_global(&mut self, name: &str, is_const: bool) -> JsResult<()> {
        self.check_global_lexical_free(name)?;
        if is_const {
            self.realm.lexical_consts.insert(name.to_string());
        }
        if !self.realm.globals.contains_key(name) {
            // `Uninitialized` rather than `Undefined`: the binding exists but is not
            // readable until its initialiser runs, and that is what `let x` before
            // `x = 1` has to observe.
            let cell = self.box_alloc(self.try_new_cell(Value::Uninitialized))?;
            self.realm.globals.insert(name.to_string(), cell);
            self.realm.declared.push(name.to_string());
        }
        Ok(())
    }

    /// §16.1.7 step 5: no lexical global may be created where a `var`, function or lexical
    /// declaration of the same name already exists.
    ///
    /// This is the *cross-script* half of the rule. The parser already rejects `let x; let x`
    /// and `var x; let x` inside one script; a second script's `let x` colliding with the
    /// `var x` the first one declared is only visible at run time, and it is what
    /// `global-code/script-decl-lex-var`, `…-lex-lex` and `…-lex-restricted-global` assert.
    ///
    /// Separated from [`Self::declare_global`] because the check has to run for **every**
    /// name before **any** binding is created, which is what `global_env` does.
    fn check_global_lexical_free(&mut self, name: &str) -> JsResult<()> {
        let kind = if self.realm.globals.contains_key(name) {
            Some("lexical")
        } else if self.realm.declared.iter().any(|declared| declared == name) {
            Some("var")
        } else {
            None
        };
        if let Some(kind) = kind {
            let message = format!(
                "let binding '{}' collides with an existing {} declaration",
                name, kind
            );
            return Err(Signal::Throw(self.make_error("SyntaxError", &message)));
        }
        // §9.1.1.4.16 `HasRestrictedGlobalProperty`: an own property of the global object
        // that cannot be deleted blocks a lexical declaration of the same name. That is
        // what makes `let undefined;`, `let NaN;` and `let Infinity;` `SyntaxError`s — the
        // three non-configurable globals — while `let Object;` is fine (every constructor
        // on the global object is configurable). A host that defines a non-configurable
        // global is caught the same way (`global-code/script-decl-lex-restricted-global`).
        let global = self.realm.global.clone();
        if let Some(property) = global.own_property(name)
            && !property.configurable
        {
            let message = format!(
                "global lexical binding '{}' shadows a non-configurable global property",
                name
            );
            return Err(Signal::Throw(self.make_error("SyntaxError", &message)));
        }
        Ok(())
    }
}

/// The bytecode and environment of a function object, if it is a bytecode function.
///
/// Extracted before a call so no borrow of the object is held across it.
fn bytecode_of(function: &Gc<JsObject>) -> Option<Gc<BytecodeFunction>> {
    function.with(|data| match &data.kind {
        ObjectKind::Function(Callable::Bytecode(bytes)) => Some(bytes.clone()),
        _ => None,
    })
}

/// A native call target, extracted before the call so no borrow is held.
enum NativeCall {
    Native(NativeFn),
    /// A host closure. The `Rc` was cloned out of the function object, so calling it does
    /// not hold that object's `RefCell` borrow.
    Host(std::rc::Rc<std::cell::RefCell<crate::object::HostFn>>),
    Bytecode(Gc<BytecodeFunction>),
    Bound {
        target: Value,
        this: Value,
        leading: Vec<Value>,
    },
    /// `Proxy.revocable`'s `revoke`: clear the proxy's slots and answer `undefined`.
    Revoker(crate::object::ProxyRef),
    /// A promise's `resolve`.
    PromiseResolve(Gc<JsObject>),
    /// A promise's `reject`.
    PromiseReject(Gc<JsObject>),
    /// The executor `NewPromiseCapability(C)` hands a user constructor.
    CapabilityExecutor {
        state: Gc<JsObject>,
    },
    /// One leg of a `then` that settles through a user capability.
    ThenShim {
        handler: Option<Value>,
        resolve: Value,
        reject: Value,
        fulfilled: bool,
    },
    /// One continuation of an `await`.
    AwaitResume {
        coroutine: Gc<JsObject>,
        promise: Gc<JsObject>,
        kind: ResumeKind,
    },
    /// One element of a `Promise` combinator settling.
    CombinatorSettle {
        state: Gc<JsObject>,
        index: usize,
        fulfilled: bool,
    },
    /// One of `Promise.prototype.finally`'s two shims.
    FinallyShim {
        callback: Option<Value>,
        fulfilled: bool,
        constructor: Value,
    },
    /// A thunk that answers a fixed value, for `finally`'s `valueThunk`.
    ReturnValue(Value),
    /// A thunk that throws a fixed value, for `finally`'s `thrower`.
    ThrowValue(Value),
    /// Settle a promise with a fixed outcome.
    SettlePromise {
        promise: Gc<JsObject>,
        value: Value,
        rejected: bool,
    },
    /// §16.2.1.5.3.1 `AsyncModuleExecutionFulfilled(module)`.
    ModuleEvaluationFulfilled {
        module: Gc<crate::module::ModuleRecord>,
    },
    /// §16.2.1.5.3.1 `AsyncModuleExecutionRejected(module, error)`.
    ModuleEvaluationRejected {
        module: Gc<crate::module::ModuleRecord>,
    },
    /// §16.2.1.5.4: resolve a pending `import()` with the module's namespace.
    ModuleNamespaceForImport {
        module: Gc<crate::module::ModuleRecord>,
        promise: Gc<JsObject>,
    },
    /// Continue an async generator after its `await` settled.
    GeneratorResume {
        generator: Gc<JsObject>,
        promise: Gc<JsObject>,
        kind: ResumeKind,
    },
    /// Read a module namespace's binding out of its cell.
    ModuleBinding(Gc<Cell>),
    /// Finish a completed async generator's `return(v)` once `v` has settled.
    CompletedReturn {
        generator: Gc<JsObject>,
        promise: Gc<JsObject>,
        rejected: bool,
    },
    /// Answer a pending async-generator method with `{value, done}`.
    YieldResult {
        generator: Gc<JsObject>,
        promise: Gc<JsObject>,
        done: bool,
    },
    /// One step of `AsyncDisposableStack.disposeAsync`.
    DisposeStep {
        remaining: Gc<JsObject>,
        promise: Gc<JsObject>,
        error: Value,
        rejected: bool,
        awaited: bool,
        needs_await: bool,
    },
}

/// What a store does when the object refuses the write.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeleteFailure {
    /// Raise a `TypeError`, which is what strict mode and every built-in does.
    Throw,
    /// Ignore the write, which is what a sloppy-mode assignment does.
    Ignore,
}

/// Which type `ToPrimitive` prefers when it converts an object.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hint {
    /// The default hint, which behaves like [`Hint::Number`].
    Default,
    /// `Number(obj)` and the arithmetic operators.
    Number,
    /// `String(obj)` and `ToPropertyKey`.
    String,
}

/// Which table a binding slot indexes, for the messages that name it.
#[derive(Clone, Copy)]
enum VarSlot {
    Loc,
    Closure,
}

/// `%IteratorPrototype%[Symbol.iterator]`, which answers the iterator itself.
fn self_iterator(_interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    Ok(this)
}

/// An internal iterator: the sequence plus a cursor.
pub(crate) struct Iterator {
    pub(crate) object: Value,
    pub(crate) next: Value,
}

/// The name an accessor function gets: `get a` for a getter, `set a` for a setter,
/// and plain `a` for a method.
///
/// The reference prefixes accessors (`js_method_set_properties`), and the prefix is
/// visible: `{get a(){}}.a.name` is `"get a"`, and a stack trace from inside a getter
/// reads `at get a (file:1:2)`.
/// The same prefixing, for a name that may hold an unpaired surrogate.
fn accessor_prefixed(key: &crate::value::Wtf8, flags: u32) -> crate::value::Wtf8 {
    let prefix = match flags & 3 {
        1 => "get ",
        2 => "set ",
        _ => return key.clone(),
    };
    let mut units: Vec<u16> = prefix.encode_utf16().collect();
    units.extend_from_slice(&key.to_units());
    crate::value::Wtf8::from_units(&units)
}

/// `SetFunctionName`'s name for a symbol property key: `[description]`, or `""`.
///
/// §7.3.24 step 1. A symbol without a description names the function the empty string, not
/// `Symbol()` — the two are different and test262 checks both.
fn symbol_key_name(key: &PropertyKey) -> crate::value::Wtf8 {
    let PropertyKey::Symbol(symbol) = key else {
        return crate::value::Wtf8::default();
    };
    match symbol.description() {
        Some(description) => crate::value::Wtf8::new(format!("[{description}]")),
        None => crate::value::Wtf8::default(),
    }
}

/// Define a method or accessor property, per the `define_method` flag byte.
///
/// The low two bits pick value/getter/setter and bit 2 marks the property
/// enumerable.
///
/// A getter and a setter arrive as two separate `define_method` instructions, and the
/// second one must only fill in its own half: `{get z(){…}, set z(v){…}}` defines
/// `z` twice, and replacing the property wholesale dropped the getter, so `a.z` read
/// `undefined`. The reference passes `JS_PROP_HAS_GET`/`JS_PROP_HAS_SET` to
/// `JS_DefineProperty`, which leaves the other half alone.
fn define_function_property(
    heap: &js_gc::Heap,
    object: &Gc<JsObject>,
    key: &PropertyKey,
    function: Value,
    flags: u32,
) -> Result<bool, std::collections::TryReserveError> {
    let enumerable = flags & 4 != 0;
    let kind = flags & 3;
    let existing = object.own_property_key(key);
    let property = match kind {
        1 => Property {
            getter: Some(function),
            // The setter half, if this literal already defined one.
            setter: existing
                .filter(Property::is_accessor)
                .and_then(|p| p.setter),
            enumerable,
            configurable: true,
            ..Property::default()
        },
        2 => Property {
            getter: existing
                .filter(Property::is_accessor)
                .and_then(|p| p.getter),
            setter: Some(function),
            enumerable,
            configurable: true,
            ..Property::default()
        },
        _ => Property {
            value: Some(function),
            writable: true,
            enumerable,
            configurable: true,
            ..Property::default()
        },
    };
    object.try_create_data_property_key(heap, key, property)
}

// ---------------------------------------------------------------------------
// Operand decoding
// ---------------------------------------------------------------------------

/// How `print` renders a value: the reference's `JS_PrintValue`.
///
/// This is *not* `ToString`. `print({a:1})` shows `{ a: 1 }` and `print([1])` shows
/// `[ 1 ]`, because the host printer dumps the structure rather than converting it.
/// The format is reproduced closely because the test suite compares output text:
///
/// * an empty container has two spaces inside its brackets — `[  ]`, `{  }`;
/// * nesting stops at depth 2 and prints `[Array]` / `[Object]`;
/// * a cycle prints `[circular N]` with `N` the stack index of the object;
/// * an array with an interior hole prints as `idx: value` pairs, while holes at the
///   end print as `<N empty item(s)>`;
/// * a string is quoted inside a container but raw at the top level, which is why
///   `print("x")` and `print(["x"])` differ.
pub fn debug_display(interp: &Interp<'_>, value: &Value) -> String {
    // A string argument is printed raw: `js_print` converts it with `ToString`
    // instead of dumping it, and the quoting only appears inside a container.
    if let Value::String(text) = value {
        return text.to_string_lossy().into_owned();
    }
    let mut printer = Printer {
        interp,
        out: String::new(),
        stack: Vec::new(),
    };
    printer.value(value, 0);
    printer.out
}

/// The internal class name an object carries, when it has one.
fn class_of(interp: &Interp<'_>, object: &Gc<JsObject>) -> Option<String> {
    interp
        .internal_get(object, "_class")
        .map(|value| value.to_js_string())
}

/// A string property, looked up the way `GetProperty` does: own first, then the
/// prototype chain. Needed because the print formatter holds the interpreter
/// immutably and so cannot run getters.
fn inherited(object: &Gc<JsObject>, name: &str) -> Option<String> {
    let mut current = Some(object.clone());
    // Bounded, because a prototype cycle would otherwise loop forever.
    for _ in 0..100 {
        let node = current?;
        if let Some(property) = node.own_property(name)
            && let Some(value) = property.value
        {
            return Some(value.to_js_string());
        }
        current = node.with(|data| data.proto.clone());
    }
    None
}

/// The `JS_PrintValue` state: output, and the objects currently being printed.
struct Printer<'a, 'rt> {
    /// Kept for the class-name lookups that typed arrays and `Date` will need.
    #[allow(dead_code)]
    interp: &'a Interp<'rt>,
    out: String,
    stack: Vec<Gc<JsObject>>,
}

impl Printer<'_, '_> {
    /// Depth past which a container is summarised by its class name.
    const MAX_DEPTH: usize = 2;

    fn value(&mut self, value: &Value, level: usize) {
        match value {
            Value::Undefined
            | Value::Uninitialized
            | Value::Hole
            | Value::CatchOffset(_)
            | Value::ReturnAddress(_) => self.out.push_str("undefined"),
            Value::Symbol(symbol) => self.out.push_str(&symbol.to_display_string()),
            // The printer writes a bigint the way the language spells one, so a dump is
            // unambiguous about which kind of number it is showing.
            Value::BigInt(big) => {
                self.out.push_str(&big.to_decimal_string());
                self.out.push('n');
            }
            Value::Null => self.out.push_str("null"),
            Value::Bool(true) => self.out.push_str("true"),
            Value::Bool(false) => self.out.push_str("false"),
            Value::Int(number) => self.out.push_str(&number.to_string()),
            Value::Float(number) => {
                self.out
                    .push_str(&crate::value::number_to_string_for_print(*number));
            }
            Value::String(text) => self.print_string(&text.to_string_lossy()),
            Value::Object(object) => self.object(object, level),
        }
    }

    fn object(&mut self, object: &Gc<JsObject>, level: usize) {
        // A cycle is reported rather than followed; the index is where the object
        // already sits in the print stack, which is what the reference shows.
        if let Some(index) = self.stack.iter().position(|seen| seen.ptr_eq(object)) {
            self.out.push_str(&format!("[circular {index}]"));
            return;
        }
        if object.is_callable() {
            let name = object
                .own_property("name")
                .and_then(|property| property.value)
                .map(|value| value.to_js_string())
                .unwrap_or_default();
            if name.is_empty() {
                self.out.push_str("[Function (anonymous)]");
            } else {
                self.out.push_str(&format!("[Function {name}]"));
            }
            return;
        }
        if level >= Self::MAX_DEPTH {
            let class = if object.is_array() { "Array" } else { "Object" };
            self.out.push_str(&format!("[{class}]"));
            return;
        }
        // A `RegExp` prints as its own literal, `js_print_regexp`'s `/%s/%s`. Without this
        // it fell through to the plain-object form and `print(/x/)` answered `{  }` — no
        // properties, so nothing to show, and the value's identity lost.
        if let Some(data) = object.regexp() {
            let source = crate::builtins::regexp::escaped_source(&data.source);
            self.out.push('/');
            self.out.push_str(&source.to_string_lossy());
            self.out.push('/');
            self.out.push_str(&data.flags);
            return;
        }
        // `Date` and `Error` print as themselves rather than as bags of properties:
        // the ISO string, and `Name: message` followed by the trace.
        if let Some(class) = class_of(self.interp, object) {
            if class == "Date" {
                self.date(object);
                return;
            }
            if class == "Error" {
                self.error(object);
                return;
            }
        }
        self.stack.push(object.clone());
        if object.is_array() {
            self.array(object, level);
        } else {
            self.plain_object(object, level);
        }
        self.stack.pop();
    }

    /// A Date prints as its ISO string; an invalid one falls through to the plain
    /// object form, the way the reference falls back when `toISOString` throws.
    fn date(&mut self, object: &Gc<JsObject>) {
        let value = self
            .interp
            .internal_get(object, "_date_value")
            .map(|value| value.to_number());
        match value.and_then(crate::builtins::date::iso_string) {
            Some(text) => self.out.push_str(&text),
            None => self.plain_object(object, 0),
        }
    }

    /// `Name: message`, then the trace with its trailing newline removed.
    fn error(&mut self, object: &Gc<JsObject>) {
        let name = inherited(object, "name").unwrap_or_else(|| "Error".to_string());
        self.out.push_str(&name);
        if let Some(message) = inherited(object, "message")
            && !message.is_empty()
        {
            self.out.push_str(": ");
            self.out.push_str(&message);
        }
        if let Some(stack) = inherited(object, "stack") {
            self.out.push('\n');
            self.out.push_str(stack.trim_end_matches('\n'));
        }
    }

    fn array(&mut self, object: &Gc<JsObject>, level: usize) {
        let elements = object.array_elements().unwrap_or_default();
        self.out.push_str("[ ");
        // An interior hole means the array is "sparse": the reference prints those
        // as `index: value` pairs and says nothing about the holes themselves, while
        // a hole run at the end becomes a single `<N empty items>` note.
        let last_present = elements
            .iter()
            .rposition(|value| !matches!(value, Value::Hole));
        let has_interior_hole = match last_present {
            Some(last) => elements[..last]
                .iter()
                .any(|value| matches!(value, Value::Hole)),
            None => false,
        };
        let mut first = true;
        if has_interior_hole {
            let mut index = 0;
            while index < elements.len() {
                let value = &elements[index];
                if matches!(value, Value::Hole) {
                    index += 1;
                    continue;
                }
                if !first {
                    self.out.push_str(", ");
                }
                first = false;
                self.out.push_str(&format!("{index}: "));
                self.value(value, level + 1);
                index += 1;
            }
        } else {
            for (index, value) in elements.iter().enumerate() {
                if matches!(value, Value::Hole) {
                    continue;
                }
                if !first {
                    self.out.push_str(", ");
                }
                first = false;
                let _ = index;
                self.value(value, level + 1);
            }
            if let Some(last) = last_present {
                let trailing = elements.len() - last - 1;
                if trailing > 0 {
                    if !first {
                        self.out.push_str(", ");
                    }
                    self.out.push_str(&format!(
                        "<{trailing} empty item{}>",
                        if trailing > 1 { "s" } else { "" }
                    ));
                }
            } else if !elements.is_empty() {
                let count = elements.len();
                self.out.push_str(&format!(
                    "<{count} empty item{}>",
                    if count > 1 { "s" } else { "" }
                ));
            }
        }
        self.out.push_str(" ]");
    }

    fn plain_object(&mut self, object: &Gc<JsObject>, level: usize) {
        self.out.push_str("{ ");
        let mut first = true;
        for key in object.own_keys() {
            let Some(property) = object.own_property_key(&PropertyKey::from(key.clone())) else {
                continue;
            };
            if !property.enumerable {
                continue;
            }
            if !first {
                self.out.push_str(", ");
            }
            first = false;
            self.out
                .push_str(&js_compile::disasm::print_atom(&Atom::from_text(
                    &key.to_string_lossy(),
                )));
            self.out.push_str(": ");
            // An accessor has no value to dump; the reference names the half that
            // exists instead of calling it.
            if property.is_accessor() {
                let text = match (property.getter.is_some(), property.setter.is_some()) {
                    (true, true) => "[Getter/Setter]",
                    (false, true) => "[Setter]",
                    _ => "[Getter]",
                };
                self.out.push_str(text);
            } else {
                self.value(&property.value.unwrap_or(Value::Undefined), level + 1);
            }
        }
        self.out.push_str(" }");
    }

    /// A string inside a container, quoted with the escapes `js_print_string1` uses.
    fn print_string(&mut self, text: &str) {
        self.out.push('"');
        for character in text.chars() {
            match character {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    self.out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }
}

/// How `print` renders a value.
///
/// `ToString`, except that negative zero keeps its sign — the reference's host
/// printer does that while `String(-0)` is `"0"`.
pub fn display(value: &Value) -> String {
    match value {
        Value::Float(number) => crate::value::number_to_string_for_print(*number),
        Value::Uninitialized | Value::CatchOffset(_) | Value::ReturnAddress(_) => {
            "undefined".to_string()
        }
        other => other.to_js_string(),
    }
}

// ---------------------------------------------------------------------------
// Numeric operators
// ---------------------------------------------------------------------------

/// `a + b` keeping the `Int` representation when it fits.
fn add_numbers(left: Value, right: Value) -> Value {
    match (&left, &right) {
        (Value::Int(a), Value::Int(b)) => match a.checked_add(*b) {
            Some(sum) => Value::Int(sum),
            None => Value::Float(*a as f64 + *b as f64),
        },
        _ => Value::Float(left.to_number() + right.to_number()),
    }
}

/// The arithmetic operators other than `+`, which needs string concatenation.
fn arithmetic(op: Opcode, left: Value, right: Value) -> JsResult<Value> {
    use Opcode::*;
    // Two integers and a bitwise operator is the whole of `x ^ y`, `flags | mask`,
    // `n & 1` — no float conversion, no `to_int32` of a float. `to_number` used to run
    // *before* the match, so even the arms that never needed `a` or `b` paid for it.
    if let (Value::Int(x), Value::Int(y)) = (&left, &right) {
        return Ok(match op {
            And => Value::Int(x & y),
            Or => Value::Int(x | y),
            Xor => Value::Int(x ^ y),
            Shl => Value::Int(x.wrapping_shl((*y as u32) & 31)),
            Sar => Value::Int(x.wrapping_shr((*y as u32) & 31)),
            Shr => match (*x as u32) >> ((*y as u32) & 31) {
                shifted if shifted <= i32::MAX as u32 => Value::Int(shifted as i32),
                shifted => Value::Float(shifted as f64),
            },
            Sub => match x.checked_sub(*y) {
                Some(value) => Value::Int(value),
                None => Value::Float(*x as f64 - *y as f64),
            },
            _ => return arithmetic_slow(op, left, right),
        });
    }
    arithmetic_slow(op, left, right)
}

/// [`arithmetic`] for everything the integer fast path above does not take.
fn arithmetic_slow(op: Opcode, left: Value, right: Value) -> JsResult<Value> {
    use Opcode::*;
    let (a, b) = (left.to_number(), right.to_number());
    Ok(match op {
        Sub => match (&left, &right) {
            (Value::Int(x), Value::Int(y)) => match x.checked_sub(*y) {
                Some(value) => Value::Int(value),
                None => Value::Float(a - b),
            },
            _ => Value::Float(a - b),
        },
        Mul => Value::Float(a * b),
        Div => Value::Float(a / b),
        Mod => Value::Float(js_mod(a, b)),
        Pow => Value::Float(js_pow(a, b)),
        And => Value::Int(left.to_int32() & right.to_int32()),
        Or => Value::Int(left.to_int32() | right.to_int32()),
        Xor => Value::Int(left.to_int32() ^ right.to_int32()),
        Shl => Value::Int(left.to_int32().wrapping_shl(right.to_uint32() & 31)),
        Sar => Value::Int(left.to_int32().wrapping_shr(right.to_uint32() & 31)),
        // `>>>` is the *unsigned* shift, so its result is a uint32 and can exceed
        // `i32::MAX`: `(1<<31) >>> 0` is `2147483648`, not `-2147483648`. A value that
        // fits the small-integer representation stays an `Int`; the rest become a
        // float, which is how the reference keeps `n >>> 0` non-negative.
        Shr => {
            let shifted = left.to_uint32() >> (right.to_uint32() & 31);
            match i32::try_from(shifted) {
                Ok(value) => Value::Int(value),
                Err(_) => Value::Float(shifted as f64),
            }
        }
        _ => Value::Float(a),
    })
}

/// Whether a value is a number, which is the precondition for the arithmetic fast paths.
///
/// `Int` and `Float` are both numbers; nothing else is. A `BigInt` deliberately is not:
/// `1n + 1` is a `TypeError` and `1n < 1` is a different comparison, so those take the
/// slow path where the rules live.
fn is_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_))
}

/// The `Value::Bool` a comparison operator answers for `ordering`.
///
/// `None` is the unordered case — a `NaN` on either side — and every operator answers
/// false for it, including `<=` and `>=`.
fn ordering_answer(op: Opcode, ordering: Option<std::cmp::Ordering>) -> Value {
    use Opcode::*;
    let answer = match (op, ordering) {
        (_, None) => false,
        (Lt, Some(ordering)) => ordering.is_lt(),
        (Lte, Some(ordering)) => ordering.is_le(),
        (Gt, Some(ordering)) => ordering.is_gt(),
        (Gte, Some(ordering)) => ordering.is_ge(),
        _ => false,
    };
    Value::Bool(answer)
}

/// `**` and `Math.pow`, which are the same operation.
///
/// IEEE 754-2019 `pow` rather than C's `powf`: `1 ** NaN` and `(-1) ** ±Infinity` are
/// **NaN**, where `powf` answers `1`. `Math.pow` had this correction and the operator did
/// not, so `(-1) ** Infinity` answered `1` while `Math.pow(-1, Infinity)` answered `NaN`
/// — the same rule, spelled out in §21.3.2.26 and reached by two independent callers
/// (`applying-the-exp-operator_A7`/`_A8`).
pub fn js_pow(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        base.powf(exponent)
    }
}

/// `%`, which follows the sign of the dividend rather than Rust's.
fn js_mod(left: f64, right: f64) -> f64 {
    if right == 0.0 || left.is_nan() || right.is_nan() || left.is_infinite() {
        return f64::NAN;
    }
    if right.is_infinite() {
        return left;
    }
    let remainder = left % right;
    // `-1 % 3` is `-1` in both languages, so only the exact-zero case needs care:
    // the spec makes the sign match the dividend.
    if remainder == 0.0 {
        0.0f64.copysign(left)
    } else {
        remainder
    }
}

fn negate(value: Value) -> Value {
    match value {
        Value::Int(0) => Value::Float(-0.0),
        Value::Int(i) => Value::Int(-i),
        other => Value::Float(-other.to_number()),
    }
}

/// The local slot a class constructor keeps `this` in, if this frame has one.
///
/// Both kinds of constructor declare a hidden local named `this` (`begin_this_local` for a
/// base class, a lexical declaration for a derived one), while an ordinary function,
/// method or arrow does not — so the name alone identifies the frame. A base constructor
/// still stores its receiver there, which is why the local answers for both: it is the
/// authority on what `this` means in that body, and the receiver is only a copy of it made
/// at entry.
/// The local an arrow (or static block) captures its enclosing method's `[[HomeObject]]`
/// in.
///
/// The name is the compiler's own and starts with `<`, so no program can spell it. It is
/// repeated here because the two crates do not depend on each other in that direction.
pub const HOME_OBJECT_BINDING: &str = "<home_object>";

fn constructor_this_local(frame: &Frame) -> Option<usize> {
    frame
        .bytecode
        .code
        .code
        .vars
        .iter()
        .position(|var| var.name == "this")
}

fn increment(value: Value) -> Value {
    match value {
        Value::Int(i) => match i.checked_add(1) {
            Some(next) => Value::Int(next),
            None => Value::Float(i as f64 + 1.0),
        },
        other => Value::Float(other.to_number() + 1.0),
    }
}

fn decrement(value: Value) -> Value {
    match value {
        Value::Int(i) => match i.checked_sub(1) {
            Some(next) => Value::Int(next),
            None => Value::Float(i as f64 - 1.0),
        },
        other => Value::Float(other.to_number() - 1.0),
    }
}

/// Compare a `BigInt` with an `f64` on their mathematical values.
///
/// Neither side is rounded to the other's precision: the number is split into its integer
/// part (compared as an exact bigint) and its fraction, which is what decides the answer
/// when the integer parts are equal. An infinite value is larger than every bigint.
fn compare_bigint_and_f64(big: &crate::bigint::BigInt, number: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if number.is_nan() {
        return None;
    }
    if number.is_infinite() {
        return Some(if number > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    // The comparison is **exact**, because rounding it is observable: an f64 is
    // `m * 2^e` with `m` a 53-bit integer, so scaling the bigint by the same power of two
    // turns this into an integer comparison at any width. Converting the *bigint* to f64
    // instead — which is what this used to do once the number was wider than `i128` —
    // rounds it to the nearest double, and `0xfffffffffffff7ff…n < Number.MAX_VALUE` is
    // decided by a difference of one bit at 2^971, which rounding erases
    // (`less-than/bigint-and-number-extremes`).
    // Both branches answer `big.cmp(number)`; which side gets scaled depends on the sign of
    // the exponent, because scaling the smaller one keeps the shift bounded by the f64's own
    // range (at most 1074 bits) instead of by the bigint's width.
    let (mantissa, exponent) = decompose_f64(number);
    let product = crate::bigint::BigInt::from_i64(mantissa);
    Some(if exponent >= 0 {
        // `number = mantissa * 2^exponent`, and that product is the exact f64 value.
        big.cmp(&product.shl(exponent as u64))
    } else {
        // `number = mantissa / 2^-exponent`; scale the *bigint* up instead so both sides stay
        // integers.
        big.shl((-exponent) as u64).cmp(&product)
    })
}

/// `value` as `(mantissa, exponent)` with `value == mantissa * 2^exponent` exactly.
///
/// `mantissa` carries the sign and is the f64's significand with its implicit bit made
/// explicit, so `|mantissa| <= 2^53` and the `i64` conversion is exact. `value` must be
/// finite.
fn decompose_f64(value: f64) -> (i64, i32) {
    let bits = value.abs().to_bits();
    let raw_exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    // A subnormal has no implicit bit and an exponent of `1 - 1023`; a normal one carries a
    // leading 1 at bit 52, and the `-1075` folds in the bias and the 52 fraction bits.
    let (significand, exponent) = if raw_exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1u64 << 52), raw_exponent - 1075)
    };
    let significand = significand as i64;
    let mantissa = if value < 0.0 {
        -significand
    } else {
        significand
    };
    (mantissa, exponent)
}

/// The UTF-16 code unit ordering of two strings, which is what `<` compares.
///
/// `JsString` caches its code units on first access, so the first `code_unit_at` builds the
/// cache and the rest are O(1) — no allocation here, and no decoding in the loop.
fn compare_code_units(
    a: &crate::value::JsString,
    b: &crate::value::JsString,
) -> std::cmp::Ordering {
    let (left, right) = (a.utf16_len(), b.utf16_len());
    for index in 0..left.min(right) {
        let (x, y) = (
            a.code_unit_at(index).unwrap_or(0),
            b.code_unit_at(index).unwrap_or(0),
        );
        if x != y {
            return x.cmp(&y);
        }
    }
    // A proper prefix sorts first, which is what the length comparison gives.
    left.cmp(&right)
}

/// `StringToBigInt(argument)` (§7.1.14): the string read as an **integer** literal.
///
/// `undefined` — `None` here — for anything that is only a *number* literal: `"0."`,
/// `".0"`, `"0e0"` and `"Infinity"` all fail, which is why `1n > "0."` is `false` rather
/// than `true` (`greater-than/bigint-and-incomparable-string`). Leading zeros are outside
/// the grammar too (`"007"`), and so is whitespace between the sign and the digits.
///
/// The empty string *is* `0n`: §7.1.14 turns a whitespace-only literal into `0`.
fn string_to_bigint(text: &str) -> Option<crate::bigint::BigInt> {
    let trimmed = text.trim();
    let body = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    let signed = body.len() != trimmed.len();
    // A radix prefix admits no sign, and the digits must follow immediately.
    let (radix, digits) = if let Some(rest) = body.strip_prefix("0x").or(body.strip_prefix("0X")) {
        (16, rest)
    } else if let Some(rest) = body.strip_prefix("0o").or(body.strip_prefix("0O")) {
        (8, rest)
    } else if let Some(rest) = body.strip_prefix("0b").or(body.strip_prefix("0B")) {
        (2, rest)
    } else {
        (10, body)
    };
    if signed && radix != 10 && signed {
        // `StrNonDecimalIntegerLiteral` has no sign.
        return None;
    }
    if radix == 10 && digits.len() > 1 && digits.starts_with('0') {
        // `StrUnsignedDecimalLiteral : 0 | NonZeroDigit DecimalDigits?`.
        return None;
    }
    crate::bigint::BigInt::from_string(trimmed)
}

/// `CanonicalNumericIndexString(argument)` (§7.1.21).
///
/// Returns `Some(numeric)` when the string is the canonical spelling of a number — the
/// property key `"10"` for the number `10`, but not `"010"` (whose `ToString(ToNumber(...))`
/// is `"10"`) and not `"1e2"` either. `"-0"` is the one special case: it canonicalises to
/// `-0`, which is *not* a valid typed-array index, so callers have to reject it explicitly
/// rather than treating it as `0`.
fn canonical_numeric_index(key: &PropertyKey) -> Option<f64> {
    // A symbol is never an index.
    let text = key.as_str()?;
    canonical_numeric(text)
}

/// [`canonical_numeric_index`] for a `&str`, which is what a builtin holding a key as text
/// has.
pub(crate) fn canonical_numeric(text: &str) -> Option<f64> {
    if text == "-0" {
        return Some(-0.0);
    }
    let number: f64 = text.parse().ok()?;
    // The round-trip test *is* the definition: only the canonical spelling qualifies.
    // `to_js_string` matches what `ToString` would print, so `"0.1"` round-trips and
    // `"0.10"` does not.
    let rendered = Value::Float(number).to_js_string();
    (rendered == text).then_some(number)
}

/// §10.4.5 `IsValidIntegerIndex(O, index)` for a typed-array view.
///
/// One predicate, four call sites: `[[Get]]`, `[[HasProperty]]`, `[[DefineOwnProperty]]`
/// and `[[Delete]]` all turn on exactly this question, and the spec asks it of the
/// *canonical numeric index* — `"-0"`, `"1.5"` and `"-1"` are not "not numeric", they are
/// numeric and invalid, which is why they stop the prototype chain instead of falling
/// through it.
///
/// `-0` needs its sign test because `-0.0 == 0.0` and `fract() == 0.0`: without it the
/// key `"-0"` would read and write element zero, and test262 checks the read, the write,
/// `in`, `delete` and `defineProperty` separately to make sure it does not.
fn typed_array_index_is_valid(object: &Gc<JsObject>, numeric: f64) -> bool {
    numeric.is_finite()
        && numeric.fract() == 0.0
        && !(numeric == 0.0 && numeric.is_sign_negative())
        && numeric >= 0.0
        && object
            .typed_array_length()
            .is_some_and(|length| (numeric as usize) < length)
}

/// `ValidateAndApplyPropertyDescriptor` for an index of an **immutable** buffer.
///
/// The element's own descriptor is §10.4.5.2's frozen shape — `{[[Value]]: v, [[Writable]]:
/// false, [[Enumerable]]: true, [[Configurable]]: false}` — and the definition is applied
/// against it rather than against a writable index. So a descriptor that names only
/// attributes the property already has succeeds and changes nothing, while any of the four
/// things that would contradict it fails:
///
/// * `[[Writable]]: true` — the property is not writable;
/// * `[[Configurable]]: true` — the property is not configurable;
/// * `[[Enumerable]]: false` — `[[Enumerable]]` *is* configurable... but the spec's
///   `[[Configurable]]: false` freezes it too, so this fails;
/// * a `[[Value]]` that is not `SameValue` the current element — and note that the
///   comparison happens **after** `ToNumber`, so `{value: "0"}` on a `Float64Array` holding
///   `0` is accepted and `{value: -0}` is not (`badValues = ["0", -0]` in the test).
///
/// A descriptor that names nothing at all is a no-op success, which is the `{}` case.
fn immutable_index_accepts(object: &Gc<JsObject>, numeric: f64, property: &Property) -> bool {
    // Step 1.b.ii.1: `Let current be ! O.[[GetOwnProperty]](P)`, and step 1.b.ii.2 asserts
    // it is non-writable and non-configurable — which is exactly the shape
    // `ordinary_own_property` synthesizes for an immutable index.
    let Some(current) = object.typed_array_element(numeric as usize) else {
        return false;
    };
    if property.is_accessor() {
        return false;
    }
    // A `Property` with no `descriptor_fields` is a whole descriptor, so every field is
    // named; a partial one names only the fields its packed bits carry. Collapsing the two
    // here is what keeps the four tests below from each repeating the distinction.
    let whole = property.descriptor_fields.is_none();
    let named = property.descriptor_fields.unwrap_or_default();
    // Step 1.b.ii.4: `ValidateAndApplyPropertyDescriptor(O, P, false, Desc, current)` — the
    // `false` is `extensible`, and `current` is non-configurable, so every change is
    // refused and every repeat of an existing attribute is a no-op success.
    if (whole || named.has_writable()) && property.writable {
        return false;
    }
    if (whole || named.has_enumerable()) && !property.enumerable {
        return false;
    }
    if (whole || named.has_configurable()) && property.configurable {
        return false;
    }
    match &property.value {
        // Only a descriptor that **names** `[[Value]]` compares one: `{}` names nothing, and
        // reading its `Some(Value::Undefined)` as a value made `Reflect.defineProperty(ta,
        // "0", {})` answer `false` where the test's first loop expects every subset —
        // including the empty one — to succeed
        // (`DefineOwnProperty/immutable-buffer`, `Reflect.defineProperty {}`).
        Some(value) if whole || named.has_value() => current.same_value(value),
        _ => true,
    }
}

/// `ArrayCreate`'s length bound, `2**32 - 1`.
///
/// `[`crate::builtins::array`] spells the same number for its own checks; this copy exists
/// so [`Interp::array_species_create`] — the one place every `ArraySpeciesCreate` goes
/// through — can enforce it without depending on a builtin module.
const ARRAY_CREATE_LIMIT: usize = (1 << 32) - 1;

/// Wrapper target for a synchronous `Symbol.dispose` used in an async-dispose
/// context: call the real method with the resource as `this`, then discard its result.
fn using_dispose_sync(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let Some(method) = args.first().cloned() else {
        return Ok(Value::Undefined);
    };
    interp.call_value(method, this, Vec::new())?;
    Ok(Value::Undefined)
}
