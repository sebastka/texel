//! The RSP: a small MIPS processor with a vector unit, which runs the
//! game's own microcode from memory of its own. Run as it is, so every
//! microcode works.
//!
//! Time: an instruction a cycle of its 62.5 MHz. Like the processor's, a
//! run ends only where a branch has led somewhere, for compiled code to be
//! able to do the same.

pub mod vector;

use serde::{Deserialize, Serialize};
use vector::Unit;

/// Bits of its status, as read.
pub mod status {
    pub const HALT: u32 = 1;
    pub const BROKE: u32 = 2;
    pub const DMA_BUSY: u32 = 4;
    pub const DMA_FULL: u32 = 8;
    pub const SINGLE_STEP: u32 = 0x20;
    pub const INTERRUPT_ON_BREAK: u32 = 0x40;
}

/// Its own memory: 4 KB of data, 4 KB of code, in the console's order.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct Memory(pub [u8; 0x2000]);

#[repr(C)]
#[derive(Clone)]
pub struct Rsp {
    pub vector: Unit,
    pub mem: Memory,
    pub gpr: [u32; 32],
    pub pc: u32,
    pub next: u32,
    pub delay: u32,
    pub landed: u32,
    /// In its own cycles, since power on.
    pub now: u64,
    pub until: u64,
    pub regs: Registers,
    /// Its code was written to since it was last compiled.
    pub changed: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Registers {
    pub status: u32,
    /// Where the last transfer got to; and where the next begins.
    pub mem_at: u32,
    pub ram_at: u32,
    pub next_mem_at: u32,
    pub next_ram_at: u32,
    pub length: u32,
    pub semaphore: u32,
    /// When the transfers asked for are over, in the processor's cycles;
    /// and when the last but one is.
    pub busy_until: u64,
    pub full_until: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Saved {
    vector: Unit,
    #[serde(with = "crate::big_vec")]
    mem: Vec<u8>,
    gpr: [u32; 32],
    flow: [u32; 4],
    now: u64,
    regs: Registers,
}

/// What an instruction needs from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    /// Move from or to a register of the RSP's or the RDP's.
    From(usize, usize),
    To(usize, u32),
    Break,
}

impl Default for Rsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Rsp {
    pub fn new() -> Self {
        Self {
            vector: Unit::default(),
            mem: Memory([0; 0x2000]),
            gpr: [0; 32],
            pc: 0,
            next: 4,
            delay: 0,
            landed: 1,
            now: 0,
            until: 0,
            regs: Registers {
                status: status::HALT,
                ..Default::default()
            },
            changed: true,
        }
    }

    /// Everything, for a save state.
    pub fn save(&self) -> Saved {
        Saved {
            vector: self.vector,
            mem: self.mem.0.to_vec(),
            gpr: self.gpr,
            flow: [self.pc, self.next, self.delay, self.landed],
            now: self.now,
            regs: self.regs.clone(),
        }
    }

    /// None: not one.
    pub fn restore(saved: Saved) -> Option<Self> {
        let [pc, next, delay, landed] = saved.flow;
        Some(Self {
            vector: saved.vector,
            mem: Memory(saved.mem.try_into().ok()?),
            gpr: saved.gpr,
            pc: pc & 0xFFC,
            next: next & 0xFFC,
            delay: delay & 1,
            landed: landed & 1,
            now: saved.now,
            until: 0,
            regs: saved.regs,
            changed: true,
        })
    }

    pub fn is_running(&self) -> bool {
        self.regs.status & status::HALT == 0
    }

    pub fn jump(&mut self, pc: u32) {
        self.pc = pc & 0xFFC;
        self.next = (pc + 4) & 0xFFC;
        self.delay = 0;
        self.landed = 1;
    }

    pub fn word(&self, at: usize) -> u32 {
        let at = at & 0x1FFC;
        u32::from_be_bytes([
            self.mem.0[at],
            self.mem.0[at + 1],
            self.mem.0[at + 2],
            self.mem.0[at + 3],
        ])
    }

