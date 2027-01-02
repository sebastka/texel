//! What is at the console's addresses: memory, the devices' registers and
//! the cartridge; and the time of what they do.
//!
//! Transfers are made at once and said to be over when they would be. The
//! RSP runs behind the processor: a slice at a time, and up to the moment
//! whenever the processor looks at something of it.

use crate::ai::Ai;
use crate::away::Away;
use crate::cart::Cart;
use crate::map::{LINE, Map, PAGE};
use crate::mi::{self, Mi};
use crate::pif::{Eeprom, Pif};
use crate::ram::Ram;
use crate::rdp::{self, Rdp};
use crate::rsp::{Act, Rsp, status as sp};
use crate::vi::Vi;
use serde::{Deserialize, Serialize};

/// Memory is below.
pub const DEVICES: u32 = 0x03F0_0000;

/// How far the processor gets ahead of a running RSP.
pub const SLICE: u64 = 1200;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pi {
    ram_at: u32,
    cart_at: u32,
    domains: [u32; 8],
    running: bool,
    busy_until: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Si {
    ram_at: u32,
    busy_until: u64,
    told: bool,
}

/// The RDP's side of commands: where they are read from.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Dp {
    pub start: u32,
    pub end: u32,
    pub current: u32,
    pub status: u32,
    /// When it is done with what it was given, and whether the processor
    /// is told then.
    pub busy_until: u64,
    pub tell: bool,
}

/// Bits of its status.
mod dp {
    pub const FROM_RSP: u32 = 1;
    pub const FREEZE: u32 = 2;
    pub const FLUSH: u32 = 4;
    pub const END_GIVEN: u32 = 0x200;
    pub const START_GIVEN: u32 = 0x400;
}

pub struct Bus {
    pub ram: Ram,
    pub map: Map,
    pub cart: Cart,
    pub sp: Box<Rsp>,
    pub sp_jit: Option<Box<crate::jit::rsp::Jit>>,
    pub dp: Dp,
    pub mi: Mi,
    pub vi: Vi,
    pub ai: Ai,
    pub pi: Pi,
    pub si: Si,
    pub pif: Pif,
    pub ri: [u32; 8],
    pub ram_regs: [u32; 16],
    /// A device was written to: what is due may have changed.
    pub stirred: bool,
    /// The TLB's pages changed.
    pub remapped: bool,
    /// Pages of code written to, for the compiled code.
    pub code_written: Vec<u32>,
    /// What draws, and its commands not costed yet.
    pub rdp: Rdp,
    /// Or where it is done; `rdp` is then only as states need it.
    pub away: Option<Box<Away>>,
    pub waiting: Vec<u64>,
    pub cycle: u32,
}

/// What is left of the count (see `run_rsp`): games want 4C000 to 4FFFF.
const COUNTED: u32 = 0x4_F000;
/// Where that loop is, which starts with a jump once the count is out.
const COUNTING: usize = 0x1E8;

impl Bus {
    pub fn new(ram: usize, cart: Cart, pif: Pif, region: crate::Region) -> Self {
        Self {
            ram: Ram::new(ram),
            map: Map::new(ram),
            cart,
            sp: Box::default(),
            sp_jit: None,
            dp: Dp {
                status: 0x80,
                ..Default::default()
            },
            mi: Mi::default(),
            vi: Vi::new(region),
            ai: Ai::new(region),
            pi: Pi::default(),
            si: Si::default(),
            pif,
            ri: [0, 0, 0, 0x14, 0, 0, 0, 0],
            ram_regs: [0; 16],
            stirred: false,
            remapped: false,
            code_written: Vec::new(),
            rdp: Rdp::new(ram),
            away: None,
            waiting: Vec::new(),
            cycle: 0,
        }
    }

    /// As much memory as this from now on.
    pub fn resize(&mut self, ram: usize) {
        self.ram = Ram::new(ram);
        self.map = Map::new(ram);
        self.rdp = Rdp::new(ram);
    }

    // Time.

