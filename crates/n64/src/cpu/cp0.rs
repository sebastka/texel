//! Coprocessor 0: exceptions, interrupts, time, and what sets how addresses
//! are read.

use super::{Cpu, Done, Raised, rd, rs, rt};
use crate::bus::Bus;

pub const INDEX: usize = 0;
pub const RANDOM: usize = 1;
pub const ENTRY_LO0: usize = 2;
pub const ENTRY_LO1: usize = 3;
pub const CONTEXT: usize = 4;
pub const PAGE_MASK: usize = 5;
pub const WIRED: usize = 6;
pub const BAD_VADDR: usize = 8;
pub const COUNT: usize = 9;
pub const ENTRY_HI: usize = 10;
pub const COMPARE: usize = 11;
pub const STATUS: usize = 12;
pub const CAUSE: usize = 13;
pub const EPC: usize = 14;
pub const PRID: usize = 15;
pub const CONFIG: usize = 16;
pub const LL_ADDR: usize = 17;
pub const WATCH_LO: usize = 18;
pub const WATCH_HI: usize = 19;
pub const X_CONTEXT: usize = 20;
pub const PARITY: usize = 26;
pub const CACHE_ERROR: usize = 27;
pub const TAG_LO: usize = 28;
pub const TAG_HI: usize = 29;
pub const ERROR_EPC: usize = 30;

pub mod status {
    pub const IE: u32 = 1;
    pub const EXL: u32 = 2;
    pub const ERL: u32 = 4;
    pub const KSU: u32 = 0x18;
    pub const UX: u32 = 0x20;
    pub const SX: u32 = 0x40;
    pub const KX: u32 = 0x80;
    pub const SR: u32 = 1 << 20;
    pub const BEV: u32 = 1 << 22;
    pub const FR: u32 = 1 << 26;
    pub const CU1: u32 = 1 << 29;
    pub const CU2: u32 = 1 << 30;
}

/// Cause's interrupt lines.
pub const IP_RCP: u64 = 1 << 10;
pub const IP_RESET: u64 = 1 << 12;
pub const IP_TIMER: u64 = 1 << 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exception {
    Interrupt = 0,
    TlbModified = 1,
    TlbLoad = 2,
    TlbStore = 3,
    LoadAddress = 4,
    StoreAddress = 5,
    Syscall = 8,
    Break = 9,
    Reserved = 10,
    Coprocessor = 11,
    Overflow = 12,
    Trap = 13,
    FloatingPoint = 15,
}

impl Cpu {
    /// Count goes at half the processor's speed.
    fn count(&self) -> u32 {
        (self.now.wrapping_sub(self.count_base) / 2) as u32
    }

    /// When Count next comes to Compare.
    fn timer_due(&self) -> u64 {
        let left = (self.cp0[COMPARE] as u32).wrapping_sub(self.count());
        let left = if left == 0 { 1 << 32 } else { u64::from(left) };
        let even = self.now.wrapping_sub(self.count_base) / 2 * 2;
        self.count_base.wrapping_add(even).wrapping_add(2 * left)
    }

    pub fn random(&self) -> u64 {
        let wired = self.cp0[WIRED] & 63;
        let steps = self.now.wrapping_sub(self.random_base) / u64::from(super::CYCLES);
        if wired > 31 {
            return 63 - steps % 64;
        }
        31 - steps % (32 - wired)
    }

    /// What compiled code is made for, besides the address: whether there is
    /// a coprocessor 1, how its registers pair, whether its numbers are
    /// rounded as usual; and whose addresses they are.
    pub fn remode(&mut self) {
        let s = self.cp0[STATUS] as u32;
        let f = self.fcsr;
        let float = s & status::CU1 != 0;
        let usual = super::fpu::is_usual(f);
        let plain = s & (status::KSU | status::KX | status::SX | status::UX) == 0;
        self.mode =
            u32::from(float) | u32::from(s & status::FR != 0) << 1 | u32::from(usual) << 2 | u32::from(plain) << 3;
    }

    fn read_cp0(&mut self, r: usize) -> u64 {
        match r {
            RANDOM => self.random(),
            COUNT => u64::from(self.count()),
            7 | 21..=25 | 31 => self.cp0_latch,
            _ => self.cp0[r],
        }
    }

