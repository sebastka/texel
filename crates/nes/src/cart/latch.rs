//! Boards from outside of Nintendo's licence: most keep an address or a
//! value written, and wire its lines to the banks.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens, Watch, plain_tile};
use crate::ppu::Tile;

#[derive(Clone, Serialize, Deserialize)]
pub struct Latch {
    mapper: u16,
    sub: u8,
    regs: [u8; 8],
    /// The address last written to, for those that look at it.
    at: u16,
    select: u8,
    /// The half of the screens that was last read.
    half: bool,
    inside: bool,
}

impl Latch {
    pub fn knows(header: &Header) -> bool {
        matches!(
            header.mapper,
            15 | 28 | 29 | 31 | 36 | 58 | 59 | 148 | 150 | 162 | 163 | 177 | 178 | 200 | 202 | 218 | 225
                ..=228 | 240 | 241 | 242 | 246
        )
    }

    pub fn new(header: &Header) -> Self {
        let mut regs = [0; 8];
        match header.mapper {
            // (Its last program bank is in place from the start.)
            28 => (regs[1], regs[3]) = (15, 0xFF),
            31 => regs[7] = 0xFF,
            246 => regs[3] = 0xFF,
            _ => {}
        }
        Self {
            mapper: header.mapper,
            sub: header.submapper,
            regs,
            at: 0x8000,
            select: 0,
            half: false,
            inside: false,
        }
    }

    fn halves(&self) -> bool {
        matches!(self.mapper, 162 | 163)
    }

    /// Which bank of 32 KB, by lines some of which are crossed.
    fn nanjing(&self) -> i32 {
        let r = self.regs.map(i32::from);
        let high = (r[2] & 3) << 4;
        if self.mapper == 163 {
            let low = if r[3] & 4 == 0 { r[0] & 12 | 3 } else { r[0] & 15 };
            return high | low;
        }
        let second = if r[3] & 4 != 0 { r[0] & 2 } else { 2 };
        let first = match (r[3] & 4 != 0, r[3] & 1 != 0) {
            (_, false) => r[1] >> 1 & 1,
            (false, true) => 1,
            (true, true) => r[0] & 1,
        };
        high | r[0] & 12 | second | first
    }

    /// Several games: two banks of 16 KB, or one of 32.
    fn both(maps: &mut Maps, bank: i32, single: bool) {
        if single {
            maps.rom16(0x8000, bank);
            maps.rom16(0xC000, bank);
        } else {
            maps.rom32(bank >> 1);
        }
    }
}

fn side(maps: &mut Maps, horizontal: bool) {
    maps.screens(if horizontal {
        Screens::Horizontal
    } else {
        Screens::Vertical
    });
}

