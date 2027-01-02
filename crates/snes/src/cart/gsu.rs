//! The Super FX (GSU): a small processor of Argonaut's that draws into the
//! cartridge's RAM, pixel by pixel, with a cache for its code and buffers
//! for what it reads and writes.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;

/// Bits of its status (SFR).
mod flag {
    pub const Z: u16 = 1 << 1;
    pub const C: u16 = 1 << 2;
    pub const S: u16 = 1 << 3;
    pub const V: u16 = 1 << 4;
    pub const GO: u16 = 1 << 5;
    pub const ALT: u16 = 3 << 8;
    pub const B: u16 = 1 << 12;
    pub const IRQ: u16 = 1 << 15;
}

/// Eight pixels of a line, on their way to the RAM.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Pixels {
    x: u8,
    y: u8,
    /// Those drawn, the leftmost first.
    drawn: u8,
    colors: [u8; 8],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Gsu {
    r: [u16; 16],
    sfr: u16,
    /// A register's low byte, until the high one is written.
    low: u8,
    /// The registers the next instruction reads and writes.
    from: u8,
    to: u8,
    /// The next instruction, read ahead.
    pipe: u8,
    /// R15 was written: it is where to go on.
    jumped: bool,

    /// Banks: of the code, the ROM's data and the RAM's.
    pbr: u8,
    rombr: u8,
    rambr: u8,
    /// The cache: where its code is from, and the lines that are there.
    cbr: u16,
    lines: u32,
    cache: Bytes<512>,

    scbr: u8,
    scmr: u8,
    colr: u8,
    por: u8,
    cfgr: u8,
    /// At 21 MHz, not 10.
    fast: bool,
    pixels: Pixels,

    /// The byte at R14, read ahead.
    ahead: u8,
    /// The last address used in the RAM.
    last: u16,

    /// The chip's time, and when the ROM and the RAM are free.
    time: u64,
    rom_at: u64,
    ram_at: u64,

    /// The console sees the ROM and the RAM, or not, as of now.
    #[serde(skip)]
    pub remap: bool,
}

/// The cartridge's memories, as the chip reaches them.
pub struct Memory<'a> {
    pub rom: &'a [u8],
    pub ram: &'a mut [u8],
    pub mask: usize,
    pub written: &'a mut bool,
}

impl Memory<'_> {
    /// An address of the chip's banks 00 to 5F, as a place in the ROM.
    fn rom(&self, bank: u8, at: u16) -> u8 {
        let place = if bank & 0x40 == 0 {
            usize::from(bank & 0x3F) << 15 | usize::from(at & 0x7FFF)
        } else {
            usize::from(bank & 0x1F) << 16 | usize::from(at)
        };
        let size = self.rom.len().next_power_of_two();
        self.rom.get(place & (size - 1)).copied().unwrap_or(0xFF)
    }

    fn get(&self, at: usize) -> u8 {
        self.ram.get(at & self.mask).copied().unwrap_or(0)
    }

    fn set(&mut self, at: usize, v: u8) {
        if let Some(to) = self.ram.get_mut(at & self.mask) {
            *to = v;
            *self.written = true;
        }
    }
}

impl Default for Gsu {
    fn default() -> Self {
        Self {
            r: [0; 16],
            sfr: 0,
            low: 0,
            from: 0,
            to: 0,
            pipe: 1,
            jumped: false,
            pbr: 0,
            rombr: 0,
            rambr: 0,
            cbr: 0,
            lines: 0,
            cache: Bytes::default(),
            scbr: 0,
            scmr: 0,
            colr: 0,
            por: 0,
            cfgr: 0,
            fast: false,
            pixels: Pixels::default(),
            ahead: 0,
            last: 0,
            time: 0,
            rom_at: 0,
            ram_at: 0,
            remap: false,
        }
    }
}

impl Gsu {
    pub fn is_sound(&self) -> bool {
        self.from < 16 && self.to < 16
    }

    pub fn runs(&self) -> bool {
        self.sfr & flag::GO != 0
    }

    pub fn irq(&self) -> bool {
        self.sfr & flag::IRQ != 0 && self.cfgr & 0x80 == 0
    }

