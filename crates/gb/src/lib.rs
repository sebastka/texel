//! The Game Boy and the Game Boy Color.
//!
//! [`System`] is the whole console with its cartridge: call
//! [`System::run_frame`] once per video frame. It has no I/O of its own:
//! frames, sound and the battery's data go in and out through its methods.

mod apu;
mod bus;
mod cart;
mod colours;
mod cpu;
mod ppu;
mod synth;
mod timer;

pub use bus::button;
pub use cart::{Chip, Header};

use bus::Bus;
use cart::Cart;
use cpu::Cpu;

/// Clocks a second, of the picture and the sound.
pub const CLOCK: u32 = 4_194_304;
/// Those of a frame, 154 lines of 456.
pub const FRAME: u32 = 70_224;
/// Audio output rate, stereo.
pub const AUDIO_RATE: u32 = 44_100;
pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 144;

const STATE_MAGIC: &[u8; 8] = b"TEXELGB\0";
/// States of other versions are refused.
const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotARom,
    /// The cartridge has a chip that is not emulated.
    Chip(&'static str),
    BadBoot,
    BadBattery,
    BadState(String),
    /// The state is of another game, or of the other console.
    StateMismatch,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARom => f.write_str("not a Game Boy ROM: it is too short to have a header"),
            Self::Chip(name) => write!(f, "this cartridge has a chip Texel does not emulate yet: {name}"),
            Self::BadBoot => f.write_str("a boot ROM is 256 bytes (Game Boy) or 2304 (Game Boy Color)"),
            Self::BadBattery => f.write_str("this save is not of this cartridge: its size differs"),
            Self::BadState(why) => write!(f, "unusable save state: {why}"),
            Self::StateMismatch => f.write_str("this save state is of another game, or another version of it"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Model {
    Dmg,
    Cgb,
}

#[derive(serde::Serialize)]
struct StateRef<'a> {
    model: Model,
    rom: u64,
    cpu: &'a Cpu,
    bus: &'a Bus,
}

#[derive(serde::Deserialize)]
struct State {
    model: Model,
    rom: u64,
    cpu: Cpu,
    bus: Bus,
}

pub struct System {
    model: Model,
    header: Header,
    cpu: Cpu,
    bus: Bus,
    boot: Option<Vec<u8>>,
    /// Of the ROM, for save states to be told apart.
    rom_hash: u64,
    /// The shades of the first Game Boy, as RGB: the background's, OBP0's
    /// and OBP1's.
    shades: [[[u8; 3]; 4]; 3],
    /// Colours as the Game Boy Color's screen shows them.
    corrected: bool,
}

/// The first Game Boy's green screen.
pub const GREENS: [[u8; 3]; 4] = [
    [0xC4, 0xCF, 0x6A],
    [0x8B, 0x9F, 0x47],
    [0x45, 0x66, 0x3A],
    [0x1D, 0x33, 0x2B],
];
pub const GREYS: [[u8; 3]; 4] = [[0xFF; 3], [0xAA; 3], [0x55; 3], [0; 3]];

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

impl System {
    /// `boot`: the console's own start (its boot ROM); without one, the
    /// game starts as it would after.
    pub fn new(rom: &[u8], model: Model, boot: Option<&[u8]>) -> Result<Self, Error> {
        let header = Header::read(rom)?;
        let size = match model {
            Model::Dmg => 0x100,
            Model::Cgb => 0x900,
        };
        if boot.is_some_and(|b| b.len() != size) {
            return Err(Error::BadBoot);
        }
        let cart = Cart::new(rom, &header);
        let mut system = Self {
            model,
            header,
            cpu: Cpu::default(),
            bus: Bus::new(model == Model::Cgb, cart),
            boot: boot.map(<[u8]>::to_vec),
            rom_hash: fnv1a(rom),
            shades: [GREENS; 3],
            corrected: true,
        };
        system.start();
        Ok(system)
    }

    /// The console a game is best played on.
    pub fn model_for(header: &Header) -> Model {
        if header.cgb { Model::Cgb } else { Model::Dmg }
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// Off and on again: the battery's data stays.
    pub fn reset(&mut self) {
        let mut cart = Cart::new(self.bus.cart.rom(), &self.header);
        let now = 0;
        _ = cart.set_battery(&self.bus.cart.battery(now), now);
        cart.written = self.bus.cart.written;
        self.bus = Bus::new(self.model == Model::Cgb, cart);
        self.cpu = Cpu::default();
        self.start();
    }

    fn start(&mut self) {
        if let Some(boot) = &self.boot {
            self.bus.boot.clone_from(boot);
            self.bus.booting = true;
            return;
        }
        let rom = self.bus.cart.rom().clone();
        let bus = &mut self.bus;
        // The registers and the sound as the boot ROMs leave them.
        bus.apu.after_boot();
        bus.ppu.bgp = 0xFC;
        bus.ppu.after_boot();
        bus.if_ = 1;
        self.cpu.sp = 0xFFFE;
        self.cpu.pc = 0x100;
        if self.model == Model::Dmg {
            self.cpu.a = 0x01;
            self.cpu.f = if rom[0x14D] == 0 { 0x80 } else { 0xB0 };
            for (i, v) in [0x0013, 0x00D8, 0x014D].into_iter().enumerate() {
                self.cpu.set_pair(i, v);
            }
            bus.timer.div = 0xABC8;
            draw_logo(&mut bus.ppu.vram, &rom);
            return;
        }
        (self.cpu.a, self.cpu.f) = (0x11, 0x80);
        bus.timer.div = 0x2674;
        if self.header.cgb {
            for (i, v) in [0x0000, 0xFF56, 0x000D].into_iter().enumerate() {
                self.cpu.set_pair(i, v);
            }
        } else {
            bus.set_plain();
            let b = colours::title_sum(&rom);
            for (i, v) in [u16::from(b) << 8, 0x0008, 0x007C].into_iter().enumerate() {
                self.cpu.set_pair(i, v);
            }
            let [background, first, second] = colours::colours(&rom);
            for (which, at, four) in [(0, 0, background), (1, 0, first), (1, 8, second)] {
                for (to, colour) in bus.ppu.palettes[which][at..at + 8]
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(four)
                {
                    *to = colour.to_le_bytes();
                }
            }
        }
    }

    /// Runs until the next picture (or as long without one).
    pub fn run_frame(&mut self) {
        while !self.run_step() {}
    }

    /// Runs an instruction. True: a frame ended.
    pub fn run_step(&mut self) -> bool {
        self.cpu.step(&mut self.bus);
        let done = std::mem::take(&mut self.bus.ppu.done);
        if done || self.bus.clocks >= FRAME && !self.bus.ppu.is_on() || self.bus.clocks >= 2 * FRAME {
            self.bus.clocks = 0;
            self.bus.apu.end_frame();
            return true;
        }
        false
    }

    /// The buttons held (`button`).
    pub fn set_buttons(&mut self, pressed: u8) {
        self.bus.press(pressed);
    }

    pub fn rumble(&self) -> bool {
        self.bus.cart.rumble
    }

    /// The colours of a game for the first Game Boy, on one: the
    /// background's, and the sprites' two palettes.
    pub fn set_shades(&mut self, shades: [[[u8; 3]; 4]; 3]) {
        self.shades = shades;
    }

    pub fn set_corrected(&mut self, on: bool) {
        self.corrected = on;
    }

    /// The last picture, RGBA, 160 by 144.
    pub fn frame(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 * WIDTH * HEIGHT);
        for &v in &self.bus.ppu.frame {
            let [r, g, b] = if self.model == Model::Cgb {
                self.rgb(v)
            } else {
                self.shades[usize::from((v >> 2).saturating_sub(1))][usize::from(v & 3)]
            };
            out.extend([r, g, b, 0xFF]);
        }
        out
    }

    fn rgb(&self, v: u16) -> [u8; 3] {
        let [r, g, b] = [v & 31, v >> 5 & 31, v >> 10 & 31].map(u32::from);
        if !self.corrected {
            return [r, g, b].map(|c| (c << 3 | c >> 2) as u8);
        }
        // Its screen mixes the three, and is never quite saturated.
        [
            (r * 26 + g * 4 + b * 2) * 255 / 992,
            (g * 24 + b * 8) * 255 / 992,
            (r * 6 + g * 4 + b * 22) * 255 / 992,
        ]
        .map(|c| c as u8)
    }

    /// The picture's own values: shades or 15-bit colours (for tests).
    pub fn raw_frame(&self) -> &[u16] {
        &self.bus.ppu.frame
    }

    /// The samples made since the last call, left and right in turn.
    pub fn take_audio(&mut self) -> Vec<i16> {
        self.bus.apu.synth.take()
    }

    /// Whether the cartridge keeps anything with the console off.
    pub fn has_battery(&self) -> bool {
        self.header.battery && (self.header.clock || !self.bus.cart.ram.is_empty())
    }

    /// The battery's data, `now` in Unix seconds. It counts as kept then.
    pub fn battery(&mut self, now: u64) -> Vec<u8> {
        self.bus.cart.written = false;
        self.bus.cart.battery(now)
    }

    /// Whether it changed since it was last asked for.
    pub fn battery_written(&self) -> bool {
        self.has_battery() && self.bus.cart.written
    }

    /// Of its memory alone.
    pub fn battery_size(&self) -> usize {
        self.bus.cart.ram.len()
    }

    /// Whether a file of `len` bytes may be one of this cartridge's: its
    /// memory, then its clock's data, as emulators keep it (the time in 4
    /// bytes or 8). Without a clock, some leave more room than there is.
    pub fn is_battery_size(&self, len: usize) -> bool {
        let ram = self.bus.cart.ram.len();
        let more = !self.header.clock && ram > 0 && len.is_power_of_two() && (ram..=0x2_0000).contains(&len);
        self.has_battery()
            && len > 0
            && (len == ram || self.header.clock && [ram + 44, ram + 48].contains(&len) || more)
    }

    pub fn set_battery(&mut self, data: &[u8], now: u64) -> Result<(), Error> {
        self.bus.cart.set_battery(data, now)
    }

    /// Whether it changed since this was last asked.
    pub fn take_battery_written(&mut self) -> bool {
        let written = self.battery_written();
        self.bus.cart.written = false;
        written
    }

    pub fn has_clock(&self) -> bool {
        self.header.clock
    }

    /// Stops the cartridge's clock, which runs with the console's time (when
    /// it runs faster than the world's), or lets it go on.
    pub fn hold_clock(&mut self, held: bool) {
        self.bus.cart.hold_clock(held);
    }

    /// Moves the cartridge's clock forward.
    pub fn skip_clock(&mut self, seconds: u64) {
        self.bus.cart.skip_clock(seconds);
    }

    pub fn save_state(&self) -> Vec<u8> {
        let mut out = STATE_MAGIC.to_vec();
        out.extend(STATE_VERSION.to_le_bytes());
        let state = StateRef {
            model: self.model,
            rom: self.rom_hash,
            cpu: &self.cpu,
            bus: &self.bus,
        };
        let mut out = postcard::to_extend(&state, out).unwrap_or_default();
        // (Came after the format: older states end here.)
        out.extend(self.bus.apu.charge());
        out
    }

    /// One of the same game; of either console, which this one then is.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(rest) = data.strip_prefix(STATE_MAGIC) else {
            return Err(Error::BadState("not one of a Game Boy".to_owned()));
        };
        let Some((version, rest)) = rest.split_first_chunk::<4>() else {
            return Err(Error::BadState("cut short".to_owned()));
        };
        let version = u32::from_le_bytes(*version);
        if version != STATE_VERSION {
            return Err(Error::BadState(format!("format {version}, not {STATE_VERSION}")));
        }
        let (mut state, charge): (State, _) =
            postcard::take_from_bytes(rest).map_err(|e| Error::BadState(e.to_string()))?;
        if state.rom != self.rom_hash {
            return Err(Error::StateMismatch);
        }
        if !state.bus.is_whole() || !state.bus.cart.take_rom(&self.bus.cart) {
            return Err(Error::BadState("damaged".to_owned()));
        }
        if state.model != self.model {
            // Its boot ROM is not here: resets start without.
            if state.bus.booting {
                return Err(Error::StateMismatch);
            }
            self.model = state.model;
            self.boot = None;
        } else {
            state.bus.boot = std::mem::take(&mut self.bus.boot);
        }
        state.bus.apu.synth = std::mem::take(&mut self.bus.apu.synth);
        state.bus.apu.settle(charge.try_into().ok());
        state.bus.cart.written = true;
        (self.cpu, self.bus) = (state.cpu, state.bus);
        Ok(())
    }

    /// Of the whole machine, for two to be compared.
    pub fn state_checksum(&self) -> u32 {
        let h = fnv1a(&self.save_state());
        (h ^ h >> 32) as u32
    }

    /// Whether the processor met an opcode that does not exist: only a reset
    /// helps.
    pub fn is_locked(&self) -> bool {
        self.cpu.is_locked()
    }

    /// For tests: B, C, D, E, H, L.
    pub fn debug_registers(&self) -> [u8; 6] {
        self.cpu.r
    }

    pub fn debug_pc(&self) -> u16 {
        self.cpu.pc
    }

    pub fn debug_read(&self, at: u16) -> u8 {
        self.bus.look(at)
    }
}

/// The logo the first Game Boy's start leaves in video memory: a few games
/// show it again.
fn draw_logo(vram: &mut [u8], rom: &[u8]) {
    let twice = |n: u8| (0..4).fold(0, |v, k| v | ((n >> k & 1) * 3) << (2 * k));
    let mut at = 0x10;
    for b in &rom[0x104..0x134] {
        for n in [b >> 4, b & 0xF] {
            vram[at] = twice(n);
            vram[at + 2] = twice(n);
            at += 4;
        }
    }
    for (k, b) in [0x3C, 0x42, 0xB9, 0xA5, 0xB9, 0xA5, 0x42, 0x3C].into_iter().enumerate() {
        vram[0x190 + 2 * k] = b;
    }
    vram[0x1910] = 0x19;
    for k in 0..12 {
        vram[0x1904 + k] = 1 + k as u8;
        vram[0x1924 + k] = 13 + k as u8;
    }
}