impl Board for Latch {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        let a = i32::from(self.at);
        let on = |bit: i32| a >> bit & 1 != 0;
        maps.ram8(0x6000, 0, true);
        maps.chr8(0);
        match self.mapper {
            15 => {
                let bank = r[0] & 0x3F;
                match a & 3 {
                    0 => {
                        maps.rom16(0x8000, bank);
                        maps.rom16(0xC000, bank | 1);
                    }
                    1 => {
                        maps.rom16(0x8000, bank);
                        maps.rom16(0xC000, bank | 7);
                    }
                    2 => (0..4).for_each(|i| maps.rom8(0x8000 + 0x2000 * i, bank << 1 | r[0] >> 7)),
                    _ => Self::both(maps, bank, true),
                }
                side(maps, r[0] & 0x40 != 0);
                if matches!(a & 3, 0 | 3) {
                    maps.protect_chr();
                }
            }
            28 => {
                maps.chr8(r[0] & 3);
                maps.screens(
                    [Screens::First, Screens::Second, Screens::Vertical, Screens::Horizontal][(r[2] & 3) as usize],
                );
                let (outer, mode) = (r[3] << 1, r[2] >> 2 & 3);
                let size = r[2] >> 4 & 3;
                for half in 0..2 {
                    let bank = if mode >= 2 && half == mode - 2 {
                        outer | half
                    } else {
                        // Bits of the inner bank, as many as the size says.
                        let inner = if mode < 2 { r[1] << 1 | half } else { r[1] };
                        let mask = (2 << size) - 1;
                        outer & !mask | inner & mask
                    };
                    maps.rom16(0x8000 + 0x4000 * half as u16, bank);
                }
            }
            29 => {
                maps.rom16(0x8000, r[0] >> 2 & 7);
                maps.rom16(0xC000, -1);
                maps.chr8(r[0] & 3);
            }
            31 => (0..8).for_each(|i| maps.rom4(0x8000 + 0x1000 * i as u16, r[i])),
            36 => {
                maps.rom32(r[0]);
                maps.chr8(r[1] & 15);
            }
            58 => {
                Self::both(maps, a & 7, on(6));
                maps.chr8(a >> 3 & 7);
                side(maps, on(7));
            }
            59 => {
                Self::both(maps, a >> 4 & 7, on(7));
                maps.chr8(a & 7);
                side(maps, on(3));
            }
            148 => {
                maps.rom32(r[0] >> 3 & 1);
                maps.chr8(r[0] & 7);
            }
            150 => {
                maps.rom32(r[5] & 3);
                maps.chr8(r[6] & 3 | (r[4] & 1) << 2);
                match r[7] >> 1 & 3 {
                    0 => (0..4).for_each(|i| maps.screen(i, usize::from(i == 3))),
                    1 => side(maps, true),
                    2 => side(maps, false),
                    _ => maps.screens(Screens::Second),
                }
            }
            162 | 163 => {
                maps.rom32(self.nanjing());
                if r[0] & 0x80 != 0 {
                    maps.chr4(0, i32::from(self.half));
                    maps.chr4(1, i32::from(self.half));
                }
            }
            177 => {
                maps.rom32(r[0] & 0x1F);
                side(maps, r[0] & 0x20 != 0);
                maps.ram8(0x6000, r[0] >> 6, true);
            }
            178 => {
                let bank = r[1] & 7 | r[2] << 3;
                match r[0] >> 1 & 3 {
                    0 => maps.rom32(bank >> 1),
                    1 => {
                        maps.rom16(0x8000, bank);
                        maps.rom16(0xC000, bank | 7);
                    }
                    2 => Self::both(maps, bank, true),
                    _ => {
                        maps.rom16(0x8000, bank);
                        maps.rom16(0xC000, bank | 6);
                    }
                }
                side(maps, r[0] & 1 != 0);
                maps.ram8(0x6000, r[3], true);
            }
            200 => {
                let mask = if self.sub == 1 { 7 } else { 15 };
                Self::both(maps, a & mask, true);
                maps.chr8(a & mask);
                side(maps, a & (mask / 2 + 1) != 0);
            }
            202 => {
                Self::both(maps, a >> 1 & 7, a & 9 != 9);
                maps.chr8(a >> 1 & 7);
                side(maps, on(0));
            }
            // The screens' memory is the patterns' too.
            218 => {
                maps.rom32(0);
                for i in 0..8 {
                    let n = match self.regs[0] {
                        0 => i & 1,
                        1 => i >> 1 & 1,
                        2 => i >> 2 & 1,
                        _ => 0,
                    };
                    maps.chr_page(i, maps.screen_page(n));
                }
                maps.screens(Screens::usual(self.regs[0]));
            }
            225 => {
                let high = (a >> 14 & 1) << 6;
                Self::both(maps, high | a >> 6 & 0x3F, on(12));
                maps.chr8(high | a & 0x3F);
                side(maps, on(13));
            }
            226 => {
                Self::both(maps, r[0] & 0x1F | r[0] >> 2 & 0x20 | (r[1] & 1) << 6, r[0] & 0x20 != 0);
                side(maps, r[0] & 0x40 == 0);
            }
            227 | 242 => {
                // (The second has another ROM behind the first's 512 KB.)
                let outer = if self.mapper == 227 {
                    a >> 5 & 3 | a >> 6 & 4
                } else if maps.prg.rom > 0x8_0000 && !on(10) {
                    4
                } else {
                    a >> 5 & 3
                };
                let bank = a >> 2 & 7 | outer << 3;
                if on(7) {
                    Self::both(maps, bank, !on(0));
                } else {
                    maps.rom16(0x8000, if on(0) { bank & !1 } else { bank });
                    maps.rom16(0xC000, outer << 3 | if on(9) { 7 } else { 0 });
                }
                side(maps, on(1));
            }
            228 => {
                // (Of four chips the third is not there.)
                let chip = a >> 11 & 3;
                let bank = (if chip == 3 { 2 } else { chip }) << 5 | a >> 6 & 0x1F;
                Self::both(maps, bank, on(5));
                maps.chr8((a & 15) << 2 | r[0] & 3);
                side(maps, on(13));
            }
            240 => {
                maps.rom32(r[0] >> 4);
                maps.chr8(r[0] & 15);
            }
            241 => maps.rom32(r[0]),
            _ => {
                for i in 0..4 {
                    maps.rom8(0x8000 + 0x2000 * i as u16, r[i]);
                    maps.chr2(i, r[4 + i]);
                }
            }
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        let high = at >= 0x8000;
        match self.mapper {
            28 => match at {
                0x5000..0x6000 => return self.select = v >> 6 & 2 | v & 1,
                0x8000.. => {
                    let n = usize::from(self.select & 3);
                    self.regs[n] = v;
                    if n < 2 && self.regs[2] & 2 == 0 {
                        self.regs[2] = self.regs[2] & !1 | v >> 4 & 1;
                    }
                }
                _ => return,
            },
            31 if at & 0xF000 == 0x5000 => self.regs[usize::from(at & 7)] = v,
            36 if high => self.regs[0] = self.regs[2],
            36 => match at & 0xE303 {
                n if n & 0xE200 == 0x4200 => self.regs[1] = v,
                0x4100 => {
                    self.regs[2] = match (self.regs[4] & 0x10 != 0, self.regs[3] & 0x10 != 0) {
                        (true, _) => self.regs[2] + 1,
                        (_, true) => !self.regs[5],
                        _ => self.regs[5],
                    } & 3;
                }
                0x4101 => self.regs[3] = v,
                0x4102 => self.regs[5] = v >> 4 & 3,
                0x4103 => self.regs[4] = v,
                _ => return,
            },
            59 if high && self.at & 0x200 != 0 => return,
            148 if high => self.regs[0] = v & maps.get(at).unwrap_or(0xFF),
            150 => match at & 0xC101 {
                0x4100 => return self.select = v & 7,
                0x4101 => self.regs[usize::from(self.select & 7)] = v & 7,
                _ => return,
            },
            162 | 163 if at & 0xF000 == 0x5000 => {
                let n = usize::from(at >> 8 & 7);
                let crossed = self.mapper == 163 && n < 3 && self.regs[3] & 1 != 0;
                let v = if crossed { v & !3 | v >> 1 & 1 | (v & 1) << 1 } else { v };
                match (self.mapper, n) {
                    // What a protection asks for, later upside down.
                    (163, 1) if at & 1 != 0 => {
                        if v & 1 != 0 {
                            self.regs[1] ^= 4;
                        }
                    }
                    (_, 0..4) => self.regs[n] = v,
                    _ => return,
                }
            }
            178 if at & 0xF800 == 0x4800 => self.regs[usize::from(at & 3)] = v,
            225 if at & 0xF800 == 0x5800 => self.regs[4 + usize::from(at & 3)] = v & 15,
            226 if high => self.regs[usize::from(at & 1)] = v,
            240 if (0x4020..0x6000).contains(&at) => self.regs[0] = v,
            246 if at & 0xFFF8 == 0x6000 => self.regs[usize::from(at & 7)] = v,
            15 | 29 | 58 | 59 | 177 | 200 | 202 | 225 | 227 | 228 | 241 | 242 if high => {
                self.at = at;
                self.regs[0] = v;
            }
            _ => return,
        }
        self.sync(maps);
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        match (self.mapper, at) {
            (36, 0x4100..0x4200) => open & 0xCF | self.regs[2] << 4,
            (150, _) if at & 0xC101 == 0x4101 => open & 0xF8 | self.regs[usize::from(self.select & 7)],
            (163, 0x5500..0x5600) => !self.regs[1] & 4,
            (225, 0x5800..0x6000) => self.regs[4 + usize::from(at & 3)],
            // (A speech chip, always ready.)
            (241, 0x5000..0x6000) => 0x40,
            _ => open,
        }
    }

