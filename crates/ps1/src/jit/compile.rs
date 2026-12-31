//! A block of CPU code compiled to one WebAssembly function: from its first
//! instruction to the delay slot of its first jump or branch back to its
//! start (or `MAX_LEN` instructions), leaving at the conditional branches
//! before taken. The function takes the CPU and the bus (their addresses
//! in this module's memory) and returns the instructions it ran.
//!
//! Each instruction: its fetch's cycles (through the instruction cache, as
//! `Cpu::fetch_cycles` counts them); the instruction, in WebAssembly, or
//! through the interpreter (`helpers::exec`); the load the previous one
//! issued lands (the load delay slot, resolved here: the next instruction
//! is known); its cycles counted, into the CPU's and the bus's pending
//! ones. The block stops where `step`'s caller would do anything but run
//! the next instruction: at the bus's deadline (the peripherals catch up),
//! after the interpreter ran something beyond the CPU; and leaves the CPU
//! as `step` would have.
//!
//! In WebAssembly: ALU instructions, branches and jumps, loads and stores
//! of RAM and the scratchpad (aligned; stores with the cache not isolated).
//! The rest goes through the interpreter: multiplications and divisions,
//! ADD, ADDI and SUB (they trap on overflow), coprocessors, LWL and
//! friends, and accesses elsewhere.

use std::mem::offset_of;

use super::helpers::{CYCLES_MASK, ONLY_LOAD};
use super::wasm::{self, Code, FuncType, I32, I64, op};
use super::{JitBus, SLOT_SHIFT, SLOTS, Slot};
use crate::bus::RAM_PAGE_BITS;
use crate::cpu::{BIOS_ACCESS, Cpu, ICACHE_FILL, IO_ACCESS, RAM_ACCESS};

/// Flat: the instructions between two checks of the deadline, at most
/// (plus a delay slot; see `Emitter::check_segment`).
pub const SEGMENT: usize = 8;

/// Instructions per block, at most.
pub const MAX_LEN: usize = 64;

/// A division's cycles (`Cpu::execute`).
const DIVISION: u32 = 36;
/// The type index of the interpreter's function (see `Backend`).
const EXEC_TYPE: u32 = 1;

/// The type index of the blocks' own.
const BLOCK_TYPE: u32 = 0;

/// Where compiled code finds things: offsets in the CPU and the bus (from
/// the addresses the function is given), and the addresses of RAM and the
/// instruction cache (valid until the machine is reset or restored, when
/// blocks are dropped).
pub struct Layout {
    regs: u32,
    pc: u32,
    next_pc: u32,
    current_pc: u32,
    load_reg: u32,
    load_val: u32,
    cycles: u32,
    sr: u32,
    hi: u32,
    lo: u32,
    hilo_ready: u32,
    pending: u32,
    deadline: u32,
    soft: u32,
    scratchpad: u32,
    ram: u32,
    /// RAM's addresses' mask (its size less one: see `Bus::ram_mask`).
    ram_mask: u32,
    ram_writes: u32,
    icache: u32,
    /// The pending cycles count instructions (one each), not their cycles
    /// (the PS2's IOP, see `JitBus::FLAT`); its loops never skip ahead.
    pub(super) flat: bool,
    /// Flat, with WebAssembly's tail calls: where the blocks' `Slot`s are,
    /// for one to go on in the next (see `Emitter::chain`).
    pub(super) slots: Option<u32>,
}

/// Where a bus keeps what compiled code reads and writes directly (see
/// `JitBus::places`): addresses in the module's memory.
pub struct BusPlaces {
    pub pending: usize,
    pub deadline: usize,
    /// Flat: where a jump landing ends the run (see `JitBus::soft`); not
    /// flat, unused.
    pub soft: usize,
    pub scratchpad: usize,
    pub ram: usize,
    pub ram_mask: u32,
    pub ram_writes: usize,
}

impl Layout {
    pub fn new<B: JitBus>(cpu: &Cpu, bus: &B) -> Self {
        let c = cpu as *const Cpu as usize;
        let b = bus as *const B as usize;
        let at = |p: usize, base: usize| (p - base) as u32;
        let places = bus.places();
        Self {
            regs: at(cpu.regs.as_ptr() as usize, c),
            pc: at(&cpu.pc as *const u32 as usize, c),
            next_pc: at(&cpu.next_pc as *const u32 as usize, c),
            current_pc: at(&cpu.current_pc as *const u32 as usize, c),
            load_reg: at(&cpu.load.0 as *const usize as usize, c),
            load_val: at(&cpu.load.1 as *const u32 as usize, c),
            cycles: at(&cpu.cycles as *const u64 as usize, c),
            sr: at(&cpu.sr as *const u32 as usize, c),
            hi: at(&cpu.hi as *const u32 as usize, c),
            lo: at(&cpu.lo as *const u32 as usize, c),
            hilo_ready: at(&cpu.hilo_ready as *const u64 as usize, c),
            pending: at(places.pending, b),
            deadline: at(places.deadline, b),
            soft: at(places.soft, b),
            // (Flat, unused: the interpreter's, and not in the bus.)
            scratchpad: if B::FLAT { 0 } else { at(places.scratchpad, b) },
            ram: places.ram as u32,
            ram_mask: places.ram_mask,
            ram_writes: places.ram_writes as u32,
            icache: cpu.icache.as_ptr() as usize as u32,
            flat: B::FLAT,
            slots: None,
        }
    }
}

pub struct Compiled {
    /// The function's body (see `batch`).
    pub code: Code,
    /// Instructions in the block, and those compiled to WebAssembly.
    pub len: u32,
    pub native: u32,
}

// Locals: the parameters, then ours.
const CPU: u32 = 0;
const BUS: u32 = 1;
const N: u32 = 2;
const PEND: u32 = 3;
const CYC: u32 = 4;
const EXTRA: u32 = 5;
const ADDR: u32 = 6;
const NEXT: u32 = 8;
const TAKEN: u32 = 9;
const RET: u32 = 10;
const SMC: u32 = 11;
/// Two locals for loaded values, alternating: one landing, one in flight.
const LOADED: [u32; 2] = [12, 13];
/// In a loop: the pending cycles when the round began, and whether one
/// round was done (see `idle_loop`).
const START: u32 = 14;
const ROUNDS: u32 = 15;
/// The general-purpose registers 1 to 31, held in locals while the block
/// runs: loaded on entry (those it uses), written back on leaving (those
/// it writes), and around the instructions the interpreter runs (those
/// they read, then write).
const REGS: u32 = 16;
/// The bus's deadline (flat: checked after each instruction, see
/// `Emitter::commit`): loaded on entry, and after the interpreter ran.
const DEADLINE: u32 = 47;
/// Flat: whether the cache is isolated (SR's bit, only an instruction that
/// ends the block changes it), for stores.
const ISOLATED: u32 = 7;
/// How the block is left: 0, the CPU is where the interpreter took it; 1,
/// at NEXT; 2, there too, and the next block may go on (see
/// `Emitter::chain`).
const GO: u32 = 48;
/// Flat: the instruction run last, as `step` leaves it (`Cpu::landed` tells
/// by it whether a jump landed), and the bus's soft deadline, past which a
/// way out where one did ends the run.
const LAST: u32 = 49;
const SOFT: u32 = 50;
/// The instruction handed to the interpreter on the way out, where it
/// is, and the load landing after it (see `Emitter::hand_over`).
const LOAD_VAL: u32 = 51;
const INSTR: u32 = 52;
const AT: u32 = 53;
const LOAD_REG: u32 = 54;
/// (i64) A product; not flat, how long an instruction waits for one.
const PRODUCT: u32 = 55;

fn reg_local(r: usize) -> u32 {
    REGS + r as u32 - 1
}

/// The general-purpose registers an instruction may read or write (more,
/// for some), as a mask.
fn gprs(i: u32) -> u32 {
    let (rs, rt, rd) = ((i >> 21) & 0x1f, (i >> 16) & 0x1f, (i >> 11) & 0x1f);
    let m = match i >> 26 {
        0x00 => 1 << rs | 1 << rt | 1 << rd,
        0x01 => 1 << rs | u32::from((i >> 17) & 0xf == 0x8) << 31,
        0x02 => 0,
        0x03 => 1 << 31,
        _ => 1 << rs | 1 << rt,
    };
    m & !1
}

