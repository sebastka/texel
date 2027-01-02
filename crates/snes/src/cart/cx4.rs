//! Capcom's CX4, a Hitachi HG51B: a processor of 24 bits that computes the
//! turning shapes of Mega Man X2 and X3. Its programs are in the game's ROM;
//! the tables in the chip are of common functions, and are computed here.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;

#[derive(Clone, Serialize, Deserialize)]
pub struct Cx4 {
    #[serde(skip, default = "tables")]
    tables: Box<[u32; 1024]>,
    pub ram: Bytes<0xC00>,
    /// Its registers on the console's side, 7F40–7FAF.
    regs: Bytes<0x70>,
    runs: bool,
    time: u64,

    a: u32,
    /// The last product.
    product: u64,
    /// What it reads and writes: the console's side, its tables, its RAM.
    outside: u32,
    table: u32,
    data: u32,
    /// Where: outside, and in its RAM.
    outside_at: u32,
    data_at: u32,
    /// The instruction, and its page; the page far jumps go to.
    pc: u8,
    page: u16,
    far: u16,
    stack: [u32; 8],
    n: bool,
    z: bool,
    c: bool,
    v: bool,
}

const MASK: u32 = 0xFF_FFFF;

/// Clocks for an instruction, at 20 MHz by the console's 21.
const CYCLE: u64 = 1;

/// Inverses, square roots, sines, arcsines, tangents and cosines: of 128
/// steps to a quarter of a turn.
#[allow(clippy::cast_sign_loss)]
fn tables() -> Box<[u32; 1024]> {
    const QUARTER: f64 = std::f64::consts::FRAC_PI_2;
    let whole = f64::from(1 << 24);
    let mut all = Box::new([0; 1024]);
    for (k, v) in all.iter_mut().enumerate() {
        let n = k as f64;
        let angle = (k & 127) as f64 / 128.0;
        let exact = match k {
            0..=0xFF => whole / 2.0 / n,
            0x100..=0x1FF => whole / 16.0 * (n - 256.0).sqrt(),
            0x200..=0x27F => whole * (angle * QUARTER).sin(),
            0x280..=0x2FF => whole / 2.0 * angle.asin() / QUARTER,
            0x300..=0x37F => whole / 256.0 * (angle * QUARTER).tan(),
            _ => whole * (angle * QUARTER).cos(),
        };
        // (Sums a little short of a whole number are that number.)
        *v = (exact + 1e-6).min(f64::from(MASK)) as u32;
    }
    all
}

/// A 24-bit number's sign, over 32.
fn wide(v: u32) -> i32 {
    (v << 8) as i32 >> 8
}

/// An address of the console's, in the ROM's order.
fn place(at: u32) -> usize {
    (at as usize >> 1 & 0x3F_8000) | at as usize & 0x7FFF
}

impl Default for Cx4 {
    fn default() -> Self {
        Self {
            tables: tables(),
            ram: Bytes::default(),
            regs: Bytes::default(),
            runs: false,
            time: 0,
            a: 0,
            product: 0,
            outside: 0,
            table: 0,
            data: 0,
            outside_at: 0,
            data_at: 0,
            pc: 0,
            page: 0,
            far: 0,
            stack: [0; 8],
            n: false,
            z: false,
            c: false,
            v: false,
        }
    }
}

impl Cx4 {
    pub fn read(&self, at: u16, open: u8) -> u8 {
        match at & 0x1FFF {
            k @ 0..=0xBFF => self.ram[usize::from(k)],
            0x1F5E => u8::from(self.runs) << 6,
            k @ 0x1F40..=0x1FAF => self.regs[usize::from(k - 0x1F40)],
            _ => open,
        }
    }

    pub fn write(&mut self, at: u16, v: u8, rom: &[u8]) {
        let k = match at & 0x1FFF {
            k @ 0..=0xBFF => {
                self.ram[usize::from(k)] = v;
                return;
            }
            k @ 0x1F40..=0x1FAF => usize::from(k - 0x1F40),
            _ => return,
        };
        self.regs[k] = v;
        match k {
            0x07 => {
                let from = place(self.long(0x00));
                for n in 0..self.word(0x03) {
                    let to = self.word(0x05).wrapping_add(n) & 0x1FFF;
                    if to < 0xC00 {
                        self.ram[usize::from(to)] = rom.get(from + usize::from(n)).copied().unwrap_or(0);
                    }
                }
            }
            0x0F if !self.runs => {
                self.runs = true;
                self.pc = v;
                self.page = self.word(0x0D) & 0x7FFF;
                self.far = self.page;
            }
            0x12 => self.runs = false,
            _ => {}
        }
    }

    fn word(&self, k: usize) -> u16 {
        u16::from_le_bytes([self.regs[k], self.regs[k + 1]])
    }

    fn long(&self, k: usize) -> u32 {
        u32::from_le_bytes([self.regs[k], self.regs[k + 1], self.regs[k + 2], 0])
    }

    pub fn run(&mut self, clock: u64, rom: &[u8]) {
        if !self.runs {
            self.time = clock;
            return;
        }
        while self.time < clock && self.runs {
            self.step(rom);
        }
    }

