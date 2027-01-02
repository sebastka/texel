//! One block of the RSP's code as a WebAssembly function, `(bus, rsp) -> 0`.
//!
//! Its registers, the vectors' too, are in locals from their first use to
//! the block's end; the accumulator as its three parts, the flags as whole
//! lanes. What few programs use is left to the interpreter's own code
//! (`helpers::rsp`). A block that branches to its own start is a loop that
//! keeps its registers in their locals.

use super::emit::{Code, Function, I32, I64, More, V128, op, op2, simd};
use super::helpers::{ALONE, IN_DELAY, OUT};
use crate::rsp::Rsp;
use crate::rsp::vector::{CARRY, ELEMENTS, EXTENSION, GREATER, HIGH, LESS, LOW, MIDDLE, NOT_EQUAL, Unit, V};
use std::mem::offset_of;

pub struct Places {
    /// The slots; None: it goes back after each block.
    pub slots: Option<u32>,
    pub exec: u32,
}

pub struct Made {
    pub len: usize,
    pub locals: Vec<(u32, u8)>,
    pub code: Code,
}

const BUS: u32 = 0;
const RSP: u32 = 1;

/// The vector unit's registers by one number: the 32, then the parts of the
/// accumulator, then the flags.
const ACC: usize = 32;
const FLAG: usize = 35;
const VECTORS: usize = 40;

const fn vector_offset(r: usize) -> u32 {
    let of = match r {
        0..ACC => offset_of!(Unit, r) + 16 * r,
        ACC..FLAG => offset_of!(Unit, acc) + 16 * (r - ACC),
        _ => offset_of!(Unit, flags) + 16 * (r - FLAG),
    };
    (offset_of!(Rsp, vector) + of) as u32
}

const fn gpr_offset(r: usize) -> u32 {
    (offset_of!(Rsp, gpr) + 4 * r) as u32
}

const MEM: u32 = offset_of!(Rsp, mem) as u32;

#[derive(Clone, Copy, Default)]
struct Reg {
    /// Its local has it.
    valid: bool,
    /// Memory does not.
    dirty: bool,
    value: Option<u32>,
}

#[derive(Clone, Copy)]
struct State {
    gpr: [Reg; 32],
    vec: [Reg; VECTORS],
    cycles: u32,
}

struct Emit<'a> {
    f: Function,
    places: &'a Places,
    state: State,
    gpr: [Option<u32>; 32],
    vec: [Option<u32>; VECTORS],
    /// `Rsp::now` at the block's start.
    start: u32,
    at: u32,
    word: u32,
    /// The operands of a vector instruction, and some room.
    s: u32,
    t: u32,
    x: [u32; 5],
    target: u32,
    /// A loop's start: what is in locals there.
    head: Option<State>,
}

/// Where an instruction stands; `target`: in the delay slot of a branch.
#[derive(Clone, Copy)]
struct Place {
    pc: u32,
    target: Option<To>,
}

/// Where a block goes on: there, or where the `target` local says.
#[derive(Clone, Copy, PartialEq)]
enum To {
    At(u32),
    Target,
}

fn fields(i: u32) -> (usize, usize, usize) {
    (
        (i >> 21 & 31) as usize,
        (i >> 16 & 31) as usize,
        (i >> 11 & 31) as usize,
    )
}

fn simm(i: u32) -> i32 {
    i32::from(i as i16)
}

fn is_branch(i: u32) -> bool {
    match i >> 26 {
        0 => matches!(i & 0x3F, 8 | 9),
        1 => matches!(i >> 16 & 0xF, 0 | 1),
        2..=7 => true,
        _ => false,
    }
}

/// The registers an instruction names, read or written: for a loop's start.
#[derive(Default)]
struct Names {
    gpr: u32,
    gpr_set: u32,
    vec: u64,
    vec_set: u64,
}

impl Names {
    fn add(&mut self, i: u32) {
        let (s, t, d) = fields(i);
        let bit = |r: usize| 1u32 << r;
        let bits = |r: usize| 1u64 << r;
        let all_acc = 7 << ACC;
        let all_flags = 31 << FLAG;
        let eight = |r: usize| 0xFF << (r & !7);
        match i >> 26 {
            0 => {
                self.gpr |= bit(s) | bit(t);
                self.gpr_set |= bit(d);
            }
            1 => {
                self.gpr |= bit(s);
                self.gpr_set |= if i >> 20 & 1 != 0 { bit(31) } else { 0 };
            }
            3 => self.gpr_set |= bit(31),
            4..=7 => self.gpr |= bit(s) | bit(t),
            8..=0xF => {
                self.gpr |= bit(s);
                self.gpr_set |= bit(t);
            }
            0x10 if s == 0 => self.gpr_set |= bit(t),
            0x10 => self.gpr |= bit(t),
            0x12 if i >> 25 & 1 != 0 => {
                self.vec |= bits(t) | bits(d) | all_acc | all_flags;
                self.vec_set |= bits((i >> 6 & 31) as usize) | all_acc | all_flags;
            }
            0x12 => match s {
                0 => {
                    self.vec |= bits(d);
                    self.gpr_set |= bit(t);
                }
                2 => {
                    self.vec |= all_flags;
                    self.gpr_set |= bit(t);
                }
                4 => {
                    self.gpr |= bit(t);
                    self.vec_set |= bits(d);
                }
                6 => {
                    self.gpr |= bit(t);
                    self.vec_set |= all_flags;
                }
                _ => {}
            },
            0x20..=0x27 => {
                self.gpr |= bit(s);
                self.gpr_set |= bit(t);
            }
            0x28..=0x2F => self.gpr |= bit(s) | bit(t),
            0x32 => {
                self.gpr |= bit(s);
                self.vec_set |= if d == 11 { eight(t) } else { bits(t) };
            }
            0x3A => {
                self.gpr |= bit(s);
                self.vec |= if d == 11 { eight(t) } else { bits(t) };
            }
            _ => {}
        }
    }
}

/// A branch in a branch's delay slot is the interpreter's.
pub fn is_odd(words: &[u32]) -> bool {
    is_branch(words[0]) && is_branch(words[1])
}

