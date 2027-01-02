//! Compiles a block of EE code into a WebAssembly function:
//! `(ee: i32, bus: i32, left: i32, start: i32) -> i32`, which runs the block on the
//! `Ee` and `Bus` at those addresses (of the emulator's own memory), for at
//! at most `left` cycles (`cost`), and returns how many are left (`start`:
//! see `Slot::start`).
//!
//! Blocks that run much are compiled again with those they go to, up to
//! `GROUP_WORDS` instructions in one function (`group`), where a jump from
//! one to another is a branch: a call through the table costs as much as
//! ten instructions of the EE's, and browsers optimise a function once
//! enough of its code ran, which thousands of small ones take long to do.
//!
//! A block runs from its first instruction to a jump and its delay slot,
//! or to an instruction after which the interpreter must look again (COP0,
//! SYSCALL, BREAK), or to the end of its 4 KiB page, or `MAX_LEN`
//! instructions. A branch not taken goes on in the block; one taken leaves
//! it, unless it goes to the block's own code (`walk`, `scopes`). The
//! integer instructions, the branches, the moves to and
//! from the FPU and VU0, and VU0's upper instructions in macro mode (with
//! the VU compiler's code) are compiled; the others call `exec` (the
//! interpreter, for that one instruction), and the block stops early when
//! one of those takes an exception or changes where the EE goes next.

use std::mem::offset_of;

use super::super::{Ee, cost};
use super::wasm::{self, Code, FuncType, I32, op};
use super::{ALONE_TYPE, BLOCK_TYPE, EXEC_TYPE, EXTRA, FENCED, GROUP_BIT, LEFT_BIT, MEMBER_BIT, SLOTS, Slot, UNFENCED};
use crate::ee::fpu;
use crate::vu_jit::{MACRO_I32_LOCALS, MACRO_V128_LOCALS, V128_TYPE, macro_lower, macro_upper};

/// Instructions in a block, at most (its delay slot not counted).
pub const MAX_LEN: usize = 64;
/// Instructions between two checks that the rest fits in the slice, at most.
pub(super) const SEGMENT: usize = 8;

/// Blocks in a group, at most (`Slot::start` counts them in 8 bits), and
/// their instructions.
pub(super) const GROUP: usize = 128;
pub(super) const GROUP_WORDS: usize = 3000;
const BR_TABLE: u8 = 0x0E;
const NOP: u8 = 0x01;

/// Float opcodes the shared encoder does not name.
const F64_EQ: u8 = 0x61;
const F64_LT: u8 = 0x63;
const F64_LE: u8 = 0x65;
const F64_ADD: u8 = 0xA0;
const F64_MUL: u8 = 0xA2;
const F64_DIV: u8 = 0xA3;
const I32_GE_U: u8 = 0x4F;
const F32_DEMOTE_F64: u8 = 0xB6;
const F64_PROMOTE_F32: u8 = 0xBB;
const I32_REINTERPRET_F32: u8 = 0xBC;
const F32_REINTERPRET_I32: u8 = 0xBE;
const F64_NE: u8 = 0x62;
const F64_GT: u8 = 0x64;
const F64_GE: u8 = 0x66;
const F64_ABS: u8 = 0x99;
const F64_SQRT: u8 = 0x9F;
const F64_CONVERT_I32_S: u8 = 0xB7;
const I64_REINTERPRET_F64: u8 = 0xBD;
const F64_REINTERPRET_I64: u8 = 0xBF;

/// SIMD opcodes (after the 0xFD prefix).
mod simd {
    pub const LOAD: u32 = 0x00;
    pub const STORE: u32 = 0x0B;
    pub const CONST: u32 = 0x0C;
    pub const SHUFFLE: u32 = 0x0D;
    pub const SWIZZLE: u32 = 0x0E;
    pub const I8X16_SPLAT: u32 = 0x0F;
    pub const I8X16_EQ: u32 = 0x23;
    pub const I8X16_GT_S: u32 = 0x27;
    pub const I16X8_EQ: u32 = 0x2D;
    pub const I16X8_GT_S: u32 = 0x31;
    pub const I32X4_EQ: u32 = 0x37;
    pub const I32X4_GT_S: u32 = 0x3B;
    pub const NOT: u32 = 0x4D;
    pub const AND: u32 = 0x4E;
    pub const OR: u32 = 0x50;
    pub const XOR: u32 = 0x51;
    pub const I8X16_ADD: u32 = 0x6E;
    pub const I8X16_ADD_SAT_S: u32 = 0x6F;
    pub const I8X16_ADD_SAT_U: u32 = 0x70;
    pub const I8X16_SUB: u32 = 0x71;
    pub const I8X16_SUB_SAT_S: u32 = 0x72;
    pub const I8X16_SUB_SAT_U: u32 = 0x73;
    pub const I16X8_NARROW_I32X4_S: u32 = 0x85;
    pub const I16X8_SHL: u32 = 0x8B;
    pub const I16X8_SHR_S: u32 = 0x8C;
    pub const I16X8_SHR_U: u32 = 0x8D;
    pub const I16X8_ADD: u32 = 0x8E;
    pub const I16X8_ADD_SAT_S: u32 = 0x8F;
    pub const I16X8_ADD_SAT_U: u32 = 0x90;
    pub const I16X8_SUB: u32 = 0x91;
    pub const I16X8_SUB_SAT_S: u32 = 0x92;
    pub const I16X8_SUB_SAT_U: u32 = 0x93;
    pub const I16X8_MIN_S: u32 = 0x96;
    pub const I16X8_MAX_S: u32 = 0x98;
    pub const I32X4_SHL: u32 = 0xAB;
    pub const I32X4_SHR_S: u32 = 0xAC;
    pub const I32X4_SHR_U: u32 = 0xAD;
    pub const I32X4_ADD: u32 = 0xAE;
    pub const I32X4_SUB: u32 = 0xB1;
    pub const I32X4_MIN_S: u32 = 0xB6;
    pub const I32X4_MAX_S: u32 = 0xB8;
    pub const I32X4_EXTMUL_LOW_I16X8_S: u32 = 0xBC;
    pub const I32X4_EXTMUL_HIGH_I16X8_S: u32 = 0xBD;
}

/// What rd gets, for an MMI instruction compiled: from rs and rt (an
/// operation, or a shuffle of rt's and rs's lanes), or rt shifted by sa.
pub(super) enum MmiOp {
    Binary(u32),
    Nor,
    /// `i8x16.shuffle`'s lanes: 0 to 15 rt's bytes, 16 to 31 rs's.
    Shuffle([u8; 16]),
    Shift(u32),
    /// QFSRV: rs:rt shifted right by SA bytes.
    Funnel,
}

/// The MMI instructions with an exact SIMD equivalent (lanes added,
/// compared, interleaved, packed, shifted, reordered...), by function and
/// sa; None for the others (the 32-bit saturating ones, PABS, HI and
/// LO's).
pub(super) fn mmi_op(funct: u32, sa: u32) -> Option<MmiOp> {
    use MmiOp::{Binary, Shift, Shuffle};
    Some(match (funct, sa) {
        (0x08, 0x00) => Binary(simd::I32X4_ADD),
        (0x08, 0x01) => Binary(simd::I32X4_SUB),
        (0x08, 0x02) => Binary(simd::I32X4_GT_S),
        (0x08, 0x03) => Binary(simd::I32X4_MAX_S),
        (0x08, 0x04) => Binary(simd::I16X8_ADD),
        (0x08, 0x05) => Binary(simd::I16X8_SUB),
        (0x08, 0x06) => Binary(simd::I16X8_GT_S),
        (0x08, 0x07) => Binary(simd::I16X8_MAX_S),
        (0x08, 0x08) => Binary(simd::I8X16_ADD),
        (0x08, 0x09) => Binary(simd::I8X16_SUB),
        (0x08, 0x0A) => Binary(simd::I8X16_GT_S),
        (0x08, 0x12) => Shuffle(interleave(4, false)),
        (0x08, 0x13) => Shuffle(pack(4)),
        (0x08, 0x14) => Binary(simd::I16X8_ADD_SAT_S),
        (0x08, 0x15) => Binary(simd::I16X8_SUB_SAT_S),
        (0x08, 0x16) => Shuffle(interleave(2, false)),
        (0x08, 0x17) => Shuffle(pack(2)),
        (0x08, 0x18) => Binary(simd::I8X16_ADD_SAT_S),
        (0x08, 0x19) => Binary(simd::I8X16_SUB_SAT_S),
        (0x08, 0x1A) => Shuffle(interleave(1, false)),
        (0x08, 0x1B) => Shuffle(pack(1)),
        (0x28, 0x02) => Binary(simd::I32X4_EQ),
        (0x28, 0x03) => Binary(simd::I32X4_MIN_S),
        (0x28, 0x06) => Binary(simd::I16X8_EQ),
        (0x28, 0x07) => Binary(simd::I16X8_MIN_S),
        (0x28, 0x0A) => Binary(simd::I8X16_EQ),
        (0x28, 0x12) => Shuffle(interleave(4, true)),
        (0x28, 0x14) => Binary(simd::I16X8_ADD_SAT_U),
        (0x28, 0x15) => Binary(simd::I16X8_SUB_SAT_U),
        (0x28, 0x16) => Shuffle(interleave(2, true)),
        (0x28, 0x18) => Binary(simd::I8X16_ADD_SAT_U),
        (0x28, 0x19) => Binary(simd::I8X16_SUB_SAT_U),
        (0x28, 0x1A) => Shuffle(interleave(1, true)),
        (0x28, 0x1B) => MmiOp::Funnel,
        // PCPYLD: rt's lower doubleword, then rs's.
        (0x09, 0x0E) => Shuffle(lanes(8, [(0, 0), (1, 0)])),
        (0x09, 0x12) => Binary(simd::AND),
        (0x09, 0x13) => Binary(simd::XOR),
        // PCPYUD: rs's upper doubleword, then rt's.
        (0x29, 0x0E) => Shuffle(lanes(8, [(1, 1), (0, 1)])),
        (0x29, 0x12) => Binary(simd::OR),
        (0x29, 0x13) => MmiOp::Nor,
        (0x34, _) => Shift(simd::I16X8_SHL),
        (0x36, _) => Shift(simd::I16X8_SHR_U),
        (0x37, _) => Shift(simd::I16X8_SHR_S),
        (0x3C, _) => Shift(simd::I32X4_SHL),
        (0x3E, _) => Shift(simd::I32X4_SHR_U),
        (0x3F, _) => Shift(simd::I32X4_SHR_S),
        // PINTH: rt's lower halves with rs's upper ones; PEXEH, PREVH,
        // PEXEW, PROT3W: rt's lanes reordered.
        (0x09, 0x0A) => Shuffle(lanes(
            2,
            [(0, 0), (1, 4), (0, 1), (1, 5), (0, 2), (1, 6), (0, 3), (1, 7)],
        )),
        (0x09, 0x1A) => Shuffle(lanes(
            2,
            [(0, 2), (0, 1), (0, 0), (0, 3), (0, 6), (0, 5), (0, 4), (0, 7)],
        )),
        (0x09, 0x1B) => Shuffle(lanes(
            2,
            [(0, 3), (0, 2), (0, 1), (0, 0), (0, 7), (0, 6), (0, 5), (0, 4)],
        )),
        (0x09, 0x1E) => Shuffle(lanes(4, [(0, 2), (0, 1), (0, 0), (0, 3)])),
        (0x09, 0x1F) => Shuffle(lanes(4, [(0, 1), (0, 2), (0, 0), (0, 3)])),
        // PINTEH: the even halves of rt and rs, interleaved; PEXCH,
        // PCPYH, PEXCW: rt's lanes reordered.
        (0x29, 0x0A) => Shuffle(lanes(
            2,
            [(0, 0), (1, 0), (0, 2), (1, 2), (0, 4), (1, 4), (0, 6), (1, 6)],
        )),
        (0x29, 0x1A) => Shuffle(lanes(
            2,
            [(0, 0), (0, 2), (0, 1), (0, 3), (0, 4), (0, 6), (0, 5), (0, 7)],
        )),
        (0x29, 0x1B) => Shuffle(lanes(
            2,
            [(0, 0), (0, 0), (0, 0), (0, 0), (0, 4), (0, 4), (0, 4), (0, 4)],
        )),
        (0x29, 0x1E) => Shuffle(lanes(4, [(0, 0), (0, 2), (0, 1), (0, 3)])),
        _ => return None,
    })
}

/// An `i8x16.shuffle` of rt (first) and rs: lane k of the result (of
/// `size` bytes) is lane `lane` of rt (`src` 0) or rs (1).
fn lanes<const N: usize>(size: usize, map: [(u8, u8); N]) -> [u8; 16] {
    lanes_of(size, &map)
}

/// PEXTL*, PEXTU*: the lower (or upper) lanes of rt and rs, alternating,
/// rt's first.
fn interleave(size: usize, upper: bool) -> [u8; 16] {
    let n = 16 / size;
    let base = if upper { n / 2 } else { 0 };
    let map: Vec<(u8, u8)> = (0..n).map(|k| ((k % 2) as u8, (base + k / 2) as u8)).collect();
    lanes_of(size, &map)
}

/// PPAC*: rt's even lanes, then rs's.
fn pack(size: usize) -> [u8; 16] {
    let n = 16 / size;
    let map: Vec<(u8, u8)> = (0..n)
        .map(|k| {
            if k < n / 2 {
                (0, (2 * k) as u8)
            } else {
                (1, (2 * (k - n / 2)) as u8)
            }
        })
        .collect();
    lanes_of(size, &map)
}

fn lanes_of(size: usize, map: &[(u8, u8)]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (k, &(src, lane)) in map.iter().enumerate() {
        for b in 0..size {
            out[k * size + b] = src * 16 + lane * size as u8 + b as u8;
        }
    }
    out
}

/// The function's parameters and locals.
const EE: u32 = 0;
const BUS: u32 = 1;
const LEFT: u32 = 2;
/// The `Slot::start` it was called with.
const START: u32 = 3;
const COND: u32 = 4;
const DEST: u32 = 5;
const VA: u32 = 6;
const PA: u32 = 7;
const TMP: u32 = 8;
/// VU0's address, for its macro instructions (whose code uses locals up to
/// 18: see `vu_jit::macro_upper`).
const VU0: u32 = 9;
/// Two f64s for the FPU (after the VU's locals, see `Gen::locals`): a
/// divisor, a result being cut to the PS2's (`f64_to_ps2`).
const COND_F: u32 = 19;
const RES_F: u32 = 20;
/// Two FPU operands' bits, and the smaller's (`Gen::arithmetic`; VU0's
/// locals, free between instructions).
const ADD_A: u32 = 10;
const ADD_B: u32 = 11;
const ADD_D: u32 = 12;
const F64: u8 = 0x7C;
const I64: u8 = 0x7E;
/// A register's number for `Gen::local`, past the EE's: a product.
const PRODUCT: u32 = 32;
/// The same, for `Gen::unaligned`: the doubleword in memory, the shift.
const DOUBLE: u32 = 33;
const SHIFT: u32 = 34;
/// Where the locals end without the VU's and the FPU's.
const PLAIN: u32 = 9;
const _: () = assert!(COND_F == 3 + MACRO_I32_LOCALS + MACRO_V128_LOCALS);

