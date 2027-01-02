//! Compiles a VU microprogram (VU1's, or VU0's) into a WebAssembly function,
//! and those it calls (see `groups`):
//! `(vu: i32, data: i32, gif: i32, gs: i32) -> i32`, which runs the program
//! from its start on the `Vu` at `vu` (its data memory at `data`), and
//! returns 0 when it ended, or 1 when it stopped for the interpreter to go
//! on (at `vu.pc`, after `vu.run_n` instructions; see `Vu::run`).
//!
//! The program is the blocks reachable from its start: straight runs of
//! instructions ending at a branch and its delay slot, or at an E bit and
//! the instruction after it. A loop dispatches on the PC between them; a
//! PC no block starts at (a jump through a register elsewhere) stops the
//! program there. So do the rare cases the blocks leave to the interpreter:
//! a branch in a delay slot, an E bit on a branch or before one.
//!
//! Each instruction does what the interpreter's does, in the same order:
//! Q's latency, the upper instruction's result (on four lanes at once,
//! with the PS2's float rules and its MAC flags), the lower instruction,
//! the upper's result committed, the flags recorded for the flag
//! instructions four later. Most lower instructions are compiled; the rare
//! ones (most of the EFU's, XGKICK, the random numbers) call the
//! interpreter's.

use std::collections::{BTreeMap, VecDeque};
use std::mem::offset_of;

use crate::ee::jit::wasm::{self, Code, FuncType, I32, op, uleb};
use crate::vu::{Flags, PendingP, PendingQ, Vu};

const V128: u8 = 0x7B;

/// Opcodes the shared encoder does not name.
const LOOP: u8 = 0x03;
const BR_TABLE: u8 = 0x0E;
const CALL: u8 = 0x10;
const F32_EQ: u8 = 0x5B;
const F32_ABS: u8 = 0x8B;
const F32_SQRT: u8 = 0x91;
const F32_DIV: u8 = 0x95;
const I32_REINTERPRET_F32: u8 = 0xBC;
const I32_EXTEND16_S: u8 = 0xC1;
const F32_REINTERPRET_I32: u8 = 0xBE;

/// SIMD opcodes (after the 0xFD prefix).
mod simd {
    pub const LOAD: u32 = 0x00;
    pub const STORE: u32 = 0x0B;
    pub const CONST: u32 = 0x0C;
    pub const SHUFFLE: u32 = 0x0D;
    pub const I32X4_SPLAT: u32 = 0x11;
    pub const F32X4_SPLAT: u32 = 0x13;
    pub const F32X4_EXTRACT: u32 = 0x1F;
    pub const F32X4_REPLACE: u32 = 0x20;
    pub const I32X4_EQ: u32 = 0x37;
    pub const I32X4_NE: u32 = 0x38;
    pub const I32X4_LT_S: u32 = 0x39;
    pub const I32X4_GT_S: u32 = 0x3B;
    pub const F32X4_LT: u32 = 0x43;
    pub const F32X4_GT: u32 = 0x44;
    pub const AND: u32 = 0x4E;
    pub const OR: u32 = 0x50;
    pub const XOR: u32 = 0x51;
    pub const ANDNOT: u32 = 0x4F;
    pub const BITSELECT: u32 = 0x52;
    pub const ANY_TRUE: u32 = 0x53;
    pub const I32X4_ALL_TRUE: u32 = 0xA3;
    pub const I32X4_MIN_S: u32 = 0xB6;
    pub const I32X4_MAX_S: u32 = 0xB8;
    pub const I16X8_NARROW_I32X4_S: u32 = 0x85;
    pub const I8X16_NARROW_I16X8_S: u32 = 0x65;
    pub const I8X16_BITMASK: u32 = 0x64;
    pub const I32X4_BITMASK: u32 = 0xA4;
    pub const I32X4_SHR_S: u32 = 0xAC;
    pub const I32X4_SUB: u32 = 0xB1;
    pub const F32X4_TRUNC: u32 = 0x69;
    pub const I32X4_ADD: u32 = 0xAE;
    pub const I32X4_SHL: u32 = 0xAB;
    pub const I32X4_ABS: u32 = 0xA0;
    pub const I32X4_NEG: u32 = 0xA1;
    pub const F32X4_NEG: u32 = 0xE1;
    pub const F32X4_DEMOTE_F64X2_ZERO: u32 = 0x5E;
    pub const F64X2_PROMOTE_LOW_F32X4: u32 = 0x5F;
    pub const I32X4_EXTRACT: u32 = 0x1B;
    pub const F64X2_GE: u32 = 0x4C;
    pub const I64X2_EXTEND_LOW_I32X4_U: u32 = 0xC9;
    pub const I64X2_EXTEND_HIGH_I32X4_U: u32 = 0xCA;
    pub const I64X2_SHL: u32 = 0xCB;
    pub const F64X2_SQRT: u32 = 0xEF;
    pub const F64X2_DIV: u32 = 0xF3;
    pub const I64X2_SHR_U: u32 = 0xCD;
    pub const I64X2_ADD: u32 = 0xCE;
    pub const F64X2_MIN: u32 = 0xF4;
    pub const F64X2_ADD: u32 = 0xF0;
    pub const F64X2_SUB: u32 = 0xF1;
    pub const F64X2_MUL: u32 = 0xF2;
    pub const F64X2_CONVERT_LOW_I32X4_S: u32 = 0xFE;
    pub const F32X4_MUL: u32 = 0xE6;
    pub const I32X4_TRUNC_SAT_F32X4_S: u32 = 0xF8;
}

/// The function's parameters and locals.
const VU: u32 = 0;
const DATA: u32 = 1;
const GIF: u32 = 2;
const GS: u32 = 3;
const PC: u32 = 4;
const N: u32 = 5;
const T0: u32 = 6;
const T1: u32 = 7;
const COND: u32 = 8;
const TARGET: u32 = 9;
const FLAGS: u32 = 10;
/// DIV's operands (not COND or TARGET: a branch's, when it is in a delay
/// slot).
const DIV_S: u32 = 11;
const DIV_T: u32 = 12;
const I32_LOCALS: u32 = 9;
/// v128 locals: operands, temporaries, the upper result to commit.
const VS: u32 = 13;
const VT: u32 = 14;
const VX: u32 = 15;
const VY: u32 = 16;
const VZ: u32 = 17;
const VUP: u32 = 18;
const V128_LOCALS: u32 = 6;
/// The VI register the last instruction wrote (0: none) and its value
/// before (`Vu::vi_before`), across blocks: for a block starting with a
/// conditional branch, and for the interpreter when the program stops.
const VB_R: u32 = 19;
const VB_V: u32 = 20;
/// The cycle count (`Vu::cycle`) where the block's static count starts
/// (see `Pipe`), and Q's pending result when the compiler does not know it:
/// whether one is pending, the cycle it lands at.
const CYC: u32 = 21;
const QP: u32 = 22;
const XQ: u32 = 23;
/// Scratch for MAC's flags and status's.
const LASTF: u32 = 24;
const ACCF: u32 = 25;
const PROGRAM_I32_LOCALS: u32 = 7;
/// More v128 locals, in programs only. An upper instruction's raw result
/// (1.0 in the lanes it does not write: no flags), and which lanes are not
/// zero or denormal: for its flags, once committed.
const VRAW: u32 = 26;
const VNZ: u32 = 27;
/// MAC and status as the block's upper instructions leave them, kept here
/// until something can see them (`flush_flags`): the last instruction's raw
/// result; and for status's sticky bits, all of theirs since: signs (ORed),
/// lanes never zero (ANDed), and the bits `sanitize` took away (ORed): of a
/// denormal its mantissa, of an infinity (what overflows gives, nothing
/// more) `OVER`. Only for the sticky bits not set already
/// (`Emitter::sticky`).
const LAST: u32 = 28;
const ACC_S: u32 = 29;
const ACC_N: u32 = 30;
const ACC_X: u32 = 31;
/// MADD's halves.
const VP: u32 = 32;
/// The constants of `KONSTS`, set once: browsers build one at each use.
const KONST: u32 = 33;
const KONSTS: [i32; 9] = [ABS, MAX, DENORMAL, SIGN, EXP, ONE, ALIGN_MIN, ALIGN_OVER, ALIGN_G];
const PROGRAM_V128_LOCALS: u32 = 7 + KONSTS.len() as u32 + 1 + 2 * 33 + 1;
/// `rz`'s: f64s' bits down to an f32's mantissa.
const KONST_RZ: u32 = KONST + KONSTS.len() as u32;
/// The VF registers and ACC as the block loaded or wrote them (memory is
/// written at once too), and sanitized.
const REG: u32 = KONST_RZ + 1;
const REG_CLEAN: u32 = REG + 33;
/// A broadcast operand's lanes as f64s (both halves the same).
const VW: u32 = REG_CLEAN + 33;
/// Whether LAST and ACC_* hold flags from the blocks before.
const HELD: u32 = VW + 1;
/// What the group's function returns when no block of its own comes next.
const OUT: u32 = HELD + 1;
/// The VI registers as the block loaded or wrote them (memory is written
/// at once too), their 16 bits (VI0's unused).
const VI_L: u32 = OUT + 1;
/// The instruction the run may not go past (`Vu::run_limit`).
const LIMIT: u32 = VI_L + 16;
/// The flags an instruction of the block left that a later one reads, known
/// when compiling (see `Flag`): clip's, MAC's, status's, by its place in the
/// block, modulo 4 (they are read by the fourth after it at the latest).
const SEEN: u32 = LIMIT + 1;
/// The clip flag, as the block loaded or wrote it (memory too).
const CLIP: u32 = SEEN + 12;
/// Whether the clip flag has not changed for four instructions: then the
/// flag history's four are it, and are not written (`unsettle` does).
const SETTLED: u32 = CLIP + 1;
/// The VF registers (a bit each) whose result may not be ready yet at the
/// cycle CYC counts from: the others' wait is not looked for.
const PENDING: u32 = SETTLED + 1;
/// Functions' results, besides 0 (the program ended): stopped for the
/// interpreter; and, groups' only, on to another group's block.
const STOPPED: i32 = 1;
const LEFT_GROUP: i32 = 2;
/// VU0 waits for the EE (`Ran::Spun`).
pub(super) const SPUN: i32 = 3;

/// Instructions in a group of blocks, about (see `groups`).
const GROUP: u32 = 400;
const RZ: [i32; 4] = [0xE000_0000_u32 as i32, -1, 0xE000_0000_u32 as i32, -1];

/// The helper's type index (see `VuBackend::helper_index`).
const HELPER_TYPE: u32 = 1;
/// The quotient's (see `VuBackend::quotient_index`).
const QUOTIENT_TYPE: u32 = 2;

/// Instructions compiled per program, at most (the rest is interpreted).
const MAX_INSTRUCTIONS: usize = 4096;

const SIGN: i32 = i32::MIN;
const EXP: i32 = 0x7F80_0000;
const MAX: i32 = 0x7F7F_FFFF;
const ABS: i32 = i32::MAX;
/// The largest denormal.
const DENORMAL: i32 = 0x007F_FFFF;
const ONE: i32 = 0x3F80_0000;
/// What an infinity has and the largest number has not.
const OVER: i32 = 0x0080_0000;

/// Status's sticky bits (its bits 6 to 9): a result was zero, negative,
/// underflowed, overflowed.
const STICKY_Z: u32 = 1;
const STICKY_S: u32 = 2;
const STICKY_U: u32 = 4;
const STICKY_O: u32 = 8;
/// `align`'s: the least exponent it scales by; 1 / g's and g's from the
/// larger exponent (151 - E + 127 and E - 151 + 127, in place).
const ALIGN_MIN: i32 = 25 << 23;
const ALIGN_OVER: i32 = (278_u32 << 23) as i32;
const ALIGN_G: i32 = 24 << 23;

/// Which flags go to the history (`Emitter::history`).
const HISTORY_CLIP: u8 = 1;
const HISTORY_ALL: u8 = 3;

/// A flag register, as the flag instructions read them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag {
    Clip,
    Mac,
    Status,
}

/// The flags of a block's instructions that are read, found by compiling it
/// once for nothing: when each is ready depends on the stalls.
#[derive(Default)]
struct Plan {
    /// For each instruction: what of its flags goes to the history in
    /// memory, for a flag instruction whose choice is left to run time; and
    /// whether the clip flag's may be left out if `SETTLED`.
    history: Vec<u8>,
    /// What is kept in `SEEN` (bits by `Flag`).
    kept: Vec<u8>,
    /// For a flag instruction: the one whose flags it sees, if known.
    source: Vec<Option<u32>>,
    /// The block's instructions from this one on have their clip flag written
    /// even if `SETTLED`: it is not at the block's end.
    always: u32,
    /// A clip flag changed in the block is read, or the history written in
    /// part: the history must be in memory.
    unsettle: bool,
}

/// ACC's place in `Emitter::clean`.
const ACC: usize = 32;
/// Where VF register `r`, or ACC, is in the `Vu`.
fn reg_at(r: usize) -> u32 {
    if r == ACC { field(offset_of!(Vu, acc)) } else { vf(r) }
}

/// What is known of the registers before a block: VF0 only.
const UNKNOWN: [u8; 33] = {
    let mut c = [0; 33];
    c[0] = 0xF;
    c
};

/// A compiled program: its module, and the instructions it was compiled
/// from (PC, the 64-bit word), to check it against micro memory.
pub struct Compiled {
    pub module: Vec<u8>,
    pub words: Vec<(u32, u64)>,
    /// The PCs its blocks start at (where it can be entered, its jumps
    /// through registers included).
    pub starts: Vec<u32>,
    /// It runs only with these sticky flags set (`sticky_flags`).
    pub sticky: u32,
    /// It may clear them: compiled for none.
    pub clears: bool,
}

fn field(offset: usize) -> u32 {
    offset as u32
}

fn vf(r: usize) -> u32 {
    field(offset_of!(Vu, vf)) + 16 * r as u32
}

fn vi(r: usize) -> u32 {
    field(offset_of!(Vu, vi)) + 2 * r as u32
}

/// How `rz_binary` and `rz_madd` promote their second operand.
#[derive(Clone, Copy)]
enum Operand64 {
    Halves,
    Low,
    Kept,
}

/// What a lower instruction is to the program's flow.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    None,
    /// B, BAL: to a fixed target.
    Jump(u32),
    /// JR, JALR: to a register's address.
    Register,
    /// IBEQ...: to a fixed target, or on.
    Cond(u32),
}

/// The instruction at `pc`: (upper, lower).
fn word_at(micro: &[u8], pc: u32) -> u64 {
    let at = pc as usize * 8;
    u64::from_le_bytes(micro[at..at + 8].try_into().unwrap_or_default())
}

fn flow(upper: u32, lower: u32, pc: u32, wrap: u32) -> Flow {
    if upper & (1 << 31) != 0 {
        return Flow::None;
    }
    let imm11 = ((lower & 0x7FF) as i32) << 21 >> 21;
    let target = ((pc.wrapping_add(1) as i32).wrapping_add(imm11) as u32) & wrap;
    match lower >> 25 {
        0x20 | 0x21 => Flow::Jump(target),
        0x24 | 0x25 => Flow::Register,
        0x28 | 0x29 | 0x2C..=0x2F => Flow::Cond(target),
        _ => Flow::None,
    }
}

const E_BIT: u32 = 1 << 30;
/// The T bit: left to the interpreter (FBRST may have it end the program).
const T_BIT: u32 = 1 << 27;

/// A block: its first instruction, how many it runs, and where it goes.
struct Block {
    start: u32,
    len: u32,
    end: End,
    /// VU0's, ending with a branch: the targets, first and last, that make
    /// a loop changing nothing (`vu::spins`), where the program pauses.
    spin: Option<(u32, u32)>,
}

enum End {
    /// To the block (or the interpreter) at a PC: static, or computed
    /// (TARGET), or the condition's (COND: target, else the fall-through).
    Goto(u32),
    Computed,
    Cond {
        target: u32,
        next: u32,
    },
    /// The program ends; pc after it.
    Done(u32),
    /// Stop before the instruction at this PC, for the interpreter.
    Stop(u32),
}

