//! The console as `texel-cartridge` plays any: a PlayStation's controllers,
//! saves, states, cheat codes, and Game Boy cartridges linked by Transfer
//! Paks.

use crate::codes::{self, Code};
use crate::{Device, Held, Options, System, button};
use texel_cartridge::{Core, Look, PORTS, Result, Senses, Start, pad};

/// The PlayStation's controller held as the N64's: the stick under the left
/// thumb, the C buttons on the right one; Z under either trigger.
const BUTTONS: [(u16, u16); 15] = [
    (pad::CROSS, button::A),
    (pad::SQUARE, button::B),
    (pad::TRIANGLE, button::C_UP),
    (pad::CIRCLE, button::C_RIGHT),
    (pad::START, button::START),
    (pad::L3, button::C_LEFT),
    (pad::R3, button::C_DOWN),
    (pad::UP, button::UP),
    (pad::RIGHT, button::RIGHT),
    (pad::DOWN, button::DOWN),
    (pad::LEFT, button::LEFT),
    (pad::L1, button::L),
    (pad::R1, button::R),
    (pad::L2, button::Z),
    (pad::R2, button::Z),
];

/// What the stick gives at its most, and how far from its middle counts.
const MOST: f32 = 82.0;
const STILL: f32 = 0.08;
/// At its corners each way gives `MOST` by this and one (70).
const CORNER: f32 = 0.17;

/// A stick's two halves (0 to 255, right and down) as the console reads
/// its own: right and up. Its gate is an octagon: a gamepad's circle reaches
/// each of its sides.
fn stick([x, y]: [u8; 2]) -> [i8; 2] {
    let [x, y] = [f32::from(x) - 128.0, 128.0 - f32::from(y)].map(|v| (v / 127.0).clamp(-1.0, 1.0));
    let far = x.hypot(y);
    if far < STILL {
        return [0; 2];
    }
    let pushed = ((far - STILL) / (1.0 - STILL)).min(1.0);
    let (long, short) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
    [x, y].map(|v| (v * pushed * MOST / (long + CORNER * short)).round() as i8)
}

fn held(pressed: u16, sticks: [u8; 4]) -> Held {
    let mut buttons = BUTTONS
        .iter()
        .filter(|(bit, _)| pressed & bit != 0)
        .fold(0, |held, (_, b)| held | b);
    let [_, _, x, y] = sticks;
    for (on, b) in [
        (x < 0x40, button::C_LEFT),
        (x > 0xC0, button::C_RIGHT),
        (y < 0x40, button::C_UP),
        (y > 0xC0, button::C_DOWN),
    ] {
        if on {
            buttons |= b;
        }
    }
    Held {
        buttons,
        stick: stick([sticks[0], sticks[1]]),
    }
}

pub struct N64 {
    system: Box<System>,
    pads: [u16; PORTS],
    sticks: [[u8; 4]; PORTS],
    /// The controllers with a Transfer Pak, each with its cartridge, in the
    /// order they were linked; and which is to have the next.
    places: Vec<usize>,
    next: Option<usize>,
    /// Frames the cartridge's clock counted of a second; it must wait.
    counted: u32,
    held: bool,
}

impl N64 {
    pub fn new(rom: &[u8], start: &Start) -> Result<Self> {
        let options = Options { small: start.small };
        Ok(Self {
            system: Box::new(System::new(rom, options).map_err(|e| e.to_string())?),
            pads: [0; PORTS],
            sticks: [[0x80; 4]; PORTS],
            places: Vec::new(),
            next: None,
            counted: 0,
            held: false,
        })
    }

    /// The console itself (which stays where it is in memory).
    pub fn system_mut(&mut self) -> &mut System {
        &mut self.system
    }

    /// The controller with the `k`th cartridge (the first, the console's own:
    /// none).
    fn place(&self, k: usize) -> Option<usize> {
        Some(self.places.get(k.checked_sub(1)?).copied().unwrap_or(PORTS))
    }

    fn hold(&mut self, port: usize) {
        self.system.set_held(port, held(self.pads[port], self.sticks[port]));
    }
}

impl Core for N64 {
    fn rate(&self) -> f64 {
        self.system.rate()
    }

    /// (States are of megabytes, and what draws must be done by then.)
    fn is_heavy(&self) -> bool {
        true
    }

    fn kept_every(&self) -> u32 {
        30
    }

