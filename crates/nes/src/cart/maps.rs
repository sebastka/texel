//! The cartridge's memories, and which parts of them the console sees where.

use serde::{Deserialize, Serialize};

use super::header::{Header, Mirroring};

/// A page that is not there. Otherwise a page is where it starts in its
/// memory, with `WRITABLE` when it is RAM.
pub const NONE: u32 = u32::MAX;
pub const WRITABLE: u32 = 1;

/// The screens' memory: the console's 2 KB, and as much in some cartridges.
const SCREENS: usize = 0x1000;
/// Memory inside some boards' chips, which the picture can use.
pub const INSIDE: usize = 0xC00;

/// A cartridge's RAM after its ROM, in one piece. Only the RAM is kept in
/// save states.
#[derive(Clone, Default)]
pub struct Memory {
    pub data: Vec<u8>,
    pub rom: usize,
}

impl Memory {
    fn new(rom: &[u8], ram: usize) -> Self {
        let mut data = rom.to_vec();
        data.resize(rom.len() + ram, 0);
        Self { data, rom: rom.len() }
    }

    pub fn ram(&self) -> &[u8] {
        &self.data[self.rom..]
    }

    pub fn ram_mut(&mut self) -> &mut [u8] {
        &mut self.data[self.rom..]
    }
}

struct Raw<'a>(&'a [u8]);

impl Serialize for Raw<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(self.0)
    }
}

