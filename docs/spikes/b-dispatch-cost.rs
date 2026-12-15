//! Spike B — what does one dispatched bytecode record cost, and what would an unchecked
//! fetch with a hoisted frame buy?
//!
//! The program is `dispatch:empty-loop` as the engine runs it: four fused records per
//! iteration (`LtLocArgJump` -> `AddImmLoc` -> `PostIncLoc` -> back-edge `Goto`), laid out
//! the way `predecode` lays them out — the instructions a fused record stands for are still
//! in the array, and `width()` is what skips them.
//!
//! Four runners over the same bytecode, so the differences are only fetch/dispatch:
//!
//!   * `run_engine`    — `run_fast` as it is: `frames.last()` per record, `insns.get(pc)`
//!                       with its bounds check, `match insn.fused` whose `Fused::None` arm
//!                       then does `match insn.op`, and `Insn::width()` as another match on
//!                       `fused`. Two or three indirect branches per record.
//!   * `run_one_match` — the fused forms folded into the same dense op space: one indirect
//!                       branch per record.
//!   * `run_unchecked` — one match, plus `*insns.as_ptr().add(pc)` instead of `insns.get`,
//!                       and the frame's slot pointers hoisted into registers.
//!   * the same with `width` in the record, so the width is a field read and not a match.
//!
//! `run_big_0/16/48/96` are the same runner with that many extra arms in the op match: does
//! the *size* of the engine's match cost?
//!
//! `nop_field(200_000)` is a straight pass of random trivial records — the dispatch floor,
//! where the indirect branch cannot be predicted.
//!
//! Run it: `rustc -O b-dispatch-cost.rs -o /tmp/b && /tmp/b 2000000`.
//!
//! Measured 2026-12-16, macOS arm64 (best of 15 rounds):
//!
//! | empty loop, 4 records/iteration   | ns/record |
//! |-----------------------------------|-----------|
//! | engine (2-level match + width())  |     1.94  |
//! | one dense op space                |     3.90  |
//! | unchecked + hoisted frame         |     3.84  |
//! |   + width in the record           |     3.00  |
//! | match 1 / 17 / 49 / 97 arms       | 3.93 / 3.94 / 3.98 / 3.97 (1.00–1.01×) |
//!
//! dispatch floor, one straight pass (random trivial records):
//!
//! | engine | one dense op space | unchecked + hoisted frame |
//! |--------|--------------------|---------------------------|
//! |  8.54  |        9.51        |            8.70           |
//!
//! So none of the four "dispatch shape" hypotheses pays. The model's engine-shaped runner
//! is **1.94 ns/record** against the real engine's **4.54** (363 ms / 20e6 iterations / 4
//! records), and none of the levers above closes that gap — see `docs/spikes/README.md`.

#![allow(dead_code)]

use std::cell::Cell;
use std::hint::black_box;
use std::time::Instant;

#[derive(Clone)]
enum Val {
    U,
    Null,
    Bool(bool),
    I(i32),
    F(f64),
    Str(u32),
    Obj(u32),
    Sym(u32),
    Big(u32),
    CatchOffset(u32),
    ReturnAddress(u32),
    Hole,
    Empty,
}
const _: () = assert!(std::mem::size_of::<Val>() == 16);

