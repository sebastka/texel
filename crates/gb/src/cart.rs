//! Cartridges: their header, the chips that give the console more memory
//! than it can address, and what their battery keeps.

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::chips::{Extra, SEEN};
use crate::codes::Code;

const ROM_BANK: usize = 0x4000;
const RAM_BANK: usize = 0x2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chip {
    None,
    Mbc1,
    /// Several games in one MBC1 cartridge, each with a quarter of it.
    Mbc1Many,
    Mbc2,
    Mbc3,
    Mbc5,
    HuC1,
    HuC3,
    Mbc6,
    Mbc7,
    Camera,
    Tama5,
    /// Several games with a menu, which then plays one as an MBC1.
    Mmm01,
}

/// What a cartridge says of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub title: String,
    pub chip: Chip,
    pub battery: bool,
    pub clock: bool,
    pub rumble: bool,
    /// For the Game Boy Color; `cgb_only`: for nothing else.
    pub cgb: bool,
    pub cgb_only: bool,
    /// Has something for the Super Game Boy.
    pub sgb: bool,
    pub ram: usize,
    /// Where it is in the ROM: at its start, but for an MMM01.
    pub at: usize,
}

pub(crate) const LOGO: [u8; 48] = [
    0xCE, 0xED, 0x66, 0x66, 0xCC, 0x0D, 0x00, 0x0B, 0x03, 0x73, 0x00, 0x83, 0x00, 0x0C, 0x00, 0x0D, 0x00, 0x08, 0x11,
    0x1F, 0x88, 0x89, 0x00, 0x0E, 0xDC, 0xCC, 0x6E, 0xE6, 0xDD, 0xDD, 0xD9, 0x99, 0xBB, 0xBB, 0x67, 0x63, 0x6E, 0x0E,
    0xEC, 0xCC, 0xDD, 0xDC, 0x99, 0x9F, 0xBB, 0xB9, 0x33, 0x3E,
];

impl Header {
    pub fn read(rom: &[u8]) -> Result<Self, Error> {
        if rom.len() < 0x150 {
            return Err(Error::NotARom);
        }
        let whole = rom;
        // The menu is at the end, the first game's own header at the start.
        let menu = rom.len().saturating_sub(0x8000);
        let many = menu > 0
            && rom.get(menu + 0x104..menu + 0x134) == Some(&LOGO[..])
            && matches!(rom[menu + 0x147], 0x0B..=0x0D);
        let at = if many { menu } else { 0 };
        let rom = &rom[at..];
        let kind = rom[0x147];
        let (chip, battery) = match kind {
            0x00 => (Chip::None, false),
            0x08 | 0x09 => (Chip::None, kind == 9),
            0x01..=0x03 => (Chip::Mbc1, kind == 3),
            0x05 | 0x06 => (Chip::Mbc2, kind == 6),
            0x0F..=0x13 => (Chip::Mbc3, !matches!(kind, 0x11 | 0x12)),
            0x19..=0x1E => (Chip::Mbc5, matches!(kind, 0x1B | 0x1E)),
            0x0B..=0x0D if many => (Chip::Mmm01, kind == 0x0D),
            0x20 => (Chip::Mbc6, true),
            0x22 => (Chip::Mbc7, true),
            0xFC => (Chip::Camera, true),
            0xFD => (Chip::Tama5, true),
            0xFE => (Chip::HuC3, true),
            0xFF => (Chip::HuC1, true),
            other => return Err(Error::Chip(chip_name(other))),
        };
        let logo_at = |at: usize| whole.get(at + 0x104..at + 0x134) == Some(&LOGO[..]);
        let chip = if chip == Chip::Mbc1 && whole.len() == 1 << 20 && (1..4).any(|k| logo_at(k << 18)) {
            Chip::Mbc1Many
        } else {
            chip
        };
        let chip = match chip {
            // Prototypes whose header was not filled in.
            Chip::None if whole.len() > 2 * ROM_BANK => Chip::Mbc1,
            // The demos of Pokémon Gold and Silver of 1997, and a copy of Red:
            // they choose their banks as an MBC3 takes them.
            Chip::Mbc1
                if [&b"POKEMON2GOLD"[..], b"POKEMON2SILVER", b"POCKETMON BE"]
                    .iter()
                    .any(|t| rom[0x134..].starts_with(t)) =>
            {
                Chip::Mbc3
            }
            // The demos of Zelda: Link's Awakening DX, which has an MBC5.
            Chip::Mbc1 if rom[0x143] & 0x80 != 0 && rom[0x134..].starts_with(b"ZELDA\0") => Chip::Mbc5,
            chip => chip,
        };
        let cgb = rom[0x143] & 0x80 != 0;
        let title = &rom[0x134..if cgb { 0x13F } else { 0x144 }];
        let title = title.iter().take_while(|&&c| c != 0);
        let ram = match rom[0x149] {
            _ if chip == Chip::Mbc2 => 512,
            _ if chip == Chip::Mbc7 => 256,
            _ if chip == Chip::Tama5 => 32,
            _ if chip == Chip::Camera => 0x2_0000,
            // (0: none. Some made by hobbyists say 1, 2 KiB.)
            0 => 0,
            1 => 0x800,
            2 => 0x2000,
            4 => 0x2_0000,
            5 => 0x1_0000,
            _ => 0x8000,
        };
        Ok(Self {
            title: title
                .map(|&c| if c.is_ascii_graphic() { char::from(c) } else { ' ' })
                .collect::<String>()
                .trim()
                .to_owned(),
            chip,
            battery,
            clock: matches!(kind, 0x0F | 0x10 | 0xFD | 0xFE),
            rumble: matches!(kind, 0x1C..=0x1E),
            cgb,
            cgb_only: rom[0x143] & 0xC0 == 0xC0,
            sgb: rom[0x146] == 3 && rom[0x14B] == 0x33,
            ram,
            at,
        })
    }
}

