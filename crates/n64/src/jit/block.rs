//! One block of the processor's code as a WebAssembly function,
//! `(cpu, bus) -> 0`.
//!
//! Registers are in locals from their first use to the block's end, those
//! written kept to be stored when the block is left. What reads or writes
//! memory looks its address up in the bus's map, as the interpreter does;
//! whatever is unusual (a device, a page without an entry, an address that
//! is not aligned) is left to the interpreter's own code (`helpers::exec`).

use super::cpu::{SLOTS, Slot};
use super::emit::{Code, Function, I32, I64, op, op2};
use super::float::Floats;
use crate::cpu::{CYCLES, Cpu, DDIV, DIV, DMULT, MULT};
use std::mem::offset_of;

/// Instructions of a block, at most.
pub const MAX_LEN: usize = 96;
/// Registers stored before something that may leave the block, when more are
/// waiting: what leaves stores them again each time.
const WAITING: usize = 3;

/// Where compiled code finds things.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Places {
    /// The map's two tables, and memory.
    pub read: u32,
    pub write: u32,
    pub ram: u32,
    /// The slots; None: it goes back after each block.
    pub slots: Option<u32>,
    pub exec: u32,
}

pub struct Made {
    pub len: usize,
    pub locals: Vec<(u32, u8)>,
    pub code: Code,
}

const CPU: u32 = 0;
const BUS: u32 = 1;
pub const HI: usize = 32;
pub const LO: usize = 33;

fn rs(i: u32) -> usize {
    (i >> 21 & 31) as usize
}
fn rt(i: u32) -> usize {
    (i >> 16 & 31) as usize
}
fn rd(i: u32) -> usize {
    (i >> 11 & 31) as usize
}
fn sa(i: u32) -> i32 {
    (i >> 6 & 31) as i32
}
fn simm(i: u32) -> i32 {
    i32::from(i as i16)
}

/// What is known of a register while the block is written.
#[derive(Clone, Copy, Default)]
struct Reg {
    /// Its local has it.
    valid: bool,
    /// Memory does not.
    dirty: bool,
    /// Its upper half only repeats the sign of the lower.
    sext: bool,
    value: Option<i64>,
}

/// What changes as the block is written, and differs between its ends.
#[derive(Clone, Copy)]
pub struct State {
    regs: [Reg; 34],
    pub floats: Floats,
    /// Cycles since `start`.
    pub cycles: u32,
}

/// Where an instruction stands.
#[derive(Clone, Copy)]
pub struct Place {
    pub pc: u32,
    pub delay: bool,
}

pub struct Emit<'a> {
    pub f: Function,
    places: &'a Places,
    pub state: State,
    locals: [Option<u32>; 34],
    /// `Cpu::now` at the block's start.
    start: u32,
    at: u32,
    entry: u32,
    pub word: u32,
    pub long: u32,
    target: Option<u32>,
    /// The processor's mode, as `cpu::mode_of`.
    pub usual: bool,
    pub wide: bool,
    key: u32,
}

/// Where a block goes on.
#[derive(Clone, Copy)]
enum To {
    At(u32),
    Target,
}

/// A branch: what makes it, where to, whether its delay slot is skipped when
/// it is not taken.
enum Branch {
    Never,
    Jump { to: u32, link: bool },
    Register,
    If { to: u32, likely: bool },
}

fn branch(pc: u32, i: u32) -> Branch {
    let to = pc.wrapping_add(4).wrapping_add((simm(i) << 2) as u32);
    match (i >> 26, rt(i), i & 0x3F) {
        (0, _, 8 | 9) => Branch::Register,
        (1, 0 | 1 | 0x10 | 0x11, _) | (4..=7, ..) => Branch::If { to, likely: false },
        (1, 2 | 3 | 0x12 | 0x13, _) | (0x14..=0x17, ..) => Branch::If { to, likely: true },
        (2 | 3, ..) => Branch::Jump {
            to: pc.wrapping_add(4) & 0xF000_0000 | (i & 0x3FF_FFFF) << 2,
            link: i >> 26 == 3,
        },
        (0x11, t, _) if rs(i) == 8 => Branch::If { to, likely: t & 2 != 0 },
        _ => Branch::Never,
    }
}

/// The block ends before these: the processor goes elsewhere by them, or
/// what they are is not for a block to know.
fn is_last(i: u32) -> bool {
    // ERET; SYSCALL and BREAK.
    i == 0x4200_0018 || i >> 26 == 0 && matches!(i & 0x3F, 0x0C | 0x0D)
}