/// The block at `pc`, whose instructions are in `words`, of `most` or less
/// (not starting with an odd one, see `is_odd`).
pub fn compile(pc: u32, words: &[u32], most: usize, places: &Places) -> Made {
    let at = |k: usize| (pc + 4 * k as u32) & 0xFFC;
    // (Up to the memory's end, where there is a landing.)
    let most = most.min((0x1000 - pc as usize) / 4);
    let end = words[..most].iter().position(|i| is_branch(*i));
    let straight = end.unwrap_or(most);
    let mut e = Emit::new(places);
    let end = end.filter(|k| !is_branch(words[k + 1]));
    let mut len = straight;
    let looped = end.is_some_and(|k| {
        let i = words[k];
        let to = (at(k) + 4).wrapping_add((simm(i) << 2) as u32) & 0xFFC;
        matches!(i >> 26, 1 | 4..=7) && to == pc
    });
    if looped {
        e.enter_loop(&words[..straight + 2]);
    }
    for (k, &i) in words[..straight].iter().enumerate() {
        // (A break ends it.)
        let place = Place {
            pc: at(k),
            target: None,
        };
        e.instruction(i, place);
        if i >> 26 == 0 && i & 0x3F == 0x0D {
            len = k + 1;
            break;
        }
    }
    if len < straight {
        e.leave(To::At(at(len)), at(len) == 0);
    } else if let Some(k) = end {
        e.branch(words[k], words[k + 1], at(k), looped.then_some(pc));
        len += 2;
    } else {
        e.leave(To::At(at(len)), at(len) == 0);
    }
    if looped {
        e.c().op(op::END).op(op::UNREACHABLE);
    }
    e.c().op(op::END);
    Made {
        len,
        locals: e.f.locals,
        code: e.f.code,
    }
}

/// Of the two operands' lanes, 16 bits each.
fn lanes(of: [u8; 8]) -> [u8; 16] {
    std::array::from_fn(|k| 2 * of[k / 2] + k as u8 % 2)
}

/// Bytes of a register in the console's order.
const SWAPPED: [u8; 16] = [1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14];

impl<'a> Emit<'a> {
    fn new(places: &'a Places) -> Self {
        let mut f = Function::new(2);
        let [at, word, target] = [I32; 3].map(|t| f.local(t));
        let start = f.local(I64);
        let [s, t, a, b, c, d, g] = [V128; 7].map(|t| f.local(t));
        f.code
            .local_get(RSP)
            .mem(op::I64_LOAD, 3, offset_of!(Rsp, now) as u32)
            .local_set(start);
        let mut gpr = [Reg::default(); 32];
        gpr[0].value = Some(0);
        Self {
            f,
            places,
            state: State {
                gpr,
                vec: [Reg::default(); VECTORS],
                cycles: 0,
            },
            gpr: [None; 32],
            vec: [None; VECTORS],
            start,
            at,
            word,
            s,
            t,
            x: [a, b, c, d, g],
            target,
            head: None,
        }
    }

    fn c(&mut self) -> &mut Code {
        &mut self.f.code
    }

    /// Everything the loop names is in locals from its start to its end.
    fn enter_loop(&mut self, words: &[u32]) {
        let mut names = Names::default();
        words.iter().for_each(|i| names.add(*i));
        for r in 1..32 {
            let set = names.gpr_set >> r & 1 != 0;
            if set || names.gpr >> r & 1 != 0 {
                self.load(r);
                self.state.gpr[r].dirty = set;
            }
        }
        for r in 0..VECTORS {
            let set = names.vec_set >> r & 1 != 0;
            if set || names.vec >> r & 1 != 0 {
                self.load_v(r);
                self.state.vec[r].dirty = set;
            }
        }
        self.head = Some(self.state);
        self.c().loop_();
    }

    // Registers.

    fn local(&mut self, r: usize) -> u32 {
        *self.gpr[r].get_or_insert_with(|| self.f.local(I32))
    }

    fn local_v(&mut self, r: usize) -> u32 {
        *self.vec[r].get_or_insert_with(|| self.f.local(V128))
    }

    fn load(&mut self, r: usize) {
        if !self.state.gpr[r].valid && self.state.gpr[r].value.is_none() {
            self.reload(r);
            self.state.gpr[r].valid = true;
        }
    }

    fn reload(&mut self, r: usize) {
        let l = self.local(r);
        self.c().local_get(RSP).mem(op::I32_LOAD, 2, gpr_offset(r)).local_set(l);
    }

    fn get(&mut self, r: usize) {
        if let Some(v) = self.state.gpr[r].value {
            self.c().i32_const(v as i32);
            return;
        }
        self.load(r);
        let l = self.local(r);
        self.c().local_get(l);
    }

    /// What is on the stack.
    fn set(&mut self, r: usize) {
        if r == 0 {
            self.c().op(op::DROP);
            return;
        }
        let l = self.local(r);
        self.c().local_set(l);
        self.state.gpr[r] = Reg {
            valid: true,
            dirty: true,
            value: None,
        };
    }

    fn set_value(&mut self, r: usize, v: u32) {
        if r != 0 {
            // (In its local too: a loop's start has it there.)
            self.c().i32_const(v as i32);
            self.set(r);
            self.state.gpr[r].value = Some(v);
        }
    }

    fn load_v(&mut self, r: usize) {
        if !self.state.vec[r].valid {
            self.reload_v(r);
            self.state.vec[r].valid = true;
        }
    }

    fn reload_v(&mut self, r: usize) {
        let l = self.local_v(r);
        self.c()
            .local_get(RSP)
            .simd_mem(simd::LOAD, 4, vector_offset(r))
            .local_set(l);
    }

    fn get_v(&mut self, r: usize) {
        self.load_v(r);
        let l = self.local_v(r);
        self.c().local_get(l);
    }

    fn set_v(&mut self, r: usize) {
        let l = self.local_v(r);
        self.c().local_set(l);
        self.state.vec[r] = Reg {
            valid: true,
            dirty: true,
            value: None,
        };
    }

    fn store(&mut self, r: usize) {
        if self.state.gpr[r].dirty {
            self.c().local_get(RSP);
            self.get(r);
            self.c().mem(op::I32_STORE, 2, gpr_offset(r));
        }
    }

    fn store_v(&mut self, r: usize) {
        if self.state.vec[r].dirty {
            self.c().local_get(RSP);
            self.get_v(r);
            self.c().simd_mem(simd::STORE, 4, vector_offset(r));
        }
    }

    fn store_all(&mut self) {
        (1..32).for_each(|r| self.store(r));
        (0..VECTORS).for_each(|r| self.store_v(r));
    }

    fn store_time(&mut self) {
        let (start, cycles) = (self.start, self.state.cycles);
        self.c()
            .local_get(RSP)
            .local_get(start)
            .i64_const(cycles.into())
            .op(op::I64_ADD)
            .mem(op::I64_STORE, 3, offset_of!(Rsp, now) as u32);
    }

    // The interpreter.

    fn call(&mut self, i: u32, pc: u32, how: u32) {
        let exec = self.places.exec as i32;
        self.c()
            .local_get(BUS)
            .i32_const(i as i32)
            .i32_const(pc as i32)
            .i32_const(how as i32)
            .i32_const(exec)
            .call_indirect(1);
    }

