//! Epson's SPC7110: unpacks pictures from a ROM of its own beside the
//! game's, reads that ROM for it, multiplies and divides, and in one game
//! stands before a clock.

use serde::{Deserialize, Serialize};

use super::clock::Epson;

#[derive(Clone, Serialize, Deserialize)]
pub struct Spc7110 {
    regs: crate::bytes::Bytes<0x40>,
    unpacker: Unpacker,
    /// Bytes of the tile being read, and the next of them.
    tile: crate::bytes::Bytes<32>,
    place: u8,
    /// The data's ROM can be read: once a pointer was set.
    on: bool,
    pub clock: Option<Epson>,
    #[serde(skip)]
    pub remap: bool,
}

/// The data's ROM is after the game's.
const DATA: usize = 0x10_0000;

fn data(rom: &[u8], at: u32) -> u8 {
    let size = rom.len().saturating_sub(DATA);
    rom.get(DATA + super::mirrored(at as usize & 0xFF_FFFF, size))
        .copied()
        .unwrap_or(0)
}

impl Spc7110 {
    pub fn new(has_clock: bool) -> Self {
        let mut regs = crate::bytes::Bytes::default();
        regs[0x32] = 1;
        regs[0x33] = 2;
        Self {
            regs,
            unpacker: Unpacker::default(),
            tile: crate::bytes::Bytes::default(),
            place: 0,
            on: false,
            clock: has_clock.then(Epson::default),
            remap: false,
        }
    }

    /// Where in the ROM an address falls.
    pub fn rom_place(&self, at: u32) -> usize {
        let low = at as usize & 0xF_FFFF;
        match at as usize >> 20 & 3 {
            0 => low,
            k => DATA + (usize::from(self.regs[0x30 + k] & 7) << 20 | low),
        }
    }

    pub fn has_ram(&self) -> bool {
        self.regs[0x30] & 0x80 != 0
    }

    fn word(&self, at: usize) -> u32 {
        u32::from(self.regs[at]) | u32::from(self.regs[at + 1]) << 8
    }

    fn set_word(&mut self, at: usize, v: u32) {
        self.regs[at] = v as u8;
        self.regs[at + 1] = (v >> 8) as u8;
    }

    fn pointer(&self) -> u32 {
        self.word(0x11) | u32::from(self.regs[0x13]) << 16
    }

    fn set_pointer(&mut self, v: u32) {
        self.set_word(0x11, v);
        self.regs[0x13] = (v >> 16) as u8;
    }

    /// The offset to the pointer, with its sign or not.
    fn offset(&self) -> u32 {
        let v = self.word(0x14);
        if self.regs[0x18] & 8 != 0 { v as i16 as u32 } else { v }
    }

    pub fn read(&mut self, at: u16, open: u8, rom: &[u8]) -> u8 {
        let k = usize::from(at & 0xFF);
        let how = self.regs[0x18];
        match at {
            0x4810 | 0x481A if !self.on => 0,
            0x4800 => {
                let left = self.word(0x09).wrapping_sub(1);
                self.set_word(0x09, left);
                self.unpacked(rom)
            }
            0x480C => {
                let v = self.regs[0x0C];
                self.regs[0x0C] &= 0x7F;
                v
            }
            0x4810 => {
                let by = if how & 2 != 0 { self.offset() } else { 0 };
                let v = data(rom, self.pointer().wrapping_add(by));
                let step = match (how & 1 != 0, how & 4 != 0) {
                    (false, _) => 1,
                    (true, false) => self.word(0x16),
                    (true, true) => self.word(0x16) as i16 as u32,
                };
                if how & 0x10 != 0 {
                    self.set_word(0x14, self.word(0x14).wrapping_add(step));
                } else {
                    self.set_pointer(self.pointer().wrapping_add(step));
                }
                v
            }
            0x481A => {
                let at = self.pointer().wrapping_add(self.offset());
                if how & 0x60 == 0x60 {
                    self.set_pointer(at);
                }
                data(rom, at)
            }
            // (Its maths are done at once.)
            0x482F => self.regs[0x2F] & 0x7F,
            0x4801..=0x4834 => self.regs[k],
            0x4840 => u8::from(self.clock.as_ref().is_some_and(Epson::is_on)),
            0x4841 => self.clock.as_mut().map_or(open, Epson::read),
            0x4842 if self.clock.is_some() => 0x80,
            _ => open,
        }
    }

