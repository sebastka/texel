//! The SM83, the processor of both consoles. Each access to memory takes a
//! machine cycle (4 clocks), during which the rest of the console goes on.

use serde::{Deserialize, Serialize};

use crate::bus::Bus;

const Z: u8 = 0x80;
const N: u8 = 0x40;
const H: u8 = 0x20;
const C: u8 = 0x10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum State {
    #[default]
    Running,
    Halted,
    /// STOP, until a button is pressed.
    Stopped,
    /// An opcode that does not exist: only a reset helps.
    Locked,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Cpu {
    pub a: u8,
    pub f: u8,
    /// B, C, D, E, H, L.
    pub r: [u8; 6],
    pub sp: u16,
    pub pc: u16,
    pub ime: bool,
    /// EI was the last instruction: interrupts come after the next one.
    ei: bool,
    state: State,
    /// HALT with an interrupt waiting and IME off: the next opcode is read
    /// twice.
    halt_bug: bool,
}

impl Cpu {
    pub fn is_locked(&self) -> bool {
        self.state == State::Locked
    }

    fn pair(&self, i: usize) -> u16 {
        u16::from_be_bytes([self.r[2 * i], self.r[2 * i + 1]])
    }

    pub fn set_pair(&mut self, i: usize, v: u16) {
        [self.r[2 * i], self.r[2 * i + 1]] = v.to_be_bytes();
    }

    fn hl(&self) -> u16 {
        self.pair(2)
    }

    fn fetch(&mut self, bus: &mut Bus) -> u8 {
        let v = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }

    fn fetch16(&mut self, bus: &mut Bus) -> u16 {
        u16::from_le_bytes([self.fetch(bus), self.fetch(bus)])
    }

    fn push(&mut self, bus: &mut Bus, v: u16) {
        let [hi, lo] = v.to_be_bytes();
        bus.idle();
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, hi);
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, lo);
    }

    fn pop(&mut self, bus: &mut Bus) -> u16 {
        let lo = bus.read(self.sp);
        let hi = bus.read(self.sp.wrapping_add(1));
        self.sp = self.sp.wrapping_add(2);
        u16::from_be_bytes([hi, lo])
    }

    /// Operand `i` of an opcode: B, C, D, E, H, L, (HL), A.
    fn get(&mut self, bus: &mut Bus, i: u8) -> u8 {
        match i {
            6 => bus.read(self.hl()),
            7 => self.a,
            _ => self.r[usize::from(i)],
        }
    }

    fn set(&mut self, bus: &mut Bus, i: u8, v: u8) {
        match i {
            6 => bus.write(self.hl(), v),
            7 => self.a = v,
            _ => self.r[usize::from(i)] = v,
        }
    }

    fn condition(&self, i: u8) -> bool {
        match i & 3 {
            0 => self.f & Z == 0,
            1 => self.f & Z != 0,
            2 => self.f & C == 0,
            _ => self.f & C != 0,
        }
    }

    /// Runs an instruction, takes an interrupt, or waits a cycle.
    pub fn step(&mut self, bus: &mut Bus) {
        bus.block_transfers(self.state == State::Halted);
        match self.state {
            State::Running => {}
            State::Halted => {
                if bus.interrupts() == 0 {
                    bus.idle();
                    return;
                }
                self.state = State::Running;
            }
            State::Stopped => {
                if !bus.joypad.any_selected() {
                    bus.stopped();
                    return;
                }
                self.state = State::Running;
            }
            State::Locked => {
                bus.idle();
                return;
            }
        }
        if self.ime && bus.interrupts() != 0 {
            self.interrupt(bus);
            return;
        }
        let after_ei = std::mem::take(&mut self.ei);
        self.ime |= after_ei;
        let op = self.fetch(bus);
        if std::mem::take(&mut self.halt_bug) {
            self.pc = self.pc.wrapping_sub(1);
        }
        self.execute(bus, op, after_ei);
    }

    fn interrupt(&mut self, bus: &mut Bus) {
        self.ime = false;
        self.ei = false;
        bus.idle();
        bus.idle();
        let [hi, lo] = self.pc.to_be_bytes();
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, hi);
        // Which one is told here: the write may have been to IE, and then
        // there may be none left.
        let waiting = bus.interrupts();
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, lo);
        self.pc = if waiting == 0 {
            0
        } else {
            let which = waiting.trailing_zeros() as u8;
            bus.acknowledge(which);
            0x40 + 8 * u16::from(which)
        };
        bus.idle();
    }

    fn execute(&mut self, bus: &mut Bus, op: u8, after_ei: bool) {
        let (x, y, z) = (op >> 6, (op >> 3) & 7, op & 7);
        match (x, z) {
            (0, 0) => match y {
                0 => {}
                1 => {
                    let at = self.fetch16(bus);
                    let [lo, hi] = self.sp.to_le_bytes();
                    bus.write(at, lo);
                    bus.write(at.wrapping_add(1), hi);
                }
                2 => {
                    self.pc = self.pc.wrapping_add(1);
                    if !bus.switch_speed() {
                        self.state = State::Stopped;
                    }
                }
                3 => self.jr(bus, true),
                _ => self.jr(bus, self.condition(y - 4)),
            },
            (0, 1) => {
                let i = usize::from(y >> 1);
                if y & 1 == 0 {
                    let v = self.fetch16(bus);
                    if i == 3 {
                        self.sp = v;
                    } else {
                        self.set_pair(i, v);
                    }
                } else {
                    let v = if i == 3 { self.sp } else { self.pair(i) };
                    let hl = self.hl();
                    let (sum, carry) = hl.overflowing_add(v);
                    self.f =
                        self.f & Z | if (hl & 0xFFF) + (v & 0xFFF) > 0xFFF { H } else { 0 } | if carry { C } else { 0 };
                    self.set_pair(2, sum);
                    bus.idle();
                }
            }
            (0, 2) => {
                let at = match y >> 1 {
                    0 => self.pair(0),
                    1 => self.pair(1),
                    k => {
                        let hl = self.hl();
                        self.set_pair(2, if k == 2 { hl.wrapping_add(1) } else { hl.wrapping_sub(1) });
                        hl
                    }
                };
                if y & 1 == 0 {
                    bus.write(at, self.a);
                } else {
                    self.a = bus.read(at);
                }
            }
            (0, 3) => {
                let i = usize::from(y >> 1);
                let by = if y & 1 == 0 { 1 } else { u16::MAX };
                if i == 3 {
                    self.sp = self.sp.wrapping_add(by);
                } else {
                    self.set_pair(i, self.pair(i).wrapping_add(by));
                }
                bus.idle();
            }
            (0, 4) => {
                let v = self.get(bus, y).wrapping_add(1);
                self.f = self.f & C | zero(v) | if v & 0xF == 0 { H } else { 0 };
                self.set(bus, y, v);
            }
            (0, 5) => {
                let v = self.get(bus, y).wrapping_sub(1);
                self.f = self.f & C | N | zero(v) | if v & 0xF == 0xF { H } else { 0 };
                self.set(bus, y, v);
            }
            (0, 6) => {
                let v = self.fetch(bus);
                self.set(bus, y, v);
            }
            (0, _) => match y {
                0..=3 => {
                    self.a = self.shift(y, self.a);
                    self.f &= C;
                }
                4 => self.daa(),
                5 => {
                    self.a = !self.a;
                    self.f |= N | H;
                }
                6 => self.f = self.f & Z | C,
                _ => self.f = (self.f & (Z | C)) ^ C,
            },
            (1, 6) if y == 6 => {
                if bus.interrupts() != 0 && !self.ime {
                    self.halt_bug = true;
                } else if bus.interrupts() != 0 && after_ei {
                    // The interrupt returns to the HALT.
                    self.pc = self.pc.wrapping_sub(1);
                } else {
                    self.state = State::Halted;
                }
            }
            (1, _) => {
                let v = self.get(bus, z);
                self.set(bus, y, v);
            }
            (2, _) => {
                let v = self.get(bus, z);
                self.alu(y, v);
            }
            (_, 0) => match y {
                0..=3 => {
                    bus.idle();
                    if self.condition(y) {
                        self.pc = self.pop(bus);
                        bus.idle();
                    }
                }
                4 => {
                    let at = 0xFF00 | u16::from(self.fetch(bus));
                    bus.write(at, self.a);
                }
                5 => {
                    self.sp = self.sp_plus(bus);
                    bus.idle();
                    bus.idle();
                }
                6 => {
                    let at = 0xFF00 | u16::from(self.fetch(bus));
                    self.a = bus.read(at);
                }
                _ => {
                    let v = self.sp_plus(bus);
                    self.set_pair(2, v);
                    bus.idle();
                }
            },
            (_, 1) => match y {
                0 | 2 | 4 => {
                    let v = self.pop(bus);
                    self.set_pair(usize::from(y >> 1), v);
                }
                6 => {
                    let [a, f] = self.pop(bus).to_be_bytes();
                    (self.a, self.f) = (a, f & 0xF0);
                }
                1 | 3 => {
                    self.pc = self.pop(bus);
                    bus.idle();
                    if y == 3 {
                        self.ime = true;
                    }
                }
                5 => self.pc = self.hl(),
                _ => {
                    self.sp = self.hl();
                    bus.idle();
                }
            },
            (_, 2) => match y {
                0..=3 => {
                    let to = self.fetch16(bus);
                    if self.condition(y) {
                        self.pc = to;
                        bus.idle();
                    }
                }
                4 => bus.write(0xFF00 | u16::from(self.r[1]), self.a),
                5 => {
                    let at = self.fetch16(bus);
                    bus.write(at, self.a);
                }
                6 => self.a = bus.read(0xFF00 | u16::from(self.r[1])),
                _ => {
                    let at = self.fetch16(bus);
                    self.a = bus.read(at);
                }
            },
            (_, 3) => match y {
                0 => {
                    self.pc = self.fetch16(bus);
                    bus.idle();
                }
                1 => self.prefixed(bus),
                6 => {
                    self.ime = false;
                    self.ei = false;
                }
                7 => self.ei = !self.ime,
                _ => self.state = State::Locked,
            },
            (_, 4) => {
                if y > 3 {
                    self.state = State::Locked;
                    return;
                }
                let to = self.fetch16(bus);
                if self.condition(y) {
                    self.push(bus, self.pc);
                    self.pc = to;
                }
            }
            (_, 5) => match y {
                0 | 2 | 4 => self.push(bus, self.pair(usize::from(y >> 1))),
                6 => self.push(bus, u16::from_be_bytes([self.a, self.f])),
                1 => {
                    let to = self.fetch16(bus);
                    self.push(bus, self.pc);
                    self.pc = to;
                }
                _ => self.state = State::Locked,
            },
            (_, 6) => {
                let v = self.fetch(bus);
                self.alu(y, v);
            }
            _ => {
                self.push(bus, self.pc);
                self.pc = u16::from(y) * 8;
            }
        }
    }

    fn jr(&mut self, bus: &mut Bus, taken: bool) {
        let by = self.fetch(bus) as i8;
        if taken {
            self.pc = self.pc.wrapping_add_signed(i16::from(by));
            bus.idle();
        }
    }

    /// SP and a signed byte; the flags are of the low byte's sum.
    fn sp_plus(&mut self, bus: &mut Bus) -> u16 {
        let by = self.fetch(bus);
        let lo = self.sp as u8;
        self.f = if (lo & 0xF) + (by & 0xF) > 0xF { H } else { 0 } | if lo.checked_add(by).is_none() { C } else { 0 };
        self.sp.wrapping_add_signed(i16::from(by as i8))
    }

    fn alu(&mut self, what: u8, v: u8) {
        let a = self.a;
        let carry = u8::from(self.f & C != 0 && matches!(what, 1 | 3));
        let (result, flags) = match what {
            0 | 1 => {
                let sum = u16::from(a) + u16::from(v) + u16::from(carry);
                let half = (a & 0xF) + (v & 0xF) + carry > 0xF;
                (sum as u8, if half { H } else { 0 } | if sum > 0xFF { C } else { 0 })
            }
            2 | 3 | 7 => {
                let borrow = u16::from(a) < u16::from(v) + u16::from(carry);
                let half = (a & 0xF) < (v & 0xF) + carry;
                (
                    a.wrapping_sub(v).wrapping_sub(carry),
                    N | if half { H } else { 0 } | if borrow { C } else { 0 },
                )
            }
            4 => (a & v, H),
            5 => (a ^ v, 0),
            _ => (a | v, 0),
        };
        self.f = flags | zero(result);
        if what != 7 {
            self.a = result;
        }
    }

    /// RLC, RRC, RL, RR, SLA, SRA, SWAP, SRL.
    fn shift(&mut self, what: u8, v: u8) -> u8 {
        let carry = u8::from(self.f & C != 0);
        let (result, out) = match what {
            0 => (v.rotate_left(1), v >> 7),
            1 => (v.rotate_right(1), v & 1),
            2 => (v << 1 | carry, v >> 7),
            3 => (v >> 1 | carry << 7, v & 1),
            4 => (v << 1, v >> 7),
            5 => (v >> 1 | v & 0x80, v & 1),
            6 => (v.rotate_left(4), 0),
            _ => (v >> 1, v & 1),
        };
        self.f = zero(result) | if out != 0 { C } else { 0 };
        result
    }

    fn prefixed(&mut self, bus: &mut Bus) {
        let op = self.fetch(bus);
        let (y, z) = ((op >> 3) & 7, op & 7);
        let v = self.get(bus, z);
        match op >> 6 {
            0 => {
                let v = self.shift(y, v);
                self.set(bus, z, v);
            }
            1 => self.f = self.f & C | H | zero(v & 1 << y),
            2 => self.set(bus, z, v & !(1 << y)),
            _ => self.set(bus, z, v | 1 << y),
        }
    }

    fn daa(&mut self) {
        let mut by = 0;
        let mut carry = self.f & C;
        if self.f & H != 0 || self.f & N == 0 && self.a & 0xF > 9 {
            by |= 0x06;
        }
        if carry != 0 || self.f & N == 0 && self.a > 0x99 {
            by |= 0x60;
            carry = C;
        }
        self.a = if self.f & N != 0 {
            self.a.wrapping_sub(by)
        } else {
            self.a.wrapping_add(by)
        };
        self.f = self.f & N | carry | zero(self.a);
    }
}

fn zero(v: u8) -> u8 {
    if v == 0 { Z } else { 0 }
}