    /// The chip has the ROM, and the console does not.
    pub fn has_rom(&self) -> bool {
        self.runs() && self.scmr & 0x10 != 0
    }

    pub fn has_ram(&self) -> bool {
        self.runs() && self.scmr & 0x08 != 0
    }

    /// What the console reads in the ROM's place meanwhile: vectors into its
    /// own RAM.
    pub fn vector(at: u32) -> u8 {
        match at & 15 {
            n if n & 1 != 0 => 1,
            4 => 4,
            10 => 8,
            14 => 12,
            _ => 0,
        }
    }

    pub fn read(&mut self, at: u16, open: u8) -> u8 {
        match at {
            0x3000..=0x301F => self.r[usize::from(at >> 1 & 15)].to_le_bytes()[usize::from(at & 1)],
            0x3030 => self.sfr as u8,
            0x3031 => {
                let v = (self.sfr >> 8) as u8;
                self.sfr &= !flag::IRQ;
                v
            }
            0x3034 => self.pbr,
            0x3036 => self.rombr,
            // Its version.
            0x303B => 4,
            0x303C => self.rambr,
            0x303E => self.cbr as u8,
            0x303F => (self.cbr >> 8) as u8,
            0x3100..=0x32FF => self.cache[usize::from((at - 0x3100).wrapping_add(self.cbr) & 0x1FF)],
            _ => open,
        }
    }

    pub fn write(&mut self, at: u16, v: u8, m: &Memory) {
        match at {
            0x3000..=0x301F => {
                if at & 1 == 0 {
                    self.low = v;
                    return;
                }
                let k = at >> 1 & 15;
                self.r[usize::from(k)] = u16::from_le_bytes([self.low, v]);
                if k == 14 {
                    self.read_ahead(m);
                }
                if k == 15 && !self.runs() {
                    self.sfr |= flag::GO;
                    self.remap = true;
                }
            }
            0x3030 => {
                self.sfr = self.sfr & 0xFF00 | u16::from(v & 0x7E);
                if !self.runs() {
                    self.cbr = 0;
                    self.lines = 0;
                }
                self.remap = true;
            }
            0x3031 => self.sfr = self.sfr & 0xFF | u16::from(v) << 8,
            0x3034 => {
                self.pbr = v & 0x7F;
                self.lines = 0;
            }
            0x3037 => self.cfgr = v,
            0x3038 => self.scbr = v,
            0x3039 => self.fast = v & 1 != 0,
            0x303A => {
                self.scmr = v;
                self.remap = true;
            }
            0x3100..=0x32FF => {
                let at = usize::from((at - 0x3100).wrapping_add(self.cbr) & 0x1FF);
                self.cache[at] = v;
                if at & 15 == 15 {
                    self.lines |= 1 << (at >> 4);
                }
            }
            _ => {}
        }
    }

    /// Runs until the console's clock.
    pub fn run(&mut self, clock: u64, m: &mut Memory) {
        if !self.runs() {
            self.time = clock;
            return;
        }
        while self.time < clock {
            // Without the ROM or the RAM, it waits as it needs them.
            if self.scmr & 0x18 != 0x18 && self.waits() {
                self.time = clock;
                return;
            }
            self.step(m);
            if !self.runs() {
                self.time = clock;
                self.remap = true;
                return;
            }
        }
    }

    fn waits(&self) -> bool {
        let (rom, ram) = (self.scmr & 0x10 != 0, self.scmr & 0x08 != 0);
        let away = |at: u16| {
            let cached = at.wrapping_sub(self.cbr) < 512 && self.lines >> (at >> 4 & 31) & 1 != 0;
            !cached && if self.pbr < 0x60 { !rom } else { !ram }
        };
        let alt = self.sfr & flag::ALT != 0;
        let here = self.r[15];
        away(here)
            || match self.pipe {
                0x30..=0x3B | 0x40..=0x4C | 0x90 => !ram,
                0xA0..=0xAF => !ram && alt || away(here.wrapping_add(1)),
                0xF0..=0xFF => !ram && alt || away(here.wrapping_add(1)) || away(here.wrapping_add(2)),
                0xDF | 0xEF => !rom,
                _ => false,
            }
    }