/// Finds the blocks reachable from `start`, and from `entries` (PCs that
/// jumps through registers were found going to).
fn blocks(micro: &[u8], start: u32, entries: &[u32], wrap: u32) -> Vec<Block> {
    let mut out = Vec::new();
    let mut seen = BTreeMap::new();
    let mut todo: VecDeque<u32> = std::iter::once(start)
        .chain(entries.iter().map(|&e| e & wrap))
        .collect();
    let mut total = 0;
    while let Some(first) = todo.pop_front() {
        if seen.contains_key(&first) || total >= MAX_INSTRUCTIONS {
            continue;
        }
        seen.insert(first, out.len());
        let mut pc = first;
        let mut len = 0;
        let end = loop {
            if total + len as usize >= MAX_INSTRUCTIONS {
                break End::Stop(pc);
            }
            let w = word_at(micro, pc);
            let (upper, lower) = ((w >> 32) as u32, w as u32);
            let next = (pc + 1) & wrap;
            let w2 = word_at(micro, next);
            let (upper2, lower2) = ((w2 >> 32) as u32, w2 as u32);
            let f = flow(upper, lower, pc, wrap);
            let f2 = flow(upper2, lower2, next, wrap);
            if upper & T_BIT != 0 || ((upper & E_BIT != 0 || f != Flow::None) && upper2 & T_BIT != 0) {
                break End::Stop(pc);
            }
            if upper & E_BIT != 0 {
                // This one and the next, then the end: its PC the target of
                // a branch in this one. (Other branches: the interpreter's.)
                let after = match f {
                    Flow::None => (next + 1) & wrap,
                    Flow::Jump(t) => t,
                    Flow::Register | Flow::Cond(_) => break End::Stop(pc),
                };
                if f2 != Flow::None {
                    break End::Stop(pc);
                }
                len += 2;
                break End::Done(after);
            }
            if f != Flow::None {
                // The branch and its delay slot (not a branch, no E bit).
                if f2 != Flow::None || upper2 & E_BIT != 0 {
                    break End::Stop(pc);
                }
                len += 2;
                let after = (next + 1) & wrap;
                if (lower >> 25) & 1 == 1 && matches!(f, Flow::Jump(_) | Flow::Register) {
                    // BAL, JALR: where the subroutine returns.
                    todo.push_back(after);
                }
                break match f {
                    Flow::Jump(t) => {
                        todo.push_back(t);
                        End::Goto(t)
                    }
                    Flow::Register => End::Computed,
                    Flow::Cond(t) => {
                        todo.push_back(t);
                        todo.push_back(after);
                        End::Cond { target: t, next: after }
                    }
                    Flow::None => unreachable!(),
                };
            }
            len += 1;
            pc = next;
            // A long straight run goes on in another block.
            if len >= 256 {
                todo.push_back(pc);
                break End::Goto(pc);
            }
        };
        total += len as usize;
        let last = (first + len.max(1) - 1) & wrap;
        let vu0 = micro.len() == 4096;
        let spin = (0..=8)
            .map_while(|d| last.checked_sub(d).filter(|&from| crate::vu::spins(micro, from, last)))
            .last()
            .filter(|_| vu0 && len >= 2)
            .map(|from| (from, last));
        out.push(Block {
            start: first,
            len,
            end,
            spin,
        });
    }
    out
}

/// Whether one of the next `n` instructions run after `end` reads flags, or
/// the program ends, stops or goes anywhere before `n` have.
fn needed_after(
    end: &End,
    n: u32,
    blocks: &[Block],
    index: &BTreeMap<u32, u32>,
    flags_read: &impl Fn(u32) -> u8,
) -> u8 {
    let from = |pc: u32| {
        let Some(&k) = index.get(&pc) else {
            return HISTORY_ALL;
        };
        let b = &blocks[k as usize];
        let here = (0..b.len.min(n)).fold(0, |h, j| h | flags_read(b.start + j));
        if b.len < n && b.spin.is_some() {
            HISTORY_ALL
        } else if b.len < n {
            here | needed_after(&b.end, n - b.len, blocks, index, flags_read)
        } else {
            here
        }
    };
    match *end {
        End::Goto(t) => from(t),
        End::Cond { target, next } => from(target) | from(next),
        End::Computed | End::Done(_) | End::Stop(_) => HISTORY_ALL,
    }
}

/// The blocks, by address, in groups compiled to a function each, of about
/// `GROUP` instructions. Browsers optimise a function at a time, and large
/// ones late or never (Firefox counts its turns against its size), while
/// most of a program hardly runs. Blocks keep nothing in locals for one
/// another that memory does not have, so that going to another group costs
/// little; but a loop shorter than a group is not cut.
fn groups(blocks: &[Block]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.sort_by_key(|&k| blocks[k].start);
    // The loops: from a branch's target to the block it ends.
    let loops: Vec<(u32, u32)> = blocks
        .iter()
        .filter_map(|b| match b.end {
            End::Goto(t) | End::Cond { target: t, .. } if t <= b.start && b.start - t < GROUP => Some((t, b.start)),
            _ => None,
        })
        .collect();
    let mut out = vec![Vec::new()];
    let mut size = 0;
    for k in order {
        let b = &blocks[k];
        let cuts = loops.iter().any(|&(from, to)| from < b.start && b.start <= to);
        if size > 0 && size + b.len > GROUP && (!cuts || size > 2 * GROUP) {
            out.push(Vec::new());
            size = 0;
        }
        size += b.len;
        out.last_mut().expect("a group").push(k);
    }
    out
}

/// The program's function: calls the function of the group with the block at
/// `vu.pc` until the program ends, or no block is there.
fn dispatcher(blocks: &[Block], groups: &[Vec<usize>], wrap: u32) -> Code {
    const OUT: u32 = 4;
    let mut code = Code::default();
    let n = groups.len() as u32;
    let mut place = vec![n; wrap as usize + 1];
    for (g, group) in groups.iter().enumerate() {
        for &k in group {
            place[blocks[k].start as usize] = g as u32;
        }
    }
    code.op(LOOP).op(0x40);
    for _ in 0..=n {
        code.block();
    }
    code.local_get(VU)
        .mem(op::I32_LOAD, 2, field(offset_of!(Vu, pc)))
        .op(BR_TABLE);
    uleb(&mut code.bytes, u64::from(wrap) + 1);
    for &g in &place {
        uleb(&mut code.bytes, u64::from(g));
    }
    uleb(&mut code.bytes, u64::from(n));
    for g in 0..n {
        code.op(op::END);
        code.local_get(VU).local_get(DATA).local_get(GIF).local_get(GS);
        code.op(CALL);
        uleb(&mut code.bytes, u64::from(g));
        code.local_tee(OUT).i32_const(LEFT_GROUP).op(op::I32_EQ);
        code.br_if(n - g).local_get(OUT).op(op::RETURN);
    }
    code.op(op::END).op(op::END);
    code.i32_const(STOPPED).op(op::END);
    code
}

/// The sticky flags set in status `status`, for `compile`.
pub(super) fn sticky_flags(status: u32) -> u32 {
    status >> 6 & 0xF
}

/// Compiles the program at `start` (in 64-bit units) of a VU's micro memory,
/// for a data memory of `qwords` quadwords (1024 for VU1, 256 for VU0).
/// `helpers`: the function-table indices of `helpers::lower` and
/// `helpers::quotient`; `entries`: more PCs to start blocks at (see
/// `blocks`). `exact`: adds and subtracts as the console computes them
/// (`Vu::exact_adds`); `divider`: DIV, SQRT, RSQRT, ELENG and ERLENG as its
/// divider and square root unit does (`Vu::exact_divider`). `sticky`: the
/// sticky flags set when it starts (`sticky_flags`), for code that does not
/// work those out again (`Compiled::sticky`: it runs only with them set).
#[allow(clippy::too_many_arguments)]
pub fn compile(
    micro: &[u8],
    start: u32,
    entries: &[u32],
    qwords: u32,
    helpers: [u32; 2],
    exact: bool,
    divider: bool,
    sticky: u32,
) -> Option<Compiled> {
    let wrap = (micro.len() / 8).max(1) as u32 - 1;
    let start = start & wrap;
    let blocks = blocks(micro, start, entries, wrap);
    if blocks.is_empty() {
        return None;
    }
    let mut words = Vec::new();
    let index: BTreeMap<u32, u32> = blocks.iter().enumerate().map(|(k, b)| (b.start, k as u32)).collect();
    // An XGKICK's packet goes when the next instruction ends (`Vu::kick_on`):
    // after the next in its block, or, a block's last, after the first of
    // whichever block runs next, if the program has such an XGKICK.
    let kick_ends_block = blocks
        .iter()
        .any(|b| b.len != 0 && crate::vu::is_xgkick(word_at(micro, (b.start + b.len - 1) & wrap)));
    let vi_before = field(offset_of!(Vu, vi_before));
    // Only FSSET clears them, in a program: none set stays so with one.
    let clears = blocks
        .iter()
        .flat_map(|b| (0..b.len).map(|k| word_at(micro, (b.start + k) & wrap)))
        .any(|w| w >> 63 == 0 && w as u32 >> 25 == 0x15);
    let sticky = if clears { 0 } else { sticky };
    let groups = groups(&blocks);
    let mut codes = Vec::new();
    for group in &groups {
        let n = group.len() as u32;
        let mut e = Emitter {
            code: Code::default(),
            vu: VU,
            helper: helpers[0],
            quotient: helpers[1],
            exact,
            divider,
            sticky,
            wrap,
            qmask: qwords.max(1) - 1,
            cond_early: false,
            pipe: Pipe::new(true),
            at: 0,
            history: HISTORY_ALL,
            flags_pending: 0,
            flags_before: false,
            held: [false; 33],
            held_clean: [false; 33],
            held_vi: [false; 16],
            clean: UNKNOWN,
            up_clean: 0xF,
            i_known: None,
            plan: Plan::default(),
            planning: false,
            ready: Vec::new(),
            clips_from: u32::MAX,
            held_clip: false,
        };

        // The PC, N, the VI register written before, the cycle count and Q's
        // pending result in locals; the dispatch loop.
        for (at, local) in [
            (field(offset_of!(Vu, pc)), PC),
            (field(offset_of!(Vu, run_n)), N),
            (field(offset_of!(Vu, run_limit)), LIMIT),
            (vi_before + field(offset_of!(crate::vu::ViBefore, reg)), VB_R),
            (vi_before + field(offset_of!(crate::vu::ViBefore, value)), VB_V),
        ] {
            e.load_vu_i32(at);
            e.code.local_set(local);
        }
        e.code.i32_const(LEFT_GROUP).local_set(OUT);
        e.load_vu_i32(field(offset_of!(Vu, cycle)));
        e.code.local_set(CYC);
        e.load_vu_i32(field(offset_of!(Vu, pending_q) + offset_of!(PendingQ, left)));
        e.code.local_tee(T0).i32_const(0).op(op::I32_NE).local_set(QP);
        e.code.local_get(CYC).local_get(T0).op(op::I32_ADD).local_set(XQ);
        for (k, v) in KONSTS.into_iter().enumerate() {
            e.v128_const([v; 4]);
            e.code.local_set(KONST + k as u32);
        }
        e.v128_const(RZ);
        e.code.local_set(KONST_RZ);
        e.no_flags_held();
        e.code.i32_const(0).local_set(SETTLED);
        e.code.i32_const(-1).local_set(PENDING);
        e.code.op(LOOP).op(0x40);
        e.code.block(); // the stop
        for _ in 0..n {
            e.code.block();
        }
        // The table, over the group's PCs: a block's index, else the stop.
        let low = blocks[group[0]].start;
        let high = blocks[group[group.len() - 1]].start;
        let place: BTreeMap<u32, u32> = group
            .iter()
            .enumerate()
            .map(|(k, &b)| (blocks[b].start, k as u32))
            .collect();
        e.code.local_get(PC).i32_const(low as i32).op(op::I32_SUB).op(BR_TABLE);
        uleb(&mut e.code.bytes, u64::from(high - low) + 1);
        for pc in low..=high {
            uleb(&mut e.code.bytes, u64::from(place.get(&pc).copied().unwrap_or(n)));
        }
        uleb(&mut e.code.bytes, u64::from(n));
        // The flags of the instructions a flag instruction may read (the four
        // before it) go to the history, and those of the program's last four.
        // FCEQ, FCAND, FCOR and FCGET read only the clip flag's.
        let flags_read = |at: u32| {
            let w = word_at(micro, at & wrap);
            if (w >> 32) as u32 & (1 << 31) != 0 {
                return 0;
            }
            match w as u32 >> 25 {
                0x10 | 0x12 | 0x13 | 0x1C => HISTORY_CLIP,
                0x14 | 0x16..=0x18 | 0x1A | 0x1B => HISTORY_ALL,
                _ => 0,
            }
        };
        for (k, b) in group.iter().map(|&b| &blocks[b]).enumerate() {
            e.code.op(op::END);
            // Where the block's code falls through to: the next block's.
            let next_block = group.get(k + 1).map(|&nb| blocks[nb].start);
            // A block branching to itself (a loop): in a loop of its own, so
            // the branch back is a branch, not the dispatch's table.
            let self_loop = matches!(b.end, End::Goto(t) | End::Cond { target: t, .. } if t == b.start);
            if self_loop {
                e.code.op(LOOP).op(0x40);
            }
            let k = k as u32;
            // From here: depth 0 is the next block's label (or the block's
            // loop, then 1), then the stop, then the dispatch loop.
            let (stop, dispatch) = (n - 1 - k + u32::from(self_loop), n - k + u32::from(self_loop));
            // The last four instructions' flags: what the blocks after read.
            let mut after: Vec<u8> = (0..b.len)
                .map(|k| {
                    if k + 4 < b.len {
                        0
                    } else if b.spin.is_some() {
                        HISTORY_ALL
                    } else {
                        needed_after(&b.end, k + 5 - b.len, &blocks, &index, &flags_read)
                    }
                })
                .collect();
            let changes_clip = |k: u32| {
                let w = word_at(micro, (b.start + k) & wrap);
                crate::vu::is_clip((w >> 32) as u32) || w >> 63 == 0 && w as u32 >> 25 == 0x11
            };
            e.clips_from = (0..b.len).find(|&k| changes_clip(k)).unwrap_or(u32::MAX);
            let needed = after.iter().fold(0, |a, b| a | b);
            // Only the clip flag's, and it does not change in them.
            let settles = needed == HISTORY_CLIP && b.len >= 4 && !(b.len - 4..b.len).any(changes_clip);
            if settles {
                after.fill(0);
            }
            e.plan = Plan {
                history: vec![0; b.len as usize],
                kept: vec![0; b.len as usize],
                source: vec![None; b.len as usize],
                always: if needed != 0 && !settles && b.len >= 4 {
                    b.len - 4
                } else {
                    b.len
                },
                // (Written in part below.)
                unsettle: needed != 0 && !settles && b.len < 4 && (needed != HISTORY_CLIP || e.clips_from != u32::MAX),
            };
            let mut pc = b.start;
            let stop_at = match b.end {
                End::Stop(at) => Some(at),
                _ => None,
            };
            let from = e.code.bytes.len();
            for planning in [true, false] {
                e.planning = planning;
                e.code.bytes.truncate(from);
                // Nothing known of the pipeline from before the block.
                e.pipe = Pipe::new(true);
                e.forget_registers();
                e.i_known = None;
                e.flags_before = true;
                e.flags_pending = 0;
                e.cond_early = false;
                e.ready.clear();
                e.held_clip = false;
                // Too many instructions for the program's budget: the
                // interpreter's (which ends it where it should), with four left at
                // least: the flag history may miss instructions nothing reads
                // (`needed_after`), and those write all of it again.
                e.code
                    .local_get(N)
                    .i32_const((b.len + 4) as i32)
                    .op(op::I32_ADD)
                    .local_get(LIMIT)
                    .op(op::I32_GT_U);
                e.code
                    .if_()
                    .i32_const(b.start as i32)
                    .local_set(PC)
                    .i32_const(STOPPED)
                    .local_set(OUT)
                    .br(stop + 1)
                    .op(op::END);
                if !e.planning && e.plan.unsettle {
                    e.unsettle();
                }
                pc = b.start;
                for k in 0..b.len {
                    let w = word_at(micro, pc);
                    if !e.planning {
                        words.push((pc, w));
                    }
                    e.at = k;
                    // Read in its block, then (its last four) in those after.
                    e.history = if e.planning {
                        0
                    } else {
                        e.plan.history[k as usize] | after[k as usize]
                    };
                    let (upper, lower) = ((w >> 32) as u32, w as u32);
                    let ibit = upper & (1 << 31) != 0;
                    // A conditional branch first: the VI register the instruction
                    // before (in another block) wrote, as it was.
                    if k == 0
                        && !ibit
                        && crate::vu::is_cond_branch(lower)
                        && !crate::vu::branch_stalls(micro, pc, lower)
                    {
                        e.branch_cond_before(lower);
                        e.cond_early = true;
                    }
                    // The last instruction: what it writes, for the next block.
                    if k + 1 == b.len {
                        match crate::vu::vi_written(lower).filter(|_| !ibit) {
                            Some(r) => {
                                e.load_vi(r);
                                e.code.local_set(VB_V);
                                e.code.i32_const(r as i32).local_set(VB_R);
                            }
                            None => {
                                e.code.i32_const(0).local_set(VB_R);
                            }
                        }
                    }
                    // A conditional branch next reads the VI registers as they are
                    // before this instruction (unless `branch_sees_result`), `Vu::vi_before`:
                    // its condition now.
                    let after = word_at(micro, (pc + 1) & wrap);
                    if k + 1 < b.len
                        && (after >> 32) as u32 & (1 << 31) == 0
                        && crate::vu::is_cond_branch(after as u32)
                        && (upper & (1 << 31) != 0 || !crate::vu::branch_sees_result(w as u32))
                        && !crate::vu::branch_stalls(micro, pc + 1, after as u32)
                    {
                        e.branch_cond(after as u32);
                        e.cond_early = true;
                    }
                    e.instruction(pc, w);
                    if k > 0 && crate::vu::is_xgkick(word_at(micro, pc.wrapping_sub(1) & wrap)) {
                        e.flush_kick(pc);
                    } else if k == 0 && kick_ends_block {
                        e.flush_kick_if_pending(pc);
                    }
                    pc = (pc + 1) & wrap;
                }
            }
            if settles {
                e.code.i32_const(1).local_set(SETTLED);
            } else if needed != 0 && b.len >= 4 {
                e.code.i32_const(0).local_set(SETTLED);
            }
            e.flags_out();
            e.rebase();
            if b.len != 0 {
                e.code.local_get(N).i32_const(b.len as i32).op(op::I32_ADD).local_set(N);
            }
            e.at = 0;
            // Taken, a branch back to a loop that changes nothing pauses VU0.
            let spins = |t: u32| b.spin.is_some_and(|(from, to)| (from..=to).contains(&t));
            match b.end {
                End::Goto(t) if spins(t) => {
                    e.code.i32_const(t as i32).local_set(PC);
                    e.code.i32_const(SPUN).local_set(OUT).br(stop);
                }
                End::Cond { target, next } if spins(target) => {
                    e.code
                        .local_get(COND)
                        .if_()
                        .i32_const(target as i32)
                        .local_set(PC)
                        .i32_const(SPUN)
                        .local_set(OUT)
                        .br(stop + 1)
                        .op(op::END);
                    if Some(next) != next_block {
                        e.code.i32_const(next as i32).local_set(PC).br(dispatch);
                    }
                }
                End::Goto(t) if t == b.start => {
                    e.code.br(0);
                }
                // Falls through to it.
                End::Goto(t) if Some(t) == next_block => {}
                End::Goto(t) => {
                    e.code.i32_const(t as i32).local_set(PC).br(dispatch);
                }
                End::Computed => {
                    e.code
                        .local_get(TARGET)
                        .i32_const(wrap as i32)
                        .op(op::I32_AND)
                        .local_set(PC);
                    if let Some((from, to)) = b.spin {
                        e.code
                            .local_get(PC)
                            .i32_const(from as i32)
                            .op(op::I32_SUB)
                            .i32_const((to - from + 1) as i32)
                            .op(op::I32_LT_U)
                            .if_()
                            .i32_const(SPUN)
                            .local_set(OUT)
                            .br(stop + 1)
                            .op(op::END);
                    }
                    e.code.br(dispatch);
                }
                End::Cond { target, next } if target == b.start || Some(next) == next_block => {
                    if target == b.start {
                        e.code.local_get(COND).br_if(0);
                    } else {
                        e.code
                            .local_get(COND)
                            .if_()
                            .i32_const(target as i32)
                            .local_set(PC)
                            .br(dispatch + 1)
                            .op(op::END);
                    }
                    if Some(next) != next_block {
                        e.code.i32_const(next as i32).local_set(PC).br(dispatch);
                    }
                }
                End::Cond { target, next } => {
                    e.code
                        .i32_const(target as i32)
                        .i32_const(next as i32)
                        .local_get(COND)
                        .op(op::SELECT);
                    e.code.local_set(PC).br(dispatch);
                }
                End::Done(after) => {
                    e.flags_before = true;
                    e.flush_flags();
                    e.pipeline_out();
                    e.store_i32(field(offset_of!(Vu, pc)), |c| {
                        c.i32_const(after as i32);
                    });
                    e.store_i32(field(offset_of!(Vu, run_n)), |c| {
                        c.local_get(N);
                    });
                    e.code.i32_const(0).op(op::RETURN);
                }
                End::Stop(_) => {
                    e.code.i32_const(stop_at.unwrap_or(pc) as i32).local_set(PC);
                    e.code.i32_const(STOPPED).local_set(OUT).br(stop);
                }
            }
            if self_loop {
                e.code.op(op::END);
            }
        }
        e.code.op(op::END);
        // The stop: another group goes on from PC, or the interpreter.
        e.unsettle();
        e.flags_before = true;
        e.flush_flags();
        e.pipeline_out();
        e.store_i32(field(offset_of!(Vu, pc)), |c| {
            c.local_get(PC);
        });
        e.store_i32(vi_before + field(offset_of!(crate::vu::ViBefore, reg)), |c| {
            c.local_get(VB_R);
        });
        e.store_i32(vi_before + field(offset_of!(crate::vu::ViBefore, value)), |c| {
            c.local_get(VB_V);
        });
        e.store_i32(field(offset_of!(Vu, run_n)), |c| {
            c.local_get(N);
        });
        e.code.local_get(OUT).op(op::RETURN);
        e.code.op(op::END); // the loop
        e.code.i32_const(STOPPED).op(op::END); // unreachable: the loop never falls through
        codes.push(e.code);
    }
    let entry = dispatcher(&blocks, &groups, wrap);

    let types = [
        FuncType {
            params: &[I32, I32, I32, I32],
            results: &[I32],
        },
        FuncType {
            params: &[I32, I32, I32, I32, I32],
            results: &[],
        },
        FuncType {
            params: &[I32, I32, I32],
            results: &[I32],
        },
    ];
    let locals = [
        (I32_LOCALS, I32),
        (V128_LOCALS, V128),
        (PROGRAM_I32_LOCALS, I32),
        (PROGRAM_V128_LOCALS, V128),
        // (SEEN, CLIP, SETTLED, PENDING the last.)
        (2 + 16 + 1 + 12 + 1 + 1 + 1, I32),
    ];
    let mut funcs: Vec<(&[(u32, u8)], &Code)> = codes.iter().map(|c| (&locals[..], c)).collect();
    funcs.push((&[(1, I32)], &entry));
    let module = wasm::module_entry(&types, &funcs, "block", "vu.program");
    let starts = blocks.iter().map(|b| b.start).collect();
    Some(Compiled {
        module,
        words,
        starts,
        sticky,
        clears,
    })
}