/// The registers an instruction compiled to WebAssembly writes (more, for
/// some), as a mask.
fn native_writes(i: u32) -> u32 {
    let (rt, rd) = ((i >> 16) & 0x1f, (i >> 11) & 0x1f);
    let m = match i >> 26 {
        0x00 => 1 << rd,
        0x01 => u32::from((i >> 17) & 0xf == 0x8) << 31,
        0x03 => 1 << 31,
        0x08..=0x0f | 0x20..=0x26 => 1 << rt,
        // MFC2, CFC2: interpreted, their loads taken over (`Class::Load`).
        0x12 if matches!((i >> 21) & 0x1f, 0 | 2) => 1 << rt,
        _ => 0,
    };
    m & !1
}

fn mask_regs(mask: u32) -> impl Iterator<Item = usize> {
    (1..32).filter(move |r| mask >> r & 1 != 0)
}

/// Where the CPU stands after an instruction, for leaving the block there.
#[derive(Clone, Copy)]
enum After {
    /// A plain instruction: the next one at `pc`.
    Plain { pc: u32 },
    /// A delay slot (at `slot`): NEXT.
    Delay { slot: u32 },
}

struct Emitter<'a> {
    c: Code,
    l: &'a Layout,
    /// Blocks and ifs open inside the block the function's exit is.
    depth: u32,
    /// The registers the block uses (in locals), and those it writes
    /// (written back), as masks.
    used: u32,
    written: u32,
    /// Flat: the instructions run since PEND was last brought up to date
    /// (each counts one).
    ran: u32,
    /// Not flat: the instructions run since N was (there `ran` counts their
    /// cycles, as far as they are known here).
    insts: u32,
    /// Not flat: the current instruction's fetch's extra cycles (None: known
    /// as it runs, in EXTRA).
    extra: Option<u32>,
    /// Whether an instruction is handed over at the end.
    handed: bool,
}