    // Time and memory.

    #[inline]
    fn cycles(&mut self, n: u64) {
        self.time += if self.fast { n } else { 2 * n };
    }

    /// How long a byte of the ROM or the RAM takes.
    #[inline]
    fn slow(&self) -> u64 {
        if self.fast { 5 } else { 6 }
    }

    /// Starts reading the byte at R14.
    fn read_ahead(&mut self, m: &Memory) {
        self.ahead = m.rom(self.rombr, self.r[14]);
        self.rom_at = self.rom_at.max(self.time) + self.slow();
    }

    fn rom_byte(&mut self) -> u8 {
        self.time = self.time.max(self.rom_at);
        self.ahead
    }

    fn ram_place(&self, at: u16) -> usize {
        usize::from(self.rambr & 1) << 16 | usize::from(at)
    }

    fn load(&mut self, at: u16, wide: bool, m: &Memory) -> u16 {
        self.last = at;
        self.time = self.time.max(self.ram_at) + self.slow() * if wide { 2 } else { 1 };
        let low = u16::from(m.get(self.ram_place(at)));
        if wide {
            low | u16::from(m.get(self.ram_place(at ^ 1))) << 8
        } else {
            low
        }
    }

    /// Written while the chip goes on, unless it is still at the one before.
    fn store(&mut self, at: u16, v: u16, wide: bool, m: &mut Memory) {
        self.time = self.time.max(self.ram_at);
        self.ram_at = self.time + self.slow() * if wide { 2 } else { 1 };
        m.set(self.ram_place(at), v as u8);
        if wide {
            m.set(self.ram_place(at ^ 1), (v >> 8) as u8);
        }
    }

    fn code(&mut self, at: u16, m: &Memory) -> u8 {
        if self.pbr < 0x60 {
            m.rom(self.pbr, at)
        } else {
            m.get(usize::from(self.pbr & 1) << 16 | usize::from(at))
        }
    }

    #[inline]
    fn fetch(&mut self, at: u16, m: &Memory) -> u8 {
        if at.wrapping_sub(self.cbr) < 512 {
            let place = usize::from(at & 511);
            if self.lines >> (place >> 4) & 1 != 0 {
                self.cycles(1);
                return self.cache[place];
            }
            return self.fill(at, m);
        }
        self.fetch_slowly(at, m)
    }

    fn fetch_slowly(&mut self, at: u16, m: &Memory) -> u8 {
        let free = if self.pbr < 0x60 { self.rom_at } else { self.ram_at };
        self.time = self.time.max(free) + self.slow();
        self.code(at, m)
    }

    #[cold]
    fn fill(&mut self, at: u16, m: &Memory) -> u8 {
        let free = if self.pbr < 0x60 { self.rom_at } else { self.ram_at };
        self.time = self.time.max(free) + 16 * self.slow();
        for k in 0..16 {
            let from = at & !15 | k;
            self.cache[usize::from(from & 511)] = self.code(from, m);
        }
        self.lines |= 1 << (at >> 4 & 31);
        self.cache[usize::from(at & 511)]
    }

    /// The next byte of the instruction.
    fn operand(&mut self, m: &Memory) -> u8 {
        self.r[15] = self.r[15].wrapping_add(1);
        let next = self.fetch(self.r[15], m);
        std::mem::replace(&mut self.pipe, next)
    }

    // Pixels.

    fn depth(&self) -> u32 {
        [2, 4, 4, 8][usize::from(self.scmr & 3)]
    }

    /// Where the first two planes of a line of eight pixels are.
    fn place(&self, x: u8, y: u8) -> usize {
        let (x, y) = (usize::from(x), usize::from(y));
        let (column, row) = (x >> 3, y >> 3);
        let height = if self.por & 0x10 != 0 {
            3
        } else {
            self.scmr >> 2 & 1 | self.scmr >> 4 & 2
        };
        let tile = match height {
            0 => column * 0x10 + row,
            1 => column * 0x14 + row,
            2 => column * 0x18 + row,
            _ => (y >> 7) << 9 | (x >> 7) << 8 | (row & 15) << 4 | column & 15,
        };
        tile * 8 * self.depth() as usize + (usize::from(self.scbr) << 10) + 2 * (y & 7)
    }

