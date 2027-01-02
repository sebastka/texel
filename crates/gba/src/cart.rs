//! Cartridges: their header, their ROM, and the chips some have besides.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::backup::{Backup, Save};
use crate::clock::Clock;
use crate::eye::Eye;

/// The most ROM the console can address.
const WINDOW: usize = 0x200_0000;

/// A chip that measures something of the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sensor {
    /// How the console is held: two axes.
    Tilt,
    /// How fast it is turned.
    Gyro,
    /// The sun.
    Light,
    /// The dot codes of cards.
    Cards,
}

/// What a cartridge says of itself, and what it is found to have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub title: String,
    /// Four letters and digits: the kind, the game, the region.
    pub code: String,
    pub maker: String,
    pub version: u8,
    pub save: Save,
    pub clock: bool,
    pub rumble: bool,
    pub sensor: Option<Sensor>,
    /// The Classic NES series, whose ROM repeats through the whole window.
    pub repeats: bool,
}

/// A film's cartridge: larger than the window, seen through a movable part.
const FILM: u8 = b'M';

impl Header {
    /// No cartridge's.
    pub fn none() -> Self {
        Self {
            title: String::new(),
            code: String::new(),
            maker: String::new(),
            version: 0,
            save: Save::None,
            clock: false,
            rumble: false,
            sensor: None,
            repeats: false,
        }
    }

    pub fn read(rom: &[u8]) -> Result<Self, Error> {
        if rom.len() < 0xC0 {
            return Err(Error::NotARom);
        }
        // (The console does not start without it; and nothing else tells a
        // ROM from any other file.)
        if rom[0xB2] != 0x96 {
            return Err(Error::NotARom);
        }
        let text = |from: usize, to: usize| {
            rom[from..to]
                .iter()
                .take_while(|c| **c != 0)
                .map(|&c| if c.is_ascii_graphic() { char::from(c) } else { ' ' })
                .collect::<String>()
                .trim()
                .to_owned()
        };
        let code = text(0xAC, 0xB0);
        if rom.len() > WINDOW && rom[0xAC] != FILM {
            return Err(Error::Board("more than 32 MiB of ROM"));
        }
        if rom.len() > 2 * WINDOW {
            return Err(Error::NotARom);
        }
        let game = code.get(..3).unwrap_or_default();
        let (found, clock) = libraries(rom);
        let save = match game {
            // They have the library and no chip, and look for one that is
            // not theirs: Iridion II, Stuart Little 2, Top Gun.
            "AI2" | "ASL" | "A2Y" => Save::None,
            _ => found,
        };
        Ok(Self {
            title: text(0xA0, 0xAC),
            maker: text(0xB0, 0xB2),
            version: rom[0xBC],
            save,
            clock,
            // (WarioWare: Twisted!, Drill Dozer.)
            rumble: matches!(game, "RZW" | "V49"),
            sensor: match game {
                "RZW" => Some(Sensor::Gyro),
                // Yoshi Topsy-Turvy, Koro Koro Puzzle.
                "KYG" | "KHP" => Some(Sensor::Tilt),
                // The three Boktai.
                "U3I" | "U32" | "U33" => Some(Sensor::Light),
                // The e-Reader, and Japan's first one.
                "PSA" | "PEA" => Some(Sensor::Cards),
                _ => None,
            },
            repeats: game.starts_with('F') && rom.len() <= 0x40_0000,
            code,
        })
    }
}

/// The save's kind and the clock, by the names Nintendo's libraries leave in
/// the ROM.
fn libraries(rom: &[u8]) -> (Save, bool) {
    let mut save = Save::None;
    let mut clock = false;
    let names: [(&[u8], Save); 6] = [
        (b"EEPROM_V", Save::Eeprom),
        (b"SRAM_V", Save::Sram),
        (b"SRAM_F_V", Save::Sram),
        (b"FLASH_V", Save::Flash),
        (b"FLASH512_V", Save::Flash),
        (b"FLASH1M_V", Save::FlashLarge),
    ];
    for at in (0..rom.len().saturating_sub(12)).step_by(4) {
        let here = &rom[at..];
        if !matches!(here[0], b'E' | b'S' | b'F') {
            continue;
        }
        if here.starts_with(b"SIIRTC_V") {
            clock = true;
        }
        if save == Save::None
            && let Some((_, kind)) = names.iter().find(|(name, _)| here.starts_with(name))
        {
            save = *kind;
        }
    }
    (save, clock)
}

/// Four wires at 80000C4h, to a clock, a sensor or a motor.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Wires {
    data: u8,
    /// Those the console drives.
    out: u8,
    readable: bool,
    /// The sun sensor's counter; the turning sensor's bits left.
    count: u16,
}

/// The sensors' inputs, as they were last set.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Inputs {
    pub tilt: [i16; 2],
    pub gyro: i16,
    pub light: u8,
}

