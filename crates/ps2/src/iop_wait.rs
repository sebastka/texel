//! The IOP's waits, found and skipped: loops its threads spin in until an
//! interrupt, or the time they look at, lets them out. Midnight Club 3's
//! sound thread asks the kernel the time, again and again, whenever no
//! other thread runs: running it took the IOP's whole time. As the EE's
//! (`ee::wait`), more simply: the IOP's devices change only between slices,
//! a slice runs as many of its instructions as it has cycles, and its timers'
//! counts are all its loops see of time. A slice ends where a jump lands,
//! up to `IOP_EXTRA` instructions late (D207): the passes skipped end their
//! slices where they would have, from where they land.
//!
//! A loop is a wait when its passes, from the same place (the anchor), do
//! no more than read and write memory and read the timers' counts, follow
//! the same instructions, and leave the same machine whether the pass
//! before them ran or not. Then while no interrupt is pending and nothing
//! else writes the memory they reach, slices pass without the IOP running
//! (`IopSide::hold`), the counts each would have seen kept. When the wait
//! ends, the last passes run again from the anchor (`IopSide::settle`), each
//! instruction seeing the counts of its slice: the machine is then the
//! same, to the byte, as if every pass had run. That passes go on as the
//! first did up to a time is checked by passes at that time, ahead, the
//! counts they will see foretold (and by those after them, which may go by
//! what they read): loops wait for a time to come, or for a change; none
//! is left for a moment only.
//!
//! Memory such a loop writes is its own (its stack, the kernel's clock): it
//! stays as it was when the wait began, for the EE and DMA, until it ends.

use texel_ps1::cpu::{Cpu, CpuBus};

use crate::ee::jit::Map;
use crate::iop::{IOP_CLOCK_DIVIDER, IOP_RAM_SIZE, IopBus, Timers};
use crate::{IOP_EXTRA, IopSide, SLICE};

/// A pass's instructions, at most.
const MAX_PASS: u32 = 512;
/// The passes the machine depends on: the last ones (one may keep what the
/// one before it saw).
const DEPTH: u64 = 2;
/// The IOP's instructions in a slice.
const STEP: u64 = SLICE / IOP_CLOCK_DIVIDER;
/// Slices whose counts are kept: those of the passes run again, at most.
const RING: usize = 64;
const _: () = assert!(RING as u64 * (STEP - IOP_EXTRA as u64) >= (DEPTH + 1) * MAX_PASS as u64 + 2 * STEP);
/// Slices a look lasts: long enough for a pass to come back.
const PROBE_SLICES: u32 = MAX_PASS / STEP as u32 + 2;
/// Slices between two looks: at first, then twice as many after each look
/// in vain, up to the second.
const PROBE_EVERY: [u32; 2] = [1, 4096];
/// A wait is worth it when it skips this many times the instructions run
/// to find, check and settle it (those run one by one, the rest compiled):
/// short ones are not, and their place is set aside a while.
const WORTH: u64 = 4;
/// Slices a place not worth it is set aside for.
const NOT_WORTH: u64 = 1 << 16;
/// Slices the last wait's anchor is watched for with no wait there, before
/// it is forgotten: a slice watched runs some ten instructions one by one
/// that compiled code would. A game that waits comes back within a few (Jak
/// and Daxter's title kept one of its loading's, met twice a second).
const WATCHED: u32 = 1024;
/// How far ahead passes are checked, in slices: at least, at first, at most.
const AHEAD: [u64; 3] = [1, 256, 8192];

/// A word of RAM, by its offset.
fn load(bus: &IopBus, at: u32) -> u32 {
    let at = at as usize;
    u32::from_le_bytes(bus.ram[at..at + 4].try_into().expect("a word"))
}

fn store(bus: &mut IopBus, at: u32, v: u32) {
    let at = at as usize;
    bus.ram[at..at + 4].copy_from_slice(&v.to_le_bytes());
    bus.wrote_ram(at, 4);
}

/// The RAM word an address reaches, by its offset.
fn ram_word(addr: u32) -> Option<u32> {
    let pa = addr & 0x1FFF_FFFF;
    (pa < 0x0080_0000 && addr != 0xFFFE_0130).then_some(pa & (IOP_RAM_SIZE as u32 - 1) & !3)
}

/// What a pass did.
#[derive(Default)]
struct Log {
    /// The words of RAM it reached, and what they held before.
    memory: Vec<(u32, u32)>,
    /// The timers whose counts it read, a bit each.
    timers: u8,
    /// Its instructions: how many, and their addresses' hash.
    steps: u32,
    path: u64,
    /// After which of its instructions (counted from one) the IOP was where
    /// a jump landed (`Cpu::landed`), in order: where a slice may end.
    landings: Vec<u32>,
    /// It did what a wait does not.
    out: bool,
}