impl Emitter<'_> {
    fn reg(&mut self, r: usize) {
        if r == 0 {
            self.c.i32_const(0);
        } else {
            debug_assert!(self.used >> r & 1 != 0);
            self.c.local_get(reg_local(r));
        }
    }

    /// Sets register `r` to the value in local `from`.
    fn set_reg_from(&mut self, r: usize, from: u32) {
        if r == 0 {
            return;
        }
        debug_assert!(self.written >> r & 1 != 0);
        self.c.local_get(from).local_set(reg_local(r));
    }

    /// Computes a value (pushed by `value`) into register `r`.
    fn set_reg(&mut self, r: usize, value: impl FnOnce(&mut Self)) {
        if r == 0 {
            return;
        }
        debug_assert!(self.written >> r & 1 != 0);
        value(self);
        self.c.local_set(reg_local(r));
    }

    /// The registers in `mask`, from their locals into the CPU.
    fn store_regs(&mut self, mask: u32) {
        for r in mask_regs(mask) {
            self.c
                .local_get(CPU)
                .local_get(reg_local(r))
                .mem(op::I32_STORE, 2, self.l.regs + 4 * r as u32);
        }
    }

    /// The registers in `mask`, from the CPU into their locals.
    fn load_regs(&mut self, mask: u32) {
        for r in mask_regs(mask) {
            self.c
                .local_get(CPU)
                .mem(op::I32_LOAD, 2, self.l.regs + 4 * r as u32)
                .local_set(reg_local(r));
        }
    }

    /// Leaves the block before an instruction (the CPU as `step` would
    /// leave it) when the bus's deadline may come within the next `bound`
    /// cycles (the most the instructions up to the next check may take):
    /// the interpreter runs them, to the deadline exactly.
    fn check_deadline(&mut self, bound: u32, after: After) {
        self.c
            .local_get(PEND)
            .i32_const(bound as i32)
            .op(op::I32_ADD)
            .local_get(DEADLINE)
            .op(op::I32_GE_U)
            .if_();
        self.depth += 1;
        self.leave(after, None);
        self.depth -= 1;
        self.c.op(op::END);
    }

    /// Flat: leaves the block before the next `need` instructions (at `pc`,
    /// the load `load` in flight) unless the deadline comes after them.
    fn check_segment(&mut self, need: usize, pc: u32, load: Option<(usize, u32)>) {
        self.c
            .local_get(PEND)
            .i32_const((self.ran + need as u32) as i32)
            .op(op::I32_ADD)
            .local_get(DEADLINE)
            .op(op::I32_GT_U)
            .hint(false)
            .if_();
        self.depth += 1;
        self.leave(After::Plain { pc }, load);
        self.depth -= 1;
        self.c.op(op::END);
    }

    /// Brings PEND (and N) up to date (`ran` goes on from before: for a way
    /// out).
    fn count(&mut self) {
        for (local, n) in [(PEND, self.ran), (N, self.insts)] {
            if n != 0 {
                self.c
                    .local_get(local)
                    .i32_const(n as i32)
                    .op(op::I32_ADD)
                    .local_set(local);
            }
        }
    }

    /// `count`, on the way every path takes.
    fn count_all(&mut self) {
        self.count();
        (self.ran, self.insts) = (0, 0);
    }

    /// The fetch's extra cycles, pushed.
    fn push_extra(&mut self) {
        match self.extra {
            Some(n) => self.c.i32_const(n as i32),
            None => self.c.local_get(EXTRA),
        };
    }

    /// Not flat: the CPU's cycles as PEND has them, pushed.
    fn push_cycles(&mut self) {
        self.c
            .local_get(CYC)
            .local_get(PEND)
            .op(op::I64_EXTEND_I32_U)
            .op(op::I64_ADD);
    }

    /// The block at NEXT goes on from here, if GO says one may, its slot is
    /// for that address and its pages' write counts are those its code was
    /// checked at: what `Jit::call` would do (not flat: while the bus's
    /// deadline is still ahead, as `Jit::run_chained`). (No interrupt can
    /// have come: only what stops a block raises one.)
    fn chain(&mut self) {
        let Some(slots) = self.l.slots else { return };
        let at = |o: usize| slots + o as u32;
        self.c.local_get(GO).i32_const(2).op(op::I32_EQ);
        if !self.l.flat {
            self.c
                .local_get(PEND)
                .local_get(DEADLINE)
                .op(op::I32_LT_U)
                .op(op::I32_AND);
        } else {
            // Not where a jump landed past the soft deadline: the run ends
            // there (`Jit::run_chained`).
            self.c
                .local_get(LAST)
                .i32_const(4)
                .op(op::I32_ADD)
                .local_get(NEXT)
                .op(op::I32_NE)
                .local_get(PEND)
                .local_get(SOFT)
                .op(op::I32_GE_U)
                .op(op::I32_AND)
                .op(op::I32_EQZ)
                .op(op::I32_AND);
        }
        self.c.if_();
        self.c
            .local_get(NEXT)
            .i32_const(SLOT_SHIFT as i32 - 2)
            .op(op::I32_SHL)
            .i32_const(((SLOTS - 1) << SLOT_SHIFT) as i32)
            .op(op::I32_AND)
            .local_tee(ADDR)
            .mem(op::I32_LOAD, 2, at(offset_of!(Slot, pc)))
            .local_get(NEXT)
            .op(op::I32_EQ);
        for k in [0, 4] {
            self.c
                .local_get(ADDR)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, counts)) + k)
                .mem(op::I32_LOAD, 2, 0)
                .local_get(ADDR)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, writes)) + k)
                .op(op::I32_EQ)
                .op(op::I32_AND);
        }
        self.c.hint(true).if_();
        self.c
            .local_get(CPU)
            .local_get(BUS)
            .local_get(ADDR)
            .mem(op::I32_LOAD, 2, at(offset_of!(Slot, func)))
            .return_call_indirect(BLOCK_TYPE)
            .op(op::END)
            .op(op::END);
    }

    fn store_cpu(&mut self, offset: u32, value: impl FnOnce(&mut Code)) {
        self.c.local_get(CPU);
        value(&mut self.c);
        self.c.mem(op::I32_STORE, 2, offset);
    }

    /// Leaves the CPU as `step` would after the instruction (`load`: the
    /// load it issued, still to land), and exits.
    fn leave(&mut self, after: After, load: Option<(usize, u32)>) {
        self.leave_to(after, load, 1);
    }

    /// `leave`, where the next block may go on: a jump's destination, or
    /// the block's end, `after` which no load is in flight.
    fn leave_on(&mut self, after: After, load: Option<(usize, u32)>) {
        let on = self.l.slots.is_some() && load.is_none();
        self.leave_to(after, load, if on { 2 } else { 1 });
    }

    /// `leave`, `go` as GO has it: the block's end does the rest, once for
    /// all its ways out (`Emitter::end`).
    fn leave_to(&mut self, after: After, load: Option<(usize, u32)>, go: i32) {
        let l = self.l;
        self.count();
        let last = match after {
            After::Plain { pc } => {
                self.c.i32_const(pc as i32).local_set(NEXT);
                pc.wrapping_sub(4)
            }
            After::Delay { slot } => slot,
        };
        if l.flat {
            self.c.i32_const(last as i32).local_set(LAST);
        }
        if let Some((reg, local)) = load {
            self.store_cpu(l.load_reg, |c| {
                c.i32_const(reg as i32);
            });
            self.store_cpu(l.load_val, |c| {
                c.local_get(local);
            });
        }
        self.c.i32_const(go).local_set(GO).br(self.depth);
    }

    /// Where the ways out come to: the registers and what was counted
    /// written back, on to the next block when it may, else the CPU left as
    /// GO says, and the function returns.
    fn end(&mut self) {
        let l = self.l;
        self.store_regs(self.written);
        self.c.local_get(BUS).local_get(PEND).mem(op::I32_STORE, 2, l.pending);
        if !l.flat {
            self.c.local_get(CPU);
            self.push_cycles();
            self.c.mem(op::I64_STORE, 3, l.cycles);
        }
        // (Gone on, not flat: what it returns, the instructions it ran, is
        // the last block's, and none means none of it ran.)
        self.chain();
        self.c.local_get(GO).if_();
        self.store_cpu(l.pc, |c| {
            c.local_get(NEXT);
        });
        self.store_cpu(l.next_pc, |c| {
            c.local_get(NEXT).i32_const(4).op(op::I32_ADD);
        });
        if l.flat {
            self.store_cpu(l.current_pc, |c| {
                c.local_get(LAST);
            });
        }
        self.c.op(op::END);
        if l.flat {
            self.c.local_get(PEND).local_get(START).op(op::I32_SUB);
        } else {
            self.c.local_get(N);
        }
    }

    /// Hands the instruction `i` at `pc` to the interpreter, the
    /// block's last (`in_delay`, `landing`: as `interpret`), at the block's
    /// end, once for all of them (`Emitter::handed_over`).
    fn hand_over(&mut self, i: u32, pc: u32, in_delay: bool, landing: Option<(usize, u32)>) {
        self.count();
        self.c.i32_const(i as i32).local_set(INSTR);
        self.c.i32_const(pc as i32).local_set(AT);
        if !in_delay {
            self.c.i32_const(pc.wrapping_add(4) as i32).local_set(NEXT);
            self.c.i32_const(0).local_set(TAKEN);
        }
        if let Some((reg, local)) = landing {
            self.c.i32_const(reg as i32).local_set(LOAD_REG);
            self.c.local_get(local).local_set(LOAD_VAL);
        }
        if !self.l.flat
            && let Some(n) = self.extra
        {
            self.c.i32_const(n as i32).local_set(EXTRA);
        }
        self.c.br(self.depth + 1);
        self.handed = true;
    }

    /// What `hand_over` comes to: the interpreter runs the instruction, and
    /// the function returns.
    fn handed_over(&mut self, exec: u32) {
        let l = self.l;
        if !self.handed {
            self.c.op(op::UNREACHABLE);
            return;
        }
        self.store_regs(self.written);
        self.store_cpu(l.next_pc, |c| {
            c.local_get(NEXT);
        });
        self.c.local_get(LOAD_REG).if_();
        self.store_cpu(l.load_reg, |c| {
            c.local_get(LOAD_REG);
        });
        self.store_cpu(l.load_val, |c| {
            c.local_get(LOAD_VAL);
        });
        self.c.op(op::END);
        if !l.flat {
            // (The interpreter sees them: it may sync the bus.)
            self.c.local_get(CPU);
            self.push_cycles();
            self.c.mem(op::I64_STORE, 3, l.cycles);
            self.c.local_get(BUS).local_get(PEND).mem(op::I32_STORE, 2, l.pending);
            // For the pending cycles, after.
            self.c.local_get(BUS);
        }
        for local in [CPU, BUS, INSTR, AT, TAKEN] {
            self.c.local_get(local);
        }
        if !l.flat {
            self.c.local_get(EXTRA).i32_const(1).op(op::I32_SHL).op(op::I32_OR);
            self.c
                .i32_const(exec as i32)
                .call_indirect(EXEC_TYPE)
                .i32_const(CYCLES_MASK)
                .op(op::I32_AND);
            self.c
                .local_get(BUS)
                .mem(op::I32_LOAD, 2, l.pending)
                .op(op::I32_ADD)
                .mem(op::I32_STORE, 2, l.pending);
            self.c.local_get(N).i32_const(1).op(op::I32_ADD);
            return;
        }
        self.c.i32_const(exec as i32).call_indirect(EXEC_TYPE).op(op::DROP);
        // (A cycle, as any.)
        self.c
            .local_get(BUS)
            .local_get(PEND)
            .i32_const(1)
            .op(op::I32_ADD)
            .local_tee(PEND)
            .mem(op::I32_STORE, 2, l.pending);
        self.c.local_get(PEND).local_get(START).op(op::I32_SUB);
    }

    /// The fetch's extra cycles, into `extra`, or EXTRA; `alone`: nothing
    /// but the count needs them (a miss's are counted here).
    fn fetch(&mut self, pc: u32, icache: bool, hit: bool, alone: bool) {
        self.extra = Some(0);
        if self.l.flat || hit {
            return;
        }
        let p = pc & 0x1fff_ffff;
        let uncached = match p {
            0x0000_0000..=0x007f_ffff => RAM_ACCESS,
            0x1fc0_0000..=0x1fc7_ffff => BIOS_ACCESS,
            _ => IO_ACCESS,
        };
        if pc >> 29 == 5 || !icache {
            self.extra = Some(uncached.saturating_sub(1));
            return;
        }
        let line = self.l.icache + 4 * ((pc >> 4) & 0xff);
        let tag = (p >> 12) + 1;
        let fill = if uncached == RAM_ACCESS {
            ICACHE_FILL
        } else {
            uncached * 4
        }
        .saturating_sub(1) as i32;
        if !alone {
            self.extra = None;
            self.c.i32_const(0).local_set(EXTRA);
        }
        self.c
            .i32_const(line as i32)
            .mem(op::I32_LOAD, 2, 0)
            .i32_const(tag as i32)
            .op(op::I32_NE)
            .hint(false)
            .if_();
        self.c
            .i32_const(line as i32)
            .i32_const(tag as i32)
            .mem(op::I32_STORE, 2, 0);
        if alone {
            self.c.local_get(PEND).i32_const(fill).op(op::I32_ADD).local_set(PEND);
        } else {
            self.c.i32_const(fill).local_set(EXTRA);
        }
        self.c.op(op::END);
    }

    /// Counts the instruction's cycles (1 + EXTRA), then leaves when the bus's
    /// deadline is reached (and, for a store, when it wrote the block's own code).
    fn commit(&mut self, after: After, load: Option<(usize, u32)>, smc: bool) {
        if self.l.flat {
            self.ran += 1;
        } else {
            self.insts += 1;
            self.ran += 1 + self.extra.unwrap_or(0);
            if self.extra.is_none() {
                self.c.local_get(PEND).local_get(EXTRA).op(op::I32_ADD).local_set(PEND);
            }
        }
        if smc {
            self.c.local_get(SMC).hint(false).if_();
            self.depth += 1;
            self.leave(after, load);
            self.depth -= 1;
            self.c.op(op::END);
        }
    }

    /// Flat: the load (into local `to`) or store `i` at ADDR, when it is in
    /// RAM and aligned (stores: the cache not isolated), else through the
    /// interpreter, and out. Whether SMC then says it wrote the block's
    /// own code (at `ram`).
    #[allow(clippy::too_many_arguments)]
    fn access_ram(
        &mut self,
        i: u32,
        pc: u32,
        in_delay: bool,
        landing: Option<(usize, u32)>,
        ram: Option<(u32, u32)>,
        to: u32,
    ) -> bool {
        let opcode = i >> 26;
        let store = opcode >= 0x28;
        let align = match opcode & 7 {
            1 | 5 => 1,
            3 => 3,
            _ => 0,
        };
        // RAM and its mirrors: below 0x800000, in any segment.
        self.c.local_get(ADDR).i32_const(0x1f80_0000 | align).op(op::I32_AND);
        if store {
            self.c.local_get(ISOLATED).op(op::I32_OR);
        }
        self.c.hint(false).if_();
        self.depth += 1;
        self.hand_over(i, pc, in_delay, landing);
        self.depth -= 1;
        self.c.op(op::END);
        if store {
            self.store_ram(i, ram)
        } else {
            self.load_ram(i, to);
            false
        }
    }

    /// The load `i` from RAM, at ADDR, into the local `to`.
    fn load_ram(&mut self, i: u32, to: u32) {
        let l = self.l;
        self.c.local_get(ADDR).i32_const(l.ram_mask as i32).op(op::I32_AND);
        self.load(i, l.ram, to);
    }

    /// The load `i` at the address pushed (its base `base`), into `to`.
    fn load(&mut self, i: u32, base: u32, to: u32) {
        let (o, a) = match i >> 26 {
            0x20 => (op::I32_LOAD8_S, 0),
            0x21 => (op::I32_LOAD16_S, 1),
            0x24 => (op::I32_LOAD8_U, 0),
            0x25 => (op::I32_LOAD16_U, 1),
            _ => (op::I32_LOAD, 2),
        };
        self.c.mem(o, a, base).local_set(to);
    }

    /// The store `i` at the address pushed (its base `base`).
    fn store(&mut self, i: u32, base: u32) {
        self.reg(((i >> 16) & 0x1f) as usize);
        let (o, a) = match i >> 26 {
            0x28 => (op::I32_STORE8, 0),
            0x29 => (op::I32_STORE16, 1),
            _ => (op::I32_STORE, 2),
        };
        self.c.mem(o, a, base);
    }

    /// The store `i` to RAM, at ADDR; whether SMC tells that it wrote the
    /// block's own code.
    fn store_ram(&mut self, i: u32, ram: Option<(u32, u32)>) -> bool {
        let l = self.l;
        self.c.local_get(ADDR).i32_const(l.ram_mask as i32).op(op::I32_AND);
        self.c.local_tee(ADDR);
        self.store(i, l.ram);
        if let Some((lo, hi)) = ram {
            self.c
                .local_get(ADDR)
                .i32_const(lo as i32)
                .op(op::I32_SUB)
                .i32_const((hi - lo) as i32)
                .op(op::I32_LT_U)
                .local_set(SMC);
        }
        // Counted (`Bus::ram_writes`).
        self.c
            .local_get(ADDR)
            .i32_const(RAM_PAGE_BITS as i32)
            .op(op::I32_SHR_U)
            .i32_const(2)
            .op(op::I32_SHL)
            .local_tee(ADDR)
            .local_get(ADDR)
            .mem(op::I32_LOAD, 2, l.ram_writes)
            .i32_const(1)
            .op(op::I32_ADD)
            .mem(op::I32_STORE, 2, l.ram_writes);
        ram.is_some()
    }

    /// Not flat: the load or store `i` at ADDR (a load: into the local
    /// `to`), in RAM or the scratchpad; elsewhere, misaligned or with the
    /// cache isolated, the interpreter's (loads the block can take over go
    /// on, checked against the deadline `bound` cycles on). Whether it is a
    /// store SMC tells about.
    #[allow(clippy::too_many_arguments)]
    fn access(
        &mut self,
        i: u32,
        pc: u32,
        in_delay: bool,
        landing: Option<(usize, u32)>,
        ram: Option<(u32, u32)>,
        to: u32,
        exec: u32,
        bound: u32,
        idle: bool,
    ) -> bool {
        let l = self.l;
        let opcode = i >> 26;
        let store = opcode >= 0x28;
        let align = match opcode & 7 {
            1 | 5 => 1,
            3 => 3,
            _ => 0,
        };
        self.c.local_get(ADDR).i32_const(0x1f80_0000 | align).op(op::I32_AND);
        if store {
            self.c.local_get(ISOLATED).op(op::I32_OR);
        }
        self.c.op(op::I32_EQZ).hint(true).if_();
        let mut smc = false;
        if store {
            smc = self.store_ram(i, ram);
        } else {
            self.load_ram(i, to);
            // RAM costs its access time; the scratchpad none (below, where
            // PEND may go under 0 until the constants are added).
            self.ran += RAM_ACCESS;
        }
        self.c.op(op::ELSE);
        self.depth += 1;
        self.c
            .local_get(ADDR)
            .i32_const(0x1fff_fc00 | align)
            .op(op::I32_AND)
            .i32_const(0x1f80_0000)
            .op(op::I32_EQ);
        if store {
            self.c.local_get(ISOLATED).op(op::I32_EQZ).op(op::I32_AND);
        }
        self.c.if_();
        self.c.local_get(ADDR).i32_const(0x3ff).op(op::I32_AND);
        self.c.local_get(BUS).op(op::I32_ADD);
        if store {
            self.store(i, l.scratchpad);
            if smc {
                self.c.i32_const(0).local_set(SMC);
            }
        } else {
            self.load(i, l.scratchpad, to);
            self.c
                .local_get(PEND)
                .i32_const(RAM_ACCESS as i32)
                .op(op::I32_SUB)
                .local_set(PEND);
        }
        self.c.op(op::ELSE);
        self.depth += 1;
        if store || in_delay || (i >> 16) & 0x1f == 0 {
            let ran = self.ran;
            if !store {
                self.ran -= RAM_ACCESS;
            }
            self.hand_over(i, pc, in_delay, landing);
            self.ran = ran;
        } else {
            let (ran, insts) = (self.ran, self.insts);
            self.ran -= RAM_ACCESS;
            self.interpret(i, pc, in_delay, landing, exec, bound, Some(to));
            if idle {
                // I/O changes on its own: no rounds skipped after this one.
                self.c.i32_const(0).local_set(ROUNDS);
            }
            // Counted by the interpreter: not again after.
            self.c
                .local_get(PEND)
                .i32_const((ran + 1 + self.extra.unwrap_or(0)) as i32)
                .op(op::I32_SUB);
            if self.extra.is_none() {
                self.c.local_get(EXTRA).op(op::I32_SUB);
            }
            self.c.local_set(PEND);
            self.c
                .local_get(N)
                .i32_const(insts as i32 + 1)
                .op(op::I32_SUB)
                .local_set(N);
            (self.ran, self.insts) = (ran, insts);
        }
        self.depth -= 2;
        self.c.op(op::END).op(op::END);
        smc
    }

    /// ADD, ADDI, SUB: the interpreter's when they overflow (pushed).
    fn trap(&mut self, i: u32, pc: u32, in_delay: bool, landing: Option<(usize, u32)>) {
        self.c.hint(false).if_();
        self.depth += 1;
        self.hand_over(i, pc, in_delay, landing);
        self.depth -= 1;
        self.c.op(op::END);
    }

    /// The time an instruction starts, its fetch over (flat: the CPU's
    /// cycles, which stand still: kept only for the save states to be the
    /// same).
    fn push_now(&mut self) {
        if self.l.flat {
            self.c.local_get(CPU).mem(op::I64_LOAD, 3, self.l.cycles);
            return;
        }
        // (In 32 bits first: PEND alone may be below 0, see `access`.)
        self.c
            .local_get(CYC)
            .local_get(PEND)
            .i32_const((self.ran + self.extra.unwrap_or(0)) as i32)
            .op(op::I32_ADD);
        if self.extra.is_none() {
            self.c.local_get(EXTRA).op(op::I32_ADD);
        }
        self.c.op(op::I64_EXTEND_I32_U).op(op::I64_ADD);
    }

    /// The multiplier's and divider's instructions, as the
    /// interpreter has them; the register written.
    fn multiplier(&mut self, i: u32, pc: u32, in_delay: bool, landing: Option<(usize, u32)>) -> usize {
        let l = self.l;
        let (rs, rt, rd) = (
            ((i >> 21) & 0x1f) as usize,
            ((i >> 16) & 0x1f) as usize,
            ((i >> 11) & 0x1f) as usize,
        );
        let funct = i & 0x3f;
        let place = if funct & 2 == 0 { l.hi } else { l.lo };
        match funct {
            0x10 | 0x12 => {
                if !l.flat {
                    // `Cpu::stall_until`.
                    self.c.local_get(CPU).mem(op::I64_LOAD, 3, l.hilo_ready);
                    self.push_now();
                    self.c
                        .op(op::I64_SUB)
                        .local_tee(PRODUCT)
                        .i64_const(0)
                        .op(op::I64_GT_S)
                        .if_();
                    self.c
                        .local_get(PEND)
                        .local_get(PRODUCT)
                        .op(op::I32_WRAP_I64)
                        .op(op::I32_ADD)
                        .local_set(PEND)
                        .op(op::END);
                }
                self.set_reg(rd, |e| {
                    e.c.local_get(CPU).mem(op::I32_LOAD, 2, place);
                });
                return rd;
            }
            0x11 | 0x13 => {
                self.c.local_get(CPU);
                self.reg(rs);
                self.c.mem(op::I32_STORE, 2, place);
                return 0;
            }
            _ => {}
        }
        let signed = funct & 1 == 0;
        if funct >= 0x1a {
            // By 0, or the one quotient that does not fit: the
            // interpreter's.
            self.reg(rt);
            self.c.op(op::I32_EQZ);
            if signed {
                self.reg(rs);
                self.c.i32_const(i32::MIN).op(op::I32_EQ);
                self.reg(rt);
                self.c.i32_const(-1).op(op::I32_EQ).op(op::I32_AND).op(op::I32_OR);
            }
            self.c.hint(false).if_();
            self.depth += 1;
            self.hand_over(i, pc, in_delay, landing);
            self.depth -= 1;
            self.c.op(op::END);
        }
        // When its result is ready.
        self.c.local_get(CPU);
        self.push_now();
        if funct >= 0x1a {
            self.c.i32_const(DIVISION as i32);
        } else {
            // `Cpu::mult_cycles`.
            self.reg(rs);
            if signed {
                self.reg(rs);
                self.c.i32_const(31).op(op::I32_SHR_S).op(op::I32_XOR);
            }
            self.c.local_tee(RET).i32_const(0x800).op(op::I32_GE_U);
            self.c.i32_const(3).op(op::I32_MUL);
            self.c.local_get(RET).i32_const(0x10_0000).op(op::I32_GE_U);
            self.c.i32_const(2).op(op::I32_SHL).op(op::I32_ADD);
            self.c.i32_const(6).op(op::I32_ADD);
        }
        self.c
            .op(op::I64_EXTEND_I32_U)
            .op(op::I64_ADD)
            .mem(op::I64_STORE, 3, l.hilo_ready);
        if funct >= 0x1a {
            let (rem, div) = if signed {
                (op::I32_REM_S, op::I32_DIV_S)
            } else {
                (op::I32_REM_U, op::I32_DIV_U)
            };
            for (to, o) in [(l.hi, rem), (l.lo, div)] {
                self.c.local_get(CPU);
                self.reg(rs);
                self.reg(rt);
                self.c.op(o).mem(op::I32_STORE, 2, to);
            }
        } else {
            let extend = if signed {
                op::I64_EXTEND_I32_S
            } else {
                op::I64_EXTEND_I32_U
            };
            self.reg(rs);
            self.c.op(extend);
            self.reg(rt);
            self.c.op(extend).op(op::I64_MUL).local_set(PRODUCT);
            self.store_cpu(l.hi, |c| {
                c.local_get(PRODUCT)
                    .i64_const(32)
                    .op(op::I64_SHR_U)
                    .op(op::I32_WRAP_I64);
            });
            self.store_cpu(l.lo, |c| {
                c.local_get(PRODUCT).op(op::I32_WRAP_I64);
            });
        }
        0
    }

    /// Not flat: runs the instruction through the interpreter (`in_delay`:
    /// in a delay slot, taken when TAKEN is set), with the load landing
    /// after it; leaves the block when it says to, or at the bus's deadline.
    /// `bound`: the most cycles the instructions after it, to the next
    /// check, may take (see `check_deadline`); `adopt`: the local for the
    /// load it issues, which the block takes over.
    #[allow(clippy::too_many_arguments)]
    fn interpret(
        &mut self,
        instr: u32,
        pc: u32,
        in_delay: bool,
        landing: Option<(usize, u32)>,
        exec: u32,
        bound: u32,
        adopt: Option<u32>,
    ) {
        let l = self.l;
        // The registers it reads, as the block left them; then those it
        // writes (the landing load's too), as it left them.
        self.store_regs(gprs(instr) & self.written);
        let changed = (gprs(instr) | landing.map_or(0, |(r, _)| 1 << r)) & self.used & !1;
        self.count_all();
        self.store_cpu(l.next_pc, |c| {
            if in_delay {
                c.local_get(NEXT);
            } else {
                c.i32_const(pc.wrapping_add(4) as i32);
            }
        });
        if let Some((reg, local)) = landing {
            self.store_cpu(l.load_reg, |c| {
                c.i32_const(reg as i32);
            });
            self.store_cpu(l.load_val, |c| {
                c.local_get(local);
            });
        }
        // The interpreter sees the cycles and pending cycles so far; it may
        // sync the bus (an I/O access), so the pending cycles are the bus's
        // afterwards, plus the instruction's.
        self.c.local_get(CPU);
        self.push_cycles();
        self.c.mem(op::I64_STORE, 3, l.cycles);
        self.c.local_get(BUS).local_get(PEND).mem(op::I32_STORE, 2, l.pending);
        self.c
            .local_get(CPU)
            .local_get(BUS)
            .i32_const(instr as i32)
            .i32_const(pc as i32);
        if in_delay {
            self.c.local_get(TAKEN);
        } else {
            self.c.i32_const(0);
        }
        self.push_extra();
        self.c.i32_const(1).op(op::I32_SHL).op(op::I32_OR);
        self.c.i32_const(exec as i32).call_indirect(EXEC_TYPE).local_set(RET);
        self.load_regs(changed);
        self.c
            .local_get(BUS)
            .mem(op::I32_LOAD, 2, l.deadline)
            .local_set(DEADLINE);
        self.c.local_get(BUS).mem(op::I32_LOAD, 2, l.pending);
        self.c
            .local_get(RET)
            .i32_const(CYCLES_MASK)
            .op(op::I32_AND)
            .op(op::I32_ADD)
            .local_set(PEND);
        self.c
            .local_get(CPU)
            .mem(op::I64_LOAD, 3, l.cycles)
            .local_get(PEND)
            .op(op::I64_EXTEND_I32_U)
            .op(op::I64_SUB)
            .local_set(CYC);
        self.c.local_get(N).i32_const(1).op(op::I32_ADD).local_set(N);
        // The interpreter left the CPU as `step` would.
        if let Some(local) = adopt {
            // Out unless it only issued a load (see `helpers::exec`), or
            // when the deadline may come before the next check; else the
            // load is the block's, in `local`, landing after the next.
            self.c
                .local_get(RET)
                .i32_const(ONLY_LOAD as i32)
                .op(op::I32_AND)
                .op(op::I32_EQZ);
            self.c
                .local_get(PEND)
                .i32_const(bound as i32)
                .op(op::I32_ADD)
                .local_get(DEADLINE)
                .op(op::I32_GE_U)
                .op(op::I32_OR)
                .br_if(self.depth);
            self.c.local_get(CPU).mem(op::I32_LOAD, 2, l.load_val).local_set(local);
            self.store_cpu(l.load_reg, |c| {
                c.i32_const(0);
            });
            return;
        }
        self.c.local_get(RET).i32_const(31).op(op::I32_SHR_U);
        self.c
            .local_get(PEND)
            .i32_const(bound as i32)
            .op(op::I32_ADD)
            .local_get(DEADLINE)
            .op(op::I32_GE_U)
            .op(op::I32_OR)
            .br_if(self.depth);
    }
}

