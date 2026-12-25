//! The CPU's code compiled to WebAssembly at run time, block by block (see
//! `compile`), in browsers: the module that compiles them gives them to the
//! browser through a `Backend`, which puts them in the emulator's own
//! function table, and the CPU calls them from there. The WebAssembly
//! encoder (`wasm`) is shared with the PS2's EE.
//!
//! The interpreter stays the reference, and compiled blocks do exactly what
//! it would, cycle for cycle: they count each instruction's cycles as it
//! does (the instruction cache included), and stop where it would look at
//! anything outside the CPU: when the bus has 64 cycles pending (the
//! peripherals then catch up, and may raise an interrupt), and after any
//! instruction they leave to it that touches memory outside RAM and the
//! scratchpad, the coprocessor 0, or issues a load (see `helpers::exec`).
//! A block only starts where `step` would run its first instruction
//! plainly: not in a delay slot, with no load in flight, with no interrupt
//! to take. So a console runs the same with blocks compiled or not.

mod compile;
#[cfg(test)]
mod tests;
pub mod wasm;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::bus::{Bus, RAM_PAGE_BITS};
use crate::cpu::{Cpu, CpuBus};

pub use compile::{BusPlaces, Compiled, Layout, MAX_LEN, batch, compile};

/// A bus compiled code runs on: the PlayStation's, or the PS2's IOP's.
pub trait JitBus: CpuBus {
    /// The pending cycles count instructions, one each (the IOP: its time
    /// is counted so, see the PS2's `Ps2::run`), and loops are not
    /// fast-forwarded.
    const FLAT: bool = false;
    /// Where compiled code finds the pending cycles, the deadline, the
    /// scratchpad, RAM and its pages' write counts.
    fn places(&self) -> BusPlaces;
    fn pending(&self) -> u32;
    fn deadline(&self) -> u32;
    /// Flat: past this many, a run ends where a jump lands (`Cpu::landed`),
    /// the deadline at the latest.
    fn soft(&self) -> u32 {
        self.deadline()
    }
    /// RAM (`ram_mask` + 1 bytes).
    fn ram(&self) -> &[u8];
    /// RAM's pages' write counts (see `RAM_PAGE_BITS`).
    fn ram_writes(&self) -> &[u32];
}

impl JitBus for Bus {
    fn places(&self) -> BusPlaces {
        BusPlaces {
            pending: &self.pending as *const u32 as usize,
            deadline: &self.deadline as *const u32 as usize,
            soft: &self.deadline as *const u32 as usize,
            scratchpad: self.scratchpad.as_ptr() as usize,
            ram: self.ram.as_ptr() as usize,
            ram_mask: self.ram_mask(),
            ram_writes: self.ram_writes.as_ptr() as usize,
        }
    }
    fn pending(&self) -> u32 {
        self.pending
    }
    fn deadline(&self) -> u32 {
        self.deadline
    }
    fn ram(&self) -> &[u8] {
        &self.ram
    }
    fn ram_writes(&self) -> &[u32] {
        &self.ram_writes
    }
}

/// Runs a block this many times before compiling it.
const HOT: u32 = 2;

/// Blocks compiled together, in one module (see `Jit::flush`).
const BATCH: usize = 64;

/// Blocks compiled in a frame, at most: when a game loads much code at
/// once, the rest stay interpreted a few frames longer rather than one
/// frame taking long.
const PER_FRAME: u32 = 256;

/// What compiles modules and runs their function: the browser, through the
/// module running the emulator (where the little unsafe code calling into
/// compiled blocks, and back, lives).
pub trait Backend<B = Bus> {
    /// Starts compiling `module`, which exports `count` functions (`b0`,
    /// `b1`..., see `batch`), in the background: its number, which `ready`
    /// gives back with the functions.
    fn submit(&mut self, module: &[u8], count: usize) -> u32;

