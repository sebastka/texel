//! Cartridges: what their header says, where their memories are seen, and
//! the chips some bring along.

mod arm;
mod clock;
mod cx4;
mod dsp1;
mod dsp2;
mod gsu;
mod nec;
mod obc1;
mod sa1;
mod sdd1;
mod spc7110;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{Error, Region};
use arm::Arm;
use clock::Srtc;
use cx4::Cx4;
use dsp1::Dsp1;
use dsp2::Dsp2;
use gsu::Gsu;
use nec::Nec;
use obc1::Obc1;
use sa1::Sa1;
use sdd1::Sdd1;
use spc7110::Spc7110;

/// What answers in each 8 KB of the address space.
pub mod kind {
    // (0: nothing is there.)
    pub const ROM: u8 = 1;
    /// The cartridge's.
    pub const RAM: u8 = 2;
    /// The console's.
    pub const WORK: u8 = 3;
    /// The console's registers, and some chips'.
    pub const REGISTERS: u8 = 4;
    pub const CHIP: u8 = 5;
}

#[derive(Clone, Copy, Default)]
pub struct Page {
    /// Where it begins, in its memory.
    pub base: u32,
    pub kind: u8,
    /// Clocks an access takes.
    pub speed: u8,
}

pub type Pages = Box<[Page; 0x800]>;

/// How the ROM is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// 32 KB in the upper half of each bank.
    Lo,
    /// 64 KB in each.
    Hi,
    /// As those, for more than 4 MB.
    ExLo,
    ExHi,
    /// 3 MB as `Lo`, in other banks: the boards with a slot for the satellite
    /// receiver's memory cards (Derby Stallion 96, Sound Novel Tsukuru).
    LoSlot,
}

/// A chip beside the memories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    None,
    /// By number, from 1 to 4.
    Dsp(u8),
    SuperFx,
    Sa1,
    Sdd1,
    Cx4,
    Obc1,
    Srtc,
    /// With a clock or not.
    Spc7110(bool),
    St010,
    St011,
    St018,
}