    /// When something is next due.
    pub fn due(&self, now: u64) -> u64 {
        let mut t = self.vi.field_end().min(self.vi.interrupt_due()).min(self.ai.due());
        if self.pi.running {
            t = t.min(self.pi.busy_until);
        }
        if self.si.told {
            t = t.min(self.si.busy_until);
        }
        if self.dp.tell {
            t = t.min(self.dp.busy_until);
        }
        if self.sp.is_running() {
            t = t.min(now + SLICE);
        }
        t
    }

    /// Everything up to `now`. True: a field ended.
    pub fn catch_up(&mut self, now: u64) -> bool {
        self.run_rsp(now);
        if self.pi.running && now >= self.pi.busy_until {
            self.pi.running = false;
            self.mi.raised |= mi::PI;
        }
        if self.si.told && now >= self.si.busy_until {
            self.si.told = false;
            self.mi.raised |= mi::SI;
        }
        if self.dp.tell && now >= self.dp.busy_until {
            self.dp.tell = false;
            self.mi.raised |= mi::DP;
        }
        if now >= self.ai.due() {
            self.play(now);
        }
        if now >= self.vi.interrupt_due() {
            self.vi.tell();
            self.mi.raised |= mi::VI;
        }
        if now >= self.vi.field_end() {
            self.play(now);
            self.vi.next_field();
            return true;
        }
        false
    }

    fn play(&mut self, now: u64) {
        if self.away.is_some() {
            let playing: Vec<_> = self.ai.playing().collect();
            playing.into_iter().for_each(|(at, len)| self.before_read(at, len));
        }
        if self.ai.run(&self.ram, now) {
            self.mi.raised |= mi::AI;
        }
    }

    // Memory.

    #[inline]
    pub fn read<const N: usize>(&mut self, at: u32, now: u64) -> u64 {
        if at < DEVICES {
            self.before_read(at, N as u32);
            return self.ram.read::<N>(at as usize);
        }
        if N == 8 {
            return u64::from(self.read32(at, now)) << 32 | u64::from(self.read32(at + 4, now));
        }
        let shift = 8 * (4 - N as u32 - (at & 3));
        let word = if (0x1000_0000..0x1FC0_0000).contains(&at) && at & 2 != 0 {
            // (Its bus counts halfwords from there, whatever is wanted.)
            self.read32(at & !3, now) << 16 | self.read32((at & !3) + 4, now) >> 16
        } else {
            self.read32(at & !3, now)
        };
        let v = u64::from(word >> shift);
        v & (u64::MAX >> (64 - 8 * N))
    }

    pub fn read32(&mut self, at: u32, now: u64) -> u32 {
        match at >> 20 {
            0x000..0x03F => {
                self.before_read(at, 4);
                self.ram.read32(at as usize)
            }
            0x03F => self.ram_regs[at as usize >> 2 & 15],
            0x040 => {
                if self.sp.is_running() {
                    self.run_rsp(now);
                    // (Seen to have ended, it has interrupted too.)
                    self.stirred |= !self.sp.is_running();
                }
                match at >> 16 & 15 {
                    0..=3 => self.sp.word(at as usize),
                    4..=7 => self.read_sp(at as usize >> 2 & 7, now),
                    8 if at & 4 == 0 => self.sp.pc,
                    _ => 0,
                }
            }
            0x041 => self.read_dp(at as usize >> 2 & 7, now),
            0x042 => 0,
            0x043 => self.mi.read(at as usize >> 2),
            0x044 => self.vi.read(at as usize >> 2 & 15, now),
            0x045 => {
                self.play(now);
                self.ai.read(at as usize >> 2 & 7)
            }
            0x046 => match at >> 2 & 15 {
                0 => self.pi.ram_at,
                1 => self.pi.cart_at,
                2 | 3 => 0x7F,
                4 => {
                    let busy = u32::from(self.pi.running && now < self.pi.busy_until);
                    let io = u32::from(self.cart.is_busy(now));
                    busy | io << 1 | (self.mi.raised & mi::PI) >> 1
                }
                r => self.pi.domains.get(r as usize - 5).copied().unwrap_or(0),
            },
            0x047 => self.ri[at as usize >> 2 & 7],
            0x048 => match at >> 2 & 7 {
                0 => self.si.ram_at,
                6 => u32::from(now < self.si.busy_until) | (self.mi.raised & mi::SI) << 11,
                _ => 0,
            },
            0x080..0x100 => self.cart.save_read32(at & 0x7FF_FFFF),
            0x100..0x1FC => match self.cart.is_held(now) {
                Some(v) => v,
                None => self.cart.rom32(at & 0xFFF_FFFF),
            },
            0x1FC if at & 0xF_FFC0 == 0x7C0 => {
                let at = at as usize & 0x3C;
                let b = &self.pif.ram[at..at + 4];
                u32::from_be_bytes([b[0], b[1], b[2], b[3]])
            }
            0x1FC => 0,
            // (Nothing there.)
            _ => (at & 0xFFFF) * 0x1_0001,
        }
    }

