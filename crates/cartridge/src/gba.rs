//! The Game Boy Advance.

use crate::{Core, Look, PORTS, Result, Senses, Start, pad};
use texel_gba::card::Card;
use texel_gba::codes::{self, Code};
use texel_gba::link::{Link, MOST};
use texel_gba::{CLOCK, FRAME, HEIGHT, System, WIDTH, button};

const BUTTONS: [(u16, u16); 12] = [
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
    (pad::L1, button::L),
    (pad::R1, button::R),
];

fn buttons(pressed: u16) -> u16 {
    BUTTONS
        .iter()
        .filter(|(bit, _)| pressed & bit != 0)
        .fold(0, |held, (_, b)| held | b)
}

enum Consoles {
    One(Box<System>),
    Linked(Box<Link>),
    /// (Between the two.)
    None,
}

pub struct Gba {
    consoles: Consoles,
    /// The console's own BIOS, which those linked start with too.
    boot: Option<Vec<u8>>,
    /// Those linked have wireless adapters, not a cable.
    wireless: bool,
    /// The time the clocks show when they start, 1970's seconds, local.
    time: u64,
}

impl Gba {
    pub fn new(rom: &[u8], start: &Start) -> Result<Self> {
        let one = System::new(rom, start.boot.as_deref()).map_err(|e| e.to_string())?;
        Ok(Self {
            consoles: Consoles::One(Box::new(one)),
            boot: start.boot.clone(),
            wireless: false,
            time: 0,
        })
    }

    fn all(&self) -> &[System] {
        match &self.consoles {
            Consoles::One(s) => std::slice::from_ref(s),
            Consoles::Linked(l) => l.consoles(),
            Consoles::None => &[],
        }
    }

    fn all_mut(&mut self) -> &mut [System] {
        match &mut self.consoles {
            Consoles::One(s) => std::slice::from_mut(s),
            Consoles::Linked(l) => l.consoles_mut(),
            Consoles::None => &mut [],
        }
    }
}

impl Core for Gba {
    fn count(&self) -> usize {
        self.all().len()
    }

    fn rate(&self) -> f64 {
        f64::from(CLOCK) / f64::from(FRAME)
    }

    fn run_frame(&mut self) {
        match &mut self.consoles {
            Consoles::One(s) => s.run_frame(),
            Consoles::Linked(l) => l.run_frame(),
            Consoles::None => {}
        }
    }

    fn size(&self, _k: usize) -> (usize, usize) {
        (WIDTH, HEIGHT)
    }

    fn frame(&self, k: usize) -> Vec<u8> {
        self.all()[k].frame()
    }

    fn take_audio(&mut self, k: usize) -> Vec<i16> {
        self.all_mut()[k].take_audio()
    }

    fn press(&mut self, pads: [u16; PORTS]) {
        let held = pads.map(buttons);
        match self.all_mut() {
            // (A handheld, which both hold.)
            [one] => one.set_buttons(held[0] | held[1]),
            all => all.iter_mut().zip(held).for_each(|(s, held)| s.set_buttons(held)),
        }
    }

    fn reset(&mut self) {
        self.all_mut().iter_mut().for_each(System::reset);
    }

    fn reset_first(&mut self) {
        self.all_mut()[0].reset();
    }

    fn rumble(&self, k: usize) -> bool {
        self.all().get(k).is_some_and(System::rumble)
    }

    fn senses(&self) -> Senses {
        let one = &self.all()[0];
        Senses {
            tilt: one.has_tilt(),
            gyro: one.has_gyro(),
            light: one.has_light(),
            links: (MOST - 1) as u8,
            bare: true,
            wireless: true,
            cards: one.has_cards(),
            codes: true,
            ..Senses::default()
        }
    }

    fn set_tilt(&mut self, k: usize, left: f32, up: f32) {
        if let Some(s) = self.all_mut().get_mut(k) {
            let whole = |v: f32| (v * 32_767.0) as i16;
            s.set_tilt(whole(-left), whole(-up));
            // (One cartridge has both: the stick turns it then.)
            s.set_gyro(whole(-left));
        }
    }

    fn set_light(&mut self, light: u8) {
        self.all_mut().iter_mut().for_each(|s| s.set_light(light));
    }

    fn takes_cards(&self) -> bool {
        self.all().iter().any(System::has_cards)
    }