    pub fn set_word(&mut self, at: usize, v: u32) {
        let at = at & 0x1FFC;
        self.mem.0[at..at + 4].copy_from_slice(&v.to_be_bytes());
        self.changed |= at >= 0x1000;
    }

    fn read8(&self, at: u32) -> u8 {
        self.mem.0[at as usize & 0xFFF]
    }

    fn write8(&mut self, at: u32, v: u8) {
        self.mem.0[at as usize & 0xFFF] = v;
    }

    fn read<const N: u32>(&self, at: u32) -> u32 {
        (0..N).fold(0, |v, k| v << 8 | u32::from(self.read8(at.wrapping_add(k))))
    }

    fn write<const N: u32>(&mut self, at: u32, v: u32) {
        for k in 0..N {
            self.write8(at.wrapping_add(k), (v >> (8 * (N - 1 - k))) as u8);
        }
    }

    pub fn set(&mut self, r: usize, v: u32) {
        self.gpr[r] = v;
        self.gpr[0] = 0;
    }

    fn branch(&mut self, i: u32, pc: u32, taken: bool) {
        self.delay = 1;
        if taken {
            self.next = pc.wrapping_add(4).wrapping_add((i as i16 as u32) << 2) & 0xFFC;
        }
    }

    /// One instruction.
    pub fn step(&mut self) -> Act {
        let pc = self.pc;
        self.now += 1;
        self.landed = self.delay;
        let i = self.word(0x1000 | pc as usize);
        self.pc = self.next;
        self.next = (self.pc + 4) & 0xFFC;
        self.delay = 0;
        let act = self.execute(i, pc);
        // (From its memory's end to its start is a landing too: code without
        // any branch comes to an end.)
        self.landed |= u32::from(pc == 0xFFC && self.delay == 0);
        act
    }

    pub fn execute(&mut self, i: u32, pc: u32) -> Act {
        let (s, t, d) = (
            (i >> 21 & 31) as usize,
            (i >> 16 & 31) as usize,
            (i >> 11 & 31) as usize,
        );
        let (a, b) = (self.gpr[s], self.gpr[t]);
        let imm = i as i16 as u32;
        let at = a.wrapping_add(imm);
        match i >> 26 {
            0x00 => {
                let shift = i >> 6 & 31;
                match i & 0x3F {
                    0x00 => self.set(d, b << shift),
                    0x02 => self.set(d, b >> shift),
                    0x03 => self.set(d, (b as i32 >> shift) as u32),
                    0x04 => self.set(d, b << (a & 31)),
                    0x06 => self.set(d, b >> (a & 31)),
                    0x07 => self.set(d, (b as i32 >> (a & 31)) as u32),
                    0x08 => {
                        self.delay = 1;
                        self.next = a & 0xFFC;
                    }
                    0x09 => {
                        self.delay = 1;
                        self.next = a & 0xFFC;
                        self.set(d, (pc + 8) & 0xFFC);
                    }
                    0x0D => return Act::Break,
                    0x20 | 0x21 => self.set(d, a.wrapping_add(b)),
                    0x22 | 0x23 => self.set(d, a.wrapping_sub(b)),
                    0x24 => self.set(d, a & b),
                    0x25 => self.set(d, a | b),
                    0x26 => self.set(d, a ^ b),
                    0x27 => self.set(d, !(a | b)),
                    0x2A => self.set(d, u32::from((a as i32) < b as i32)),
                    0x2B => self.set(d, u32::from(a < b)),
                    _ => {}
                }
            }
            0x01 => {
                let negative = (a as i32) < 0;
                if t & 0x10 != 0 {
                    self.set(31, (pc + 8) & 0xFFC);
                }
                match t & 0xF {
                    0 => self.branch(i, pc, negative),
                    1 => self.branch(i, pc, !negative),
                    _ => {}
                }
            }
            0x02 | 0x03 => {
                if i >> 26 == 3 {
                    self.set(31, (pc + 8) & 0xFFC);
                }
                self.delay = 1;
                self.next = i << 2 & 0xFFC;
            }
            0x04 => self.branch(i, pc, a == b),
            0x05 => self.branch(i, pc, a != b),
            0x06 => self.branch(i, pc, a as i32 <= 0),
            0x07 => self.branch(i, pc, a as i32 > 0),
            0x08 | 0x09 => self.set(t, at),
            0x0A => self.set(t, u32::from((a as i32) < imm as i32)),
            0x0B => self.set(t, u32::from(a < imm)),
            0x0C => self.set(t, a & u32::from(i as u16)),
            0x0D => self.set(t, a | u32::from(i as u16)),
            0x0E => self.set(t, a ^ u32::from(i as u16)),
            0x0F => self.set(t, i << 16),
            0x10 => match s {
                0 => return Act::From(t, d & 15),
                4 => return Act::To(d & 15, b),
                _ => {}
            },
            0x12 => self.cop2(i),
            0x20 => self.set(t, self.read8(at) as i8 as u32),
            0x21 => self.set(t, self.read::<2>(at) as i16 as u32),
            0x23 | 0x27 => self.set(t, self.read::<4>(at)),
            0x24 => self.set(t, self.read8(at).into()),
            0x25 => self.set(t, self.read::<2>(at)),
            0x28 => self.write8(at, b as u8),
            0x29 => self.write::<2>(at, b),
            0x2B => self.write::<4>(at, b),
            0x32 => self.vector_load(i),
            0x3A => self.vector_store(i),
            _ => {}
        }
        Act::None
    }