/// Whether a loop (`words`: its instructions, the branch back to the first
/// and its delay slot last) does the same every round from its second, as
/// long as memory does not change: only instructions compiled to
/// WebAssembly, no stores, no link register written, no load landing after
/// it, and every register it reads either not written in it, or written
/// before in the same round (a load's from the second instruction after
/// it). A wait for a vertical blank's counter, for instance.
fn idle_loop(words: &[u32]) -> bool {
    /// Registers an instruction reads, and the one it writes (and whether
    /// by a load).
    type Regs = ([usize; 2], Option<(usize, bool)>);
    // `None` when the instruction disqualifies the loop.
    fn regs(i: u32) -> Option<Regs> {
        let rs = ((i >> 21) & 0x1f) as usize;
        let rt = ((i >> 16) & 0x1f) as usize;
        let rd = ((i >> 11) & 0x1f) as usize;
        Some(match i >> 26 {
            0x00 => match i & 0x3f {
                0x00 | 0x02 | 0x03 => ([rt, 0], Some((rd, false))),
                0x04 | 0x06 | 0x07 | 0x21 | 0x23..=0x27 | 0x2a | 0x2b => ([rs, rt], Some((rd, false))),
                0x08 => ([rs, 0], None),
                _ => return None,
            },
            0x01 if (i >> 17) & 0xf != 0x8 => ([rs, 0], None),
            0x02 => ([0, 0], None),
            0x04 | 0x05 => ([rs, rt], None),
            0x06 | 0x07 => ([rs, 0], None),
            0x09..=0x0e => ([rs, 0], Some((rt, false))),
            0x0f => ([0, 0], Some((rt, false))),
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 => ([rs, 0], Some((rt, true))),
            _ => return None,
        })
    }
    let mut written = 0u32;
    for &i in words {
        match regs(i) {
            Some((_, Some((r, _)))) => written |= 1u32 << r,
            Some(_) => {}
            None => return false,
        }
    }
    written &= !1;
    let mut ready = 0u32;
    let mut landing = None;
    for &i in words {
        let Some((reads, write)) = regs(i) else {
            return false;
        };
        if reads.iter().any(|&r| written & !ready & (1u32 << r) != 0) {
            return false;
        }
        if let Some(r) = landing.take() {
            ready |= 1u32 << r;
        }
        match write {
            Some((r, true)) => landing = Some(r),
            Some((r, false)) => ready |= 1 << r,
            None => {}
        }
    }
    landing.is_none()
}

