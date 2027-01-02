//! The sound's own computer: its processor (an SPC700) with 64 KB of
//! memory, timers, and four ports the console talks to it through. The
//! mixer is in `dsp.rs`.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;
use crate::dsp::Dsp;
use crate::resample::Resampler;

/// The processor's cycles a second. (Its quartz says 1,024,000; consoles
/// were measured at a little more.)
pub const CLOCK: u64 = 1_025_280;

/// The program the chip starts with, at 0xFFC0: it clears the first page,
/// says 0xBBAA, and then stores what the console sends through the ports,
/// or starts it. Written for Texel from the protocol games rely on:
///
/// ```text
/// FFC0        mov  x, #$EF
///             mov  sp, x
///             mov  a, #0
/// clear:      mov  (x), a
///             dec  x
///             bne  clear
///             mov  a, #$AA
///             mov  y, #$BB
///             movw $F4, ya
/// wait:       cmp  $F4, #$CC
///             bne  wait
/// block:      movw ya, $F6        ; where to
///             movw $00, ya
///             movw ya, $F4        ; the kind, and what to answer
///             mov  $F4, a
///             mov  a, y
///             mov  x, a
///             bne  load
///             jmp  [!$0000+x]
/// load:       mov  y, #0
/// first:      mov  a, $F4
///             bne  first
/// next:       cmp  y, $F4
///             bne  other
///             mov  a, $F5
///             mov  $F4, y
///             mov  [$00]+y, a
///             inc  y
///             bne  next
///             inc  $01
///             bra  next
/// other:      bpl  next           ; not yet
///             bra  block          ; past the end: another
///             dw   $FFC0
/// ```
const BOOT: [u8; 64] = [
    0xCD, 0xEF, 0xBD, 0xE8, 0x00, 0xC6, 0x1D, 0xD0, 0xFC, 0xE8, 0xAA, 0x8D, 0xBB, 0xDA, 0xF4, 0x78, 0xCC, 0xF4, 0xD0,
    0xFB, 0xBA, 0xF6, 0xDA, 0x00, 0xBA, 0xF4, 0xC4, 0xF4, 0xDD, 0x5D, 0xD0, 0x03, 0x1F, 0x00, 0x00, 0x8D, 0x00, 0xE4,
    0xF4, 0xD0, 0xFC, 0x7E, 0xF4, 0xD0, 0x0D, 0xE4, 0xF5, 0xCB, 0xF4, 0xD7, 0x00, 0xFC, 0xD0, 0xF3, 0xAB, 0x01, 0x2F,
    0xEF, 0x10, 0xED, 0x2F, 0xD6, 0xC0, 0xFF,
];

