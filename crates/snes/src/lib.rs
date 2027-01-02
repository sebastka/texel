//! The Super Nintendo Entertainment System, and the Super Famicom.
//!
//! [`System`] is the whole console with its cartridge: call
//! [`System::run_frame`] once per video frame. It has no I/O of its own:
//! frames, sound and the battery's data go in and out through its methods.

mod apu;
mod bus;
mod bytes;
mod cart;
pub mod codes;
mod cpu;
mod dsp;
pub mod games;
mod pads;
mod ppu;
mod resample;
#[cfg(test)]
mod steps;

pub use cart::{Extra, Header, Layout};
pub use pads::{Device, Gun, Mouse, PADS, button};

use bus::Bus;
use cart::Cart;
use codes::Code;
use cpu::Cpu;

/// Audio output rate, stereo.
pub const AUDIO_RATE: u32 = 44_100;

const STATE_MAGIC: &[u8; 8] = b"TEXLSNES";
/// States of other versions are refused.
const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotARom,
    /// The cartridge's chip has a program of its own, which is not here.
    NoProgram(Extra),
    BadBattery,
    BadState(String),
    /// The state is of another game, or of a console of another region.
    StateMismatch,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARom => f.write_str("not a Super Nintendo ROM: nothing in it looks like a cartridge's header"),
            Self::NoProgram(chip) => write!(
                f,
                "this cartridge has a chip with a program of its own, which is not in the game's file: it is needed too ({}, in No-Intro's names)",
                chip.program().unwrap_or("its chip's")
            ),
            Self::BadBattery => f.write_str("this save is not of this cartridge: its size differs"),
            Self::BadState(why) => write!(f, "unusable save state: {why}"),
            Self::StateMismatch => f.write_str("this save state is of another game, or another version of it"),
        }
    }
}

impl std::error::Error for Error {}

/// Which console: they differ in speed, and in the lines of their picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Region {
    /// America and Japan.
    Ntsc,
    /// Europe and Australia.
    Pal,
}

impl Region {
    /// The clocks everything is counted in, a second.
    pub fn clock(self) -> u32 {
        match self {
            Self::Ntsc => 21_477_272,
            Self::Pal => 21_281_370,
        }
    }

    /// Frames a second.
    pub fn rate(self) -> f64 {
        match self {
            Self::Ntsc => 60.0988,
            Self::Pal => 50.007,
        }
    }

    /// From the countries in a file's name, as collectors write them. (Not
    /// "World": the German Secret of Mana of a later collection is one.)
    pub fn from_name(name: &str) -> Option<Self> {
        let names = [
            (Self::Ntsc, &["USA", "Japan", "Korea", "Brazil", "Canada", "Taiwan"][..]),
            (
                Self::Pal,
                &[
                    "Europe",
                    "Australia",
                    "Germany",
                    "France",
                    "Spain",
                    "Italy",
                    "Sweden",
                    "Scandinavia",
                    "Netherlands",
                    "United Kingdom",
                    "UK",
                    "Denmark",
                    "Norway",
                    "Finland",
                ],
            ),
        ];
        // (Sold anew as downloads, where a Japanese cartridge may be for
        // Europe: as the header says.)
        if name.contains("Virtual Console") {
            return None;
        }
        // In the parentheses, the first that names a country decides.
        name.split('(').skip(1).find_map(|part| {
            let inside = part.split(')').next().unwrap_or_default();
            let words: Vec<&str> = inside.split(',').map(str::trim).collect();
            names
                .iter()
                .find(|(_, all)| words.iter().any(|w| all.contains(w)))
                .map(|(region, _)| *region)
        })
    }
}

#[derive(serde::Serialize)]
struct StateRef<'a> {
    region: Region,
    rom: u64,
    cpu: &'a Cpu,
    bus: &'a Bus,
}

#[derive(serde::Deserialize)]
struct State {
    region: Region,
    rom: u64,
    cpu: Cpu,
    bus: Bus,
}

pub struct System {
    region: Region,
    header: Header,
    cpu: Cpu,
    bus: Bus,
    /// Of the ROM, for save states to be told apart.
    rom_hash: u64,
    rom: std::sync::Arc<[u8]>,
    codes: Vec<Code>,
}

/// The program a game's chip needs, when its file does not have it: what
/// No-Intro calls it. (The DSP-1 and the DSP-2 do without.)
pub fn program_needed(rom: &[u8]) -> Option<&'static str> {
    let header = Header::read(rom).ok()?;
    header.extra.program().filter(|_| header.program.is_none())
}

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

