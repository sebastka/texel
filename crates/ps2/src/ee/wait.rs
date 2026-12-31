//! Waits found and skipped: loops the EE spins in until an interrupt, the
//! other processor or the clock lets it out. Beyond the kernel's idle loop
//! (`Ee::idle`) and polls of INTC_STAT (`Ee::note_poll`), games wait in
//! loops of their own: reading Count until enough of it passed, adding the
//! time passed to a clock while a flag stays, asking the kernel for a
//! semaphore again and again. Running them takes the whole of the EE's time.
//!
//! A loop is a wait when a pass of it leaves the same machine whether the
//! passes before it ran or not: from the same place (the anchor), a few
//! passes give what the last ones alone give, at their times. Then only the
//! last passes before something changes need to run: time passes over the others
//! (`Ee::hold`), and the machine is put where it would be (`Ee::settle`)
//! when what the loop reads changes, an interrupt comes, or the caller's
//! run ends. The machine is then the same, to the byte, as if every pass
//! had run.
//!
//! A loop may also count its passes (`Steps`): every pass moves the same
//! values on by the same amounts, so the machine after any number of them is
//! known too. Those values may only be moved, added, stored and compared, and
//! each comparison is checked to come out the same all along.
//!
//! Passes are tried with the interpreter, what they write undone
//! (`Ee::pass`). Those doing more than compute, read and write memory, read
//! a few hardware registers and call the kernel are not waits. That a loop
//! is not left before a time is checked by a pass at that time: loops wait
//! for a time to come, or for a change; none is left for a moment only.
//!
//! A wait an interrupt ended is most often gone on with once it is handled:
//! back at the anchor with all a pass depends on as it was, it is a wait
//! still, without another look (`Ee::same_wait`). Games with a timer going
//! off thousands of times a second (Tony Hawk's Pro Skater 3) spend their
//! waits so.

use std::collections::HashMap;

use super::{Ee, NOWHERE, cop0};
use crate::bus::{Bus, RAM_SIZE, SCRATCHPAD};

/// A pass's instructions, at most.
const MAX_PASS: u32 = 2048;
/// The passes the machine depends on, in a loop reading Count: the last ones
/// (it may keep the time since its last pass in a register).
const DEPTH: u64 = 2;
/// Slices between two looks for a wait: at first, then twice as many after
/// each look in vain, up to the second.
const PROBE_EVERY: [u32; 2] = [1, 20];
/// Slices a look lasts, at most.
const PROBE_SLICES: u32 = 5;
/// What an instruction run for a look or a settling costs, in the EE's
/// cycles it would have run instead: an interpreted, logged step against
/// compiled code. Looks are for waits that skip more than they cost.
const STEP_COST: i64 = 256;
/// The account of cycles skipped less looks' costs, at most either way
/// (and at first, full).
const CREDIT: i64 = 1 << 24;
/// Slices between two looks while they cost more than they skip.
const POOR_EVERY: u32 = 4096;
/// Anchors kept of waits that paid (`Waits::known`), slices a look at one
/// lasts, the most their accounts hold (cycles), what a look takes from it
/// (one never reached again is forgotten after some frames), and how many
/// go before a look anywhere.
const KNOWN: usize = 4;
const KNOWN_SLICES: u32 = 3;
const KNOWN_CREDIT: i64 = 1 << 20;
const KNOWN_LOOK: i64 = 512;
const KNOWN_LOOKS: u32 = 40;
/// The time checked ahead, at most, in cycles.
const MAX_AHEAD: u64 = 1 << 16;
/// Cause's interrupt lines in use: INTC, DMAC, Count.
const LINES: u32 = 0x8C00;

/// The registers a pass may change.
#[derive(Clone)]
struct Regs {
    gpr: [u128; 32],
    hi: u128,
    lo: u128,
    sa: u32,
    fpu: super::fpu::Fpu,
    cop0: [u32; 32],
    perf: [u32; 3],
    pc: u32,
    next_pc: u32,
    current_pc: u32,
    delay_pending: bool,
    in_delay: bool,
    pending_di: bool,
    cycles: u64,
}

impl Regs {
    /// Whether these are the same registers (but for time's).
    fn same(&self, o: &Self) -> bool {
        self.gpr == o.gpr
            && self.hi == o.hi
            && self.lo == o.lo
            && self.sa == o.sa
            && self.fpu == o.fpu
            && (0..32).all(|r| r == cop0::COUNT || self.cop0[r] == o.cop0[r])
            && (self.pc, self.next_pc) == (o.pc, o.next_pc)
            && !self.delay_pending
            && !o.delay_pending
            && !self.pending_di
            && !o.pending_di
    }
}

/// What a pass did.
#[derive(Default)]
struct Log {
    /// The quadwords of memory it reached, and what they held before.
    memory: Vec<(u32, u128)>,
    /// The hardware registers it read: address, bytes, value.
    registers: Vec<(u32, u32, u64)>,
    /// The timers whose counts it read, a bit each.
    timers: u8,
    /// Where a slice may end in it (`Ee::landed`): after how many of its
    /// cycles.
    landings: Vec<u32>,
    /// What it did with the counters (see `Counters`).
    counters: Option<Counters>,
    /// Its instructions: how many, and their addresses' hash; the cycles
    /// they take (`cost`).
    steps: u32,
    path: u64,
    time: u32,
    /// The instructions it ran: their addresses and themselves.
    code: Vec<(u32, u32)>,
    /// The registers it may have used, a bit each: general, and COP0's.
    gpr: u32,
    cop0: u32,
    /// It read the time: Count, a performance counter, a timer.
    timed: bool,
    /// What it added to the performance counters.
    perf: [u32; 3],
}

impl Log {
    /// Notes the registers `i` uses (or more).
    fn uses(&mut self, i: u32) {
        let (op, rs, rt, rd) = (i >> 26, (i >> 21) & 31, (i >> 16) & 31, (i >> 11) & 31);
        self.gpr |= 1 << rs | 1 << rt | 1 << rd;
        // JAL, the branches with link: ra.
        if op == 0x03 || op == 0x01 {
            self.gpr |= 1 << 31;
        }
        const EXCEPTION: u32 = 1 << cop0::STATUS | 1 << cop0::CAUSE | 1 << cop0::EPC;
        match op {
            // SYSCALL.
            0x00 if i & 0x3F == 0x0C => self.cop0 |= EXCEPTION,
            // MFC0, MTC0; ERET (ErrorEPC too). EI and DI: Status alone,
            // always counted.
            0x10 if rs < 0x10 => self.cop0 |= 1 << rd,
            0x10 if i & 0x3F == 0x18 => self.cop0 |= EXCEPTION | 1 << 30,
            _ => {}
        }
    }

    fn touch(&mut self, bus: &Bus, quad: u32) {
        if !self.memory.iter().rev().any(|m| m.0 == quad) {
            self.memory.push((quad, load(bus, quad)));
        }
    }

    fn undo(&self, bus: &mut Bus) {
        for &(quad, v) in &self.memory {
            store(bus, quad, v);
        }
    }
}

/// The values a pass moves on by the same amount each time (the passes it
/// counts, say), followed through it. They may be moved, added to others,
/// stored and compared, no more: every pass then does the same to them, and
/// is like the first as long as the comparisons come out the same.
#[derive(Clone, Default)]
struct Counters {
    /// Registers (a bit each) and words of memory depending on them.
    gpr: u32,
    memory: Vec<u32>,
    /// The comparisons made: both sides.
    compared: Vec<(i128, i128)>,
}

impl Counters {
    /// Whether words of memory from `pa` on depend on them.
    fn holds(&self, pa: u32, len: u32) -> bool {
        self.memory.iter().any(|&w| w < pa + len && pa < w + 4)
    }

