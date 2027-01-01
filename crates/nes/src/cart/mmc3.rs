//! Nintendo's MMC3, which counts the picture's lines, its simpler
//! predecessor by Namco, and the boards built around either.

use serde::{Deserialize, Serialize};

use super::lines::Lines;
use super::{Board, Header, Maps, Screens, Watch};

#[derive(Clone, Serialize, Deserialize)]
pub struct Mmc3 {
    mapper: u16,
    sub: u8,
    select: u8,
    regs: [u8; 8],
    screens: u8,
    protect: u8,
    lines: Lines,
    /// What is around the chip: banks outside of its reach, mostly.
    outer: [u8; 8],
    /// When the contest's clock started.
    since: u64,
}

/// Some six minutes, which the contest gave.
const CONTEST: u64 = 0x2800_0000;

impl Mmc3 {
    pub fn knows(mapper: u16) -> bool {
        matches!(
            mapper,
            4 | 37 | 47 | 555 | 76 | 88 | 95 | 115 | 118 | 119 | 154 | 189 | 206 | 268
        )
    }

    pub fn new(header: &Header) -> Self {
        let (mapper, sub) = (header.mapper, header.submapper);
        Self {
            mapper,
            sub,
            select: 0,
            regs: [0, 2, 4, 5, 6, 7, 0, 1],
            screens: 0,
            protect: if mapper == 4 && sub == 1 { 0 } else { 0x80 },
            lines: Lines::new(mapper == 4 && sub == 4),
            outer: [0; 8],
            since: 0,
        }
    }

    /// The predecessor: no modes, no screens, no lines.
    fn is_simple(&self) -> bool {
        matches!(self.mapper, 76 | 88 | 95 | 154 | 206)
    }

    /// StarTropics' chip, with a little RAM of its own in two halves.
    fn is_mmc6(&self) -> bool {
        self.mapper == 4 && self.sub == 1
    }

    /// Where a program bank is, with what is around the chip.
    fn prg(&self, bank: i32) -> i32 {
        let o = self.outer.map(i32::from);
        let all = bank;
        let bank = bank & 0x3F;
        match self.mapper {
            37 => {
                let high = (o[0] & 3 == 3 || o[0] & 4 != 0 && bank & 8 != 0) as i32;
                (o[0] & 4) << 2 | high << 3 | bank & 7
            }
            47 => (o[0] & 1) << 4 | bank & 15,
            115 => (o[0] & 0x40) >> 1 | bank & 0x1F,
            555 => match o[0] & 7 {
                4.. => 0x20 | bank & 0x1F,
                2 | 3 => 0x10 | bank & 15,
                low => low << 3 | bank & 7,
            },
            268 => self.large(all),
            _ => bank,
        }
    }

    /// The program banks of the chip of large cartridges (mapper 268).
    fn large(&self, bank: i32) -> i32 {
        let o = self.outer.map(i32::from);
        let later = self.sub >> 1 == 1;
        // 16 KB and 8 KB banks' bits: those above come from the registers,
        // or the chip's banks, each by its own switch.
        let mut base = (o[0] & 7) << 4 | (o[0] & 0x30) << 6;
        base |= if later {
            (o[1] & 8) << 4 | (o[1] & 4) << 6 | (o[1] & 2) << 8
        } else {
            (o[1] & 0x10) << 3 | (o[1] & 8) << 6 | (o[1] & 4) << 6
        };
        match self.sub {
            4 | 5 => base = (o[0] & 7) << 4 | (o[0] & 0x30) << 3,
            8 | 9 => base = (o[0] & 7) << 4 | (o[1] & 0x10) << 3,
            _ => {}
        }
        let mut inner = 0x0F;
        if o[0] & 0x40 == 0 {
            inner |= 0x10;
        }
        if o[1] & 0x80 == 0 {
            inner |= 0x20;
        }
        if o[1] & 0x40 != 0 {
            inner |= 0x40;
        }
        if o[1] & 0x20 != 0 {
            inner |= 0x80;
        }
        base & !inner | bank & inner
    }

