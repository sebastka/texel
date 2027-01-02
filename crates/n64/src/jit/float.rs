//! Coprocessor 1's instructions in a block, rounding as usual.
//!
//! The host's arithmetic is the console's as long as nothing is wrong with
//! the numbers: neither those given nor the result too small (subnormal),
//! too large or none at all. That is looked at after the operation; the
//! interpreter does it again where something is. Registers stay in memory.

use super::block::{Emit, Place};
use super::emit::{Code, F32, F64, More, op, op2};
use crate::cpu::Cpu;
use crate::cpu::fpu::{ADD, CAUSES, CONDITION, DIV_D, DIV_S, MUL_D, MUL_S};
use std::mem::offset_of;

/// What is known of the coprocessor while a block is written.
#[derive(Clone, Copy, Default)]
pub struct Floats {
    /// The last operation's causes are none, which FCSR does not say yet.
    /// (An operation the interpreter found causes for ends the block.)
    clear: bool,
}

impl Floats {
    pub fn stored(&mut self) {
        self.clear = false;
    }
}

const CPU: u32 = 0;
const FCSR: u32 = offset_of!(Cpu, fcsr) as u32;

/// The instructions of a kind of number.
struct Kind {
    double: bool,
    load: u8,
    store: u8,
    align: u32,
    ty: u8,
    abs: u8,
    add: u8,
    eq: u8,
}

const SINGLE: Kind = Kind {
    double: false,
    load: op2::F32_LOAD,
    store: op2::F32_STORE,
    align: 2,
    ty: F32,
    abs: op2::F32_ABS,
    add: op2::F32_ADD,
    eq: op2::F32_EQ,
};
const DOUBLE: Kind = Kind {
    double: true,
    load: op2::F64_LOAD,
    store: op2::F64_STORE,
    align: 3,
    ty: F64,
    abs: op2::F64_ABS,
    add: op2::F64_ADD,
    eq: op2::F64_EQ,
};

impl Kind {
    // (Comparisons follow one another: equal, not, less, more, less or
    // equal.)
    fn ne(&self) -> u8 {
        self.eq + 1
    }
    fn lt(&self) -> u8 {
        self.eq + 2
    }
    fn le(&self) -> u8 {
        self.eq + 4
    }
    /// After `abs`: negated, up, down, towards zero, to the nearest, root.
    fn unary(&self, which: u8) -> u8 {
        self.abs + which
    }
    fn constant(&self, c: &mut Code, single: f32, double: f64) {
        if self.double {
            c.f64_const(double);
        } else {
            c.f32_const(single);
        }
    }
    fn smallest(&self, c: &mut Code) {
        self.constant(c, f32::MIN_POSITIVE, f64::MIN_POSITIVE);
    }
    fn largest(&self, c: &mut Code) {
        self.constant(c, f32::MAX, f64::MAX);
    }
    fn zero(&self, c: &mut Code) {
        self.constant(c, 0.0, 0.0);
    }
}