/// The locals `macro_upper`'s code uses, past the function's first three
/// (the EE block's parameters): i32s up to index 12 (`vu` among them, at
/// most 12, and T0, T1 at 6 and 7 as scratch), then the v128s at 13 to 18.
pub(crate) const MACRO_I32_LOCALS: u32 = 10;
pub(crate) const MACRO_V128_LOCALS: u32 = V128_LOCALS;
pub(crate) const V128_TYPE: u8 = V128;
const _: () = assert!(VS == 3 + MACRO_I32_LOCALS && FLAGS < VS && T0 > 5 && T1 > 5);

/// Compiles VU0's upper instruction `instr` as the EE runs it in macro mode
/// (COP2): its result committed at once, with its flags, as `Vu::macro_upper`
/// does; on the `Vu` whose address is in local `vu`, adding as
/// `Vu::exact_adds` says (`exact`). False (and nothing emitted) if it is not
/// one compiled.
pub(crate) fn macro_upper(code: &mut Code, instr: u32, vu: u32, exact: bool) -> bool {
    let funct = instr & 0x3F;
    let compiled = match funct {
        0x00..=0x2F => true,
        // The special table's upper instructions, not its NOP or the
        // undefined one.
        0x3C..=0x3F => {
            let op = (funct & 3) | ((instr >> 4) & 0x7C);
            op < 0x30 && op != 0x2B && op != 0x2F
        }
        _ => false,
    };
    if !compiled {
        return false;
    }
    let mut e = Emitter::for_macro(std::mem::take(code), vu, exact);
    if let Some((reg, mask, flags)) = e.upper(instr) {
        e.commit(reg, mask, flags);
    }
    *code = e.code;
    true
}

/// Compiles VU0's lower or integer instruction `instr` as `macro_upper` does
/// the upper ones: as `Vu::special2` (with no GIF) and `Vu::integer` do it.
/// Not those that touch VU0's data memory, nor, with `divider`
/// (`Vu::exact_divider`), the divisions.
pub(crate) fn macro_lower(code: &mut Code, instr: u32, vu: u32, divider: bool) -> bool {
    let funct = instr & 0x3F;
    let op_ = (funct & 3) | ((instr >> 4) & 0x7C);
    let ft = ((instr >> 16) & 31) as usize;
    let fs = ((instr >> 11) & 31) as usize;
    let mask = (instr >> 21) & 0xF;
    match funct {
        0x30..=0x32 | 0x34 | 0x35 => {}
        0x3C..=0x3F => match op_ {
            // NOP, MOVE, MR32, WAITQ, MTIR, MFIR, RNEXT, RGET, RINIT, RXOR.
            0x2F..=0x31 | 0x3B..=0x3D | 0x40..=0x43 => {}
            0x38..=0x3A if !divider => {}
            _ => return false,
        },
        _ => return false,
    }
    let mut e = Emitter::for_macro(std::mem::take(code), vu, false);
    let r = field(offset_of!(Vu, r));
    match op_ {
        _ if funct < 0x3C => e.lower_special(instr, 0),
        0x2F => {}
        0x38..=0x3A => {
            // Q is the result at once: the EE's COP2 instructions wait.
            e.divide_nearest(op_, fs, ft, (instr >> 21) & 3, (instr >> 23) & 3);
            let (value, left) = e.pending();
            e.store_i32(field(offset_of!(Vu, q)), |c| {
                c.local_get(vu).mem(op::I32_LOAD, 2, value);
            });
            for at in [value, left] {
                e.store_i32(at, |c| {
                    c.i32_const(0);
                });
            }
        }
        0x3B => {
            let (value, left) = e.pending();
            e.load_vu_i32(left);
            e.code.if_();
            e.store_i32(field(offset_of!(Vu, q)), |c| {
                c.local_get(vu).mem(op::I32_LOAD, 2, value);
            });
            for at in [value, left] {
                e.store_i32(at, |c| {
                    c.i32_const(0);
                });
            }
            e.code.op(op::END);
        }
        0x40..=0x43 => {
            if op_ != 0x41 {
                e.store_i32(r, |c| {
                    if op_ == 0x42 {
                        // RINIT: fs's alone.
                        c.i32_const(0);
                    } else {
                        c.local_get(vu).mem(op::I32_LOAD, 2, r);
                    }
                    match op_ {
                        0x40 => {
                            // x << 1, bits 4 and 22 xored into bit 0.
                            c.local_tee(T0).i32_const(1).op(op::I32_SHL);
                            c.local_get(T0).i32_const(4).op(op::I32_SHR_U);
                            c.local_get(T0).i32_const(22).op(op::I32_SHR_U);
                            c.op(op::I32_XOR).i32_const(1).op(op::I32_AND).op(op::I32_OR);
                        }
                        _ => {
                            c.local_get(vu)
                                .mem(op::I32_LOAD, 2, vf(fs) + 4 * ((instr >> 21) & 3))
                                .op(op::I32_XOR);
                        }
                    }
                    c.i32_const(0x7F_FFFF).op(op::I32_AND);
                    c.i32_const(0x3F80_0000).op(op::I32_OR);
                });
            }
            if op_ < 0x42 {
                e.store_reg(ft, mask, 0, |e| {
                    e.load_vu_i32(r);
                    e.simd(simd::I32X4_SPLAT);
                });
            }
        }
        _ => e.special2(op_, instr, 0),
    }
    *code = e.code;
    true
}

impl Emitter {
    /// One for a macro-mode instruction (`macro_upper`, `macro_lower`).
    fn for_macro(code: Code, vu: u32, exact: bool) -> Self {
        Self {
            code,
            vu,
            helper: 0,
            quotient: 0,
            exact,
            divider: false,
            sticky: 0,
            wrap: 0,
            qmask: 0,
            cond_early: false,
            pipe: Pipe::new(false),
            at: 0,
            history: HISTORY_ALL,
            flags_pending: 0,
            flags_before: false,
            held: [false; 33],
            held_clean: [false; 33],
            held_vi: [false; 16],
            clean: UNKNOWN,
            up_clean: 0xF,
            i_known: None,
            plan: Plan::default(),
            planning: false,
            ready: Vec::new(),
            clips_from: u32::MAX,
            held_clip: false,
        }
    }
}

struct Emitter {
    code: Code,
    /// The local holding the `Vu`'s address.
    vu: u32,
    helper: u32,
    quotient: u32,
    /// DIV, SQRT, RSQRT, ELENG, ERLENG by the divider and square root
    /// unit's recurrence (`Vu::exact_divider`, as it was when compiling).
    divider: bool,
    /// The sticky flags set already, not worked out (`compile`).
    sticky: u32,
    /// Adds and subtracts aligned as the console's adder aligns them
    /// (`Vu::exact_adds`, as it was when compiling).
    exact: bool,
    wrap: u32,
    /// Data addresses wrap at the data memory's size (in quadwords).
    qmask: u32,
    /// The next instruction's branch condition is in COND already
    /// (computed before the instruction ahead of it, `Vu::vi_before`).
    cond_early: bool,
    pipe: Pipe,
    /// The instruction's place in its block (the instructions run, `N`,
    /// are counted at the block's end), and which of its flags go to
    /// `Vu::flag_history` (where something may read them: see `compile`):
    /// `HISTORY_ALL`, `HISTORY_CLIP` (only clip-flag instructions read it),
    /// or none.
    at: u32,
    history: u8,
    /// The block's instructions whose flags are in LAST and ACC_*, not in
    /// `Vu::mac` and `status` yet; and whether there may be others' from the
    /// blocks before (HELD says).
    flags_pending: u32,
    flags_before: bool,
    /// The registers whose value REG and REG_CLEAN hold.
    held: [bool; 33],
    held_clean: [bool; 33],
    /// The VI registers held in VI_L.
    held_vi: [bool; 16],
    /// The lanes (x: bit 3) of each VF register and ACC known to be as
    /// `sanitize` leaves them, within a block: results are, data loaded may
    /// not be.
    clean: [u8; 33],
    /// The lanes of the upper result to commit that are clean.
    up_clean: u8,
    /// I's bits, when the block set it.
    i_known: Option<i32>,
    plan: Plan,
    /// The first of the two times the block is compiled: for `plan`.
    planning: bool,
    /// When the flags of each instruction of the block are ready: cycles
    /// after CYC, or that at the latest (false: a wait was worked out at run
    /// time since).
    ready: Vec<(i32, bool)>,
    /// The block's first instruction that changes the clip flag.
    clips_from: u32,
    /// CLIP holds the clip flag.
    held_clip: bool,
}

/// Q's pending result (`Vu::pending_q`), as the compiler knows it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QState {
    /// In the locals: QP (one pending), XQ (the cycle it lands at).
    Locals,
    /// None pending.
    None,
    /// Landing at CYC + this.
    At(u32),
}

/// The pipeline's timing as the compiler works it out, within a block (in
/// programs; not in macro mode): the cycle count is CYC plus a number of
/// cycles known here, the VF results the block wrote are ready at known
/// cycles, and so may Q's be. Where a stall's length depends on what ran
/// before the block (results written in its last three cycles, Q's
/// division), it is worked out at run time, and the count starts again
/// from there (`rebase`).
struct Pipe {
    on: bool,
    /// The cycle (after CYC) the current instruction runs at: `Vu::cycle`
    /// while it runs, stalls counted; before it, the cycle it starts at.
    now: u32,
    /// The VF results written since CYC was set: the cycle (after CYC)
    /// they are ready at, their lanes. The others' are in `Vu::vf_ready`
    /// and `vf_mask`, ready by `bound`.
    known: [Option<(u32, u8)>; 32],
    /// For the others: the cycle (after CYC) they are ready by at the
    /// latest (3 for those written before the block; after a stall worked
    /// out at run time, where those known then were ready by). Read before
    /// then, they are checked at run time (`Vu::vf_ready`).
    bound: [u32; 32],
    q: QState,
    /// No EFU result is pending (`Vu::pending_p`), that is known.
    p_landed: bool,
}

impl Pipe {
    fn new(on: bool) -> Self {
        Self {
            on,
            now: 0,
            known: [None; 32],
            bound: [3; 32],
            q: QState::Locals,
            p_landed: false,
        }
    }
}

/// How an upper instruction's result is computed.
#[derive(Clone, Copy)]
enum Op {
    Add,
    Sub,
    Mul,
    /// ACC + a*b, ACC - a*b.
    Madd,
    Msub,
}

/// Its second operand: ft, a lane of ft, Q, I.
#[derive(Clone, Copy)]
enum Src {
    T,
    Lane(u32),
    Q,
    I,
}