impl Val {
    #[inline(always)]
    fn num(&self) -> f64 {
        match self {
            Val::I(n) => f64::from(*n),
            Val::F(f) => *f,
            _ => f64::NAN,
        }
    }
    #[inline(always)]
    fn is_number(&self) -> bool {
        matches!(self, Val::I(_) | Val::F(_))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Fused {
    None,
    AddImmLoc,
    AddAtomLoc,
    AddLocLoc,
    AddArgLoc,
    PostIncLoc,
    LtLocArgJump,
    LtLocImmJump,
    StoreImm,
}

#[derive(Clone, Copy)]
struct Ins {
    op: u8,
    fused: Fused,
    /// the same number `width()` computes, stored in the record
    w: u8,
    a: u32,
    b: u32,
    imm: u32,
    offset: u32,
}
const _: () = assert!(std::mem::size_of::<Ins>() == 20);

impl Ins {
    #[inline(always)]
    fn width(&self) -> usize {
        match self.fused {
            Fused::None => 1,
            Fused::AddImmLoc
            | Fused::AddAtomLoc
            | Fused::AddLocLoc
            | Fused::AddArgLoc
            | Fused::PostIncLoc
            | Fused::LtLocArgJump
            | Fused::LtLocImmJump => 4,
            Fused::StoreImm => 2,
        }
    }
}

// a dense op space the size of the engine's (the fused forms become opcodes of their own)
const NOP: u8 = 0;
const GOTO: u8 = 1;
const GET_LOC: u8 = 2;
const PUT_LOC: u8 = 3;
const PUSH_I: u8 = 4;
const DROP: u8 = 5;
const GET_ARG: u8 = 6;
const ADD: u8 = 7;
const LT: u8 = 8;
const IF_FALSE: u8 = 9;
const RET: u8 = 10;
const CALL: u8 = 11;
const GET_VAR: u8 = 12;
const GET_FIELD: u8 = 13;
const PUT_FIELD: u8 = 14;
const GET_ARRAY_EL: u8 = 15;
const PUT_ARRAY_EL: u8 = 16;
const MUL: u8 = 17;
const DIV: u8 = 18;
const MOD: u8 = 19;
const NEG: u8 = 20;
const INC: u8 = 21;
const DEC: u8 = 22;
const SHL: u8 = 23;
const SAR: u8 = 24;
const SHR: u8 = 25;
const AND: u8 = 26;
const OR: u8 = 27;
const XOR: u8 = 28;
const NOT: u8 = 29;
const EQ: u8 = 30;
const NEQ: u8 = 31;
// the fused forms, as opcodes of their own
const LT_LOC_ARG_JUMP: u8 = 32;
const ADD_IMM_LOC: u8 = 33;
const POST_INC_LOC: u8 = 34;
const STORE_IMM: u8 = 35;

struct Code {
    insns: Vec<Ins>,
    loc_cell: Vec<i32>,
}

struct Frame {
    locals: Vec<Val>,
    args: Vec<Val>,
    stack: Vec<Val>,
    code: std::rc::Rc<Code>,
    pc: usize,
    at: usize,
}

struct St {
    frames: Vec<Frame>,
    memory_limit: Cell<Option<usize>>,
    used: Cell<usize>,
    interrupt: Option<fn() -> bool>,
    interrupt_counter: u32,
}

impl St {
    #[inline(always)]
    fn frame(&self) -> &Frame {
        self.frames.last().expect("a frame is live")
    }
    #[inline(always)]
    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a frame is live")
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
        if self.interrupt.is_none() {
            return Ok(());
        }
        if self.interrupt_counter > 0 {
            self.interrupt_counter -= 1;
            return Ok(());
        }
        Ok(())
    }
}

impl Frame {
    #[inline(always)]
    fn read_loc(&self, slot: usize) -> Val {
        let cell = self.code.loc_cell.get(slot).copied().unwrap_or(-1);
        if cell == -1 {
            return self.locals.get(slot).cloned().unwrap_or(Val::U);
        }
        Val::U
    }
    #[inline(always)]
    fn read_arg(&self, slot: usize) -> Val {
        self.args.get(slot).cloned().unwrap_or(Val::U)
    }
}

// ============================================================================
// runner 1: the engine's own shape
// ============================================================================

fn run_engine(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.fused {
            Fused::LtLocArgJump => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = {
                    let frame = st.frame();
                    (frame.read_loc(loc), frame.read_arg(arg))
                };
                if !left.is_number() || !right.is_number() {
                    return Err(());
                }
                if !(left.num() < right.num()) {
                    pc = insn.b as usize;
                    continue;
                }
            }
            Fused::PostIncLoc => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 {
                    frame.locals.get_mut(slot)
                } else {
                    None
                };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) {
                    Some(sum) => Val::I(sum),
                    None => Val::F(left as f64 + 1.0),
                };
            }
            Fused::AddImmLoc => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 {
                    return Err(());
                }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => {
                        *target = match left.checked_add(delta) {
                            Some(sum) => Val::I(sum),
                            None => Val::F(left as f64 + delta as f64),
                        }
                    }
                    _ => return Err(()),
                }
            }
            Fused::None => match insn.op {
                GOTO => {
                    let target = insn.a as usize;
                    if target <= pc {
                        st.frame_mut().pc = target;
                        st.check_memory()?;
                        st.check_interrupt()?;
                        pc = target;
                        continue;
                    }
                    pc = target;
                    continue;
                }
                NOP => {}
                GET_LOC => {
                    let slot = insn.a as usize;
                    let value = st.frame().read_loc(slot);
                    st.frame_mut().stack.push(value);
                }
                PUT_LOC => {
                    let value = st.frame_mut().stack.pop().unwrap_or(Val::U);
                    let slot = insn.a as usize;
                    let frame = st.frames.last_mut().expect("a frame is live");
                    frame.locals[slot] = value;
                }
                PUSH_I => st.frame_mut().stack.push(Val::I(insn.a as i32)),
                DROP => {
                    st.frame_mut().stack.pop();
                }
                _ => return Err(()),
            },
            _ => return Err(()),
        }
        pc += insn.width();
    }
}


