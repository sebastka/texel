//! What is plugged into the two controller ports: read a bit at a time, by
//! the game or by the console itself at the end of each picture.

use serde::{Deserialize, Serialize};

/// The controller's buttons, in the order its bits come (the first is the
/// highest).
pub mod button {
    pub const B: u16 = 0x8000;
    pub const Y: u16 = 0x4000;
    pub const SELECT: u16 = 0x2000;
    pub const START: u16 = 0x1000;
    pub const UP: u16 = 0x0800;
    pub const DOWN: u16 = 0x0400;
    pub const LEFT: u16 = 0x0200;
    pub const RIGHT: u16 = 0x0100;
    pub const A: u16 = 0x0080;
    pub const X: u16 = 0x0040;
    pub const L: u16 = 0x0020;
    pub const R: u16 = 0x0010;
}

/// What a port has in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Device {
    Nothing,
    #[default]
    Pad,
    /// Four controllers through an adapter: for games of up to five.
    Multitap,
    Mouse,
    SuperScope,
    /// One light gun, or two.
    Justifier,
    Justifiers,
}

/// How the mouse moved since the last frame, and its buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mouse {
    pub right: i16,
    pub down: i16,
    pub buttons: [bool; 2],
}

/// A light gun: where on the picture it points, or away from it, and its
/// buttons (Super Scope: fire, cursor, turbo, pause; Justifier: trigger,
/// start).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gun {
    pub at: Option<(u8, u8)>,
    pub buttons: [bool; 4],
}

