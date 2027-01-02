//! The Game Boys.

use crate::{Core, Look, PORTS, Result, Senses, Start, pad};
use texel_gb::codes::{self, Code};
use texel_gb::link::Link;
use texel_gb::{CLOCK, FRAME, GREENS, GREYS, Header, Model, System, button};

/// The buttons, and the Game Boy's at the same place under the thumb: A on
/// the right, B on the left or below.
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

enum Consoles {
    One(Box<System>),
    Two(Box<Link>),
    /// (Between the two.)
    None,
}

pub struct Gb {
    consoles: Consoles,
}

fn console(rom: &[u8], look: Look, boot: Option<&[u8]>) -> Result<System> {
    let header = Header::read(rom).map_err(|e| e.to_string())?;
    let model = match look {
        // (A game for the Game Boy Color alone does not run in another.)
        Look::Super if !header.cgb_only => Model::Sgb,
        Look::Color => Model::Cgb,
        _ => System::model_for(&header),
    };
    let mut system = System::new(rom, model, boot).map_err(|e| e.to_string())?;
    shade(&mut system, look);
    Ok(system)
}

fn shade(system: &mut System, look: Look) {
    system.set_shades([if look == Look::Greys { GREYS } else { GREENS }; 3]);
}

impl Gb {
    pub fn new(rom: &[u8], start: &Start) -> Result<Self> {
        let one = console(rom, start.look, start.boot.as_deref())?;
        Ok(Self {
            consoles: Consoles::One(Box::new(one)),
        })
    }

    fn all(&self) -> &[System] {
        match &self.consoles {
            Consoles::One(s) => std::slice::from_ref(s),
            Consoles::Two(l) => &l.consoles,
            Consoles::None => &[],
        }
    }

    fn all_mut(&mut self) -> &mut [System] {
        match &mut self.consoles {
            Consoles::One(s) => std::slice::from_mut(s),
            Consoles::Two(l) => &mut l.consoles,
            Consoles::None => &mut [],
        }
    }
}

impl Core for Gb {
    fn count(&self) -> usize {
        self.all().len()
    }

    fn rate(&self) -> f64 {
        f64::from(CLOCK) / f64::from(FRAME)
    }

    fn run_frame(&mut self) {
        match &mut self.consoles {
            Consoles::One(s) => s.run_frame(),
            Consoles::Two(l) => l.run_frame(),
            Consoles::None => {}
        }
    }

    fn size(&self, k: usize) -> (usize, usize) {
        self.all()[k].size()
    }

    fn frame(&self, k: usize) -> Vec<u8> {
        self.all()[k].frame()
    }

    fn take_audio(&mut self, k: usize) -> Vec<i16> {
        self.all_mut()[k].take_audio()
    }

    fn press(&mut self, pads: [u16; PORTS]) {
        let [first, second, ..] = pads.map(buttons);
        match self.all_mut() {
            [a, b] => {
                a.set_buttons(first);
                b.set_buttons(second);
            }
            // The Super Game Boy has two controllers; any other, one that
            // both hold.
            [one] if one.model() == Model::Sgb => one.set_pads([first, second, 0, 0]),
            [one] => one.set_buttons(first | second),
            _ => {}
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
            camera: one.has_camera(),
            printer: true,
            links: 1,
            codes: true,
            ..Senses::default()
        }
    }

    fn set_tilt(&mut self, k: usize, left: f32, up: f32) {
        if let Some(s) = self.all_mut().get_mut(k) {
            s.set_tilt([left, up].map(|v| (v * 256.0) as i16));
        }
    }

    fn set_view(&mut self, k: usize, view: &[u8]) {
        if let Some(s) = self.all_mut().get_mut(k) {
            s.set_view(view);
        }
    }

    fn plug_printer(&mut self, on: bool) {
        self.all_mut()[0].plug_printer(on);
    }

    fn take_print(&mut self) -> Option<Vec<u8>> {
        self.all_mut()[0].take_print()
    }

    fn set_look(&mut self, look: Look) {
        self.all_mut().iter_mut().for_each(|s| shade(s, look));
    }

    fn check_code(&self, code: &str) -> Result<()> {
        codes::parse(code).map(drop)
    }

    fn set_codes(&mut self, all: &[&str]) {
        let codes: Vec<Code> = all.iter().filter_map(|c| codes::parse(c).ok()).flatten().collect();
        self.all_mut()[0].set_codes(codes);
    }

    fn plug(&mut self, rom: &[u8], look: Look) -> Result<()> {
        let second = console(rom, look, None)?;
        self.consoles = match std::mem::replace(&mut self.consoles, Consoles::None) {
            Consoles::One(mut first) => {
                first.plug_printer(false);
                Consoles::Two(Box::new(Link::new([*first, second])))
            }
            other => other,
        };
        Ok(())
    }

    fn unplug(&mut self, _k: usize) {
        self.consoles = match std::mem::replace(&mut self.consoles, Consoles::None) {
            Consoles::Two(two) => {
                let [first, _] = two.consoles;
                Consoles::One(Box::new(first))
            }
            other => other,
        };
    }

    fn has_battery(&self, k: usize) -> bool {
        self.all()[k].has_battery()
    }

    fn battery(&mut self, k: usize, now: u64) -> Vec<u8> {
        self.all_mut()[k].battery(now)
    }

    fn battery_size(&self, k: usize) -> usize {
        self.all()[k].battery_size()
    }

    fn is_battery_size(&self, k: usize, len: usize) -> bool {
        self.all()[k].is_battery_size(len)
    }

    fn set_battery(&mut self, k: usize, data: &[u8], now: u64) -> Result<()> {
        self.all_mut()[k].set_battery(data, now).map_err(|e| e.to_string())
    }

    fn take_written(&mut self, k: usize) -> bool {
        self.all_mut()[k].take_battery_written()
    }

    fn has_clock(&self) -> bool {
        self.all().iter().any(System::has_clock)
    }

    fn hold_clock(&mut self, held: bool) {
        self.all_mut().iter_mut().for_each(|s| s.hold_clock(held));
    }

    fn skip_clock(&mut self, seconds: u64) {
        self.all_mut().iter_mut().for_each(|s| s.skip_clock(seconds));
    }

    fn save_state(&mut self) -> Vec<u8> {
        match &self.consoles {
            Consoles::Two(l) => l.save_state(),
            Consoles::One(s) => s.save_state(),
            Consoles::None => Vec::new(),
        }
    }

    fn load_state(&mut self, data: &[u8]) -> Result<()> {
        match &mut self.consoles {
            Consoles::One(s) => s.load_state(data),
            Consoles::Two(l) => l.load_state(data),
            Consoles::None => Ok(()),
        }
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_by_their_place() {
        assert_eq!(buttons(0), 0);
        assert_eq!(buttons(pad::CIRCLE | pad::CROSS), button::A | button::B);
        assert_eq!(buttons(pad::RIGHT | pad::START), button::RIGHT | button::START);
        // The shoulders and the sticks' buttons do nothing.
        assert_eq!(buttons(0x0F06), 0);
    }
}
