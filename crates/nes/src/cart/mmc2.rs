//! Nintendo's MMC2 and MMC4, which change the patterns' banks as some tiles
//! are drawn.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens, plain_tile};
use crate::ppu::Tile;

#[derive(Clone, Serialize, Deserialize)]
pub struct Mmc2 {
    /// The MMC4: larger program banks, and both halves alike.
    fourth: bool,
    prg: u8,
    /// For each half, the bank after tile $FD, and after $FE.
    chr: [[u8; 2]; 2],
    latches: [bool; 2],
    horizontal: bool,
}

impl Mmc2 {
    pub fn new(header: &Header) -> Self {
        Self {
            fourth: header.mapper == 10,
            prg: 0,
            chr: [[0; 2]; 2],
            latches: [true; 2],
            horizontal: false,
        }
    }

    fn sync_chr(&self, maps: &mut Maps) {
        for half in 0..2 {
            maps.chr4(half, i32::from(self.chr[half][usize::from(self.latches[half])]));
        }
    }

    fn drawn(&mut self, maps: &mut Maps, at: u16) {
        let half = usize::from(at >> 12 & 1);
        let exact = half == 1 || self.fourth || at & 7 == 0;
        let latch = match at & 0xFF0 {
            0xFD0 if exact => false,
            0xFE0 if exact => true,
            _ => return,
        };
        if self.latches[half] != latch {
            self.latches[half] = latch;
            self.sync_chr(maps);
        }
    }
}

impl Board for Mmc2 {
    fn sync(&self, maps: &mut Maps) {
        maps.ram8(0x6000, 0, true);
        if self.fourth {
            maps.rom16(0x8000, i32::from(self.prg));
            maps.rom16(0xC000, -1);
        } else {
            maps.rom8(0x8000, i32::from(self.prg));
            maps.rom8(0xA000, -3);
            maps.rom16(0xC000, -1);
        }
        maps.screens(if self.horizontal {
            Screens::Horizontal
        } else {
            Screens::Vertical
        });
        self.sync_chr(maps);
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        match at >> 12 {
            0xA => self.prg = v & 15,
            0xB => self.chr[0][0] = v & 0x1F,
            0xC => self.chr[0][1] = v & 0x1F,
            0xD => self.chr[1][0] = v & 0x1F,
            0xE => self.chr[1][1] = v & 0x1F,
            0xF => self.horizontal = v & 1 != 0,
            _ => return,
        }
        self.sync(maps);
    }

    fn own_tiles(&self) -> bool {
        true
    }

    fn tile(&mut self, maps: &mut Maps, v: u16, second: bool, _column: u8, _line: u16) -> Tile {
        let tile = plain_tile(maps, v, second);
        self.drawn(maps, u16::from(second) << 12 | u16::from(tile.name) << 4 | v >> 12 & 7);
        tile
    }

    fn after_front(&mut self, maps: &mut Maps, at: u16) {
        self.drawn(maps, at);
    }
}