    /// An instruction that only reads these registers (numbers of scalars,
    /// then of vectors), which are put in place.
    fn alone(&mut self, i: u32, pc: u32, scalars: &[usize], vectors: &[usize]) {
        scalars.iter().for_each(|r| self.store(*r));
        vectors.iter().for_each(|r| self.store_v(*r));
        self.call(i, pc, ALONE);
        self.c().op(op::DROP);
    }

    /// What the interpreter wrote is to be read again.
    fn forget_v(&mut self, r: usize) {
        self.state.vec[r] = Reg::default();
    }

    /// An instruction that may concern the rest of the console; `t`: the
    /// register it reads.
    fn outside(&mut self, i: u32, place: Place, t: usize) {
        self.store(t);
        self.store_time();
        let how = if let Some(to) = place.target {
            self.c().local_get(RSP);
            match to {
                To::At(pc) => self.f.code.i32_const(pc as i32),
                To::Target => self.f.code.local_get(self.target),
            };
            self.c().mem(op::I32_STORE, 2, offset_of!(Rsp, next) as u32);
            IN_DELAY
        } else {
            OUT
        };
        self.call(i, place.pc, how);
        self.c().hint(false).if_();
        // (What it read or wrote itself is where it is.)
        let was = self.state.gpr[t];
        self.state.gpr[t] = Reg::default();
        self.store_all();
        self.state.gpr[t] = was;
        self.c().i32_const(0).op(op::RETURN).op(op::END);
    }

    // Leaving.

    fn set_flow(&mut self, to: To, landed: bool) {
        for (offset, ahead) in [(offset_of!(Rsp, pc), 0), (offset_of!(Rsp, next), 4)] {
            self.c().local_get(RSP);
            match to {
                To::At(pc) => {
                    self.c().i32_const(((pc + ahead) & 0xFFC) as i32);
                }
                To::Target => {
                    let target = self.target;
                    self.c()
                        .local_get(target)
                        .i32_const(ahead as i32)
                        .op(op::I32_ADD)
                        .i32_const(0xFFC)
                        .op(op::I32_AND);
                }
            }
            self.c().mem(op::I32_STORE, 2, offset as u32);
        }
        for (offset, v) in [(offset_of!(Rsp, delay), 0), (offset_of!(Rsp, landed), landed.into())] {
            self.c()
                .local_get(RSP)
                .i32_const(v)
                .mem(op::I32_STORE, 2, offset as u32);
        }
    }

    /// Whether the run is over, on the stack.
    fn is_over(&mut self) {
        let (start, cycles) = (self.start, self.state.cycles);
        self.c()
            .local_get(start)
            .i64_const(cycles.into())
            .op(op::I64_ADD)
            .local_get(RSP)
            .mem(op::I64_LOAD, 3, offset_of!(Rsp, until) as u32)
            .op(op2::I64_GE_U);
    }

    fn leave(&mut self, to: To, landed: bool) {
        self.store_all();
        self.store_time();
        if let Some(slots) = self.places.slots {
            let word = self.word;
            self.c().block();
            if landed {
                self.is_over();
                self.c().hint(false).br_if(0);
            }
            match to {
                To::At(pc) => {
                    self.c().i32_const(0).mem(op::I32_LOAD, 2, slots + pc);
                }
                To::Target => {
                    let target = self.target;
                    self.c().local_get(target).mem(op::I32_LOAD, 2, slots);
                }
            }
            self.c()
                .local_tee(word)
                .op(op::I32_EQZ)
                .hint(false)
                .br_if(0)
                .local_get(BUS)
                .local_get(RSP)
                .local_get(word)
                .return_call_indirect(0)
                .op(op::END);
        }
        self.set_flow(to, landed);
        self.c().i32_const(0).op(op::RETURN);
    }

    /// `looped`: taken, it leads to the block's own start, there.
    fn branch(&mut self, i: u32, delay: u32, pc: u32, looped: Option<u32>) {
        self.state.cycles += 1;
        let (s, t, d) = fields(i);
        let after = (pc + 8) & 0xFFC;
        let next = (pc + 4) & 0xFFC;
        let goes = |e: &mut Self, to: To| {
            let place = Place {
                pc: next,
                target: Some(to),
            };
            e.instruction(delay, place);
        };
        let near = (pc + 4).wrapping_add((simm(i) << 2) as u32) & 0xFFC;
        let (negated, equal) = (i >> 26 & 1 != 0, matches!(i >> 26, 4 | 5));
        match i >> 26 {
            0 => {
                let target = self.target;
                self.get(s);
                self.c().i32_const(0xFFC).op(op::I32_AND).local_set(target);
                if i & 0x3F == 9 {
                    self.set_value(d, after);
                }
                goes(self, To::Target);
                self.leave(To::Target, true);
                return;
            }
            2 | 3 => {
                if i >> 26 == 3 {
                    self.set_value(31, after);
                }
                let to = To::At(i << 2 & 0xFFC);
                goes(self, to);
                self.leave(to, true);
                return;
            }
            1 => {
                self.get(s);
                self.c()
                    .i32_const(0)
                    .op(if t & 1 == 0 { op::I32_LT_S } else { op::I32_GE_S });
            }
            _ if equal && s == t => {
                self.c().i32_const((!negated).into());
            }
            _ if equal => {
                self.get(s);
                self.get(t);
                self.c().op(if negated { op::I32_NE } else { op::I32_EQ });
            }
            _ => {
                self.get(s);
                self.c()
                    .i32_const(0)
                    .op(if negated { op::I32_GT_S } else { op::I32_LE_S });
            }
        }
        let taken = self.f.local(I32);
        self.c().local_set(taken);
        if i >> 26 == 1 && t & 0x10 != 0 {
            self.set_value(31, after);
        }
        // (Only what concerns the rest looks at where it goes.)
        if delay >> 26 == 0x10 || delay & 0xFC00_003F == 0x0D {
            let target = self.target;
            self.c()
                .i32_const(near as i32)
                .i32_const(after as i32)
                .local_get(taken)
                .op(op::SELECT)
                .local_set(target);
        }
        goes(self, To::Target);
        self.c().local_get(taken).if_();
        if looped.is_some() {
            self.is_over();
            self.c().hint(false).if_();
            self.leave_now(To::At(near));
            self.c().op(op::END);
            if let Some(head) = self.head {
                let is_out = |now: &Reg, then: &Reg| then.valid && !now.valid;
                let now = self.state;
                let scalars = (0..32).filter(|r| is_out(&now.gpr[*r], &head.gpr[*r]));
                scalars.for_each(|r| self.reload(r));
                let vectors = (0..VECTORS).filter(|r| is_out(&now.vec[*r], &head.vec[*r]));
                vectors.for_each(|r| self.reload_v(r));
            }
            let (start, cycles) = (self.start, self.state.cycles);
            self.c()
                .local_get(start)
                .i64_const(cycles.into())
                .op(op::I64_ADD)
                .local_set(start)
                .br(1);
        } else {
            self.leave(To::At(near), true);
        }
        self.c().op(op::END);
        self.leave(To::At(after), true);
    }