/// The block at `key` (`cpu::Slot::key`), whose instructions are in `words`.
pub fn compile(key: u32, words: &[u32], places: &Places) -> Option<Made> {
    let pc = key & !3;
    let usual = key & 1 != 0;
    let (mut len, mut end) = (0, None);
    while let Some(&i) = words.get(len) {
        let here = pc.wrapping_add(4 * len as u32);
        if is_last(i) {
            break;
        }
        match branch(here, i) {
            Branch::Never => len += 1,
            b => {
                let delay = words.get(len + 1).copied();
                let plain = delay.is_some_and(|d| !is_last(d) && matches!(branch(here + 4, d), Branch::Never));
                // (Waiting for an interrupt, which the interpreter hurries.)
                let waits =
                    matches!(b, Branch::Jump { to, .. } | Branch::If { to, .. } if to == here) && delay == Some(0);
                // (A condition of coprocessor 1's, which may be off.)
                let off = i >> 26 == 0x11 && !usual;
                if plain && !waits && !off {
                    end = Some((b, i, delay?));
                }
                break;
            }
        }
        if len >= MAX_LEN {
            break;
        }
    }
    if len == 0 && end.is_none() {
        return None;
    }
    let mut e = Emit::new(key, places);
    for (k, &i) in words[..len].iter().enumerate() {
        let place = Place {
            pc: pc.wrapping_add(4 * k as u32),
            delay: false,
        };
        e.instruction(i, place);
    }
    let here = pc.wrapping_add(4 * len as u32);
    match end {
        None => e.leave(To::At(here), false),
        Some((b, i, delay)) => {
            e.branch(b, i, delay, here);
            len += 2;
        }
    }
    e.f.code.op(op::END);
    Some(Made {
        len,
        locals: e.f.locals,
        code: e.f.code,
    })
}

impl<'a> Emit<'a> {
    fn new(key: u32, places: &'a Places) -> Self {
        let mut f = Function::new(2);
        let [at, entry, word] = [I32; 3].map(|t| f.local(t));
        let [start, long] = [I64; 2].map(|t| f.local(t));
        f.code
            .local_get(CPU)
            .mem(op::I64_LOAD, 3, offset_of!(Cpu, now) as u32)
            .local_set(start);
        let mut regs = [Reg::default(); 34];
        regs[0] = Reg {
            valid: true,
            dirty: false,
            sext: true,
            value: Some(0),
        };
        Self {
            f,
            places,
            state: State {
                regs,
                floats: Floats::default(),
                cycles: 0,
            },
            locals: [None; 34],
            start,
            at,
            entry,
            word,
            long,
            target: None,
            usual: key & 1 != 0,
            wide: key & 2 != 0,
            key,
        }
    }

    pub fn c(&mut self) -> &mut Code {
        &mut self.f.code
    }

    // Registers.

    fn offset(r: usize) -> u32 {
        match r {
            HI => offset_of!(Cpu, hi) as u32,
            LO => offset_of!(Cpu, lo) as u32,
            r => (offset_of!(Cpu, gpr) + 8 * r) as u32,
        }
    }

    fn local(&mut self, r: usize) -> u32 {
        *self.locals[r].get_or_insert_with(|| self.f.local(I64))
    }

    /// In its local from here on.
    fn load(&mut self, r: usize) {
        // (A value known is given as such.)
        if !self.state.regs[r].valid && self.state.regs[r].value.is_none() {
            let l = self.local(r);
            self.c()
                .local_get(CPU)
                .mem(op::I64_LOAD, 3, Self::offset(r))
                .local_set(l);
            self.state.regs[r].valid = true;
        }
    }

    pub fn get(&mut self, r: usize) {
        if let Some(v) = self.state.regs[r].value {
            self.c().i64_const(v);
            return;
        }
        self.load(r);
        let l = self.local(r);
        self.c().local_get(l);
    }

    /// Its lower half.
    pub fn get32(&mut self, r: usize) {
        if let Some(v) = self.state.regs[r].value {
            self.c().i32_const(v as i32);
            return;
        }
        self.get(r);
        self.c().op(op::I32_WRAP_I64);
    }

    /// What is on the stack.
    pub fn set(&mut self, r: usize, sext: bool) {
        if r == 0 {
            self.c().op(op::DROP);
            return;
        }
        let l = self.local(r);
        self.c().local_set(l);
        self.state.regs[r] = Reg {
            valid: true,
            dirty: true,
            sext,
            value: None,
        };
    }

    /// A word on the stack.
    pub fn set32(&mut self, r: usize) {
        self.c().op(op::I64_EXTEND_I32_S);
        self.set(r, true);
    }

    fn set_value(&mut self, r: usize, v: i64) {
        if r != 0 {
            self.state.regs[r] = Reg {
                valid: false,
                dirty: true,
                sext: v as i32 as i64 == v,
                value: Some(v),
            };
        }
    }