    #[inline]
    pub fn write<const N: usize>(&mut self, at: u32, v: u64, now: u64) {
        if at < DEVICES {
            self.ram.write::<N>(at as usize, v);
            self.wrote(at, N as u32);
            return;
        }
        // (Devices take the lines as they are, whatever the size.)
        let v = match N {
            8 => (v >> 32) as u32,
            _ => (v as u32) << (8 * (4 - N as u32 - (at & 3))),
        };
        self.write32(at & !3, v, now);
    }

    /// Memory is about to be read by other than the processor's plain way.
    #[inline]
    pub fn before_read(&mut self, at: u32, len: u32) {
        if let Some(away) = &mut self.away {
            away.before_read(at, len, &mut self.ram, &mut self.map);
        }
    }

    /// Memory was written to by other than the processor's plain way.
    pub fn wrote(&mut self, at: u32, len: u32) {
        if len == 0 {
            return;
        }
        if let Some(away) = &mut self.away {
            away.after_write(at, len, &self.ram, &mut self.map);
        }
        let end = at + len - 1;
        for page in at / PAGE..=end / PAGE {
            let lines = self.map.lines(page);
            if lines == 0 {
                continue;
            }
            let first = at.max(page * PAGE) % PAGE / LINE;
            let last = end.min(page * PAGE + PAGE - 1) % PAGE / LINE;
            if lines << (63 - last) >> (63 - last + first) != 0 && !self.code_written.contains(&page) {
                self.code_written.push(page);
            }
        }
    }

    fn write32(&mut self, at: u32, v: u32, now: u64) {
        self.stirred = true;
        match at >> 20 {
            0x03F => self.ram_regs[at as usize >> 2 & 15] = v,
            0x040 => {
                self.run_rsp(now);
                match at >> 16 & 15 {
                    0..=3 => self.sp.set_word(at as usize, v),
                    4..=7 => self.write_sp(at as usize >> 2 & 7, v, now),
                    8 if at & 4 == 0 => self.sp.jump(v & 0xFFC),
                    _ => {}
                }
            }
            0x041 => self.write_dp(at as usize >> 2 & 7, v, now),
            0x043 => self.mi.write(at as usize >> 2, v),
            0x044 => {
                if self.vi.write(at as usize >> 2 & 15, v, now) {
                    self.mi.raised &= !mi::VI;
                }
            }
            0x045 => {
                self.play(now);
                let r = at as usize >> 2 & 7;
                if r == 3 {
                    self.mi.raised &= !mi::AI;
                } else if self.ai.write(r, v, now) {
                    self.mi.raised |= mi::AI;
                }
            }
            0x046 => match at >> 2 & 15 {
                0 => self.pi.ram_at = v & 0xFF_FFFE,
                1 => self.pi.cart_at = v & !1,
                2 => self.pi_transfer(v, false, now),
                3 => self.pi_transfer(v, true, now),
                4 => {
                    if v & 2 != 0 {
                        self.mi.raised &= !mi::PI;
                    }
                    if v & 1 != 0 {
                        self.pi.running = false;
                        self.pi.busy_until = now;
                    }
                }
                r => {
                    if let Some(d) = self.pi.domains.get_mut(r as usize - 5) {
                        *d = v & 0xFF;
                    }
                }
            },
            0x047 => self.ri[at as usize >> 2 & 7] = v,
            0x048 => match at >> 2 & 7 {
                0 => self.si.ram_at = v & 0xFF_FFF8,
                1 => self.si_transfer(true, now),
                4 => self.si_transfer(false, now),
                6 => self.mi.raised &= !mi::SI,
                _ => {}
            },
            0x080..0x100 => self.cart.save_write32(at & 0x7FF_FFFF, v),
            0x100..0x1FC => self.cart.hold(v, now),
            0x1FC if at & 0xF_FFC0 == 0x7C0 => {
                let at = at as usize & 0x3C;
                self.pif.ram[at..at + 4].copy_from_slice(&v.to_be_bytes());
                self.pif.told();
                self.si.busy_until = now + 4000;
                self.si.told = true;
            }
            _ => {}
        }
    }