    /// Follows them through `i`, about to run, its access at `pa`; false
    /// where more is done with them.
    fn follow(&mut self, i: u32, gpr: &[u128; 32], pa: Option<u32>) -> bool {
        let (op, funct) = (i >> 26, i & 0x3F);
        let (rs, rt, rd) = ((i >> 21) & 31, (i >> 16) & 31, (i >> 11) & 31);
        let on = |r: u32| self.gpr >> r & 1 != 0;
        let value = |r: u32| gpr[r as usize] as u64;
        let signed = |r: u32| i128::from(value(r) as i64);
        let unsigned = |r: u32| i128::from(value(r));
        let imm = i64::from(i as i16);
        // What it writes, whether that depends on them.
        let (to, depends) = match op {
            0x00 => match funct {
                0x08 | 0x09 if on(rs) => return false,
                // MOVZ, MOVN keep what was there.
                0x0A | 0x0B if on(rs) || on(rt) || on(rd) => return false,
                0x0C | 0x0F => (0, false),
                _ if !on(rs) && !on(rt) => (rd, false),
                0x21 | 0x23 | 0x2D | 0x2F => (rd, true),
                0x25 if rs == 0 || rt == 0 => (rd, true),
                0x2A => {
                    self.compared.push((signed(rs), signed(rt)));
                    (rd, false)
                }
                0x2B => {
                    self.compared.push((unsigned(rs), unsigned(rt)));
                    (rd, false)
                }
                // The sign.
                0x02 | 0x03 if (i >> 6) & 31 == 31 => {
                    self.compared.push((i128::from(value(rt) as i32), 0));
                    (rd, false)
                }
                _ => return false,
            },
            0x01 => {
                if on(rs) {
                    if rt & 0x1F > 3 {
                        return false;
                    }
                    self.compared.push((signed(rs), 0));
                }
                (if rt & 0x10 != 0 { 31 } else { 0 }, false)
            }
            0x02 => (0, false),
            0x03 => (31, false),
            0x04 | 0x05 | 0x14 | 0x15 => {
                if on(rs) || on(rt) {
                    self.compared.push((signed(rs), signed(rt)));
                }
                (0, false)
            }
            0x06 | 0x07 | 0x16 | 0x17 => {
                if on(rs) {
                    self.compared.push((signed(rs), 0));
                }
                (0, false)
            }
            0x09 | 0x19 => (rt, on(rs)),
            0x0A if on(rs) => {
                self.compared.push((signed(rs), i128::from(imm)));
                (rt, false)
            }
            0x0B if on(rs) => {
                self.compared.push((unsigned(rs), i128::from(imm as u64)));
                (rt, false)
            }
            0x08..=0x0F | 0x18 => {
                if on(rs) {
                    return false;
                }
                (rt, false)
            }
            // COP0, COP1: moves from and to.
            0x10 | 0x11 => match rs {
                0x00..=0x02 => (rt, false),
                0x04..=0x06 if on(rt) => return false,
                _ => (0, false),
            },
            0x1C => {
                if on(rs) || on(rt) {
                    return false;
                }
                (rd, false)
            }
            _ => {
                if on(rs) {
                    return false;
                }
                let Some(pa) = pa else {
                    return op == 0x2F || op == 0x33;
                };
                match op {
                    // SW.
                    0x2B => {
                        self.memory.retain(|&w| w != pa);
                        if on(rt) {
                            self.memory.push(pa);
                        }
                        (0, false)
                    }
                    0x23 => (rt, self.memory.contains(&pa)),
                    // The others, away from them.
                    _ => {
                        let fpu = matches!(op, 0x31 | 0x39);
                        if self.holds(pa & !15, 16) || !fpu && on(rt) {
                            return false;
                        }
                        let load = matches!(kind(i), Kind::Load) && !fpu;
                        (if load { rt } else { 0 }, false)
                    }
                }
            }
        };
        self.gpr &= !(1 << to);
        if depends && to != 0 {
            self.gpr |= 1 << to;
        }
        true
    }
}

/// How the counters move at each pass.
struct Steps {
    gpr: Vec<(usize, u64)>,
    memory: Vec<(u32, u32)>,
    /// The first pass's comparisons, and how much each side moves.
    compared: Vec<[(i128, i128); 2]>,
}

impl Steps {
    /// Whether the comparisons of the pass `n` after the first come out as
    /// the first's, as all those between then do: each side went straight
    /// from there to here.
    fn alike(&self, n: u64, compared: &[(i128, i128)]) -> bool {
        let n = i128::from(n);
        compared.len() == self.compared.len()
            && self
                .compared
                .iter()
                .zip(compared)
                .all(|([a, d], c)| a.0 + n * d.0 == c.0 && a.1 + n * d.1 == c.1 && a.0.cmp(&a.1) == c.0.cmp(&c.1))
    }
}

/// The wait the EE is in.
struct Wait {
    /// The machine at the anchor, the last pass run before it.
    regs: Regs,
    /// Memory the loop reaches, and what it held then.
    log: Log,
    /// No pass leaves the loop before this cycle.
    safe: u64,
    /// How far ahead to check next.
    ahead: u64,
    /// The passes the machine depends on: the last ones (none when a pass
    /// changes nothing, or only counts).
    depth: u64,
    /// What its passes count.
    steps: Option<Steps>,
    /// The addresses' mapping it was found with (`Cop0::mapping`).
    mapping: u32,
}

/// A look for a wait: a place the EE went through, whether it comes back.
struct Probe {
    anchor: u32,
    /// The stack pointer when it was there first.
    sp: Option<u32>,
    slices: u32,
    /// It has not been there yet (and must be twice).
    first: bool,
}

/// Slices an interrupted wait's anchor is looked out for: its handler's time.
const BACK_WITHIN: u32 = 64;

/// See the module's documentation.
#[derive(Default)]
pub struct Waits {
    /// Waits are skipped.
    pub on: bool,
    /// Slices run one by one, not in stretches (`Bus::stretch`): to check
    /// that it is the same.
    pub one_by_one: bool,
    active: Option<Box<Wait>>,
    probe: Option<Probe>,
    /// The last wait, when an interrupt ended it and a pass of it changes
    /// nothing (see `Ee::same_wait`).
    ended: Option<Box<Wait>>,
    /// Slices until the next look, and between the last two.
    rest: u32,
    every: u32,
    /// The timers' counts in the last slices, from which cycle.
    counts: [(u64, [u32; 4]); 16],
    /// The last slice's, in `counts`.
    latest: usize,
    /// When it was due to start: `Ee::debt` before it did.
    due: u64,
    /// Passes run again up to now (`Ee::settle`): none reads a count to
    /// come.
    pub(super) settling: bool,
    /// Places found not to be waits: until which cycle not to try them
    /// again, and how long they were set aside.
    refused: HashMap<u32, (u64, u64)>,
    /// Cycles skipped less what looking and settling cost (`STEP_COST`),
    /// kept as what was spent of a full credit, and the steps counted in it
    /// so far: looks are rare while it is below zero (`spent` above
    /// `CREDIT`). Games waiting for a moment only, again and again,
    /// would spend more time on looks than they save (Ratchet & Clank,
    /// 26 cycles skipped a step), others mostly in loops that are not
    /// waits (Midnight Club 3, Jak X); Nightfire skips 375 a step.
    spent: i64,
    charged: u64,
    /// The last look was put off for want of credit.
    put_off: bool,
    /// Anchors of waits that skipped more than they cost, and each's account
    /// (kept while not below zero). Games wait in the same places frame after
    /// frame: they are looked at instead of anywhere, but for a few looks,
    /// and credit or not. Looks in vain are nearly all that waits cost (some
    /// 450 steps each), and a game that works for half a frame has spent its
    /// credit on them when its wait comes.
    known: Vec<(u32, i64)>,
    /// The steps run up to the last wait's end or look in vain.
    accounted: u64,
    /// The one looked at last, and how many looks were at one since one
    /// anywhere.
    turn: usize,
    known_looks: u32,
    /// Diagnostics: cycles skipped, waits found, passes tried in vain,
    /// instructions run for trying and settling.
    pub stats: Stats,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub skipped: u64,
    pub found: u64,
    pub refused: u64,
    pub steps: u64,
    /// Waits gone on with after an interrupt.
    pub resumed: u64,
}