    pub fn write(&mut self, at: u16, v: u8, rom: &[u8], passed: i64) {
        let k = usize::from(at & 0xFF);
        if matches!(at, 0x4801..=0x4834) && !matches!(k, 0x0C | 0x10 | 0x1A | 0x28..=0x2D | 0x2F) {
            self.regs[k] = v;
        }
        let how = self.regs[0x18];
        match at {
            0x4806 => self.start(rom),
            0x4813 => self.on = true,
            0x4814 if how & 0x60 == 0x20 => {
                let by = self.word(0x14) & 0xFF;
                let by = if how & 8 != 0 { by as i8 as u32 } else { by };
                self.set_pointer(self.pointer().wrapping_add(by));
            }
            0x4815 if how & 0x60 == 0x40 => self.set_pointer(self.pointer().wrapping_add(self.offset())),
            0x4825 | 0x4827 => self.calculate(at == 0x4827),
            0x482E => self.regs[0x20..0x2E].fill(0),
            0x4830..=0x4833 => self.remap = true,
            0x4840 => {
                if let Some(c) = &mut self.clock {
                    c.select(v & 1 != 0, passed);
                }
            }
            0x4841 => {
                if let Some(c) = &mut self.clock {
                    c.write(v);
                }
            }
            _ => {}
        }
    }

    fn calculate(&mut self, divides: bool) {
        let signed = self.regs[0x2E] & 1 != 0;
        let low = self.word(0x20);
        if !divides {
            let by = self.word(0x24);
            let v = if signed {
                (i32::from(low as i16) * i32::from(by as i16)) as u32
            } else {
                low * by
            };
            self.set_word(0x28, v);
            self.set_word(0x2A, v >> 16);
            return;
        }
        let a = low | self.word(0x22) << 16;
        let b = self.word(0x26);
        let (v, rest) = if b == 0 {
            (0, a & 0xFFFF)
        } else if signed {
            let (a, b) = (i64::from(a as i32), i64::from(b as i16));
            ((a / b) as u32, (a % b) as u32)
        } else {
            (a / b, a % b)
        };
        self.set_word(0x28, v);
        self.set_word(0x2A, v >> 16);
        self.set_word(0x2C, rest);
    }

    /// Unpacks the picture its directory's entry tells.
    fn start(&mut self, rom: &[u8]) {
        let base = self.word(0x01) | u32::from(self.regs[0x03]) << 16;
        let entry = base.wrapping_add(4 * u32::from(self.regs[0x04]));
        let [mode, a, b, c] = std::array::from_fn(|k| data(rom, entry.wrapping_add(k as u32)));
        self.unpacker = Unpacker::new(mode.min(2), u32::from_be_bytes([0, a, b, c]), rom);
        self.place = 0;
        if self.regs[0x0B] & 2 != 0 {
            for _ in 0..self.word(0x05) {
                self.unpacker.row(rom);
            }
        }
        self.regs[0x0C] |= 0x80;
    }

    pub fn unpacked(&mut self, rom: &[u8]) -> u8 {
        if self.place == 0 {
            for row in 0..8 {
                let v = self.unpacker.row(rom);
                match self.unpacker.mode {
                    0 => self.tile[row] = v[0],
                    1 => self.tile[2 * row..2 * row + 2].copy_from_slice(&v[..2]),
                    _ => {
                        self.tile[2 * row..2 * row + 2].copy_from_slice(&v[..2]);
                        self.tile[2 * row + 16..2 * row + 18].copy_from_slice(&v[2..]);
                    }
                }
            }
        }
        let v = self.tile[usize::from(self.place & 31)];
        self.place = (self.place + 1) & ((8 << self.unpacker.mode) - 1);
        v
    }
}