impl Emitter {
    fn simd(&mut self, opcode: u32) -> &mut Self {
        self.code.op(0xFD);
        uleb(&mut self.code.bytes, u64::from(opcode));
        self
    }

    /// A SIMD load or store at a static offset from the address on the stack.
    fn simd_mem(&mut self, opcode: u32, offset: u32) {
        self.simd(opcode);
        uleb(&mut self.code.bytes, 2);
        uleb(&mut self.code.bytes, u64::from(offset));
    }

    fn v128_const(&mut self, lanes: [i32; 4]) {
        self.simd(simd::CONST);
        for l in lanes {
            self.code.bytes.extend_from_slice(&l.to_le_bytes());
        }
    }

    fn splat_i32(&mut self, v: i32) {
        match KONSTS.iter().position(|&k| k == v) {
            Some(k) if self.pipe.on => {
                self.code.local_get(KONST + k as u32);
            }
            _ => self.v128_const([v; 4]),
        }
    }

    /// A shuffle of the 32-bit lanes of two vectors (0-3 the first's, 4-7
    /// the second's).
    fn shuffle(&mut self, lanes: [u8; 4]) {
        self.simd(simd::SHUFFLE);
        for l in lanes {
            for b in 0..4 {
                self.code.bytes.push(l * 4 + b);
            }
        }
    }

    /// The two f32x4 on the stack, `a` `op` `b` (an f64x2 operation),
    /// rounded toward zero as `vu::rz` does: two lanes at a time in f64
    /// (exact), the mantissa cut to the f32's, then converted. Only the
    /// halves with lanes of `mask` (the others' are anything). Uses VX, VY
    /// and VZ.
    /// `splat`: the second operand's four lanes are the same (a broadcast,
    /// Q, I), so are its halves as f64s.
    fn rz_binary(&mut self, op64: u32, mask: u32, splat: bool) {
        self.code.local_set(VZ).local_set(VY);
        let aligned = self.exact && op64 != simd::F64X2_MUL;
        if aligned {
            self.align();
        }
        // Aligned, a broadcast's lanes may differ.
        let z = self.splat_operand(splat && !aligned, mask);
        self.halves(mask, |e, high| {
            e.promote(VY, high);
            e.promote_operand(z, high);
            e.simd(op64);
            e.rz_demote();
        });
    }

    /// How the second operand, in VZ, is promoted (`promote_operand`): a
    /// broadcast's halves once, into VW, when both are needed (in programs);
    /// else its low lanes for either half.
    fn splat_operand(&mut self, splat: bool, mask: u32) -> Operand64 {
        if !splat {
            return Operand64::Halves;
        }
        if self.pipe.on && mask & 3 != 0 && mask & 0xC != 0 {
            self.code.local_get(VZ);
            self.simd(simd::F64X2_PROMOTE_LOW_F32X4);
            self.code.local_set(VW);
            return Operand64::Kept;
        }
        Operand64::Low
    }

    fn promote_operand(&mut self, how: Operand64, high: bool) {
        match how {
            Operand64::Halves => self.promote(VZ, high),
            Operand64::Low => self.promote(VZ, false),
            Operand64::Kept => {
                self.code.local_get(VW);
            }
        }
    }

    /// ACC and the second operand on the stack: ACC `op` VS * it, each step
    /// rounded as `rz_binary` does (in programs only, adds not exact). Uses
    /// VP, VX, VY and VZ.
    fn rz_madd(&mut self, op64: u32, mask: u32, splat: bool) {
        self.code.local_set(VZ).local_set(VP);
        let z = self.splat_operand(splat, mask);
        self.halves(mask, |e, high| {
            e.promote(VP, high);
            e.promote(VS, high);
            e.promote_operand(z, high);
            e.simd(simd::F64X2_MUL);
            e.rz_demote();
            e.simd(simd::F64X2_PROMOTE_LOW_F32X4);
            e.simd(op64);
            e.rz_demote();
        });
    }

    /// VY and VZ, addends, aligned as the VUs' adder aligns them (as
    /// `vu::align`). Usually as floats: with g 2^(E - 151) (E the larger
    /// exponent), each addend becomes trunc(x / g) * g, exactly (powers of
    /// two; the larger a multiple of g already). Where E is under 25 and an
    /// addend not zero (rare: g would be a denormal, 1 / g beyond the range),
    /// with masks instead (`align_masks`). Uses VX and VUP (free until the
    /// result).
    fn align(&mut self) {
        for v in [VY, VZ] {
            self.code.local_get(v);
            self.splat_i32(EXP);
            self.simd(simd::AND);
        }
        self.simd(simd::I32X4_MAX_S);
        self.code.local_tee(VX);
        self.splat_i32(ALIGN_MIN);
        self.simd(simd::I32X4_LT_S);
        self.code.local_get(VY).local_get(VZ);
        self.simd(simd::OR);
        self.splat_i32(ABS);
        self.simd(simd::AND);
        self.v128_const([0; 4]);
        self.simd(simd::I32X4_NE);
        self.simd(simd::AND);
        self.simd(simd::ANY_TRUE);
        self.code.if_();
        self.align_masks();
        self.code.op(op::ELSE);
        // VX: E (25 at least, for lanes of zeros), VUP: 1 / g, VX: g.
        self.code.local_get(VX);
        self.splat_i32(ALIGN_MIN);
        self.simd(simd::I32X4_MAX_S);
        self.code.local_tee(VX);
        self.splat_i32(ALIGN_OVER);
        self.code.local_get(VX);
        self.simd(simd::I32X4_SUB);
        self.code.local_set(VUP);
        self.splat_i32(ALIGN_G);
        self.simd(simd::I32X4_SUB);
        self.code.local_set(VX);
        for v in [VY, VZ] {
            self.code.local_get(v).local_get(VUP);
            self.simd(simd::F32X4_MUL);
            self.simd(simd::F32X4_TRUNC);
            self.code.local_get(VX);
            self.simd(simd::F32X4_MUL);
            self.code.local_set(v);
        }
        self.code.op(op::END);
    }

    /// `align` with masks, as `vu::align` does it: the smaller addend's
    /// mantissa bits below the guard bit cleared, -2^(d - 1) (d the
    /// exponents' distance, a denormal's taken as 1), made through a
    /// float's exponent (no per-lane shifts); all but its sign when d is 25
    /// or more. Uses VX.
    fn align_masks(&mut self) {
        for v in [VY, VZ] {
            self.code.local_get(v);
            self.splat_i32(EXP);
            self.simd(simd::AND);
            self.splat_i32(1 << 23);
            self.simd(simd::I32X4_MAX_S);
        }
        self.simd(simd::I32X4_SUB);
        self.code.i32_const(23);
        self.simd(simd::I32X4_SHR_S);
        self.simd(simd::I32X4_ABS);
        self.code.local_set(VX);
        self.splat_i32(SIGN);
        self.code.local_get(VX);
        self.splat_i32(1);
        self.simd(simd::I32X4_SUB);
        self.v128_const([0; 4]);
        self.simd(simd::I32X4_MAX_S);
        self.splat_i32(30);
        self.simd(simd::I32X4_MIN_S);
        self.splat_i32(127);
        self.simd(simd::I32X4_ADD);
        self.code.i32_const(23);
        self.simd(simd::I32X4_SHL);
        self.simd(simd::I32X4_TRUNC_SAT_F32X4_S);
        self.simd(simd::I32X4_NEG);
        self.code.local_get(VX);
        self.splat_i32(24);
        self.simd(simd::I32X4_GT_S);
        self.simd(simd::BITSELECT);
        self.code.local_set(VX);
        // Each addend cut unless its exponent is the larger (a cut one's
        // stays smaller, so the second test sees the same order).
        for (v, w) in [(VY, VZ), (VZ, VY)] {
            self.code.local_get(v).local_get(VX);
            for x in [v, w] {
                self.code.local_get(x);
                self.splat_i32(EXP);
                self.simd(simd::AND);
            }
            self.simd(simd::I32X4_GT_S);
            self.simd(simd::OR);
            self.simd(simd::AND);
            self.code.local_set(v);
        }
    }

    /// The vector whose lanes 0 and 1 (then 2 and 3) `half` pushes, in lanes
    /// 0 and 1, for the halves `mask` has lanes of.
    fn halves(&mut self, mask: u32, half: impl Fn(&mut Self, bool)) {
        if mask & 3 == 0 {
            half(self, false);
            return;
        }
        if mask & 0xC == 0 {
            half(self, true);
            self.code.local_tee(VX).local_get(VX);
            self.shuffle([0, 1, 0, 1]);
            return;
        }
        half(self, false);
        self.code.local_set(VX);
        half(self, true);
        self.halves_joined();
    }

    /// `local`'s lanes 0 and 1, or 2 and 3, as f64s.
    fn promote(&mut self, local: u32, high: bool) {
        self.code.local_get(local);
        if high {
            self.code.local_get(local);
            self.shuffle([2, 3, 2, 3]);
        }
        self.simd(simd::F64X2_PROMOTE_LOW_F32X4);
    }

    /// The f64x2 on the stack, its mantissas cut to f32's, as f32s in
    /// lanes 0 and 1.
    fn rz_demote(&mut self) {
        if self.pipe.on {
            self.code.local_get(KONST_RZ);
        } else {
            self.v128_const(RZ);
        }
        self.simd(simd::AND);
        self.simd(simd::F32X4_DEMOTE_F64X2_ZERO);
    }

    /// VX's lanes 0 and 1, then those of the vector on the stack.
    fn halves_joined(&mut self) {
        self.code.local_set(VY);
        self.code.local_get(VX).local_get(VY);
        self.shuffle([0, 1, 4, 5]);
    }

    /// Of the two vectors on the stack, the first's lanes `mask` selects,
    /// the second's others.
    fn blend(&mut self, mask: u32) {
        let l = |k: u8| if mask & (8 >> k) != 0 { k } else { k + 4 };
        self.shuffle([l(0), l(1), l(2), l(3)]);
    }

    fn lane_op(&mut self, opcode: u32, lane: u32) {
        self.simd(opcode);
        self.code.bytes.push(lane as u8);
    }

    fn load_vu_v128(&mut self, offset: u32) {
        self.code.local_get(self.vu);
        self.simd_mem(simd::LOAD, offset);
    }

    /// Pushes VF register `r`, or ACC, as it is.
    fn load_reg(&mut self, r: usize) {
        if !self.pipe.on {
            self.load_vu_v128(reg_at(r));
        } else if self.held[r] {
            self.code.local_get(REG + r as u32);
        } else {
            self.load_vu_v128(reg_at(r));
            self.code.local_tee(REG + r as u32);
            self.held[r] = true;
        }
    }

    /// Stores the vector `value` pushes into VF register `r`, or ACC, in the
    /// lanes `mask` selects; those of `clean` are as `sanitize` leaves them.
    fn store_reg(&mut self, r: usize, mask: u32, clean: u8, value: impl FnOnce(&mut Self)) {
        if mask == 0 || r == 0 {
            return;
        }
        self.code.local_get(self.vu);
        value(self);
        if mask != 0xF {
            self.load_reg(r);
            self.blend(mask);
        }
        if self.pipe.on {
            self.code.local_tee(REG + r as u32);
            self.held[r] = true;
            self.held_clean[r] = false;
        }
        self.simd_mem(simd::STORE, reg_at(r));
        let m = mask as u8;
        self.clean[r] = (self.clean[r] & !m) | (clean & m);
    }

    /// Nothing is known of the registers: before a block, and after the
    /// interpreter's instructions.
    fn forget_registers(&mut self) {
        self.clean = UNKNOWN;
        self.held = [false; 33];
        self.held_clean = [false; 33];
        self.held_vi = [false; 16];
    }

    fn load_vu_i32(&mut self, offset: u32) {
        self.code.local_get(self.vu).mem(op::I32_LOAD, 2, offset);
    }

    fn store_i32(&mut self, offset: u32, value: impl FnOnce(&mut Code)) {
        self.code.local_get(self.vu);
        value(&mut self.code);
        self.code.mem(op::I32_STORE, 2, offset);
    }

    fn load_vi(&mut self, r: usize) {
        if !self.pipe.on || r == 0 {
            self.code.local_get(self.vu).mem(op::I32_LOAD16_U, 1, vi(r));
        } else if self.held_vi[r] {
            self.code.local_get(VI_L + r as u32);
        } else {
            self.code.local_get(self.vu).mem(op::I32_LOAD16_U, 1, vi(r));
            self.code.local_tee(VI_L + r as u32);
            self.held_vi[r] = true;
        }
    }

    fn load_vi_signed(&mut self, r: usize) {
        if !self.pipe.on || r == 0 {
            self.code.local_get(self.vu).mem(op::I32_LOAD16_S, 1, vi(r));
        } else {
            self.load_vi(r);
            self.code.op(I32_EXTEND16_S);
        }
    }

    /// VI r = the i32 `value` pushes (its low 16 bits); VI0 stays 0.
    fn set_vi(&mut self, r: usize, value: impl FnOnce(&mut Self)) {
        if r == 0 {
            // Still evaluated for its effects? None have any: skip it.
            return;
        }
        self.code.local_get(self.vu);
        value(self);
        if self.pipe.on {
            self.code.i32_const(0xFFFF).op(op::I32_AND).local_tee(VI_L + r as u32);
            self.held_vi[r] = true;
        }
        self.code.mem(op::I32_STORE16, 1, vi(r));
    }

    /// The vector on the stack, the PS2's way: the largest exponent is
    /// ±max, denormals are ±0 (`val`, and `res`'s value). Leaves its
    /// magnitude in VY, and its lanes not zero or denormal in VZ.
    fn sanitize(&mut self) {
        self.code.local_tee(VX);
        self.splat_i32(ABS);
        self.simd(simd::AND);
        self.code.local_tee(VY);
        self.splat_i32(MAX);
        self.simd(simd::I32X4_MIN_S);
        self.code.local_get(VY);
        self.splat_i32(DENORMAL);
        self.simd(simd::I32X4_GT_S);
        self.code.local_tee(VZ);
        self.simd(simd::AND);
        self.code.local_get(VX);
        self.splat_i32(SIGN);
        self.simd(simd::AND);
        self.simd(simd::OR);
    }

    /// The flags of the raw result in VX (before `sanitize`): MAC's 16
    /// bits (zero, sign, underflow, overflow; x at the top of each group)
    /// into FLAGS.
    fn mac_flags(&mut self) {
        // Lanes reversed (w z y x): bitmask's bit 3 is x, as MAC has it.
        self.code.local_get(VX).local_get(VX);
        self.shuffle([3, 2, 1, 0]);
        self.code.local_set(VY);
        // Zero (exponent 0) and sign; underflow (exponent 0, mantissa not)
        // and overflow (the largest exponent): a lane each, then a bit each.
        self.code.local_get(VY);
        self.splat_i32(EXP);
        self.simd(simd::AND);
        self.code.local_tee(VZ);
        self.splat_i32(0);
        self.simd(simd::I32X4_EQ);
        self.code.local_tee(VX).local_get(VY);
        self.splat_i32(0);
        self.simd(simd::I32X4_LT_S);
        self.simd(simd::I16X8_NARROW_I32X4_S);
        self.code.local_get(VY);
        self.splat_i32(DENORMAL);
        self.simd(simd::AND);
        self.splat_i32(0);
        self.simd(simd::I32X4_GT_S);
        self.code.local_get(VX);
        self.simd(simd::AND);
        self.code.local_get(VZ);
        self.splat_i32(EXP);
        self.simd(simd::I32X4_EQ);
        self.simd(simd::I16X8_NARROW_I32X4_S);
        self.simd(simd::I8X16_NARROW_I16X8_S);
        self.code.local_tee(VX);
        self.simd(simd::I8X16_BITMASK);
        self.code.local_set(FLAGS);
    }

    /// Pushes a VF register or ACC, sanitized, for an instruction that uses its
    /// lanes `need`.
    fn operand_vf(&mut self, r: usize, need: u32) {
        if self.held_clean[r] {
            self.code.local_get(REG_CLEAN + r as u32);
            return;
        }
        self.load_reg(r);
        if u32::from(self.clean[r]) & need != need {
            self.sanitize();
            if self.pipe.on {
                self.code.local_tee(REG_CLEAN + r as u32);
                self.held_clean[r] = true;
            }
        }
    }

    /// Pushes a 32-bit register (Q, I) on four lanes, sanitized.
    fn operand_scalar(&mut self, offset: u32) {
        self.load_vu_i32(offset);
        self.simd(simd::I32X4_SPLAT);
        self.sanitize();
    }