/// A film's: which parts of 512 bytes are at the window's start.
#[derive(Clone, Serialize, Deserialize)]
struct Film {
    command: [u32; 4],
    parts: [u32; 16],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cart {
    #[serde(skip)]
    rom: Arc<[u8]>,
    repeats: bool,
    pub backup: Backup,
    clock: Option<Clock>,
    sensor: Option<Sensor>,
    has_rumble: bool,
    wires: Wires,
    /// Whether the wires are there at all.
    wired: bool,
    film: Option<Film>,
    pub inputs: Inputs,
    /// (Kept beside the state: see `Extra`.)
    #[serde(skip)]
    pub eye: Option<Eye>,
    /// The tilt as it was measured, and how far into asking for it.
    measured: [u16; 2],
    asked: u8,
}

impl Cart {
    pub fn new(rom: Arc<[u8]>, header: &Header) -> Self {
        let film = (rom.len() > WINDOW).then(|| {
            let mut parts = [0; 16];
            for (i, part) in parts.iter_mut().enumerate() {
                // 4 KiB from the start, then as much from 200h.
                *part = if i < 8 {
                    i as u32 * 0x200
                } else {
                    0x200 + (i as u32 - 8) * 0x200
                };
            }
            Film { command: [0; 4], parts }
        });
        let mut backup = Backup::new(header.save);
        let eye = (header.sensor == Some(Sensor::Cards)).then(Eye::default);
        if eye.is_some() {
            Eye::measure(&mut backup);
        }
        Self {
            repeats: header.repeats && rom.len().is_power_of_two(),
            rom,
            backup,
            eye,
            clock: header.clock.then(Clock::default),
            sensor: header.sensor,
            has_rumble: header.rumble,
            wires: Wires::default(),
            wired: header.clock
                || header.rumble
                || matches!(header.sensor, Some(Sensor::Gyro | Sensor::Light | Sensor::Cards)),
            film,
            inputs: Inputs::default(),
            measured: [0x3A0; 2],
            asked: 0,
        }
    }

    pub fn rom(&self) -> &Arc<[u8]> {
        &self.rom
    }

    /// Writes 16 bits of the ROM, and gives back those that were there.
    pub fn patch(&mut self, at: u32, v: u16) -> Option<u16> {
        let place = at as usize & !1..(at as usize & !1) + 2;
        let b = self.rom.get(place.clone())?;
        let was = u16::from_le_bytes([b[0], b[1]]);
        if was != v {
            Arc::make_mut(&mut self.rom)[place].copy_from_slice(&v.to_le_bytes());
        }
        Some(was)
    }

    /// The same ROM as `other`: a state's cartridge comes without.
    pub fn take_rom(&mut self, other: &Self, now: u64) -> bool {
        self.rom = other.rom.clone();
        self.backup.is_whole(&other.backup)
            && self.repeats == other.repeats
            && self.sensor == other.sensor
            && self.wired == other.wired
            && self.film.is_some() == other.film.is_some()
            && self.clock.is_some() == other.clock.is_some()
            && self.clock.as_ref().is_none_or(|c| c.is_whole(now))
    }

    /// Where an address is in the ROM.
    #[inline(always)]
    fn place(&self, at: u32) -> usize {
        let at = at as usize & (WINDOW - 1);
        if self.repeats {
            at & (self.rom.len() - 1)
        } else if let Some(film) = &self.film {
            film.place(at)
        } else {
            at
        }
    }

    #[inline(always)]
    pub fn read16(&self, at: u32) -> u32 {
        let i = self.place(at & !1);
        match self.rom.get(i..i + 2) {
            Some(b) => u32::from(u16::from_le_bytes([b[0], b[1]])),
            // The address is still on the wires they share.
            None => at >> 1 & 0xFFFF,
        }
    }

    #[inline(always)]
    pub fn read32(&self, at: u32) -> u32 {
        let i = self.place(at & !3);
        match self.rom.get(i..i + 4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => self.read16(at & !3) | self.read16(at & !3 | 2) << 16,
        }
    }

    /// Whether reading here is not reading the ROM.
    #[inline(always)]
    pub fn is_wired(&self, at: u32) -> bool {
        self.wired && (at & 0x01FF_FFF0 == 0xC0 || Eye::is_at(at) && self.eye.is_some())
    }

    pub fn read_wires(&mut self, at: u32) -> u32 {
        if let Some(eye) = self.eye.as_ref().filter(|_| Eye::is_at(at)) {
            return u32::from(eye.read(at));
        }
        if !self.wires.readable {
            return self.read16(at);
        }
        match at & 0xE {
            4 => u32::from(self.wires.data & self.wires.out | self.answer() & !self.wires.out) & 15,
            6 => u32::from(self.wires.out),
            8 => 1,
            _ => self.read16(at),
        }
    }

    /// What the chips put on their wires.
    fn answer(&self) -> u8 {
        let mut v = 0;
        if let Some(c) = &self.clock {
            v |= u8::from(c.read()) << 1;
        }
        match self.sensor {
            // The counter went past what the sun gives.
            Some(Sensor::Light) => {
                v |= u8::from(self.wires.count & 0xFF > 0xE8 - u16::from(self.inputs.light) * 0xC0 / 255) << 3;
            }
            Some(Sensor::Gyro) => v |= (self.wires.count >> 15 & 1) as u8 * 4,
            _ => {}
        }
        v
    }