// ============================================================================
// the same loop, with `EXTRA` more arms in the match: is the engine's per-record
// cost the *size* of run_fast's match (spills, i-cache), or the fetch?
// ============================================================================

fn run_big_0(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.op {

            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = { let frame = st.frame(); (frame.read_loc(loc), frame.read_arg(arg)) };
                if !left.is_number() || !right.is_number() { return Err(()); }
                if !(left.num() < right.num()) { pc = insn.b as usize; continue; }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 { frame.locals.get_mut(slot) } else { None };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + 1.0) };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 { return Err(()); }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => { *target = match left.checked_add(delta) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + delta as f64) }; }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            _ => return Err(()),
        }
        pc += insn.width();
    }
}

fn run_big_16(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.op {
                40 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                41 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                42 => { let _ = st.frame().read_arg(insn.a as usize); }
                43 => { let _ = st.check_memory(); st.check_interrupt()?; }
                44 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                45 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                46 => { let _ = st.frame().read_arg(insn.a as usize); }
                47 => { let _ = st.check_memory(); st.check_interrupt()?; }
                48 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                49 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                50 => { let _ = st.frame().read_arg(insn.a as usize); }
                51 => { let _ = st.check_memory(); st.check_interrupt()?; }
                52 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                53 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                54 => { let _ = st.frame().read_arg(insn.a as usize); }
                55 => { let _ = st.check_memory(); st.check_interrupt()?; }
            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = { let frame = st.frame(); (frame.read_loc(loc), frame.read_arg(arg)) };
                if !left.is_number() || !right.is_number() { return Err(()); }
                if !(left.num() < right.num()) { pc = insn.b as usize; continue; }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 { frame.locals.get_mut(slot) } else { None };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + 1.0) };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 { return Err(()); }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => { *target = match left.checked_add(delta) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + delta as f64) }; }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            _ => return Err(()),
        }
        pc += insn.width();
    }
}

fn run_big_48(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.op {
                40 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                41 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                42 => { let _ = st.frame().read_arg(insn.a as usize); }
                43 => { let _ = st.check_memory(); st.check_interrupt()?; }
                44 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                45 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                46 => { let _ = st.frame().read_arg(insn.a as usize); }
                47 => { let _ = st.check_memory(); st.check_interrupt()?; }
                48 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                49 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                50 => { let _ = st.frame().read_arg(insn.a as usize); }
                51 => { let _ = st.check_memory(); st.check_interrupt()?; }
                52 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                53 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                54 => { let _ = st.frame().read_arg(insn.a as usize); }
                55 => { let _ = st.check_memory(); st.check_interrupt()?; }
                56 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                57 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                58 => { let _ = st.frame().read_arg(insn.a as usize); }
                59 => { let _ = st.check_memory(); st.check_interrupt()?; }
                60 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                61 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                62 => { let _ = st.frame().read_arg(insn.a as usize); }
                63 => { let _ = st.check_memory(); st.check_interrupt()?; }
                64 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                65 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                66 => { let _ = st.frame().read_arg(insn.a as usize); }
                67 => { let _ = st.check_memory(); st.check_interrupt()?; }
                68 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                69 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                70 => { let _ = st.frame().read_arg(insn.a as usize); }
                71 => { let _ = st.check_memory(); st.check_interrupt()?; }
                72 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                73 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                74 => { let _ = st.frame().read_arg(insn.a as usize); }
                75 => { let _ = st.check_memory(); st.check_interrupt()?; }
                76 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                77 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                78 => { let _ = st.frame().read_arg(insn.a as usize); }
                79 => { let _ = st.check_memory(); st.check_interrupt()?; }
                80 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                81 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                82 => { let _ = st.frame().read_arg(insn.a as usize); }
                83 => { let _ = st.check_memory(); st.check_interrupt()?; }
                84 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                85 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                86 => { let _ = st.frame().read_arg(insn.a as usize); }
                87 => { let _ = st.check_memory(); st.check_interrupt()?; }
            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = { let frame = st.frame(); (frame.read_loc(loc), frame.read_arg(arg)) };
                if !left.is_number() || !right.is_number() { return Err(()); }
                if !(left.num() < right.num()) { pc = insn.b as usize; continue; }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 { frame.locals.get_mut(slot) } else { None };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + 1.0) };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 { return Err(()); }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => { *target = match left.checked_add(delta) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + delta as f64) }; }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            _ => return Err(()),
        }
        pc += insn.width();
    }
}

