//! Seta's ST018: an ARM processor, of the third version, with a program of
//! its own that plays shogi. The program comes from the player's library.

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Arm {
    /// The chip's file: its program, then its data. (In the state: a room's
    /// guests may not have it.)
    #[serde(with = "crate::bytes::many")]
    file: Vec<u8>,
    #[serde(with = "crate::bytes::many")]
    ram: Vec<u8>,
    r: [u32; 16],
    cpsr: u32,
    /// Each mode's registers 13 and 14, and its saved flags; the fast one's
    /// 8 to 12 are everyone's.
    banked: [[u32; 3]; 6],

    /// To the console, and from it.
    to: u8,
    from: u8,
    status: u8,
    held: bool,
    /// The chip's clocks not run yet, by the console's.
    due: i64,
    clock: u64,
    rate: u32,
}

const PROGRAM: usize = 0x2_0000;
const DATA: usize = 0x8000;
pub const FILE: usize = PROGRAM + DATA;
const RAM: usize = 0x4000;
/// Its crystal.
const SPEED: u32 = 21_440_000;

mod flag {
    pub const N: u32 = 1 << 31;
    pub const Z: u32 = 1 << 30;
    pub const C: u32 = 1 << 29;
    pub const V: u32 = 1 << 28;
}

mod status {
    pub const TO: u8 = 1;
    pub const SIGNAL: u8 = 4;
    pub const FROM: u8 = 8;
    pub const READY: u8 = 0x80;
}

fn bank(mode: u32) -> usize {
    match mode & 31 {
        0x11 => 1,
        0x12 => 2,
        0x13 => 3,
        0x17 => 4,
        0x1B => 5,
        _ => 0,
    }
}

impl Arm {
    pub fn new(file: &[u8], rate: u32) -> Option<Self> {
        (file.len() == FILE).then(|| {
            let mut chip = Self {
                file: file.to_vec(),
                ram: vec![0; RAM],
                r: [0; 16],
                cpsr: 0,
                banked: [[0; 3]; 6],
                to: 0,
                from: 0,
                status: 0,
                held: false,
                due: 0,
                clock: 0,
                rate,
            };
            chip.start();
            chip
        })
    }

    pub fn file(&self) -> &[u8] {
        &self.file
    }

    pub fn is_sound(&self) -> bool {
        self.file.len() == FILE && self.ram.len() == RAM && self.rate > 0
    }

    fn start(&mut self) {
        self.r = [0; 16];
        self.cpsr = 0xD3;
        self.status = 0;
        // (A while, until it is ready.)
        self.due = -65_536 * i64::from(self.rate);
    }

    /// The console's side.
    pub fn read(&mut self, at: u16, open: u8) -> u8 {
        match at & 0xFF06 {
            0x3800 => {
                self.status &= !status::TO;
                self.to
            }
            0x3802 => {
                self.status &= !status::SIGNAL;
                0
            }
            0x3804 => self.status,
            _ => open,
        }
    }

    pub fn write(&mut self, at: u16, v: u8) {
        match at & 0xFF06 {
            0x3802 => {
                self.from = v;
                self.status |= status::FROM;
            }
            0x3804 => {
                if !self.held && v != 0 {
                    self.start();
                }
                self.held = v != 0;
            }
            _ => {}
        }
    }

    pub fn run(&mut self, clock: u64) {
        let clocks = clock - std::mem::replace(&mut self.clock, clock);
        if self.held {
            return;
        }
        self.due += clocks as i64 * i64::from(SPEED);
        while self.due > 0 {
            self.status |= status::READY;
            self.step();
        }
    }

    fn cycles(&mut self, n: u32) {
        self.due -= i64::from(n) * i64::from(self.rate);
    }

    // Its memory.

    fn load(&mut self, at: u32, byte: bool) -> u32 {
        self.cycles(1);
        let word = |from: &[u8], at: u32| {
            let at = at as usize & (from.len() - 1) & !3;
            u32::from_le_bytes([from[at], from[at + 1], from[at + 2], from[at + 3]])
        };
        let v = match at >> 29 {
            0 => word(&self.file[..PROGRAM], at),
            2 => match at & 0x3F {
                0x10 if self.status & status::FROM != 0 => {
                    self.status &= !status::FROM;
                    return u32::from(self.from);
                }
                0x20 => return u32::from(self.status),
                _ => return 0,
            },
            5 => {
                let v = self.file[PROGRAM + (at as usize & (DATA - 1))];
                return u32::from(v) * if byte { 1 } else { 0x0101_0101 };
            }
            7 => word(&self.ram, at),
            _ => 0,
        };
        // (A word read askew comes turned.)
        let v = v.rotate_right(8 * (at & 3));
        if byte { v & 0xFF } else { v }
    }