fn chip_name(kind: u8) -> &'static str {
    match kind {
        0x0B..=0x0D => "MMM01",
        0x15..=0x17 => "MBC4",
        _ => "an unlicensed cartridge's",
    }
}

/// The clock of an MBC3. It counts the console's own time; the time that
/// went by while it was off is added as its battery's data is read.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Clock {
    /// Seconds, minutes, hours, days (low), days (high) and flags.
    now: [u8; 5],
    latched: [u8; 5],
    /// Console clocks into the second.
    clocks: u32,
    latch: u8,
    /// Stopped by the emulator (see `System::hold_clock`).
    #[serde(skip)]
    held: bool,
}

impl Clock {
    const MASK: [u8; 5] = [0x3F, 0x3F, 0x1F, 0xFF, 0xC1];

    fn second(&mut self) {
        let [s, m, h, dl, dh] = &mut self.now;
        *s = (*s + 1) & 0x3F;
        if *s != 60 {
            return;
        }
        *s = 0;
        *m = (*m + 1) & 0x3F;
        if *m != 60 {
            return;
        }
        *m = 0;
        *h = (*h + 1) & 0x1F;
        if *h != 24 {
            return;
        }
        *h = 0;
        *dl = dl.wrapping_add(1);
        if *dl == 0 {
            if *dh & 1 != 0 {
                *dh |= 0x80;
            }
            *dh ^= 1;
        }
    }

    fn pass(&mut self, clocks: u32) {
        if self.held || self.now[4] & 0x40 != 0 {
            return;
        }
        self.clocks += clocks;
        while self.clocks >= crate::CLOCK {
            self.clocks -= crate::CLOCK;
            self.second();
        }
    }