/// Where tables compiled code reads are, in the emulator's memory
/// (addresses, which only mean something in WebAssembly).
#[derive(Clone, Copy, Debug)]
pub struct Places {
    /// Memory's places (`direct`), the pages and the lines of RAM with code
    /// (`Direct::codes`, `Direct::lines`).
    pub direct: u32,
    pub codes: u32,
    pub lines: u32,
    /// The dispatch cache (`Slot`), for blocks to go on with the next one;
    /// `None`: they return (browsers without tail calls).
    pub slots: Option<u32>,
    /// VU0's macro-mode adds as the console's adder does them
    /// (`Vu::exact_adds`).
    pub exact: bool,
    /// VU0's divider as the console's does it (`Vu::exact_divider`).
    pub divider: bool,
    /// The FPU's multiplies and divides as the console's units do them
    /// (`Ee::exact_fpu`).
    pub exact_fpu: bool,
    /// The function-table index of `helpers::alone` (`Backend::alone_index`).
    pub alone: u32,
}

/// A block's code, read from memory: its instructions from `va`; and the
/// idle loops' branches among them (`beq $0, $0` back over NOPs only),
/// which the interpreter keeps, to spot them.
pub struct Source {
    pub va: u32,
    pub words: Vec<u32>,
    pub idle: Vec<u32>,
}