impl System {
    /// `region`: the console to play on; without one, the header's.
    /// `program`: its chip's, where it has one of its own
    /// (`program_needed`); empty: a state is to bring it.
    pub fn new(rom: &[u8], region: Option<Region>, program: Option<&[u8]>) -> Result<Self, Error> {
        let header = Header::read(rom)?;
        let region = region.unwrap_or(header.region);
        let mut system = Self {
            region,
            cpu: Cpu::default(),
            bus: Bus::new(region, Cart::new(rom, &header, program, region.clock())?),
            codes: Vec::new(),
            rom_hash: fnv1a(cart::strip(rom)),
            rom: rom.into(),
            header,
        };
        system.cpu.reset(&mut system.bus);
        Ok(system)
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn region(&self) -> Region {
        self.region
    }

    /// Frames a second.
    pub fn rate(&self) -> f64 {
        self.region.rate()
    }

    /// Off and on again: the battery's data, and what is plugged in, stay.
    pub fn reset(&mut self) {
        let program = self.bus.cart.program();
        let Ok(mut cart) = Cart::new(&self.rom, &self.header, program, self.region.clock()) else {
            return;
        };
        cart.set_clock(self.bus.cart.clock(self.bus.clock), 0);
        if self.has_battery() {
            _ = cart.set_battery(&self.bus.cart.battery());
        }
        cart.written = self.bus.cart.written;
        let mut bus = Bus::new(self.region, cart);
        bus.pads = std::mem::take(&mut self.bus.pads);
        bus.apu.take_output(&mut self.bus.apu);
        self.bus = bus;
        self.cpu = Cpu::default();
        self.patch();
        self.cpu.reset(&mut self.bus);
    }

    /// Whether its cartridge has a clock.
    pub fn has_clock(&self) -> bool {
        self.bus.cart.has_clock()
    }

    /// The time where the player is, in seconds since 1970: the cartridge's
    /// clock shows it, and goes on by itself.
    pub fn set_clock(&mut self, local: i64) {
        self.bus.cart.set_clock(local, self.bus.clock);
    }

    /// What that clock shows, unless the game set another time.
    pub fn clock(&mut self) -> i64 {
        self.bus.cart.clock(self.bus.clock)
    }

    /// Runs until the next picture.
    pub fn run_frame(&mut self) {
        while !self.run_step() {}
    }

    /// Runs an instruction. True: a frame ended.
    #[inline]
    pub fn run_step(&mut self) -> bool {
        self.cpu.step(&mut self.bus);
        if self.bus.cart.runs() {
            self.bus.run_chip();
        }
        if !self.bus.done {
            return false;
        }
        self.bus.done = false;
        for c in &self.codes {
            self.bus.poke(c.at, c.value);
        }
        true
    }

    /// Cheat codes, from now on. They are not part of a state.
    pub fn set_codes(&mut self, codes: Vec<Code>) {
        self.codes = codes;
        self.patch();
    }

    fn patch(&mut self) {
        self.bus.patch(self.codes.iter().map(|c| (c.at, c.value)));
    }

    /// The buttons held (`button`) on a controller: the second port's first
    /// is 1, and up to 4 come with a multitap.
    pub fn set_buttons(&mut self, pad: usize, pressed: u16) {
        if let Some(held) = self.bus.pads.held.get_mut(pad) {
            *held = pressed;
        }
    }

    /// Plugs something into a port (0 or 1).
    pub fn plug(&mut self, port: usize, device: Device) {
        self.bus.pads.plug(port, device);
    }

    pub fn plugged(&self, port: usize) -> Device {
        self.bus.pads.plugged(port)
    }

    /// The mouse in a port: what it moved adds up until the next frame.
    pub fn move_mouse(&mut self, port: usize, mouse: Mouse) {
        if let Some(m) = self.bus.pads.mice.get_mut(port) {
            m.right = m.right.saturating_add(mouse.right);
            m.down = m.down.saturating_add(mouse.down);
            m.buttons = mouse.buttons;
        }
    }

    pub fn set_gun(&mut self, k: usize, gun: Gun) {
        if let Some(g) = self.bus.pads.guns.get_mut(k) {
            *g = gun;
        }
    }

    /// The last picture's width and height: 256 by 224 or 239, or twice
    /// both where the game shows finer dots.
    pub fn size(&self) -> (usize, usize) {
        self.bus.ppu.frame.size
    }

    /// The last picture, RGBA.
    pub fn frame(&self) -> Vec<u8> {
        self.bus.ppu.frame.pixels()
    }

    /// The samples made since the last call, left and right in turn.
    pub fn take_audio(&mut self) -> Vec<i16> {
        self.bus.apu.take_audio()
    }

    /// Whether the cartridge keeps anything with the console off.
    pub fn has_battery(&self) -> bool {
        self.header.battery
    }

    /// The battery's data. It counts as kept then.
    pub fn battery(&mut self) -> Vec<u8> {
        self.bus.cart.written = false;
        self.bus.cart.battery()
    }

    /// Whether it changed since it was last asked for.
    pub fn battery_written(&self) -> bool {
        self.has_battery() && self.bus.cart.written
    }

    /// Whether it changed since this was last asked.
    pub fn take_battery_written(&mut self) -> bool {
        let written = self.battery_written();
        self.bus.cart.written = false;
        written
    }

    pub fn battery_size(&self) -> usize {
        if self.has_battery() {
            self.bus.cart.battery_size()
        } else {
            0
        }
    }

    /// Whether a file of `len` bytes may be one of this cartridge's.
    pub fn is_battery_size(&self, len: usize) -> bool {
        self.has_battery() && len == self.battery_size()
    }

    pub fn set_battery(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.is_battery_size(data.len()) && self.bus.cart.set_battery(data) {
            Ok(())
        } else {
            Err(Error::BadBattery)
        }
    }

    pub fn save_state(&self) -> Vec<u8> {
        let mut out = STATE_MAGIC.to_vec();
        out.extend(STATE_VERSION.to_le_bytes());
        let state = StateRef {
            region: self.region,
            rom: self.rom_hash,
            cpu: &self.cpu,
            bus: &self.bus,
        };
        postcard::to_extend(&state, out).unwrap_or_default()
    }

    /// One of the same game, on the same console.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(rest) = data.strip_prefix(STATE_MAGIC) else {
            return Err(Error::BadState("not one of a Super Nintendo".to_owned()));
        };
        let Some((version, rest)) = rest.split_first_chunk::<4>() else {
            return Err(Error::BadState("cut short".to_owned()));
        };
        let version = u32::from_le_bytes(*version);
        if version != STATE_VERSION {
            return Err(Error::BadState(format!("format {version}, not {STATE_VERSION}")));
        }
        let mut state: State = postcard::from_bytes(rest).map_err(|e| Error::BadState(e.to_string()))?;
        if state.rom != self.rom_hash || state.region != self.region {
            return Err(Error::StateMismatch);
        }
        if !state.bus.is_whole(self.region) || !state.bus.cart.take_roms(&self.bus.cart) {
            return Err(Error::BadState("damaged".to_owned()));
        }
        state.bus.apu.take_output(&mut self.bus.apu);
        state.bus.ppu.frame = std::mem::take(&mut self.bus.ppu.frame);
        state.bus.settle();
        state.bus.cart.written = true;
        (self.cpu, self.bus) = (state.cpu, state.bus);
        Ok(())
    }

    /// Of the whole machine, for two to be compared.
    pub fn state_checksum(&self) -> u32 {
        let h = fnv1a(&self.save_state());
        (h ^ h >> 32) as u32
    }

    /// For tools: whether the game read a mouse on either port, and a
    /// multitap's second half, plugged in there.
    pub fn debug_asked(&self) -> [bool; 3] {
        self.bus.pads.asked
    }

    /// Whether the processor was told to stop: only a reset helps.
    pub fn is_locked(&self) -> bool {
        self.cpu.is_stopped()
    }

    /// Bank and address of the next instruction, and the sound's.
    pub fn debug_pc(&self) -> (u32, u16) {
        (
            u32::from(self.cpu.pb) << 16 | u32::from(self.cpu.pc),
            self.bus.apu.debug_pc(),
        )
    }

    /// For tools: the processor's registers, and the interrupts'.
    pub fn debug_line(&self) -> String {
        let c = &self.cpu;
        format!(
            "{:02X}:{:04X} a {:04X} x {:04X} y {:04X} s {:04X} d {:04X} db {:02X} p {:02X}{} {}",
            c.pb,
            c.pc,
            c.a,
            c.x,
            c.y,
            c.s,
            c.d,
            c.db,
            c.p,
            if c.e { " e" } else { "" },
            self.bus.debug_line(),
        )
    }

    /// For tests and tools: memory, without touching anything.
    pub fn debug_read(&self, at: u32) -> u8 {
        self.bus.peek(at)
    }

    /// For tools: the sound processor's memory.
    pub fn debug_sound(&self, at: u16) -> u8 {
        self.bus.apu.debug_read(at)
    }

    /// For tests and tools: the picture's memory.
    pub fn debug_picture(&self, at: u16) -> u8 {
        self.bus.ppu.debug_vram(at)
    }
}

#[cfg(test)]
mod tests {
    use super::Region;

    #[test]
    fn regions_by_name() {
        for (name, region) in [
            ("Game (Europe) (Rev 1).sfc", Some(Region::Pal)),
            ("Game (USA, Europe).sfc", Some(Region::Ntsc)),
            ("Game (Japan) (En).sfc", Some(Region::Ntsc)),
            ("Game (World).sfc", None),
            ("Game (Europe) (Ja) (Virtual Console).sfc", None),
            ("game.sfc", None),
        ] {
            assert_eq!(Region::from_name(name), region, "{name}");
        }
    }
}
