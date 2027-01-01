//! The processor: a 6502 without its decimal mode. Each access to memory is a
//! cycle, and each cycle is an access, as in the real one: the useless ones
//! are made too, since some registers react to them.

use serde::{Deserialize, Serialize};

use crate::bus::Bus;

const C: u8 = 1;
const Z: u8 = 2;
const I: u8 = 4;
const D: u8 = 8;
const B: u8 = 0x10;
const U: u8 = 0x20;
const V: u8 = 0x40;
const N: u8 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Implied,
    Immediate,
    Zero,
    ZeroX,
    ZeroY,
    Absolute,
    AbsoluteX,
    AbsoluteY,
    IndirectX,
    IndirectY,
    Relative,
}

/// Instructions by their usual names, the undocumented ones included.
#[rustfmt::skip]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    // Read their operand.
    Ora, And, Eor, Adc, Lda, Cmp, Sbc, Bit, Ldx, Ldy, Cpx, Cpy, Nop, Lax,
    Anc, Alr, Arr, Ane, Lxa, Axs, Las,
    // Write it.
    Sta, Stx, Sty, Sax, Sha, Shx, Shy, Tas,
    // Both.
    Asl, Rol, Lsr, Ror, Dec, Inc, Slo, Rla, Sre, Rra, Dcp, Isc,
    // Without one.
    Txa, Tax, Dex, Txs, Tsx, Dey, Tay, Iny, Inx, Tya, Clc, Sec, Cli, Sei, Clv, Cld, Sed, Idle,
    Php, Plp, Pha, Pla, Brk, Jsr, Rti, Rts, Jmp, JmpIndirect, Branch, Jam,
}

/// The opcodes' bits tell most of it: the last two a family, the first three
/// the operation, those between the way to its operand.
const fn decode(op: u8) -> (Op, Mode) {
    use Mode as M;
    use Op as O;
    let row = (op >> 5) as usize;
    let column = op & 0x1F;
    let mode = match column {
        0x00 | 0x02 | 0x09 | 0x0B => M::Immediate,
        0x01 | 0x03 => M::IndirectX,
        0x04..=0x07 => M::Zero,
        0x0C..=0x0F => M::Absolute,
        0x10 => M::Relative,
        0x11 | 0x13 => M::IndirectY,
        0x14..=0x17 if matches!(op, 0x96 | 0x97 | 0xB6 | 0xB7) => M::ZeroY,
        0x14..=0x17 => M::ZeroX,
        0x19 | 0x1B => M::AbsoluteY,
        0x1C..=0x1F if matches!(op, 0x9E | 0x9F | 0xBE | 0xBF) => M::AbsoluteY,
        0x1C..=0x1F => M::AbsoluteX,
        _ => M::Implied,
    };
    let what = match (op & 3, column) {
        (0, 0x00) => [O::Brk, O::Jsr, O::Rti, O::Rts, O::Nop, O::Ldy, O::Cpy, O::Cpx][row],
        (0, 0x04) => [O::Nop, O::Bit, O::Nop, O::Nop, O::Sty, O::Ldy, O::Cpy, O::Cpx][row],
        (0, 0x08) => [O::Php, O::Plp, O::Pha, O::Pla, O::Dey, O::Tay, O::Iny, O::Inx][row],
        (0, 0x0C) => [O::Nop, O::Bit, O::Jmp, O::JmpIndirect, O::Sty, O::Ldy, O::Cpy, O::Cpx][row],
        (0, 0x10) => O::Branch,
        (0, 0x14) => [O::Nop, O::Nop, O::Nop, O::Nop, O::Sty, O::Ldy, O::Nop, O::Nop][row],
        (0, 0x18) => [O::Clc, O::Sec, O::Cli, O::Sei, O::Tya, O::Clv, O::Cld, O::Sed][row],
        (0, _) => [O::Nop, O::Nop, O::Nop, O::Nop, O::Shy, O::Ldy, O::Nop, O::Nop][row],
        (1, 0x09) if row == 4 => O::Nop,
        (1, _) => [O::Ora, O::And, O::Eor, O::Adc, O::Sta, O::Lda, O::Cmp, O::Sbc][row],
        (2, 0x02) => [O::Jam, O::Jam, O::Jam, O::Jam, O::Nop, O::Ldx, O::Nop, O::Nop][row],
        (2, 0x12) => O::Jam,
        (2, 0x0A) => [O::Asl, O::Rol, O::Lsr, O::Ror, O::Txa, O::Tax, O::Dex, O::Idle][row],
        (2, 0x1A) => [O::Idle, O::Idle, O::Idle, O::Idle, O::Txs, O::Tsx, O::Idle, O::Idle][row],
        (2, 0x1E) if row == 4 => O::Shx,
        (2, _) => [O::Asl, O::Rol, O::Lsr, O::Ror, O::Stx, O::Ldx, O::Dec, O::Inc][row],
        (_, 0x0B) => [O::Anc, O::Anc, O::Alr, O::Arr, O::Ane, O::Lxa, O::Axs, O::Sbc][row],
        (_, 0x1B) if row == 4 => O::Tas,
        (_, 0x1B) if row == 5 => O::Las,
        (_, 0x13 | 0x1F) if row == 4 => O::Sha,
        _ => [O::Slo, O::Rla, O::Sre, O::Rra, O::Sax, O::Lax, O::Dcp, O::Isc][row],
    };
    (what, mode)
}