/// Where a branch or jump at `at` goes, when that is known when compiling
/// (not for register jumps).
fn branch_target(i: u32, at: u32) -> Option<u32> {
    let delay = at.wrapping_add(4);
    match i >> 26 {
        0x02 | 0x03 => Some((delay & 0xf000_0000) | ((i & 0x3ff_ffff) << 2)),
        0x01 | 0x04..=0x07 => Some(delay.wrapping_add(((i & 0xffff) as i16 as i32 as u32) << 2)),
        _ => None,
    }
}

/// Whether a branch is conditional (not a jump: J, JAL, JR, JALR).
fn conditional(i: u32) -> bool {
    matches!(i >> 26, 0x01 | 0x04..=0x07)
}

/// The most extra cycles fetching the instruction at `pc` may take (see
/// `Emitter::fetch`): a miss filling its cache line.
fn fetch_max(pc: u32, icache: bool) -> u32 {
    let uncached = match pc & 0x1fff_ffff {
        0x0000_0000..=0x007f_ffff => RAM_ACCESS,
        0x1fc0_0000..=0x1fc7_ffff => BIOS_ACCESS,
        _ => IO_ACCESS,
    };
    if pc >> 29 == 5 || !icache {
        return uncached.saturating_sub(1);
    }
    let fill = if uncached == RAM_ACCESS {
        ICACHE_FILL
    } else {
        uncached * 4
    };
    fill.saturating_sub(1)
}