impl Log {
    fn touch(&mut self, bus: &IopBus, at: u32) {
        if !self.memory.iter().rev().any(|m| m.0 == at) {
            self.memory.push((at, load(bus, at)));
        }
    }

    fn undo(&self, bus: &mut IopBus) {
        for &(at, v) in &self.memory {
            store(bus, at, v);
        }
    }
}

/// The IOP's bus as a pass sees it: the timers' counts of a slice, no
/// interrupt; with a log, memory logged and nothing else reached but the
/// BIOS and the timers' targets. Without, as it was in a slice gone
/// (`settle`).
struct Seen<'a> {
    bus: &'a mut IopBus,
    counts: [u32; 6],
    log: Option<&'a mut Log>,
}

impl Seen<'_> {
    fn load(&mut self, addr: u32, bytes: u32) -> u32 {
        let pa = addr & 0x1FFF_FFFF & !(bytes - 1);
        let timer = Timers::select(pa & !3);
        if let Some((t, 0)) = timer {
            if let Some(log) = &mut self.log {
                log.timers |= 1 << t;
            }
            return self.counts[t] >> (8 * (pa & 3));
        }
        if let Some(log) = &mut self.log {
            match ram_word(addr) {
                Some(at) => log.touch(self.bus, at),
                // A timer's target, the BIOS: the same all along.
                None if matches!(timer, Some((_, 8))) || (0x1FC0_0000..0x2000_0000).contains(&pa) => {}
                None => {
                    log.out = true;
                    return 0;
                }
            }
        }
        match bytes {
            1 => u32::from(self.bus.load8(addr)),
            2 => u32::from(self.bus.load16(addr)),
            _ => self.bus.load32(addr),
        }
    }

    /// Whether a store goes on: logged, to RAM only.
    fn store(&mut self, addr: u32) -> bool {
        let Some(log) = &mut self.log else {
            return true;
        };
        match ram_word(addr) {
            Some(at) => {
                log.touch(self.bus, at);
                true
            }
            None => {
                log.out = true;
                false
            }
        }
    }
}

/// The IOP's bus, as the slices watched for waits step it
/// (`IopSide::run_watched`): another type, so that the CPU's steps there
/// are compiled apart, and the usual way keeps them inlined as it had.
pub(crate) struct Watched<'a>(pub(crate) &'a mut IopBus);

impl CpuBus for Watched<'_> {
    const TIMED: bool = false;
    #[inline]
    fn fetch(&mut self, addr: u32) -> u32 {
        self.0.fetch(addr)
    }
    #[inline]
    fn load8(&mut self, addr: u32) -> u8 {
        self.0.load8(addr)
    }
    #[inline]
    fn load16(&mut self, addr: u32) -> u16 {
        self.0.load16(addr)
    }
    #[inline]
    fn load32(&mut self, addr: u32) -> u32 {
        self.0.load32(addr)
    }
    #[inline]
    fn store8(&mut self, addr: u32, v: u8) {
        self.0.store8(addr, v);
    }
    #[inline]
    fn store16(&mut self, addr: u32, v: u16) {
        self.0.store16(addr, v);
    }
    #[inline]
    fn store32(&mut self, addr: u32, v: u32) {
        self.0.store32(addr, v);
    }
    #[inline]
    fn icache_enabled(&self) -> bool {
        self.0.icache_enabled()
    }
    #[inline]
    fn irq_active(&self) -> bool {
        self.0.irq_active()
    }
}

impl CpuBus for Seen<'_> {
    const TIMED: bool = false;
    fn fetch(&mut self, addr: u32) -> u32 {
        self.bus.fetch(addr)
    }
    fn load8(&mut self, addr: u32) -> u8 {
        self.load(addr, 1) as u8
    }
    fn load16(&mut self, addr: u32) -> u16 {
        self.load(addr, 2) as u16
    }
    fn load32(&mut self, addr: u32) -> u32 {
        self.load(addr, 4)
    }
    fn store8(&mut self, addr: u32, v: u8) {
        if self.store(addr) {
            self.bus.store8(addr, v);
        }
    }
    fn store16(&mut self, addr: u32, v: u16) {
        if self.store(addr) {
            self.bus.store16(addr, v);
        }
    }
    fn store32(&mut self, addr: u32, v: u32) {
        if self.store(addr) {
            self.bus.store32(addr, v);
        }
    }
    fn icache_enabled(&self) -> bool {
        self.bus.icache_enabled()
    }
    fn irq_active(&self) -> bool {
        false
    }
}

