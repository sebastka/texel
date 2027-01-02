//! NEC's signal processors, which several cartridges hold under other names:
//! the µPD7725 (DSP-1 to DSP-4) and its larger brother, the µPD96050 (ST010
//! and ST011). They run the chip's own program, which is not in the game's
//! file: it comes from the player's library.

use serde::{Deserialize, Serialize};

/// Flags of an accumulator.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Flags {
    z: bool,
    c: bool,
    s0: bool,
    s1: bool,
    ov0: bool,
    ov1: bool,
}

/// The status register's bits.
mod status {
    /// Waits for the console to read or write the data register.
    pub const RQM: u16 = 0x8000;
    /// Half of 16 bits went by.
    pub const DRS: u16 = 0x1000;
    /// By 8 bits, not 16.
    pub const DRC: u16 = 0x0400;
    /// Those a program does not write.
    pub const OWN: u16 = 0x907C;
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Nec {
    /// The chip's file: its program, 24 bits an instruction, then its data.
    /// (In the state: a room's guests may not have it.)
    #[serde(with = "crate::bytes::many")]
    file: Vec<u8>,
    #[serde(skip)]
    program: Vec<u32>,
    #[serde(skip)]
    data: Vec<u16>,
    pub ram: Vec<u16>,
    large: bool,
    /// Instructions a second, and the console's clocks.
    speed: u32,
    rate: u32,
    /// The time not run yet.
    due: i64,
    clock: u64,

    pc: u16,
    stack: [u16; 16],
    sp: u8,
    rp: u16,
    dp: u16,
    k: i16,
    l: i16,
    acc: [u16; 2],
    flags: [Flags; 2],
    tr: u16,
    trb: u16,
    sr: u16,
    dr: u16,
    so: u16,
}

/// The sizes of the small chips' files and of the large ones': the program's
/// instructions, and the data's words.
const SMALL: (usize, usize) = (2048, 1024);
const LARGE: (usize, usize) = (16_384, 2048);

pub const SMALL_FILE: usize = bytes(SMALL);
pub const LARGE_FILE: usize = bytes(LARGE);

const fn bytes((program, data): (usize, usize)) -> usize {
    3 * program + 2 * data
}

impl Nec {
    /// `file`: the chip's program, as libraries keep it.
    pub fn new(file: &[u8], speed: u32, rate: u32) -> Option<Self> {
        let large = match file.len() {
            n if n == bytes(SMALL) => false,
            n if n == bytes(LARGE) => true,
            _ => return None,
        };
        let mut chip = Self {
            file: file.to_vec(),
            program: Vec::new(),
            data: Vec::new(),
            ram: vec![0; if large { 2048 } else { 256 }],
            large,
            speed,
            rate,
            due: 0,
            clock: 0,
            pc: 0,
            stack: [0; 16],
            sp: 0,
            rp: 0x3FF,
            dp: 0,
            k: 0,
            l: 0,
            acc: [0; 2],
            flags: [Flags::default(); 2],
            tr: 0,
            trb: 0,
            sr: 0,
            dr: 0,
            so: 0,
        };
        chip.settle().then_some(chip)
    }

    pub fn file(&self) -> &[u8] {
        &self.file
    }