impl Serialize for Memory {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Raw(self.ram()).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Memory {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Any;
        impl serde::de::Visitor<'_> for Any {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
        }
        let data = d.deserialize_bytes(Any)?;
        Ok(Self { data, rom: 0 })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screens {
    /// Side by side, below each other, or one of them everywhere.
    Vertical,
    Horizontal,
    First,
    Second,
}

impl Screens {
    /// The order most chips number them in.
    pub fn usual(v: u8) -> Self {
        [Self::Vertical, Self::Horizontal, Self::First, Self::Second][usize::from(v & 3)]
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Maps {
    pub prg: Memory,
    pub chr: Memory,
    /// The processor's 16 pages of 4 KB, read and written.
    #[serde(skip)]
    pub read: [u32; 16],
    #[serde(skip)]
    pub write: [u32; 16],
    /// The picture's 16 pages of 1 KB, as the background sees them, and the
    /// first eight as the sprites do.
    #[serde(skip)]
    pub back: [u32; 16],
    #[serde(skip)]
    pub front: [u32; 8],
    #[serde(skip)]
    chr_ram: usize,
    #[serde(skip)]
    four: bool,
    /// Bytes of a RAM smaller than a page, which repeats in it; or 0.
    #[serde(skip)]
    small: usize,
    /// The parts of the ROM, and of the pattern memory, that banks are in:
    /// where from, and bytes.
    #[serde(skip)]
    prg_part: (usize, usize),
    #[serde(skip)]
    chr_part: (usize, usize),
}

impl Maps {
    pub fn new(header: &Header, prg: &[u8], chr: &[u8]) -> Self {
        // (Pages are whole: what is missing of a ROM repeats, or is empty.)
        let chr_ram = (header.chr_ram + header.chr_saved).next_multiple_of(0x400);
        let whole = |rom: &[u8], page: usize| {
            let mut rom = rom.to_vec();
            rom.resize(rom.len().next_multiple_of(page), 0xFF);
            rom
        };
        let chr_ram = if header.mapper == 111 {
            chr_ram.max(0x8000)
        } else {
            chr_ram
        };
        // (What a flash memory saves is kept as RAM.)
        let ram = match header.mapper {
            30 | 111 => super::flash::SECTOR * super::flash::COPIES,
            _ => header.ram + header.saved,
        };
        let mut maps = Self {
            prg: Memory::new(
                &whole(prg, 0x1000),
                if ram == 0 {
                    0
                } else {
                    ram.max(0x1000).next_multiple_of(0x1000)
                },
            ),
            chr: Memory::new(&whole(chr, 0x400), chr_ram + SCREENS + INSIDE),
            read: [NONE; 16],
            write: [NONE; 16],
            back: [NONE; 16],
            front: [NONE; 8],
            chr_ram,
            four: header.mirroring == Mirroring::Four,
            small: if ram < 0x1000 && ram.is_power_of_two() { ram } else { 0 },
            prg_part: (0, 0),
            chr_part: (0, 0),
        };
        maps.prg_part.1 = maps.prg.rom;
        maps.chr_part.1 = if maps.chr.rom > 0 { maps.chr.rom } else { chr_ram };
        // (Freezes when it finds its RAM all clear.)
        if header.mapper == 153 {
            maps.prg.ram_mut().fill(0xFF);
        }
        maps.start(header);
        maps
    }

    /// Before any register is written.
    fn start(&mut self, header: &Header) {
        self.screens(match header.mirroring {
            Mirroring::Horizontal => Screens::Horizontal,
            _ => Screens::Vertical,
        });
        if self.four {
            for i in 0..4 {
                self.screen(i, i);
            }
        }
    }

    /// Takes the ROMs, and what does not change, of the same cartridge.
    pub fn take_roms(&mut self, other: &mut Self) -> bool {
        let fits = |mine: &Memory, other: &Memory| mine.rom == 0 && mine.data.len() == other.data.len() - other.rom;
        if !fits(&self.prg, &other.prg) || !fits(&self.chr, &other.chr) {
            return false;
        }
        for (mine, other) in [(&mut self.prg, &mut other.prg), (&mut self.chr, &mut other.chr)] {
            other.ram_mut().copy_from_slice(&mine.data);
            *mine = std::mem::take(other);
        }
        (self.read, self.write) = (other.read, other.write);
        (self.back, self.front) = (other.back, other.front);
        (self.chr_ram, self.four, self.small) = (other.chr_ram, other.four, other.small);
        self.prg_part = (0, self.prg.rom);
        self.chr_part = (0, if self.chr.rom > 0 { self.chr.rom } else { self.chr_ram });
        true
    }

    pub fn ram_len(&self) -> usize {
        self.prg.ram().len()
    }

    /// The number of a bank counted from the end when negative, within a
    /// memory.
    fn bank(bank: i32, size: usize, len: usize) -> usize {
        let count = (len / size).max(1) as i32;
        bank.rem_euclid(count) as usize * size
    }

    fn rom(&mut self, at: u16, pages: usize, bank: i32) {
        let size = pages * 0x1000;
        let first = usize::from(at >> 12);
        let start = self.prg_part.0 | Self::bank(bank, size, self.prg_part.1);
        for i in 0..pages {
            // (A ROM smaller than the bank repeats.)
            self.read[(first + i) & 15] = ((start + i * 0x1000) % self.prg.rom.max(1)) as u32;
            self.write[(first + i) & 15] = NONE;
        }
    }

    /// Banks are numbered from there on, in that many bytes (a power of 2;
    /// lines of the address in both are on when either says so).
    pub fn window_prg(&mut self, from: usize, len: usize) {
        self.prg_part = (from, len);
    }
    pub fn window_chr(&mut self, from: usize, len: usize) {
        self.chr_part = (from, len);
    }

    pub fn rom4(&mut self, at: u16, bank: i32) {
        self.rom(at, 1, bank);
    }
    pub fn rom8(&mut self, at: u16, bank: i32) {
        self.rom(at, 2, bank);
    }
    pub fn rom16(&mut self, at: u16, bank: i32) {
        self.rom(at, 4, bank);
    }
    pub fn rom32(&mut self, bank: i32) {
        self.rom(0x8000, 8, bank);
    }

    /// RAM in 8 KB there; `write`: not protected.
    pub fn ram8(&mut self, at: u16, bank: i32, write: bool) {
        self.ram4(at, 2 * bank, write);
        self.ram4(at + 0x1000, 2 * bank + 1, write);
    }

    pub fn ram4(&mut self, at: u16, bank: i32, write: bool) {
        let page = usize::from(at >> 12);
        let len = self.ram_len();
        if len == 0 {
            self.none(at, 1);
            return;
        }
        let start = (self.prg.rom + Self::bank(bank, 0x1000, len)) as u32;
        self.read[page] = start;
        self.write[page] = if write { start } else { NONE };
    }

    /// Nothing there, for `pages` of 4 KB.
    pub fn none(&mut self, at: u16, pages: usize) {
        let page = usize::from(at >> 12);
        self.read[page..page + pages].fill(NONE);
        self.write[page..page + pages].fill(NONE);
    }

    pub fn pattern_page(&self, bank: i32) -> u32 {
        self.pattern(bank)
    }

    /// A page of pattern memory: the ROM, or the RAM without one.
    fn pattern(&self, bank: i32) -> u32 {
        let at = self.chr_part.0 | Self::bank(bank, 0x400, self.chr_part.1);
        if self.chr.rom > 0 {
            (at % self.chr.rom) as u32
        } else if self.chr_ram > 0 {
            (at % self.chr_ram) as u32 | WRITABLE
        } else {
            NONE
        }
    }

    pub fn pattern_ram(&self, bank: i32) -> u32 {
        if self.chr_ram == 0 {
            return NONE;
        }
        (self.chr.rom + Self::bank(bank, 0x400, self.chr_ram)) as u32 | WRITABLE
    }

    pub fn has_pattern_rom(&self) -> bool {
        self.chr.rom > 0
    }

    fn set_pattern(&mut self, slot: usize, page: u32) {
        self.back[slot & 7] = page;
        self.front[slot & 7] = page;
    }

    pub fn chr1(&mut self, slot: usize, bank: i32) {
        self.set_pattern(slot, self.pattern(bank));
    }
    /// `slot` and `bank` count in the size itself.
    pub fn chr2(&mut self, slot: usize, bank: i32) {
        (0..2).for_each(|i| self.chr1(2 * slot + i as usize, 2 * bank + i));
    }
    pub fn chr4(&mut self, slot: usize, bank: i32) {
        (0..4).for_each(|i| self.chr1(4 * slot + i as usize, 4 * bank + i));
    }
    pub fn chr8(&mut self, bank: i32) {
        (0..8).for_each(|i| self.chr1(i as usize, 8 * bank + i));
    }
    /// RAM even when there is ROM too.
    pub fn chr_ram1(&mut self, slot: usize, bank: i32) {
        self.set_pattern(slot, self.pattern_ram(bank));
    }
    pub fn chr_page(&mut self, slot: usize, page: u32) {
        self.set_pattern(slot, page);
    }
    /// For the sprites alone.
    pub fn front1(&mut self, slot: usize, bank: i32) {
        self.front[slot & 7] = self.pattern(bank);
    }
    pub fn back1(&mut self, slot: usize, bank: i32) {
        self.back[slot & 7] = self.pattern(bank);
    }
    pub fn no_chr(&mut self) {
        self.back[..8].fill(NONE);
        self.front.fill(NONE);
    }
    pub fn protect_chr(&mut self) {
        for page in self.back[..8].iter_mut().chain(&mut self.front) {
            if *page != NONE {
                *page &= !WRITABLE;
            }
        }
    }

    /// One of the four pages of the screens' memory.
    pub fn screen_page(&self, n: usize) -> u32 {
        (self.chr.rom + self.chr_ram + (n & 3) * 0x400) as u32 | WRITABLE
    }

    /// Where the memory inside a chip is.
    pub fn inside_at(&self) -> usize {
        self.chr.rom + self.chr_ram + SCREENS
    }

    pub fn inside_page(&self, n: usize, write: bool) -> u32 {
        (self.inside_at() + n.min(2) * 0x400) as u32 | u32::from(write)
    }

    /// A screen of the four, anything.
    pub fn screen_to(&mut self, slot: usize, page: u32) {
        self.back[8 + (slot & 3)] = page;
        self.back[12 + (slot & 3)] = page;
    }

    pub fn screen(&mut self, slot: usize, n: usize) {
        self.screen_to(slot, self.screen_page(n));
    }

    pub fn screen_rom(&mut self, slot: usize, bank: i32) {
        self.screen_to(slot, self.pattern(bank));
    }

    pub fn screens(&mut self, how: Screens) {
        if self.four && self.back[8] != NONE {
            return;
        }
        for i in 0..4 {
            self.screen(
                i,
                match how {
                    Screens::Vertical => i & 1,
                    Screens::Horizontal => i >> 1,
                    Screens::First => 0,
                    Screens::Second => 1,
                },
            );
        }
    }

    /// The byte the processor sees, if there is one.
    pub fn get(&self, at: u16) -> Option<u8> {
        let page = self.read[usize::from(at >> 12)];
        self.prg.data.get(page as usize + usize::from(at & 0xFFF)).copied()
    }

    /// Whether there was RAM to write.
    pub fn put(&mut self, at: u16, v: u8) -> bool {
        let page = self.write[usize::from(at >> 12)];
        if page == NONE {
            return false;
        }
        if self.small > 0 {
            let offset = usize::from(at) & (self.small - 1);
            self.prg.ram_mut()[offset..]
                .iter_mut()
                .step_by(self.small)
                .for_each(|to| *to = v);
        } else if let Some(to) = self.prg.data.get_mut(page as usize + usize::from(at & 0xFFF)) {
            *to = v;
        }
        true
    }

    /// What a battery kept, back in the RAM from there on.
    pub fn restore(&mut self, at: usize, data: &[u8]) {
        let small = self.small;
        let ram = &mut self.prg.ram_mut()[at..];
        if small > 0 && data.len() == small {
            ram.chunks_mut(small)
                .for_each(|part| part.copy_from_slice(&data[..part.len()]));
        } else {
            let n = data.len().min(ram.len());
            ram[..n].copy_from_slice(&data[..n]);
        }
    }

    /// What is on a page of the picture's memory; nothing there gives the
    /// address' low byte, which shares its lines, one of which a resistor
    /// pulls up in the cartridges that look at it.
    pub fn on_page(&self, page: u32, at: u16) -> u8 {
        let i = (page & !0x3FF) as usize + usize::from(at & 0x3FF);
        self.chr.data.get(i).copied().unwrap_or(at as u8 | 1)
    }

    pub fn back(&self, at: u16) -> u8 {
        self.on_page(self.back[usize::from(at >> 10 & 15)], at)
    }

    pub fn front(&self, at: u16) -> u8 {
        self.on_page(self.front[usize::from(at >> 10 & 7)], at)
    }

    pub fn picture_put(&mut self, at: u16, v: u8) {
        let page = self.back[usize::from(at >> 10 & 15)];
        if page != NONE && page & WRITABLE != 0 {
            let at = (page & !0x3FF) as usize + usize::from(at & 0x3FF);
            if let Some(to) = self.chr.data.get_mut(at) {
                *to = v;
            }
        }
    }
}
