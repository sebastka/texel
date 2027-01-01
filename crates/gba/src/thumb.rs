//! The instructions of 16 bits.

use crate::arm::{load_half, load_signed_half, multiply_cycles, shift_by};
use crate::bus::Bus;
use crate::cpu::{C, Cpu, N, V};

impl Cpu {
    #[inline(always)]
    fn set_shifted(&mut self, v: u32, carry: u32) {
        self.flags = self.flags & V | carry << 29 | v & N | u32::from(v == 0) << 30;
    }

    #[inline(always)]
    pub fn thumb(&mut self, bus: &mut Bus, op: u32) {
        let (low, next, third) = (op as usize & 7, op as usize >> 3 & 7, op as usize >> 6 & 7);
        let chosen = op as usize >> 8 & 7;
        let byte = op & 0xFF;
        let five = op >> 6 & 31;
        match op >> 8 & 0xFF {
            0x00..=0x07 => {
                let v = self.r[next];
                let carry = if five == 0 { self.carry() } else { v >> (32 - five) & 1 };
                let v = v << five;
                self.r[low] = v;
                self.set_shifted(v, carry);
            }
            0x08..=0x0F => {
                let v = self.r[next];
                // (0 stands for 32.)
                let (v, carry) = if five == 0 {
                    (0, v >> 31)
                } else {
                    (v >> five, v >> (five - 1) & 1)
                };
                self.r[low] = v;
                self.set_shifted(v, carry);
            }
            0x10..=0x17 => {
                let v = self.r[next];
                let (v, carry) = if five == 0 {
                    ((v as i32 >> 31) as u32, v >> 31)
                } else {
                    ((v as i32 >> five) as u32, v >> (five - 1) & 1)
                };
                self.r[low] = v;
                self.set_shifted(v, carry);
            }
            0x18..=0x19 => self.r[low] = self.add(self.r[next], self.r[third], 0),
            0x1A..=0x1B => self.r[low] = self.add(self.r[next], !self.r[third], 1),
            0x1C..=0x1D => self.r[low] = self.add(self.r[next], third as u32, 0),
            0x1E..=0x1F => self.r[low] = self.add(self.r[next], !(third as u32), 1),
            0x20..=0x27 => {
                self.r[chosen] = byte;
                self.set_nz(byte);
            }
            0x28..=0x2F => _ = self.add(self.r[chosen], !byte, 1),
            0x30..=0x37 => self.r[chosen] = self.add(self.r[chosen], byte, 0),
            0x38..=0x3F => self.r[chosen] = self.add(self.r[chosen], !byte, 1),
            0x40..=0x43 => self.compute_low(bus, op),
            0x44..=0x47 => self.compute_high(bus, op),
            0x48..=0x4F => {
                let at = (self.r[15] & !2).wrapping_add(4 * byte);
                self.follows = false;
                self.r[chosen] = bus.read32(at, false);
                bus.idle(1);
            }
            0x50..=0x5F => {
                let at = self.r[next].wrapping_add(self.r[third]);
                self.follows = false;
                let v = match op >> 9 & 7 {
                    0 => return bus.write32(at, self.r[low], false),
                    1 => return bus.write16(at, self.r[low] as u16, false),
                    2 => return bus.write8(at, self.r[low] as u8, false),
                    3 => bus.read8(at, false) as i8 as u32,
                    4 => bus.read32(at, false).rotate_right(8 * (at & 3)),
                    5 => load_half(bus, at),
                    6 => bus.read8(at, false),
                    _ => load_signed_half(bus, at),
                };
                self.r[low] = v;
                bus.idle(1);
            }
            0x60..=0x67 => {
                self.follows = false;
                bus.write32(self.r[next].wrapping_add(4 * five), self.r[low], false);
            }
            0x68..=0x6F => {
                self.follows = false;
                let at = self.r[next].wrapping_add(4 * five);
                self.r[low] = bus.read32(at, false).rotate_right(8 * (at & 3));
                bus.idle(1);
            }
            0x70..=0x77 => {
                self.follows = false;
                bus.write8(self.r[next].wrapping_add(five), self.r[low] as u8, false);
            }
            0x78..=0x7F => {
                self.follows = false;
                self.r[low] = bus.read8(self.r[next].wrapping_add(five), false);
                bus.idle(1);
            }
            0x80..=0x87 => {
                self.follows = false;
                bus.write16(self.r[next].wrapping_add(2 * five), self.r[low] as u16, false);
            }
            0x88..=0x8F => {
                self.follows = false;
                self.r[low] = load_half(bus, self.r[next].wrapping_add(2 * five));
                bus.idle(1);
            }
            0x90..=0x97 => {
                self.follows = false;
                bus.write32(self.r[13].wrapping_add(4 * byte), self.r[chosen], false);
            }
            0x98..=0x9F => {
                self.follows = false;
                let at = self.r[13].wrapping_add(4 * byte);
                self.r[chosen] = bus.read32(at, false).rotate_right(8 * (at & 3));
                bus.idle(1);
            }
            0xA0..=0xA7 => self.r[chosen] = (self.r[15] & !2).wrapping_add(4 * byte),
            0xA8..=0xAF => self.r[chosen] = self.r[13].wrapping_add(4 * byte),
            0xB0 => {
                let by = 4 * (byte & 0x7F);
                self.r[13] = if byte & 0x80 == 0 {
                    self.r[13].wrapping_add(by)
                } else {
                    self.r[13].wrapping_sub(by)
                };
            }
            0xB4 | 0xB5 => {
                let list = match byte | (op & 0x100) << 6 {
                    0 => 0x8000,
                    list => list,
                };
                let bytes = if op & 0x1FF == 0 { 64 } else { 4 * list.count_ones() };
                self.follows = false;
                let at = self.r[13].wrapping_sub(bytes);
                self.move_many(bus, list, at, false, None);
                self.r[13] = at;
            }
            0xBC | 0xBD => {
                let list = match byte | (op & 0x100) << 7 {
                    0 => 0x8000,
                    list => list,
                };
                let bytes = if op & 0x1FF == 0 { 64 } else { 4 * list.count_ones() };
                self.follows = false;
                let at = self.r[13];
                self.r[13] = at.wrapping_add(bytes);
                self.move_many(bus, list, at, true, None);
                bus.idle(1);
                if list & 0x8000 != 0 {
                    self.branch(bus, self.r[15]);
                }
            }
            0xC0..=0xC7 => {
                let at = self.r[chosen];
                self.follows = false;
                let (list, bytes) = if byte == 0 {
                    (0x8000, 64)
                } else {
                    (byte, 4 * byte.count_ones())
                };
                self.move_many(bus, list, at, false, Some((chosen, at.wrapping_add(bytes))));
            }
            0xC8..=0xCF => {
                let at = self.r[chosen];
                self.follows = false;
                let (list, bytes) = if byte == 0 {
                    (0x8000, 64)
                } else {
                    (byte, 4 * byte.count_ones())
                };
                self.r[chosen] = at.wrapping_add(bytes);
                self.move_many(bus, list, at, true, None);
                bus.idle(1);
                if byte == 0 {
                    self.branch(bus, self.r[15]);
                }
            }
            0xD0..=0xDD => {
                if self.holds(op >> 8 & 15) {
                    let to = self.r[15].wrapping_add((i32::from(byte as i8) * 2) as u32);
                    self.branch(bus, to);
                    if byte > 0xE0 {
                        self.waits(bus, to);
                    }
                }
            }
            0xDF => self.call(bus, true),
            0xE0..=0xE7 => {
                let to = self.r[15].wrapping_add(((op << 21) as i32 >> 20) as u32);
                self.branch(bus, to);
                if op & 0x7FF > 0x7E0 {
                    self.waits(bus, to);
                }
            }
            0xF0..=0xF7 => self.r[14] = self.r[15].wrapping_add(((op << 21) as i32 >> 9) as u32),
            0xF8..=0xFF => {
                let to = self.r[14].wrapping_add(2 * (op & 0x7FF));
                self.r[14] = self.r[15].wrapping_sub(2) | 1;
                self.branch(bus, to);
            }
            _ => self.call(bus, false),
        }
    }

