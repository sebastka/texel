//! The Nintendo Entertainment System, and the Famicom.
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
mod pads;
mod palette;
mod ppu;
mod synth;

pub use cart::{Header, Mirroring};
pub use pads::{Zapper, button};

use bus::Bus;
use cart::Cart;
use codes::Code;
use cpu::Cpu;

/// Audio output rate, stereo.
pub const AUDIO_RATE: u32 = 44_100;
pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 240;
/// Lines at the top and at the bottom that televisions seldom showed, and
/// where some games leave what was not meant to be seen.
pub const OVERSCAN: usize = 8;

const STATE_MAGIC: &[u8; 8] = b"TEXELNES";
/// States of other versions are refused.
const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotARom,
    /// The cartridge's board is not emulated.
    Board(u16),
    BadBattery,
    BadState(String),
    /// The state is of another game, or of a console of another region.
    StateMismatch,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARom => f.write_str("not a NES ROM: it has no iNES header, or a damaged one"),
            Self::Board(n) => write!(f, "this cartridge has a board Texel does not emulate yet: mapper {n}"),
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
    /// The consoles sold in Russia and China: European pictures, games'
    /// speeds closer to the American.
    Dendy,
}

impl Region {
    /// The processor's cycles a second.
    pub fn clock(self) -> u32 {
        match self {
            Self::Ntsc => 1_789_773,
            Self::Pal => 1_662_607,
            Self::Dendy => 1_773_448,
        }
    }

    /// Frames a second.
    pub fn rate(self) -> f64 {
        match self {
            Self::Ntsc => 60.0988,
            Self::Pal => 50.007,
            Self::Dendy => 50.007,
        }
    }

    /// Of the sound's tables: Europe's differ.
    fn tables(self) -> usize {
        usize::from(self == Self::Pal)
    }

    /// From the countries in a file's name, as collectors write them.
    pub fn from_name(name: &str) -> Option<Self> {
        let names = [
            (Self::Ntsc, &["USA", "Japan", "World", "Korea", "Brazil", "Canada"][..]),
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
                    "Asia",
                ],
            ),
            (Self::Dendy, &["Russia"]),
        ];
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
    /// One of `WANT_NOISE`.
    noise: bool,
}

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// Games that stop when all of the console's RAM is 0 as they start, which a
/// real one's hardly ever is: by what their ROMs add up to.
const WANT_NOISE: &[u64] = &[
    // Minna no Taabou no Nakayoshi Daisakusen, the first version.
    0x9E97_E61B_6BD9_A008,
];

impl System {
    /// `region`: the console to play on; without one, the header's, or the
    /// American.
    pub fn new(rom: &[u8], region: Option<Region>) -> Result<Self, Error> {
        let header = Header::read(rom)?;
        let region = region.or(header.region).unwrap_or(Region::Ntsc);
        let bus = Bus::new(region, Cart::new(rom, &header)?);
        let mut system = Self {
            region,
            header,
            cpu: Cpu::default(),
            bus,
            codes: Vec::new(),
            noise: false,
            rom_hash: fnv1a(rom),
            rom: rom.into(),
        };
        system.noise = rom.get(16..).is_some_and(|r| WANT_NOISE.contains(&fnv1a(r)));
        system.turn_on();
        Ok(system)
    }

    /// The console a game is best played on: what its header says, or else
    /// its file's name.
    pub fn region_for(header: &Header, name: &str) -> Region {
        header
            .region
            .or_else(|| Region::from_name(name))
            .unwrap_or(Region::Ntsc)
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
        let Ok(mut cart) = Cart::new(&self.rom, &self.header) else {
            return;
        };
        if self.has_battery() {
            _ = cart.set_battery(&self.bus.cart.battery());
        }
        cart.written = self.bus.cart.written;
        let mut bus = Bus::new(self.region, cart);
        bus.pads = std::mem::take(&mut self.bus.pads);
        self.bus = bus;
        self.bus.cart.set_codes(&self.codes);
        self.cpu = Cpu::default();
        self.turn_on();
    }

    fn turn_on(&mut self) {
        if self.noise {
            self.bus.ram.fill(0xFF);
        }
        self.cpu.reset(&mut self.bus);
    }

    /// The console's reset button, which some cartridges count.
    pub fn press_reset(&mut self) {
        self.bus.reset();
        self.cpu.press_reset(&mut self.bus);
    }

    /// Runs until the next picture.
    pub fn run_frame(&mut self) {
        while !self.run_step() {}
    }

    /// Runs an instruction. True: a frame ended.
    pub fn run_step(&mut self) -> bool {
        self.cpu.step(&mut self.bus);
        if !self.bus.ppu.done {
            return false;
        }
        self.bus.ppu.done = false;
        self.bus.end_frame();
        for c in &self.codes {
            if let Code::Ram { at, value } = *c {
                self.bus.poke(at, value);
            }
        }
        true
    }