    fn write_cp0(&mut self, bus: &mut Bus, r: usize, v: u64) {
        self.cp0_latch = v;
        let low = v as u32;
        match r {
            INDEX => self.cp0[r] = u64::from(low & 0x8000_003F),
            ENTRY_LO0 | ENTRY_LO1 => self.cp0[r] = u64::from(low & 0x3FFF_FFFF),
            CONTEXT => self.cp0[r] = v & !0x7F_FFFF | self.cp0[r] & 0x7F_FFF0,
            X_CONTEXT => self.cp0[r] = v & !0x1_FFFF_FFFF | self.cp0[r] & 0x1_FFFF_FFF0,
            PAGE_MASK => self.cp0[r] = u64::from(low & 0x01FF_E000),
            WIRED => {
                self.cp0[r] = u64::from(low & 63);
                self.random_base = self.now;
            }
            COUNT => {
                self.count_base = self.now.wrapping_sub(2 * u64::from(low));
                self.timer = self.timer_due();
                self.deadline = self.deadline.min(self.now);
            }
            ENTRY_HI => {
                let before = self.cp0[r] as u8;
                self.cp0[r] = v & 0xC000_00FF_FFFF_E0FF;
                if before != v as u8 {
                    self.remap(bus);
                }
            }
            COMPARE => {
                self.cp0[r] = u64::from(low);
                self.cp0[CAUSE] &= !IP_TIMER;
                self.timer = self.timer_due();
                self.deadline = self.deadline.min(self.now);
            }
            STATUS => {
                let before = self.cp0[r] as u32;
                self.cp0[r] = super::sext(low & !(1 << 19));
                self.status_changed(bus, before);
            }
            CAUSE => {
                self.cp0[r] = self.cp0[r] & !0x300 | v & 0x300;
                self.deadline = self.deadline.min(self.now);
            }
            CONFIG => self.cp0[r] = self.cp0[r] & !0x0F00_800F | v & 0x0F00_800F,
            LL_ADDR => self.cp0[r] = u64::from(low),
            WATCH_LO => self.cp0[r] = u64::from(low & !4),
            WATCH_HI => self.cp0[r] = u64::from(low & 15),
            PARITY => self.cp0[r] = u64::from(low & 0xFF),
            TAG_LO => self.cp0[r] = u64::from(low & 0x0FFF_FFC0),
            EPC | ERROR_EPC => self.cp0[r] = v,
            _ => {}
        }
    }

    fn status_changed(&mut self, bus: &mut Bus, before: u32) {
        let now = self.cp0[STATUS] as u32;
        let whose = status::KSU | status::EXL | status::ERL;
        if (before ^ now) & whose != 0 {
            let kernel = |s: u32| s & status::KSU == 0 || s & (status::EXL | status::ERL) != 0;
            if kernel(before) != kernel(now) {
                self.remap(bus);
            }
        }
        self.remode();
        // An interrupt may be let in.
        self.deadline = self.deadline.min(self.now);
    }

    fn cop0_usable(&mut self, pc: u64, delay: bool) -> Done {
        let s = self.cp0[STATUS] as u32;
        if s & status::KSU == 0 || s & (status::EXL | status::ERL) != 0 || s & 1 << 28 != 0 {
            return Ok(());
        }
        Err(self.unusable(0, pc, delay))
    }

    pub fn cop0(&mut self, bus: &mut Bus, i: u32, pc: u64, delay: bool) -> Done {
        self.cop0_usable(pc, delay)?;
        let (t, d) = (rt(i), rd(i));
        match rs(i) {
            0x00 => {
                let v = self.read_cp0(d);
                self.set32(t, v as u32);
            }
            0x01 => {
                let v = self.read_cp0(d);
                self.set(t, v);
            }
            0x04 => self.write_cp0(bus, d, super::sext(self.gpr[t] as u32)),
            0x05 => self.write_cp0(bus, d, self.gpr[t]),
            0x10.. => match i & 0x3F {
                0x01 => self.read_tlb(bus, self.cp0[INDEX] as usize),
                0x02 => self.write_tlb(bus, self.cp0[INDEX] as usize),
                0x06 => self.write_tlb(bus, self.random() as usize),
                0x08 => self.probe_tlb(),
                0x18 => {
                    let before = self.cp0[STATUS] as u32;
                    let to = if before & status::ERL != 0 {
                        self.cp0[STATUS] &= !u64::from(status::ERL);
                        self.cp0[ERROR_EPC]
                    } else {
                        self.cp0[STATUS] &= !u64::from(status::EXL);
                        self.cp0[EPC]
                    };
                    self.ll = false;
                    self.jump(to);
                    self.status_changed(bus, before);
                }
                _ => {}
            },
            _ => return Err(self.raise(Exception::Reserved, pc, delay)),
        }
        Ok(())
    }