    fn compute_low(&mut self, bus: &mut Bus, op: u32) {
        let (to, from) = (op as usize & 7, op as usize >> 3 & 7);
        let (a, b) = (self.r[to], self.r[from]);
        let carry = self.carry();
        let v = match op >> 6 & 15 {
            0 => a & b,
            1 => a ^ b,
            kind @ (2..=4 | 7) => {
                bus.idle(1);
                self.follows = false;
                let (v, carry) = shift_by(if kind == 7 { 3 } else { kind - 2 }, a, b & 0xFF, carry);
                self.flags = self.flags & !C | carry << 29;
                v
            }
            5 => return self.r[to] = self.add(a, b, carry),
            6 => return self.r[to] = self.add(a, !b, carry),
            8 => return self.set_nz(a & b),
            9 => return self.r[to] = self.add(0, !b, 1),
            10 => {
                _ = self.add(a, !b, 1);
                return;
            }
            11 => {
                _ = self.add(a, b, 0);
                return;
            }
            12 => a | b,
            13 => {
                bus.idle(multiply_cycles(a, true));
                self.follows = false;
                self.flags = self.flags & !C | crate::multiply::carry(b, a, 0) << 29;
                a.wrapping_mul(b)
            }
            14 => a & !b,
            _ => !b,
        };
        self.r[to] = v;
        self.set_nz(v);
    }

    fn compute_high(&mut self, bus: &mut Bus, op: u32) {
        let (to, from) = (op as usize & 7 | op as usize >> 4 & 8, op as usize >> 3 & 15);
        let (a, b) = (self.r[to], self.r[from]);
        let v = match op >> 8 & 3 {
            0 => a.wrapping_add(b),
            1 => {
                _ = self.add(a, !b, 1);
                return;
            }
            2 => b,
            _ => {
                self.thumb = b & 1 != 0;
                return self.branch(bus, b);
            }
        };
        if to == 15 {
            self.branch(bus, v);
        } else {
            self.r[to] = v;
        }
    }
}