    fn value(&self, r: usize) -> Option<i64> {
        self.state.regs[r].value
    }

    fn sext(&self, r: usize) -> bool {
        self.state.regs[r].sext
    }

    /// Everything waiting is stored; the block goes on as if it was not.
    pub fn store_all(&mut self) {
        for r in 1..34 {
            let reg = self.state.regs[r];
            if reg.dirty {
                self.c().local_get(CPU);
                self.get(r);
                self.c().mem(op::I64_STORE, 3, Self::offset(r));
            }
        }
        self.store_floats();
    }

    /// And it was.
    pub fn flush(&mut self) {
        self.store_all();
        self.state.regs.iter_mut().for_each(|r| r.dirty = false);
        self.state.floats.stored();
    }

    pub fn few_waiting(&mut self) {
        let waiting = self.state.regs.iter().filter(|r| r.dirty).count();
        if waiting > WAITING {
            self.flush();
        }
    }

    // Leaving.

    /// Runs `i` through the interpreter's code, registers stored before; the
    /// block is left if it must be, or `always`. `extra`: the cycles its
    /// compiled way adds.
    pub fn exec(&mut self, i: u32, place: Place, extra: u32, always: bool) {
        self.store_all();
        self.store_time();
        if place.delay {
            let target = self.target.unwrap_or(0);
            self.c()
                .local_get(CPU)
                .local_get(target)
                .mem(op::I64_STORE, 3, offset_of!(Cpu, next) as u32);
        }
        let exec = self.places.exec as i32;
        self.c()
            .local_get(CPU)
            .local_get(BUS)
            .i32_const(i as i32)
            .i32_const(place.pc as i32)
            .i32_const(place.delay.into())
            .i32_const(exec)
            .call_indirect(1);
        if always {
            self.c().op(op::DROP).i32_const(0).op(op::RETURN);
            return;
        }
        self.c().hint(false).if_().i32_const(0).op(op::RETURN).op(op::END);
        // What it took may not be what is counted.
        let (start, after) = (self.start, self.state.cycles + extra);
        self.c()
            .local_get(CPU)
            .mem(op::I64_LOAD, 3, offset_of!(Cpu, now) as u32)
            .i64_const(after.into())
            .op(op::I64_SUB)
            .local_set(start);
    }

    fn store_time(&mut self) {
        let (start, cycles) = (self.start, self.state.cycles);
        self.c()
            .local_get(CPU)
            .local_get(start)
            .i64_const(cycles.into())
            .op(op::I64_ADD)
            .mem(op::I64_STORE, 3, offset_of!(Cpu, now) as u32);
    }

