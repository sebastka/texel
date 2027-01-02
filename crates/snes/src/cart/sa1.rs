//! The SA-1: a second processor as the console's, three times as fast, with
//! 2 KB of its own, a unit for its maths, another for reading bits, and one
//! that turns pictures of pixels into the console's tiles.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;
use crate::cpu::{self, Cpu};

/// Flags for the chip, and with the same bits those it lets in.
mod flag {
    pub const NMI: u8 = 0x10;
    pub const DMA: u8 = 0x20;
    pub const TIMER: u8 = 0x40;
    pub const IRQ: u8 = 0x80;
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Sa1 {
    cpu: Cpu,
    pub io: Io,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Io {
    ram: Bytes<0x800>,
    /// As last written, those of 2200–225F.
    regs: Bytes<0x60>,
    /// What is asked of the chip, and the NMI until it is taken.
    asked: u8,
    nmi: bool,
    /// What is asked of the console: 80 by the chip, 20 by its tiles.
    asks: u8,

    /// The timer: where its counts start, and when it next asks.
    timer_from: u64,
    timer_at: u64,
    /// The counters, as they were when read.
    h: u16,
    v: u16,
    /// Lines in the console's frame.
    lines: u16,

    result: i64,
    over: bool,
    /// The place in the ROM of the bits to read, in bits.
    bits_at: u32,

    /// Tiles are made as the console reads the pictures' RAM.
    pub converts: bool,
    /// The line of a tile the chip is writing, of two tiles.
    line: u8,

    /// The chip's time, in the console's clocks.
    time: u64,
    #[serde(skip)]
    pub remap: bool,
    written: bool,
}

const NEVER: u64 = u64::MAX;

/// What the chip's processor sees.
struct View<'a> {
    io: &'a mut Io,
    rom: &'a [u8],
    ram: &'a mut [u8],
    open: u8,
}

impl Sa1 {
    pub fn new(lines: u16) -> Self {
        let mut io = Io {
            ram: Bytes::default(),
            regs: Bytes::default(),
            asked: 0,
            nmi: false,
            asks: 0,
            timer_from: 0,
            timer_at: NEVER,
            h: 0,
            v: 0,
            lines,
            result: 0,
            over: false,
            bits_at: 0,
            converts: false,
            line: 0,
            time: 0,
            remap: false,
            written: false,
        };
        io.regs[0x00] = 0x20;
        for (k, v) in [(0x20, 0), (0x21, 1), (0x22, 2), (0x23, 3), (0x28, 0x0F)] {
            io.regs[k] = v;
        }
        Self {
            cpu: Cpu::default(),
            io,
        }
    }

    pub fn irq(&self) -> bool {
        self.io.asks & self.io.regs[0x01] & 0xA0 != 0
    }

    /// Whether the console's vectors may be the chip's.
    pub fn has_vectors(&self) -> bool {
        self.io.regs[0x09] & 0x50 != 0
    }

    /// The chip's RAM changed since this was last asked.
    pub fn take_written(&mut self) -> bool {
        std::mem::take(&mut self.io.written)
    }

    /// Runs until the console's clock.
    pub fn run(&mut self, clock: u64, rom: &[u8], ram: &mut [u8]) {
        let io = &mut self.io;
        if io.regs[0] & 0x60 != 0 {
            io.time = clock;
            io.check_timer();
            return;
        }
        while self.io.time < clock {
            self.io.check_timer();
            let mut view = View {
                io: &mut self.io,
                rom,
                ram,
                open: 0,
            };
            if self.cpu.is_stopped() || self.cpu.is_waiting() && cpu::Bus::asked(&view) == 0 {
                self.io.time = clock.min(self.io.timer_at.max(self.io.time + 2));
                continue;
            }
            self.cpu.step(&mut view);
        }
    }

    // The console's side.