    fn operand(&mut self, src: Src) {
        match src {
            Src::T => self.code.local_get(VT),
            Src::Lane(k) => {
                self.code.local_get(VT).local_get(VT);
                self.shuffle([k as u8; 4]);
                &mut self.code
            }
            Src::Q => {
                self.land_q();
                self.operand_scalar(field(offset_of!(Vu, q)));
                &mut self.code
            }
            Src::I => {
                match self.i_known {
                    Some(v) => {
                        let v = match v & EXP {
                            EXP => v & SIGN | MAX,
                            0 => v & SIGN,
                            _ => v,
                        };
                        self.v128_const([v; 4]);
                    }
                    None => self.operand_scalar(field(offset_of!(Vu, i))),
                }
                &mut self.code
            }
        };
    }

    /// An arithmetic upper instruction: its result into VUP (sanitized) and
    /// its flags into FLAGS.
    fn arith(&mut self, op: Op, src: Src, mask: u32) {
        let splat = !matches!(src, Src::T);
        match op {
            Op::Add | Op::Sub | Op::Mul => {
                self.code.local_get(VS);
                self.operand(src);
                self.rz_binary(
                    match op {
                        Op::Add => simd::F64X2_ADD,
                        Op::Sub => simd::F64X2_SUB,
                        _ => simd::F64X2_MUL,
                    },
                    mask,
                    splat,
                );
            }
            Op::Madd | Op::Msub => {
                let then = if matches!(op, Op::Madd) {
                    simd::F64X2_ADD
                } else {
                    simd::F64X2_SUB
                };
                self.operand_vf(ACC, mask);
                if self.pipe.on && !self.exact {
                    self.operand(src);
                    self.rz_madd(then, mask, splat);
                } else {
                    // The product rounded, then (exact) aligned with ACC.
                    self.code.local_get(VS);
                    self.operand(src);
                    self.rz_binary(simd::F64X2_MUL, mask, splat);
                    self.rz_binary(then, mask, false);
                }
            }
        }
        self.result_with_flags(mask);
    }

    /// The raw result on the stack, of an instruction writing the lanes
    /// `mask`: its value (sanitized) into VUP, and what its flags come from
    /// into VRAW and VNZ (in macro mode, its flags into FLAGS).
    fn result_with_flags(&mut self, mask: u32) {
        if mask != 0xF {
            self.splat_i32(ONE);
            self.blend(mask);
        }
        if self.pipe.on {
            self.code.local_tee(VRAW);
            self.sanitize();
            self.code.local_set(VUP);
            if self.sticky & STICKY_Z == 0 {
                self.code.local_get(VZ).local_set(VNZ);
            }
        } else {
            self.code.local_tee(VUP);
            self.code.local_set(VX);
            self.mac_flags();
            self.code.local_get(VUP);
            self.sanitize();
            self.code.local_set(VUP);
        }
    }

    /// Commits the upper result in VUP: to a VF register (None: ACC),
    /// with its flags (from FLAGS) when it has them.
    fn commit(&mut self, reg: Option<usize>, mask: u32, flags: bool) {
        let clean = self.up_clean;
        self.store_reg(reg.unwrap_or(ACC), mask, clean, |e| {
            e.code.local_get(VUP);
        });
        if flags && self.pipe.on {
            // Kept for `flush_flags`.
            self.code.local_get(VRAW).local_set(LAST);
            let first = self.flags_pending == 0 && !self.flags_before;
            for (bits, acc, new, opcode) in [
                (STICKY_S, ACC_S, VRAW, simd::OR),
                (STICKY_Z, ACC_N, VNZ, simd::AND),
                (STICKY_U | STICKY_O, ACC_X, VRAW, simd::OR),
            ] {
                if self.sticky & bits == bits {
                    continue;
                }
                self.code.local_get(new);
                if acc == ACC_X {
                    self.code.local_get(VUP);
                    self.simd(simd::ANDNOT);
                }
                if !first {
                    self.code.local_get(acc);
                    self.simd(opcode);
                }
                self.code.local_set(acc);
            }
            self.flags_pending += 1;
        } else if flags {
            // MAC: the lanes written only; status: its four bits, sticky
            // ones too.
            self.code
                .local_get(FLAGS)
                .i32_const((mask * 0x1111) as i32)
                .op(op::I32_AND)
                .local_set(T0);
            self.store_i32(field(offset_of!(Vu, mac)), |c| {
                c.local_get(T0);
            });
            // now = any zero | any sign << 1 | any underflow << 2 | any overflow << 3
            self.code
                .local_get(T0)
                .i32_const(0xF)
                .op(op::I32_AND)
                .i32_const(0)
                .op(op::I32_NE);
            for (k, bits) in [(1, 0xF0), (2, 0xF00), (3, 0xF000)] {
                self.code
                    .local_get(T0)
                    .i32_const(bits)
                    .op(op::I32_AND)
                    .i32_const(0)
                    .op(op::I32_NE);
                self.code.i32_const(k).op(op::I32_SHL).op(op::I32_OR);
            }
            self.code.local_set(T1);
            let vu = self.vu;
            self.store_i32(field(offset_of!(Vu, status)), |c| {
                c.local_get(vu).mem(op::I32_LOAD, 2, field(offset_of!(Vu, status)));
                c.i32_const(0xFF0).op(op::I32_AND).local_get(T1).op(op::I32_OR);
                c.local_get(T1).i32_const(6).op(op::I32_SHL).op(op::I32_OR);
            });
        }
    }

    /// The flags kept in LAST and ACC_* (`commit`) into `Vu::mac` and
    /// `status`: before what reads or writes them, and at the block's end.
    /// Uses FLAGS, VX, VY and VZ.
    fn flush_flags(&mut self) {
        let pending = std::mem::take(&mut self.flags_pending);
        let before = std::mem::take(&mut self.flags_before);
        match (pending, before) {
            (0, false) => {}
            (0, true) => {
                self.code.local_get(HELD).if_();
                self.flush_held(false);
                self.code.op(op::END);
            }
            _ => self.flush_held(pending == 1 && !before),
        }
    }

    /// At a block's end: the flags stay held, for the next ones.
    fn flags_out(&mut self) {
        if self.flags_pending != 0 {
            self.code.i32_const(1).local_set(HELD);
            self.flags_pending = 0;
        } else if !self.flags_before {
            self.no_flags_held();
        }
    }

    /// LAST and ACC_* hold no flags: ACC_* as none would leave them.
    fn no_flags_held(&mut self) {
        self.code.i32_const(0).local_set(HELD);
        for (acc, v) in [(ACC_S, 0), (ACC_N, -1), (ACC_X, 0)] {
            self.v128_const([v; 4]);
            self.code.local_set(acc);
        }
    }

    /// `flush_flags`, for flags held (`one`: of one instruction).
    fn flush_held(&mut self, one: bool) {
        self.code.local_get(LAST).local_set(VX);
        self.mac_flags();
        self.store_i32(field(offset_of!(Vu, mac)), |c| {
            c.local_get(FLAGS);
        });
        // Status's four: whether any lane has each (`mac_flags`' lanes).
        self.code.local_get(VX);
        self.splat_i32(0);
        self.simd(simd::I32X4_NE);
        self.simd(simd::I32X4_BITMASK);
        self.code.local_tee(LASTF);
        // One instruction: its own flags are all the sticky ones. (Those set
        // already stay so in memory.)
        for (k, bit) in [STICKY_Z, STICKY_S, STICKY_U, STICKY_O].into_iter().enumerate() {
            if one || self.sticky & bit != 0 {
                continue;
            }
            match bit {
                STICKY_Z => {
                    self.code.local_get(ACC_N);
                    self.simd(simd::I32X4_ALL_TRUE);
                    self.code.op(op::I32_EQZ);
                }
                STICKY_S => {
                    self.code.local_get(ACC_S);
                    self.simd(simd::I32X4_BITMASK);
                    self.code.i32_const(0).op(op::I32_NE);
                }
                _ => {
                    self.code.local_get(ACC_X);
                    self.splat_i32(if bit == STICKY_U { DENORMAL } else { OVER });
                    self.simd(simd::AND);
                    self.simd(simd::ANY_TRUE);
                }
            }
            self.code.i32_const(k as i32).op(op::I32_SHL).op(op::I32_OR);
        }
        self.code.local_set(ACCF);
        let status = field(offset_of!(Vu, status));
        self.code.local_get(self.vu);
        self.load_vu_i32(status);
        self.code.i32_const(0xFF0).op(op::I32_AND);
        self.code.local_get(LASTF).op(op::I32_OR);
        self.code.local_get(ACCF).i32_const(6).op(op::I32_SHL).op(op::I32_OR);
        self.code.mem(op::I32_STORE, 2, status);
    }

    /// One instruction pair, at `pc`.
    fn instruction(&mut self, pc: u32, word: u64) {
        let upper = (word >> 32) as u32;
        let lower = word as u32;
        // Stalls on VF registers not written yet (Q's latency going on:
        // it lands when it is read, see `land_q`).
        let issue = self.stall(upper, lower);
        self.pipe.now = issue + 1;
        // A pair whose lower instruction waits for Q stalls whole: the
        // upper one reads it (`Vu::stall_for_q`).
        if upper & (1 << 31) == 0 && crate::vu::waits_for_q(lower) {
            self.stall_for_q();
        }
        // The upper instruction's result (committed after the lower one).
        self.up_clean = 0xF;
        let commit = self.upper(upper);
        if upper & (1 << 31) != 0 {
            // I bit: the lower word is I's new value.
            self.store_i32(field(offset_of!(Vu, i)), |c| {
                c.i32_const(lower as i32);
            });
            self.i_known = Some(lower as i32);
        } else {
            self.lower(lower, pc);
        }
        if let Some((reg, mask, flags)) = commit {
            self.commit(reg, mask, flags);
        }
        if self.planning {
            self.ready.push((self.pipe.now as i32 + 4, true));
            return;
        }
        // The flags, for the flag instructions four cycles later: the ones
        // they read, or slot n % 4, and the cycle they are ready at
        // (`Vu::flag_ready`).
        self.keep_flags();
        match self.history {
            0 => {}
            HISTORY_CLIP if !self.plan.unsettle && self.at < self.clips_from && self.at < self.plan.always => {
                // (Not needed in memory if it is settled.)
                self.code.local_get(SETTLED).op(op::I32_EQZ).if_();
                self.history_clip_out();
                self.code.op(op::END);
            }
            HISTORY_CLIP => self.history_clip_out(),
            _ => self.history_out(),
        }
    }

    /// The flags of this instruction that later ones of the block read, in
    /// `SEEN`.
    fn keep_flags(&mut self) {
        let kept = self.plan.kept[self.at as usize];
        let slot = self.at % 4;
        if kept & 1 << Flag::Clip as u8 != 0 {
            self.load_clip();
            self.code.local_set(SEEN + 4 * Flag::Clip as u32 + slot);
        }
        if kept & 1 << Flag::Mac as u8 != 0 {
            if self.flags_pending != 0 {
                self.code.local_get(LAST).local_set(VX);
                self.mac_flags();
                self.code.local_get(FLAGS);
            } else {
                self.flush_flags();
                self.load_vu_i32(field(offset_of!(Vu, mac)));
            }
            self.code.local_set(SEEN + 4 * Flag::Mac as u32 + slot);
        }
        if kept & 1 << Flag::Status as u8 != 0 {
            self.flush_flags();
            self.load_vu_i32(field(offset_of!(Vu, status)));
            self.code.local_set(SEEN + 4 * Flag::Status as u32 + slot);
        }
    }

    /// The instruction of the block whose flags this one sees
    /// (`Vu::visible_flags`): the latest whose are ready, the fourth before
    /// it at the earliest. None: one before the block, or not known here.
    fn flags_source(&self) -> Option<u32> {
        for back in 1..4 {
            let m = self.at.checked_sub(back)?;
            let (ready, exact) = self.ready[m as usize];
            if ready <= self.pipe.now as i32 {
                return Some(m);
            }
            if !exact {
                return None;
            }
        }
        self.at.checked_sub(4)
    }

    /// Notes that this instruction reads `flag` (`Plan`).
    fn plan_reader(&mut self, flag: Flag) {
        let at = self.at as usize;
        let source = self.flags_source();
        self.plan.source[at] = source;
        if let Some(m) = source {
            self.plan.kept[m as usize] |= 1 << flag as u8;
            return;
        }
        let what = if flag == Flag::Clip { HISTORY_CLIP } else { HISTORY_ALL };
        for history in &mut self.plan.history[at.saturating_sub(4)..at] {
            *history |= what;
        }
        if flag == Flag::Clip && self.at >= self.clips_from {
            self.plan.unsettle = true;
        }
    }

    /// The flag history in memory, if it was left out (`SETTLED`).
    fn unsettle(&mut self) {
        self.code.local_get(SETTLED).if_();
        for slot in 0..4 {
            let history = field(offset_of!(Vu, flag_history)) + slot * std::mem::size_of::<Flags>() as u32;
            let vu = self.vu;
            self.store_i32(history + field(offset_of!(Flags, clip)), |c| {
                c.local_get(vu).mem(op::I32_LOAD, 2, field(offset_of!(Vu, clip)));
            });
            self.store_i32(field(offset_of!(Vu, flag_ready)) + 4 * slot, |c| {
                c.local_get(CYC);
            });
        }
        self.code.i32_const(0).local_set(SETTLED);
        self.code.op(op::END);
    }

    /// Pushes the clip flag.
    fn load_clip(&mut self) {
        if !self.pipe.on {
            self.load_vu_i32(field(offset_of!(Vu, clip)));
        } else if self.held_clip {
            self.code.local_get(CLIP);
        } else {
            self.load_vu_i32(field(offset_of!(Vu, clip)));
            self.code.local_tee(CLIP);
            self.held_clip = true;
        }
    }

    /// The instruction's number (`N` as it stands before it).
    fn n_now(&mut self) {
        self.code.local_get(N);
        if self.at != 0 {
            self.code.i32_const(self.at as i32).op(op::I32_ADD);
        }
    }

    /// The flags as they stand into `Vu::flag_history`'s slot n % 4, and the
    /// cycle they are ready at into `flag_ready`'s.
    fn history_out(&mut self) {
        self.flush_flags();
        let size = std::mem::size_of::<Flags>() as i32;
        self.n_now();
        self.code.i32_const(3).op(op::I32_AND).i32_const(size).op(op::I32_MUL);
        self.code.local_get(self.vu).op(op::I32_ADD).local_set(T0);
        let history = field(offset_of!(Vu, flag_history));
        for (f, from) in [
            (offset_of!(Flags, mac), offset_of!(Vu, mac)),
            (offset_of!(Flags, status), offset_of!(Vu, status)),
            (offset_of!(Flags, clip), offset_of!(Vu, clip)),
        ] {
            self.code.local_get(T0);
            self.load_vu_i32(field(from));
            self.code.mem(op::I32_STORE, 2, history + field(f));
        }
        self.n_now();
        self.code.i32_const(3).op(op::I32_AND).i32_const(4).op(op::I32_MUL);
        self.code.local_get(self.vu).op(op::I32_ADD);
        self.cyc_plus(self.pipe.now + 4);
        self.code.mem(op::I32_STORE, 2, field(offset_of!(Vu, flag_ready)));
    }

    /// `history_out` for clip-flag instructions only: the clip flag to
    /// its slot (MAC's and status's there are not read; the block's last
    /// four instructions write all of each slot again).
    fn history_clip_out(&mut self) {
        let size = std::mem::size_of::<Flags>() as i32;
        self.n_now();
        self.code.i32_const(3).op(op::I32_AND).i32_const(size).op(op::I32_MUL);
        self.code.local_get(self.vu).op(op::I32_ADD);
        self.load_vu_i32(field(offset_of!(Vu, clip)));
        self.code.mem(
            op::I32_STORE,
            2,
            field(offset_of!(Vu, flag_history)) + field(offset_of!(Flags, clip)),
        );
        self.n_now();
        self.code.i32_const(3).op(op::I32_AND).i32_const(4).op(op::I32_MUL);
        self.code.local_get(self.vu).op(op::I32_ADD);
        self.cyc_plus(self.pipe.now + 4);
        self.code.mem(op::I32_STORE, 2, field(offset_of!(Vu, flag_ready)));
    }

    fn pending(&self) -> (u32, u32) {
        (
            field(offset_of!(Vu, pending_q) + offset_of!(PendingQ, value)),
            field(offset_of!(Vu, pending_q) + offset_of!(PendingQ, left)),
        )
    }

    /// CYC + k.
    fn cyc_plus(&mut self, k: u32) {
        self.code.local_get(CYC);
        if k != 0 {
            self.code.i32_const(k as i32).op(op::I32_ADD);
        }
    }