impl Waits {
    /// A look is over, in vain so far.
    fn rest_more(&mut self) {
        self.ended = None;
        self.probe = None;
        self.every = (self.every * 2).clamp(PROBE_EVERY[0], PROBE_EVERY[1]);
        self.rest = self.every;
    }

    /// How many slices may run in one stretch (`Bus::stretch`), as far as
    /// waits go: those until the next look, or a look's own.
    pub fn stretch(&self) -> u32 {
        if !self.on {
            u32::MAX
        } else if self.active.is_some() {
            1
        } else {
            let left = self.probe.as_ref().map_or(self.rest, |p| p.slices - 1);
            left.max(1)
        }
    }

    /// `slices` more passed in the stretch that `Ee::look` was called for.
    pub fn stretched(&mut self, slices: u32) {
        if let Some(p) = &mut self.probe {
            p.slices = p.slices.saturating_sub(slices);
            if p.slices == 0 {
                self.rest_more();
            }
        } else {
            self.rest = self.rest.saturating_sub(slices);
        }
    }

    /// A slice starts at `cycle`, `debt` after it was due: the timers'
    /// counts until the next.
    pub fn slice(&mut self, cycle: u64, debt: u64, bus: &Bus) {
        if self.on {
            self.due = cycle - debt;
            self.latest = (self.latest + 1) % self.counts.len();
            self.counts[self.latest] = (cycle, bus.timers.counts());
        }
    }

    /// A timer's count at `cycle`, of the last slices or to come (those
    /// start when due or a little later: none is taken too old).
    fn count(&self, bus: &Bus, timer: usize, cycle: u64) -> u32 {
        let (now, counts) = &self.counts[self.latest];
        if cycle >= *now {
            let slices = (cycle - self.due) / crate::SLICE;
            return if slices == 0 || self.settling {
                counts[timer]
            } else {
                bus.timer_after(timer, slices * crate::SLICE)
            };
        }
        let n = self.counts.len();
        (1..n)
            .map(|k| &self.counts[(self.latest + n - k) % n])
            .find(|c| c.0 <= cycle)
            .map_or(0, |c| c.1[timer])
    }

    /// A wait at `anchor` skipped `cycles` (none: it was not one), for the
    /// steps run since the last one.
    fn paid(&mut self, anchor: u32, cycles: u64) {
        let steps = self.stats.steps - self.accounted;
        self.accounted = self.stats.steps;
        let gain = cycles as i64 - steps as i64 * STEP_COST;
        if let Some(k) = self.known.iter().position(|k| k.0 == anchor) {
            let account = &mut self.known[k].1;
            *account = (*account + gain).min(KNOWN_CREDIT);
            if *account < 0 {
                self.known.remove(k);
            }
        } else if gain > 0 {
            if self.known.len() == KNOWN {
                self.known.remove(0);
            }
            self.known.push((anchor, gain.min(KNOWN_CREDIT)));
        }
    }

    /// A look where a wait paid, if it is time for one.
    fn look_at_known(&mut self) -> bool {
        if self.known.is_empty() || self.known_looks == KNOWN_LOOKS {
            self.known_looks = 0;
            return false;
        }
        self.known_looks += 1;
        self.turn = (self.turn + 1) % self.known.len();
        let known = &mut self.known[self.turn];
        known.1 -= KNOWN_LOOK;
        self.probe = Some(Probe {
            anchor: known.0,
            sp: None,
            slices: KNOWN_SLICES,
            first: true,
        });
        if known.1 < 0 {
            self.known.remove(self.turn);
        }
        true
    }

    /// The steps run since the last time, against the credit.
    fn charge(&mut self) {
        let steps = self.stats.steps - self.charged;
        self.charged = self.stats.steps;
        self.spent = (self.spent + steps as i64 * STEP_COST).min(2 * CREDIT);
    }

    pub fn watching(&self) -> bool {
        self.probe.is_some()
    }

    /// Looking for a wait, its anchor once known: where blocks must come
    /// back to `Ee::run` (`looked`); elsewhere they may go on.
    pub(super) fn anchor(&self) -> Option<u32> {
        self.probe.as_ref().map(|p| p.anchor).filter(|&a| a != 0)
    }
}

fn load(bus: &Bus, quad: u32) -> u128 {
    let (mem, at) = if quad >= SCRATCHPAD {
        (&bus.scratchpad[..], (quad - SCRATCHPAD) as usize)
    } else {
        (&bus.ram[..], quad as usize)
    };
    mem.get(at..at + 16)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u128::from_le_bytes)
}

