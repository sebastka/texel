//! The Game Boy Advance.
//!
//! [`System`] is the whole console with its cartridge: call
//! [`System::run_frame`] once per video frame. It has no I/O of its own:
//! frames, sound, the cartridge's data and the time go in and out through its
//! methods.

mod apu;
mod arm;
mod backup;
mod bus;
pub mod card;
mod cart;
mod clock;
pub mod codes;
mod cpu;
mod dma;
mod eye;
pub mod link;
mod memory;
mod multiply;
mod player;
mod ppu;
mod sio;
mod synth;
mod thumb;
mod timer;
mod wireless;

pub use backup::Save;
pub use cart::{Header, Sensor};

use bus::Bus;
use card::Card;
use cart::Cart;
use codes::Code;
use cpu::Cpu;
use eye::Eye;
use player::Player;
use wireless::Adapter;

/// Clocks a second, of the processor and all else.
pub const CLOCK: u32 = 16_777_216;
/// Those of a frame, 228 lines of 1232.
pub const FRAME: u32 = 280_896;
/// Audio output rate, stereo.
pub const AUDIO_RATE: u32 = 44_100;
pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 160;

pub mod button {
    pub const A: u16 = 0x001;
    pub const B: u16 = 0x002;
    pub const SELECT: u16 = 0x004;
    pub const START: u16 = 0x008;
    pub const RIGHT: u16 = 0x010;
    pub const LEFT: u16 = 0x020;
    pub const UP: u16 = 0x040;
    pub const DOWN: u16 = 0x080;
    pub const R: u16 = 0x100;
    pub const L: u16 = 0x200;
}

const STATE_MAGIC: &[u8; 8] = b"TEXELGBA";
/// States of other versions are refused.
const STATE_VERSION: u32 = 1;

/// What runs without a BIOS of the console's: see `bios/bios.s`.
const OWN_BIOS: &[u8] = include_bytes!("bios/bios.bin");
const BIOS_SIZE: usize = 0x4000;
/// Where it waits for a game over the cable (`await_game`).
const AWAIT_GAME: u32 = 0x1800;
/// `hash` of it from before it did, and from before its calls took as long as
/// the console's: what games wait in is where it was, and states made with
/// them go on.
const OWN_BIOS_BEFORE: [u64; 2] = [0x7158_E220_6C36_C7F5, 0x6BE6_EB03_4B3C_0E34];
/// Seconds from 1970 to 2000, where the cartridges' clocks start.
const YEAR_2000: u64 = 946_684_800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotARom,
    /// The cartridge has something that is not emulated.
    Board(&'static str),
    BadBios,
    BadBattery,
    BadState(String),
    /// The state is of another game.
    StateMismatch,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotARom => f.write_str("not a Game Boy Advance ROM: it does not have the header of one"),
            Self::Board(name) => write!(f, "this cartridge has a board Texel does not emulate yet: {name}"),
            Self::BadBios => f.write_str("a Game Boy Advance BIOS is 16384 bytes"),
            Self::BadBattery => f.write_str("this save is not of this cartridge: its size differs"),
            Self::BadState(why) => write!(f, "unusable save state: {why}"),
            Self::StateMismatch => f.write_str("this save state is of another game, or another version of it"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(serde::Serialize)]
struct StateRef<'a> {
    rom: u64,
    bios: u64,
    cpu: &'a Cpu,
    bus: &'a Bus,
}

/// What was added to save states since the first, behind the rest: those from
/// before end there.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Extra {
    player: Player,
    adapter: Option<Adapter>,
    eye: Option<Eye>,
    moment: bus::Moment,
}

impl Extra {
    fn is_whole(&self) -> bool {
        self.player.is_whole()
            && self.adapter.as_ref().is_none_or(Adapter::is_whole)
            && self.eye.as_ref().is_none_or(Eye::is_whole)
    }
}

#[derive(serde::Deserialize)]
struct State {
    rom: u64,
    bios: u64,
    cpu: Cpu,
    bus: Bus,
}

pub struct System {
    header: Header,
    cpu: Cpu,
    bus: Bus,
    /// A BIOS of the console's own was given.
    has_bios: bool,
    /// Of the ROM and the BIOS, for save states to be told apart.
    rom_hash: u64,
    bios_hash: u64,
    /// Colours as the console's screen shows them.
    corrected: bool,
    codes: Vec<Code>,
    /// What they changed in the ROM, as it was.
    patched: codes::Patched,
}