    // The cartridge's and the controllers' transfers.

    fn pi_transfer(&mut self, v: u32, to_ram: bool, now: u64) {
        let (ram_at, cart_at) = (self.pi.ram_at, self.pi.cart_at);
        let mut len = (v & 0xFF_FFFF) + 1;
        if len >= 0x7F && len & 1 != 0 {
            len += 1;
        }
        if len <= 0x80 {
            len = len.saturating_sub(ram_at & 7);
        }
        let mut data = vec![0; len as usize];
        let save = (0x0800_0000..0x1000_0000).contains(&cart_at);
        if to_ram {
            match cart_at >> 20 {
                0x080..0x100 => self.cart.save_read(cart_at & 0x7FF_FFFF, &mut data),
                0x100..0x1FC => {
                    let from = cart_at as usize & 0xFFF_FFFF;
                    for (k, b) in data.iter_mut().enumerate() {
                        *b = self.cart.rom.get((from + k) ^ 3).copied().unwrap_or(0);
                    }
                }
                _ => {}
            }
            self.copy_in(ram_at, &data);
        } else {
            self.before_read(ram_at, len);
            for (k, b) in data.iter_mut().enumerate() {
                *b = self.ram.read8(ram_at as usize + k);
            }
            if save {
                self.cart.save_write(cart_at & 0x7FF_FFFF, &data);
            }
        }
        self.pi.ram_at = (ram_at + len + 7) & 0xFF_FFF8;
        self.pi.cart_at = cart_at + len.next_multiple_of(2);
        // A halfword at a time, as long as its domain's settings say.
        let [latch, pulse, page, release] = if save {
            self.pi.domains[4..8].try_into()
        } else {
            self.pi.domains[..4].try_into()
        }
        .unwrap_or([0u32; 4]);
        let pages = u64::from(len >> (page + 2)) + 1;
        let cycles = u64::from(len / 2) * u64::from(pulse + release + 2) + pages * u64::from(latch + 15);
        self.pi.busy_until = now + cycles * 3 / 2;
        self.pi.running = true;
    }

    /// Bytes into memory.
    fn copy_in(&mut self, at: u32, data: &[u8]) {
        let (from, len) = (at as usize, data.len());
        if from + len <= self.ram.len() && from & 3 == 0 && len & 3 == 0 {
            for (to, b) in self.ram.bytes[from..from + len]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(data.as_chunks::<4>().0)
            {
                *to = [b[3], b[2], b[1], b[0]];
            }
        } else {
            for (k, b) in data.iter().enumerate() {
                self.ram.write8(from + k, *b);
            }
        }
        self.wrote(at, len as u32);
    }

    fn si_transfer(&mut self, to_ram: bool, now: u64) {
        let at = self.si.ram_at;
        let mut time = 4000;
        if to_ram {
            let went = self.pif.run(Eeprom {
                kept: self.cart.kept,
                data: &mut self.cart.saved,
                written: &mut self.cart.written,
            });
            time += 200 * u64::from(went);
            let data = self.pif.ram.clone();
            self.copy_in(at, &data);
        } else {
            self.before_read(at, 64);
            for k in 0..64 {
                self.pif.ram[k] = self.ram.read8(at as usize + k);
            }
            self.pif.told();
        }
        self.si.busy_until = now + time;
        self.si.told = true;
    }

    // The RSP.

