//! The VR4300: a 64-bit MIPS III processor, interpreted. Compiled code
//! (`jit`) does exactly what this does, cycle for cycle.
//!
//! Time. Every instruction takes `CYCLES` of the processor's clock, a few
//! take more: caches and memory are not modelled, only what they cost on
//! average. A run ends past its deadline at the first place where a branch
//! (with its delay slot) or an exception has led somewhere, so that compiled
//! code only looks at the time there.

pub mod cp0;
pub mod fpu;
pub mod tlb;

use crate::bus::Bus;
use cp0::{Exception, status};
use serde::{Deserialize, Serialize};
use tlb::Tlb;

/// What an instruction takes, on average.
pub const CYCLES: u32 = 2;

/// Raised: the processor's state is the handler's already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raised;
pub type Done<T = ()> = Result<T, Raised>;

#[repr(C)]
#[derive(Clone, Serialize, Deserialize)]
pub struct Cpu {
    pub gpr: [u64; 32],
    /// As 32 registers of 64 bits (see `fpu` for how 32-bit halves pair).
    pub fpr: [u64; 32],
    pub hi: u64,
    pub lo: u64,
    /// The instruction to run, and the one after.
    pub pc: u64,
    pub next: u64,
    /// Cycles since power on.
    pub now: u64,
    /// The run ends past this.
    pub deadline: u64,
    pub fcsr: u32,
    /// What compiled code depends on besides its address: see `Cpu::mode`.
    pub mode: u32,
    /// The instruction to run is in a branch's delay slot.
    pub delay: bool,
    /// The last instruction ended something: a run may end here.
    pub landed: bool,
    pub ll: bool,
    /// Cop0's registers (Count and Random by the time).
    pub cp0: [u64; 32],
    /// `now` at which Count was 0 (it may be before power on).
    pub count_base: u64,
    /// `now` when Random was set to its most.
    pub random_base: u64,
    /// `now` when Count comes to Compare.
    pub timer: u64,
    /// The last value on Cop0's bus, which registers that do not exist
    /// read as; and Cop2's only register.
    pub cp0_latch: u64,
    pub cp2_latch: u64,
    pub tlb: Tlb,
}

