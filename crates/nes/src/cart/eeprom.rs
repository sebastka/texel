//! The little memories some of Bandai's cartridges keep a game in, read and
//! written over two wires.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    Idle,
    /// Receiving which device, its address, a byte to write.
    Device,
    Address,
    Write,
    /// Sending.
    Read,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Eeprom {
    pub data: Vec<u8>,
    clock: bool,
    wire: bool,
    stage: Stage,
    /// Bits of this byte done; 9 once it was acknowledged.
    bits: u8,
    byte: u8,
    at: u8,
    /// What it puts on the wire.
    pub out: bool,
}

impl Eeprom {
    /// Of 128 or 256 bytes.
    pub fn new(size: usize) -> Self {
        Self {
            data: vec![0; size],
            clock: false,
            wire: false,
            stage: Stage::Idle,
            bits: 0,
            byte: 0,
            at: 0,
            out: true,
        }
    }

    /// The small one: its first byte is the address already.
    fn is_small(&self) -> bool {
        self.data.len() == 128
    }

    fn cell(&mut self) -> &mut u8 {
        let i = usize::from(self.at) & (self.data.len() - 1);
        &mut self.data[i]
    }

    /// Both wires. True: a byte was written.
    pub fn set(&mut self, clock: bool, wire: bool) -> bool {
        let (was, before) = (
            std::mem::replace(&mut self.clock, clock),
            std::mem::replace(&mut self.wire, wire),
        );
        let mut written = false;
        match (was, clock) {
            (true, true) if before && !wire => {
                (self.stage, self.bits, self.out) = (Stage::Device, 0, true);
            }
            (true, true) if !before && wire => (self.stage, self.out) = (Stage::Idle, true),
            (false, true) => self.rise(wire),
            (true, false) => written = self.fall(),
            _ => {}
        }
        written
    }

    fn rise(&mut self, wire: bool) {
        match self.stage {
            Stage::Idle => {}
            Stage::Read => {
                if self.bits == 8 && wire {
                    // (Nobody wants more.)
                    self.stage = Stage::Idle;
                }
                self.bits += 1;
            }
            _ => {
                if self.bits < 8 {
                    self.byte = self.byte << 1 | u8::from(wire);
                }
                self.bits += 1;
            }
        }
    }

    fn fall(&mut self) -> bool {
        let mut written = false;
        match (self.stage, self.bits) {
            (Stage::Idle, _) => self.out = true,
            (Stage::Read, 9..) => {
                self.at = self.at.wrapping_add(1);
                self.send();
            }
            (Stage::Read, 8) => self.out = true,
            (Stage::Read, n) => self.out = self.byte >> (7 - n) & 1 != 0,
            (_, 8) => {
                written = self.received();
                self.out = self.stage == Stage::Idle;
            }
            (_, 9..) => {
                self.bits = 0;
                self.out = true;
                match self.stage {
                    Stage::Device if self.byte & 1 != 0 => {
                        self.stage = Stage::Read;
                        self.send();
                    }
                    Stage::Device if self.is_small() => self.stage = Stage::Write,
                    Stage::Device => self.stage = Stage::Address,
                    _ => self.stage = Stage::Write,
                }
            }
            _ => {}
        }
        written
    }

    fn send(&mut self) {
        self.byte = *self.cell();
        self.bits = 0;
        self.out = self.byte & 0x80 != 0;
    }

    fn received(&mut self) -> bool {
        match self.stage {
            Stage::Device if self.is_small() => self.at = self.byte >> 1,
            Stage::Device if self.byte & 0xFE != 0xA0 => self.stage = Stage::Idle,
            Stage::Address => self.at = self.byte,
            Stage::Write => {
                *self.cell() = self.byte;
                // (Only the low bits count, within a page.)
                let page = if self.is_small() { 3 } else { 7 };
                self.at = self.at & !page | self.at.wrapping_add(1) & page;
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn is_whole(&self, size: usize) -> bool {
        self.data.len() == size && self.bits < 16
    }
}
