//! The instructions of 32 bits.

use crate::bus::Bus;
use crate::cpu::{C, Cpu, IRQ_OFF, V};

/// The barrel shifter with an amount in the instruction: the value, and the
/// carry out of it.
#[inline(always)]
fn shift_fixed(kind: u32, v: u32, by: u32, carry: u32) -> (u32, u32) {
    match (kind & 3, by) {
        (0, 0) => (v, carry),
        (0, _) => (v << by, v >> (32 - by) & 1),
        // (0 stands for 32, and for a rotation through the carry.)
        (1, 0) => (0, v >> 31),
        (1, _) => (v >> by, v >> (by - 1) & 1),
        (2, 0) => ((v as i32 >> 31) as u32, v >> 31),
        (2, _) => ((v as i32 >> by) as u32, v >> (by - 1) & 1),
        (_, 0) => (v >> 1 | carry << 31, v & 1),
        (_, _) => (v.rotate_right(by), v >> (by - 1) & 1),
    }
}

/// With an amount from a register, 0 to 255.
#[inline(always)]
pub fn shift_by(kind: u32, v: u32, by: u32, carry: u32) -> (u32, u32) {
    if by == 0 {
        return (v, carry);
    }
    match (kind & 3, by) {
        (0, 1..=31) => (v << by, v >> (32 - by) & 1),
        (0, 32) => (0, v & 1),
        (0, _) | (1, 33..) => (0, 0),
        (1, 1..=31) => (v >> by, v >> (by - 1) & 1),
        (1, _) => (0, v >> 31),
        (2, 1..=31) => ((v as i32 >> by) as u32, v >> (by - 1) & 1),
        (2, _) => ((v as i32 >> 31) as u32, v >> 31),
        (_, _) if by & 31 == 0 => (v, v >> 31),
        (_, _) => (v.rotate_right(by & 31), v >> ((by & 31) - 1) & 1),
    }
}

/// The cycles a multiplication takes, by the bytes of `v` that are not all
/// sign.
pub fn multiply_cycles(v: u32, signed: bool) -> u32 {
    let v = if signed { v ^ (v as i32 >> 31) as u32 } else { v };
    match v {
        0..=0xFF => 1,
        0x100..=0xFFFF => 2,
        0x1_0000..=0xFF_FFFF => 3,
        _ => 4,
    }
}

impl Cpu {
    pub fn arm(&mut self, bus: &mut Bus, op: u32) {
        match op >> 25 & 7 {
            0 if op & 0x90 == 0x90 => {
                if op & 0x60 != 0 {
                    self.transfer_half(bus, op);
                } else if op & 0x0180_0000 == 0 {
                    self.multiply(bus, op);
                } else if op & 0x0180_0000 == 0x0080_0000 {
                    self.multiply_long(bus, op);
                } else {
                    self.swap(bus, op);
                }
            }
            0 if op & 0x0190_0000 == 0x0100_0000 => self.special(bus, op),
            0 if op & 0x10 == 0 => {
                let v = self.r[op as usize & 15];
                let (b, carry) = shift_fixed(op >> 5, v, op >> 7 & 31, self.carry());
                self.compute(bus, op, self.r[op as usize >> 16 & 15], b, carry);
            }
            0 => {
                // The amount is read first, and R15 then is one further.
                let by = self.r[op as usize >> 8 & 15] & 0xFF;
                bus.idle(1);
                self.follows = false;
                let late = |i: u32| self.r[i as usize & 15].wrapping_add(if i & 15 == 15 { 4 } else { 0 });
                let (b, carry) = shift_by(op >> 5, late(op), by, self.carry());
                self.compute(bus, op, late(op >> 16), b, carry);
            }
            1 if op & 0x0190_0000 == 0x0100_0000 => {
                // (No writing to the status: nothing known.)
                if op & 0x0020_0000 != 0 {
                    self.write_status(op, (op & 0xFF).rotate_right(op >> 7 & 30));
                }
            }
            1 => {
                let by = op >> 7 & 30;
                let b = (op & 0xFF).rotate_right(by);
                let carry = if by == 0 { self.carry() } else { b >> 31 };
                self.compute(bus, op, self.r[op as usize >> 16 & 15], b, carry);
            }
            2 => self.transfer(bus, op, op & 0xFFF),
            3 if op & 0x10 != 0 => self.call(bus, false),
            3 => {
                let by = shift_fixed(op >> 5, self.r[op as usize & 15], op >> 7 & 31, self.carry()).0;
                self.transfer(bus, op, by);
            }
            4 => self.transfer_many(bus, op),
            5 => {
                let to = self.r[15].wrapping_add(((op << 8) as i32 >> 6) as u32);
                if op & 0x0100_0000 != 0 {
                    self.r[14] = self.r[15].wrapping_sub(4);
                }
                self.branch(bus, to);
                if op & 0x0180_0000 == 0x0080_0000 && op as u8 > 0xE0 {
                    self.waits(bus, to);
                }
            }
            7 if op & 0x0100_0000 != 0 => self.call(bus, true),
            _ => self.coprocessor(bus, op),
        }
    }