    fn leave_now(&mut self, to: To) {
        self.store_all();
        self.store_time();
        self.set_flow(to, true);
        self.c().i32_const(0).op(op::RETURN);
    }

    // Instructions.

    fn instruction(&mut self, i: u32, place: Place) {
        self.state.cycles += 1;
        let (s, t, _) = fields(i);
        match i >> 26 {
            0 => self.special(i, place),
            8 | 9 => match self.state.gpr[s].value {
                Some(v) => self.set_value(t, v.wrapping_add(simm(i) as u32)),
                None => {
                    self.get(s);
                    self.c().i32_const(simm(i)).op(op::I32_ADD);
                    self.set(t);
                }
            },
            0xA | 0xB => {
                self.get(s);
                self.c()
                    .i32_const(simm(i))
                    .op(if i >> 26 == 0xA { op::I32_LT_S } else { op::I32_LT_U });
                self.set(t);
            }
            0xC..=0xE => {
                let imm = i & 0xFFFF;
                match (self.state.gpr[s].value, i >> 26) {
                    (Some(v), 0xC) => self.set_value(t, v & imm),
                    (Some(v), 0xD) => self.set_value(t, v | imm),
                    (Some(v), _) => self.set_value(t, v ^ imm),
                    (None, o) => {
                        self.get(s);
                        self.c()
                            .i32_const(imm as i32)
                            .op([op::I32_AND, op::I32_OR, op::I32_XOR][o as usize - 0xC]);
                        self.set(t);
                    }
                }
            }
            0xF => self.set_value(t, i << 16),
            1 if t & 0x10 != 0 => self.set_value(31, (place.pc + 8) & 0xFFC),
            0x10 => match s {
                0 => {
                    self.outside(i, place, t);
                    if t != 0 {
                        self.state.gpr[t] = Reg::default();
                        self.load(t);
                    }
                }
                4 => self.outside(i, place, t),
                _ => {}
            },
            0x12 if i >> 25 & 1 != 0 => self.vector(i, place.pc),
            0x12 => self.moves(i, place.pc),
            0x20 | 0x21 | 0x23..=0x25 | 0x27 => self.read(i, place.pc),
            0x28 | 0x29 | 0x2B => self.write(i, place.pc),
            0x32 => self.load_vector(i, place.pc),
            0x3A => self.store_vector(i, place.pc),
            _ => {}
        }
    }

    fn special(&mut self, i: u32, place: Place) {
        let (s, t, d) = fields(i);
        let shift = (i >> 6 & 31) as i32;
        let both = match i & 0x3F {
            0 if d == 0 => return,
            0x00 | 0x02 | 0x03 => {
                self.get(t);
                self.c()
                    .i32_const(shift)
                    .op([op::I32_SHL, 0, op::I32_SHR_U, op::I32_SHR_S][i as usize & 3]);
                return self.set(d);
            }
            0x04 | 0x06 | 0x07 => {
                self.get(t);
                self.get(s);
                self.c()
                    .op([op::I32_SHL, 0, op::I32_SHR_U, op::I32_SHR_S][i as usize & 3]);
                return self.set(d);
            }
            0x0D => return self.outside(i, place, 0),
            0x27 => {
                self.get(s);
                self.get(t);
                self.c().op(op::I32_OR).i32_const(-1).op(op::I32_XOR);
                return self.set(d);
            }
            0x20 | 0x21 | 0x25 if t == 0 && self.state.gpr[s].value.is_none() => {
                self.get(s);
                return self.set(d);
            }
            0x20 | 0x21 => op::I32_ADD,
            0x22 | 0x23 => op::I32_SUB,
            0x24 => op::I32_AND,
            0x25 => op::I32_OR,
            0x26 => op::I32_XOR,
            0x2A => op::I32_LT_S,
            0x2B => op::I32_LT_U,
            _ => return,
        };
        self.get(s);
        self.get(t);
        self.c().op(both);
        self.set(d);
    }

    // Memory.

    /// Where an access of `n` bytes is, in `at`. Returns whether it may go
    /// round the memory's end, or not be as aligned as `mask` asks: that is
    /// on the stack then.
    fn place(&mut self, base: usize, offset: u32, n: u32, mask: u32) -> bool {
        let at = self.at;
        if let Some(v) = self.state.gpr[base].value {
            let v = v.wrapping_add(offset) & 0xFFF;
            self.c().i32_const(v as i32).local_set(at);
            if v & mask == 0 && v + n <= 0x1000 {
                return false;
            }
            self.c().i32_const(1);
            return true;
        }
        self.get(base);
        if offset != 0 {
            self.c().i32_const(offset as i32).op(op::I32_ADD);
        }
        self.c().i32_const(0xFFF).op(op::I32_AND);
        // (Aligned, it cannot go round.)
        match (mask, n) {
            (0, 1) => {
                self.c().local_set(at);
                false
            }
            (0, n) => {
                self.c().local_tee(at).i32_const((0x1000 - n) as i32).op(op::I32_GT_U);
                true
            }
            (mask, _) => {
                self.c().local_tee(at).i32_const(mask as i32).op(op::I32_AND);
                true
            }
        }
    }

    /// The RSP and `at`, for `MEM`'s offset.
    fn base(&mut self) {
        let at = self.at;
        self.c().local_get(RSP).local_get(at).op(op::I32_ADD);
    }

    /// The halves, or the bytes, of a word turned around.
    fn turn(&mut self, n: u32) {
        let w = self.word;
        match n {
            2 => {
                self.c()
                    .local_tee(w)
                    .i32_const(8)
                    .op(op::I32_SHL)
                    .local_get(w)
                    .i32_const(8)
                    .op(op::I32_SHR_U)
                    .i32_const(0xFF)
                    .op(op::I32_AND)
                    .op(op::I32_OR);
            }
            4 => {
                // (Rotations, by 8 and 24.)
                self.c()
                    .local_tee(w)
                    .i32_const(8)
                    .op(0x77)
                    .i32_const(0x00FF_00FF)
                    .op(op::I32_AND)
                    .local_get(w)
                    .i32_const(24)
                    .op(0x77)
                    .i32_const(0xFF00_FF00_u32 as i32)
                    .op(op::I32_AND)
                    .op(op::I32_OR);
            }
            _ => {}
        }
    }