    fn register(&mut self, k: u8, rom: &[u8]) -> u32 {
        match k & 0x7F {
            0x00 => self.a,
            0x01 => (self.product >> 24) as u32 & MASK,
            0x02 => self.product as u32 & MASK,
            0x03 => self.outside,
            0x08 => self.table,
            0x0C => self.data,
            0x13 => self.outside_at,
            0x1C => self.data_at,
            0x20 => u32::from(self.pc),
            0x28 => u32::from(self.far),
            // Reads outside: what comes is the register for it.
            0x2E | 0x2F => {
                self.time += 4 * CYCLE;
                let at = self.outside_at;
                self.outside = if at & 0x40_8000 == 0x8000 {
                    u32::from(rom.get(place(at)).copied().unwrap_or(0))
                } else if at & 0x40_E000 == 0x6000 {
                    u32::from(self.read(at as u16, 0))
                } else {
                    0
                };
                self.outside
            }
            0x51 => MASK,
            0x52 => 0x00_FF00,
            0x53 => 0xFF_0000,
            0x54 => 0x00_FFFF,
            0x55 => 0xFF_FF00,
            0x56 => 0x80_0000,
            0x57 => 0x7F_FFFF,
            0x58 => 0x00_8000,
            0x59 => 0x00_7FFF,
            0x5A => 0xFF_7FFF,
            0x5B => 0xFF_FF7F,
            0x5C => 0x01_0000,
            0x5D => 0xFE_FFFF,
            0x5E => 0x00_0100,
            0x5F => 0x00_FEFF,
            k @ 0x60..=0x6F => self.long(0x40 + 3 * usize::from(k & 15)),
            _ => 0,
        }
    }

    fn set_register(&mut self, k: u8, v: u32) {
        let v = v & MASK;
        match k & 0x7F {
            0x00 => self.a = v,
            0x01 => self.product = self.product & u64::from(MASK) | u64::from(v) << 24,
            0x02 => self.product = self.product & !u64::from(MASK) | u64::from(v),
            0x03 => self.outside = v,
            0x08 => self.table = v,
            0x0C => self.data = v,
            0x13 => self.outside_at = v,
            0x1C => self.data_at = v,
            0x20 => self.pc = v as u8,
            0x28 => self.far = v as u16 & 0x7FFF,
            k @ 0x60..=0x6F => {
                let at = 0x40 + 3 * usize::from(k & 15);
                self.regs[at..at + 3].copy_from_slice(&v.to_le_bytes()[..3]);
            }
            _ => {}
        }
    }

    fn result(&mut self, v: u32) -> u32 {
        let v = v & MASK;
        self.z = v == 0;
        self.n = v & 0x80_0000 != 0;
        v
    }

    fn sum(&mut self, a: u32, b: u32) -> u32 {
        let r = a + b;
        self.c = r > MASK;
        self.v = !(a ^ b) & (a ^ r) & 0x80_0000 != 0;
        self.result(r)
    }

    fn less(&mut self, a: u32, b: u32) -> u32 {
        self.c = a >= b;
        let r = a.wrapping_sub(b);
        self.v = (a ^ b) & (a ^ r) & 0x80_0000 != 0;
        self.result(r)
    }

    fn advance(&mut self) {
        self.pc = self.pc.wrapping_add(1);
        if self.pc == 0 {
            self.page = self.far;
        }
    }

