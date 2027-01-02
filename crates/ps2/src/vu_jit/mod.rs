//! The VUs' microprograms compiled to WebAssembly, in browsers (see `compile`):
//! the module running the emulator installs them through a `VuBackend`, as
//! it does the EE's blocks, and `Vu::run` calls them.
//!
//! A program is compiled from its start address when it runs the second
//! time, and kept with the instructions it was compiled from: games upload
//! their microcode again and again (VIF's MPG), the same each time, and a
//! program is checked against micro memory only after it was written to.
//! The interpreter stays the reference: compiled programs do what it does,
//! instruction by instruction, and leave it the rare cases.

mod compile;
pub mod fuzz;
#[cfg(test)]
mod tests;

pub use compile::{Compiled, compile};
pub(crate) use compile::{MACRO_I32_LOCALS, MACRO_V128_LOCALS, V128_TYPE, macro_lower, macro_upper};

use compile::sticky_flags;

use crate::gif::Gif;
use crate::gs::Gs;
use crate::vu::{MAX_STEPS, Vu};

/// Runs a program before compiling it this many times.
const HOT: u32 = 2;
/// Versions of a program kept (games upload one renderer's microcode after
/// another to the same addresses, every frame: Jak and Daxter more than
/// a dozen).
const VERSIONS: usize = 64;
/// `Program::generation` of one not checked against micro memory yet.
const UNCHECKED: u64 = u64::MAX;
/// Times a paused program goes on without coming to a block compiled,
/// before one is compiled where it is.
const LOST: u32 = 16;
/// Runs of a program that work out sticky flags set already, before one is
/// compiled that does not.
const WASTED: u32 = 64;

/// What compiles modules and runs their function: the browser, through the
/// module running the emulator.
pub trait VuBackend {
    /// Compiles `module` (which exports its function as "block") and
    /// returns a handle to it, or `None` if that failed.
    fn install(&mut self, module: &[u8]) -> Option<u32>;

    /// As `install`, but in the background, when this backend can: the
    /// module's number, which `installed` gives back with its handle. None:
    /// it cannot.
    fn install_later(&mut self, _module: &[u8]) -> Option<u32> {
        None
    }

    /// `install_later`'s modules compiled since the last call.
    fn installed(&mut self) -> Vec<(u32, Option<u32>)> {
        Vec::new()
    }

    /// Function `func` will not be called again.
    fn release(&mut self, func: u32);

    /// Runs program `func` on `vu` (its XGKICKs feeding `gif` and `gs`):
    /// 0 when it ended, 1 when it stopped for the interpreter, `SPUN` when
    /// VU0 waits for the EE (`Ran::Spun`).
    fn call(&mut self, func: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> u32;

    /// The function-table index of the function compiled programs call for
    /// the lower instructions they leave to the interpreter: of type
    /// `(vu: i32, gif: i32, gs: i32, instr: i32, pc: i32) -> ()`, doing what
    /// `helpers::lower` does.
    fn helper_index(&self) -> u32;

    /// The function-table index of the function compiled programs call for
    /// DIV's, SQRT's and RSQRT's result: of type `(op: i32, s: i32, t: i32)
    /// -> i32`, doing what `helpers::quotient` does.
    fn quotient_index(&self) -> u32;
}

/// How a compiled program's run went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ran {
    /// It ended (`vu.run_n` instructions).
    Ended,
    /// It stopped at `vu.pc`, after `vu.run_n` instructions: the
    /// interpreter goes on.
    Stopped,
    /// VU0's waits for the EE in a loop that changes nothing (`vu::spins`),
    /// at `vu.pc`: it pauses.
    Spun,
}

/// PCs, a bit each: where a program goes on compiled, after a pause (VU0's)
/// or a stop.
pub type Pcs = [u64; 32];

pub fn holds(pcs: &Pcs, pc: u32) -> bool {
    pcs.get(pc as usize / 64).is_some_and(|w| w >> (pc % 64) & 1 != 0)
}