    fn read(&mut self, i: u32, pc: u32) {
        let (s, t, _) = fields(i);
        let (n, load) = match i >> 26 {
            0x20 => (1, op::I32_LOAD8_S),
            0x24 => (1, op::I32_LOAD8_U),
            0x21 | 0x25 => (2, op::I32_LOAD16_U),
            _ => (4, op::I32_LOAD),
        };
        let round = self.place(s, simm(i) as u32, n, 0);
        if round {
            self.c().hint(false).if_();
            self.alone(i, pc, &[s], &[]);
            if t != 0 {
                self.reload(t);
            }
            self.c().op(op::ELSE);
        }
        self.base();
        self.c().mem(load, 0, MEM);
        self.turn(n);
        match i >> 26 {
            0x21 => {
                // (Sign: 32 bits' from 16.)
                self.c().i32_const(16).op(op::I32_SHL).i32_const(16).op(op::I32_SHR_S);
            }
            0x25 => {
                self.c().i32_const(0xFFFF).op(op::I32_AND);
            }
            _ => {}
        }
        self.set(t);
        if round {
            self.c().op(op::END);
        }
    }

    fn write(&mut self, i: u32, pc: u32) {
        let (s, t, _) = fields(i);
        let (n, store) = match i >> 26 {
            0x28 => (1, op::I32_STORE8),
            0x29 => (2, op::I32_STORE16),
            _ => (4, op::I32_STORE),
        };
        self.load(t);
        let round = self.place(s, simm(i) as u32, n, 0);
        if round {
            self.c().hint(false).if_();
            self.alone(i, pc, &[s, t], &[]);
            self.c().op(op::ELSE);
        }
        self.base();
        self.get(t);
        self.turn(n);
        self.c().mem(store, 0, MEM);
        if round {
            self.c().op(op::END);
        }
    }

    /// The offset of a vector's load or store, its register, first byte and
    /// kind.
    fn vector_place(i: u32) -> (u32, usize, usize, usize) {
        let kind = (i >> 11 & 31) as usize;
        let size = [0, 1, 2, 3, 4, 4, 3, 3, 4, 4, 4, 4].get(kind).copied().unwrap_or(0);
        let offset = ((i << 25) as i32 >> 25) << size;
        (offset as u32, (i >> 16 & 31) as usize, (i >> 7 & 15) as usize, kind)
    }

    fn load_vector(&mut self, i: u32, pc: u32) {
        let s = (i >> 21 & 31) as usize;
        let (offset, t, e, kind) = Self::vector_place(i);
        let plain = matches!(kind, 0..=3) || matches!(kind, 4 | 6 | 7) && e == 0;
        if !plain {
            let all: Vec<usize> = match kind {
                11 => (t & !7..(t & !7) + 8).collect(),
                0..=9 => vec![t],
                _ => return,
            };
            self.alone(i, pc, &[s], &all);
            return all.into_iter().for_each(|r| {
                self.forget_v(r);
                self.load_v(r);
                self.state.vec[r].dirty = false;
            });
        }
        let (n, mask) = match kind {
            0..=3 => (1 << kind, 0),
            4 => (16, 15),
            _ => (8, 7),
        };
        self.load_v(t);
        let round = self.place(s, offset, n, mask);
        if round {
            self.c().hint(false).if_();
            self.alone(i, pc, &[s], &[t]);
            self.reload_v(t);
            self.c().op(op::ELSE);
        }
        match kind {
            0..=3 => {
                self.get_v(t);
                self.base();
                match kind {
                    0 => self.c().mem(op::I32_LOAD8_U, 0, MEM).simd(simd::SPLAT8),
                    1 => self.c().mem(op::I32_LOAD16_U, 0, MEM).simd(simd::SPLAT),
                    2 => self.c().simd_mem(simd::LOAD32_SPLAT, 0, MEM),
                    _ => self.c().simd_mem(simd::LOAD64_SPLAT, 0, MEM),
                };
                // Each byte of the lane it is in, in the console's order.
                let from = std::array::from_fn(|k| {
                    let byte = k ^ 1;
                    if (e..e + n as usize).contains(&byte) {
                        16 + (byte - e) as u8
                    } else {
                        k as u8
                    }
                });
                self.c().shuffle(from);
            }
            4 => {
                let x = self.x[0];
                self.base();
                self.c()
                    .simd_mem(simd::LOAD, 4, MEM)
                    .local_tee(x)
                    .local_get(x)
                    .shuffle(SWAPPED);
            }
            _ => {
                self.base();
                self.c().simd_mem(simd::LOAD64_SPLAT, 0, MEM).v_const([0; 8]);
                self.c()
                    .shuffle(std::array::from_fn(|k| if k & 1 == 0 { 16 } else { k as u8 / 2 }));
                if kind == 7 {
                    self.c().i32_const(1).simd(simd::SHR_U);
                }
            }
        }
        self.set_v(t);
        if round {
            self.c().op(op::END);
        }
    }

    fn store_vector(&mut self, i: u32, pc: u32) {
        let s = (i >> 21 & 31) as usize;
        let (offset, t, e, kind) = Self::vector_place(i);
        let plain = matches!(kind, 0..=4) || matches!(kind, 6 | 7) && e == 0;
        if !plain {
            let all: Vec<usize> = match kind {
                11 => (t & !7..(t & !7) + 8).collect(),
                0..=10 => vec![t],
                _ => return,
            };
            return self.alone(i, pc, &[s], &all);
        }
        let (n, mask) = match kind {
            0..=3 => (1 << kind, 0),
            4 => (16, 15),
            _ => (8, 0),
        };
        self.load_v(t);
        let round = self.place(s, offset, n, mask);
        if round {
            self.c().hint(false).if_();
            self.alone(i, pc, &[s], &[t]);
            self.c().op(op::ELSE);
        }
        self.base();
        self.get_v(t);
        if kind >= 6 {
            self.c().i32_const(if kind == 6 { 8 } else { 7 }).simd(simd::SHR_U);
            self.get_v(t);
            self.c().shuffle(std::array::from_fn(|k| 2 * (k as u8 & 7)));
        } else if n == 1 {
            self.c().lane(simd::LANE_U, e as u8 >> 1);
            if e & 1 == 0 {
                self.c().i32_const(8).op(op::I32_SHR_U);
            }
        } else {
            self.get_v(t);
            self.c().shuffle(std::array::from_fn(|k| ((e + k) & 15) as u8 ^ 1));
        }
        match n {
            1 => self.c().mem(op::I32_STORE8, 0, MEM),
            2 => self.c().lane(simd::LANE_U, 0).mem(op::I32_STORE16, 0, MEM),
            4 => self.c().lane(simd::LANE32, 0).mem(op::I32_STORE, 0, MEM),
            8 => self.c().lane(simd::LANE64, 0).mem(op::I64_STORE, 0, MEM),
            _ => self.c().simd_mem(simd::STORE, 4, MEM),
        };
        if round {
            self.c().op(op::END);
        }
    }