    fn chr(&self, slot: usize, bank: i32) -> i32 {
        let o = self.outer.map(i32::from);
        match self.mapper {
            37 => (o[0] & 4) << 5 | bank & 0x7F,
            47 => (o[0] & 1) << 7 | bank & 0x7F,
            115 => (o[1] & 1) << 8 | bank,
            555 => (o[0] & 4) << 5 | bank & 0x7F,
            88 | 154 => bank & 0x3F | if slot >= 4 { 0x40 } else { 0 },
            268 => {
                let mut bank = bank;
                if o[0] & 0x80 != 0 {
                    bank = bank & 0x7F | (o[0] & 8) << 4;
                }
                bank | (o[0] & 0x30) << 4
            }
            _ => bank,
        }
    }

    fn sync_prg(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        let o = self.outer.map(i32::from);
        let (first, third) = if self.select & 0x40 != 0 {
            (-2, r[6])
        } else {
            (r[6], -2)
        };
        match self.mapper {
            189 => return maps.rom32(o[0] | o[0] >> 4),
            115 if o[0] & 0x80 != 0 => {
                let bank = (o[0] & 0x40) >> 2 | o[0] & 15;
                if o[0] & 0x20 != 0 {
                    maps.rom32(bank >> 1);
                } else {
                    maps.rom16(0x8000, bank);
                    maps.rom16(0xC000, bank);
                }
                return;
            }
            268 if o[3] & 0x10 != 0 => {
                // Three bits of its own in place of the chip's.
                let wide = if self.sub >> 1 == 1 {
                    o[1] & 0x10 == 0
                } else {
                    o[1] & 2 != 0
                };
                let low = (o[3] >> 1 & 7) << 1;
                for i in 0..4 {
                    let b = if wide { low & !3 | i } else { low | i & 1 };
                    maps.rom8(0x8000 + 0x2000 * i as u16, self.large(0) & !15 | b);
                }
                return;
            }
            _ => {}
        }
        for (i, bank) in [first, r[7], third, -1].into_iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, self.prg(bank));
        }
    }

    fn sync_chr(&self, maps: &mut Maps) {
        let swap = if self.select & 0x80 != 0 { 4 } else { 0 };
        let r = self.regs.map(i32::from);
        if self.mapper == 76 {
            (0..4).for_each(|i| maps.chr2(i, r[2 + i]));
            return;
        }
        let o = self.outer.map(i32::from);
        if self.mapper == 268 && o[3] & 0x10 != 0 {
            let bank = o[2] & 15 | (o[0] & 0x38) << 1;
            return maps.chr8(bank);
        }
        for (i, bank) in [r[0] & !1, r[0] | 1, r[1] & !1, r[1] | 1, r[2], r[3], r[4], r[5]]
            .into_iter()
            .enumerate()
        {
            let slot = i ^ swap;
            let mixed = self.mapper == 119 || self.mapper == 555 && self.outer[0] & 6 == 2;
            if mixed && bank & 0x40 != 0 {
                maps.chr_ram1(slot, bank & 7);
            } else {
                maps.chr1(slot, self.chr(slot, bank));
            }
            // These use a line of the bank's number to choose the screen.
            match self.mapper {
                118 if slot < 4 => maps.screen(slot, usize::from(bank & 0x80 != 0)),
                95 if slot < 4 => maps.screen(slot, usize::from(bank & 0x20 != 0)),
                _ => {}
            }
        }
        let locked = match self.mapper {
            268 => matches!(self.sub, 8 | 9) && o[0] & 0x10 != 0,
            _ => false,
        };
        if locked {
            maps.protect_chr();
        }
    }

    /// Two halves of 512 bytes, each with its own protection.
    fn small_ram(&self, at: u16) -> Option<usize> {
        if !self.is_mmc6() || !(0x7000..0x8000).contains(&at) {
            return None;
        }
        Some(usize::from(at & 0x3FF))
    }

    fn write_outer(&mut self, at: u16, v: u8, now: u64) -> bool {
        match self.mapper {
            37 | 47 if at & 0xE000 == 0x6000 => {
                if self.protect & 0xC0 == 0x80 {
                    self.outer[0] = v;
                }
            }
            115 if at & 0xE000 == 0x6000 => self.outer[usize::from(at & 1)] = v,
            189 if (0x4120..0x8000).contains(&at) => self.outer[0] = v,
            268 => {
                let base = match (self.sub & 1, self.sub >> 1) {
                    (1, _) => 0x5000,
                    (_, 1) => 0x7000,
                    _ => 0x6000,
                };
                if at & 0xF000 != base {
                    return false;
                }
                let n = usize::from(at & 7);
                if self.outer[3] & 0x90 == 0x80 && n != 2 {
                    return true;
                }
                let v = if n == 2 && self.outer[2] & 0x80 != 0 {
                    self.outer[2] & 0xF0 | v & 15
                } else {
                    v
                };
                self.outer[n] = v;
            }
            // The contest's: a game, and its clock, which starts again.
            555 if at & 0xFE00 == 0x5800 => {
                if (v ^ self.outer[0]) & 8 != 0 {
                    self.since = now;
                }
                self.outer[0] = v;
            }
            _ => return false,
        }
        true
    }
}

