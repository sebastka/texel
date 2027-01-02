//! The NES, and the Famicom.

use crate::{Core, Gun, PORTS, Result, Senses, Start, pad};
use texel_nes::codes::{self, Code};
use texel_nes::{Error, HEIGHT, OVERSCAN, Region, System, WIDTH, Zapper, button};

/// Its controllers are held as the Game Boy is: A on the right, B on the
/// left or below.
const BUTTONS: [(u16, u8); 10] = [
    (pad::SELECT, button::SELECT),
    (pad::START, button::START),
    (pad::UP, button::UP),
    (pad::RIGHT, button::RIGHT),
    (pad::DOWN, button::DOWN),
    (pad::LEFT, button::LEFT),
    (pad::CIRCLE, button::A),
    (pad::TRIANGLE, button::A),
    (pad::CROSS, button::B),
    (pad::SQUARE, button::B),
];

fn buttons(pressed: u16) -> u8 {
    BUTTONS
        .iter()
        .filter(|(bit, _)| pressed & bit != 0)
        .fold(0, |held, (_, b)| held | b)
}

pub struct Nes {
    system: Box<System>,
    rom: Vec<u8>,
}

impl Nes {
    pub fn new(rom: &[u8], start: &Start) -> Result<Self> {
        // (The region is the header's, or else told by the file's name.)
        let mut system = System::new(rom, None).map_err(|e| e.to_string())?;
        let region = System::region_for(system.header(), &start.name);
        if region != system.region() {
            system = System::new(rom, Some(region)).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            system: Box::new(system),
            rom: rom.to_vec(),
        })
    }
}

impl Core for Nes {
    fn rate(&self) -> f64 {
        self.system.rate()
    }

    fn run_frame(&mut self) {
        self.system.run_frame();
    }

    /// What televisions showed of it.
    fn size(&self, _k: usize) -> (usize, usize) {
        (WIDTH, HEIGHT - 2 * OVERSCAN)
    }

    fn pixel(&self) -> f64 {
        8.0 / 7.0
    }

    fn frame(&self, _k: usize) -> Vec<u8> {
        let line = 4 * WIDTH;
        let mut all = self.system.frame();
        all.truncate(line * (HEIGHT - OVERSCAN));
        all.split_off(line * OVERSCAN)
    }

    fn take_audio(&mut self, _k: usize) -> Vec<i16> {
        self.system.take_audio()
    }

    fn press(&mut self, pads: [u16; PORTS]) {
        for (port, &pressed) in pads[..2].iter().enumerate() {
            self.system.set_buttons(port, buttons(pressed));
        }
    }

    /// The console's button, rather than its switch: some cartridges go to
    /// their next game with it.
    fn reset(&mut self) {
        self.system.press_reset();
    }

    fn senses(&self) -> Senses {
        Senses {
            zapper: true,
            codes: true,
            ..Senses::default()
        }
    }

    fn set_gun(&mut self, gun: Option<Gun>) {
        let gun = gun.map(|g| Zapper {
            at: g.at.map(|(x, y)| (x, y.saturating_add(OVERSCAN as u8))),
            trigger: g.trigger,
        });
        self.system.set_zapper(gun);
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

    fn save_state(&mut self) -> Vec<u8> {
        self.system.save_state()
    }

    /// On the console of the state's region: files of other names, as a
    /// room's members have, may tell another.
    fn load_state(&mut self, data: &[u8]) -> Result<()> {
        let refused = match self.system.load_state(data) {
            Err(Error::StateMismatch) => Error::StateMismatch.to_string(),
            other => return other.map_err(|e| e.to_string()),
        };
        for region in [Region::Ntsc, Region::Pal, Region::Dendy] {
            let Ok(mut system) = System::new(&self.rom, Some(region)) else {
                continue;
            };
            if region != self.system.region() && system.load_state(data).is_ok() {
                *self.system = system;
                return Ok(());
            }
        }
        Err(refused)
    }
}
