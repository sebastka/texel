//! The EE's code compiled to WebAssembly at run time, block by block (see
//! `compile`), in browsers: the module that compiles them gives them to the
//! browser through a `Backend`, which puts them in the emulator's own
//! function table, and the EE calls them from there.
//!
//! The interpreter stays the reference, and runs what is not compiled:
//! code run once (a block is compiled when it runs the second time), delay
//! slots the EE stops in, the few slices that end within a block. So timing,
//! exceptions and interrupts are the interpreter's exactly, and a console
//! runs the same with blocks compiled or not.
//!
//! Blocks go to the browser in batches (`BATCH` to a module, see `flush`),
//! compiled in the background: until their module is ready, they stay
//! interpreted.

mod compile;
mod direct;
#[cfg(test)]
mod tests;
pub mod wasm;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use super::{Ee, NOWHERE};
use crate::bus::{Bus, CODE_LINE};

use compile::SEGMENT;
pub use compile::{Compiled, MAX_LEN, Places, Source, batch, compile, idle_candidate};

/// The type index of `exec` in compiled modules.
const EXEC_TYPE: u32 = 1;
/// And that of blocks.
const BLOCK_TYPE: u32 = 0;

/// `Ee::chain` while blocks must return to `Ee::run` (never a mapping's:
/// those count up from 0).
const NO_CHAIN: u32 = u32::MAX;

/// `Ee::fence` while a block's jumps must all leave it; `UNFENCED` when
/// none need to (neither is an instruction's address).
const FENCED: u32 = 1;
const UNFENCED: u32 = 3;

/// Instructions a slice may run past its end, at most, to where a jump
/// lands (`Ee::run`): more than most blocks have.
pub(super) const EXTRA: u64 = 80;

/// Where the cycles left start in `helpers::exec`'s flags, above those the
/// block's segment needs (nine instructions' at most: `compile::SEGMENT`).
const LEFT_BIT: u32 = 9;

/// Runs a block before compiling it this many times.
const HOT: u32 = 2;

/// Blocks compiled together, in one module (see `Jit::flush`).
const BATCH: usize = 64;

/// Blocks compiled in a frame, at most: when a game loads much code at
/// once, the rest stay interpreted a few frames longer rather than one
/// frame taking long.
const PER_FRAME: u32 = 1024;

/// Past this many compiled in a frame, a block must have run `HOTTER` times:
/// compiling takes some 50 µs a block, as long as running it a few hundred
/// times in the interpreter.
const MANY: u32 = 128;
const HOTTER: u32 = 64;

/// Blocks interpreted for want of their module, together, before the module
/// of the one running is compiled at once: about as long as that takes. The
/// browser's compilations in the background only end between two frames, and
/// a loop just loaded can take five times a frame's time interpreted.
const URGENT: u32 = 4096;

/// What compiles modules and runs their function: the browser, through
/// the module running the emulator (where the little unsafe code calling
/// into compiled blocks, and back, lives).
pub trait Backend {
    /// Starts compiling `module`, which exports `count` functions (`b0`,
    /// `b1`..., see `batch`), in the background: its number, which `ready`
    /// gives back with the functions.
    fn submit(&mut self, module: &[u8], count: usize) -> u32;

    /// The modules compiled since the last call: their numbers and their
    /// functions' handles, in order (`None`: it failed).
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)>;

    /// Compiles `module` (as `submit`) at once: its functions. `None`: it
    /// failed, or this backend only compiles in the background.
    fn compile_now(&mut self, _module: &[u8], _count: usize) -> Option<Vec<u32>> {
        None
    }

    /// Runs function `func` (from `ready`) on `ee` and `bus`, for at
    /// most `left` instructions (with the blocks it goes on with): returns
    /// how many are left.
    fn call(&mut self, func: u32, ee: &mut Ee, bus: &mut Bus, left: u32) -> u32;

    /// Function `func` (from `ready`) will not be called again: its
    /// handle may be given to another.
    fn release(&mut self, func: u32);

    /// The function-table index compiled blocks call for an instruction
    /// they leave to the interpreter: a function of type
    /// `(ee: i32, bus: i32, instr: i32, pc: i32, flags: i32) -> i32` doing
    /// what `helpers::exec` does.
    fn exec_index(&self) -> u32;

    /// Whether compiled code may use tail calls.
    fn tail_calls(&self) -> bool {
        false
    }
}

