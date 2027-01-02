//! A Transfer Pak: a Game Boy's cartridge, seen from a controller.

use crate::Error;
use serde::{Deserialize, Serialize};
use texel_gb::{Cart, Header};

#[derive(Clone, Serialize, Deserialize)]
pub struct Transfer {
    on: bool,
    access: bool,
    /// Access was let or stopped since its state was last read.
    changed: bool,
    bank: u8,
    pub cart: Cart,
}

impl Transfer {
    pub fn new(rom: &[u8]) -> Result<Self, Error> {
        let header = Header::read(rom).map_err(|_| Error::NotAGameBoys)?;
        Ok(Self {
            on: false,
            access: false,
            changed: false,
            bank: 0,
            cart: Cart::new(rom, &header),
        })
    }

    fn place(&self, at: u16) -> u16 {
        u16::from(self.bank) << 14 | at & 0x3FFF
    }

    pub fn read(&mut self, at: u16) -> [u8; 32] {
        match at >> 12 {
            0x8 | 0x9 => [if self.on { 0x84 } else { 0 }; 32],
            0xB if self.on => {
                let state = if self.access { 0x89 } else { 0x80 };
                [state | if std::mem::take(&mut self.changed) { 4 } else { 0 }; 32]
            }
            0xC.. if self.on && self.access => std::array::from_fn(|k| {
                let at = self.place(at + k as u16);
                match at >> 13 {
                    0..=3 => self.cart.read_rom(at),
                    5 => self.cart.read_ram(at),
                    _ => 0,
                }
            }),
            _ => [0; 32],
        }
    }

    pub fn write(&mut self, at: u16, v: &[u8; 32]) {
        match at >> 12 {
            0x8 | 0x9 => match v[0] {
                0x84 => self.on = true,
                0xFE => (self.on, self.access) = (false, false),
                _ => {}
            },
            0xA if self.on => self.bank = v[0] & 3,
            0xB if self.on => {
                let access = v[0] & 1 != 0;
                self.changed |= access != self.access;
                self.access = access;
            }
            0xC.. if self.on && self.access => {
                for (k, v) in v.iter().enumerate() {
                    let at = self.place(at + k as u16);
                    match at >> 13 {
                        0..=3 => self.cart.write_rom(at, *v),
                        5 => self.cart.write_ram(at, *v),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}