    fn skip(&mut self, seconds: u64) {
        if self.now[4] & 0x40 != 0 {
            return;
        }
        // Whole days at once (a game not played for years).
        let days = seconds / 86_400;
        let day = u64::from(self.now[3]) | u64::from(self.now[4] & 1) << 8;
        let total = day + days;
        self.now[3] = total as u8;
        self.now[4] = self.now[4] & 0xC0 | (total >> 8 & 1) as u8 | if total > 511 { 0x80 } else { 0 };
        for _ in 0..seconds % 86_400 {
            self.second();
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cart {
    chip: Chip,
    #[serde(skip)]
    rom: std::sync::Arc<[u8]>,
    pub ram: Vec<u8>,
    clock: Option<Clock>,
    enabled: bool,
    bank: u16,
    /// MBC1's second register, the others' RAM bank.
    high: u8,
    mode: bool,
    /// The battery's data changed since it was last taken.
    #[serde(skip)]
    pub written: bool,
    pub rumble: bool,
    has_rumble: bool,
    /// What its chip has besides (in a save state's later part).
    #[serde(skip)]
    pub extra: Extra,
    /// Infrared light: given out, and seen.
    #[serde(skip)]
    pub light: [bool; 2],
    #[serde(skip)]
    pub many: Many,
}

/// An MMM01's: fixed once its menu has chosen a game.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Many {
    chosen: bool,
    /// The bank's two bits above the game's, and the two above those.
    mid: u8,
    high: u8,
    ram_high: u8,
    /// The bits the game cannot change.
    mask: u8,
    ram_mask: u8,
    mode_locked: bool,
}

impl Cart {
    pub fn new(rom: &[u8], header: &Header) -> Self {
        // To a whole number of banks, a power of two: the chips' address
        // lines beyond the ROM's lead nowhere.
        let mut rom = rom.to_vec();
        rom.resize(rom.len().next_power_of_two().max(2 * ROM_BANK), 0xFF);
        Self {
            chip: header.chip,
            rom: rom.into(),
            ram: vec![0xFF; header.ram],
            clock: (header.clock && header.chip == Chip::Mbc3).then(Clock::default),
            enabled: false,
            bank: 1,
            high: 0,
            mode: false,
            written: false,
            rumble: false,
            has_rumble: header.rumble,
            extra: Extra::new(header),
            light: [false; 2],
            many: Many::default(),
        }
    }

    /// The ROM as it is, without any code.
    pub fn restore(&mut self, rom: &[u8]) {
        if self.rom[..rom.len()] != *rom {
            let mut whole = self.rom.to_vec();
            whole[..rom.len()].copy_from_slice(rom);
            self.rom = whole.into();
        }
    }

    /// With what codes change in it.
    pub fn patch(&mut self, codes: &[Code]) {
        let mut rom = None;
        for c in codes {
            let Code::Rom { at, value, old } = *c else { continue };
            let rom = rom.get_or_insert_with(|| self.rom.to_vec());
            let first = usize::from(at & 0x3FFF);
            // (Below 4000 the first bank shows.)
            let banks = if at < 0x4000 { 0..1 } else { 1..rom.len() / ROM_BANK };
            for bank in banks {
                let b = &mut rom[bank * ROM_BANK + first];
                if old.is_none_or(|o| o == *b) {
                    *b = value;
                }
            }
        }
        if let Some(rom) = rom {
            self.rom = rom.into();
        }
    }

    pub fn rom(&self) -> &std::sync::Arc<[u8]> {
        &self.rom
    }

    /// The same ROM as `other`: a state's cartridge comes without.
    pub fn take_rom(&mut self, other: &Self) -> bool {
        self.rom = other.rom.clone();
        self.chip == other.chip && self.ram.len() == other.ram.len() && self.clock.is_some() == other.clock.is_some()
    }

    pub fn read_rom(&self, at: u16) -> u8 {
        let high = at >= 0x4000;
        let bank = match self.chip {
            Chip::None => usize::from(high),
            Chip::Mbc1 | Chip::Mbc1Many => {
                let shift = if self.chip == Chip::Mbc1 { 5 } else { 4 };
                let upper = usize::from(self.high) << shift;
                if high {
                    upper | usize::from(self.bank) & ((1 << shift) - 1)
                } else if self.mode {
                    upper
                } else {
                    0
                }
            }
            Chip::Tama5 if high => match &self.extra {
                Extra::Tama5(c) => usize::from(c.bank()),
                _ => 1,
            },
            Chip::Mbc6 if high => {
                let Extra::Flash(f) = &self.extra else { return 0xFF };
                let (bank, flash) = f.banks[usize::from(at >> 13 & 1)];
                if flash {
                    return f.read(at);
                }
                return self.rom[(usize::from(bank) << 13 | usize::from(at & 0x1FFF)) & (self.rom.len() - 1)];
            }
            Chip::Mmm01 => {
                let m = &self.many;
                if m.chosen {
                    let low = self.bank as u8;
                    usize::from(match (high, low & !m.mask & 0x1F) {
                        (false, _) => low & m.mask,
                        (true, 0) => low | 1,
                        _ => low,
                    }) | usize::from(m.mid) << 5
                        | usize::from(m.high) << 7
                } else {
                    self.rom.len() / ROM_BANK - 2 + usize::from(high)
                }
            }
            _ if high => usize::from(self.bank),
            _ => 0,
        };
        self.rom[(bank * ROM_BANK + usize::from(at & 0x3FFF)) & (self.rom.len() - 1)]
    }

    pub fn write_rom(&mut self, at: u16, v: u8) {
        match self.chip {
            Chip::None => {}
            Chip::Mbc1 | Chip::Mbc1Many => match at >> 13 {
                0 => self.enabled = v & 0xF == 0xA,
                1 => self.bank = u16::from(v & 0x1F).max(1),
                2 => self.high = v & 3,
                _ => self.mode = v & 1 != 0,
            },
            Chip::Mbc2 => {
                if at < 0x4000 {
                    if at & 0x100 != 0 {
                        self.bank = u16::from(v & 0xF).max(1);
                    } else {
                        self.enabled = v & 0xF == 0xA;
                    }
                }
            }
            Chip::Mbc3 => match at >> 13 {
                0 => self.enabled = v & 0xF == 0xA,
                // (Seven bits; the Japanese Pokémon Crystal's has eight.)
                1 => {
                    let bits = if self.rom.len() > 128 * ROM_BANK { 0xFF } else { 0x7F };
                    self.bank = u16::from(v & bits).max(1);
                }
                2 => self.high = v,
                _ => {
                    if let Some(c) = &mut self.clock {
                        if c.latch == 0 && v == 1 {
                            c.latched = c.now;
                        }
                        c.latch = v;
                    }
                }
            },
            Chip::Mbc5 => match at >> 12 {
                0 | 1 => self.enabled = v == 0x0A,
                2 => self.bank = self.bank & 0x100 | u16::from(v),
                3 => self.bank = self.bank & 0xFF | u16::from(v & 1) << 8,
                4 | 5 => {
                    self.high = v & if self.has_rumble { 7 } else { 15 };
                    self.rumble = self.has_rumble && v & 8 != 0;
                }
                _ => {}
            },
            Chip::HuC3 => match at >> 13 {
                0 => {
                    if let Extra::HuC3(c) = &mut self.extra {
                        c.mode = v & 15;
                    }
                }
                1 => self.bank = u16::from(v & 0x7F),
                2 => self.high = v & 3,
                _ => {}
            },
            Chip::Mbc7 => match at >> 13 {
                0 => self.enabled = v == 0x0A,
                1 => self.bank = u16::from(v & 0x7F),
                2 => self.mode = v == 0x40,
                _ => {}
            },
            Chip::Camera => match at >> 13 {
                0 => self.enabled = v & 15 == 0x0A,
                1 => self.bank = u16::from(v & 0x3F),
                2 => self.high = v & 0x1F,
                _ => {}
            },
            Chip::Mbc6 => {
                if at < 0x400 {
                    self.enabled = v & 15 == 0x0A;
                } else if let Extra::Flash(f) = &mut self.extra {
                    if at < 0x4000 {
                        f.register(at, v);
                    } else if f.banks[usize::from(at >> 13 & 1)].1 && f.write(at, v) {
                        self.written = true;
                    }
                }
            }
            // (Its registers are at A000.)
            Chip::Tama5 => {}
            Chip::Mmm01 => self.write_many(at, v),
            Chip::HuC1 => match at >> 13 {
                // (0xE: the infrared port instead of the RAM.)
                0 => self.enabled = v & 0xF != 0xE,
                1 => self.bank = u16::from(v & 0x3F).max(1),
                2 => self.high = v & 3,
                _ => {}
            },
        }
    }

    fn write_many(&mut self, at: u16, v: u8) {
        let m = &mut self.many;
        match at >> 13 {
            0 => {
                self.enabled = v & 15 == 0x0A;
                if !m.chosen {
                    m.ram_mask = v >> 4 & 3;
                    m.chosen = v & 0x40 != 0;
                }
            }
            1 => {
                let kept = m.mask & 0x1F;
                self.bank = self.bank & u16::from(kept) | u16::from(v & 0x1F & !kept);
                if !m.chosen {
                    m.mid = v >> 5 & 3;
                }
            }
            2 => {
                self.high = self.high & m.ram_mask | v & 3 & !m.ram_mask;
                if !m.chosen {
                    m.ram_high = v >> 2 & 3;
                    m.high = v >> 4 & 3;
                    m.mode_locked = v & 0x40 != 0;
                }
            }
            _ => {
                if !m.mode_locked {
                    self.mode = v & 1 != 0;
                }
                if !m.chosen {
                    m.mask = v >> 1 & 0x1E;
                }
            }
        }
    }

    fn ram_at(&self, at: u16) -> Option<usize> {
        if self.ram.is_empty() {
            return None;
        }
        let bank = match self.chip {
            Chip::Mbc1 | Chip::Mbc1Many if !self.mode => 0,
            Chip::Mbc2 | Chip::None => 0,
            Chip::Mbc6 => {
                let Extra::Flash(f) = &self.extra else { return None };
                let bank = usize::from(f.ram_banks[usize::from(at >> 12 & 1)]);
                return Some((bank << 12 | usize::from(at & 0xFFF)) & (self.ram.len() - 1));
            }
            Chip::Mmm01 => {
                let low = if self.mode {
                    self.high
                } else {
                    self.high & self.many.ram_mask
                };
                usize::from(self.many.ram_high << 2 | low)
            }
            _ => usize::from(self.high),
        };
        Some((bank * RAM_BANK + usize::from(at & 0x1FFF)) & (self.ram.len() - 1))
    }

    pub fn read_ram(&self, at: u16) -> u8 {
        match &self.extra {
            Extra::None | Extra::Flash(_) => {}
            Extra::HuC3(c) => match c.mode {
                0 | 0xA => {}
                0xE => return 0xC0 | u8::from(self.light[1]),
                _ => return c.read(),
            },
            Extra::Tama5(c) => return c.read(at, &self.ram),
            Extra::Tilt(t) => {
                return if self.enabled && self.mode && at < 0xB000 {
                    t.read(at)
                } else {
                    0xFF
                };
            }
            Extra::Camera(c) => {
                if self.high & 0x10 != 0 {
                    return c.read(at);
                }
                // (Its RAM is read without being enabled.)
                return match self.ram_at(at) {
                    Some(i) if !c.is_busy() => self.ram[i],
                    _ => 0,
                };
            }
        }
        if !self.enabled && !matches!(self.chip, Chip::None | Chip::HuC3) {
            return if self.chip == Chip::HuC1 {
                0xC0 | u8::from(self.light[1])
            } else {
                0xFF
            };
        }
        if let (Chip::Mbc3, 8..) = (self.chip, self.high) {
            let reg = usize::from(self.high - 8);
            return self
                .clock
                .as_ref()
                .and_then(|c| c.latched.get(reg).copied())
                .unwrap_or(0xFF);
        }
        let Some(i) = self.ram_at(at) else { return 0xFF };
        // (MBC2's are half bytes.)
        self.ram[i] | if self.chip == Chip::Mbc2 { 0xF0 } else { 0 }
    }

    pub fn write_ram(&mut self, at: u16, v: u8) {
        match &mut self.extra {
            Extra::None | Extra::Flash(_) => {}
            Extra::HuC3(c) => match c.mode {
                0xA => {}
                0xE => {
                    self.light[0] = v & 1 != 0;
                    return;
                }
                _ => {
                    self.written |= c.write(v);
                    return;
                }
            },
            Extra::Tama5(c) => {
                self.written |= c.write(at, v, &mut self.ram);
                return;
            }
            Extra::Tilt(t) => {
                if self.enabled && self.mode && at < 0xB000 {
                    self.written |= t.write(at, v, &mut self.ram);
                }
                return;
            }
            Extra::Camera(c) => {
                if self.high & 0x10 != 0 {
                    c.write(at, v);
                    return;
                }
                if c.is_busy() {
                    return;
                }
            }
        }
        if !self.enabled && !matches!(self.chip, Chip::None | Chip::HuC3) {
            if self.chip == Chip::HuC1 {
                self.light[0] = v & 1 != 0;
            }
            return;
        }
        if let (Chip::Mbc3, 8..) = (self.chip, self.high) {
            let reg = usize::from(self.high - 8);
            if let Some(c) = &mut self.clock
                && reg < 5
            {
                c.now[reg] = v & Clock::MASK[reg];
                if reg == 0 {
                    c.clocks = 0;
                }
                self.written = true;
            }
            return;
        }
        if let Some(i) = self.ram_at(at)
            && self.ram[i] != v
        {
            self.ram[i] = v;
            self.written = true;
        }
    }

    pub fn pass(&mut self, clocks: u32) {
        if let Some(c) = &mut self.clock {
            c.pass(clocks);
        }
        if !matches!(self.extra, Extra::None) {
            self.extra.pass(clocks, &mut self.ram);
        }
    }

    /// How the console is held, in 1/256ths of the earth's pull: to the left
    /// and up.
    pub fn set_tilt(&mut self, held: [i16; 2]) {
        if let Extra::Tilt(t) = &mut self.extra {
            t.held = held;
        }
    }

    /// What is before the camera: 128 by 112, from black to white.
    pub fn set_view(&mut self, view: &[u8]) {
        debug_assert_eq!(view.len(), SEEN);
        if let Extra::Camera(c) = &mut self.extra {
            c.look(view);
        }
    }

    pub fn hold_clock(&mut self, held: bool) {
        if let Some(c) = &mut self.clock {
            c.held = held;
        }
        self.extra.hold(held);
    }

    pub fn skip_clock(&mut self, seconds: u64) {
        if let Some(c) = &mut self.clock {
            c.skip(seconds);
        }
        self.extra.skip(seconds);
    }

    /// Of its battery's data, without an MBC3's clock.
    pub fn kept_size(&self) -> usize {
        self.ram.len() + self.extra.battery_size()
    }

    /// The battery's data as other emulators keep it: the RAM, then the
    /// clock's registers and the time (`now`, Unix seconds).
    pub fn battery(&self, now: u64) -> Vec<u8> {
        let mut out = self.ram.clone();
        if let Some(c) = &self.clock {
            for v in c.now.iter().chain(&c.latched) {
                out.extend(u32::from(*v).to_le_bytes());
            }
            out.extend(now.to_le_bytes());
        }
        out.extend(self.extra.battery(now));
        out
    }

    /// Reads it back, with the time gone by since.
    pub fn set_battery(&mut self, data: &[u8], now: u64) -> Result<(), Error> {
        let n = self.ram.len();
        // (Some emulators keep more than there is, or the time in 4 bytes.)
        if data.len() < n || data.len() > n.max(0x2_0000).max(self.kept_size()) + 48 {
            return Err(Error::BadBattery);
        }
        self.ram.copy_from_slice(&data[..n]);
        if let Some(c) = &mut self.clock
            && let Some(kept) = data.get(n..n + 44)
        {
            for (k, v) in kept[..40].as_chunks::<4>().0.iter().enumerate() {
                let to = if k < 5 { &mut c.now } else { &mut c.latched };
                to[k % 5] = v[0] & Clock::MASK[k % 5];
            }
            let mut time = [0; 8];
            let long = data.get(n + 40..n + 48).unwrap_or(&kept[40..]);
            time[..long.len()].copy_from_slice(long);
            c.skip(now.saturating_sub(u64::from_le_bytes(time)));
        }
        self.extra.set_battery(&data[n..], now);
        self.written = false;
        Ok(())
    }
}