    /// There are none but the debugger's, which answers MRC with the bus.
    fn coprocessor(&mut self, bus: &mut Bus, op: u32) {
        if op & 0x0F10_0F10 == 0x0E10_0E10 {
            bus.idle(2);
            self.follows = false;
            let v = bus.pipe[1];
            if op >> 12 & 15 == 15 {
                self.flags = v & 0xF000_0000;
            } else {
                self.r[op as usize >> 12 & 15] = v;
            }
        } else if op & 0x0F10_0F10 != 0x0E00_0E10 {
            self.call(bus, false);
        }
    }

    /// The 16 operations of the arithmetic unit.
    #[inline(always)]
    fn compute(&mut self, bus: &mut Bus, op: u32, a: u32, b: u32, shifted: u32) {
        let what = op >> 21 & 15;
        let to = op as usize >> 12 & 15;
        let flags = self.flags;
        let set = op & 0x0010_0000 != 0;
        let carry = self.carry();
        let logic = |cpu: &mut Self, v: u32| {
            if set {
                cpu.flags = cpu.flags & V | shifted << 29 | v & crate::cpu::N | u32::from(v == 0) << 30;
            }
            v
        };
        let v = match what {
            0 | 8 => logic(self, a & b),
            1 | 9 => logic(self, a ^ b),
            2 | 10 => self.add(a, !b, 1),
            3 => self.add(b, !a, 1),
            4 | 11 => self.add(a, b, 0),
            5 => self.add(a, b, carry),
            6 => self.add(a, !b, carry),
            7 => self.add(b, !a, carry),
            12 => logic(self, a | b),
            13 => logic(self, b),
            14 => logic(self, a & !b),
            _ => logic(self, !b),
        };
        if !set {
            self.flags = flags;
        }
        if what & 12 == 8 {
            // (Comparisons with R15 as a result bring SPSR back.)
            if to == 15 {
                self.set_cpsr(self.spsr());
            }
            return;
        }
        if to == 15 {
            if set {
                self.set_cpsr(self.spsr());
            }
            self.branch(bus, v);
        } else {
            self.r[to] = v;
        }
    }

    fn special(&mut self, bus: &mut Bus, op: u32) {
        let from = self.r[op as usize & 15];
        if op & 0x0FFF_FFF0 == 0x012F_FF10 {
            self.thumb = from & 1 != 0;
            self.branch(bus, from);
        } else if op & 0xF0 != 0 {
            self.call(bus, false);
        } else if op & 0x0020_0000 != 0 {
            self.write_status(op, from);
        } else {
            let v = if op & 0x0040_0000 != 0 {
                self.spsr()
            } else {
                self.cpsr()
            };
            let to = op as usize >> 12 & 15;
            if to != 15 {
                self.r[to] = v;
            }
        }
    }

    fn write_status(&mut self, op: u32, v: u32) {
        let mut mask = 0;
        for (bit, part) in [(16, 0xFF), (17, 0xFF00), (18, 0xFF_0000), (19, 0xFF00_0000)] {
            if op >> bit & 1 != 0 {
                mask |= part;
            }
        }
        if op & 0x0040_0000 != 0 {
            self.set_spsr(self.spsr() & !mask | v & mask);
            return;
        }
        // (The user's mode changes the flags only. The instruction set is
        // not changed this way.)
        mask &= if self.control & 0x1F == crate::cpu::mode::USER {
            0xF000_0000
        } else {
            0xF000_00DF
        };
        let thumb = self.thumb;
        self.set_cpsr(self.cpsr() & !mask | v & mask);
        self.thumb = thumb;
    }