/// How a block ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Branch {
    /// Jumps to a fixed address (J, JAL): with a link, rd.
    Jump { target: u32, link: Option<u32> },
    /// Jumps to a register's address (JR, JALR).
    Register { rs: u32, link: Option<u32> },
    /// Branches when a condition holds; `likely`: the delay slot runs only
    /// then. `link`: r31 gets the return address, taken or not.
    If {
        cond: Cond,
        target: u32,
        likely: bool,
        link: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cond {
    Eq(u32, u32),
    Ne(u32, u32),
    /// rs <= 0, rs > 0, rs < 0, rs >= 0 (signed).
    Lez(u32),
    Gtz(u32),
    Ltz(u32),
    Gez(u32),
    /// The FPU's condition (FCR31's C) is this.
    Fpu(bool),
}

fn sext16(v: u32) -> u32 {
    v as u16 as i16 as i32 as u32
}

/// Whether `i` at `pc` is `beq $0, $0` back by at most 16 instructions:
/// maybe an idle loop's branch.
pub fn idle_candidate(i: u32, pc: u32) -> Option<u32> {
    let rel = pc.wrapping_add(4).wrapping_add(sext16(i & 0xFFFF) << 2);
    (i >> 16 == 0x1000 && rel < pc && pc - rel <= 64).then_some(rel)
}

/// The branch an instruction at `pc` is, if any; `Err(())` for one the
/// compiler leaves to the interpreter (idle loops', in `idle`).
fn branch(i: u32, pc: u32, idle: &[u32]) -> Result<Option<Branch>, ()> {
    let rs = (i >> 21) & 31;
    let rt = (i >> 16) & 31;
    let rd = (i >> 11) & 31;
    let rel = pc.wrapping_add(4).wrapping_add(sext16(i & 0xFFFF) << 2);
    let jump = (pc.wrapping_add(4) & 0xF000_0000) | ((i & 0x03FF_FFFF) << 2);
    let b = match i >> 26 {
        0x00 => match i & 0x3F {
            0x08 => Branch::Register { rs, link: None },
            0x09 => Branch::Register { rs, link: Some(rd) },
            _ => return Ok(None),
        },
        0x01 => {
            let cond = if rt & 1 == 0 { Cond::Ltz(rs) } else { Cond::Gez(rs) };
            match rt {
                0x00..=0x03 | 0x10..=0x13 => Branch::If {
                    cond,
                    target: rel,
                    likely: rt & 2 != 0,
                    link: rt & 0x10 != 0,
                },
                _ => return Ok(None),
            }
        }
        0x02 => Branch::Jump {
            target: jump,
            link: None,
        },
        0x03 => Branch::Jump {
            target: jump,
            link: Some(31),
        },
        op @ (0x04..=0x07 | 0x14..=0x17) => {
            // An idle loop's branch: the interpreter looks for it.
            if idle.contains(&pc) {
                return Err(());
            }
            let cond = match op & 3 {
                0 => Cond::Eq(rs, rt),
                1 => Cond::Ne(rs, rt),
                2 => Cond::Lez(rs),
                _ => Cond::Gtz(rs),
            };
            Branch::If {
                cond,
                target: rel,
                likely: op >= 0x14,
                link: false,
            }
        }
        // BC1F, BC1T, BC1FL, BC1TL.
        0x11 if rs == 0x08 && rt < 4 => Branch::If {
            cond: Cond::Fpu(rt & 1 != 0),
            target: rel,
            likely: rt & 2 != 0,
            link: false,
        },
        _ => return Ok(None),
    };
    Ok(Some(b))
}

/// Whether the interpreter must look again after this instruction: COP0
/// (TLB, ERET, EI, DI, most MTC0s), SYSCALL and BREAK. Not MTC0 to EPC and
/// ErrorEPC (plain registers), nor to Status, which stops the block itself
/// when it must (`status`).
fn stops(i: u32) -> bool {
    slot_stops(i) && !(i >> 26 == 0x10 && (i >> 21) & 31 == 4 && matches!((i >> 11) & 31, 12 | 14 | 30))
}

/// `stops`, for a delay slot: every COP0 instruction but MFC0 (none of them
/// is compiled there).
fn slot_stops(i: u32) -> bool {
    (i >> 26 == 0x10 && (i >> 21) & 31 != 0) || (i >> 26 == 0 && matches!(i & 0x3F, 0x0C | 0x0D))
}

fn gpr(r: u32) -> u32 {
    (offset_of!(Ee, gpr) + 16 * r as usize) as u32
}

const fn field(offset: usize) -> u32 {
    offset as u32
}

/// FPU register `f`, in the `Ee`.
fn fpr(f: u32) -> u32 {
    (offset_of!(Ee, fpu) + offset_of!(fpu::Fpu, fpr) + 4 * f as usize) as u32
}

/// FCR31, in the `Ee`.
const FCR31: u32 = (offset_of!(Ee, fpu) + offset_of!(fpu::Fpu, fcr31)) as u32;

/// VU0's control register `r` as CFC2 (`rs` 2) reads it or CTC2 (6) writes
/// it, when that is a field of its own: where it is in the `Bus`, and whether
/// it is a VI register (16 bits). As `Vu::control` and `Vu::set_control`.
fn control(rs: u32, r: u32) -> Option<(u32, bool)> {
    use crate::vu::Vu;
    let at = match r {
        0..=15 => return Some((VU + (offset_of!(Vu, vi) + 2 * r as usize) as u32, true)),
        16 if rs == 0x02 => offset_of!(Vu, status),
        17 if rs == 0x02 => offset_of!(Vu, mac),
        18 => offset_of!(Vu, clip),
        21 => offset_of!(Vu, i),
        22 => offset_of!(Vu, q),
        _ => return None,
    };
    Some((VU + field(at), false))
}

/// VU0, in the `Bus`.
const VU: u32 = offset_of!(crate::bus::Bus, vu0) as u32;

/// VU0's VF register `v`, in the `Bus`.
fn vf(v: u32) -> u32 {
    (offset_of!(crate::bus::Bus, vu0) + offset_of!(crate::vu::Vu, vf) + 16 * v as usize) as u32
}

/// The register a load or store reads or writes: the EE's own, the FPU's
/// (LWC1, SWC1), VU0's (LQC2, SQC2).
#[derive(Clone, Copy)]
enum Reg {
    Gpr(u32),
    Fpr(u32),
    Vf(u32),
}

/// Emits the compiled block.
struct Gen {
    code: Code,
    exec: u32,
    places: Places,
    /// Instructions compiled (not left to the interpreter).
    natives: u32,
    /// Whether it calls `direct::helper`.
    helped: bool,
    /// The locals keeping registers (their lower 64 bits): where they
    /// start, and the registers given one, in order.
    gprs: u32,
    kept: Vec<u32>,
    /// The registers whose local has their value (a bit each). Memory has
    /// it too, always: what is kept is never to be written back.
    held: u32,
    /// Whether VU0 is known to be done and the EE caught up with it
    /// (`Vu::apart` 0): an instruction that waits for it ran since the last
    /// label, none that starts a program after (`helpers::exec` stops the
    /// block otherwise).
    vu0_done: bool,
    /// The cycles from the instruction being compiled on to where the block
    /// next checks that what follows fits.
    need: u32,
    /// Where the EE goes after the branch being compiled.
    dest: Dest,
    /// The scopes open for jumps within the block (`Scope`): how many
    /// labels the way out is up, from the block's own code.
    depth: u32,
    group: Option<Group>,
}

/// The group of blocks being compiled in one function.
struct Group {
    /// The blocks' addresses, and the cycles they need left to start.
    members: Vec<(u32, u32)>,
    /// The one being compiled.
    me: usize,
    /// Its number (`Slot::start`).
    id: u32,
}

/// Where a branch goes: in the DEST local, or worked out only where it is
/// needed (the ways out, which are rarely taken or have it constant).
#[derive(Clone, Copy)]
enum Dest {
    Local,
    Const(u32),
    /// As COND says.
    If {
        target: u32,
        after: u32,
    },
}

impl Gen {
    /// The local keeping register `r`.
    fn local(&mut self, r: u32) -> u32 {
        let k = self.kept.iter().position(|&x| x == r).unwrap_or_else(|| {
            self.kept.push(r);
            self.kept.len() - 1
        });
        self.gprs + k as u32
    }

    /// Has register `r` in its local.
    fn hold(&mut self, r: u32) {
        if r != 0 && self.held & (1 << r) == 0 {
            self.get(r);
            self.code.op(op::DROP);
        }
    }

    /// Sets the DEST local.
    fn put_dest(&mut self) {
        match self.dest {
            Dest::Local => return,
            Dest::Const(to) => self.code.i32_const(to as i32),
            Dest::If { target, after } => self
                .code
                .i32_const(target as i32)
                .i32_const(after as i32)
                .local_get(COND)
                .op(op::SELECT),
        };
        self.code.local_set(DEST);
    }

    /// Pushes register `r`'s lower 64 bits.
    fn get(&mut self, r: u32) {
        if r == 0 {
            self.code.i64_const(0);
            return;
        }
        let local = self.local(r);
        if self.held & (1 << r) != 0 {
            self.code.local_get(local);
        } else {
            self.code.local_get(EE).mem(op::I64_LOAD, 3, gpr(r)).local_tee(local);
            self.held |= 1 << r;
        }
    }

    /// Writes the lower 64 bits of `r` (if not r0) with what `value` pushes.
    fn set(&mut self, r: u32, value: impl FnOnce(&mut Self)) {
        if r == 0 {
            return;
        }
        self.code.local_get(EE);
        value(self);
        let local = self.local(r);
        self.code.local_tee(local).mem(op::I64_STORE, 3, gpr(r));
        self.held |= 1 << r;
    }

    fn set_const(&mut self, r: u32, v: u64) {
        self.set(r, |g| {
            g.code.i64_const(v as i64);
        });
    }

    /// Stores `pc` and `next_pc` as constants.
    fn set_pc(&mut self, pc: u32) {
        self.code
            .local_get(EE)
            .i32_const(pc as i32)
            .mem(op::I32_STORE, 2, field(offset_of!(Ee, pc)));
        self.code.local_get(EE).i32_const(pc.wrapping_add(4) as i32).mem(
            op::I32_STORE,
            2,
            field(offset_of!(Ee, next_pc)),
        );
    }

    /// Stores `pc` and `next_pc` from the DEST local.
    fn set_pc_dest(&mut self) {
        self.code
            .local_get(EE)
            .local_get(DEST)
            .mem(op::I32_STORE, 2, field(offset_of!(Ee, pc)));
        self.code
            .local_get(EE)
            .local_get(DEST)
            .i32_const(4)
            .op(0x6A) // i32.add
            .mem(op::I32_STORE, 2, field(offset_of!(Ee, next_pc)));
    }

    /// Runs instruction `i` at `pc` through the interpreter: `index`
    /// cycles of the block's went before it; `slot`: it is a delay slot
    /// (pc and next_pc then come from DEST). Returns from the block when it
    /// says so.
    fn exec(&mut self, i: u32, pc: u32, index: u32, slot: bool) {
        if slot {
            self.put_dest();
            self.set_pc_dest();
        }
        // The rest in a function of the module's (`slow`): out of the way of
        // the code that runs, of which there is a lot.
        self.code
            .local_get(EE)
            .local_get(BUS)
            .local_get(LEFT)
            .i32_const(i as i32)
            .i32_const(pc as i32)
            .i32_const((index << INDEX_BIT | cost(i) << LEFT_BIT | self.need << 1 | u32::from(slot)) as i32)
            .call(SLOW)
            .local_tee(LEFT)
            .i32_const(0)
            .op(op::I32_LT_S)
            .hint(false)
            .if_()
            .local_get(LEFT)
            .i32_const(-1)
            .op(op::I32_XOR)
            .op(op::RETURN)
            .op(op::END);
        // It may have written any register.
        self.held = 0;
        if i >> 26 == 0x12 {
            self.vu0_done = !super::super::starts_vu0(i) && (self.vu0_done || super::super::waits_for_vu0(i));
        }
    }

    /// Has the interpreter run `i`, one that touches registers only
    /// (`registers_only`): nothing to tell it of the time, nor to ask it
    /// after (some 20,000 a frame in SSX, with the exact units).
    fn alone(&mut self, i: u32) {
        self.code
            .local_get(EE)
            .local_get(BUS)
            .i32_const(i as i32)
            .i32_const(0)
            .call(ALONE)
            .op(op::DROP);
        // It may have written any register.
        self.held = 0;
    }

    /// Pushes how many cycles are left after `ran` of the block's.
    fn left_after(&mut self, ran: u32) {
        self.code.local_get(LEFT);
        if ran != 0 {
            self.code.i32_const(ran as i32).op(op::I32_SUB);
        }
    }

    /// Goes on at DEST, after `ran` of the block's cycles: to the
    /// block's way out, `depth` labels up (see `out`).
    fn leave(&mut self, ran: u32, depth: u32) {
        self.put_dest();
        self.left_after(ran);
        self.code.local_set(LEFT).br(depth);
    }

    /// Notes that a jump lands now (`Ee::landed_left`).
    fn landed(&mut self) {
        self.code
            .local_get(EE)
            .local_get(LEFT)
            .mem(op::I32_STORE, 2, field(offset_of!(Ee, landed_left)));
    }

    /// Tells `Ee::run` that the block ends elsewhere than where a jump lands
    /// (`Ee::landed`).
    fn not_landed(&mut self) {
        self.code
            .local_get(EE)
            .i32_const(0)
            .mem(op::I32_STORE8, 0, field(offset_of!(Ee, in_delay)));
    }

    /// Out of the block at `pc`, after `ran` of its cycles, where no
    /// jump lands.
    fn stop_at(&mut self, pc: u32, ran: u32) {
        self.not_landed();
        self.set_pc(pc);
        self.left_after(ran);
        self.code.op(op::RETURN);
    }

    /// A jump taken to `target`, as `leave`; a slice does not end there when
    /// it is right `after` the jump.
    fn land(&mut self, target: u32, after: u32, ran: u32, depth: u32) {
        if target == after {
            self.stop_at(target, ran);
        } else if self.hop(target, ran, depth, true) {
            self.dest = Dest::Const(target);
            self.put_dest();
            self.code.br(depth);
        } else {
            self.dest = Dest::Const(target);
            self.leave(ran, depth);
        }
    }

    /// On to the group's block at `target`, if there is one, after `ran` of
    /// the block's cycles, when `go_on` would go on there: the slice goes
    /// on, no wait is looked for. (Its code is current and mapped as it was:
    /// the group is dropped when one of its blocks is, and checked when the
    /// mapping changes, `Ee::run_block`.) Else LEFT is brought up to date and
    /// the code after this goes on. The group's way out is `depth` labels up.
    /// `lands`: by a jump.
    fn hop(&mut self, target: u32, ran: u32, depth: u32, lands: bool) -> bool {
        let Some(group) = &self.group else { return false };
        let Some(to) = group.members.iter().position(|m| m.0 == target) else {
            return false;
        };
        let (n, me) = (group.members.len(), group.me);
        let need = group.members[to].1.max(EXTRA as u32 + 1);
        self.left_after(ran);
        self.code
            .local_tee(LEFT)
            .i32_const(need as i32)
            .op(op::I32_GE_U)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, fence)))
            .i32_const(UNFENCED as i32)
            .op(op::I32_EQ)
            .op(op::I32_AND)
            .hint(true)
            .if_();
        if lands {
            self.landed();
        }
        if to > me {
            // To the end of its label, right before its code (`group`).
            self.code.br(depth + 1 - (n - to) as u32);
        } else {
            self.code
                .i32_const((to << MEMBER_BIT) as i32)
                .local_set(START)
                .br(depth + 3);
        }
        self.code.op(op::END);
        true
    }

    /// A jump to `target`, one of the block's own instructions, the scope
    /// `label` labels up: it goes on there when the slice goes on and no
    /// wait is looked for there (as `go_on` would with a block starting
    /// there), else leaves as `land` does, the way out `depth` labels up.
    /// `ran`: the block's cycles taken, from its last label.
    fn jump_in(&mut self, target: u32, ran: u32, label: u32, depth: u32) {
        self.left_after(ran);
        self.code.local_set(LEFT);
        self.code
            .local_get(LEFT)
            .i32_const(EXTRA as i32)
            .op(op::I32_GT_U)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, fence)))
            .local_tee(TMP)
            .i32_const(target as i32)
            .op(op::I32_NE)
            .op(op::I32_AND)
            .local_get(TMP)
            .i32_const(FENCED as i32)
            .op(op::I32_NE)
            .op(op::I32_AND)
            .hint(true)
            .if_();
        self.landed();
        self.code.br(label + 1).op(op::END);
        self.dest = Dest::Const(target);
        self.put_dest();
        self.code.br(depth);
    }

    /// The way out, where a jump lands: to the next block (`go_on`), else
    /// back to `Ee::run`.
    fn out(&mut self) {
        self.landed();
        self.go_on();
        self.set_pc_dest();
        self.code.local_get(LEFT);
    }

    /// The block at DEST goes on from here if it is in the dispatch cache,
    /// for this mapping, the slice does not end here, and it may start with
    /// what is left to run (`Ee::run`'s own conditions; the others cannot
    /// change within a block, or `exec` stops it). In a group, its table is
    /// `depth` labels up.
    fn go_on(&mut self) {
        if let Some(slots) = self.places.slots {
            let at = |o: usize| slots + o as u32;
            self.code
                .local_get(DEST)
                .i32_const(2)
                .op(op::I32_SHL)
                .i32_const((SLOTS as i32 - 1) * size_of::<Slot>() as i32)
                .op(op::I32_AND)
                .local_tee(TMP)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, va)))
                .local_get(DEST)
                .op(op::I32_EQ);
            self.code
                .local_get(TMP)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, mapping)))
                .local_get(EE)
                .mem(op::I32_LOAD, 2, field(offset_of!(Ee, chain)))
                .op(op::I32_EQ)
                .op(op::I32_AND);
            self.code
                .local_get(TMP)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, start)))
                .local_tee(START)
                .i32_const((1 << MEMBER_BIT) - 1)
                .op(op::I32_AND)
                .local_get(LEFT)
                .op(op::I32_GT_U)
                .op(op::I32_EQZ)
                .op(op::I32_AND)
                .local_get(LEFT)
                .i32_const(EXTRA as i32)
                .op(op::I32_GT_U)
                .op(op::I32_AND)
                .hint(true)
                .if_();
            if let Some(g) = &self.group {
                // One of the group's: back to its table.
                self.code
                    .local_get(START)
                    .i32_const(GROUP_BIT as i32)
                    .op(op::I32_SHR_U)
                    .i32_const(g.id as i32)
                    .op(op::I32_EQ)
                    .hint(true)
                    .br_if(self.depth + 1);
            }
            self.code
                .local_get(EE)
                .local_get(BUS)
                .local_get(LEFT)
                .local_get(START)
                .local_get(TMP)
                .mem(op::I32_LOAD, 2, at(offset_of!(Slot, func)))
                .return_call_indirect(BLOCK_TYPE)
                .op(op::END);
        }
    }

    /// The PS2 float on the stack (its bits, i32) as an f64, as
    /// `fpu::to_f64` makes it: the largest exponent ordinary, denormals 0.
    fn ps2_to_f64(&mut self) {
        let sign = |g: &mut Self| {
            g.code
                .local_get(TMP)
                .i32_const(i32::MIN)
                .op(op::I32_AND)
                .op(op::I64_EXTEND_I32_U)
                .i64_const(32)
                .op(op::I64_SHL);
        };
        self.code
            .local_tee(TMP)
            .i32_const(0x7F80_0000)
            .op(op::I32_AND)
            .local_set(PA);
        // Exponent and mantissa moved to the f64's places, rebiased.
        self.code
            .local_get(TMP)
            .i32_const(0x7FFF_FFFF)
            .op(op::I32_AND)
            .op(op::I64_EXTEND_I32_U)
            .i64_const(29)
            .op(op::I64_SHL)
            .i64_const((1023 - 127) << 52)
            .op(op::I64_ADD);
        sign(self);
        self.code.op(op::I64_OR);
        // ±0 if the exponent is 0.
        sign(self);
        self.code.local_get(PA).op(op::SELECT).op(F64_REINTERPRET_I64);
    }

    /// The f64 on the stack as a PS2 float's bits (i32), as `fpu::from_f64`
    /// makes them: rounded toward zero, ±max (0x7FFFFFFF) beyond the
    /// largest exponent, ±0 below the smallest.
    fn f64_to_ps2(&mut self) {
        let bits = |g: &mut Self, shift: i64| {
            g.code
                .local_get(RES_F)
                .op(I64_REINTERPRET_F64)
                .i64_const(shift)
                .op(op::I64_SHR_U)
                .op(op::I32_WRAP_I64);
        };
        self.code.local_set(RES_F);
        bits(self, 32);
        self.code.i32_const(i32::MIN).op(op::I32_AND).local_set(TMP);
        bits(self, 52);
        self.code
            .i32_const(0x7FF)
            .op(op::I32_AND)
            .i32_const(1023 - 127)
            .op(op::I32_SUB)
            .local_set(PA);
        // ±0, ±max, and the value.
        self.code.local_get(TMP);
        self.code.local_get(TMP).i32_const(0x7FFF_FFFF).op(op::I32_OR);
        self.code
            .local_get(TMP)
            .local_get(PA)
            .i32_const(23)
            .op(op::I32_SHL)
            .op(op::I32_OR);
        bits(self, 29);
        self.code.i32_const(0x7F_FFFF).op(op::I32_AND).op(op::I32_OR);
        self.code
            .local_get(PA)
            .i32_const(255)
            .op(op::I32_GT_S)
            .op(op::SELECT)
            .local_get(PA)
            .i32_const(1)
            .op(op::I32_LT_S)
            .op(op::SELECT);
    }

    /// Pushes an FPU register (or ACC, at `offset`) as an f64, the PS2's
    /// value.
    fn fpu_operand(&mut self, offset: u32) {
        self.code.local_get(EE).mem(op::I32_LOAD, 2, offset);
        self.ps2_to_f64();
    }

    /// Stores the f64 on the stack, cut to the PS2's, at `offset`.
    fn fpu_result(&mut self, offset: u32) {
        self.f64_to_ps2();
        self.code.local_set(VA);
        self.code.local_get(EE).local_get(VA).mem(op::I32_STORE, 2, offset);
    }

    /// Compiles ADD, SUB, MUL, MADD, MSUB and those to ACC, as
    /// `Ee::fpu_single` does them, with the computer's own conversions
    /// between f32 and f64: right for the PS2's values but the largest (the
    /// computer's infinities and NaNs) and the denormals (0). So results
    /// that may come of one (`fits`), overflows too, are the interpreter's
    /// (`alone`). With the exact units (`Places::exact_fpu`), so are the
    /// products the multiplier may cut (`fpu::product`). False if `i` is not
    /// one.
    fn arithmetic(&mut self, i: u32) -> bool {
        let funct = i & 0x3F;
        if i >> 21 != 0x11 << 5 | 0x10 || !matches!(funct, 0x00..=0x02 | 0x18..=0x1A | 0x1C..=0x1F) {
            return false;
        }
        let [ft, fs, fd] = [16, 11, 6].map(|bit| fpr((i >> bit) & 31));
        let acc = (offset_of!(Ee, fpu) + offset_of!(fpu::Fpu, acc)) as u32;
        for (from, to) in [(fs, ADD_A), (ft, ADD_B)] {
            self.code.local_get(EE).mem(op::I32_LOAD, 2, from).local_set(to);
        }
        // Whether the result holds stays on the stack.
        let (product, sum) = (funct & 0x07 == 2 || funct >= 0x1C, funct & 0x07 != 2);
        if product {
            self.product();
        }
        if product && sum {
            self.code.local_get(EE).mem(op::I32_LOAD, 2, acc).local_set(ADD_A);
            self.code.local_get(VA).local_set(ADD_B);
        }
        if sum {
            if funct & 1 != 0 {
                self.code
                    .local_get(ADD_B)
                    .i32_const(i32::MIN)
                    .op(op::I32_XOR)
                    .local_set(ADD_B);
            }
            self.sum();
            if product {
                self.code.op(op::I32_AND);
            }
        }
        self.code.hint(true).if_();
        let to_acc = matches!(funct, 0x18..=0x1A | 0x1E | 0x1F);
        self.code
            .local_get(EE)
            .local_get(VA)
            .mem(op::I32_STORE, 2, if to_acc { acc } else { fd });
        self.code
            .local_get(EE)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, FCR31)
            .i32_const(!(fpu::O | fpu::U) as i32)
            .op(op::I32_AND)
            .mem(op::I32_STORE, 2, FCR31);
        self.code.op(op::ELSE);
        let held = self.held;
        self.alone(i);
        self.held = held;
        self.code.op(op::END);
        true
    }

    /// VA: the product of the floats in ADD_A and ADD_B, cut to the PS2's
    /// precision. Pushes whether it holds.
    fn product(&mut self) {
        for x in [ADD_A, ADD_B] {
            self.code.local_get(x).op(F32_REINTERPRET_I32).op(F64_PROMOTE_F32);
        }
        self.code.op(F64_MUL);
        self.cut_to_f32();
        // (The cut value may round up to the smallest exponent from below.)
        self.fits(2);
        // Neither is a denormal: twice its bits, less one, from 2^24 - 1 on
        // (0: the largest number).
        for x in [ADD_A, ADD_B] {
            self.code
                .local_get(x)
                .i32_const(1)
                .op(op::I32_SHL)
                .i32_const(1)
                .op(op::I32_SUB)
                .i32_const(0xFF_FFFF)
                .op(I32_GE_U)
                .op(op::I32_AND);
        }
        if !self.places.exact_fpu {
            return;
        }
        // The multiplier gives the exact product unless its mantissa's bits
        // 15 to 22 are zero; whatever they are for ft's mantissa ending
        // with 16 zeros (round numbers: the partial products it adds up are
        // zero, `fpu::multiplier_low`) and for fs 0: together, 19 in 20 of
        // the others in SSX.
        for x in [ADD_A, ADD_B] {
            self.code
                .local_get(x)
                .i32_const(0x7F_FFFF)
                .op(op::I32_AND)
                .i32_const(0x80_0000)
                .op(op::I32_OR)
                .op(op::I64_EXTEND_I32_U);
        }
        self.code
            .op(op::I64_MUL)
            .i64_const(0x7F_8000)
            .op(op::I64_AND)
            .i64_const(0)
            .op(op::I64_NE)
            .local_get(ADD_B)
            .i32_const(0xFFFF)
            .op(op::I32_AND)
            .op(op::I32_EQZ)
            .op(op::I32_OR)
            .local_get(ADD_A)
            .i32_const(0x7F80_0000)
            .op(op::I32_AND)
            .op(op::I32_EQZ)
            .op(op::I32_OR)
            .op(op::I32_AND);
    }

    /// VA: the sum of the floats in ADD_A and ADD_B, the smaller's bits below
    /// the guard bit cleared first (`vu::align_bits`), cut to the PS2's
    /// precision. Pushes whether it holds.
    fn sum(&mut self) {
        // The smaller in ADD_D, the larger in TMP.
        self.code
            .local_get(ADD_A)
            .local_get(ADD_B)
            .local_get(ADD_A)
            .i32_const(1)
            .op(op::I32_SHL)
            .local_get(ADD_B)
            .i32_const(1)
            .op(op::I32_SHL)
            .op(op::I32_LT_U)
            .op(op::SELECT)
            .local_tee(ADD_D)
            .local_get(ADD_A)
            .op(op::I32_XOR)
            .local_get(ADD_B)
            .op(op::I32_XOR)
            .local_tee(TMP)
            .op(F32_REINTERPRET_I32)
            .op(F64_PROMOTE_F32);
        // Its exponent n below: n - 1 bits go, with (-1 << n) >> 1; from 25
        // on, all of it.
        self.code.local_get(ADD_D).i32_const(-1);
        for x in [TMP, ADD_D] {
            self.code
                .local_get(x)
                .i32_const(23)
                .op(op::I32_SHR_U)
                .i32_const(0xFF)
                .op(op::I32_AND);
        }
        self.code
            .op(op::I32_SUB)
            .local_tee(TMP)
            .op(op::I32_SHL)
            .i32_const(1)
            .op(op::I32_SHR_S)
            .op(op::I32_AND)
            .i32_const(0)
            .local_get(TMP)
            .i32_const(25)
            .op(op::I32_LT_U)
            .op(op::SELECT)
            .op(F32_REINTERPRET_I32)
            .op(F64_PROMOTE_F32)
            .op(F64_ADD);
        self.cut_to_f32();
        // From the 25th exponent on, a denormal is too small to have
        // counted.
        self.fits(25);
    }

    /// VA: the f64 on the stack cut to an f32's precision, as an f32.
    fn cut_to_f32(&mut self) {
        self.code
            .op(I64_REINTERPRET_F64)
            .i64_const(!0x1FFF_FFFF)
            .op(op::I64_AND)
            .op(F64_REINTERPRET_I64)
            .op(F32_DEMOTE_F64)
            .op(I32_REINTERPRET_F32)
            .local_set(VA);
    }

    /// Pushes whether VA is 0 or its exponent from `first` to 254.
    fn fits(&mut self, first: i32) {
        self.code
            .local_get(VA)
            .i32_const(1)
            .op(op::I32_SHL)
            .local_tee(TMP)
            .i32_const(first << 24)
            .op(op::I32_SUB)
            .i32_const((255 - first) << 24)
            .op(op::I32_LT_U)
            .local_get(TMP)
            .op(op::I32_EQZ)
            .op(op::I32_OR);
    }

    /// COP1's other single-precision instructions, as `Ee::fpu_single` does them
    /// (its f32 arithmetic is these WebAssembly instructions); false for the
    /// divisions (`divide`) and the rest.
    fn fpu_single(&mut self, i: u32) -> bool {
        let ft = (i >> 16) & 31;
        let fs = (i >> 11) & 31;
        let fd = (i >> 6) & 31;
        let funct = i & 0x3F;
        match funct {
            // ABS, MOV, NEG: the bits.
            0x05..=0x07 => {
                self.code.local_get(EE).local_get(EE).mem(op::I32_LOAD, 2, fpr(fs));
                match funct {
                    0x05 => {
                        self.code.i32_const(0x7FFF_FFFF).op(op::I32_AND);
                    }
                    0x07 => {
                        self.code.i32_const(i32::MIN).op(op::I32_XOR);
                    }
                    _ => {}
                }
                self.code.mem(op::I32_STORE, 2, fpr(fd));
            }
            // MAX, MIN: the bits ordered as signed numbers, -0 below +0.
            0x28 | 0x29 => {
                self.code.local_get(EE);
                for (f, to) in [(fs, TMP), (ft, PA)] {
                    self.code.local_get(EE).mem(op::I32_LOAD, 2, fpr(f)).local_tee(to);
                }
                for from in [TMP, PA] {
                    self.code
                        .local_get(from)
                        .local_get(from)
                        .i32_const(31)
                        .op(op::I32_SHR_S)
                        .i32_const(1)
                        .op(op::I32_SHR_U)
                        .op(op::I32_XOR);
                }
                self.code
                    .op(if funct == 0x28 { op::I32_GT_S } else { op::I32_LT_S })
                    .op(op::SELECT)
                    .mem(op::I32_STORE, 2, fpr(fd));
            }
            // CVT.W.S: truncating, saturating.
            0x24 => {
                self.code.local_get(EE);
                self.fpu_operand(fpr(fs));
                self.code.op(0xFC).op(0x02); // i32.trunc_sat_f64_s
                self.code.mem(op::I32_STORE, 2, fpr(fd));
            }
            // C.F; C.EQ, C.LT, C.LE: the PS2's values (as f64s) ordered.
            0x30 | 0x32 | 0x34 | 0x36 => {
                self.code.local_get(EE).local_get(EE).mem(op::I32_LOAD, 2, FCR31);
                self.code.i32_const(!fpu::C as i32).op(op::I32_AND);
                if funct != 0x30 {
                    self.fpu_operand(fpr(fs));
                    self.fpu_operand(fpr(ft));
                    self.code.op(match funct {
                        0x32 => F64_EQ,
                        0x34 => F64_LT,
                        _ => F64_LE,
                    });
                    self.code.i32_const(23).op(op::I32_SHL).op(op::I32_OR);
                }
                self.code.mem(op::I32_STORE, 2, FCR31);
            }
            _ => return false,
        }
        true
    }

    /// Compiles DIV, SQRT and RSQRT (as `Ee::fpu_single` computes them
    /// without the exact units) for operands that set no flag; the others (a
    /// divisor of 0, the root of a negative number), and all with the exact
    /// units (`fpu::divide`'s recurrence), are the interpreter's. False if
    /// `i` is not one.
    fn divide(&mut self, i: u32) -> bool {
        let funct = i & 0x3F;
        if i >> 21 != 0x11 << 5 | 0x10 || !matches!(funct, 0x03 | 0x04 | 0x16) || self.places.exact_fpu {
            return false;
        }
        let (ft, fs, fd) = ((i >> 16) & 31, (i >> 11) & 31, (i >> 6) & 31);
        self.fpu_operand(fpr(ft));
        self.code
            .local_tee(COND_F)
            .i64_const(0)
            .op(F64_REINTERPRET_I64)
            .op(match funct {
                0x03 => F64_NE,
                0x04 => F64_GE,
                _ => F64_GT,
            })
            .hint(true)
            .if_();
        let held = self.held;
        self.code
            .local_get(EE)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, FCR31)
            .i32_const(!(fpu::I | fpu::D) as i32)
            .op(op::I32_AND)
            .mem(op::I32_STORE, 2, FCR31);
        if funct != 0x03 {
            self.code.local_get(COND_F).op(F64_ABS).op(F64_SQRT);
            self.nearest();
            if funct == 0x16 {
                // The root as the PS2 has it: always within its range.
                self.code
                    .op(I64_REINTERPRET_F64)
                    .i64_const(!0x1FFF_FFFF)
                    .op(op::I64_AND)
                    .op(F64_REINTERPRET_I64)
                    .local_set(COND_F);
            }
        }
        if funct != 0x04 {
            self.fpu_operand(fpr(fs));
            self.code.local_get(COND_F).op(F64_DIV);
            // DIV's quotient to nearest, RSQRT's toward zero (as
            // `Ee::fpu_single`).
            if funct == 0x03 {
                self.nearest();
            }
        }
        self.fpu_result(fpr(fd));
        self.code.op(op::ELSE);
        self.alone(i);
        self.held = held;
        self.code.op(op::END);
        true
    }

    /// The f64 on the stack rounded to the PS2's precision, to nearest, as
    /// `fpu::nearest` does (the bits below are for `f64_to_ps2` to cut).
    fn nearest(&mut self) {
        self.code
            .local_tee(RES_F)
            .op(I64_REINTERPRET_F64)
            .i64_const(0x0FFF_FFFF)
            .op(op::I64_ADD)
            .local_get(RES_F)
            .op(I64_REINTERPRET_F64)
            .i64_const(29)
            .op(op::I64_SHR_U)
            .i64_const(1)
            .op(op::I64_AND)
            .op(op::I64_ADD)
            .op(F64_REINTERPRET_I64);
    }

    /// CVT.S.W: fs's integer, as a float.
    fn cvt_s_w(&mut self, i: u32) {
        let fs = (i >> 11) & 31;
        let fd = (i >> 6) & 31;
        self.code
            .local_get(EE)
            .mem(op::I32_LOAD, 2, fpr(fs))
            .op(F64_CONVERT_I32_S);
        self.fpu_result(fpr(fd));
    }

    /// A SIMD instruction (after the 0xFD prefix).
    fn simd(&mut self, opcode: u32) {
        self.code.op(0xFD);
        wasm::uleb(&mut self.code.bytes, u64::from(opcode));
    }

    /// Pushes register `r`'s 128 bits.
    fn get128(&mut self, r: u32) {
        self.code.local_get(EE);
        self.simd(simd::LOAD);
        wasm::uleb(&mut self.code.bytes, 4);
        wasm::uleb(&mut self.code.bytes, u64::from(gpr(r)));
    }

    /// Compiles the MMI instructions with an exact SIMD equivalent
    /// (`mmi_op`); false for the others.
    fn mmi(&mut self, i: u32) -> bool {
        let rs = (i >> 21) & 31;
        let rt = (i >> 16) & 31;
        let rd = (i >> 11) & 31;
        let sa = (i >> 6) & 31;
        let Some(op) = mmi_op(i & 0x3F, sa) else {
            return self.mmi_hi_lo(i);
        };
        use MmiOp::{Binary, Shift, Shuffle};
        if rd == 0 {
            return true;
        }
        self.code.local_get(EE);
        match op {
            Binary(o) => {
                self.get128(rs);
                self.get128(rt);
                self.simd(o);
            }
            MmiOp::Nor => {
                self.get128(rs);
                self.get128(rt);
                self.simd(simd::OR);
                self.simd(simd::NOT);
            }
            Shuffle(bytes) => {
                self.get128(rt);
                self.get128(rs);
                self.simd(simd::SHUFFLE);
                self.code.bytes.extend_from_slice(&bytes);
            }
            Shift(o) => {
                self.get128(rt);
                self.code.i32_const(sa as i32);
                self.simd(o);
            }
            MmiOp::Funnel => {
                // Byte j: rt's j + SA, past its end rs's j + SA - 16 (a
                // swizzle's lanes out of range are 0).
                self.get128(rt);
                self.funnel_lanes(0);
                self.simd(simd::SWIZZLE);
                self.get128(rs);
                self.funnel_lanes(16);
                self.simd(simd::SWIZZLE);
                self.simd(simd::OR);
            }
        }
        self.simd(simd::STORE);
        wasm::uleb(&mut self.code.bytes, 4);
        wasm::uleb(&mut self.code.bytes, u64::from(gpr(rd)));
        self.held &= !(1 << rd);
        true
    }

    /// Pushes QFSRV's lanes: SA + j - `less` in byte j.
    fn funnel_lanes(&mut self, less: u8) {
        self.code
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, sa)))
            .i32_const(-i32::from(less));
        self.code.op(op::I32_ADD);
        self.simd(simd::I8X16_SPLAT);
        self.simd(simd::CONST);
        self.code.bytes.extend(0..16u8);
        self.simd(simd::I8X16_ADD);
    }

    /// Pushes the 128 bits at `offset` in the `Ee`.
    fn load128(&mut self, offset: usize) {
        self.code.local_get(EE);
        self.simd(simd::LOAD);
        wasm::uleb(&mut self.code.bytes, 4);
        wasm::uleb(&mut self.code.bytes, offset as u64);
    }

    /// Stores the vector on the stack there (the `Ee` pushed before it).
    fn store128(&mut self, offset: usize) {
        self.simd(simd::STORE);
        wasm::uleb(&mut self.code.bytes, 4);
        wasm::uleb(&mut self.code.bytes, offset as u64);
    }

    /// A shuffle of lanes of `size` bytes: 0 on the first vector's, then the
    /// second's.
    fn shuffle(&mut self, size: usize, map: &[u8]) {
        let n = (16 / size) as u8;
        let map: Vec<(u8, u8)> = map.iter().map(|&l| (l / n, l % n)).collect();
        self.simd(simd::SHUFFLE);
        self.code.bytes.extend_from_slice(&lanes_of(size, &map));
    }

    /// Compiles PMULTH, PMADDH and PMSUBH, and PMFHL but for its saturated
    /// doublewords (SLW); false for the others.
    fn mmi_hi_lo(&mut self, i: u32) -> bool {
        let (rs, rt, rd, sa) = ((i >> 21) & 31, (i >> 16) & 31, (i >> 11) & 31, (i >> 6) & 31);
        let (lo, hi) = (offset_of!(Ee, lo), offset_of!(Ee, hi));
        // rd from LO and HI, in one shuffle of words.
        let words: Option<[u8; 4]> = match (i & 0x3F, sa) {
            (0x09, 0x10 | 0x14 | 0x1C) => {
                // The halves' products (added to, taken from) LO's words: 0, 1,
                // 4 and 5; HI's: 2, 3, 6 and 7.
                for (at, map) in [(lo, [0, 1, 4, 5]), (hi, [2, 3, 6, 7])] {
                    self.code.local_get(EE);
                    if sa != 0x1C {
                        self.load128(at);
                    }
                    for o in [simd::I32X4_EXTMUL_LOW_I16X8_S, simd::I32X4_EXTMUL_HIGH_I16X8_S] {
                        self.get128(rs);
                        self.get128(rt);
                        self.simd(o);
                    }
                    self.shuffle(4, &map);
                    match sa {
                        0x10 => self.simd(simd::I32X4_ADD),
                        0x14 => self.simd(simd::I32X4_SUB),
                        _ => {}
                    }
                    self.store128(at);
                }
                Some([0, 4, 2, 6])
            }
            // LW, UW; LH; SH.
            (0x30, 0) => Some([0, 4, 2, 6]),
            (0x30, 1) => Some([1, 5, 3, 7]),
            (0x30, 3 | 4) => None,
            _ => return false,
        };
        if rd == 0 {
            return true;
        }
        self.code.local_get(EE);
        self.load128(lo);
        self.load128(hi);
        match words {
            Some(map) => self.shuffle(4, &map),
            None if sa == 3 => self.shuffle(2, &[0, 2, 8, 10, 4, 6, 12, 14]),
            None => {
                self.shuffle(4, &[0, 1, 4, 5]);
                self.load128(lo);
                self.load128(hi);
                self.shuffle(4, &[2, 3, 6, 7]);
                self.simd(simd::I16X8_NARROW_I32X4_S);
            }
        }
        self.store128(gpr(rd) as usize);
        self.held &= !(1 << rd);
        true
    }

    /// Compiles MTC0 to Status (never in a delay slot, `slot_stops`): stored
    /// here when nothing else changes with it; the interpreter's, the block
    /// ending after it, when interrupts come on (one pending is taken at
    /// once), EIE or ERL change (the mapping, the log of EIE), or the
    /// performance counters count (their modes, by the time before it).
    /// False if `i` is not one.
    fn status(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        use super::super::cop0::{Cop0, STATUS_EIE, STATUS_ERL, STATUS_EXL, STATUS_IE};
        if i >> 26 != 0x10 || (i >> 21) & 31 != 4 || (i >> 11) & 31 != 12 || slot {
            return false;
        }
        let regs = offset_of!(Ee, cop0) + offset_of!(Cop0, regs);
        let status = field(regs + 4 * 12);
        let perf = field(offset_of!(Ee, cop0) + offset_of!(Cop0, perf));
        let (on, mask) = (STATUS_IE | STATUS_EIE, STATUS_IE | STATUS_EIE | STATUS_EXL | STATUS_ERL);
        // VA: the new value; PA: the old.
        self.get((i >> 16) & 31);
        self.code.op(op::I32_WRAP_I64).local_set(VA);
        self.code.local_get(EE).mem(op::I32_LOAD, 2, status).local_set(PA);
        self.code
            .local_get(PA)
            .local_get(VA)
            .op(op::I32_XOR)
            .i32_const((STATUS_EIE | STATUS_ERL) as i32)
            .op(op::I32_AND)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, perf)
            .i32_const(31)
            .op(op::I32_SHR_U)
            .op(op::I32_OR);
        // Interrupts on now, not before.
        self.code
            .local_get(VA)
            .i32_const(mask as i32)
            .op(op::I32_AND)
            .i32_const(on as i32)
            .op(op::I32_EQ)
            .local_get(PA)
            .i32_const(mask as i32)
            .op(op::I32_AND)
            .i32_const(on as i32)
            .op(op::I32_NE)
            .op(op::I32_AND)
            .op(op::I32_OR)
            .hint(false)
            .if_();
        let held = self.held;
        self.exec(i, pc, index, false);
        self.stop_at(pc.wrapping_add(4), index + cost(i));
        self.code.op(op::ELSE);
        self.held = held;
        self.code.local_get(EE).local_get(VA).mem(op::I32_STORE, 2, status);
        self.code.op(op::END);
        true
    }

    /// Compiles MFC0 from Cause: read here when the cycles not yet ticked
    /// into Count (`Ee::flush_ticks`, which the interpreter does first) do
    /// not reach Compare, so that ticking them would not raise IP7, and the
    /// performance counters do not count (ticking moves them by mode); else
    /// the interpreter's. Those cycles: `unticked`, and the instructions of
    /// the blocks called since `block_left` not yet `counted` (as
    /// `helpers::exec` counts them). False if `i` is not one.
    fn cause(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        use super::super::cop0::{CAUSE, COMPARE, COUNT, Cop0};
        let rt = (i >> 16) & 31;
        if i >> 26 != 0x10 || (i >> 21) & 31 != 0 || (i >> 11) & 31 != CAUSE as u32 || rt == 0 {
            return false;
        }
        let regs = offset_of!(Ee, cop0) + offset_of!(Cop0, regs);
        let reg = |r: usize| field(regs + 4 * r);
        let perf = field(offset_of!(Ee, cop0) + offset_of!(Cop0, perf));
        // Compare − Count − 1, against the cycles owed.
        self.code
            .local_get(EE)
            .mem(op::I32_LOAD, 2, reg(COMPARE))
            .local_get(EE)
            .mem(op::I32_LOAD, 2, reg(COUNT))
            .op(op::I32_SUB)
            .i32_const(1)
            .op(op::I32_SUB);
        self.code
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, unticked)))
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, block_left)))
            .op(op::I32_ADD)
            .local_get(LEFT)
            .i32_const(index as i32)
            .op(op::I32_SUB)
            .op(op::I32_SUB)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, field(offset_of!(Ee, counted)))
            .op(op::I32_SUB)
            .op(op::I32_GE_U)
            .local_get(EE)
            .mem(op::I32_LOAD, 2, perf)
            .i32_const(31)
            .op(op::I32_SHR_U)
            .op(op::I32_EQZ)
            .op(op::I32_AND)
            .hint(true)
            .if_();
        let held = self.held;
        self.code
            .local_get(EE)
            .local_get(EE)
            .mem(op::I64_LOAD32_S, 2, reg(CAUSE))
            .mem(op::I64_STORE, 3, gpr(rt));
        self.code.op(op::ELSE);
        self.exec(i, pc, index, slot);
        self.held = held & !(1 << rt);
        self.code.op(op::END);
        self.hold(rt);
        true
    }

    /// Compiles `i` if it is an integer instruction, else runs it through
    /// the interpreter.
    fn instruction(&mut self, i: u32, pc: u32, index: u32, slot: bool) {
        if self.memory(i, pc, index, slot)
            || self.unaligned(i, pc, index, slot)
            || self.unaligned_word(i, pc, index, slot)
            || self.divide(i)
            || self.arithmetic(i)
            || self.status(i, pc, index, slot)
            || self.cause(i, pc, index, slot)
            || self.vu0(i, pc, index, slot)
            || self.native(i)
            || (i >> 26 == 0x1C && self.mmi(i))
        {
            self.natives += 1;
        } else if registers_only(i) {
            self.alone(i);
        } else {
            self.exec(i, pc, index, slot);
        }
    }

    /// Compiles the COP2 instructions `native` does, for when VU0 has
    /// nothing to wait for (`Vu::apart`: a paused program goes on with any
    /// of them, the EE's time catches up with VU0's at those that wait);
    /// else the interpreter's. False if `i` is not one.
    fn vu0(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        let rs = (i >> 21) & 31;
        if i >> 26 != 0x12
            || !(matches!(rs, 0x01 | 0x05)
                || matches!(rs, 0x02 | 0x06) && control(rs, (i >> 11) & 31).is_some()
                || rs & 0x10 != 0 && self.macro_mode(&mut Code::default(), i))
        {
            return false;
        }
        if matches!(rs, 0x05 | 0x06) {
            // Read before the paths part, as both leave it.
            self.hold((i >> 16) & 31);
        }
        if self.vu0_done {
            return self.native(i);
        }
        let apart = offset_of!(crate::bus::Bus, vu0) + offset_of!(crate::vu::Vu, apart);
        self.code.local_get(BUS).mem(op::I32_LOAD, 2, field(apart));
        if !super::super::waits_for_vu0(i) {
            // Beside a program that only waits, all but the writes that may
            // wake it (another value for a VI register it reads) and its
            // flags'.
            let rd = (i >> 11) & 31;
            match rd {
                1..16 if rs == 0x06 => {
                    let (at, _) = control(rs, rd).expect("a VI register");
                    self.code.local_get(BUS).mem(op::I32_LOAD16_U, 1, at);
                    self.get((i >> 16) & 31);
                    self.code.op(op::I32_WRAP_I64).i32_const(0xFFFF).op(op::I32_AND);
                    self.code.op(op::I32_NE).i32_const(16 + rd as i32).op(op::I32_SHL);
                    self.code.i32_const(1 | 8).op(op::I32_OR).op(op::I32_AND);
                }
                _ => {
                    self.code.i32_const(if rs == 0x06 && rd == 18 { 1 | 4 } else { 1 });
                    self.code.op(op::I32_AND);
                }
            }
        }
        self.code.op(op::I32_EQZ).hint(true).if_();
        let native = self.native(i);
        debug_assert!(native, "a COP2 instruction known");
        let held = self.held;
        self.code.op(op::ELSE);
        self.exec(i, pc, index, slot);
        self.code.op(op::END);
        // (The interpreter writes no other register than `native` does:
        // in memory only.)
        self.held = held;
        if rs == 0x02 {
            self.held &= !(1 << ((i >> 16) & 31));
        }
        self.vu0_done = super::super::waits_for_vu0(i);
        true
    }

    /// Appends VU0's macro instruction `i` to `code`, on the `Vu` in the
    /// VU0 local, if it is one compiled.
    fn macro_mode(&self, code: &mut Code, i: u32) -> bool {
        macro_upper(code, i, VU0, self.places.exact) || macro_lower(code, i, VU0, self.places.divider)
    }

    /// Compiles loads and stores to and from RAM, with the interpreter for
    /// other memory and for faults; false if `i` is not one.
    fn memory(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        let rs = (i >> 21) & 31;
        let rt = (i >> 16) & 31;
        let simm = sext16(i & 0xFFFF);
        // Loads: size, wasm load; stores: size, wasm store.
        let (size, load, store) = match i >> 26 {
            0x20 => (1, op::I64_LOAD8_S, 0),
            0x21 => (2, op::I64_LOAD16_S, 0),
            0x23 => (4, op::I64_LOAD32_S, 0),
            0x24 => (1, op::I64_LOAD8_U, 0),
            0x25 => (2, op::I64_LOAD16_U, 0),
            0x27 => (4, op::I64_LOAD32_U, 0),
            0x37 => (8, op::I64_LOAD, 0),
            0x1E => (16, op::I64_LOAD, 0),
            0x28 => (1, 0, op::I64_STORE8),
            0x29 => (2, 0, op::I64_STORE16),
            0x2B => (4, 0, op::I64_STORE32),
            0x3F => (8, 0, op::I64_STORE),
            0x1F => (16, 0, op::I64_STORE),
            // LWC1, SWC1, LQC2, SQC2.
            0x31 => (4, op::I32_LOAD, 0),
            0x39 => (4, 0, op::I32_STORE),
            0x36 => (16, op::I64_LOAD, 0),
            0x3E => (16, 0, op::I64_STORE),
            _ => return false,
        };
        let reg = match i >> 26 {
            0x31 | 0x39 => Reg::Fpr(rt),
            0x36 | 0x3E => Reg::Vf(rt),
            _ => Reg::Gpr(rt),
        };
        let write = store != 0;
        // r0 and VF0 keep their values: the interpreter loads into them.
        if !write && rt == 0 && !matches!(reg, Reg::Fpr(_)) {
            return false;
        }
        if let Reg::Gpr(r) = reg
            && write
        {
            self.hold(r);
        }
        // VA = rs + offset (LQ and SQ: aligned to 16 bytes).
        self.get(rs);
        self.code.op(op::I32_WRAP_I64).i32_const(simm as i32).op(op::I32_ADD);
        if size > 1 {
            self.code.i32_const(-(size as i32)).op(op::I32_AND);
        }
        self.code
            .local_tee(VA)
            .i32_const(12)
            .op(op::I32_SHR_U)
            .i32_const(3)
            .op(op::I32_SHL)
            .mem(op::I32_LOAD, 2, self.places.direct + if write { 4 } else { 0 });
        self.code.local_tee(PA).hint(true).if_();
        self.code.local_get(PA).local_get(VA).op(op::I32_ADD).local_set(PA);
        // After it, held: what is now, and the register loaded (the
        // interpreter writes no other here).
        let held = self.held;
        self.access(write, size, load, store, reg);
        self.code.op(op::ELSE);
        if write {
            // A page with compiled code: the write goes on if its line has
            // none (`direct::helper`); its code again, out of the fast way.
            self.helped = true;
            self.code
                .local_get(VA)
                .i32_const(0)
                .i32_const(0)
                .i32_const(0)
                .call(WRITE)
                .local_tee(PA)
                .hint(true)
                .if_();
            self.code.local_get(PA).local_get(VA).op(op::I32_ADD).local_set(PA);
            self.access(write, size, load, store, reg);
            self.code.op(op::ELSE);
            self.exec(i, pc, index, slot);
            self.code.op(op::END);
        } else {
            self.exec(i, pc, index, slot);
        }
        self.held = held;
        if let Reg::Gpr(r) = reg
            && !write
        {
            self.held &= !(1 << r);
            self.hold(r);
        }
        self.code.op(op::END);
        true
    }

    /// Compiles LDL, LDR, SDL and SDR, as `memory`: the doubleword at the
    /// address aligned, part of it the register's. False if `i` is not one.
    fn unaligned(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        let (rs, rt) = ((i >> 21) & 31, (i >> 16) & 31);
        let (left, write) = match i >> 26 {
            0x1A => (true, false),
            0x1B => (false, false),
            0x2C => (true, true),
            0x2D => (false, true),
            _ => return false,
        };
        if rt == 0 {
            return false;
        }
        self.hold(rt);
        self.if_direct(rs, i, write);
        let held = self.held;
        let (double, shift, reg) = (self.local(DOUBLE), self.local(SHIFT), self.local(rt));
        self.code
            .local_get(PA)
            .local_get(VA)
            .i32_const(-8)
            .op(op::I32_AND)
            .op(op::I32_ADD)
            .local_tee(PA)
            .mem(op::I64_LOAD, 3, 0)
            .local_set(double);
        self.code
            .local_get(VA)
            .i32_const(7)
            .op(op::I32_AND)
            .i32_const(3)
            .op(op::I32_SHL)
            .op(op::I64_EXTEND_I32_U)
            .local_set(shift);
        // The bits of `keep` that stay, and the other's, shifted: `up` by
        // the shift itself, else by 56 less it (so that all 64 go at the
        // ends, where a shift by 64 would do nothing).
        let (keep, other) = if write { (double, reg) } else { (reg, double) };
        let by = |g: &mut Self, up: bool| {
            if up {
                g.code.local_get(shift);
            } else {
                g.code.i64_const(56).local_get(shift).op(op::I64_SUB);
            }
        };
        let (low, high) = (0x00FF_FFFF_FFFF_FFFF, !0xFF);
        // The mask, its shift; the other's shift.
        let (mask, o, up, o2, up2) = match (left, write) {
            (true, false) => (low, op::I64_SHR_U, true, op::I64_SHL, false),
            (false, false) => (high, op::I64_SHL, false, op::I64_SHR_U, true),
            (true, true) => (high, op::I64_SHL, true, op::I64_SHR_U, false),
            (false, true) => (low, op::I64_SHR_U, false, op::I64_SHL, true),
        };
        if write {
            self.code.local_get(PA);
        } else {
            self.code.local_get(EE);
        }
        self.code.local_get(keep).i64_const(mask);
        by(self, up);
        self.code.op(o).op(op::I64_AND).local_get(other);
        by(self, up2);
        self.code.op(o2).op(op::I64_OR);
        if write {
            self.code.mem(op::I64_STORE, 3, 0);
        } else {
            self.code.local_tee(reg).mem(op::I64_STORE, 3, gpr(rt));
        }
        self.code.op(op::ELSE);
        self.exec(i, pc, index, slot);
        self.held = held;
        if !write {
            self.held &= !(1 << rt);
            self.hold(rt);
        }
        self.code.op(op::END);
        true
    }

    /// The start of an unaligned access: VA its address, and, if its page is
    /// in memory's places, PA where that is.
    fn if_direct(&mut self, rs: u32, i: u32, write: bool) {
        self.get(rs);
        self.code
            .op(op::I32_WRAP_I64)
            .i32_const(sext16(i & 0xFFFF) as i32)
            .op(op::I32_ADD)
            .local_tee(VA)
            .i32_const(12)
            .op(op::I32_SHR_U)
            .i32_const(3)
            .op(op::I32_SHL)
            .mem(op::I32_LOAD, 2, self.places.direct + if write { 4 } else { 0 });
        self.code.local_tee(PA).hint(true).if_();
    }

    /// Compiles LWL, LWR, SWL and SWR, as `unaligned`.
    fn unaligned_word(&mut self, i: u32, pc: u32, index: u32, slot: bool) -> bool {
        let (rs, rt) = ((i >> 21) & 31, (i >> 16) & 31);
        let (left, write) = match i >> 26 {
            0x22 => (true, false),
            0x26 => (false, false),
            0x2A => (true, true),
            0x2E => (false, true),
            _ => return false,
        };
        if rt == 0 {
            return false;
        }
        self.hold(rt);
        self.if_direct(rs, i, write);
        let held = self.held;
        // PA: the word's place; VA: the shift, in bits.
        self.code
            .local_get(PA)
            .local_get(VA)
            .i32_const(-4)
            .op(op::I32_AND)
            .op(op::I32_ADD)
            .local_set(PA);
        self.code
            .local_get(VA)
            .i32_const(3)
            .op(op::I32_AND)
            .i32_const(3)
            .op(op::I32_SHL)
            .local_set(VA);
        // Shifted up or down by the shift, or by 24 less it.
        let by = |g: &mut Self, o: u8, rest: bool| {
            if rest {
                g.code.i32_const(24).local_get(VA).op(op::I32_SUB);
            } else {
                g.code.local_get(VA);
            }
            g.code.op(o);
        };
        let word = |g: &mut Self| {
            g.code.local_get(PA).mem(op::I32_LOAD, 2, 0);
        };
        let reg = |g: &mut Self| {
            g.get(rt);
            g.code.op(op::I32_WRAP_I64);
        };
        // What stays, of the register (loads) or the word (stores).
        if write {
            self.code.local_get(PA);
            word(self);
        } else {
            reg(self);
        }
        let (mask, o) = if left == write {
            (0xFFFF_FF00_u32, op::I32_SHL)
        } else {
            (0x00FF_FFFF, op::I32_SHR_U)
        };
        self.code.i32_const(mask as i32);
        by(self, o, !left);
        self.code.op(op::I32_AND);
        // And the other's bytes.
        if write {
            reg(self);
        } else {
            word(self);
        }
        by(self, if left == write { op::I32_SHR_U } else { op::I32_SHL }, left);
        self.code.op(op::I32_OR);
        if write {
            self.code.mem(op::I32_STORE, 2, 0);
        } else if left {
            self.code.local_set(TMP);
            self.set(rt, |g| {
                g.code.local_get(TMP).op(op::I64_EXTEND_I32_S);
            });
        } else {
            // LWR keeps the upper 32 bits, unless it loads the whole word.
            self.code.local_set(TMP);
            self.set(rt, |g| {
                g.get(rt);
                g.code
                    .i64_const(0xFFFF_FFFF_0000_0000_u64 as i64)
                    .op(op::I64_AND)
                    .local_get(TMP)
                    .op(op::I64_EXTEND_I32_U)
                    .op(op::I64_OR)
                    .local_get(TMP)
                    .op(op::I64_EXTEND_I32_S)
                    .local_get(VA)
                    .op(op::SELECT);
            });
        }
        self.code.op(op::ELSE);
        self.exec(i, pc, index, slot);
        self.held = held;
        if !write {
            self.held &= !(1 << rt);
            self.hold(rt);
        }
        self.code.op(op::END);
        true
    }

    /// The access itself, at PA (here its address in this program's memory),
    /// of `size` bytes with the wasm `load` or `store`: a register's (a
    /// 16-byte access in two halves).
    fn access(&mut self, write: bool, size: u32, load: u8, store: u8, reg: Reg) {
        let align = size.min(8).trailing_zeros();
        let halves: &[u32] = if size == 16 { &[0, 8] } else { &[0] };
        for &h in halves {
            if write {
                self.code.local_get(PA);
                match reg {
                    Reg::Gpr(r) if h == 0 => self.get(r),
                    Reg::Gpr(r) => self.get_high(r),
                    Reg::Fpr(f) => {
                        self.code.local_get(EE).mem(op::I32_LOAD, 2, fpr(f));
                    }
                    Reg::Vf(v) => {
                        self.code.local_get(BUS).mem(op::I64_LOAD, 3, vf(v) + h);
                    }
                }
                self.code.mem(store, align, h);
            } else {
                let (local, at, reg_store, reg_align) = match reg {
                    Reg::Gpr(r) => (EE, gpr(r), op::I64_STORE, 3),
                    Reg::Fpr(f) => (EE, fpr(f), op::I32_STORE, 2),
                    Reg::Vf(v) => (BUS, vf(v), op::I64_STORE, 3),
                };
                self.code.local_get(local).local_get(PA);
                self.code.mem(load, align, h);
                if let Reg::Gpr(r) = reg
                    && h == 0
                {
                    let local = self.local(r);
                    self.code.local_tee(local);
                }
                self.code.mem(reg_store, reg_align, at + h);
            }
        }
    }

    /// Pushes register `r`'s upper 64 bits.
    fn get_high(&mut self, r: u32) {
        if r == 0 {
            self.code.i64_const(0);
        } else {
            self.code.local_get(EE).mem(op::I64_LOAD, 3, gpr(r) + 8);
        }
    }

    /// Emits a 64-bit binary operation of rs and rt into rd.
    fn binary(&mut self, rd: u32, rs: u32, rt: u32, ops: &[u8]) {
        self.set(rd, |g| {
            g.get(rs);
            g.get(rt);
            for &o in ops {
                g.code.op(o);
            }
        });
    }

    /// MULT, MULTU (`i`'s lowest bit) and the second pipeline's: the 32-bit
    /// halves of the product, sign-extended, to LO and HI's 64 bits at
    /// `half`, and LO's to rd.
    /// DIV and DIVU (DIV1 and DIVU1: `half` 8), as `div_signed` and
    /// `div_unsigned`: by 1 where WebAssembly would trap (by zero, and
    /// i32::MIN by −1, whose quotient and remainder that gives), the results
    /// by zero then put in.
    fn div(&mut self, i: u32, half: usize) {
        let signed = i & 1 == 0;
        // VA: the dividend; PA: the divisor, made 1 where it must; TMP:
        // whether it was 0.
        self.get((i >> 21) & 31);
        self.code.op(op::I32_WRAP_I64).local_set(VA);
        self.get((i >> 16) & 31);
        self.code
            .op(op::I32_WRAP_I64)
            .local_tee(PA)
            .op(op::I32_EQZ)
            .local_set(TMP);
        self.code.i32_const(1).local_get(PA).local_get(TMP);
        if signed {
            self.code
                .local_get(VA)
                .i32_const(i32::MIN)
                .op(op::I32_EQ)
                .local_get(PA)
                .i32_const(-1)
                .op(op::I32_EQ)
                .op(op::I32_AND)
                .op(op::I32_OR);
        }
        self.code.op(op::SELECT).local_set(PA);
        // LO: the quotient; by zero, 1 for a negative dividend (signed),
        // else all ones.
        self.code.local_get(EE);
        if signed {
            self.code
                .i32_const(1)
                .i32_const(-1)
                .local_get(VA)
                .i32_const(0)
                .op(op::I32_LT_S)
                .op(op::SELECT);
        } else {
            self.code.i32_const(-1);
        }
        self.code
            .local_get(VA)
            .local_get(PA)
            .op(if signed { op::I32_DIV_S } else { op::I32_DIV_U })
            .local_get(TMP)
            .op(op::SELECT)
            .op(op::I64_EXTEND_I32_S)
            .mem(op::I64_STORE, 3, field(offset_of!(Ee, lo) + half));
        // HI: the remainder; by zero, the dividend.
        self.code
            .local_get(EE)
            .local_get(VA)
            .local_get(VA)
            .local_get(PA)
            .op(if signed { op::I32_REM_S } else { op::I32_REM_U })
            .local_get(TMP)
            .op(op::SELECT)
            .op(op::I64_EXTEND_I32_S)
            .mem(op::I64_STORE, 3, field(offset_of!(Ee, hi) + half));
    }

    fn mult(&mut self, i: u32, half: usize) {
        let product = self.local(PRODUCT);
        for r in [(i >> 21) & 31, (i >> 16) & 31] {
            self.get(r);
            if i & 1 == 0 {
                self.code.op(op::I64_EXTEND32_S);
            } else {
                self.code.i64_const(0xFFFF_FFFF).op(op::I64_AND);
            }
        }
        self.code.op(op::I64_MUL).local_set(product);
        self.code.local_get(EE).local_get(product).op(op::I64_EXTEND32_S).mem(
            op::I64_STORE,
            3,
            field(offset_of!(Ee, lo) + half),
        );
        self.code
            .local_get(EE)
            .local_get(product)
            .i64_const(32)
            .op(op::I64_SHR_S)
            .mem(op::I64_STORE, 3, field(offset_of!(Ee, hi) + half));
        self.set((i >> 11) & 31, |g| {
            g.code.local_get(product).op(op::I64_EXTEND32_S);
        });
    }

    /// Compiles `i`; false if it is not one the compiler knows.
    fn native(&mut self, i: u32) -> bool {
        let rs = (i >> 21) & 31;
        let rt = (i >> 16) & 31;
        let rd = (i >> 11) & 31;
        let sa = (i >> 6) & 31;
        let imm = i & 0xFFFF;
        let simm = i64::from(imm as u16 as i16);
        match i >> 26 {
            0x00 => match i & 0x3F {
                // SLL, SRL, SRA: on the lower 32 bits, sign-extended.
                0x00 => self.set(rd, |g| {
                    g.get(rt);
                    g.code.i64_const(i64::from(sa)).op(op::I64_SHL).op(op::I64_EXTEND32_S);
                }),
                0x02 => self.set(rd, |g| {
                    g.get(rt);
                    g.code
                        .i64_const(0xFFFF_FFFF)
                        .op(op::I64_AND)
                        .i64_const(i64::from(sa))
                        .op(op::I64_SHR_U)
                        .op(op::I64_EXTEND32_S);
                }),
                0x03 => self.set(rd, |g| {
                    g.get(rt);
                    g.code.op(op::I64_EXTEND32_S).i64_const(i64::from(sa)).op(op::I64_SHR_S);
                }),
                // SLLV, SRLV, SRAV.
                0x04 => self.set(rd, |g| {
                    g.get(rt);
                    g.get(rs);
                    g.code
                        .i64_const(31)
                        .op(op::I64_AND)
                        .op(op::I64_SHL)
                        .op(op::I64_EXTEND32_S);
                }),
                0x06 => self.set(rd, |g| {
                    g.get(rt);
                    g.code.i64_const(0xFFFF_FFFF).op(op::I64_AND);
                    g.get(rs);
                    g.code
                        .i64_const(31)
                        .op(op::I64_AND)
                        .op(op::I64_SHR_U)
                        .op(op::I64_EXTEND32_S);
                }),
                0x07 => self.set(rd, |g| {
                    g.get(rt);
                    g.code.op(op::I64_EXTEND32_S);
                    g.get(rs);
                    g.code.i64_const(31).op(op::I64_AND).op(op::I64_SHR_S);
                }),
                // MOVZ, MOVN.
                0x0A | 0x0B => {
                    self.set(rd, |g| {
                        g.get(rs);
                        g.get(rd);
                        g.get(rt);
                        g.code.op(op::I64_EQZ);
                        if i & 1 == 1 {
                            g.code.op(op::I32_EQZ);
                        }
                        g.code.op(op::SELECT);
                    });
                }
                // SYNC.
                0x0F => {}
                // MFHI, MTHI, MFLO, MTLO: the lower 64 bits.
                0x10 | 0x12 => {
                    let at = if i & 2 == 0 {
                        offset_of!(Ee, hi)
                    } else {
                        offset_of!(Ee, lo)
                    };
                    self.set(rd, |g| {
                        g.code.local_get(EE).mem(op::I64_LOAD, 3, field(at));
                    });
                }
                0x11 | 0x13 => {
                    let at = if i & 2 == 0 {
                        offset_of!(Ee, hi)
                    } else {
                        offset_of!(Ee, lo)
                    };
                    self.code.local_get(EE);
                    self.get(rs);
                    self.code.mem(op::I64_STORE, 3, field(at));
                }
                // MULT, MULTU.
                0x18 | 0x19 => self.mult(i, 0),
                0x1A | 0x1B => self.div(i, 0),
                // MFSA, MTSA.
                0x28 => self.set(rd, |g| {
                    g.code.local_get(EE).mem(op::I64_LOAD32_U, 2, field(offset_of!(Ee, sa)));
                }),
                0x29 => {
                    self.code.local_get(EE);
                    self.get(rs);
                    self.code.op(op::I32_WRAP_I64).i32_const(15).op(op::I32_AND).mem(
                        op::I32_STORE,
                        2,
                        field(offset_of!(Ee, sa)),
                    );
                }
                // DSLLV, DSRLV, DSRAV (wasm masks the amount by 63 too).
                0x14 => self.binary(rd, rt, rs, &[op::I64_SHL]),
                0x16 => self.binary(rd, rt, rs, &[op::I64_SHR_U]),
                0x17 => self.binary(rd, rt, rs, &[op::I64_SHR_S]),
                // ADD (no overflow trap), ADDU, SUB, SUBU.
                0x20 | 0x21 => self.binary(rd, rs, rt, &[op::I64_ADD, op::I64_EXTEND32_S]),
                0x22 | 0x23 => self.binary(rd, rs, rt, &[op::I64_SUB, op::I64_EXTEND32_S]),
                0x24 => self.binary(rd, rs, rt, &[op::I64_AND]),
                0x25 => self.binary(rd, rs, rt, &[op::I64_OR]),
                0x26 => self.binary(rd, rs, rt, &[op::I64_XOR]),
                0x27 => self.set(rd, |g| {
                    g.get(rs);
                    g.get(rt);
                    g.code.op(op::I64_OR).i64_const(-1).op(op::I64_XOR);
                }),
                0x2A => self.binary(rd, rs, rt, &[op::I64_LT_S, op::I64_EXTEND_I32_U]),
                0x2B => self.binary(rd, rs, rt, &[op::I64_LT_U, op::I64_EXTEND_I32_U]),
                // DADD (no overflow trap), DADDU, DSUB, DSUBU.
                0x2C | 0x2D => self.binary(rd, rs, rt, &[op::I64_ADD]),
                0x2E | 0x2F => self.binary(rd, rs, rt, &[op::I64_SUB]),
                // DSLL, DSRL, DSRA, and their +32 forms.
                f @ (0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F) => {
                    let shift = i64::from(sa) + if f >= 0x3C { 32 } else { 0 };
                    let o = match f & 3 {
                        0 => op::I64_SHL,
                        2 => op::I64_SHR_U,
                        _ => op::I64_SHR_S,
                    };
                    self.set(rd, |g| {
                        g.get(rt);
                        g.code.i64_const(shift).op(o);
                    });
                }
                _ => return false,
            },
            // MTSAB, MTSAH: the funnel shift amount, in bytes.
            0x01 if matches!(rt, 0x18 | 0x19) => {
                self.code.local_get(EE);
                self.get(rs);
                self.code.op(op::I32_WRAP_I64).i32_const(imm as i32).op(op::I32_XOR);
                if rt == 0x18 {
                    self.code.i32_const(15).op(op::I32_AND);
                } else {
                    self.code.i32_const(7).op(op::I32_AND).i32_const(1).op(op::I32_SHL);
                }
                self.code.mem(op::I32_STORE, 2, field(offset_of!(Ee, sa)));
            }
            // ADDI (no overflow trap), ADDIU.
            0x08 | 0x09 => self.set(rt, |g| {
                g.get(rs);
                g.code.i64_const(simm).op(op::I64_ADD).op(op::I64_EXTEND32_S);
            }),
            0x0A => self.set(rt, |g| {
                g.get(rs);
                g.code.i64_const(simm).op(op::I64_LT_S).op(op::I64_EXTEND_I32_U);
            }),
            0x0B => self.set(rt, |g| {
                g.get(rs);
                g.code.i64_const(simm).op(op::I64_LT_U).op(op::I64_EXTEND_I32_U);
            }),
            0x0C..=0x0E => {
                let o = [op::I64_AND, op::I64_OR, op::I64_XOR][(i >> 26) as usize - 0x0C];
                self.set(rt, |g| {
                    g.get(rs);
                    g.code.i64_const(i64::from(imm)).op(o);
                });
            }
            0x0F => self.set_const(rt, i64::from((imm << 16) as i32) as u64),
            // DADDI (no overflow trap), DADDIU.
            0x18 | 0x19 => self.set(rt, |g| {
                g.get(rs);
                g.code.i64_const(simm).op(op::I64_ADD);
            }),
            // MFC0, of the registers time does not change (not Random,
            // Count, Cause, nor the debug and performance counters').
            0x10 if rs == 0 && !matches!(rd, 1 | 9 | 13 | 24 | 25) => self.set(rt, |g| {
                let regs = offset_of!(Ee, cop0) + offset_of!(super::super::cop0::Cop0, regs);
                g.code
                    .local_get(EE)
                    .mem(op::I64_LOAD32_S, 2, field(regs + 4 * rd as usize));
            }),
            // MTC0 to EPC and ErrorEPC: plain registers.
            0x10 if rs == 4 && matches!(rd, 14 | 30) => {
                let regs = offset_of!(Ee, cop0) + offset_of!(super::super::cop0::Cop0, regs);
                self.code.local_get(EE);
                self.get(rt);
                self.code
                    .op(op::I32_WRAP_I64)
                    .mem(op::I32_STORE, 2, field(regs + 4 * rd as usize));
            }
            0x1C => match i & 0x3F {
                // MFHI1, MFLO1, MTHI1, MTLO1: the upper 64 bits.
                f @ (0x10 | 0x12) => {
                    let at = if f == 0x10 {
                        offset_of!(Ee, hi)
                    } else {
                        offset_of!(Ee, lo)
                    };
                    self.set(rd, |g| {
                        g.code.local_get(EE).mem(op::I64_LOAD, 3, field(at + 8));
                    });
                }
                f @ (0x11 | 0x13) => {
                    let at = if f == 0x11 {
                        offset_of!(Ee, hi)
                    } else {
                        offset_of!(Ee, lo)
                    };
                    self.code.local_get(EE);
                    self.get(rs);
                    self.code.mem(op::I64_STORE, 3, field(at + 8));
                }
                // MULT1, MULTU1.
                0x18 | 0x19 => self.mult(i, 8),
                // DIV1, DIVU1.
                0x1A | 0x1B => self.div(i, 8),
                _ => return false,
            },
            // CACHE, PREF.
            0x2F | 0x33 => {}
            0x11 if rs == 0x10 => {
                return self.fpu_single(i);
            }
            0x11 if rs == 0x14 && i & 0x3F == 0x20 => {
                self.cvt_s_w(i);
            }
            // MFC1, MTC1.
            0x11 if rs == 0x00 => self.set(rt, |g| {
                g.code.local_get(EE).mem(op::I64_LOAD32_S, 2, fpr(rd));
            }),
            0x11 if rs == 0x04 => {
                self.code.local_get(EE);
                self.get(rt);
                self.code.op(op::I32_WRAP_I64).mem(op::I32_STORE, 2, fpr(rd));
            }
            // CFC1 of FCR31, CTC1 to it (to the others: nothing).
            0x11 if rs == 0x02 && rd >= 16 => self.set(rt, |g| {
                g.code
                    .local_get(EE)
                    .mem(op::I64_LOAD32_S, 2, FCR31)
                    .i64_const(i64::from(fpu::FCR31_ONES))
                    .op(op::I64_OR);
            }),
            0x11 if rs == 0x06 => {
                if rd >= 16 {
                    self.code.local_get(EE);
                    self.get(rt);
                    self.code
                        .op(op::I32_WRAP_I64)
                        .i32_const(fpu::FCR31_WRITTEN as i32)
                        .op(op::I32_AND)
                        .mem(op::I32_STORE, 2, FCR31);
                }
            }
            // QMFC2, QMTC2 (VF0 keeps its value).
            0x12 if rs == 0x01 => {
                if rt != 0 {
                    for h in [0, 8] {
                        self.code
                            .local_get(EE)
                            .local_get(BUS)
                            .mem(op::I64_LOAD, 3, vf(rd) + h)
                            .mem(op::I64_STORE, 3, gpr(rt) + h);
                    }
                    self.held &= !(1 << rt);
                }
            }
            // CFC2, CTC2: the registers that are plain fields.
            0x12 if rs == 0x02 => {
                let Some((at, vi)) = control(rs, rd) else { return false };
                self.set(rt, |g| {
                    g.code.local_get(BUS);
                    if vi {
                        g.code.mem(op::I64_LOAD16_U, 1, at);
                    } else {
                        g.code.mem(op::I64_LOAD32_S, 2, at);
                    }
                });
            }
            0x12 if rs == 0x06 => {
                let Some((at, vi)) = control(rs, rd) else { return false };
                // VI0 keeps its value.
                if rd != 0 {
                    self.code.local_get(BUS);
                    self.get(rt);
                    self.code.op(op::I32_WRAP_I64);
                    if vi {
                        self.code.mem(op::I32_STORE16, 1, at);
                    } else {
                        if rd == 18 {
                            self.code.i32_const(0xFF_FFFF).op(op::I32_AND);
                        }
                        self.code.mem(op::I32_STORE, 2, at);
                    }
                }
            }
            // VU0's instructions in macro mode.
            0x12 if rs & 0x10 != 0 => {
                let mut c = Code::default();
                if !self.macro_mode(&mut c, i) {
                    return false;
                }
                self.code
                    .local_get(BUS)
                    .i32_const((offset_of!(crate::bus::Bus, vu0)) as i32)
                    .op(op::I32_ADD)
                    .local_set(VU0);
                self.code.bytes.extend_from_slice(&c.bytes);
            }
            0x12 if rs == 0x05 => {
                if rd != 0 {
                    self.code.local_get(BUS);
                    self.get(rt);
                    self.code.mem(op::I64_STORE, 3, vf(rd));
                    self.code.local_get(BUS);
                    self.get_high(rt);
                    self.code.mem(op::I64_STORE, 3, vf(rd) + 8);
                }
            }
            _ => return false,
        }
        true
    }

    /// Pushes the branch condition (i32).
    fn cond(&mut self, c: Cond) {
        match c {
            Cond::Eq(s, t) | Cond::Ne(s, t) => {
                self.get(s);
                self.get(t);
                self.code.op(if matches!(c, Cond::Eq(..)) {
                    op::I64_EQ
                } else {
                    op::I64_NE
                });
            }
            Cond::Lez(s) | Cond::Gtz(s) | Cond::Ltz(s) | Cond::Gez(s) => {
                self.get(s);
                self.code.i64_const(0).op(match c {
                    Cond::Lez(_) => op::I64_LE_S,
                    Cond::Gtz(_) => op::I64_GT_S,
                    Cond::Ltz(_) => op::I64_LT_S,
                    _ => op::I64_GE_S,
                });
            }
            Cond::Fpu(set) => {
                self.code
                    .local_get(EE)
                    .mem(op::I32_LOAD, 2, FCR31)
                    .i32_const(fpu::C as i32)
                    .op(op::I32_AND);
                if !set {
                    self.code.op(op::I32_EQZ);
                }
            }
        }
    }
}