struct Program {
    func: u32,
    /// The instructions compiled: (PC, word).
    words: Vec<(u32, u64)>,
    /// The PCs its blocks start at; and the ones it was compiled with,
    /// besides its start (where jumps through registers went).
    starts: Vec<u32>,
    entries: Vec<u32>,
    /// `starts`, for a program to go on at (`VuJit::places`).
    pcs: Pcs,
    /// The micro memory generation it was last found the same at.
    generation: u64,
    /// It runs only with these sticky flags set (`compile`'s `sticky`);
    /// whether it may clear them; its runs with more set (`WASTED`).
    sticky: u32,
    clears: bool,
    wasted: u32,
}

impl Program {
    fn new(c: Compiled, entries: Vec<u32>, generation: u64) -> (Self, Vec<u8>) {
        let program = Self {
            func: 0,
            words: c.words,
            pcs: pcs(&c.starts),
            starts: c.starts,
            entries,
            generation,
            sticky: c.sticky,
            clears: c.clears,
            wasted: 0,
        };
        (program, c.module)
    }

    /// Whether it may run with the sticky flags `set`.
    fn fits(&self, set: u32) -> bool {
        self.sticky & !set == 0
    }

    /// Whether micro memory has the instructions it was compiled from.
    fn is_in(&self, micro: &[u8]) -> bool {
        self.words.iter().all(|&(at, w)| word(micro, at) == w)
    }
}

/// Entries a program is recompiled with, at most: jump tables have more
/// than 16 (Midnight Club 3's VU1 renderer: past 16, two of its targets
/// stopped it for the interpreter, which ran the rest, 2.5% of VU1's time).
const ENTRIES: usize = 64;

/// Places jumps went to kept for a program's versions (`Start::jumps`).
const JUMPS: usize = 128;

/// A program compiling in the background (`VuBackend::install_later`): the
/// interpreter runs it meanwhile, or the version it replaces.
struct Coming {
    number: u32,
    start: u32,
    /// Its function: that of the version it replaces, if any.
    program: Program,
    replaces: bool,
}

#[derive(Default)]
struct Start {
    runs: u32,
    programs: Vec<Program>,
    /// VU1's: where jumps through registers stopped its versions, and the
    /// instructions there (`known`).
    jumps: Vec<(u32, u64)>,
}

impl Start {
    /// Adds to `entries` the places jumps went to in any version, as long as
    /// micro memory has the same instruction there: a version finds out in
    /// one go what the others did, and what stopped it while it compiled.
    fn known(&self, entries: &mut Vec<u32>, micro: &[u8]) {
        for &(at, w) in &self.jumps {
            if entries.len() < ENTRIES && !entries.contains(&at) && word(micro, at) == w {
                entries.push(at);
            }
        }
    }
}

/// Counters, for diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub compiled: u64,
    pub failed: u64,
    /// Programs run compiled, and those that stopped for the interpreter.
    pub runs: u64,
    pub stopped: u64,
    /// Instructions run compiled.
    pub instructions: u64,
    /// Programs run by the interpreter (not compiled yet, or changed).
    pub interpreted: u64,
}

pub struct VuJit {
    backend: Box<dyn VuBackend>,
    /// By start PC (at most 2048: VU0's are called thousands of times a
    /// frame).
    starts: Vec<Start>,
    /// The `Vu::exact_adds` and `Vu::exact_divider` its programs were
    /// compiled for.
    exact: (bool, bool),
    /// See `LOST`.
    lost: u32,
    coming: Vec<Coming>,
    pub stats: Stats,
}