    /// The modules compiled since the last call: their numbers and their
    /// functions' handles, in order (`None`: it failed).
    fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)>;

    /// Runs function `func` (from `install`) on `cpu` and `bus`: returns
    /// the number of instructions it ran.
    fn call(&mut self, func: u32, cpu: &mut Cpu, bus: &mut B) -> u32;

    /// Function `func` will not be called again: its handle may be reused.
    fn release(&mut self, func: u32);

    /// The function-table index compiled blocks call for an instruction
    /// they leave to the interpreter: of type `(cpu: i32, bus: i32, instr:
    /// i32, pc: i32, flags: i32) -> i32`, doing what `helpers::exec` does.
    fn exec_index(&self) -> u32;

    /// Whether it takes WebAssembly's tail calls (blocks then go on in one
    /// another, on the IOP).
    fn tail_calls(&self) -> bool {
        false
    }
}

/// The blocks run last, by address (one a slot): what `Jit::call` looks at
/// first, and compiled code to go on in the next (`Emitter::chain`).
pub(crate) const SLOTS: usize = 1 << 12;
pub(crate) const SLOT_SHIFT: u32 = 5;
const _: () = assert!(size_of::<Slot>() == 1 << SLOT_SHIFT);

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Slot {
    /// Its first instruction's address (1: no block).
    pub pc: u32,
    pub func: u32,
    /// The addresses of its first and last pages' write counts, and what
    /// they were when its code was checked.
    pub counts: [u32; 2],
    pub writes: [u32; 2],
    _pad: [u32; 2],
}

const NO_SLOT: Slot = Slot {
    pc: 1,
    func: 0,
    counts: [0; 2],
    writes: [0; 2],
    _pad: [0; 2],
};

fn slot_of(pc: u32) -> usize {
    pc as usize >> 2 & (SLOTS - 1)
}

enum Entry {
    /// Run this many times by the interpreter so far.
    Cold(u32),
    /// Compiled: its function, its code (to check it is still there: RAM
    /// may have been rewritten, by the CPU or DMA) and the write counts of
    /// its first and last pages when it was last checked (it is compared
    /// again only when they changed), and whether the instruction cache
    /// was on (as its timing assumes).
    Compiled {
        func: u32,
        pa: u32,
        code: Vec<u8>,
        writes: [u32; 2],
        icache: bool,
    },
    /// Compiled, waiting for its batch's module (interpreted meanwhile).
    Queued,
    /// Left to the interpreter (nothing to compile there).
    Interpreted,
}

/// A block compiled, waiting for its batch's module: what its entry will
/// hold (see `Entry::Compiled`).
struct Pending {
    pc: u32,
    compiled: Compiled,
    pa: u32,
    code: Vec<u8>,
    writes: [u32; 2],
    icache: bool,
}

/// Counters, for diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub compiled: u64,
    pub failed: u64,
    /// Blocks dropped: their code changed.
    pub invalidated: u64,
    /// Blocks run, and the instructions they ran (with tail calls, not
    /// flat: entered, and the last of each chain's).
    pub runs: u64,
    pub in_blocks: u64,
    /// Of the instructions compiled, those compiled to WebAssembly (the
    /// others call the interpreter).
    pub native: u64,
    pub total: u64,
}

/// Hashes the blocks' addresses: a multiplication (the default hasher's
/// cost showed in profiles: a lookup per block run).
#[derive(Default)]
struct PcHasher(u64);