    fn own(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn about(&self) -> String {
        format!("{:?}", self.system.compiled())
    }

    fn run_frame(&mut self) {
        self.system.run_frame();
        self.counted += u32::from(!self.held);
        if self.counted >= self.system.rate().round() as u32 {
            self.counted = 0;
            let now = self.system.clock();
            self.system.set_clock(now + 1);
        }
    }

    fn size(&self, _k: usize) -> (usize, usize) {
        self.system.size()
    }

    fn pixel(&self) -> f64 {
        // (The picture fills a television's, however many pixels it has.)
        let (w, h) = self.system.size();
        4.0 / 3.0 * h as f64 / w as f64
    }

    fn frame(&self, _k: usize) -> Vec<u8> {
        self.system.picture().pixels.clone()
    }

    fn take_audio(&mut self, _k: usize) -> Vec<i16> {
        self.system.take_audio()
    }

    fn press(&mut self, pads: [u16; PORTS]) {
        self.pads = pads;
        (0..PORTS).for_each(|port| self.hold(port));
    }

    fn set_sticks(&mut self, port: usize, sticks: [u8; 4]) {
        if let Some(s) = self.sticks.get_mut(port) {
            *s = sticks;
            self.hold(port);
        }
    }

    fn set_present(&mut self, port: usize, there: bool) {
        if port < PORTS {
            self.system
                .set_device(port, if there { Device::Pad } else { Device::None });
        }
    }

    fn set_pak(&mut self, port: usize, name: &str) {
        if !self.places.contains(&port) {
            self.system.set_pak(port, name);
        }
    }

    fn reset(&mut self) {
        self.system.reset();
    }

    fn rumble(&self, k: usize) -> bool {
        self.system.rumble(k)
    }

    fn senses(&self) -> Senses {
        let about = self.system.header().about;
        Senses {
            codes: true,
            four: true,
            sticks: true,
            pak: Some(self.system.usual_pak()),
            transfer: about.transfer,
            links: PORTS as u8,
            ..Senses::default()
        }
    }

    fn check_code(&self, code: &str) -> Result<()> {
        codes::parse(code).map(drop)
    }

    fn set_codes(&mut self, all: &[&str]) {
        let codes: Vec<Code> = all.iter().filter_map(|c| codes::parse(c).ok()).flatten().collect();
        self.system.set_codes(codes);
    }

    /// A Game Boy's cartridge, in a controller's Transfer Pak.
    fn plug(&mut self, rom: &[u8], _look: Look) -> Result<()> {
        let free = |port: &usize| *port < PORTS && !self.places.contains(port);
        let port = self.next.take().filter(free).or_else(|| (0..PORTS).find(free));
        let port = port.ok_or("every controller has one already")?;
        self.system.plug_game_boy(port, rom).map_err(|e| e.to_string())?;
        self.places.push(port);
        Ok(())
    }

    fn place_next(&mut self, port: usize) {
        self.next = Some(port);
    }

    fn unplug(&mut self, k: usize) {
        if (1..=self.places.len()).contains(&k) {
            let port = self.places.remove(k - 1);
            self.system.set_pak(port, self.system.usual_pak());
        }
    }

    fn has_battery(&self, k: usize) -> bool {
        match self.place(k) {
            None => self.system.has_battery(),
            Some(port) => self.system.game_boy(port).is_some_and(|t| !t.cart.ram.is_empty()),
        }
    }

    fn battery(&mut self, k: usize, now: u64) -> Vec<u8> {
        match self.place(k) {
            None => self.system.battery(),
            Some(port) => self
                .system
                .game_boy(port)
                .map_or_else(Vec::new, |t| t.cart.battery(now)),
        }
    }

    fn battery_size(&self, k: usize) -> usize {
        match self.place(k) {
            None => self.system.battery().len(),
            Some(port) => self.system.game_boy(port).map_or(0, |t| t.cart.kept_size()),
        }
    }

    fn is_battery_size(&self, k: usize, len: usize) -> bool {
        if k == 0 {
            self.system.is_battery_size(len)
        } else {
            len >= self.battery_size(k)
        }
    }

    fn set_battery(&mut self, k: usize, data: &[u8], now: u64) -> Result<()> {
        match self.place(k) {
            None => self.system.set_battery(data).map_err(|e| e.to_string()),
            Some(port) => match self.system.game_boy_mut(port) {
                Some(t) => t.cart.set_battery(data, now).map_err(|e| e.to_string()),
                None => Err("there is no cartridge there".to_owned()),
            },
        }
    }

    fn take_written(&mut self, k: usize) -> bool {
        match self.place(k) {
            None => self.system.take_battery_written(),
            Some(port) => self
                .system
                .game_boy_mut(port)
                .is_some_and(|t| std::mem::take(&mut t.cart.written)),
        }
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

    /// (First the Transfer Paks' places, and the part of a second counted.)
    fn save_state(&mut self) -> Vec<u8> {
        let mut state = vec![0xFF; PORTS];
        for (to, port) in state.iter_mut().zip(&self.places) {
            *to = *port as u8;
        }
        state.extend(self.counted.to_le_bytes());
        state.extend(self.system.save_state());
        state
    }

    fn load_state(&mut self, data: &[u8]) -> Result<()> {
        let (head, state) = data.split_first_chunk::<8>().ok_or("a damaged state")?;
        let places: Vec<usize> = head[..PORTS]
            .iter()
            .map(|p| usize::from(*p))
            .filter(|p| *p < PORTS)
            .collect();
        let once = (0..PORTS).all(|port| places.iter().filter(|p| **p == port).count() <= 1);
        if !once || places.len() != self.places.len() {
            return Err("this state is with other Game Boy cartridges".to_owned());
        }
        let was = std::mem::replace(&mut self.places, places.clone());
        self.system.move_game_boys(&was, &places);
        if let Err(e) = self.system.load_state(state) {
            self.system.move_game_boys(&places, &was);
            self.places = was;
            return Err(e.to_string());
        }
        self.counted = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        // (Held now, not when it was saved.)
        (0..PORTS).for_each(|port| self.hold(port));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticks_as_the_consoles() {
        assert_eq!(stick([0x80, 0x80]), [0, 0]);
        assert_eq!(stick([0xFF, 0x80]), [82, 0]);
        assert_eq!(stick([0x80, 0x00]), [0, 82]);
        // In a corner, as far as a circle goes there, or beyond it.
        assert_eq!(stick([0xDA, 0x26]), [70, 70]);
        assert_eq!(stick([0xFF, 0x01]), [70, 70]);
        let h = held(pad::CROSS | pad::L2, [0x80, 0x80, 0x80, 0xFF]);
        assert_eq!(h.buttons, button::A | button::Z | button::C_DOWN);
    }
}
