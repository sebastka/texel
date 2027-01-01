//! The chips of Irem, Jaleco and Taito.

use serde::{Deserialize, Serialize};

use super::lines::Lines;
use super::{Board, Header, Maps, Screens, Watch};

/// Irem's G-101 (mapper 32) and H3001 (65), and Jaleco's SS 88006 (18):
/// three program banks, eight of patterns, a counter of cycles.
#[derive(Clone, Serialize, Deserialize)]
pub struct Counter {
    mapper: u16,
    /// Major League's: one screen, no modes.
    fixed: bool,
    prg: [u8; 3],
    chr: [u8; 8],
    mode: u8,
    screens: u8,
    ram: u8,
    latch: u16,
    count: u16,
    control: u8,
    irq: bool,
    time: u64,
}

impl Counter {
    pub fn new(header: &Header) -> Self {
        Self {
            mapper: header.mapper,
            fixed: header.mapper == 32 && header.submapper == 1,
            prg: [0, 1, 0xFE],
            chr: [0; 8],
            mode: 0,
            screens: 0,
            ram: if header.mapper == 18 { 0 } else { 3 },
            latch: 0,
            count: 0,
            control: 0,
            irq: false,
            time: 0,
        }
    }

    /// The bits of the counter that count.
    fn mask(&self) -> u16 {
        match (self.mapper, self.control & 0xE) {
            (18, 8..) => 0xF,
            (18, 4..) => 0xFF,
            (18, 2..) => 0xFFF,
            _ => 0xFFFF,
        }
    }

    fn write_jaleco(&mut self, at: u16, v: u8) {
        let nibble = |to: &mut u8, high: bool| {
            *to = if high { *to & 15 | v << 4 } else { *to & 0xF0 | v & 15 };
        };
        let n = (at >> 12 & 7) * 2 + (at >> 1 & 1);
        let high = at & 1 != 0;
        match n {
            0..3 => nibble(&mut self.prg[usize::from(n)], high),
            3 if !high => self.ram = v,
            4..12 => nibble(&mut self.chr[usize::from(n - 4)], high),
            12 | 13 => {
                let by = 4 * (at & 3);
                self.latch = self.latch & !(15 << by) | u16::from(v & 15) << by;
            }
            14 if !high => {
                self.irq = false;
                self.count = self.latch;
            }
            14 => {
                self.irq = false;
                self.control = v;
            }
            15 if !high => self.screens = v & 3,
            _ => {}
        }
    }

    fn write_irem(&mut self, at: u16, v: u8) {
        let low = usize::from(at & 7);
        match (at >> 12, low) {
            (8, _) => self.prg[0] = v,
            (0xA, _) => self.prg[1] = v,
            (0xB, _) => self.chr[low] = v,
            (9, _) if self.mapper == 32 => self.mode = v,
            (9, 0) => self.mode = v,
            (9, 1) => self.screens = v,
            (9, 3) => {
                self.control = v >> 7;
                self.irq = false;
            }
            (9, 4) => {
                self.count = self.latch;
                self.irq = false;
            }
            (9, 5) => self.latch = self.latch & 0xFF | u16::from(v) << 8,
            (9, 6) => self.latch = self.latch & 0xFF00 | u16::from(v),
            _ => {}
        }
    }
}

impl Board for Counter {
    fn sync(&self, maps: &mut Maps) {
        let [a, b, c] = self.prg.map(i32::from);
        let (first, third) = match self.mapper {
            18 => (a, c),
            32 if self.mode & 2 != 0 && !self.fixed => (-2, a),
            65 if self.mode & 0x80 != 0 => (-2, a),
            _ => (a, -2),
        };
        for (i, bank) in [first, b, third, -1].into_iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, bank);
        }
        for (i, bank) in self.chr.into_iter().enumerate() {
            maps.chr1(i, i32::from(bank));
        }
        maps.screens(match self.mapper {
            18 => {
                [Screens::Horizontal, Screens::Vertical, Screens::First, Screens::Second][usize::from(self.screens & 3)]
            }
            32 if self.fixed => Screens::Second,
            32 => Screens::usual(self.mode & 1),
            _ => match self.screens >> 6 {
                0 => Screens::Vertical,
                2 => Screens::Horizontal,
                _ => Screens::First,
            },
        });
        if self.ram & 1 != 0 {
            maps.ram8(0x6000, 0, self.ram & 2 != 0);
        } else {
            maps.none(0x6000, 2);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at < 0x8000 {
            return;
        }
        if self.mapper == 18 {
            self.write_jaleco(at, v);
        } else {
            self.write_irem(at, v);
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.control & 1 == 0 || went == 0 {
            return;
        }
        if self.mapper == 65 {
            // (Stops at 0.)
            if self.count > 0 {
                self.irq |= went >= u64::from(self.count);
                self.count -= went.min(u64::from(self.count)) as u16;
            }
            return;
        }
        let mask = self.mask();
        let count = self.count & mask;
        self.irq |= went > u64::from(count);
        self.count = self.count & !mask | count.wrapping_sub(went as u16) & mask;
    }

    fn next(&self) -> u64 {
        if self.control & 1 == 0 || self.irq {
            return u64::MAX;
        }
        if self.mapper == 65 {
            return if self.count > 0 {
                self.time + u64::from(self.count)
            } else {
                u64::MAX
            };
        }
        self.time + u64::from(self.count & self.mask()) + 1
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn is_whole(&self) -> bool {
        self.time < 1 << 60
    }
}

/// Taito's boards without a memory of their own: TC0190 (mapper 33), and
/// TC0690 (48) which counts lines.
#[derive(Clone, Serialize, Deserialize)]
pub struct Taito {
    counts: bool,
    regs: [u8; 8],
    horizontal: bool,
    lines: Lines,
    /// Its interrupt comes a little late.
    due: Option<u64>,
    time: u64,
}

impl Taito {
    pub fn new(header: &Header) -> Self {
        Self {
            counts: header.mapper == 48,
            regs: [0; 8],
            horizontal: false,
            lines: Lines::new(false),
            due: None,
            time: 0,
        }
    }
}

impl Board for Taito {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        for (i, bank) in [r[0] & 0x3F, r[1] & 0x3F, -2, -1].into_iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, bank);
        }
        maps.chr2(0, r[2]);
        maps.chr2(1, r[3]);
        (0..4).for_each(|i| maps.chr1(4 + i, r[4 + i]));
        maps.screens(if self.horizontal {
            Screens::Horizontal
        } else {
            Screens::Vertical
        });
        maps.ram8(0x6000, 0, true);
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        let n = usize::from(at & 3);
        match at >> 13 {
            4 => {
                self.regs[n] = v;
                if n == 0 && !self.counts {
                    self.horizontal = v & 0x40 != 0;
                }
            }
            5 => self.regs[4 + n] = v,
            6 if self.counts => {
                match n {
                    0 => self.lines.write(0, !v),
                    1 => self.lines.write(1, v),
                    2 => self.lines.write(3, v),
                    _ => {
                        self.lines.write(2, v);
                        self.due = None;
                    }
                }
                return;
            }
            7 if self.counts && n == 0 => self.horizontal = v & 0x40 != 0,
            _ => return,
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        self.time = now;
        if self.lines.irq && self.due.is_none() {
            self.due = Some(now + 4);
        }
    }

    fn next(&self) -> u64 {
        self.due.filter(|d| *d > self.time).unwrap_or(u64::MAX)
    }

    fn irq(&self) -> bool {
        self.due.is_some_and(|d| d <= self.time)
    }

    fn watch(&self) -> Option<Watch> {
        self.counts.then_some(Watch::Halves)
    }

    fn see(&mut self, _maps: &mut Maps, at: u16, time: u64) {
        self.lines.see(at, time);
    }

    fn is_whole(&self) -> bool {
        self.time < 1 << 60
    }
}