/// From the anchor back to it, seeing `counts`: whether it came back as a
/// wait may. The memory it wrote is for the caller to undo.
fn pass(cpu: &mut Cpu, bus: &mut IopBus, log: &mut Log, counts: [u32; 6]) -> bool {
    let (anchor, sp) = (cpu.pc, cpu.reg(29));
    while log.steps < MAX_PASS {
        // Not the kernel's idle loop: a slice runs one of its instructions
        // only (`IopSide::idle`), not as many as it has cycles.
        if bus.fetch(cpu.pc) == 0x0800_0000 | (cpu.pc & 0x0FFF_FFFF) >> 2 {
            return false;
        }
        log.path = (log.path ^ u64::from(cpu.pc)).wrapping_mul(0x0000_0100_0000_01B3);
        log.steps += 1;
        cpu.step(&mut Seen {
            bus,
            counts,
            log: Some(log),
        });
        if log.out {
            return false;
        }
        if cpu.landed() {
            log.landings.push(log.steps);
        }
        if cpu.pc == anchor && !cpu.in_delay_slot() && cpu.reg(29) == sp {
            return true;
        }
    }
    false
}

/// The wait the IOP is in.
struct Wait {
    /// The machine at the anchor, as the wait began.
    cpu: Cpu,
    /// Its first pass: the memory it reached, as it was then.
    log: Log,
    /// The slice it began in.
    start: u64,
    /// The instructions its passes ran before the next slice, from the
    /// anchor as it began, and the IOP's budget then (see `slice`).
    done: u64,
    budget: i64,
    /// From each place in a pass, the instructions to its next landing
    /// (`to_landings`).
    next: Box<[u32]>,
    /// `Stats::steps` before it was tried.
    steps: u64,
    /// No pass leaves the loop up to this slice.
    safe: u64,
    /// How far ahead to check next, in slices.
    ahead: u64,
    /// The video timing the counts were foretold by.
    timing: (u64, u64, u64),
    /// The last slices, by slice: the first of the passes' instructions
    /// they ran (counted as `done`), and the timers' counts they saw.
    counts: Box<[(u64, u64, [u32; 6]); RING]>,
}

impl Wait {
    /// Slices a pass takes, about.
    fn gap(&self) -> u64 {
        u64::from(self.log.steps).div_ceil(STEP)
    }

    /// The passes in a slice: from `done`, with `budget` (the slice's own
    /// added), as `IopSide::run_budget` runs them; its counts kept.
    fn slice(&mut self, slice: u64, budget: i64, counts: [u32; 6]) {
        self.counts[(slice % RING as u64) as usize] = (slice, self.done, counts);
        let mut b = budget;
        if b > 0 {
            self.done += b as u64;
            b = 0;
        }
        // On to where it lands, `IOP_EXTRA` late at most.
        let next = self.next[(self.done % u64::from(self.log.steps)) as usize];
        let more = next.min((b + IOP_EXTRA).max(0) as u32);
        self.done += u64::from(more);
        self.budget = b - i64::from(more);
    }
}

/// For each place in a pass (instructions run since the anchor), how many
/// more to where the IOP lands (`u32::MAX`: nowhere).
fn to_landings(log: &Log) -> Box<[u32]> {
    let steps = log.steps as usize;
    // Landed after k of a pass's instructions (none: after a whole one).
    let mut landed = vec![false; steps];
    for &l in &log.landings {
        landed[l as usize % steps] = true;
    }
    let mut next = vec![u32::MAX; steps].into_boxed_slice();
    // Twice round, for the places before a pass's last landing.
    for k in (0..2 * steps).rev() {
        let at = k % steps;
        next[at] = if landed[at] {
            0
        } else {
            next[(at + 1) % steps].saturating_add(1)
        };
    }
    next
}

/// A look for a wait: a place the IOP went through, whether it comes back.
struct Probe {
    anchor: u32,
    sp: u32,
    slices: u32,
}

/// See the module's documentation.
pub struct Waits {
    /// Waits are skipped.
    pub on: bool,
    active: Option<Box<Wait>>,
    probe: Option<Probe>,
    /// Slices until the next look, and between the last two.
    rest: u32,
    every: u32,
    /// The last wait's anchor (pc, sp): looked at whenever the IOP comes
    /// there.
    known: Option<(u32, u32)>,
    /// Slices watched for it since the last wait there (`WATCHED`).
    watched: u32,
    /// Places found not to be waits: until which slice not to try them
    /// again, and how long they were set aside.
    refused: Map<(u64, u64)>,
    /// By anchor, its last waits: instructions skipped, run one by one for
    /// them, and how many waits.
    worth: Map<(u64, u64, u32)>,
    /// The last slice went to the kernel's idle loop (`IopSide::idle`): the
    /// IOP had time to spare, no wait to skip.
    pub(crate) idled: bool,
    /// How many slices in a row did, up to the last (`IopSide::idle_slices`).
    pub(crate) idle: u32,
    /// Idle slices pass one by one, not in one go (`IopSide::idle_slices`):
    /// to check that it is the same.
    pub one_by_one: bool,
    /// Diagnostics.
    pub stats: Stats,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            on: true,
            active: None,
            probe: None,
            rest: 0,
            every: 0,
            known: None,
            watched: 0,
            refused: Map::default(),
            worth: Map::default(),
            idled: false,
            idle: 0,
            one_by_one: false,
            stats: Stats::default(),
        }
    }
}

