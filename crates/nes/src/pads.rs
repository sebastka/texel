//! What is plugged in: controllers, read a button at a time, and the light
//! gun.

use serde::{Deserialize, Serialize};

/// The bits of the buttons held.
pub mod button {
    pub const A: u8 = 0x01;
    pub const B: u8 = 0x02;
    pub const SELECT: u8 = 0x04;
    pub const START: u8 = 0x08;
    pub const UP: u8 = 0x10;
    pub const DOWN: u8 = 0x20;
    pub const LEFT: u8 = 0x40;
    pub const RIGHT: u8 = 0x80;
}

/// A light gun: where it points, `None` away from the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Zapper {
    pub at: Option<(u8, u8)>,
    pub trigger: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pads {
    pub held: [u8; 4],
    /// Four controllers, by an adapter.
    pub four: bool,
    pub gun: Option<Zapper>,
    /// Someone speaks into the Famicom's second controller.
    pub voice: bool,
    strobe: bool,
    /// What is still to be read, the next in bit 0: the controllers of each
    /// port, and of the Famicom's expansion port.
    ports: [u32; 2],
    extra: [u32; 2],
    /// The cycle each was last read in.
    last: [u64; 2],
}

impl Pads {
    fn latch(&mut self) {
        for i in 0..2 {
            let first = u32::from(self.held[i]);
            let third = u32::from(self.held[i + 2]);
            (self.ports[i], self.extra[i]) = if self.four {
                // (The adapter for four tells what it is after them.)
                (first | third << 8 | [0x08, 0x04][i] << 16 | 0xFF00_0000, third | !0xFF)
            } else {
                (first | !0xFF, 0)
            };
        }
    }

    pub fn write(&mut self, v: u8) {
        let strobe = v & 1 != 0;
        if self.strobe || strobe {
            self.latch();
        }
        self.strobe = strobe;
    }

    /// Of port `i`, in the cycle `now`. `light`: the gun sees some.
    pub fn read(&mut self, i: usize, now: u64, light: bool) -> u8 {
        if self.strobe {
            self.latch();
        }
        // (Reads in cycles that follow each other are one to a controller.)
        if self.last[i] + 1 == now && !self.strobe {
            self.ports[i] = self.ports[i] << 1 | self.ports[i] & 1;
            self.extra[i] = self.extra[i] << 1 | self.extra[i] & 1;
        }
        self.last[i] = now;
        let mut v = (self.ports[i] & 1) as u8 | (self.extra[i] as u8 & 1) << 1;
        if !self.strobe {
            self.ports[i] = self.ports[i] >> 1 | 1 << 31;
            self.extra[i] = self.extra[i] >> 1 | self.extra[i] & 1 << 31;
        }
        if i == 0 && self.voice {
            v |= 4;
        }
        if i == 1
            && let Some(gun) = self.gun
        {
            v = v & 2 | u8::from(!light) << 3 | u8::from(gun.trigger) << 4;
        }
        v
    }
}