    fn multiply(&mut self, bus: &mut Bus, op: u32) {
        let (a, by) = (self.r[op as usize & 15], self.r[op as usize >> 8 & 15]);
        let accumulate = op & 0x0020_0000 != 0;
        let more = if accumulate { self.r[op as usize >> 12 & 15] } else { 0 };
        bus.idle(multiply_cycles(by, true) + u32::from(accumulate));
        self.follows = false;
        let v = a.wrapping_mul(by).wrapping_add(more);
        if op & 0x0010_0000 != 0 {
            self.set_nz(v);
            self.flags = self.flags & !C | crate::multiply::carry(a, by, more) << 29;
        }
        let to = op as usize >> 16 & 15;
        if to != 15 {
            self.r[to] = v;
        }
    }

    fn multiply_long(&mut self, bus: &mut Bus, op: u32) {
        let (a, by) = (self.r[op as usize & 15], self.r[op as usize >> 8 & 15]);
        let (low, high) = (op as usize >> 12 & 15, op as usize >> 16 & 15);
        let signed = op & 0x0040_0000 != 0;
        let accumulate = op & 0x0020_0000 != 0;
        bus.idle(multiply_cycles(by, signed) + 1 + u32::from(accumulate));
        self.follows = false;
        let product = if signed {
            (i64::from(a as i32) * i64::from(by as i32)) as u64
        } else {
            u64::from(a) * u64::from(by)
        };
        let more = if accumulate {
            u64::from(self.r[high]) << 32 | u64::from(self.r[low])
        } else {
            0
        };
        let v = product.wrapping_add(more);
        if op & 0x0010_0000 != 0 {
            self.set_nz_long(v);
            self.flags = self.flags & !C | crate::multiply::carry_long(a, by, more, signed) << 29;
        }
        if low != 15 {
            self.r[low] = v as u32;
        }
        if high != 15 {
            self.r[high] = (v >> 32) as u32;
        }
    }

    fn swap(&mut self, bus: &mut Bus, op: u32) {
        let at = self.r[op as usize >> 16 & 15];
        let v = self.r[op as usize & 15];
        self.follows = false;
        let old = if op & 0x0040_0000 != 0 {
            let old = bus.read8(at, false);
            bus.write8(at, v as u8, false);
            old
        } else {
            let old = bus.read32(at, false).rotate_right(8 * (at & 3));
            bus.write32(at, v, false);
            old
        };
        bus.idle(1);
        let to = op as usize >> 12 & 15;
        if to != 15 {
            self.r[to] = old;
        }
    }

    /// What a store of register `i` gives.
    fn stored(&self, i: usize) -> u32 {
        self.r[i].wrapping_add(if i == 15 { 4 } else { 0 })
    }

    /// Loads register `i`, which may be a branch.
    fn loaded(&mut self, bus: &mut Bus, i: usize, v: u32) {
        if i == 15 {
            self.branch(bus, v);
        } else {
            self.r[i] = v;
        }
    }

    /// LDR, STR, by words or bytes.
    fn transfer(&mut self, bus: &mut Bus, op: u32, by: u32) {
        let (base, i) = (op as usize >> 16 & 15, op as usize >> 12 & 15);
        let from = self.r[base];
        let moved = if op & 0x0080_0000 != 0 {
            from.wrapping_add(by)
        } else {
            from.wrapping_sub(by)
        };
        let before = op & 0x0100_0000 != 0;
        let at = if before { moved } else { from };
        let keep = !before || op & 0x0020_0000 != 0;
        let byte = op & 0x0040_0000 != 0;
        self.follows = false;
        if op & 0x0010_0000 != 0 {
            let v = if byte {
                bus.read8(at, false)
            } else {
                bus.read32(at, false).rotate_right(8 * (at & 3))
            };
            if keep && base != 15 {
                self.r[base] = moved;
            }
            bus.idle(1);
            self.loaded(bus, i, v);
        } else {
            let v = self.stored(i);
            if byte {
                bus.write8(at, v as u8, false);
            } else {
                bus.write32(at, v, false);
            }
            if keep && base != 15 {
                self.r[base] = moved;
            }
        }
    }