    fn plot(&mut self, m: &mut Memory) {
        let (x, y) = (self.r[1] as u8, self.r[2] as u8);
        let deep = self.scmr & 3 == 3;
        let mut color = self.colr;
        if self.por & 2 != 0 && !deep {
            if (x ^ y) & 1 != 0 {
                color >>= 4;
            }
            color &= 15;
        }
        if self.por & 1 == 0 {
            let seen = match self.scmr & 3 {
                0 => 0x03,
                3 if self.por & 8 == 0 => 0xFF,
                _ => 0x0F,
            };
            if color & seen == 0 {
                return;
            }
        }
        if (self.pixels.x, self.pixels.y) != (x & 0xF8, y) {
            self.flush(m);
            self.pixels.x = x & 0xF8;
            self.pixels.y = y;
        }
        self.pixels.colors[usize::from(x & 7)] = color;
        self.pixels.drawn |= 0x80 >> (x & 7);
        if self.pixels.drawn == 0xFF {
            self.flush(m);
        }
    }

    /// Writes the pixels held, as the chip goes on.
    fn flush(&mut self, m: &mut Memory) {
        let drawn = std::mem::take(&mut self.pixels.drawn);
        if drawn == 0 {
            return;
        }
        let depth = self.depth();
        let place = self.place(self.pixels.x, self.pixels.y);
        for plane in 0..depth {
            let mut bits = 0;
            for color in self.pixels.colors {
                bits = bits << 1 | color >> plane & 1;
            }
            let at = place + (plane as usize >> 1) * 16 + (plane as usize & 1);
            let old = if drawn == 0xFF { 0 } else { m.get(at) & !drawn };
            m.set(at, old | bits & drawn);
        }
        let bytes = if drawn == 0xFF { depth } else { 2 * depth };
        self.time = self.time.max(self.ram_at);
        self.ram_at = self.time + self.slow() * u64::from(bytes);
    }

    fn pixel(&mut self, m: &mut Memory) -> u8 {
        self.flush(m);
        let (x, y) = (self.r[1] as u8, self.r[2] as u8);
        let place = self.place(x, y);
        let depth = self.depth();
        let v = (0..depth).fold(0, |v, plane| {
            let at = place + (plane as usize >> 1) * 16 + (plane as usize & 1);
            v | (m.get(at) >> (7 - (x & 7)) & 1) << plane
        });
        self.time = self.time.max(self.ram_at) + self.slow() * u64::from(depth);
        v
    }

    fn set_color(&mut self, v: u8) {
        let v = if self.por & 4 != 0 { v & 0xF0 | v >> 4 } else { v };
        self.colr = if self.por & 8 != 0 {
            self.colr & 0xF0 | v & 0x0F
        } else {
            v
        };
    }

    // Instructions.

    fn set(&mut self, k: u8, v: u16, m: &Memory) {
        self.r[usize::from(k)] = v;
        match k {
            14 => self.read_ahead(m),
            15 => self.jumped = true,
            _ => {}
        }
    }

    fn result(&mut self, v: u16, m: &Memory) {
        self.set_zs(v);
        self.set(self.to, v, m);
    }

    fn set_zs(&mut self, v: u16) {
        self.sfr &= !(flag::Z | flag::S);
        if v == 0 {
            self.sfr |= flag::Z;
        }
        if v & 0x8000 != 0 {
            self.sfr |= flag::S;
        }
    }

    fn put(&mut self, bit: u16, on: bool) {
        self.sfr = if on { self.sfr | bit } else { self.sfr & !bit };
    }

    fn has(&self, bit: u16) -> bool {
        self.sfr & bit != 0
    }

    /// A sum: of a complement, for a difference.
    fn sum(&mut self, a: u16, b: u16, carry: bool) -> u16 {
        let r = u32::from(a) + u32::from(b) + u32::from(carry);
        self.put(flag::C, r > 0xFFFF);
        self.put(flag::V, !(a ^ b) & (a ^ r as u16) & 0x8000 != 0);
        r as u16
    }

