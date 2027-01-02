//! The ARM7TDMI, the processor: its registers, its modes, its pipeline. The
//! instructions are in `arm` and `thumb`.
//!
//! An instruction starts with the fetch of the one after the next, as on the
//! chip: code that changes itself just ahead runs as it was.

use serde::{Deserialize, Serialize};

use crate::bus::Bus;

pub const N: u32 = 1 << 31;
pub const C: u32 = 1 << 29;
pub const V: u32 = 1 << 28;

pub const IRQ_OFF: u32 = 0x80;
const FIQ_OFF: u32 = 0x40;
const THUMB: u32 = 0x20;

pub mod mode {
    pub const USER: u32 = 0x10;
    pub const FIQ: u32 = 0x11;
    pub const IRQ: u32 = 0x12;
    pub const SUPERVISOR: u32 = 0x13;
    pub const ABORT: u32 = 0x17;
    pub const UNDEFINED: u32 = 0x1B;
    pub const SYSTEM: u32 = 0x1F;
}

/// Whether each condition (4 bits) holds, by the flags (4 bits).
const CONDITIONS: [u16; 16] = {
    let mut all = [0; 16];
    let mut flags = 0;
    while flags < 16 {
        let (n, z, c, v) = (flags & 8 != 0, flags & 4 != 0, flags & 2 != 0, flags & 1 != 0);
        let hold = [
            z,
            !z,
            c,
            !c,
            n,
            !n,
            v,
            !v,
            c && !z,
            !c || z,
            n == v,
            n != v,
            !z && n == v,
            z || n != v,
            true,
            false,
        ];
        let mut i = 0;
        while i < 16 {
            if hold[i] {
                all[i] |= 1 << flags;
            }
            i += 1;
        }
        flags += 1;
    }
    all
};

/// What a branch back to the same place found last time (see `Cpu::waits`).
#[derive(Clone, Default)]
struct Loop {
    at: u32,
    flags: u32,
    r: [u32; 15],
    now: u64,
    events: u64,
    effects: u64,
    prefetch: (u32, u32, u64),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Cpu {
    /// R15 is two instructions ahead of the one that runs.
    pub r: [u32; 16],
    /// The four flags, where CPSR has them.
    pub flags: u32,
    /// The rest of CPSR, but for the instruction set.
    pub control: u32,
    pub thumb: bool,
    /// R8 to R12, of the fast interrupt or of all other modes: those not in
    /// use.
    spare: [u32; 5],
    /// R13 and R14 by mode (see `bank`).
    banks: [[u32; 2]; 6],
    saved: [u32; 6],
    /// The next fetch goes on from the last.
    pub follows: bool,
    #[serde(skip)]
    last_loop: Loop,
}

/// Which of the banks a mode has.
fn bank(mode: u32) -> usize {
    match mode & 0x1F {
        mode::FIQ => 1,
        mode::IRQ => 2,
        mode::SUPERVISOR => 3,
        mode::ABORT => 4,
        mode::UNDEFINED => 5,
        _ => 0,
    }
}

impl Cpu {
    /// As the console's start leaves it.
    pub fn after_boot() -> Self {
        let mut cpu = Self {
            control: mode::SYSTEM,
            ..Self::default()
        };
        cpu.r[13] = 0x0300_7F00;
        // (It came there by a jump: some look for where they are by this.)
        cpu.r[14] = 0x0800_0000;
        cpu.banks[bank(mode::IRQ)][0] = 0x0300_7FA0;
        cpu.banks[bank(mode::SUPERVISOR)][0] = 0x0300_7FE0;
        cpu
    }

    /// As it is turned on.
    pub fn at_power_on() -> Self {
        Self {
            control: mode::SUPERVISOR | IRQ_OFF | FIQ_OFF,
            ..Self::default()
        }
    }

    pub fn cpsr(&self) -> u32 {
        self.flags | self.control | if self.thumb { THUMB } else { 0 }
    }

    /// Changes the mode: its registers come in place of the others'.
    fn set_mode(&mut self, control: u32) {
        let (from, to) = (bank(self.control), bank(control));
        self.control = control;
        if from == to {
            return;
        }
        self.banks[from] = [self.r[13], self.r[14]];
        [self.r[13], self.r[14]] = self.banks[to];
        if from == 1 || to == 1 {
            for (a, b) in self.r[8..13].iter_mut().zip(&mut self.spare) {
                std::mem::swap(a, b);
            }
        }
    }

    pub fn set_cpsr(&mut self, v: u32) {
        self.flags = v & 0xF000_0000;
        self.thumb = v & THUMB != 0;
        // (Bit 4 is always set.)
        self.set_mode(v & 0xDF | 0x10);
    }

    pub fn spsr(&self) -> u32 {
        match bank(self.control) {
            0 => self.cpsr(),
            i => self.saved[i],
        }
    }

    pub fn set_spsr(&mut self, v: u32) {
        let i = bank(self.control);
        if i != 0 {
            self.saved[i] = v;
        }
    }

    /// Runs `f` with the user's registers in place of the mode's.
    pub fn as_user(&mut self, f: impl FnOnce(&mut Self)) {
        let control = self.control;
        self.set_mode(mode::SYSTEM);
        f(self);
        self.set_mode(control);
    }

    pub fn holds(&self, condition: u32) -> bool {
        CONDITIONS[condition as usize & 15] >> (self.flags >> 28) & 1 != 0
    }

    pub fn carry(&self) -> u32 {
        self.flags >> 29 & 1
    }