    pub fn read(&mut self, at: u32, open: u8, rom: &[u8], ram: &mut [u8]) -> u8 {
        let low = at as u16;
        if at & 0x40_0000 != 0 {
            let place = at as usize & 0xF_FFFF;
            if self.io.converts {
                return self.io.convert_bitmap(place, ram);
            }
            return ram.get(place & ram.len().wrapping_sub(1)).copied().unwrap_or(open);
        }
        match low {
            0x2300 => self.io.regs[0x09] & 0x5F | self.io.asks & 0xA0,
            0x230E => 0x23,
            0x3000..=0x37FF => self.io.ram[usize::from(low & 0x7FF)],
            0x6000..=0x7FFF => {
                let place = usize::from(self.io.regs[0x24] & 0x1F) << 13 | usize::from(low & 0x1FFF);
                ram.get(place & ram.len().wrapping_sub(1)).copied().unwrap_or(open)
            }
            // Its vectors.
            0xFFEA | 0xFFEB if self.io.regs[0x09] & 0x10 != 0 => self.io.regs[usize::from(low - 0xFFEA) + 0x0C],
            0xFFEE | 0xFFEF if self.io.regs[0x09] & 0x40 != 0 => self.io.regs[usize::from(low - 0xFFEE) + 0x0E],
            0x8000.. => rom.get(self.io.rom_place(at)).copied().unwrap_or(open),
            _ => open,
        }
    }