/// The words from `k` to the end of the segment starting there: up to and
/// including the next branch's delay slot, as `compile` goes.
/// A scope for a block's jumps to its own instructions, from word `start`
/// to `end` (closed right before it): a loop, its jumps back going to its
/// start, or a block, jumps forward going to its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) back: bool,
}

/// How many words `compile` takes from `src` (walking them as it does),
/// and its jumps to its own instructions: (branch, target), in words. Not
/// to a delay slot, nor right after the jump's (see `land`).
pub(super) fn walk(src: &Source) -> (usize, Vec<(usize, usize)>) {
    let mut k = 0;
    let (mut slots, mut jumps) = (Vec::new(), Vec::new());
    while k < src.words.len() && k < MAX_LEN {
        let i = src.words[k];
        let pc = src.va.wrapping_add(4 * k as u32);
        let b = match branch(i, pc, &src.idle) {
            Err(()) => break,
            Ok(None) => {
                k += 1;
                if stops(i) {
                    break;
                }
                continue;
            }
            Ok(Some(b)) => b,
        };
        let Some(&slot) = src.words.get(k + 1) else { break };
        if !matches!(branch(slot, pc + 4, &src.idle), Ok(None)) || slot_stops(slot) {
            break;
        }
        if let Branch::Jump { target, .. } | Branch::If { target, .. } = b {
            jumps.push((k, target));
        }
        slots.push(k + 1);
        k += 2;
        if !matches!(b, Branch::If { .. }) {
            break;
        }
    }
    let inner = jumps
        .into_iter()
        .filter_map(|(p, target)| {
            let off = target.wrapping_sub(src.va);
            let t = (off / 4) as usize;
            (off % 4 == 0 && t < k && t != p + 2 && !slots.contains(&t)).then_some((p, t))
        })
        .collect();
    (k, inner)
}