    /// Between the two kinds of registers.
    fn moves(&mut self, i: u32, pc: u32) {
        let (s, t, d) = fields(i);
        let e = (i >> 7 & 15) as usize;
        match s {
            0 if e & 1 == 0 => {
                self.get_v(d);
                self.c().lane(simd::LANE_S, e as u8 >> 1);
                self.set(t);
            }
            0 => {
                self.alone(i, pc, &[], &[d]);
                if t != 0 {
                    self.state.gpr[t] = Reg::default();
                }
            }
            2 => {
                let [low, high] = match d & 3 {
                    0 => [Some(CARRY), Some(NOT_EQUAL)],
                    1 => [Some(LESS), Some(GREATER)],
                    _ => [Some(EXTENSION), None],
                };
                for f in [low, high] {
                    match f {
                        Some(f) => self.get_v(FLAG + f),
                        None => {
                            self.c().v_const([0; 8]);
                        }
                    }
                }
                self.c().simd(simd::NARROW8).simd(simd::BITMASK8);
                self.c().i32_const(16).op(op::I32_SHL).i32_const(16).op(op::I32_SHR_S);
                self.set(t);
            }
            4 if e & 1 == 0 => {
                self.get_v(d);
                self.get(t);
                self.c().lane(simd::REPLACE, e as u8 >> 1);
                self.set_v(d);
            }
            4 => {
                self.alone(i, pc, &[t], &[d]);
                self.forget_v(d);
            }
            6 => {
                let flags: &[(usize, u32)] = match d & 3 {
                    0 => &[(CARRY, 0), (NOT_EQUAL, 8)],
                    1 => &[(LESS, 0), (GREATER, 8)],
                    _ => &[(EXTENSION, 0)],
                };
                for &(f, from) in flags {
                    let bits = std::array::from_fn(|k| 1 << (k as u32 + from));
                    self.get(t);
                    self.c()
                        .simd(simd::SPLAT)
                        .v_const(bits)
                        .simd(simd::AND)
                        .v_const(bits)
                        .simd(simd::EQ);
                    self.set_v(FLAG + f);
                }
            }
            _ => {}
        }
    }

    // The vector unit.

    fn v(&mut self, op: u32) {
        self.c().simd(op);
    }

    /// Room's `k`th local, got or set.
    fn xg(&mut self, k: usize) {
        let x = self.x[k];
        self.c().local_get(x);
    }

    fn xs(&mut self, k: usize) {
        let x = self.x[k];
        self.c().local_set(x);
    }

    fn gs(&mut self) {
        let s = self.s;
        self.c().local_get(s);
    }

    fn gt(&mut self) {
        let t = self.t;
        self.c().local_get(t);
    }

    fn shift(&mut self, op: u32, by: i32) {
        self.c().i32_const(by).simd(op);
    }

    fn zero(&mut self) {
        self.c().v_const([0; 8]);
    }

    fn flag(&mut self, f: usize) {
        self.get_v(FLAG + f);
    }

    fn clear(&mut self, flags: &[usize]) {
        for f in flags {
            self.zero();
            self.set_v(FLAG + f);
        }
    }

    /// The result is on the stack: it is the low accumulator too.
    fn result_low(&mut self, d: usize) {
        self.set_v(ACC + LOW);
        self.get_v(ACC + LOW);
        self.set_v(d);
    }

    /// The upper halves of the lanes' products, of 32 bits.
    fn upper(&mut self, signed: bool) {
        let (low, high) = if signed {
            (simd::MUL_LOW_S, simd::MUL_HIGH_S)
        } else {
            (simd::MUL_LOW_U, simd::MUL_HIGH_U)
        };
        self.gs();
        self.gt();
        self.v(low);
        self.gs();
        self.gt();
        self.v(high);
        self.c().shuffle(lanes([1, 3, 5, 7, 9, 11, 13, 15]));
    }

    /// As of a signed number and an unsigned one: the unsigned product's
    /// upper half, less the other where the signed is negative.
    fn upper_mixed(&mut self, signed: u32, other: u32) {
        self.upper(false);
        self.c()
            .local_get(signed)
            .i32_const(15)
            .simd(simd::SHR_S)
            .local_get(other)
            .simd(simd::AND);
        self.v(simd::SUB);
    }

    /// The upper 32 bits of the accumulator, held within 16.
    fn clamp_signed(&mut self) {
        self.get_v(ACC + MIDDLE);
        self.get_v(ACC + HIGH);
        self.c().shuffle(lanes([0, 8, 1, 9, 2, 10, 3, 11]));
        self.get_v(ACC + MIDDLE);
        self.get_v(ACC + HIGH);
        self.c().shuffle(lanes([4, 12, 5, 13, 6, 14, 7, 15]));
        self.v(simd::NARROW);
    }

    /// Whether the upper 32 bits fit 16.
    fn fits(&mut self) {
        self.get_v(ACC + HIGH);
        self.get_v(ACC + MIDDLE);
        self.shift(simd::SHR_S, 15);
        self.v(simd::EQ);
    }

    /// Not below 0.
    fn positive(&mut self) {
        self.get_v(ACC + HIGH);
        self.shift(simd::SHR_S, 15);
        self.v(simd::NOT);
    }

    /// Adds room 0 (low), 1 (middle) and 2 (high) to the accumulator.
    fn accumulate(&mut self, low: bool) {
        if low {
            // (A sum below what was added: one to carry.)
            self.get_v(ACC + LOW);
            self.xg(0);
            self.v(simd::ADD);
            self.set_v(ACC + LOW);
            self.get_v(ACC + LOW);
            self.xg(0);
            self.v(simd::LT_U);
            self.xs(3);
        }
        self.get_v(ACC + MIDDLE);
        self.xg(1);
        self.v(simd::ADD);
        self.xs(4);
        self.get_v(ACC + HIGH);
        self.xg(2);
        self.v(simd::ADD);
        self.xg(4);
        self.xg(1);
        self.v(simd::LT_U);
        self.v(simd::SUB);
        if low {
            // (Or the carry made the middle 0.)
            self.xg(4);
            self.c().v_const([0xFFFF; 8]);
            self.v(simd::EQ);
            self.xg(3);
            self.v(simd::AND);
            self.v(simd::SUB);
        }
        self.set_v(ACC + HIGH);
        self.xg(4);
        if low {
            self.xg(3);
            self.v(simd::SUB);
        }
        self.set_v(ACC + MIDDLE);
    }

