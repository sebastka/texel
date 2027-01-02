//! Everything the processor is connected to: the memory map and its speeds,
//! the console's own registers, DMA, and the time.

use serde::{Deserialize, Serialize};

use crate::Region;
use crate::apu::Apu;
use crate::bytes::Bytes;
use crate::cart::{Cart, Page, Pages, kind};
use crate::cpu::{self, IRQ, NMI};
use crate::pads::Pads;
use crate::ppu::Ppu;

/// Clocks of a line.
const LINE: u32 = 1364;
/// When the memory is refreshed (the processor waits), and for how long.
const REFRESH: u32 = 538;
const REFRESHING: u32 = 40;
/// When the picture's line is over, and when HDMA writes.
const BLANK: u32 = 1096;
const HDMA: u32 = 1106;
/// Clocks the console takes to read the controllers.
const READING: u64 = 4224;

/// What happens next in a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    #[default]
    Refresh,
    Hdma,
    End,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Channel {
    /// DMAPx and the register it writes to.
    how: u8,
    to: u8,
    from: u16,
    bank: u8,
    /// The size, or HDMA's indirect address.
    size: u16,
    size_bank: u8,
    table: u16,
    lines: u8,
    unused: u8,
    /// HDMA: writes on this line; has come to its end.
    writes: bool,
    over: bool,
}

/// By the way of a transfer: the registers its bytes go to, after the first.
const PATTERNS: [&[u8]; 8] = [
    &[0],
    &[0, 1],
    &[0, 0],
    &[0, 0, 1, 1],
    &[0, 1, 2, 3],
    &[0, 1, 0, 1],
    &[0, 0],
    &[0, 0, 1, 1],
];

/// The multiplier and divider: a bit at a time.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Maths {
    a: u8,
    dividend: u16,
    /// RDDIV and RDMPY.
    quotient: u16,
    rest: u16,
    shift: u32,
    multiplies: u8,
    divides: u8,
    since: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Bus {
    region: Region,
    pub ram: Bytes<0x2_0000>,
    pub ppu: Ppu,
    pub apu: Apu,
    pub cart: Cart,
    pub pads: Pads,
    /// Clocks since the start, and since the line's.
    pub clock: u64,
    at: u32,
    next: u32,
    stage: Stage,
    /// Until when the sound ran.
    heard: u64,
    /// A frame ended.
    pub done: bool,

    open: u8,
    /// NMITIMEN.
    enabled: u8,
    /// RDNMI's and TIMEUP's.
    nmi: bool,
    irq: bool,
    /// What the processor sees of them.
    nmi_asked: bool,
    /// When NMITIMEN was last written: the processor sees no interrupt for
    /// it at once.
    switched: u64,
    h: u16,
    v: u16,
    /// When in this line the timer's interrupt comes.
    irq_at: u32,
    /// Clocks an access to the upper half's ROM takes: MEMSEL.
    fast: u8,
    /// WRIO.
    pins: u8,
    work_at: u32,
    maths: Maths,
    joypads: [u16; 4],
    read_until: u64,
    hdma: u8,
    channels: [Channel; 8],
    /// The channels a DMA has still to do.
    dma: u8,

    #[serde(skip, default = "pages")]
    pages: Pages,
}

