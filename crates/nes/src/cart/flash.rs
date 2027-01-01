//! Boards of new games, whose ROM is a flash memory they can save to:
//! UNROM 512 (mapper 30) and GTROM (111).

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens};

/// The flash is erased by 4 KB. Those written to have a copy in the RAM,
/// as the ROM itself is not part of a save state.
pub const SECTOR: usize = 0x1000;
/// As many as games may change: they use one or two.
pub const COPIES: usize = 8;
const NOT: u8 = 0xFF;

#[derive(Clone, Serialize, Deserialize)]
pub struct Flash {
    large: bool,
    /// Where the register is not, for the flash to be written.
    flash: bool,
    conflicts: bool,
    how: How,
    reg: u8,
    /// Where the writes that make a command are.
    step: u8,
    /// Which sector each copy is of.
    copies: [u8; COPIES],
    wrote: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum How {
    Wired,
    OneScreen,
    Switched,
}

impl Flash {
    pub fn new(header: &Header) -> Self {
        let (sub, flash) = (header.submapper, header.battery);
        Self {
            large: header.mapper == 111,
            flash,
            conflicts: header.mapper == 30 && (sub == 2 || sub == 0 && !flash),
            how: if sub == 3 {
                How::Switched
            } else if header.alternative && !header.side {
                How::OneScreen
            } else {
                How::Wired
            },
            reg: 0,
            step: 0,
            copies: [NOT; COPIES],
            wrote: false,
        }
    }

    fn sector(&self, at: u16) -> usize {
        let bank = if self.large {
            usize::from(self.reg & 15) * 8
        } else {
            usize::from(self.reg & 0x1F) * 4
        };
        bank + usize::from(at >> 12 & if self.large { 7 } else { 3 })
    }

    fn copy(&mut self, maps: &mut Maps, sector: usize) -> Option<usize> {
        let count = (maps.prg.rom / SECTOR).max(1);
        let sector = sector % count;
        if let Some(i) = self.copies.iter().position(|c| usize::from(*c) == sector) {
            return Some(i);
        }
        let i = self.copies.iter().position(|c| *c == NOT)?;
        self.copies[i] = sector as u8;
        let from = sector * SECTOR;
        let rom = maps.prg.data[from..from + SECTOR].to_vec();
        maps.prg.ram_mut()[i * SECTOR..][..SECTOR].copy_from_slice(&rom);
        Some(i)
    }

    /// Commands are three writes, and what they ask for.
    fn command(&mut self, maps: &mut Maps, at: u16, v: u8) {
        let low = (at & 0x7FFF, v);
        // (Which bank the addresses are in is part of them.)
        let full = if self.large {
            low.0
        } else {
            at & 0x3FFF | u16::from(self.reg & 1) << 14
        };
        self.step = match (self.step, full, v) {
            (0 | 3, 0x5555, 0xAA) => self.step + 1,
            (1 | 4, 0x2AAA, 0x55) => self.step + 1,
            (2, 0x5555, 0x80) => 3,
            (2, 0x5555, 0xA0) => 6,
            (5, _, 0x30) => {
                if let Some(i) = self.copy(maps, self.sector(at)) {
                    maps.prg.ram_mut()[i * SECTOR..][..SECTOR].fill(0xFF);
                    self.wrote = true;
                }
                0
            }
            (6, ..) => {
                if let Some(i) = self.copy(maps, self.sector(at)) {
                    maps.prg.ram_mut()[i * SECTOR + usize::from(at & 0xFFF)] &= v;
                    self.wrote = true;
                }
                0
            }
            _ => 0,
        };
    }
}

impl Board for Flash {
    fn sync(&self, maps: &mut Maps) {
        let reg = i32::from(self.reg);
        if self.large {
            maps.rom32(reg & 15);
            maps.chr8(reg >> 4 & 1);
            for i in 0..4 {
                let page = maps.pattern_ram(16 + (reg >> 5 & 1) * 8 + i);
                maps.screen_to(i as usize, page);
            }
        } else {
            maps.rom16(0x8000, reg & 0x1F);
            maps.rom16(0xC000, -1);
            maps.chr8(reg >> 5 & 3);
            match self.how {
                How::Wired => {}
                How::OneScreen => maps.screens(if reg & 0x80 != 0 {
                    Screens::Second
                } else {
                    Screens::First
                }),
                How::Switched => maps.screens(if reg & 0x80 != 0 {
                    Screens::Vertical
                } else {
                    Screens::Horizontal
                }),
            }
        }
        for page in 8..16 {
            let sector = maps.read[page] as usize / SECTOR;
            if let Some(i) = self.copies.iter().position(|c| *c != NOT && usize::from(*c) == sector) {
                maps.read[page] = (maps.prg.rom + i * SECTOR) as u32;
            }
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, mut v: u8, _now: u64) {
        let register = if self.large {
            matches!(at >> 12, 5 | 7)
        } else {
            at >= if self.flash { 0xC000 } else { 0x8000 }
        };
        if register {
            if self.conflicts {
                v &= maps.get(at).unwrap_or(0xFF);
            }
            self.reg = v;
        } else if self.flash && at >= 0x8000 {
            self.command(maps, at, v);
        } else {
            return;
        }
        self.sync(maps);
    }

    fn take_wrote(&mut self) -> bool {
        std::mem::take(&mut self.wrote)
    }

    /// The whole flash, as other emulators keep it.
    fn kept(&self, maps: &Maps) -> Vec<u8> {
        if !self.flash {
            return Vec::new();
        }
        let mut all = maps.prg.data[..maps.prg.rom].to_vec();
        for (i, sector) in self.copies.iter().enumerate().filter(|c| *c.1 != NOT) {
            if let Some(to) = all.chunks_mut(SECTOR).nth(usize::from(*sector)) {
                to.copy_from_slice(&maps.prg.ram()[i * SECTOR..][..SECTOR]);
            }
        }
        all
    }

    fn kept_len(&self, maps: &Maps) -> usize {
        if self.flash { maps.prg.rom } else { 0 }
    }

    fn keep(&mut self, maps: &mut Maps, data: &[u8]) {
        self.copies = [NOT; COPIES];
        for (sector, new) in data.as_chunks::<SECTOR>().0.iter().enumerate() {
            if maps.prg.data[sector * SECTOR..][..SECTOR] != *new
                && let Some(i) = self.copy(maps, sector)
            {
                maps.prg.ram_mut()[i * SECTOR..][..SECTOR].copy_from_slice(new);
            }
        }
        self.sync(maps);
    }
}
