//! Spike A — what is a call made of, and what would flat frames buy?
//!
//! A **model**, not the engine: the same bytecode (`fib`, 18 records), the same 16-byte
//! `Value` (an enum with a `Gc`-shaped refcount), the same global-read path (a `HashSet`
//! probe and a slot cache), the same memory checkpoint, the same 20-byte `Insn`. Two
//! interpreters over that:
//!
//!   * `engine` — the present shape: a `Vec<Value>` per frame (`args`/`locals`/`stack`), a
//!     pool of value buffers, `pop_n` via `split_off`, the whole `Frame` copied into
//!     `Vec<Frame>` on every call (224 bytes in the engine, 96 here — padding it to 224 was
//!     measured in Spike B and made no difference), `run_fast` re-entered (and re-cloning
//!     the code handle) after every call.
//!   * `flat`   — one shared value stack, frames as `{pc, base}` offsets, no per-call
//!     allocation, the callee value left in its own slot on the stack.
//!
//! Run it: `rustc -O a-call-cost.rs -o /tmp/a && /tmp/a 27 25` (fib depth, rounds).
//!
//! Measured 2026-12-16, macOS arm64 (3 runs of best-of-25, median):
//!
//! | variant               | ns/call | vs engine |
//! |-----------------------|---------|-----------|
//! | engine                |  108.8  | —         |
//! | engine/pool-args      |  152.3  | +40%      |
//! | engine/unpooled-stack |  153.7  | +41%      |
//! | flat                  |   62.4  | **−43%**  |
//! | flat/no-lexical-probe |   61.9  |           |
//!
//! The two ablations are the calibration, and they reproduce numbers this project measured
//! before: `engine/pool-args` is the §23.5 experiment (`pop_n` takes a pooled buffer instead
//! of `split_off`) — the history recorded +36%; `engine/unpooled-stack` is
//! `vec![Undefined; n]` instead of pooling — the history recorded +35%. Both directions come
//! out right, which is why the *difference* in the last row can be carried to the real
//! engine. The projection is in `docs/spikes/README.md`.
//!
//! `fast_get_plain_global` is `#[inline(always)]` here; as `#[inline(never)]` the whole
//! family shifts by ~15 ns/call and the difference is 48.0 (124.0 → 76.0) instead of 46.4
//! (108.8 → 62.4) — the lever survives the switch, the absolute does not.
//!
//! `SPREAD=1` pads every allocation by 2 MB so a refcount touch misses the way it does in
//! the real heap: measured, no effect.

#![allow(dead_code)]

use std::cell::Cell;
use std::collections::HashSet;
use std::hint::black_box;
use std::ptr::NonNull;
use std::time::Instant;

// --- js_gc::Gc stand-in: non-atomic refcount inside the allocation -----------

struct Header {
    strong: Cell<usize>,
}

struct Boxed {
    header: Header,
    code: Code,
}

struct GRef(NonNull<Boxed>);

impl GRef {
    fn new(code: Code) -> GRef {
        let boxed = Box::new(Boxed {
            header: Header {
                strong: Cell::new(1),
            },
            code,
        });
        GRef(NonNull::new(Box::into_raw(boxed)).expect("non-null"))
    }
    #[inline(always)]
    fn code(&self) -> &Code {
        unsafe { &self.0.as_ref().code }
    }
}
impl Clone for GRef {
    #[inline]
    fn clone(&self) -> GRef {
        let h = unsafe { &self.0.as_ref().header };
        h.strong.set(h.strong.get() + 1);
        GRef(self.0)
    }
}
impl Drop for GRef {
    #[inline]
    fn drop(&mut self) {
        let h = unsafe { &self.0.as_ref().header };
        let strong = h.strong.get();
        h.strong.set(strong - 1);
        if strong == 1 {
            unsafe { drop(Box::from_raw(self.0.as_ptr())) };
        }
    }
}

// --- the 16-byte Value ------------------------------------------------------

#[derive(Clone)]
enum Val {
    U,
    Null,
    Bool(bool),
    I(i32),
    F(f64),
    Str(GRef),
    Obj(GRef),
    Sym(GRef),
    Big(GRef),
    CatchOffset(u32),
    ReturnAddress(u32),
    Hole,
    Empty,
}

const _: () = assert!(std::mem::size_of::<Val>() == 16);