impl Extra {
    /// What No-Intro calls the file of the program the chip runs, which the
    /// game's does not have: without it, the chip does not work.
    pub fn program(self) -> Option<&'static str> {
        Some(match self {
            Self::Dsp(1) => "DSP1 B",
            Self::Dsp(2) => "DSP2",
            Self::Dsp(3) => "DSP3",
            Self::Dsp(_) => "DSP4",
            Self::St010 => "ST010",
            Self::St011 => "ST011",
            Self::St018 => "ST018",
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Header {
    pub title: String,
    pub layout: Layout,
    pub extra: Extra,
    pub region: Region,
    /// The program of its chip, when it is in the file, after the game.
    pub program: Option<std::ops::Range<usize>>,
    /// The cartridge's RAM, in bytes, and whether a battery keeps it.
    pub ram: usize,
    pub battery: bool,
}

/// The ROM itself: some files have a copier's header of 512 bytes before.
pub fn strip(file: &[u8]) -> &[u8] {
    if file.len() % 1024 == 512 { &file[512..] } else { file }
}

/// Without what follows the game: some files have the program of the
/// cartridge's chip there.
fn split(rom: &[u8]) -> (&[u8], Option<std::ops::Range<usize>>) {
    for size in [8192, 53_248, 0x2_8000] {
        let game = rom.len().saturating_sub(size);
        if game >= 0x8_0000 && game.is_multiple_of(0x8_0000) {
            return (&rom[..game], Some(game..rom.len()));
        }
    }
    (rom, None)
}

/// Of a title: ASCII, or the half-width kana Japanese games have.
fn letter(byte: u8) -> char {
    match byte {
        0x20..0x7F => byte.into(),
        0xA1..0xE0 => char::from_u32(0xFF61 + u32::from(byte) - 0xA1).unwrap_or(' '),
        _ => ' ',
    }
}

impl Header {
    pub fn read(file: &[u8]) -> Result<Self, Error> {
        let (rom, program) = split(strip(file));
        if rom.len() < 0x8000 {
            return Err(Error::NotARom);
        }
        let places = [
            (0x7FC0, Layout::Lo),
            (0xFFC0, Layout::Hi),
            (0x40_7FC0, Layout::ExLo),
            (0x40_FFC0, Layout::ExHi),
        ];
        let (score, at, layout) = places
            .into_iter()
            .filter_map(|(at, layout)| Some((likely(rom, at, layout)?, at, layout)))
            .reduce(|best, one| if one.0 > best.0 { one } else { best })
            .ok_or(Error::NotARom)?;
        if score < 0 {
            return Err(Error::NotARom);
        }
        let h = &rom[at..at + 0x40];
        let text: String = h[..21].iter().map(|c| letter(*c)).collect();
        let title = text.trim().to_owned();
        let (mode, chipset) = (h[0x15], h[0x16]);
        // (Fields before the header, where the maker's code says there are.)
        let newer = h[0x1A] == 0x33;
        let before = |k: usize| if newer { rom[at - k] } else { 0 };
        // (Only the values that were used: prototypes' headers are often of
        // other things.)
        let extra = match chipset {
            _ if title.starts_with("SUPERDRAFT") => Extra::None,
            0x03..=0x05 => Extra::Dsp(match title.as_str() {
                "DUNGEON MASTER" => 2,
                // (Its middle is in Japanese.)
                gundam if gundam.starts_with("SD") && gundam.ends_with("GX") => 3,
                "PLANETS CHAMP TG3000" | "TOP GEAR 3000" => 4,
                _ => 1,
            }),
            0x13..=0x15 | 0x1A => Extra::SuperFx,
            0x25 => Extra::Obc1,
            0x32..=0x36 if mode & 0xF == 3 => Extra::Sa1,
            0x43 | 0x45 => Extra::Sdd1,
            0x55 => Extra::Srtc,
            0xF3..=0xF9 => match rom[at - 1] {
                0x00 => Extra::Spc7110(chipset == 0xF9),
                // (The second's games are named after the board game.)
                0x01 if title.starts_with("2DAN") => Extra::St011,
                0x01 => Extra::St010,
                0x02 => Extra::St018,
                0x10 => Extra::Cx4,
                _ => Extra::None,
            },
            _ => Extra::None,
        };
        let size = |n: u8| if n == 0 || n > 10 { 0 } else { 1024usize << n };
        let ram = match extra {
            // (The first boards' headers do not say: 32 KB.)
            Extra::SuperFx => size(before(3)).max(if newer { 0 } else { 0x8000 }).max(0x8000),
            Extra::Spc7110(_) => 0x2000,
            // (The chip's own.)
            Extra::St010 | Extra::St011 => 0,
            Extra::Obc1 => 0x2000,
            Extra::Cx4 => 0,
            _ => size(h[0x18]).min(0x4_0000),
        };
        let battery = match (chipset >> 4, chipset & 0xF) {
            (_, 2 | 5 | 6 | 9 | 0xA) => true,
            _ => matches!(extra, Extra::St010 | Extra::St011),
        };
        let region = match h[0x19] {
            0x02..=0x0C | 0x11 => Region::Pal,
            _ => Region::Ntsc,
        };
        // A header in the first bank, for a file of more than 4 MB, is the
        // larger layouts' (or one of the chips that map it themselves).
        let layout = match layout {
            Layout::Lo if rom.len() > 0x40_0000 && mode & 0xF != 2 => Layout::ExLo,
            // (Their code begins with Z.)
            Layout::Lo if rom.len() == 0x30_0000 && before(0xE) == b'Z' => Layout::LoSlot,
            other => other,
        };
        Ok(Self {
            title,
            layout,
            extra,
            region,
            program: program.filter(|_| extra.program().is_some()),
            ram,
            battery: battery && (ram > 0 || matches!(extra, Extra::St010 | Extra::St011)),
        })
    }
}

/// How much what is at `at` looks like a header for that layout.
fn likely(rom: &[u8], at: usize, layout: Layout) -> Option<i32> {
    let h = rom.get(at..at + 0x40)?;
    let word = |k: usize| u16::from_le_bytes([h[k], h[k + 1]]);
    let mut score = 0;
    let (sum, other) = (word(0x1E), word(0x1C));
    if sum ^ other == 0xFFFF {
        score += if sum == 0 || other == 0 { 2 } else { 6 };
    }
    let mode = h[0x15] & !0x10;
    let wanted: &[u8] = match layout {
        Layout::Lo | Layout::LoSlot => &[0x20, 0x22, 0x23],
        Layout::Hi => &[0x21, 0x2A],
        Layout::ExLo => &[0x20, 0x22],
        Layout::ExHi => &[0x25],
    };
    if wanted.contains(&mode) {
        score += 3;
    }
    if matches!(layout, Layout::ExLo | Layout::ExHi) && rom.len() > 0x40_0000 && wanted.contains(&mode) {
        score += 4;
    }
    let start = word(0x3C);
    if start < 0x8000 {
        score -= 6;
    } else {
        // What programs begin with: SEI, CLC, SEC, STZ, a jump...
        let op = rom[(at & !0x7FFF) | usize::from(start & 0x7FFF)];
        score += match op {
            0x78 | 0x18 | 0x38 | 0x9C | 0x4C | 0x5C => 8,
            0xC2 | 0xE2 | 0xAD | 0xAE | 0xAC | 0xAF | 0xA9 | 0xA2 | 0xA0 | 0x20 | 0x22 | 0xD8 => 4,
            0x40 | 0x60 | 0x6B | 0xCD | 0xEC | 0xCC => -4,
            0x00 | 0x02 | 0xDB | 0x42 | 0xFF => -8,
            _ => 0,
        };
    }
    if h[0x1A] == 0x33 {
        score += 2;
    }
    if h[0x17] < 0x10 {
        score += 1;
    }
    if h[0x18] < 0x10 {
        score += 1;
    }
    if h[0x19] < 0x14 {
        score += 1;
    }
    if h[..21].iter().all(|c| (0x20..0x7F).contains(c) || *c >= 0xA0) {
        score += 1;
    }
    Some(score)
}

/// Where in a ROM of `size` bytes an address of a larger one falls: its
/// parts are repeated, each power of two after the last.
pub fn mirrored(mut at: usize, mut size: usize) -> usize {
    if size == 0 {
        return 0;
    }
    let mut base = 0;
    let mut mask = 1usize << 31;
    while at >= size {
        while at & mask == 0 {
            mask >>= 1;
        }
        at -= mask;
        if size > mask {
            size -= mask;
            base += mask;
        }
        mask >>= 1;
    }
    base + at
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub enum Chip {
    #[default]
    None,
    Nec(Box<Nec>),
    /// Ours, when the program is not there.
    Dsp1(Box<Dsp1>),
    Dsp2(Box<Dsp2>),
    Gsu(Box<Gsu>),
    Sa1(Box<Sa1>),
    Cx4(Box<Cx4>),
    Sdd1(Box<Sdd1>),
    Spc7110(Box<Spc7110>),
    Arm(Box<Arm>),
    Obc1(Obc1),
    Srtc(Box<Srtc>),
}

impl Chip {
    /// Which it is, as a state must have it. (Ours and the real one are the
    /// same: a room's guests may not have the host's program.)
    fn kind(&self) -> u8 {
        match self {
            Self::None => 0,
            Self::Nec(_) | Self::Dsp1(_) | Self::Dsp2(_) => 1,
            Self::Gsu(_) => 2,
            Self::Sa1(_) => 3,
            Self::Cx4(_) => 4,
            Self::Sdd1(_) => 5,
            Self::Spc7110(_) => 6,
            Self::Arm(_) => 7,
            Self::Obc1(_) => 8,
            Self::Srtc(_) => 9,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cart {
    /// As large as a multiple of 8 KB.
    #[serde(skip)]
    pub rom: Arc<[u8]>,
    /// Without the cheat codes.
    #[serde(skip)]
    plain: Arc<[u8]>,
    #[serde(with = "crate::bytes::many")]
    pub ram: Vec<u8>,
    /// Its size less 1, a power of two; 0: none.
    pub ram_mask: usize,
    pub chip: Chip,
    #[serde(skip)]
    pub header: Option<Arc<Header>>,
    /// The console's clocks a second, and when the chip was last run.
    rate: u32,
    clock: u64,
    /// The battery's data changed.
    #[serde(skip)]
    pub written: bool,
}

impl Cart {
    /// `program`: its chip's, where it has one of its own; empty: it comes
    /// later, with a state. `rate`: the console's clocks a second.
    pub fn new(file: &[u8], header: &Header, program: Option<&[u8]>, rate: u32) -> Result<Self, Error> {
        let file = strip(file);
        let inside = header.program.clone().and_then(|at| file.get(at));
        // (None yet: a state brings it.)
        let blank = match header.extra {
            _ if program != Some(&[]) => Vec::new(),
            Extra::Dsp(3..) => vec![0; nec::SMALL_FILE],
            Extra::St010 | Extra::St011 => vec![0; nec::LARGE_FILE],
            Extra::St018 => vec![0; arm::FILE],
            _ => Vec::new(),
        };
        let program = || inside.or(program.filter(|p| !p.is_empty())).unwrap_or(&blank);
        let missing = || Error::NoProgram(header.extra);
        let chip = match header.extra {
            Extra::Dsp(kind) => match (Nec::new(program(), 7_600_000, rate), kind) {
                (Some(chip), _) => Chip::Nec(Box::new(chip)),
                (None, 1) => Chip::Dsp1(Box::default()),
                (None, 2) => Chip::Dsp2(Box::default()),
                (None, _) => return Err(missing()),
            },
            Extra::St010 => Chip::Nec(Box::new(Nec::new(program(), 11_000_000, rate).ok_or_else(missing)?)),
            Extra::St011 => Chip::Nec(Box::new(Nec::new(program(), 15_000_000, rate).ok_or_else(missing)?)),
            Extra::SuperFx => Chip::Gsu(Box::default()),
            Extra::Sa1 => Chip::Sa1(Box::new(Sa1::new(if header.region == Region::Pal { 312 } else { 262 }))),
            Extra::Cx4 => Chip::Cx4(Box::default()),
            Extra::Sdd1 => Chip::Sdd1(Box::new(Sdd1::new())),
            Extra::Spc7110(has_clock) => Chip::Spc7110(Box::new(Spc7110::new(has_clock))),
            Extra::St018 => Chip::Arm(Box::new(Arm::new(program(), rate).ok_or_else(missing)?)),
            Extra::Obc1 => Chip::Obc1(Obc1::default()),
            Extra::Srtc => Chip::Srtc(Box::default()),
            Extra::None => Chip::None,
        };
        let mut rom = file[..header.program.as_ref().map_or(file.len(), |p| p.start)].to_vec();
        rom.resize(rom.len().next_multiple_of(0x2000), 0xFF);
        let rom: Arc<[u8]> = rom.into();
        let mut ram = vec![0xFF; header.ram];
        if matches!(header.extra, Extra::Spc7110(_)) {
            // These games begin with their maker's check of the cartridge,
            // until this is there: as it left the factory.
            ram[0x1FF0..0x2000].copy_from_slice(b"SPC7110 CHECK OK");
        }
        Ok(Self {
            plain: rom.clone(),
            rom,
            ram,
            ram_mask: header.ram.max(1) - 1,
            chip,
            header: Some(Arc::new(header.clone())),
            rate,
            clock: 0,
            written: false,
        })
    }

    fn header(&self) -> &Header {
        // (Always there but inside `load_state`, which puts it back.)
        self.header.as_deref().unwrap_or(&EMPTY)
    }

    /// What a state leaves out, from the cartridge it is loaded into. False:
    /// it is not of this one.
    pub fn take_roms(&mut self, from: &Self) -> bool {
        self.rom = from.rom.clone();
        self.plain = from.plain.clone();
        self.header = from.header.clone();
        let chip = match &mut self.chip {
            Chip::Nec(chip) => chip.settle(),
            Chip::Gsu(chip) => chip.is_sound(),
            Chip::Arm(chip) => chip.is_sound(),
            _ => true,
        };
        chip && self.ram.len() == from.ram.len()
            && self.ram_mask == from.ram_mask
            && self.chip.kind() == from.chip.kind()
    }

    pub fn battery(&self) -> Vec<u8> {
        match &self.chip {
            Chip::Nec(chip) if self.ram.is_empty() => chip.ram.iter().flat_map(|v| v.to_le_bytes()).collect(),
            _ => self.ram.clone(),
        }
    }

    pub fn battery_size(&self) -> usize {
        match &self.chip {
            Chip::Nec(chip) if self.ram.is_empty() => 2 * chip.ram.len(),
            _ => self.ram.len(),
        }
    }

    pub fn set_battery(&mut self, data: &[u8]) -> bool {
        if data.len() != self.battery_size() {
            return false;
        }
        match &mut self.chip {
            Chip::Nec(chip) if self.ram.is_empty() => {
                for (at, v) in data.iter().enumerate() {
                    chip.write_ram(at as u16, *v);
                }
            }
            _ => self.ram.copy_from_slice(data),
        }
        if let Chip::Obc1(chip) = &mut self.chip {
            chip.settle(&self.ram);
        }
        true
    }

    /// Changes the ROM's bytes at these addresses, and no others.
    pub fn patch(&mut self, pages: &Pages, codes: impl Iterator<Item = (u32, u8)>) {
        let mut rom = self.plain.to_vec();
        for (at, v) in codes {
            let page = pages[at as usize >> 13 & 0x7FF];
            if page.kind == kind::ROM {
                rom[page.base as usize + (at as usize & 0x1FFF)] = v;
            }
        }
        self.rom = rom.into();
    }

    /// The cartridge's pages, over the console's own.
    pub fn map(&self, pages: &mut Pages) {
        let rom = self.rom.len();
        let h = self.header();
        for (n, page) in pages.iter_mut().enumerate() {
            let (bank, part) = (n >> 3, n & 7);
            if matches!(bank, 0x7E | 0x7F) {
                continue;
            }
            let high = part >= 4;
            let fast = bank >= 0x80;
            let system = bank & 0x40 == 0;
            if system && part < 3 {
                continue;
            }
            let half = bank & 0x7F;
            let low = (bank << 15 | (n << 13 & 0x7FFF), bank << 16 | n << 13 & 0xFFFF);
            // In a file's order: where this page is.
            let at = match h.layout {
                _ if let Chip::Sa1(chip) = &self.chip => {
                    (high || bank >= 0xC0).then(|| chip.io.rom_place((n as u32) << 13))
                }
                _ if let Chip::Sdd1(chip) = &self.chip
                    && bank >= 0xC0 =>
                {
                    Some(chip.place((n as u32) << 13))
                }
                _ if let Chip::Spc7110(chip) = &self.chip => {
                    (high || !system).then(|| chip.rom_place((n as u32) << 13))
                }
                // (In both orders at once.)
                _ if h.extra == Extra::SuperFx && !system => (half < 0x60).then_some(low.1 & 0x1F_FFFF),
                Layout::Lo => high.then_some(half << 15 | low.0 & 0x7FFF),
                Layout::ExLo => high.then_some(half << 15 | low.0 & 0x7FFF | if fast { 0 } else { 0x40_0000 }),
                Layout::LoSlot => {
                    let third = match bank {
                        0x00..0x20 => Some(0),
                        0x20..0x40 | 0xA0..0xC0 => Some(1),
                        0x80..0xA0 => Some(2),
                        // (The card, from C0 on: none here.)
                        _ => None,
                    };
                    third.filter(|_| high).map(|k| k << 20 | low.0 & 0xF_FFFF)
                }
                Layout::Hi => (high || !system).then_some(low.1 & 0x3F_FFFF),
                Layout::ExHi => (high || !system).then_some(low.1 & 0x3F_FFFF | if fast { 0 } else { 0x40_0000 }),
            };
            *page = Page::default();
            page.speed = if fast && (high || !system) { 0 } else { 8 };
            if let Some(at) = at {
                page.kind = kind::ROM;
                page.base = mirrored(at, rom) as u32;
            }
            if self.is_chips(h, bank, part) {
                page.kind = kind::CHIP;
                continue;
            }
            match &self.chip {
                Chip::Gsu(chip) if page.kind == kind::ROM && chip.has_rom() => page.kind = kind::CHIP,
                Chip::Sa1(chip) if n == 7 && chip.has_vectors() => page.kind = kind::CHIP,
                _ => {}
            }
            if self.ram.is_empty() {
                continue;
            }
            let ram = match h.layout {
                _ if h.extra == Extra::SuperFx => match half {
                    0x70 | 0x71 => Some((half & 1) << 16 | part << 13),
                    _ => (system && part == 3).then_some(0),
                },
                _ if h.extra == Extra::Sa1 => None,
                _ if let Chip::Spc7110(chip) = &self.chip => (system && part == 3 && chip.has_ram()).then_some(0),
                _ if h.extra == Extra::Sdd1 && fast => None,
                Layout::Lo | Layout::ExLo | Layout::LoSlot => {
                    (half >= 0x70 && !high).then(|| (half - 0x70) << 15 | part << 13)
                }
                Layout::Hi => (system && half >= 0x20 && part == 3).then_some((half & 0x1F) << 13),
                Layout::ExHi => {
                    if system && half >= 0x20 && part == 3 {
                        Some((half & 0x1F) << 13)
                    } else {
                        (!fast && half >= 0x70 && !high).then_some(0)
                    }
                }
            };
            if let Some(at) = ram {
                page.kind = match &self.chip {
                    Chip::Gsu(chip) if chip.has_ram() => kind::CHIP,
                    _ => kind::RAM,
                };
                page.base = (at & self.ram_mask) as u32;
            }
        }
    }

    /// Whether a page is a chip's own: by its bank, and which of its eight
    /// parts it is.
    fn is_chips(&self, h: &Header, whole: usize, part: usize) -> bool {
        let bank = whole & 0x7F;
        let small = self.rom.len() <= 0x10_0000;
        match h.extra {
            Extra::Dsp(_) if h.layout == Layout::Hi => bank < 0x20 && part == 3,
            Extra::Dsp(_) if small => matches!(bank, 0x30..=0x3F) && part >= 4,
            Extra::Dsp(_) => matches!(bank, 0x60..=0x6F) && part < 4,
            Extra::St010 | Extra::St011 => matches!(bank, 0x60..=0x6F) && part < 2,
            // (Its large RAM, for what it protects and converts.)
            Extra::Cx4 | Extra::Obc1 => bank < 0x40 && part == 3,
            // (What it unpacked.)
            Extra::Spc7110(_) => whole == 0x50,
            Extra::Sa1 => bank < 0x40 && part == 3 || matches!(whole, 0x40..=0x4F),
            _ => false,
        }
    }

    /// Of a signal processor's two registers, whether an address is the
    /// status.
    fn is_status(&self, at: u32) -> bool {
        let h = self.header();
        match h.extra {
            Extra::Dsp(_) if h.layout == Layout::Hi => at & 0x1000 != 0,
            Extra::Dsp(_) => at & 0x4000 != 0,
            _ => at & 1 != 0,
        }
    }

    /// Chips' registers, among the console's or in pages of their own.
    pub fn read(&mut self, at: u32, open: u8) -> u8 {
        let status = self.is_status(at);
        match &mut self.chip {
            Chip::Nec(chip) if !is_consoles(at) => match at & 0x78_0000 {
                0x68_0000 => chip.read_ram(at as u16),
                _ if status => chip.status(),
                _ => chip.read_data(),
            },
            Chip::Dsp1(chip) if !is_consoles(at) => match status {
                true => chip.status(),
                false => chip.read_data(),
            },
            Chip::Dsp2(chip) if !is_consoles(at) => match status {
                true => chip.status(),
                false => chip.read_data(),
            },
            Chip::Gsu(chip) if is_consoles(at) => chip.read(at as u16, open),
            Chip::Gsu(_) if at & 0x8000 != 0 || (0x40_0000..0x60_0000).contains(&(at & 0x7F_FFFF)) => Gsu::vector(at),
            Chip::Sa1(chip) => chip.read(at, open, &self.rom, &mut self.ram),
            Chip::Cx4(chip) => match at as u16 {
                0x6000..=0x7FFF => chip.read(at as u16, open),
                _ => open,
            },
            Chip::Sdd1(chip) => chip.read(at as u16, open),
            Chip::Spc7110(chip) if at & 0xFF_0000 == 0x50_0000 => chip.unpacked(&self.rom),
            Chip::Spc7110(chip) => chip.read(at as u16, open, &self.rom),
            Chip::Arm(chip) => chip.read(at as u16, open),
            Chip::Obc1(chip) if !is_consoles(at) => chip.read(at as u16, &self.ram),
            Chip::Srtc(chip) if at as u16 == 0x2800 => chip.read((self.clock / u64::from(self.rate.max(1))) as i64),
            _ => open,
        }
    }

    pub fn write(&mut self, at: u32, v: u8) {
        let status = self.is_status(at);
        let passed = (self.clock / u64::from(self.rate.max(1))) as i64;
        match &mut self.chip {
            Chip::Nec(chip) if !is_consoles(at) => match at & 0x78_0000 {
                0x68_0000 => {
                    chip.write_ram(at as u16, v);
                    self.written = true;
                }
                _ if !status => chip.write_data(v),
                _ => {}
            },
            Chip::Dsp1(chip) if !is_consoles(at) && !status => chip.write_data(v),
            Chip::Dsp2(chip) if !is_consoles(at) && !status => chip.write_data(v),
            Chip::Gsu(chip) if is_consoles(at) => {
                let m = gsu::Memory {
                    rom: &self.rom,
                    ram: &mut self.ram,
                    mask: self.ram_mask,
                    written: &mut self.written,
                };
                chip.write(at as u16, v, &m);
            }
            Chip::Sa1(chip) => chip.write(at, v, &self.rom, &mut self.ram),
            Chip::Cx4(chip) => {
                if !is_consoles(at) {
                    chip.write(at as u16, v, &self.rom);
                }
            }
            Chip::Sdd1(chip) => chip.write(at as u16, v),
            Chip::Spc7110(chip) if at & 0x40_0000 == 0 => chip.write(at as u16, v, &self.rom, passed),
            Chip::Arm(chip) => chip.write(at as u16, v),
            Chip::Obc1(chip) if !is_consoles(at) => {
                chip.write(at as u16, v, &mut self.ram);
                self.written = true;
            }
            Chip::Srtc(chip) if at as u16 == 0x2801 => chip.write(v, passed),
            _ => {}
        }
    }

    /// Whether a chip runs beside the processor, at every instruction. (The
    /// signal processors only do as they are asked something.)
    pub fn runs(&self) -> bool {
        match &self.chip {
            Chip::Gsu(chip) => chip.runs(),
            Chip::Sa1(_) => true,
            _ => false,
        }
    }

    /// Runs the chip until this clock.
    pub fn run(&mut self, clock: u64) {
        self.clock = clock;
        match &mut self.chip {
            Chip::Cx4(chip) => chip.run(clock, &self.rom),
            Chip::Arm(chip) => chip.run(clock),
            Chip::Nec(chip) => chip.run(clock),
            Chip::Gsu(chip) => {
                let mut m = gsu::Memory {
                    rom: &self.rom,
                    ram: &mut self.ram,
                    mask: self.ram_mask,
                    written: &mut self.written,
                };
                chip.run(clock, &mut m);
            }
            Chip::Sa1(chip) => {
                chip.run(clock, &self.rom, &mut self.ram);
                self.written |= chip.take_written();
            }
            _ => {}
        }
    }

    /// As a channel's DMA starts from there. True: what it reads comes from
    /// `next_unpacked`.
    pub fn starts_dma(&mut self, channel: usize, at: u32) -> bool {
        match &mut self.chip {
            Chip::Sdd1(chip) => chip.start(channel, at, &self.rom),
            _ => false,
        }
    }

    pub fn next_unpacked(&mut self) -> u8 {
        match &mut self.chip {
            Chip::Sdd1(chip) => chip.next(&self.rom),
            _ => 0,
        }
    }

    pub fn has_clock(&self) -> bool {
        matches!(self.header().extra, Extra::Srtc | Extra::Spc7110(true))
    }

    fn time(&mut self) -> Option<&mut clock::Time> {
        match &mut self.chip {
            Chip::Srtc(chip) => Some(&mut chip.time),
            Chip::Spc7110(chip) => chip.clock.as_mut().map(|c| &mut c.time),
            _ => None,
        }
    }

    /// The time where the player is, in seconds since 1970.
    pub fn set_clock(&mut self, local: i64, clock: u64) {
        let passed = (clock / u64::from(self.rate.max(1))) as i64;
        if let Some(time) = self.time() {
            time.set(local, passed);
        }
    }

    /// The same, as it goes on.
    pub fn clock(&mut self, clock: u64) -> i64 {
        let passed = (clock / u64::from(self.rate.max(1))) as i64;
        self.time().map_or(0, |t| t.local(passed))
    }

    /// The program of its chip, where it runs one: in a room, it may have
    /// come with the host's state.
    pub fn program(&self) -> Option<&[u8]> {
        match &self.chip {
            Chip::Nec(chip) => Some(chip.file()),
            Chip::Arm(chip) => Some(chip.file()),
            _ => None,
        }
    }

    /// Whether what the console sees of the cartridge changed, since this
    /// was last asked.
    pub fn take_remap(&mut self) -> bool {
        match &mut self.chip {
            Chip::Gsu(chip) => std::mem::take(&mut chip.remap),
            Chip::Sa1(chip) => std::mem::take(&mut chip.io.remap),
            Chip::Sdd1(chip) => std::mem::take(&mut chip.remap),
            Chip::Spc7110(chip) => std::mem::take(&mut chip.remap),
            _ => false,
        }
    }

    #[inline]
    pub fn irq(&self) -> bool {
        match &self.chip {
            Chip::Gsu(chip) => chip.irq(),
            Chip::Sa1(chip) => chip.irq(),
            _ => false,
        }
    }
}

/// Whether an address is among the console's registers.
fn is_consoles(at: u32) -> bool {
    matches!(at & 0x40_E000, 0x2000 | 0x4000)
}

static EMPTY: Header = Header {
    title: String::new(),
    layout: Layout::Lo,
    extra: Extra::None,
    region: Region::Ntsc,
    program: None,
    ram: 0,
    battery: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors() {
        // 3 MB: the last of them twice.
        let at = |mb: usize| mirrored(mb << 20, 3 << 20) >> 20;
        assert_eq!([at(0), at(1), at(2), at(3), at(4)], [0, 1, 2, 2, 0]);
        assert_eq!(mirrored(0x12_3456, 0x8_0000), 0x2_3456);
    }

    #[test]
    fn copiers_headers() {
        assert_eq!(strip(&[0; 0x8200]).len(), 0x8000);
        assert_eq!(strip(&[0; 0x8000]).len(), 0x8000);
    }

    /// The boards with a slot for memory cards have their own order.
    #[test]
    fn slots_banks() {
        let mut rom = vec![0; 0x30_0000];
        for (k, half) in rom.chunks_mut(0x8000).enumerate() {
            half[0] = k as u8;
        }
        rom[0x7FC0..0x7FD5].copy_from_slice(b"SLOT                 ");
        rom[0x7FD5..0x7FDB].copy_from_slice(&[0x30, 2, 0xC, 5, 0, 0x33]);
        rom[0x7FB2] = b'Z';
        rom[0x7FFC..0x7FFE].copy_from_slice(&[0, 0x80]);
        let h = Header::read(&rom).unwrap();
        assert_eq!(h.layout, Layout::LoSlot);
        let cart = Cart::new(&rom, &h, None, 21_477_272).unwrap();
        let mut pages = crate::bus::pages();
        cart.map(&mut pages);
        let bank = |bank: u32| pages[(bank << 3 | 4) as usize].base >> 15;
        assert_eq!(
            [0, 0x1F, 0x20, 0x80, 0xA0, 0xBF].map(bank),
            [0, 0x1F, 0x20, 0x40, 0x20, 0x3F]
        );
        assert_eq!(pages[0xC0 << 3 | 4].kind, 0);
    }
}