    /// Its clock is two thirds of the processor's.
    pub fn run_rsp(&mut self, now: u64) {
        if !self.sp.is_running() {
            return;
        }
        // The start-up of one kind of cartridge has the RSP count while it
        // loads the game, and what the game does next goes by that count: a
        // loop, which takes ours less time than a real one, whose every
        // jump and wait costs. Held at what a console comes to.
        if self.sp.word(0x1000 + COUNTING) == 0x04A0_001B && (1..COUNTED).contains(&self.sp.gpr[5]) {
            self.sp.gpr[5] = COUNTED;
        }
        let until = now * 2 / 3;
        if let Some(mut jit) = self.sp_jit.take() {
            jit.run(self, until);
            self.sp_jit = Some(jit);
            return;
        }
        while self.sp.now < until || self.sp.landed == 0 {
            let act = self.sp.step();
            if act != Act::None && self.act(act) {
                return;
            }
        }
    }

    /// What its instruction asks of the rest. True: it stopped.
    pub fn act(&mut self, act: Act) -> bool {
        let now = self.sp.now * 3 / 2;
        match act {
            Act::None => {}
            Act::From(t, r) => {
                let v = if r < 8 {
                    self.read_sp(r, now)
                } else {
                    self.read_dp(r - 8, now)
                };
                self.sp.set(t, v);
            }
            Act::To(r, v) => {
                if r < 8 {
                    self.write_sp(r, v, now);
                } else {
                    self.write_dp(r - 8, v, now);
                }
            }
            Act::Break => {
                self.sp.regs.status |= sp::HALT | sp::BROKE;
                if self.sp.regs.status & sp::INTERRUPT_ON_BREAK != 0 {
                    self.mi.raised |= mi::SP;
                }
            }
        }
        !self.sp.is_running()
    }

    fn read_sp(&mut self, r: usize, now: u64) -> u32 {
        let regs = &mut self.sp.regs;
        let busy = now < regs.busy_until;
        let full = now < regs.full_until;
        match r {
            0 => regs.mem_at,
            1 => regs.ram_at,
            2 | 3 => regs.length,
            4 => regs.status | if busy { sp::DMA_BUSY } else { 0 } | if full { sp::DMA_FULL } else { 0 },
            5 => full.into(),
            6 => busy.into(),
            _ => std::mem::replace(&mut regs.semaphore, 1),
        }
    }

    fn write_sp(&mut self, r: usize, v: u32, now: u64) {
        match r {
            0 => self.sp.regs.next_mem_at = v & 0x1FF8,
            1 => self.sp.regs.next_ram_at = v & 0xFF_FFF8,
            2 => self.sp_transfer(v, true, now),
            3 => self.sp_transfer(v, false, now),
            4 => {
                let was = self.sp.regs.status;
                let status = &mut self.sp.regs.status;
                // (Both asked for: nothing changes.)
                let mut change = |clear: u32, set: u32, bit: u32| match (v >> clear & 1, v >> set & 1) {
                    (1, 0) => *status &= !bit,
                    (0, 1) => *status |= bit,
                    _ => {}
                };
                change(0, 1, sp::HALT);
                change(5, 6, sp::SINGLE_STEP);
                change(7, 8, sp::INTERRUPT_ON_BREAK);
                for k in 0..8 {
                    change(9 + 2 * k, 10 + 2 * k, 0x80 << k);
                }
                if v & 4 != 0 {
                    *status &= !sp::BROKE;
                }
                match v >> 3 & 3 {
                    1 => self.mi.raised &= !mi::SP,
                    2 => self.mi.raised |= mi::SP,
                    _ => {}
                }
                if was & sp::HALT != 0 && self.sp.is_running() {
                    self.sp.now = self.sp.now.max(now * 2 / 3);
                }
            }
            7 => self.sp.regs.semaphore = 0,
            _ => {}
        }
    }