    fn branch(&mut self, go: bool, m: &Memory) {
        let by = self.operand(m) as i8;
        if go {
            self.r[15] = self.r[15].wrapping_add(by as u16);
            self.jumped = true;
        }
    }

    fn step(&mut self, m: &mut Memory) {
        let op = self.pipe;
        self.pipe = self.fetch(self.r[15], m);
        self.jumped = false;
        if self.execute(op, m) {
            self.sfr &= !(flag::ALT | flag::B);
            self.from = 0;
            self.to = 0;
        }
        if !self.jumped {
            self.r[15] = self.r[15].wrapping_add(1);
        }
    }

    /// False: what it set up is for the next instruction.
    fn execute(&mut self, op: u8, m: &mut Memory) -> bool {
        let n = op & 15;
        let alt = self.sfr >> 8 & 3;
        let source = self.r[usize::from(self.from)];
        let other = self.r[usize::from(n)];
        match op {
            0x00 => {
                self.flush(m);
                self.sfr &= !flag::GO;
                if self.cfgr & 0x80 == 0 {
                    self.sfr |= flag::IRQ;
                }
                self.pipe = 1;
            }
            0x01 => {}
            0x02 => {
                let here = self.r[15] & 0xFFF0;
                if self.cbr != here {
                    self.cbr = here;
                    self.lines = 0;
                }
            }
            0x03 => {
                self.put(flag::C, source & 1 != 0);
                self.result(source >> 1, m);
            }
            0x04 => {
                let v = source << 1 | u16::from(self.has(flag::C));
                self.put(flag::C, source & 0x8000 != 0);
                self.result(v, m);
            }
            0x05..=0x0F => {
                let less = self.has(flag::S) != self.has(flag::V);
                let go = match op {
                    0x05 => true,
                    0x06 => !less,
                    0x07 => less,
                    0x08 => !self.has(flag::Z),
                    0x09 => self.has(flag::Z),
                    0x0A => !self.has(flag::S),
                    0x0B => self.has(flag::S),
                    0x0C => !self.has(flag::C),
                    0x0D => self.has(flag::C),
                    0x0E => !self.has(flag::V),
                    _ => self.has(flag::V),
                };
                self.branch(go, m);
                return false;
            }
            0x10..=0x1F => {
                if !self.has(flag::B) {
                    self.to = n;
                    return false;
                }
                self.set(n, source, m);
            }
            0x20..=0x2F => {
                self.from = n;
                self.to = n;
                self.sfr |= flag::B;
                return false;
            }
            0x30..=0x3B => {
                self.last = other;
                self.store(other, source, alt & 1 == 0, m);
            }
            0x3C => {
                self.r[12] = self.r[12].wrapping_sub(1);
                self.set_zs(self.r[12]);
                if self.r[12] != 0 {
                    self.r[15] = self.r[13];
                    self.jumped = true;
                }
            }
            0x3D..=0x3F => {
                self.sfr = self.sfr & !flag::B | u16::from(op - 0x3C) << 8;
                return false;
            }
            0x40..=0x4B => {
                let v = self.load(other, alt & 1 == 0, m);
                self.set(self.to, v, m);
            }
            0x4C if alt & 1 == 0 => {
                self.plot(m);
                self.r[1] = self.r[1].wrapping_add(1);
            }
            0x4C => {
                let v = self.pixel(m);
                self.result(u16::from(v), m);
            }
            0x4D => self.result(source.swap_bytes(), m),
            0x4E if alt & 1 == 0 => self.set_color(source as u8),
            0x4E => self.por = source as u8 & 0x1F,
            0x4F => self.result(!source, m),
            0x50..=0x5F => {
                let b = if alt & 2 != 0 { u16::from(n) } else { other };
                let carry = alt & 1 != 0 && self.has(flag::C);
                let v = self.sum(source, b, carry);
                self.result(v, m);
            }
            0x60..=0x6F => {
                let b = if alt == 2 { u16::from(n) } else { other };
                let carry = alt != 1 || self.has(flag::C);
                let v = self.sum(source, !b, carry);
                if alt == 3 {
                    self.set_zs(v);
                } else {
                    self.result(v, m);
                }
            }
            0x70 => {
                let v = self.r[7] & 0xFF00 | self.r[8] >> 8;
                self.set(self.to, v, m);
                self.put(flag::V, v & 0xC0C0 != 0);
                self.put(flag::S, v & 0x8080 != 0);
                self.put(flag::C, v & 0xE0E0 != 0);
                self.put(flag::Z, v & 0xF0F0 != 0);
            }
            0x71..=0x7F => {
                let b = if alt & 2 != 0 { u16::from(n) } else { other };
                let b = if alt & 1 != 0 { !b } else { b };
                self.result(source & b, m);
            }
            0x80..=0x8F => {
                let b = if alt & 2 != 0 { u16::from(n) } else { other };
                let v = if alt & 1 != 0 {
                    (source & 0xFF) * (b & 0xFF)
                } else {
                    (i16::from(source as i8) * i16::from(b as i8)) as u16
                };
                self.result(v, m);
                if self.cfgr & 0x20 == 0 {
                    self.cycles(1);
                }
            }
            0x90 => self.store(self.last, source, true, m),
            0x91..=0x94 => self.r[11] = self.r[15].wrapping_add(u16::from(n)),
            0x95 => self.result(source as i8 as u16, m),
            0x96 => {
                self.put(flag::C, source & 1 != 0);
                let v = if alt & 1 != 0 && source == 0xFFFF {
                    0
                } else {
                    (source as i16 >> 1) as u16
                };
                self.result(v, m);
            }
            0x97 => {
                let v = source >> 1 | u16::from(self.has(flag::C)) << 15;
                self.put(flag::C, source & 1 != 0);
                self.result(v, m);
            }
            0x98..=0x9D if alt & 1 == 0 => self.set(15, other, m),
            0x98..=0x9D => {
                self.pbr = other as u8 & 0x7F;
                self.set(15, source, m);
                self.cbr = source & 0xFFF0;
                self.lines = 0;
            }
            0x9E => {
                let v = source & 0xFF;
                self.result(v, m);
                self.put(flag::S, v & 0x80 != 0);
            }
            0x9F => {
                let v = (i32::from(source as i16) * i32::from(self.r[6] as i16)) as u32;
                if alt & 1 != 0 {
                    self.set(4, v as u16, m);
                }
                self.result((v >> 16) as u16, m);
                self.put(flag::C, v & 0x8000 != 0);
                self.cycles(if self.cfgr & 0x20 != 0 { 3 } else { 7 });
            }
            0xA0..=0xAF => {
                let v = self.operand(m);
                match alt {
                    0 => self.set(n, v as i8 as u16, m),
                    2 => {
                        self.last = u16::from(v) << 1;
                        let v = self.r[usize::from(n)];
                        self.store(self.last, v, true, m);
                    }
                    _ => {
                        let v = self.load(u16::from(v) << 1, true, m);
                        self.set(n, v, m);
                    }
                }
            }
            0xB0..=0xBF => {
                if !self.has(flag::B) {
                    self.from = n;
                    return false;
                }
                self.result(other, m);
                self.put(flag::V, other & 0x80 != 0);
            }
            0xC0 => {
                let v = source >> 8;
                self.result(v, m);
                self.put(flag::S, v & 0x80 != 0);
            }
            0xC1..=0xCF => {
                let b = if alt & 2 != 0 { u16::from(n) } else { other };
                let v = if alt & 1 != 0 { source ^ b } else { source | b };
                self.result(v, m);
            }
            0xD0..=0xDE => {
                let v = other.wrapping_add(1);
                self.set_zs(v);
                self.set(n, v, m);
            }
            0xDF => match alt {
                2 => {
                    self.time = self.time.max(self.ram_at);
                    self.rambr = source as u8 & 1;
                }
                3 => {
                    self.time = self.time.max(self.rom_at);
                    self.rombr = source as u8 & 0x7F;
                }
                _ => {
                    let v = self.rom_byte();
                    self.set_color(v);
                }
            },
            0xE0..=0xEE => {
                let v = other.wrapping_sub(1);
                self.set_zs(v);
                self.set(n, v, m);
            }
            0xEF => {
                let v = u16::from(self.rom_byte());
                let v = match alt {
                    0 => v,
                    1 => source & 0xFF | v << 8,
                    2 => source & 0xFF00 | v,
                    _ => v as i8 as u16,
                };
                self.set(self.to, v, m);
            }
            0xF0..=0xFF => {
                let v = u16::from_le_bytes([self.operand(m), self.operand(m)]);
                match alt {
                    0 => self.set(n, v, m),
                    2 => {
                        self.last = v;
                        let of = self.r[usize::from(n)];
                        self.store(v, of, true, m);
                    }
                    _ => {
                        let v = self.load(v, true, m);
                        self.set(n, v, m);
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program in the cache, as the console starts one.
    fn run(program: &[u8], setup: &[(u16, u16)]) -> (Gsu, Vec<u8>) {
        let (rom, mut ram, mut written) = (vec![0x5A; 0x8000], vec![0; 0x8000], false);
        let mut g = Gsu::default();
        let mut m = Memory {
            rom: &rom,
            ram: &mut ram,
            mask: 0x7FFF,
            written: &mut written,
        };
        g.write(0x303A, 0x39, &m);
        g.write(0x3039, 1, &m);
        for k in 0..program.len().next_multiple_of(16) {
            g.write(0x3100 + k as u16, program.get(k).copied().unwrap_or(0), &m);
        }
        for (k, v) in setup.iter().chain([&(15, 0)]) {
            g.write(0x3000 + 2 * k, *v as u8, &m);
            g.write(0x3001 + 2 * k, (v >> 8) as u8, &m);
        }
        assert!(g.runs() && g.has_rom());
        g.run(100_000, &mut m);
        assert!(!g.runs() && g.irq());
        (g, ram)
    }

    #[test]
    fn jumps_after_the_next_instruction() {
        // IBT R1,#3; BRA +2; INC R1 (done all the same); INC R1; INC R1; STOP
        let (g, _) = run(&[0xA1, 3, 0x05, 2, 0xD1, 0xD1, 0xD1, 0x00], &[]);
        assert_eq!(g.r[1], 5);
    }

    #[test]
    fn loops_and_multiplies() {
        // IWT R12,#4; MOVE R13,R15 (WITH R15, TO R13); WITH R1, ADD #5; LOOP; NOP;
        // FROM R1, TO R2, MULT #7; STOP
        let program = [
            0xFC, 4, 0, 0x2F, 0x1D, 0x21, 0x3E, 0x55, 0x3C, 0x01, 0xB1, 0x12, 0x3E, 0x87, 0x00,
        ];
        let (g, _) = run(&program, &[]);
        assert_eq!((g.r[1], g.r[2], g.r[12]), (20, 140, 0));
    }

    #[test]
    fn draws() {
        // IBT R0,#6; COLOR; PLOT ×3; RPIX into R3; STOP. In 16 colours.
        let program = [0xA0, 6, 0x4E, 0x4C, 0x4C, 0x4C, 0xE1, 0x3D, 0x13, 0x4C, 0x00];
        let (g, ram) = run(&program, &[(1, 8), (2, 1)]);
        assert_eq!(g.r[3], 6);
        // 192 lines: the second column's tiles are after 24 others.
        let at = 24 * 32 + 2;
        assert_eq!([ram[at], ram[at + 1], ram[at + 16], ram[at + 17]], [0, 0xE0, 0xE0, 0]);
    }

    #[test]
    fn reads_the_rom_ahead() {
        // IWT R14,#8000; NOP; GETB into R4; GETBS into R5; STOP
        let (g, _) = run(&[0xFE, 0, 0x80, 0x01, 0x14, 0xEF, 0x3F, 0x15, 0xEF, 0x00], &[]);
        assert_eq!((g.r[4], g.r[5]), (0x5A, 0x5A));
    }
}