impl Val {
    #[inline(always)]
    fn int(&self) -> i32 {
        match self {
            Val::I(n) => *n,
            _ => 0,
        }
    }
    #[inline(always)]
    fn num(&self) -> f64 {
        match self {
            Val::I(n) => f64::from(*n),
            Val::F(f) => *f,
            _ => f64::NAN,
        }
    }
}

// --- a 20-byte instruction record, like the engine's ------------------------

#[derive(Clone, Copy)]
struct Ins {
    op: u8,
    fused: u8,
    a: u32,
    b: u32,
    imm: u32,
    offset: u32,
}

const _: () = assert!(std::mem::size_of::<Ins>() == 20);

const GETARG: u8 = 0;
const PUSHI: u8 = 1;
const LT: u8 = 2;
const IFFALSE: u8 = 3;
const RET: u8 = 4;
const GETVAR: u8 = 5;
const SUB: u8 = 6;
const CALL1: u8 = 7;
const ADD: u8 = 8;

struct Code {
    insns: Vec<Ins>,
    args: usize,
    vars: usize,
    stack_size: usize,
    closure_vars: Vec<&'static str>,
    loc_cell: Vec<i32>,
}

fn fib_code() -> Code {
    let i = |op: u8, a: u32| Ins {
        op,
        fused: 0,
        a,
        b: 0,
        imm: 0,
        offset: 0,
    };
    Code {
        insns: vec![
            i(GETARG, 0),  // 0  get_arg0 k
            i(PUSHI, 2),   // 1
            i(LT, 0),      // 2
            i(IFFALSE, 6), // 3
            i(GETARG, 0),  // 4
            i(RET, 0),     // 5
            i(GETVAR, 0),  // 6  fib
            i(GETARG, 0),  // 7
            i(PUSHI, 1),   // 8
            i(SUB, 0),     // 9
            i(CALL1, 0),   // 10
            i(GETVAR, 0),  // 11 fib
            i(GETARG, 0),  // 12
            i(PUSHI, 2),   // 13
            i(SUB, 0),     // 14
            i(CALL1, 0),   // 15
            i(ADD, 0),     // 16
            i(RET, 0),     // 17
        ],
        args: 1,
        vars: 0,
        stack_size: 5,
        closure_vars: vec!["fib"],
        loc_cell: vec![],
    }
}

// ============================================================================
// variant 1: engine shaped
// ============================================================================

const RECYCLE_SLOTS: usize = 8;
const GLOBAL_CACHE_SLOTS: usize = 4096;

#[derive(Clone, Copy)]
struct GCache {
    generation: u32,
    index: usize,
}

struct Frame {
    code: GRef,
    env: GRef,
    this: Val,
    args: Vec<Val>,
    passed_count: usize,
    passed_overflow: Option<Box<Vec<Val>>>,
    locals: Vec<Val>,
    cells: Vec<GRef>,
    stack: Vec<Val>,
    local_vars: Option<GRef>,
    pc: usize,
    at: usize,
    callee: Val,
    new_target: Val,
    cost: usize,
    stack_base: usize,
    tail: bool,
}

pub struct Engine {
    frames: Vec<Frame>,
    free_values: Vec<Vec<Val>>,
    gkeys: Vec<&'static str>,
    gvals: Vec<Val>,
    ggen: u32,
    cache: Vec<Option<GCache>>,
    lexical: HashSet<String>,
    interrupt: Option<fn() -> bool>,
    memory_limit: Cell<Option<usize>>,
    used: Cell<usize>,
    depth: usize,
    env: GRef,
    stack_used: usize,
    mode: u8,
}

enum Step {
    Continue,
    Return(Val),
}

impl Engine {
    fn new(env: GRef, mode: u8) -> Engine {
        Engine {
            frames: Vec::with_capacity(64),
            free_values: Vec::new(),
            gkeys: vec!["fib"],
            gvals: vec![Val::I(0)],
            ggen: 1,
            cache: {
                let mut cache = vec![None; GLOBAL_CACHE_SLOTS];
                cache[0] = Some(GCache {
                    generation: 1,
                    index: 0,
                });
                cache
            },
            lexical: HashSet::new(),
            interrupt: None,
            memory_limit: Cell::new(None),
            used: Cell::new(0),
            depth: 0,
            env,
            stack_used: 0,
            mode,
        }
    }