    fn store(&mut self, at: u32, v: u32, byte: bool) {
        self.cycles(1);
        match at >> 29 {
            2 => match at & 0x3F {
                0x00 => {
                    self.to = v as u8;
                    self.status |= status::TO;
                }
                0x10 => self.status |= status::SIGNAL,
                _ => {}
            },
            7 => {
                let at = at as usize & (RAM - 1);
                if byte {
                    self.ram[at] = v as u8;
                } else {
                    self.ram[at & !3..(at & !3) + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            _ => {}
        }
    }

    // Instructions. R15 is the next one's address; as they see it, 4 more.

    fn get(&self, k: u32) -> u32 {
        let v = self.r[(k & 15) as usize];
        if k & 15 == 15 { v.wrapping_add(4) } else { v }
    }

    fn set(&mut self, k: u32, v: u32) {
        let k = (k & 15) as usize;
        self.r[k] = v;
        if k == 15 {
            self.r[15] &= !3;
            self.cycles(2);
        }
    }

    fn set_cpsr(&mut self, v: u32) {
        let (old, new) = (bank(self.cpsr), bank(v));
        if old != new {
            (self.banked[old][0], self.banked[old][1]) = (self.r[13], self.r[14]);
            (self.r[13], self.r[14]) = (self.banked[new][0], self.banked[new][1]);
        }
        self.cpsr = v;
    }

    fn holds(&self, condition: u32) -> bool {
        let on = |bit| self.cpsr & bit != 0;
        let (n, z, c, v) = (on(flag::N), on(flag::Z), on(flag::C), on(flag::V));
        let holds = match condition >> 1 {
            0 => z,
            1 => c,
            2 => n,
            3 => v,
            4 => c && !z,
            5 => n == v,
            6 => n == v && !z,
            _ => true,
        };
        holds != (condition & 1 != 0) || condition == 14
    }

    /// The second operand, and the carry its shift leaves.
    fn operand(&self, op: u32) -> (u32, bool) {
        let carry = self.cpsr & flag::C != 0;
        if op & 1 << 25 != 0 {
            let by = op >> 7 & 30;
            let v = (op & 0xFF).rotate_right(by);
            return (v, if by == 0 { carry } else { v >> 31 != 0 });
        }
        let by_register = op & 1 << 4 != 0;
        let v = self
            .get(op)
            .wrapping_add(if by_register && op & 15 == 15 { 4 } else { 0 });
        let by = if by_register {
            self.get(op >> 8) & 0xFF
        } else {
            op >> 7 & 31
        };
        self.shift(v, op >> 5 & 3, by, by_register)
    }

    fn shift(&self, v: u32, kind: u32, by: u32, by_register: bool) -> (u32, bool) {
        let carry = self.cpsr & flag::C != 0;
        if by == 0 && (by_register || kind == 0) {
            return (v, carry);
        }
        // (By nothing, as the instruction says it, is by 32, or through the
        // carry.)
        let by = if by == 0 { 32 } else { by };
        let bit = |n: u32| n < 32 && v >> n & 1 != 0;
        match kind {
            0 => (v.checked_shl(by).unwrap_or(0), by <= 32 && bit(32 - by)),
            1 => (v.checked_shr(by).unwrap_or(0), bit(by - 1)),
            2 => ((v as i32 >> by.min(31)) as u32, bit((by - 1).min(31))),
            _ if by == 32 && !by_register => (v >> 1 | u32::from(carry) << 31, v & 1 != 0),
            _ => {
                let r = v.rotate_right(by & 31);
                (r, r >> 31 != 0)
            }
        }
    }

    fn set_flags(&mut self, v: u32, carry: bool, over: Option<bool>) {
        let mut f = self.cpsr & !(flag::N | flag::Z | flag::C);
        if v >> 31 != 0 {
            f |= flag::N;
        }
        if v == 0 {
            f |= flag::Z;
        }
        if carry {
            f |= flag::C;
        }
        if let Some(over) = over {
            f = f & !flag::V | if over { flag::V } else { 0 };
        }
        self.cpsr = f;
    }

    fn step(&mut self) {
        let op = self.load(self.r[15], false);
        self.r[15] = self.r[15].wrapping_add(4);
        if !self.holds(op >> 28) {
            return;
        }
        match op >> 25 & 7 {
            0 if op & 0x0FC0_00F0 == 0x0000_0090 => {
                let add = if op & 1 << 21 != 0 { self.get(op >> 12) } else { 0 };
                let v = self.get(op).wrapping_mul(self.get(op >> 8)).wrapping_add(add);
                self.set(op >> 16, v);
                self.cycles(8);
                if op & 1 << 20 != 0 {
                    self.set_flags(v, self.cpsr & flag::C != 0, None);
                }
            }
            0 if op & 0x0FB0_0FF0 == 0x0100_0090 => {
                let (at, byte) = (self.get(op >> 16), op & 1 << 22 != 0);
                let v = self.load(at, byte);
                self.store(at, self.get(op), byte);
                self.set(op >> 12, v);
            }
            0 | 1 if op & 0x0190_0000 == 0x0100_0000 => self.status_register(op),
            0 | 1 => self.compute(op),
            2 | 3 => self.transfer(op),
            4 => self.transfer_many(op),
            5 => {
                if op & 1 << 24 != 0 {
                    self.r[14] = self.r[15];
                }
                let by = (op << 8) as i32 >> 6;
                self.set(15, self.r[15].wrapping_add(4).wrapping_add(by as u32));
            }
            7 if op & 1 << 24 != 0 => self.except(8, 0x13),
            _ => self.except(4, 0x1B),
        }
    }

    fn except(&mut self, to: u32, mode: u32) {
        let (flags, back) = (self.cpsr, self.r[15]);
        self.set_cpsr(flags & !31 | mode | 0x80);
        self.banked[bank(mode)][2] = flags;
        self.r[14] = back;
        self.set(15, to);
    }

    fn status_register(&mut self, op: u32) {
        let saved = op & 1 << 22 != 0;
        let mine = bank(self.cpsr);
        if op & 1 << 21 == 0 {
            let v = if saved { self.banked[mine][2] } else { self.cpsr };
            self.set(op >> 12, v);
            return;
        }
        let v = if op & 1 << 25 != 0 {
            self.operand(op).0
        } else {
            self.get(op)
        };
        let mut mask = 0;
        if op & 1 << 16 != 0 {
            mask |= 0xFF;
        }
        if op & 1 << 19 != 0 {
            mask |= 0xF000_0000;
        }
        if saved {
            let s = &mut self.banked[mine][2];
            *s = *s & !mask | v & mask;
        } else {
            self.set_cpsr(self.cpsr & !mask | v & mask);
        }
    }

    fn compute(&mut self, op: u32) {
        let (b, shifted) = self.operand(op);
        let by_register = op & 0x0200_0010 == 0x10;
        let a = self
            .get(op >> 16)
            .wrapping_add(if by_register && op >> 16 & 15 == 15 { 4 } else { 0 });
        let c = self.cpsr & flag::C != 0;
        let sum = |a: u32, b: u32, c: bool| {
            let r = u64::from(a) + u64::from(b) + u64::from(c);
            let low = r as u32;
            (low, r >> 32 != 0, Some(!(a ^ b) & (a ^ low) & flag::N != 0))
        };
        let kind = op >> 21 & 15;
        let (r, carry, over) = match kind {
            0 | 8 => (a & b, shifted, None),
            1 | 9 => (a ^ b, shifted, None),
            2 | 10 => sum(a, !b, true),
            3 => sum(b, !a, true),
            4 | 11 => sum(a, b, false),
            5 => sum(a, b, c),
            6 => sum(a, !b, c),
            7 => sum(b, !a, c),
            12 => (a | b, shifted, None),
            13 => (b, shifted, None),
            14 => (a & !b, shifted, None),
            _ => (!b, shifted, None),
        };
        if op & 1 << 20 != 0 {
            if op >> 12 & 15 == 15 {
                self.set_cpsr(self.banked[bank(self.cpsr)][2]);
            } else {
                self.set_flags(r, carry, over);
            }
        }
        if !matches!(kind, 8..=11) {
            self.set(op >> 12, r);
        }
    }

    fn transfer(&mut self, op: u32) {
        let by = if op & 1 << 25 != 0 {
            self.shift(self.get(op), op >> 5 & 3, op >> 7 & 31, false).0
        } else {
            op & 0xFFF
        };
        let base = self.get(op >> 16);
        let moved = if op & 1 << 23 != 0 {
            base.wrapping_add(by)
        } else {
            base.wrapping_sub(by)
        };
        let before = op & 1 << 24 != 0;
        let at = if before { moved } else { base };
        let byte = op & 1 << 22 != 0;
        let loads = op & 1 << 20 != 0;
        let v = if loads {
            self.load(at, byte)
        } else {
            let v = self.get(op >> 12).wrapping_add(if op >> 12 & 15 == 15 { 4 } else { 0 });
            self.store(at, v, byte);
            0
        };
        if !before || op & 1 << 21 != 0 {
            self.set(op >> 16, moved);
        }
        if loads {
            self.set(op >> 12, v);
        }
    }

    fn transfer_many(&mut self, op: u32) {
        let base = self.get(op >> 16);
        let size = 4 * (op & 0xFFFF).count_ones();
        let up = op & 1 << 23 != 0;
        let moved = if up {
            base.wrapping_add(size)
        } else {
            base.wrapping_sub(size)
        };
        let mut at = if up { base } else { moved };
        // (Before or after each, whichever way it goes.)
        if (op & 1 << 24 != 0) == up {
            at = at.wrapping_add(4);
        }
        let loads = op & 1 << 20 != 0;
        // The other registers than the mode's: the user's.
        let others = op & 1 << 22 != 0 && !(loads && op & 1 << 15 != 0);
        let mode = self.cpsr;
        if others {
            self.set_cpsr(mode & !31 | 0x1F);
        }
        let values: Vec<u32> = (0..16)
            .filter(|k| op >> k & 1 != 0)
            .map(|k| {
                let v = self.get(k).wrapping_add(if k == 15 { 4 } else { 0 });
                let from = at;
                at = at.wrapping_add(4);
                if loads {
                    self.load(from, false)
                } else {
                    self.store(from, v, false);
                    0
                }
            })
            .collect();
        if op & 1 << 21 != 0 {
            self.set(op >> 16, moved);
        }
        if loads {
            for (k, v) in (0..16).filter(|k| op >> k & 1 != 0).zip(values) {
                self.set(k, v);
            }
        }
        if others {
            self.set_cpsr(mode);
        } else if op & 1 << 22 != 0 {
            self.set_cpsr(self.banked[bank(mode)][2]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_the_console() {
        // Waits for a byte, and gives back twice that, by a call that keeps
        // registers on the stack.
        let program: [u32; 13] = [
            0xE3A0_1101, // mov r1, #40000000
            0xE3A0_D20E, // mov sp, #E0000000
            0xE28D_DA01, // add sp, sp, #1000
            0xE591_2020, // wait: ldr r2, [r1, #20]
            0xE312_0008, // tst r2, #8
            0x0AFF_FFFC, // beq wait
            0xE5D1_0010, // ldrb r0, [r1, #10]
            0xEB00_0001, // bl double
            0xE5C1_0000, // strb r0, [r1]
            0xEAFF_FFF8, // b wait
            0xE92D_4010, // double: stmdb sp!, {r4, lr}
            0xE1A0_0080, // mov r0, r0, lsl #1
            0xE8BD_8010, // ldmia sp!, {r4, pc}
        ];
        let mut file: Vec<u8> = program.iter().flat_map(|v| v.to_le_bytes()).collect();
        file.resize(PROGRAM + DATA, 0);
        let mut chip = Arm::new(&file, SPEED).unwrap();
        chip.run(60_000);
        assert_eq!(chip.read(0x3804, 0), 0, "not ready yet");
        chip.write(0x3802, 21);
        chip.run(70_000);
        assert_eq!(chip.read(0x3804, 0), status::READY | status::TO);
        assert_eq!(chip.read(0x3800, 0), 42);
        assert_eq!(chip.read(0x3804, 0), status::READY);
        assert_eq!(chip.ram[0xFF8..0x1000], [0, 0, 0, 0, 0x20, 0, 0, 0]);
    }
}