/// The scopes `jumps` need, nested as WebAssembly's must be, and the jumps
/// kept: a block ending within a loop it starts before cannot be, and
/// those of its jumps from before the loop leave the block, as others do.
pub(super) fn scopes(mut jumps: Vec<(usize, usize)>) -> (Vec<Scope>, Vec<(usize, usize)>) {
    loop {
        let mut scopes: Vec<Scope> = Vec::new();
        for &(p, t) in &jumps {
            if t <= p {
                // A loop: to after its last jump back's delay slot.
                match scopes.iter_mut().find(|s| s.back && s.start == t) {
                    Some(s) => s.end = s.end.max(p + 2),
                    None => scopes.push(Scope {
                        start: t,
                        end: p + 2,
                        back: true,
                    }),
                }
            } else {
                match scopes.iter_mut().find(|s| !s.back && s.end == t) {
                    Some(s) => s.start = s.start.min(p),
                    None => scopes.push(Scope {
                        start: p,
                        end: t,
                        back: false,
                    }),
                }
            }
        }
        // Crossings mended: x starting first, y ending last.
        let mut broken = None;
        let mut changed = true;
        while changed && broken.is_none() {
            changed = false;
            for a in 0..scopes.len() {
                for b in 0..scopes.len() {
                    let (x, y) = (scopes[a], scopes[b]);
                    if !(x.start < y.start && y.start < x.end && x.end < y.end) {
                        continue;
                    }
                    match (x.back, y.back) {
                        // A loop ends later, around the other.
                        (true, true) => scopes[a].end = y.end,
                        // A block starts earlier, around the other.
                        (_, false) => scopes[b].start = x.start,
                        (false, true) => broken = Some((x.end, y.start)),
                    }
                    changed = true;
                }
            }
        }
        let Some((t, start)) = broken else {
            return (scopes, jumps);
        };
        let before = jumps.len();
        jumps.retain(|&(p, to)| to != t || p >= start);
        if jumps.len() == before {
            jumps.retain(|&(_, to)| to != t);
        }
    }
}