    pub fn set_nz(&mut self, v: u32) {
        self.flags = self.flags & (C | V) | v & N | u32::from(v == 0) << 30;
    }

    pub fn set_nz_long(&mut self, v: u64) {
        self.flags = self.flags & (C | V) | (v >> 32) as u32 & N | u32::from(v == 0) << 30;
    }

    /// `a + b + carry`, and the flags of it.
    #[inline(always)]
    pub fn add(&mut self, a: u32, b: u32, carry: u32) -> u32 {
        let wide = u64::from(a) + u64::from(b) + u64::from(carry);
        let v = wide as u32;
        self.flags = v & N | u32::from(v == 0) << 30 | ((wide >> 32) as u32) << 29 | ((a ^ v) & (b ^ v)) >> 31 << 28;
        v
    }

    /// Goes on at `to`. R15 is then an instruction short, for the one that
    /// branches to end as any other.
    pub fn branch(&mut self, bus: &mut Bus, to: u32) {
        bus.leave();
        if self.thumb {
            let to = to & !1;
            bus.pipe[0] = bus.fetch16(to, false);
            bus.pipe[1] = bus.fetch16(to.wrapping_add(2), true);
            self.r[15] = to.wrapping_add(2);
        } else {
            let to = to & !3;
            bus.pipe[0] = bus.fetch32(to, false);
            bus.pipe[1] = bus.fetch32(to.wrapping_add(4), true);
            self.r[15] = to.wrapping_add(4);
        }
        self.follows = true;
    }

    /// The same, from outside of an instruction.
    pub fn start_at(&mut self, bus: &mut Bus, to: u32) {
        self.branch(bus, to);
        self.r[15] = self.r[15].wrapping_add(if self.thumb { 2 } else { 4 });
    }

    /// The address of the instruction to run next.
    pub fn next(&self) -> u32 {
        self.r[15].wrapping_sub(if self.thumb { 4 } else { 8 })
    }

    /// `back`: what R14 is then, from the address of the next instruction.
    fn enter(&mut self, bus: &mut Bus, vector: u32, mode: u32, back: u32) {
        let from = self.cpsr();
        self.set_mode(self.control & !0x1F | mode | IRQ_OFF);
        self.set_spsr(from);
        self.r[14] = back;
        self.thumb = false;
        self.branch(bus, vector);
    }

    /// An instruction's call of the BIOS, or one that does not exist (within
    /// one: R15 is corrected as it ends).
    pub fn call(&mut self, bus: &mut Bus, exists: bool) {
        let back = self.r[15].wrapping_sub(if self.thumb { 2 } else { 4 });
        if exists {
            self.enter(bus, 8, mode::SUPERVISOR, back);
        } else {
            self.enter(bus, 4, mode::UNDEFINED, back);
        }
    }

    fn interrupt(&mut self, bus: &mut Bus) {
        // The instruction that was next is fetched past, and dropped. (It goes
        // on from the last whatever came between.)
        bus.moment.cut = false;
        let back = self.next().wrapping_add(4);
        if self.thumb {
            bus.fetch16(self.r[15], self.follows);
        } else {
            bus.fetch32(self.r[15], self.follows);
        }
        self.enter(bus, 0x18, mode::IRQ, back);
        self.r[15] = self.r[15].wrapping_add(4);
    }

    /// Runs an instruction, or enters an interrupt.
    #[inline(always)]
    pub fn step(&mut self, bus: &mut Bus) {
        if bus.irq.line && self.control & IRQ_OFF == 0 && bus.moment.late != bus.now {
            self.interrupt(bus);
            return;
        }
        let op = bus.pipe[0];
        bus.pipe[0] = bus.pipe[1];
        let follows = std::mem::replace(&mut self.follows, true);
        if self.thumb {
            bus.pipe[1] = bus.fetch16(self.r[15], follows);
            self.thumb(bus, op);
            self.r[15] = self.r[15].wrapping_add(if self.thumb { 2 } else { 4 });
        } else {
            bus.pipe[1] = bus.fetch32(self.r[15], follows);
            if self.holds(op >> 28) {
                self.arm(bus, op);
            }
            self.r[15] = self.r[15].wrapping_add(if self.thumb { 2 } else { 4 });
        }
    }

    /// Called at each short branch back. Games wait for an interrupt by
    /// reading the same memory again and again: when nothing at all differs
    /// from the last time here, nothing will until the next event, and the
    /// rounds until then are passed over. Each takes as long as the last.
    pub fn waits(&mut self, bus: &mut Bus, to: u32) {
        // (With a cable, the other console may end the wait at any time.)
        if bus.sio.is_plugged() {
            return;
        }
        let last = &mut self.last_loop;
        let prefetch = bus.prefetch_state();
        if last.at == to
            && last.events == bus.events_run
            && last.effects == bus.effects
            && last.flags == self.flags
            && last.r[..] == self.r[..15]
            && last.prefetch == prefetch
        {
            let round = bus.now - last.now;
            // (The round in which the event comes is run.)
            let rounds = bus.until_event().saturating_sub(1).checked_div(round).unwrap_or(0);
            bus.skip(rounds.saturating_sub(1) * round);
        } else {
            last.at = to;
            last.events = bus.events_run;
            last.effects = bus.effects;
            last.flags = self.flags;
            last.r.copy_from_slice(&self.r[..15]);
            last.prefetch = prefetch;
        }
        last.now = bus.now;
    }

    pub fn forget_loop(&mut self) {
        self.last_loop = Loop::default();
    }
}
