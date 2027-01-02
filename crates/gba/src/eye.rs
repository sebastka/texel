//! The e-Reader's camera and its light, which see the dot codes of cards
//! pulled past them.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::backup::Backup;
use crate::card::Card;

/// A picture's lines, those between two, and the pixels of a line.
const LINES: u16 = 246;
const BETWEEN: u16 = 34;
const PIXELS: i32 = 320;
/// How far a card goes from one picture to the next, in pixels: the game
/// reads them at twice that as well.
const PULL: i32 = 20;
/// Pictures without a card, before one.
const BEFORE: u16 = 20;
/// Strips that can wait: twice what the largest games have.
const MOST: usize = 24;
/// Where in the Flash memory what was measured at the factory is, twice.
const MEASURED: [usize; 2] = [0xD000, 0xE000];
const NAME: &[u8] = b"Card-E Reader 2001\0\0";

mod control {
    pub const DATA: u8 = 1 << 0;
    pub const CLOCK: u8 = 1 << 1;
    pub const OUT: u8 = 1 << 2;
    /// The light, and the interrupt.
    pub const LIGHT: u8 = 1 << 3;
    pub const SCAN: u8 = 1 << 4;
    pub const POWER: u8 = 1 << 6;
    /// Of the second: a line is there.
    pub const LINE: u8 = 1 << 1;
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Eye {
    control: [u8; 2],
    light: [u8; 2],
    reset: u16,
    spare: u16,
    /// How bright the white is, by parts of the picture.
    edges: Vec<u8>,
    serial: Serial,
    line: u16,
    /// The game was told of it, and has not answered.
    told: bool,
    pixels: Vec<u8>,
    /// The card in front of it and how far that is; and those to come.
    card: Option<Card>,
    at: i32,
    cards: VecDeque<Card>,
    waits: u16,
}

impl Default for Eye {
    fn default() -> Self {
        Self {
            control: [0; 2],
            light: [0; 2],
            reset: 0,
            spare: 0,
            edges: vec![0; 0x30],
            serial: Serial::default(),
            line: 0,
            told: false,
            pixels: vec![0; 40],
            card: None,
            at: 0,
            cards: VecDeque::new(),
            waits: 0,
        }
    }
}

impl Eye {
    pub fn is_whole(&self) -> bool {
        self.edges.len() == 0x30 && self.pixels.len() == 40 && self.card.iter().chain(&self.cards).all(Card::is_whole)
    }

    pub fn show(&mut self, cards: Vec<Card>) -> bool {
        let fits = self.cards.len() + cards.len() <= MOST;
        if fits {
            self.cards.extend(cards);
        }
        fits
    }

    /// What was measured at the factory, if the Flash memory lacks it.
    pub fn measure(backup: &mut Backup) {
        let mut all = vec![0; 0x1000];
        all[..NAME.len()].copy_from_slice(NAME);
        all[0x16..0x46].fill(0x30);
        all[0x46] = 0x1B;
        all[0x47] = 0x0B;
        all[0x48..0x4A].copy_from_slice(&0x1000u16.to_le_bytes());
        all[0x4E] = 0x77;
        // The camera of the second kind, which asks for less.
        all[0x52] = 2;
        let sum: u32 = all
            .as_chunks()
            .0
            .iter()
            .map(|v| u32::from(u16::from_le_bytes(*v)))
            .sum();
        let sum = !(sum + (sum >> 16)) as u16;
        all[0x14..0x16].copy_from_slice(&sum.to_le_bytes());
        backup.fill(MEASURED, NAME.len(), &all);
    }

    /// A line of the console's picture went by: about the time the camera
    /// takes for one of its own. True: the game is told that it is there.
    pub fn tick(&mut self) -> bool {
        let on = control::SCAN | control::POWER;
        if self.control[0] & on != on {
            return false;
        }
        let line = self.line;
        self.line += 1;
        if line >= LINES {
            if self.line == LINES + BETWEEN {
                self.line = 0;
                if self.control[0] & control::LIGHT != 0 {
                    self.pull();
                }
            }
            return false;
        }
        self.pixels.fill(0);
        if let Some(card) = &self.card {
            let y = i32::from(line) - (i32::from(LINES) - i32::from(card.height)) / 2;
            for x in (0..PIXELS).filter(|x| card.is_dark(x + self.at, y)) {
                self.pixels[39 - x as usize / 8] |= 1 << (x % 8);
            }
        }
        self.control[1] |= control::LINE;
        let told = std::mem::replace(&mut self.told, self.control[0] & control::LIGHT != 0);
        !told && self.told
    }

    /// The card moves on, or the next one comes.
    fn pull(&mut self) {
        if let Some(card) = &self.card {
            self.at += PULL;
            if self.at > i32::from(card.width) {
                self.card = None;
                self.waits = 0;
            }
        } else if self.waits < BEFORE {
            self.waits += 1;
        } else if let Some(card) = self.cards.pop_front() {
            self.card = Some(card);
            self.at = -PIXELS;
        }
    }

