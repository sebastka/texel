//! Cartridges: their header, the chips that give the console more memory
//! than it can address, and what their battery keeps.

use serde::{Deserialize, Serialize};

use crate::Error;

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
        let kind = rom[0x147];
        let (chip, battery) = match kind {
            0x00 => (Chip::None, false),
            0x08 | 0x09 => (Chip::None, kind == 9),
            0x01..=0x03 => (Chip::Mbc1, kind == 3),
            0x05 | 0x06 => (Chip::Mbc2, kind == 6),
            0x0F..=0x13 => (Chip::Mbc3, !matches!(kind, 0x11 | 0x12)),
            0x19..=0x1E => (Chip::Mbc5, matches!(kind, 0x1B | 0x1E)),
            0xFF => (Chip::HuC1, true),
            other => return Err(Error::Chip(chip_name(other))),
        };
        let logo_at = |at: usize| rom.get(at + 0x104..at + 0x134) == Some(&LOGO[..]);
        let chip = if chip == Chip::Mbc1 && rom.len() == 1 << 20 && (1..4).any(|k| logo_at(k << 18)) {
            Chip::Mbc1Many
        } else {
            chip
        };
        let chip = match chip {
            // Prototypes whose header was not filled in.
            Chip::None if rom.len() > 2 * ROM_BANK => Chip::Mbc1,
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
            clock: matches!(kind, 0x0F | 0x10),
            rumble: matches!(kind, 0x1C..=0x1E),
            cgb,
            cgb_only: rom[0x143] & 0xC0 == 0xC0,
            sgb: rom[0x146] == 3 && rom[0x14B] == 0x33,
            ram,
        })
    }
}

fn chip_name(kind: u8) -> &'static str {
    match kind {
        0x0B..=0x0D => "MMM01",
        0x15..=0x17 => "MBC4",
        0x20 => "MBC6",
        0x22 => "MBC7",
        0xFC => "Game Boy Camera",
        0xFD => "TAMA5",
        0xFE => "HuC3",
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
            clock: header.clock.then(Clock::default),
            enabled: false,
            bank: 1,
            high: 0,
            mode: false,
            written: false,
            rumble: false,
            has_rumble: header.rumble,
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
            Chip::HuC1 => match at >> 13 {
                // (0xE: the infrared port instead of the RAM.)
                0 => self.enabled = v & 0xF != 0xE,
                1 => self.bank = u16::from(v & 0x3F).max(1),
                2 => self.high = v & 3,
                _ => {}
            },
        }
    }

    fn ram_at(&self, at: u16) -> Option<usize> {
        if self.ram.is_empty() {
            return None;
        }
        let bank = match self.chip {
            Chip::Mbc1 | Chip::Mbc1Many if !self.mode => 0,
            Chip::Mbc2 | Chip::None => 0,
            _ => usize::from(self.high),
        };
        Some((bank * RAM_BANK + usize::from(at & 0x1FFF)) & (self.ram.len() - 1))
    }

    pub fn read_ram(&self, at: u16) -> u8 {
        if !self.enabled && self.chip != Chip::None {
            return if self.chip == Chip::HuC1 { 0xC0 } else { 0xFF };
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
        if !self.enabled && self.chip != Chip::None {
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
    }

    pub fn hold_clock(&mut self, held: bool) {
        if let Some(c) = &mut self.clock {
            c.held = held;
        }
    }

    pub fn skip_clock(&mut self, seconds: u64) {
        if let Some(c) = &mut self.clock {
            c.skip(seconds);
        }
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
        out
    }

    /// Reads it back, with the time gone by since.
    pub fn set_battery(&mut self, data: &[u8], now: u64) -> Result<(), Error> {
        let n = self.ram.len();
        // (Some emulators keep more than there is, or the time in 4 bytes.)
        if data.len() < n || data.len() > n.max(0x2_0000) + 48 {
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
        self.written = false;
        Ok(())
    }
}