    #[inline(always)]
    fn frame(&self) -> &Frame {
        self.frames.last().expect("a frame is live")
    }
    #[inline(always)]
    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a frame is live")
    }
    #[inline(always)]
    fn take_values(&mut self, len: usize, fill: Val) -> Vec<Val> {
        if len == 0 {
            return Vec::new();
        }
        let mut buffer = self.free_values.pop().unwrap_or_default();
        buffer.clear();
        buffer.resize(len, fill);
        buffer
    }
    fn recycle(free: &mut Vec<Vec<Val>>, frame: &mut Frame) {
        for mut buffer in [
            std::mem::take(&mut frame.locals),
            frame
                .passed_overflow
                .take()
                .map(|b| *b)
                .unwrap_or_default(),
            std::mem::take(&mut frame.stack),
        ] {
            buffer.clear();
            if buffer.capacity() > 0 && free.len() < RECYCLE_SLOTS {
                free.push(buffer);
            }
        }
    }
    #[inline(always)]
    fn scopes_are_plain(&self) -> bool {
        self.depth == 0 && self.lexical.is_empty()
    }
    #[inline(always)]
    fn fast_get_plain_global(&self, slot: usize) -> Option<Val> {
        let frame = self.frame();
        let name = *frame.code.code().closure_vars.get(slot)?;
        if self.lexical.contains(name) {
            return None;
        }
        if !self.scopes_are_plain() {
            return None;
        }
        let cached = self.cache[slot & (GLOBAL_CACHE_SLOTS - 1)].as_ref()?;
        if cached.generation != self.ggen {
            return None;
        }
        if *self.gkeys.get(cached.index)? != name {
            return None;
        }
        Some(self.gvals[cached.index].clone())
    }
    #[inline(always)]
    fn check_memory(&self) -> Result<(), ()> {
        let Some(limit) = self.memory_limit.get() else {
            return Ok(());
        };
        if self.used.get() <= limit { Ok(()) } else { Err(()) }
    }
    #[inline(always)]
    fn check_interrupt(&mut self) -> Result<(), ()> {
        match self.interrupt {
            None => Ok(()),
            Some(h) => {
                if h() { Err(()) } else { Ok(()) }
            }
        }
    }
    #[inline(always)]
    fn push(&mut self, v: Val) {
        self.frame_mut().stack.push(v);
    }
    #[inline(always)]
    fn pop(&mut self) -> Val {
        self.frame_mut().stack.pop().unwrap_or(Val::U)
    }
    #[inline(always)]
    fn pop_n(&mut self, count: usize) -> Vec<Val> {
        if self.mode == 1 && count > 0 {
            // the §23.5 experiment: take a pooled buffer and drain the values into it
            let mut buffer = self.take_values(count, Val::U);
            let frame = self.frame_mut();
            let start = frame.stack.len().saturating_sub(count);
            for (i, value) in frame.stack.drain(start..).enumerate() {
                buffer[i] = value;
            }
            return buffer;
        }
        let frame = self.frame_mut();
        let start = frame.stack.len().saturating_sub(count);
        frame.stack.split_off(start)
    }

    fn push_frame(
        &mut self,
        code: GRef,
        env: GRef,
        this: Val,
        mut args: Vec<Val>,
        callee: Val,
    ) -> Result<(), ()> {
        // cost/limit, as the engine does
        let frame_cost = 224 + 16 * (code.code().args + code.code().vars + code.code().stack_size);
        let stack_base = self.stack_used;
        if self.frames.len() >= 4096 || stack_base + frame_cost > 1 << 20 {
            return Err(());
        }
        let arg_count = code.code().args;
        let passed = args.len();
        let passed_overflow = (passed > arg_count).then(|| {
            let mut values = self.take_values(passed, Val::U);
            values[..passed].clone_from_slice(&args[..passed]);
            Box::new(values)
        });
        if passed != arg_count {
            args.resize(arg_count, Val::U);
            args.truncate(arg_count);
        }
        let cells: Vec<GRef> = Vec::with_capacity(0);
        let locals = self.take_values(code.code().vars, Val::U);
        // sloppy `this` substitution: `this.is_nullish()` -> the global object
        let this = match this {
            Val::U => Val::Obj(self.env.clone()),
            other => other,
        };
        let stack = if self.mode == 2 {
            vec![Val::U; code.code().stack_size + 1]
        } else {
            self.take_values(code.code().stack_size + 1, Val::U)
        };
        self.frames.push(Frame {
            code,
            env,
            this,
            args,
            passed_count: passed,
            passed_overflow,
            locals,
            cells,
            stack,
            local_vars: None,
            pc: 0,
            at: 0,
            callee,
            new_target: Val::U,
            cost: frame_cost,
            stack_base,
            tail: false,
        });
        self.stack_used = stack_base + frame_cost;
        Ok(())
    }

    fn pop_frame(&mut self) -> Option<()> {
        let last = self.frames.len().checked_sub(1)?;
        Self::recycle(&mut self.free_values, &mut self.frames[last]);
        self.stack_used = self.frames[last].stack_base;
        self.frames.truncate(last);
        Some(())
    }

    /// `run_fast`: returns `Some(value)` when the top frame returned.
    fn run_fast(&mut self) -> Result<Option<Val>, ()> {
        'outer: loop {
            let (code, mut pc) = {
                let frame = self.frame();
                (frame.code.clone(), frame.pc)
            };
            let insns = &code.code().insns;
            loop {
                let Some(insn) = insns.get(pc).copied() else {
                    self.frame_mut().pc = pc;
                    return Ok(Some(Val::U));
                };
                match insn.op {
                    GETARG => {
                        let frame = self.frame();
                        let v = frame.args.get(insn.a as usize).cloned().unwrap_or(Val::U);
                        self.push(v);
                    }
                    PUSHI => self.push(Val::I(insn.a as i32)),
                    GETVAR => {
                        let Some(value) = self.fast_get_plain_global(insn.a as usize) else {
                            return Err(());
                        };
                        self.push(value);
                    }
                    LT => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(i32::from(left.num() < right.num())));
                    }
                    SUB => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(left.int() - right.int()));
                    }
                    ADD => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(left.int() + right.int()));
                    }
                    IFFALSE => {
                        let v = self.pop();
                        if v.int() == 0 {
                            pc = insn.a as usize;
                            continue;
                        }
                    }
                    CALL1 => {
                        let argc = 1;
                        let next = pc + 1;
                        {
                            let frame = self.frame_mut();
                            frame.at = insn.offset as usize;
                            frame.pc = next;
                        }
                        self.check_memory()?;
                        self.check_interrupt()?;
                        let args = self.pop_n(argc);
                        let callee = self.pop();
                        match self.call_or_push(callee, Val::U, args)? {
                            Some(result) => self.push(result),
                            None => continue 'outer,
                        }
                    }
                    RET => {
                        let value = self.pop();
                        self.frame_mut().pc = pc + 1;
                        return Ok(Some(value));
                    }
                    _ => return Err(()),
                }
                pc += 1;
            }
        }
    }

    fn call_or_push(
        &mut self,
        callee: Val,
        this: Val,
        args: Vec<Val>,
    ) -> Result<Option<Val>, ()> {
        if let Val::Obj(ref gref) = callee {
            self.push_frame(gref.clone(), self.env.clone(), this, args, callee)?;
            return Ok(None);
        }
        Err(())
    }

    fn execute(&mut self, code: GRef, env: GRef, this: Val, args: Vec<Val>, callee: Val) -> Result<Val, ()> {
        let depth = self.frames.len();
        self.push_frame(code, env, this, args, callee)?;
        loop {
            let step = match self.run_fast() {
                Ok(Some(value)) => Step::Return(value),
                Ok(None) => Step::Continue,
                Err(e) => return Err(e),
            };
            match step {
                Step::Continue => {}
                Step::Return(value) => {
                    self.pop_frame();
                    while self.frames.len() > depth && self.frame().tail {
                        self.pop_frame();
                    }
                    if self.frames.len() == depth {
                        return Ok(value);
                    }
                    self.frame_mut().stack.push(value);
                }
            }
        }
    }
}