fn run_big_96(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.op {
                40 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                41 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                42 => { let _ = st.frame().read_arg(insn.a as usize); }
                43 => { let _ = st.check_memory(); st.check_interrupt()?; }
                44 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                45 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                46 => { let _ = st.frame().read_arg(insn.a as usize); }
                47 => { let _ = st.check_memory(); st.check_interrupt()?; }
                48 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                49 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                50 => { let _ = st.frame().read_arg(insn.a as usize); }
                51 => { let _ = st.check_memory(); st.check_interrupt()?; }
                52 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                53 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                54 => { let _ = st.frame().read_arg(insn.a as usize); }
                55 => { let _ = st.check_memory(); st.check_interrupt()?; }
                56 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                57 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                58 => { let _ = st.frame().read_arg(insn.a as usize); }
                59 => { let _ = st.check_memory(); st.check_interrupt()?; }
                60 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                61 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                62 => { let _ = st.frame().read_arg(insn.a as usize); }
                63 => { let _ = st.check_memory(); st.check_interrupt()?; }
                64 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                65 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                66 => { let _ = st.frame().read_arg(insn.a as usize); }
                67 => { let _ = st.check_memory(); st.check_interrupt()?; }
                68 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                69 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                70 => { let _ = st.frame().read_arg(insn.a as usize); }
                71 => { let _ = st.check_memory(); st.check_interrupt()?; }
                72 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                73 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                74 => { let _ = st.frame().read_arg(insn.a as usize); }
                75 => { let _ = st.check_memory(); st.check_interrupt()?; }
                76 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                77 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                78 => { let _ = st.frame().read_arg(insn.a as usize); }
                79 => { let _ = st.check_memory(); st.check_interrupt()?; }
                80 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                81 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                82 => { let _ = st.frame().read_arg(insn.a as usize); }
                83 => { let _ = st.check_memory(); st.check_interrupt()?; }
                84 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                85 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                86 => { let _ = st.frame().read_arg(insn.a as usize); }
                87 => { let _ = st.check_memory(); st.check_interrupt()?; }
                88 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                89 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                90 => { let _ = st.frame().read_arg(insn.a as usize); }
                91 => { let _ = st.check_memory(); st.check_interrupt()?; }
                92 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                93 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                94 => { let _ = st.frame().read_arg(insn.a as usize); }
                95 => { let _ = st.check_memory(); st.check_interrupt()?; }
                96 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                97 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                98 => { let _ = st.frame().read_arg(insn.a as usize); }
                99 => { let _ = st.check_memory(); st.check_interrupt()?; }
                100 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                101 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                102 => { let _ = st.frame().read_arg(insn.a as usize); }
                103 => { let _ = st.check_memory(); st.check_interrupt()?; }
                104 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                105 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                106 => { let _ = st.frame().read_arg(insn.a as usize); }
                107 => { let _ = st.check_memory(); st.check_interrupt()?; }
                108 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                109 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                110 => { let _ = st.frame().read_arg(insn.a as usize); }
                111 => { let _ = st.check_memory(); st.check_interrupt()?; }
                112 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                113 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                114 => { let _ = st.frame().read_arg(insn.a as usize); }
                115 => { let _ = st.check_memory(); st.check_interrupt()?; }
                116 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                117 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                118 => { let _ = st.frame().read_arg(insn.a as usize); }
                119 => { let _ = st.check_memory(); st.check_interrupt()?; }
                120 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                121 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                122 => { let _ = st.frame().read_arg(insn.a as usize); }
                123 => { let _ = st.check_memory(); st.check_interrupt()?; }
                124 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                125 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                126 => { let _ = st.frame().read_arg(insn.a as usize); }
                127 => { let _ = st.check_memory(); st.check_interrupt()?; }
                128 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                129 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                130 => { let _ = st.frame().read_arg(insn.a as usize); }
                131 => { let _ = st.check_memory(); st.check_interrupt()?; }
                132 => { let slot = insn.a as usize; let v = st.frame().read_loc(slot); st.frame_mut().stack.push(v); }
                133 => { let v = st.frame_mut().stack.pop().unwrap_or(Val::U); let slot = insn.a as usize; st.frames.last_mut().expect("a frame is live").locals[slot] = v; }
                134 => { let _ = st.frame().read_arg(insn.a as usize); }
                135 => { let _ = st.check_memory(); st.check_interrupt()?; }
            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = { let frame = st.frame(); (frame.read_loc(loc), frame.read_arg(arg)) };
                if !left.is_number() || !right.is_number() { return Err(()); }
                if !(left.num() < right.num()) { pc = insn.b as usize; continue; }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 { frame.locals.get_mut(slot) } else { None };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + 1.0) };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 { return Err(()); }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => { *target = match left.checked_add(delta) { Some(sum) => Val::I(sum), None => Val::F(left as f64 + delta as f64) }; }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            _ => return Err(()),
        }
        pc += insn.width();
    }
}

