//! Mapper 176: an MMC3 with more banks and several ways around it, of many
//! Chinese games and collections.

use serde::{Deserialize, Serialize};

use super::lines::Lines;
use super::{Board, Header, Maps, Screens, Watch};

#[derive(Clone, Serialize, Deserialize)]
pub struct Fk23 {
    sub: u8,
    /// The registers around the chip, and the highest bits of some.
    outer: [u8; 8],
    /// Where the program's outer banks are for submapper 5.
    far: u8,
    select: u8,
    regs: [u8; 16],
    screens: u8,
    ram: u8,
    latch: u8,
    lines: Lines,
}

impl Fk23 {
    pub fn new(header: &Header) -> Self {
        Self {
            sub: header.submapper,
            outer: [0; 8],
            far: 0,
            select: 0,
            regs: [0, 2, 4, 5, 6, 7, 0, 1, 0xFE, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0],
            screens: 0,
            ram: 0x80,
            latch: 0,
            lines: Lines::new(false),
        }
    }

    fn is_extended(&self) -> bool {
        matches!(self.sub, 1 | 2) && self.outer[3] & 2 != 0
    }

    /// The RAM's register is in its other, larger form.
    fn is_large(&self) -> bool {
        self.sub == 2 && self.ram & 0x20 != 0
    }

    fn sync_prg(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        let o = self.outer.map(i32::from);
        // (In banks of 16 KB.)
        let (base, high) = match self.sub {
            2 => {
                let high = (o[0] & 8) << 4 | (o[0] & 0x80) << 1 | (o[2] & 0xC0) << 3 | (o[2] & 0x20) << 6;
                (o[1] & 0x7F, high)
            }
            3 => (o[1] & 0x7F, (o[5] & 15) << 7),
            4 => (o[1] & 0x7F, o[2] & 0x80),
            5 => (o[1] & 0x1F, i32::from(self.far & 0x3F) << 5),
            _ => (o[1] & 0x7F, 0),
        };
        let base = base | high;
        let mode = if self.is_extended() { 0 } else { o[0] & 7 };
        match mode {
            3 => {
                maps.rom16(0x8000, base);
                maps.rom16(0xC000, base);
            }
            4 => maps.rom32(base >> 1),
            5.. => {
                maps.rom16(0x8000, base & !7 | i32::from(self.latch & 7));
                maps.rom16(0xC000, base | 7);
            }
            _ => {
                let mask = match mode {
                    1 => 0x1F,
                    2 => 0x0F,
                    _ if matches!(self.sub, 1 | 3) => 0xFF,
                    _ => 0x3F,
                };
                let (third, last) = if self.is_extended() { (r[8], r[9]) } else { (0xFE, 0xFF) };
                let swap = self.select & 0x40 != 0;
                let (first, third) = if swap { (third, r[6]) } else { (r[6], third) };
                for (i, bank) in [first, r[7], third, last].into_iter().enumerate() {
                    maps.rom8(0x8000 + 0x2000 * i as u16, (base << 1) & !mask | bank & mask);
                }
            }
        }
        if self.is_large() {
            maps.ram8(0x6000, i32::from(self.ram & 3), true);
        } else if self.ram & 0x80 != 0 {
            maps.ram8(0x6000, 0, true);
        } else {
            maps.none(0x6000, 8);
        }
    }

    fn sync_chr(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        let o = self.outer.map(i32::from);
        let base = o[2] | (o[6] & 15) << 8;
        // (Where there is a ROM and a RAM.)
        let ram = matches!(self.sub, 0 | 1) && o[0] & 0x20 != 0;
        let one = |maps: &mut Maps, slot: usize, bank: i32| {
            if ram && maps.has_pattern_rom() || self.is_large() && self.ram & 4 != 0 && bank < 8 {
                maps.chr_ram1(slot, bank & 7);
            } else {
                maps.chr1(slot, bank);
            }
        };
        if o[0] & 0x40 != 0 {
            let mask = match (self.sub == 1 && !ram, o[0] & 0x10 != 0) {
                (false, _) => 0,
                (_, false) => 3,
                (_, true) => 1,
            };
            let bank = base & !mask | i32::from(self.latch) & mask;
            (0..8).for_each(|i| one(maps, i as usize, bank << 3 | i));
            return;
        }
        let mask = if o[0] & 0x10 != 0 { 0x7F } else { 0xFF };
        let pairs = if self.is_extended() {
            [r[0], r[10], r[1], r[11]]
        } else {
            [r[0] & !1, r[0] | 1, r[1] & !1, r[1] | 1]
        };
        let swap = if self.select & 0x80 != 0 { 4 } else { 0 };
        for (i, bank) in pairs.into_iter().chain([r[2], r[3], r[4], r[5]]).enumerate() {
            one(maps, i ^ swap, (base << 3) & !mask | bank & mask);
        }
    }
}

impl Board for Fk23 {
    fn sync(&self, maps: &mut Maps) {
        self.sync_prg(maps);
        self.sync_chr(maps);
        maps.screens(match self.screens & if self.is_large() { 3 } else { 1 } {
            0 => Screens::Vertical,
            1 => Screens::Horizontal,
            2 => Screens::First,
            _ => Screens::Second,
        });
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        match at {
            0x4800..0x5000 if self.sub == 5 => self.far = v,
            0x5000..0x6000 if self.is_large() && self.ram & 0x40 == 0 => {
                // The second half of the third bank of the RAM.
                let to = 0x5000 + usize::from(at & 0xFFF);
                if let Some(b) = maps.prg.ram_mut().get_mut(to) {
                    *b = v;
                }
                return;
            }
            0x5000..0x6000 if at & 0x10 != 0 => {
                let n = usize::from(at & if self.sub == 3 { 7 } else { 3 });
                self.outer[n] = v;
            }
            0x8000.. => {
                self.latch = v;
                let n = at & 0xE003;
                match n {
                    0x8000 => self.select = v,
                    0x8001 => {
                        let many = if self.is_extended() { 15 } else { 7 };
                        self.regs[usize::from(self.select & many)] = v;
                    }
                    0xA000 => self.screens = v,
                    0xA001 => self.ram = v,
                    0xC000 | 0xC001 | 0xE000 | 0xE001 => self.lines.write((n >> 13 & 1) << 1 | n & 1, v),
                    _ => {}
                }
            }
            _ => return,
        }
        self.sync(maps);
    }

    fn read(&mut self, maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        if (0x5000..0x6000).contains(&at) && self.is_large() && self.ram & 0x40 == 0 {
            let from = 0x5000 + usize::from(at & 0xFFF);
            return maps.prg.ram().get(from).copied().unwrap_or(open);
        }
        open
    }

    fn irq(&self) -> bool {
        self.lines.irq
    }

    fn watch(&self) -> Option<Watch> {
        Some(Watch::Halves)
    }

    fn see(&mut self, _maps: &mut Maps, at: u16, time: u64) {
        self.lines.see(at, time);
    }

    fn reset(&mut self) {
        (self.outer, self.far, self.latch) = ([0; 8], 0, 0);
    }
}