/// Instructions skipped, waits found, places refused, instructions run to
/// try and settle.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub skipped: u64,
    pub found: u64,
    pub refused: u64,
    pub steps: u64,
}

impl Waits {
    /// A look is over, in vain so far.
    fn rest_more(&mut self) {
        self.probe = None;
        self.every = (self.every * 2).clamp(PROBE_EVERY[0], PROBE_EVERY[1]);
        self.rest = self.every;
    }

    /// At the start of a slice out of any wait: whether to look for one in
    /// it (its instructions run one by one).
    pub(crate) fn look(&mut self) -> bool {
        if !self.on {
            return false;
        }
        if let Some(p) = &mut self.probe {
            p.slices -= 1;
            if p.slices == 0 {
                self.rest_more();
                return false;
            }
            return true;
        }
        if self.rest > 0 {
            self.rest -= 1;
            return false;
        }
        if self.idled {
            return false;
        }
        self.probe = Some(Probe {
            anchor: 0,
            sp: 0,
            slices: PROBE_SLICES,
        });
        true
    }

    /// `slices` pass in the idle loop, no wait looked for (`look`); false if
    /// one is held, or looked for.
    pub(crate) fn idle_for(&mut self, slices: u32) -> bool {
        if self.active.is_some() || self.probe.is_some() {
            return false;
        }
        self.rest = self.rest.saturating_sub(slices);
        true
    }

    /// Where compiled code is to stop: the last wait's anchor.
    pub(crate) fn stop(&self) -> Option<u32> {
        self.known.filter(|_| self.on).map(|k| k.0)
    }

    pub fn waiting(&self) -> bool {
        self.active.is_some()
    }

    fn refuses(&self, anchor: u32, now: u64) -> bool {
        self.refused.get(&anchor).is_some_and(|r| now < r.0)
    }
}