    pub fn write(&mut self, at: u32, v: u8, rom: &[u8], ram: &mut [u8]) {
        let low = at as u16;
        if at & 0x40_0000 != 0 || matches!(low, 0x6000..=0x7FFF) {
            let place = if at & 0x40_0000 != 0 {
                at as usize & 0xF_FFFF
            } else {
                usize::from(self.io.regs[0x24] & 0x1F) << 13 | usize::from(low & 0x1FFF)
            };
            let on = (self.io.regs[0x26] | self.io.regs[0x27]) & 0x80 != 0;
            self.io.write_bulk(ram, place, v, on);
            return;
        }
        match low {
            0x3000..=0x37FF => {
                if self.io.regs[0x29] >> (low >> 8 & 7) & 1 != 0 {
                    self.io.ram[usize::from(low & 0x7FF)] = v;
                }
            }
            0x2200 => {
                let was = std::mem::replace(&mut self.io.regs[0], v);
                if v & 0x80 != 0 {
                    self.io.asked |= flag::IRQ;
                }
                if v & 0x10 != 0 {
                    self.io.asked |= flag::NMI;
                    self.io.nmi = true;
                }
                if was & 0x20 != 0 && v & 0x20 == 0 {
                    self.cpu = Cpu::default();
                    self.cpu.start(self.io.word(0x03));
                }
            }
            0x2202 => {
                self.io.regs[2] = v;
                self.io.asks &= !v;
            }
            0x2201 | 0x2203..=0x2208 | 0x2224 | 0x2226 | 0x2228 | 0x2229 => {
                self.io.regs[usize::from(low - 0x2200)] = v;
            }
            0x2220..=0x2223 => {
                self.io.regs[usize::from(low - 0x2200)] = v;
                self.io.remap = true;
            }
            0x2231..=0x2237 => self.io.write_shared(low, v, rom, ram),
            _ => {}
        }
    }
}

impl Io {
    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.regs[at], self.regs[at + 1]])
    }

    fn long(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.regs[at], self.regs[at + 1], self.regs[at + 2], 0])
    }

    /// Where in the ROM an address falls, through its four banks.
    pub fn rom_place(&self, at: u32) -> usize {
        if at & 0xC0_0000 == 0xC0_0000 {
            let bank = self.regs[0x20 + (at as usize >> 20 & 3)] & 7;
            return usize::from(bank) << 20 | at as usize & 0xF_FFFF;
        }
        let k = at as usize >> 21 & 1 | at as usize >> 22 & 2;
        let v = self.regs[0x20 + k];
        let bank = if v & 0x80 != 0 { usize::from(v & 7) } else { k };
        bank << 20 | (at as usize >> 1 & 0xF_8000) | at as usize & 0x7FFF
    }

    /// Writes the large RAM, unless that part is protected.
    fn write_bulk(&mut self, ram: &mut [u8], place: usize, v: u8, on: bool) {
        let place = place & ram.len().wrapping_sub(1);
        if !on && place < 256 << (self.regs[0x28] & 15) {
            return;
        }
        if let Some(to) = ram.get_mut(place) {
            *to = v;
            self.written = true;
        }
    }

    // The timer.

    /// Clocks in a line, lines in a turn: the console's, or 512 of each.
    fn turn(&self) -> (u64, u64) {
        if self.regs[0x10] & 0x80 != 0 {
            (2048, 512)
        } else {
            (1364, u64::from(self.lines))
        }
    }

    fn set_timer(&mut self) {
        let (line, lines) = self.turn();
        let (h, v) = (
            u64::from(self.word(0x12) & 0x1FF) * 4,
            u64::from(self.word(0x14) & 0x1FF),
        );
        let (at, every) = match self.regs[0x10] & 3 {
            0 => {
                self.timer_at = NEVER;
                return;
            }
            1 => (h, line),
            2 => (v * line, line * lines),
            _ => (v * line + h, line * lines),
        };
        if h >= line || v >= lines {
            self.timer_at = NEVER;
            return;
        }
        let now = self.time - self.timer_from;
        self.timer_at = self.timer_from + at + (now + every - at.min(now + every)).div_euclid(every) * every;
        if self.timer_at <= self.time {
            self.timer_at += every;
        }
    }

    fn check_timer(&mut self) {
        if self.time >= self.timer_at {
            self.asked |= flag::TIMER;
            self.set_timer();
        }
    }

    // Transfers.

    fn write_shared(&mut self, low: u16, v: u8, rom: &[u8], ram: &mut [u8]) {
        self.regs[usize::from(low - 0x2200)] = v;
        let control = self.regs[0x30];
        match low {
            0x2231 if v & 0x80 != 0 => {
                self.converts = false;
            }
            0x2236 if control & 0xA4 == 0x80 => self.transfer(rom, ram),
            0x2237 if control & 0xA4 == 0x84 => self.transfer(rom, ram),
            0x2236 if control & 0xB0 == 0xB0 => {
                self.converts = true;
                self.asks |= 0x20;
            }
            _ => {}
        }
    }

    fn transfer(&mut self, rom: &[u8], ram: &mut [u8]) {
        let (from, to, size) = (self.long(0x32), self.long(0x35), u32::from(self.word(0x38)));
        let control = self.regs[0x30];
        let to_bulk = control & 4 != 0;
        for k in 0..size {
            let at = from.wrapping_add(k);
            let v = match control & 3 {
                0 => rom.get(self.rom_place(at & 0xFF_FFFF)).copied().unwrap_or(0),
                1 => ram.get(at as usize & ram.len().wrapping_sub(1)).copied().unwrap_or(0),
                _ => self.ram[at as usize & 0x7FF],
            };
            let at = to.wrapping_add(k) as usize;
            if to_bulk {
                let at = at & ram.len().wrapping_sub(1);
                if let Some(to) = ram.get_mut(at) {
                    *to = v;
                    self.written = true;
                }
            } else {
                self.ram[at & 0x7FF] = v;
            }
        }
        let each = if control & 7 == 0 { 2 } else { 4 };
        self.time += u64::from(each * size);
        self.asked |= flag::DMA;
    }

    /// Bits a pixel: 8, 4 or 2.
    fn depth(&self) -> usize {
        8 >> (self.regs[0x31] & 3).min(2)
    }

    /// A line of eight pixels as a tile's, into the chip's RAM.
    fn store_line(&mut self, pixels: [u8; 8], at: usize) {
        for plane in 0..self.depth() {
            let bits = pixels.iter().fold(0, |b, p| b << 1 | p >> plane & 1);
            self.ram[(at + (plane >> 1) * 16 + (plane & 1)) & 0x7FF] = bits;
        }
    }

    /// The console reads a picture of packed pixels as if it were tiles: a
    /// tile is made as its first byte is read.
    fn convert_bitmap(&mut self, place: usize, ram: &[u8]) -> u8 {
        let depth = self.depth();
        let size = 8 * depth;
        let mask = ram.len().wrapping_sub(1);
        let into = usize::from(self.word(0x35)) & 0x7FF & !(2 * size - 1);
        let from = self.long(0x32) as usize & mask;
        let tile = (place.wrapping_sub(from) & mask) / size;
        let into = into + (tile & 1) * size;
        if place & (size - 1) == 0 {
            let wide = usize::from(self.regs[0x31] >> 2 & 7).min(5);
            let (x, y) = (tile & ((1 << wide) - 1), tile >> wide);
            let line = depth << wide;
            for row in 0..8 {
                let at = from + (8 * y + row) * line + x * depth;
                let mut bits = 0u64;
                for k in (0..depth).rev() {
                    bits = bits << 8 | u64::from(ram.get((at + k) & mask).copied().unwrap_or(0));
                }
                let pixels = std::array::from_fn(|k| (bits >> (k * depth)) as u8 & (0xFF >> (8 - depth)));
                self.store_line(pixels, into + 2 * row);
            }
        }
        self.ram[(into + (place & (size - 1))) & 0x7FF]
    }

    /// Eight pixels the chip wrote one by one, for a tile.
    fn convert_pixels(&mut self, second: bool) {
        if self.regs[0x30] & 0xB0 != 0xA0 {
            return;
        }
        let size = 8 * self.depth();
        let into = usize::from(self.word(0x35)) & 0x7FF & !(2 * size - 1);
        let line = usize::from(self.line);
        let from = 0x40 + if second { 8 } else { 0 };
        let pixels = std::array::from_fn(|k| self.regs[from + k]);
        self.store_line(pixels, into + (line >> 3) * size + 2 * (line & 7));
        self.line = (self.line + 1) & 15;
    }

    // Maths.

    fn calculate(&mut self) {
        let (a, b) = (self.word(0x51), self.word(0x53));
        let by = i64::from(a as i16) * i64::from(b as i16);
        match self.regs[0x50] & 3 {
            0 => self.result = by & 0xFFFF_FFFF,
            1 => {
                self.result = if b == 0 {
                    0
                } else {
                    let (a, b) = (i32::from(a as i16), i32::from(b));
                    i64::from(a.div_euclid(b) as u16) | i64::from(a.rem_euclid(b) as u16) << 16
                };
                (self.regs[0x51], self.regs[0x52]) = (0, 0);
            }
            _ => {
                let sum = (self.result << 24 >> 24) + by;
                self.over = sum != sum << 24 >> 24;
                self.result = sum & 0xFF_FFFF_FFFF;
            }
        }
        (self.regs[0x53], self.regs[0x54]) = (0, 0);
    }

    /// The bits at hand, 16 of them.
    fn bits(&self, rom: &[u8]) -> u16 {
        let at = self.bits_at >> 3 & 0xFF_FFFF;
        let all = (0..3).rev().fold(0u32, |v, k| {
            v << 8 | u32::from(rom.get(self.rom_place((at + k) & 0xFF_FFFF)).copied().unwrap_or(0))
        });
        (all >> (self.bits_at & 7)) as u16
    }

    fn pass_bits(&mut self) {
        let n = u32::from(self.regs[0x58] & 15);
        self.bits_at = self.bits_at.wrapping_add(if n == 0 { 16 } else { n });
    }

    // The chip's registers, on its side.

    fn read(&mut self, low: u16, rom: &[u8], open: u8) -> u8 {
        match low {
            0x2301 => self.regs[0] & 15 | self.asked & 0xF0,
            0x2302 => {
                let (line, lines) = self.turn();
                let now = self.time - self.timer_from;
                self.h = (now % line / 4) as u16;
                self.v = (now / line % lines) as u16;
                self.h as u8
            }
            0x2303 => (self.h >> 8) as u8,
            0x2304 => self.v as u8,
            0x2305 => (self.v >> 8) as u8,
            0x2306..=0x230A => (self.result >> (8 * (low - 0x2306))) as u8,
            0x230B => u8::from(self.over) << 7,
            0x230C => self.bits(rom) as u8,
            0x230D => {
                let v = (self.bits(rom) >> 8) as u8;
                if self.regs[0x58] & 0x80 != 0 {
                    self.pass_bits();
                }
                v
            }
            _ => open,
        }
    }

    fn write(&mut self, low: u16, v: u8, rom: &[u8], ram: &mut [u8]) {
        let k = usize::from(low.wrapping_sub(0x2200));
        match low {
            0x2209 => {
                self.regs[k] = v;
                if v & 0x80 != 0 {
                    self.asks |= 0x80;
                }
                self.remap = true;
            }
            0x220A => self.regs[k] = v,
            0x220B => {
                self.regs[k] = v;
                self.asked &= !v;
                if v & flag::NMI != 0 {
                    self.nmi = false;
                }
            }
            0x2210 | 0x2212..=0x2215 => {
                self.regs[k] = v;
                self.set_timer();
            }
            0x2211 => {
                self.timer_from = self.time;
                self.set_timer();
            }
            0x220C..=0x220F | 0x2225 | 0x2227 | 0x222A | 0x2238 | 0x2239 | 0x223F | 0x2251..=0x2253 => {
                self.regs[k] = v;
            }
            0x2230 => {
                self.regs[k] = v;
                if v & 0x80 == 0 {
                    self.line = 0;
                }
            }
            0x2231..=0x2237 => self.write_shared(low, v, rom, ram),
            0x2240..=0x224F => {
                self.regs[k] = v;
                if k & 7 == 7 {
                    self.convert_pixels(k & 8 != 0);
                }
            }
            0x2250 => {
                self.regs[k] = v;
                if v & 2 != 0 {
                    self.result = 0;
                }
            }
            0x2254 => {
                self.regs[k] = v;
                self.calculate();
            }
            0x2258 => {
                self.regs[k] = v;
                if v & 0x80 == 0 {
                    self.pass_bits();
                }
            }
            0x2259 | 0x225A => self.regs[k] = v,
            0x225B => {
                self.regs[k] = v;
                self.bits_at = self.long(0x59) << 3;
            }
            _ => {}
        }
    }
}