/// What an instruction is, for compiling.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// In WebAssembly.
    Native,
    /// A branch or jump (in WebAssembly).
    Branch,
    /// Through the interpreter; the block may go on after it.
    Pure,
    /// Through the interpreter; the block stops after it.
    Stop,
    /// LWC2, SWC2: through the interpreter; the block goes on after them
    /// when they access RAM or the scratchpad (stores: not its own code).
    Gte,
    /// Through the interpreter, issuing a load (MFC2, CFC2, LWL, LWR): the
    /// block takes the load over and goes on, unless it did more (see
    /// `Emitter::interpret`); in a delay slot, as `Stop`.
    Load,
}

fn class(i: u32) -> Class {
    let op = i >> 26;
    match op {
        0x00 => match i & 0x3f {
            0x00 | 0x02 | 0x03 | 0x04 | 0x06 | 0x07 | 0x10..=0x13 | 0x18..=0x1b | 0x20..=0x27 | 0x2a | 0x2b => {
                Class::Native
            }
            0x08 | 0x09 => Class::Branch,
            _ => Class::Stop,
        },
        0x01..=0x07 => Class::Branch,
        0x08..=0x0f => Class::Native,
        0x12 => {
            let rs = (i >> 21) & 0x1f;
            if rs & 0x10 != 0 || rs == 0x04 || rs == 0x06 {
                Class::Pure
            } else if rs == 0 || rs == 2 {
                Class::Load
            } else {
                Class::Stop
            }
        }
        // Loads and stores: in WebAssembly when they hit RAM or the
        // scratchpad, else they stop the block.
        0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x28 | 0x29 | 0x2b => Class::Native,
        0x22 | 0x26 => Class::Load,
        0x32 | 0x3a => Class::Gte,
        _ => Class::Stop,
    }
}