    /// Cheat codes, from now on. They are not part of a state.
    pub fn set_codes(&mut self, codes: Vec<Code>) {
        self.bus.cart.set_codes(&codes);
        self.codes = codes;
    }

    /// The buttons held (`button`) on a controller: the first is 0, and
    /// there are four with `plug_four`.
    pub fn set_buttons(&mut self, port: usize, pressed: u8) {
        if let Some(held) = self.bus.pads.held.get_mut(port) {
            *held = pressed;
        }
    }

    /// Plugs in the adapter for four controllers, or takes it away.
    pub fn plug_four(&mut self, on: bool) {
        self.bus.pads.four = on;
    }

    /// A light gun in the second port, in place of its controller; `None`:
    /// without.
    pub fn set_zapper(&mut self, gun: Option<Zapper>) {
        self.bus.pads.gun = gun;
    }

    /// Whether someone speaks into the Famicom's second controller.
    pub fn set_microphone(&mut self, on: bool) {
        self.bus.pads.voice = on;
    }

    /// Passes a card through the Datach's reader: the 8 or 13 digits under
    /// its bars. False: this is no such cartridge, or no such code.
    pub fn scan(&mut self, digits: &str) -> bool {
        let digits: Option<Vec<u8>> = digits.chars().map(|c| Some(c.to_digit(10)? as u8)).collect();
        digits.is_some_and(|d| self.bus.cart.scan(&d, self.bus.clock))
    }

    /// The last picture, RGBA, `WIDTH` by `HEIGHT`.
    pub fn frame(&self) -> Vec<u8> {
        let colours = palette::colours();
        let mut out = Vec::with_capacity(4 * WIDTH * HEIGHT);
        for &v in self.raw_frame() {
            let mut i = usize::from(v & 0x1FF);
            if self.region != Region::Ntsc {
                // (Red and green emphasis are the other way round there.)
                i = i & 0x13F | (i & 0x40) << 1 | (i & 0x80) >> 1;
            }
            let [r, g, b] = colours[i];
            out.extend([r, g, b, 0xFF]);
        }
        out
    }

    /// The picture's own values: colours from 0 to 63, emphasis from bit 6
    /// on (for tests).
    pub fn raw_frame(&self) -> &[u16] {
        &self.bus.ppu.frame.0
    }

    /// The samples made since the last call, left and right in turn.
    pub fn take_audio(&mut self) -> Vec<i16> {
        self.bus.apu.take_audio()
    }

    /// Whether the cartridge keeps anything with the console off.
    pub fn has_battery(&self) -> bool {
        self.bus.cart.battery_size() > 0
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
        self.bus.cart.battery_size()
    }

    /// Whether a file of `len` bytes may be one of this cartridge's.
    pub fn is_battery_size(&self, len: usize) -> bool {
        self.bus.cart.is_battery_size(len)
    }

    pub fn set_battery(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.bus.cart.set_battery(data) {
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
            return Err(Error::BadState("not one of a NES".to_owned()));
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
        if !state.bus.is_whole(self.region) || !state.bus.cart.take_roms(&mut self.bus.cart) {
            return Err(Error::BadState("damaged".to_owned()));
        }
        state.bus.apu.take_output(&mut self.bus.apu);
        state.bus.settle();
        state.bus.cart.written = true;
        (self.cpu, self.bus) = (state.cpu, state.bus);
        self.bus.cart.set_codes(&self.codes);
        Ok(())
    }

    /// Of the whole machine, for two to be compared.
    pub fn state_checksum(&self) -> u32 {
        let h = fnv1a(&self.save_state());
        (h ^ h >> 32) as u32
    }

    /// Whether the processor met an opcode that stops it: only a reset
    /// helps.
    pub fn is_locked(&self) -> bool {
        self.cpu.jammed
    }

    pub fn debug_pc(&self) -> u16 {
        self.cpu.pc
    }

    /// For tests and tools: memory, without touching anything.
    pub fn debug_read(&self, at: u16) -> u8 {
        self.bus.peek(at)
    }

    /// For tests and tools: the picture's memory.
    pub fn debug_picture(&self, at: u16) -> u8 {
        self.bus.cart.back(at & 0x3FFF)
    }

    /// For tests: where a program starts, in place of its own vector.
    pub fn debug_jump(&mut self, pc: u16) {
        self.cpu.pc = pc;
    }

    /// For tests: A, X, Y, S and P, then the cycles since the start.
    pub fn debug_registers(&self) -> ([u8; 5], u64) {
        let c = &self.cpu;
        ([c.a, c.x, c.y, c.s, c.p], self.bus.clock)
    }
}