/// How sure the chip is of a context's next bit: its share of the range for
/// the less likely one, and where each leads.
const STATES: [(u8, u8, u8); 53] = [
    (90, 1, 1),
    (37, 6, 2),
    (17, 8, 3),
    (8, 10, 4),
    (3, 12, 5),
    (1, 15, 5),
    (90, 7, 7),
    (63, 19, 8),
    (44, 21, 9),
    (32, 22, 10),
    (23, 23, 11),
    (17, 25, 12),
    (12, 26, 13),
    (9, 28, 14),
    (7, 29, 15),
    (5, 31, 16),
    (4, 32, 17),
    (3, 34, 18),
    (2, 35, 5),
    (90, 20, 20),
    (72, 39, 21),
    (58, 40, 22),
    (46, 42, 23),
    (38, 44, 24),
    (31, 45, 25),
    (25, 46, 26),
    (21, 25, 27),
    (17, 26, 28),
    (14, 26, 29),
    (11, 27, 30),
    (9, 28, 31),
    (8, 29, 32),
    (7, 30, 33),
    (5, 31, 34),
    (4, 33, 35),
    (4, 33, 36),
    (3, 34, 37),
    (2, 35, 38),
    (2, 36, 5),
    (88, 39, 40),
    (77, 47, 41),
    (67, 48, 42),
    (59, 49, 43),
    (52, 50, 44),
    (46, 51, 45),
    (41, 44, 46),
    (37, 45, 24),
    (86, 47, 48),
    (79, 47, 49),
    (71, 48, 50),
    (65, 49, 51),
    (60, 50, 52),
    (55, 51, 43),
];

/// An arithmetic decoder: of bits, or of pixels told from those around.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Unpacker {
    /// Bits a pixel, as a power of two.
    mode: u8,
    at: u32,
    range: u8,
    value: u16,
    /// Bits of the value's low byte not used yet.
    left: u8,
    /// Of each context: how sure it is, and whether 1 is the likely bit.
    states: [u8; 32],
    flips: [u8; 32],
    /// The pixels so far, the last one lowest.
    out: u64,
    /// The colours, the last used first.
    order: [u8; 16],
    /// The colour that was above to the left.
    corner: u8,
}

impl Unpacker {
    fn new(mode: u8, at: u32, rom: &[u8]) -> Self {
        Self {
            mode,
            at: at.wrapping_add(1),
            range: 255,
            value: u16::from(data(rom, at)) << 8,
            order: std::array::from_fn(|k| k as u8),
            ..Self::default()
        }
    }

    fn bit(&mut self, context: usize, rom: &[u8]) -> u8 {
        let (share, less, more) = STATES[usize::from(self.states[context]).min(52)];
        let likely = self.flips[context];
        let range = self.range.wrapping_sub(share);
        let bit = if (self.value >> 8) as u8 > range {
            self.value = self.value.wrapping_sub(u16::from(range.wrapping_add(1)) << 8);
            self.range = share.wrapping_sub(1);
            if self.range > 79 {
                self.flips[context] ^= 1;
            }
            self.states[context] = less;
            likely ^ 1
        } else {
            self.range = range;
            if range <= 126 {
                self.states[context] = more;
            }
            likely
        };
        while self.range <= 126 {
            if self.left == 0 {
                self.value |= u16::from(data(rom, self.at));
                self.at = self.at.wrapping_add(1);
                self.left = 8;
            }
            self.range = self.range << 1 | 1;
            self.value <<= 1;
            self.left -= 1;
        }
        bit
    }

    /// Eight pixels, as the bytes of their planes.
    fn row(&mut self, rom: &[u8]) -> [u8; 4] {
        match self.mode {
            0 => {
                for half in [0, 15] {
                    let mut v = 0;
                    for k in 0..4 {
                        v = v << 1 | usize::from(self.bit(half + (1 << k) - 1 + v, rom));
                    }
                    self.out = self.out << 4 | (self.out >> 12 ^ v as u64) & 15;
                }
                [self.out as u8, 0, 0, 0]
            }
            1 => {
                for _ in 0..8 {
                    let (a, b) = ((self.out >> 2 & 3) as u8, (self.out >> 14 & 3) as u8);
                    let context = self.around(a, b);
                    let high = self.bit(context, rom);
                    let low = self.bit(context * 2 + 5 + usize::from(high), rom);
                    self.pixel(a, b, high << 1 | low);
                }
                [self.plane(1), self.plane(0), 0, 0]
            }
            _ => {
                for _ in 0..8 {
                    let (a, b) = ((self.out & 15) as u8, (self.out >> 28 & 15) as u8);
                    let mut v = usize::from(self.bit(0, rom));
                    v = v << 1 | usize::from(self.bit(1 + v, rom));
                    let context = if v >> 1 != 0 {
                        11 + v
                    } else {
                        self.around(a, b) + 3 + 5 * (v & 1)
                    };
                    v = v << 1 | usize::from(self.bit(context, rom));
                    let next = [0, 0, 0, 15, 17, 19, 21, 23, 25, 25, 25, 25, 25, 27, 29][context];
                    v = v << 1 | usize::from(self.bit(next + (v & 1), rom));
                    self.pixel(a, b, v as u8);
                }
                [self.plane(3), self.plane(2), self.plane(1), self.plane(0)]
            }
        }
    }