    fn cop2(&mut self, i: u32) {
        if i & 1 << 25 != 0 {
            return self.vector.execute(i);
        }
        let (t, d, e) = ((i >> 16 & 31) as usize, (i >> 11 & 31) as usize, (i >> 7 & 15) as usize);
        match i >> 21 & 31 {
            0 => {
                let v = u16::from_be_bytes([self.vector.byte(d, e), self.vector.byte(d, (e + 1) & 15)]);
                self.set(t, v as i16 as u32);
            }
            2 => self.set(t, self.vector.control(d)),
            4 => {
                let [high, low] = (self.gpr[t] as u16).to_be_bytes();
                self.vector.set_byte(d, e, high);
                if e < 15 {
                    self.vector.set_byte(d, e + 1, low);
                }
            }
            6 => self.vector.set_control(d, self.gpr[t]),
            _ => {}
        }
    }

    /// The address of a vector's load or store: the offset is in units of
    /// its size.
    fn place(&self, i: u32) -> (u32, usize, usize, u32) {
        let op = i >> 11 & 31;
        let size = [0, 1, 2, 3, 4, 4, 3, 3, 4, 4, 4, 4]
            .get(op as usize)
            .copied()
            .unwrap_or(0);
        let offset = ((i << 25) as i32 >> 25) << size;
        let at = self.gpr[(i >> 21 & 31) as usize].wrapping_add(offset as u32);
        (at, (i >> 16 & 31) as usize, (i >> 7 & 15) as usize, op)
    }