// ============================================================================
// variant 2: flat frames
// ============================================================================

#[derive(Clone, Copy)]
struct FFrame {
    pc: u32,
    base: u32,
}

pub struct Flat {
    env: GRef,
    vals: Vec<Val>,
    sp: usize,
    frames: Vec<FFrame>,
    codes: Vec<GRef>,
    gkeys: Vec<&'static str>,
    gvals: Vec<Val>,
    ggen: u32,
    cache: Vec<Option<GCache>>,
    lexical: HashSet<String>,
    interrupt: Option<fn() -> bool>,
    memory_limit: Cell<Option<usize>>,
    used: Cell<usize>,
    mode: u8,
}

impl Flat {
    fn new(env: GRef, mode: u8) -> Flat {
        let mut vals = Vec::with_capacity(1 << 16);
        vals.resize_with(1 << 16, || Val::U);
        Flat {
            env,
            vals,
            sp: 0,
            frames: Vec::with_capacity(64),
            codes: Vec::with_capacity(64),
            gkeys: vec!["fib"],
            gvals: vec![Val::I(0)],
            ggen: 1,
            cache: {
                let mut cache = vec![None; GLOBAL_CACHE_SLOTS];
                cache[0] = Some(GCache {
                    generation: 1,
                    index: 0,
                });
                cache
            },
            lexical: HashSet::new(),
            interrupt: None,
            memory_limit: Cell::new(None),
            used: Cell::new(0),
            mode,
        }
    }
    #[inline(always)]
    fn push(&mut self, v: Val) {
        self.vals[self.sp] = v;
        self.sp += 1;
    }
    #[inline(always)]
    fn pop(&mut self) -> Val {
        self.sp -= 1;
        std::mem::replace(&mut self.vals[self.sp], Val::U)
    }
    #[inline(always)]
    fn scopes_are_plain(&self) -> bool {
        self.lexical.is_empty()
    }
    #[inline(always)]
    fn fast_get_plain_global(&self, code: &Code, slot: usize) -> Option<Val> {
        let name = *code.closure_vars.get(slot)?;
        if self.mode == 0 {
            if self.lexical.contains(name) {
                return None;
            }
            if !self.scopes_are_plain() {
                return None;
            }
        }
        let cached = self.cache[slot & (GLOBAL_CACHE_SLOTS - 1)].as_ref()?;
        if cached.generation != self.ggen {
            return None;
        }
        if *self.gkeys.get(cached.index)? != name {
            return None;
        }
        Some(self.gvals[cached.index].clone())
    }
    #[inline(always)]
    fn check_memory(&self) -> Result<(), ()> {
        let Some(limit) = self.memory_limit.get() else {
            return Ok(());
        };
        if self.used.get() <= limit { Ok(()) } else { Err(()) }
    }
    #[inline(always)]
    fn check_interrupt(&mut self) -> Result<(), ()> {
        match self.interrupt {
            None => Ok(()),
            Some(h) => {
                if h() { Err(()) } else { Ok(()) }
            }
        }
    }