    /// By halves, or signed.
    fn transfer_half(&mut self, bus: &mut Bus, op: u32) {
        let (base, i) = (op as usize >> 16 & 15, op as usize >> 12 & 15);
        let from = self.r[base];
        let by = if op & 0x0040_0000 != 0 {
            op >> 4 & 0xF0 | op & 15
        } else {
            self.r[op as usize & 15]
        };
        let moved = if op & 0x0080_0000 != 0 {
            from.wrapping_add(by)
        } else {
            from.wrapping_sub(by)
        };
        let before = op & 0x0100_0000 != 0;
        let at = if before { moved } else { from };
        let keep = !before || op & 0x0020_0000 != 0;
        self.follows = false;
        if op & 0x0010_0000 != 0 {
            let v = match op >> 5 & 3 {
                1 => load_half(bus, at),
                2 => bus.read8(at, false) as i8 as u32,
                _ => load_signed_half(bus, at),
            };
            if keep && base != 15 {
                self.r[base] = moved;
            }
            bus.idle(1);
            self.loaded(bus, i, v);
        } else {
            // (The doubles of later processors do nothing here.)
            if op >> 5 & 3 == 1 {
                bus.write16(at, self.stored(i) as u16, false);
            }
            if keep && base != 15 {
                self.r[base] = moved;
            }
        }
    }

    /// After a load of the user's registers, the next instruction still
    /// reads them together with the mode's own, as the chip does. It is run
    /// here. True: it was such a load too.
    fn with_both_banks(&mut self, bus: &mut Bus) -> bool {
        let op = bus.pipe[0];
        let (kind, multiplies) = (op >> 25 & 7, op & 0x0F00_00F0 == 0x90);
        // (Not those that go to another mode.)
        let goes = match kind {
            0 if op & 0x01B0_00F0 == 0x0120_0000 => true,
            0 | 1 => op & 0x0010_F000 == 0x0010_F000 || op & 0x0FB0_F000 == 0x0320_F000,
            4 => op & 0x0050_8000 == 0x0050_8000,
            6 | 7 => true,
            _ => false,
        };
        if goes || bus.irq.line && self.control & IRQ_OFF == 0 {
            return false;
        }
        let one = |at: u32| 1 << (op >> at & 15);
        // Only the first cycle does: what is read later is right.
        let (loads, swaps) = (op & 0x0010_0000 != 0, op & 0x0FB0_0FF0 == 0x0100_0090);
        let late = match kind {
            0 if swaps => one(0),
            0 if multiplies && op & 0x0020_0000 != 0 => one(0) | one(8),
            0 if multiplies => 0,
            0 if op & 0x90 == 0x90 => u32::from(!loads) * one(12),
            0 if op & 0x10 != 0 && op & 0x0190_0000 != 0x0100_0000 => one(0) | one(16),
            2 | 3 if !loads => one(12),
            4 if !loads => op & 0xFFFF & !one(16),
            _ => 0,
        };
        let writes = match kind {
            _ if !self.holds(op >> 28) => 0,
            0 if multiplies => one(16) | (u32::from(op & 0x0080_0000 != 0) * one(12)),
            0 if swaps => one(12),
            0 if op & 0x90 == 0x90 => u32::from(loads) * one(12),
            0 | 1 if op & 0x0180_0000 != 0x0100_0000 || !loads => one(12),
            2 | 3 if loads => one(12),
            4 if loads && op & 0x0040_0000 == 0 => op & 0xFFFF,
            _ => 0,
        };
        let mut own = [0; 7];
        own.copy_from_slice(&self.r[8..15]);
        let mut both = own;
        self.as_user(|cpu| both.iter_mut().zip(&cpu.r[8..15]).for_each(|(b, u)| *b |= u));
        for i in (0..7).filter(|i| late >> (8 + i) & 1 != 0) {
            both[i] = own[i];
        }
        self.r[8..15].copy_from_slice(&both);
        self.r[15] = self.r[15].wrapping_add(4);
        bus.pipe[0] = bus.pipe[1];
        bus.pipe[1] = bus.fetch32(self.r[15], std::mem::replace(&mut self.follows, true));
        let again = kind == 4 && op & 0x0050_0000 == 0x0050_0000 && self.holds(op >> 28);
        if again {
            self.load_user(bus, op);
        } else if self.holds(op >> 28) {
            self.arm(bus, op);
        }
        for i in 0..7 {
            if self.r[8 + i] == both[i] && writes >> (8 + i) & 1 == 0 {
                self.r[8 + i] = own[i];
            }
        }
        again
    }