impl IopSide<'_> {
    /// The timers' counts in slice `at`, from now on, foretold for those in
    /// `timers` (a bit each): `None` if one reaches its target or its end
    /// first.
    fn foretold(&self, now: u64, at: u64, timers: u8, timing: (u64, u64, u64)) -> Option<[u32; 6]> {
        let mut counts = self.bus.timers.counts();
        let slices = at.saturating_sub(now);
        if slices == 0 {
            return Some(counts);
        }
        let ee = self.clock.remainder + SLICE * slices;
        let cycles = ee / IOP_CLOCK_DIVIDER;
        let hblanks = (self.clock.line_pos + SLICE * slices) / timing.1.max(1);
        for (t, c) in counts.iter_mut().enumerate() {
            if timers >> t & 1 != 0 {
                *c = self.bus.timers.count_after(t, cycles, hblanks)?;
            }
        }
        Some(counts)
    }

    /// Passes like `first`, each seeing its `counts`, each logged: whether
    /// each went as it did (the same instructions, the same memory reached).
    fn passes(&mut self, first: &Log, counts: &[[u32; 6]], logs: &mut Vec<Log>) -> bool {
        for &c in counts {
            logs.push(Log::default());
            let log = logs.last_mut().expect("just pushed");
            let ran = pass(self.cpu, self.bus, log, c);
            self.waits.stats.steps += u64::from(log.steps);
            if !ran
                || (log.path, log.steps, log.timers) != (first.path, first.steps, first.timers)
                || log.memory.len() != first.memory.len()
                || log.memory.iter().zip(&first.memory).any(|(a, b)| a.0 != b.0)
            {
                return false;
            }
        }
        true
    }

    /// A slice `now` starts, waits on: whether it holds the IOP in a wait
    /// (`hold`); whether to look for one (its instructions run one by one);
    /// whether to watch where the IOP goes for one (looking, or the last
    /// one's anchor known, where compiled code stops). Not after a slice
    /// with time to spare (`Waits::idled`).
    #[inline(never)]
    pub(crate) fn wait_slice(&mut self, now: u64, timing: (u64, u64, u64)) -> (bool, bool, bool) {
        let held = self.waits.waiting() && self.hold(now, timing);
        let looking = !held && self.waits.look();
        let mut watch = looking || (!held && self.waits.known.is_some() && !self.waits.idled);
        if watch && !looking {
            self.waits.watched += 1;
            if self.waits.watched > WATCHED {
                self.waits.known = None;
                watch = false;
            }
        }
        self.waits.idled = false;
        if let Some(jit) = self.jit {
            jit.set_stop(self.waits.stop());
        }
        (held, looking, watch)
    }

    /// At an anchor, in slice `now`: whether the loop is a wait, which the
    /// IOP is then in (the rest of the slice its passes'). The machine is
    /// left as it was.
    #[inline(never)]
    fn try_wait(&mut self, now: u64, timing: (u64, u64, u64)) -> bool {
        let anchor = self.cpu.pc;
        let steps = self.waits.stats.steps;
        if self.waits.refuses(anchor, now) || self.bus.irq_active() || self.cpu.in_delay_slot() || self.timer_due() {
            return false;
        }
        let start = self.cpu.clone();
        let wait = self.verify(now, &start, timing, steps);
        *self.cpu = start;
        let found = wait.is_some();
        if let Some(w) = wait {
            self.waits.stats.found += 1;

            self.waits.refused.remove(&anchor);
            self.waits.known = Some((anchor, self.cpu.reg(29)));
            self.waits.watched = 0;
            self.waits.active = Some(w);
            *self.budget = 0;
        } else {
            self.waits.stats.refused += 1;
            if self.waits.refused.len() > 4096 {
                self.waits.refused.clear();
            }
            let set = self.waits.refused.entry(anchor).or_insert((0, 32));
            set.1 = (set.1 * 2).min(1 << 20);
            set.0 = now + set.1;
        }
        found
    }

    /// A pass from `start`, then `DEPTH` more at their times, and the same
    /// without the first: the same machine, in a wait. Memory is left as
    /// it was.
    fn verify(&mut self, now: u64, start: &Cpu, timing: (u64, u64, u64), steps: u64) -> Option<Box<Wait>> {
        let counts = self.bus.timers.counts();
        let mut first = Log::default();
        let one = pass(self.cpu, self.bus, &mut first, counts);
        self.waits.stats.steps += u64::from(first.steps);
        let gap = u64::from(first.steps).div_ceil(STEP);
        let later: Option<Vec<[u32; 6]>> = (1..=DEPTH)
            .map(|k| self.foretold(now, now + k * gap, first.timers, timing))
            .collect();
        let (Some(later), true) = (later, one) else {
            first.undo(self.bus);
            return None;
        };
        let mut logs = Vec::new();
        let all = self.passes(&first, &later, &mut logs);
        let after = self.cpu.clone();
        let memory: Vec<u32> = first.memory.iter().map(|m| load(self.bus, m.0)).collect();
        for log in logs.iter().rev() {
            log.undo(self.bus);
        }
        first.undo(self.bus);
        if !all {
            return None;
        }
        *self.cpu = start.clone();
        let mut logs = Vec::new();
        let again = self.passes(&first, &later, &mut logs);
        let same = again
            && self.cpu.same_as(&after)
            && first.memory.iter().zip(&memory).all(|(m, &v)| load(self.bus, m.0) == v);
        for log in logs.iter().rev() {
            log.undo(self.bus);
        }
        if !same {
            return None;
        }
        let next = to_landings(&first);
        let mut w = Box::new(Wait {
            cpu: start.clone(),
            log: first,
            start: now,
            done: 0,
            budget: 0,
            next,
            steps,
            // Their last went by what the one before it read.
            safe: now + (DEPTH - 1) * gap,
            ahead: AHEAD[1],
            timing,
            counts: Box::new([(u64::MAX, 0, [0; 6]); RING]),
        });
        // The rest of the slice the passes' (the budget it has left).
        w.slice(now, *self.budget, counts);
        Some(w)
    }

    /// Whether passes up to slice `at` go on as the first did, from the
    /// anchor (the machine and the memory as the wait began): those before
    /// it, then `DEPTH` seeing its counts (a pass may go by what the one
    /// before it read, and several may run in a slice). The machine is left
    /// at the anchor.
    fn stays(&mut self, w: &Wait, now: u64, at: u64) -> bool {
        let gap = w.gap();
        let slices = (1..DEPTH).rev().map(|k| at.saturating_sub(k * gap).max(now));
        let counts: Option<Vec<[u32; 6]>> = slices
            .chain(std::iter::repeat_n(at, DEPTH as usize))
            .map(|s| self.foretold(now, s, w.log.timers, w.timing))
            .collect();
        let Some(counts) = counts else {
            return false;
        };
        *self.cpu = w.cpu.clone();
        let mut logs = Vec::new();
        let stays = self.passes(&w.log, &counts, &mut logs);
        for log in logs.iter().rev() {
            log.undo(self.bus);
        }
        *self.cpu = w.cpu.clone();
        stays
    }

    /// Whether a timer interrupts within the slice (or the next, from
    /// within one): no wait then, held or found. Its interrupt comes at its
    /// cycle, the slice split there (see `IopSide::slice`), where passes
    /// would take it at the slice's end.
    fn timer_due(&self) -> bool {
        let slice = (*self.budget).max(0) + (crate::SLICE / crate::iop::IOP_CLOCK_DIVIDER) as i64;
        self.bus.timers.cycles_to_irq().is_some_and(|k| (k as i64) < slice)
    }

    /// At the start of slice `now`, in a wait: whether it holds through the
    /// slice (the IOP not run); else the machine is where the passes would
    /// have left it, out of the wait.
    #[inline(never)]
    pub(crate) fn hold(&mut self, now: u64, timing: (u64, u64, u64)) -> bool {
        let Some(mut w) = self.waits.active.take() else {
            return false;
        };
        let mut holds = !self.bus.irq_active()
            && !self.timer_due()
            && timing == w.timing
            && w.log.memory.iter().all(|m| load(self.bus, m.0) == m.1);
        while holds && now > w.safe {
            let at = w.safe + w.ahead;
            if self.stays(&w, now, at) {
                w.safe = at;
                w.ahead = (w.ahead * 2).min(AHEAD[2]);
            } else if w.ahead > AHEAD[0] {
                w.ahead = (w.ahead / 4).max(AHEAD[0]);
            } else {
                holds = false;
            }
        }
        if holds {
            let budget = w.budget + STEP as i64;
            w.slice(now, budget, self.bus.timers.counts());
        }
        self.waits.active = Some(w);
        if !holds {
            self.settle(now);
        }
        holds
    }

    /// Out of the wait, if in one, before slice `now`: the machine as the
    /// passes up to then would have left it, the last ones run again as
    /// they would have (the counts of their slices). Memory others wrote
    /// meanwhile, in the last slice, keeps what they wrote.
    #[inline]
    pub(crate) fn settle(&mut self, now: u64) {
        if self.waits.active.is_some() {
            self.settle_wait(now);
        }
    }

    #[inline(never)]
    fn settle_wait(&mut self, now: u64) {
        let Some(w) = self.waits.active.take() else {
            return;
        };
        let steps = u64::from(w.log.steps);
        debug_assert!(now > w.start);
        let done = w.done;
        let from = (done / steps).saturating_sub(DEPTH) * steps;
        let changed: Vec<(u32, u32, u32)> = w
            .log
            .memory
            .iter()
            .map(|m| (m.0, m.1, load(self.bus, m.0)))
            .filter(|m| m.1 != m.2)
            .collect();
        for m in &changed {
            store(self.bus, m.0, m.1);
        }
        *self.cpu = w.cpu.clone();
        // (Logged as the passes were, to check that it stays in the loop.)
        let mut log = Log::default();
        let mut seen = Seen {
            bus: self.bus,
            counts: [0; 6],
            log: cfg!(debug_assertions).then_some(&mut log),
        };
        // The slice of each: the last to start at it or before.
        let kept = |slice: u64| w.counts[(slice % RING as u64) as usize];
        let mut slice = now - 1;
        while slice > w.start && kept(slice).1 > from {
            slice -= 1;
        }
        for n in from..done {
            while slice + 1 < now && kept(slice + 1).1 <= n {
                slice += 1;
            }
            let (at, _, counts) = kept(slice);
            debug_assert_eq!(at, slice, "the counts of a slice run again");
            seen.counts = counts;
            // (Saved: as the slice's loop leaves it.)
            seen.bus.pc = self.cpu.pc;
            self.cpu.step(&mut seen);
        }
        debug_assert!(!log.out, "the passes run again stay in the loop");
        // The budget as the last slice left it.
        *self.budget = w.budget;
        *self.ran += done - from;
        self.waits.stats.steps += done - from;
        self.waits.stats.skipped += from;
        for &(at, old, new) in &changed {
            // The bytes others wrote.
            let mut v = load(self.bus, at).to_le_bytes();
            for (k, b) in v.iter_mut().enumerate() {
                if old.to_le_bytes()[k] != new.to_le_bytes()[k] {
                    *b = new.to_le_bytes()[k];
                }
            }
            store(self.bus, at, u32::from_le_bytes(v));
        }
        // Not worth it, its last waits together: set aside.
        let anchor = w.cpu.pc;
        let worth = self.waits.worth.entry(anchor).or_default();
        *worth = (
            worth.0 + from,
            worth.1 + (self.waits.stats.steps - w.steps),
            worth.2 + 1,
        );
        if worth.2 >= 8 {
            let (skipped, cost, _) = std::mem::take(worth);
            if skipped < WORTH * cost {
                self.waits.refused.insert(anchor, (now + NOT_WORTH, NOT_WORTH));
                if self.waits.known.is_some_and(|k| k.0 == anchor) {
                    self.waits.known = None;
                }
            }
        }
        if self.waits.worth.len() > 4096 {
            self.waits.worth.clear();
        }
    }

    /// After an instruction of slice `now` run on its own (`landed`: where
    /// a jump took it): whether the IOP is in a wait now, found there.
    #[inline(never)]
    pub(crate) fn looked(&mut self, now: u64, timing: (u64, u64, u64)) -> bool {
        if self.cpu.in_delay_slot() {
            return false;
        }
        let at = (self.cpu.pc, self.cpu.reg(29));
        if self.waits.known == Some(at) {
            return self.try_wait(now, timing);
        }
        let Some(p) = &self.waits.probe else {
            return false;
        };
        if p.anchor == 0 {
            if !self.waits.refuses(at.0, now)
                && let Some(p) = &mut self.waits.probe
            {
                (p.anchor, p.sp) = at;
            }
            return false;
        }
        if (p.anchor, p.sp) != at {
            return false;
        }
        self.waits.rest_more();
        self.try_wait(now, timing)
    }

    /// Whether the IOP is at the last wait's anchor (where compiled code
    /// stops), and waits there again.
    #[inline]
    pub(crate) fn at_known(&mut self, now: u64, timing: (u64, u64, u64)) -> bool {
        self.waits.known.is_some_and(|k| k.0 == self.cpu.pc)
            && self.waits.known == Some((self.cpu.pc, self.cpu.reg(29)))
            && self.try_wait(now, timing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IopClock;

    const CODE: u32 = 0x1000;

    fn i(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
        op << 26 | rs << 21 | rt << 16 | (imm as u32 & 0xFFFF)
    }

    fn r(funct: u32, rs: u32, rt: u32, rd: u32) -> u32 {
        rs << 21 | rt << 16 | rd << 11 | funct
    }

    /// `code` at `CODE`, run `slices` slices (`waits`: skipping them), out of
    /// any wait at the end: the machine, its memory, the timers' counts, and
    /// what was found.
    fn run(code: &[u32], regs: &[(usize, u32)], slices: u64, waits: bool) -> (Cpu, Vec<u8>, [u32; 6], Waits) {
        let mut cpu = Cpu::new();
        let mut bus = IopBus::new(&[]);
        for (k, w) in code.iter().enumerate() {
            let at = CODE as usize + 4 * k;
            bus.ram[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        cpu.jump(CODE);
        for &(r, v) in regs {
            cpu.set_reg_now(r, v);
        }
        let (mut budget, mut clock, mut jit, mut printf, mut ran, mut count) =
            (0, IopClock::default(), None, None, 0, 0);
        let mut w = Waits {
            on: waits,
            ..Waits::default()
        };
        let mut side = IopSide {
            cpu: &mut cpu,
            bus: &mut bus,
            budget: &mut budget,
            clock: &mut clock,
            jit: &mut jit,
            printf: &mut printf,
            ran: &mut ran,
            slices: &mut count,
            waits: &mut w,
        };
        // A line of 9000 cycles, a frame of 100 lines.
        let timing = (900_000, 9_000, 800_000);
        for _ in 0..slices {
            side.slice(timing);
            if std::env::var("TRACE").is_ok() {
                eprintln!(
                    "{waits} slice {} pc {:08X} t1 {} waiting {} budget {}",
                    *side.slices,
                    side.cpu.pc,
                    side.cpu.reg(9),
                    side.waits.waiting(),
                    *side.budget
                );
            }
        }
        side.settle(*side.slices + 1);
        let counts = bus.timers.counts();
        (cpu, bus.ram.to_vec(), counts, w)
    }

    fn check(code: &[u32], regs: &[(usize, u32)], slices: u64) -> Stats {
        let (a, ram_a, counts_a, _) = run(code, regs, slices, false);
        let (b, ram_b, counts_b, w) = run(code, regs, slices, true);
        assert!(a.same_as(&b), "pc {:08X} / {:08X}", a.pc, b.pc);
        assert!(ram_a == ram_b, "memory");
        assert_eq!(counts_a, counts_b);
        w.stats
    }

    /// A wait, then work for good: the wait's place is watched for a while
    /// only, the machine the same as if no wait were looked for.
    #[test]
    fn a_wait_long_over_is_forgotten() {
        let code = [
            i(0x0F, 0, 8, 0x1F80), // lui t0, 0x1F80
            i(0x23, 8, 9, 0x1490), // lw t1, timer 4's count
            0,
            r(0x2B, 9, 11, 10), // sltu t2, t1, t3
            i(0x05, 10, 0, -5), // bne t2, zero, back
            0,
            i(0x23, 0, 8, 0x300), // work: lw t0, 0x300
            0,
            i(0x09, 8, 8, 1),               // addiu t0, t0, 1
            0x0800_0000 | (CODE + 24) >> 2, // j work
            i(0x2B, 0, 8, 0x300),           // sw t0, 0x300
        ];
        let regs = [(11, 5_000)];
        for (slices, watched) in [(200, true), (200 + WATCHED, false)] {
            let stats = check(&code, &regs, u64::from(slices));
            assert!(stats.found > 0 && stats.skipped > 0, "{stats:?}");
            let known = run(&code, &regs, u64::from(slices), true).3.known;
            assert_eq!(known.is_some(), watched, "after {slices} slices");
        }
    }

    /// From each place in a pass, the instructions to the next landing,
    /// round to the next pass's.
    #[test]
    fn instructions_to_the_next_landing() {
        let log = |steps, landings: &[u32]| Log {
            steps,
            landings: landings.to_vec(),
            ..Log::default()
        };
        assert_eq!(*to_landings(&log(5, &[2, 5])), [0, 1, 0, 2, 1]);
        assert_eq!(*to_landings(&log(4, &[1])), [1, 0, 3, 2]);
        assert_eq!(*to_landings(&log(3, &[])), [u32::MAX; 3]);
    }

    /// Reading timer 4 until it reaches a count: skipped up to then, and
    /// left when it does, as when run.
    #[test]
    fn until_a_count() {
        let code = [
            i(0x0F, 0, 8, 0x1F80), // lui t0, 0x1F80
            i(0x23, 8, 9, 0x1490), // lw t1, timer 4's count
            0,                     // (the load's delay)
            r(0x2B, 9, 11, 10),    // sltu t2, t1, t3
            i(0x05, 10, 0, -5),    // bne t2, zero, back
            0,
            i(0x2B, 0, 9, 0x100),           // sw t1, 0x100
            0x0800_0000 | (CODE + 28) >> 2, // j itself
            0,
        ];
        for (limit, slices) in [(50_000, 1500), (50_000, 700), (200, 100), (1 << 20, 4000)] {
            let stats = check(&code, &[(11, limit)], slices);
            assert!(stats.found > 0 && stats.skipped > 0, "{stats:?}");
        }
    }

    /// Going by the count the pass before read, several passes a slice:
    /// left in the slice whose count lets it out, as when run (the timer
    /// started again then).
    #[test]
    fn by_the_count_read_before() {
        let code = [
            i(0x0F, 0, 8, 0x1F80), // lui t0, 0x1F80
            i(0x23, 8, 9, 0x1490), // lw t1, timer 4's count
            0,
            r(0x2B, 9, 11, 10), // sltu t2, t1, t3
            i(0x04, 10, 0, 4),  // beq t2, zero, out
            0,
            i(0x23, 8, 9, 0x1490),          // lw t1, timer 4's count
            0x0800_0000 | (CODE + 12) >> 2, // j to the sltu
            0,
            i(0x2B, 8, 0, 0x1494),          // out: sw zero, timer 4's mode
            0x0800_0000 | (CODE + 40) >> 2, // j itself
            0,
        ];
        for limit in (200..6000).step_by(53) {
            let stats = check(&code, &[(11, limit)], 120);
            assert!(stats.found > 0 && stats.skipped > 0, "{limit}: {stats:?}");
        }
    }

    /// Marking the time when enough has passed since the last mark: a pass
    /// unlike the others now and then, run as it would.
    #[test]
    fn marks_now_and_then() {
        let code = [
            i(0x0F, 0, 8, 0x1F80), // lui t0, 0x1F80
            i(0x23, 8, 9, 0x1490), // lw t1, timer 4's count
            0,
            r(0x23, 9, 22, 10),  // subu t2, t1, s6
            r(0x2B, 23, 10, 11), // sltu t3, s7, t2
            i(0x04, 11, 0, 3),   // beq t3, zero, +3
            0,
            r(0x21, 9, 0, 22),     // addu s6, t1, zero
            i(0x2B, 0, 9, 0x200),  // sw t1, 0x200
            i(0x2B, 0, 9, 0x208),  // sw t1, 0x208 (each pass)
            i(0x23, 0, 12, 0x204), // lw t4, 0x204
            0,
            i(0x04, 12, 0, -13), // beq t4, zero, back
            0,
            0x0800_0000 | (CODE + 56) >> 2,
            0,
        ];
        for (every, slices) in [(10_000, 3000), (3_000, 2000), (100_000, 5000)] {
            let stats = check(&code, &[(23, every)], slices);
            assert!(stats.found > 0 && stats.skipped > 0, "{stats:?}");
        }
    }

    /// Counting its passes in memory: no wait (each leaves another
    /// machine), run all along.
    #[test]
    fn counting_is_not_a_wait() {
        let code = [
            i(0x23, 0, 8, 0x300), // lw t0, 0x300
            0,
            i(0x09, 8, 8, 1),     // addiu t0, t0, 1
            i(0x2B, 0, 8, 0x300), // sw t0, 0x300
            i(0x04, 0, 0, -5),    // b back
            0,
        ];
        let stats = check(&code, &[], 500);
        assert_eq!((stats.found, stats.skipped), (0, 0), "{stats:?}");
    }
}