    /// Leaves the block for `to`, in the next one if it can be.
    fn leave(&mut self, to: To, landed: bool) {
        self.store_all();
        self.store_time();
        if let Some(slots) = self.places.slots {
            self.c().block();
            if landed {
                self.c()
                    .local_get(CPU)
                    .mem(op::I64_LOAD, 3, offset_of!(Cpu, now) as u32)
                    .local_get(CPU)
                    .mem(op::I64_LOAD, 3, offset_of!(Cpu, deadline) as u32)
                    .op(op2::I64_GE_U)
                    .hint(false)
                    .br_if(0);
            }
            let mode = self.key & 3;
            let (key, func, entry) = (
                offset_of!(Slot, key) as u32,
                offset_of!(Slot, func) as u32,
                offset_of!(Slot, entry) as u32,
            );
            let table = self.places.read;
            match to {
                To::At(pc) => {
                    let slot = slots + (pc >> 2 & (SLOTS as u32 - 1)) * size_of::<Slot>() as u32;
                    self.c()
                        .i32_const(slot as i32)
                        .mem(op::I32_LOAD, 2, key)
                        .i32_const((pc | mode) as i32)
                        .op(op::I32_NE)
                        .hint(false)
                        .br_if(0);
                    if pc >> 30 != 2 {
                        self.c()
                            .i32_const(slot as i32)
                            .mem(op::I32_LOAD, 2, entry)
                            .i32_const((table + (pc >> 12 << 2)) as i32)
                            .mem(op::I32_LOAD, 2, 0)
                            .op(op::I32_NE)
                            .hint(false)
                            .br_if(0);
                    }
                    self.c()
                        .local_get(CPU)
                        .local_get(BUS)
                        .i32_const(slot as i32)
                        .mem(op::I32_LOAD, 2, func)
                        .return_call_indirect(0);
                }
                To::Target => {
                    let (target, at, word) = (self.target.unwrap_or(0), self.at, self.word);
                    self.c()
                        .local_get(target)
                        .op(op::I64_EXTEND32_S)
                        .local_get(target)
                        .op(op::I64_NE)
                        .hint(false)
                        .br_if(0)
                        .local_get(target)
                        .op(op::I32_WRAP_I64)
                        .local_tee(at)
                        .i32_const(3)
                        .op(op::I32_AND)
                        .hint(false)
                        .br_if(0)
                        .local_get(at)
                        .i32_const(2)
                        .op(op::I32_SHL)
                        .i32_const(((SLOTS - 1) * size_of::<Slot>()) as i32)
                        .op(op::I32_AND)
                        .local_tee(word)
                        .mem(op::I32_LOAD, 2, slots + key)
                        .local_get(at)
                        .i32_const(mode as i32)
                        .op(op::I32_OR)
                        .op(op::I32_NE)
                        .hint(false)
                        .br_if(0)
                        .local_get(word)
                        .mem(op::I32_LOAD, 2, slots + entry)
                        .local_get(at)
                        .i32_const(12)
                        .op(op::I32_SHR_U)
                        .i32_const(2)
                        .op(op::I32_SHL)
                        .mem(op::I32_LOAD, 2, table)
                        .op(op::I32_NE)
                        .hint(false)
                        .br_if(0)
                        .local_get(CPU)
                        .local_get(BUS)
                        .local_get(word)
                        .mem(op::I32_LOAD, 2, slots + func)
                        .return_call_indirect(0);
                }
            }
            self.c().op(op::END);
        }
        // Back to `Jit::run`.
        for (offset, ahead) in [(offset_of!(Cpu, pc), 0), (offset_of!(Cpu, next), 4)] {
            self.c().local_get(CPU);
            match to {
                To::At(pc) => {
                    self.c().i64_const(i64::from(pc.wrapping_add(ahead) as i32));
                }
                To::Target => {
                    let target = self.target.unwrap_or(0);
                    self.c().local_get(target).i64_const(ahead.into()).op(op::I64_ADD);
                }
            }
            self.c().mem(op::I64_STORE, 3, offset as u32);
        }
        for (offset, v) in [(offset_of!(Cpu, delay), 0), (offset_of!(Cpu, landed), landed.into())] {
            self.c()
                .local_get(CPU)
                .i32_const(v)
                .mem(op::I32_STORE8, 0, offset as u32);
        }
        self.c().i32_const(0).op(op::RETURN);
    }

    fn step(&mut self) {
        self.state.cycles += CYCLES;
    }

    fn branch(&mut self, b: Branch, i: u32, delay: u32, pc: u32) {
        self.step();
        let slot = Place {
            pc: pc + 4,
            delay: true,
        };
        let after = pc.wrapping_add(8);
        let target = *self.target.get_or_insert_with(|| self.f.local(I64));
        let go = |e: &mut Self, to: u32| {
            e.c().i64_const(i64::from(to as i32)).local_set(target);
        };
        match b {
            Branch::Never => {}
            Branch::Jump { to, link } => {
                if link {
                    self.set_value(31, i64::from(after as i32));
                }
                go(self, to);
                self.instruction(delay, slot);
                self.leave(To::At(to), true);
            }
            Branch::Register => {
                self.get(rs(i));
                self.c().local_set(target);
                if i & 0x3F == 9 {
                    self.set_value(rd(i), i64::from(after as i32));
                }
                self.instruction(delay, slot);
                self.leave(To::Target, true);
            }
            Branch::If { to, likely } => {
                let known = self.condition(i);
                if i >> 26 == 1 && rt(i) & 0x10 != 0 {
                    self.set_value(31, i64::from(after as i32));
                }
                if let Some(taken) = known {
                    if taken || !likely {
                        let to = if taken { to } else { after };
                        go(self, to);
                        self.instruction(delay, slot);
                        self.leave(To::At(to), true);
                    } else {
                        self.leave(To::At(after), true);
                    }
                    return;
                }
                if likely {
                    // (Loaded where both ways have it, not in one.)
                    let before = self.state;
                    self.c().if_();
                    go(self, to);
                    self.instruction(delay, slot);
                    self.leave(To::At(to), true);
                    self.c().op(op::END);
                    self.state = before;
                    self.leave(To::At(after), true);
                    return;
                }
                let taken = self.f.local(I32);
                self.c()
                    .local_set(taken)
                    .i64_const(i64::from(to as i32))
                    .i64_const(i64::from(after as i32))
                    .local_get(taken)
                    .op(op::SELECT)
                    .local_set(target);
                self.instruction(delay, slot);
                self.c().local_get(taken).if_();
                self.leave(To::At(to), true);
                self.c().op(op::END);
                self.leave(To::At(after), true);
            }
        }
    }

