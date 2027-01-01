//! Boards that are a latch or two: a write chooses the banks, nothing counts.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens, Watch, plain_tile};
use crate::ppu::Tile;

#[derive(Clone, Serialize, Deserialize)]
pub struct Simple {
    mapper: u16,
    sub: u8,
    /// The ROM answers too when it is written: both have to agree.
    conflicts: bool,
    /// The mirroring the board is soldered for is the vertical one.
    vertical: bool,
    regs: [u8; 4],
    /// Of the picture's last address (the drawing tablet's board).
    last: u16,
}

/// Where a board's registers are.
enum Place {
    /// From $8000 on, the value.
    High,
    /// $6000 to $7FFF.
    Low,
    /// $4100, and every other 256 bytes up to $5FFF.
    Odd,
    /// Anywhere else, or several.
    Own,
}

impl Simple {
    pub fn knows(mapper: u16) -> bool {
        matches!(
            mapper,
            0 | 2
                | 3
                | 7
                | 11
                | 13
                | 34
                | 66
                | 70
                | 71
                | 72
                | 77
                | 78
                | 79
                | 86
                | 87
                | 89
                | 92
                | 93
                | 94
                | 96
                | 97
                | 101
                | 113
                | 140
                | 146
                | 152
                | 180
                | 184
                | 185
                | 188
                | 232
                | 470
        )
    }

    pub fn new(header: &Header) -> Self {
        let mut sub = header.submapper;
        if header.mapper == 34 && sub == 0 {
            sub = if header.chr_rom > 0x2000 { 1 } else { 2 };
        }
        Self {
            mapper: header.mapper,
            sub,
            conflicts: match header.mapper {
                2 | 3 | 7 => sub == 2,
                34 => sub == 2,
                11 | 13 | 66 | 70 | 72 | 77 | 78 | 89 | 92 | 93 | 94 | 96 | 152 | 180 | 185 | 188 => true,
                _ => false,
            },
            vertical: header.mirroring == super::Mirroring::Vertical,
            regs: [0; 4],
            last: 0,
        }
    }

    fn place(&self) -> Place {
        match self.mapper {
            87 | 101 | 140 | 184 => Place::Low,
            79 | 113 | 146 => Place::Odd,
            34 if self.sub == 1 => Place::Own,
            71 | 72 | 86 | 92 | 232 | 470 => Place::Own,
            _ => Place::High,
        }
    }

    /// The writes that are not simply kept.
    fn write_own(&mut self, at: u16, v: u8) -> bool {
        match (self.mapper, at) {
            (34, 0x7FFD..0x8000) => self.regs[usize::from(at & 3) - 1] = v,
            (71, 0xC000..) => self.regs[0] = v,
            (71, 0x9000..0xA000) if self.sub == 1 => self.regs[1] = v,
            (72 | 92, 0x8000..) => {
                let up = v & !self.regs[2];
                self.regs[2] = v;
                if up & 0x80 != 0 {
                    self.regs[0] = v & 15;
                }
                if up & 0x40 != 0 {
                    self.regs[1] = v & 15;
                }
            }
            (86, 0x6000..0x7000) => self.regs[0] = v,
            (232, 0xC000..) => self.regs[0] = v & 3,
            (232, 0x8000..) => self.regs[1] = v >> 3 & 3,
            (470, 0x8000..) => self.regs[0] = v,
            (470, 0x5000..0x6000) => self.regs[1] = v,
            _ => return false,
        }
        true
    }
}

/// A 16 KB bank that changes, and one that stays last.
fn last(maps: &mut Maps, bank: i32) {
    maps.rom16(0x8000, bank);
    maps.rom16(0xC000, -1);
}

fn one_screen(maps: &mut Maps, second: bool) {
    maps.screens(if second { Screens::Second } else { Screens::First });
}

fn vertical(maps: &mut Maps, on: bool) {
    maps.screens(if on { Screens::Vertical } else { Screens::Horizontal });
}