    /// The interpreter's `Vu::stall`: the cycles to wait for the VF
    /// registers the pair reads, then the registers it writes noted.
    /// Returns the cycle it issues at (after CYC). Known here unless it
    /// reads, in its block's first three cycles, a register written before.
    fn stall(&mut self, upper: u32, lower: u32) -> u32 {
        let (reads, writes) = crate::vu::vf_use(upper, (upper & (1 << 31) == 0).then_some(lower));
        let start = self.pipe.now;
        let mut known = 0;
        let mut before = Vec::new();
        for &(r, m) in reads.iter().filter(|&&(r, _)| r != 0) {
            match self.pipe.known[r] {
                Some((ready, lanes)) => {
                    if lanes & m != 0 {
                        known = known.max(ready.saturating_sub(start));
                    }
                }
                None if start < self.pipe.bound[r] => before.push((r as u32, m)),
                None => {}
            }
        }
        let waits = !before.is_empty();
        let issue = if before.is_empty() {
            start + known
        } else {
            // The longest wait, in T1 (`Vu::vf_ready` against the cycle it
            // starts at); the count starts again where it issues.
            let ready = field(offset_of!(Vu, vf_ready));
            let masks = field(offset_of!(Vu, vf_mask));
            self.code.i32_const(known as i32).local_set(T1);
            let any = before.iter().fold(0u32, |a, &(r, _)| a | 1 << r);
            self.code.local_get(PENDING).i32_const(any as i32).op(op::I32_AND).if_();
            for (r, m) in before {
                self.load_vu_i32(masks + 4 * r);
                self.code.i32_const(i32::from(m)).op(op::I32_AND).if_();
                self.load_vu_i32(ready + 4 * r);
                self.cyc_plus(start);
                self.code
                    .op(op::I32_SUB)
                    .local_tee(T0)
                    .local_get(T1)
                    .op(op::I32_GT_S)
                    .if_();
                self.code.local_get(T0).local_set(T1);
                self.code.op(op::END).op(op::END);
            }
            self.code.op(op::END);
            self.pipe.now = start;
            self.rebase();
            self.code.local_get(CYC).local_get(T1).op(op::I32_ADD).local_set(CYC);
            0
        };
        if waits {
            self.waited();
        }
        for &(r, m) in writes.iter().filter(|&&(r, _)| r != 0) {
            self.pipe.known[r] = Some((issue + crate::vu::VF_LATENCY, m));
        }
        issue
    }

    /// A wait worked out at run time went by: CYC moved by that much more.
    fn waited(&mut self) {
        for (_, exact) in &mut self.ready {
            *exact = false;
        }
    }

    /// The results known here go to `Vu::vf_ready` and `vf_mask`, Q's to
    /// the locals; then CYC moves to the current cycle (`now` 0). Where the
    /// count can no longer be known (a stall worked out at run time), and
    /// at the block's end.
    fn rebase(&mut self) {
        let ready = field(offset_of!(Vu, vf_ready));
        let masks = field(offset_of!(Vu, vf_mask));
        for (ready, _) in &mut self.ready {
            *ready -= self.pipe.now as i32;
        }
        // Ready by then at the latest, after CYC moves to now (and any wait
        // worked out at run time after: it only brings them nearer).
        let now = self.pipe.now;
        // (Of those not written since CYC was set, what PENDING says.)
        let (mut kept, mut set) = (0u32, 0u32);
        for r in 1..32 {
            let by = self.pipe.known[r].map_or(self.pipe.bound[r], |(at, _)| at);
            self.pipe.bound[r] = by.saturating_sub(now);
            if by > now {
                match self.pipe.known[r] {
                    Some(_) => set |= 1 << r,
                    None => kept |= 1 << r,
                }
            }
        }
        if kept == 0 {
            self.code.i32_const(set as i32).local_set(PENDING);
        } else {
            self.code.local_get(PENDING).i32_const(kept as i32).op(op::I32_AND);
            self.code.i32_const(set as i32).op(op::I32_OR).local_set(PENDING);
        }
        for r in 1..32 {
            if let Some((at, m)) = self.pipe.known[r].take() {
                let r = r as u32;
                self.code.local_get(self.vu);
                self.cyc_plus(at);
                self.code.mem(op::I32_STORE, 2, ready + 4 * r);
                self.store_i32(masks + 4 * r, |c| {
                    c.i32_const(i32::from(m));
                });
            }
        }
        match self.pipe.q {
            QState::At(x) => {
                self.code.i32_const(1).local_set(QP);
                self.cyc_plus(x);
                self.code.local_set(XQ);
            }
            QState::None => {
                self.code.i32_const(0).local_set(QP);
            }
            QState::Locals => {}
        }
        self.pipe.q = QState::Locals;
        if self.pipe.now != 0 {
            self.cyc_plus(self.pipe.now);
            self.code.local_set(CYC);
            self.pipe.now = 0;
        }
    }

    /// Q's pending result lands: Q takes it.
    fn land_q_now(&mut self) {
        let (value, _) = self.pending();
        let vu = self.vu;
        self.store_i32(field(offset_of!(Vu, q)), |c| {
            c.local_get(vu).mem(op::I32_LOAD, 2, value);
        });
    }

    /// Before Q is read: its pending result lands if due by now (the
    /// interpreter lands it on its cycle, `Vu::tick`; nothing reads Q in
    /// between).
    fn land_q(&mut self) {
        if !self.pipe.on {
            return;
        }
        match self.pipe.q {
            QState::None => {}
            QState::At(x) => {
                if x <= self.pipe.now {
                    self.land_q_now();
                    self.pipe.q = QState::None;
                }
            }
            QState::Locals => {
                self.code.local_get(QP);
                self.code.local_get(XQ);
                self.cyc_plus(self.pipe.now);
                self.code.op(op::I32_SUB).i32_const(0).op(op::I32_LE_S);
                self.code.op(op::I32_AND).if_();
                self.land_q_now();
                self.code.i32_const(0).local_set(QP);
                self.code.op(op::END);
            }
        }
    }

    /// The interpreter's `Vu::stall_for_q`: Q's pending result lands, the
    /// cycles it had left counted.
    fn stall_for_q(&mut self) {
        match self.pipe.q {
            QState::None => {}
            QState::At(x) => {
                self.pipe.now = self.pipe.now.max(x);
                self.land_q_now();
            }
            QState::Locals => {
                self.rebase();
                self.waited();
                self.code.local_get(QP).if_();
                self.code
                    .local_get(XQ)
                    .local_get(CYC)
                    .op(op::I32_SUB)
                    .i32_const(0)
                    .op(op::I32_GT_S)
                    .if_();
                self.code.local_get(XQ).local_set(CYC);
                self.code.op(op::END);
                self.land_q_now();
                self.code.i32_const(0).local_set(QP);
                self.code.op(op::END);
            }
        }
        self.pipe.q = QState::None;
    }

    /// WAITQ: Q's pending result lands now (`stall_for_q` has landed it).
    fn wait_q(&mut self) {
        self.stall_for_q();
    }

    /// At the program's end or stop (CYC and Q's locals as `rebase` left
    /// them): the cycle count and Q's pending result for the interpreter.
    fn pipeline_out(&mut self) {
        let (_, left) = self.pending();
        self.store_i32(field(offset_of!(Vu, cycle)), |c| {
            c.local_get(CYC);
        });
        self.code.local_get(QP).if_();
        self.code
            .local_get(XQ)
            .local_get(CYC)
            .op(op::I32_SUB)
            .local_tee(T0)
            .i32_const(0)
            .op(op::I32_LE_S)
            .if_();
        self.land_q_now();
        self.store_i32(left, |c| {
            c.i32_const(0);
        });
        self.code.op(op::ELSE);
        self.store_i32(left, |c| {
            c.local_get(T0);
        });
        self.code.op(op::END);
        self.code.op(op::ELSE);
        self.store_i32(left, |c| {
            c.i32_const(0);
        });
        self.code.op(op::END);
    }

    /// The upper instruction: its result computed (into VUP, FLAGS), and
    /// how to commit it: (register, None for ACC; mask; with flags).
    fn upper(&mut self, instr: u32) -> Option<(Option<usize>, u32, bool)> {
        if instr & 0x7FF == 0x2FF {
            return None;
        }
        let mask = (instr >> 21) & 0xF;
        let ft = ((instr >> 16) & 31) as usize;
        let fs = ((instr >> 11) & 31) as usize;
        let fd = ((instr >> 6) & 31) as usize;
        let funct = instr & 0x3F;
        let bc = funct & 3;
        let (op_, src, to): (Op, Src, Option<usize>) = match funct {
            0x00..=0x03 => (Op::Add, Src::Lane(bc), Some(fd)),
            0x04..=0x07 => (Op::Sub, Src::Lane(bc), Some(fd)),
            0x08..=0x0B => (Op::Madd, Src::Lane(bc), Some(fd)),
            0x0C..=0x0F => (Op::Msub, Src::Lane(bc), Some(fd)),
            0x10..=0x13 => return self.minmax(fs, ft, Src::Lane(bc), fd, mask, true),
            0x14..=0x17 => return self.minmax(fs, ft, Src::Lane(bc), fd, mask, false),
            0x18..=0x1B => (Op::Mul, Src::Lane(bc), Some(fd)),
            0x1C => (Op::Mul, Src::Q, Some(fd)),
            0x1D => return self.minmax(fs, ft, Src::I, fd, mask, true),
            0x1E => (Op::Mul, Src::I, Some(fd)),
            0x1F => return self.minmax(fs, ft, Src::I, fd, mask, false),
            0x20 => (Op::Add, Src::Q, Some(fd)),
            0x21 => (Op::Madd, Src::Q, Some(fd)),
            0x22 => (Op::Add, Src::I, Some(fd)),
            0x23 => (Op::Madd, Src::I, Some(fd)),
            0x24 => (Op::Sub, Src::Q, Some(fd)),
            0x25 => (Op::Msub, Src::Q, Some(fd)),
            0x26 => (Op::Sub, Src::I, Some(fd)),
            0x27 => (Op::Msub, Src::I, Some(fd)),
            0x28 => (Op::Add, Src::T, Some(fd)),
            0x29 => (Op::Madd, Src::T, Some(fd)),
            0x2A => (Op::Mul, Src::T, Some(fd)),
            0x2B => return self.minmax(fs, ft, Src::T, fd, mask, true),
            0x2C => (Op::Sub, Src::T, Some(fd)),
            0x2D => (Op::Msub, Src::T, Some(fd)),
            0x2E => {
                self.cross(fs, ft, true, mask);
                return Some((Some(fd), mask, true));
            }
            0x2F => return self.minmax(fs, ft, Src::T, fd, mask, false),
            0x3C..=0x3F => {
                let op = (funct & 3) | ((instr >> 4) & 0x7C);
                return self.upper_special(op, mask, ft, fs);
            }
            _ => return None,
        };
        self.operands(fs, ft, src, mask);
        self.arith(op_, src, mask);
        Some((to, mask, true))
    }

    /// VS and VT: fs and ft, sanitized, for an operation on the lanes `mask`
    /// with `src` second.
    fn operands(&mut self, fs: usize, ft: usize, src: Src, mask: u32) {
        self.operand_vf(fs, mask);
        self.code.local_set(VS);
        let need = match src {
            Src::T => mask,
            Src::Lane(k) => 8 >> k,
            Src::Q | Src::I => return,
        };
        self.operand_vf(ft, need);
        self.code.local_set(VT);
    }

    /// MAX, MINI, as the interpreter's (`vu::minmax`): the operands' bits
    /// as they are (not sanitized: denormals kept), compared as
    /// sign-magnitude integers; ties give the second operand; no flags.
    fn minmax(
        &mut self,
        fs: usize,
        ft: usize,
        src: Src,
        fd: usize,
        mask: u32,
        max: bool,
    ) -> Option<(Option<usize>, u32, bool)> {
        self.up_clean = match src {
            Src::T => self.clean[fs] & self.clean[ft],
            Src::Lane(k) if self.clean[ft] & (8 >> k) != 0 => self.clean[fs],
            _ => 0,
        };
        self.load_reg(fs);
        self.code.local_set(VS);
        match src {
            Src::T => self.load_reg(ft),
            Src::Lane(k) => {
                self.load_reg(ft);
                self.lane_op(simd::F32X4_EXTRACT, k);
                self.simd(simd::F32X4_SPLAT);
            }
            Src::I => {
                self.load_vu_i32(field(offset_of!(Vu, i)));
                self.simd(simd::I32X4_SPLAT);
            }
            Src::Q => {
                self.land_q();
                self.load_vu_i32(field(offset_of!(Vu, q)));
                self.simd(simd::I32X4_SPLAT);
            }
        }
        self.code.local_set(VZ);
        // s where key(s) > key(t) (max) or < (min), else t.
        self.code.local_get(VS).local_get(VZ);
        self.order_key(VS);
        self.order_key(VZ);
        self.simd(if max { simd::I32X4_GT_S } else { simd::I32X4_LT_S });
        self.simd(simd::BITSELECT);
        self.code.local_set(VUP);
        Some((Some(fd), mask, false))
    }

    /// Pushes `local`'s lanes as MAX and MINI order them (`vu::order_key`):
    /// the magnitude, negated where the sign is set.
    fn order_key(&mut self, local: u32) {
        self.code.local_get(local);
        self.splat_i32(0x7FFF_FFFF);
        self.simd(simd::AND);
        self.code.local_get(local).i32_const(31);
        self.simd(simd::I32X4_SHR_S);
        self.code.local_tee(VX);
        self.simd(simd::XOR);
        self.code.local_get(VX);
        self.simd(simd::I32X4_SUB);
    }

    /// OPMSUB (ACC - cross) and OPMULA (the cross product): fs.yzx * ft.zxy,
    /// w 0.
    fn cross(&mut self, fs: usize, ft: usize, sub: bool, mask: u32) {
        self.operands(fs, ft, Src::T, 0xF);
        if sub {
            self.operand_vf(ACC, mask);
        }
        self.code.local_get(VS).local_get(VS);
        self.shuffle([1, 2, 0, 3]);
        self.code.local_get(VT).local_get(VT);
        self.shuffle([2, 0, 1, 3]);
        self.rz_binary(simd::F64X2_MUL, mask, false);
        self.code.op(op::I32_CONST);
        wasm::sleb(&mut self.code.bytes, 0);
        self.code.op(F32_REINTERPRET_I32);
        self.lane_op(simd::F32X4_REPLACE, 3);
        if sub {
            self.rz_binary(simd::F64X2_SUB, mask, false);
        }
        self.result_with_flags(mask);
    }

    fn upper_special(&mut self, op: u32, mask: u32, ft: usize, fs: usize) -> Option<(Option<usize>, u32, bool)> {
        let bc = op & 3;
        let (op_, src) = match op {
            0x00..=0x03 => (Op::Add, Src::Lane(bc)),
            0x04..=0x07 => (Op::Sub, Src::Lane(bc)),
            0x08..=0x0B => (Op::Madd, Src::Lane(bc)),
            0x0C..=0x0F => (Op::Msub, Src::Lane(bc)),
            // ITOF0/4/12/15: fs's raw bits, as integers.
            0x10..=0x13 => {
                // In f64 (exact: a power of two), rounded toward zero.
                let scale = [1.0f64, 16.0, 4096.0, 32768.0][bc as usize];
                self.load_reg(fs);
                self.code.local_set(VZ);
                for half in 0..2 {
                    self.code.local_get(VZ);
                    if half == 1 {
                        self.code.local_get(VZ);
                        self.shuffle([2, 3, 2, 3]);
                    }
                    self.simd(simd::F64X2_CONVERT_LOW_I32X4_S);
                    if bc != 0 {
                        let bits = (1.0 / scale).to_bits();
                        self.v128_const([bits as i32, (bits >> 32) as i32, bits as i32, (bits >> 32) as i32]);
                        self.simd(simd::F64X2_MUL);
                    }
                    self.rz_demote();
                    if half == 0 {
                        self.code.local_set(VX);
                    }
                }
                // Zeros, or from 2^-15 to 2^31: nothing to sanitize.
                self.halves_joined();
                self.code.local_set(VUP);
                return Some((Some(ft), mask, false));
            }
            // FTOI0/4/12/15: truncating, saturating.
            0x14..=0x17 => {
                let scale = [1.0f32, 16.0, 4096.0, 32768.0][bc as usize];
                self.operand_vf(fs, mask);
                self.up_clean = 0;
                self.splat_i32(scale.to_bits() as i32);
                self.simd(simd::F32X4_MUL);
                self.simd(simd::I32X4_TRUNC_SAT_F32X4_S);
                self.code.local_set(VUP);
                return Some((Some(ft), mask, false));
            }
            0x18..=0x1B => (Op::Mul, Src::Lane(bc)),
            0x1C => (Op::Mul, Src::Q),
            // ABS: fs's raw bits, without the sign.
            0x1D => {
                self.up_clean = self.clean[fs];
                self.load_reg(fs);
                self.splat_i32(0x7FFF_FFFF);
                self.simd(simd::AND);
                self.code.local_set(VUP);
                return Some((Some(ft), mask, false));
            }
            0x1E => (Op::Mul, Src::I),
            0x1F => {
                self.clip(fs, ft);
                return None;
            }
            0x20 => (Op::Add, Src::Q),
            0x21 => (Op::Madd, Src::Q),
            0x22 => (Op::Add, Src::I),
            0x23 => (Op::Madd, Src::I),
            0x24 => (Op::Sub, Src::Q),
            0x25 => (Op::Msub, Src::Q),
            0x26 => (Op::Sub, Src::I),
            0x27 => (Op::Msub, Src::I),
            0x28 => (Op::Add, Src::T),
            0x29 => (Op::Madd, Src::T),
            0x2A => (Op::Mul, Src::T),
            0x2C => (Op::Sub, Src::T),
            0x2D => (Op::Msub, Src::T),
            0x2E => {
                self.cross(fs, ft, false, mask);
                return Some((None, mask, true));
            }
            _ => return None,
        };
        self.operands(fs, ft, src, mask);
        self.arith(op_, src, mask);
        Some((None, mask, true))
    }