    /// Whether the cartridge's ROM area takes writes.
    #[inline(always)]
    pub fn takes_writes(&self) -> bool {
        self.wired || self.film.is_some()
    }

    pub fn write_rom(&mut self, at: u32, v: u16, now: u64) {
        if let Some(film) = &mut self.film {
            film.write(at, v, self.rom.len() as u32);
        }
        if let Some(eye) = self.eye.as_mut().filter(|_| Eye::is_at(at)) {
            eye.write(at, v);
        }
        if !self.wired || at & 0x01FF_FFF0 != 0xC0 {
            return;
        }
        match at & 0xE {
            4 => {
                let before = self.wires.data;
                self.wires.data = self.wires.data & !self.wires.out | v as u8 & self.wires.out;
                self.wires_changed(before, now);
            }
            6 => self.wires.out = v as u8 & 15,
            8 => self.wires.readable = v & 1 != 0,
            _ => {}
        }
    }

    fn wires_changed(&mut self, before: u8, now: u64) {
        let data = self.wires.data;
        let rises = !before & data;
        if let Some(c) = &mut self.clock {
            c.write(data & 7, now);
        }
        match self.sensor {
            Some(Sensor::Light) => {
                if data & 2 != 0 {
                    self.wires.count = 0;
                } else if rises & 1 != 0 {
                    self.wires.count = self.wires.count.wrapping_add(1);
                }
            }
            Some(Sensor::Gyro) => {
                if data & 1 != 0 {
                    // 12 bits after four of nothing.
                    self.wires.count = (0x6C0 + i32::from(self.inputs.gyro) * 0x300 / 32_768) as u16 & 0xFFF;
                } else if before & !data & 2 != 0 {
                    self.wires.count <<= 1;
                }
            }
            _ => {}
        }
    }

    pub fn rumble(&self) -> bool {
        self.has_rumble && self.wires.data & self.wires.out & 8 != 0
    }

    /// The bus' 8 bits at E000000h.
    pub fn read_save(&self, at: u32) -> u8 {
        if self.sensor == Some(Sensor::Tilt) {
            return match at >> 8 & 0xFF {
                0x82 => self.measured[0] as u8,
                // (Always ready.)
                0x83 => 0x80 | (self.measured[0] >> 8) as u8,
                0x84 => self.measured[1] as u8,
                0x85 => (self.measured[1] >> 8) as u8,
                _ => 0xFF,
            };
        }
        let seen = self.eye.as_ref().and_then(|e| e.read8(at));
        seen.unwrap_or_else(|| self.backup.read(at))
    }

    pub fn write_save(&mut self, at: u32, v: u8) {
        if self.sensor == Some(Sensor::Tilt) {
            match (at >> 8 & 0xFF, v) {
                (0x80, 0x55) => self.asked = 1,
                (0x81, 0xAA) if self.asked == 1 => {
                    self.asked = 0;
                    self.measured = self
                        .inputs
                        .tilt
                        .map(|t| (0x3A0 + i32::from(t) * 0xE0 / 32_768) as u16 & 0xFFF);
                }
                _ => {}
            }
            return;
        }
        if !self.eye.as_mut().is_some_and(|e| e.write8(at, v)) {
            self.backup.write(at, v);
        }
    }

    /// Whether an address of the ROM's last third is the EEPROM's.
    #[inline(always)]
    pub fn is_eeprom(&self, at: u32) -> bool {
        self.backup.kind() == Save::Eeprom
            && at >> 24 & 0xF == 0xD
            && (self.rom.len() <= 0x100_0000 || at & 0x00FF_FFFF >= 0x00FF_FF00)
    }

    pub fn clock(&mut self) -> Option<&mut Clock> {
        self.clock.as_mut()
    }
}

impl Film {
    fn place(&self, at: usize) -> usize {
        // (What is past the movable part is not known to be read.)
        if at < 0x2000 {
            self.parts[at >> 9] as usize + (at & 0x1FF)
        } else {
            at
        }
    }

    /// Registers from 8800100h: a command, where from, where to, how much.
    fn write(&mut self, at: u32, v: u16, size: u32) {
        let at = at & 0x01FF_FFFF;
        if !(0x80_0100..0x80_0110).contains(&at) {
            return;
        }
        let reg = &mut self.command[at as usize >> 2 & 3];
        *reg = if at & 2 == 0 {
            *reg & 0xFFFF_0000 | u32::from(v)
        } else {
            *reg & 0xFFFF | u32::from(v) << 16
        };
        // (A command is whole with its first half.)
        if at & 0xF != 0 || ![0x01, 0x11].contains(&v) {
            return;
        }
        let [_, from, to, parts] = self.command;
        let first = to >> 9;
        if to & 0x1FF != 0 || first >= 16 || first + parts > 16 {
            return;
        }
        for i in 0..parts {
            self.parts[(first + i) as usize] = (from & 0x3FF_FFFF & !0x1FF).wrapping_add(i * 0x200) % size;
        }
    }
}