fn segment(src: &Source, k: usize) -> usize {
    let mut n = k;
    while n < src.words.len() && n < MAX_LEN {
        let i = src.words[n];
        let pc = src.va.wrapping_add(4 * n as u32);
        match branch(i, pc, &src.idle) {
            Err(()) => break,
            Ok(None) => {
                n += 1;
                if stops(i) {
                    break;
                }
            }
            Ok(Some(_)) => {
                let plain = src
                    .words
                    .get(n + 1)
                    .is_some_and(|&s| matches!(branch(s, pc + 4, &src.idle), Ok(None)) && !slot_stops(s));
                if plain {
                    n += 2;
                }
                break;
            }
        }
    }
    n - k
}

/// The cycles `words` take, run one after the other (`cost`).
fn cycles(words: &[u32]) -> u32 {
    words.iter().map(|&w| cost(w)).sum()
}

/// The functions' types in compiled modules: blocks (`ee`, `bus`, `left`, `start`
/// → left after it), `exec` (see `helpers::exec`) and `alone`
/// (`helpers::alone`), and `slow`.
const TYPES: [FuncType; 4] = [
    FuncType {
        params: &[I32, I32, I32, I32],
        results: &[I32],
    },
    FuncType {
        params: &[I32, I32, I32, I32, I32],
        results: &[I32],
    },
    FuncType {
        params: &[I32, I32],
        results: &[],
    },
    FuncType {
        params: &[I32, I32, I32, I32, I32, I32],
        results: &[I32],
    },
];
const SLOW_TYPE: u32 = 3;

