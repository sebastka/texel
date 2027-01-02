//! The Super Nintendo, and the Super Famicom.

use crate::{Core, Gun, PORTS, Pointer, Result, Senses, Start, pad};
use texel_snes::codes::{self, Code};
use texel_snes::games::{self, Uses};
use texel_snes::{self as snes, Device, Error, Header, Mouse, Region, System, button};

/// Its controller is the PlayStation's without its second shoulder buttons:
/// each button where it is.
const BUTTONS: [(u16, u16); 12] = [
    (pad::SELECT, button::SELECT),
    (pad::START, button::START),
    (pad::UP, button::UP),
    (pad::RIGHT, button::RIGHT),
    (pad::DOWN, button::DOWN),
    (pad::LEFT, button::LEFT),
    (pad::L1, button::L),
    (pad::R1, button::R),
    (pad::TRIANGLE, button::X),
    (pad::CIRCLE, button::A),
    (pad::CROSS, button::B),
    (pad::SQUARE, button::Y),
];

fn buttons(pressed: u16) -> u16 {
    BUTTONS
        .iter()
        .filter(|(bit, _)| pressed & bit != 0)
        .fold(0, |held, (_, b)| held | b)
}

/// What a cartridge's chip needs beside the game: its name in the library.
pub fn program_needed(rom: &[u8]) -> Option<&'static str> {
    texel_snes::program_needed(rom)
}

pub struct Snes {
    system: Box<System>,
    rom: Vec<u8>,
    program: Option<Vec<u8>>,
    /// Frames the cartridge's clock must wait, and did of a second's.
    held: bool,
    waited: u32,
    /// Held on the first controller.
    first: u16,
    /// What its game is played with, and what is plugged in.
    uses: Uses,
    pointer: Option<Pointer>,
}

impl Snes {
    pub fn new(rom: &[u8], start: &Start) -> Result<Self> {
        let header = Header::read(rom).map_err(|e| e.to_string())?;
        let region = Region::from_name(&start.name).unwrap_or(header.region);
        let mut snes = Self {
            first: 0,
            uses: games::uses(&header.title),
            pointer: None,
            system: Box::new(System::new(rom, Some(region), start.boot.as_deref()).map_err(|e| e.to_string())?),
            rom: rom.to_vec(),
            program: start.boot.clone(),
            held: false,
            waited: 0,
        };
        snes.plug_ports();
        Ok(snes)
    }

    /// The ports have what was chosen here: a state may have been saved
    /// with something else. (In a room, controllers for all.)
    fn plug_ports(&mut self) {
        let pads = if self.uses.multitap {
            Device::Multitap
        } else {
            Device::Pad
        };
        let ports = match self.pointer {
            None => [Device::Pad, pads],
            Some(Pointer::Mouse) if self.uses.second_port => [Device::Pad, Device::Mouse],
            Some(Pointer::Mouse) => [Device::Mouse, Device::Pad],
            Some(Pointer::SuperScope) => [Device::Pad, Device::SuperScope],
            Some(Pointer::Justifier) => [Device::Pad, Device::Justifier],
        };
        for (port, device) in ports.into_iter().enumerate() {
            self.system.plug(port, device);
        }
    }
}

impl Core for Snes {
    fn rate(&self) -> f64 {
        self.system.rate()
    }

    fn run_frame(&mut self) {
        self.system.run_frame();
        self.waited += u32::from(self.held);
        if self.waited >= self.system.rate() as u32 {
            self.waited = 0;
            let now = self.system.clock();
            self.system.set_clock(now - 1);
        }
    }

    fn size(&self, _k: usize) -> (usize, usize) {
        self.system.size()
    }

    fn pixel(&self) -> f64 {
        8.0 / 7.0
    }

    fn frame(&self, _k: usize) -> Vec<u8> {
        self.system.frame()
    }

    fn take_audio(&mut self, _k: usize) -> Vec<i16> {
        self.system.take_audio()
    }