static DECODED: [(Op, Mode); 256] = {
    let mut all = [(Op::Nop, Mode::Implied); 256];
    let mut i = 0;
    while i < 256 {
        all[i] = decode(i as u8);
        i += 1;
    }
    all
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Cpu {
    pub pc: u16,
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub s: u8,
    pub p: u8,
    /// Whether an interrupt was wanted at the end of each of the last cycles,
    /// the last in bit 0. An instruction looks before its last cycle.
    wanted: u8,
    nmi_before: bool,
    nmi: bool,
    /// It met an opcode that stops it: only a reset helps.
    pub jammed: bool,
}

impl Cpu {
    pub fn reset(&mut self, bus: &mut Bus) {
        *self = Self {
            s: 0,
            p: U | I,
            ..Self::default()
        };
        self.read(bus, 0);
        self.read(bus, 0);
        for _ in 0..3 {
            self.read(bus, 0x100 | u16::from(self.s));
            self.s = self.s.wrapping_sub(1);
        }
        self.pc = self.read_two(bus, 0xFFFC);
        self.wanted = 0;
    }

    /// The button: what was in the registers stays.
    pub fn press_reset(&mut self, bus: &mut Bus) {
        let Self { a, x, y, s, p, .. } = *self;
        self.reset(bus);
        (self.a, self.x, self.y) = (a, x, y);
        (self.s, self.p) = (s.wrapping_sub(3), p | I);
    }

    fn sample(&mut self, bus: &mut Bus) {
        bus.end_cycle();
        let nmi = bus.nmi();
        self.nmi |= nmi && !self.nmi_before;
        self.nmi_before = nmi;
        let wanted = self.nmi || bus.irq && self.p & I == 0;
        self.wanted = self.wanted << 1 | u8::from(wanted);
    }

    fn read(&mut self, bus: &mut Bus, at: u16) -> u8 {
        if bus.dma {
            self.wait_for_dma(bus, at);
        }
        let v = bus.read(at);
        self.sample(bus);
        v
    }

    fn write(&mut self, bus: &mut Bus, at: u16, v: u8) {
        bus.write(at, v);
        self.sample(bus);
    }

    /// The processor stands still, repeating its read, while sprites or a
    /// byte of sound are copied.
    fn wait_for_dma(&mut self, bus: &mut Bus, at: u16) {
        while bus.dma {
            bus.dma_cycle(at);
            self.sample(bus);
        }
    }

    fn read_two(&mut self, bus: &mut Bus, at: u16) -> u16 {
        let low = self.read(bus, at);
        u16::from_le_bytes([low, self.read(bus, at.wrapping_add(1))])
    }

    fn fetch(&mut self, bus: &mut Bus) -> u8 {
        let v = self.read(bus, self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }

    fn fetch_two(&mut self, bus: &mut Bus) -> u16 {
        let low = self.fetch(bus);
        u16::from_le_bytes([low, self.fetch(bus)])
    }

    fn push(&mut self, bus: &mut Bus, v: u8) {
        self.write(bus, 0x100 | u16::from(self.s), v);
        self.s = self.s.wrapping_sub(1);
    }

    fn pull(&mut self, bus: &mut Bus) -> u8 {
        self.s = self.s.wrapping_add(1);
        self.read(bus, 0x100 | u16::from(self.s))
    }

    fn set_nz(&mut self, v: u8) {
        self.p = self.p & !(N | Z) | v & N | if v == 0 { Z } else { 0 };
    }

    fn set(&mut self, flag: u8, on: bool) {
        self.p = self.p & !flag | if on { flag } else { 0 };
    }

    pub fn step(&mut self, bus: &mut Bus) {
        if self.jammed {
            self.read(bus, 0xFFFF);
            return;
        }
        let op = self.read(bus, self.pc);
        self.pc = self.pc.wrapping_add(1);
        self.run(bus, op);
        if self.wanted & 2 != 0 {
            self.read(bus, self.pc);
            self.read(bus, self.pc);
            self.interrupt(bus, 0);
        }
    }

    fn interrupt(&mut self, bus: &mut Bus, brk: u8) {
        let [low, high] = self.pc.to_le_bytes();
        self.push(bus, high);
        self.push(bus, low);
        // (An NMI that comes this late still takes the place of another
        // interrupt.)
        let nmi = self.nmi;
        self.push(bus, self.p | U | brk);
        self.p |= I;
        self.nmi &= !nmi;
        self.pc = self.read_two(bus, if nmi { 0xFFFA } else { 0xFFFE });
        // The first instruction of the handler is always run.
        self.wanted = 0;
    }

    /// The operand's address. `always`: with the useless read that writes
    /// make while the address' high byte is not known.
    fn address(&mut self, bus: &mut Bus, mode: Mode, always: bool) -> u16 {
        match mode {
            Mode::Implied => self.pc,
            Mode::Immediate | Mode::Relative => {
                self.pc = self.pc.wrapping_add(1);
                self.pc.wrapping_sub(1)
            }
            Mode::Zero => u16::from(self.fetch(bus)),
            Mode::ZeroX | Mode::ZeroY => {
                let base = self.fetch(bus);
                self.read(bus, u16::from(base));
                let by = if mode == Mode::ZeroX { self.x } else { self.y };
                u16::from(base.wrapping_add(by))
            }
            Mode::Absolute => self.fetch_two(bus),
            Mode::AbsoluteX | Mode::AbsoluteY => {
                let base = self.fetch_two(bus);
                let by = if mode == Mode::AbsoluteX { self.x } else { self.y };
                self.index(bus, base, by, always)
            }
            Mode::IndirectX => {
                let base = self.fetch(bus);
                self.read(bus, u16::from(base));
                self.read_zero_two(bus, base.wrapping_add(self.x))
            }
            Mode::IndirectY => {
                let base = self.fetch(bus);
                let base = self.read_zero_two(bus, base);
                self.index(bus, base, self.y, always)
            }
        }
    }

    fn read_zero_two(&mut self, bus: &mut Bus, at: u8) -> u16 {
        let low = self.read(bus, u16::from(at));
        u16::from_le_bytes([low, self.read(bus, u16::from(at.wrapping_add(1)))])
    }

    fn index(&mut self, bus: &mut Bus, base: u16, by: u8, always: bool) -> u16 {
        let at = base.wrapping_add(u16::from(by));
        if always || (at ^ base) & 0xFF00 != 0 {
            self.read(bus, base & 0xFF00 | at & 0xFF);
        }
        at
    }

    fn run(&mut self, bus: &mut Bus, op: u8) {
        let (what, mode) = DECODED[usize::from(op)];
        match what {
            Op::Ora
            | Op::And
            | Op::Eor
            | Op::Adc
            | Op::Lda
            | Op::Cmp
            | Op::Sbc
            | Op::Bit
            | Op::Ldx
            | Op::Ldy
            | Op::Cpx
            | Op::Cpy
            | Op::Nop
            | Op::Lax
            | Op::Anc
            | Op::Alr
            | Op::Arr
            | Op::Ane
            | Op::Lxa
            | Op::Axs
            | Op::Las => {
                let at = self.address(bus, mode, false);
                let v = self.read(bus, at);
                self.operate(what, v);
            }
            Op::Sta | Op::Stx | Op::Sty | Op::Sax => {
                let at = self.address(bus, mode, true);
                let v = match what {
                    Op::Sta => self.a,
                    Op::Stx => self.x,
                    Op::Sty => self.y,
                    _ => self.a & self.x,
                };
                self.write(bus, at, v);
            }
            Op::Sha | Op::Shx | Op::Shy | Op::Tas => self.store_high(bus, what, mode),
            Op::Asl
            | Op::Rol
            | Op::Lsr
            | Op::Ror
            | Op::Dec
            | Op::Inc
            | Op::Slo
            | Op::Rla
            | Op::Sre
            | Op::Rra
            | Op::Dcp
            | Op::Isc => {
                if mode == Mode::Implied {
                    self.read(bus, self.pc);
                    self.a = self.modify(what, self.a);
                    return;
                }
                let at = self.address(bus, mode, true);
                let v = self.read(bus, at);
                // (Written back first, while it computes.)
                self.write(bus, at, v);
                let v = self.modify(what, v);
                self.write(bus, at, v);
            }
            Op::Branch => self.branch(bus, op),
            Op::Brk => {
                self.fetch(bus);
                self.interrupt(bus, B);
            }
            Op::Jsr => {
                let low = self.fetch(bus);
                self.read(bus, 0x100 | u16::from(self.s));
                let [back_low, back_high] = self.pc.to_le_bytes();
                self.push(bus, back_high);
                self.push(bus, back_low);
                self.pc = u16::from_le_bytes([low, self.read(bus, self.pc)]);
            }
            Op::Rti => {
                self.read(bus, self.pc);
                self.read(bus, 0x100 | u16::from(self.s));
                self.p = self.pull(bus) & !B | U;
                let low = self.pull(bus);
                self.pc = u16::from_le_bytes([low, self.pull(bus)]);
            }
            Op::Rts => {
                self.read(bus, self.pc);
                self.read(bus, 0x100 | u16::from(self.s));
                let low = self.pull(bus);
                self.pc = u16::from_le_bytes([low, self.pull(bus)]);
                self.fetch(bus);
            }
            Op::Jmp => self.pc = self.fetch_two(bus),
            Op::JmpIndirect => {
                let at = self.fetch_two(bus);
                let low = self.read(bus, at);
                // (The high byte comes from the same page.)
                let high = self.read(bus, at & 0xFF00 | at.wrapping_add(1) & 0xFF);
                self.pc = u16::from_le_bytes([low, high]);
            }
            Op::Php => {
                self.read(bus, self.pc);
                self.push(bus, self.p | B | U);
            }
            Op::Pha => {
                self.read(bus, self.pc);
                self.push(bus, self.a);
            }
            Op::Plp | Op::Pla => {
                self.read(bus, self.pc);
                self.read(bus, 0x100 | u16::from(self.s));
                let v = self.pull(bus);
                if what == Op::Pla {
                    self.a = v;
                    self.set_nz(v);
                } else {
                    self.p = v & !B | U;
                }
            }
            Op::Jam => {
                self.read(bus, self.pc);
                self.jammed = true;
            }
            _ => {
                self.read(bus, self.pc);
                self.implied(what);
            }
        }
    }

    fn implied(&mut self, what: Op) {
        match what {
            Op::Txa => self.a = self.x,
            Op::Tya => self.a = self.y,
            Op::Tax => self.x = self.a,
            Op::Tay => self.y = self.a,
            Op::Tsx => self.x = self.s,
            Op::Txs => self.s = self.x,
            Op::Dex => self.x = self.x.wrapping_sub(1),
            Op::Inx => self.x = self.x.wrapping_add(1),
            Op::Dey => self.y = self.y.wrapping_sub(1),
            Op::Iny => self.y = self.y.wrapping_add(1),
            Op::Clc => self.p &= !C,
            Op::Sec => self.p |= C,
            Op::Cli => self.p &= !I,
            Op::Sei => self.p |= I,
            Op::Clv => self.p &= !V,
            Op::Cld => self.p &= !D,
            Op::Sed => self.p |= D,
            _ => {}
        }
        match what {
            Op::Txa | Op::Tya => self.set_nz(self.a),
            Op::Tax | Op::Tsx | Op::Dex | Op::Inx => self.set_nz(self.x),
            Op::Tay | Op::Dey | Op::Iny => self.set_nz(self.y),
            _ => {}
        }
    }

    fn branch(&mut self, bus: &mut Bus, op: u8) {
        let by = self.fetch(bus).cast_signed();
        let flag = [N, V, C, Z][usize::from(op >> 6)];
        if (self.p & flag != 0) != (op & 0x20 != 0) {
            return;
        }
        // An interrupt that came during the last cycle waits for the next
        // instruction, unless the branch leaves the page.
        if self.wanted & 3 == 1 {
            self.wanted &= !1;
        }
        self.read(bus, self.pc);
        let to = self.pc.wrapping_add_signed(i16::from(by));
        if (to ^ self.pc) & 0xFF00 != 0 {
            self.read(bus, self.pc & 0xFF00 | to & 0xFF);
        }
        self.pc = to;
    }

    fn add(&mut self, v: u8) {
        let sum = u16::from(self.a) + u16::from(v) + u16::from(self.p & C);
        let r = sum as u8;
        self.set(C, sum > 0xFF);
        self.set(V, (self.a ^ r) & (v ^ r) & 0x80 != 0);
        self.a = r;
        self.set_nz(r);
    }

    fn compare(&mut self, with: u8, v: u8) {
        self.set(C, with >= v);
        self.set_nz(with.wrapping_sub(v));
    }

    fn operate(&mut self, what: Op, v: u8) {
        match what {
            Op::Ora => self.a |= v,
            Op::And => self.a &= v,
            Op::Eor => self.a ^= v,
            Op::Lda => self.a = v,
            Op::Lax => (self.a, self.x) = (v, v),
            Op::Ldx => self.x = v,
            Op::Ldy => self.y = v,
            Op::Adc => self.add(v),
            Op::Sbc => self.add(!v),
            Op::Cmp => self.compare(self.a, v),
            Op::Cpx => self.compare(self.x, v),
            Op::Cpy => self.compare(self.y, v),
            Op::Bit => {
                self.p = self.p & !(N | V | Z) | v & (N | V) | if self.a & v == 0 { Z } else { 0 };
            }
            Op::Anc => {
                self.a &= v;
                self.set(C, self.a & 0x80 != 0);
            }
            Op::Alr => {
                self.a &= v;
                self.set(C, self.a & 1 != 0);
                self.a >>= 1;
            }
            Op::Arr => {
                self.a = (self.a & v) >> 1 | (self.p & C) << 7;
                self.set(C, self.a & 0x40 != 0);
                self.set(V, (self.a >> 6 ^ self.a >> 5) & 1 != 0);
            }
            // (Not the same on all consoles: these are the usual values.)
            Op::Ane => self.a = (self.a | 0xEE) & self.x & v,
            Op::Lxa => {
                self.a = v;
                self.x = self.a;
            }
            Op::Axs => {
                let with = self.a & self.x;
                self.x = with.wrapping_sub(v);
                self.set(C, with >= v);
                self.set_nz(self.x);
            }
            Op::Las => {
                self.s &= v;
                (self.a, self.x) = (self.s, self.s);
            }
            _ => {}
        }
        match what {
            Op::Ora | Op::And | Op::Eor | Op::Lda | Op::Lax | Op::Anc | Op::Alr | Op::Arr => self.set_nz(self.a),
            Op::Ane | Op::Lxa | Op::Las => self.set_nz(self.a),
            Op::Ldx => self.set_nz(self.x),
            Op::Ldy => self.set_nz(self.y),
            _ => {}
        }
    }

    fn modify(&mut self, what: Op, v: u8) -> u8 {
        let carry = self.p & C;
        let r = match what {
            Op::Asl | Op::Slo => v << 1,
            Op::Rol | Op::Rla => v << 1 | carry,
            Op::Lsr | Op::Sre => v >> 1,
            Op::Ror | Op::Rra => v >> 1 | carry << 7,
            Op::Dec | Op::Dcp => v.wrapping_sub(1),
            _ => v.wrapping_add(1),
        };
        match what {
            Op::Asl | Op::Slo | Op::Rol | Op::Rla => self.set(C, v & 0x80 != 0),
            Op::Lsr | Op::Sre | Op::Ror | Op::Rra => self.set(C, v & 1 != 0),
            _ => {}
        }
        match what {
            Op::Slo => self.operate(Op::Ora, r),
            Op::Rla => self.operate(Op::And, r),
            Op::Sre => self.operate(Op::Eor, r),
            Op::Rra => self.operate(Op::Adc, r),
            Op::Dcp => self.operate(Op::Cmp, r),
            Op::Isc => self.operate(Op::Sbc, r),
            _ => self.set_nz(r),
        }
        r
    }

    /// The four that store a register AND the address' high byte plus one,
    /// by accident: the address suffers too when it leaves the page, and the
    /// AND is lost when the processor was held just before.
    fn store_high(&mut self, bus: &mut Bus, what: Op, mode: Mode) {
        let (base, by) = match mode {
            Mode::IndirectY => {
                let zero = self.fetch(bus);
                (self.read_zero_two(bus, zero), self.y)
            }
            Mode::AbsoluteX => (self.fetch_two(bus), self.x),
            _ => (self.fetch_two(bus), self.y),
        };
        let before = bus.clock;
        let at = self.index(bus, base, by, true);
        let held = bus.clock - before > 1;
        let v = match what {
            Op::Shx => self.x,
            Op::Shy => self.y,
            _ => self.a & self.x,
        };
        if what == Op::Tas {
            self.s = self.a & self.x;
        }
        let high = ((base >> 8) as u8).wrapping_add(1);
        let stored = if held { v } else { v & high };
        let at = if (at ^ base) & 0xFF00 == 0 {
            at
        } else {
            at & 0xFF | u16::from(v & high) << 8
        };
        self.write(bus, at, stored);
    }
}