    /// Whether an interrupt is let in now.
    pub fn interrupted(&self) -> bool {
        let s = self.cp0[STATUS] as u32;
        s & (status::IE | status::EXL | status::ERL) == status::IE && self.cp0[CAUSE] as u32 & s & 0xFF00 != 0
    }

    /// Lets in the interrupt there is, if any: the timer's, the devices'.
    pub fn take_interrupt(&mut self, device: bool) {
        if self.now >= self.timer {
            self.timer += 1 << 33;
            self.cp0[CAUSE] |= IP_TIMER;
        }
        self.cp0[CAUSE] = self.cp0[CAUSE] & !IP_RCP | if device { IP_RCP } else { 0 };
        if self.interrupted() {
            let (pc, delay) = (self.pc, self.delay);
            self.raise(Exception::Interrupt, pc, delay);
        }
    }

    pub fn raise(&mut self, e: Exception, pc: u64, delay: bool) -> Raised {
        self.enter(e, 0x180, pc, delay)
    }

    fn enter(&mut self, e: Exception, offset: u64, pc: u64, delay: bool) -> Raised {
        let s = self.cp0[STATUS] as u32;
        let cause = self.cp0[CAUSE] & 0xFF00 | (e as u64) << 2;
        self.cp0[CAUSE] = cause | self.cp0[CAUSE] & 1 << 31;
        if s & status::EXL == 0 {
            self.cp0[CAUSE] = cause | u64::from(delay) << 31;
            self.cp0[EPC] = if delay { pc.wrapping_sub(4) } else { pc };
            self.cp0[STATUS] |= u64::from(status::EXL);
        }
        // (A handler is in kernel mode: the map is made again if it was not.
        // No game leaves it.)
        let base = if s & status::BEV != 0 {
            0xFFFF_FFFF_BFC0_0200
        } else {
            0xFFFF_FFFF_8000_0000
        };
        self.jump(base + offset);
        self.remode();
        Raised
    }

    pub fn unusable(&mut self, which: u64, pc: u64, delay: bool) -> Raised {
        self.raise(Exception::Coprocessor, pc, delay);
        self.cp0[CAUSE] |= which << 28;
        Raised
    }

    fn note_address(&mut self, at: u64) {
        self.cp0[BAD_VADDR] = at;
        self.cp0[CONTEXT] = self.cp0[CONTEXT] & !0x7F_FFF0 | at >> 9 & 0x7F_FFF0;
        self.cp0[X_CONTEXT] = self.cp0[X_CONTEXT] & !0x1_FFFF_FFF0 | at >> 9 & 0x7FFF_FFF0 | (at >> 62) << 31;
    }

    pub fn bad_address(&mut self, at: u64, e: Exception, pc: u64, delay: bool) -> Raised {
        self.note_address(at);
        self.raise(e, pc, delay)
    }

    /// `refill`: no entry for it, which has handlers of its own.
    pub fn bad_page(&mut self, at: u64, e: Exception, refill: bool, pc: u64, delay: bool) -> Raised {
        self.note_address(at);
        self.cp0[ENTRY_HI] = at & 0xC000_00FF_FFFF_E000 | self.cp0[ENTRY_HI] & 0xFF;
        let s = self.cp0[STATUS] as u32;
        let wide = match at >> 62 {
            0 => s & status::UX,
            1 => s & status::SX,
            _ => s & status::KX,
        };
        let wide = if s & status::KSU == 0 { s & status::KX } else { wide };
        let offset = match refill && s & status::EXL == 0 {
            true if wide != 0 => 0x080,
            true => 0x000,
            false => 0x180,
        };
        self.enter(e, offset, pc, delay)
    }
}