impl Board for Mmc3 {
    fn sync(&self, maps: &mut Maps) {
        self.sync_chr(maps);
        self.sync_prg(maps);
        match self.mapper {
            154 => maps.screens(if self.screens & 0x40 != 0 {
                Screens::Second
            } else {
                Screens::First
            }),
            118 => {}
            _ if self.is_simple() => {}
            _ => maps.screens(if self.screens & 1 != 0 {
                Screens::Horizontal
            } else {
                Screens::Vertical
            }),
        }
        if self.is_mmc6() || self.protect & 0x80 == 0 || matches!(self.mapper, 37 | 47) {
            maps.none(0x6000, 2);
        } else {
            maps.ram8(0x6000, 0, self.protect & 0x40 == 0);
        }
        if self.mapper == 555 {
            maps.ram4(0x5000, 2, true);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64) {
        if at < 0x8000 {
            if let Some(i) = self.small_ram(at) {
                // (Writing needs reading to be allowed too.)
                let bits = self.protect >> if i < 0x200 { 4 } else { 6 } & 3;
                if self.select & 0x20 != 0 && bits == 3 {
                    maps.prg.ram_mut()[i..].iter_mut().step_by(0x400).for_each(|to| *to = v);
                }
            } else if self.write_outer(at, v, now) {
                self.sync(maps);
            }
            return;
        }
        if self.is_simple() {
            match at & 0xE001 {
                0x8000 => self.select = v & 7,
                0x8001 => self.regs[usize::from(self.select & 7)] = v & 0x3F,
                _ => {}
            }
            if self.mapper == 154 {
                self.screens = v & 0x40;
            }
            return self.sync(maps);
        }
        match at & 0xE001 {
            0x8000 => {
                self.select = v;
                if self.is_mmc6() && v & 0x20 == 0 {
                    self.protect = 0;
                }
            }
            0x8001 => self.regs[usize::from(self.select & 7)] = v,
            0xA000 => self.screens = v,
            0xA001 if self.is_mmc6() && self.select & 0x20 == 0 => {}
            0xA001 => self.protect = v,
            _ => return self.lines.write(at >> 12 & 2 | at & 1, v),
        }
        self.sync(maps);
    }

    fn read(&mut self, maps: &mut Maps, at: u16, open: u8, now: u64) -> u8 {
        if self.mapper == 555 && at & 0xFE00 == 0x5A00 {
            let over = self.outer[0] & 8 != 0 && now.saturating_sub(self.since) >= CONTEST;
            return u8::from(over) << 7;
        }
        if let Some(i) = self.small_ram(at) {
            let (first, second) = (self.protect & 0x20 != 0, self.protect & 0x80 != 0);
            if !first && !second {
                return open;
            }
            let on = if i < 0x200 { first } else { second };
            return if on { maps.prg.ram()[i] } else { 0 };
        }
        open
    }

    fn irq(&self) -> bool {
        self.lines.irq
    }

    fn watch(&self) -> Option<Watch> {
        (!self.is_simple()).then_some(Watch::Halves)
    }

    fn see(&mut self, _maps: &mut Maps, at: u16, time: u64) {
        self.lines.see(at, time);
    }

    fn reset(&mut self) {
        self.outer = [0; 8];
    }

    fn listens(&self) -> (bool, bool) {
        (!matches!(self.mapper, 4 | 118 | 119 | 206), false)
    }

    fn is_whole(&self) -> bool {
        self.since < 1 << 60
    }
}