    /// CLIP: fs.xyz against ±|ft.w|; six new bits under the old ones, at
    /// once (the lower instruction sees them).
    fn clip(&mut self, fs: usize, ft: usize) {
        self.operands(fs, ft, Src::T, 0xF);
        // W = |ft.w| on four lanes.
        self.code.local_get(VT);
        self.lane_op(simd::F32X4_EXTRACT, 3);
        self.code.op(F32_ABS);
        self.simd(simd::F32X4_SPLAT);
        self.code.local_set(VZ);
        // Above w, and below -w: interleaved (x's two, y's, z's).
        self.code.local_get(VS).local_get(VZ);
        self.simd(simd::F32X4_GT);
        self.code.local_set(VX);
        self.code.local_get(VS).local_get(VZ);
        self.simd(simd::F32X4_NEG);
        self.simd(simd::F32X4_LT);
        self.code.local_set(VY);
        self.code.local_get(self.vu);
        self.load_clip();
        self.code.i32_const(6).op(op::I32_SHL);
        self.code.local_get(VX).local_get(VY);
        self.shuffle([0, 4, 1, 5]);
        self.simd(simd::I32X4_BITMASK);
        self.code.op(op::I32_OR);
        self.code.local_get(VX).local_get(VY);
        self.shuffle([2, 6, 3, 7]);
        self.simd(simd::I32X4_BITMASK);
        self.code.i32_const(3).op(op::I32_AND);
        self.code.i32_const(4).op(op::I32_SHL).op(op::I32_OR);
        self.code.i32_const(0xFF_FFFF).op(op::I32_AND);
        if self.pipe.on {
            self.code.local_tee(CLIP);
            self.held_clip = true;
        }
        self.code.mem(op::I32_STORE, 2, field(offset_of!(Vu, clip)));
    }

    // --- Lower instructions -------------------------------------------------------

    /// The address of a quadword of data memory, from the i32 (a quadword
    /// index) on the stack: wrapped at the memory's size.
    fn qaddr(&mut self) {
        self.code
            .i32_const(self.qmask as i32)
            .op(op::I32_AND)
            .i32_const(4)
            .op(op::I32_SHL);
        self.code.local_get(DATA).op(op::I32_ADD);
    }

    /// VI r + imm, as a data address.
    fn vi_plus(&mut self, r: usize, imm: i32) {
        self.load_vi(r);
        if imm != 0 {
            self.code.i32_const(imm).op(op::I32_ADD);
        }
        self.qaddr();
    }

    /// VF ft = the quadword at the address on the stack, in the lanes masked.
    fn load_q_to(&mut self, ft: usize, mask: u32) {
        self.code.local_set(T0);
        if ft == 0 {
            return;
        }
        self.store_reg(ft, mask, 0, |e| {
            e.code.local_get(T0);
            e.simd_mem(simd::LOAD, 0);
        });
    }

    /// The quadword at the address on the stack = the vector `value`
    /// pushes, in the lanes masked.
    fn store_q(&mut self, mask: u32, value: impl FnOnce(&mut Self)) {
        self.code.local_set(T0);
        if mask == 0 {
            return;
        }
        self.code.local_get(T0);
        value(self);
        if mask != 0xF {
            self.code.local_get(T0);
            self.simd_mem(simd::LOAD, 0);
            self.blend(mask);
        }
        self.simd_mem(simd::STORE, 0);
    }

    /// The first lane a mask selects (x first), or x.
    fn first_lane(mask: u32) -> u32 {
        (0..4).find(|k| mask & (8 >> k) != 0).unwrap_or(0)
    }

    /// A conditional branch's condition, in COND.
    /// A conditional branch's condition into COND, reading the VI register
    /// the instruction before wrote (VB_R) as it was (VB_V).
    fn branch_cond_before(&mut self, instr: u32) {
        let op_ = instr >> 25;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        // select: VB_V (sign-extended) if VB_R is r, else VI r.
        let old = |e: &mut Self, r: usize| {
            if r != 0 {
                e.code
                    .local_get(VB_V)
                    .i32_const(16)
                    .op(op::I32_SHL)
                    .i32_const(16)
                    .op(op::I32_SHR_S);
            }
            e.load_vi_signed(r);
            if r != 0 {
                e.code.local_get(VB_R).i32_const(r as i32).op(op::I32_EQ).op(op::SELECT);
            }
        };
        match op_ {
            0x28 | 0x29 => {
                old(self, it);
                old(self, is);
                self.code.op(if op_ == 0x28 { op::I32_EQ } else { op::I32_NE });
            }
            _ => {
                old(self, is);
                self.code.i32_const(0);
                self.code.op(match op_ {
                    0x2C => op::I32_LT_S,
                    0x2D => op::I32_GT_S,
                    0x2E => op::I32_LE_S,
                    _ => op::I32_GE_S,
                });
            }
        }
        self.code.local_set(COND);
    }

    fn branch_cond(&mut self, instr: u32) {
        let op_ = instr >> 25;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        match op_ {
            0x28 | 0x29 => {
                self.load_vi_signed(it);
                self.load_vi_signed(is);
                self.code.op(if op_ == 0x28 { op::I32_EQ } else { op::I32_NE });
            }
            _ => {
                self.load_vi_signed(is);
                self.code.i32_const(0);
                self.code.op(match op_ {
                    0x2C => op::I32_LT_S,
                    0x2D => op::I32_GT_S,
                    0x2E => op::I32_LE_S,
                    _ => op::I32_GE_S,
                });
            }
        }
        self.code.local_set(COND);
    }

    fn lower(&mut self, instr: u32, pc: u32) {
        let op_ = instr >> 25;
        let mask = (instr >> 21) & 0xF;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        let imm11 = ((instr & 0x7FF) as i32) << 21 >> 21;
        let next = pc.wrapping_add(1) & self.wrap;
        match op_ {
            // LQ, SQ
            0x00 => {
                let ft = ((instr >> 16) & 31) as usize;
                self.vi_plus(is, imm11);
                self.load_q_to(ft, mask);
            }
            0x01 => {
                let fs = ((instr >> 11) & 31) as usize;
                self.vi_plus(it, imm11);
                self.store_q(mask, |e| e.load_reg(fs));
            }
            // ILW: the lane's low halfword; ISW: VI it on the lanes.
            0x04 => {
                let k = Self::first_lane(mask);
                self.vi_plus(is, imm11);
                self.code.local_set(T0);
                self.set_vi(it, |e| {
                    e.code.local_get(T0).mem(op::I32_LOAD16_U, 1, 4 * k);
                });
            }
            0x05 => {
                self.vi_plus(is, imm11);
                self.store_q(mask, |e| {
                    e.load_vi(it);
                    e.simd(simd::I32X4_SPLAT);
                });
            }
            // IADDIU, ISUBIU
            0x08 | 0x09 => {
                let imm15 = ((instr & 0x7FF) | ((instr >> 10) & 0x7800)) as i32;
                self.set_vi(it, |e| {
                    e.load_vi(is);
                    e.code
                        .i32_const(imm15)
                        .op(if op_ == 0x08 { op::I32_ADD } else { op::I32_SUB });
                });
            }
            // Clip flag tests (on what this instruction sees), FCSET.
            0x10 => self.set_vi(1, |e| {
                e.seen(Flag::Clip);
                e.code
                    .i32_const(0xFF_FFFF)
                    .op(op::I32_AND)
                    .i32_const((instr & 0xFF_FFFF) as i32)
                    .op(op::I32_EQ);
            }),
            0x11 => {
                self.held_clip = false;
                self.store_i32(field(offset_of!(Vu, clip)), |c| {
                    c.i32_const((instr & 0xFF_FFFF) as i32);
                });
            }
            0x12 => self.set_vi(1, |e| {
                e.seen(Flag::Clip);
                e.code
                    .i32_const((instr & 0xFF_FFFF) as i32)
                    .op(op::I32_AND)
                    .i32_const(0)
                    .op(op::I32_NE);
            }),
            0x13 => self.set_vi(1, |e| {
                e.seen(Flag::Clip);
                e.code
                    .i32_const(instr as i32)
                    .op(op::I32_OR)
                    .i32_const(0xFF_FFFF)
                    .op(op::I32_AND);
                e.code.i32_const(0xFF_FFFF).op(op::I32_EQ);
            }),
            0x1C => self.set_vi(it, |e| {
                e.seen(Flag::Clip);
                e.code.i32_const(0xFFF).op(op::I32_AND);
            }),
            // Status flag tests, FSSET.
            0x14..=0x17 => {
                let imm12 = ((instr & 0x7FF) | ((instr >> 10) & 0x800)) as i32;
                let st = |e: &mut Self| {
                    e.seen(Flag::Status);
                    e.code.i32_const(0xFFF).op(op::I32_AND);
                };
                match op_ {
                    0x14 => self.set_vi(it, |e| {
                        st(e);
                        e.code.i32_const(imm12).op(op::I32_EQ);
                    }),
                    0x15 => {
                        self.flush_flags();
                        let status = field(offset_of!(Vu, status));
                        let vu = self.vu;
                        self.store_i32(status, |c| {
                            c.local_get(vu)
                                .mem(op::I32_LOAD, 2, status)
                                .i32_const(0x3F)
                                .op(op::I32_AND);
                            c.i32_const(imm12 & 0xFC0).op(op::I32_OR);
                        });
                    }
                    0x16 => self.set_vi(it, |e| {
                        st(e);
                        e.code.i32_const(imm12).op(op::I32_AND);
                    }),
                    _ => self.set_vi(it, |e| {
                        st(e);
                        e.code.i32_const(imm12).op(op::I32_OR);
                    }),
                }
            }
            // MAC flag tests.
            0x18 => self.set_vi(it, |e| {
                e.seen(Flag::Mac);
                e.code.i32_const(0xFFFF).op(op::I32_AND);
                e.load_vi(is);
                e.code.op(op::I32_EQ);
            }),
            0x1A => self.set_vi(it, |e| {
                e.seen(Flag::Mac);
                e.load_vi(is);
                e.code.op(op::I32_AND);
            }),
            0x1B => self.set_vi(it, |e| {
                e.seen(Flag::Mac);
                e.load_vi(is);
                e.code.op(op::I32_OR);
            }),
            // Branches: their target or condition, for the block's end.
            0x20 => {}
            0x21 => self.set_vi(it, |e| {
                e.code.i32_const(next.wrapping_add(1) as i32);
            }),
            0x24 => {
                self.load_vi(is);
                self.code.local_set(TARGET);
            }
            0x25 => {
                self.load_vi(is);
                self.code.local_set(TARGET);
                self.set_vi(it, |e| {
                    e.code.i32_const(next.wrapping_add(1) as i32);
                });
            }
            0x28 | 0x29 | 0x2C..=0x2F => {
                if !std::mem::take(&mut self.cond_early) {
                    self.branch_cond(instr);
                }
            }
            0x40 => self.lower_special(instr, pc),
            _ => {}
        }
    }

    /// The flag word (at offset `f` in `Flags`) this instruction sees, as
    /// `Vu::visible_flags` picks its slot: n % 4, or the latest of the next
    /// three ready by `cycle`.
    fn seen(&mut self, flag: Flag) {
        if self.planning {
            self.plan_reader(flag);
            self.code.i32_const(0);
            return;
        }
        if let Some(m) = self.plan.source[self.at as usize] {
            self.code.local_get(SEEN + 4 * flag as u32 + m % 4);
            return;
        }
        let f = match flag {
            Flag::Clip => offset_of!(Flags, clip),
            Flag::Mac => offset_of!(Flags, mac),
            Flag::Status => offset_of!(Flags, status),
        };
        if flag == Flag::Clip && !self.plan.unsettle {
            self.load_clip();
            self.code.local_set(T1);
            self.code.local_get(SETTLED).op(op::I32_EQZ).if_();
            self.seen_in_memory(f);
            self.code.local_set(T1);
            self.code.op(op::END).local_get(T1);
        } else {
            self.seen_in_memory(f);
        }
    }

    /// `seen`, from the history in memory: chosen as it runs.
    fn seen_in_memory(&mut self, f: usize) {
        let size = std::mem::size_of::<Flags>() as i32;
        let at = self.at as i32;
        self.code
            .local_get(N)
            .i32_const(at)
            .op(op::I32_ADD)
            .i32_const(3)
            .op(op::I32_AND);
        for j in 1..4 {
            // [slot] -> [slot, k, not ready] -> select: slot if not ready.
            self.code
                .local_get(N)
                .i32_const(at + j)
                .op(op::I32_ADD)
                .i32_const(3)
                .op(op::I32_AND);
            self.code
                .local_get(N)
                .i32_const(at + j)
                .op(op::I32_ADD)
                .i32_const(3)
                .op(op::I32_AND)
                .i32_const(4)
                .op(op::I32_MUL);
            self.code.local_get(self.vu).op(op::I32_ADD);
            self.code.mem(op::I32_LOAD, 2, field(offset_of!(Vu, flag_ready)));
            self.cyc_plus(self.pipe.now);
            self.code.op(op::I32_SUB).i32_const(0).op(op::I32_GT_S);
            self.code.op(op::SELECT);
        }
        self.code.i32_const(size).op(op::I32_MUL);
        self.code.local_get(self.vu).op(op::I32_ADD);
        self.code.mem(op::I32_LOAD, 2, field(offset_of!(Vu, flag_history) + f));
    }

    fn lower_special(&mut self, instr: u32, pc: u32) {
        let funct = instr & 0x3F;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        let id = ((instr >> 6) & 15) as usize;
        match funct {
            0x30 | 0x31 | 0x34 | 0x35 => self.set_vi(id, |e| {
                e.load_vi(is);
                e.load_vi(it);
                e.code.op(match funct {
                    0x30 => op::I32_ADD,
                    0x31 => op::I32_SUB,
                    0x34 => op::I32_AND,
                    _ => op::I32_OR,
                });
            }),
            0x32 => {
                let imm5 = ((((instr >> 6) & 0x1F) as i32) << 27) >> 27;
                self.set_vi(it, |e| {
                    e.load_vi(is);
                    e.code.i32_const(imm5).op(op::I32_ADD);
                });
            }
            0x3C..=0x3F => {
                let op = (funct & 3) | ((instr >> 4) & 0x7C);
                self.special2(op, instr, pc);
            }
            _ => {}
        }
    }