/// Compiles the block at `pc` from its words (`words[0]` is its first
/// instruction; the rest may be more than it uses), assuming the
/// instruction cache on or off (`icache`); `ram`: where its code is in RAM
/// (stores there stop it), if it is; `exec`: the interpreter's function's
/// table index.
pub fn compile(
    pc: u32,
    words: &[u32],
    icache: bool,
    ram: Option<(u32, u32)>,
    exec: u32,
    layout: &Layout,
) -> Option<Compiled> {
    // How many instructions: to the delay slot of the first jump, or of
    // the first branch back to the block's start (a loop, see `back`). A
    // block goes on after other conditional branches, as when they are
    // not taken, and leaves for their destination when they are: fewer,
    // longer blocks (their dispatch cost what they ran, in profiles). A
    // branch with no delay slot here, or a branch in it, ends the block
    // before it.
    let mut len = 0;
    while len < words.len().min(MAX_LEN) {
        match class(words[len]) {
            Class::Branch => {
                let slot = words.get(len + 1).map(|&w| class(w));
                if slot.is_none_or(|s| s == Class::Branch) {
                    break;
                }
                let (branch, at) = (words[len], pc.wrapping_add(4 * len as u32));
                len += 2;
                let goes_on = conditional(branch)
                    && branch_target(branch, at) != Some(pc)
                    && !matches!(slot, Some(Class::Stop | Class::Load))
                    && !(layout.flat && slot == Some(Class::Gte));
                if !goes_on {
                    break;
                }
            }
            Class::Stop => {
                len += 1;
                break;
            }
            // Flat: as `Stop` (the IOP has no GTE; its blocks do not take
            // loads over).
            Class::Gte | Class::Load | Class::Pure if layout.flat => {
                len += 1;
                break;
            }
            _ => len += 1,
        }
    }
    if len == 0 {
        return None;
    }
    // A block ending with a branch back to its start (a loop) runs again
    // while it is taken, without returning: as `step`'s caller would, as
    // nothing outside the CPU could have changed (the block leaves for
    // that: at the bus's deadline, an I/O access, a store to its code).
    let back = len >= 2 && class(words[len - 2]) == Class::Branch && {
        let at = pc.wrapping_add(4 * (len as u32 - 2));
        branch_target(words[len - 2], at) == Some(pc)
    };
    let idle = back && !layout.flat && idle_loop(&words[..len]);
    let words = &words[..len];
    let at = |k: usize| pc.wrapping_add(4 * k as u32);
    let compiled = |k: usize| matches!(class(words[k]), Class::Native | Class::Branch);
    // Fetches known to hit the instruction cache: in the line of the
    // instruction just before, compiled (not the interpreter's, which may
    // do anything to the cache).
    let hit = |k: usize| icache && pc >> 29 != 5 && k > 0 && at(k) >> 4 == at(k - 1) >> 4 && compiled(k - 1);
    // The most cycles each instruction may count, and from each, to the
    // next check of the deadline (the interpreter's next instruction; the
    // last one leaves anyway).
    let cost = |k: usize| {
        if layout.flat {
            return 1;
        }
        let load = matches!(words[k] >> 26, 0x20..=0x25);
        // (MFHI, MFLO: up to a division's.)
        let wait = words[k] >> 26 == 0 && matches!(words[k] & 0x3f, 0x10 | 0x12);
        1 + if wait { DIVISION } else { 0 }
            + if hit(k) { 0 } else { fetch_max(at(k), icache) }
            + if load { RAM_ACCESS } else { 0 }
    };
    // (Flat: checked after each instead, see `Emitter::commit`.)
    let mut bound = vec![0u32; len + 1];
    for k in (0..len).rev() {
        if compiled(k) && !layout.flat {
            bound[k] = bound[k + 1] + if k + 1 == len { 0 } else { cost(k) };
        }
    }
    let used = words.iter().fold(0, |m, &i| m | gprs(i));
    let written = words
        .iter()
        .filter(|&&i| matches!(class(i), Class::Native | Class::Branch | Class::Load))
        .fold(0, |m, &i| m | native_writes(i));
    let mut e = Emitter {
        c: Code::default(),
        l: layout,
        // Inside the function's block and the loop.
        depth: 1,
        used,
        written,
        ran: 0,
        insts: 0,
        extra: Some(0),
        handed: false,
    };
    let mut native = 0;
    // The function: a block its exits branch out of, then the registers,
    // the pending cycles and the CPU's cycles written back, and the count
    // returned.
    e.c.local_get(BUS).mem(op::I32_LOAD, 2, layout.pending).local_set(PEND);
    if !layout.flat {
        e.c.local_get(CPU)
            .mem(op::I64_LOAD, 3, layout.cycles)
            .local_get(PEND)
            .op(op::I64_EXTEND_I32_U)
            .op(op::I64_SUB)
            .local_set(CYC);
    }
    if words.iter().any(|i| matches!(i >> 26, 0x28..=0x2b)) {
        e.c.local_get(CPU)
            .mem(op::I32_LOAD, 2, layout.sr)
            .i32_const(0x1_0000)
            .op(op::I32_AND)
            .local_set(ISOLATED);
    }
    e.c.local_get(PEND).local_set(START);
    e.c.local_get(BUS)
        .mem(op::I32_LOAD, 2, layout.deadline)
        .local_set(DEADLINE);
    if layout.flat {
        e.c.local_get(BUS).mem(op::I32_LOAD, 2, layout.soft).local_set(SOFT);
    }
    e.load_regs(used);
    e.c.block();
    e.c.block();
    e.c.loop_();
    // Each round: none run when the deadline may come before the end (or
    // the interpreter's first instruction); the caller interprets them.
    if !layout.flat {
        e.check_deadline(bound[0], After::Plain { pc });
    }
    // Flat: the instructions before this one fit.
    let mut checked = 0;
    // The load landing after the current instruction: register, local.
    let mut landing: Option<(usize, u32)> = None;
    let mut in_delay = false;
    for k in 0..len {
        let i = words[k];
        let at = at(k);
        let next = at.wrapping_add(4);
        let after = if in_delay {
            After::Delay { slot: at }
        } else {
            After::Plain { pc: next }
        };
        let ops = (
            i >> 26,
            ((i >> 21) & 0x1f) as usize,
            ((i >> 16) & 0x1f) as usize,
            ((i >> 11) & 0x1f) as usize,
        );
        let (opcode, rs, rt, rd) = ops;
        let shamt = ((i >> 6) & 0x1f) as i32;
        let imm = i & 0xffff;
        let imm_se = imm as i16 as i32;
        let class = class(i);
        if layout.flat && k == checked {
            // Not between a branch and its delay slot.
            let mut need = SEGMENT.min(len - k);
            if self::class(words[k + need - 1]) == Class::Branch {
                need += 1;
            }
            checked = k + need;
            e.check_segment(need, at, landing);
        }
        // (Not the accesses, nor what may trap or divide by 0.)
        let alone = class == Class::Branch
            || class == Class::Native
                && opcode < 0x20
                && opcode != 0x08
                && !(opcode == 0 && matches!(i & 0x3f, 0x1a | 0x1b | 0x20 | 0x22));
        e.fetch(at, icache, hit(k), alone);
        match class {
            Class::Gte if !layout.flat => {
                if opcode == 0x3a && ram.is_some() {
                    e.reg(rs);
                    e.c.i32_const(imm_se).op(op::I32_ADD).local_set(ADDR);
                }
                e.interpret(i, at, in_delay, landing, exec, bound[k + 1], None);
                landing = None;
                if let (0x3a, Some((lo, hi))) = (opcode, ram) {
                    // Its own code written: out.
                    e.c.local_get(ADDR)
                        .i32_const(0x1fff_ffff)
                        .op(op::I32_AND)
                        .i32_const(0x0080_0000)
                        .op(op::I32_LT_U);
                    e.c.local_get(ADDR)
                        .i32_const(layout.ram_mask as i32)
                        .op(op::I32_AND)
                        .i32_const(lo as i32)
                        .op(op::I32_SUB)
                        .i32_const((hi - lo) as i32)
                        .op(op::I32_LT_U)
                        .op(op::I32_AND)
                        .hint(false)
                        .if_();
                    e.depth += 1;
                    e.leave(after, None);
                    e.depth -= 1;
                    e.c.op(op::END);
                }
            }
            Class::Pure | Class::Stop | Class::Load | Class::Gte
                if layout.flat || class == Class::Stop || class == Class::Load && (in_delay || rt == 0) =>
            {
                e.hand_over(i, at, in_delay, landing);
                landing = None;
            }
            Class::Pure | Class::Stop | Class::Load | Class::Gte => {
                let adopt = (class == Class::Load).then_some(LOADED[k % 2]);
                e.interpret(i, at, in_delay, landing, exec, bound[k + 1], adopt);
                landing = adopt.map(|local| (rt, local));
            }
            Class::Native => {
                native += 1;
                let mine = LOADED[k % 2];
                let mut issued: Option<(usize, u32)> = None;
                let mut smc = false;
                let mut wrote = 0;
                match opcode {
                    0x08 => {
                        wrote = rt;
                        e.reg(rs);
                        e.c.i32_const(imm_se).op(op::I32_ADD).local_tee(RET);
                        e.reg(rs);
                        e.c.op(if imm_se < 0 { op::I32_GT_S } else { op::I32_LT_S });
                        e.trap(i, at, in_delay, landing);
                        e.set_reg_from(rt, RET);
                    }
                    0x00 if matches!(i & 0x3f, 0x20 | 0x22) => {
                        wrote = rd;
                        let sub = i & 0x3f == 0x22;
                        e.reg(rs);
                        e.reg(rt);
                        e.c.op(if sub { op::I32_SUB } else { op::I32_ADD }).local_set(RET);
                        // The operands' signs the same (ADD) or not (SUB),
                        // the result's another.
                        e.reg(rs);
                        e.c.local_get(RET).op(op::I32_XOR);
                        e.reg(rt);
                        if sub {
                            e.reg(rs);
                        } else {
                            e.c.local_get(RET);
                        }
                        e.c.op(op::I32_XOR).op(op::I32_AND).i32_const(0).op(op::I32_LT_S);
                        e.trap(i, at, in_delay, landing);
                        e.set_reg_from(rd, RET);
                    }
                    0x00 if matches!(i & 0x3f, 0x10..=0x1b) => wrote = e.multiplier(i, at, in_delay, landing),
                    0x00 => {
                        wrote = rd;
                        let f = i & 0x3f;
                        e.set_reg(rd, |e| {
                            match f {
                                0x00 | 0x02 | 0x03 => {
                                    e.reg(rt);
                                    e.c.i32_const(shamt);
                                }
                                0x04 | 0x06 | 0x07 => {
                                    e.reg(rt);
                                    e.reg(rs);
                                }
                                _ => {
                                    e.reg(rs);
                                    e.reg(rt);
                                }
                            }
                            match f {
                                0x00 | 0x04 => e.c.op(op::I32_SHL),
                                0x02 | 0x06 => e.c.op(op::I32_SHR_U),
                                0x03 | 0x07 => e.c.op(op::I32_SHR_S),
                                0x21 => e.c.op(op::I32_ADD),
                                0x23 => e.c.op(op::I32_SUB),
                                0x24 => e.c.op(op::I32_AND),
                                0x25 => e.c.op(op::I32_OR),
                                0x26 => e.c.op(op::I32_XOR),
                                0x27 => e.c.op(op::I32_OR).i32_const(-1).op(op::I32_XOR),
                                0x2a => e.c.op(op::I32_LT_S),
                                _ => e.c.op(op::I32_LT_U),
                            };
                        });
                    }
                    0x09..=0x0f => {
                        wrote = rt;
                        e.set_reg(rt, |e| {
                            if opcode == 0x0f {
                                e.c.i32_const((imm << 16) as i32);
                                return;
                            }
                            e.reg(rs);
                            match opcode {
                                0x09 => e.c.i32_const(imm_se).op(op::I32_ADD),
                                0x0a => e.c.i32_const(imm_se).op(op::I32_LT_S),
                                0x0b => e.c.i32_const(imm_se).op(op::I32_LT_U),
                                0x0c => e.c.i32_const(imm as i32).op(op::I32_AND),
                                0x0d => e.c.i32_const(imm as i32).op(op::I32_OR),
                                _ => e.c.i32_const(imm as i32).op(op::I32_XOR),
                            };
                        });
                    }
                    _ => {
                        // Loads and stores: RAM or the scratchpad, aligned
                        // (stores: the cache not isolated), else the
                        // interpreter (and the block stops).
                        let store = opcode >= 0x28;
                        e.reg(rs);
                        e.c.i32_const(imm_se).op(op::I32_ADD).local_set(ADDR);
                        if layout.flat {
                            smc = e.access_ram(i, at, in_delay, landing, ram, mine);
                            if !store && rt != 0 {
                                issued = Some((rt, mine));
                            }
                        } else {
                            smc = e.access(i, at, in_delay, landing, ram, mine, exec, bound[k + 1], idle);
                            if !store && rt != 0 {
                                issued = Some((rt, mine));
                            }
                        }
                    }
                }
                // The previous load lands, unless this instruction wrote
                // the register.
                if let Some((reg, local)) = landing
                    && reg != wrote
                {
                    e.set_reg_from(reg, local);
                }
                e.commit(after, issued, smc);
                landing = issued;
            }
            Class::Branch => {
                native += 1;
                let delay = next;
                let mut link = None;
                // TAKEN and NEXT.
                match opcode {
                    0x00 => {
                        // JR, JALR: always taken.
                        e.reg(rs);
                        e.c.local_set(NEXT);
                        e.c.i32_const(1).local_set(TAKEN);
                        if i & 0x3f == 0x09 {
                            link = Some(rd);
                        }
                    }
                    0x02 | 0x03 => {
                        let target = (at.wrapping_add(4) & 0xf000_0000) | ((i & 0x3ff_ffff) << 2);
                        e.c.i32_const(target as i32).local_set(NEXT);
                        e.c.i32_const(1).local_set(TAKEN);
                        if opcode == 0x03 {
                            link = Some(31);
                        }
                    }
                    _ => {
                        let target = delay.wrapping_add((imm_se << 2) as u32);
                        match opcode {
                            0x01 => {
                                let ge = (i >> 16) & 1 != 0;
                                e.reg(rs);
                                e.c.i32_const(0).op(if ge { op::I32_GE_S } else { op::I32_LT_S });
                                if (i >> 17) & 0xf == 0x8 {
                                    link = Some(31);
                                }
                            }
                            0x04 | 0x05 => {
                                e.reg(rs);
                                e.reg(rt);
                                e.c.op(if opcode == 0x04 { op::I32_EQ } else { op::I32_NE });
                            }
                            0x06 => {
                                e.reg(rs);
                                e.c.i32_const(0).op(op::I32_LE_S);
                            }
                            _ => {
                                e.reg(rs);
                                e.c.i32_const(0).op(op::I32_GT_S);
                            }
                        }
                        e.c.local_tee(TAKEN);
                        e.c.if_i32().i32_const(target as i32).op(op::ELSE);
                        e.c.i32_const(delay.wrapping_add(4) as i32).op(op::END).local_set(NEXT);
                    }
                }
                let wrote = link.unwrap_or(0);
                if let Some(r) = link {
                    e.set_reg(r, |e| {
                        e.c.i32_const(delay.wrapping_add(4) as i32);
                    });
                }
                if let Some((reg, local)) = landing
                    && reg != wrote
                {
                    e.set_reg_from(reg, local);
                }
                landing = None;
                // (The block never leaves here: between it and its slot.)
                e.commit(After::Plain { pc: delay }, None, false);
                in_delay = true;
                continue;
            }
        }
        if in_delay {
            if k + 1 == len {
                break;
            }
            // A conditional branch: taken, the block leaves for its
            // destination; not, it goes on.
            e.c.local_get(TAKEN).if_();
            e.depth += 1;
            e.leave_on(After::Delay { slot: at }, landing);
            e.depth -= 1;
            e.c.op(op::END);
        }
        in_delay = false;
    }
    // The end: the next instruction, or the branch's destination.
    let last = pc.wrapping_add(4 * len as u32);
    let end = if in_delay {
        After::Delay {
            slot: last.wrapping_sub(4),
        }
    } else {
        After::Plain { pc: last }
    };
    // Back to the start, the branch taken (and no load in flight: a block
    // starts with none).
    if back && in_delay && landing.is_none() {
        e.count_all();
        if idle {
            // A loop that does the same every round (waiting for memory
            // to change: only something outside the CPU can, at the bus's
            // deadline): the whole rounds left before the deadline at
            // once, as long as the last (the second or a later one: the
            // first may have filled the instruction cache).
            e.c.local_get(TAKEN).if_();
            e.c.local_get(ROUNDS).if_();
            // RET: the round's cycles; ADDR: how many more fit.
            e.c.local_get(PEND).local_get(START).op(op::I32_SUB).local_set(RET);
            e.c.local_get(BUS)
                .mem(op::I32_LOAD, 2, layout.deadline)
                .local_get(PEND)
                .op(op::I32_SUB)
                .local_get(RET)
                .op(op::I32_DIV_U)
                .local_set(ADDR);
            e.c.local_get(ADDR).local_get(RET).op(op::I32_MUL).local_set(RET);
            e.c.local_get(PEND).local_get(RET).op(op::I32_ADD).local_set(PEND);
            e.c.local_get(N)
                .local_get(ADDR)
                .i32_const(len as i32)
                .op(op::I32_MUL)
                .op(op::I32_ADD)
                .local_set(N);
            e.c.op(op::END);
            e.c.i32_const(1).local_set(ROUNDS);
            e.c.local_get(PEND).local_set(START);
            e.c.op(op::END);
        }
        e.c.local_get(TAKEN);
        if layout.flat {
            // Each round lands at the start: past the soft deadline, the
            // run ends there.
            e.c.local_get(PEND).local_get(SOFT).op(op::I32_LT_U).op(op::I32_AND);
        }
        e.c.br_if(0);
    }
    let last_class = class(words[len - 1]);
    if last_class != Class::Stop && !(layout.flat && matches!(last_class, Class::Load | Class::Gte | Class::Pure)) {
        e.leave_on(end, landing);
    }
    // The loop's end, then the block's.
    e.c.op(op::END);
    e.c.op(op::END);
    e.end();
    e.c.op(op::RETURN).op(op::END);
    e.handed_over(exec);
    e.c.op(op::END);
    Some(Compiled {
        code: e.c,
        len: len as u32,
        native,
    })
}