    /// Whether these are its registers, in the ROM's last part.
    #[inline]
    pub fn is_at(at: u32) -> bool {
        at & 0x01FF_FFFF >= 0x01F8_0000
    }

    pub fn read(&self, at: u32) -> u16 {
        match at >> 17 & 3 {
            0 => self.spare,
            1 => self.reset,
            2 => match at & 0xFE {
                i @ 0..0x28 => u16::from_le_bytes([self.pixels[i as usize], self.pixels[i as usize + 1]]),
                // (The lightest of each part: white.)
                0x28..0x88 => 0x7F,
                _ => 0,
            },
            _ => 0xFFFF,
        }
    }

    pub fn write(&mut self, at: u32, v: u16) {
        match at >> 17 & 3 {
            0 => self.spare = v & 0xF,
            1 => self.reset = v & 0x10A | 4,
            _ => {}
        }
    }

    /// Its registers over the last part of the Flash memory.
    pub fn read8(&self, at: u32) -> Option<u8> {
        let i = (at & 0xFFFF).checked_sub(0xFF80)? as usize & 0x3F;
        Some(match i {
            0..0x30 => self.edges[i],
            0x30 => {
                let out = self.control[0] & control::OUT != 0;
                let data = if out {
                    self.control[0] & control::DATA
                } else {
                    u8::from(self.serial.says)
                };
                self.control[0] & !control::DATA | data
            }
            0x31 => self.control[1] | 0x80,
            0x32 | 0x33 => self.light[i - 0x32],
            _ => 0,
        })
    }

    /// False: this is not one of them.
    pub fn write8(&mut self, at: u32, v: u8) -> bool {
        let Some(i) = (at & 0xFFFF).checked_sub(0xFF80) else {
            return false;
        };
        let i = i as usize & 0x3F;
        match i {
            0..0x30 => self.edges[i] = v & 0x7F,
            0x30 => {
                if v & !self.control[0] & control::SCAN != 0 {
                    self.line = 0;
                }
                self.control[0] = v & 0x7F;
                let data = v & control::OUT == 0 || v & control::DATA != 0;
                self.serial.wires(v & control::CLOCK != 0, data);
            }
            // (Only the camera sets the line's.)
            0x31 => self.control[1] = v & 0x30 | self.control[1] & v & control::LINE,
            0x32 | 0x33 => self.light[i - 0x32] = v,
            _ => {}
        }
        self.told &= self.control[0] & control::LIGHT != 0 && self.control[1] & control::LINE != 0;
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Byte {
    #[default]
    None,
    /// Which way the next ones go.
    Way,
    Index,
    Write,
    Read,
}

/// The camera's own registers, on two wires.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Serial {
    clock: bool,
    data: bool,
    /// What the camera puts on the data wire.
    says: bool,
    byte: Byte,
    bits: u8,
    shift: u8,
    index: u8,
    registers: std::collections::BTreeMap<u8, u8>,
}

impl Serial {
    fn wires(&mut self, clock: bool, data: bool) {
        let (was, held) = (
            std::mem::replace(&mut self.clock, clock),
            std::mem::replace(&mut self.data, data),
        );
        if was && clock && held != data {
            // It begins, or ends.
            self.byte = if data { Byte::None } else { Byte::Way };
            (self.bits, self.says) = (0, true);
        } else if !was && clock && self.byte != Byte::None {
            match self.bits {
                0..8 => self.shift = self.shift << 1 | u8::from(data),
                // (The console wants no more.)
                _ if self.byte == Byte::Read && data => self.byte = Byte::None,
                _ => {}
            }
            self.bits += 1;
        } else if was && !clock && self.byte != Byte::None {
            self.falls();
        }
    }

    fn falls(&mut self) {
        let reads = self.byte == Byte::Read;
        match self.bits {
            8 if reads => self.says = true,
            // (Heard.)
            8 => self.says = false,
            9 => {
                (self.bits, self.says) = (0, true);
                self.byte = match (self.byte, self.shift) {
                    (Byte::Way, 0x22) => Byte::Index,
                    (Byte::Way | Byte::Read, _) => Byte::Read,
                    (Byte::Index, v) => {
                        self.index = v;
                        Byte::Write
                    }
                    (_, v) => {
                        self.registers.insert(self.index, v);
                        self.index = self.index.wrapping_add(1);
                        Byte::Write
                    }
                };
                if self.byte == Byte::Read {
                    self.shift = self.registers.get(&self.index).copied().unwrap_or(0);
                    self.index = self.index.wrapping_add(1);
                    self.says = self.shift & 0x80 != 0;
                }
            }
            // (The wire's bits come back in below, in their place.)
            _ if reads => self.says = self.shift & 0x80 != 0,
            _ => {}
        }
    }
}