// ============================================================================
// runner 2: one dense op space, same fetch
// ============================================================================

fn run_one_match(st: &mut St) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = &code.insns;
    let mut pc = st.frame().pc;
    loop {
        let Some(insn) = insns.get(pc).copied() else {
            st.frame_mut().pc = pc;
            return Ok(());
        };
        match insn.op {
            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                let (left, right) = {
                    let frame = st.frame();
                    (frame.read_loc(loc), frame.read_arg(arg))
                };
                if !left.is_number() || !right.is_number() {
                    return Err(());
                }
                if !(left.num() < right.num()) {
                    pc = insn.b as usize;
                    continue;
                }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                let target = if cell < 0 {
                    frame.locals.get_mut(slot)
                } else {
                    None
                };
                let Some(target) = target else { return Err(()) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) {
                    Some(sum) => Val::I(sum),
                    None => Val::F(left as f64 + 1.0),
                };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let frame = st.frames.last_mut().expect("a frame is live");
                let cell = frame.code.loc_cell.get(slot).copied().unwrap_or(-1);
                if cell >= 0 {
                    return Err(());
                }
                let target = frame.locals.get_mut(slot).ok_or(())?;
                match *target {
                    Val::I(left) => {
                        *target = match left.checked_add(delta) {
                            Some(sum) => Val::I(sum),
                            None => Val::F(left as f64 + delta as f64),
                        }
                    }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            GET_LOC => {
                let slot = insn.a as usize;
                let value = st.frame().read_loc(slot);
                st.frame_mut().stack.push(value);
            }
            PUT_LOC => {
                let value = st.frame_mut().stack.pop().unwrap_or(Val::U);
                let slot = insn.a as usize;
                let frame = st.frames.last_mut().expect("a frame is live");
                frame.locals[slot] = value;
            }
            PUSH_I => st.frame_mut().stack.push(Val::I(insn.a as i32)),
            DROP => {
                st.frame_mut().stack.pop();
            }
            _ => return Err(()),
        }
        pc += insn.width();
    }
}

// ============================================================================
// runner 3: unchecked fetch, frame hoisted;  runner 4: width in the record too
// ============================================================================