    /// Whether a branch is taken, on the stack, or known.
    fn condition(&mut self, i: u32) -> Option<bool> {
        let (s, t) = (rs(i), rt(i));
        let negated = match i >> 26 {
            0x11 => {
                let on = t & 1 != 0;
                self.get_condition();
                if !on {
                    self.c().op(op::I32_EQZ);
                }
                return None;
            }
            1 => {
                if let Some(v) = self.value(s) {
                    return Some((v < 0) == (t & 1 == 0));
                }
                self.get(s);
                self.c().i64_const(0);
                self.c().op(if t & 1 == 0 { op::I64_LT_S } else { op::I64_GE_S });
                return None;
            }
            6 | 7 | 0x16 | 0x17 => {
                let positive = i >> 26 & 1 != 0;
                if let Some(v) = self.value(s) {
                    return Some((v > 0) == positive);
                }
                self.get(s);
                self.c().i64_const(0);
                self.c().op(if positive { op::I64_GT_S } else { op::I64_LE_S });
                return None;
            }
            o => o & 1 != 0,
        };
        if s == t {
            return Some(!negated);
        }
        if let (Some(a), Some(b)) = (self.value(s), self.value(t)) {
            return Some((a == b) != negated);
        }
        self.get(s);
        self.get(t);
        self.c().op(if negated { op::I64_NE } else { op::I64_EQ });
        None
    }

    // Instructions.

    pub fn instruction(&mut self, i: u32, place: Place) {
        self.step();
        if !self.compiled(i, place) {
            // The interpreter's: whatever it writes is read again.
            self.flush();
            self.exec(i, place, 0, false);
            for r in written(i).into_iter().flatten() {
                self.forget(r);
            }
        }
    }

    fn forget(&mut self, r: usize) {
        if r != 0 {
            self.state.regs[r] = Reg::default();
        }
    }

    fn compiled(&mut self, i: u32, place: Place) -> bool {
        let (s, t) = (rs(i), rt(i));
        match i >> 26 {
            0 => return self.special(i, place),
            0x08 => self.checked_add(
                i,
                place,
                |e| {
                    let v = simm(i);
                    e.c().i64_const(v.into());
                },
                t,
            ),
            0x09 => match self.value(s) {
                Some(v) => self.set_value(t, (v as i32).wrapping_add(simm(i)).into()),
                None => {
                    self.get32(s);
                    self.c().i32_const(simm(i)).op(op::I32_ADD);
                    self.set32(t);
                }
            },
            0x0A | 0x0B => {
                self.get(s);
                self.c().i64_const(simm(i).into());
                self.c().op(if i >> 26 == 0x0A { op::I64_LT_S } else { op::I64_LT_U });
                self.c().op(op::I64_EXTEND_I32_U);
                self.set(t, true);
            }
            0x0C => {
                self.get(s);
                self.c().i64_const((i & 0xFFFF).into()).op(op::I64_AND);
                self.set(t, true);
            }
            0x0D => match self.value(s) {
                Some(v) => self.set_value(t, v | i64::from(i & 0xFFFF)),
                None => {
                    let sext = self.sext(s);
                    self.get(s);
                    self.c().i64_const((i & 0xFFFF).into()).op(op::I64_OR);
                    self.set(t, sext);
                }
            },
            0x0E => {
                let sext = self.sext(s);
                self.get(s);
                self.c().i64_const((i & 0xFFFF).into()).op(op::I64_XOR);
                self.set(t, sext);
            }
            0x0F => self.set_value(t, i64::from((i << 16) as i32)),
            0x19 => {
                self.get(s);
                self.c().i64_const(simm(i).into()).op(op::I64_ADD);
                self.set(t, false);
            }
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 | 0x37 => self.read(i, place),
            0x28 | 0x29 | 0x2B | 0x3F => self.write(i, place),
            0x22 | 0x26 | 0x2A | 0x2E => self.part(i, place),
            0x2F => {
                // By index: nothing to do.
                if !matches!(t >> 2, 0..=2) {
                    self.address(i, place);
                    self.look_up(self.places.read, 0);
                    self.c().hint(false).if_();
                    self.exec(i, place, 0, false);
                    self.c().op(op::END);
                }
            }
            0x11 | 0x31 | 0x35 | 0x39 | 0x3D if self.usual => return self.float(i, place),
            _ => return false,
        }
        true
    }

    fn shift(&mut self, i: u32, by: u8) {
        self.get32(rt(i));
        self.c().i32_const(sa(i)).op(by);
        self.set32(rd(i));
    }