    fn show_cards(&mut self, file: &[u8]) -> Result<()> {
        let Some(reader) = self.all_mut().iter_mut().find(|s| s.has_cards()) else {
            return Err("there is no e-Reader here".to_owned());
        };
        let cards = Card::read(file)
            .ok_or("no dot code was found in it (a .raw or .bin file, or a picture of one strip alone)")?;
        if !reader.show_cards(cards) {
            return Err("too many cards are waiting to be read".to_owned());
        }
        Ok(())
    }

    fn check_code(&self, code: &str) -> Result<()> {
        codes::parse(code).map(drop)
    }

    fn check_codes(&self, all: &[&str]) -> Vec<Result<()>> {
        codes::parse_all(all).into_iter().map(|c| c.map(drop)).collect()
    }

    fn set_codes(&mut self, all: &[&str]) {
        let codes: Vec<Code> = codes::parse_all(all)
            .into_iter()
            .filter_map(Result::ok)
            .flatten()
            .collect();
        self.all_mut()[0].set_codes(codes);
    }

    fn plug(&mut self, rom: &[u8], _look: Look) -> Result<()> {
        let other = if rom.is_empty() {
            System::empty(self.boot.as_deref())
        } else {
            System::new(rom, self.boot.as_deref())
        };
        let mut other = other.map_err(|e| e.to_string())?;
        other.set_clock(self.time);
        self.consoles = match std::mem::replace(&mut self.consoles, Consoles::None) {
            Consoles::One(first) => Consoles::Linked(Box::new(Link::new(*first, other))),
            Consoles::Linked(mut link) => {
                link.add(other);
                Consoles::Linked(link)
            }
            Consoles::None => Consoles::None,
        };
        self.set_wireless(self.wireless);
        Ok(())
    }

    fn set_wireless(&mut self, on: bool) {
        self.wireless = on;
        if let Consoles::Linked(l) = &mut self.consoles {
            l.set_wireless(on);
        }
    }

    fn is_wireless(&self) -> bool {
        self.wireless
    }

    fn unplug(&mut self, k: usize) {
        self.consoles = match std::mem::replace(&mut self.consoles, Consoles::None) {
            Consoles::Linked(link) => match link.remove(k) {
                Ok(link) => Consoles::Linked(Box::new(link)),
                Err(first) => Consoles::One(first),
            },
            other => other,
        };
    }

    fn has_battery(&self, k: usize) -> bool {
        self.all()[k].has_battery()
    }

    fn battery(&mut self, k: usize, _now: u64) -> Vec<u8> {
        self.all_mut()[k].battery()
    }

    fn battery_size(&self, k: usize) -> usize {
        self.all()[k].battery_size()
    }

    fn is_battery_size(&self, k: usize, len: usize) -> bool {
        self.all()[k].is_battery_size(len)
    }

    fn set_battery(&mut self, k: usize, data: &[u8], _now: u64) -> Result<()> {
        self.all_mut()[k].set_battery(data).map_err(|e| e.to_string())
    }

    fn take_written(&mut self, k: usize) -> bool {
        self.all_mut()[k].take_battery_written()
    }

    fn has_clock(&self) -> bool {
        self.all().iter().any(System::has_clock)
    }

    fn set_time(&mut self, local: u64) {
        self.time = local;
        self.all_mut().iter_mut().for_each(|s| s.set_clock(local));
    }

    fn hold_clock(&mut self, held: bool) {
        self.all_mut().iter_mut().for_each(|s| s.hold_clock(held));
    }

    fn skip_clock(&mut self, seconds: u64) {
        self.time += seconds;
        self.all_mut().iter_mut().for_each(|s| s.skip_clock(seconds));
    }

    fn save_state(&mut self) -> Vec<u8> {
        match &self.consoles {
            Consoles::Linked(l) => l.save_state(),
            Consoles::One(s) => s.save_state(),
            Consoles::None => Vec::new(),
        }
    }

    fn load_state(&mut self, data: &[u8]) -> Result<()> {
        match &mut self.consoles {
            Consoles::One(s) => s.load_state(data),
            Consoles::Linked(l) => l.load_state(data).map(|()| self.wireless = l.is_wireless()),
            Consoles::None => Ok(()),
        }
        .map_err(|e| e.to_string())
    }
}