/// FNV-1a, by words of 8 bytes: ROMs are large.
fn hash(data: &[u8]) -> u64 {
    let (words, rest) = data.as_chunks::<8>();
    let h = words.iter().fold(0xCBF2_9CE4_8422_2325, |h: u64, w| {
        let h = (h ^ u64::from_le_bytes(*w)).wrapping_mul(0x0100_0000_01B3);
        h ^ h >> 29
    });
    rest.iter().fold(h ^ data.len() as u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// Texel's, whole.
fn own_bios() -> Vec<u8> {
    let mut whole = OWN_BIOS.to_vec();
    whole.resize(BIOS_SIZE, 0);
    whole
}

impl System {
    /// `bios`: the console's own, which then starts as it does; without one,
    /// the game starts as it would after.
    pub fn new(rom: &[u8], bios: Option<&[u8]>) -> Result<Self, Error> {
        Self::with(Header::read(rom)?, rom, bios)
    }

    /// One without a cartridge: it waits for another to send it a game over
    /// the cable, as those do that several can play from one cartridge.
    pub fn empty(bios: Option<&[u8]>) -> Result<Self, Error> {
        Self::with(Header::none(), &[], bios)
    }

    fn with(header: Header, rom: &[u8], bios: Option<&[u8]>) -> Result<Self, Error> {
        if bios.is_some_and(|b| b.len() != BIOS_SIZE) {
            return Err(Error::BadBios);
        }
        let whole = bios.map_or_else(own_bios, <[u8]>::to_vec);
        let bios_hash = hash(&whole);
        let mut system = Self {
            rom_hash: hash(rom),
            bios_hash,
            cpu: Cpu::default(),
            bus: Bus::new(Cart::new(rom.into(), &header), whole.into()),
            has_bios: bios.is_some(),
            header,
            corrected: true,
            codes: Vec::new(),
            patched: codes::Patched::new(),
        };
        system.start();
        Ok(system)
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Off and on again: what the cartridge keeps stays, and its clock goes
    /// on.
    pub fn reset(&mut self) {
        let now = self.bus.now;
        let old = &mut self.bus.cart;
        let mut cart = Cart::new(old.rom().clone(), &self.header);
        cart.backup = old.backup.clone();
        cart.backup.rest();
        cart.inputs = old.inputs;
        if let (Some(to), Some(from)) = (cart.clock(), old.clock()) {
            to.take_over(from, now);
        }
        let synth = std::mem::take(&mut self.bus.apu.synth);
        let (keys, adapter) = (self.bus.held(), self.bus.adapter.is_some());
        self.bus = Bus::new(cart, self.bus.bios.clone());
        self.bus.press(keys);
        self.bus.adapter = adapter.then(Adapter::default);
        self.bus.follow_adapter();
        self.bus.apu.resume(synth);
        self.start();
    }

    fn start(&mut self) {
        if self.has_bios {
            self.cpu = Cpu::at_power_on();
            self.cpu.start_at(&mut self.bus, 0);
        } else {
            self.cpu = Cpu::after_boot();
            self.bus.after_boot();
            let empty = self.bus.cart.rom().is_empty();
            self.cpu
                .start_at(&mut self.bus, if empty { AWAIT_GAME } else { 0x0800_0000 });
        }
    }

    /// Runs until the next picture.
    pub fn run_frame(&mut self) {
        while !std::mem::take(&mut self.bus.done) {
            self.run_on(u64::MAX);
        }
        self.end_frame();
    }

    fn end_frame(&mut self) {
        self.bus.apu.end_frame(self.bus.now);
        if !self.bus.sio.is_plugged() {
            self.bus.player.look(&self.bus.ppu.frame);
        }
        if let Some(a) = &mut self.bus.adapter {
            a.frame();
            self.bus.follow_adapter();
        }
        codes::apply(&self.codes, &mut self.bus, &mut self.patched);
    }

    /// Cheat codes, from now on. (Save states do not have them.)
    pub fn set_codes(&mut self, codes: Vec<Code>) {
        self.codes = codes;
    }

    /// Runs an instruction, or waits: `limit` cycles at most.
    #[inline(always)]
    fn run_on(&mut self, limit: u64) {
        if self.bus.irq.halted {
            self.wait(limit);
        } else {
            self.cpu.step(&mut self.bus);
        }
    }

    #[inline(never)]
    fn wait(&mut self, limit: u64) {
        if self.bus.wakes() {
            self.bus.irq.halted = false;
            self.bus.irq.stopped = false;
            self.bus.wake();
        } else {
            self.bus.wait(limit);
        }
    }

    /// The buttons held (`button`).
    pub fn set_buttons(&mut self, pressed: u16) {
        self.bus.press(pressed);
    }

    pub fn rumble(&self) -> bool {
        self.bus.cart.rumble() || self.bus.player.vibrates(self.bus.now)
    }

    pub fn has_tilt(&self) -> bool {
        self.header.sensor == Some(Sensor::Tilt)
    }

    pub fn has_gyro(&self) -> bool {
        self.header.sensor == Some(Sensor::Gyro)
    }

    /// It is the e-Reader.
    pub fn has_cards(&self) -> bool {
        self.bus.cart.eye.is_some()
    }

    /// More cards for it, pulled through one after the other once the game
    /// looks. False: so many are waiting already.
    pub fn show_cards(&mut self, cards: Vec<Card>) -> bool {
        self.bus.cart.eye.as_mut().is_some_and(|e| e.show(cards))
    }

    pub fn has_light(&self) -> bool {
        self.header.sensor == Some(Sensor::Light)
    }

    /// How the console is held, for the cartridges that measure it: to the
    /// right and to the bottom, a quarter turn at most.
    pub fn set_tilt(&mut self, x: i16, y: i16) {
        self.bus.cart.inputs.tilt = [x, y];
    }

    /// How fast it is turned, clockwise.
    pub fn set_gyro(&mut self, speed: i16) {
        self.bus.cart.inputs.gyro = speed;
    }

    /// How strong the sun is: 0 at night, 255 at most.
    pub fn set_light(&mut self, light: u8) {
        self.bus.cart.inputs.light = light;
    }

    pub fn set_corrected(&mut self, on: bool) {
        self.corrected = on;
    }

    /// The last picture, RGBA, 240 by 160.
    pub fn frame(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 * WIDTH * HEIGHT);
        for &v in &self.bus.ppu.frame {
            let [r, g, b] = self.rgb(v);
            out.extend([r, g, b, 0xFF]);
        }
        out
    }

    fn rgb(&self, v: u16) -> [u8; 3] {
        let [r, g, b] = [v & 31, v >> 5 & 31, v >> 10 & 31].map(u32::from);
        if !self.corrected {
            return [r, g, b].map(|c| (c << 3 | c >> 2) as u8);
        }
        // Its screen is dark, mixes the three, and is never quite saturated.
        // (Darker by a power of 1.5 or so: between the value and its square.)
        let dark = |c: u32| c * (31 + c);
        let [r, g, b] = [r, g, b].map(dark);
        [
            (r * 27 + g * 4 + b) * 255 / (32 * 1922),
            (r * 2 + g * 24 + b * 6) * 255 / (32 * 1922),
            (r * 2 + g * 5 + b * 25) * 255 / (32 * 1922),
        ]
        .map(|c| c as u8)
    }

    /// The picture's own 15-bit colours (for tests).
    pub fn raw_frame(&self) -> &[u16] {
        &self.bus.ppu.frame
    }

    /// The samples made since the last call, left and right in turn.
    pub fn take_audio(&mut self) -> Vec<i16> {
        self.bus.apu.synth.take()
    }

    /// Whether the cartridge keeps anything with the console off.
    pub fn has_battery(&self) -> bool {
        self.header.save != Save::None
    }

    /// What it keeps, as other emulators do: its memory alone. Empty for a
    /// game with an EEPROM that it has not used yet. It counts as kept then.
    pub fn battery(&mut self) -> Vec<u8> {
        self.bus.cart.backup.written = false;
        self.bus.cart.backup.data().to_vec()
    }

    /// Whether it changed since it was last asked for.
    pub fn battery_written(&self) -> bool {
        self.bus.cart.backup.written
    }

    /// Whether it changed since this was last asked.
    pub fn take_battery_written(&mut self) -> bool {
        std::mem::take(&mut self.bus.cart.backup.written)
    }

    /// Whether a file of `len` bytes may be one of this cartridge's.
    pub fn is_battery_size(&self, len: usize) -> bool {
        self.bus.cart.backup.is_size(len)
    }

    /// The largest file `set_battery` takes.
    pub fn battery_size(&self) -> usize {
        self.bus.cart.backup.largest()
    }

    pub fn set_battery(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.bus.cart.backup.set(data) {
            if self.bus.cart.eye.is_some() {
                Eye::measure(&mut self.bus.cart.backup);
            }
            Ok(())
        } else {
            Err(Error::BadBattery)
        }
    }

    pub fn has_clock(&self) -> bool {
        self.header.clock
    }

    /// The cartridge's clock shows this: seconds since 1970, in the player's
    /// own time zone. It then goes on with the console's time.
    pub fn set_clock(&mut self, local: u64) {
        let now = self.bus.now;
        if let Some(c) = self.bus.cart.clock() {
            c.set(local.saturating_sub(YEAR_2000), now);
        }
    }

    /// Stops the cartridge's clock, which runs with the console's time (when
    /// it runs faster than the world's), or lets it go on.
    pub fn hold_clock(&mut self, held: bool) {
        let now = self.bus.now;
        if let Some(c) = self.bus.cart.clock() {
            c.hold(held, now);
        }
    }

    /// Moves the cartridge's clock forward.
    pub fn skip_clock(&mut self, seconds: u64) {
        let now = self.bus.now;
        if let Some(c) = self.bus.cart.clock() {
            c.skip(seconds, now);
        }
    }

    pub fn save_state(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(0x8_0000);
        out.extend(STATE_MAGIC);
        out.extend(STATE_VERSION.to_le_bytes());
        let state = StateRef {
            rom: self.rom_hash,
            bios: self.bios_hash,
            cpu: &self.cpu,
            bus: &self.bus,
        };
        let extra = Extra {
            player: self.bus.player.clone(),
            adapter: self.bus.adapter.clone(),
            eye: self.bus.cart.eye.clone(),
            moment: self.bus.moment.clone(),
        };
        postcard::to_extend(&state, out)
            .and_then(|out| postcard::to_extend(&extra, out))
            .unwrap_or_default()
    }

    /// One of the same game. With the same BIOS, but that one made with
    /// Texel's goes on with it where the console's own is there: it then
    /// stays in place of it.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), Error> {
        let Some(rest) = data.strip_prefix(STATE_MAGIC) else {
            return Err(Error::BadState("not one of a Game Boy Advance".to_owned()));
        };
        let Some((version, rest)) = rest.split_first_chunk::<4>() else {
            return Err(Error::BadState("cut short".to_owned()));
        };
        let version = u32::from_le_bytes(*version);
        if version != STATE_VERSION {
            return Err(Error::BadState(format!("format {version}, not {STATE_VERSION}")));
        }
        let bad = |e: postcard::Error| Error::BadState(e.to_string());
        let (mut state, rest): (State, _) = postcard::take_from_bytes(rest).map_err(bad)?;
        let extra: Extra = if rest.is_empty() {
            Extra::default()
        } else {
            postcard::from_bytes(rest).map_err(bad)?
        };
        if state.rom != self.rom_hash {
            return Err(Error::StateMismatch);
        }
        let own = self.has_bios.then(own_bios);
        let own_hash = own.as_ref().map_or(self.bios_hash, |b| hash(b));
        let of_own = state.bios == own_hash || OWN_BIOS_BEFORE.contains(&state.bios);
        if state.bios != self.bios_hash && !of_own {
            let why = if self.has_bios {
                "made with another BIOS"
            } else {
                "made with the console's own BIOS, which the game has to be started with"
            };
            return Err(Error::BadState(why.to_owned()));
        }
        let now = state.bus.now;
        if !state.bus.is_whole() || !extra.is_whole() || !state.bus.cart.take_rom(&self.bus.cart, now) {
            return Err(Error::BadState("damaged".to_owned()));
        }
        if let Some(own) = own.filter(|_| of_own) {
            (self.bus.bios, self.bios_hash, self.has_bios) = (own.into(), own_hash, false);
        }
        state.bus.bios = self.bus.bios.clone();
        (state.bus.player, state.bus.adapter) = (extra.player, extra.adapter);
        state.bus.moment = extra.moment;
        state.bus.follow_adapter();
        state.bus.cart.eye = self.bus.cart.eye.as_ref().map(|_| extra.eye.unwrap_or_default());
        state.bus.ppu.frame = std::mem::take(&mut self.bus.ppu.frame);
        state.bus.apu.resume(std::mem::take(&mut self.bus.apu.synth));
        state.bus.cart.backup.written = true;
        (self.cpu, self.bus) = (state.cpu, state.bus);
        self.cpu.forget_loop();
        Ok(())
    }

    /// Of the whole machine, for two to be compared.
    pub fn state_checksum(&self) -> u32 {
        let h = hash(&self.save_state());
        (h ^ h >> 32) as u32
    }

    /// For tests: R0 to R15, R15 the address of the next instruction.
    pub fn debug_registers(&self) -> [u32; 16] {
        let mut r = self.cpu.r;
        r[15] = self.cpu.next();
        r
    }

    pub fn debug_read(&self, at: u32) -> u8 {
        self.bus.look(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// States from before consoles waited for a game go on.
    #[test]
    fn states_of_the_bios_before() {
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        rom[0xB2] = 0x96;
        let mut s = System::new(&rom, None).unwrap();
        s.run_frame();
        let now = std::mem::replace(&mut s.bios_hash, OWN_BIOS_BEFORE[1]);
        let before = s.save_state();
        s.bios_hash = now;
        s.load_state(&before).unwrap();
        // (Nor did they end with what came later.)
        let extra = postcard::to_extend(&Extra::default(), Vec::new()).unwrap();
        s.load_state(before.strip_suffix(&*extra).unwrap()).unwrap();
        assert!(s.save_state() != before);
        s.bios_hash = 1;
        let another = s.save_state();
        s.bios_hash = now;
        assert!(s.load_state(&another).is_err());
    }

    /// VBlankIntrWait comes back though the game's handler keeps none of
    /// the registers that are its caller's to keep, and the handler finds
    /// interrupts on (Pirates of the Caribbean puts back what it finds).
    #[test]
    fn waits_outlast_handlers() {
        let program: [u32; 31] = [
            0xE3A0_C301, // mov r12, #0x04000000
            0xE28F_0030, // add r0, pc, #0x30 (the handler)
            0xE50C_0004, // str r0, [r12, #-4]
            0xE3A0_0CA0, // mov r0, #0xA000
            0xE380_0028, // orr r0, r0, #0x28 (both of line 160)
            0xE1CC_00B4, // strh r0, [r12, #4]
            0xE3A0_0005, // mov r0, #5
            0xE58C_0200, // str r0, [r12, #0x200]
            0xE58C_0208, // str r0, [r12, #0x208]
            0xEF05_0000, // swi 5
            0xE3A0_6403, // mov r6, #0x03000000
            0xE596_7000, // ldr r7, [r6]
            0xE287_7001, // add r7, r7, #1
            0xE586_7000, // str r7, [r6]
            0xEAFF_FFF9, // b (the swi)
            0xE280_1C02, // the handler: add r1, r0, #0x200
            0xE1D1_20B2, // ldrh r2, [r1, #2]
            0xE1C1_20B2, // strh r2, [r1, #2]
            0xE140_20B8, // strh r2, [r0, #-8]
            0xE591_4008, // ldr r4, [r1, #8]
            0xE3A0_5403, // mov r5, #0x03000000
            0xE585_4004, // str r4, [r5, #4]
            0xE3A0_4000, // mov r4, #0, and so on
            0xE3A0_5000,
            0xE3A0_6000,
            0xE3A0_7000,
            0xE3A0_8000,
            0xE3A0_9000,
            0xE3A0_A000,
            0xE3A0_B000,
            0xE12F_FF1E, // bx lr
        ];
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xEA00_002Eu32.to_le_bytes());
        rom[0xB2] = 0x96;
        for (to, op) in rom[0xC0..].as_chunks_mut::<4>().0.iter_mut().zip(program) {
            to.copy_from_slice(&op.to_le_bytes());
        }
        let mut s = System::new(&rom, None).unwrap();
        for _ in 0..30 {
            s.run_frame();
        }
        assert!(s.debug_read(0x0300_0000) > 20);
        assert_eq!(s.debug_read(0x0300_0004), 1);
    }

    /// Texel's BIOS takes over from the console's with a state made with it;
    /// not the other way round.
    #[test]
    fn states_choose_texels_bios() {
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        rom[0xB2] = 0x96;
        let mut theirs = vec![0; BIOS_SIZE];
        theirs[..4].copy_from_slice(&0xEAFF_FFFEu32.to_le_bytes());
        let mut own = System::new(&rom, None).unwrap();
        let mut other = System::new(&rom, Some(&theirs)).unwrap();
        own.run_frame();
        other.run_frame();
        let (a, b) = (own.save_state(), other.save_state());
        assert!(own.load_state(&b).is_err());
        other.load_state(&b).unwrap();
        other.load_state(&a).unwrap();
        assert!(other.save_state() == a);
        assert!(!other.has_bios);
        other.reset();
        own.reset();
        assert!(other.save_state() == own.save_state());
    }
}