impl View<'_> {
    /// The large RAM as one pixel a byte: where a pixel is, and its mask.
    fn pixel(&self, at: usize) -> (usize, u32, u8) {
        if self.io.regs[0x3F] & 0x80 != 0 {
            (at >> 2, 2 * (at as u32 & 3), 3)
        } else {
            (at >> 1, 4 * (at as u32 & 1), 15)
        }
    }

    fn read_pixel(&self, at: usize) -> u8 {
        let (place, shift, mask) = self.pixel(at);
        self.bulk(place) >> shift & mask
    }

    fn write_pixel(&mut self, at: usize, v: u8) {
        let (place, shift, mask) = self.pixel(at);
        let v = self.bulk(place) & !(mask << shift) | (v & mask) << shift;
        self.write_bulk(place, v);
    }

    fn bulk(&self, place: usize) -> u8 {
        let mask = self.ram.len().wrapping_sub(1);
        self.ram.get(place & mask).copied().unwrap_or(0)
    }

    fn write_bulk(&mut self, place: usize, v: u8) {
        let on = (self.io.regs[0x26] | self.io.regs[0x27]) & 0x80 != 0;
        self.io.write_bulk(self.ram, place, v, on);
    }

    /// Where 6000–7FFF is, in the large RAM or its pixels.
    fn window(&self, low: u16) -> (bool, usize) {
        let block = self.io.regs[0x25];
        let pixels = block & 0x80 != 0;
        let block = block & if pixels { 0x7F } else { 0x1F };
        (pixels, usize::from(block) << 13 | usize::from(low & 0x1FFF))
    }
}

