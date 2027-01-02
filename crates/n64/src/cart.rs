//! Cartridges: the game, and what it is kept in.

use crate::{Error, Region, games};
use serde::{Deserialize, Serialize};

/// How a game is kept in its cartridge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kept {
    #[default]
    None,
    /// 512 bytes, or 2 KB.
    Eeprom4k,
    Eeprom16k,
    /// 32 KB.
    Sram,
    /// 96 KB (Dezaemon 3D).
    Sram768k,
    /// 128 KB.
    Flash,
}

impl Kept {
    pub fn size(self) -> usize {
        match self {
            Self::None => 0,
            Self::Eeprom4k => 0x200,
            Self::Eeprom16k => 0x800,
            Self::Sram => 0x8000,
            Self::Sram768k => 0x1_8000,
            Self::Flash => 0x2_0000,
        }
    }

    pub fn is_eeprom(self) -> bool {
        matches!(self, Self::Eeprom4k | Self::Eeprom16k)
    }
}

/// The chip that lets a cartridge in, which also gives its start-up program
/// a number to begin its sums from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cic {
    X101,
    X102,
    X103,
    X105,
    X106,
}

impl Cic {
    fn of(rom: &[u8]) -> Self {
        // By the start-up program in the cartridge, which goes with it.
        match crc32(rom.get(0x40..0x1000).unwrap_or_default()) {
            0x6170_A4A1 | 0x009E_9EA3 => Self::X101,
            0x0B05_0EE0 => Self::X103,
            0x98BC_2C86 => Self::X105,
            0xACC8_580A => Self::X106,
            _ => Self::X102,
        }
    }

    pub fn seed(self) -> u8 {
        match self {
            Self::X101 | Self::X102 => 0x3F,
            Self::X103 => 0x78,
            Self::X105 => 0x91,
            Self::X106 => 0x85,
        }
    }
}

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |mut crc, &b| {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
        }
        crc
    })
}

/// What a cartridge says of itself.
#[derive(Clone, Debug)]
pub struct Header {
    pub title: String,
    /// Its game's code: four letters, the last its country's.
    pub code: String,
    pub version: u8,
    pub region: Region,
    pub cic: Cic,
    pub kept: Kept,
    /// What of it is known, by its code.
    pub about: games::About,
}

/// In the console's order, whichever order the file is in.
pub fn in_order(rom: &[u8]) -> Result<Vec<u8>, Error> {
    let first: [u8; 4] = rom.get(..4).and_then(|b| b.try_into().ok()).ok_or(Error::NotARom)?;
    // (The first word, as it is in all but a few prototypes, or its
    // place's first byte.)
    let mut rom = rom.to_vec();
    rom.resize(rom.len().next_multiple_of(4), 0);
    match first {
        [0x80, ..] => {}
        [_, 0x80, ..] => rom.as_chunks_mut::<2>().0.iter_mut().for_each(|b| b.reverse()),
        [_, _, _, 0x80] => rom.as_chunks_mut::<4>().0.iter_mut().for_each(|b| b.reverse()),
        _ => return Err(Error::NotARom),
    }
    if rom.len() < 0x1000 {
        return Err(Error::NotARom);
    }
    Ok(rom)
}

impl Header {
    /// Of a ROM `in_order`.
    pub fn read(rom: &[u8]) -> Self {
        let text = |b: &[u8]| {
            let s: String = b
                .iter()
                .map(|&b| if (32..127).contains(&b) { b as char } else { ' ' })
                .collect();
            s.trim_end().to_owned()
        };
        let code = text(&rom[0x3B..0x3F]);
        // (Programs of this day say what they have in the header: "ED" and
        // the kind.)
        let own = match &rom[0x3C..0x3E] {
            b"ED" => Some(match rom[0x3F] >> 4 {
                1 => Kept::Eeprom4k,
                2 => Kept::Eeprom16k,
                3 => Kept::Sram,
                4 => Kept::Sram768k,
                5 | 6 => Kept::Flash,
                _ => Kept::None,
            }),
            _ => None,
        };
        let about = games::about(&code);
        Self {
            title: text(&rom[0x20..0x34]),
            version: rom[0x3F],
            region: Region::from_country(rom[0x3E]),
            cic: Cic::of(rom),
            kept: own.unwrap_or(about.kept),
            about: games::About {
                known: about.known || own.is_some(),
                ..about
            },
            code,
        }
    }
}

/// The flash chip's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Flash {
    #[default]
    Idle,
    Read,
    Status,
    /// To clear a part, or all of it, once told to go.
    Erase {
        all: bool,
    },
    /// Filling the page to write.
    Write,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cart {
    /// The game, as words of the host's (see `ram`).
    #[serde(skip)]
    pub rom: std::sync::Arc<[u8]>,
    pub kept: Kept,
    /// What it is kept in is not known: it is told by what the game does.
    pub unknown: bool,
    #[serde(with = "crate::big")]
    pub saved: Box<[u8]>,
    /// Written to since last asked. (Who does not ask, in a room, has the
    /// same state.)
    #[serde(skip)]
    pub written: bool,
    flash: Flash,
    flash_at: u32,
    flash_status: u32,
    page: Vec<u8>,
    /// A word written where there is nothing to write stays on the lines a
    /// while: what, and until when.
    lines: u32,
    lines_until: u64,
}

impl Cart {
    pub fn new(rom: &[u8], kept: Kept, unknown: bool) -> Self {
        let mut words = rom.to_vec();
        words.as_chunks_mut::<4>().0.iter_mut().for_each(|b| b.reverse());
        Self {
            rom: words.into(),
            kept,
            unknown,
            saved: vec![if kept == Kept::Flash { 0xFF } else { 0 }; kept.size()].into(),
            written: false,
            flash: Flash::Idle,
            flash_at: 0,
            flash_status: 0,
            page: vec![0xFF; 128],
            lines: 0,
            lines_until: 0,
        }
    }