    pub fn vector_load(&mut self, i: u32) {
        let (at, t, e, op) = self.place(i);
        match op {
            0..=3 => {
                for k in 0..(1usize << op).min(16 - e) {
                    let v = self.read8(at.wrapping_add(k as u32));
                    self.vector.set_byte(t, e + k, v);
                }
            }
            4 => {
                let most = 16 - (at & 15) as usize;
                for k in 0..most.min(16 - e) {
                    let v = self.read8(at.wrapping_add(k as u32));
                    self.vector.set_byte(t, e + k, v);
                }
            }
            5 => {
                let from = 16 - (at & 15) as usize + e;
                for (k, to) in (from..16).enumerate() {
                    let v = self.read8((at & !15).wrapping_add(k as u32));
                    self.vector.set_byte(t, to, v);
                }
            }
            6..=8 => {
                let (base, skew) = (at & !7, (at & 7).wrapping_sub(e as u32));
                let (each, shift) = [(1, 8), (1, 7), (2, 7)][op as usize - 6];
                for k in 0..8 {
                    let v = self.read8(base.wrapping_add(skew.wrapping_add(k * each) & 15));
                    self.vector.r[t][k as usize] = u16::from(v) << shift;
                }
            }
            9 => {
                let (base, skew) = (at & !7, (at & 7).wrapping_sub(e as u32));
                let mut all = [0u16; 8];
                for k in 0..4u32 {
                    let one = |o: u32| u16::from(self.read8(base.wrapping_add(skew.wrapping_add(k * 4 + o) & 15))) << 7;
                    all[k as usize] = one(0);
                    all[k as usize + 4] = one(8);
                }
                for k in e..(e + 8).min(16) {
                    let v = all[k >> 1].to_be_bytes()[k & 1];
                    self.vector.set_byte(t, k, v);
                }
            }
            11 => {
                let base = at & !7;
                let mut from = (e as u32 + (at & 8)) & 15;
                for k in 0..8 {
                    let r = (t & !7) + (((e >> 1) + k) & 7);
                    for half in 0..2 {
                        let v = self.read8(base.wrapping_add(from));
                        self.vector.set_byte(r, 2 * k + half, v);
                        from = (from + 1) & 15;
                    }
                }
            }
            _ => {}
        }
    }

    pub fn vector_store(&mut self, i: u32) {
        let (at, t, e, op) = self.place(i);
        match op {
            0..=3 => {
                for k in 0..1usize << op {
                    self.write8(at.wrapping_add(k as u32), self.vector.byte(t, (e + k) & 15));
                }
            }
            4 => {
                for k in 0..16 - (at & 15) as usize {
                    self.write8(at.wrapping_add(k as u32), self.vector.byte(t, (e + k) & 15));
                }
            }
            5 => {
                let n = (at & 15) as usize;
                for k in 0..n {
                    let v = self.vector.byte(t, (e + k + 16 - n) & 15);
                    self.write8((at & !15).wrapping_add(k as u32), v);
                }
            }
            6 | 7 => {
                for k in 0..8 {
                    let lane = (e + k) & 15;
                    let shift = if (lane < 8) == (op == 6) { 8 } else { 7 };
                    let v = self.vector.r[t][lane & 7] >> shift;
                    self.write8(at.wrapping_add(k as u32), v as u8);
                }
            }
            8 => {
                let (base, skew) = (at & !7, at & 7);
                for k in 0..8 {
                    let byte = e + 2 * k;
                    let v = self.vector.byte(t, byte & 15) << 1 | self.vector.byte(t, (byte + 1) & 15) >> 7;
                    self.write8(base.wrapping_add((skew + 2 * k as u32) & 15), v);
                }
            }
            9 => {
                let (base, skew) = (at & !7, at & 7);
                let lanes: Option<[usize; 4]> = match e {
                    0 | 15 => Some([0, 1, 2, 3]),
                    1 => Some([6, 7, 4, 5]),
                    4 => Some([1, 2, 3, 0]),
                    5 => Some([7, 4, 5, 6]),
                    8 => Some([4, 5, 6, 7]),
                    11 => Some([3, 0, 1, 2]),
                    12 => Some([5, 6, 7, 4]),
                    _ => None,
                };
                for k in 0..4 {
                    let v = lanes.map_or(0, |l| (self.vector.r[t][l[k]] >> 7) as u8);
                    self.write8(base.wrapping_add((skew + 4 * k as u32) & 15), v);
                }
            }
            10 => {
                let (base, skew) = (at & !7, at & 7);
                for k in 0..16 {
                    let v = self.vector.byte(t, (e + k) & 15);
                    self.write8(base.wrapping_add((skew + k as u32) & 15), v);
                }
            }
            11 => {
                let even = e & !1;
                let (base, skew) = (at & !7, (at & 7).wrapping_sub(even as u32));
                for k in 0..16 {
                    let v = self.vector.byte((t & !7) + k / 2, (16 - even + k) & 15);
                    self.write8(base.wrapping_add(skew.wrapping_add(k as u32) & 15), v);
                }
            }
            _ => {}
        }
    }
}