    /// Loads the user's registers, in another mode.
    fn load_user(&mut self, bus: &mut Bus, op: u32) {
        let base = op as usize >> 16 & 15;
        let (list, at, moved) = self.places(op);
        self.follows = false;
        self.as_user(|cpu| cpu.move_many(bus, list, at, true, None));
        bus.idle(1);
        if op & 0x0020_0000 != 0 && base != 15 && list >> base & 1 == 0 {
            self.r[base] = moved;
        }
    }

    /// Of a transfer of many: which registers, where the lowest goes, and
    /// what the base is after.
    fn places(&self, op: u32) -> (u32, u32, u32) {
        let (before, up) = (op & 0x0100_0000 != 0, op & 0x0080_0000 != 0);
        let from = self.r[op as usize >> 16 & 15];
        // (An empty list moves R15, and the base as 16 would.)
        let list = if op & 0xFFFF == 0 { 0x8000 } else { op & 0xFFFF };
        let bytes = if op & 0xFFFF == 0 { 64 } else { 4 * list.count_ones() };
        let moved = if up {
            from.wrapping_add(bytes)
        } else {
            from.wrapping_sub(bytes)
        };
        // The lowest register is at the lowest address, whatever the way.
        let mut at = if up { from } else { moved };
        if before == up {
            at = at.wrapping_add(4);
        }
        (list, at, moved)
    }

    fn transfer_many(&mut self, bus: &mut Bus, op: u32) {
        let base = op as usize >> 16 & 15;
        let (special, keep) = (op & 0x0040_0000 != 0, op & 0x0020_0000 != 0);
        let load = op & 0x0010_0000 != 0;
        let (list, at, moved) = self.places(op);
        self.follows = false;
        let user = special && !(load && list & 0x8000 != 0);
        if user && load {
            self.load_user(bus, op);
            // (A whole cartridge of such loads is no program.)
            for _ in 0..4 {
                if !self.with_both_banks(bus) {
                    break;
                }
            }
            return;
        }
        if user {
            self.as_user(|cpu| cpu.move_many(bus, list, at, false, None));
            if keep && base != 15 {
                self.r[base] = moved;
            }
            return;
        }
        if load {
            if keep && base != 15 {
                self.r[base] = moved;
            }
            self.move_many(bus, list, at, true, None);
            bus.idle(1);
            if list & 0x8000 != 0 {
                let to = self.r[15];
                if special {
                    self.set_cpsr(self.spsr());
                }
                self.branch(bus, to);
            }
        } else {
            self.move_many(bus, list, at, false, (keep && base != 15).then_some((base, moved)));
        }
    }

    /// `keep`: the base register and its new value, written after the first
    /// store.
    pub fn move_many(&mut self, bus: &mut Bus, list: u32, at: u32, load: bool, mut keep: Option<(usize, u32)>) {
        let (mut list, mut at, mut follows) = (list, at, false);
        while list != 0 {
            let i = list.trailing_zeros() as usize;
            list &= list - 1;
            if load {
                self.r[i] = bus.read32(at, follows);
            } else {
                let v = if self.thumb {
                    self.r[i].wrapping_add(if i == 15 { 2 } else { 0 })
                } else {
                    self.stored(i)
                };
                bus.write32(at, v, follows);
                if let Some((base, moved)) = keep.take() {
                    self.r[base] = moved;
                }
            }
            at = at.wrapping_add(4);
            follows = true;
        }
    }
}

/// Of an odd address, the half turned by a byte.
pub fn load_half(bus: &mut Bus, at: u32) -> u32 {
    bus.read16(at, false).rotate_right(8 * (at & 1))
}

/// Of an odd address, the byte there.
pub fn load_signed_half(bus: &mut Bus, at: u32) -> u32 {
    let v = bus.read16(at, false);
    if at & 1 == 0 {
        v as i16 as u32
    } else {
        (v >> 8) as i8 as u32
    }
}