    fn multiply(&mut self, d: usize, which: u32) {
        let (s, t) = (self.s, self.t);
        let add = which & 8 != 0;
        let product = |e: &mut Self| {
            e.gs();
            e.gt();
            e.v(simd::MUL);
        };
        // The three parts, in room 0 to 2.
        match which & 7 {
            0 | 1 => {
                // Twice the product: its sign is above 32 bits.
                let halves = [simd::MUL_LOW_S, simd::MUL_HIGH_S];
                if add {
                    product(self);
                    self.shift(simd::SHL, 1);
                    self.xs(0);
                    self.upper(true);
                    self.xs(2);
                    self.xg(2);
                    self.shift(simd::SHL, 1);
                    product(self);
                    self.shift(simd::SHR_U, 15);
                    self.v(simd::OR);
                    self.xs(1);
                    self.xg(2);
                    self.shift(simd::SHR_S, 15);
                    self.xs(2);
                } else {
                    for (k, half) in halves.into_iter().enumerate() {
                        self.gs();
                        self.gt();
                        self.v(half);
                        self.c().v_const([0x4000, 0, 0x4000, 0, 0x4000, 0, 0x4000, 0]);
                        self.v(simd::ADD32);
                        self.xs(k + 2);
                    }
                    for (k, first) in [(0, 0), (1, 1)] {
                        for half in [2, 3] {
                            self.xg(half);
                            self.shift(simd::SHL32, 1);
                        }
                        let from: [u8; 8] = std::array::from_fn(|k| 2 * k as u8 + first);
                        self.c().shuffle(lanes(from));
                        self.xs(k);
                    }
                    for half in [2, 3] {
                        self.xg(half);
                        self.shift(simd::SHR32_S, 31);
                    }
                    self.v(simd::NARROW);
                    self.xs(2);
                }
            }
            4 => {
                self.upper(false);
                self.xs(0);
                self.zero();
                self.xs(1);
                self.zero();
                self.xs(2);
            }
            5 | 6 => {
                product(self);
                self.xs(0);
                if which & 7 == 5 {
                    self.upper_mixed(s, t);
                } else {
                    self.upper_mixed(t, s);
                }
                self.xs(1);
                self.xg(1);
                self.shift(simd::SHR_S, 15);
                self.xs(2);
            }
            _ => {
                self.zero();
                self.xs(0);
                product(self);
                self.xs(1);
                self.upper(true);
                self.xs(2);
            }
        }
        if add {
            self.accumulate(which & 7 != 7);
        } else {
            for (k, part) in [(0, LOW), (1, MIDDLE), (2, HIGH)] {
                self.xg(k);
                self.set_v(ACC + part);
            }
        }
        match which {
            0 => {
                self.gs();
                self.gt();
                self.v(simd::MUL_ROUND);
            }
            1 | 9 => {
                self.get_v(ACC + MIDDLE);
                self.fits();
                self.v(simd::NOT);
                self.v(simd::OR);
                self.positive();
                self.v(simd::AND);
            }
            4 | 6 => self.get_v(ACC + LOW),
            5 => self.get_v(ACC + MIDDLE),
            0xC | 0xE => {
                self.get_v(ACC + LOW);
                self.positive();
                self.fits();
                self.v(simd::BITSELECT);
            }
            _ => self.clamp_signed(),
        }
        self.set_v(d);
    }

    fn vector(&mut self, i: u32, pc: u32) {
        let e = (i >> 21 & 15) as usize;
        let (ti, si, d) = ((i >> 16 & 31) as usize, (i >> 11 & 31) as usize, (i >> 6 & 31) as usize);
        let which = i & 0x3F;
        let (s, t) = (self.s, self.t);
        match which {
            0x1D => {
                match e {
                    8..=10 => self.get_v(ACC + e - 8),
                    _ => self.zero(),
                }
                return self.set_v(d);
            }
            0x37 | 0x3F => return,
            0x02 | 0x03 | 0x0A | 0x0B | 0x30..=0x32 | 0x34..=0x36 => {
                let all = [si, ti, d, ACC, ACC + 1, ACC + 2];
                self.alone(i, pc, &[], &all);
                [d, ACC, ACC + 1, ACC + 2].into_iter().for_each(|r| self.forget_v(r));
                return;
            }
            _ => {}
        }
        // (Copies: the result may be one of them.)
        self.get_v(si);
        self.c().local_set(s);
        self.get_v(ti);
        if e >= 2 {
            self.get_v(ti);
            self.c().shuffle(lanes(ELEMENTS[e]));
        }
        self.c().local_set(t);
        let both = |e: &mut Self, op: u32| {
            e.gs();
            e.gt();
            e.v(op);
        };
        match which {
            0x00 | 0x01 | 0x04..=0x09 | 0x0C..=0x0F => self.multiply(d, which),
            0x10 => {
                both(self, simd::ADD);
                self.flag(CARRY);
                self.v(simd::SUB);
                self.set_v(ACC + LOW);
                both(self, simd::MIN_S);
                self.flag(CARRY);
                self.v(simd::SUB_SAT);
                both(self, simd::MAX_S);
                self.v(simd::ADD_SAT);
                self.set_v(d);
                self.clear(&[CARRY, NOT_EQUAL]);
            }
            0x11 => {
                // What is taken away, with the carry: held, and not.
                for (k, op) in [(0, simd::SUB_SAT), (1, simd::SUB)] {
                    self.gt();
                    self.flag(CARRY);
                    self.v(op);
                    self.xs(k);
                }
                self.gs();
                self.xg(1);
                self.v(simd::SUB);
                self.set_v(ACC + LOW);
                self.gs();
                self.xg(0);
                self.v(simd::SUB_SAT);
                self.xg(0);
                self.xg(1);
                self.v(simd::GT_S);
                self.v(simd::ADD_SAT);
                self.set_v(d);
                self.clear(&[CARRY, NOT_EQUAL]);
            }
            0x13 => {
                self.gs();
                self.shift(simd::SHR_S, 15);
                self.xs(0);
                self.gs();
                self.zero();
                self.v(simd::NE);
                self.gt();
                self.v(simd::AND);
                self.xg(0);
                self.v(simd::XOR);
                self.xs(1);
                self.xg(1);
                self.xg(0);
                self.v(simd::SUB);
                self.set_v(ACC + LOW);
                self.xg(1);
                self.xg(0);
                self.v(simd::SUB_SAT);
                self.set_v(d);
            }
            0x14 => {
                both(self, simd::ADD);
                self.result_low(d);
                self.get_v(ACC + LOW);
                self.gs();
                self.v(simd::LT_U);
                self.set_v(FLAG + CARRY);
                self.clear(&[NOT_EQUAL]);
            }
            0x15 => {
                both(self, simd::SUB);
                self.result_low(d);
                both(self, simd::LT_U);
                self.set_v(FLAG + CARRY);
                both(self, simd::NE);
                self.set_v(FLAG + NOT_EQUAL);
            }
            0x20..=0x23 => {
                match which {
                    0x21 => {
                        both(self, simd::EQ);
                        self.flag(NOT_EQUAL);
                        self.v(simd::AND_NOT);
                    }
                    0x22 => {
                        both(self, simd::NE);
                        self.flag(NOT_EQUAL);
                        self.v(simd::OR);
                    }
                    _ => {
                        both(self, simd::EQ);
                        self.flag(CARRY);
                        self.flag(NOT_EQUAL);
                        self.v(simd::AND);
                        self.v(if which == 0x20 { simd::AND } else { simd::AND_NOT });
                        both(self, if which == 0x20 { simd::LT_S } else { simd::GT_S });
                        self.v(simd::OR);
                    }
                }
                self.set_v(FLAG + LESS);
                self.gs();
                self.gt();
                self.flag(LESS);
                self.v(simd::BITSELECT);
                self.result_low(d);
                self.clear(&[GREATER, CARRY, NOT_EQUAL]);
            }
            0x24 => self.clip_low(d),
            0x25 | 0x26 => self.clip_high(d, which == 0x26),
            0x27 => {
                self.gs();
                self.gt();
                self.flag(LESS);
                self.v(simd::BITSELECT);
                self.result_low(d);
                self.clear(&[CARRY, NOT_EQUAL]);
            }
            0x28..=0x2D => {
                both(self, [simd::AND, simd::OR, simd::XOR][(which as usize - 0x28) / 2]);
                if which & 1 != 0 {
                    self.v(simd::NOT);
                }
                self.result_low(d);
            }
            0x33 => {
                let to = si & 7;
                let one: V = std::array::from_fn(|k| if k == to { 0xFFFF } else { 0 });
                self.gt();
                self.set_v(ACC + LOW);
                self.gt();
                self.get_v(d);
                self.c().v_const(one);
                self.v(simd::BITSELECT);
                self.set_v(d);
            }
            // What the others leave.
            _ => {
                both(self, simd::ADD);
                self.set_v(ACC + LOW);
                self.zero();
                self.set_v(d);
            }
        }
    }

