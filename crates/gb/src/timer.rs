//! The divider, the timer it drives, and the serial port, which has its
//! clock from it too.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Reload {
    #[default]
    None,
    /// TIMA went over and reads 0, for a cycle.
    Over,
    /// TMA is being copied into it, for another.
    Loading,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Timer {
    /// The divider's 16 bits, counting clocks: DIV is the high ones.
    pub div: u16,
    tima: u8,
    tma: u8,
    tac: u8,
    reload: Reload,
}

impl Timer {
    /// Whether the divider's bit TIMA counts the falls of is set.
    fn signal(&self) -> bool {
        const BIT: [u16; 4] = [9, 3, 5, 7];
        self.tac & 4 != 0 && self.div >> BIT[usize::from(self.tac & 3)] & 1 != 0
    }

    fn count(&mut self) {
        self.tima = self.tima.wrapping_add(1);
        if self.tima == 0 {
            self.reload = Reload::Over;
        }
    }

    /// A machine cycle. True: interrupt.
    pub fn cycle(&mut self) -> bool {
        let interrupt = self.reload == Reload::Over;
        self.reload = if interrupt {
            self.tima = self.tma;
            Reload::Loading
        } else {
            Reload::None
        };
        self.set_div(self.div.wrapping_add(4));
        interrupt
    }

    fn set_div(&mut self, div: u16) {
        let before = self.signal();
        self.div = div;
        if before && !self.signal() {
            self.count();
        }
    }

    pub fn read(&self, reg: u16) -> u8 {
        match reg & 3 {
            0 => (self.div >> 8) as u8,
            1 => self.tima,
            2 => self.tma,
            _ => self.tac | 0xF8,
        }
    }

    /// True: interrupt.
    pub fn write(&mut self, reg: u16, v: u8) -> bool {
        match reg & 3 {
            0 => self.set_div(0),
            1 => match self.reload {
                Reload::Loading => {}
                _ => {
                    self.tima = v;
                    self.reload = Reload::None;
                }
            },
            2 => {
                self.tma = v;
                if self.reload == Reload::Loading {
                    self.tima = v;
                }
            }
            _ => {
                let before = self.signal();
                self.tac = v & 7;
                if before && !self.signal() {
                    self.count();
                    // Over by this, it is loaded at once.
                    if self.reload == Reload::Over {
                        self.reload = Reload::Loading;
                        self.tima = self.tma;
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Serial {
    pub data: u8,
    pub control: u8,
    /// Bits still to go, of a transfer this console gives the clock of.
    left: u8,
    /// What comes in meanwhile.
    incoming: u8,
    /// What goes out, whole. (In a save state's later part.)
    #[serde(skip)]
    pub out: u8,
    /// A byte went out: for what is at the cable's other end to answer,
    /// before the next instruction.
    #[serde(skip)]
    pub sent: Option<u8>,
}

impl Serial {
    pub fn read(&self, reg: u16, cgb: bool) -> u8 {
        if reg & 1 != 0 {
            self.data
        } else {
            self.control | if cgb { 0x7C } else { 0x7E }
        }
    }

    pub fn write(&mut self, reg: u16, v: u8) {
        if reg & 1 != 0 {
            self.data = v;
            return;
        }
        self.control = v & 0x83;
        self.left = 0;
        if v & 0x81 == 0x81 {
            self.left = 8;
            // Nobody there: the line stays high.
            self.incoming = 0xFF;
            self.out = self.data;
        }
    }

    /// A byte comes from the console at the other end, which gives the clock:
    /// what goes back at the same time, and whether this one waited for it.
    pub fn hear(&mut self, v: u8) -> (u8, bool) {
        if self.control & 0x81 != 0x80 {
            return (0xFF, false);
        }
        self.control &= 0x7F;
        (std::mem::replace(&mut self.data, v), true)
    }

    /// The divider went from `before` to `after`. True: interrupt.
    pub fn clock(&mut self, before: u16, after: u16, cgb: bool) -> bool {
        if self.left == 0 {
            return false;
        }
        let bit = if cgb && self.control & 2 != 0 { 3 } else { 8 };
        if before & !after & (1 << bit) == 0 {
            return false;
        }
        self.data = self.data << 1 | self.incoming >> 7;
        self.incoming <<= 1;
        self.left -= 1;
        if self.left == 0 {
            self.control &= 0x7F;
            self.sent = Some(self.out);
            return true;
        }
        false
    }
}