    /// Enter a frame whose `[callee][arg...]` slots are already the top of the value stack.
    ///
    /// The frame's `base` is the callee slot: the callee value on the stack is what keeps
    /// the function (and so its code) alive, which is why a flat frame needs no handle of
    /// its own — one `codes` push is kept anyway, to match the engine's refcount work.
    fn enter(&mut self, argc: usize, this: Val) -> usize {
        let base = self.sp - argc - 1;
        let callee = match &self.vals[base] {
            Val::Obj(gref) => gref.clone(),
            _ => panic!("callee is not a function"),
        };
        let c = callee.code();
        let top = base + 1 + c.args + c.vars + c.stack_size;
        if top + 64 > self.vals.len() {
            self.vals.resize_with(top + 4096, || Val::U);
        }
        // missing parameters, locals and the operand stack all start as `undefined`
        for slot in self.vals[base + 1 + argc..top].iter_mut() {
            *slot = Val::U;
        }
        self.sp = top;
        let this = match this {
            Val::U => Val::Obj(self.env.clone()),
            other => other,
        };
        self.vals[base] = Val::Obj(callee.clone());
        let _ = this;
        self.codes.push(callee);
        self.frames.push(FFrame {
            pc: 0,
            base: base as u32,
        });
        base
    }

    fn run(&mut self) -> Result<Val, ()> {
        // frames live when `run` starts, minus the entry frame: what `execute` calls `depth`.
        let depth = self.frames.len() - 1;
        'outer: loop {
            // The frame's code handle, its base and its pc live in registers for the whole
            // run of the frame — no `frames.last()` per record, no per-frame `Vec`s. The
            // handle is cloned once per (re)entry, exactly as `run_fast` does.
            let code = self.codes.last().expect("a frame is live").clone();
            let mut pc = self.frames.last().expect("a frame is live").pc as usize;
            let base = self.frames.last().expect("a frame is live").base as usize;
            let insns = &code.code().insns;
            loop {
                let Some(insn) = insns.get(pc).copied() else {
                    return Ok(Val::U);
                };
                match insn.op {
                    GETARG => {
                        let v = self.vals[base + 1 + insn.a as usize].clone();
                        self.push(v);
                    }
                    PUSHI => self.push(Val::I(insn.a as i32)),
                    GETVAR => {
                        let Some(value) = self.fast_get_plain_global(code.code(), insn.a as usize) else {
                            return Err(());
                        };
                        self.push(value);
                    }
                    LT => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(i32::from(left.num() < right.num())));
                    }
                    SUB => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(left.int() - right.int()));
                    }
                    ADD => {
                        let right = self.pop();
                        let left = self.pop();
                        self.push(Val::I(left.int() + right.int()));
                    }
                    IFFALSE => {
                        let v = self.pop();
                        if v.int() == 0 {
                            pc = insn.a as usize;
                            continue;
                        }
                    }
                    CALL1 => {
                        self.frames.last_mut().expect("frame").pc = (pc + 1) as u32;
                        self.check_memory()?;
                        self.check_interrupt()?;
                        if self.frames.len() >= 4096 {
                            return Err(());
                        }
                        self.enter(1, Val::U);
                        continue 'outer;
                    }
                    RET => {
                        let value = self.pop();
                        let frame = self.frames.pop().expect("frame");
                        self.codes.pop();
                        self.sp = frame.base as usize;
                        if self.frames.len() == depth {
                            return Ok(value);
                        }
                        self.push(value);
                        continue 'outer;
                    }
                    _ => return Err(()),
                }
                pc += 1;
            }
        }
    }
}