impl cpu::Bus for View<'_> {
    #[inline]
    fn read(&mut self, at: u32) -> u8 {
        let low = at as u16;
        let bank = at >> 16 & 0xFF;
        self.io.time += 2;
        if bank & 0x40 == 0 {
            self.open = match low {
                0x8000.. => self.rom.get(self.io.rom_place(at)).copied().unwrap_or(0xFF),
                0..=0x07FF | 0x3000..=0x37FF => self.io.ram[usize::from(low & 0x7FF)],
                0x2200..=0x23FF => self.io.read(low, self.rom, self.open),
                0x6000..=0x7FFF => {
                    self.io.time += 2;
                    match self.window(low) {
                        (true, at) => self.read_pixel(at),
                        (false, at) => self.bulk(at),
                    }
                }
                _ => self.open,
            };
        } else if bank >= 0xC0 {
            self.open = self.rom.get(self.io.rom_place(at)).copied().unwrap_or(0xFF);
        } else if bank < 0x60 {
            self.io.time += 2;
            self.open = self.bulk(at as usize & 0xF_FFFF);
        } else if bank < 0x70 {
            self.io.time += 2;
            self.open = self.read_pixel(at as usize & 0xF_FFFF);
        }
        self.open
    }

    fn write(&mut self, at: u32, v: u8) {
        let low = at as u16;
        self.io.time += 2;
        self.open = v;
        match at >> 16 & 0xFF {
            bank if bank & 0x40 == 0 => match low {
                0..=0x07FF | 0x3000..=0x37FF => {
                    if self.io.regs[0x2A] >> (low >> 8 & 7) & 1 != 0 {
                        self.io.ram[usize::from(low & 0x7FF)] = v;
                    }
                }
                0x2200..=0x23FF => self.io.write(low, v, self.rom, self.ram),
                0x6000..=0x7FFF => {
                    self.io.time += 2;
                    match self.window(low) {
                        (true, at) => self.write_pixel(at, v),
                        (false, at) => self.write_bulk(at, v),
                    }
                }
                _ => {}
            },
            0x40..=0x5F => {
                self.io.time += 2;
                self.write_bulk(at as usize & 0xF_FFFF, v);
            }
            0x60..=0x6F => {
                self.io.time += 2;
                self.write_pixel(at as usize & 0xF_FFFF, v);
            }
            _ => {}
        }
    }

    #[inline]
    fn idle(&mut self) {
        self.io.time += 2;
    }

    #[inline]
    fn asked(&self) -> u8 {
        let io = &self.io;
        let on = io.asked & io.regs[0x0A];
        let nmi = io.nmi && on & flag::NMI != 0;
        let irq = on & (flag::DMA | flag::TIMER | flag::IRQ) != 0;
        (u8::from(nmi) * cpu::NMI) | (u8::from(irq) * cpu::IRQ)
    }

    fn take_nmi(&mut self) {
        self.io.nmi = false;
    }

    /// Its interrupts' are not in the ROM, but in registers.
    fn vector(&mut self, at: u16) -> u16 {
        let from = match at {
            0xFFEA | 0xFFFA => 0x05,
            0xFFEE | 0xFFFE => 0x07,
            0xFFFC => 0x03,
            _ => {
                let low = self.read(u32::from(at));
                return u16::from_le_bytes([low, self.read(u32::from(at) + 1)]);
            }
        };
        self.io.time += 4;
        self.io.word(from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console(program: &[u8]) -> (Sa1, Vec<u8>, Vec<u8>) {
        let mut rom = vec![0xEA; 0x10_0000];
        rom[..program.len()].copy_from_slice(program);
        let mut s = Sa1::new(262);
        let mut ram = vec![0; 0x8000];
        for (at, v) in [
            (0x2203, 0x00),
            (0x2204, 0x80),
            (0x2229, 0xFF),
            (0x2226, 0x80),
            (0x2200, 0),
        ] {
            s.write(at, v, &rom, &mut ram);
        }
        (s, rom, ram)
    }

    #[test]
    fn runs_beside_the_console() {
        // LDA #FF, STA 222A; LDA #42, STA 3010; LDA #85, STA 2209; STP
        let program = [
            0xA9, 0xFF, 0x8D, 0x2A, 0x22, 0xA9, 0x42, 0x8D, 0x10, 0x30, 0xA9, 0x85, 0x8D, 0x09, 0x22, 0xDB,
        ];
        let (mut s, rom, mut ram) = console(&program);
        s.write(0x2201, 0x80, &rom, &mut ram);
        s.run(1000, &rom, &mut ram);
        assert_eq!(s.read(0x3010, 0, &rom, &mut ram), 0x42);
        assert_eq!(s.read(0x2300, 0, &rom, &mut ram), 0x85);
        assert!(s.irq());
        s.write(0x2202, 0x80, &rom, &mut ram);
        assert!(!s.irq());
    }

    #[test]
    fn calculates() {
        let (mut s, rom, mut ram) = console(&[]);
        let mut with = |mode: u8, a: u16, b: u16| {
            s.io.write(0x2250, mode, &rom, &mut ram);
            for (k, v) in a.to_le_bytes().into_iter().chain(b.to_le_bytes()).enumerate() {
                s.io.write(0x2251 + k as u16, v, &rom, &mut ram);
            }
            s.io.result
        };
        assert_eq!(with(0, 0xFFFE, 3), 0xFFFF_FFFA);
        assert_eq!(with(1, 0xFFF9, 4), 0x0001_FFFE, "-7 = -2 x 4 + 1");
        assert_eq!(with(1, 5, 0), 0);
        assert_eq!(with(2, 300, 300), 90_000);
    }

    #[test]
    fn makes_tiles_of_a_picture() {
        let (mut s, rom, mut ram) = console(&[]);
        // 16 colours, 2 tiles a line; the first line of the second: 1 to 8.
        ram[4..8].copy_from_slice(&[0x21, 0x43, 0x65, 0x87]);
        s.io.regs[0x30] = 0xB0;
        for (at, v) in [(0x2231, 0x05), (0x2235, 0), (0x2236, 1)] {
            s.write(at, v, &rom, &mut ram);
        }
        assert_eq!(s.read(0x2300, 0, &rom, &mut ram) & 0x20, 0x20);
        let first: Vec<u8> = (0..2).map(|k| s.read(0x40_0020 + k, 0, &rom, &mut ram)).collect();
        assert_eq!(first, [0b1010_1010, 0b0110_0110]);
        assert_eq!(s.read(0x40_0030, 0, &rom, &mut ram), 0b0001_1110);
    }
}