fn run_unchecked(st: &mut St, width_in_record: bool) -> Result<(), ()> {
    let code = st.frame().code.clone();
    let insns = code.insns.as_ptr();
    let len = code.insns.len();
    let mut pc = st.frame().pc;
    // hoisted once per run: no `frames.last()`, no bounds check, for as long as the frame
    // does not change — which in this loop it does not
    let frame = st.frames.last_mut().expect("a frame is live");
    let locals = frame.locals.as_mut_ptr();
    let args = frame.args.as_ptr();
    let stack = frame.stack.as_mut_ptr();
    let mut sp = frame.stack.len();
    let cells = code.loc_cell.as_ptr();
    loop {
        if pc >= len {
            st.frame_mut().pc = pc;
            return Ok(());
        }
        // SAFETY: `pc < len`
        let insn = unsafe { *insns.add(pc) };
        match insn.op {
            LT_LOC_ARG_JUMP => {
                let loc = (insn.a >> 16) as usize;
                let arg = (insn.a & 0xFFFF) as usize;
                // SAFETY: both slots are inside the frame's own arrays
                let (left, right) =
                    unsafe { ((*locals.add(loc)).clone(), (*args.add(arg)).clone()) };
                if !left.is_number() || !right.is_number() {
                    return Err(());
                }
                if !(left.num() < right.num()) {
                    pc = insn.b as usize;
                    continue;
                }
            }
            POST_INC_LOC => {
                let slot = insn.a as usize;
                // SAFETY: as above
                if unsafe { *cells.add(slot) } >= 0 {
                    return Err(());
                }
                let target = unsafe { &mut *locals.add(slot) };
                let Val::I(left) = *target else { return Err(()) };
                *target = match left.checked_add(1) {
                    Some(sum) => Val::I(sum),
                    None => Val::F(left as f64 + 1.0),
                };
            }
            ADD_IMM_LOC => {
                let slot = insn.a as usize;
                let delta = insn.b as i32;
                let target = unsafe { &mut *locals.add(slot) };
                match *target {
                    Val::I(left) => {
                        *target = match left.checked_add(delta) {
                            Some(sum) => Val::I(sum),
                            None => Val::F(left as f64 + delta as f64),
                        }
                    }
                    _ => return Err(()),
                }
            }
            GOTO => {
                let target = insn.a as usize;
                if target <= pc {
                    st.frame_mut().pc = target;
                    st.check_memory()?;
                    st.check_interrupt()?;
                    pc = target;
                    continue;
                }
                pc = target;
                continue;
            }
            NOP => {}
            GET_LOC => {
                let slot = insn.a as usize;
                // SAFETY: as above
                let value = unsafe { (*locals.add(slot)).clone() };
                unsafe { *stack.add(sp) = value };
                sp += 1;
            }
            PUT_LOC => {
                sp -= 1;
                let value = unsafe { (*stack.add(sp)).clone() };
                let slot = insn.a as usize;
                unsafe { *locals.add(slot) = value };
            }
            PUSH_I => {
                unsafe { *stack.add(sp) = Val::I(insn.a as i32) };
                sp += 1;
            }
            DROP => sp -= 1,
            _ => return Err(()),
        }
        pc += if width_in_record {
            insn.w as usize
        } else {
            insn.width()
        };
    }
}

// ============================================================================
// programs
// ============================================================================

/// `for (var i = 0; i < n; i++) total += 1` — 4 fused records per iteration, laid out the
/// way `predecode` lays them out: the instructions a fused record stands for are still in
/// the array (a jump target is an index into it) and `width()` is what skips them.
fn empty_loop() -> Code {
    let rec = |op: u8, fused: Fused, w: u8, a: u32, b: u32| Ins {
        op,
        fused,
        w,
        a,
        b,
        imm: 0,
        offset: 0,
    };
    let hole = || Ins {
        op: NOP,
        fused: Fused::None,
        w: 1,
        a: 0,
        b: 0,
        imm: 0,
        offset: 0,
    };
    Code {
        insns: vec![
            // 0: if !(i < arg0) goto 13
            rec(NOP, Fused::LtLocArgJump, 4, 1 << 16 | 0, 13),
            hole(),
            hole(),
            hole(),
            // 4: total += 1
            rec(NOP, Fused::AddImmLoc, 4, 0, 1),
            hole(),
            hole(),
            hole(),
            // 8: i++
            rec(NOP, Fused::PostIncLoc, 4, 1, 0),
            hole(),
            hole(),
            hole(),
            // 12: goto 0 — the back-edge
            rec(GOTO, Fused::None, 1, 0, 0),
        ],
        loc_cell: vec![-1, -1],
    }
}

/// the same loop written in the dense op space: one opcode per record, same layout
fn empty_loop_dense() -> Code {
    let rec = |op: u8, fused: Fused, w: u8, a: u32, b: u32| Ins {
        op,
        fused,
        w,
        a,
        b,
        imm: 0,
        offset: 0,
    };
    let hole = || Ins {
        op: NOP,
        fused: Fused::None,
        w: 1,
        a: 0,
        b: 0,
        imm: 0,
        offset: 0,
    };
    Code {
        insns: vec![
            rec(LT_LOC_ARG_JUMP, Fused::LtLocArgJump, 4, 1 << 16 | 0, 13),
            hole(),
            hole(),
            hole(),
            rec(ADD_IMM_LOC, Fused::AddImmLoc, 4, 0, 1),
            hole(),
            hole(),
            hole(),
            rec(POST_INC_LOC, Fused::PostIncLoc, 4, 1, 0),
            hole(),
            hole(),
            hole(),
            rec(GOTO, Fused::None, 1, 0, 0),
        ],
        loc_cell: vec![-1, -1],
    }
}