impl Emit<'_> {
    fn whole(&self, r: u32) -> u32 {
        let r = if self.wide { r } else { r & !1 };
        offset_of!(Cpu, fpr) as u32 + 8 * r
    }

    fn word_of(&self, r: u32) -> u32 {
        self.whole(r) + if self.wide { 0 } else { 4 * (r & 1) }
    }

    pub fn store_floats(&mut self) {
        if self.state.floats.clear {
            self.c()
                .local_get(CPU)
                .local_get(CPU)
                .mem(op::I32_LOAD, 2, FCSR)
                .i32_const(!CAUSES as i32)
                .op(op::I32_AND)
                .mem(op::I32_STORE, 2, FCSR);
        }
    }

    pub fn get_condition(&mut self) {
        self.c()
            .local_get(CPU)
            .mem(op::I32_LOAD, 2, FCSR)
            .i32_const(CONDITION as i32)
            .op(op::I32_AND)
            .i32_const(0)
            .op(op::I32_NE);
    }

    /// Leaves it to the interpreter if what is on the stack is not 0.
    fn unless(&mut self, i: u32, place: Place, time: u64) {
        self.c().hint(false).if_();
        self.exec(i, place, time as u32, false);
        self.c().op(op::ELSE);
    }

    /// Whether `v` is too small, and not zero.
    fn small(&mut self, k: &Kind, v: u32) {
        self.c().local_get(v).op(k.abs);
        k.smallest(self.c());
        self.c().op(k.lt()).local_get(v);
        k.zero(self.c());
        self.c().op(k.ne()).op(op::I32_AND);
    }

    /// Whether `v` is infinite, or no number.
    fn beyond(&mut self, k: &Kind, v: u32) {
        self.c().local_get(v).op(k.abs);
        k.largest(self.c());
        self.c().op(k.le()).op(op::I32_EQZ);
    }

    fn operand(&mut self, k: &Kind, offset: u32) -> u32 {
        let v = self.f.local(k.ty);
        self.c().local_get(CPU).mem(k.load, k.align, offset).local_set(v);
        v
    }

    /// `v` is the result: a single's upper half is 0.
    fn result(&mut self, k: &Kind, i: u32, v: u32) {
        let to = self.whole(i >> 6 & 31);
        self.c().local_get(CPU).local_get(v).mem(k.store, k.align, to);
        if !k.double {
            self.c().local_get(CPU).i32_const(0).mem(op::I32_STORE, 2, to + 4);
        }
    }

    pub fn float(&mut self, i: u32, place: Place) -> bool {
        match i >> 26 {
            0x11 => self.cop1(i, place),
            _ => {
                self.float_memory(i, place);
                true
            }
        }
    }

    fn float_memory(&mut self, i: u32, place: Place) {
        let t = i >> 16 & 31;
        let (double, store) = (i >> 28 & 1 != 0 && i >> 26 & 4 != 0, i >> 29 & 1 != 0);
        let store = store && matches!(i >> 26, 0x39 | 0x3D);
        let (align, load, put, offset) = if double {
            (3, op::I64_LOAD, op::I64_STORE, self.whole(t))
        } else {
            (2, op::I32_LOAD, op::I32_STORE, self.word_of(t))
        };
        self.address(i, place);
        let (read, write, ram) = self.tables();
        self.look_up(if store { write } else { read }, (1 << align) - 1);
        self.unless(i, place, 0);
        let turn = |e: &mut Self| {
            if double {
                e.c().i64_const(32).op(op2::I64_ROTL);
            }
        };
        if store {
            self.host(0);
            self.c().local_get(CPU).mem(load, align, offset);
            turn(self);
            self.c().mem(put, align, ram);
        } else {
            self.c().local_get(CPU);
            self.host(0);
            self.c().mem(load, align, ram);
            turn(self);
            self.c().mem(put, align, offset);
        }
        self.c().op(op::END);
    }

    fn cop1(&mut self, i: u32, place: Place) -> bool {
        let (t, s) = ((i >> 16 & 31) as usize, i >> 11 & 31);
        match i >> 21 & 31 {
            0x00 => {
                let from = self.word_of(s);
                self.c().local_get(CPU).mem(op::I64_LOAD32_S, 2, from);
                self.set(t, true);
            }
            0x01 => {
                let from = self.whole(s);
                self.c().local_get(CPU).mem(op::I64_LOAD, 3, from);
                self.set(t, false);
            }
            0x02 if s == 31 => {
                self.store_floats();
                self.state.floats.clear = false;
                self.c().local_get(CPU).mem(op::I64_LOAD32_S, 2, FCSR);
                self.set(t, true);
            }
            0x04 => {
                let to = self.word_of(s);
                self.c().local_get(CPU);
                self.get32(t);
                self.c().mem(op::I32_STORE, 2, to);
            }
            0x05 => {
                let to = self.whole(s);
                self.c().local_get(CPU);
                self.get(t);
                self.c().mem(op::I64_STORE, 3, to);
            }
            0x10 => return self.arithmetic(&SINGLE, i, place),
            0x11 => return self.arithmetic(&DOUBLE, i, place),
            0x14 if matches!(i & 0x3F, 0x20 | 0x21) => {
                let k = if i & 1 == 0 { SINGLE } else { DOUBLE };
                let from = self.whole(s);
                let v = self.f.local(k.ty);
                self.c().local_get(CPU).mem(op::I32_LOAD, 2, from);
                self.c()
                    .op(if k.double {
                        op2::F64_CONVERT_I32_S
                    } else {
                        op2::F32_CONVERT_I32_S
                    })
                    .local_set(v);
                self.result(&k, i, v);
                self.state.floats.clear = true;
            }
            _ => return false,
        }
        true
    }

    fn arithmetic(&mut self, k: &Kind, i: u32, place: Place) -> bool {
        let (t, s) = (i >> 16 & 31, i >> 11 & 31);
        let first = self.whole(s);
        let second = if k.double { self.whole(t) } else { self.word_of(t) };
        let which = (i & 0x3F) as u8;
        match which {
            0..=3 => {
                let time = match (which, k.double) {
                    (0 | 1, _) => ADD,
                    (2, false) => MUL_S,
                    (2, true) => MUL_D,
                    (_, false) => DIV_S,
                    (_, true) => DIV_D,
                };
                self.few_waiting();
                let (a, b) = (self.operand(k, first), self.operand(k, second));
                let r = self.f.local(k.ty);
                self.c().local_get(a).local_get(b).op(k.add + which).local_set(r);
                self.beyond(k, r);
                self.small(k, a);
                self.c().op(op::I32_OR);
                self.small(k, b);
                self.c().op(op::I32_OR);
                // Too small a result; zero is right from zeros, or as a sum.
                self.c().local_get(r).op(k.abs);
                k.smallest(self.c());
                self.c().op(k.lt());
                let zero_from: &[u32] = match which {
                    0 | 1 => &[r],
                    2 => &[a, b],
                    _ => &[a],
                };
                for &v in zero_from {
                    self.c().local_get(v);
                    k.zero(self.c());
                    self.c().op(k.ne()).op(op::I32_AND);
                }
                self.c().op(op::I32_OR);
                self.unless(i, place, time);
                self.result(k, i, r);
                self.c().op(op::END);
                self.state.cycles += time as u32;
            }
            4 => {
                let time = if k.double { DIV_D } else { DIV_S };
                self.few_waiting();
                let a = self.operand(k, first);
                let r = self.f.local(k.ty);
                self.c().local_get(a).op(k.unary(6)).local_set(r);
                self.beyond(k, r);
                self.small(k, a);
                self.c().op(op::I32_OR);
                self.unless(i, place, time);
                self.result(k, i, r);
                self.c().op(op::END);
                self.state.cycles += time as u32;
            }
            5 | 7 => {
                self.few_waiting();
                let a = self.operand(k, first);
                self.small(k, a);
                self.c().local_get(a).local_get(a).op(k.ne()).op(op::I32_OR);
                self.unless(i, place, 0);
                self.c()
                    .local_get(a)
                    .op(if which == 5 { k.abs } else { k.unary(1) })
                    .local_set(a);
                self.result(k, i, a);
                self.c().op(op::END);
            }
            6 => {
                // (The whole register, and no operation.)
                let to = self.whole(i >> 6 & 31);
                self.c()
                    .local_get(CPU)
                    .local_get(CPU)
                    .mem(op::I64_LOAD, 3, first)
                    .mem(op::I64_STORE, 3, to);
                return true;
            }
            0x08..=0x0F | 0x24 | 0x25 => {
                let long = matches!(which, 8..=0xB | 0x25);
                // To the nearest, towards zero, up, down.
                let round = match which {
                    0x24 | 0x25 => 5,
                    w => [5, 4, 2, 3][usize::from(w & 3)],
                };
                self.few_waiting();
                let a = self.operand(k, first);
                let whole = self.f.local(k.ty);
                self.small(k, a);
                self.c().local_get(a).op(k.unary(round)).local_tee(whole).op(k.abs);
                if long {
                    k.constant(self.c(), 9_007_199_254_740_992.0, 9_007_199_254_740_992.0);
                } else {
                    k.constant(self.c(), 2_147_483_648.0, 2_147_483_648.0);
                }
                self.c().op(k.lt()).op(op::I32_EQZ).op(op::I32_OR);
                self.unless(i, place, 0);
                let to = self.whole(i >> 6 & 31);
                self.c().local_get(CPU).local_get(whole);
                let from = if k.double {
                    op2::I32_TRUNC_SAT_F64_S
                } else {
                    op2::I32_TRUNC_SAT_F32_S
                };
                self.c().trunc_sat(from + if long { 4 } else { 0 });
                if !long {
                    self.c().op(op::I64_EXTEND_I32_U);
                }
                self.c().mem(op::I64_STORE, 3, to).op(op::END);
            }
            0x21 if !k.double => {
                self.few_waiting();
                let a = self.operand(k, first);
                let r = self.f.local(F64);
                self.small(k, a);
                self.c().local_get(a).local_get(a).op(k.ne()).op(op::I32_OR);
                self.unless(i, place, 0);
                self.c().local_get(a).op(op2::F64_PROMOTE_F32).local_set(r);
                self.result(&DOUBLE, i, r);
                self.c().op(op::END);
            }
            0x20 if k.double => {
                self.few_waiting();
                let a = self.operand(k, first);
                let r = self.f.local(F32);
                self.c().local_get(a).op(op2::F32_DEMOTE_F64).local_set(r);
                self.beyond(&SINGLE, r);
                self.c().local_get(r).op(SINGLE.abs);
                SINGLE.smallest(self.c());
                self.c().op(SINGLE.lt()).local_get(a);
                k.zero(self.c());
                self.c().op(k.ne()).op(op::I32_AND).op(op::I32_OR);
                self.unless(i, place, 0);
                self.result(&SINGLE, i, r);
                self.c().op(op::END);
            }
            0x30..=0x3F => {
                self.few_waiting();
                let (a, b) = (self.operand(k, first), self.operand(k, second));
                self.c().local_get(a).local_get(a).op(k.ne());
                self.c().local_get(b).local_get(b).op(k.ne()).op(op::I32_OR);
                self.unless(i, place, 0);
                self.c()
                    .local_get(CPU)
                    .local_get(CPU)
                    .mem(op::I32_LOAD, 2, FCSR)
                    .i32_const(!(CAUSES | CONDITION) as i32)
                    .op(op::I32_AND);
                let test = match which & 6 {
                    0 => None,
                    2 => Some(k.eq),
                    4 => Some(k.lt()),
                    _ => Some(k.le()),
                };
                if let Some(test) = test {
                    self.c()
                        .local_get(a)
                        .local_get(b)
                        .op(test)
                        .i32_const(CONDITION.trailing_zeros() as i32)
                        .op(op::I32_SHL)
                        .op(op::I32_OR);
                }
                self.c().mem(op::I32_STORE, 2, FCSR).op(op::END);
                self.state.floats.clear = false;
                return true;
            }
            _ => return false,
        }
        self.state.floats.clear = true;
        true
    }
}
