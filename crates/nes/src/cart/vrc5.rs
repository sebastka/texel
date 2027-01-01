//! Konami's VRC5, in the adapter of a school by satellite: a ROM of Chinese
//! characters, and a second byte for each tile of the screens.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens};
use crate::ppu::Tile;

#[derive(Clone, Serialize, Deserialize)]
pub struct Vrc5 {
    regs: [u8; 16],
    count: u16,
    irq: bool,
    time: u64,
}

impl Vrc5 {
    pub fn new(_: &Header) -> Self {
        Self {
            regs: [0; 16],
            count: 0,
            irq: false,
            time: 0,
        }
    }

    /// Where a character is in the ROM, by its row and column of the
    /// Japanese standard: its blocks are laid out differently, and the empty
    /// ones left out.
    fn tile_of(&self) -> u16 {
        const PAGES: [u8; 36] = [
            0, 0, 2, 2, 1, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13,
            14, 15, 13, 13,
        ];
        let column = usize::from((self.regs[12] & 0x7F).wrapping_sub(0x20) & 0x7F).min(95);
        let row = usize::from((self.regs[13] & 0x7F).wrapping_sub(0x20) & 0x7F).min(95);
        let code = column % 32 + row % 16 * 32 + column / 32 * 512 + row / 16 * 1536;
        let glyph = u16::from(PAGES[code >> 8]) << 8 | (code & 0xFF) as u16;
        let extra = if self.regs[11] & 4 != 0 { 0xC000 } else { 0x4000 };
        (glyph * 4) | u16::from(self.regs[11] & 3) | extra
    }
}

impl Board for Vrc5 {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        for i in 0..2 {
            // The cartridge's RAM first, then the adapter's.
            maps.ram4(0x6000 + 0x1000 * i, r[i as usize] & 1 | r[i as usize] >> 2 & 2, true);
        }
        for i in 0..3 {
            let bank = r[2 + i];
            maps.rom8(
                0x8000 + 0x2000 * i as u16,
                if bank & 0x40 != 0 {
                    16 + (bank & 0x3F)
                } else {
                    bank & 15
                },
            );
        }
        maps.rom8(0xE000, -1);
        for i in 0..4 {
            maps.chr_ram1(i as usize, (r[5] & 1) * 4 + i);
            maps.chr_ram1(4 + i as usize, 4 + i);
        }
        let how = if r[10] & 2 != 0 {
            Screens::Horizontal
        } else {
            Screens::Vertical
        };
        maps.screens(how);
        if r[10] & 1 != 0 {
            // Writes are for the second bytes (behind the screens' memory).
            for i in 0..4 {
                let n = if r[10] & 2 != 0 { i >> 1 } else { i & 1 };
                maps.screen(i, 2 + n);
            }
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at & 0xF000 != 0xD000 {
            return;
        }
        let n = usize::from(at >> 8 & 15);
        match n {
            8 => {
                self.irq = false;
                self.regs[9] = self.regs[9] & 1 | (self.regs[9] & 1) << 1;
            }
            9 => {
                self.irq = false;
                self.regs[9] = v;
                if v & 2 != 0 {
                    self.count = u16::from_le_bytes([self.regs[6], self.regs[7]]);
                }
            }
            _ => self.regs[n] = v,
        }
        self.sync(maps);
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        match at >> 8 {
            0xDC => self.tile_of() as u8,
            0xDD => (self.tile_of() >> 8) as u8,
            _ => open,
        }
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.regs[9] & 2 == 0 {
            return;
        }
        let first = 0x1_0000 - u64::from(self.count);
        if went < first {
            self.count += went as u16;
            return;
        }
        self.irq = true;
        let latch = u16::from_le_bytes([self.regs[6], self.regs[7]]);
        self.count = latch + ((went - first) % (0x1_0000 - u64::from(latch))) as u16;
    }

    fn next(&self) -> u64 {
        if self.regs[9] & 2 == 0 || self.irq {
            return u64::MAX;
        }
        self.time + 0x1_0000 - u64::from(self.count)
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn listens(&self) -> (bool, bool) {
        (false, true)
    }

    fn is_quiet(&self, at: u16) -> bool {
        !matches!(at >> 8, 0xDC | 0xDD)
    }

    fn is_whole(&self) -> bool {
        super::near(self.time, &[])
    }

    fn own_tiles(&self) -> bool {
        true
    }

    fn tile(&mut self, maps: &mut Maps, v: u16, _second: bool, _column: u8, _line: u16) -> Tile {
        let screen = usize::from(v >> 10 & 3);
        let n = if self.regs[10] & 2 != 0 {
            screen >> 1
        } else {
            screen & 1
        };
        let (first, more) = (maps.screen_page(n), maps.screen_page(2 + n));
        let name = maps.on_page(first, v);
        let extra = maps.on_page(more, v);
        let attribute = maps.on_page(first, 0x3C0 | v >> 4 & 0x38 | v >> 2 & 7);
        let palette = attribute >> (v >> 4 & 4 | v & 2) & 3;
        let row = v >> 12 & 7;
        let (low, high) = if extra & 0x40 != 0 {
            let tile = usize::from(extra & 0x3F) << 8 | usize::from(name);
            let at = (tile >> 2) << 5 | (tile & 2) << 3 | usize::from(row) << 1 | tile & 1;
            let low = maps.chr.data.get(at % maps.chr.rom.max(1)).copied().unwrap_or(0);
            (low, if extra & 0x80 != 0 { 0xFF } else { 0 })
        } else {
            let at = u16::from(name) << 4 | row;
            let page = maps.pattern_ram(i32::from(extra & 1) * 4 + i32::from(at >> 10));
            (maps.on_page(page, at), maps.on_page(page, at | 8))
        };
        Tile {
            name,
            palette,
            low,
            high,
        }
    }
}