fn rs(i: u32) -> usize {
    (i >> 21 & 31) as usize
}
fn rt(i: u32) -> usize {
    (i >> 16 & 31) as usize
}
fn rd(i: u32) -> usize {
    (i >> 11 & 31) as usize
}
fn sa(i: u32) -> u32 {
    i >> 6 & 31
}
fn simm(i: u32) -> u64 {
    i as i16 as u64
}
fn sext(v: u32) -> u64 {
    v as i32 as u64
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Self {
        let mut cpu = Self {
            gpr: [0; 32],
            fpr: [0; 32],
            hi: 0,
            lo: 0,
            pc: 0xFFFF_FFFF_BFC0_0000,
            next: 0xFFFF_FFFF_BFC0_0004,
            now: 0,
            deadline: 0,
            fcsr: 0,
            mode: 0,
            delay: false,
            landed: true,
            ll: false,
            cp0: [0; 32],
            count_base: 0,
            random_base: 0,
            timer: 1 << 33,
            cp0_latch: 0,
            cp2_latch: 0,
            tlb: Tlb::default(),
        };
        cpu.cp0[cp0::PRID] = 0xB22;
        cpu.cp0[cp0::CONFIG] = 0x7006_E463;
        cpu.cp0[cp0::STATUS] = 0x2410_00E0;
        cpu.cp0[cp0::EPC] = u64::MAX;
        cpu.cp0[cp0::ERROR_EPC] = u64::MAX;
        cpu.cp0[cp0::BAD_VADDR] = u64::MAX;
        cpu.cp0[cp0::CONTEXT] = 0x7F_FFF0;
        cpu.cp0[cp0::CAUSE] = 0xB000_007C;
        cpu.remode();
        cpu
    }

    fn set(&mut self, r: usize, v: u64) {
        self.gpr[r] = v;
        self.gpr[0] = 0;
    }

    fn set32(&mut self, r: usize, v: u32) {
        self.set(r, sext(v));
    }

    pub fn jump(&mut self, pc: u64) {
        self.pc = pc;
        self.next = pc.wrapping_add(4);
        self.delay = false;
        self.landed = true;
    }

    /// Runs until the deadline (see the module).
    pub fn run(&mut self, bus: &mut Bus) {
        loop {
            self.step(bus);
            if self.landed && self.now >= self.deadline {
                return;
            }
        }
    }

    /// One instruction.
    pub fn step(&mut self, bus: &mut Bus) {
        let pc = self.pc;
        self.now += u64::from(CYCLES);
        self.landed = self.delay;
        let Ok(instr) = self.fetch(bus, pc) else { return };
        let delay = self.delay;
        self.pc = self.next;
        self.next = self.pc.wrapping_add(4);
        self.delay = false;
        // (Raised: `exception` looks at these.)
        let _ = self.execute(bus, instr, pc, delay);
        if self.delay && self.next == pc {
            self.idle(bus, instr);
        }
    }

    /// One instruction for compiled code: `pc` and `next` are set here as
    /// `step` has them while it runs. In a delay slot, `target` is where its
    /// branch goes.
    pub fn step_compiled(&mut self, bus: &mut Bus, instr: u32, pc: u32, target: Option<u64>) -> bool {
        let pc = sext(pc);
        self.pc = target.unwrap_or(pc.wrapping_add(4));
        self.next = self.pc.wrapping_add(4);
        self.delay = false;
        self.landed = target.is_some();
        self.execute(bus, instr, pc, target.is_some()).is_err()
    }

    fn fetch(&mut self, bus: &mut Bus, pc: u64) -> Done<u32> {
        if let Some(at) = bus.map.plain_read(pc)
            && pc & 3 == 0
        {
            return Ok(bus.ram.read32(at));
        }
        if pc & 3 != 0 {
            return Err(self.bad_address(pc, Exception::LoadAddress, pc, self.delay));
        }
        let (at, _) = self.translate(pc, false, pc, self.delay)?;
        Ok(bus.read32(at, self.now))
    }

    // Branches.

    fn branch(&mut self, i: u32, pc: u64, taken: bool) {
        self.delay = true;
        if taken {
            self.next = pc.wrapping_add(4).wrapping_add(simm(i) << 2);
        }
    }

    /// At a branch to itself with nothing in its delay slot, waiting for an
    /// interrupt: nothing can happen before the deadline, whole rounds of
    /// the two instructions go by at once.
    fn idle(&mut self, bus: &Bus, instr: u32) {
        let forever = instr >> 16 == 0x1000 || instr >> 26 == 2;
        let empty = |p| bus.ram.read32(p) == 0;
        if forever && self.now < self.deadline && bus.map.plain_read(self.pc).is_some_and(empty) {
            let round = u64::from(2 * CYCLES);
            self.now += (self.deadline - self.now) / round * round;
        }
    }

    fn likely(&mut self, i: u32, pc: u64, taken: bool) {
        if taken {
            self.branch(i, pc, true);
        } else {
            // The delay slot is not run.
            self.pc = self.pc.wrapping_add(4);
            self.next = self.pc.wrapping_add(4);
            self.landed = true;
        }
    }

    // Memory.

    #[inline(always)]
    fn load<const N: usize>(&mut self, bus: &mut Bus, at: u64, pc: u64, delay: bool) -> Done<u64> {
        if at & (N as u64 - 1) != 0 {
            return Err(self.bad_address(at, Exception::LoadAddress, pc, delay));
        }
        if let Some(p) = bus.map.plain_read(at) {
            return Ok(bus.ram.read::<N>(p));
        }
        let (p, _) = self.translate(at, false, pc, delay)?;
        let v = bus.read::<N>(p, self.now);
        self.after_device(bus, p);
        Ok(v)
    }

    #[inline(always)]
    fn store<const N: usize>(&mut self, bus: &mut Bus, at: u64, v: u64, pc: u64, delay: bool) -> Done {
        if at & (N as u64 - 1) != 0 {
            return Err(self.bad_address(at, Exception::StoreAddress, pc, delay));
        }
        if let Some(p) = bus.map.plain_write(at) {
            bus.ram.write::<N>(p, v);
            return Ok(());
        }
        let (p, _) = self.translate(at, true, pc, delay)?;
        bus.write::<N>(p, v, self.now);
        self.after_device(bus, p);
        Ok(())
    }

    /// A device written to may have brought something closer, and one read
    /// may turn out to be done. (Memory comes here too where it is watched,
    /// which must change nothing.)
    fn after_device(&mut self, bus: &mut Bus, at: u32) {
        if at >= crate::bus::DEVICES && std::mem::take(&mut bus.stirred) {
            self.deadline = self.deadline.min(self.now);
        }
    }

    fn execute(&mut self, bus: &mut Bus, i: u32, pc: u64, delay: bool) -> Done {
        let (s, t) = (rs(i), rt(i));
        let (a, b) = (self.gpr[s], self.gpr[t]);
        // (From an address of 32 bits to another: no carry goes further.)
        let at = if a as i32 as u64 == a {
            sext((a as u32).wrapping_add(simm(i) as u32))
        } else {
            a.wrapping_add(simm(i))
        };
        match i >> 26 {
            0x00 => return self.special(bus, i, pc, delay),
            0x01 => return self.regimm(i, pc, delay),
            0x02 | 0x03 => {
                let to = pc.wrapping_add(4) & !0x0FFF_FFFF | u64::from(i & 0x3FF_FFFF) << 2;
                if i >> 26 == 3 {
                    self.set(31, pc.wrapping_add(8));
                }
                self.delay = true;
                self.next = to;
            }
            0x04 => self.branch(i, pc, a == b),
            0x05 => self.branch(i, pc, a != b),
            0x06 => self.branch(i, pc, a as i64 <= 0),
            0x07 => self.branch(i, pc, a as i64 > 0),
            0x08 => {
                let Some(v) = (a as i32).checked_add(i as i16 as i32) else {
                    return Err(self.raise(Exception::Overflow, pc, delay));
                };
                self.set32(t, v as u32);
            }
            0x09 => self.set32(t, (a as u32).wrapping_add(simm(i) as u32)),
            0x0A => self.set(t, u64::from((a as i64) < simm(i) as i64)),
            0x0B => self.set(t, u64::from(a < simm(i))),
            0x0C => self.set(t, a & u64::from(i as u16)),
            0x0D => self.set(t, a | u64::from(i as u16)),
            0x0E => self.set(t, a ^ u64::from(i as u16)),
            0x0F => self.set32(t, i << 16),
            0x10 => return self.cop0(bus, i, pc, delay),
            0x11 => return self.cop1(i, pc, delay),
            0x12 => return self.cop2(i, pc, delay),
            0x14 => self.likely(i, pc, a == b),
            0x15 => self.likely(i, pc, a != b),
            0x16 => self.likely(i, pc, a as i64 <= 0),
            0x17 => self.likely(i, pc, a as i64 > 0),
            0x18 => {
                let Some(v) = (a as i64).checked_add(simm(i) as i64) else {
                    return Err(self.raise(Exception::Overflow, pc, delay));
                };
                self.set(t, v as u64);
            }
            0x19 => self.set(t, a.wrapping_add(simm(i))),
            0x1A => {
                let shift = 8 * (at & 7);
                let v = self.load::<8>(bus, at & !7, pc, delay)?;
                self.set(t, v << shift | b & ((1 << shift) - 1));
            }
            0x1B => {
                let shift = 56 - 8 * (at & 7);
                let v = self.load::<8>(bus, at & !7, pc, delay)?;
                self.set(t, v >> shift | b & !(u64::MAX >> shift));
            }
            0x20 => {
                let v = self.load::<1>(bus, at, pc, delay)?;
                self.set(t, v as i8 as u64);
            }
            0x21 => {
                let v = self.load::<2>(bus, at, pc, delay)?;
                self.set(t, v as i16 as u64);
            }
            0x22 => {
                let shift = 8 * (at as u32 & 3);
                let v = self.load::<4>(bus, at & !3, pc, delay)? as u32;
                self.set32(t, v << shift | b as u32 & ((1 << shift) - 1));
            }
            0x23 => {
                let v = self.load::<4>(bus, at, pc, delay)?;
                self.set32(t, v as u32);
            }
            0x24 => {
                let v = self.load::<1>(bus, at, pc, delay)?;
                self.set(t, v);
            }
            0x25 => {
                let v = self.load::<2>(bus, at, pc, delay)?;
                self.set(t, v);
            }
            0x26 => {
                let shift = 24 - 8 * (at as u32 & 3);
                let v = self.load::<4>(bus, at & !3, pc, delay)? as u32;
                // (Only a whole word changes the upper half.)
                let v = v >> shift | b as u32 & !(u32::MAX >> shift);
                self.set32(t, v);
            }
            0x27 => {
                let v = self.load::<4>(bus, at, pc, delay)?;
                self.set(t, v);
            }
            0x28 => return self.store::<1>(bus, at, b, pc, delay),
            0x29 => return self.store::<2>(bus, at, b, pc, delay),
            0x2A => {
                let shift = 8 * (at as u32 & 3);
                let mask = u32::MAX >> shift;
                return self.store_part(
                    bus,
                    at & !3,
                    u64::from(b as u32 >> shift),
                    u64::from(mask),
                    false,
                    pc,
                    delay,
                );
            }
            0x2B => return self.store::<4>(bus, at, b, pc, delay),
            0x2C => {
                let shift = 8 * (at & 7);
                return self.store_part(bus, at & !7, b >> shift, u64::MAX >> shift, true, pc, delay);
            }
            0x2D => {
                let shift = 56 - 8 * (at & 7);
                return self.store_part(bus, at & !7, b << shift, u64::MAX << shift, true, pc, delay);
            }
            0x2E => {
                let shift = 24 - 8 * (at as u32 & 3);
                let (v, mask) = ((b as u32) << shift, u32::MAX << shift);
                return self.store_part(bus, at & !3, v.into(), mask.into(), false, pc, delay);
            }
            0x2F => return self.cache(bus, i, at, pc, delay),
            0x30 => {
                let v = self.load::<4>(bus, at, pc, delay)?;
                self.link(bus, at);
                self.set32(t, v as u32);
            }
            0x31 => {
                self.cop1_usable(pc, delay)?;
                let v = self.load::<4>(bus, at, pc, delay)?;
                self.set_fw(t, v as u32);
            }
            0x34 => {
                let v = self.load::<8>(bus, at, pc, delay)?;
                self.link(bus, at);
                self.set(t, v);
            }
            0x35 => {
                self.cop1_usable(pc, delay)?;
                let v = self.load::<8>(bus, at, pc, delay)?;
                self.set_fd(t, v);
            }
            0x37 => {
                let v = self.load::<8>(bus, at, pc, delay)?;
                self.set(t, v);
            }
            0x38 => {
                if self.ll {
                    self.store::<4>(bus, at, b, pc, delay)?;
                }
                self.set(t, u64::from(self.ll));
            }
            0x39 => {
                self.cop1_usable(pc, delay)?;
                let v = self.fw(t);
                return self.store::<4>(bus, at, v.into(), pc, delay);
            }
            0x3C => {
                if self.ll {
                    self.store::<8>(bus, at, b, pc, delay)?;
                }
                self.set(t, u64::from(self.ll));
            }
            0x3D => {
                self.cop1_usable(pc, delay)?;
                let v = self.fd(t);
                return self.store::<8>(bus, at, v, pc, delay);
            }
            0x3F => return self.store::<8>(bus, at, b, pc, delay),
            0x33 => return self.cop2_unusable(3, pc, delay),
            _ => return Err(self.raise(Exception::Reserved, pc, delay)),
        }
        Ok(())
    }

    /// SWL and the like: the bits of `mask` of a word, or a doubleword.
    #[allow(clippy::too_many_arguments)]
    fn store_part(&mut self, bus: &mut Bus, at: u64, v: u64, mask: u64, double: bool, pc: u64, delay: bool) -> Done {
        if let Some(p) = bus.map.plain_write(at) {
            if double {
                let old = bus.ram.read::<8>(p);
                bus.ram.write::<8>(p, old & !mask | v & mask);
            } else {
                let old = bus.ram.read::<4>(p);
                bus.ram.write::<4>(p, old & !mask | v & mask);
            }
            return Ok(());
        }
        let (p, _) = self.translate(at, true, pc, delay)?;
        if double {
            let old = bus.read::<8>(p, self.now);
            bus.write::<8>(p, old & !mask | v & mask, self.now);
        } else {
            let old = bus.read::<4>(p, self.now);
            bus.write::<4>(p, old & !mask | v & mask, self.now);
        }
        self.after_device(bus, p);
        Ok(())
    }

    fn link(&mut self, bus: &Bus, at: u64) {
        self.ll = true;
        if let Some(p) = self.physical(bus, at) {
            self.cp0[cp0::LL_ADDR] = u64::from(p >> 4);
        }
    }

    /// Caches are not modelled: what is written is in memory at once. The
    /// address is still looked up.
    fn cache(&mut self, bus: &Bus, i: u32, at: u64, pc: u64, delay: bool) -> Done {
        // (By index: no address.)
        if matches!(rt(i) >> 2, 0..=2) {
            return Ok(());
        }
        if bus.map.plain_read(at).is_none() {
            self.translate(at, false, pc, delay)?;
        }
        Ok(())
    }

    fn special(&mut self, _bus: &mut Bus, i: u32, pc: u64, delay: bool) -> Done {
        let (s, t, d) = (rs(i), rt(i), rd(i));
        let (a, b) = (self.gpr[s], self.gpr[t]);
        let (wa, wb) = (a as u32, b as u32);
        match i & 0x3F {
            0x00 => self.set32(d, wb << sa(i)),
            0x02 => self.set32(d, wb >> sa(i)),
            // (The upper half's bits come in, on the real one.)
            0x03 => self.set32(d, (b as i64 >> sa(i)) as u32),
            0x04 => self.set32(d, wb << (wa & 31)),
            0x06 => self.set32(d, wb >> (wa & 31)),
            0x07 => self.set32(d, (b as i64 >> (wa & 31)) as u32),
            0x08 => {
                self.next = a;
                self.delay = true;
            }
            0x09 => {
                self.next = a;
                self.delay = true;
                self.set(d, pc.wrapping_add(8));
            }
            0x0C => return Err(self.raise(Exception::Syscall, pc, delay)),
            0x0D => return Err(self.raise(Exception::Break, pc, delay)),
            0x0F => {}
            0x10 => self.set(d, self.hi),
            0x11 => self.hi = a,
            0x12 => self.set(d, self.lo),
            0x13 => self.lo = a,
            0x14 => self.set(d, b << (a & 63)),
            0x16 => self.set(d, b >> (a & 63)),
            0x17 => self.set(d, (b as i64 >> (a & 63)) as u64),
            0x18 => {
                let v = i64::from(wa as i32) * i64::from(wb as i32);
                (self.hi, self.lo) = (sext((v >> 32) as u32), sext(v as u32));
                self.now += MULT;
            }
            0x19 => {
                let v = u64::from(wa) * u64::from(wb);
                (self.hi, self.lo) = (sext((v >> 32) as u32), sext(v as u32));
                self.now += MULT;
            }
            0x1A => {
                let (n, d) = (wa as i32, wb as i32);
                (self.lo, self.hi) = if d == 0 {
                    (if n < 0 { 1 } else { u64::MAX }, n as u64)
                } else {
                    (n.wrapping_div(d) as u64, n.wrapping_rem(d) as u64)
                };
                self.now += DIV;
            }
            0x1B => {
                (self.lo, self.hi) = match wa.checked_div(wb) {
                    None => (u64::MAX, sext(wa)),
                    Some(q) => (sext(q), sext(wa % wb)),
                };
                self.now += DIV;
            }
            0x1C => {
                let v = i128::from(a as i64) * i128::from(b as i64);
                (self.hi, self.lo) = ((v >> 64) as u64, v as u64);
                self.now += DMULT;
            }
            0x1D => {
                let v = u128::from(a) * u128::from(b);
                (self.hi, self.lo) = ((v >> 64) as u64, v as u64);
                self.now += DMULT;
            }
            0x1E => {
                let (n, d) = (a as i64, b as i64);
                (self.lo, self.hi) = if d == 0 {
                    (if n < 0 { 1 } else { u64::MAX }, a)
                } else {
                    (n.wrapping_div(d) as u64, n.wrapping_rem(d) as u64)
                };
                self.now += DDIV;
            }
            0x1F => {
                (self.lo, self.hi) = match a.checked_div(b) {
                    None => (u64::MAX, a),
                    Some(q) => (q, a % b),
                };
                self.now += DDIV;
            }
            0x20 => match (wa as i32).checked_add(wb as i32) {
                Some(v) => self.set32(d, v as u32),
                None => return Err(self.raise(Exception::Overflow, pc, delay)),
            },
            0x21 => self.set32(d, wa.wrapping_add(wb)),
            0x22 => match (wa as i32).checked_sub(wb as i32) {
                Some(v) => self.set32(d, v as u32),
                None => return Err(self.raise(Exception::Overflow, pc, delay)),
            },
            0x23 => self.set32(d, wa.wrapping_sub(wb)),
            0x24 => self.set(d, a & b),
            0x25 => self.set(d, a | b),
            0x26 => self.set(d, a ^ b),
            0x27 => self.set(d, !(a | b)),
            0x2A => self.set(d, u64::from((a as i64) < b as i64)),
            0x2B => self.set(d, u64::from(a < b)),
            0x2C => match (a as i64).checked_add(b as i64) {
                Some(v) => self.set(d, v as u64),
                None => return Err(self.raise(Exception::Overflow, pc, delay)),
            },
            0x2D => self.set(d, a.wrapping_add(b)),
            0x2E => match (a as i64).checked_sub(b as i64) {
                Some(v) => self.set(d, v as u64),
                None => return Err(self.raise(Exception::Overflow, pc, delay)),
            },
            0x2F => self.set(d, a.wrapping_sub(b)),
            0x30 => return self.trap(a as i64 >= b as i64, pc, delay),
            0x31 => return self.trap(a >= b, pc, delay),
            0x32 => return self.trap((a as i64) < b as i64, pc, delay),
            0x33 => return self.trap(a < b, pc, delay),
            0x34 => return self.trap(a == b, pc, delay),
            0x36 => return self.trap(a != b, pc, delay),
            0x38 => self.set(d, b << sa(i)),
            0x3A => self.set(d, b >> sa(i)),
            0x3B => self.set(d, (b as i64 >> sa(i)) as u64),
            0x3C => self.set(d, b << (sa(i) + 32)),
            0x3E => self.set(d, b >> (sa(i) + 32)),
            0x3F => self.set(d, (b as i64 >> (sa(i) + 32)) as u64),
            _ => return Err(self.raise(Exception::Reserved, pc, delay)),
        }
        Ok(())
    }

    fn trap(&mut self, on: bool, pc: u64, delay: bool) -> Done {
        if on {
            Err(self.raise(Exception::Trap, pc, delay))
        } else {
            Ok(())
        }
    }

    fn regimm(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        let a = self.gpr[rs(i)];
        let n = a as i64;
        let op = rt(i);
        if op & 0x1C == 0x10 {
            self.set(31, pc.wrapping_add(8));
        }
        match op {
            0x00 | 0x10 => self.branch(i, pc, n < 0),
            0x01 | 0x11 => self.branch(i, pc, n >= 0),
            0x02 | 0x12 => self.likely(i, pc, n < 0),
            0x03 | 0x13 => self.likely(i, pc, n >= 0),
            0x08 => return self.trap(n >= simm(i) as i64, pc, delay),
            0x09 => return self.trap(a >= simm(i), pc, delay),
            0x0A => return self.trap(n < simm(i) as i64, pc, delay),
            0x0B => return self.trap(a < simm(i), pc, delay),
            0x0C => return self.trap(a == simm(i), pc, delay),
            0x0E => return self.trap(a != simm(i), pc, delay),
            _ => return Err(self.raise(Exception::Reserved, pc, delay)),
        }
        Ok(())
    }

    /// No coprocessor 2 in this console, but one register that can be
    /// written and read.
    fn cop2(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        if self.cp0[cp0::STATUS] as u32 & status::CU2 == 0 {
            return self.cop2_unusable(2, pc, delay);
        }
        let t = rt(i);
        match rs(i) {
            0x00 | 0x02 => self.set32(t, self.cp2_latch as u32),
            0x01 => self.set(t, self.cp2_latch),
            0x04..=0x06 => self.cp2_latch = self.gpr[t],
            _ => {
                self.raise(Exception::Reserved, pc, delay);
                self.cp0[cp0::CAUSE] |= 2 << 28;
                return Err(Raised);
            }
        }
        Ok(())
    }

    fn cop2_unusable(&mut self, which: u64, pc: u64, delay: bool) -> Done {
        Err(self.unusable(which, pc, delay))
    }
}

pub const MULT: u64 = 8;
pub const DIV: u64 = 72;
pub const DMULT: u64 = 14;
pub const DDIV: u64 = 136;