    pub fn is_whole(&self) -> bool {
        self.saved.len() == self.kept.size() && self.page.len() == 128
    }

    /// Of a game not in the lists: it uses what it would if it had this.
    fn found(&mut self, kept: Kept) {
        if self.unknown && self.kept == Kept::None {
            self.kept = kept;
            self.saved = vec![if kept == Kept::Flash { 0xFF } else { 0 }; kept.size()].into();
        }
    }

    pub fn rom32(&self, at: u32) -> u32 {
        let at = at as usize & !3;
        match self.rom.get(at..at + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            // (A prototype, Dinosaur Planet, wipes its memory if it does not
            // find its developers' board by these letters.)
            None if at == 0xC00_0000 && self.rom32(0x3C) >> 8 == 0x44_5045 => u32::from_be_bytes(*b"MPFS"),
            // (Nothing answers: the address's own lines.)
            None => ((at as u32 & 0xFFFF) * 0x1_0001) | 2,
        }
    }

    pub fn is_held(&mut self, now: u64) -> Option<u32> {
        (now < self.lines_until).then(|| {
            self.lines_until = 0;
            self.lines
        })
    }

    pub fn hold(&mut self, v: u32, now: u64) {
        if now >= self.lines_until {
            self.lines = v;
            self.lines_until = now + 300;
        }
    }

    pub fn is_busy(&self, now: u64) -> bool {
        now < self.lines_until
    }

    /// SRAM's place for an address in its range: the larger one's banks are
    /// apart.
    fn sram_at(&self, at: u32) -> usize {
        match self.kept {
            Kept::Sram768k => ((at >> 18 & 3) * 0x8000 + (at & 0x7FFF)) as usize,
            _ => at as usize & 0x7FFF,
        }
    }

    /// The range saves are at, by DMA.
    pub fn save_read(&mut self, at: u32, out: &mut [u8]) {
        self.found(Kept::Sram);
        match self.kept {
            Kept::Sram | Kept::Sram768k => {
                let from = self.sram_at(at);
                for (k, b) in out.iter_mut().enumerate() {
                    *b = self.saved.get(from + k).copied().unwrap_or(0);
                }
            }
            Kept::Flash if self.flash == Flash::Status => {
                // Its maker's and its own numbers: of the kind addressed by
                // halfwords, as below (games that know others would count
                // bytes with them).
                let id = [0x11, 0x11, 0x80, 0x01, 0x00, 0xC2, 0x00, 0x1E];
                out.iter_mut().enumerate().for_each(|(k, b)| *b = id[k & 7]);
            }
            Kept::Flash => {
                // (Addressed by halfwords.)
                let from = (at as usize & 0xFFFF) * 2;
                for (k, b) in out.iter_mut().enumerate() {
                    *b = self.saved.get(from + k).copied().unwrap_or(0xFF);
                }
            }
            _ => out.fill(0),
        }
    }

    pub fn save_write(&mut self, at: u32, data: &[u8]) {
        match self.kept {
            Kept::Sram | Kept::Sram768k => {
                let from = self.sram_at(at);
                for (k, v) in data.iter().enumerate() {
                    if let Some(b) = self.saved.get_mut(from + k) {
                        *b = *v;
                    }
                }
                self.written = true;
            }
            Kept::Flash if self.flash == Flash::Write => {
                for (b, v) in self.page.iter_mut().zip(data) {
                    *b = *v;
                }
            }
            _ => {}
        }
    }

    /// A word of it, as the processor reads it.
    pub fn save_read32(&mut self, at: u32) -> u32 {
        if self.kept == Kept::None {
            return 0;
        }
        if self.kept == Kept::Flash {
            return self.flash_status;
        }
        let mut b = [0; 4];
        self.save_read(at & !3, &mut b);
        u32::from_be_bytes(b)
    }

    pub fn save_write32(&mut self, at: u32, v: u32) {
        if at & 0x1_0000 != 0 && matches!(v >> 24, 0xE1 | 0xF0 | 0x4B | 0xB4) {
            self.found(Kept::Flash);
        }
        if self.kept != Kept::Flash {
            return self.save_write(at & !3, &v.to_be_bytes());
        }
        if at & 0x1_0000 == 0 {
            self.flash_status = v;
            return;
        }
        match v >> 24 {
            0xE1 => {
                self.flash = Flash::Status;
                self.flash_status = 0x1111_8001;
            }
            0xF0 => {
                self.flash = Flash::Read;
                self.flash_status = 0x1111_8004;
            }
            0x3C => {
                self.flash = Flash::Erase { all: true };
            }
            0x4B => {
                self.flash = Flash::Erase { all: false };
                self.flash_at = (v & 0xFFFF) * 128;
            }
            0x78 => {
                // Ready to erase; done once told so.
                if let Flash::Erase { all } = self.flash {
                    let from = self.flash_at as usize & !0x3FFF;
                    let range = if all {
                        0..self.saved.len()
                    } else {
                        from..(from + 0x4000).min(self.saved.len())
                    };
                    if let Some(part) = self.saved.get_mut(range) {
                        part.fill(0xFF);
                    }
                    self.written = true;
                }
                self.flash_status = 0x1111_8008;
            }
            0xB4 => self.flash = Flash::Write,
            0xA5 => {
                let at = (v & 0xFFFF) as usize * 128;
                if let Some(to) = self.saved.get_mut(at..at + 128) {
                    to.copy_from_slice(&self.page);
                }
                self.written = true;
                self.flash_status = 0x1111_8004;
            }
            _ => {}
        }
    }
}