impl Board for Simple {
    fn sync(&self, maps: &mut Maps) {
        let [a, b, c, _] = self.regs.map(i32::from);
        maps.ram8(0x6000, 0, true);
        // What most of them have.
        maps.rom32(0);
        maps.chr8(0);
        match self.mapper {
            2 => last(maps, a),
            3 | 101 => maps.chr8(a),
            7 => {
                maps.rom32(a & 15);
                one_screen(maps, a & 0x10 != 0);
            }
            11 => {
                maps.rom32(a & 15);
                maps.chr8(a >> 4);
            }
            13 => maps.chr4(1, a & 3),
            34 if self.sub == 1 => {
                maps.rom32(a);
                maps.chr4(0, b);
                maps.chr4(1, c);
            }
            34 => maps.rom32(a),
            66 | 140 => {
                maps.rom32(a >> 4);
                maps.chr8(a & 15);
            }
            70 => {
                last(maps, a >> 4);
                maps.chr8(a & 15);
            }
            71 => {
                last(maps, a);
                if self.sub == 1 {
                    one_screen(maps, b & 0x10 != 0);
                }
            }
            72 => {
                last(maps, a);
                maps.chr8(b);
            }
            92 => {
                maps.rom16(0x8000, 0);
                maps.rom16(0xC000, a);
                maps.chr8(b);
            }
            77 => {
                maps.rom32(a & 15);
                maps.chr2(0, a >> 4);
                (2..8).for_each(|i| maps.chr_ram1(i as usize, i));
                for i in 0..2 {
                    let page = maps.pattern_ram(i as i32);
                    maps.screen_to(i, page);
                    maps.screen(2 + i, i);
                }
            }
            78 => {
                last(maps, a & 7);
                maps.chr8(a >> 4);
                if self.sub == 3 {
                    vertical(maps, a & 8 != 0);
                } else {
                    one_screen(maps, a & 8 != 0);
                }
            }
            79 | 146 => {
                maps.rom32(a >> 3 & 1);
                maps.chr8(a & 7);
            }
            86 => {
                maps.rom32(a >> 4 & 3);
                maps.chr8(a & 3 | a >> 4 & 4);
            }
            87 => maps.chr8(a << 1 & 2 | a >> 1 & 1),
            89 => {
                last(maps, a >> 4 & 7);
                maps.chr8(a & 7 | a >> 4 & 8);
                one_screen(maps, a & 8 != 0);
            }
            93 => {
                last(maps, a >> 4 & 7);
                if a & 1 == 0 {
                    maps.no_chr();
                }
            }
            94 => last(maps, a >> 2 & 7),
            96 => {
                maps.rom32(a & 3);
                maps.chr4(0, a & 4 | i32::from(self.last >> 8 & 3));
                maps.chr4(1, a & 4 | 3);
                // (The sprites' addresses on the way always choose the first.)
                (0..4).for_each(|i| maps.front1(i as usize, (a & 4) * 4 + i));
            }
            97 => {
                maps.rom16(0x8000, -1);
                maps.rom16(0xC000, a & 0x1F);
                vertical(maps, a & 0x80 != 0);
            }
            113 => {
                maps.rom32(a >> 3 & 7);
                maps.chr8(a & 7 | a >> 3 & 8);
                vertical(maps, a & 0x80 != 0);
            }
            152 => {
                last(maps, a >> 4 & 7);
                maps.chr8(a & 15);
                one_screen(maps, a & 0x80 != 0);
            }
            180 => {
                maps.rom16(0x8000, 0);
                maps.rom16(0xC000, a & 7);
            }
            184 => {
                maps.chr4(0, a & 7);
                maps.chr4(1, a >> 4 & 7 | 4);
            }
            // Its ROM answers to one bank's number only, as a protection.
            185 => {
                let on = match self.sub {
                    4..=7 => a & 3 == i32::from(self.sub) - 4,
                    _ => a & 15 != 0 && a != 0x13,
                };
                if !on {
                    maps.no_chr();
                }
            }
            188 => {
                // The console's own 128 KB, then those of a cartridge in it.
                maps.rom16(0x8000, a & 7 | if a & 0x10 == 0 { 8 } else { 0 });
                if a & 0x10 == 0 && maps.prg.rom <= 0x2_0000 {
                    maps.none(0x8000, 4);
                }
                maps.rom16(0xC000, 7);
                vertical(maps, a & 0x20 == 0);
            }
            232 => {
                maps.rom16(0x8000, b << 2 | a);
                maps.rom16(0xC000, b << 2 | 3);
            }
            470 => {
                maps.rom32(b << 3 | a & 7);
                one_screen(maps, a & 0x10 != 0);
            }
            _ => {}
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, mut v: u8, _now: u64) {
        if self.conflicts && at >= 0x8000 {
            v &= maps.get(at).unwrap_or(0xFF);
        }
        let mine = match self.place() {
            Place::High => at >= 0x8000,
            Place::Low => at & 0xE000 == 0x6000,
            Place::Odd => at & 0xE100 == 0x4100,
            Place::Own => {
                if self.write_own(at, v) {
                    self.sync(maps);
                }
                return;
            }
        };
        if mine {
            self.regs[0] = v;
            self.sync(maps);
        }
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        if self.mapper == 188 && at & 0xE000 == 0x6000 {
            // (Nobody sings, no button is held.)
            return open & 0xF8;
        }
        open
    }

    fn watch(&self) -> Option<Watch> {
        (self.mapper == 96).then_some(Watch::Names)
    }

    fn see(&mut self, maps: &mut Maps, at: u16, _time: u64) {
        if self.mapper == 96 {
            // (Chosen on the way into the screens only.)
            let inside = at & 0x3000 == 0x2000;
            if inside && self.regs[1] == 0 {
                self.last = at;
                self.sync(maps);
            }
            self.regs[1] = u8::from(inside);
        }
    }

    fn own_tiles(&self) -> bool {
        self.mapper == 96
    }

    /// The tablet's board: where a tile is on the screen chooses its bank.
    fn tile(&mut self, maps: &mut Maps, v: u16, second: bool, _column: u8, _line: u16) -> Tile {
        let mut tile = plain_tile(maps, v, second);
        if !second {
            let bank = i32::from(self.regs[0]) & 4 | i32::from(v >> 8 & 3);
            let at = u16::from(tile.name) << 4 | v >> 12 & 7;
            let page = maps.pattern_ram(bank * 4 + i32::from(at >> 10));
            (tile.low, tile.high) = (maps.on_page(page, at), maps.on_page(page, at | 8));
        }
        tile
    }

    fn reset(&mut self) {
        if self.mapper == 470 {
            self.regs = [0; 4];
        }
    }

    fn listens(&self) -> (bool, bool) {
        (self.mapper == 34, false)
    }
}