impl Hasher for PcHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8 | u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }

    fn write_u32(&mut self, pc: u32) {
        self.0 = u64::from(pc).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

pub struct Jit<B: JitBus = Bus> {
    backend: Box<dyn Backend<B>>,
    /// By the address of their first instruction.
    blocks: HashMap<u32, Entry, BuildHasherDefault<PcHasher>>,
    /// Blocks compiled, for the next module.
    queue: Vec<Pending>,
    /// Modules being compiled (in the background), by number: their blocks.
    compiling: HashMap<u32, Vec<Pending>>,
    /// Blocks compiled this frame (see `PER_FRAME`).
    this_frame: u32,
    /// Whether code starts at the CPU's pc by itself (a jump came there, or
    /// a block ended), not because a time slice ended amid a block: only
    /// there are blocks compiled (else as many as there are places to stop
    /// at; see the EE's `jit`). The caller clears it when it steps on.
    pub natural: bool,
    /// Where blocks find one another: `call` first, and compiled code to
    /// go on in the next (with tail calls).
    slots: Box<[Slot]>,
    /// The instruction cache's state the blocks in `slots` were compiled
    /// for (not flat: they count its cycles; cleared when it changes).
    slots_icache: bool,
    /// Where compiled code stops, its block not run (`set_stop`).
    stop: Option<u32>,
    pub stats: Stats,
}

impl<B: JitBus> Jit<B> {
    pub fn new(backend: Box<dyn Backend<B>>) -> Self {
        Self {
            backend,
            blocks: HashMap::default(),
            queue: Vec::new(),
            compiling: HashMap::new(),
            this_frame: 0,
            natural: true,
            slots: vec![NO_SLOT; SLOTS].into_boxed_slice(),
            slots_icache: false,
            stop: None,
            stats: Stats::default(),
        }
    }

    /// Compiled code stops at `pc` (a block's first instruction), the CPU
    /// left there for its caller to look at (the PS2's IOP: whether it
    /// waits there, see its `iop_wait`); `None`: nowhere.
    pub fn set_stop(&mut self, pc: Option<u32>) {
        if self.stop == pc {
            return;
        }
        self.stop = pc;
        if let Some(pc) = pc {
            let slot = &mut self.slots[slot_of(pc)];
            if slot.pc == pc {
                *slot = NO_SLOT;
            }
        }
    }

    /// Forgets every block (the machine was reset or restored: its memory
    /// is elsewhere now).
    pub fn clear(&mut self) {
        self.queue.clear();
        // Their functions, once ready, are released (`take_ready`).
        self.compiling.clear();
        self.slots.fill(NO_SLOT);
        for (_, entry) in self.blocks.drain() {
            if let Entry::Compiled { func, .. } = entry {
                self.backend.release(func);
            }
        }
    }

    /// Runs the block at the CPU's pc, if there is one it may start
    /// (compiling it when it is hot): whether it ran. Its cycles are in
    /// `bus.pending` then, as `step`'s would be. (Inlined where it is
    /// called: the PS2's IOP has two ways to `run_chained`.)
    #[inline(always)]
    pub fn run(&mut self, cpu: &mut Cpu, bus: &mut B) -> bool {
        let Some(cause) = cpu.plain_start(bus.irq_active()) else {
            return false;
        };
        let pc = cpu.pc;
        if let Some(ran) = self.call(cpu, bus, pc, cause) {
            return ran;
        }
        if !self.natural {
            return false;
        }
        let entry = self.blocks.entry(pc).or_insert(Entry::Cold(0));
        match entry {
            Entry::Interpreted | Entry::Queued | Entry::Compiled { .. } => return false,
            Entry::Cold(n) if *n + 1 < HOT => {
                *n += 1;
                return false;
            }
            // Hot, but enough compiled this frame: the next one.
            Entry::Cold(_) if self.this_frame >= PER_FRAME => return false,
            Entry::Cold(_) => {}
        }
        // Hot: compile it (it runs once its batch is installed).
        *entry = Entry::Interpreted;
        self.this_frame += 1;
        let pa = pc & 0x1fff_ffff;
        let ram = (pa as usize) < 0x0080_0000;
        let bios = (0x1fc0_0000..0x1fc8_0000).contains(&pa);
        if !ram && !bios {
            return false;
        }
        // Up to the end of RAM or the BIOS.
        let end = if ram { 0x0080_0000 } else { 0x1fc8_0000 };
        let count = ((end - pa) / 4).min(MAX_LEN as u32 + 1);
        let words: Vec<u32> = (0..count).map(|k| bus.fetch(pc.wrapping_add(4 * k))).collect();
        let mut layout = Layout::new(cpu, bus);
        if self.backend.tail_calls() {
            layout.slots = Some(self.slots.as_ptr() as usize as u32);
        }
        let icache = bus.icache_enabled();
        let ram_mask = bus.places().ram_mask;
        let ram_range = ram.then(|| {
            let start = pa & ram_mask;
            (start, start + 4 * words.len() as u32)
        });
        let Some(compiled) = compile(pc, &words, icache, ram_range, self.backend.exec_index(), &layout) else {
            return false;
        };
        self.stats.native += u64::from(compiled.native);
        self.stats.total += u64::from(compiled.len);
        // The code it was compiled from, as it must still be (RAM only:
        // the BIOS does not change).
        let pa = if ram { pa & ram_mask } else { u32::MAX };
        let code = if ram {
            code_at(bus, pa, 4 * compiled.len as usize)
                .map(<[u8]>::to_vec)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let writes = page_writes(bus, pa, code.len());
        self.blocks.insert(pc, Entry::Queued);
        self.queue.push(Pending {
            pc,
            compiled,
            pa,
            code,
            writes,
            icache,
        });
        if self.queue.len() >= BATCH {
            self.flush();
        }
        false
    }

    /// Runs blocks as `run`, then the compiled ones after them, while
    /// nothing else would run between them: the pending cycles are short
    /// of the deadline, `more` says so (the PlayStation: the frame is not
    /// over), and each may start. The same as returning after each block,
    /// without the way through the caller's loop.
    pub fn run_chained(&mut self, cpu: &mut Cpu, bus: &mut B, more: impl Fn(&B) -> bool) -> bool {
        if !self.run(cpu, bus) {
            return false;
        }
        let ended = |cpu: &Cpu, bus: &B| B::FLAT && bus.pending() >= bus.soft() && cpu.landed();
        while bus.pending() < bus.deadline() && !ended(cpu, bus) && more(bus) {
            let Some(cause) = cpu.plain_start(bus.irq_active()) else {
                break;
            };
            if self.call(cpu, bus, cpu.pc, cause) != Some(true) {
                break;
            }
        }
        // (A block leaves before a segment that does not fit; where a jump
        // landed, a block starts.)
        self.natural =
            !B::FLAT || cpu.landed() || bus.deadline().saturating_sub(bus.pending()) > compile::SEGMENT as u32;
        true
    }

    /// Runs the compiled block at `pc`, if its code is still there and it
    /// may run (`cause`: the CPU's, see `Cpu::plain_start`): whether it
    /// ran; `None`: no block compiled there.
    fn call(&mut self, cpu: &mut Cpu, bus: &mut B, pc: u32, cause: u32) -> Option<bool> {
        if self.stop == Some(pc) {
            return None;
        }
        if !B::FLAT && bus.icache_enabled() != self.slots_icache {
            self.slots.fill(NO_SLOT);
            self.slots_icache = bus.icache_enabled();
        }
        let slot = self.slots[slot_of(pc)];
        if slot.pc == pc {
            let first = bus.places().ram_writes as u32;
            let count = |at: u32| bus.ram_writes()[(at - first) as usize / 4];
            if slot.counts.map(count) == slot.writes {
                cpu.set_cause(cause);
                if B::FLAT {
                    return Some(self.enter(cpu, bus, slot.func));
                }
                return Some(self.counted(cpu, bus, slot.func));
            }
        }
        let entry = self.blocks.get_mut(&pc)?;
        let Entry::Compiled {
            func,
            pa,
            code,
            writes,
            icache,
        } = entry
        else {
            return None;
        };
        let now = page_writes(bus, *pa, code.len());
        if now != *writes {
            if code_at(bus, *pa, code.len()) != Some(&code[..]) {
                self.backend.release(*func);
                *entry = Entry::Cold(0);
                let slot = &mut self.slots[slot_of(pc)];
                if slot.pc == pc {
                    *slot = NO_SLOT;
                }
                self.stats.invalidated += 1;
                return Some(false);
            }
            *writes = now;
        }
        if *icache != bus.icache_enabled() {
            return Some(false);
        }
        let func = *func;
        cpu.set_cause(cause);
        // (Not flat: the cache's state is the slots', checked above.)
        if *pa != u32::MAX && !code.is_empty() {
            let places = bus.places();
            let count = |at: u32| places.ram_writes as u32 + (at & places.ram_mask) / (1 << RAM_PAGE_BITS) * 4;
            self.slots[slot_of(pc)] = Slot {
                pc,
                func,
                counts: [count(*pa), count(*pa + code.len() as u32 - 1)],
                writes: now,
                ..NO_SLOT
            };
        }
        if B::FLAT {
            return Some(self.enter(cpu, bus, func));
        }
        Some(self.counted(cpu, bus, func))
    }

    /// Not flat: runs the block `func` (and those it goes on in): whether
    /// it ran. None run: the deadline may come within the last (see
    /// `compile`), the interpreter runs it.
    fn counted(&mut self, cpu: &mut Cpu, bus: &mut B, func: u32) -> bool {
        let n = self.backend.call(func, cpu, bus);
        if n == 0 {
            return false;
        }
        self.stats.runs += 1;
        self.stats.in_blocks += u64::from(n);
        true
    }

    /// Flat: runs the block `func`, and those it goes on in: whether any
    /// instruction ran (each is a pending cycle).
    fn enter(&mut self, cpu: &mut Cpu, bus: &mut B, func: u32) -> bool {
        let before = bus.pending();
        self.backend.call(func, cpu, bus);
        let n = bus.pending().wrapping_sub(before);
        self.stats.runs += 1;
        self.stats.in_blocks += u64::from(n);
        n != 0
    }

    /// Puts the modules compiled since in use, then sends the blocks
    /// compiled since to the browser, in one module: a browser's costs are
    /// per module (Firefox's growing with their number, up to a limit of
    /// about 16000), not per function. It compiles it in the background:
    /// the blocks stay interpreted until it is ready (they run the same
    /// either way). Called when a batch is full, and at the end of each
    /// frame (`end_frame`).
    pub fn flush(&mut self) {
        self.take_ready();
        if self.queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut self.queue);
        let codes: Vec<_> = queue.iter().map(|p| &p.compiled.code).collect();
        let module = batch(&codes);
        let number = self.backend.submit(&module, queue.len());
        self.compiling.insert(number, queue);
    }

    /// At the end of a frame: the blocks compiled in it go to the browser,
    /// and the next frame may compile `PER_FRAME` more.
    pub fn end_frame(&mut self) {
        self.flush();
        self.this_frame = 0;
    }

    /// The modules compiled since: their blocks run compiled from now on
    /// (their code is checked against RAM's first, as always).
    fn take_ready(&mut self) {
        for (number, funcs) in self.backend.ready() {
            let Some(queue) = self.compiling.remove(&number) else {
                // From before `clear`: not needed.
                for func in funcs.into_iter().flatten() {
                    self.backend.release(func);
                }
                continue;
            };
            let Some(funcs) = funcs.filter(|f| f.len() == queue.len()) else {
                self.stats.failed += queue.len() as u64;
                for p in &queue {
                    self.blocks.insert(p.pc, Entry::Interpreted);
                }
                continue;
            };
            self.stats.compiled += queue.len() as u64;
            for (p, func) in queue.into_iter().zip(funcs) {
                self.blocks.insert(
                    p.pc,
                    Entry::Compiled {
                        func,
                        pa: p.pa,
                        code: p.code,
                        writes: p.writes,
                        icache: p.icache,
                    },
                );
            }
        }
    }
}

/// The write counts of the first and last RAM pages of `len` bytes at `pa`
/// (`u32::MAX`: not RAM: none).
fn page_writes<B: JitBus>(bus: &B, pa: u32, len: usize) -> [u32; 2] {
    if pa == u32::MAX || len == 0 {
        return [0; 2];
    }
    let first = pa as usize >> RAM_PAGE_BITS;
    let last = ((pa as usize + len - 1) & bus.places().ram_mask as usize) >> RAM_PAGE_BITS;
    [bus.ram_writes()[first], bus.ram_writes()[last]]
}

/// RAM's bytes at `pa` (`u32::MAX`: not RAM: nothing to check).
fn code_at<B: JitBus>(bus: &B, pa: u32, len: usize) -> Option<&[u8]> {
    if pa == u32::MAX {
        return Some(&[]);
    }
    bus.ram().get(pa as usize..pa as usize + len)
}

pub mod helpers {
    use crate::bus::Bus;
    use crate::cpu::Cpu;
    use crate::cpu::CpuBus;

    /// Runs one instruction of a compiled block through the interpreter, as
    /// `step` would (with the fetch's extra cycles the block worked out):
    /// `instr`, at `pc`; `flags`: bit 0, a taken branch's delay slot; above,
    /// the fetch's extra cycles. The block has set the CPU's pc, next pc,
    /// branch flag, pending load and cycles as `step` would find them.
    /// Returns the instruction's cycles (`CYCLES_MASK`), with bit 31 set
    /// when the block must stop after it: an exception, a load issued, or
    /// anything beyond the CPU (memory other than through the fast paths,
    /// coprocessor 0); and `ONLY_LOAD` when it issued a load and did
    /// nothing else that matters to the block (not in a delay slot, no
    /// exception, no interrupt to take): the block may take the load over
    /// and go on.
    pub fn exec(cpu: &mut Cpu, bus: &mut Bus, instr: u32, pc: u32, flags: u32) -> u32 {
        // LWC2 and SWC2 (see `Class::Gte`): plain in RAM or the scratchpad.
        let memory = matches!(instr >> 26, 0x32 | 0x3a) && {
            let addr = cpu
                .reg(((instr >> 21) & 0x1f) as usize)
                .wrapping_add(instr as i16 as u32)
                & 0x1fff_ffff;
            addr < 0x0080_0000 || addr & !0x3ff == 0x1f80_0000
        };
        let (cycles, plain) = cpu.step_compiled(bus, instr, pc, flags & 1 != 0, flags >> 1);
        let stop = !plain || !(pure(instr) || memory && cpu.plain_start(bus.irq_active()).is_some());
        let only_load =
            !plain && flags & 1 == 0 && cpu.pc == pc.wrapping_add(4) && cpu.plain_but_load(bus.irq_active());
        cycles | (u32::from(stop) << 31) | if only_load { ONLY_LOAD } else { 0 }
    }

    /// The bits of `exec`'s result counting cycles.
    pub const CYCLES_MASK: i32 = 0x3fff_ffff;
    /// `exec`'s bit for an instruction that only issued a load.
    pub const ONLY_LOAD: u32 = 1 << 30;

    /// Instructions that only change the CPU's (and the GTE's) registers:
    /// a block may go on after them.
    pub fn pure(i: u32) -> bool {
        let op = i >> 26;
        let rs = (i >> 21) & 0x1f;
        match op {
            0x00 => matches!(i & 0x3f, 0x10..=0x1b | 0x20 | 0x22),
            0x08 => true,
            // GTE commands, MTC2, CTC2.
            0x12 => rs & 0x10 != 0 || rs == 0x04 || rs == 0x06,
            _ => false,
        }
    }
}