    fn step(&mut self, rom: &[u8]) {
        let at = place(self.long(0x09)) + 512 * usize::from(self.page) + 2 * usize::from(self.pc);
        let op = match rom.get(at..at + 2) {
            Some(two) => u16::from_le_bytes([two[0], two[1]]),
            None => 0xFC00,
        };
        self.time += CYCLE;
        self.advance();
        let low = op as u8;
        let part = op >> 8 & 3;
        // (Every other group takes the number itself.)
        let value = if op & 0x0400 == 0 { None } else { Some(u32::from(low)) };
        let shifted = (self.a << [0, 1, 8, 16][usize::from(part)]) & MASK;
        match op >> 10 {
            0x02 | 0x03 | 0x04 | 0x05 | 0x06 | 0x0A | 0x0B | 0x0C | 0x0D | 0x0E => {
                let group = op >> 10;
                let on = match if group < 0x0A { group - 2 } else { group - 0x0A } {
                    0 => true,
                    1 => self.z,
                    2 => self.c,
                    3 => self.n,
                    _ => self.v,
                };
                if on {
                    if group >= 0x0A {
                        self.stack.rotate_right(1);
                        self.stack[0] = u32::from(self.page) << 8 | u32::from(self.pc);
                    }
                    if part & 2 != 0 {
                        self.page = self.far;
                    }
                    self.pc = low;
                    self.time += 2 * CYCLE;
                }
            }
            0x09 => {
                let flag = [self.v, self.c, self.z, self.n][usize::from(part)];
                if flag == (low & 1 != 0) {
                    self.advance();
                    self.time += CYCLE;
                }
            }
            0x0F => {
                self.page = (self.stack[0] >> 8) as u16;
                self.pc = self.stack[0] as u8;
                self.stack.rotate_left(1);
                self.time += 2 * CYCLE;
            }
            0x10 => self.outside_at = (self.outside_at + 1) & MASK,
            0x12 | 0x13 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                self.less(v, shifted);
            }
            0x14 | 0x15 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                self.less(shifted, v);
            }
            0x16 => {
                let v = match part {
                    1 => self.a as i8 as u32,
                    2 => self.a as i16 as u32,
                    _ => self.a,
                };
                self.a = self.result(v);
            }
            0x18 | 0x19 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                match part {
                    0 => self.a = v,
                    1 => self.outside = v,
                    2 => self.outside_at = v,
                    _ => self.far = v as u16 & 0x7FFF,
                }
            }
            0x1A | 0x1B | 0x3A | 0x3B => {
                let at = match value {
                    Some(v) => self.data_at.wrapping_add(v),
                    None => self.register(low, rom),
                };
                let at = at as usize & 0xFFF;
                if part == 3 || at >= 0xC00 {
                    return;
                }
                let shift = 8 * part;
                if op >> 10 < 0x20 {
                    self.data = self.data & !(0xFF << shift) | u32::from(self.ram[at]) << shift;
                } else {
                    self.ram[at] = (self.data >> shift) as u8;
                }
            }
            0x1C => self.table = self.tables[self.register(low, rom) as usize & 1023],
            0x1D => self.table = self.tables[usize::from(op & 1023)],
            0x1E | 0x1F => {
                let v = value.unwrap_or_else(|| self.register(low, rom)) as u16;
                self.far = match part {
                    0 => self.far & 0x7F00 | v & 0xFF,
                    1 => self.far & 0x00FF | (v & 0x7F) << 8,
                    _ => self.far,
                };
            }
            0x20 | 0x21 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                self.a = self.sum(shifted, v);
            }
            0x22 | 0x23 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                self.a = self.less(v, shifted);
            }
            0x24 | 0x25 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                self.a = self.less(shifted, v);
            }
            0x26 | 0x27 => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                let v = i64::from(wide(self.a)) * i64::from(wide(v));
                self.product = v as u64 & 0xFFFF_FFFF_FFFF;
            }
            0x28..=0x2F => {
                let v = value.unwrap_or_else(|| self.register(low, rom));
                let v = match op >> 11 & 3 {
                    0 => !(shifted ^ v),
                    1 => shifted ^ v,
                    2 => shifted & v,
                    _ => shifted | v,
                };
                self.a = self.result(v);
            }
            0x30..=0x37 => {
                let by = value.unwrap_or_else(|| self.register(low, rom)) & 31;
                let by = if by > 24 { 0 } else { by };
                let v = match op >> 11 & 3 {
                    0 => self.a >> by,
                    1 => (wide(self.a) >> by) as u32,
                    2 => self.a >> by | self.a << (24 - by),
                    _ => self.a << by,
                };
                self.a = self.result(v);
            }
            0x38 => {
                let v = if part == 1 { self.outside } else { self.a };
                self.set_register(low, v);
            }
            0x3C => {
                let v = self.register(low, rom);
                self.set_register(low, self.a);
                self.a = v;
            }
            0x3E => self.a = 0,
            0x3F => self.runs = false,
            // (Waits for what it reads, which is there at once.)
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_its_tables() {
        let t = tables();
        assert_eq!(t[0..4], [0xFF_FFFF, 0x80_0000, 0x40_0000, 0x2A_AAAA]);
        assert_eq!((t[0xFF], t[0x1FF]), (0x00_8080, 0xFF_7FDF));
        assert_eq!((t[0x27F], t[0x2FF], t[0x37F]), (0xFF_FB10, 0x75_CEB4, 0x51_7BB5));
        assert_eq!((t[0x380], t[0x3FF]), (0xFF_FFFF, 0x03_243A));
    }

    #[test]
    fn runs_a_program_of_the_games() {
        let program: [u16; 8] = [
            0x6405, // A = 5
            0x9C07, // times 7
            0x0000,
            0x6002,              // A = the product
            0xE060,              // R0 = A
            0x2A00 - 0x0200 + 7, // call 7
            0xFC00,              // stop
            0x8401,              // A += 1, and on to the stop after the last page's end
        ];
        let mut rom = vec![0; 0x1_0000];
        for (k, op) in program.iter().enumerate() {
            rom[0x8000 + 2 * k..][..2].copy_from_slice(&op.to_le_bytes());
        }
        rom[0x8010..0x8012].copy_from_slice(&0x3C00u16.to_le_bytes());
        let mut c = Cx4::default();
        for (at, v) in [(0x7F4A, 0x80), (0x7F4B, 1), (0x7F4F, 0)] {
            c.write(at, v, &rom);
        }
        assert_eq!(c.read(0x7F5E, 0), 0x40);
        c.run(1000, &rom);
        assert_eq!((c.read(0x7F5E, 0), c.read(0x7F80, 0), c.a), (0, 35, 36));
    }
}