    fn watch(&self) -> Option<Watch> {
        self.halves().then_some(Watch::Names)
    }

    fn see(&mut self, maps: &mut Maps, at: u16, _time: u64) {
        let inside = at & 0x2000 != 0;
        if inside && !self.inside {
            self.half = at & 0x200 != 0;
            self.sync(maps);
        }
        self.inside = inside;
    }

    fn own_tiles(&self) -> bool {
        self.halves()
    }

    /// The lower half of the screen has its own patterns.
    fn tile(&mut self, maps: &mut Maps, v: u16, second: bool, _column: u8, _line: u16) -> Tile {
        if self.regs[0] & 0x80 == 0 {
            return plain_tile(maps, v, second);
        }
        let half = v & 0x200 != 0;
        if half != self.half {
            self.half = half;
            self.sync(maps);
        }
        plain_tile(maps, v, half)
    }

    fn reset(&mut self) {
        if !matches!(self.mapper, 28 | 31 | 218 | 246) {
            (self.regs, self.at) = ([0; 8], 0x8000);
        }
    }

    fn listens(&self) -> (bool, bool) {
        (self.mapper == 246, false)
    }
}

impl Latch {
    /// For the board whose screens' wiring is all there is.
    pub fn wired(header: &Header) -> Self {
        let mut new = Self::new(header);
        new.regs[0] = match (header.alternative, header.side) {
            (false, true) => 0,
            (false, false) => 1,
            (true, false) => 2,
            (true, true) => 3,
        };
        new
    }
}
