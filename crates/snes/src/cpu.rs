//! The 65C816: the console's processor (in a 5A22), and the SA-1's.
//!
//! An instruction at a time, each of its bytes and idle cycles told to the
//! bus in order, which keeps the time.

use serde::{Deserialize, Serialize};

/// What a processor is connected to.
pub trait Bus {
    fn read(&mut self, at: u32) -> u8;
    fn write(&mut self, at: u32, v: u8);
    /// A cycle without an access.
    fn idle(&mut self);
    /// The interrupts asked for now: `NMI`, `IRQ`.
    fn asked(&self) -> u8;
    /// The NMI was taken.
    fn take_nmi(&mut self);
    /// Where an interrupt goes, from its vector's address.
    fn vector(&mut self, at: u16) -> u16 {
        let low = self.read(u32::from(at));
        u16::from_le_bytes([low, self.read(u32::from(at) + 1)])
    }
}

pub const NMI: u8 = 1;
pub const IRQ: u8 = 2;

mod flag {
    pub const C: u8 = 0x01;
    pub const Z: u8 = 0x02;
    pub const I: u8 = 0x04;
    pub const D: u8 = 0x08;
    /// X and Y are 8 bits wide.
    pub const X: u8 = 0x10;
    /// A and memory are.
    pub const M: u8 = 0x20;
    pub const V: u8 = 0x40;
    pub const N: u8 = 0x80;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Sleep {
    #[default]
    No,
    /// WAI: until an interrupt is asked for, even one held off.
    Wait,
    /// STP: until a reset.
    Stop,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Cpu {
    pub a: u16,
    pub x: u16,
    pub y: u16,
    pub s: u16,
    pub d: u16,
    pub pc: u16,
    /// The program's bank, and the data's.
    pub pb: u8,
    pub db: u8,
    pub p: u8,
    /// As a 6502.
    pub e: bool,
    sleep: Sleep,
    /// The interrupts asked for before the last cycle: those the next
    /// instruction gives way to.
    due: u8,
}

/// Where an operand's two bytes are.
#[derive(Clone, Copy)]
struct Place {
    low: u32,
    high: u32,
}

impl Place {
    /// In the banks' continuous space.
    fn far(at: u32) -> Self {
        Self {
            low: at & 0xFF_FFFF,
            high: (at + 1) & 0xFF_FFFF,
        }
    }

    /// In bank 0, which it does not leave.
    fn zero(at: u16) -> Self {
        Self {
            low: u32::from(at),
            high: u32::from(at.wrapping_add(1)),
        }
    }
}

impl Cpu {
    pub fn reset(&mut self, bus: &mut impl Bus) {
        *self = Self {
            a: self.a,
            s: 0x01FF,
            p: flag::M | flag::X | flag::I,
            e: true,
            ..Self::default()
        };
        self.pc = bus.vector(0xFFFC);
    }

    /// Starts at an address, as the SA-1's is made to.
    pub fn start(&mut self, pc: u16) {
        *self = Self {
            s: 0x01FF,
            p: flag::M | flag::X | flag::I,
            e: true,
            pc,
            ..Self::default()
        };
    }

    pub fn is_stopped(&self) -> bool {
        self.sleep == Sleep::Stop
    }

    /// Waiting for an interrupt: nothing else happens until one.
    pub fn is_waiting(&self) -> bool {
        self.sleep == Sleep::Wait
    }

    #[inline]
    fn poll(&mut self, bus: &impl Bus) {
        let asked = bus.asked();
        self.due = if self.p & flag::I != 0 { asked & NMI } else { asked };
    }

    #[inline]
    fn read(&mut self, bus: &mut impl Bus, at: u32) -> u8 {
        self.poll(bus);
        bus.read(at)
    }

    #[inline]
    fn write(&mut self, bus: &mut impl Bus, at: u32, v: u8) {
        self.poll(bus);
        bus.write(at, v);
    }

    #[inline]
    fn idle(&mut self, bus: &mut impl Bus) {
        self.poll(bus);
        bus.idle();
    }

    #[inline]
    fn fetch(&mut self, bus: &mut impl Bus) -> u8 {
        let at = u32::from(self.pb) << 16 | u32::from(self.pc);
        self.pc = self.pc.wrapping_add(1);
        self.read(bus, at)
    }

    fn fetch16(&mut self, bus: &mut impl Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    fn read16(&mut self, bus: &mut impl Bus, at: Place) -> u16 {
        let low = self.read(bus, at.low);
        u16::from_le_bytes([low, self.read(bus, at.high)])
    }

    // The stack.

    /// As a 6502, the stack stays in its page.
    fn push(&mut self, bus: &mut impl Bus, v: u8) {
        self.write(bus, u32::from(self.s), v);
        self.s = self.s.wrapping_sub(1);
        self.settle_stack();
    }

    fn pull(&mut self, bus: &mut impl Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        self.settle_stack();
        self.read(bus, u32::from(self.s))
    }

    /// The 65C816's own instructions leave the page on their way.
    fn push_far(&mut self, bus: &mut impl Bus, v: u8) {
        self.write(bus, u32::from(self.s), v);
        self.s = self.s.wrapping_sub(1);
    }

    fn pull_far(&mut self, bus: &mut impl Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        self.read(bus, u32::from(self.s))
    }

    fn push_far16(&mut self, bus: &mut impl Bus, v: u16) {
        let [low, high] = v.to_le_bytes();
        self.push_far(bus, high);
        self.push_far(bus, low);
    }

    fn pull_far16(&mut self, bus: &mut impl Bus) -> u16 {
        let low = self.pull_far(bus);
        u16::from_le_bytes([low, self.pull_far(bus)])
    }

    fn settle_stack(&mut self) {
        if self.e {
            self.s = 0x100 | self.s & 0xFF;
        }
    }

    // Flags.

    fn set(&mut self, flag: u8, on: bool) {
        if on {
            self.p |= flag;
        } else {
            self.p &= !flag;
        }
    }

    fn is(&self, flag: u8) -> bool {
        self.p & flag != 0
    }

    fn nz8(&mut self, v: u8) {
        self.p = self.p & !(flag::N | flag::Z) | v & flag::N | if v == 0 { flag::Z } else { 0 };
    }

    fn nz16(&mut self, v: u16) {
        self.p = self.p & !(flag::N | flag::Z) | (v >> 8) as u8 & flag::N | if v == 0 { flag::Z } else { 0 };
    }

    /// Narrow: 8 bits.
    fn nz(&mut self, narrow: bool, v: u16) {
        if narrow {
            self.nz8(v as u8);
        } else {
            self.nz16(v);
        }
    }

    /// After P changed: what its widths mean.
    fn settle(&mut self) {
        if self.e {
            self.p |= flag::M | flag::X;
        }
        if self.is(flag::X) {
            self.x &= 0xFF;
            self.y &= 0xFF;
        }
    }

    fn set_a(&mut self, v: u16) {
        if self.is(flag::M) {
            self.a = self.a & 0xFF00 | v & 0xFF;
        } else {
            self.a = v;
        }
        self.nz(self.is(flag::M), v);
    }

    // Where operands are.

    fn direct_base(&mut self, bus: &mut impl Bus) -> u16 {
        let o = self.fetch(bus);
        if self.d & 0xFF != 0 {
            self.idle(bus);
        }
        u16::from(o)
    }

    fn direct(&mut self, bus: &mut impl Bus) -> Place {
        let o = self.direct_base(bus);
        Place::zero(self.d.wrapping_add(o))
    }

    fn direct_by(&mut self, bus: &mut impl Bus, by: u16) -> Place {
        let o = self.direct_base(bus);
        self.idle(bus);
        if self.e && self.d & 0xFF == 0 {
            // (As a 6502: within the page.)
            let at = |o: u16| u32::from(self.d | o & 0xFF);
            let o = o.wrapping_add(by);
            return Place {
                low: at(o),
                high: at(o.wrapping_add(1)),
            };
        }
        Place::zero(self.d.wrapping_add(o).wrapping_add(by))
    }

    fn data(&self, at: u16) -> u32 {
        u32::from(self.db) << 16 | u32::from(at)
    }

    /// (d)
    fn indirect(&mut self, bus: &mut impl Bus) -> Place {
        let at = self.direct(bus);
        let to = self.read16(bus, at);
        Place::far(self.data(to))
    }

    /// (d,x)
    fn indexed_indirect(&mut self, bus: &mut impl Bus) -> Place {
        let mut at = self.direct_by(bus, self.x);
        if self.e {
            // (The second byte is always within the page, for this one.)
            at.high = at.low & 0xFF00 | (at.low + 1) & 0xFF;
        }
        let to = self.read16(bus, at);
        Place::far(self.data(to))
    }

    /// The cycle adding an index may take: always for what writes.
    fn index(&mut self, bus: &mut impl Bus, base: u32, by: u16, writes: bool) -> Place {
        let at = base + u32::from(by);
        if writes || !self.is(flag::X) || (at ^ base) & 0xFF00 != 0 {
            self.idle(bus);
        }
        Place::far(at)
    }

    /// (d),y
    fn indirect_indexed(&mut self, bus: &mut impl Bus, writes: bool) -> Place {
        let at = self.direct(bus);
        let to = self.read16(bus, at);
        self.index(bus, self.data(to), self.y, writes)
    }

    /// [d]
    fn indirect_long(&mut self, bus: &mut impl Bus) -> u32 {
        let at = self.direct(bus);
        let to = self.read16(bus, at);
        let bank = self.read(bus, (at.high + 1) & 0xFFFF);
        u32::from(bank) << 16 | u32::from(to)
    }

    fn absolute(&mut self, bus: &mut impl Bus) -> Place {
        let at = self.fetch16(bus);
        Place::far(self.data(at))
    }

    fn absolute_by(&mut self, bus: &mut impl Bus, by: u16, writes: bool) -> Place {
        let at = self.fetch16(bus);
        self.index(bus, self.data(at), by, writes)
    }

    fn long(&mut self, bus: &mut impl Bus) -> u32 {
        let at = self.fetch16(bus);
        u32::from(self.fetch(bus)) << 16 | u32::from(at)
    }

    /// d,s
    fn on_stack(&mut self, bus: &mut impl Bus) -> Place {
        let o = self.fetch(bus);
        self.idle(bus);
        Place::zero(self.s.wrapping_add(u16::from(o)))
    }

    // Operands.

    fn load(&mut self, bus: &mut impl Bus, at: Place, narrow: bool) -> u16 {
        if narrow {
            u16::from(self.read(bus, at.low))
        } else {
            self.read16(bus, at)
        }
    }

    fn store(&mut self, bus: &mut impl Bus, at: Place, narrow: bool, v: u16) {
        self.write(bus, at.low, v as u8);
        if !narrow {
            self.write(bus, at.high, (v >> 8) as u8);
        }
    }

    fn immediate(&mut self, bus: &mut impl Bus, narrow: bool) -> u16 {
        if narrow {
            u16::from(self.fetch(bus))
        } else {
            self.fetch16(bus)
        }
    }

    /// Reads, changes and writes back.
    fn modify(&mut self, bus: &mut impl Bus, at: Place, change: fn(&mut Self, bool, u16) -> u16) {
        let narrow = self.is(flag::M);
        let v = self.load(bus, at, narrow);
        self.idle(bus);
        let v = change(self, narrow, v);
        if !narrow {
            self.write(bus, at.high, (v >> 8) as u8);
        }
        self.write(bus, at.low, v as u8);
    }

    fn modify_a(&mut self, bus: &mut impl Bus, change: fn(&mut Self, bool, u16) -> u16) {
        self.idle(bus);
        let narrow = self.is(flag::M);
        if narrow {
            let v = change(self, true, self.a & 0xFF);
            self.a = self.a & 0xFF00 | v & 0xFF;
        } else {
            self.a = change(self, false, self.a);
        }
    }

    // Arithmetic.

    fn asl(&mut self, narrow: bool, v: u16) -> u16 {
        self.set(flag::C, v & if narrow { 0x80 } else { 0x8000 } != 0);
        let v = v << 1;
        self.nz(narrow, v);
        v
    }

    fn lsr(&mut self, narrow: bool, v: u16) -> u16 {
        self.set(flag::C, v & 1 != 0);
        let v = v >> 1;
        self.nz(narrow, v);
        v
    }

    fn rol(&mut self, narrow: bool, v: u16) -> u16 {
        let carry = u16::from(self.is(flag::C));
        self.set(flag::C, v & if narrow { 0x80 } else { 0x8000 } != 0);
        let v = v << 1 | carry;
        self.nz(narrow, v);
        v
    }

    fn ror(&mut self, narrow: bool, v: u16) -> u16 {
        let carry = u16::from(self.is(flag::C)) << if narrow { 7 } else { 15 };
        self.set(flag::C, v & 1 != 0);
        let v = v >> 1 | carry;
        self.nz(narrow, v);
        v
    }

    fn inc(&mut self, narrow: bool, v: u16) -> u16 {
        let v = v.wrapping_add(1);
        self.nz(narrow, v);
        v
    }

    fn dec(&mut self, narrow: bool, v: u16) -> u16 {
        let v = v.wrapping_sub(1);
        self.nz(narrow, v);
        v
    }

    fn tsb(&mut self, narrow: bool, v: u16) -> u16 {
        let a = if narrow { self.a & 0xFF } else { self.a };
        self.set(flag::Z, v & a == 0);
        v | a
    }

    fn trb(&mut self, narrow: bool, v: u16) -> u16 {
        let a = if narrow { self.a & 0xFF } else { self.a };
        self.set(flag::Z, v & a == 0);
        v & !a
    }

    /// Adds, or subtracts by adding the complement. In decimal a digit at a
    /// time, each corrected before the next.
    fn add(&mut self, v: u16, minus: bool) {
        let (bits, mask) = if self.is(flag::M) { (8, 0xFF) } else { (16, 0xFFFF) };
        let a = i32::from(self.a) & mask;
        let v = if minus {
            !i32::from(v) & mask
        } else {
            i32::from(v) & mask
        };
        let mut carry = i32::from(self.is(flag::C));
        // `over`: before the last correction, for V.
        let (mut sum, mut over) = (0, 0);
        if self.is(flag::D) {
            for at in (0..bits).step_by(4) {
                let mut digit = (a >> at & 0xF) + (v >> at & 0xF) + carry;
                over = sum | digit << at;
                if minus {
                    if digit <= 0xF {
                        digit -= 6;
                    }
                } else if digit > 9 {
                    digit += 6;
                }
                carry = i32::from(digit > 0xF);
                sum |= (digit & 0xF) << at;
            }
        } else {
            over = a + v + carry;
            carry = i32::from(over > mask);
            sum = over & mask;
        }
        self.set(flag::V, !(a ^ v) & (a ^ over) & (mask + 1) >> 1 != 0);
        self.set(flag::C, carry != 0);
        self.set_a(sum as u16);
    }

    fn compare(&mut self, narrow: bool, with: u16, v: u16) {
        let mask = if narrow { 0xFF } else { 0xFFFF };
        let (with, v) = (with & mask, v & mask);
        self.set(flag::C, with >= v);
        self.nz(narrow, with.wrapping_sub(v));
    }

    fn bit(&mut self, v: u16) {
        let high = if self.is(flag::M) { v as u8 } else { (v >> 8) as u8 };
        self.p = self.p & !(flag::N | flag::V) | high & (flag::N | flag::V);
        self.bit_immediate(v);
    }

    fn bit_immediate(&mut self, v: u16) {
        let a = if self.is(flag::M) { self.a & 0xFF } else { self.a };
        self.set(flag::Z, a & v == 0);
    }

    // Going elsewhere.

    fn branch(&mut self, bus: &mut impl Bus, go: bool) {
        let by = self.fetch(bus) as i8;
        if !go {
            return;
        }
        self.idle(bus);
        let to = self.pc.wrapping_add_signed(i16::from(by));
        if self.e && (to ^ self.pc) & 0xFF00 != 0 {
            self.idle(bus);
        }
        self.pc = to;
    }

    fn interrupt(&mut self, bus: &mut impl Bus, vector: u16, p: u8) {
        if !self.e {
            self.push(bus, self.pb);
        }
        let [low, high] = self.pc.to_le_bytes();
        self.push(bus, high);
        self.push(bus, low);
        self.push(bus, p);
        self.p = self.p & !flag::D | flag::I;
        self.pb = 0;
        self.poll(bus);
        self.pc = bus.vector(vector);
    }

    /// Runs an instruction, or goes to an interrupt.
    #[inline]
    pub fn step(&mut self, bus: &mut impl Bus) {
        match self.sleep {
            Sleep::No => {}
            Sleep::Stop => return bus.idle(),
            Sleep::Wait => {
                if bus.asked() == 0 {
                    return self.idle(bus);
                }
                self.sleep = Sleep::No;
                self.idle(bus);
                self.idle(bus);
            }
        }
        if self.due != 0 {
            return self.give_way(bus);
        }
        let op = self.fetch(bus);
        self.run(bus, op);
    }

    #[cold]
    fn give_way(&mut self, bus: &mut impl Bus) {
        let nmi = self.due & NMI != 0;
        self.due = 0;
        bus.read(u32::from(self.pb) << 16 | u32::from(self.pc));
        bus.idle();
        if nmi {
            bus.take_nmi();
        }
        let p = if self.e { self.p & !flag::X } else { self.p };
        let vector = match (self.e, nmi) {
            (false, true) => 0xFFEA,
            (false, false) => 0xFFEE,
            (true, true) => 0xFFFA,
            (true, false) => 0xFFFE,
        };
        self.interrupt(bus, vector, p);
    }

    /// The operations with A, by the opcode's top bits (4 is STA).
    #[inline]
    fn with_a(&mut self, op: u8, v: u16) {
        match op >> 5 {
            0 => self.set_a(self.a | v),
            1 => self.set_a(self.a & v),
            2 => self.set_a(self.a ^ v),
            3 => self.add(v, false),
            5 => self.set_a(v),
            6 => self.compare(self.is(flag::M), self.a, v),
            _ => self.add(v, true),
        }
    }

    #[inline]
    fn load_index(&mut self, v: u16, y: bool) {
        if y {
            self.y = v;
        } else {
            self.x = v;
        }
        self.nz(self.is(flag::X), v);
    }

    /// ORA, AND, EOR, ADC, STA, LDA, CMP and SBC, but the immediate ones, by
    /// the opcode's low bits.
    #[inline]
    fn usual(&mut self, bus: &mut impl Bus, op: u8) {
        let writes = op >> 5 == 4;
        let at = match op & 0x1F {
            0x01 => self.indexed_indirect(bus),
            0x03 => self.on_stack(bus),
            0x05 => self.direct(bus),
            0x07 => Place::far(self.indirect_long(bus)),
            0x0D => self.absolute(bus),
            0x0F => Place::far(self.long(bus)),
            0x11 => self.indirect_indexed(bus, writes),
            0x12 => self.indirect(bus),
            0x13 => {
                let at = self.on_stack(bus);
                let to = self.read16(bus, at);
                self.idle(bus);
                Place::far(self.data(to) + u32::from(self.y))
            }
            0x15 => self.direct_by(bus, self.x),
            0x17 => Place::far(self.indirect_long(bus) + u32::from(self.y)),
            0x19 => self.absolute_by(bus, self.y, writes),
            0x1D => self.absolute_by(bus, self.x, writes),
            _ => Place::far(self.long(bus) + u32::from(self.x)),
        };
        let narrow = self.is(flag::M);
        if writes {
            self.store(bus, at, narrow, self.a);
        } else {
            let v = self.load(bus, at, narrow);
            self.with_a(op, v);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run(&mut self, bus: &mut impl Bus, op: u8) {
        let m = self.is(flag::M);
        let ix = self.is(flag::X);
        match op {
            0x09 | 0x29 | 0x49 | 0x69 | 0xA9 | 0xC9 | 0xE9 => {
                let v = self.immediate(bus, m);
                self.with_a(op, v);
            }
            0x89 => {
                let v = self.immediate(bus, m);
                self.bit_immediate(v);
            }
            _ if op & 1 != 0 && op & 0xF != 0xB && op & 0x1F != 0x09 || op & 0x1F == 0x12 => self.usual(bus, op),
            // Shifts, INC and DEC.
            0x06 | 0x26 | 0x46 | 0x66 | 0xC6 | 0xE6 => {
                let at = self.direct(bus);
                self.modify(bus, at, Self::modifier(op));
            }
            0x16 | 0x36 | 0x56 | 0x76 | 0xD6 | 0xF6 => {
                let at = self.direct_by(bus, self.x);
                self.modify(bus, at, Self::modifier(op));
            }
            0x0E | 0x2E | 0x4E | 0x6E | 0xCE | 0xEE => {
                let at = self.absolute(bus);
                self.modify(bus, at, Self::modifier(op));
            }
            0x1E | 0x3E | 0x5E | 0x7E | 0xDE | 0xFE => {
                let at = self.absolute_by(bus, self.x, true);
                self.modify(bus, at, Self::modifier(op));
            }
            0x0A | 0x2A | 0x4A | 0x6A => self.modify_a(bus, Self::modifier(op)),
            0x1A => self.modify_a(bus, Self::inc),
            0x3A => self.modify_a(bus, Self::dec),
            0x04 | 0x14 => {
                let at = self.direct(bus);
                self.modify(bus, at, if op == 0x04 { Self::tsb } else { Self::trb });
            }
            0x0C | 0x1C => {
                let at = self.absolute(bus);
                self.modify(bus, at, if op == 0x0C { Self::tsb } else { Self::trb });
            }
            // BIT.
            0x24 | 0x2C | 0x34 | 0x3C => {
                let at = match op {
                    0x24 => self.direct(bus),
                    0x2C => self.absolute(bus),
                    0x34 => self.direct_by(bus, self.x),
                    _ => self.absolute_by(bus, self.x, false),
                };
                let v = self.load(bus, at, m);
                self.bit(v);
            }
            // X and Y.
            0xA2 | 0xA0 => {
                let v = self.immediate(bus, ix);
                self.load_index(v, op == 0xA0);
            }
            0xA6 | 0xAE | 0xB6 | 0xBE | 0xA4 | 0xAC | 0xB4 | 0xBC => {
                let at = match op {
                    0xA6 | 0xA4 => self.direct(bus),
                    0xAE | 0xAC => self.absolute(bus),
                    0xB6 => self.direct_by(bus, self.y),
                    0xB4 => self.direct_by(bus, self.x),
                    0xBE => self.absolute_by(bus, self.y, false),
                    _ => self.absolute_by(bus, self.x, false),
                };
                let v = self.load(bus, at, ix);
                self.load_index(v, op & 2 == 0);
            }
            0x86 | 0x8E | 0x96 | 0x84 | 0x8C | 0x94 => {
                let at = match op {
                    0x86 | 0x84 => self.direct(bus),
                    0x8E | 0x8C => self.absolute(bus),
                    0x96 => self.direct_by(bus, self.y),
                    _ => self.direct_by(bus, self.x),
                };
                let v = if op & 2 != 0 { self.x } else { self.y };
                self.store(bus, at, ix, v);
            }
            0xE0 | 0xC0 => {
                let v = self.immediate(bus, ix);
                self.compare(ix, if op == 0xE0 { self.x } else { self.y }, v);
            }
            0xE4 | 0xEC | 0xC4 | 0xCC => {
                let at = if op & 8 == 0 {
                    self.direct(bus)
                } else {
                    self.absolute(bus)
                };
                let v = self.load(bus, at, ix);
                self.compare(ix, if op & 0x20 != 0 { self.x } else { self.y }, v);
            }
            0xE8 | 0xC8 | 0xCA | 0x88 => {
                self.idle(bus);
                let y = matches!(op, 0xC8 | 0x88);
                let by = if matches!(op, 0xE8 | 0xC8) { 1 } else { 0xFFFF };
                let v = if y { self.y } else { self.x }.wrapping_add(by);
                self.load_index(if ix { v & 0xFF } else { v }, y);
            }
            // STZ.
            0x64 | 0x74 | 0x9C | 0x9E => {
                let at = match op {
                    0x64 => self.direct(bus),
                    0x74 => self.direct_by(bus, self.x),
                    0x9C => self.absolute(bus),
                    _ => self.absolute_by(bus, self.x, true),
                };
                self.store(bus, at, m, 0);
            }
            // Between registers.
            0xAA | 0xA8 => {
                self.idle(bus);
                let v = if ix { self.a & 0xFF } else { self.a };
                self.load_index(v, op == 0xA8);
            }
            0x8A => {
                self.idle(bus);
                self.set_a(self.x);
            }
            0x98 => {
                self.idle(bus);
                self.set_a(self.y);
            }
            0x9B => {
                self.idle(bus);
                self.load_index(self.x, true);
            }
            0xBB => {
                self.idle(bus);
                self.load_index(self.y, false);
            }
            0xBA => {
                self.idle(bus);
                let v = if ix { self.s & 0xFF } else { self.s };
                self.load_index(v, false);
            }
            0x9A | 0x1B => {
                self.idle(bus);
                self.s = if op == 0x9A { self.x } else { self.a };
                self.settle_stack();
            }
            0x3B => {
                self.idle(bus);
                self.a = self.s;
                self.nz16(self.a);
            }
            0x5B => {
                self.idle(bus);
                self.d = self.a;
                self.nz16(self.d);
            }
            0x7B => {
                self.idle(bus);
                self.a = self.d;
                self.nz16(self.a);
            }
            0xEB => {
                self.idle(bus);
                self.idle(bus);
                self.a = self.a.swap_bytes();
                self.nz8(self.a as u8);
            }
            // The stack.
            0x48 | 0xDA | 0x5A => {
                self.idle(bus);
                let (v, narrow) = match op {
                    0x48 => (self.a, m),
                    0xDA => (self.x, ix),
                    _ => (self.y, ix),
                };
                if !narrow {
                    self.push(bus, (v >> 8) as u8);
                }
                self.push(bus, v as u8);
            }
            0x68 | 0xFA | 0x7A => {
                self.idle(bus);
                self.idle(bus);
                let mut v = u16::from(self.pull(bus));
                if !(if op == 0x68 { m } else { ix }) {
                    v |= u16::from(self.pull(bus)) << 8;
                }
                if op == 0x68 {
                    self.set_a(v);
                } else {
                    self.load_index(v, op == 0x7A);
                }
            }
            0x08 | 0x8B | 0x4B => {
                self.idle(bus);
                let v = match op {
                    0x08 => self.p,
                    0x8B => self.db,
                    _ => self.pb,
                };
                self.push(bus, v);
            }
            0x28 => {
                self.idle(bus);
                self.idle(bus);
                self.p = self.pull(bus);
                self.settle();
            }
            0xAB => {
                self.idle(bus);
                self.idle(bus);
                self.db = self.pull_far(bus);
                self.nz8(self.db);
                self.settle_stack();
            }
            0x0B => {
                self.idle(bus);
                self.push_far16(bus, self.d);
                self.settle_stack();
            }
            0x2B => {
                self.idle(bus);
                self.idle(bus);
                self.d = self.pull_far16(bus);
                self.nz16(self.d);
                self.settle_stack();
            }
            0xF4 => {
                let v = self.fetch16(bus);
                self.push_far16(bus, v);
                self.settle_stack();
            }
            0xD4 => {
                let at = self.direct(bus);
                let v = self.read16(bus, at);
                self.push_far16(bus, v);
                self.settle_stack();
            }
            0x62 => {
                let by = self.fetch16(bus);
                self.idle(bus);
                self.push_far16(bus, self.pc.wrapping_add(by));
                self.settle_stack();
            }
            // Flags.
            0x18 | 0x38 | 0x58 | 0x78 | 0xB8 | 0xD8 | 0xF8 => {
                self.idle(bus);
                match op {
                    0x18 => self.p &= !flag::C,
                    0x38 => self.p |= flag::C,
                    0x58 => self.p &= !flag::I,
                    0x78 => self.p |= flag::I,
                    0xB8 => self.p &= !flag::V,
                    0xD8 => self.p &= !flag::D,
                    _ => self.p |= flag::D,
                }
            }
            0xC2 | 0xE2 => {
                let bits = self.fetch(bus);
                self.idle(bus);
                self.p = if op == 0xC2 { self.p & !bits } else { self.p | bits };
                self.settle();
            }
            0xFB => {
                self.idle(bus);
                let was = self.e;
                self.e = self.is(flag::C);
                self.set(flag::C, was);
                self.settle();
                self.settle_stack();
            }
            // Branches and jumps.
            0x10 | 0x30 | 0x50 | 0x70 | 0x90 | 0xB0 | 0xD0 | 0xF0 => {
                let of = [flag::N, flag::V, flag::C, flag::Z][usize::from(op >> 6)];
                self.branch(bus, self.is(of) == (op & 0x20 != 0));
            }
            0x80 => self.branch(bus, true),
            0x82 => {
                let by = self.fetch16(bus);
                self.idle(bus);
                self.pc = self.pc.wrapping_add(by);
            }
            0x4C => self.pc = self.fetch16(bus),
            0x5C => {
                let to = self.long(bus);
                (self.pb, self.pc) = ((to >> 16) as u8, to as u16);
            }
            0x6C => {
                let at = self.fetch16(bus);
                self.pc = self.read16(bus, Place::zero(at));
            }
            0x7C => {
                let at = self.fetch16(bus).wrapping_add(self.x);
                self.idle(bus);
                self.pc = self.read_program(bus, at);
            }
            0xDC => {
                let at = self.fetch16(bus);
                let to = self.read16(bus, Place::zero(at));
                self.pb = self.read(bus, u32::from(at.wrapping_add(2)));
                self.pc = to;
            }
            0x20 => {
                let to = self.fetch16(bus);
                self.idle(bus);
                let [low, high] = self.pc.wrapping_sub(1).to_le_bytes();
                self.push(bus, high);
                self.push(bus, low);
                self.pc = to;
            }
            0x22 => {
                let to = self.fetch16(bus);
                self.push_far(bus, self.pb);
                self.idle(bus);
                let bank = self.fetch(bus);
                self.push_far16(bus, self.pc.wrapping_sub(1));
                self.settle_stack();
                (self.pb, self.pc) = (bank, to);
            }
            0xFC => {
                let low = self.fetch(bus);
                self.push_far16(bus, self.pc);
                let high = self.fetch(bus);
                self.idle(bus);
                let at = u16::from_le_bytes([low, high]).wrapping_add(self.x);
                self.pc = self.read_program(bus, at);
                self.settle_stack();
            }
            0x60 => {
                self.idle(bus);
                self.idle(bus);
                let low = self.pull(bus);
                let high = self.pull(bus);
                self.idle(bus);
                self.pc = u16::from_le_bytes([low, high]).wrapping_add(1);
            }
            0x6B => {
                self.idle(bus);
                self.idle(bus);
                let to = self.pull_far16(bus);
                self.pb = self.pull_far(bus);
                self.pc = to.wrapping_add(1);
                self.settle_stack();
            }
            0x40 => {
                self.idle(bus);
                self.idle(bus);
                self.p = self.pull(bus);
                self.settle();
                let low = self.pull(bus);
                let high = self.pull(bus);
                self.pc = u16::from_le_bytes([low, high]);
                if !self.e {
                    self.pb = self.pull(bus);
                }
            }
            // BRK and COP.
            0x00 | 0x02 => {
                self.fetch(bus);
                let vector = match (op, self.e) {
                    (0x00, false) => 0xFFE6,
                    (_, false) => 0xFFE4,
                    (0x00, true) => 0xFFFE,
                    (_, true) => 0xFFF4,
                };
                self.interrupt(bus, vector, self.p);
            }
            // MVN and MVP: a byte each time.
            0x54 | 0x44 => {
                let to = self.fetch(bus);
                let from = self.fetch(bus);
                self.db = to;
                let v = self.read(bus, u32::from(from) << 16 | u32::from(self.x));
                self.write(bus, u32::from(to) << 16 | u32::from(self.y), v);
                self.idle(bus);
                self.idle(bus);
                let by = if op == 0x54 { 1 } else { 0xFFFF };
                let mask = if ix { 0xFF } else { 0xFFFF };
                self.x = self.x.wrapping_add(by) & mask;
                self.y = self.y.wrapping_add(by) & mask;
                self.a = self.a.wrapping_sub(1);
                if self.a != 0xFFFF {
                    self.pc = self.pc.wrapping_sub(3);
                }
            }
            0xCB => {
                self.idle(bus);
                self.sleep = Sleep::Wait;
            }
            0xDB => {
                self.idle(bus);
                self.idle(bus);
                self.sleep = Sleep::Stop;
            }
            // WDM: nothing, with an operand it skips.
            0x42 => {
                self.idle(bus);
                self.pc = self.pc.wrapping_add(1);
            }
            _ => self.idle(bus), // NOP
        }
    }

    fn read_program(&mut self, bus: &mut impl Bus, at: u16) -> u16 {
        let bank = u32::from(self.pb) << 16;
        let low = self.read(bus, bank | u32::from(at));
        u16::from_le_bytes([low, self.read(bus, bank | u32::from(at.wrapping_add(1)))])
    }

    fn modifier(op: u8) -> fn(&mut Self, bool, u16) -> u16 {
        match op >> 5 {
            0 => Self::asl,
            1 => Self::rol,
            2 => Self::lsr,
            3 => Self::ror,
            6 => Self::dec,
            _ => Self::inc,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64 KB everywhere, and the cycles so far.
    struct Ram(Vec<u8>, u32);

    impl Bus for Ram {
        fn read(&mut self, at: u32) -> u8 {
            self.1 += 1;
            self.0[at as usize & 0xFFFF]
        }
        fn write(&mut self, at: u32, v: u8) {
            self.1 += 1;
            self.0[at as usize & 0xFFFF] = v;
        }
        fn idle(&mut self) {
            self.1 += 1;
        }
        fn asked(&self) -> u8 {
            0
        }
        fn take_nmi(&mut self) {}
    }

    fn run(program: &[u8], steps: usize) -> (Cpu, Ram) {
        let mut ram = Ram(vec![0; 0x10000], 0);
        ram.0[0x8000..0x8000 + program.len()].copy_from_slice(program);
        ram.0[0xFFFD] = 0x80;
        let mut cpu = Cpu::default();
        cpu.reset(&mut ram);
        ram.1 = 0;
        (0..steps).for_each(|_| cpu.step(&mut ram));
        (cpu, ram)
    }

    /// CLC, XCE, REP #$30, SED, LDA, then ADC or SBC of decimals.
    #[test]
    fn decimals() {
        let add = |a: u16, b: u16, op: u8, carry: u8| {
            let [a0, a1] = a.to_le_bytes();
            let [b0, b1] = b.to_le_bytes();
            let p = [0x18, 0xFB, 0xC2, 0x30, 0xF8, 0xA9, a0, a1, carry, op, b0, b1];
            let (cpu, _) = run(&p, 7);
            (cpu.a, cpu.is(flag::C))
        };
        assert_eq!(add(0x1999, 0x0001, 0x69, 0x18), (0x2000, false));
        assert_eq!(add(0x9999, 0x0001, 0x69, 0x18), (0x0000, true));
        assert_eq!(add(0x2000, 0x0001, 0xE9, 0x38), (0x1999, true));
        assert_eq!(add(0x0000, 0x0001, 0xE9, 0x38), (0x9999, false));
    }

    /// The cycles of a few, as the manufacturer's table has them (with the
    /// one that crossing a page takes where the program does).
    #[test]
    fn cycles() {
        let of = |p: &[u8]| run(p, 1).1.1;
        for (program, cycles) in [
            (&[0xA9, 1][..], 2),
            (&[0xA5, 1], 3),
            (&[0xB5, 1], 4),
            (&[0xB1, 1], 5),
            (&[0x91, 1], 6),
            (&[0xA7, 1], 6),
            (&[0xB3, 1], 7),
            (&[0xBD, 1, 2], 4),
            (&[0x9D, 1, 2], 5),
            (&[0xFE, 1, 2], 7),
            (&[0x22, 1, 2, 0], 8),
            (&[0x20, 1, 2], 6),
            (&[0x60], 6),
            (&[0x6B], 6),
            (&[0xFC, 1, 2], 8),
            (&[0x54, 0, 0], 7),
            (&[0x00, 0], 7),
            (&[0x80, 2], 3),
            (&[0xEB], 3),
        ] {
            assert_eq!(of(program), cycles, "{:02X}", program[0]);
        }
    }

    /// PEA leaves the 6502's stack page; PHA does not.
    #[test]
    fn stack() {
        let (cpu, ram) = run(&[0xA2, 0x00, 0x9A, 0xF4, 0x34, 0x12], 3);
        assert_eq!((cpu.s, ram.0[0x100], ram.0[0xFF]), (0x1FE, 0x12, 0x34));
        let (cpu, ram) = run(&[0xA2, 0x00, 0x9A, 0xA9, 5, 0x48, 0x48], 5);
        assert_eq!((cpu.s, ram.0[0x100], ram.0[0x1FF]), (0x1FE, 5, 5));
    }
}