    fn special2(&mut self, op_: u32, instr: u32, pc: u32) {
        let mask = (instr >> 21) & 0xF;
        let ft = ((instr >> 16) & 31) as usize;
        let fs = ((instr >> 11) & 31) as usize;
        let it = ft & 15;
        let is = fs & 15;
        let fsf = (instr >> 21) & 3;
        let ftf = (instr >> 23) & 3;
        match op_ {
            // MOVE, MR32
            0x30 if ft != 0 => {
                self.store_reg(ft, mask, self.clean[fs], |e| e.load_reg(fs));
            }
            0x31 if ft != 0 => {
                let c = self.clean[fs];
                self.store_reg(ft, mask, c << 1 | c >> 3, |e| {
                    e.load_reg(fs);
                    e.code.local_tee(VX).local_get(VX);
                    e.shuffle([1, 2, 3, 0]);
                });
            }
            0x30 | 0x31 => {}
            // LQI, SQI, LQD, SQD
            0x34 => {
                self.load_vi(is);
                self.qaddr();
                self.load_q_to(ft, mask);
                self.inc_vi(is, 1);
            }
            0x35 => {
                self.load_vi(it);
                self.qaddr();
                self.store_q(mask, |e| e.load_reg(fs));
                self.inc_vi(it, 1);
            }
            0x36 => {
                self.inc_vi(is, -1);
                self.load_vi(is);
                self.qaddr();
                self.load_q_to(ft, mask);
            }
            0x37 => {
                self.inc_vi(it, -1);
                self.load_vi(it);
                self.qaddr();
                self.store_q(mask, |e| e.load_reg(fs));
            }
            0x38..=0x3A if self.divider => self.divide(op_, fs, ft, fsf, ftf),
            0x38..=0x3A => self.divide_nearest(op_, fs, ft, fsf, ftf),
            0x3B => self.wait_q(),
            // MTIR: a lane's low 16 bits; MFIR: VI sign-extended.
            0x3C => self.set_vi(it, |e| {
                e.load_vu_i32(vf(fs) + 4 * fsf);
            }),
            0x3D if ft != 0 => {
                self.store_reg(ft, mask, 0, |e| {
                    e.load_vi_signed(is);
                    e.simd(simd::I32X4_SPLAT);
                });
            }
            0x3D => {}
            // ILWR, ISWR
            0x3E => {
                let k = Self::first_lane(mask);
                self.load_vi(is);
                self.qaddr();
                self.code.local_set(T0);
                self.set_vi(it, |e| {
                    e.code.local_get(T0).mem(op::I32_LOAD16_U, 1, 4 * k);
                });
            }
            0x3F => {
                self.load_vi(is);
                self.qaddr();
                self.store_q(mask, |e| {
                    e.load_vi(it);
                    e.simd(simd::I32X4_SPLAT);
                });
            }
            // MFP: P, its pending result landed if due.
            0x64 => {
                self.land_p(false);
                if ft != 0 {
                    self.store_reg(ft, mask, 0, |e| {
                        e.load_vu_i32(field(offset_of!(Vu, p)));
                        e.simd(simd::I32X4_SPLAT);
                    });
                }
            }
            // WAITP.
            0x7B => self.land_p(true),
            // ESADD, ELENG, ERLENG: most of what programs ask of the EFU.
            0x70 | 0x72 | 0x73 => self.efu_squares(op_, fs),
            // XTOP, XITOP.
            0x68 => self.set_vi(it, |e| {
                e.code
                    .local_get(e.vu)
                    .mem(op::I32_LOAD16_U, 1, field(offset_of!(Vu, top)));
            }),
            0x69 => self.set_vi(it, |e| {
                e.code
                    .local_get(e.vu)
                    .mem(op::I32_LOAD16_U, 1, field(offset_of!(Vu, itop)));
            }),
            // The random numbers, the rest of the EFU: the interpreter's.
            0x40..=0x43 => self.helper(instr, pc),
            0x6C => self.xgkick(is, instr, pc),
            0x78..=0x7A => self.efu_root(op_, fs, (instr >> 21) & 3),
            0x71 | 0x74..=0x77 | 0x7C..=0x7E => {
                self.helper(instr, pc);
                self.pipe.p_landed = false;
            }
            _ => {}
        }
    }

    /// VI r += delta (VI0 stays 0).
    fn inc_vi(&mut self, r: usize, delta: i32) {
        self.set_vi(r, |e| {
            e.load_vi(r);
            e.code.i32_const(delta).op(op::I32_ADD);
        });
    }

    /// The interpreter sends the pending XGKICK's packet (`Vu::flush_kick`),
    /// as the instruction at `pc` after the XGKICK ends.
    fn flush_kick(&mut self, pc: u32) {
        self.call_helper(crate::vu::FLUSH_KICK, pc);
    }

    /// XGKICK: its packet noted (`Vu::kick_on`), one still pending sent first.
    fn xgkick(&mut self, is: usize, instr: u32, pc: u32) {
        let [on, addr, at] = [
            offset_of!(Vu, kick_on),
            offset_of!(Vu, kick_addr),
            offset_of!(Vu, kick_pc),
        ]
        .map(field);
        self.load_vi(is);
        self.code.local_set(T0);
        self.load_vu_i32(on);
        self.code.if_();
        self.call_helper(instr, pc);
        self.code.op(op::ELSE);
        self.store_i32(on, |c| {
            c.i32_const(1);
        });
        self.store_i32(addr, |c| {
            c.local_get(T0);
        });
        self.store_i32(at, |c| {
            c.i32_const(pc as i32);
        });
        self.code.op(op::END);
    }

    /// The same, if one is pending: a block's first instruction, after a
    /// block that may have ended with an XGKICK.
    fn flush_kick_if_pending(&mut self, pc: u32) {
        self.load_vu_i32(field(offset_of!(Vu, kick_on)));
        self.code.if_();
        self.flush_kick(pc);
        self.code.op(op::END);
    }

    /// The interpreter runs the lower instruction (its pc as it has it).
    fn helper(&mut self, instr: u32, pc: u32) {
        self.flush_flags();
        // It may write a VF register.
        self.forget_registers();
        // The cycle it runs at (P's latency counts from it).
        let now = self.pipe.now;
        let vu = self.vu;
        self.code.local_get(vu);
        self.cyc_plus(now);
        self.code.mem(op::I32_STORE, 2, field(offset_of!(Vu, cycle)));
        self.call_helper(instr, pc);
    }

    /// The same, for an instruction that reads and writes none of what the
    /// locals hold: no register but VI ones (memory has them), no flag, not
    /// the cycle (XGKICK, `FLUSH_KICK`).
    fn call_helper(&mut self, instr: u32, pc: u32) {
        let next = pc.wrapping_add(1) & self.wrap;
        self.code.local_get(self.vu).local_get(GIF).local_get(GS);
        self.code.i32_const(instr as i32).i32_const(next as i32);
        self.code.i32_const(self.helper as i32).call_indirect(HELPER_TYPE);
    }

    /// The interpreter's `Vu::land_p`: the EFU's pending result lands in P,
    /// at once (`now`) or if its cycle has come.
    fn land_p(&mut self, now: bool) {
        if self.pipe.p_landed {
            return;
        }
        let pending = offset_of!(Vu, pending_p);
        let [on, value, at] = [
            offset_of!(PendingP, on),
            offset_of!(PendingP, value),
            offset_of!(PendingP, at),
        ]
        .map(|o| field(pending + o));
        self.load_vu_i32(on);
        self.code.if_();
        if !now {
            self.cyc_plus(self.pipe.now);
            self.load_vu_i32(at);
            self.code.op(op::I32_SUB).i32_const(0).op(op::I32_GE_S).if_();
        }
        let vu = self.vu;
        self.store_i32(field(offset_of!(Vu, p)), |c| {
            c.local_get(vu).mem(op::I32_LOAD, 2, value);
        });
        for o in [on, value, at] {
            self.store_i32(o, |c| {
                c.i32_const(0);
            });
        }
        if !now {
            self.code.op(op::END);
        }
        self.code.op(op::END);
        self.pipe.p_landed = now;
    }

    /// ESADD, ELENG, ERLENG: x² + y² + z² of VF `fs`, its square root, or one
    /// over that, pending for P, to the bit as `vu::efu` has them. In f64s,
    /// two at a time, each step rounded toward zero (square root and
    /// quotient first to nearest; with the exact divider, `vu::efu_root`'s
    /// by `helpers::quotient`).
    fn efu_squares(&mut self, op_: u32, fs: usize) {
        // f64s by their upper halves (the lower ones 0).
        let pair = |upper: u32| [0, upper as i32, 0, upper as i32];
        self.land_p(true);
        // |x|, |y|, |z| as f64s: the exponent moved to its new bias. Zeros and
        // denormals become less than 2^-126, and their squares 0 below.
        self.load_reg(fs);
        self.splat_i32(ABS);
        self.simd(simd::AND);
        self.code.local_set(VZ);
        for (half, to) in [
            (simd::I64X2_EXTEND_LOW_I32X4_U, VX),
            (simd::I64X2_EXTEND_HIGH_I32X4_U, VY),
        ] {
            self.code.local_get(VZ);
            self.simd(half);
            self.code.i32_const(29);
            self.simd(simd::I64X2_SHL);
            self.v128_const(pair(896 << 20));
            self.simd(simd::I64X2_ADD);
            self.code.local_tee(to).local_get(to);
            self.simd(simd::F64X2_MUL);
            self.code.local_get(KONST_RZ);
            self.simd(simd::AND);
            // Below the smallest exponent: 0.
            self.code.local_tee(to).local_get(to);
            self.v128_const(pair((1023 - 126) << 20));
            self.simd(simd::F64X2_GE);
            self.simd(simd::AND);
            self.code.local_set(to);
        }
        // (x² + y²) + z², at most the largest number (a square or a sum
        // beyond it would be that, and so would what it is added to).
        self.code.local_get(VX).local_get(VX).local_get(VX);
        self.shuffle([2, 3, 0, 1]);
        self.simd(simd::F64X2_ADD);
        self.code.local_get(KONST_RZ);
        self.simd(simd::AND);
        self.code.local_get(VY);
        self.simd(simd::F64X2_ADD);
        self.code.local_get(KONST_RZ);
        self.simd(simd::AND);
        self.v128_const([RZ[0], 0x47FF_FFFF, RZ[0], 0x47FF_FFFF]);
        self.simd(simd::F64X2_MIN);
        self.code.local_tee(VX);
        self.lane_op(simd::I32X4_EXTRACT, 1);
        self.code.local_set(T0);
        self.code.local_get(VX);
        // With the exact divider, the root (and its inverse) from the sum's
        // bits, by `helpers::quotient`; else in f64s, to nearest.
        let exact = self.divider && op_ != 0x70;
        if op_ != 0x70 && !exact {
            self.simd(simd::F64X2_SQRT);
            self.nearest_f64();
        }
        if op_ == 0x73 && !exact {
            self.code.local_get(KONST_RZ);
            self.simd(simd::AND);
            self.code.local_set(VX);
            self.v128_const(pair(1023 << 20));
            self.code.local_get(VX);
            self.simd(simd::F64X2_DIV);
            self.nearest_f64();
        }
        // As an f32's bits (within its range), unless the sum is 0.
        self.code.i32_const(29);
        self.simd(simd::I64X2_SHR_U);
        self.lane_op(simd::I32X4_EXTRACT, 0);
        self.code.i32_const((896u32 << 23) as i32).op(op::I32_SUB);
        self.code.i32_const(if op_ == 0x73 && !exact { ABS } else { 0 });
        self.code.local_get(T0).op(op::SELECT).local_set(T1);
        if exact {
            self.code.i32_const(op_ as i32).local_get(T1).i32_const(0);
            self.code.i32_const(self.quotient as i32).call_indirect(QUOTIENT_TYPE);
            self.code.local_set(T1);
        }
        self.pend_p(match op_ {
            0x70 => 11,
            0x72 => 18,
            _ => 24,
        });
    }

    /// ESQRT, ERSQRT, ERCPR: the square root of a field of VF `fs`, one over
    /// that, or one over the field, pending for P (`helpers::quotient`).
    fn efu_root(&mut self, op_: u32, fs: usize, fsf: u32) {
        self.land_p(true);
        self.code.i32_const(op_ as i32);
        self.load_vu_i32(vf(fs) + 4 * fsf);
        self.code.i32_const(0);
        self.code.i32_const(self.quotient as i32).call_indirect(QUOTIENT_TYPE);
        self.code.local_set(T1);
        self.pend_p(if op_ == 0x79 { 18 } else { 12 });
    }

    /// The EFU's result, in T1, pending for P, `latency` cycles from now.
    fn pend_p(&mut self, latency: u32) {
        let pending = offset_of!(Vu, pending_p);
        self.store_i32(field(pending + offset_of!(PendingP, on)), |c| {
            c.i32_const(1);
        });
        self.store_i32(field(pending + offset_of!(PendingP, value)), |c| {
            c.local_get(T1);
        });
        self.code.local_get(self.vu);
        self.cyc_plus(self.pipe.now + latency);
        self.code
            .mem(op::I32_STORE, 2, field(pending + offset_of!(PendingP, at)));
        self.pipe.p_landed = false;
    }

    /// The f64s on the stack rounded to an f32's mantissa, to nearest
    /// (`fpu::nearest`; the bits below are for the caller to cut). Uses VZ.
    fn nearest_f64(&mut self) {
        self.code.local_tee(VZ).local_get(VZ);
        self.code.i32_const(29);
        self.simd(simd::I64X2_SHR_U);
        self.v128_const([1, 0, 1, 0]);
        self.simd(simd::AND);
        self.simd(simd::I64X2_ADD);
        self.v128_const([0x0FFF_FFFF, 0, 0x0FFF_FFFF, 0]);
        self.simd(simd::I64X2_ADD);
    }

    /// DIV, SQRT, RSQRT without the exact divider: Q's next value from
    /// wasm's f32 division and square root (to nearest), after its latency
    /// (7, 7, 13).
    fn divide_nearest(&mut self, op_: u32, fs: usize, ft: usize, fsf: u32, ftf: u32) {
        // (In macro mode none is ever under way.)
        if self.pipe.on {
            self.wait_q();
        }
        let s_at = vf(fs) + 4 * fsf;
        let t_at = vf(ft) + 4 * ftf;
        let (value, left) = self.pending();
        // s, t sanitized, as f32 bits.
        self.load_vu_i32(s_at);
        self.sanitize_scalar();
        self.code.local_set(DIV_S);
        self.load_vu_i32(t_at);
        self.sanitize_scalar();
        self.code.local_set(DIV_T);
        let f32_of = |c: &mut Code, l: u32| {
            c.local_get(l).op(F32_REINTERPRET_I32);
        };
        match op_ {
            0x38 => {
                // t == 0: ±max, with s and t's raw signs; else s / t.
                self.code.local_get(self.vu);
                self.load_vu_i32(s_at);
                self.load_vu_i32(t_at);
                self.code
                    .op(op::I32_XOR)
                    .i32_const(SIGN)
                    .op(op::I32_AND)
                    .i32_const(MAX)
                    .op(op::I32_OR);
                f32_of(&mut self.code, DIV_S);
                f32_of(&mut self.code, DIV_T);
                self.code.op(F32_DIV).op(I32_REINTERPRET_F32);
                self.sanitize_scalar();
                f32_of(&mut self.code, DIV_T);
                self.code.i32_const(0).op(F32_REINTERPRET_I32).op(F32_EQ);
                self.code.op(op::SELECT);
                self.code.mem(op::I32_STORE, 2, value);
            }
            0x39 => {
                self.code.local_get(self.vu);
                f32_of(&mut self.code, DIV_T);
                self.code.op(F32_ABS).op(F32_SQRT).op(I32_REINTERPRET_F32);
                self.sanitize_scalar();
                self.code.mem(op::I32_STORE, 2, value);
            }
            _ => {
                // r = sqrt(|t|): r == 0 gives max; else s / r.
                f32_of(&mut self.code, DIV_T);
                self.code
                    .op(F32_ABS)
                    .op(F32_SQRT)
                    .op(I32_REINTERPRET_F32)
                    .local_set(DIV_T);
                self.code.local_get(self.vu);
                self.code.i32_const(MAX);
                f32_of(&mut self.code, DIV_S);
                f32_of(&mut self.code, DIV_T);
                self.code.op(F32_DIV).op(I32_REINTERPRET_F32);
                self.sanitize_scalar();
                f32_of(&mut self.code, DIV_T);
                self.code.i32_const(0).op(F32_REINTERPRET_I32).op(F32_EQ);
                self.code.op(op::SELECT);
                self.code.mem(op::I32_STORE, 2, value);
            }
        }
        let latency = if op_ == 0x3A { 13 } else { 7 };
        self.pipe.q = QState::At(self.pipe.now + latency);
        let _ = left;
    }

    /// The scalar (i32 bits) on the stack, sanitized.
    fn sanitize_scalar(&mut self) {
        self.code.local_tee(T0).i32_const(EXP).op(op::I32_AND).local_set(T1);
        // exponent max: sign | max
        self.code
            .local_get(T0)
            .i32_const(SIGN)
            .op(op::I32_AND)
            .i32_const(MAX)
            .op(op::I32_OR);
        // exponent 0: sign
        self.code.local_get(T0).i32_const(SIGN).op(op::I32_AND);
        self.code.local_get(T0);
        self.code.local_get(T1).op(op::I32_EQZ).op(op::SELECT);
        self.code.local_get(T1).i32_const(EXP).op(op::I32_EQ).op(op::SELECT);
    }

    /// DIV, SQRT, RSQRT: Q's next value (`helpers::quotient`: the divider
    /// and square root unit's recurrence), after its latency (7, 7, 13).
    fn divide(&mut self, op_: u32, fs: usize, ft: usize, fsf: u32, ftf: u32) {
        self.wait_q();
        let (value, _) = self.pending();
        self.code.local_get(self.vu).i32_const(op_ as i32);
        self.load_vu_i32(vf(fs) + 4 * fsf);
        self.load_vu_i32(vf(ft) + 4 * ftf);
        self.code.i32_const(self.quotient as i32).call_indirect(QUOTIENT_TYPE);
        self.code.mem(op::I32_STORE, 2, value);
        let latency = if op_ == 0x3A { 13 } else { 7 };
        self.pipe.q = QState::At(self.pipe.now + latency);
    }
}