/// A module of compiled blocks, exporting them as `b0`, `b1`... in order:
/// `(cpu, bus) -> instructions run`, calling the interpreter's function
/// (type 1) through the table.
pub fn batch(blocks: &[&Code]) -> Vec<u8> {
    let types = [
        FuncType {
            params: &[I32, I32],
            results: &[I32],
        },
        FuncType {
            params: &[I32, I32, I32, I32, I32],
            results: &[I32],
        },
    ];
    let locals: &[(u32, u8)] = &[(2, I32), (1, I64), (11, I32), (31, I32), (8, I32), (1, I64)];
    let funcs: Vec<_> = blocks.iter().map(|&c| (locals, c)).collect();
    wasm::module_of(&types, &funcs, "r3000.block")
}

#[cfg(test)]
mod idle_tests {
    use super::idle_loop;

    const NOP: u32 = 0;

    fn lw(rt: u32, base: u32) -> u32 {
        (0x23 << 26) | (base << 21) | (rt << 16)
    }

    fn slt(rd: u32, rs: u32, rt: u32) -> u32 {
        (rs << 21) | (rt << 16) | (rd << 11) | 0x2a
    }

    fn bne(rs: u32, rt: u32) -> u32 {
        (0x05 << 26) | (rs << 21) | (rt << 16) | 0xfffc
    }

    fn addiu(rt: u32, rs: u32, imm: i16) -> u32 {
        (0x09 << 26) | (rs << 21) | (rt << 16) | u32::from(imm as u16)
    }

    fn sw(rt: u32, base: u32) -> u32 {
        (0x2b << 26) | (base << 21) | (rt << 16)
    }

    #[test]
    fn a_wait_for_memory_is_idle() {
        // lw v0, 0(gp); nop; slt v0, v0, a0; bne v0, zero, start; nop
        assert!(idle_loop(&[lw(2, 28), NOP, slt(2, 2, 4), bne(2, 0), NOP]));
    }

    #[test]
    fn a_countdown_is_not() {
        assert!(!idle_loop(&[addiu(8, 8, -1), bne(8, 0), NOP]));
    }

    #[test]
    fn a_store_is_not() {
        assert!(!idle_loop(&[lw(2, 28), sw(2, 29), bne(2, 0), NOP]));
    }

    #[test]
    fn a_read_in_the_load_delay_is_not() {
        // The branch sees the last round's value.
        assert!(!idle_loop(&[lw(2, 28), bne(2, 0), NOP]));
    }
}