enum Entry {
    /// Run this many times by the interpreter so far.
    Cold(u32),
    /// Compiled: at physical address `pa`, needing `len` instructions left
    /// to start.
    Compiled { pa: u32, len: u32, func: u32 },
    /// Compiled, waiting for its batch's module (interpreted meanwhile);
    /// the ticket tells it from a later compilation of the same address.
    Queued(u64),
    /// Left to the interpreter (nothing to compile there).
    Interpreted,
}

/// Counters, for diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub compiled: u64,
    pub failed: u64,
    pub invalidated: u64,
    /// Instructions run in compiled blocks, and by the interpreter.
    pub in_blocks: u64,
    pub interpreted: u64,
    /// Blocks run.
    pub runs: u64,
    /// Instructions interpreted while their block's module compiled.
    pub queued: u64,
    /// Modules compiled at once, for a block that ran too often without.
    pub urgent: u64,
    /// Why instructions were interpreted: in a delay slot, the block did
    /// not fit in the slice, not compiled yet, left to the interpreter.
    pub delay: u64,
    pub tail: u64,
    pub cold: u64,
    pub kept: u64,
    /// Of the instructions compiled, those compiled to WebAssembly (the
    /// others call the interpreter).
    pub native: u64,
    pub total: u64,
}

/// Hashes block addresses: one multiplication (the default hasher is made
/// to resist attacks, and slow).
#[derive(Default)]
pub(crate) struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(8) ^ u64::from(b)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }

    fn write_u32(&mut self, v: u32) {
        self.0 = u64::from(v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

/// A map by address, hashed cheaply (also the IOP's waits').
pub(crate) type Map<V> = HashMap<u32, V, BuildHasherDefault<AddressHasher>>;

/// A compiled block in the dispatch cache (`len`: the instructions it
/// needs left to start), and the mapping it was looked up with.
#[derive(Clone, Copy)]
#[repr(C)]
struct Slot {
    va: u32,
    mapping: u32,
    func: u32,
    len: u32,
}

/// Lines of code in a 4 KiB page.
const LINES: u32 = 4096 / CODE_LINE as u32;

impl Default for Slot {
    /// No block: no instruction is at an odd address.
    fn default() -> Self {
        Self {
            va: 1,
            mapping: 0,
            func: 0,
            len: 0,
        }
    }
}

/// Dispatch cache slots (by address bits 2 and up).
const SLOTS: usize = 1 << 14;

pub struct Jit {
    backend: Box<dyn Backend>,
    /// Where the blocks find memory.
    direct: direct::Direct,
    /// The blocks run lately, found without hashing or translating: valid
    /// while the mapping has not changed (and the block is not dropped).
    slots: Box<[Slot]>,
    /// By virtual address of their first instruction.
    blocks: Map<Entry>,
    /// The blocks compiled from each line of RAM (`CODE_LINE` bytes).
    lines: Map<Vec<u32>>,
    /// Blocks compiled, not sent to the browser yet; and those sent, by
    /// their module's number.
    queue: Vec<Pending>,
    compiling: HashMap<u32, Vec<Pending>>,
    next_ticket: u64,
    /// The instruction at pc is the interpreter's for good: a block may start
    /// right after it.
    resume: bool,
    /// Blocks compiled in this frame (see `PER_FRAME`).
    this_frame: u32,
    /// Blocks interpreted for want of their module since one was last
    /// compiled at once (see `URGENT`).
    waited: u32,
    /// How the blocks' VU0 macro-mode adds add (`Vu::exact_adds`) and how
    /// their FPU multiplies and divides (`Ee::exact_fpu`), then how VU0
    /// divides (`Vu::exact_divider`): set with the disc, after the BIOS ran
    /// compiled.
    exact: (bool, bool, bool),
    pub stats: Stats,
}

/// A block compiled, waiting for its batch's module.
struct Pending {
    va: u32,
    pa: u32,
    len: u32,
    ticket: u64,
    compiled: Compiled,
}

impl Jit {
    pub fn new(backend: Box<dyn Backend>) -> Self {
        Self {
            backend,
            direct: direct::Direct::default(),
            slots: vec![Slot::default(); SLOTS].into_boxed_slice(),
            blocks: Map::default(),
            lines: Map::default(),
            queue: Vec::new(),
            compiling: HashMap::new(),
            next_ticket: 0,
            resume: false,
            this_frame: 0,
            waited: 0,
            exact: (false, false, false),
            stats: Stats::default(),
        }
    }

    /// Puts the modules compiled since in use, then sends the blocks
    /// compiled since to the browser, in one module, compiled in the
    /// background. Called when a batch is full, and at the end of each
    /// frame (`end_frame`).
    pub fn flush(&mut self) {
        self.take_ready();
        if self.queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut self.queue);
        let compiled: Vec<&Compiled> = queue.iter().map(|p| &p.compiled).collect();
        let module = batch(&compiled);
        let number = self.backend.submit(&module, queue.len());
        self.compiling.insert(number, queue);
    }

    /// At the end of a frame: the blocks compiled in it go to the browser,
    /// and the next frame may compile `PER_FRAME` more.
    pub fn end_frame(&mut self) {
        self.flush();
        self.this_frame = 0;
    }

    /// The modules compiled since: their blocks run compiled from now on,
    /// unless their code changed meanwhile (`invalidate` dropped them).
    pub fn take_ready(&mut self) {
        for (number, funcs) in self.backend.ready() {
            let Some(queue) = self.compiling.remove(&number) else {
                for func in funcs.into_iter().flatten() {
                    self.backend.release(func);
                }
                continue;
            };
            self.put_in_use(queue, funcs);
        }
    }

    /// The module of the block with this ticket, wherever it is waiting,
    /// compiled now.
    #[cold]
    fn compile_now(&mut self, ticket: u64) {
        let has = |queue: &[Pending]| queue.iter().any(|p| p.ticket == ticket);
        let queue = if has(&self.queue) {
            std::mem::take(&mut self.queue)
        } else if let Some(number) = self.compiling.iter().find(|(_, q)| has(q)).map(|(&n, _)| n) {
            // Sent already: what comes back later is dropped (`take_ready`).
            self.compiling.remove(&number).unwrap_or_default()
        } else {
            return;
        };
        let compiled: Vec<&Compiled> = queue.iter().map(|p| &p.compiled).collect();
        let module = batch(&compiled);
        if let Some(funcs) = self.backend.compile_now(&module, queue.len()) {
            self.stats.urgent += 1;
            self.put_in_use(queue, Some(funcs));
        } else {
            // In the background, then.
            let number = self.backend.submit(&module, queue.len());
            self.compiling.insert(number, queue);
        }
    }

    /// A module's blocks run compiled from now on, those still current
    /// (`funcs`: `None`, it failed).
    fn put_in_use(&mut self, queue: Vec<Pending>, funcs: Option<Vec<u32>>) {
        let funcs = funcs.filter(|f| f.len() == queue.len());
        if funcs.is_none() {
            self.stats.failed += queue.len() as u64;
        }
        for (k, p) in queue.into_iter().enumerate() {
            let current = matches!(self.blocks.get(&p.va), Some(Entry::Queued(t)) if *t == p.ticket);
            match funcs.as_ref().map(|f| f[k]) {
                Some(func) if current => {
                    self.stats.compiled += 1;
                    self.blocks.insert(
                        p.va,
                        Entry::Compiled {
                            pa: p.pa,
                            len: p.len,
                            func,
                        },
                    );
                }
                Some(func) => self.backend.release(func),
                None if current => {
                    self.blocks.insert(p.va, Entry::Interpreted);
                }
                None => {}
            }
        }
    }

    /// Forgets every block, to compile them again computing as `exact` says.
    /// Those in the browser's hands arrive no longer current
    /// (`take_ready`).
    fn forget_all(&mut self, exact: (bool, bool, bool)) {
        for (_, entry) in self.blocks.drain() {
            if let Entry::Compiled { func, .. } = entry {
                self.backend.release(func);
                self.stats.invalidated += 1;
            }
        }
        self.lines.clear();
        self.queue.clear();
        self.slots.fill(Slot::default());
        self.exact = exact;
    }

    /// Forgets the blocks of the RAM lines written since they were compiled.
    fn invalidate(&mut self, cop0: &mut super::cop0::Cop0, bus: &mut Bus) {
        for line in bus.take_written_code() {
            self.direct.unwatch(line);
            let page = line / LINES;
            if !bus.has_code(page) {
                self.direct.code(cop0, bus, page);
            }
            for va in self.lines.remove(&line).unwrap_or_default() {
                if let Some(Entry::Compiled { func, .. }) = self.blocks.remove(&va) {
                    self.backend.release(func);
                    self.stats.invalidated += 1;
                }
                let slot = &mut self.slots[slot_of(va)];
                if slot.va == va {
                    *slot = Slot::default();
                }
            }
        }
    }
}

fn slot_of(va: u32) -> usize {
    (va >> 2) as usize & (SLOTS - 1)
}

/// Executable memory: RAM (whose writes are watched) and the BIOS.
fn compilable(pa: u32) -> bool {
    (pa as usize) < crate::bus::RAM_SIZE || (0x1FC0_0000..0x2000_0000).contains(&pa)
}

impl Ee {
    /// Runs a slice of `cycles` cycles, compiled where it can be. In
    /// the idle loop, or polling INTC_STAT, the rest of the time passes
    /// without running it.
    ///
    /// The slice ends where a jump lands (`landed`), its first at `cycles`
    /// or after, `EXTRA` later at most: where a compiled block ends, and the
    /// next slice starts with one. What ran too many is taken off the next
    /// (`debt`). The interpreter stops at the same places, so that a game
    /// runs the same compiled or not. (But right before an interrupt's
    /// latency ends: there, after `cycles` exactly.)
    pub fn run(&mut self, bus: &mut Bus, cycles: u64) {
        let extra = if self.intc_watch {
            0
        } else if self.debt >= cycles {
            self.debt -= cycles;
            return;
        } else {
            EXTRA
        };
        let owed = if extra == 0 { 0 } else { std::mem::take(&mut self.debt) };
        self.debt += self.run_slice(bus, cycles - owed, extra);
    }

    /// Runs `cycles` cycles and up to `extra` more, until a jump lands (or
    /// an instruction's cost goes beyond): how many more.
    fn run_slice(&mut self, bus: &mut Bus, cycles: u64, extra: u64) -> u64 {
        if self.waits.on {
            if let Some(over) = self.hold(bus, cycles, extra) {
                return over;
            }
            self.look();
        }
        let mut left = cycles + extra;
        let mut over = 0;
        let Some(mut jit) = self.jit.take() else {
            while left > extra || (left > 0 && !self.landed()) {
                if self.idling() || std::mem::take(&mut self.polling) {
                    self.skip(left.saturating_sub(extra));
                    left = left.min(extra);
                    break;
                }
                // After a jump, where a block would start.
                if self.waits.watching()
                    && left > extra
                    && self.jumped()
                    && self.looked(bus)
                    && let Some(over) = self.hold(bus, left - extra, extra)
                {
                    return over;
                }
                left = self.step_within(bus, left, &mut over);
            }
            self.rest();
            return extra - left + over;
        };
        // Whether the EE is where a block may start: not where a block ended
        // for want of time (each such place would get a block of its own,
        // the rest of one that is there already), nor a slice that landed
        // nowhere.
        let mut natural = self.jumped() | std::mem::take(&mut self.resume);
        while left > extra || (left > 0 && !self.landed()) {
            let polled = std::mem::take(&mut self.polling);
            if self.idling() || polled {
                // The next slice goes on from right after the poll: compiled
                // too (Jak and Daxter polls thousands of times a frame).
                self.resume = polled;
                // No block goes on with the idle loop: time passes here.
                if let Some((a, b)) = self.idle {
                    for va in (a..=b).step_by(4) {
                        let slot = &mut jit.slots[slot_of(va)];
                        if slot.va == va {
                            *slot = Slot::default();
                        }
                    }
                }
                self.skip(left.saturating_sub(extra));
                left = left.min(extra);
                break;
            }
            if self.waits.watching()
                && left > extra
                && self.jumped()
                && self.looked(bus)
                && let Some(over) = self.hold(bus, left - extra, extra)
            {
                self.jit = Some(jit);
                return over;
            }
            if bus.code_written() {
                jit.invalidate(&mut self.cop0, bus);
            }
            let exact = (bus.vu0.exact_adds, self.exact_fpu, bus.vu0.exact_divider);
            if exact != jit.exact {
                jit.forget_all(exact);
            }
            // Not the anchor of a wait looked for: no block goes on there.
            if let Some(a) = self.waits.anchor() {
                let slot = &mut jit.slots[slot_of(a)];
                if slot.va == a {
                    *slot = Slot::default();
                }
            }
            // The dispatch cache first.
            let slot = jit.slots[slot_of(self.pc)];
            if slot.va == self.pc
                && !self.delay_pending
                && !self.pending_di
                && slot.mapping == self.cop0.mapping()
                && jit.direct.follows(slot.mapping)
                && u64::from(slot.len) <= left
            {
                let n = self.call_block(&mut jit, bus, slot.func, left);
                jit.stats.runs += 1;
                jit.stats.in_blocks += u64::from(n);
                left -= u64::from(n);
                natural = left > SEGMENT as u64;
                self.take_stall(&mut left, &mut over, &mut natural);
                continue;
            }
            if natural && let Some(n) = self.run_block(&mut jit, bus, left) {
                jit.stats.in_blocks += u64::from(n);
                left -= u64::from(n);
                natural = left > SEGMENT as u64;
                self.take_stall(&mut left, &mut over, &mut natural);
            } else {
                left = self.step_within(bus, left, &mut over);
                jit.stats.interpreted += 1;
                natural = std::mem::take(&mut jit.resume) || self.jumped();
            }
        }
        self.jit = Some(jit);
        self.rest();
        extra - left + over
    }

    /// After a block that stopped where it stalled for VU0 (`stalled`): the
    /// stall counts as `step_within` counts it, and another block may go on
    /// from there.
    fn take_stall(&mut self, left: &mut u64, over: &mut u64, natural: &mut bool) {
        if self.stalled != 0 {
            let took = std::mem::take(&mut self.stalled);
            *over += took.saturating_sub(*left);
            *left = left.saturating_sub(took);
            *natural = true;
            self.resume = *left == 0;
        }
    }

    /// Runs an instruction with `left` cycles to go: those left after it.
    /// What it took beyond them (it costs more than one: `cost`) is added
    /// to `over`.
    fn step_within(&mut self, bus: &mut Bus, left: u64, over: &mut u64) -> u64 {
        let before = self.cycles;
        self.step(bus);
        let took = self.cycles - before;
        *over += took.saturating_sub(left);
        left.saturating_sub(took)
    }

    /// Runs the block at pc if it is compiled and fits in `left` cycles
    /// (compiling it if it is hot): the instructions it ran.
    fn run_block(&mut self, jit: &mut Jit, bus: &mut Bus, left: u64) -> Option<u32> {
        // In a delay slot, or after a DI (whose write lands after the
        // next instruction), or with ERL set (see `direct`): the
        // interpreter's.
        if self.delay_pending || self.pending_di || self.cop0.erl() {
            jit.stats.delay += 1;
            return None;
        }
        let va = self.pc;
        let pa = self.cop0.translate(va, false).ok()?;
        let entry = jit.blocks.entry(va).or_insert(Entry::Cold(0));
        match *entry {
            Entry::Interpreted => {
                jit.stats.kept += 1;
                jit.resume = true;
                return None;
            }
            Entry::Queued(ticket) => {
                jit.stats.queued += 1;
                jit.waited += 1;
                if jit.waited >= URGENT {
                    jit.waited = 0;
                    jit.compile_now(ticket);
                }
                return None;
            }
            Entry::Compiled { pa: at, len, func } if at == pa => {
                if u64::from(len) > left {
                    jit.stats.tail += 1;
                    return None;
                }
                jit.direct.follow(&mut self.cop0, bus);
                if self.waits.anchor() != Some(va) {
                    jit.slots[slot_of(va)] = Slot {
                        va,
                        mapping: self.cop0.mapping(),
                        func,
                        len,
                    };
                }
                let n = self.call_block(jit, bus, func, left);
                jit.stats.runs += 1;
                return Some(n);
            }
            // Compiled for another mapping: compile it again.
            Entry::Compiled { func, .. } => {
                *entry = Entry::Cold(HOT);
                jit.backend.release(func);
                let slot = &mut jit.slots[slot_of(va)];
                if slot.va == va {
                    *slot = Slot::default();
                }
            }
            Entry::Cold(n) if n + 1 < HOT || jit.this_frame >= MANY && n + 1 < HOTTER => {
                *entry = Entry::Cold(n + 1);
                jit.stats.cold += 1;
                return None;
            }
            // Hot, but enough compiled this frame: the next one.
            Entry::Cold(_) if jit.this_frame >= PER_FRAME => {
                jit.stats.cold += 1;
                return None;
            }
            Entry::Cold(_) => {}
        }
        // Hot: compile it.
        *entry = Entry::Interpreted;
        if !compilable(pa) {
            return None;
        }
        let page_end = (va | 0xFFF).wrapping_add(1);
        let count = (page_end.wrapping_sub(va) / 4).min(MAX_LEN as u32 + 1) as usize;
        let words: Vec<u32> = (0..count as u32).map(|k| bus.read32(pa + 4 * k)).collect();
        // Idle loops: NOPs from the branch's target to its delay slot.
        let mut idle = Vec::new();
        for (k, &w) in words.iter().enumerate() {
            let at = va.wrapping_add(4 * k as u32);
            if let Some(target) = idle_candidate(w, at) {
                let nops = (target..=at + 4)
                    .step_by(4)
                    .all(|a| a == at || matches!(self.cop0.translate(a, false), Ok(p) if bus.read32(p) == 0));
                if nops {
                    idle.push(at);
                }
            }
        }
        let places = Places {
            direct: jit.direct.address() as u32,
            codes: jit.direct.codes_address() as u32,
            lines: jit.direct.lines_address() as u32,
            slots: jit.backend.tail_calls().then_some(jit.slots.as_ptr() as u32),
            exact: jit.exact.0,
            exact_fpu: jit.exact.1,
            divider: jit.exact.2,
        };
        jit.this_frame += 1;
        let compiled = compile(&Source { va, words, idle }, jit.backend.exec_index(), places)?;
        let len = compiled.first;
        let compiled_words = compiled.words;
        jit.stats.native += u64::from(compiled.native);
        jit.stats.total += u64::from(compiled.words);
        // Interpreted until its module is ready; dropped if its code
        // changes meanwhile (its lines are watched from now on).
        let ticket = jit.next_ticket;
        jit.next_ticket += 1;
        jit.blocks.insert(va, Entry::Queued(ticket));
        jit.queue.push(Pending {
            va,
            pa,
            len,
            ticket,
            compiled,
        });
        if (pa as usize) < crate::bus::RAM_SIZE {
            let line = |a: u32| a / CODE_LINE as u32;
            for l in line(pa)..=line(pa + 4 * compiled_words - 1) {
                jit.lines.entry(l).or_default().push(va);
                let first = !bus.has_code(l / LINES);
                bus.watch_code(l);
                jit.direct.watch(l);
                if first {
                    jit.direct.code(&mut self.cop0, bus, l / LINES);
                }
            }
        }
        if jit.queue.len() >= BATCH {
            jit.flush();
        }
        None
    }

    /// Runs block `func`, and those it goes on with: the cycles they took.
    fn call_block(&mut self, jit: &mut Jit, bus: &mut Bus, func: u32, left: u64) -> u32 {
        // (`exec` gets it with a flag below.)
        self.block_left = left.min(1 << 20) as u32;
        // While looking for a wait, every jump comes back to `run` until
        // its anchor is known; then only those to the anchor, whose block
        // is kept out of the dispatch cache (`run_slice`).
        (self.chain, self.fence) = if self.waits.watching() && self.waits.anchor().is_none() {
            (NO_CHAIN, FENCED)
        } else {
            (self.cop0.mapping(), self.waits.anchor().unwrap_or(UNFENCED))
        };
        // Blocks end with a jump (`landed`), unless they say otherwise.
        (self.current_pc, self.in_delay) = (NOWHERE, true);
        let n = self.block_left - jit.backend.call(func, self, bus, self.block_left);
        self.catch_up(n);
        self.counted = 0;
        n
    }

    /// Counts the cycles blocks took up to `index` (from the call) that are
    /// not counted yet, as `step` would have (`cost`).
    fn catch_up(&mut self, index: u32) {
        let n = index - self.counted;
        self.cycles += u64::from(n);
        self.unticked += n;
        self.counted = index;
    }
}

pub mod helpers {
    use super::super::{Ee, NOWHERE, starts_vu0, waits_for_vu0};
    use super::LEFT_BIT;
    use crate::bus::Bus;

    /// Runs one instruction of a compiled block through the interpreter:
    /// `instr`, at `pc`; `flags`: bit 0, it is a delay slot; bits 1 to 8, the
    /// cycles the block takes from it on before it checks again that they
    /// are left; above (`LEFT_BIT`), how many are left from it on. The block
    /// has set pc and next_pc as `step` would have. Returns 1 when the block
    /// must stop there: an exception, a change of where the EE goes next, a
    /// poll of INTC_STAT found, or compiled code written (the rest of the
    /// slice then passes at once, from right after it, as with the
    /// interpreter).
    pub fn exec(ee: &mut Ee, bus: &mut Bus, instr: u32, pc: u32, flags: u32) -> u32 {
        let left = flags >> LEFT_BIT;
        ee.catch_up(ee.block_left - left);
        let (p, n) = (ee.pc, ee.next_pc);
        ee.current_pc = pc;
        ee.in_delay = flags & 1 != 0;
        ee.delay_pending = false;
        let apart = bus.vu0.apart;
        ee.vu0_stall = 0;
        ee.execute(instr, bus);
        let mut stop =
            ee.pc != p || ee.next_pc != n || ee.delay_pending || ee.polling || ee.pending_di || bus.code_written();
        // VU0 at work where the block's code takes it to be done
        // (`Gen::vu0_done`): one still paused after an instruction that
        // waits for it, or started by a store (VIF0).
        if bus.vu0.apart != 0 && !starts_vu0(instr) && (apart == 0 || instr >> 26 == 0x12 && waits_for_vu0(instr)) {
            stop = true;
        }
        // Stalled for VU0: those cycles (counted already) are the slice's.
        let stall = ee.vu0_stall;
        ee.charged = 0;
        if stall != 0 {
            if !stop && stall + u64::from(flags >> 1 & 0xFF) <= u64::from(left) {
                ee.charged = stall as u32;
                ee.counted += stall as u32;
            } else {
                ee.stalled = stall;
                stop = true;
            }
        }
        if !stop {
            // As `call_block` left them.
            (ee.current_pc, ee.in_delay) = (NOWHERE, true);
        }
        u32::from(stop)
    }
}