mod flag {
    pub const C: u8 = 0x01;
    pub const Z: u8 = 0x02;
    pub const H: u8 = 0x08;
    /// Direct addresses are in page 1.
    pub const P: u8 = 0x20;
    pub const V: u8 = 0x40;
    pub const N: u8 = 0x80;
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Timer {
    /// Cycles until it counts (128, or 16 for the third).
    wait: u8,
    count: u8,
    target: u8,
    /// Four bits, cleared as they are read.
    out: u8,
    on: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Apu {
    a: u8,
    x: u8,
    y: u8,
    s: u8,
    p: u8,
    pc: u16,
    ram: Bytes<0x10000>,
    /// From the console, and to it.
    to: [u8; 4],
    from: [u8; 4],
    timers: [Timer; 3],
    /// The start's program is seen at the memory's end.
    boot: bool,
    dsp_at: u8,
    pub dsp: Dsp,
    /// Cycles until the next sample.
    sample: u8,
    /// SLEEP or STOP: for good.
    stopped: bool,
    /// Where it is, where the console is, and a cycle's length: in the
    /// console's clocks times `CLOCK`.
    now: u64,
    until: u64,
    cycle: u64,
    /// What either wrote to the other when that had not come so far yet:
    /// when, where, what.
    coming: Vec<(u64, u8, u8)>,
    going: Vec<(u64, u8, u8)>,
    #[serde(skip)]
    out: Resampler,
}

impl Default for Apu {
    fn default() -> Self {
        let mut ram = Bytes::default();
        // (A real one starts with such stripes.)
        for (k, v) in ram.iter_mut().enumerate() {
            *v = if k & 0x20 != 0 { 0xFF } else { 0 };
        }
        Self {
            a: 0,
            x: 0,
            y: 0,
            s: 0xEF,
            p: 0x02,
            pc: 0xFFC0,
            ram,
            to: [0; 4],
            from: [0; 4],
            timers: Default::default(),
            boot: true,
            dsp_at: 0,
            dsp: Dsp::default(),
            sample: 32,
            stopped: false,
            now: 0,
            until: 0,
            cycle: 1,
            coming: Vec::new(),
            going: Vec::new(),
            out: Resampler::default(),
        }
    }
}

/// The most cycles each instruction takes.
#[rustfmt::skip]
const LONGEST: [u8; 256] = [
    2, 8, 4, 7, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 6, 8,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 4, 6,
    2, 8, 4, 7, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 7, 4,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 3, 8,
    2, 8, 4, 7, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 6, 6,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 4, 5, 2, 2, 4, 3,
    2, 8, 4, 7, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 7, 5,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 6,
    2, 8, 4, 7, 3, 4, 3, 6, 2, 6, 5, 4, 5, 2, 4, 5,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 12, 5,
    3, 8, 4, 7, 3, 4, 3, 6, 2, 6, 4, 4, 5, 2, 4, 4,
    4, 8, 4, 7, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 4,
    3, 8, 4, 7, 4, 5, 4, 7, 2, 5, 6, 4, 5, 2, 4, 9,
    4, 8, 4, 7, 5, 6, 6, 7, 4, 5, 5, 5, 2, 2, 8, 3,
    2, 8, 4, 7, 3, 4, 3, 6, 2, 4, 5, 3, 4, 3, 4, 7,
    4, 8, 4, 7, 4, 5, 5, 6, 3, 4, 5, 4, 2, 2, 6, 7,
];

/// Whether an instruction only writes (and so may be let run past where the
/// console is).
fn is_store(op: u8) -> bool {
    matches!(
        op,
        0x8F | 0xAF | 0xC4..=0xC7 | 0xC9 | 0xCB | 0xCC | 0xD4..=0xD9 | 0xDA | 0xDB | 0xFA
    )
}

type Alu = fn(&mut Apu, u8, u8) -> u8;

impl Apu {
    /// The console is `clocks` of its own further, of `rate` a second. It
    /// follows, but for an instruction that would end later: programs count
    /// on each other's cycles when they talk, and the console may write
    /// something before.
    pub fn run(&mut self, clocks: u32, rate: u32) {
        self.cycle = rate.into();
        self.until = self.until.wrapping_add(u64::from(clocks) * CLOCK);
        while self.left() >= u64::from(self.longest()) * self.cycle {
            self.step();
        }
    }

    /// How far it is behind the console.
    fn left(&self) -> u64 {
        // (Ahead: none.)
        let left = self.until.wrapping_sub(self.now);
        if left >> 63 != 0 { 0 } else { left }
    }

    /// The cycles of the next instruction, at most.
    pub(crate) fn longest(&self) -> u8 {
        if self.stopped {
            1
        } else {
            LONGEST[usize::from(self.next())]
        }
    }

    fn next(&self) -> u8 {
        match self.pc {
            0xFFC0.. if self.boot => BOOT[usize::from(self.pc - 0xFFC0)],
            at => self.ram[usize::from(at)],
        }
    }

    /// The console reads what was written for it, after `run`.
    pub fn tell(&mut self, port: u8) -> u8 {
        // (It may be writing it now.)
        while self.left() > 0 && !self.stopped && is_store(self.next()) {
            self.step();
        }
        let until = self.until;
        let from = &mut self.from;
        self.going.retain(|&(at, k, v)| {
            let later = until.wrapping_sub(at) >> 63 != 0;
            if !later {
                from[usize::from(k)] = v;
            }
            later
        });
        self.from[usize::from(port)]
    }

    /// The console writes, after `run`.
    pub fn hear(&mut self, port: u8, v: u8) {
        self.coming.push((self.until, port, v));
    }

    /// What the console wrote by `now`.
    fn heard(&mut self, now: u64) {
        let to = &mut self.to;
        self.coming.retain(|&(at, k, v)| {
            let later = now.wrapping_sub(at) >> 63 != 0;
            if !later {
                to[usize::from(k)] = v;
            }
            later
        });
    }

    pub fn take_audio(&mut self) -> Vec<i16> {
        self.out.take()
    }

    /// Goes on with another's output.
    pub fn take_output(&mut self, other: &mut Self) {
        self.out = std::mem::take(&mut other.out);
    }

    /// For tools.
    pub fn debug_read(&self, at: u16) -> u8 {
        self.ram[usize::from(at)]
    }

    pub fn debug_pc(&self) -> u16 {
        self.pc
    }

    /// A cycle.
    #[inline]
    fn tick(&mut self) {
        self.now = self.now.wrapping_add(self.cycle);
        for (k, t) in self.timers.iter_mut().enumerate() {
            t.wait = t.wait.wrapping_sub(1);
            if t.wait & if k == 2 { 0x0F } else { 0x7F } != 0 {
                continue;
            }
            if t.on {
                t.count = t.count.wrapping_add(1);
                if t.count == t.target {
                    t.count = 0;
                    t.out = (t.out + 1) & 0xF;
                }
            }
        }
        self.sample -= 1;
        if self.sample == 0 {
            self.sample = 32;
            let v = self.dsp.sample(&mut self.ram);
            self.out.push(v);
        }
    }

    fn read(&mut self, at: u16) -> u8 {
        self.tick();
        match at {
            0xF0..=0xFF => match at & 0xF {
                2 => self.dsp_at,
                3 => self.dsp.read(self.dsp_at),
                k @ 4..=7 => {
                    // (A read looks at the port in the middle of its cycle, a
                    // write is there at its end: Kishin Douji Zenki's start
                    // needs the difference.)
                    if !self.coming.is_empty() {
                        self.heard(self.now.wrapping_sub(self.cycle / 2));
                    }
                    self.to[usize::from(k - 4)]
                }
                8 | 9 => self.ram[usize::from(at)],
                k @ 0xD..=0xF => std::mem::take(&mut self.timers[usize::from(k - 0xD)].out),
                _ => 0,
            },
            0xFFC0.. if self.boot => BOOT[usize::from(at - 0xFFC0)],
            _ => self.ram[usize::from(at)],
        }
    }

    fn write(&mut self, at: u16, v: u8) {
        self.tick();
        self.ram[usize::from(at)] = v;
        if at & 0xFFF0 != 0xF0 {
            return;
        }
        match at & 0xF {
            1 => {
                for (k, t) in self.timers.iter_mut().enumerate() {
                    let on = v >> k & 1 != 0;
                    if on && !t.on {
                        t.count = 0;
                        t.out = 0;
                    }
                    t.on = on;
                }
                self.heard(self.now);
                if v & 0x10 != 0 {
                    self.to[..2].fill(0);
                }
                if v & 0x20 != 0 {
                    self.to[2..].fill(0);
                }
                self.boot = v & 0x80 != 0;
            }
            2 => self.dsp_at = v,
            3 => self.dsp.write(self.dsp_at, v),
            k @ 4..=7 => self.going.push((self.now, k as u8 - 4, v)),
            k @ 0xA..=0xC => self.timers[usize::from(k - 0xA)].target = v,
            _ => {}
        }
    }

    fn fetch(&mut self) -> u8 {
        let v = self.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }

    fn fetch16(&mut self) -> u16 {
        let low = self.fetch();
        u16::from_le_bytes([low, self.fetch()])
    }

    /// A cycle reading what is thrown away.
    fn idle(&mut self) {
        self.tick();
    }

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

    fn nz(&mut self, v: u8) -> u8 {
        self.p = self.p & !(flag::N | flag::Z) | v & flag::N | if v == 0 { flag::Z } else { 0 };
        v
    }

    fn page(&self, at: u8) -> u16 {
        u16::from(at) | u16::from(self.p & flag::P) << 3
    }

    fn direct(&mut self) -> u16 {
        let at = self.fetch();
        self.page(at)
    }

    fn direct_by(&mut self, by: u8) -> u16 {
        let at = self.fetch().wrapping_add(by);
        self.idle();
        self.page(at)
    }

    /// A pointer in the direct page.
    fn pointer(&mut self, at: u16) -> u16 {
        let low = self.read(at);
        u16::from_le_bytes([low, self.read(at & 0xFF00 | at.wrapping_add(1) & 0xFF)])
    }

    /// The ways most operations with A find the other value, by the
    /// opcode's low bits.
    fn place(&mut self, op: u8) -> u16 {
        match op & 0x1F {
            0x04 => self.direct(),
            0x05 => self.fetch16(),
            0x06 => {
                self.idle();
                self.page(self.x)
            }
            0x07 => {
                let at = self.direct_by(self.x);
                self.pointer(at)
            }
            0x14 => self.direct_by(self.x),
            0x15 | 0x16 => {
                let by = if op & 1 != 0 { self.x } else { self.y };
                let at = self.fetch16().wrapping_add(u16::from(by));
                self.idle();
                at
            }
            _ => {
                let at = self.direct();
                let to = self.pointer(at).wrapping_add(u16::from(self.y));
                self.idle();
                to
            }
        }
    }

    fn or(&mut self, a: u8, b: u8) -> u8 {
        self.nz(a | b)
    }

    fn and(&mut self, a: u8, b: u8) -> u8 {
        self.nz(a & b)
    }

    fn eor(&mut self, a: u8, b: u8) -> u8 {
        self.nz(a ^ b)
    }

    fn cmp(&mut self, a: u8, b: u8) -> u8 {
        self.set(flag::C, a >= b);
        self.nz(a.wrapping_sub(b));
        a
    }

    fn adc(&mut self, a: u8, b: u8) -> u8 {
        let r = u16::from(a) + u16::from(b) + u16::from(self.p & flag::C);
        let v = r as u8;
        self.set(flag::C, r > 0xFF);
        self.set(flag::H, (a ^ b ^ v) & 0x10 != 0);
        self.set(flag::V, !(a ^ b) & (a ^ v) & 0x80 != 0);
        self.nz(v)
    }

    fn sbc(&mut self, a: u8, b: u8) -> u8 {
        self.adc(a, !b)
    }

    /// OR, AND, EOR, CMP, ADC and SBC, by the opcode's top bits.
    fn alu(op: u8) -> Alu {
        [Self::or, Self::and, Self::eor, Self::cmp, Self::adc, Self::sbc][usize::from(op >> 5) % 6]
    }

    /// ASL, ROL, LSR and ROR, DEC and INC, by the opcode's top bits.
    fn change(&mut self, op: u8, v: u8) -> u8 {
        let carry = self.p & flag::C;
        let r = match op >> 5 {
            0 | 1 => {
                self.set(flag::C, v & 0x80 != 0);
                v << 1 | if op >> 5 == 1 { carry } else { 0 }
            }
            2 | 3 => {
                self.set(flag::C, v & 1 != 0);
                v >> 1 | if op >> 5 == 3 { carry << 7 } else { 0 }
            }
            4 => v.wrapping_sub(1),
            _ => v.wrapping_add(1),
        };
        self.nz(r)
    }

    fn push(&mut self, v: u8) {
        self.write(0x100 | u16::from(self.s), v);
        self.s = self.s.wrapping_sub(1);
    }

    fn pull(&mut self) -> u8 {
        self.s = self.s.wrapping_add(1);
        self.read(0x100 | u16::from(self.s))
    }

    fn push16(&mut self, v: u16) {
        let [low, high] = v.to_le_bytes();
        self.push(high);
        self.push(low);
    }

    fn pull16(&mut self) -> u16 {
        let low = self.pull();
        u16::from_le_bytes([low, self.pull()])
    }

    fn branch(&mut self, go: bool) {
        let by = self.fetch() as i8;
        if go {
            self.idle();
            self.idle();
            self.pc = self.pc.wrapping_add_signed(i16::from(by));
        }
    }

    /// A bit anywhere in the first 8 KB: its address, and which.
    fn bit(&mut self) -> (u16, u8) {
        let at = self.fetch16();
        (at & 0x1FFF, 1 << (at >> 13))
    }

    fn ya(&self) -> u16 {
        u16::from_le_bytes([self.a, self.y])
    }

    fn set_ya(&mut self, v: u16) {
        [self.a, self.y] = v.to_le_bytes();
    }

    fn nz16(&mut self, v: u16) {
        self.p = self.p & !(flag::N | flag::Z) | (v >> 8) as u8 & flag::N | if v == 0 { flag::Z } else { 0 };
    }

    /// Runs an instruction: its cycles.
    fn step(&mut self) -> u32 {
        if self.stopped {
            self.idle();
            return 1;
        }
        // (Told by the samples' countdown: none takes 32 cycles.)
        let before = self.sample;
        let op = self.fetch();
        self.instruction(op);
        u32::from((before + 32 - self.sample - 1) % 32 + 1)
    }

    #[allow(clippy::too_many_lines)]
    fn instruction(&mut self, op: u8) {
        match op {
            0x00 => self.idle(),
            // OR, AND, EOR, CMP, ADC, SBC.
            0x00..=0xBF if matches!(op & 0x1F, 0x04..=0x07 | 0x14..=0x17) => {
                let at = self.place(op);
                let v = self.read(at);
                self.a = Self::alu(op)(self, self.a, v);
            }
            0x08 | 0x28 | 0x48 | 0x68 | 0x88 | 0xA8 => {
                let v = self.fetch();
                self.a = Self::alu(op)(self, self.a, v);
            }
            0x09 | 0x29 | 0x49 | 0x69 | 0x89 | 0xA9 | 0x18 | 0x38 | 0x58 | 0x78 | 0x98 | 0xB8 | 0x19 | 0x39 | 0x59
            | 0x79 | 0x99 | 0xB9 => {
                let (v, at);
                match op & 0x1F {
                    0x09 => {
                        let from = self.direct();
                        v = self.read(from);
                        at = self.direct();
                    }
                    0x18 => {
                        v = self.fetch();
                        at = self.direct();
                    }
                    _ => {
                        self.idle();
                        v = self.read(self.page(self.y));
                        at = self.page(self.x);
                    }
                }
                let old = self.read(at);
                let new = Self::alu(op)(self, old, v);
                if op >> 5 == 3 {
                    self.idle();
                } else {
                    self.write(at, new);
                }
            }
            0xC8 | 0xAD => {
                let v = self.fetch();
                self.cmp(if op == 0xC8 { self.x } else { self.y }, v);
            }
            0x3E | 0x7E => {
                let at = self.direct();
                let v = self.read(at);
                self.cmp(if op == 0x3E { self.x } else { self.y }, v);
            }
            0x1E | 0x5E => {
                let at = self.fetch16();
                let v = self.read(at);
                self.cmp(if op == 0x1E { self.x } else { self.y }, v);
            }
            // MOV.
            0xE4..=0xE7 | 0xF4..=0xF7 => {
                let at = self.place(op);
                let v = self.read(at);
                self.a = self.nz(v);
            }
            0xC4..=0xC7 | 0xD4..=0xD7 => {
                let at = self.place(op);
                self.read(at);
                self.write(at, self.a);
            }
            0xE8 | 0xCD | 0x8D => {
                let v = self.fetch();
                self.nz(v);
                match op {
                    0xE8 => self.a = v,
                    0xCD => self.x = v,
                    _ => self.y = v,
                }
            }
            0xE9 | 0xEC | 0xF8 | 0xEB | 0xF9 | 0xFB => {
                let at = match op {
                    0xE9 | 0xEC => self.fetch16(),
                    0xF8 | 0xEB => self.direct(),
                    0xF9 => self.direct_by(self.y),
                    _ => self.direct_by(self.x),
                };
                let v = self.read(at);
                self.nz(v);
                if matches!(op, 0xE9 | 0xF8 | 0xF9) {
                    self.x = v;
                } else {
                    self.y = v;
                }
            }
            0xC9 | 0xCC | 0xD8 | 0xCB | 0xD9 | 0xDB => {
                let at = match op {
                    0xC9 | 0xCC => self.fetch16(),
                    0xD8 | 0xCB => self.direct(),
                    0xD9 => self.direct_by(self.y),
                    _ => self.direct_by(self.x),
                };
                self.read(at);
                let v = if matches!(op, 0xC9 | 0xD8 | 0xD9) {
                    self.x
                } else {
                    self.y
                };
                self.write(at, v);
            }
            0xFA => {
                let from = self.direct();
                let v = self.read(from);
                let at = self.direct();
                self.write(at, v);
            }
            0x8F => {
                let v = self.fetch();
                let at = self.direct();
                self.read(at);
                self.write(at, v);
            }
            0xAF => {
                self.idle();
                self.idle();
                self.write(self.page(self.x), self.a);
                self.x = self.x.wrapping_add(1);
            }
            0xBF => {
                self.idle();
                let v = self.read(self.page(self.x));
                self.idle();
                self.a = self.nz(v);
                self.x = self.x.wrapping_add(1);
            }
            0x7D | 0xDD | 0x5D | 0xFD | 0x9D => {
                self.idle();
                let v = match op {
                    0x7D => self.x,
                    0xDD => self.y,
                    0x9D => self.s,
                    _ => self.a,
                };
                self.nz(v);
                match op {
                    0x7D | 0xDD => self.a = v,
                    0xFD => self.y = v,
                    _ => self.x = v,
                }
            }
            0xBD => {
                self.idle();
                self.s = self.x;
            }
            // Shifts, INC and DEC.
            0x0B | 0x2B | 0x4B | 0x6B | 0x8B | 0xAB | 0x1B | 0x3B | 0x5B | 0x7B | 0x9B | 0xBB | 0x0C | 0x2C | 0x4C
            | 0x6C | 0x8C | 0xAC => {
                let at = match op & 0x1F {
                    0x0B => self.direct(),
                    0x1B => self.direct_by(self.x),
                    _ => self.fetch16(),
                };
                let v = self.read(at);
                let v = self.change(op, v);
                self.write(at, v);
            }
            0x1C | 0x3C | 0x5C | 0x7C | 0x9C | 0xBC => {
                self.idle();
                self.a = self.change(op, self.a);
            }
            0x1D | 0x3D | 0xDC | 0xFC => {
                self.idle();
                let by = if matches!(op, 0x3D | 0xFC) { 1 } else { 0xFF };
                if op < 0x80 {
                    self.x = self.nz(self.x.wrapping_add(by));
                } else {
                    self.y = self.nz(self.y.wrapping_add(by));
                }
            }
            0x9F => {
                (0..4).for_each(|_| self.idle());
                self.a = self.nz(self.a.rotate_left(4));
            }
            // Words.
            0xBA => {
                let at = self.direct();
                let low = self.read(at);
                self.idle();
                let high = self.read(at & 0xFF00 | at.wrapping_add(1) & 0xFF);
                (self.a, self.y) = (low, high);
                self.nz16(self.ya());
            }
            0xDA => {
                let at = self.direct();
                self.read(at);
                self.write(at, self.a);
                self.write(at & 0xFF00 | at.wrapping_add(1) & 0xFF, self.y);
            }
            0x3A | 0x1A => {
                let at = self.direct();
                let next = at & 0xFF00 | at.wrapping_add(1) & 0xFF;
                let by = if op == 0x3A { 1 } else { 0xFFFF };
                let low = u16::from(self.read(at)).wrapping_add(by);
                self.write(at, low as u8);
                let high = u16::from(self.read(next)).wrapping_add(low >> 8);
                self.write(next, high as u8);
                self.nz16(high << 8 | low & 0xFF);
            }
            0x7A | 0x9A | 0x5A => {
                let at = self.direct();
                let low = self.read(at);
                if op != 0x5A {
                    self.idle();
                }
                let v = u16::from_le_bytes([low, self.read(at & 0xFF00 | at.wrapping_add(1) & 0xFF)]);
                if op == 0x5A {
                    let (r, less) = self.ya().overflowing_sub(v);
                    self.set(flag::C, !less);
                    return self.nz16(r);
                }
                let [low, high] = if op == 0x7A { v } else { !v }.to_le_bytes();
                self.set(flag::C, op == 0x9A);
                self.a = self.adc(self.a, low);
                self.y = self.adc(self.y, high);
                self.nz16(self.ya());
            }
            0xCF => {
                (0..8).for_each(|_| self.idle());
                self.set_ya(u16::from(self.y) * u16::from(self.a));
                self.nz(self.y);
            }
            0x9E => {
                (0..11).for_each(|_| self.idle());
                let ya = u32::from(self.ya());
                let x = u32::from(self.x);
                self.set(flag::V, u32::from(self.y) >= x);
                self.set(flag::H, self.y & 15 >= self.x & 15);
                if u32::from(self.y) < x << 1 {
                    (self.a, self.y) = ((ya / x) as u8, (ya % x) as u8);
                } else {
                    // (What its long division does when it overflows.)
                    let over = ya - (x << 9);
                    self.a = 255u32.wrapping_sub(over / (256 - x)) as u8;
                    self.y = (x + over % (256 - x)) as u8;
                }
                self.nz(self.a);
            }
            0xDF => {
                self.idle();
                self.idle();
                if self.is(flag::C) || self.a > 0x99 {
                    self.a = self.a.wrapping_add(0x60);
                    self.p |= flag::C;
                }
                if self.is(flag::H) || self.a & 0xF > 9 {
                    self.a = self.a.wrapping_add(6);
                }
                self.nz(self.a);
            }
            0xBE => {
                self.idle();
                self.idle();
                if !self.is(flag::C) || self.a > 0x99 {
                    self.a = self.a.wrapping_sub(0x60);
                    self.p &= !flag::C;
                }
                if !self.is(flag::H) || self.a & 0xF > 9 {
                    self.a = self.a.wrapping_sub(6);
                }
                self.nz(self.a);
            }
            // Branches and jumps.
            0x2F => self.branch(true),
            0x10 | 0x30 | 0x50 | 0x70 | 0x90 | 0xB0 | 0xD0 | 0xF0 => {
                let of = [flag::N, flag::V, flag::C, flag::Z][usize::from(op >> 6)];
                self.branch(self.is(of) == (op & 0x20 != 0));
            }
            0x03 | 0x13 | 0x23 | 0x33 | 0x43 | 0x53 | 0x63 | 0x73 | 0x83 | 0x93 | 0xA3 | 0xB3 | 0xC3 | 0xD3 | 0xE3
            | 0xF3 => {
                let at = self.direct();
                let v = self.read(at);
                self.idle();
                self.branch((v >> (op >> 5) & 1 != 0) == (op & 0x10 == 0));
            }
            0x2E | 0xDE => {
                let at = if op == 0x2E {
                    self.direct()
                } else {
                    self.direct_by(self.x)
                };
                let v = self.read(at);
                self.idle();
                self.branch(v != self.a);
            }
            0x6E => {
                let at = self.direct();
                let v = self.read(at).wrapping_sub(1);
                self.write(at, v);
                self.branch(v != 0);
            }
            0xFE => {
                self.idle();
                self.idle();
                self.y = self.y.wrapping_sub(1);
                self.branch(self.y != 0);
            }
            0x5F => self.pc = self.fetch16(),
            0x1F => {
                let at = self.fetch16().wrapping_add(u16::from(self.x));
                self.idle();
                let low = self.read(at);
                self.pc = u16::from_le_bytes([low, self.read(at.wrapping_add(1))]);
            }
            0x3F => {
                let to = self.fetch16();
                self.idle();
                self.push16(self.pc);
                self.idle();
                self.idle();
                self.pc = to;
            }
            0x4F => {
                let to = self.fetch();
                self.idle();
                self.push16(self.pc);
                self.idle();
                self.pc = 0xFF00 | u16::from(to);
            }
            0x01 | 0x11 | 0x21 | 0x31 | 0x41 | 0x51 | 0x61 | 0x71 | 0x81 | 0x91 | 0xA1 | 0xB1 | 0xC1 | 0xD1 | 0xE1
            | 0xF1 => {
                self.idle();
                self.idle();
                self.push16(self.pc);
                self.idle();
                let at = 0xFFDE - 2 * u16::from(op >> 4);
                let low = self.read(at);
                self.pc = u16::from_le_bytes([low, self.read(at + 1)]);
            }
            0x0F => {
                self.idle();
                self.push16(self.pc);
                self.push(self.p);
                self.idle();
                let low = self.read(0xFFDE);
                self.pc = u16::from_le_bytes([low, self.read(0xFFDF)]);
                // (B on, I off: bits 4 and 2.)
                self.p = self.p & !0x04 | 0x10;
            }
            0x6F => {
                self.idle();
                self.idle();
                self.pc = self.pull16();
            }
            0x7F => {
                self.idle();
                self.idle();
                self.p = self.pull();
                self.pc = self.pull16();
            }
            // The stack.
            0x2D | 0x4D | 0x6D | 0x0D => {
                self.idle();
                let v = [self.p, self.a, self.x, self.y][usize::from(op >> 5)];
                self.push(v);
                self.idle();
            }
            0xAE | 0xCE | 0xEE | 0x8E => {
                self.idle();
                self.idle();
                let v = self.pull();
                match op {
                    0xAE => self.a = v,
                    0xCE => self.x = v,
                    0xEE => self.y = v,
                    _ => self.p = v,
                }
            }
            // Bits.
            0x02 | 0x12 | 0x22 | 0x32 | 0x42 | 0x52 | 0x62 | 0x72 | 0x82 | 0x92 | 0xA2 | 0xB2 | 0xC2 | 0xD2 | 0xE2
            | 0xF2 => {
                let at = self.direct();
                let v = self.read(at);
                let bit = 1 << (op >> 5);
                self.write(at, if op & 0x10 == 0 { v | bit } else { v & !bit });
            }
            0x0E | 0x4E => {
                let at = self.fetch16();
                let v = self.read(at);
                self.nz(self.a.wrapping_sub(v));
                self.read(at);
                self.write(at, if op == 0x0E { v | self.a } else { v & !self.a });
            }
            0x0A | 0x2A | 0x4A | 0x6A | 0x8A | 0xAA => {
                let (at, bit) = self.bit();
                let v = self.read(at) & bit != 0;
                let c = self.is(flag::C);
                if matches!(op, 0x0A | 0x2A | 0x8A) {
                    self.idle();
                }
                let c = match op {
                    0x0A => c | v,
                    0x2A => c | !v,
                    0x4A => c & v,
                    0x6A => c & !v,
                    0x8A => c ^ v,
                    _ => v,
                };
                self.set(flag::C, c);
            }
            0xEA => {
                let (at, bit) = self.bit();
                let v = self.read(at);
                self.write(at, v ^ bit);
            }
            0xCA => {
                let (at, bit) = self.bit();
                let v = self.read(at);
                self.idle();
                self.write(at, if self.is(flag::C) { v | bit } else { v & !bit });
            }
            // Flags.
            0x60 | 0x80 | 0x20 | 0x40 | 0xE0 => {
                self.idle();
                match op {
                    0x60 => self.p &= !flag::C,
                    0x80 => self.p |= flag::C,
                    0x20 => self.p &= !flag::P,
                    0x40 => self.p |= flag::P,
                    _ => self.p &= !(flag::V | flag::H),
                }
            }
            0xED | 0xA0 | 0xC0 => {
                self.idle();
                self.idle();
                match op {
                    0xED => self.p ^= flag::C,
                    0xA0 => self.p |= 0x04,
                    _ => self.p &= !0x04,
                }
            }
            _ => {
                // SLEEP and STOP: nothing wakes it here.
                self.idle();
                self.idle();
                self.stopped = true;
            }
        }
    }
}

/// For `steps.rs`: the registers in its files' order (A, X, Y, S, P).
#[cfg(test)]
impl Apu {
    pub fn set_up(pc: u16, [a, x, y, s, p]: [u8; 5]) -> Self {
        Self {
            a,
            x,
            y,
            s,
            p,
            pc,
            boot: false,
            ..Self::default()
        }
    }

    pub fn memory(&mut self) -> &mut [u8; 0x10000] {
        &mut self.ram
    }

    pub fn one(&mut self) -> (u32, u16, [u8; 5]) {
        let cycles = self.step();
        (cycles, self.pc, [self.a, self.x, self.y, self.s, self.p])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(program: &[u8], n: usize) -> (Apu, Vec<u32>) {
        let mut apu = Apu {
            boot: false,
            ..Apu::default()
        };
        apu.ram[0x400..0x400 + program.len()].copy_from_slice(program);
        apu.ram[0..0xF0].fill(0);
        apu.pc = 0x400;
        let cycles = (0..n).map(|_| apu.step()).collect();
        (apu, cycles)
    }

    /// Their lengths, from the manufacturer's table.
    #[test]
    fn cycles() {
        #[rustfmt::skip]
        let all: [u8; 256] = [
            2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 6, 8, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 4, 6,
            2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 4, 5, 2, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 6, 5, 2, 2, 3, 8,
            2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 6, 6, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 4, 5, 2, 2, 4, 3,
            2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 4, 5, 5, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 6,
            2, 8, 4, 5, 3, 4, 3, 6, 2, 6, 5, 4, 5, 2, 4, 5, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 12, 5,
            3, 8, 4, 5, 3, 4, 3, 6, 2, 6, 4, 4, 5, 2, 4, 4, 2, 8, 4, 5, 4, 5, 5, 6, 5, 5, 5, 5, 2, 2, 3, 4,
            3, 8, 4, 5, 4, 5, 4, 7, 2, 5, 6, 4, 5, 2, 4, 9, 2, 8, 4, 5, 5, 6, 6, 7, 4, 5, 5, 5, 2, 2, 6, 3,
            2, 8, 4, 5, 3, 4, 3, 6, 2, 4, 5, 3, 4, 3, 4, 3, 2, 8, 4, 5, 4, 5, 5, 6, 3, 4, 5, 4, 2, 2, 4, 3,
        ];
        for op in 0..=255u8 {
            let (apu, cycles) = steps(&[op, 0x40, 0x02], 1);
            // (What branches does so by what the test's memory holds.)
            let taken = apu.pc.wrapping_sub(0x400) > 3
                && (op & 0xF == 3 || op & 0x1F == 0x10 || matches!(op, 0x2E | 0xDE | 0x6E | 0xFE | 0x2F));
            assert_eq!(
                cycles[0],
                u32::from(all[usize::from(op)]) + 2 * u32::from(taken),
                "{op:02X}"
            );
        }
    }

    /// The start's program takes a block from the console, and runs it.
    #[test]
    fn boot() {
        let mut apu = Apu::default();
        // (As fast as the console.)
        let run = |apu: &mut Apu, until: &dyn Fn([u8; 4]) -> bool| {
            (0..20_000).any(|_| {
                apu.run(1, CLOCK as u32);
                until([0, 1, 2, 3].map(|k| apu.tell(k)))
            })
        };
        assert!(run(&mut apu, &|from| from[0] == 0xAA && from[1] == 0xBB));
        apu.hear(2, 0x00);
        apu.hear(3, 0x02);
        apu.hear(1, 1);
        apu.hear(0, 0xCC);
        assert!(run(&mut apu, &|from| from[0] == 0xCC));
        // 300 bytes: mov $F5, #$42, then a loop, and filling.
        let program = [0x8F, 0x42, 0xF5, 0x2F, 0xFE];
        for k in 0..300usize {
            apu.hear(1, *program.get(k).unwrap_or(&(k as u8)));
            apu.hear(0, k as u8);
            assert!(run(&mut apu, &|from| from[0] == k as u8), "{k}");
        }
        apu.hear(2, 0x00);
        apu.hear(3, 0x02);
        apu.hear(1, 0);
        let kick = (300 + 1) as u8;
        apu.hear(0, kick);
        assert!(run(&mut apu, &|from| from[0] == kick));
        assert!(run(&mut apu, &|from| from[1] == 0x42));
        assert_eq!(apu.ram[0x200 + 299], 299u16 as u8);
        assert!((0x200..0x205).contains(&apu.pc));
    }

    #[test]
    fn divides() {
        let div = |ya: u16, x: u8| {
            let [a, y] = ya.to_le_bytes();
            let (apu, _) = steps(&[0xE8, a, 0x8D, y, 0xCD, x, 0x9E], 4);
            (apu.a, apu.y)
        };
        assert_eq!(div(1000, 7), (142, 6));
        assert_eq!(div(0xFFFF, 0xFF), (1, 0));
    }

    /// The third timer counts every 16 cycles.
    #[test]
    fn timer() {
        let (mut apu, _) = steps(&[0x8F, 4, 0xFC, 0x8F, 4, 0xF1, 0x2F, 0xFE], 2);
        let mut cycles = 0;
        while cycles < 64 * 5 + 20 {
            cycles += apu.step();
        }
        assert_eq!(apu.timers[2].out, 5);
    }
}
