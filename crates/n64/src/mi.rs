//! The MIPS interface: who asks for the processor's attention.

use serde::{Deserialize, Serialize};

pub const SP: u32 = 1;
pub const SI: u32 = 2;
pub const AI: u32 = 4;
pub const VI: u32 = 8;
pub const PI: u32 = 16;
pub const DP: u32 = 32;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Mi {
    pub mode: u32,
    pub raised: u32,
    pub mask: u32,
}

impl Mi {
    pub fn pending(&self) -> bool {
        self.raised & self.mask != 0
    }

    pub fn read(&self, r: usize) -> u32 {
        match r & 3 {
            0 => self.mode,
            1 => 0x0202_0102,
            2 => self.raised,
            _ => self.mask,
        }
    }

    pub fn write(&mut self, r: usize, v: u32) {
        match r & 3 {
            0 => {
                self.mode = self.mode & !0x7F | v & 0x7F;
                for (bit, clear, set) in [(7, 7, 8), (8, 9, 10), (9, 12, 13)] {
                    if v & 1 << clear != 0 {
                        self.mode &= !(1 << bit);
                    }
                    if v & 1 << set != 0 {
                        self.mode |= 1 << bit;
                    }
                }
                if v & 1 << 11 != 0 {
                    self.raised &= !DP;
                }
            }
            3 => {
                for k in 0..6 {
                    if v & 1 << (2 * k) != 0 {
                        self.mask &= !(1 << k);
                    }
                    if v & 2 << (2 * k) != 0 {
                        self.mask |= 1 << k;
                    }
                }
            }
            _ => {}
        }
    }
}
