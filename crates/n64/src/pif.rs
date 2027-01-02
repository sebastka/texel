//! The PIF: 64 bytes of memory in which the game leaves commands for the
//! controllers and the cartridge's EEPROM and clock, all on lines of one
//! kind, and finds the answers.

use crate::cart::{Cic, Kept};
use crate::pak::{Pak, data_crc};
use serde::{Deserialize, Serialize};

/// What is plugged in a controller's place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Device {
    None,
    #[default]
    Pad,
    Mouse,
}

/// A controller's buttons, as the console has them.
pub mod button {
    pub const A: u16 = 0x8000;
    pub const B: u16 = 0x4000;
    pub const Z: u16 = 0x2000;
    pub const START: u16 = 0x1000;
    pub const UP: u16 = 0x0800;
    pub const DOWN: u16 = 0x0400;
    pub const LEFT: u16 = 0x0200;
    pub const RIGHT: u16 = 0x0100;
    pub const L: u16 = 0x0020;
    pub const R: u16 = 0x0010;
    pub const C_UP: u16 = 0x0008;
    pub const C_DOWN: u16 = 0x0004;
    pub const C_LEFT: u16 = 0x0002;
    pub const C_RIGHT: u16 = 0x0001;
}

/// How a controller is held: its stick from -80 to 80 or so, right and up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub buttons: u16,
    pub stick: [i8; 2],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Port {
    pub device: Device,
    pub held: Held,
    /// A mouse's moves not told yet: right and up.
    pub moved: [i32; 2],
    pub pak: Pak,
    /// Its Controller Pak's, while another is plugged in.
    pub kept: Option<Box<[u8]>>,
    /// It was changed since the game last asked.
    pub swapped: bool,
}