    /// (A shift right takes bits from the upper half.)
    fn right(&mut self, t: usize, d: usize, by: impl FnOnce(&mut Self)) {
        if self.sext(t) {
            self.get32(t);
            by(self);
            self.c().op(op::I32_SHR_S);
        } else {
            self.get(t);
            by(self);
            self.c().op(op::I64_EXTEND_I32_U).op(op::I64_SHR_S).op(op::I32_WRAP_I64);
        }
        self.set32(d);
    }

    fn both32(&mut self, i: u32, what: u8) {
        self.get32(rs(i));
        self.get32(rt(i));
        self.c().op(what);
        self.set32(rd(i));
    }

    fn both(&mut self, i: u32, what: u8, sext: bool) {
        self.get(rs(i));
        self.get(rt(i));
        self.c().op(what);
        self.set(rd(i), sext);
    }

    /// ADD and the like: an overflow is the interpreter's to raise.
    fn checked_add(&mut self, i: u32, place: Place, second: impl FnOnce(&mut Self), to: usize) {
        self.few_waiting();
        let long = self.long;
        let sub = i >> 26 == 0 && i & 0x3F == 0x22;
        self.get32(rs(i));
        self.c().op(op::I64_EXTEND_I32_S);
        second(self);
        self.c()
            .op(if sub { op::I64_SUB } else { op::I64_ADD })
            .local_tee(long)
            .op(op::I64_EXTEND32_S)
            .local_get(long)
            .op(op::I64_NE)
            .hint(false)
            .if_();
        self.exec(i, place, 0, true);
        self.c().op(op::END).local_get(long);
        self.set(to, true);
    }

    fn special(&mut self, i: u32, place: Place) -> bool {
        let (s, t, d) = (rs(i), rt(i), rd(i));
        // What only names r0 does nothing.
        match i & 0x3F {
            0x00 if d == 0 => {}
            0x00 => self.shift(i, op::I32_SHL),
            0x02 => self.shift(i, op::I32_SHR_U),
            0x03 => self.right(t, d, |e| {
                e.c().i32_const(sa(i));
            }),
            0x04 | 0x06 => {
                self.get32(t);
                self.get32(s);
                self.c().op(if i & 2 == 0 { op::I32_SHL } else { op::I32_SHR_U });
                self.set32(d);
            }
            0x07 => self.right(t, d, |e| {
                e.get32(s);
                e.c().i32_const(31).op(op::I32_AND);
            }),
            0x0F => {}
            0x10 | 0x12 => {
                let from = if i & 2 == 0 { HI } else { LO };
                let sext = self.sext(from);
                self.get(from);
                self.set(d, sext);
            }
            0x11 | 0x13 => {
                let sext = self.sext(s);
                self.get(s);
                self.set(if i & 2 == 0 { HI } else { LO }, sext);
            }
            0x14 | 0x16 | 0x17 => {
                self.get(t);
                self.get(s);
                self.c()
                    .op([op::I64_SHL, 0, op::I64_SHR_U, op::I64_SHR_S][i as usize & 3]);
                self.set(d, false);
            }
            0x18 | 0x19 => {
                let extend = if i & 1 == 0 {
                    op::I64_EXTEND_I32_S
                } else {
                    op::I64_EXTEND_I32_U
                };
                let long = self.long;
                self.get32(s);
                self.c().op(extend);
                self.get32(t);
                self.c()
                    .op(extend)
                    .op(op::I64_MUL)
                    .local_tee(long)
                    .op(op::I64_EXTEND32_S);
                self.set(LO, true);
                self.c().local_get(long).i64_const(32).op(op::I64_SHR_S);
                self.set(HI, true);
                self.state.cycles += MULT as u32;
            }
            0x1A | 0x1B => {
                // Of 64 bits, where no quotient is too large.
                let signed = i & 1 == 0;
                let extend = if signed {
                    op::I64_EXTEND_I32_S
                } else {
                    op::I64_EXTEND_I32_U
                };
                self.few_waiting();
                let (long, other) = (self.long, self.f.local(I64));
                self.get32(s);
                self.c().op(extend).local_set(long);
                self.get32(t);
                self.c().op(extend).local_tee(other).op(op::I64_EQZ).hint(false).if_();
                self.exec(i, place, DIV as u32, true);
                self.c().op(op::END).local_get(long).local_get(other);
                self.c()
                    .op(if signed { op2::I64_DIV_S } else { op2::I64_DIV_U })
                    .op(op::I64_EXTEND32_S);
                self.set(LO, true);
                self.c().local_get(long).local_get(other);
                self.c()
                    .op(if signed { op2::I64_REM_S } else { op2::I64_REM_U })
                    .op(op::I64_EXTEND32_S);
                self.set(HI, true);
                self.state.cycles += DIV as u32;
            }
            // (Leaving the time they take to be found out.)
            0x1C..=0x1F => {
                const _: () = assert!(DMULT > 0 && DDIV > 0);
                return false;
            }
            0x20 | 0x22 => self.checked_add(
                i,
                place,
                |e| {
                    e.get32(t);
                    e.c().op(op::I64_EXTEND_I32_S);
                },
                d,
            ),
            // (Moves, by the compilers of the time.)
            0x21 if t == 0 && self.sext(s) => self.copy(s, d),
            0x25 | 0x2D if t == 0 => self.copy(s, d),
            0x25 | 0x2D if s == 0 => self.copy(t, d),
            0x21 => self.both32(i, op::I32_ADD),
            0x23 => self.both32(i, op::I32_SUB),
            0x24..=0x26 => {
                let sext = self.sext(s) && self.sext(t);
                self.both(i, [op::I64_AND, op::I64_OR, op::I64_XOR][i as usize & 3], sext);
            }
            0x27 => {
                let sext = self.sext(s) && self.sext(t);
                self.get(s);
                self.get(t);
                self.c().op(op::I64_OR).i64_const(-1).op(op::I64_XOR);
                self.set(d, sext);
            }
            0x2A | 0x2B => {
                self.get(s);
                self.get(t);
                self.c().op(if i & 1 == 0 { op::I64_LT_S } else { op::I64_LT_U });
                self.c().op(op::I64_EXTEND_I32_U);
                self.set(d, true);
            }
            0x2D => self.both(i, op::I64_ADD, false),
            0x2F => self.both(i, op::I64_SUB, false),
            0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F => {
                let by = sa(i) + if i & 4 != 0 { 32 } else { 0 };
                self.get(t);
                self.c().i64_const(by.into());
                self.c()
                    .op([op::I64_SHL, 0, op::I64_SHR_U, op::I64_SHR_S][i as usize & 3]);
                self.set(d, i & 3 == 3 && by >= 32);
            }
            _ => return false,
        }
        true
    }