impl VuJit {
    pub fn new(backend: Box<dyn VuBackend>) -> Self {
        Self {
            backend,
            starts: Vec::new(),
            exact: (false, false),
            lost: 0,
            coming: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// Puts the programs compiled in the background in place.
    fn arrived(&mut self) {
        for (number, func) in self.backend.installed() {
            let Some(k) = self.coming.iter().position(|c| c.number == number) else {
                // Another game's.
                if let Some(func) = func {
                    self.backend.release(func);
                }
                continue;
            };
            let Coming {
                start,
                mut program,
                replaces,
                ..
            } = self.coming.swap_remove(k);
            let Some(func) = func else {
                self.stats.failed += 1;
                continue;
            };
            let old = std::mem::replace(&mut program.func, func);
            let programs = &mut start_at(&mut self.starts, start).programs;
            if replaces && let Some(p) = programs.iter_mut().find(|p| p.func == old) {
                *p = program;
                self.stats.compiled += 1;
                self.backend.release(old);
            } else {
                self.insert(start, program);
            }
        }
    }

    /// Adds a version of the program from `start`, compiled, in the place
    /// of the one least recently run when there are many.
    fn insert(&mut self, start: u32, program: Program) {
        self.stats.compiled += 1;
        let start = start_at(&mut self.starts, start);
        if start.programs.len() >= VERSIONS
            && let Some(old) = start.programs.pop()
        {
            self.backend.release(old.func);
        }
        start.programs.insert(0, program);
    }

    /// The program from `pc` as micro memory has it now, if it is compiled:
    /// put first of its versions (it is checked first next time).
    fn find(&mut self, pc: u32, vu: &Vu) -> bool {
        if (vu.exact_adds, vu.exact_divider) != self.exact {
            // Another game: its programs compiled again.
            for start in self.starts.drain(..) {
                for p in start.programs {
                    self.backend.release(p.func);
                }
            }
            self.coming.clear();
            self.exact = (vu.exact_adds, vu.exact_divider);
        }
        if !self.coming.is_empty() {
            self.arrived();
        }
        let generation = vu.micro_gen;
        let set = sticky_flags(vu.status);
        let Some(start) = self.starts.get_mut(pc as usize) else {
            return false;
        };
        let found = start.programs.iter_mut().position(|p| {
            if !p.fits(set) {
                return false;
            }
            if p.generation == generation {
                return true;
            }
            let same = p.is_in(&vu.micro);
            if same {
                p.generation = generation;
            }
            same
        });
        if let Some(k) = found
            && k != 0
        {
            let p = start.programs.remove(k);
            start.programs.insert(0, p);
        }
        found.is_some()
    }

    /// Where a program paused or stopped (`vu.start`'s) may go on compiled: the
    /// PCs of its blocks (None: it is not compiled).
    pub(crate) fn places(&mut self, start: u32, vu: &Vu) -> Option<Pcs> {
        self.find(start, vu)
            .then(|| self.starts[start as usize].programs[0].pcs)
    }

    /// VU0's paused program went on without coming to a block (compiled,
    /// or its start not known: a state loaded): now and then, one is
    /// compiled from where it is. Whether one was: that is its start then.
    pub(crate) fn lost(&mut self, vu: &Vu) -> bool {
        self.lost += 1;
        if self.lost < LOST {
            return false;
        }
        self.lost = 0;
        !self.find(vu.pc, vu) && self.compile(vu.pc, vu, Vec::new())
    }

    /// Whether the program from `pc` can be called as it is, `find` and
    /// `spare_flags` having nothing to do for it: its first version is the
    /// one, found in micro memory as it is now.
    #[inline]
    pub(crate) fn ready(&self, pc: u32, vu: &Vu) -> bool {
        let set = sticky_flags(vu.status);
        self.coming.is_empty()
            && self.exact == (vu.exact_adds, vu.exact_divider)
            && self
                .starts
                .get(pc as usize)
                .and_then(|s| s.programs.first())
                .is_some_and(|p| p.generation == vu.micro_gen && (p.sticky == set || p.clears && p.fits(set)))
    }

    /// Runs the program from `start`, found (`find`), at `vu.pc`: from its
    /// instruction `vu.run_n`, to `vu.run_limit` at most.
    pub(crate) fn call(&mut self, start: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> Ran {
        self.spare_flags(start, vu);
        self.call_ready(start, vu, gif, gs)
    }

    /// `call`, for a program that is `ready`.
    #[inline]
    pub(crate) fn call_ready(&mut self, start: u32, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> Ran {
        self.lost = 0;
        let from = vu.run_n;
        let func = self.starts[start as usize].programs[0].func;
        let ran = self.backend.call(func, vu, gif, gs);
        let n = u64::from(vu.run_n - from);
        vu.steps += n;
        self.stats.runs += 1;
        self.stats.instructions += n;
        if ran == 0 {
            return Ran::Ended;
        }
        if ran == compile::SPUN as u32 {
            return Ran::Spun;
        }
        self.stopped(start, vu);
        Ran::Stopped
    }

    /// The program from `start` stopped for the interpreter at `vu.pc`.
    #[inline(never)]
    fn stopped(&mut self, start: u32, vu: &Vu) {
        let programs = &mut self.starts[start as usize].programs;
        self.stats.stopped += 1;
        // Stopped where no block starts (a jump through a register,
        // to a PC found at run time): compiled again with a block
        // there, for the next run.
        let at = vu.pc;
        let set = sticky_flags(vu.status);
        if !programs[0].starts.contains(&at)
            && let Some(k) = programs
                .iter()
                .position(|p| p.fits(set) && p.starts.contains(&at) && p.is_in(&vu.micro))
        {
            // Another version has it: that one, next time. (A game changing
            // some of its microcode in the middle of a frame, back at the
            // next one's start: the program compiled before the change, with
            // nothing of what changes, went on after it, was compiled again
            // with what changed, so fitted no more the next frame, and was
            // compiled from nothing, a jump at a time: 30 times a frame in
            // True Crime.)
            let mut p = programs.remove(k);
            p.generation = vu.micro_gen;
            programs.insert(0, p);
            return;
        }
        self.learn(start, at, vu);
    }

    /// The program from `start` (its first version, as micro memory has it)
    /// has no block at `at`, where it goes: compiled again with one, for the
    /// next run.
    pub(crate) fn learn(&mut self, start: u32, at: u32, vu: &Vu) {
        let programs = &self.starts[start as usize].programs;
        if !vu.is_vu0() && !programs[0].starts.contains(&at) {
            let jumps = &mut self.starts[start as usize].jumps;
            let jump = (at, word(&vu.micro, at));
            if !jumps.contains(&jump) {
                // (The latest: a game's other microcode had the others.)
                if jumps.len() >= JUMPS {
                    jumps.pop();
                }
                jumps.insert(0, jump);
            }
        }
        let programs = &self.starts[start as usize].programs;
        let p = &programs[0];
        if !p.starts.contains(&at)
            && p.entries.len() < ENTRIES
            // (Not while its next version compiles.)
            && !self.coming.iter().any(|c| c.replaces && c.program.func == p.func)
        {
            let mut entries = p.entries.clone();
            entries.push(at);
            self.starts[start as usize].known(&mut entries, &vu.micro);
            let qwords = (vu.data.len() / 16) as u32;
            if let Some(c) = compile(
                &vu.micro,
                start,
                &entries,
                qwords,
                [self.backend.helper_index(), self.backend.quotient_index()],
                self.exact.0,
                self.exact.1,
                p.sticky,
            ) {
                let (mut program, module) = Program::new(c, entries, vu.micro_gen);
                program.func = p.func;
                if !vu.is_vu0()
                    && let Some(number) = self.backend.install_later(&module)
                {
                    program.generation = UNCHECKED;
                    self.coming.push(Coming {
                        number,
                        start,
                        program,
                        replaces: true,
                    });
                } else if let Some(func) = self.backend.install(&module) {
                    self.stats.compiled += 1;
                    let old = std::mem::replace(&mut program.func, func);
                    self.starts[start as usize].programs[0] = program;
                    self.backend.release(old);
                }
            }
        }
    }

    /// Runs the program at `vu.pc` compiled, if it is (compiling it when
    /// it is hot): None when the interpreter runs it.
    pub fn run(&mut self, vu: &mut Vu, gif: &mut Gif, gs: &mut Gs) -> Option<Ran> {
        let pc = vu.pc;
        if self.find(pc, vu) {
            (vu.run_n, vu.run_limit) = (0, MAX_STEPS as u32);
            return Some(self.call(pc, vu, gif, gs));
        }
        self.stats.interpreted += 1;
        let start = start_at(&mut self.starts, pc);
        start.runs += 1;
        if start.runs < HOT {
            return None;
        }
        start.runs = 0;
        // It runs compiled the next time.
        let mut entries = Vec::new();
        start.known(&mut entries, &vu.micro);
        self.compile(pc, vu, entries);
        None
    }

    /// The program from `start` (its first version, about to run) works out
    /// sticky flags that are set already: after some runs, the version that
    /// does not goes first, compiled if there is none.
    fn spare_flags(&mut self, start: u32, vu: &Vu) {
        let set = sticky_flags(vu.status);
        let programs = &mut self.starts[start as usize].programs;
        let p = &mut programs[0];
        if p.clears || p.sticky == set {
            return;
        }
        p.wasted += 1;
        if p.wasted < WASTED {
            return;
        }
        p.wasted = 0;
        // (With the same places to start at: VU0's goes on in the middle.)
        let (entries, starts) = (p.entries.clone(), p.starts.clone());
        let better = programs
            .iter()
            .position(|q| q.sticky == set && q.starts == starts && q.is_in(&vu.micro));
        if let Some(k) = better {
            let mut p = programs.remove(k);
            p.generation = vu.micro_gen;
            programs.insert(0, p);
        } else {
            self.compile(start, vu, entries);
        }
    }

    /// Compiles the program at `pc` (`entries`: more places it starts at),
    /// for the sticky flags set now: whether it could.
    fn compile(&mut self, pc: u32, vu: &Vu, entries: Vec<u32>) -> bool {
        if self
            .coming
            .iter()
            .any(|c| c.start == pc && !c.replaces && c.program.is_in(&vu.micro))
        {
            return false;
        }
        let qwords = (vu.data.len() / 16) as u32;
        let Some(c) = compile(
            &vu.micro,
            pc,
            &entries,
            qwords,
            [self.backend.helper_index(), self.backend.quotient_index()],
            self.exact.0,
            self.exact.1,
            sticky_flags(vu.status),
        ) else {
            self.stats.failed += 1;
            return false;
        };
        let (mut program, module) = Program::new(c, entries, vu.micro_gen);
        // (VU0's at once: where it pauses depends on what is compiled.)
        if !vu.is_vu0()
            && let Some(number) = self.backend.install_later(&module)
        {
            program.generation = UNCHECKED;
            self.coming.push(Coming {
                number,
                start: pc,
                program,
                replaces: false,
            });
            return false;
        }
        let Some(func) = self.backend.install(&module) else {
            self.stats.failed += 1;
            return false;
        };
        program.func = func;
        self.insert(pc, program);
        true
    }
}

fn start_at(starts: &mut Vec<Start>, pc: u32) -> &mut Start {
    let at = pc as usize;
    if at >= starts.len() {
        starts.resize_with(at + 1, Start::default);
    }
    &mut starts[at]
}

fn pcs(starts: &[u32]) -> Pcs {
    let mut out = Pcs::default();
    for &pc in starts {
        if let Some(w) = out.get_mut(pc as usize / 64) {
            *w |= 1 << (pc % 64);
        }
    }
    out
}

fn word(micro: &[u8], pc: u32) -> u64 {
    let at = pc as usize * 8;
    micro
        .get(at..at + 8)
        .map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap_or_default()))
}

pub mod helpers {
    use crate::ee::fpu;
    use crate::gif::Gif;
    use crate::gs::Gs;
    use crate::vu::Vu;

    /// Runs a lower instruction of a compiled program through the
    /// interpreter: `instr`, with the PC at `pc` (as the interpreter has it
    /// then, past the instruction).
    pub fn lower(vu: &mut Vu, gif: &mut Gif, gs: &mut Gs, instr: u32, pc: u32) {
        vu.pc = pc;
        vu.exec_lower(instr, gif, gs);
    }

    /// With the exact divider: DIV's, SQRT's or RSQRT's (`op`, 0x38-0x3A)
    /// result for Q, from fs's and ft's fields `s` and `t`
    /// (`vu::quotient`); ELENG's or ERLENG's (0x72, 0x73) for P from the sum
    /// of squares `s` (`vu::efu_root`); ESQRT's, ERSQRT's or ERCPR's
    /// (0x78-0x7A) from the field `s`.
    pub fn quotient(op: u32, s: u32, t: u32) -> u32 {
        match op {
            0x72 | 0x73 => crate::vu::efu_root(op, s),
            0x78 => fpu::square_root(s),
            0x79 => fpu::inverse_root(s),
            0x7A => fpu::divide(0x3F80_0000, s),
            _ => crate::vu::quotient(op, s, t, true).0,
        }
    }
}