/// Controllers at most: one in the first port, four in the second.
pub const PADS: usize = 5;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Port {
    device: Device,
    /// The bits still to come (the next is the highest), for the two
    /// controllers of each half of a multitap, or one.
    bits: [[u32; 2]; 2],
    /// The mouse's speed, which reading it while latched changes.
    speed: u8,
    /// The gun whose turn it is.
    second: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pads {
    /// Held on each controller.
    pub held: [u16; PADS],
    pub mice: [Mouse; 2],
    pub guns: [Gun; 2],
    /// Super Scope: what was seen held, so that it fires once.
    fired: bool,
    turbo: bool,
    was: [bool; 4],
    /// Before the game first reads a mouse's movement, it adds up.
    moved: [[i16; 2]; 2],
    ports: [Port; 2],
    /// Bits read of each port since its latch, for `asked`.
    #[serde(skip)]
    read: [u8; 2],
    /// Of a multitap, each half's.
    #[serde(skip)]
    halves: [u8; 2],
    /// For tools: a mouse was read on these ports, a multitap's second half
    /// too.
    #[serde(skip)]
    pub asked: [bool; 3],
    strobe: bool,
}

impl Pads {
    pub fn plug(&mut self, port: usize, device: Device) {
        if let Some(p) = self.ports.get_mut(port)
            && p.device != device
        {
            *p = Port {
                device,
                ..Port::default()
            };
        }
    }

    pub fn plugged(&self, port: usize) -> Device {
        self.ports[port & 1].device
    }

    /// At the start of a frame: what moved since.
    pub fn start_frame(&mut self) {
        for (sum, m) in self.moved.iter_mut().zip(&mut self.mice) {
            sum[0] = sum[0].saturating_add(std::mem::take(&mut m.right));
            sum[1] = sum[1].saturating_add(std::mem::take(&mut m.down));
        }
    }

    pub fn strobe(&mut self, on: bool) {
        if self.strobe == on {
            return;
        }
        self.strobe = on;
        for port in 0..2 {
            if on {
                let p = &mut self.ports[port];
                p.second = !p.second;
            } else {
                self.latch(port);
            }
        }
    }

    /// Takes what is held: it is then read bit by bit.
    fn latch(&mut self, port: usize) {
        // (After the 16 bits of a controller come ones.)
        let pad = |held: u16| u32::from(held) << 16 | 0xFFFF;
        self.read[port] = 0;
        if port == 1 {
            self.halves = [0; 2];
        }
        let p = &self.ports[port];
        self.ports[port].bits = match p.device {
            Device::Nothing => [[0; 2]; 2],
            Device::Pad => [[pad(self.held[port]), 0]; 2],
            Device::Multitap if port == 1 => [
                [pad(self.held[1]), pad(self.held[2])],
                [pad(self.held[3]), pad(self.held[4])],
            ],
            Device::Multitap => [[pad(self.held[0]), 0]; 2],
            Device::Mouse => [[self.mouse(port), 0]; 2],
            Device::SuperScope => [[self.scope(), 0]; 2],
            Device::Justifier | Device::Justifiers => [[self.justifier(port), 0]; 2],
        };
    }

    fn mouse(&mut self, port: usize) -> u32 {
        let speed = self.ports[port].speed;
        let [right, down] = std::mem::take(&mut self.moved[port]);
        let part = |v: i16| {
            // (Faster the more it moves, as its speed is set.)
            let far = u32::from(v.unsigned_abs());
            let far = match speed {
                0 => far,
                1 => far * 3 / 2,
                _ => far * 2,
            };
            u32::from(v < 0) << 7 | far.min(127)
        };
        let m = self.mice[port];
        u32::from(m.buttons[1]) << 23
            | u32::from(m.buttons[0]) << 22
            | u32::from(speed) << 20
            | 1 << 16
            | part(down) << 8
            | part(right)
    }

    fn scope(&mut self) -> u32 {
        let gun = self.guns[0];
        let [fire, cursor, turbo, pause] = gun.buttons;
        let new = |k: usize| gun.buttons[k] && !self.was[k];
        if new(2) {
            self.turbo = !self.turbo;
        }
        let fires = fire && (self.turbo || new(0));
        let pauses = pause && new(3);
        self.was = [fire, cursor, turbo, pause];
        u32::from(fires) << 31
            | u32::from(cursor) << 30
            | u32::from(self.turbo) << 29
            | u32::from(pauses) << 28
            | u32::from(gun.at.is_none()) << 25
            | 0xFF_FFFF
    }

    fn justifier(&self, port: usize) -> u32 {
        let [one, two] = self.guns.map(|g| g.buttons);
        let both = self.ports[port].device == Device::Justifiers;
        0x000E_5500
            | u32::from(one[0]) << 7
            | u32::from(both && two[0]) << 6
            | u32::from(one[1]) << 5
            | u32::from(both && two[1]) << 4
            | u32::from(self.ports[port].second) << 3
    }

    /// The next two bits of a port. `select`: which half of a multitap is
    /// asked.
    pub fn read(&mut self, port: usize, select: bool) -> u8 {
        let strobe = self.strobe;
        if strobe {
            self.latch(port);
        }
        let p = &mut self.ports[port];
        match p.device {
            Device::Nothing => return 0,
            // (So that games know of it.)
            Device::Multitap if strobe && port == 1 => return 2,
            Device::Mouse if strobe => {
                p.speed = (p.speed + 1) % 3;
                return 0;
            }
            _ => {}
        }
        if !strobe {
            self.read[port] = self.read[port].saturating_add(1);
            self.asked[port] |= p.device == Device::Mouse && self.read[port] == 24;
            if p.device == Device::Multitap && port == 1 {
                self.halves[usize::from(!select)] += u8::from(self.halves[usize::from(!select)] < 16);
                self.asked[2] |= self.halves == [16, 16];
            }
        }
        let half = usize::from(p.device == Device::Multitap && !select);
        let mut out = 0;
        for (k, bits) in p.bits[half].iter_mut().enumerate() {
            out |= ((*bits >> 31) as u8) << k;
            if !strobe {
                *bits = *bits << 1 | u32::from(k == 0 || p.device == Device::Multitap);
            }
        }
        out
    }

    /// Where the gun in the second port sees the beam: a line, and the dot
    /// in it.
    pub fn seen(&self) -> Option<(u16, u16)> {
        let p = &self.ports[1];
        let gun = match p.device {
            Device::SuperScope => self.guns[0],
            Device::Justifier if !p.second => self.guns[0],
            Device::Justifiers => self.guns[usize::from(p.second)],
            _ => return None,
        };
        let (x, y) = gun.at?;
        Some((u16::from(y) + 1, u16::from(x) + 40))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(pads: &mut Pads, port: usize, select: bool, n: usize) -> (u32, u32) {
        (0..n).fold((0, 0), |(a, b), _| {
            let v = u32::from(pads.read(port, select));
            (a << 1 | v & 1, b << 1 | v >> 1)
        })
    }

    #[test]
    fn a_controller() {
        let mut pads = Pads::default();
        pads.held[0] = button::A | button::START;
        pads.strobe(true);
        pads.strobe(false);
        assert_eq!(bits(&mut pads, 0, true, 20), (0x1080F, 0));
    }

    #[test]
    fn four_through_one() {
        let mut pads = Pads::default();
        pads.plug(1, Device::Multitap);
        pads.held = [1 << 15, 2 << 8, 3 << 8, 4 << 8, 5 << 8];
        pads.strobe(true);
        assert_eq!(pads.read(1, true), 2);
        pads.strobe(false);
        assert_eq!(bits(&mut pads, 1, true, 16), (2 << 8, 3 << 8));
        assert_eq!(bits(&mut pads, 1, false, 16), (4 << 8, 5 << 8));
    }

    #[test]
    fn a_mouse() {
        let mut pads = Pads::default();
        pads.plug(0, Device::Mouse);
        pads.mice[0] = Mouse {
            right: -5,
            down: 3,
            buttons: [true, false],
        };
        pads.start_frame();
        pads.strobe(true);
        pads.strobe(false);
        assert_eq!(bits(&mut pads, 0, true, 32).0, 0x0041_0385);
    }
}