/// a field of do-nothing records, run in one straight pass: what one dispatch costs,
/// with none of the loop's own work in the way.
fn nop_field(count: usize) -> Code {
    let ops = [NOP, GET_LOC, PUT_LOC, PUSH_I, DROP, NOP];
    let mut insns = Vec::with_capacity(count);
    // a pseudo-random mix, so the indirect branch at the head of the dispatcher is not
    // predicted: a repeating 4-record pattern is learnable and would collapse every
    // variant to the same number
    let mut seed: u32 = 0x1234_5678;
    for _ in 0..count {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let pick = ((seed >> 16) % 6) as usize;
        insns.push(Ins {
            op: ops[pick],
            fused: Fused::None,
            w: 1,
            a: 0,
            b: 0,
            imm: 0,
            offset: 0,
        });
    }
    Code {
        insns,
        loc_cell: vec![-1, -1],
    }
}

fn state(code: Code, arg: i32) -> St {
    let mut locals = vec![Val::I(0); 2];
    locals[0] = Val::I(0);
    locals[1] = Val::I(0);
    St {
        frames: vec![Frame {
            locals,
            args: vec![Val::I(arg)],
            stack: vec![Val::U; 16],
            code: std::rc::Rc::new(code),
            pc: 0,
            at: 0,
        }],
        memory_limit: Cell::new(None),
        used: Cell::new(0),
        interrupt: None,
        interrupt_counter: 0,
    }
}

fn bench(
    label: &str,
    records: f64,
    rounds: usize,
    build: impl Fn() -> (Code, i32),
    mut run: impl FnMut(&mut St) -> Result<(), ()>,
) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..rounds {
        let (code, arg) = build();
        let mut st = state(code, arg);
        let t0 = Instant::now();
        let ok = run(&mut st);
        let ns = t0.elapsed().as_secs_f64() * 1e9;
        assert!(ok.is_ok(), "{} failed", label);
        let per = ns / records;
        if per < best {
            best = per;
        }
        black_box(&st);
    }
    println!("{label:30} {best:6.2} ns/record");
    best
}

fn main() {
    let iterations: i32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5_000_000);

    println!("== empty loop: 4 records per iteration, {iterations} iterations");
    let records = 4.0 * f64::from(iterations);
    let a = bench(
        "engine (2-level + width())",
        records,
        15,
        || (empty_loop(), iterations),
        |st| run_engine(st),
    );
    let b = bench(
        "one dense op space",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_one_match(st),
    );
    let c = bench(
        "unchecked + hoisted frame",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_unchecked(st, false),
    );
    let _ = bench(
        "  + width in the record",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_unchecked(st, true),
    );
    println!();
    println!("engine vs one-match : {:.2}x", a / b);
    println!("engine vs unchecked : {:.2}x", a / c);

    println!();
    println!("== the same loop, match size varied (extra arms in the op match)");
    let e0 = bench(
        "match with 1 arm (as modelled)",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_big_0(st),
    );
    let e16 = bench(
        "match with 17 arms",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_big_16(st),
    );
    let e48 = bench(
        "match with 49 arms",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_big_48(st),
    );
    let e96 = bench(
        "match with 97 arms",
        records,
        15,
        || (empty_loop_dense(), iterations),
        |st| run_big_96(st),
    );
    println!();
    println!("1 arm vs 97 arms: {:.2}x", e96 / e0);
    println!("17 arms: {:.2}x   49 arms: {:.2}x", e16 / e0, e48 / e0);

    let field = 200_000usize;
    let nops = field as f64;
    println!("== dispatch floor: {field} do-nothing records, one straight pass");
    let e = bench(
        "engine (2-level + width())",
        nops,
        200,
        || (nop_field(field), 0),
        |st| run_engine(st),
    );
    let f = bench(
        "one dense op space",
        nops,
        200,
        || (nop_field(field), 0),
        |st| run_one_match(st),
    );
    let g = bench(
        "unchecked + hoisted frame",
        nops,
        200,
        || (nop_field(field), 0),
        |st| run_unchecked(st, false),
    );
    println!();
    println!("engine vs one-match : {:.2}x", e / f);
    println!("engine vs unchecked : {:.2}x", e / g);
}