    fn sp_transfer(&mut self, v: u32, to_rsp: bool, now: u64) {
        let (len, count, skip) = ((v & 0xFF8) + 8, (v >> 12 & 0xFF) + 1, v >> 20 & 0xFF8);
        let bank = self.sp.regs.next_mem_at & 0x1000;
        let mut mem_at = self.sp.regs.next_mem_at & 0xFFF;
        let mut ram_at = self.sp.regs.next_ram_at;
        for _ in 0..count {
            if to_rsp {
                self.before_read(ram_at, len);
            }
            for k in (0..len).step_by(4) {
                let (here, there) = ((bank | (mem_at + k) & 0xFFF) as usize, (ram_at + k) as usize);
                if to_rsp {
                    let v = self.ram.read32(there);
                    self.sp.mem.0[here..here + 4].copy_from_slice(&v.to_be_bytes());
                } else {
                    let v = self.sp.word(here);
                    self.ram.write32(there, v);
                }
            }
            if !to_rsp {
                self.wrote(ram_at, len);
            }
            mem_at = (mem_at + len) & 0xFFF;
            ram_at = (ram_at + len + skip) & 0xFF_FFF8;
        }
        self.sp.changed |= to_rsp && bank != 0;
        let regs = &mut self.sp.regs;
        regs.mem_at = bank | mem_at;
        regs.ram_at = ram_at.wrapping_sub(skip) & 0xFF_FFF8;
        regs.length = 0xFF8 | skip << 20;
        let time = u64::from(count) * (u64::from(len / 8) * 3 / 2 + 15);
        regs.full_until = regs.busy_until;
        regs.busy_until = regs.busy_until.max(now) + time;
    }

    // The RDP's commands.

    fn read_dp(&mut self, r: usize, now: u64) -> u32 {
        let busy = now < self.dp.busy_until;
        match r {
            0 => self.dp.start,
            1 => self.dp.end,
            2 => self.dp.current,
            3 => self.dp.status | 0x80 | if busy { 0x60 } else { 0 },
            4 => (now * 2 / 3) as u32 & 0xFF_FFFF,
            5..=7 if busy => (now * 2 / 3) as u32 & 0xFF_FFFF,
            _ => 0,
        }
    }

    fn write_dp(&mut self, r: usize, v: u32, now: u64) {
        match r {
            0 => {
                if self.dp.status & dp::START_GIVEN == 0 {
                    self.dp.start = v & 0xFF_FFF8;
                }
                self.dp.status |= dp::START_GIVEN;
            }
            1 => {
                self.dp.end = v & 0xFF_FFF8;
                if self.dp.status & dp::START_GIVEN != 0 {
                    self.dp.status &= !dp::START_GIVEN;
                    self.dp.current = self.dp.start;
                }
                self.take_commands(now);
            }
            3 => {
                let status = &mut self.dp.status;
                for (clear, bit) in [(0, dp::FROM_RSP), (2, dp::FREEZE), (4, dp::FLUSH)] {
                    match v >> clear & 3 {
                        1 => *status &= !bit,
                        2 => *status |= bit,
                        _ => {}
                    }
                }
                self.take_commands(now);
            }
            _ => {}
        }
    }

    fn take_commands(&mut self, now: u64) {
        if self.dp.status & dp::FREEZE != 0 {
            self.dp.status |= dp::END_GIVEN;
            return;
        }
        self.dp.status &= !dp::END_GIVEN;
        let from_rsp = self.dp.status & dp::FROM_RSP != 0;
        if !from_rsp && self.dp.current < self.dp.end {
            self.before_read(self.dp.current, self.dp.end - self.dp.current);
        }
        while self.dp.current < self.dp.end {
            let at = self.dp.current as usize;
            let v = if from_rsp {
                u64::from(self.sp.word(at & 0xFFF)) << 32 | u64::from(self.sp.word((at + 4) & 0xFFF))
            } else {
                self.ram.read64(at)
            };
            self.waiting.push(v);
            self.dp.current += 8;
        }
        self.draw(now);
    }

    fn draw(&mut self, now: u64) {
        let mut done = 0;
        let mut time = 0;
        while let Some(first) = self.waiting.get(done) {
            let op = rdp::bits(*first, 56, 6);
            let n = rdp::length(op);
            let Some(command) = self.waiting.get(done..done + n) else {
                break;
            };
            time += rdp::cost(command, &mut self.cycle);
            if op == 0x29 {
                // All done: the processor is told when it would be.
                self.dp.tell = true;
            }
            done += n;
        }
        match &mut self.away {
            Some(away) => away.draw(&self.waiting[..done], &self.ram, &mut self.map),
            None => self.rdp.run(&mut self.ram, &self.waiting[..done]),
        }
        self.waiting.drain(..done);
        self.dp.busy_until = self.dp.busy_until.max(now) + time * 3 / 2;
        self.stirred = true;
    }
}