    fn copy(&mut self, from: usize, to: usize) {
        match self.value(from) {
            Some(v) => self.set_value(to, v),
            None => {
                let sext = self.sext(from);
                self.get(from);
                self.set(to, sext);
            }
        }
    }

    // Memory.

    /// The address `i` names, in `at`: 32 bits, or the interpreter has
    /// done it all.
    pub fn address(&mut self, i: u32, place: Place) {
        self.few_waiting();
        let s = rs(i);
        let at = self.at;
        if let Some(v) = self.value(s)
            && self.sext(s)
        {
            self.c().i32_const((v as i32).wrapping_add(simm(i))).local_set(at);
            return;
        }
        if !self.sext(s) {
            self.get(s);
            self.c().op(op::I64_EXTEND32_S);
            self.get(s);
            self.c().op(op::I64_NE).hint(false).if_();
            self.exec(i, place, 0, true);
            self.c().op(op::END);
            self.state.regs[s].sext = true;
        }
        self.get32(s);
        if simm(i) != 0 {
            self.c().i32_const(simm(i)).op(op::I32_ADD);
        }
        self.c().local_set(at);
    }

    /// Whether `at` leads elsewhere than straight to memory, or is not
    /// aligned by `mask`, on the stack; `entry` is the map's.
    pub fn look_up(&mut self, table: u32, mask: i32) {
        let (at, entry) = (self.at, self.entry);
        self.c()
            .local_get(at)
            .i32_const(12)
            .op(op::I32_SHR_U)
            .i32_const(2)
            .op(op::I32_SHL)
            .mem(op::I32_LOAD, 2, table)
            .local_tee(entry)
            .local_get(at)
            .i32_const(mask)
            .op(op::I32_AND)
            .op(op::I32_OR)
            .i32_const(mask | 1)
            .op(op::I32_AND);
    }

    /// Where `at` is in the host's memory, less `ram`'s place: `turn` finds
    /// a part of a word.
    pub fn host(&mut self, turn: i32) {
        let (at, entry) = (self.at, self.entry);
        self.c().local_get(at).local_get(entry).op(op::I32_ADD);
        if turn != 0 {
            self.c().i32_const(turn).op(op::I32_XOR);
        }
    }

    pub fn tables(&self) -> (u32, u32, u32) {
        (self.places.read, self.places.write, self.places.ram)
    }