/// The functions of a module its blocks call: `slow`, `alone`, and if one
/// of them needs it `direct::helper`.
const SLOW: u32 = 0;
const ALONE: u32 = 1;
const WRITE: u32 = 2;

/// Where the cycles gone before an instruction start in `slow`'s last
/// parameter; its own are from `LEFT_BIT` on.
const INDEX_BIT: u32 = 14;

/// Has the interpreter run an instruction (`helpers::exec`, at `exec` in the
/// table): `(ee, bus, left, instr, pc, what)`, `left` the block's cycles
/// left at its last check; `what`: bit 0, it is a delay slot (pc and
/// next_pc are set already); then the cycles the block needs from it on
/// (`Gen::need`), its own (`LEFT_BIT`), those gone since `left`
/// (`INDEX_BIT`). Returns what `left` is now, or its complement (negative)
/// where the block must return it, right after the instruction.
fn slow(exec: u32) -> Code {
    const INSTR: u32 = 3;
    const PC: u32 = 4;
    const WHAT: u32 = 5;
    let mut c = Code::default();
    c.local_get(WHAT).i32_const(1).op(op::I32_AND).op(op::I32_EQZ).if_();
    for (to, ahead) in [(offset_of!(Ee, pc), 4), (offset_of!(Ee, next_pc), 8)] {
        c.local_get(EE)
            .local_get(PC)
            .i32_const(ahead)
            .op(op::I32_ADD)
            .mem(op::I32_STORE, 2, field(to));
    }
    c.op(op::END);
    let at = |c: &mut Code| {
        c.local_get(LEFT)
            .local_get(WHAT)
            .i32_const(INDEX_BIT as i32)
            .op(op::I32_SHR_U)
            .op(op::I32_SUB);
    };
    c.local_get(EE).local_get(BUS).local_get(INSTR).local_get(PC);
    at(&mut c);
    c.i32_const(LEFT_BIT as i32)
        .op(op::I32_SHL)
        .local_get(WHAT)
        .i32_const((1 << LEFT_BIT) - 1)
        .op(op::I32_AND)
        .op(op::I32_OR)
        .i32_const(exec as i32)
        .call_indirect(EXEC_TYPE);
    c.hint(false).if_();
    at(&mut c);
    c.local_get(WHAT)
        .i32_const(LEFT_BIT as i32)
        .op(op::I32_SHR_U)
        .i32_const((1 << (INDEX_BIT - LEFT_BIT)) - 1)
        .op(op::I32_AND)
        .op(op::I32_SUB)
        .i32_const(-1)
        .op(op::I32_XOR)
        .op(op::RETURN)
        .op(op::END);
    // What it stalled for VU0, or what a stretch of slices cut there loses,
    // goes off the cycles left (`Ee::charged`).
    c.local_get(LEFT)
        .local_get(EE)
        .mem(op::I32_LOAD, 2, field(offset_of!(Ee, charged)))
        .op(op::I32_SUB)
        .op(op::END);
    c
}

/// `c`, a function's whole code, too long for browsers to copy it into the
/// blocks that call it, as Firefox does small ones': 1 KB more, never run.
fn apart(mut c: Code) -> Code {
    c.bytes.pop();
    c.op(op::RETURN);
    c.bytes.resize(c.bytes.len() + 1024, NOP);
    c.op(op::UNREACHABLE).op(op::END);
    c
}

/// Has the interpreter run an instruction that touches registers only
/// (`helpers::alone`, at `alone` in the table): `(ee, _, instr, _)`.
fn alone(alone: u32) -> Code {
    let mut c = Code::default();
    c.local_get(EE)
        .local_get(2)
        .i32_const(alone as i32)
        .call_indirect(ALONE_TYPE)
        .i32_const(0)
        .op(op::END);
    c
}