    fn plane(&self, k: u32) -> u8 {
        let bits = 1 << self.mode;
        (0..8)
            .rev()
            .fold(0, |v, p| v << 1 | (self.out >> (p * bits + k) & 1) as u8)
    }

    /// Which of the pixels around the next one are the same.
    fn around(&self, a: u8, b: u8) -> usize {
        match (a == b, b == self.corner, a == self.corner) {
            (true, true, _) => 0,
            (true, false, _) => 1,
            (_, true, _) => 2,
            (.., true) => 3,
            _ => 4,
        }
    }

    /// The pixel `v`-th in the order of the likely colours.
    fn pixel(&mut self, a: u8, b: u8, v: u8) {
        fn first(order: &mut [u8; 16], color: u8) {
            let at = order.iter().position(|v| *v == color).unwrap_or(0);
            order[..=at].rotate_right(1);
        }
        first(&mut self.order, a);
        let mut now = self.order;
        for color in [self.corner, b, a] {
            first(&mut now, color);
        }
        self.out = self.out << (1 << self.mode) | u64::from(now[usize::from(v)]);
        self.corner = b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &[u8; 64] = b"Test123.ABCDABCDAAAAAAAAaaaabbbbccccdddd7654321076543210.Test123";

    /// The same text in each of its modes.
    const PACKED: [&str; 3] = [
        "68913615F8BF42352F673DB7AA05B4F7707A2620EA582C096100C5008C6FFFD1429DEE7F7287DFD65F9265",
        "4BF6801E3A4C426CDA160FC644ED641077AF500005C0012722B0835105324A1E7493087607E53212B4999E55A3F8",
        "13B327A6F45CD8ED6C6DF87680A78720394B371ACC3FE43DBE652D897E0B0AD346D50C1FD381F3ADDDE85CC0BD62AACBF8B538",
    ];

    #[test]
    fn unpacks() {
        for (mode, packed) in PACKED.iter().enumerate() {
            let mut rom = vec![0; 0x20_0000];
            rom[DATA..DATA + 4].copy_from_slice(&[mode as u8, 0, 1, 0]);
            for (k, two) in packed.as_bytes().chunks(2).enumerate() {
                rom[DATA + 0x100 + k] = u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap();
            }
            let mut s = Spc7110::new(false);
            for at in [0x4801, 0x4802, 0x4803, 0x4804, 0x480B, 0x4805, 0x4806] {
                s.write(at, 0, &rom, 0);
            }
            assert_eq!(s.read(0x480C, 0, &rom) & 0x80, 0x80);
            let text: Vec<u8> = (0..64).map(|_| s.read(0x4800, 0, &rom)).collect();
            assert_eq!(text, TEXT, "mode {mode}");
        }
    }

    #[test]
    fn calculates_and_reads() {
        let rom: Vec<u8> = (0..0x20_0000u32).map(|k| k as u8).collect();
        let mut s = Spc7110::new(false);
        let put = |s: &mut Spc7110, all: &[(u16, u8)]| all.iter().for_each(|(at, v)| s.write(*at, *v, &rom, 0));
        put(&mut s, &[(0x4820, 7), (0x4821, 1), (0x4826, 10), (0x4827, 0)]);
        assert_eq!((s.read(0x4828, 0, &rom), s.read(0x482C, 0, &rom)), (26, 3));
        // From 10 on, every third.
        put(&mut s, &[(0x4811, 10), (0x4813, 0), (0x4816, 3), (0x4818, 1)]);
        assert_eq!([0; 3].map(|_| s.read(0x4810, 0, &rom)), [10, 13, 16]);
    }
}