    fn read(&mut self, i: u32, place: Place) {
        let t = rt(i);
        let (size, turn, load, sext) = match i >> 26 {
            0x20 => (1, 3, op::I64_LOAD8_S, true),
            0x21 => (2, 2, op::I64_LOAD16_S, true),
            0x23 => (4, 0, op::I64_LOAD32_S, true),
            0x24 => (1, 3, op::I64_LOAD8_U, true),
            0x25 => (2, 2, op::I64_LOAD16_U, true),
            0x27 => (4, 0, op::I64_LOAD32_U, false),
            _ => (8, 0, op::I64_LOAD, false),
        };
        self.address(i, place);
        let (table, _, ram) = self.tables();
        self.look_up(table, size - 1);
        self.c().hint(false).if_();
        self.exec(i, place, 0, false);
        if t != 0 {
            let l = self.local(t);
            self.c()
                .local_get(CPU)
                .mem(op::I64_LOAD, 3, Self::offset(t))
                .local_set(l);
        }
        self.c().op(op::ELSE);
        self.host(turn);
        self.c().mem(load, size.ilog2(), ram);
        if size == 8 {
            self.c().i64_const(32).op(op2::I64_ROTL);
        }
        self.set(t, sext);
        self.c().op(op::END);
    }

    fn write(&mut self, i: u32, place: Place) {
        let t = rt(i);
        let (size, turn, store) = match i >> 26 {
            0x28 => (1, 3, op::I64_STORE8),
            0x29 => (2, 2, op::I64_STORE16),
            0x2B => (4, 0, op::I64_STORE32),
            _ => (8, 0, op::I64_STORE),
        };
        if self.value(t).is_none() {
            self.load(t);
        }
        self.address(i, place);
        let (_, table, ram) = self.tables();
        self.look_up(table, size - 1);
        self.c().hint(false).if_();
        self.exec(i, place, 0, false);
        self.c().op(op::ELSE);
        self.host(turn);
        self.get(t);
        if size == 8 {
            self.c().i64_const(32).op(op2::I64_ROTL);
        }
        self.c().mem(store, size.ilog2(), ram).op(op::END);
    }

    /// LWL, LWR, SWL and SWR.
    fn part(&mut self, i: u32, place: Place) {
        let t = rt(i);
        let left = i & 1 << 28 == 0 && matches!(i >> 26, 0x22 | 0x2A);
        let store = i >> 29 == 5;
        self.load(t);
        self.address(i, place);
        let (read, write, ram) = self.tables();
        self.look_up(if store { write } else { read }, 0);
        self.c().hint(false).if_();
        self.exec(i, place, 0, false);
        if !store && t != 0 {
            let l = self.local(t);
            self.c()
                .local_get(CPU)
                .mem(op::I64_LOAD, 3, Self::offset(t))
                .local_set(l);
        }
        self.c().op(op::ELSE);
        // How far into its word the address is, in bits, from the side it is
        // of.
        let (at, by, place_of) = (self.at, self.word, self.entry);
        self.c().local_get(at);
        if !left {
            self.c().i32_const(3).op(op::I32_XOR);
        }
        self.c()
            .i32_const(3)
            .op(op::I32_SHL)
            .i32_const(24)
            .op(op::I32_AND)
            .local_set(by)
            .local_get(at)
            .local_get(place_of)
            .op(op::I32_ADD)
            .i32_const(!3)
            .op(op::I32_AND)
            .local_set(place_of);
        let (there, back) = if left {
            (op::I32_SHL, op::I32_SHR_U)
        } else {
            (op::I32_SHR_U, op::I32_SHL)
        };
        if store {
            // memory = memory & !(all back by) | t back by
            self.c()
                .local_get(place_of)
                .local_get(place_of)
                .mem(op::I32_LOAD, 2, ram)
                .i32_const(-1)
                .local_get(by)
                .op(back)
                .i32_const(-1)
                .op(op::I32_XOR)
                .op(op::I32_AND);
            self.get32(t);
            self.c()
                .local_get(by)
                .op(back)
                .op(op::I32_OR)
                .mem(op::I32_STORE, 2, ram);
        } else {
            self.c()
                .local_get(place_of)
                .mem(op::I32_LOAD, 2, ram)
                .local_get(by)
                .op(there);
            self.get32(t);
            self.c()
                .i32_const(-1)
                .local_get(by)
                .op(there)
                .i32_const(-1)
                .op(op::I32_XOR)
                .op(op::I32_AND)
                .op(op::I32_OR);
            self.set32(t);
        }
        self.c().op(op::END);
    }
}

/// The registers an instruction left to the interpreter writes.
fn written(i: u32) -> [Option<usize>; 3] {
    match i >> 26 {
        0 => [Some(rd(i)), Some(HI), Some(LO)],
        // (What moves to a coprocessor writes none of these.)
        0x10..=0x13 => [(rs(i) < 4).then(|| rt(i)), None, None],
        0x28..=0x2F | 0x39 | 0x3D | 0x3F => [None; 3],
        0x31 | 0x35 => [None; 3],
        _ => [Some(rt(i)), None, None],
    }
}