    /// VCL.
    fn clip_low(&mut self, d: usize) {
        self.gs();
        self.gt();
        self.v(simd::ADD);
        self.xs(0);
        // Room 1: the sum is 0; 2: it did not go over.
        self.xg(0);
        self.zero();
        self.v(simd::EQ);
        self.xs(1);
        self.xg(0);
        self.gs();
        self.v(simd::LT_U);
        self.v(simd::NOT);
        self.xs(2);
        self.xg(1);
        self.xg(2);
        self.v(simd::OR);
        self.xg(1);
        self.xg(2);
        self.v(simd::AND);
        self.flag(EXTENSION);
        self.v(simd::BITSELECT);
        self.flag(LESS);
        self.flag(CARRY);
        self.flag(NOT_EQUAL);
        self.v(simd::AND_NOT);
        self.v(simd::BITSELECT);
        self.set_v(FLAG + LESS);
        self.flag(GREATER);
        self.gs();
        self.gt();
        self.v(simd::LT_U);
        self.v(simd::NOT);
        self.flag(CARRY);
        self.flag(NOT_EQUAL);
        self.v(simd::OR);
        self.v(simd::BITSELECT);
        self.set_v(FLAG + GREATER);
        self.zero();
        self.gt();
        self.v(simd::SUB);
        self.gs();
        self.flag(LESS);
        self.v(simd::BITSELECT);
        self.gt();
        self.gs();
        self.flag(GREATER);
        self.v(simd::BITSELECT);
        self.flag(CARRY);
        self.v(simd::BITSELECT);
        self.result_low(d);
        self.clear(&[CARRY, NOT_EQUAL, EXTENSION]);
    }

    /// VCH; or VCR, for numbers by their complements.
    fn clip_high(&mut self, d: usize, complements: bool) {
        // Room 0: their signs differ; 1: their sum; 2: the second is
        // negative.
        self.gs();
        self.gt();
        self.v(simd::XOR);
        self.shift(simd::SHR_S, 15);
        self.xs(0);
        self.gs();
        self.gt();
        self.v(simd::ADD);
        self.xs(1);
        self.gt();
        self.shift(simd::SHR_S, 15);
        self.xs(2);
        self.xg(1);
        if complements {
            self.shift(simd::SHR_S, 15);
        } else {
            self.zero();
            self.v(simd::GT_S);
            self.v(simd::NOT);
        }
        self.xg(2);
        self.xg(0);
        self.v(simd::BITSELECT);
        self.set_v(FLAG + LESS);
        self.xg(2);
        self.gs();
        self.gt();
        self.v(simd::LT_S);
        self.v(simd::NOT);
        self.xg(0);
        self.v(simd::BITSELECT);
        self.set_v(FLAG + GREATER);
        // What the second becomes where it is taken.
        if complements {
            self.gt();
            self.v(simd::NOT);
        } else {
            self.zero();
            self.gt();
            self.v(simd::SUB);
        }
        self.gs();
        self.flag(LESS);
        self.v(simd::BITSELECT);
        self.gt();
        self.gs();
        self.flag(GREATER);
        self.v(simd::BITSELECT);
        self.xg(0);
        self.v(simd::BITSELECT);
        self.result_low(d);
        if complements {
            return self.clear(&[CARRY, NOT_EQUAL, EXTENSION]);
        }
        self.xg(0);
        self.set_v(FLAG + CARRY);
        // The first is the second's complement.
        self.gs();
        self.gt();
        self.v(simd::NOT);
        self.v(simd::EQ);
        self.xs(3);
        self.xg(1);
        self.zero();
        self.v(simd::NE);
        self.gs();
        self.gt();
        self.v(simd::NE);
        self.xg(0);
        self.v(simd::BITSELECT);
        self.xg(3);
        self.v(simd::AND_NOT);
        self.set_v(FLAG + NOT_EQUAL);
        self.xg(3);
        self.xg(0);
        self.v(simd::AND);
        self.set_v(FLAG + EXTENSION);
    }
}