    fn press(&mut self, pads: [u16; PORTS]) {
        // (A mouse in the first port: the first player's controller is in
        // the second.)
        let moved = usize::from(self.system.plugged(0) == Device::Mouse);
        for (k, &pressed) in pads.iter().enumerate() {
            self.system.set_buttons(k + moved, buttons(pressed));
        }
        self.first = pads[0];
    }

    fn reset(&mut self) {
        self.system.reset();
    }

    fn senses(&self) -> Senses {
        Senses {
            codes: true,
            pointers: true,
            made_for: self.uses.made_for.and_then(|device| match device {
                Device::Mouse => Some(Pointer::Mouse),
                Device::SuperScope => Some(Pointer::SuperScope),
                Device::Justifier => Some(Pointer::Justifier),
                _ => None,
            }),
            four: self.uses.multitap,
            ..Senses::default()
        }
    }

    fn point_with(&mut self, pointer: Option<Pointer>) {
        self.pointer = pointer;
        self.plug_ports();
    }

    fn move_mouse(&mut self, right: i16, down: i16, buttons: [bool; 2]) {
        let port = usize::from(self.system.plugged(1) == Device::Mouse);
        self.system.move_mouse(port, Mouse { right, down, buttons });
    }

    /// The gun's other buttons are the first controller's: Start (the
    /// Super Scope's pause), and Select (its turbo switch).
    fn set_gun(&mut self, gun: Option<Gun>) {
        let gun = gun.unwrap_or_default();
        let [start, select] = [pad::START, pad::SELECT].map(|b| self.first & b != 0);
        let buttons = match self.pointer {
            Some(Pointer::SuperScope) => [gun.trigger, gun.second, select, start],
            _ => [gun.trigger, start, false, false],
        };
        self.system.set_gun(0, snes::Gun { at: gun.at, buttons });
    }

    fn check_code(&self, code: &str) -> Result<()> {
        codes::parse(code).map(drop)
    }

    fn set_codes(&mut self, all: &[&str]) {
        let codes: Vec<Code> = all.iter().filter_map(|c| codes::parse(c).ok()).flatten().collect();
        self.system.set_codes(codes);
    }

    fn has_battery(&self, _k: usize) -> bool {
        self.system.has_battery()
    }

    fn battery(&mut self, _k: usize, _now: u64) -> Vec<u8> {
        self.system.battery()
    }

    fn battery_size(&self, _k: usize) -> usize {
        self.system.battery_size()
    }

    fn is_battery_size(&self, _k: usize, len: usize) -> bool {
        self.system.is_battery_size(len)
    }

    fn set_battery(&mut self, _k: usize, data: &[u8], _now: u64) -> Result<()> {
        self.system.set_battery(data).map_err(|e| e.to_string())
    }

    fn take_written(&mut self, _k: usize) -> bool {
        self.system.take_battery_written()
    }

    fn has_clock(&self) -> bool {
        self.system.has_clock()
    }

    fn set_time(&mut self, local: u64) {
        self.system.set_clock(local as i64);
    }

    fn hold_clock(&mut self, held: bool) {
        self.held = held;
    }

    fn skip_clock(&mut self, seconds: u64) {
        let now = self.system.clock();
        self.system.set_clock(now + seconds as i64);
    }

    fn save_state(&mut self) -> Vec<u8> {
        self.system.save_state()
    }

    /// On the console of the state's region: files of other names, as a
    /// room's members have, may tell another.
    fn load_state(&mut self, data: &[u8]) -> Result<()> {
        let refused = match self.system.load_state(data) {
            Err(Error::StateMismatch) => Error::StateMismatch.to_string(),
            other => {
                self.plug_ports();
                return other.map_err(|e| e.to_string());
            }
        };
        let other = match self.system.region() {
            Region::Ntsc => Region::Pal,
            Region::Pal => Region::Ntsc,
        };
        let mut system = System::new(&self.rom, Some(other), self.program.as_deref()).map_err(|e| e.to_string())?;
        if system.load_state(data).is_err() {
            return Err(refused);
        }
        *self.system = system;
        self.plug_ports();
        Ok(())
    }
}