// ============================================================================

/// Push the next allocation far away from the last one, so a refcount touch is a cache miss
/// the way it is in the real heap rather than a hit in a freshly-mapped neighbour.
fn spread(keep: &mut Vec<Vec<u8>>) {
    if std::env::var("SPREAD").is_ok() {
        keep.push(vec![0u8; 1 << 21]);
    }
}

fn fib_float(n: i32) -> f64 {
    let (mut a, mut b) = (0.0f64, 1.0f64);
    for _ in 0..n {
        let t = a + b;
        a = b;
        b = t;
    }
    a
}

fn main() {
    let depth: i32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(27);
    let rounds: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);

    let calls = 2.0 * fib_float(depth + 1) - 1.0;

    for variant in [
        "engine",
        "engine/pool-args",
        "engine/unpooled-stack",
        "flat",
        "flat/no-lexical-probe",
    ] {
        let mut best = f64::MAX;
        let mut checksum = 0i32;
        for _ in 0..rounds {
            let mut keepalive: Vec<Vec<u8>> = Vec::new();
            let code_handle = GRef::new(fib_code());
            spread(&mut keepalive);
            let t0 = Instant::now();
            let result = if variant.starts_with("engine") {
                let mode = match variant {
                    "engine" => 0,
                    "engine/pool-args" => 1,
                    _ => 2,
                };
                let env = GRef::new(fib_code());
                spread(&mut keepalive);
                let mut st = Engine::new(env.clone(), mode);
                // the function object's handle is the global `fib`
                st.gvals[0] = Val::Obj(code_handle.clone());
                st.execute(
                    code_handle.clone(),
                    env,
                    Val::U,
                    vec![Val::I(depth)],
                    Val::Obj(code_handle.clone()),
                )
            } else {
                let env = GRef::new(fib_code());
                spread(&mut keepalive);
                let mut st = Flat::new(env, u8::from(variant.ends_with("probe")));
                st.gvals[0] = Val::Obj(code_handle.clone());
                // entry frame: one argument on the value stack
                st.vals[0] = Val::Obj(code_handle.clone()); // callee slot
                st.vals[1] = Val::I(depth); // arg 0
                st.sp = 2;
                st.enter(1, Val::U);
                st.run()
            };
            let ns = t0.elapsed().as_secs_f64() * 1e9;
            let result = result.expect("no error");
            checksum = result.int();
            if ns < best {
                best = ns;
            }
            black_box(&checksum);
        }
        println!(
            "{variant:22} fib({depth}) {:8.2} ms  {:6.1} ns/call   checksum {checksum}",
            best / 1e6,
            best / calls
        );
    }
    println!("expected checksum {}", fib_int(depth));
}

fn fib_int(n: i32) -> i32 {
    if n < 2 { n } else { fib_int(n - 1) + fib_int(n - 2) }
}