    /// Reads the program again, after a state. False: it cannot be one.
    pub fn settle(&mut self) -> bool {
        let sizes = if self.large { LARGE } else { SMALL };
        if self.file.len() != bytes(sizes) || self.ram.len() != if self.large { 2048 } else { 256 } {
            return false;
        }
        let (program, data) = self.file.split_at(3 * sizes.0);
        self.program = program
            .as_chunks::<3>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]))
            .collect();
        self.data = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        self.rate > 0
    }

    /// Runs until the console's clock.
    pub fn run(&mut self, clock: u64) {
        let clocks = clock - std::mem::replace(&mut self.clock, clock);
        self.due += clocks as i64 * i64::from(self.speed);
        let rate = i64::from(self.rate);
        while self.due > 0 {
            self.due -= rate;
            if !self.step() {
                // It waits for the console: nothing else happens.
                self.due = self.due.min(0);
            }
        }
    }

    /// The data register, a byte at a time.
    pub fn read_data(&mut self) -> u8 {
        let high = self.sr & (status::DRC | status::DRS) == status::DRS;
        let v = self.dr.to_le_bytes()[usize::from(high)];
        self.passed();
        v
    }

    pub fn write_data(&mut self, v: u8) {
        let high = self.sr & (status::DRC | status::DRS) == status::DRS;
        self.dr = if high {
            self.dr & 0xFF | u16::from(v) << 8
        } else {
            self.dr & 0xFF00 | u16::from(v)
        };
        self.passed();
    }

    fn passed(&mut self) {
        if self.sr & status::DRC == 0 {
            self.sr ^= status::DRS;
            if self.sr & status::DRS != 0 {
                return;
            }
        }
        self.sr &= !status::RQM;
    }

    pub fn status(&self) -> u8 {
        (self.sr >> 8) as u8
    }

    /// The memory the large ones share with the console, by bytes.
    pub fn read_ram(&self, at: u16) -> u8 {
        self.ram[usize::from(at >> 1) % self.ram.len()].to_le_bytes()[usize::from(at & 1)]
    }

    pub fn write_ram(&mut self, at: u16, v: u8) {
        let size = self.ram.len();
        let word = &mut self.ram[usize::from(at >> 1) % size];
        *word = if at & 1 == 0 {
            *word & 0xFF00 | u16::from(v)
        } else {
            *word & 0xFF | u16::from(v) << 8
        };
    }

    fn cell(&self, at: u16) -> usize {
        usize::from(at) & (self.ram.len() - 1)
    }

    fn rom(&self) -> u16 {
        self.data[usize::from(self.rp) & (self.data.len() - 1)]
    }

    /// An instruction. False: it is where it was, waiting.
    fn step(&mut self) -> bool {
        let here = self.pc;
        let mask = self.program.len() as u16 - 1;
        let op = self.program[usize::from(here & mask)];
        self.pc = here.wrapping_add(1) & mask;
        match op >> 22 {
            0 => self.operate(op),
            1 => {
                self.operate(op);
                self.sp = self.sp.wrapping_sub(1) & 15;
                self.pc = self.stack[usize::from(self.sp)] & mask;
            }
            2 => self.jump(op, mask),
            _ => self.store((op & 15) as u8, (op >> 6) as u16),
        }
        self.pc != here
    }

    fn source(&mut self, from: u32) -> u16 {
        match from {
            0 => self.trb,
            1 => self.acc[0],
            2 => self.acc[1],
            3 => self.tr,
            4 => self.dp,
            5 => self.rp,
            6 => self.rom(),
            7 => 0x8000 - u16::from(self.flags[0].s1),
            8 => {
                self.sr |= status::RQM;
                self.dr
            }
            9 => self.dr,
            10 => self.sr,
            // (Its serial input is not connected.)
            11 | 12 => 0,
            13 => self.k as u16,
            14 => self.l as u16,
            _ => self.ram[self.cell(self.dp)],
        }
    }

    fn store(&mut self, to: u8, v: u16) {
        match to {
            1 => self.acc[0] = v,
            2 => self.acc[1] = v,
            3 => self.tr = v,
            4 => self.dp = v,
            5 => self.rp = v,
            6 => {
                self.dr = v;
                self.sr |= status::RQM;
            }
            7 => self.sr = self.sr & status::OWN | v & !status::OWN,
            8 | 9 => self.so = v,
            10 => self.k = v as i16,
            11 => {
                self.k = v as i16;
                self.l = self.rom() as i16;
            }
            12 => {
                self.l = v as i16;
                self.k = self.ram[self.cell(self.dp | 0x40)] as i16;
            }
            13 => self.l = v as i16,
            14 => self.trb = v,
            15 => {
                let at = self.cell(self.dp);
                self.ram[at] = v;
            }
            _ => {}
        }
    }

    fn operate(&mut self, op: u32) {
        let bus = self.source(op >> 4 & 15);
        let alu = op >> 16 & 15;
        if alu != 0 {
            let product = i32::from(self.k) * i32::from(self.l);
            let p = match op >> 20 & 3 {
                0 => self.ram[self.cell(self.dp)],
                1 => bus,
                2 => (product >> 15) as u16,
                _ => (product << 1) as u16,
            };
            self.calculate(alu, p, (op >> 15 & 1) as usize);
        }
        let to = (op & 15) as u8;
        self.store(to, bus);
        if to != 4 {
            let low = match op >> 13 & 3 {
                1 => self.dp.wrapping_add(1),
                2 => self.dp.wrapping_sub(1),
                3 => 0,
                _ => self.dp,
            };
            self.dp = (self.dp & !15 | low & 15) ^ ((op >> 9 & 15) << 4) as u16;
        }
        if to != 5 && op >> 8 & 1 != 0 {
            self.rp = self.rp.wrapping_sub(1);
        }
    }

    fn calculate(&mut self, alu: u32, p: u16, which: usize) {
        let q = self.acc[which];
        let carry = u16::from(self.flags[1 - which].c);
        let f = &mut self.flags[which];
        // Sums with their carry, in the 17th bit.
        let sum = |p: u16, c: u16| {
            let r = u32::from(q) + u32::from(p) + u32::from(c);
            (r as u16, r > 0xFFFF, !(q ^ p) & (q ^ r as u16) & 0x8000 != 0)
        };
        let less = |p: u16, c: u16| {
            let r = u32::from(q).wrapping_sub(u32::from(p)).wrapping_sub(u32::from(c));
            (r as u16, r > 0xFFFF, (q ^ p) & (q ^ r as u16) & 0x8000 != 0)
        };
        let (r, c, over) = match alu {
            1 => (q | p, false, false),
            2 => (q & p, false, false),
            3 => (q ^ p, false, false),
            4 => less(p, 0),
            5 => sum(p, 0),
            6 => less(p, carry),
            7 => sum(p, carry),
            8 => less(1, 0),
            9 => sum(1, 0),
            10 => (!q, false, false),
            11 => (q >> 1 | q & 0x8000, q & 1 != 0, false),
            12 => (q << 1 | carry, q & 0x8000 != 0, false),
            13 => (q << 2 | 3, false, false),
            14 => (q << 4 | 15, false, false),
            _ => (q.swap_bytes(), false, false),
        };
        f.z = r == 0;
        f.s0 = r & 0x8000 != 0;
        if !f.ov1 {
            f.s1 = f.s0;
        }
        f.c = c;
        f.ov0 = over;
        f.ov1 = match alu {
            // (Two overflows, one each way, are none.)
            4..=9 if over && f.ov1 => f.s0 == f.s1,
            4..=9 => over || f.ov1,
            _ => false,
        };
        self.acc[which] = r;
    }

    fn jump(&mut self, op: u32, mask: u16) {
        let kind = op >> 13 & 0x1FF;
        let to = (op >> 2 & 0x7FF | (op & 3) << 11) as u16;
        let to = (self.pc & 0x2000 | to) & mask;
        let [a, b] = self.flags;
        let low = self.dp & 15;
        let ready = self.sr & status::RQM != 0;
        let is = match kind & !2 {
            0x080 => a.c,
            0x084 => b.c,
            0x088 => a.z,
            0x08C => b.z,
            0x090 => a.ov0,
            0x094 => b.ov0,
            0x098 => a.ov1,
            0x09C => b.ov1,
            0x0A0 => a.s0,
            0x0A4 => b.s0,
            0x0A8 => a.s1,
            0x0AC => b.s1,
            0x0BC => ready,
            _ => false,
        };
        let go = match kind {
            0x000 => {
                self.pc = self.so & mask;
                return;
            }
            0x0B0 => low == 0,
            0x0B1 => low != 0,
            0x0B2 => low == 15,
            0x0B3 => low != 15,
            0x080..=0x0AF | 0x0BC | 0x0BE => is == (kind & 2 != 0),
            // (Nothing is on its serial port.)
            0x0B4 | 0x0B8 => true,
            0x100 | 0x101 | 0x140 | 0x141 => {
                if kind & 0x40 != 0 {
                    self.stack[usize::from(self.sp)] = self.pc;
                    self.sp = (self.sp + 1) & 15;
                }
                self.pc = (to & 0x1FFF | ((kind & 1) << 13) as u16) & mask;
                return;
            }
            _ => false,
        };
        if go {
            self.pc = to;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that waits for a word, and gives back its square.
    #[test]
    fn squares() {
        // LD sr,0; wait: OP src dr → k (asks); JNRQM..., as a real one does.
        let op = |src: u32, dst: u32| src << 4 | dst;
        let jump = |kind: u32, to: u32| 2 << 22 | kind << 13 | to << 2;
        let wait = |at: u32| jump(0x0BE, at);
        let program = [
            op(8, 0),          // ask
            wait(1),           // until it came
            op(9, 10),         // k = dr
            op(9, 13),         // l = dr
            3 << 20 | 1 << 16, // a |= n, its double's low half
            op(1, 6),          // dr = a
            wait(6),
            jump(0x100, 0),
        ];
        let mut file: Vec<u8> = program.iter().flat_map(|v| v.to_le_bytes()[..3].to_vec()).collect();
        file.resize(8192, 0);
        let mut chip = Nec::new(&file, 8_000_000, 21_477_272).unwrap();
        chip.run(1000);
        assert_eq!(chip.status() & 0x80, 0x80);
        chip.write_data(0x34);
        assert_eq!(chip.status() & 0x80, 0x80, "half of it");
        chip.write_data(0);
        assert_eq!(chip.status() & 0x80, 0);
        chip.run(2000);
        assert_eq!(chip.status() & 0x80, 0x80);
        let low = chip.read_data();
        assert_eq!(u16::from_le_bytes([low, chip.read_data()]), 2 * 0x34 * 0x34);
        assert!(Nec::new(&file[1..], 1, 1).is_none());
    }
}