fn store(bus: &mut Bus, quad: u32, v: u128) {
    let (mem, at) = if quad >= SCRATCHPAD {
        (&mut bus.scratchpad[..], (quad - SCRATCHPAD) as usize)
    } else {
        (&mut bus.ram[..], quad as usize)
    };
    if let Some(b) = mem.get_mut(at..at + 16) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

/// A hardware register.
fn read(bus: &mut Bus, pa: u32, bytes: u32) -> u64 {
    if bytes == 8 {
        bus.read64(pa)
    } else {
        u64::from(bus.read32(pa))
    }
}

/// What an instruction is to a pass.
enum Kind {
    Plain,
    Load,
    Store,
    /// More than a wait does.
    No,
}

fn kind(i: u32) -> Kind {
    let (rs, rd) = ((i >> 21) & 31, (i >> 11) & 31);
    match i >> 26 {
        0x1A | 0x1B | 0x1E | 0x20..=0x27 | 0x31 | 0x37 => Kind::Load,
        0x1F | 0x28..=0x2E | 0x39 | 0x3F => Kind::Store,
        // BREAK.
        0x00 if i & 0x3F == 0x0D => Kind::No,
        // MFC0; MTC0 to Status, EPC;
        // ERET, EI, DI.
        0x10 => match rs {
            0x00 => Kind::Plain,
            0x04 if matches!(rd as usize, cop0::STATUS | cop0::EPC) => Kind::Plain,
            0x10 if matches!(i & 0x3F, 0x18 | 0x38 | 0x39) => Kind::Plain,
            _ => Kind::No,
        },
        // VU0.
        0x12 | 0x36 | 0x3E => Kind::No,
        _ => Kind::Plain,
    }
}

/// Hardware registers a wait may read: reading them changes
/// nothing, and they change only between slices.
fn readable(pa: u32) -> bool {
    matches!(pa,
        // The DMA channels' CHCR, MADR, QWC, TADR; D_CTRL, D_STAT.
        0x1000_8000..0x1000_D500 | 0x1000_E000 | 0x1000_E010
        // The timers' modes, compare values, holds.
        | 0x1000_0010..0x1000_0040 | 0x1000_0810..0x1000_0840
        | 0x1000_1010..0x1000_1040 | 0x1000_1810..0x1000_1840
        // D_ENABLER.
        | 0x1000_F520
        // INTC_MASK, the SIF's registers.
        | 0x1000_F010 | 0x1000_F200..0x1000_F270
        // IPU_CTRL, GIF_STAT, VIF1_STAT.
        | 0x1000_2010 | 0x1000_3020 | 0x1000_3C00
        // The GS's CSR.
        | 0x1200_1000)
}

impl Ee {
    fn regs(&mut self) -> Regs {
        self.flush_ticks();
        Regs {
            gpr: self.gpr,
            hi: self.hi,
            lo: self.lo,
            sa: self.sa,
            fpu: self.fpu.clone(),
            cop0: self.cop0.regs,
            perf: self.cop0.perf,
            pc: self.pc,
            next_pc: self.next_pc,
            current_pc: self.current_pc,
            delay_pending: self.delay_pending,
            in_delay: self.in_delay,
            pending_di: self.pending_di,
            cycles: self.cycles,
        }
    }

    /// Puts `r` back.
    fn set_regs(&mut self, r: &Regs) {
        self.gpr = r.gpr;
        self.hi = r.hi;
        self.lo = r.lo;
        self.sa = r.sa;
        self.fpu = r.fpu.clone();
        self.cop0.regs = r.cop0;
        self.cop0.perf = r.perf;
        self.pc = r.pc;
        self.next_pc = r.next_pc;
        self.current_pc = r.current_pc;
        self.delay_pending = r.delay_pending;
        self.in_delay = r.in_delay;
        self.pending_di = r.pending_di;
        self.cycles = r.cycles;
        self.unticked = 0;
    }

    /// Puts `r` back, at the time `n` passes like `log` later.
    fn set_regs_after(&mut self, r: &Regs, n: u64, log: &Log) {
        self.set_regs(r);
        let time = n * u64::from(log.time);
        self.cycles += time;
        let count = &mut self.cop0.regs[cop0::COUNT];
        *count = count.wrapping_add(time as u32);
        for (v, d) in self.cop0.perf.iter_mut().zip(log.perf) {
            *v = v.wrapping_add(d.wrapping_mul(n as u32));
        }
    }

    /// Runs an instruction of a pass, `known` being what hardware registers
    /// held (else read and kept in `log`). False, nothing run, for one a
    /// wait does not have.
    fn pass_step(&mut self, bus: &mut Bus, log: &mut Log, known: &[(u32, u32, u64)]) -> bool {
        let Ok(pa) = self.cop0.translate(self.pc, false) else {
            return false;
        };
        if pa as usize >= RAM_SIZE && !(0x1FC0_0000..0x2000_0000).contains(&pa) {
            return false;
        }
        let i = bus.read32(pa);
        let pa_code = pa;
        let k = kind(i);
        let mut register = None;
        let mut at = None;
        match k {
            Kind::Plain => {}
            Kind::No => return false,
            Kind::Load | Kind::Store => {
                let write = matches!(k, Kind::Store);
                let va = self.r32((i >> 21) & 31).wrapping_add(super::sext16(i as u16) as u32);
                let Ok(pa) = self.cop0.translate(va, write) else {
                    return false;
                };
                at = Some(pa);
                if (pa as usize) < RAM_SIZE || (SCRATCHPAD..SCRATCHPAD + 0x4000).contains(&pa) {
                    if write && bus.watched(pa) {
                        return false;
                    }
                    log.touch(bus, pa & !15);
                } else if !write && matches!(i >> 26, 0x23 | 0x27) && pa & !0x1800 == 0x1000_0000 {
                    let timer = (pa >> 11) as usize & 3;
                    log.timers |= 1 << timer;
                    log.timed = true;
                    let v = self.waits.count(bus, timer, self.cycles);
                    register = Some(((i >> 16) & 31, u64::from(v)));
                } else if !write && matches!(i >> 26, 0x23 | 0x27 | 0x37) && readable(pa) {
                    let bytes = if i >> 26 == 0x37 { 8 } else { 4 };
                    let v = match known.iter().find(|r| (r.0, r.1) == (pa, bytes)) {
                        Some(r) => r.2,
                        None => read(bus, pa, bytes),
                    };
                    if !log.registers.iter().any(|r| (r.0, r.1) == (pa, bytes)) {
                        log.registers.push((pa, bytes, v));
                    }
                    register = Some((
                        (i >> 16) & 31,
                        if i >> 26 == 0x23 { super::sext32(v as u32) } else { v },
                    ));
                } else {
                    return false;
                }
            }
        }
        if let Some(c) = &mut log.counters
            && !c.follow(i, &self.gpr, at)
        {
            return false;
        }
        log.path = (log.path ^ u64::from(self.pc))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(23);
        log.steps += 1;
        log.code.push((pa_code, i));
        log.uses(i);
        let before = self.cycles;
        log.timed |= matches!(i & 0xFFE0_F800, 0x4000_4800 | 0x4000_C800);
        self.waits.stats.steps += 1;
        if let Some((rt, v)) = register {
            // As `step`, but for the read.
            self.current_pc = self.pc;
            self.in_delay = std::mem::take(&mut self.delay_pending);
            let di = std::mem::take(&mut self.pending_di);
            self.pc = self.next_pc;
            self.next_pc = self.pc.wrapping_add(4);
            self.set64(rt, v);
            let c = super::cost(i);
            self.cycles += u64::from(c);
            self.unticked += c;
            self.land_di(di);
        } else {
            self.step(bus);
        }
        log.time += (self.cycles - before) as u32;
        if self.landed() {
            log.landings.push(log.time);
        }
        true
    }

    /// Runs from the anchor back to it. `None` if it does not come back, or
    /// does what a wait does not; the memory it wrote is for the caller to
    /// undo. In `most` steps: as many as the first pass had, for one that
    /// must go as it did (out of the loop, it would go on for long).
    fn pass(&mut self, bus: &mut Bus, log: &mut Log, known: &[(u32, u32, u64)], most: u32) -> Option<()> {
        let (anchor, sp) = (self.pc, self.r32(29));
        self.flush_ticks();
        let perf = self.cop0.perf;
        while log.steps < most {
            if !self.pass_step(bus, log, known) {
                return None;
            }
            if self.pc == anchor && !self.delay_pending && !self.pending_di && self.r32(29) == sp {
                self.flush_ticks();
                log.perf = std::array::from_fn(|k| self.cop0.perf[k].wrapping_sub(perf[k]));
                return Some(());
            }
        }
        None
    }

    /// At the anchor of a wait an interrupt ended: whether it is in it still.
    /// What a pass uses is as it was, so passes still change nothing.
    fn same_wait(&mut self, bus: &mut Bus, mut w: Box<Wait>) -> bool {
        let regs = self.regs();
        let (a, b, log) = (&regs, &w.regs, &w.log);
        let cop0 = (log.cop0 | 1 << cop0::STATUS) & !(1 << cop0::COUNT);
        let same = (a.pc, a.next_pc) == (b.pc, b.next_pc)
            && (0..32).all(|r| log.gpr >> r & 1 == 0 || a.gpr[r] == b.gpr[r])
            && (0..32).all(|r| cop0 >> r & 1 == 0 || a.cop0[r] == b.cop0[r])
            && (a.hi, a.lo, a.sa, a.perf[0]) == (b.hi, b.lo, b.sa, b.perf[0])
            && a.fpu == b.fpu
            && !a.delay_pending
            && !a.pending_di
            && self.cop0.mapping() == w.mapping
            && log.memory.iter().all(|m| load(bus, m.0) == m.1)
            && log.registers.iter().all(|r| read(bus, r.0, r.1) == r.2)
            && log.code.iter().all(|&(pa, i)| bus.read32(pa) == i);
        if same {
            w.regs = regs;
            self.waits.active = Some(w);
            self.waits.every = 0;
            self.waits.stats.resumed += 1;
        }
        same
    }

    /// At the probe's anchor again: whether the loop is a wait, which the EE
    /// then is in. The machine is left as it was.
    fn try_wait(&mut self, bus: &mut Bus, ended: Option<Box<Wait>>) -> bool {
        let anchor = self.pc;
        let now = self.cycles;
        if let Some(w) = ended
            && self.same_wait(bus, w)
        {
            return true;
        }
        if self.waits.refused.get(&anchor).is_some_and(|r| now < r.0) {
            return false;
        }
        self.waits.counts[self.waits.latest].1 = bus.timers.counts();
        let start = self.regs();
        let wait = self.verify(bus, &start);
        self.set_regs(&start);
        self.waits.active = wait.map(Box::new);
        let found = self.waits.active.is_some();
        if found {
            self.waits.stats.found += 1;
            self.waits.every = 0;
            self.waits.refused.remove(&anchor);
        } else {
            self.waits.stats.refused += 1;
            if self.waits.refused.len() > 4096 {
                self.waits.refused.clear();
            }
            self.waits.paid(anchor, 0);
            let set = self.waits.refused.entry(anchor).or_insert((0, 1 << 17));
            // (Not for long where a wait paid.)
            let most = if self.waits.known.iter().any(|k| k.0 == anchor) {
                18
            } else {
                32
            };
            set.1 = (set.1 * 2).min(1 << most);
            set.0 = now + set.1;
        }
        found
    }

    /// Passes from `start`, then the same without the first (the others at
    /// their times): the same machine, in a wait. Memory is left as it was.
    fn verify(&mut self, bus: &mut Bus, start: &Regs) -> Option<Wait> {
        let mut first = Log::default();
        let one = self.pass(bus, &mut first, &[], MAX_PASS);
        // Nothing changed, not even looking at the time: it never will.
        if one.is_some()
            && !first.timed
            && self.regs().same(start)
            && first.memory.iter().all(|m| load(bus, m.0) == m.1)
        {
            return Some(Wait {
                regs: start.clone(),
                safe: u64::MAX,
                log: first,
                ahead: 0,
                depth: 0,
                steps: None,
                mapping: self.cop0.mapping(),
            });
        }
        if one.is_some() && !first.timed {
            let regs = self.regs();
            let memory: Vec<u128> = first.memory.iter().map(|m| load(bus, m.0)).collect();
            first.undo(bus);
            let steps = self.counting(bus, start, &first, &regs, &memory);
            first.undo(bus);
            if steps.is_some() {
                return Some(Wait {
                    regs: start.clone(),
                    safe: start.cycles + 2 * u64::from(first.time),
                    log: first,
                    ahead: 512,
                    depth: 0,
                    steps,
                    mapping: self.cop0.mapping(),
                });
            }
            self.set_regs(&regs);
            for (m, v) in first.memory.iter().zip(memory) {
                store(bus, m.0, v);
            }
        }
        let mut logs = Vec::new();
        let all = one.and_then(|()| self.passes(bus, &first, &mut logs));
        let regs = self.regs();
        let after: Vec<(u32, u128)> = first.memory.iter().map(|m| (m.0, load(bus, m.0))).collect();
        for log in logs.iter().rev() {
            log.undo(bus);
        }
        first.undo(bus);
        all?;
        let time = u64::from(first.time);
        self.set_regs_after(start, 1, &first);
        let mut logs = Vec::new();
        let again = self.passes(bus, &first, &mut logs);
        let same = again.is_some() && self.regs().same(&regs) && after.iter().all(|m| load(bus, m.0) == m.1);
        for log in logs.iter().rev() {
            log.undo(bus);
        }
        same.then(|| Wait {
            regs: start.clone(),
            safe: start.cycles + (1 + DEPTH) * time,
            log: first,
            ahead: 512,
            depth: DEPTH,
            steps: None,
            mapping: self.cop0.mapping(),
        })
    }

    /// Whether passes only count: from `start` to `regs` and `memory` (those
    /// of `first`) by the same steps as from there to the next. Memory is
    /// for the caller to undo.
    fn counting(&mut self, bus: &mut Bus, start: &Regs, first: &Log, regs: &Regs, memory: &[u128]) -> Option<Steps> {
        let mut steps = Steps {
            gpr: Vec::new(),
            memory: Vec::new(),
            compared: Vec::new(),
        };
        let mut counters = Counters::default();
        for r in 1..32 {
            let (a, b) = (start.gpr[r], regs.gpr[r]);
            if a != b {
                if a >> 64 != b >> 64 {
                    return None;
                }
                steps.gpr.push((r, (b as u64).wrapping_sub(a as u64)));
                counters.gpr |= 1 << r;
            }
        }
        for (m, v) in first.memory.iter().zip(memory) {
            for k in 0..4 {
                let (a, b) = ((m.1 >> (32 * k)) as u32, (v >> (32 * k)) as u32);
                if a != b {
                    steps.memory.push((m.0 + 4 * k, b.wrapping_sub(a)));
                    counters.memory.push(m.0 + 4 * k);
                }
            }
        }
        let mut compared = Vec::new();
        for n in 0..2 {
            self.put(bus, start, first, Some(&steps), n);
            compared.push(self.counted(bus, start, first, &steps, n, &counters)?);
        }
        let second = compared.pop()?;
        let compared = compared.pop()?;
        if compared.len() != second.len() {
            return None;
        }
        steps.compared = compared
            .iter()
            .zip(&second)
            .map(|(a, b)| [*a, (b.0 - a.0, b.1 - a.1)])
            .collect();
        steps.alike(1, &second).then_some(steps)
    }

    /// The pass `n` after the first, the machine put there: its comparisons,
    /// if it goes as the first did and to where the next starts.
    fn counted(
        &mut self,
        bus: &mut Bus,
        start: &Regs,
        first: &Log,
        steps: &Steps,
        n: u64,
        counters: &Counters,
    ) -> Option<Vec<(i128, i128)>> {
        let mut log = Log {
            counters: Some(counters.clone()),
            ..Log::default()
        };
        let ran = self.pass(bus, &mut log, &first.registers, first.steps);
        let regs = self.regs();
        let memory: Vec<u128> = first.memory.iter().map(|m| load(bus, m.0)).collect();
        // It may have gone elsewhere.
        log.undo(bus);
        first.undo(bus);
        ran?;
        self.put(bus, start, first, Some(steps), n + 1);
        let same = log.path == first.path
            && regs.same(&self.regs())
            && first.memory.iter().zip(memory).all(|(m, v)| load(bus, m.0) == v);
        first.undo(bus);
        same.then(|| log.counters.map_or(Vec::new(), |c| c.compared))
    }

    /// Puts the machine where it is `n` passes like `log` after `r`, but for
    /// what each pass overwrites. The memory `log` reached is as it was
    /// before it.
    fn put(&mut self, bus: &mut Bus, r: &Regs, log: &Log, steps: Option<&Steps>, n: u64) {
        self.set_regs_after(r, n, log);
        let Some(steps) = steps else {
            return;
        };
        for &(r, d) in &steps.gpr {
            let v = self.gpr[r];
            self.gpr[r] = v >> 64 << 64 | u128::from((v as u64).wrapping_add(d.wrapping_mul(n)));
        }
        for &(pa, d) in &steps.memory {
            let shift = 8 * (pa & 15);
            let v = load(bus, pa & !15);
            let word = ((v >> shift) as u32).wrapping_add(d.wrapping_mul(n as u32));
            store(bus, pa & !15, v & !(0xFFFF_FFFF << shift) | u128::from(word) << shift);
        }
    }

    /// Whether a pass at the time `passes` like it after the first stays in
    /// the loop, as those before then do. The machine is left as it was.
    fn stays(&mut self, bus: &mut Bus, w: &Wait, passes: u64) -> bool {
        let live = self.regs();
        let stays = if let Some(steps) = &w.steps {
            let counters = Counters {
                gpr: steps.gpr.iter().fold(0, |g, s| g | 1 << s.0),
                memory: steps.memory.iter().map(|m| m.0).collect(),
                compared: Vec::new(),
            };
            self.put(bus, &w.regs, &w.log, Some(steps), passes);
            self.counted(bus, &w.regs, &w.log, steps, passes, &counters)
                .is_some_and(|c| steps.alike(passes, &c))
        } else {
            self.set_regs_after(&w.regs, passes.saturating_sub(w.depth - 1), &w.log);
            let mut logs = Vec::new();
            let stays = self.passes(bus, &w.log, &mut logs).is_some();
            for log in logs.iter().rev() {
                log.undo(bus);
            }
            stays
        };
        w.log.undo(bus);
        self.set_regs(&live);
        stays
    }

    /// `DEPTH` passes like `first`, each logged.
    fn passes(&mut self, bus: &mut Bus, first: &Log, logs: &mut Vec<Log>) -> Option<()> {
        for _ in 0..DEPTH {
            logs.push(Log::default());
            let log = logs.last_mut()?;
            self.pass(bus, log, &first.registers, first.steps)?;
            if log.path != first.path || !log.memory.iter().zip(&first.memory).all(|(a, b)| a.0 == b.0) {
                return None;
            }
        }
        Some(())
    }

    /// In a wait, whether the next `cycles` only let time pass, up to where
    /// the loop would end the slice (`run`), `extra` later at most: they have
    /// then, and how many more. Else the machine is where it would be, out
    /// of the wait.
    pub(super) fn hold(&mut self, bus: &mut Bus, cycles: u64, extra: u64) -> Option<u64> {
        let mut w = self.waits.active.take()?;
        let pass = u64::from(w.log.time);
        let at = (self.cycles + cycles - w.regs.cycles) % pass;
        let over = w
            .log
            .landings
            .iter()
            .map(|&l| (u64::from(l) + pass - at) % pass)
            .fold(extra, u64::min);
        let cycles = cycles + over;
        let end = self.cycles + cycles;
        let mut holds = !self.intc_watch
            && w.log.memory.iter().all(|m| load(bus, m.0) == m.1)
            && w.log.registers.iter().all(|r| read(bus, r.0, r.1) == r.2);
        while holds && end > w.safe {
            // The passes up to that time: is the loop left?
            let time = u64::from(w.log.time);
            let passes = (self.cycles.max(w.safe) + w.ahead.max(cycles) - w.regs.cycles) / time;
            let at = w.regs.cycles + passes * time;
            // Not past a timer's return to zero: a count may be reached
            // and gone.
            let back = w.ahead > cycles
                && (0..4).any(|t| {
                    w.log.timers >> t & 1 != 0
                        && self.waits.count(bus, t, at + time) < self.waits.count(bus, t, self.cycles)
                });
            if !back && self.stays(bus, &w, passes) {
                w.safe = at + time;
                w.ahead = (w.ahead * 2).min(MAX_AHEAD);
            } else if w.ahead > cycles {
                w.ahead = (w.ahead / 4).max(cycles);
            } else {
                holds = false;
            }
        }
        self.waits.active = Some(w);
        if holds {
            self.skip(cycles);
            self.waits.stats.skipped += cycles;
            self.waits.spent = (self.waits.spent - cycles as i64).max(0);
        } else {
            self.settle(bus);
        }
        holds.then_some(over)
    }

    /// Out of the wait, if in one: the machine as it is now, the passes
    /// skipped run as far as they matter. Memory changed since by others
    /// keeps their changes.
    pub fn settle(&mut self, bus: &mut Bus) {
        let Some(w) = self.waits.active.take() else {
            return;
        };
        self.flush_ticks();
        let now = self.cycles;
        let lines = self.cop0.regs[cop0::CAUSE] & LINES;
        let passes = (now - w.regs.cycles) / u64::from(w.log.time);
        let changed: Vec<(u32, u128, u128)> = w
            .log
            .memory
            .iter()
            .map(|m| (m.0, m.1, load(bus, m.0)))
            .filter(|m| m.1 != m.2)
            .collect();
        for m in &changed {
            store(bus, m.0, m.1);
        }
        self.put(bus, &w.regs, &w.log, w.steps.as_ref(), passes.saturating_sub(w.depth));
        if passes > 0 {
            // At the anchor as the last pass left it.
            self.in_delay = w.log.landings.contains(&w.log.time);
            self.current_pc = NOWHERE;
        }
        let mut log = Log::default();
        self.waits.settling = true;
        while self.cycles < now && self.pass_step(bus, &mut log, &w.log.registers) {}
        self.waits.settling = false;
        self.rest();
        // An instruction taking more than a cycle may end past it: taken
        // off the next slice, as `run` does.
        debug_assert!(self.cycles >= now && self.cycles < now + u64::from(super::MAX_COST));
        self.debt += self.cycles - now;
        self.flush_ticks();
        for &(quad, old, new) in &changed {
            // The bytes others wrote.
            let mut v = load(bus, quad).to_le_bytes();
            for (k, b) in v.iter_mut().enumerate() {
                if old.to_le_bytes()[k] != new.to_le_bytes()[k] {
                    *b = new.to_le_bytes()[k];
                }
            }
            store(bus, quad, u128::from_le_bytes(v));
        }
        self.cop0.regs[cop0::CAUSE] = self.cop0.regs[cop0::CAUSE] & !LINES | lines;
        self.waits.paid(w.regs.pc, now - w.regs.cycles);
        // Soon again, if it waits on.
        self.waits.rest = 0;
        // (No time read, nothing changed or counted by its passes.)
        if w.safe == u64::MAX && w.steps.is_none() && (w.regs.cop0[cop0::CAUSE] ^ lines) & LINES != 0 {
            self.waits.ended = Some(w);
        }
    }

    /// An interrupt line changed (or the caller needs the machine): out of
    /// the wait first.
    pub(super) fn settle_for_lines(&mut self, bus: &mut Bus) {
        if let Some(w) = &self.waits.active
            && (w.regs.cop0[cop0::CAUSE] ^ self.cop0.regs[cop0::CAUSE]) & LINES != 0
        {
            self.settle(bus);
        }
    }

    /// At the start of a slice, out of any wait: whether to look for one.
    pub(super) fn look(&mut self) {
        let w = &mut self.waits;
        if let Some(p) = &mut w.probe {
            p.slices -= 1;
            if p.slices == 0 {
                w.rest_more();
            }
        } else if w.rest > 0 {
            w.rest -= 1;
        } else {
            w.charge();
            // The last wait's anchor, after an interrupt.
            if let Some(ended) = &w.ended {
                w.probe = Some(Probe {
                    anchor: ended.regs.pc,
                    sp: Some(ended.regs.gpr[29] as u32),
                    slices: BACK_WITHIN,
                    first: false,
                });
                return;
            }
            if w.look_at_known() {
                return;
            }
            if w.spent > CREDIT && !w.put_off && w.known.is_empty() {
                w.put_off = true;
                w.rest = POOR_EVERY;
                return;
            }
            w.put_off = false;
            w.probe = Some(Probe {
                anchor: 0,
                sp: None,
                slices: PROBE_SLICES,
                first: false,
            });
        }
    }

    /// Whether the EE is where a jump took it (no delay slot pending): the
    /// last instruction ran elsewhere than right before.
    pub(super) fn jumped(&self) -> bool {
        !self.delay_pending && !self.pending_di && self.pc != self.current_pc.wrapping_add(4)
    }

    /// Whether the last instruction was the delay slot of a jump taken (or
    /// an exception in one): where a slice may end (`run`). Compiled code
    /// tells it too, by `in_delay` (`call_block`).
    #[inline]
    pub(super) fn landed(&self) -> bool {
        self.in_delay && self.jumped()
    }

    /// Between slices, whatever ran the last: `current_pc` and `in_delay` as
    /// `landed` and `jumped` need them, no more.
    pub(super) fn rest(&mut self) {
        self.current_pc = if self.landed() {
            self.pc
        } else {
            self.pc.wrapping_sub(4)
        };
        self.in_delay = false;
    }

    /// The EE went somewhere, a look under way: whether it is in a wait
    /// (found just now).
    pub(super) fn looked(&mut self, bus: &mut Bus) -> bool {
        let (pc, sp) = (self.pc, self.r32(29));
        let Some(p) = &mut self.waits.probe else {
            return false;
        };
        if p.anchor == 0 {
            (p.anchor, p.sp) = (pc, Some(sp));
            return false;
        }
        if p.anchor != pc {
            return false;
        }
        // (A known one: there for the first time, maybe.)
        if *p.sp.get_or_insert(sp) != sp || std::mem::take(&mut p.first) {
            return false;
        }
        // Not with an interrupt about to be taken, in a delay slot...: at
        // the next pass, maybe.
        let c = &self.cop0;
        if c.regs[cop0::CAUSE] & c.regs[cop0::STATUS] & LINES != 0 || self.delay_pending || self.pending_di {
            return false;
        }
        // (The slices ended were this look's: what comes after is another's.)
        bus.stretch.looked = true;
        // (Passes are tried from this slice on: a stretch ends with it.)
        if bus.stretch.on {
            (bus.stretch.now, bus.stretch.landed) = (self.cycles, self.cycles);
            bus.reach();
            if let Some(end) = bus.stretch.end {
                self.waits.slice(self.cycles, self.cycles + crate::SLICE - end, bus);
            }
        }
        let ended = self.waits.ended.take();
        self.waits.rest_more();
        self.try_wait(bus, ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: u32 = 0x8001_0000;
    const DATA: u32 = 0x8002_0000;

    fn i(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
        op << 26 | rs << 21 | rt << 16 | (imm as u32 & 0xFFFF)
    }
    fn r(funct: u32, rs: u32, rt: u32, rd: u32) -> u32 {
        rs << 21 | rt << 16 | rd << 11 | funct
    }
    const MFC0_COUNT: u32 = 0x4000_4800;

    /// Runs `code` by slices of 512 cycles, with its waits skipped or not,
    /// `event` called between slices; the registers, the data, the cycles
    /// skipped.
    fn run(
        code: &[u32],
        on: bool,
        slices: u32,
        event: impl Fn(u32, &mut Ee, &mut Bus),
    ) -> (Vec<u128>, u32, Vec<u8>, u64) {
        let mut bus = Bus::new(&[0; 64]);
        for (k, w) in code.iter().enumerate() {
            bus.write32((CODE & 0x1FFF_FFFF) + 4 * k as u32, *w);
        }
        let mut ee = Ee::new();
        ee.cop0.regs[cop0::STATUS] = 0;
        (ee.pc, ee.next_pc) = (CODE, CODE + 4);
        ee.gpr[16] = u128::from(DATA);
        ee.waits.on = on;
        for k in 0..slices {
            ee.waits.slice(ee.cycles, ee.debt, &bus);
            ee.run(&mut bus, 512);
            bus.advance(512);
            event(k, &mut ee, &mut bus);
            ee.check_interrupts(&mut bus);
        }
        ee.settle(&mut bus);
        let data = (DATA & 0x1FFF_FFFF) as usize;
        (
            ee.gpr.to_vec(),
            ee.pc,
            bus.ram[data..data + 64].to_vec(),
            ee.waits.stats.skipped,
        )
    }

    /// The same with its waits skipped, some of them if `waits`.
    fn check(code: &[u32], waits: bool, event: impl Fn(u32, &mut Ee, &mut Bus) + Copy) {
        for slices in [1, 7, 40, 41, 100, 333] {
            let (a, b) = (run(code, false, slices, event), run(code, true, slices, event));
            assert_eq!((&a.0, a.1, &a.2), (&b.0, b.1, &b.2), "{slices} slices");
            assert!(waits || b.3 == 0);
            assert!(
                !waits || slices < 40 || b.3 > 512 * 10,
                "{slices} slices: {} skipped",
                b.3
            );
        }
    }

    /// Slices end where a jump lands, at their last instruction or after;
    /// what ran too many comes off the next. Without a jump, they end
    /// `EXTRA` after.
    #[test]
    fn slices_end_where_jumps_land() {
        let slices = |code: &[u32], n: u32| {
            let mut bus = Bus::new(&[0; 64]);
            for (k, w) in code.iter().enumerate() {
                bus.write32((CODE & 0x1FFF_FFFF) + 4 * k as u32, *w);
            }
            let mut ee = Ee::new();
            ee.cop0.regs[cop0::STATUS] = 0;
            (ee.pc, ee.next_pc) = (CODE, CODE + 4);
            (0..n)
                .map(|k| {
                    ee.run(&mut bus, 512);
                    assert_eq!(ee.cycles - ee.debt, 512 * u64::from(k + 1));
                    (ee.debt, ee.pc)
                })
                .collect::<Vec<_>>()
        };
        // Passes of 7: 74 of them are 518, 147 are 1029, 220 are 1540.
        let add = i(0x09, 17, 17, 1);
        let turn = [add, add, add, add, add, i(0x04, 0, 0, -6), 0];
        assert_eq!(slices(&turn, 3), [(6, CODE), (5, CODE), (4, CODE)]);
        // A branch to right after its delay slot is no place to end at.
        let mut straight = vec![add; 2000];
        straight[520] = i(0x04, 0, 0, 1);
        let extra = super::super::jit::EXTRA;
        let end = |k: u64| CODE + 4 * (512 * k + extra) as u32;
        assert_eq!(slices(&straight, 2), [(extra, end(1)), (extra, end(2))]);
    }

    /// Until Count has gone 40,000 up, read in the loop before it is tested;
    /// then after, for the next pass's test (a pass depends on the last).
    #[test]
    fn until_count() {
        let read = MFC0_COUNT | 2 << 16;
        let (since, test) = (r(0x23, 2, 3, 4), r(0x2B, 4, 5, 6));
        let start = [MFC0_COUNT | 3 << 16, i(0x0D, 0, 5, 40_000)];
        // Out: again, counted.
        let out = |n: i32| [i(0x09, 17, 17, 1), i(0x04, 0, 0, -n), 0];
        let before = [read, since, test, i(0x05, 6, 0, -4), 0];
        check(&[&start[..], &before, &out(9)].concat(), true, |_, _, _| {});
        let after = [read, since, test, read, i(0x05, 6, 0, -4), 0];
        check(&[&start[..], &after, &out(10)].concat(), true, |_, _, _| {});
    }

    /// Work, then a wait, again and again, the credit spent: the wait is
    /// skipped all the same once it is known, and work costs few looks.
    #[test]
    fn a_known_wait_without_credit() {
        let code = [
            // 30,000 passes of numbers going anywhere.
            i(0x0D, 0, 8, 30_000),
            r(0x21, 17, 18, 17),
            r(0x26, 18, 17, 18),
            i(0x09, 8, 8, -1),
            i(0x05, 8, 0, -4),
            i(0x09, 18, 18, 7),
            // Until 6 × 65,536 cycles later.
            MFC0_COUNT | 3 << 16,
            i(0x0F, 0, 5, 6),
            MFC0_COUNT | 2 << 16,
            r(0x23, 2, 3, 4),
            r(0x2B, 4, 5, 6),
            i(0x05, 6, 0, -4),
            0,
            i(0x04, 0, 0, -14),
            0,
        ];
        let poor = |k: u32, ee: &mut Ee, _: &mut Bus| {
            if k >= 1000 {
                ee.waits.spent = 2 * CREDIT;
            }
        };
        let (a, b) = (run(&code, false, 8000, poor), run(&code, true, 8000, poor));
        assert_eq!((&a.0, a.1, &a.2), (&b.0, b.1, &b.2));
        assert!(b.3 > 8000 * 512 / 2, "{} skipped", b.3);
    }

    /// The time passed added to a clock in memory until a flag comes, the
    /// last Count kept there.
    #[test]
    fn clock_until_flag() {
        let code = [
            i(0x23, 16, 2, 0),
            i(0x23, 16, 3, 4),
            MFC0_COUNT | 4 << 16,
            r(0x23, 4, 3, 5),
            i(0x2B, 16, 4, 4),
            r(0x21, 2, 5, 2),
            i(0x2B, 16, 2, 0),
            i(0x24, 16, 6, 32),
            i(0x04, 6, 0, -9),
            0,
            i(0x09, 17, 17, 1),
            i(0x28, 16, 0, 32),
            i(0x04, 0, 0, -13),
            0,
        ];
        let flag = |k: u32, _: &mut Ee, bus: &mut Bus| {
            if k % 37 == 30 {
                bus.write8((DATA & 0x1FFF_FFFF) + 32, 1);
            }
        };
        check(&code, true, flag);
    }

    /// A loop changing nothing, until an interrupt (counted by its handler,
    /// at the vector).
    #[test]
    fn until_interrupt() {
        let code = [i(0x23, 16, 6, 32), i(0x2B, 16, 6, 36), i(0x04, 0, 0, -3), 0];
        let interrupt = |k: u32, ee: &mut Ee, bus: &mut Bus| {
            if k == 0 {
                for (n, w) in [i(0x09, 18, 18, 1), 0x4200_0018].iter().enumerate() {
                    bus.write32(0x200 + 4 * n as u32, *w);
                }
                bus.intc.mask = 1;
                ee.settle(bus);
                ee.cop0.regs[cop0::STATUS] = cop0::STATUS_IE | cop0::STATUS_EIE | 1 << 10;
            }
            bus.intc.stat = u32::from(k % 29 == 25);
        };
        check(&code, true, interrupt);
    }

    /// A wait an interrupt ends is gone on with, not looked into again;
    /// unless its handler changed what the loop reads, or the loop.
    #[test]
    fn gone_on_with_after_an_interrupt() {
        let code = [i(0x23, 16, 6, 32), i(0x2B, 16, 6, 36), i(0x04, 0, 0, -3), 0];
        // The handler counts, in a register the loop leaves alone; `more`
        // changes something one time in four (the wait found right after still
        // depends on the pass before: it is looked for again once more).
        let run_with = |on: bool, more: fn(u32, &mut Bus)| {
            let mut bus = Bus::new(&[0; 64]);
            for (k, w) in code.iter().enumerate() {
                bus.write32((CODE & 0x1FFF_FFFF) + 4 * k as u32, *w);
            }
            for (n, w) in [i(0x09, 26, 26, 1), 0x4200_0018].iter().enumerate() {
                bus.write32(0x200 + 4 * n as u32, *w);
            }
            bus.intc.mask = 1;
            let mut ee = Ee::new();
            ee.cop0.regs[cop0::STATUS] = cop0::STATUS_IE | cop0::STATUS_EIE | 1 << 10;
            (ee.pc, ee.next_pc) = (CODE, CODE + 4);
            ee.gpr[16] = u128::from(DATA);
            ee.waits.on = on;
            for k in 0..2000 {
                ee.waits.slice(ee.cycles, ee.debt, &bus);
                ee.run(&mut bus, 512);
                bus.advance(512);
                bus.intc.stat = u32::from(k % 29 == 25);
                if k % 116 == 25 {
                    more(k, &mut bus);
                }
                ee.check_interrupts(&mut bus);
            }
            ee.settle(&mut bus);
            let data = (DATA & 0x1FFF_FFFF) as usize;
            (
                (ee.gpr.to_vec(), ee.pc, ee.cycles, bus.ram[data..data + 64].to_vec()),
                ee.waits.stats,
            )
        };
        let nothing: fn(u32, &mut Bus) = |_, _| {};
        let flag: fn(u32, &mut Bus) = |k, bus| bus.write32((DATA & 0x1FFF_FFFF) + 32, k);
        let itself: fn(u32, &mut Bus) = |k, bus| bus.write32(CODE & 0x1FFF_FFFF, i(0x23, 16, 6, (k % 8 * 4) as i32));
        for (more, resumed) in [(nothing, 60..80), (flag, 20..50), (itself, 20..60)] {
            let (a, b) = (run_with(false, more), run_with(true, more));
            assert!(a.0 == b.0);
            assert!(resumed.contains(&b.1.resumed), "{:?}", b.1);
            assert!(b.1.skipped > 1500 * 512, "{:?}", b.1);
        }
    }

    /// A loop turning interrupts on for an instruction each pass (as a
    /// kernel call's ERET does), a line raised between slices with them
    /// off: taken at the next pass's MTC0 (D185), skipped or not. Settling
    /// once took it in a pass run again, before it was raised.
    #[test]
    fn interrupts_turned_on_in_passes() {
        let code = [
            MFC0_COUNT | 6 << 16,
            0x4091_6000, // mtc0 s1, Status (on)
            0x4093_6000, // mtc0 s3, Status (off)
            i(0x2B, 16, 6, 36),
            i(0x04, 0, 0, -5),
            0,
        ];
        let interrupt = |k: u32, ee: &mut Ee, bus: &mut Bus| {
            if k == 0 {
                for (n, w) in [i(0x09, 18, 18, 1), 0x4200_0018].iter().enumerate() {
                    bus.write32(0x200 + 4 * n as u32, *w);
                }
                bus.intc.mask = 1;
                ee.settle(bus);
                ee.gpr[17] = u128::from(cop0::STATUS_IE | cop0::STATUS_EIE | 1 << 10);
            }
            bus.intc.stat = u32::from(k % 29 == 25);
        };
        check(&code, true, interrupt);
    }

    /// Passes counted: up to a limit in memory, down to zero (an equality),
    /// for nothing.
    #[test]
    fn passes_counted() {
        let up = [
            i(0x0D, 0, 5, 9_000),
            i(0x2B, 16, 0, 0),
            i(0x23, 16, 3, 0),
            i(0x09, 3, 3, 1),
            i(0x2B, 16, 3, 0),
            r(0x2A, 5, 3, 2),
            i(0x04, 2, 0, -5),
            0,
            i(0x09, 17, 17, 1),
            i(0x04, 0, 0, -10),
            0,
        ];
        check(&up, true, |_, _, _| {});
        let down = [
            i(0x0D, 0, 5, 9_000),
            i(0x04, 5, 0, 3),
            0,
            i(0x04, 0, 0, -3),
            i(0x09, 5, 5, -1),
            i(0x09, 17, 17, 1),
            i(0x04, 0, 0, -7),
            0,
        ];
        check(&down, true, |_, _, _| {});
        check(&[i(0x09, 17, 17, 1), i(0x04, 0, 0, -2), 0], true, |_, _, _| {});
    }

    /// Until a timer's count, which returns to zero at 3,000.
    #[test]
    fn until_timer() {
        let code = [
            i(0x0F, 0, 4, 0xB000),
            i(0x23, 4, 2, 0x800),
            i(0x0B, 2, 2, 2_900),
            i(0x05, 2, 0, -3),
            0,
            i(0x09, 17, 17, 1),
            i(0x23, 4, 2, 0x800),
            i(0x0B, 2, 2, 2_900),
            i(0x04, 2, 0, -3),
            0,
            i(0x04, 0, 0, -10),
            0,
        ];
        check(&code, true, |k, _, bus| {
            if k == 0 {
                bus.write32(0x1000_0820, 3_000);
                bus.write32(0x1000_0810, 0xC0);
            }
        });
    }

    /// Loops that work: a count of passes looked at every 64th, a copy.
    #[test]
    fn work_is_not_a_wait() {
        let every = [
            i(0x09, 7, 7, 1),
            i(0x0C, 7, 6, 63),
            i(0x05, 6, 0, -3),
            0,
            i(0x09, 17, 17, 1),
            i(0x04, 0, 0, -6),
            0,
        ];
        check(&every, false, |_, _, _| {});
        let copy = [
            r(0x21, 16, 7, 8),
            i(0x2B, 8, 7, 0),
            i(0x09, 7, 7, 4),
            i(0x0C, 7, 7, 63),
            i(0x04, 0, 0, -5),
            0,
        ];
        check(&copy, false, |_, _, _| {});
    }
}