impl Default for Port {
    fn default() -> Self {
        Self {
            device: Device::Pad,
            held: Held::default(),
            moved: [0; 2],
            pak: Pak::None,
            kept: None,
            swapped: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Pif {
    #[serde(with = "crate::big")]
    pub ram: Box<[u8]>,
    pub ports: [Port; 4],
    /// There are commands to run each time it is read.
    set_up: bool,
    /// The cartridge's clock: seconds since 1970, and whether the game
    /// stopped it.
    pub has_clock: bool,
    pub clock: i64,
    clock_control: u16,
    seed: u8,
    hard: bool,
}

/// Of the cartridge: EEPROM.
pub struct Eeprom<'a> {
    pub kept: Kept,
    pub data: &'a mut [u8],
    pub written: &'a mut bool,
}

impl Pif {
    pub fn new(cic: Cic, has_clock: bool) -> Self {
        let mut ram = vec![0; 64];
        // What the cartridge's start-up program is given.
        ram[0x26] = cic.seed();
        ram[0x27] = cic.seed();
        Self {
            ram: ram.into(),
            ports: Default::default(),
            set_up: false,
            has_clock,
            clock: 0,
            clock_control: 0x0200,
            seed: cic.seed(),
            hard: cic == Cic::X105,
        }
    }

    /// After a write: what its last byte asks for.
    pub fn told(&mut self) {
        let what = self.ram[63];
        if what & 1 != 0 {
            self.set_up = true;
            self.ram[63] &= !1;
        }
        if what & 2 != 0 {
            if self.hard {
                self.challenge();
            }
            self.ram[63] = 0;
        }
        if what & 8 != 0 {
            self.ram[63] &= !8;
        }
        if what & 0x30 != 0 {
            self.ram[63] = 0x80;
        }
    }

    /// The cartridge's chip is asked to prove it is there: thirty half-bytes
    /// and as many back.
    fn challenge(&mut self) {
        const FIRST: [u8; 16] = [4, 7, 10, 7, 14, 5, 14, 1, 12, 15, 8, 15, 6, 3, 6, 9];
        const OTHER: [u8; 16] = [4, 1, 10, 7, 14, 5, 14, 1, 12, 9, 8, 5, 6, 3, 12, 9];
        // (Done: games put something here first, and look.)
        self.ram[0x2E..0x30].fill(0);
        let (mut key, mut other) = (0xB_u8, false);
        for k in 0..30 {
            let at = 0x30 + k / 2;
            let shift = if k & 1 == 0 { 4 } else { 0 };
            let asked = self.ram[at] >> shift & 15;
            let answer = key.wrapping_add(asked.wrapping_mul(5)) & 15;
            self.ram[at] = self.ram[at] & !(15 << shift) | answer << shift;
            key = if other { OTHER } else { FIRST }[usize::from(answer)];
            let negative = answer & 8 != 0;
            let size = if negative { !answer } else { answer } & 7;
            let mut change = if size % 3 == 1 { negative } else { !negative };
            if other && matches!(answer, 1 | 9) {
                change = true;
            }
            if other && matches!(answer, 11 | 14) {
                change = false;
            }
            other = change;
        }
    }

    /// Runs the commands; gives how many bytes went over the lines.
    pub fn run(&mut self, mut eeprom: Eeprom) -> u32 {
        if !self.set_up {
            return 0;
        }
        let mut went = 0;
        let (mut at, mut channel) = (0, 0);
        while at < 63 && channel < 6 {
            let sent = self.ram[at];
            match sent {
                // This one sits out.
                0x00 => {
                    channel += 1;
                    at += 1;
                    continue;
                }
                0xFD => {
                    channel += 1;
                    at += 1;
                    continue;
                }
                0xFE => break,
                0xFF => {
                    at += 1;
                    continue;
                }
                _ => {}
            }
            let sent = usize::from(sent & 63);
            if at + 1 >= 64 {
                break;
            }
            let due = usize::from(self.ram[at + 1] & 63);
            let (from, to) = (at + 2, at + 2 + sent);
            if to + due > 64 {
                break;
            }
            let command: Vec<u8> = self.ram[from..to].to_vec();
            let answer = if channel < 4 {
                self.port(channel, &command, due)
            } else {
                self.cartridge(&command, due, &mut eeprom)
            };
            went += (sent + due) as u32;
            match answer {
                Some(a) => {
                    for (k, b) in a.iter().take(due).enumerate() {
                        self.ram[to + k] = *b;
                    }
                    if a.len() != due {
                        self.ram[at + 1] |= 0x40;
                    }
                }
                None => self.ram[at + 1] |= 0x80,
            }
            at = to + due;
            channel += 1;
        }
        went
    }

    fn port(&mut self, n: usize, command: &[u8], due: usize) -> Option<Vec<u8>> {
        let port = &mut self.ports[n];
        match (port.device, *command.first()?) {
            (Device::None, _) => None,
            (Device::Pad, 0x00 | 0xFF) => {
                let there = match port.pak {
                    Pak::None => 2,
                    _ if std::mem::take(&mut port.swapped) => 3,
                    _ => 1,
                };
                Some(vec![0x05, 0x00, there])
            }
            (Device::Pad, 0x01) => {
                let Held { mut buttons, mut stick } = port.held;
                // Both shoulders and Start: the stick's middle is here.
                let centre = button::L | button::R | button::START;
                if buttons & centre == centre {
                    buttons = buttons & !button::START | 0x0080;
                    stick = [0; 2];
                }
                let [high, low] = buttons.to_be_bytes();
                Some(vec![high, low, stick[0] as u8, stick[1] as u8])
            }
            (Device::Pad, 0x02) => {
                let at = u16::from_be_bytes([*command.get(1)?, *command.get(2)?]) & !31;
                let data = port.pak.read(at);
                let crc = data_crc(&data);
                let crc = if matches!(port.pak, Pak::None) { !crc } else { crc };
                let mut out = data.to_vec();
                out.push(crc);
                out.truncate(due);
                Some(out)
            }
            (Device::Pad, 0x03) => {
                let at = u16::from_be_bytes([*command.get(1)?, *command.get(2)?]) & !31;
                let data: [u8; 32] = command.get(3..35)?.try_into().ok()?;
                port.pak.write(at, &data);
                let crc = data_crc(&data);
                Some(vec![if matches!(port.pak, Pak::None) { !crc } else { crc }])
            }
            (Device::Mouse, 0x00 | 0xFF) => Some(vec![0x02, 0x00, 0x00]),
            (Device::Mouse, 0x01) => {
                let [x, y] = &mut port.moved;
                let take = |v: &mut i32| {
                    let now = (*v).clamp(-127, 127);
                    *v -= now;
                    now as i8 as u8
                };
                let (x, y) = (take(x), take(y));
                let [high, low] = port.held.buttons.to_be_bytes();
                Some(vec![high, low, x, y])
            }
            _ => None,
        }
    }

    fn cartridge(&mut self, command: &[u8], due: usize, eeprom: &mut Eeprom) -> Option<Vec<u8>> {
        let what = *command.first()?;
        match what {
            0x00 | 0xFF if eeprom.kept.is_eeprom() => {
                Some(vec![0, if eeprom.kept == Kept::Eeprom16k { 0xC0 } else { 0x80 }, 0])
            }
            0x04 if eeprom.kept.is_eeprom() => {
                let at = usize::from(*command.get(1)?) * 8;
                Some(eeprom.data.get(at..at + 8).map_or(vec![0; 8], <[u8]>::to_vec))
            }
            0x05 if eeprom.kept.is_eeprom() => {
                let at = usize::from(*command.get(1)?) * 8;
                if let (Some(to), Some(v)) = (eeprom.data.get_mut(at..at + 8), command.get(2..10)) {
                    to.copy_from_slice(v);
                    *eeprom.written = true;
                }
                Some(vec![0])
            }
            0x06 if self.has_clock => Some(vec![0x00, 0x10, if self.clock_control & 4 != 0 { 0x80 } else { 0 }]),
            0x07 if self.has_clock => {
                let mut out = match command.get(1)? {
                    0 => {
                        let [high, low] = self.clock_control.to_be_bytes();
                        vec![high, low, 0, 0, 0, 0, 0, 0]
                    }
                    2 => crate::clock::digits(self.clock).to_vec(),
                    _ => vec![0; 8],
                };
                out.push(0);
                Some(out)
            }
            0x08 if self.has_clock => {
                match command.get(1)? {
                    0 => self.clock_control = u16::from_be_bytes([*command.get(2)?, *command.get(3)?]),
                    2 if self.clock_control & 0x0200 == 0 => {
                        if let Some(t) = command.get(2..10).and_then(crate::clock::seconds) {
                            self.clock = t;
                        }
                    }
                    _ => {}
                }
                Some(vec![0; due.max(1)])
            }
            _ => None,
        }
    }

    pub fn seed(&self) -> u8 {
        self.seed
    }
}