pub fn pages() -> Pages {
    vec![Page::default(); 0x800]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

const NEVER: u32 = u32::MAX;

impl Bus {
    pub fn new(region: Region, cart: Cart) -> Self {
        let mut bus = Self {
            region,
            ram: Bytes::default(),
            ppu: Ppu::new(region),
            apu: Apu::default(),
            cart,
            pads: Pads::default(),
            // (The sound processor's own clock has it start by chance before
            // or after: so much before is one of the times with which Battle
            // Commander, which does not wait for it enough, starts.)
            clock: 30,
            at: 0,
            next: REFRESH,
            stage: Stage::Refresh,
            heard: 0,
            done: false,
            open: 0,
            enabled: 0,
            nmi: false,
            irq: false,
            nmi_asked: false,
            switched: 0,
            h: 0x1FF,
            v: 0x1FF,
            irq_at: NEVER,
            fast: 8,
            pins: 0xFF,
            work_at: 0,
            maths: Maths::default(),
            joypads: [0; 4],
            read_until: 0,
            hdma: 0,
            channels: std::array::from_fn(|_| Channel {
                how: 0xFF,
                to: 0xFF,
                from: 0xFFFF,
                bank: 0xFF,
                size: 0xFFFF,
                size_bank: 0xFF,
                table: 0xFFFF,
                lines: 0xFF,
                unused: 0xFF,
                ..Channel::default()
            }),
            dma: 0,
            pages: pages(),
        };
        bus.ram.fill(0x55);
        bus.map();
        bus
    }

    /// After a state was loaded into it.
    pub fn settle(&mut self) {
        self.map();
    }

    pub fn is_whole(&self, region: Region) -> bool {
        self.region == region
            && self.ppu.is_whole(region)
            && self.work_at < 0x2_0000
            && self.at < 2 * LINE
            && matches!(self.fast, 6 | 8)
    }

    /// Fills the table of what is where.
    fn map(&mut self) {
        for (n, page) in self.pages.iter_mut().enumerate() {
            let (bank, part) = (n >> 3, n & 7);
            *page = match (bank, part) {
                (0x7E | 0x7F, _) => Page {
                    base: ((bank & 1) << 16 | part << 13) as u32,
                    kind: kind::WORK,
                    speed: 8,
                },
                (_, 0) if bank & 0x40 == 0 => Page {
                    base: 0,
                    kind: kind::WORK,
                    speed: 8,
                },
                (_, 1 | 2) if bank & 0x40 == 0 => Page {
                    base: 0,
                    kind: kind::REGISTERS,
                    speed: 6,
                },
                _ => Page::default(),
            };
        }
        self.cart.map(&mut self.pages);
        self.set_speed();
    }

    /// The upper half's ROM goes at the speed the game chose.
    fn set_speed(&mut self) {
        for (n, page) in self.pages.iter_mut().enumerate().skip(0x400) {
            if n & 0x200 != 0 || n & 7 >= 4 {
                page.speed = self.fast;
            }
        }
    }

    pub fn patch(&mut self, codes: impl Iterator<Item = (u32, u8)>) {
        self.cart.patch(&self.pages, codes);
    }

    fn lines(&self) -> u16 {
        match self.region {
            Region::Ntsc => 262,
            Region::Pal => 312,
        }
    }

    // The time.

    #[inline]
    fn tick(&mut self, clocks: u32) {
        self.at += clocks;
        self.clock += u64::from(clocks);
        if self.at >= self.next {
            self.events();
        }
    }

    /// While something else has the bus: no events are looked for.
    fn hold(&mut self, clocks: u32) {
        self.at += clocks;
        self.clock += u64::from(clocks);
    }

    #[cold]
    fn events(&mut self) {
        while self.at >= self.next {
            if self.at >= self.irq_at {
                self.irq_at = NEVER;
                self.irq = true;
            }
            match self.stage {
                Stage::Refresh if self.at >= REFRESH => {
                    self.hold(REFRESHING);
                    self.stage = Stage::Hdma;
                }
                Stage::Hdma if self.at >= HDMA => {
                    self.stage = Stage::End;
                    self.ppu.end_line();
                    if self.ppu.line <= self.ppu.lines {
                        self.run_hdma();
                    }
                }
                Stage::End if self.at >= self.line_length() => {
                    self.at -= self.line_length();
                    self.stage = Stage::Refresh;
                    self.start_line();
                }
                _ => {}
            }
            self.set_next();
        }
    }

    /// A line of every other frame is a dot shorter in America.
    fn line_length(&self) -> u32 {
        let short = self.region == Region::Ntsc && !self.ppu.is_interlaced() && self.ppu.field && self.ppu.line == 240;
        if short { LINE - 4 } else { LINE }
    }

    fn set_next(&mut self) {
        let stage = match self.stage {
            Stage::Refresh => REFRESH,
            Stage::Hdma => HDMA,
            Stage::End => self.line_length(),
        };
        self.next = stage.min(self.irq_at);
    }

    fn start_line(&mut self) {
        let mut line = self.ppu.line + 1;
        // (Interlaced, one of the two fields has a line more.)
        let lines = self.lines() + u16::from(self.ppu.is_interlaced() && !self.ppu.field);
        if line >= lines {
            line = 0;
            self.ppu.field = !self.ppu.field;
        }
        self.ppu.start_line(line);
        if line == 0 {
            self.ppu.start_frame();
            self.nmi = false;
            self.pads.start_frame();
            self.start_hdma();
        } else if line == self.ppu.lines + 1 {
            self.ppu.end_picture();
            self.nmi = true;
            self.nmi_asked |= self.enabled & 0x80 != 0;
            if self.enabled & 1 != 0 {
                self.read_pads();
            }
            self.hear();
            self.done = true;
        }
        if let Some((y, x)) = self.pads.seen()
            && y == line
            && self.pins & 0x80 != 0
        {
            self.ppu.latch(4 * u32::from(x));
        }
        self.set_timer(true);
    }

    /// When the timer's interrupt comes in this line.
    fn set_timer(&mut self, start: bool) {
        let (by_dot, by_line) = (self.enabled & 0x10 != 0, self.enabled & 0x20 != 0);
        self.irq_at = NEVER;
        if (by_dot || by_line) && (!by_line || self.v == self.ppu.line) {
            let at = if by_dot && self.h > 0 {
                4 * u32::from(self.h) + 14
            } else {
                10
            };
            if (start || at > self.at) && (!by_dot || self.h < 340) {
                self.irq_at = at;
            }
        }
        self.set_next();
    }

    /// The sound catches up.
    fn hear(&mut self) {
        let clocks = self.clock - std::mem::replace(&mut self.heard, self.clock);
        self.apu.run(clocks as u32, self.region.clock());
    }

    fn read_pads(&mut self) {
        self.read_until = self.clock + READING;
        self.pads.strobe(true);
        self.pads.strobe(false);
        self.joypads = [0; 4];
        let select = self.pins & 0x80 != 0;
        for _ in 0..16 {
            for port in 0..2 {
                let v = u16::from(self.pads.read(port, select));
                for k in 0..2 {
                    let to = &mut self.joypads[port + 2 * k];
                    *to = *to << 1 | v >> k & 1;
                }
            }
        }
    }

    // DMA.

    fn dma_read(&mut self, at: u32) -> u8 {
        // (Not from the registers, nor from its own.)
        let low = at & 0x40_FFFF;
        if matches!(low, 0x2100..=0x21FF | 0x4000..=0x41FF | 0x420B | 0x420C | 0x4300..=0x437F) {
            return self.open;
        }
        self.get(at)
    }

    fn dma_write(&mut self, at: u32, v: u8) {
        let low = at & 0x40_FFFF;
        if !matches!(low, 0x2100..=0x21FF | 0x4000..=0x41FF | 0x420B | 0x420C | 0x4300..=0x437F) {
            self.put(at, v);
        }
    }

    /// A byte from one side to the other.
    fn transfer(&mut self, at: u32, to: u8, back: bool) {
        // (The console's memory has one way in at a time.)
        let twice = to == 0x80 && (at & 0xFE_0000 == 0x7E_0000 || at & 0x40_E000 == 0);
        if back {
            let v = if twice { self.open } else { self.read_b(to) };
            self.open = v;
            self.dma_write(at, v);
        } else {
            let v = self.dma_read(at);
            self.open = v;
            if !twice {
                self.write_b(to, v);
            }
        }
    }

    fn run_dma(&mut self, channels: u8) {
        self.dma = channels;
        self.tick(16 - (self.clock & 7) as u32);
        for k in 0..8 {
            if self.dma >> k & 1 == 0 {
                continue;
            }
            self.tick(8);
            let mut n = 0;
            let c = &self.channels[k];
            let unpacks = c.how & 0x80 == 0 && self.cart.starts_dma(k, u32::from(c.bank) << 16 | u32::from(c.from));
            // (HDMA on the same channel ends it.)
            while self.dma >> k & 1 != 0 {
                let c = &self.channels[k];
                let at = u32::from(c.bank) << 16 | u32::from(c.from);
                let pattern = PATTERNS[usize::from(c.how & 7)];
                let to = c.to.wrapping_add(pattern[n % pattern.len()]);
                let back = c.how & 0x80 != 0;
                n += 1;
                self.tick(4);
                if unpacks {
                    self.open = self.cart.next_unpacked();
                    self.write_b(to, self.open);
                } else {
                    self.transfer(at, to, back);
                }
                self.tick(4);
                let c = &mut self.channels[k];
                match c.how >> 3 & 3 {
                    0 => c.from = c.from.wrapping_add(1),
                    2 => c.from = c.from.wrapping_sub(1),
                    _ => {}
                }
                c.size = c.size.wrapping_sub(1);
                if c.size == 0 {
                    self.dma &= !(1 << k);
                }
            }
        }
    }

    fn start_hdma(&mut self) {
        if self.hdma != 0 {
            self.hold(18);
        }
        for k in 0..8 {
            let c = &mut self.channels[k];
            // One started later in the frame goes on from what its registers
            // hold (Itoi Shigesato no Bass Tsuri No. 1 writes them itself).
            c.over = false;
            c.writes = self.hdma >> k & 1 != 0;
            if !c.writes {
                continue;
            }
            self.dma &= !(1 << k);
            c.table = c.from;
            c.lines = 0;
            self.load_hdma(k);
        }
    }

    /// The next of a channel's table, when the last ran out.
    fn load_hdma(&mut self, k: usize) {
        let c = &self.channels[k];
        let bank = u32::from(c.bank) << 16;
        let (at, indirect) = (c.table, c.how & 0x40 != 0);
        let more = c.lines & 0x7F != 0;
        self.hold(8);
        if more {
            return;
        }
        let lines = self.dma_read(bank | u32::from(at));
        let mut table = at.wrapping_add(1);
        if indirect {
            let low = self.dma_read(bank | u32::from(table));
            let high = self.dma_read(bank | u32::from(table.wrapping_add(1)));
            self.hold(16);
            table = table.wrapping_add(2);
            self.channels[k].size = u16::from_le_bytes([low, high]);
        }
        let c = &mut self.channels[k];
        c.table = table;
        c.lines = lines;
        c.over = lines == 0;
        c.writes = lines != 0;
    }

    fn run_hdma(&mut self) {
        let running = |bus: &Self, k: usize| bus.hdma >> k & 1 != 0 && !bus.channels[k].over;
        if !(0..8).any(|k| running(self, k)) {
            return;
        }
        self.hold(18);
        for k in 0..8 {
            if !running(self, k) {
                continue;
            }
            self.dma &= !(1 << k);
            if !self.channels[k].writes {
                continue;
            }
            let pattern = PATTERNS[usize::from(self.channels[k].how & 7)];
            for offset in pattern {
                let c = &mut self.channels[k];
                let (at, from) = if c.how & 0x40 != 0 {
                    (&mut c.size, c.size_bank)
                } else {
                    (&mut c.table, c.bank)
                };
                let from = u32::from(from) << 16 | u32::from(*at);
                *at = at.wrapping_add(1);
                let (to, back) = (c.to.wrapping_add(*offset), c.how & 0x80 != 0);
                self.hold(8);
                self.transfer(from, to, back);
            }
        }
        for k in 0..8 {
            if running(self, k) {
                let c = &mut self.channels[k];
                c.lines = c.lines.wrapping_sub(1);
                c.writes = c.lines & 0x80 != 0;
                self.load_hdma(k);
            }
        }
    }

    // Accesses.

    /// What is at an address, without its time.
    #[inline]
    fn get(&mut self, at: u32) -> u8 {
        let page = self.pages[at as usize >> 13 & 0x7FF];
        let place = page.base as usize + (at as usize & 0x1FFF);
        match page.kind {
            kind::ROM => self.cart.rom.get(place).copied().unwrap_or(self.open),
            kind::WORK => self.ram[place & 0x1_FFFF],
            kind::RAM => {
                let mask = self.cart.ram_mask;
                self.cart.ram.get(place & mask).copied().unwrap_or(self.open)
            }
            kind::REGISTERS => self.read_register(at),
            kind::CHIP => self.read_chip(at),
            _ => self.open,
        }
    }

    #[inline]
    fn put(&mut self, at: u32, v: u8) {
        let page = self.pages[at as usize >> 13 & 0x7FF];
        let place = page.base as usize + (at as usize & 0x1FFF);
        match page.kind {
            kind::WORK => self.ram[place & 0x1_FFFF] = v,
            kind::RAM => {
                let mask = self.cart.ram_mask;
                if let Some(to) = self.cart.ram.get_mut(place & mask)
                    && *to != v
                {
                    *to = v;
                    self.cart.written = true;
                }
            }
            kind::REGISTERS => self.write_register(at, v),
            kind::CHIP => self.write_chip(at, v),
            _ => {}
        }
    }

    fn read_chip(&mut self, at: u32) -> u8 {
        self.run_chip();
        // (It may have given the ROM back.)
        if self.pages[at as usize >> 13 & 0x7FF].kind < kind::REGISTERS {
            return self.get(at);
        }
        self.cart.read(at, self.open)
    }

    fn write_chip(&mut self, at: u32, v: u8) {
        self.run_chip();
        if self.pages[at as usize >> 13 & 0x7FF].kind < kind::REGISTERS {
            return self.put(at, v);
        }
        self.cart.write(at, v);
        self.remap();
    }

    /// Runs the cartridge's chip until now.
    pub fn run_chip(&mut self) {
        self.cart.run(self.clock);
        self.remap();
    }

    /// The cartridge's pages, where its chip moved them.
    #[inline]
    fn remap(&mut self) {
        if self.cart.take_remap() {
            self.cart.map(&mut self.pages);
            self.set_speed();
        }
    }

    fn read_register(&mut self, at: u32) -> u8 {
        let low = at as u16;
        match low {
            0x2100..=0x21FF => self.read_b(low as u8),
            0x4016 => self.open & 0xFC | self.pads.read(0, true),
            0x4017 => {
                let select = self.pins & 0x80 != 0;
                self.open & 0xE0 | 0x1C | self.pads.read(1, select)
            }
            0x4210 => {
                let v = self.open & 0x70 | u8::from(std::mem::take(&mut self.nmi)) << 7 | 2;
                self.nmi_asked = false;
                v
            }
            0x4211 => self.open & 0x7F | u8::from(std::mem::take(&mut self.irq)) << 7,
            0x4212 => {
                let blank = self.at < 4 || self.at >= BLANK;
                let below = self.ppu.line > self.ppu.lines;
                let reading = self.clock < self.read_until;
                self.open & 0x3E | u8::from(below) << 7 | u8::from(blank) << 6 | u8::from(reading)
            }
            0x4213 => self.pins,
            0x4214..=0x4217 => {
                self.calculate();
                let m = &self.maths;
                let v = if low < 0x4216 { m.quotient } else { m.rest };
                v.to_le_bytes()[usize::from(low & 1)]
            }
            0x4218..=0x421F => {
                let k = usize::from(low - 0x4218);
                self.joypads[k / 2].to_le_bytes()[k & 1]
            }
            0x4300..=0x437F => {
                let c = &self.channels[usize::from(low >> 4 & 7)];
                match low & 0xF {
                    0x0 => c.how,
                    0x1 => c.to,
                    0x2 => c.from as u8,
                    0x3 => (c.from >> 8) as u8,
                    0x4 => c.bank,
                    0x5 => c.size as u8,
                    0x6 => (c.size >> 8) as u8,
                    0x7 => c.size_bank,
                    0x8 => c.table as u8,
                    0x9 => (c.table >> 8) as u8,
                    0xA => c.lines,
                    0xB | 0xF => c.unused,
                    _ => self.open,
                }
            }
            _ => self.read_chip(at),
        }
    }

    fn write_register(&mut self, at: u32, v: u8) {
        let low = at as u16;
        match low {
            0x2100..=0x21FF => self.write_b(low as u8, v),
            0x4016 => self.pads.strobe(v & 1 != 0),
            0x4200 => {
                let was = std::mem::replace(&mut self.enabled, v);
                self.switched = self.clock;
                if was & 0x80 == 0 && v & 0x80 != 0 && self.nmi {
                    self.nmi_asked = true;
                }
                if v & 0x30 == 0 {
                    self.irq = false;
                }
                if (was ^ v) & 0x30 != 0 {
                    self.set_timer(false);
                }
            }
            0x4201 => {
                if self.pins & 0x80 != 0 && v & 0x80 == 0 {
                    self.ppu.latch(self.at);
                }
                self.pins = v;
            }
            0x4202 => self.maths.a = v,
            0x4203 => {
                self.calculate();
                let m = &mut self.maths;
                m.rest = 0;
                m.quotient = u16::from(v) << 8 | u16::from(m.a);
                m.shift = u32::from(v);
                (m.multiplies, m.divides, m.since) = (8, 0, self.clock);
            }
            0x4204 => self.maths.dividend = self.maths.dividend & 0xFF00 | u16::from(v),
            0x4205 => self.maths.dividend = self.maths.dividend & 0x00FF | u16::from(v) << 8,
            0x4206 => {
                self.calculate();
                let m = &mut self.maths;
                m.rest = m.dividend;
                m.shift = u32::from(v) << 16;
                (m.multiplies, m.divides, m.since) = (0, 16, self.clock);
            }
            0x4207..=0x420A => {
                let to = if low < 0x4209 { &mut self.h } else { &mut self.v };
                let was = *to;
                *to = if low & 1 != 0 {
                    was & 0x100 | u16::from(v)
                } else {
                    was & 0xFF | u16::from(v & 1) << 8
                };
                if *to != was {
                    self.set_timer(false);
                }
            }
            0x420B => {
                if v != 0 {
                    self.run_dma(v);
                }
            }
            0x420C => self.hdma = v,
            0x420D => {
                let fast = if v & 1 != 0 { 6 } else { 8 };
                if fast != self.fast {
                    self.fast = fast;
                    self.set_speed();
                }
            }
            0x4300..=0x437F => {
                let c = &mut self.channels[usize::from(low >> 4 & 7)];
                let word = u16::from(v);
                match low & 0xF {
                    0x0 => c.how = v,
                    0x1 => c.to = v,
                    0x2 => c.from = c.from & 0xFF00 | word,
                    0x3 => c.from = c.from & 0xFF | word << 8,
                    0x4 => c.bank = v,
                    0x5 => c.size = c.size & 0xFF00 | word,
                    0x6 => c.size = c.size & 0xFF | word << 8,
                    0x7 => c.size_bank = v,
                    0x8 => c.table = c.table & 0xFF00 | word,
                    0x9 => c.table = c.table & 0xFF | word << 8,
                    0xA => c.lines = v,
                    0xB | 0xF => c.unused = v,
                    _ => {}
                }
            }
            _ => {
                self.write_chip(at, v);
            }
        }
    }

    /// The steps of a multiplication or division since it began: one for
    /// each of the processor's cycles.
    fn calculate(&mut self) {
        let m = &mut self.maths;
        if m.multiplies == 0 && m.divides == 0 {
            return;
        }
        let steps = (self.clock - m.since) / 6;
        m.since += 6 * steps;
        for _ in 0..steps.min(16) {
            if m.multiplies > 0 {
                m.multiplies -= 1;
                if m.quotient & 1 != 0 {
                    m.rest = m.rest.wrapping_add(m.shift as u16);
                }
                m.quotient >>= 1;
                m.shift <<= 1;
            } else if m.divides > 0 {
                m.divides -= 1;
                m.shift >>= 1;
                m.quotient <<= 1;
                if u32::from(m.rest) >= m.shift {
                    m.rest -= m.shift as u16;
                    m.quotient |= 1;
                }
            }
        }
    }

    // The registers on the second bus: 21xx.

    fn read_b(&mut self, at: u8) -> u8 {
        match at {
            0x37 => {
                if self.pins & 0x80 != 0 {
                    self.ppu.latch(self.at);
                }
                self.open
            }
            0x00..=0x3F => self.ppu.read(at, self.open),
            0x40..=0x7F => {
                self.hear();
                self.apu.tell(at & 3)
            }
            0x80 => {
                let v = self.ram[self.work_at as usize];
                self.work_at = (self.work_at + 1) & 0x1_FFFF;
                v
            }
            _ => self.open,
        }
    }

    fn write_b(&mut self, at: u8, v: u8) {
        let word = u32::from(v);
        match at {
            0x00..=0x3F => {
                if Ppu::is_seen(at) {
                    self.ppu.catch_up(self.at);
                }
                self.ppu.write(at, v);
            }
            0x40..=0x7F => {
                self.hear();
                self.apu.hear(at & 3, v);
            }
            0x80 => {
                self.ram[self.work_at as usize] = v;
                self.work_at = (self.work_at + 1) & 0x1_FFFF;
            }
            0x81 => self.work_at = self.work_at & 0x1_FF00 | word,
            0x82 => self.work_at = self.work_at & 0x1_00FF | word << 8,
            0x83 => self.work_at = self.work_at & 0xFFFF | (word & 1) << 16,
            _ => {}
        }
    }

    /// For tools.
    pub fn debug_line(&self) -> String {
        format!(
            "line {} at {} 4200 {:02X} h {} v {} hdma {:02X}",
            self.ppu.line, self.at, self.enabled, self.h, self.v, self.hdma
        )
    }

    /// For tests and tools: memory, without touching anything.
    pub fn peek(&self, at: u32) -> u8 {
        let page = self.pages[at as usize >> 13 & 0x7FF];
        let place = page.base as usize + (at as usize & 0x1FFF);
        match page.kind {
            kind::ROM => self.cart.rom[place],
            kind::WORK => self.ram[place & 0x1_FFFF],
            kind::RAM => self.cart.ram[place & self.cart.ram_mask],
            _ => 0,
        }
    }

    /// Writes a cheat code's byte, where there is memory.
    pub fn poke(&mut self, at: u32, v: u8) {
        let page = self.pages[at as usize >> 13 & 0x7FF];
        let place = page.base as usize + (at as usize & 0x1FFF);
        match page.kind {
            kind::WORK => self.ram[place & 0x1_FFFF] = v,
            kind::RAM => self.cart.ram[place & self.cart.ram_mask] = v,
            _ => {}
        }
    }
}

impl cpu::Bus for Bus {
    #[inline]
    fn read(&mut self, at: u32) -> u8 {
        let page = self.pages[at as usize >> 13 & 0x7FF];
        let speed = u32::from(page.speed);
        if page.kind < kind::REGISTERS {
            self.tick(speed);
            self.open = self.get(at);
            return self.open;
        }
        // (The controllers' are slower.)
        let speed = if at & 0x40_FE00 == 0x4000 { 12 } else { speed };
        self.tick(speed - 4);
        let v = self.get(at);
        // (A transfer may have the bus meanwhile.)
        self.tick(4);
        self.open = v;
        v
    }

    #[inline]
    fn write(&mut self, at: u32, v: u8) {
        let speed = u32::from(self.pages[at as usize >> 13 & 0x7FF].speed);
        let speed = if at & 0x40_FE00 == 0x4000 { 12 } else { speed };
        self.tick(speed);
        self.open = v;
        self.put(at, v);
    }

    #[inline]
    fn idle(&mut self) {
        self.tick(6);
    }

    #[inline]
    fn asked(&self) -> u8 {
        if self.switched == self.clock {
            return 0;
        }
        let irq = self.irq || self.cart.irq();
        (u8::from(self.nmi_asked) * NMI) | (u8::from(irq) * IRQ)
    }

    fn take_nmi(&mut self) {
        self.nmi_asked = false;
    }
}