/// Taito's X1-005 (mappers 80 and 207) and X1-017 (82 and 552), with memory
/// inside, which answers once it is told a password.
#[derive(Clone, Serialize, Deserialize)]
pub struct X1 {
    mapper: u16,
    chr: [u8; 6],
    mode: u8,
    prg: [u8; 3],
    passwords: [u8; 3],
}

impl X1 {
    pub fn new(header: &Header) -> Self {
        Self {
            mapper: header.mapper,
            chr: [0; 6],
            mode: 0,
            prg: [0; 3],
            passwords: [0; 3],
        }
    }

    fn is_large(&self) -> bool {
        matches!(self.mapper, 82 | 552)
    }

    /// Where in its memory an address is, when it may be reached.
    fn cell(&self, at: u16) -> Option<usize> {
        if self.is_large() {
            let part = usize::from(at >> 11 & 3);
            let open = (0x6000..0x7400).contains(&at) && self.passwords[part] == [0xCA, 0x69, 0x84][part];
            return open.then(|| usize::from(at - 0x6000));
        }
        (at & 0xFF00 == 0x7F00 && self.passwords[0] == 0xA3).then_some(usize::from(at & 0x7F))
    }
}

impl Board for X1 {
    fn sync(&self, maps: &mut Maps) {
        maps.none(0x6000, 2);
        let r = self.chr.map(i32::from);
        let swap = if self.is_large() && self.mode & 2 != 0 { 4 } else { 0 };
        let mask = if self.mapper == 207 { 0x7F } else { 0xFF };
        for (i, bank) in [r[0] & !1, r[0] | 1, r[1] & !1, r[1] | 1, r[2], r[3], r[4], r[5]]
            .into_iter()
            .enumerate()
        {
            maps.chr1(i ^ swap, if i < 4 { bank & mask } else { bank });
        }
        for (i, bank) in self.prg.into_iter().enumerate() {
            let bank = match self.mapper {
                82 => bank >> 2 & 15,
                552 => (bank & 0x3F).reverse_bits() >> 2,
                _ => bank,
            };
            maps.rom8(0x8000 + 0x2000 * i as u16, i32::from(bank));
        }
        maps.rom8(0xE000, -1);
        if self.mapper == 207 {
            (0..4).for_each(|i| maps.screen(i, usize::from(self.chr[i / 2] >> 7)));
        } else {
            maps.screens(if self.mode & 1 != 0 {
                Screens::Vertical
            } else {
                Screens::Horizontal
            });
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if let Some(i) = self.cell(at) {
            if let Some(to) = maps.prg.ram_mut().get_mut(i) {
                *to = v;
            }
            return;
        }
        let register = if self.is_large() {
            at & 0xFFF0 == 0x7EF0
        } else {
            at & 0xFF70 == 0x7E70
        };
        if !register {
            return;
        }
        let n = usize::from(at & 15);
        match (self.is_large(), n) {
            (_, 0..6) => self.chr[n] = v,
            (_, 6) => self.mode = v,
            (true, 7..10) => self.passwords[n - 7] = v,
            (true, 10..13) => self.prg[n - 10] = v,
            (false, 8 | 9) => self.passwords[0] = v,
            (false, 10..) => self.prg[(n - 10) / 2] = v,
            _ => return,
        }
        self.sync(maps);
    }

    fn read(&mut self, maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        match self.cell(at) {
            Some(i) => maps.prg.ram().get(i).copied().unwrap_or(0),
            None if self.is_large() => 0,
            None => open,
        }
    }
}