/// Whether `i`, not a branch, reads and writes nothing but the EE's
/// registers: COP1's and the MMI instructions.
fn registers_only(i: u32) -> bool {
    matches!(i >> 26, 0x11 | 0x1C)
}

/// A compiled block: its function's body and locals (see `batch`).
pub struct Compiled {
    pub code: Code,
    pub locals: Vec<(u32, u8)>,
    /// The cycles it must have left to start: its first segment's.
    pub first: u32,
    /// Its instructions, and those compiled (not left to the interpreter;
    /// branches included).
    pub words: u32,
    pub native: u32,
    /// The table's `exec` and `alone` (`Backend::exec_index`,
    /// `alone_index`), for its module's functions `slow` and `alone`.
    calls: (u32, u32),
    /// The places `direct::helper` needs (direct, codes, lines), if it
    /// calls it.
    pub helper: Option<(u32, u32, u32)>,
}

/// Compiles the block at `src`; `None` when there is nothing to compile
/// (its first instruction is one the interpreter keeps).
///
/// Conditional branches leave the block when taken, and it goes on when
/// not (a superblock); jumps end it. Each segment (up to a branch, at most
/// `SEGMENT` instructions) starts by leaving the block if it does not fit in
/// what is left to run: the slices of time the EE runs in are short
/// (`Ps2::run`), and the interpreter takes the rest of one where a block
/// stops, as it would have. Every way out stores pc and next_pc and
/// returns how many cycles are left; or the next block goes on
/// (`Gen::out`).
///
/// `exec`: the function-table index of the interpreter's entry point (see
/// `Backend::exec_index`); `places`: where its tables are.
pub fn compile(src: &Source, exec: u32, places: Places) -> Option<Compiled> {
    let vu0 = coprocessors(src);
    let mut g = Gen::new(exec, places, if vu0 { RES_F + 1 } else { PLAIN });
    g.code.block();
    let words = g.block(src)?;
    g.code.op(op::END);
    g.out();
    g.code.op(op::END);
    Some(g.compiled(vu0, first(src), words))
}

/// Compiles blocks (`GROUP` at most, each one `compile` compiled) in one
/// function, number `id`, which runs the one its `start` says and goes on from one to
/// another (`Gen::hop`, `Gen::go_on`). In it, the way out, common, comes after
/// the blocks, each after the end of a label of its own:
///
/// ```text
/// loop
///   block (warming up)
///     block (the way out)
///       block (n - 1) ... block (0)
///         br_table
///       end (0): block 0's code
///       ...
///       end (n - 1): block n - 1's code
///     end
///     the way out
///   end
///   again, `ee` times
/// end
/// ```
///
/// Started at no block of its own, it only turns, for browsers to optimise it
/// before it is used (`Backend::warm`): they count turns, by their length.
pub fn group(sources: &[Source], id: u32, exec: u32, places: Places) -> Option<Compiled> {
    let n = sources.len();
    if n == 0 || n > GROUP {
        return None;
    }
    let vu0 = sources.iter().any(coprocessors);
    let mut g = Gen::new(exec, places, if vu0 { RES_F + 1 } else { PLAIN });
    g.group = Some(Group {
        members: sources.iter().map(|s| (s.va, first(s))).collect(),
        me: 0,
        id,
    });
    g.code.loop_().block().block();
    for _ in 0..n {
        g.code.block();
    }
    g.code
        .local_get(START)
        .i32_const(MEMBER_BIT as i32)
        .op(op::I32_SHR_U)
        .i32_const((1 << (GROUP_BIT - MEMBER_BIT)) - 1)
        .op(op::I32_AND)
        .op(BR_TABLE);
    wasm::uleb(&mut g.code.bytes, n as u64);
    for k in (0..n).chain([n + 1]) {
        wasm::uleb(&mut g.code.bytes, k as u64);
    }
    let mut words = 0;
    for (k, src) in sources.iter().enumerate() {
        g.code.op(op::END);
        if let Some(group) = &mut g.group {
            group.me = k;
        }
        g.held = 0;
        g.vu0_done = false;
        words += g.block(src)?;
    }
    g.code.op(op::END);
    g.depth = 1;
    g.out();
    g.code.op(op::RETURN).op(op::END);
    g.code
        .local_get(EE)
        .i32_const(1)
        .op(op::I32_SUB)
        .local_tee(EE)
        .br_if(0)
        .i32_const(0)
        .op(op::RETURN)
        .op(op::END)
        .op(op::UNREACHABLE)
        .op(op::END);
    Some(g.compiled(vu0, 0, words))
}

/// Whether a block may have COP1 or COP2 instructions (their locals).
fn coprocessors(src: &Source) -> bool {
    src.words
        .iter()
        .take(MAX_LEN + 1)
        .any(|i| matches!(i >> 26, 0x11 | 0x12))
}

/// The words from `k` whose cycles are checked together there.
fn checked_from(src: &Source, k: usize) -> usize {
    // (A branch is not cut from its delay slot.)
    match segment(src, k).max(1) {
        n if n == SEGMENT + 1 => n,
        n => n.min(SEGMENT),
    }
}

/// The cycles the block at `src` must have left to start.
fn first(src: &Source) -> u32 {
    cycles(&src.words[..checked_from(src, 0).min(src.words.len())])
}

/// How many of `src`'s words its block takes.
pub(super) fn length(src: &Source) -> usize {
    walk(src).0
}

/// Where the block at `src` goes: its jumps and branches, where it ends
/// without one, and where its calls return.
pub(super) fn successors(src: &Source) -> Vec<u32> {
    let (end, _) = walk(src);
    let mut to = Vec::new();
    let mut k = 0;
    while k < end {
        let pc = src.va.wrapping_add(4 * k as u32);
        match branch(src.words[k], pc, &src.idle) {
            Ok(Some(b)) => {
                let after = pc.wrapping_add(8);
                match b {
                    Branch::Jump { target, link } => {
                        to.push(target);
                        if link.is_some() {
                            to.push(after);
                        }
                        return to;
                    }
                    Branch::Register { link, .. } => {
                        if link.is_some() {
                            to.push(after);
                        }
                        return to;
                    }
                    Branch::If { target, .. } => to.push(target),
                }
                k += 2;
            }
            _ => k += 1,
        }
    }
    to.push(src.va.wrapping_add(4 * end as u32));
    to
}

impl Gen {
    fn new(exec: u32, places: Places, gprs: u32) -> Self {
        Self {
            code: Code::default(),
            exec,
            places,
            natives: 0,
            helped: false,
            gprs,
            kept: Vec::new(),
            held: 0,
            vu0_done: false,
            need: 0,
            dest: Dest::Local,
            depth: 0,
            group: None,
        }
    }

    fn compiled(self, vu0: bool, first: u32, words: u32) -> Compiled {
        let mut locals = if vu0 {
            vec![(MACRO_I32_LOCALS - 1, I32), (MACRO_V128_LOCALS, V128_TYPE), (2, F64)]
        } else {
            vec![(PLAIN - 4, I32)]
        };
        locals.push((self.kept.len() as u32, I64));
        let places = self.places;
        Compiled {
            code: self.code,
            locals,
            first,
            words,
            native: self.natives,
            calls: (self.exec, places.alone),
            helper: self.helped.then_some((places.direct, places.codes, places.lines)),
        }
    }

    /// The code of the block at `src`, within a label its way out comes
    /// after (`depth` its scopes and, in a group, the labels of the blocks
    /// after it): how many words it took. `None`: there was nothing to
    /// compile.
    fn block(&mut self, src: &Source) -> Option<u32> {
        let g = self;
        let base = g.group.as_ref().map_or(0, |b| (b.members.len() - 1 - b.me) as u32);
        let (end, jumps) = walk(src);
        let (mut scopes, jumps) = scopes(jumps);
        scopes.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        let mut open: Vec<Scope> = Vec::new();
        let mut opened = 0;
        // k: the next word; ran: the cycles taken so far on the path
        // compiled (a likely branch not taken skips its delay slot), from the
        // last label (where LEFT is brought up to date).
        let mut k = 0;
        let mut ran = 0u32;
        let mut ended = false;
        // The instructions before `checked` fit (`first` cycles to start);
        // `was`: as of the word before.
        let (mut checked, mut was) = (0, 0);
        while k < src.words.len() && k < MAX_LEN {
            let i = src.words[k];
            let pc = src.va.wrapping_add(4 * k as u32);
            // A label: what ran is counted, nothing is known of the registers
            // (the jumps there come from elsewhere). Then the scopes closing
            // here, and those opening (the outer first).
            if jumps.iter().any(|&(_, t)| t == k) {
                if ran != 0 {
                    g.left_after(ran);
                    g.code.local_set(LEFT);
                    ran = 0;
                }
                g.held = 0;
                g.vu0_done = false;
            }
            while open.last().is_some_and(|s| s.end == k) {
                g.code.op(op::END);
                open.pop();
            }
            while let Some(&s) = scopes.get(opened)
                && s.start == k
            {
                if s.back {
                    g.code.loop_();
                } else {
                    g.code.block();
                }
                open.push(s);
                opened += 1;
            }
            debug_assert!(open.iter().all(|s| s.end > k));
            g.depth = base + open.len() as u32;
            if k == checked {
                // Out here unless the instructions up to the next check fit.
                checked = k + checked_from(src, k);
            }
            if k > 0 && checked != was {
                let need = cycles(&src.words[k..checked.min(src.words.len())]);
                g.code
                    .local_get(LEFT)
                    .i32_const(ran as i32 + need as i32)
                    .op(op::I32_LT_U)
                    .hint(false)
                    .if_();
                g.stop_at(pc, ran);
                g.code.op(op::END);
            }
            was = checked;
            let b = match branch(i, pc, &src.idle) {
                Err(()) => break,
                Ok(None) => {
                    g.need = cycles(&src.words[k..checked.min(src.words.len())]).max(cost(i));
                    g.instruction(i, pc, ran, false);
                    ran += cost(i);
                    k += 1;
                    if stops(i) {
                        break;
                    }
                    continue;
                }
                Ok(Some(b)) => b,
            };
            // The delay slot must be in the block's page, and plain.
            let Some(&slot) = src.words.get(k + 1) else { break };
            if !matches!(branch(slot, pc + 4, &src.idle), Ok(None)) || slot_stops(slot) {
                break;
            }
            let after = pc.wrapping_add(8);
            // The cycles to the delay slot, and to after it.
            let (to_slot, both) = (ran + cost(i), ran + cost(i) + cost(slot));
            g.natives += 1;
            g.need = cost(slot);
            // A jump to the block's own code: the scope it goes to, how many
            // labels up from here.
            let inner = jumps.iter().find(|&&(p, _)| p == k).map(|&(_, t)| {
                let back = t <= k;
                let at = open
                    .iter()
                    .rposition(|s| s.back == back && if back { s.start == t } else { s.end == t })
                    .expect("a jump's scope is open");
                (open.len() - 1 - at) as u32
            });
            // DEST: where the EE goes after the delay slot. Registers are read
            // before the delay slot runs, and links written before it too.
            match b {
                Branch::Jump { target, link } => {
                    if let Some(r) = link {
                        g.set_const(r, u64::from(after));
                    }
                    g.dest = Dest::Const(target);
                }
                Branch::Register { rs, link } => {
                    g.get(rs);
                    g.code.op(op::I32_WRAP_I64).local_set(DEST);
                    if let Some(r) = link {
                        g.set_const(r, u64::from(after));
                    }
                    g.dest = Dest::Local;
                }
                Branch::If { cond, target, link, .. } => {
                    g.cond(cond);
                    g.code.local_set(COND);
                    if link {
                        g.set_const(31, u64::from(after));
                    }
                    g.dest = Dest::If { target, after };
                }
            }
            match b {
                Branch::If {
                    likely: true, target, ..
                } => {
                    // Taken: the delay slot, then out. Not taken: the slot is
                    // skipped (and takes no time), and the block goes on.
                    let (held, vu0_done) = (g.held, g.vu0_done);
                    g.dest = Dest::Const(target);
                    g.code.local_get(COND).if_();
                    g.instruction(slot, pc + 4, to_slot, true);
                    match inner {
                        Some(label) => g.jump_in(target, both, label + 1, g.depth + 1),
                        None => g.land(target, after, both, g.depth + 1),
                    }
                    g.code.op(op::END);
                    (g.held, g.vu0_done) = (held, vu0_done);
                    ran = to_slot;
                }
                Branch::If { target, .. } => {
                    g.instruction(slot, pc + 4, to_slot, true);
                    g.code.local_get(COND).if_();
                    match inner {
                        Some(label) => g.jump_in(target, both, label + 1, g.depth + 1),
                        None => g.land(target, after, both, g.depth + 1),
                    }
                    g.code.op(op::END);
                    ran = both;
                }
                Branch::Jump { target, .. } => {
                    g.instruction(slot, pc + 4, to_slot, true);
                    match inner {
                        Some(label) => g.jump_in(target, both, label, g.depth),
                        None => g.land(target, after, both, g.depth),
                    }
                    ended = true;
                }
                Branch::Register { .. } => {
                    g.instruction(slot, pc + 4, to_slot, true);
                    g.code
                        .local_get(DEST)
                        .i32_const(after as i32)
                        .op(op::I32_EQ)
                        .hint(false)
                        .if_();
                    g.stop_at(after, both);
                    g.code.op(op::END);
                    g.leave(both, g.depth);
                    ended = true;
                }
            }
            k += 2;
            if ended {
                break;
            }
        }
        if k == 0 {
            return None;
        }
        debug_assert_eq!(k, end, "the walk and the block end alike");
        if !ended {
            let next = src.va.wrapping_add(4 * k as u32);
            if stops(src.words[k - 1]) {
                g.stop_at(next, ran);
            } else {
                // (The scopes opened are closed below: none is a jump's here.)
                g.depth = base + open.len() as u32;
                if !g.hop(next, ran, g.depth, false) {
                    g.left_after(ran);
                    g.code.local_set(LEFT);
                }
                g.dest = Dest::Const(next);
                g.put_dest();
                // (The table is two labels past the way out.)
                g.depth += 2;
                g.go_on();
                g.stop_at(next, 0);
            }
        }
        for _ in open.drain(..) {
            g.code.op(op::END);
        }
        Some(k as u32)
    }
}

/// One module of compiled blocks, exporting their functions as `b0`, `b1`
/// and so on, in order: browsers' costs are per module (Firefox's growing
/// with their number), not per function.
pub fn batch(blocks: &[&Compiled]) -> Vec<u8> {
    let funcs: Vec<_> = blocks.iter().map(|c| (&c.locals[..], &c.code)).collect();
    // (What they call is the same for all: they are from the same places.)
    let (exec, registers) = blocks.first().map_or((0, 0), |c| c.calls);
    let (slow, alone) = (apart(slow(exec)), apart(alone(registers)));
    let write = blocks
        .iter()
        .find_map(|c| c.helper)
        .map(|(direct, codes, lines)| apart(super::direct::helper(direct, codes, lines)));
    let mut helpers: Vec<wasm::Function> = vec![(SLOW_TYPE, &[], &slow), (0, &[], &alone)];
    helpers.extend(write.iter().map(|c| (0, &[][..], c)));
    wasm::module_helped(&TYPES, &helpers, &funcs, "ee.block")
}
