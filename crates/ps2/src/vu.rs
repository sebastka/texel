//! The vector units: VU0 (the EE's COP2, and a microprogram processor)
//! and VU1 (microprograms fed by VIF1, drawing through the GIF's path 1).
//!
//! Each instruction is a pair: an upper one (floating point, on four
//! lanes) and a lower one (memory, integers, branches, division...). Both
//! read the registers as they were before the pair; the upper one's result
//! wins when both write the same register. Results are available at once
//! (the hardware stalls on most hazards), except Q, which DIV, SQRT and
//! RSQRT update after their latency: counted in cycles, the stalls on VF
//! registers not written yet (an FMAC's result, four cycles) included.
//!
//! Floats follow the PS2's rules: no infinities, NaNs or denormals.

use crate::gif::Gif;
use crate::gs::Gs;

/// Cycles until an FMAC's result (or a lower instruction's VF write) can
/// be read without stalling.
pub(crate) const VF_LATENCY: u32 = 4;

/// Whether a conditional branch right after the lower instruction reads
/// the VI register it writes as written (the others' results a branch
/// right after does not see yet, `Vu::vi_before`): a flag check (FSAND...
/// FCGET), made for branching on; or an integer load (ILW, ILWR), whose
/// result comes four cycles later, the branch stalling for it.
pub(crate) fn branch_sees_result(lower: u32) -> bool {
    let special = lower >> 25 == 0x40 && lower & 0x3C == 0x3C;
    matches!(lower >> 25, 0x04 | 0x10 | 0x12..=0x14 | 0x16..=0x18 | 0x1A..=0x1C)
        || special && (lower & 3) | ((lower >> 4) & 0x7C) == 0x3E
}

/// The VI register (not VI0) a lower instruction writes whose old value a
/// conditional branch right after still reads (`Vu::vi_before`): none for
/// those `branch_sees_result`.
pub(crate) fn vi_written(lower: u32) -> Option<usize> {
    let it = ((lower >> 16) & 15) as usize;
    let is = ((lower >> 11) & 15) as usize;
    let id = ((lower >> 6) & 15) as usize;
    let r = match lower >> 25 {
        0x08 | 0x09 | 0x21 | 0x25 => it,
        0x40 if lower & 0x3C == 0x3C => match (lower & 3) | ((lower >> 4) & 0x7C) {
            0x34 | 0x36 => is,
            0x35 | 0x37 | 0x3C | 0x68 | 0x69 => it,
            _ => 0,
        },
        0x40 => match lower & 0x3F {
            0x30 | 0x31 | 0x34 | 0x35 => id,
            0x32 => it,
            _ => 0,
        },
        _ => 0,
    };
    (r != 0).then_some(r)
}

/// The VI register the last instruction wrote (0: none) and its value
/// before (see `Vu::vi_before`).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct ViBefore {
    pub reg: u32,
    pub value: u32,
}

/// Whether the lower instruction is a conditional branch (IBEQ... IBGEZ).
pub(crate) fn is_cond_branch(lower: u32) -> bool {
    matches!(lower >> 25, 0x28 | 0x29 | 0x2C..=0x2F)
}

/// Whether the conditional branch `lower` at `pc` stalls for an integer
/// load (ILW, ILWR): one two or three pairs before, of a register it
/// reads. What the pair just before it wrote has landed by the time it
/// goes on, so it reads the new value, not the old one (`Vu::vi_before`):
/// the Colin McRae rallies load which way to draw a mesh, set the number to
/// compare it with, and branch at once.
pub(crate) fn branch_stalls(micro: &[u8], pc: u32, lower: u32) -> bool {
    let pairs = micro.len() as u32 / 8;
    // The VI register a pair loads, or else writes.
    let pair = |back: u32| {
        let at = (pc.wrapping_sub(back) & (pairs - 1)) as usize * 8;
        let word = micro[at..at + 8].try_into().map_or(0, u64::from_le_bytes);
        let (upper, lower) = ((word >> 32) as u32, word as u32);
        if upper & (1 << 31) != 0 {
            return (None, None);
        }
        let ilwr = lower >> 25 == 0x40 && lower & 0x3C == 0x3C && (lower & 3) | ((lower >> 4) & 0x7C) == 0x3E;
        let it = ((lower >> 16) & 15) as usize;
        let load = (lower >> 25 == 0x04 || ilwr).then_some(it);
        (load, vi_written(lower))
    };
    let (it, is) = ((lower >> 16 & 15) as usize, (lower >> 11 & 15) as usize);
    let reads = |r: usize| r != 0 && (r == is || r == it && matches!(lower >> 25, 0x28 | 0x29));
    let ((_, last), (two, between), (three, _)) = (pair(1), pair(2), pair(3));
    two.is_some_and(|r| reads(r) && last != Some(r))
        || three.is_some_and(|r| reads(r) && last != Some(r) && between != Some(r))
}

/// Whether an upper instruction is CLIP.
pub(crate) fn is_clip(upper: u32) -> bool {
    upper & 0x7FF == 0x1FF
}

/// Whether an instruction pair's lower one is XGKICK.
pub fn is_xgkick(word: u64) -> bool {
    let (upper, lower) = ((word >> 32) as u32, word as u32);
    upper & (1 << 31) == 0 && lower >> 25 == 0x40 && lower & 0x3F == 0x3C && (lower >> 6) & 0x1F == 0x1B
}

/// The compiled code's instruction that sends a pending XGKICK's packet
/// (special2 0x6F: undefined on the console).
pub const FLUSH_KICK: u32 = (0x40 << 25) | (0x1B << 6) | 0x3F;

/// Whether a lower instruction waits for Q: WAITQ, and DIV, SQRT and
/// RSQRT, which wait for the division under way.
pub(crate) fn waits_for_q(lower: u32) -> bool {
    lower >> 25 == 0x40 && lower & 0x3C == 0x3C && matches!((lower & 3) | ((lower >> 4) & 0x7C), 0x38..=0x3B)
}

/// A VF register and its lanes (x = 8, y = 4, z = 2, w = 1).
pub(crate) type VfUse = (usize, u8);

/// A few `VfUse`s, kept inline: a pair reads at most four registers and
/// writes at most two (no allocation in the interpreter's every step).
#[derive(Clone, Copy)]
pub(crate) struct VfUses<const N: usize> {
    items: [VfUse; N],
    len: usize,
}

impl<const N: usize> VfUses<N> {
    fn new() -> Self {
        Self {
            items: [(0, 0); N],
            len: 0,
        }
    }

    fn push(&mut self, u: VfUse) {
        self.items[self.len] = u;
        self.len += 1;
    }

    fn extend<const M: usize>(&mut self, uses: [VfUse; M]) {
        for u in uses {
            self.push(u);
        }
    }
}

impl<const N: usize> std::ops::Deref for VfUses<N> {
    type Target = [VfUse];

    fn deref(&self) -> &[VfUse] {
        &self.items[..self.len]
    }
}

/// The VF registers and lanes (x = 8, y = 4, z = 2, w = 1) an instruction
/// pair reads and writes: (reads, writes). `lower` is None after an I bit.
pub(crate) fn vf_use(upper: u32, lower: Option<u32>) -> (VfUses<4>, VfUses<2>) {
    let mut reads = VfUses::new();
    let mut writes = VfUses::new();
    let dest = ((upper >> 21) & 15) as u8;
    let (ft, fs, fd) = (
        ((upper >> 16) & 31) as usize,
        ((upper >> 11) & 31) as usize,
        ((upper >> 6) & 31) as usize,
    );
    let lane = |f: u32| 8u8 >> (f & 3);
    match upper & 0x3F {
        // ADD, SUB, MADD, MSUB, MAX, MINI, MUL with a broadcast lane.
        op @ 0x00..=0x1B => {
            reads.extend([(fs, dest), (ft, lane(op))]);
            writes.push((fd, dest));
        }
        // With Q or I.
        0x1C..=0x27 => {
            reads.push((fs, dest));
            writes.push((fd, dest));
        }
        0x28..=0x2F => {
            reads.extend([(fs, dest), (ft, dest)]);
            writes.push((fd, dest));
        }
        0x3C..=0x3F => {
            let o2 = ((upper >> 6) & 0x1F) << 2 | (upper & 3);
            match o2 {
                // ITOF, FTOI, ABS.
                0x10..=0x17 | 0x1D => {
                    reads.push((fs, dest));
                    writes.push((ft, dest));
                }
                0x1F => reads.extend([(fs, 0b1110), (ft, 0b0001)]),
                // To ACC, with a broadcast lane.
                0x00..=0x0F | 0x18..=0x1B => reads.extend([(fs, dest), (ft, lane(o2))]),
                // To ACC, with Q or I.
                0x1C | 0x1E | 0x20..=0x27 => reads.push((fs, dest)),
                0x28..=0x2E => reads.extend([(fs, dest), (ft, dest)]),
                _ => {}
            }
        }
        _ => {}
    }
    let Some(lower) = lower else {
        return (reads, writes);
    };
    let dest = ((lower >> 21) & 15) as u8;
    let (ft, fs) = (((lower >> 16) & 31) as usize, ((lower >> 11) & 31) as usize);
    let (fsf, ftf) = ((lower >> 21) & 3, (lower >> 23) & 3);
    match lower >> 25 {
        0x00 => writes.push((ft, dest)),
        0x01 => reads.push((fs, dest)),
        0x40 if lower & 0x3C == 0x3C => match (lower & 3) | ((lower >> 4) & 0x7C) {
            0x30 => {
                reads.push((fs, dest));
                writes.push((ft, dest));
            }
            // MR32 reads each lane's neighbour.
            0x31 => {
                reads.push((fs, dest >> 1 | (dest & 1) << 3));
                writes.push((ft, dest));
            }
            0x34 | 0x36 | 0x3D | 0x40 | 0x41 | 0x64 => writes.push((ft, dest)),
            0x35 | 0x37 => reads.push((fs, dest)),
            0x38 | 0x3A => reads.extend([(fs, lane(fsf)), (ft, lane(ftf))]),
            0x39 => reads.push((ft, lane(ftf))),
            0x3C | 0x42 | 0x43 => reads.push((fs, lane(fsf))),
            // The EFU's operations.
            0x70..=0x7A | 0x7C..=0x7F => reads.push((fs, 0b1111)),
            _ => {}
        },
        _ => {}
    }
    (reads, writes)
}

/// Bits of a float the PS2 way: the largest exponent is an ordinary
/// number, denormals are zero.
#[inline]
fn val(bits: u32) -> f32 {
    match bits & 0x7F80_0000 {
        0x7F80_0000 => f32::from_bits((bits & 0x8000_0000) | 0x7F7F_FFFF),
        0 => f32::from_bits(bits & 0x8000_0000),
        _ => f32::from_bits(bits),
    }
}

/// A float's order as MAX and MINI see it: its bits as a sign-magnitude
/// integer (so -0 and +0 are equal, and denormals and the largest
/// exponent compare as their bits say).
#[inline]
pub(crate) fn order_key(bits: u32) -> i32 {
    let magnitude = (bits & 0x7FFF_FFFF) as i32;
    if bits >> 31 != 0 { -magnitude } else { magnitude }
}

/// MAX, MINI: the operand with the larger (smaller) key, its bits as they
/// are, denormals included (programs load small integers into vector
/// registers this way: MAXi from the I register); ties give `t`, as
/// compiled code has them. No flags.
fn minmax(fd: usize, mask: u32, s: [u32; 4], t: [u32; 4], max: bool) -> Option<Commit> {
    let value = std::array::from_fn(|k| {
        let (a, b) = (order_key(s[k]), order_key(t[k]));
        if (max && a > b) || (!max && a < b) { s[k] } else { t[k] }
    });
    Some(Commit {
        reg: Some(fd),
        mask,
        value,
        flags: None,
    })
}

/// An f64 (one operation on f32s, exact) to f32 rounded toward zero, as
/// the VUs round (ps2autotests' vu tests): its mantissa cut to the f32's,
/// then converted (exactly, or to ±infinity beyond f32's range, which
/// `res` clamps).
#[inline(always)]
fn rz(v: f64) -> f32 {
    f64::from_bits(v.to_bits() & !0x1FFF_FFFF) as f32
}

/// Two addends as the VUs' adder takes them: the smaller's mantissa
/// shifted to the larger's exponent keeps one bit below the larger's last
/// (a guard bit), the rest dropped (truncated, nothing sticky). Rounding
/// the exact sum toward zero afterwards then gives the console's result:
/// the same as the exact sum's when the signs agree, one unit larger in
/// magnitude when they differ and bits were dropped (Tony Hawk's games
/// build GIF tags with such sums: one unit less broke their tags). The
/// compiled code gets the same results another way (`Emitter::align`).
#[inline(always)]
fn align(a: f32, b: f32) -> (f32, f32) {
    let (a, b) = align_bits(a.to_bits(), b.to_bits());
    (f32::from_bits(a), f32::from_bits(b))
}

/// `align` on the floats' bits; the EE's FPU adds so too (`Ee::fpu_single`).
#[inline(always)]
pub(crate) fn align_bits(a: u32, b: u32) -> (u32, u32) {
    let cut = |x: u32, d: u32| match d {
        0 | 1 => x,
        2..=24 => x & !((1 << (d - 1)) - 1),
        _ => x & 0x8000_0000,
    };
    // A denormal's bits weigh as the smallest exponent's (a product may be
    // one).
    let (ea, eb) = ((a >> 23 & 0xFF).max(1), (b >> 23 & 0xFF).max(1));
    if ea >= eb {
        (a, cut(b, ea - eb))
    } else {
        (cut(a, eb - ea), b)
    }
}

/// The games whose VUs must add as the console does (`Vu::exact_adds`),
/// by the executable SYSTEM.CNF boots: the Tony Hawk's games, which build
/// GIF tags with float sums on VU1 (PCSX2 rounds their VU1 to nearest
/// instead; VU0 has the same adder).
const EXACT_ADDS: [&str; 28] = [
    "SCUS_212.95",
    "SLES_511.30",
    "SLES_511.31",
    "SLES_511.32",
    "SLES_518.48",
    "SLES_518.51",
    "SLES_518.52",
    "SLES_518.53",
    "SLES_518.54",
    "SLES_526.21",
    "SLES_526.22",
    "SLES_535.34",
    "SLES_535.35",
    "SLES_543.89",
    "SLES_543.90",
    "SLES_547.14",
    "SLES_547.15",
    "SLES_549.63",
    "SLES_549.64",
    "SLPM_654.19",
    "SLUS_205.04",
    "SLUS_207.31",
    "SLUS_209.65",
    "SLUS_212.08",
    "SLUS_212.95",
    "SLUS_214.44",
    "SLUS_214.56",
    "SLUS_216.16",
];

/// Whether the game SYSTEM.CNF boots (`cdrom0:\SLES_518.48;1`) needs
/// `Vu::exact_adds`.
pub fn exact_adds_for(boot: &str) -> bool {
    EXACT_ADDS.contains(&boot_serial(boot).as_str())
}

/// The games whose VUs must divide and take square roots as the console's
/// divider and square root unit does (`Vu::exact_divider`), by the
/// executable SYSTEM.CNF boots: those PCSX2's database gives another
/// rounding mode for VU0 or VU1, sorted.
const EXACT_DIVIDER: [&str; 160] = [
    "PAPX_902.34",
    "PCPX_966.57",
    "PCPX_980.42",
    "SCAJ_200.79",
    "SCAJ_201.35",
    "SCAJ_201.38",
    "SCAJ_201.44",
    "SCAJ_201.81",
    "SCAJ_201.95",
    "SCAJ_201.98",
    "SCED_507.81",
    "SCED_514.84",
    "SCED_515.68",
    "SCED_520.98",
    "SCES_507.81",
    "SCES_511.35",
    "SCES_516.85",
    "SCES_519.79",
    "SCES_536.42",
    "SCES_545.35",
    "SCKA_200.25",
    "SCKA_200.51",
    "SCKA_200.62",
    "SCKA_200.85",
    "SCKA_200.88",
    "SCKA_201.25",
    "SCKA_201.30",
    "SCKA_201.35",
    "SCKA_900.16",
    "SCPS_150.52",
    "SCPS_150.96",
    "SCPS_151.13",
    "SCPS_193.11",
    "SCPS_193.27",
    "SCPS_193.32",
    "SCUS_212.95",
    "SCUS_971.42",
    "SCUS_972.25",
    "SCUS_975.01",
    "SCUS_975.48",
    "SCUS_976.10",
    "SCUS_976.19",
    "SLED_512.11",
    "SLED_545.09",
    "SLES_510.44",
    "SLES_511.30",
    "SLES_511.31",
    "SLES_511.32",
    "SLES_517.20",
    "SLES_517.21",
    "SLES_518.48",
    "SLES_518.51",
    "SLES_518.52",
    "SLES_518.53",
    "SLES_518.54",
    "SLES_521.32",
    "SLES_521.33",
    "SLES_521.34",
    "SLES_521.35",
    "SLES_521.36",
    "SLES_522.89",
    "SLES_522.90",
    "SLES_526.21",
    "SLES_526.22",
    "SLES_529.68",
    "SLES_530.99",
    "SLES_532.25",
    "SLES_532.26",
    "SLES_532.27",
    "SLES_532.42",
    "SLES_532.46",
    "SLES_533.50",
    "SLES_533.73",
    "SLES_534.02",
    "SLES_535.23",
    "SLES_535.34",
    "SLES_535.35",
    "SLES_536.47",
    "SLES_538.28",
    "SLES_540.93",
    "SLES_541.32",
    "SLES_543.89",
    "SLES_543.90",
    "SLES_544.42",
    "SLES_547.14",
    "SLES_547.15",
    "SLES_547.70",
    "SLES_547.71",
    "SLES_547.74",
    "SLES_548.59",
    "SLES_548.60",
    "SLES_549.62",
    "SLES_549.63",
    "SLES_549.64",
    "SLES_549.74",
    "SLES_551.09",
    "SLES_551.91",
    "SLES_552.00",
    "SLES_553.55",
    "SLES_554.72",
    "SLES_555.18",
    "SLES_555.33",
    "SLES_555.44",
    "SLKA_250.39",
    "SLKA_252.18",
    "SLKA_253.63",
    "SLKA_254.14",
    "SLKA_254.34",
    "SLPM_602.13",
    "SLPM_602.39",
    "SLPM_602.68",
    "SLPM_624.83",
    "SLPM_654.19",
    "SLPM_660.74",
    "SLPS_204.26",
    "SLPS_253.51",
    "SLPS_253.60",
    "SLPS_254.06",
    "SLPS_254.67",
    "SLPS_255.63",
    "SLPS_258.40",
    "SLPS_258.85",
    "SLPS_258.86",
    "SLPS_258.89",
    "SLPS_258.90",
    "SLPS_732.10",
    "SLPS_732.40",
    "SLPS_732.41",
    "SLUS_201.97",
    "SLUS_203.99",
    "SLUS_204.97",
    "SLUS_205.04",
    "SLUS_206.07",
    "SLUS_207.31",
    "SLUS_208.55",
    "SLUS_208.82",
    "SLUS_209.65",
    "SLUS_210.15",
    "SLUS_211.39",
    "SLUS_212.08",
    "SLUS_212.24",
    "SLUS_212.30",
    "SLUS_212.95",
    "SLUS_214.44",
    "SLUS_214.47",
    "SLUS_214.54",
    "SLUS_214.56",
    "SLUS_215.86",
    "SLUS_216.16",
    "SLUS_216.72",
    "SLUS_217.16",
    "SLUS_217.40",
    "SLUS_217.81",
    "SLUS_218.43",
    "SLUS_218.65",
    "SLUS_218.66",
    "SLUS_218.67",
    "SLUS_219.24",
    "SLUS_291.77",
    "SLUS_291.98",
];

/// Whether the game booting `boot` gets the exact divider (`EXACT_DIVIDER`).
pub fn exact_divider_for(boot: &str) -> bool {
    EXACT_DIVIDER.binary_search(&boot_serial(boot).as_str()).is_ok()
}

/// The executable's name in a SYSTEM.CNF boot path (`cdrom0:\SLUS_212.95;1`
/// is SLUS_212.95), in capitals.
pub(crate) fn boot_serial(boot: &str) -> String {
    let name = boot.rsplit(['\\', '/', ':']).next().unwrap_or(boot);
    name.split(';').next().unwrap_or(name).to_ascii_uppercase()
}

/// A sum rounded toward zero; `exact`: as the console's adder computes it
/// (`align`), for the games that need it (`Vu::exact_adds`).
#[inline(always)]
fn add(exact: bool, a: f32, b: f32) -> f32 {
    let (a, b) = if exact { align(a, b) } else { (a, b) };
    rz(f64::from(a) + f64::from(b))
}

#[inline(always)]
fn sub(exact: bool, a: f32, b: f32) -> f32 {
    let (a, b) = if exact { align(a, b) } else { (a, b) };
    rz(f64::from(a) - f64::from(b))
}

/// A product rounded so (MADD and the like add it rounded already).
#[inline(always)]
fn mul(a: f32, b: f32) -> f32 {
    rz(f64::from(a) * f64::from(b))
}

/// DIV's, SQRT's or RSQRT's (`op`, 0x38-0x3A) result for Q from fs's and
/// ft's fields (`s`, `t`), with its latency: with `exact`, from the FPU's
/// divider and square root unit (`fpu::divide`, `fpu::square_root`), the
/// VU's too (ps2autotests' vu/lower efu matches them), else to nearest; on
/// the values as the VU takes them (`val`); past the largest, ±max
/// (`res`), by zero ±max with the operands' raw signs (RSQRT: +max).
pub(crate) fn quotient(op: u32, s: u32, t: u32, exact: bool) -> (u32, u32) {
    use crate::ee::fpu::{divide, square_root};
    if !exact {
        let (s, t) = (val(s), val(t));
        return match op {
            0x38 if t == 0.0 => (((s.to_bits() ^ t.to_bits()) & 0x8000_0000) | 0x7F7F_FFFF, 7),
            0x38 => (res(s / t).0, 7),
            0x39 => (res(t.abs().sqrt()).0, 7),
            _ => {
                let r = t.abs().sqrt();
                (if r == 0.0 { 0x7F7F_FFFF } else { res(s / r).0 }, 13)
            }
        };
    }
    let bits = |x: u32| val(x).to_bits();
    let clamp = |q: u32| {
        if q & 0x7F80_0000 == 0x7F80_0000 {
            (q & 0x8000_0000) | 0x7F7F_FFFF
        } else {
            q
        }
    };
    match op {
        0x38 if bits(t) & 0x7FFF_FFFF == 0 => (((s ^ t) & 0x8000_0000) | 0x7F7F_FFFF, 7),
        0x38 => (clamp(divide(bits(s), bits(t))), 7),
        0x39 => (square_root(bits(t)), 7),
        _ => {
            let r = square_root(bits(t));
            (if r == 0 { 0x7F7F_FFFF } else { clamp(divide(bits(s), r)) }, 13)
        }
    }
}

/// ELENG's (`op` 0x72) or ERLENG's (0x73) result from the sum of squares
/// (`sum`, as ESADD gives it) by the divider and square root unit: its
/// square root, or one over that (±0x7FFFFFFF over 0).
pub(crate) fn efu_root(op: u32, sum: u32) -> u32 {
    use crate::ee::fpu::{inverse_root, square_root};
    if op == 0x72 {
        square_root(sum)
    } else {
        inverse_root(sum)
    }
}

/// The EFU's operations (`op`: the lower special opcode, 0x70-0x7E) on a
/// register (`v`) or one of its fields (`e`), as the console computes them
/// (ps2autotests' vu/lower efu): values as the FPU takes them (the largest
/// exponent ordinary), sums and products rounded toward zero, step by step
/// in the order given; quotients and square roots by the FPU's divider and
/// square root unit (`fpu::divide`, `fpu::square_root`; ELENG and ERLENG
/// to nearest without `exact`: `Vu::exact_divider`); the manual's series
/// for EATAN, ESIN, EEXP (with its constants); ±0x7FFFFFFF past the
/// largest. All but the series match the console exactly; those to a few
/// units (the unit's own precision).
fn efu(op: u32, v: [u32; 4], e: u32, exact: bool) -> Option<u32> {
    use crate::ee::fpu::{cut, divide, from_f64, inverse_root, nearest, square_root, to_f64};
    const ONE: u32 = 0x3F80_0000;
    let x = v.map(to_f64);
    let (eb, e) = (e, to_f64(e));
    let rz = cut;
    let max = |sign_of: f64| {
        if sign_of.is_sign_negative() {
            0xFFFF_FFFF
        } else {
            0x7FFF_FFFF
        }
    };
    let squares = || rz(rz(rz(x[0] * x[0]) + rz(x[1] * x[1])) + rz(x[2] * x[2]));
    // arctan(num / den) as the manual has it: t = num / den, the odd
    // powers of t against T1-T8, plus π/4.
    let atan = |num: f64, den: f64| {
        const T: [u32; 8] = [
            0x3F7F_FFF5,
            0xBEAA_A61C,
            0x3E4C_40A6,
            0xBE0E_6C63,
            0x3DC5_77DF,
            0xBD65_01C4,
            0x3CB3_1652,
            0xBB84_D7E7,
        ];
        let t = if den == 0.0 {
            to_f64(max(num))
        } else {
            to_f64(divide(from_f64(num), from_f64(den)))
        };
        let t2 = rz(t * t);
        let (mut p, mut acc) = (t, rz(to_f64(T[0]) * t));
        for &c in &T[1..] {
            p = rz(p * t2);
            acc = rz(acc + rz(to_f64(c) * p));
        }
        from_f64(acc + to_f64(0x3F49_0FDB))
    };
    Some(match op {
        // ESADD, ERSADD, ELENG, ERLENG.
        0x70 => from_f64(squares()),
        0x71 => divide(ONE, from_f64(squares())),
        0x72 | 0x73 if exact => efu_root(op, from_f64(squares())),
        // Else to nearest, as the compiled programs have them (`Emitter::
        // efu_squares`).
        0x72 => from_f64(nearest(squares().sqrt())),
        0x73 => {
            let r = cut(nearest(squares().sqrt()));
            if r == 0.0 { max(r) } else { from_f64(nearest(1.0 / r)) }
        }
        // EATANxy, EATANxz: arctan(y/x), arctan(z/x), with t = (y-x)/(y+x).
        0x74 => atan(rz(x[1] - x[0]), rz(x[1] + x[0])),
        0x75 => atan(rz(x[2] - x[0]), rz(x[2] + x[0])),
        // ESUM.
        0x76 => from_f64(rz(rz(x[0] + x[1]) + x[2]) + x[3]),
        // ESQRT, ERSQRT, ERCPR.
        0x78 => square_root(eb),
        0x79 => inverse_root(eb),
        0x7A => divide(ONE, eb),
        // ESIN: S1-S5 against the odd powers.
        0x7C => {
            const S: [u32; 5] = [0x3F80_0000, 0xBE2A_AAA4, 0x3C08_873E, 0xB94F_B21F, 0x362E_9C14];
            let x2 = rz(e * e);
            let (mut p, mut acc) = (e, rz(to_f64(S[0]) * e));
            for &c in &S[1..] {
                p = rz(p * x2);
                acc = rz(acc + rz(to_f64(c) * p));
            }
            from_f64(acc)
        }
        // EATAN: t = (x-1)/(x+1).
        0x7D => atan(rz(e - 1.0), rz(e + 1.0)),
        // EEXP: exp(-x) = 1 / (1 + E1 x + ... + E6 x^6)^4.
        0x7E => {
            const E: [u32; 6] = [
                0x3E7F_FFA8,
                0x3D00_07F4,
                0x3B29_D3FF,
                0x3933_E553,
                0x36B6_3510,
                0x3539_61AC,
            ];
            let (mut p, mut acc) = (e, rz(1.0 + rz(to_f64(E[0]) * e)));
            for &c in &E[1..] {
                p = rz(p * e);
                acc = rz(acc + rz(to_f64(c) * p));
            }
            let a2 = rz(acc * acc);
            divide(ONE, from_f64(rz(a2 * a2)))
        }
        _ => return None,
    })
}

/// A result, clamped the PS2 way; and its flags (zero, sign, underflow,
/// overflow).
#[inline]
fn res(v: f32) -> (u32, u32) {
    let bits = v.to_bits();
    let sign = bits >> 31;
    if v.is_nan() || v.is_infinite() {
        ((bits & 0x8000_0000) | 0x7F7F_FFFF, 0b1000 | sign << 1)
    } else if bits & 0x7F80_0000 == 0 {
        let underflow = u32::from(bits & 0x007F_FFFF != 0);
        (bits & 0x8000_0000, 0b0001 | sign << 1 | underflow << 2)
    } else {
        (bits, sign << 1)
    }
}

/// An upper instruction's result, committed after the lower one runs.
/// Four lanes of results, and their MAC flags (zero bits 0-3, sign 4-7,
/// underflow 8-11, overflow 12-15, with x at the top of each group, as in
/// the instructions' masks): inlined (no closure call per lane).
#[inline(always)]
fn lanes(f: impl Fn(usize) -> f32) -> ([u32; 4], u32) {
    let mut v = [0; 4];
    let mut mac = 0;
    for (k, out) in v.iter_mut().enumerate() {
        let (value, fk) = res(f(k));
        *out = value;
        let bit = 3 - k;
        mac |= (fk & 1) << bit | ((fk >> 1) & 1) << (4 + bit) | ((fk >> 2) & 1) << (8 + bit) | (fk >> 3) << (12 + bit);
    }
    (v, mac)
}

/// The MAC, status and clip flags, as the flag instructions see them.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(C)]
pub struct Flags {
    pub mac: u32,
    pub status: u32,
    pub clip: u32,
}

/// What VU0 goes on with after a save state besides its registers: how far
/// it is ahead of the EE (`Vu::lag`), and its pipeline, for a paused program.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Pace {
    lag: u64,
    cycle: u32,
    vf_since: u32,
    vf_ready: [u32; 32],
    vf_mask: [u32; 32],
    flag_ready: [u32; 4],
    pending_p: Option<(u32, u32)>,
    vi_before: (u32, u32),
}

/// P's pending result (`Vu::pending_p`): whether one is, the value, the cycle
/// it lands at; zeros when none is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub(crate) struct PendingP {
    pub on: u32,
    pub value: u32,
    pub at: u32,
}

/// Q's next value and the instructions left before it lands (0: none
/// pending). Saved as an `Option` (as states had it).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "Option<(u32, u32)>", into = "Option<(u32, u32)>")]
#[repr(C)]
pub struct PendingQ {
    pub value: u32,
    pub left: u32,
}

impl From<Option<(u32, u32)>> for PendingQ {
    fn from(p: Option<(u32, u32)>) -> Self {
        p.map_or(Self::default(), |(value, left)| Self {
            value,
            left: left.max(1),
        })
    }
}

impl From<PendingQ> for Option<(u32, u32)> {
    fn from(p: PendingQ) -> Self {
        (p.left != 0).then_some((p.value, p.left))
    }
}

struct Commit {
    /// A VF register, or None for ACC.
    reg: Option<usize>,
    mask: u32,
    value: [u32; 4],
    flags: Option<u32>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Vu {
    pub index: usize,
    /// VF registers as bits; VF0 is (0, 0, 0, 1).
    pub vf: [[u32; 4]; 32],
    pub vi: [u16; 16],
    pub acc: [u32; 4],
    pub q: u32,
    pub p: u32,
    pub i: u32,
    pub r: u32,
    pub mac: u32,
    pub status: u32,
    pub clip: u32,
    /// The flags (MAC, status, clip) after each of the last four
    /// instructions of a microprogram (instruction n's in slot n % 4): they
    /// become visible to the flag instructions four cycles after the one
    /// that set them, stalls counted (PCSX2's microVU alike), so four
    /// instructions later, or sooner after a stall (`visible_flags`).
    pub flag_history: [Flags; 4],
    /// The cycle (`cycle`) each slot's flags are visible from.
    #[serde(skip)]
    pub(crate) flag_ready: [u32; 4],
    /// The flags the current instruction sees (the interpreter's; cleared
    /// when a program ends: see `finish`).
    seen: Flags,
    pub micro: Box<[u8]>,
    pub data: Box<[u8]>,
    /// The next instruction, in 64-bit units.
    pub pc: u32,
    /// TOP and ITOP (from VIF1 and its double buffering, or VIF0's ITOP).
    pub top: u16,
    pub itop: u16,
    pub pending_q: PendingQ,
    /// An EFU result not in P yet, and the cycle it lands at (see
    /// `special2`); within a program only (it lands when the program ends).
    #[serde(skip)]
    pub(crate) pending_p: PendingP,
    /// Cycles run (instructions and stalls), and when each VF register's
    /// pending result is ready, with the lanes it writes: an instruction
    /// reading one sooner stalls, the hardware's way, which Q's latency
    /// counts (games time their divisions by it).
    #[serde(skip)]
    pub(crate) cycle: u32,
    #[serde(skip)]
    pub(crate) vf_ready: [u32; 32],
    #[serde(skip)]
    pub(crate) vf_mask: [u32; 32],
    /// `cycle` when `vf_ready` was last brought near it (`run_here`).
    #[serde(skip)]
    vf_since: u32,
    branch: Option<u32>,
    /// While a taken branch's delay slot runs: that branch's target, which
    /// a BAL or JALR there takes as its own delay slot, and links past
    /// (`lower`). Within an instruction only.
    #[serde(skip)]
    slot_of: Option<u32>,
    /// The VI register the last instruction wrote, and its value before:
    /// a conditional branch right after it still reads that one (the
    /// hardware's pipeline: "a one-instruction slot is necessary between a
    /// branch condition setting instruction and a condition branching
    /// instruction"), flag checks and integer loads excepted (`branch_sees_result`).
    /// Compiled programs stopped for the interpreter leave it as they ran.
    #[serde(skip)]
    pub(crate) vi_before: ViBefore,
    /// VU0: a program not ended after `MAX_STEPS` instructions, paused
    /// (its instructions so far, whether its E bit was seen) rather than
    /// stopped: it may be waiting for the EE, which goes on with it as it
    /// touches COP2 (`resume`). Rayman 3's EE and VU0 pass a token back
    /// and forth through VI registers. Saved after the machine (state
    /// format 5), so older states load.
    #[serde(skip)]
    pub(crate) paused: Option<(u64, bool)>,
    /// VU0: the instructions its programs ran (at once, here) that the
    /// EE's time has not yet caught up with: a program takes as many
    /// cycles on the console, beside the EE, which waits for the rest when
    /// it needs VU0 (`take_lag`). Saved apart (`Pace`), as the pipeline's
    /// fields here that a paused program goes on with.
    #[serde(skip)]
    lag: u64,
    /// VU0, for the EE's compiled code: 1 while a program is paused and may
    /// go on, plus 2 while `lag` is not 0, plus 4 while one is `waiting`
    /// (see `note`), and then `WAKES` shifted by each VI register its loop
    /// reads: writing another, or the value one has, changes nothing for it,
    /// unless 8 is set (`flagged`). At 0, a macro instruction or a move has
    /// nothing to wait for.
    #[serde(skip)]
    pub(crate) apart: u32,
    /// VU0's paused program goes round a loop of branches and NOPs, which
    /// nothing but the EE writing a VI register (or its code) ends: there is
    /// no use in letting it go on until then. Worked out from the rest
    /// (`look`), so the same after a save state.
    #[serde(skip)]
    waiting: bool,
    /// The VI registers that loop reads (bit 0: VI0), when `waiting`.
    #[serde(skip)]
    reads: u16,
    /// CTC2 wrote the flags of a `waiting` program since `look`, which the
    /// next one takes into the flags' history.
    #[serde(skip)]
    flagged: bool,
    /// The first place a branch took the interpreter to, in `interpret_to`,
    /// where no block starts.
    #[serde(skip)]
    landed: Option<u32>,
    /// Quadwords the running program sent the GIF (XGKICK).
    #[serde(skip)]
    kicked: u64,
    /// An XGKICK's packet not sent yet (`kick_on` 1), at `kick_addr` (the
    /// XGKICK at `kick_pc`): it goes when the
    /// next instruction ends (`flush_kick`). The console's GIF reads VU1's
    /// memory as it sends, so a store just after an XGKICK lands before the
    /// GIF gets there: Ratchet & Clank's sprites set their last tag's EOP
    /// bit in the delay slot of the E bit on their XGKICK.
    #[serde(skip)]
    pub(crate) kick_on: u32,
    #[serde(skip)]
    pub(crate) kick_addr: u32,
    #[serde(skip)]
    pub(crate) kick_pc: u32,
    /// Instructions run, and runs stopped for running too long (no end),
    /// for diagnostics.
    pub steps: u64,
    #[serde(skip)]
    pub runaways: u64,
    /// FBRST's TE bit for this VU: a T bit (upper bit 27) ends the program
    /// after its instruction (after the delay slot, on a branch), and
    /// `t_stopped` asks the INTC for the VU's interrupt (as PCSX2; the D
    /// bit, which PCSX2's recompiler leaves alone, is ignored).
    #[serde(skip)]
    pub t_enabled: bool,
    /// Adds and subtracts as the console's adder computes them (`align`),
    /// for the games that need it (`exact_adds_for`): exact everywhere
    /// costs the compiled code up to a tenth of its speed. From the disc,
    /// not saved.
    #[serde(skip)]
    pub exact_adds: bool,
    /// DIV, SQRT, RSQRT, ELENG and ERLENG as the console's divider and
    /// square root unit computes them (`quotient`, `efu`), for the games
    /// that need it (`exact_divider_for`): everywhere, it costs the compiled
    /// programs up to two fifths of their speed. From the disc, not saved.
    #[serde(skip)]
    pub exact_divider: bool,
    #[serde(skip)]
    pub t_stopped: bool,
    /// VU1 stopped by a T bit, until the EE starts it again (CMSAR1) or
    /// resets it: what VIF1 gave it since (`vif::Late`). To VIF1 a stopped
    /// VU is a running one (VU User's Manual, 1.3.3): it waits. Saved apart
    /// (`Ps2::save_core`).
    #[serde(skip)]
    pub after_t: Option<Vec<crate::vif::Late>>,
    /// Where the running program started, and its XGKICKs when set
    /// (diagnostics).
    #[serde(skip)]
    start: u32,
    #[serde(skip)]
    pub kicks: Option<Vec<Kick>>,
    /// Traces the runs starting there (diagnostics).
    #[serde(skip)]
    pub trace_from: Option<u32>,
    #[serde(skip)]
    trace: Vec<(u32, [u16; 16])>,
    /// Traced runs: data memory's quadwords in this range as they start.
    #[serde(skip)]
    pub trace_mem: Option<(u32, u32)>,
    #[serde(skip)]
    trace_snapshot: Vec<[u32; 4]>,
    /// Microprograms compiled to WebAssembly (in browsers; see `vu_jit`),
    /// and the instructions a compiled one ran when it stopped.
    #[serde(skip)]
    pub jit: Option<Box<crate::vu_jit::VuJit>>,
    #[serde(skip)]
    pub run_n: u32,
    /// The instruction a compiled run stops before (`run_n` counts to it).
    #[serde(skip)]
    pub(crate) run_limit: u32,
    /// Counts writes to micro memory: compiled programs check theirs again
    /// after one.
    #[serde(skip)]
    pub micro_gen: u64,
    /// Diagnostics, when set: each compiled run is run again interpreted, on
    /// a copy (`snapshot`), and the first runs where the two end apart are
    /// kept here: what differs, and the copy as it started.
    #[serde(skip)]
    pub shadow: Option<Vec<(String, Vec<u8>)>>,
}

/// A packet VU1 sent the GIF: where its program started and kicked it,
/// from where, and its quadwords.
#[derive(Clone, Debug)]
pub struct Kick {
    pub start: u32,
    pub pc: u32,
    pub addr: u32,
    pub packet: Vec<[u32; 4]>,
    /// The run's instructions so far (pc, VI registers), when traced.
    pub trace: Vec<(u32, [u16; 16])>,
    /// The micro memory then, when traced.
    pub micro: Vec<u8>,
    /// Data memory as the run started, when traced (`Vu::trace_mem`).
    pub mem: Vec<[u32; 4]>,
}

/// In `Vu::apart`, VI0's bit of those whose writes may let the waiting
/// program go on.
const WAKES: u32 = 1 << 16;

/// Quadwords a microprogram's run may send the GIF (16 MB; VU1's memory
/// holds 1,024): past them, its XGKICKs send nothing.
const KICK_LIMIT: u64 = 1 << 20;

/// Instructions a microprogram may run (one that never ends is stopped).
pub const MAX_STEPS: u64 = 4_000_000;

/// Whether the instructions from `from` to `to` (a loop's start and its
/// last, the branch's delay slot) are branches that read VI registers alone
/// and NOPs: a loop of them changes nothing.
pub(crate) fn spins(micro: &[u8], from: u32, to: u32) -> bool {
    if from > to || to - from > 8 {
        return false;
    }
    let words = micro.as_chunks::<8>().0;
    (from..=to).all(|pc| words.get(pc as usize).is_some_and(|w| quiet(u64::from_le_bytes(*w))))
}

/// Whether an instruction is a branch that reads VI registers alone, or a
/// NOP.
#[inline]
fn quiet(word: u64) -> bool {
    let (lower, upper) = (word as u32, (word >> 32) as u32);
    // Upper NOP, no I, E, M, D or T bit.
    let nop = upper == 0x0000_02FF;
    // Lower NOP; B, JR, IBEQ, IBNE, IBLTZ, IBGTZ, IBLEZ, IBGEZ.
    nop && (lower == 0x8000_033C || matches!(lower >> 25, 0x20 | 0x24 | 0x28 | 0x29 | 0x2C..=0x2F))
}

impl Vu {
    pub fn new(index: usize) -> Self {
        let (micro, data) = if index == 0 { (4096, 4096) } else { (16384, 16384) };
        let mut vf = [[0; 4]; 32];
        vf[0][3] = 1f32.to_bits();
        Self {
            index,
            vf,
            vi: [0; 16],
            acc: [0; 4],
            q: 0,
            p: 0,
            i: 0,
            r: 0x3F80_0000,
            mac: 0,
            status: 0,
            clip: 0,
            flag_history: [Flags::default(); 4],
            flag_ready: [0; 4],
            seen: Flags::default(),
            micro: vec![0; micro].into_boxed_slice(),
            data: vec![0; data].into_boxed_slice(),
            pc: 0,
            top: 0,
            itop: 0,
            pending_q: PendingQ::default(),
            pending_p: PendingP::default(),
            cycle: 0,
            vf_ready: [0; 32],
            vf_mask: [0; 32],
            vf_since: 0,
            branch: None,
            slot_of: None,
            vi_before: ViBefore::default(),
            paused: None,
            lag: 0,
            apart: 0,
            waiting: false,
            reads: 0,
            flagged: false,
            landed: None,
            kicked: 0,
            kick_on: 0,
            kick_addr: 0,
            kick_pc: 0,
            steps: 0,
            runaways: 0,
            t_enabled: false,
            exact_adds: false,
            exact_divider: false,
            t_stopped: false,
            after_t: None,
            start: 0,
            kicks: None,
            trace_from: None,
            trace: Vec::new(),
            trace_mem: None,
            trace_snapshot: Vec::new(),
            jit: None,
            run_n: 0,
            run_limit: 0,
            micro_gen: 0,
            shadow: None,
        }
    }

    // --- Memory ------------------------------------------------------------------

    fn qwords(&self) -> u32 {
        (self.data.len() / 16) as u32
    }

    /// Quadword `qaddr`'s byte offset, wrapped: data memory is 4 or 16 KiB,
    /// a power of two (a mask, not a division: VIF's UNPACKs write
    /// megabytes a frame).
    fn q_at(&self, qaddr: u32) -> usize {
        debug_assert!(self.qwords().is_power_of_two());
        ((qaddr & (self.qwords() - 1)) * 16) as usize
    }

    pub fn read_q(&self, qaddr: u32) -> [u32; 4] {
        let at = self.q_at(qaddr);
        std::array::from_fn(|k| {
            u32::from_le_bytes(self.data[at + 4 * k..at + 4 * k + 4].try_into().unwrap_or_default())
        })
    }

    /// Lane `k` (0: x) of data quadword `qaddr`.
    #[inline]
    pub fn write_lane(&mut self, qaddr: u32, k: usize, v: u32) {
        let at = self.q_at(qaddr) + 4 * k;
        self.data[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// A whole data quadword (wrapped).
    pub fn write_vec(&mut self, qaddr: u32, v: [u32; 4]) {
        let at = self.q_at(qaddr);
        let mut b = [0u8; 16];
        for (k, w) in v.iter().enumerate() {
            b[4 * k..4 * k + 4].copy_from_slice(&w.to_le_bytes());
        }
        self.data[at..at + 16].copy_from_slice(&b);
    }

    pub fn write_q(&mut self, qaddr: u32, v: [u32; 4], mask: u32) {
        let at = self.q_at(qaddr);
        for (k, w) in v.iter().enumerate() {
            if mask & (8 >> k) != 0 {
                self.data[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
    }

    fn set_vf(&mut self, r: usize, mask: u32, v: [u32; 4]) {
        if r == 0 {
            return;
        }
        for k in 0..4 {
            if mask & (8 >> k) != 0 {
                self.vf[r][k] = v[k];
            }
        }
    }

    fn set_vi(&mut self, r: usize, v: u16) {
        if r != 0 {
            self.vi[r] = v;
        }
    }

    // --- Running microprograms -------------------------------------------------

    /// The PC's mask: it wraps at the end of micro memory (2048 or 512
    /// instructions), as do branch targets and the links saved.
    pub fn wrap(&self) -> u32 {
        (self.micro.len() / 8).max(1) as u32 - 1
    }

    /// The flags as they stand.
    pub fn flags(&self) -> Flags {
        Flags {
            mac: self.mac,
            status: self.status,
            clip: self.clip,
        }
    }

    /// Runs the microprogram at `pc` (in 64-bit units) until its end:
    /// compiled, when it is (and no diagnostics are on).
    pub fn run(&mut self, pc: u32, gif: &mut Gif, gs: &mut Gs) {
        let (before, lag) = (self.steps, self.lag);
        self.run_counted(pc, gif, gs);
        if self.is_vu0() {
            // (All of it: a paused program ended first counted its own.)
            self.lag = lag + (self.steps - before);
            self.look();
        }
    }

    /// Whether `run_ready` may run the program at `pc`: VU0 with nothing
    /// under way, no diagnostics, and the program compiled and `ready`.
    /// (Whatever VU0's lag is.)
    #[inline]
    pub(crate) fn ready(&self, pc: u32) -> bool {
        self.paused.is_none()
            && self.trace_from.is_none()
            && self.trace.is_empty()
            && self.trace_snapshot.is_empty()
            && self.kicks.is_none()
            && self.shadow.is_none()
            && self.is_vu0()
            && self.cycle.wrapping_sub(self.vf_since) < 1 << 30
            && self.jit.as_ref().is_some_and(|jit| jit.ready(pc & self.wrap(), self))
    }

    /// `run`, for a program that is `ready`, as nearly all are: the same,
    /// without what cannot matter then. Jak and Daxter starts 21,000 a frame
    /// on its title, of some 24 instructions.
    pub(crate) fn run_ready(&mut self, pc: u32, gif: &mut Gif, gs: &mut Gs) {
        let pc = pc & self.wrap();
        let Some(mut jit) = self.jit.take() else {
            return self.run(pc, gif, gs);
        };
        let before = self.steps;
        self.start_at(pc);
        (self.run_n, self.run_limit) = (0, MAX_STEPS as u32);
        let ran = jit.call_ready(pc, self, gif, gs);
        self.jit = Some(jit);
        self.ran(ran, gif, gs);
        self.lag += self.steps - before;
        if self.paused.is_some() {
            self.look();
        } else {
            self.waiting = false;
            self.note();
        }
    }

    /// A program starts at `pc`: the pipeline as it is then.
    #[inline]
    fn start_at(&mut self, pc: u32) {
        self.pc = pc;
        self.start = pc;
        self.kicked = 0;
        self.branch = None;
        self.vi_before = ViBefore::default();
        // The flags as they stand when the program starts.
        self.flag_history = [self.flags(); 4];
        self.flag_ready = [self.cycle; 4];
    }

    /// A compiled run from a program's start went so: the rest of it.
    #[inline]
    fn ran(&mut self, ran: crate::vu_jit::Ran, gif: &mut Gif, gs: &mut Gs) {
        match ran {
            // Ended: as the interpreter ends.
            crate::vu_jit::Ran::Ended => {
                self.flush_kick(gif, gs);
                self.finish();
            }
            // Stopped at pc, for the interpreter to go on (`vi_before` as
            // the compiled code left it).
            crate::vu_jit::Ran::Stopped => self.interpret(u64::from(self.run_n), false, MAX_STEPS, gif, gs),
            // VU0 waiting for the EE: paused, as `interpret` does.
            crate::vu_jit::Ran::Spun => {
                self.seen = Flags::default();
                self.paused = Some((u64::from(self.run_n), false));
            }
        }
    }

    /// Keeps `apart`.
    fn note(&mut self) {
        self.apart = u32::from(self.running()) | u32::from(self.lag != 0) << 1;
        if self.waiting {
            self.apart |= 1 << 2 | u32::from(self.flagged) << 3 | (WAKES * u32::from(self.reads));
        }
    }

    /// VU0: works out whether its paused program only waits for the EE
    /// (`waiting`): as it pauses, and when what its loop reads is written.
    pub(crate) fn look(&mut self) {
        let reads = match self.paused {
            Some((_, false)) if self.branch.is_none() => self.goes_round(),
            _ => None,
        };
        self.waiting = reads.is_some();
        self.flagged = false;
        if let Some(reads) = reads {
            self.reads = reads;
            // It waits for longer than its pipeline takes: Q and P land,
            // the last flags are seen.
            self.finish();
            self.flag_history = [self.flags(); 4];
            self.flag_ready = [self.cycle; 4];
        }
        self.note();
    }

    /// Whether the program comes back to `pc` through branches that read VI
    /// registers alone and NOPs (as `spins`), these registers as they are:
    /// which it reads.
    fn goes_round(&self) -> Option<u16> {
        let (mut pc, mut branch, mut reads) = (self.pc, None, 0);
        if self.vi_before.reg != 0 {
            return None;
        }
        let micro = self.micro.as_chunks::<8>().0;
        for _ in 0..16 {
            let word = u64::from_le_bytes(*micro.get(pc as usize)?);
            if !quiet(word) {
                return None;
            }
            let lower = word as u32;
            let next = (pc + 1) & self.wrap();
            // (B's two fields too, and a NOP's: no matter.)
            reads |= 1 << (lower >> 16 & 15) | 1 << (lower >> 11 & 15);
            let after = std::mem::replace(&mut branch, self.goes_to(lower, next));
            pc = after.map_or(next, |to| to & self.wrap());
            if branch.is_none() && pc == self.pc {
                return Some(reads);
            }
        }
        None
    }

    /// Where a branch without a link goes, if it is one and is taken; `next`:
    /// the instruction after it.
    #[inline]
    fn goes_to(&self, lower: u32, next: u32) -> Option<u32> {
        let vi = |bit: u32| self.vi[(lower >> bit & 15) as usize];
        let (it, is) = (vi(16) as i16, vi(11) as i16);
        let to = next.wrapping_add_signed(((lower & 0x7FF) as i32) << 21 >> 21);
        let taken = match lower >> 25 {
            0x20 => true,
            0x24 => return Some(u32::from(vi(11))),
            0x28 => it == is,
            0x29 => it != is,
            0x2C => is < 0,
            0x2D => is > 0,
            0x2E => is <= 0,
            0x2F => is >= 0,
            _ => false,
        };
        taken.then_some(to)
    }

    /// Whether a paused program only waits for the EE.
    #[inline]
    pub(crate) fn waits(&self) -> bool {
        self.waiting
    }

    /// VU0's paused program, from a save state.
    pub(crate) fn set_paused(&mut self, paused: Option<(u64, bool)>) {
        self.paused = paused;
        self.look();
    }

    /// VU0's pace, for a save state (format 15).
    pub(crate) fn pace(&self) -> Pace {
        Pace {
            lag: self.lag,
            cycle: self.cycle,
            vf_since: self.vf_since,
            vf_ready: self.vf_ready,
            vf_mask: self.vf_mask,
            flag_ready: self.flag_ready,
            pending_p: (self.pending_p.on != 0).then_some((self.pending_p.value, self.pending_p.at)),
            // (Of a program that goes on: a new one starts without, and what
            // the last left depends on how it ran.)
            vi_before: match self.paused {
                Some(_) => (self.vi_before.reg, self.vi_before.value),
                None => (0, 0),
            },
        }
    }

    pub(crate) fn set_pace(&mut self, p: Pace) {
        self.lag = p.lag;
        self.cycle = p.cycle;
        self.vf_since = p.vf_since;
        self.vf_ready = p.vf_ready;
        self.vf_mask = p.vf_mask;
        self.flag_ready = p.flag_ready;
        self.pending_p = p
            .pending_p
            .map_or(PendingP::default(), |(value, at)| PendingP { on: 1, value, at });
        let (reg, value) = p.vi_before;
        self.vi_before = ViBefore { reg, value };
        self.look();
    }

    fn run_counted(&mut self, pc: u32, gif: &mut Gif, gs: &mut Gs) {
        let Some(mut found) = self.shadow.take() else {
            return self.run_here(pc, gif, gs);
        };
        if self.jit.is_none() || found.len() >= 8 {
            self.run_here(pc, gif, gs);
            self.shadow = Some(found);
            return;
        }
        // The copy, its XGKICKs recorded only.
        let start = self.snapshot();
        let mut twin = Self::from_snapshot(&start).expect("a snapshot just made");
        twin.paused = self.paused;
        let mut twin_gif = gif.clone();
        twin_gif.set_forward(false);
        twin_gif.capture = Some(crate::vu1q::Stream::default());
        self.run_here(pc, gif, gs);
        twin.run_here(pc, &mut twin_gif, gs);
        if let Some(d) = crate::vu_jit::fuzz::diff(&twin, self) {
            found.push((format!("from {pc:#x}: {d}"), start));
        }
        self.shadow = Some(found);
    }

    /// The VU's state, its pipeline's included (which save states leave
    /// out), for `from_snapshot`.
    pub fn snapshot(&self) -> Vec<u8> {
        let extra = (
            self.flag_ready,
            (self.pending_p.on != 0).then_some((self.pending_p.value, self.pending_p.at)),
            self.cycle,
            self.vf_ready,
            self.vf_mask,
            (self.vi_before.reg, self.vi_before.value),
            self.runaways,
            self.exact_adds,
            self.exact_divider,
        );
        postcard::to_stdvec(&(self, extra)).expect("serialising to memory cannot fail")
    }

    /// A VU from `snapshot` (with no compiler).
    pub fn from_snapshot(bytes: &[u8]) -> Result<Self, String> {
        type Extra = (
            [u32; 4],
            Option<(u32, u32)>,
            u32,
            [u32; 32],
            [u32; 32],
            (u32, u32),
            u64,
            bool,
            bool,
        );
        let (mut vu, extra): (Self, Extra) = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
        let (flag_ready, pending_p, cycle, vf_ready, vf_mask, (reg, value), runaways, exact_adds, exact_divider) =
            extra;
        vu.flag_ready = flag_ready;
        vu.pending_p = pending_p.map_or(PendingP::default(), |(value, at)| PendingP { on: 1, value, at });
        vu.cycle = cycle;
        vu.vf_ready = vf_ready;
        vu.vf_mask = vf_mask;
        vu.vi_before = ViBefore { reg, value };
        vu.runaways = runaways;
        vu.exact_adds = exact_adds;
        vu.exact_divider = exact_divider;
        Ok(vu)
    }

    fn run_here(&mut self, pc: u32, gif: &mut Gif, gs: &mut Gs) {
        // A paused program ends first (as VCALLMS waits for VU0); one that
        // still does not is stopped.
        if self.paused.is_some() {
            self.resume(MAX_STEPS, gif, gs);
            if self.paused.take().is_some() {
                self.runaways += 1;
                self.finish();
            }
        }
        let pc = pc & self.wrap();
        // Once every 2^30 cycles, the results ready long ago made ready
        // now: 2^31 cycles on, the count wrapping, one would seem pending
        // again and stall about as long (a program is far shorter).
        if self.cycle.wrapping_sub(self.vf_since) >= 1 << 30 {
            for r in 1..32 {
                if (self.vf_ready[r].wrapping_sub(self.cycle) as i32) < 0 {
                    self.vf_ready[r] = self.cycle;
                }
            }
            self.vf_since = self.cycle;
        }
        self.start_at(pc);
        self.trace.clear();
        self.trace_snapshot.clear();
        if self.trace_from == Some(self.start)
            && let Some((from, to)) = self.trace_mem
        {
            self.trace_snapshot = (from..to).map(|q| self.read_q(q)).collect();
        }
        if self.trace_from.is_none()
            && self.kicks.is_none()
            && let Some(mut jit) = self.jit.take()
        {
            let mut ran = jit.run(self, gif, gs);
            // VU1's stopped (most often by a jump through a register to a
            // place not compiled yet): the interpreter takes it to where a
            // block starts, rather than to its end.
            while ran == Some(crate::vu_jit::Ran::Stopped) && !self.is_vu0() {
                let start = self.start;
                let places = jit.places(start, self);
                if places.is_none() {
                    break;
                }
                let n = u64::from(self.run_n);
                self.landed = None;
                let on = self.interpret_to(n, false, MAX_STEPS, places.as_ref(), gif, gs);
                if let Some(at) = self.landed.take() {
                    jit.learn(start, at, self);
                }
                let Some(n) = on else {
                    // It ended.
                    self.jit = Some(jit);
                    return;
                };
                self.run_n = n as u32;
                ran = Some(jit.call(start, self, gif, gs));
            }
            self.jit = Some(jit);
            if let Some(ran) = ran {
                return self.ran(ran, gif, gs);
            }
        }
        self.interpret(0, false, MAX_STEPS, gif, gs);
    }

    /// VU0's paused program goes on, for `budget` instructions at most
    /// (`MAX_STEPS`: to its end, as an instruction waiting for VU0 does).
    pub fn resume(&mut self, budget: u64, gif: &mut Gif, gs: &mut Gs) {
        if self.waiting {
            return;
        }
        if let Some((n, ending)) = self.paused.take() {
            let before = self.steps;
            self.go_on(n, ending, n.saturating_add(budget), gif, gs);
            self.lag += self.steps - before;
            self.look();
        }
    }

    /// `resume`'s run: compiled where it can be, the interpreter taking it
    /// to where a block starts, and its last instructions to `limit`.
    fn go_on(&mut self, n: u64, ending: bool, limit: u64, gif: &mut Gif, gs: &mut Gs) {
        let plain = self.trace_from.is_some() || self.kicks.is_some() || ending;
        let Some(mut jit) = (if plain { None } else { self.jit.take() }) else {
            return self.interpret(n, ending, limit, gif, gs);
        };
        let start = self.start;
        let places = jit.places(start, self);
        let Some(n) = self.interpret_to(n, ending, limit, places.as_ref(), gif, gs) else {
            // It paused, not having come to a block.
            if self.paused.is_some_and(|(_, ending)| !ending) && jit.lost(self) {
                self.start = self.pc;
            }
            self.jit = Some(jit);
            return;
        };
        // Its count from here, small: only where it is in the flags'
        // history (n % 4) matters.
        let from = (n % 4) as u32;
        self.run_n = from;
        self.run_limit = from + (limit - n).min(MAX_STEPS) as u32;
        let ran = jit.call(start, self, gif, gs);
        self.jit = Some(jit);
        let n = n + u64::from(self.run_n - from);
        match ran {
            crate::vu_jit::Ran::Ended => self.finish(),
            crate::vu_jit::Ran::Spun => {
                self.seen = Flags::default();
                self.paused = Some((n, false));
            }
            crate::vu_jit::Ran::Stopped => self.interpret(n, false, limit, gif, gs),
        }
    }

    /// VU0: time passes for the EE (`cycles`): VU0 ran beside it, its lag
    /// shrinks.
    pub fn pass(&mut self, cycles: u64) {
        self.lag = self.lag.saturating_sub(cycles);
        self.note();
    }

    /// VU0: the EE waits for it (a COP2 instruction that waits for VU0's
    /// program): the cycles its programs still run ahead of the EE, which
    /// the EE then stalls for (PCSX2 adds VU0's cycles to the EE's as it
    /// waits too).
    pub fn take_lag(&mut self) -> u64 {
        let lag = std::mem::take(&mut self.lag);
        self.note();
        lag
    }

    /// Whether a program is paused (VU0 running, for the EE).
    pub fn busy(&self) -> bool {
        self.paused.is_some()
    }

    /// Whether a paused program may go on: not one that only waits for the
    /// EE (`waiting`).
    pub fn running(&self) -> bool {
        self.paused.is_some() && !self.waiting
    }

    /// Q's last value lands, and P's.
    fn finish(&mut self) {
        // What the last instruction saw: the interpreter's alone (compiled
        // code never sets it), not kept, so that states do not depend on
        // which of the two ran (it is saved).
        self.seen = Flags::default();
        if self.pending_q.left != 0 {
            self.q = self.pending_q.value;
            self.pending_q = PendingQ::default();
        }
        self.land_p(true);
    }

    /// The pending EFU result lands in P: when its cycle has come, or at
    /// once (`now`: WAITP, the next EFU operation, the program's end).
    fn land_p(&mut self, now: bool) {
        let p = self.pending_p;
        if p.on != 0 && (now || self.cycle.wrapping_sub(p.at) as i32 >= 0) {
            self.p = p.value;
            self.pending_p = PendingP::default();
        }
    }

    /// The slot of the flags instruction `n` sees (its stalls counted in
    /// `cycle`): the latest of the last three instructions' that is ready,
    /// else the one four instructions before (always ready by now).
    fn visible_flags(&self, n: u64) -> usize {
        let mut slot = (n % 4) as usize;
        for j in 1..4 {
            let k = ((n + j) % 4) as usize;
            if self.flag_ready[k].wrapping_sub(self.cycle) as i32 <= 0 {
                slot = k;
            }
        }
        slot
    }

    /// Runs the current program from pc, its instruction `n` (`ending`:
    /// its E bit seen), to its end, or to instruction `limit`: VU0's then
    /// pauses, VU1's is stopped.
    fn interpret(&mut self, n: u64, ending: bool, limit: u64, gif: &mut Gif, gs: &mut Gs) {
        self.interpret_to(n, ending, limit, None, gif, gs);
    }

    /// As `interpret`, or until the program comes to one of `places` (not in
    /// a delay slot, nor with a packet to send): Some, the instruction it is
    /// at then. VU1's runs one at least: it may have stopped at the place it
    /// is at.
    fn interpret_to(
        &mut self,
        mut n: u64,
        mut ending: bool,
        limit: u64,
        places: Option<&crate::vu_jit::Pcs>,
        gif: &mut Gif,
        gs: &mut Gs,
    ) -> Option<u64> {
        let wrap = self.wrap();
        let mut ended = false;
        let from = n;
        while n < limit {
            if let Some(p) = places
                && self.branch.is_none()
                && !ending
                && (self.is_vu0() || n != from && self.kick_on == 0)
                && crate::vu_jit::holds(p, self.pc)
            {
                return Some(n);
            }
            let at = self.pc as usize * 8;
            let word = u64::from_le_bytes(self.micro[at..at + 8].try_into().unwrap_or_default());
            let upper = (word >> 32) as u32;
            let lower = word as u32;
            if self.trace_from == Some(self.start) && self.trace.len() < 20_000 {
                self.trace.push((self.pc, self.vi));
            }
            self.pc = (self.pc + 1) & wrap;
            let branch = self.branch.take();
            // A packet an earlier XGKICK left goes when this one ends.
            let kick_before = self.kick_on != 0;
            self.stall(upper, lower);
            self.tick();
            if upper & (1 << 31) == 0 && waits_for_q(lower) {
                self.stall_for_q();
            }
            self.seen = self.flag_history[self.visible_flags(n)];
            let commit = self.upper(upper);
            if upper & (1 << 31) != 0 {
                // I bit: the lower word is the I register's new value.
                self.i = lower;
                self.vi_before = ViBefore::default();
            } else {
                let before = self.vi;
                self.slot_of = branch;
                self.lower(lower, gif, gs);
                self.vi_before = if self.vi == before || branch_sees_result(lower) {
                    ViBefore::default()
                } else {
                    (1..16)
                        .find(|&r| self.vi[r] != before[r])
                        .map_or(ViBefore::default(), |r| ViBefore {
                            reg: r as u32,
                            value: u32::from(before[r]),
                        })
                };
            }
            if let Some(c) = commit {
                self.commit(c);
            }
            self.flag_history[(n % 4) as usize] = self.flags();
            self.flag_ready[(n % 4) as usize] = self.cycle.wrapping_add(4);
            self.steps += 1;
            if kick_before {
                self.flush_kick(gif, gs);
            }
            if let Some(target) = branch {
                self.pc = target & wrap;
                // Where compiled code could have gone on, had it a block
                // there (after a branch in another's delay slot, which stops
                // it).
                if let Some(p) = places
                    && self.landed.is_none()
                    && self.branch.is_none()
                    && !ending
                    && !crate::vu_jit::holds(p, self.pc)
                {
                    self.landed = Some(self.pc);
                }
                // VU0 spinning, waiting for the EE: a loop back of
                // branches and NOPs alone changes nothing, so it would go
                // on until the EE writes a VI register. It pauses at once,
                // rather than run millions of instructions first (as the
                // EE waits, they would count as VU0's work): Ratchet &
                // Clank's VU0 takes each item from the EE so.
                if self.is_vu0() && !ending && spins(&self.micro, self.pc, (at / 8) as u32) {
                    n += 1;
                    break;
                }
            }
            if ending {
                ended = true;
                break;
            }
            // T bit, enabled: this instruction is the last (a branch's
            // delay slot after it).
            if upper & (1 << 27) != 0 && self.t_enabled {
                self.t_stopped = true;
                if self.branch.is_some() {
                    ending = true;
                    n += 1;
                    continue;
                }
                ended = true;
                break;
            }
            // E bit: the next instruction is the last.
            if upper & (1 << 30) != 0 {
                ending = true;
            }
            n += 1;
        }
        self.flush_kick(gif, gs);
        if !ended {
            if self.is_vu0() {
                // (As `finish` does, for the states' sake.)
                self.seen = Flags::default();
                self.paused = Some((n, ending));
                return None;
            }
            self.runaways += 1;
        }
        self.finish();
        None
    }

    /// BAL's and JALR's return address: past their delay slot, which is
    /// the next instruction, or, in a taken branch's delay slot, that
    /// branch's target: the console runs it next, then the call, and the
    /// call returns past it (Tony Hawk's American Wasteland calls its clip
    /// test once a vertex so, from a loop's branch).
    fn link(&self) -> u32 {
        self.slot_of.unwrap_or(self.pc).wrapping_add(1)
    }

    pub(crate) fn is_vu0(&self) -> bool {
        self.index == 0
    }

    /// Stalls on the VF registers the pair reads that are not written yet
    /// (Q's latency goes on meanwhile), then notes those it writes.
    fn stall(&mut self, upper: u32, lower: u32) {
        let (reads, writes) = vf_use(upper, (upper & (1 << 31) == 0).then_some(lower));
        let mut stall = 0i32;
        for &(r, m) in reads.iter() {
            if r != 0 && self.vf_mask[r] & u32::from(m) != 0 {
                stall = stall.max(self.vf_ready[r].wrapping_sub(self.cycle) as i32);
            }
        }
        if stall > 0 {
            let left = self.pending_q.left;
            if left != 0 {
                if left <= stall as u32 {
                    self.q = self.pending_q.value;
                    self.pending_q = PendingQ::default();
                } else {
                    self.pending_q.left = left - stall as u32;
                }
            }
            self.cycle = self.cycle.wrapping_add(stall as u32);
        }
        for &(r, m) in writes.iter() {
            if r != 0 {
                self.vf_ready[r] = self.cycle.wrapping_add(VF_LATENCY);
                self.vf_mask[r] = u32::from(m);
            }
        }
        self.cycle = self.cycle.wrapping_add(1);
    }

    /// A pair whose lower instruction waits for Q stalls whole until it
    /// lands (VU User's Manual 3.4.2, 3.4.5): its upper instruction reads
    /// it too.
    fn stall_for_q(&mut self) {
        if self.pending_q.left != 0 {
            self.cycle = self.cycle.wrapping_add(self.pending_q.left);
            self.q = self.pending_q.value;
            self.pending_q = PendingQ::default();
        }
    }

    fn tick(&mut self) {
        match self.pending_q.left {
            0 => {}
            1 => {
                self.q = self.pending_q.value;
                self.pending_q = PendingQ::default();
            }
            _ => self.pending_q.left -= 1,
        }
    }

    fn wait_q(&mut self) {
        if self.pending_q.left != 0 {
            self.q = self.pending_q.value;
            self.pending_q = PendingQ::default();
        }
    }

    // --- Upper instructions -----------------------------------------------------

    /// Runs an upper instruction alone (VU0 macro mode).
    pub fn macro_upper(&mut self, instr: u32) {
        if let Some(c) = self.upper(instr) {
            self.commit(c);
        }
    }

    fn commit(&mut self, c: Commit) {
        match c.reg {
            Some(r) => self.set_vf(r, c.mask, c.value),
            None => {
                for k in 0..4 {
                    if c.mask & (8 >> k) != 0 {
                        self.acc[k] = c.value[k];
                    }
                }
            }
        }
        if let Some(f) = c.flags {
            // The lanes written only: the mask, in each group.
            let mac = f & (c.mask * 0x1111);
            self.mac = mac;
            let now = u32::from(mac & 0xF != 0)
                | u32::from(mac & 0xF0 != 0) << 1
                | u32::from(mac & 0xF00 != 0) << 2
                | u32::from(mac & 0xF000 != 0) << 3;
            self.status = (self.status & 0xFF0) | now | (now << 6);
        }
    }

    fn upper(&mut self, instr: u32) -> Option<Commit> {
        // NOP (the most common upper instruction): nothing to prepare.
        if instr & 0x7FF == 0x2FF {
            return None;
        }
        let x = self.exact_adds;
        let mask = (instr >> 21) & 0xF;
        let ft = ((instr >> 16) & 31) as usize;
        let fs = ((instr >> 11) & 31) as usize;
        let fd = ((instr >> 6) & 31) as usize;
        let funct = instr & 0x3F;
        // MAX and MINI take the registers' bits as they are (see `minmax`).
        let (raw_s, raw_t) = (self.vf[fs], self.vf[ft]);
        let s = raw_s.map(val);
        let t = raw_t.map(val);
        let acc = self.acc.map(val);
        let bc = (funct & 3) as usize;
        let broadcast = [t[bc]; 4];
        let q = [val(self.q); 4];
        let iv = [val(self.i); 4];
        let to = |reg: Option<usize>, (value, flags): ([u32; 4], u32)| {
            Some(Commit {
                reg,
                mask,
                value,
                flags: Some(flags),
            })
        };
        let fdr = Some(fd);
        match funct {
            0x00..=0x03 => to(fdr, lanes(|k| add(x, s[k], broadcast[k]))),
            0x04..=0x07 => to(fdr, lanes(|k| sub(x, s[k], broadcast[k]))),
            0x08..=0x0B => to(fdr, lanes(|k| add(x, acc[k], mul(s[k], broadcast[k])))),
            0x0C..=0x0F => to(fdr, lanes(|k| sub(x, acc[k], mul(s[k], broadcast[k])))),
            0x10..=0x13 => minmax(fd, mask, raw_s, [raw_t[bc]; 4], true),
            0x14..=0x17 => minmax(fd, mask, raw_s, [raw_t[bc]; 4], false),
            0x18..=0x1B => to(fdr, lanes(|k| mul(s[k], broadcast[k]))),
            0x1C => to(fdr, lanes(|k| mul(s[k], q[k]))),
            0x1D => minmax(fd, mask, raw_s, [self.i; 4], true),
            0x1E => to(fdr, lanes(|k| mul(s[k], iv[k]))),
            0x1F => minmax(fd, mask, raw_s, [self.i; 4], false),
            0x20 => to(fdr, lanes(|k| add(x, s[k], q[k]))),
            0x21 => to(fdr, lanes(|k| add(x, acc[k], mul(s[k], q[k])))),
            0x22 => to(fdr, lanes(|k| add(x, s[k], iv[k]))),
            0x23 => to(fdr, lanes(|k| add(x, acc[k], mul(s[k], iv[k])))),
            0x24 => to(fdr, lanes(|k| sub(x, s[k], q[k]))),
            0x25 => to(fdr, lanes(|k| sub(x, acc[k], mul(s[k], q[k])))),
            0x26 => to(fdr, lanes(|k| sub(x, s[k], iv[k]))),
            0x27 => to(fdr, lanes(|k| sub(x, acc[k], mul(s[k], iv[k])))),
            0x28 => to(fdr, lanes(|k| add(x, s[k], t[k]))),
            0x29 => to(fdr, lanes(|k| add(x, acc[k], mul(s[k], t[k])))),
            0x2A => to(fdr, lanes(|k| mul(s[k], t[k]))),
            0x2B => minmax(fd, mask, raw_s, raw_t, true),
            0x2C => to(fdr, lanes(|k| sub(x, s[k], t[k]))),
            0x2D => to(fdr, lanes(|k| sub(x, acc[k], mul(s[k], t[k])))),
            0x2E => {
                // OPMSUB: fd.xyz = ACC.xyz - fs.yzx * ft.zxy.
                let cross = [mul(s[1], t[2]), mul(s[2], t[0]), mul(s[0], t[1]), 0.0];
                to(fdr, lanes(|k| sub(x, acc[k], cross[k])))
            }
            0x2F => minmax(fd, mask, raw_s, raw_t, false),
            0x3C..=0x3F => {
                let op = (funct & 3) | ((instr >> 4) & 0x7C);
                self.upper_special(op, mask, ft, fs, s, t, acc, q, iv)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn upper_special(
        &mut self,
        op: u32,
        mask: u32,
        ft: usize,
        fs: usize,
        s: [f32; 4],
        t: [f32; 4],
        acc: [f32; 4],
        q: [f32; 4],
        iv: [f32; 4],
    ) -> Option<Commit> {
        let x = self.exact_adds;
        let bc = (op & 3) as usize;
        let broadcast = [t[bc]; 4];
        let to_acc = |(value, flags): ([u32; 4], u32)| {
            Some(Commit {
                reg: None,
                mask,
                value,
                flags: Some(flags),
            })
        };
        let plain = |reg: usize, value: [u32; 4]| {
            Some(Commit {
                reg: Some(reg),
                mask,
                value,
                flags: None,
            })
        };
        match op {
            0x00..=0x03 => to_acc(lanes(|k| add(x, s[k], broadcast[k]))),
            0x04..=0x07 => to_acc(lanes(|k| sub(x, s[k], broadcast[k]))),
            0x08..=0x0B => to_acc(lanes(|k| add(x, acc[k], mul(s[k], broadcast[k])))),
            0x0C..=0x0F => to_acc(lanes(|k| sub(x, acc[k], mul(s[k], broadcast[k])))),
            // ITOF0/4/12/15.
            0x10..=0x13 => {
                let scale = [1.0, 16.0, 4096.0, 32768.0][(op & 3) as usize];
                plain(ft, self.vf[fs].map(|w| res(rz(f64::from(w as i32) / scale)).0))
            }
            // FTOI0/4/12/15: truncating, saturating.
            0x14..=0x17 => {
                let scale = [1.0f64, 16.0, 4096.0, 32768.0][(op & 3) as usize];
                plain(
                    ft,
                    s.map(|v| {
                        let x = (f64::from(v) * scale).trunc();
                        x.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32 as u32
                    }),
                )
            }
            0x18..=0x1B => to_acc(lanes(|k| mul(s[k], broadcast[k]))),
            0x1C => to_acc(lanes(|k| mul(s[k], q[k]))),
            0x1D => plain(ft, self.vf[fs].map(|w| w & 0x7FFF_FFFF)),
            0x1E => to_acc(lanes(|k| mul(s[k], iv[k]))),
            0x1F => {
                // CLIP: fs.xyz against ±|ft.w|, 6 new bits under the old ones.
                let w = t[3].abs();
                let bits = u32::from(s[0] > w)
                    | u32::from(s[0] < -w) << 1
                    | u32::from(s[1] > w) << 2
                    | u32::from(s[1] < -w) << 3
                    | u32::from(s[2] > w) << 4
                    | u32::from(s[2] < -w) << 5;
                self.clip = ((self.clip << 6) | bits) & 0xFF_FFFF;
                None
            }
            0x20 => to_acc(lanes(|k| add(x, s[k], q[k]))),
            0x21 => to_acc(lanes(|k| add(x, acc[k], mul(s[k], q[k])))),
            0x22 => to_acc(lanes(|k| add(x, s[k], iv[k]))),
            0x23 => to_acc(lanes(|k| add(x, acc[k], mul(s[k], iv[k])))),
            0x24 => to_acc(lanes(|k| sub(x, s[k], q[k]))),
            0x25 => to_acc(lanes(|k| sub(x, acc[k], mul(s[k], q[k])))),
            0x26 => to_acc(lanes(|k| sub(x, s[k], iv[k]))),
            0x27 => to_acc(lanes(|k| sub(x, acc[k], mul(s[k], iv[k])))),
            0x28 => to_acc(lanes(|k| add(x, s[k], t[k]))),
            0x29 => to_acc(lanes(|k| add(x, acc[k], mul(s[k], t[k])))),
            0x2A => to_acc(lanes(|k| mul(s[k], t[k]))),
            0x2C => to_acc(lanes(|k| sub(x, s[k], t[k]))),
            0x2D => to_acc(lanes(|k| sub(x, acc[k], mul(s[k], t[k])))),
            0x2E => {
                // OPMULA: ACC.xyz = fs.yzx * ft.zxy.
                let cross = [mul(s[1], t[2]), mul(s[2], t[0]), mul(s[0], t[1]), 0.0];
                to_acc(lanes(|k| cross[k]))
            }
            // NOP, and the rest.
            _ => None,
        }
    }

    // --- Lower instructions -----------------------------------------------------

    fn lower(&mut self, instr: u32, gif: &mut Gif, gs: &mut Gs) {
        let op = instr >> 25;
        let mask = (instr >> 21) & 0xF;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        let imm11 = ((instr & 0x7FF) as i32) << 21 >> 21;
        let vi = |r: usize| u32::from(self.vi[r]);
        let target = |pc: u32| (pc as i32).wrapping_add(imm11) as u32;
        match op {
            0x00 => {
                let ft = ((instr >> 16) & 31) as usize;
                let v = self.read_q(vi(is).wrapping_add(imm11 as u32));
                self.set_vf(ft, mask, v);
            }
            0x01 => {
                let fs = ((instr >> 11) & 31) as usize;
                let it = ((instr >> 16) & 15) as usize;
                let v = self.vf[fs];
                self.write_q(vi(it).wrapping_add(imm11 as u32), v, mask);
            }
            0x04 => {
                // ILW: the selected lane's low halfword.
                let v = self.read_q(vi(is).wrapping_add(imm11 as u32));
                let k = (0..4).find(|k| mask & (8 >> k) != 0).unwrap_or(0);
                self.set_vi(it, v[k] as u16);
            }
            0x05 => {
                let a = vi(is).wrapping_add(imm11 as u32);
                self.write_q(a, [vi(it); 4], mask);
            }
            0x08 | 0x09 => {
                let imm15 = (instr & 0x7FF) | ((instr >> 10) & 0x7800);
                let v = if op == 0x08 {
                    vi(is).wrapping_add(imm15)
                } else {
                    vi(is).wrapping_sub(imm15)
                };
                self.set_vi(it, v as u16);
            }
            // Clip flag tests and setting, on 24 bits.
            0x10 => self.set_vi(1, u16::from(self.seen.clip & 0xFF_FFFF == instr & 0xFF_FFFF)),
            0x11 => self.clip = instr & 0xFF_FFFF,
            0x12 => self.set_vi(1, u16::from(self.seen.clip & instr & 0xFF_FFFF != 0)),
            0x13 => self.set_vi(1, u16::from((self.seen.clip | instr) & 0xFF_FFFF == 0xFF_FFFF)),
            0x1C => self.set_vi(it, (self.seen.clip & 0xFFF) as u16),
            // Status flag tests (12 bits) and setting (the sticky ones):
            // FSEQ gives 1 or 0, FSAND and FSOR the flags themselves.
            0x14..=0x17 => {
                let imm12 = (instr & 0x7FF) | ((instr >> 10) & 0x800);
                let st = self.seen.status & 0xFFF;
                match op {
                    0x14 => self.set_vi(it, u16::from(st == imm12)),
                    0x15 => self.status = (self.status & 0x3F) | (imm12 & 0xFC0),
                    0x16 => self.set_vi(it, (st & imm12) as u16),
                    _ => self.set_vi(it, (st | imm12) as u16),
                }
            }
            // MAC flag tests.
            0x18 => self.set_vi(it, u16::from(self.seen.mac & 0xFFFF == vi(is))),
            0x1A => self.set_vi(it, (self.seen.mac & vi(is)) as u16),
            0x1B => self.set_vi(it, ((self.seen.mac | vi(is)) & 0xFFFF) as u16),
            // Branches: the delay slot runs first.
            0x20 => self.branch = Some(target(self.pc)),
            0x21 => {
                self.set_vi(it, self.link() as u16);
                self.branch = Some(target(self.pc));
            }
            0x24 => self.branch = Some(vi(is)),
            0x25 => {
                let to = vi(is);
                self.set_vi(it, self.link() as u16);
                self.branch = Some(to);
            }
            0x28..=0x2F => {
                // Those the instruction before saw (see `vi_before`).
                // (self.pc: after the branch.)
                let stalls = self.vi_before.reg != 0 && branch_stalls(&self.micro, self.pc.wrapping_sub(1), instr);
                let old = |r: usize| {
                    if r != 0 && self.vi_before.reg == r as u32 && !stalls {
                        self.vi_before.value as u16
                    } else {
                        self.vi[r]
                    }
                };
                let a = old(it) as i16;
                let b = old(is) as i16;
                let taken = match op {
                    0x28 => a == b,
                    0x29 => a != b,
                    0x2C => b < 0,
                    0x2D => b > 0,
                    0x2E => b <= 0,
                    0x2F => b >= 0,
                    _ => false,
                };
                if taken {
                    self.branch = Some(target(self.pc));
                }
            }
            0x40 => self.lower_special(instr, gif, gs),
            _ => {}
        }
    }

    /// Sends the pending XGKICK's packet (`kick_on`), if any.
    pub fn flush_kick(&mut self, gif: &mut Gif, gs: &mut Gs) {
        if self.kick_on == 0 {
            return;
        }
        self.kick_on = 0;
        let (addr, pc) = (self.kick_addr, self.kick_pc);
        // A run that kicked more than KICK_LIMIT quadwords loops on data it
        // should not have (Vice City Stories, ours wrong): its packets are
        // dropped, rather than recorded to no end.
        if self.kicked >= KICK_LIMIT {
            return;
        }
        let n = gif.kick_path1(self, addr, gs);
        self.kicked += u64::from(n);
        if self.kicks.is_some() {
            let packet = (0..n).map(|k| self.read_q(addr + k)).collect();
            let kick = Kick {
                start: self.start,
                pc,
                addr,
                packet,
                trace: self.trace.clone(),
                micro: if self.trace.is_empty() {
                    Vec::new()
                } else {
                    self.micro.to_vec()
                },
                mem: self.trace_snapshot.clone(),
            };
            if let Some(kicks) = self.kicks.as_mut() {
                kicks.push(kick);
            }
        }
    }

    /// Runs a lower instruction alone (not a branch): compiled programs
    /// leave the rare ones (the EFU, XGKICK, the random numbers) to it.
    pub fn exec_lower(&mut self, instr: u32, gif: &mut Gif, gs: &mut Gs) {
        self.lower(instr, gif, gs);
    }

    fn lower_special(&mut self, instr: u32, gif: &mut Gif, gs: &mut Gs) {
        let funct = instr & 0x3F;
        let it = ((instr >> 16) & 15) as usize;
        let is = ((instr >> 11) & 15) as usize;
        let id = ((instr >> 6) & 15) as usize;
        match funct {
            0x30..=0x35 => self.integer(funct, it, is, id, instr),
            0x3C..=0x3F => {
                let op = (funct & 3) | ((instr >> 4) & 0x7C);
                self.special2(op, instr, Some((gif, gs)));
            }
            _ => {}
        }
    }

    /// IADD, ISUB, IADDI, IAND, IOR (VIADD... in macro mode).
    pub fn integer(&mut self, funct: u32, it: usize, is: usize, id: usize, instr: u32) {
        let a = self.vi[is];
        let b = self.vi[it];
        let v = match funct {
            0x30 => a.wrapping_add(b),
            0x31 => a.wrapping_sub(b),
            0x32 => {
                // IADDI: it = is + imm5.
                let imm5 = (((instr >> 6) & 0x1F) as i16) << 11 >> 11;
                self.set_vi(it, a.wrapping_add(imm5 as u16));
                return;
            }
            0x34 => a & b,
            0x35 => a | b,
            _ => return,
        };
        self.set_vi(id, v);
    }

    /// The lower instructions of the special table (and VU0 macro ones):
    /// moves, loads with increment, division, the EFU...
    pub fn special2(&mut self, op: u32, instr: u32, out: Option<(&mut Gif, &mut Gs)>) {
        let mask = (instr >> 21) & 0xF;
        let ft = ((instr >> 16) & 31) as usize;
        let fs = ((instr >> 11) & 31) as usize;
        let it = ft & 15;
        let is = fs & 15;
        let fsf = ((instr >> 21) & 3) as usize;
        let ftf = ((instr >> 23) & 3) as usize;
        let vfs = self.vf[fs];
        match op {
            0x30 => self.set_vf(ft, mask, vfs),
            0x31 => self.set_vf(ft, mask, [vfs[1], vfs[2], vfs[3], vfs[0]]),
            0x34 => {
                let v = self.read_q(u32::from(self.vi[is]));
                self.set_vf(ft, mask, v);
                self.set_vi(is, self.vi[is].wrapping_add(1));
            }
            0x35 => {
                self.write_q(u32::from(self.vi[it]), vfs, mask);
                self.set_vi(it, self.vi[it].wrapping_add(1));
            }
            0x36 => {
                self.set_vi(is, self.vi[is].wrapping_sub(1));
                let v = self.read_q(u32::from(self.vi[is]));
                self.set_vf(ft, mask, v);
            }
            0x37 => {
                self.set_vi(it, self.vi[it].wrapping_sub(1));
                self.write_q(u32::from(self.vi[it]), vfs, mask);
            }
            0x38..=0x3A => {
                self.wait_q();
                let (q, latency) = quotient(op, vfs[fsf], self.vf[ft][ftf], self.exact_divider);
                self.pending_q = PendingQ {
                    value: q,
                    left: latency,
                };
                // Macro mode (no GIF given): the EE's COP2 instructions
                // interlock, one reading Q waits for the division: Q is the
                // result for them at once (Jak II and 3 divide, then
                // multiply by Q a few COP2 instructions later; their text's
                // first vertex took the previous Q).
                if out.is_none() {
                    self.wait_q();
                }
            }
            0x3B => self.wait_q(),
            0x3C => self.set_vi(it, vfs[fsf] as u16),
            0x3D => {
                let v = self.vi[is] as i16 as i32 as u32;
                self.set_vf(ft, mask, [v; 4]);
            }
            0x3E => {
                let v = self.read_q(u32::from(self.vi[is]));
                let k = (0..4).find(|k| mask & (8 >> k) != 0).unwrap_or(0);
                self.set_vi(it, v[k] as u16);
            }
            0x3F => {
                let v = u32::from(self.vi[it]);
                self.write_q(u32::from(self.vi[is]), [v; 4], mask);
            }
            // The random number generator (23 bits of mantissa, in [1, 2)).
            0x40 => {
                let x = self.r;
                let bit = ((x >> 4) ^ (x >> 22)) & 1;
                self.r = 0x3F80_0000 | (((x << 1) | bit) & 0x7F_FFFF);
                self.set_vf(ft, mask, [self.r; 4]);
            }
            0x41 => self.set_vf(ft, mask, [self.r; 4]),
            0x42 => self.r = 0x3F80_0000 | (vfs[fsf] & 0x7F_FFFF),
            0x43 => self.r = 0x3F80_0000 | ((self.r ^ vfs[fsf]) & 0x7F_FFFF),
            0x64 => {
                self.land_p(false);
                self.set_vf(ft, mask, [self.p; 4]);
            }
            0x68 => self.set_vi(it, self.top),
            0x69 => self.set_vi(it, self.itop),
            0x6C => {
                if let Some((gif, gs)) = out {
                    self.flush_kick(gif, gs);
                    self.kick_on = 1;
                    self.kick_addr = u32::from(self.vi[is]);
                    self.kick_pc = self.pc.wrapping_sub(1) & 0x7FF;
                }
            }
            // Not an instruction of the console's (an undefined one): the
            // compiled code's, which sends the pending XGKICK's packet.
            0x6F => {
                if let Some((gif, gs)) = out {
                    self.flush_kick(gif, gs);
                }
            }
            // WAITP: P gets the EFU's result.
            0x7B => self.land_p(true),
            // The EFU: its result lands in P after its latency (the VU
            // User's Manual's list, in cycles); P has no interlock: an MFP
            // sooner reads the P before (only WAITP waits). A new operation
            // waits for the one under way (it lands first).
            0x70..=0x7E => {
                self.land_p(true);
                let latency = match op {
                    0x70 => 11,
                    0x71 | 0x72 | 0x79 => 18,
                    0x73 => 24,
                    0x74 | 0x75 | 0x7D => 54,
                    0x7C => 29,
                    0x7E => 44,
                    _ => 12,
                };
                let Some(p) = efu(op, vfs, vfs[fsf], self.exact_divider) else {
                    return;
                };
                self.pending_p = PendingP {
                    on: 1,
                    value: p,
                    at: self.cycle.wrapping_add(latency),
                };
            }
            _ => {}
        }
    }

    /// Resets the unit (FBRST).
    pub fn reset(&mut self) {
        let (micro, data) = (std::mem::take(&mut self.micro), std::mem::take(&mut self.data));
        let jit = self.jit.take();
        let generation = self.micro_gen;
        let (exact_adds, exact_divider) = (self.exact_adds, self.exact_divider);
        *self = Self::new(self.index);
        self.micro = micro;
        self.data = data;
        self.jit = jit;
        self.micro_gen = generation;
        // The game's, not the VU's.
        self.exact_adds = exact_adds;
        self.exact_divider = exact_divider;
    }

    /// Control registers 16-31 as CFC2 reads them (VU0): R's 23 bits;
    /// 19 and 24 (reserved) read 0x2E30 and 0x0C0C on the console
    /// (ps2autotests' cpu/vu0_macro transfer).
    pub fn control(&self, reg: u32) -> u32 {
        match reg {
            0..=15 => u32::from(self.vi[reg as usize]),
            16 => self.status,
            17 => self.mac,
            18 => self.clip,
            19 => 0x2E30,
            20 => self.r & 0x7F_FFFF,
            21 => self.i,
            22 => self.q,
            24 => 0x0C0C,
            26 => self.pc,
            // VPU_STAT: VU0 running (its program paused).
            29 => u32::from(self.busy()),
            _ => 0,
        }
    }

    /// CTC2: the MAC flags are read-only; R takes 23 bits (its exponent
    /// stays 1.0's).
    pub fn set_control(&mut self, reg: u32, v: u32) {
        match reg {
            1..=15 => {
                let old = std::mem::replace(&mut self.vi[reg as usize], v as u16);
                // (Compiled code comes here only then.)
                let wakes = self.reads >> reg & 1 != 0 && old != v as u16;
                if self.busy() && (!self.waiting || self.flagged || wakes) {
                    self.look();
                }
            }
            16 => self.status = (self.status & 0x3F) | (v & 0xFC0),
            18 => self.clip = v & 0xFF_FFFF,
            20 => self.r = 0x3F80_0000 | (v & 0x7F_FFFF),
            21 => self.i = v,
            22 => self.q = v,
            _ => {}
        }
        if matches!(reg, 16 | 18) && self.waiting {
            self.flagged = true;
            self.note();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_adds_for_the_tony_hawks_games() {
        assert!(exact_adds_for("cdrom0:\\SLES_518.48;1"));
        assert!(exact_adds_for("cdrom0:\\slus_209.65;1"));
        assert!(!exact_adds_for("cdrom0:\\SCES_502.94;1"));
        assert!(!exact_adds_for(""));
    }

    #[test]
    fn resets_keep_exact_adds() {
        let mut vu = Vu::new(1);
        vu.exact_adds = true;
        vu.reset();
        assert!(vu.exact_adds);
    }

    #[test]
    fn the_adder_keeps_one_guard_bit() {
        let f = f32::from_bits;
        // 1 - 1.5 * 2^-24: the smaller's last bit dropped, 1 - 2^-24 exact
        // (the exact difference rounded toward zero is a unit lower).
        assert_eq!(sub(true, 1.0, f(0x33C0_0000)).to_bits(), 0x3F7F_FFFF);
        assert_eq!(add(true, -1.0, f(0x33C0_0000)).to_bits(), 0xBF7F_FFFF);
        // Signs alike: as the exact sum, rounded toward zero.
        assert_eq!(add(true, 1.0, f(0x33C0_0000)).to_bits(), 0x3F80_0000);
        assert_eq!(add(true, f(0x3F80_0001), f(0x3400_0001)).to_bits(), 0x3F80_0002);
        // 25 apart or more: the smaller counts for nothing.
        assert_eq!(sub(true, 1.0, f(0x3300_0001)).to_bits(), 0x3F80_0000);
        assert_eq!(sub(true, 1.0, 1.0).to_bits(), 0);
        assert_eq!(sub(true, -0.0, 0.0).to_bits(), 0x8000_0000);
        // The largest exponent's.
        assert_eq!(sub(true, f(0x7F7F_FFFF), f(0x6C00_0001)).to_bits(), 0x7F7F_FFFF);
        // Tiny addends (a product may be a denormal): exact too.
        assert_eq!(sub(true, f(0x0300_0000), f(0x0000_0003)).to_bits(), 0x0300_0000);
        assert_eq!(sub(true, f(0x0080_0001), f(0x0000_0003)).to_bits(), 0x007F_FFFE);
        assert_eq!(sub(true, f(0x0100_0000), f(0x0000_0001)).to_bits(), 0x00FF_FFFF);
    }

    /// Assembles (upper, lower) pairs into micro memory and runs them.
    fn run(prog: &[(u32, u32)], setup: impl FnOnce(&mut Vu)) -> Vu {
        let mut vu = Vu::new(1);
        for (k, (u, l)) in prog.iter().enumerate() {
            vu.micro[k * 8..k * 8 + 4].copy_from_slice(&l.to_le_bytes());
            vu.micro[k * 8 + 4..k * 8 + 8].copy_from_slice(&u.to_le_bytes());
        }
        setup(&mut vu);
        let mut gif = Gif::default();
        let mut gs = Gs::default();
        vu.run(0, &mut gif, &mut gs);
        vu
    }

    const NOP: u32 = 0x2FF;
    const LNOP: u32 = 0x8000_033C;
    const E: u32 = 1 << 30;

    fn f(v: [f32; 4]) -> [u32; 4] {
        v.map(f32::to_bits)
    }

    /// An XGKICK's packet goes after the next instruction: Ratchet &
    /// Clank sets its last tag's EOP bit in the delay slot of the E bit on
    /// the XGKICK, and the GIF must stop there rather than send what
    /// follows (here a packet setting TRXPOS to 0x1234).
    #[test]
    fn xgkick_sends_after_the_next_instruction() {
        let iaddiu = |it: u32, imm: u32| (0x08 << 25) | (it << 16) | imm;
        // ISUBIU vi2, vi0, 0x7FFF: 0x8001, NLOOP 1 with EOP.
        let isubiu = |it: u32, imm: u32| (0x09 << 25) | ((imm >> 11) << 21) | (it << 16) | (imm & 0x7FF);
        let xgkick = |is: u32| (0x40 << 25) | (is << 11) | (0x1B << 6) | 0x3C;
        // ISW.x vi2, 0(vi1).
        let isw_x = (0x05 << 25) | (1 << 24) | (2 << 16) | (1 << 11);
        let prog = [
            (NOP, iaddiu(1, 0x10)),
            (NOP, isubiu(2, 0x7FFF)),
            (NOP | E, xgkick(1)),
            (NOP, isw_x),
        ];
        let mut vu = Vu::new(1);
        for (k, (u, l)) in prog.iter().enumerate() {
            vu.micro[k * 8..k * 8 + 4].copy_from_slice(&l.to_le_bytes());
            vu.micro[k * 8 + 4..k * 8 + 8].copy_from_slice(&u.to_le_bytes());
        }
        // 1 loop, no EOP yet, A+D: TRXPOS 5; then 1 loop, EOP: TRXPOS 0x1234.
        let tag = [1, 1 << 28, 0xE, 0];
        let packets = [
            tag,
            [5, 0, 0x51, 0],
            [1 | (1 << 15), 1 << 28, 0xE, 0],
            [0x1234, 0, 0x51, 0],
        ];
        for (k, q) in packets.into_iter().enumerate() {
            vu.write_q(0x10 + k as u32, q, 0xF);
        }
        let mut gif = Gif::default();
        let mut gs = Gs::default();
        vu.run(0, &mut gif, &mut gs);
        assert_eq!(vu.read_q(0x10)[0], 0x8001);
        assert_eq!(gs.regs[0x51], 5);
    }

    /// MAXi and MINI keep the operands' bits, denormals included:
    /// programs load small integers (a GIF tag's NLOOP) with MAXi from the
    /// I register, and the tag must not lose them.
    #[test]
    fn max_and_mini_keep_the_bits() {
        // I = 3 (lower word, I bit), then MAXi.x vf1, vf0; MINI.y vf2, vf3,
        // vf4 (-1.0 against a negative denormal: -1.0); MAX.z vf5, vf6, vf7
        // (-0 against +0: a tie, the second).
        let maxi = (0x8 << 21) | (1 << 6) | 0x1D;
        let mini = (0x4 << 21) | (4 << 16) | (3 << 11) | (2 << 6) | 0x2F;
        let max = (0x2 << 21) | (7 << 16) | (6 << 11) | (5 << 6) | 0x2B;
        let vu = run(
            &[
                (NOP | 1 << 31, 3),
                (maxi, LNOP),
                (mini, LNOP),
                (max | E, LNOP),
                (NOP, LNOP),
            ],
            |vu| {
                vu.vf[3][1] = (-1.0f32).to_bits();
                vu.vf[4][1] = 0x8000_0005;
                vu.vf[6][2] = 0x8000_0000;
                vu.vf[7][2] = 0;
            },
        );
        assert_eq!(vu.vf[1][0], 3);
        assert_eq!(vu.vf[2][1], (-1.0f32).to_bits());
        assert_eq!(vu.vf[5][2], 0);
    }

    #[test]
    fn upper_ops_and_end_bit() {
        // ADD.xyzw vf3, vf1, vf2; MULx.xyzw vf4, vf1, vf2x (E bit), then a
        // NOP in the delay slot.
        let add = (0xF << 21) | (2 << 16) | (1 << 11) | (3 << 6) | 0x28;
        let mulx = (0xF << 21) | (2 << 16) | (1 << 11) | (4 << 6) | 0x18 | E;
        let vu = run(&[(add, LNOP), (mulx, LNOP), (NOP, LNOP), (NOP, LNOP)], |vu| {
            vu.vf[1] = f([1.0, 2.0, 3.0, 4.0]);
            vu.vf[2] = f([10.0, 20.0, 30.0, 40.0]);
        });
        assert_eq!(vu.vf[3], f([11.0, 22.0, 33.0, 44.0]));
        assert_eq!(vu.vf[4], f([10.0, 20.0, 30.0, 40.0]));
        assert_eq!(vu.steps, 3);
    }

    /// A result ready long ago stays ready: 2^31 cycles on, the cycle
    /// count wrapped, the pair reading it does not stall (`run_here`).
    #[test]
    fn results_ready_long_ago_stay_ready() {
        // ADD.xyzw vf3, vf1, vf2 (E bit), then a NOP in the delay slot.
        let add = (0xF << 21) | (2 << 16) | (1 << 11) | (3 << 6) | 0x28 | E;
        let mut vu = run(&[(add, LNOP), (NOP, LNOP)], |vu| {
            vu.cycle = 1000;
            vu.vf_ready[1] = 1004;
            vu.vf_mask[1] = 0xF;
        });
        // Pending then: the pair waited for it.
        assert_eq!(vu.cycle, 1000 + 4 + 2);
        let (mut gif, mut gs) = (Gif::default(), Gs::default());
        for _ in 0..3 {
            // Other programs ran meanwhile: 2^30 cycles, then as many again.
            vu.cycle = vu.cycle.wrapping_add((1 << 30) + 7);
            let before = vu.cycle;
            vu.run(0, &mut gif, &mut gs);
            assert_eq!(vu.cycle.wrapping_sub(before), 2);
        }
    }

    #[test]
    fn lower_reads_before_upper_writes() {
        // ADD vf1, vf1, vf1 with SQ vf1 to 0 in the same pair.
        let add = (0xF << 21) | (1 << 16) | (1 << 11) | (1 << 6) | 0x28 | E;
        let sq = (0x01 << 25) | (0xF << 21) | (1 << 11);
        let vu = run(&[(add, sq), (NOP, LNOP)], |vu| vu.vf[1] = f([1.0; 4]));
        assert_eq!(vu.read_q(0), f([1.0; 4]));
        assert_eq!(vu.vf[1], f([2.0; 4]));
    }

    /// FSAND gives the status flag's bits under its mask, not 1 or 0 (VU
    /// manual; PCSX2 alike): Midnight Club 3's garage ORs FSAND's sign bit
    /// (2) into each vertex's word to sort front and back faces, and with
    /// 1 there half its triangles went to the wrong pass.
    #[test]
    fn fsand_gives_the_flags_under_its_mask() {
        // SUB.x vf3, vf1, vf2 (negative: S and its sticky SS), three NOPs
        // for the flag to land, then FSAND vi3, 0x82 and FSEQ vi4, 0x82.
        let sub = (0x8 << 21) | (2 << 16) | (1 << 11) | (3 << 6) | 0x2C;
        let fsand = (0x16 << 25) | (3 << 16) | 0x82;
        let fseq = (0x14 << 25) | (4 << 16) | 0x82;
        let vu = run(
            &[
                (sub, LNOP),
                (NOP, LNOP),
                (NOP, LNOP),
                (NOP, LNOP),
                (NOP, fsand),
                (NOP | E, fseq),
                (NOP, LNOP),
            ],
            |vu| {
                vu.vf[1] = f([1.0, 0.0, 0.0, 0.0]);
                vu.vf[2] = f([2.0, 0.0, 0.0, 0.0]);
            },
        );
        assert_eq!(vu.vi[3], 0x82);
        assert_eq!(vu.vi[4], 1);
    }

    /// Flags become visible four cycles after the instruction that set
    /// them, stalls counted (PCSX2's microVU): after a stall, sooner than
    /// four instructions.
    #[test]
    fn flags_are_visible_four_cycles_later() {
        // SUB.x vf3, vf1, vf2 (negative: S); ADD.x vf4, vf3, vf3 (reads
        // vf3: stalls three cycles); FSAND vi3, 0x2 two instructions after
        // the SUB, four cycles after it.
        let sub = (0x8 << 21) | (2 << 16) | (1 << 11) | (3 << 6) | 0x2C;
        let add = (0x8 << 21) | (3 << 16) | (3 << 11) | (4 << 6) | 0x28;
        let fsand = (0x16 << 25) | (3 << 16) | 0x2;
        let prog = |stall: bool| {
            vec![
                (sub, LNOP),
                (if stall { add } else { NOP }, LNOP),
                (NOP | E, fsand),
                (NOP, LNOP),
            ]
        };
        let setup = |vu: &mut Vu| {
            vu.vf[1] = f([1.0, 0.0, 0.0, 0.0]);
            vu.vf[2] = f([2.0, 0.0, 0.0, 0.0]);
        };
        assert_eq!(run(&prog(true), setup).vi[3], 0x2);
        // Without the stall, two cycles: not yet.
        assert_eq!(run(&prog(false), setup).vi[3], 0);
    }

    /// A BAL in a taken branch's delay slot takes that branch's target as
    /// its own delay slot, and returns past it: a loop calling a
    /// subroutine once a pass so (Tony Hawk's American Wasteland's clip
    /// test, once a vertex).
    #[test]
    fn a_call_in_a_delay_slot_returns_past_the_branchs_target() {
        let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
        let isubiu = |it: u32, is: u32, imm: u32| (0x09 << 25) | (it << 16) | (is << 11) | imm;
        let ibne = |it: u32, is: u32, off: i32| (0x29 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
        let bal = |it: u32, off: i32| (0x21 << 25) | (it << 16) | (off as u32 & 0x7FF);
        let jr = |is: u32| (0x24 << 25) | (is << 11);
        let prog = [
            (NOP, iaddiu(1, 0, 2)),
            // 1: the loop; its branch's delay slot calls 7.
            (NOP, isubiu(1, 1, 1)),
            (NOP, ibne(1, 0, -2)),
            (NOP, bal(15, 3)),
            (NOP, LNOP),
            (NOP | E, LNOP),
            (NOP, LNOP),
            // 7: the subroutine, counting its calls in vi2.
            (NOP, iaddiu(2, 2, 1)),
            (NOP, jr(15)),
            (NOP, LNOP),
        ];
        // Taken: 1 runs as the call's delay slot, the call returns to 2;
        // then not taken, the call returns to 5, past its own slot (4).
        let vu = run(&prog, |_| {});
        assert_eq!((vu.vi[2], vu.vi[15]), (2, 5));
    }

    /// An instruction reading a VF register an FMAC wrote less than four
    /// cycles before stalls, and Q's latency counts the stall: a MULQ four
    /// instructions after a DIV gets its Q when a stall came between
    /// (Tekken 5's glyphs: the old Q put their first vertex at the far
    /// plane).
    #[test]
    fn stalls_count_toward_q() {
        let div = (0x40 << 25) | (2 << 16) | (1 << 11) | ((0x38 >> 2) << 6) | 0x3C;
        let add = |fd: u32, fs: u32, ft: u32| (0xF << 21) | (ft << 16) | (fs << 11) | (fd << 6) | 0x28;
        let mulq = |fd: u32, fs: u32| (0xF << 21) | (fs << 11) | (fd << 6) | 0x1C;
        for (reads_vf3, want) in [(true, 0.5), (false, 2.0)] {
            // ADD vf5 = vf3 + vf3 (stalls three cycles), or vf4 + vf4.
            let second = if reads_vf3 { add(5, 3, 3) } else { add(5, 4, 4) };
            let vu = run(
                &[
                    (NOP, div),
                    (add(3, 4, 4), LNOP),
                    (second, LNOP),
                    (NOP, LNOP),
                    (mulq(6, 7) | E, LNOP),
                    (NOP, LNOP),
                ],
                |vu| {
                    vu.vf[1] = f([1.0; 4]);
                    vu.vf[2] = f([4.0; 4]);
                    vu.vf[7] = f([2.0; 4]);
                    vu.q = 1f32.to_bits();
                },
            );
            assert_eq!(vu.vf[6], f([want; 4]), "stall: {reads_vf3}");
        }
    }

    /// An EFU result lands in P after its latency, with no interlock: an
    /// MFP right after ERCPR reads the P before; after WAITP, the new one
    /// (the VU User's Manual's WAITP example).
    #[test]
    fn efu_results_land_in_p_later() {
        // ERCPR P, vf1x; MFP.xyzw vf6, P; WAITP; MFP.xyzw vf7, P.
        let ercpr = (0x40 << 25) | (1 << 11) | (0x1E << 6) | 0x3E;
        let mfp = |ft: u32| (0x40 << 25) | (0xF << 21) | (ft << 16) | (0x19 << 6) | 0x3C;
        let waitp = (0x40 << 25) | (0x1E << 6) | 0x3F;
        let vu = run(
            &[
                (NOP, ercpr),
                (NOP, mfp(6)),
                (NOP, waitp),
                (NOP | E, mfp(7)),
                (NOP, LNOP),
            ],
            |vu| {
                vu.vf[1] = f([4.0; 4]);
                vu.p = 1f32.to_bits();
            },
        );
        assert_eq!(vu.vf[6], f([1.0; 4]));
        assert_eq!(vu.vf[7], f([0.25; 4]));
    }

    /// In macro mode (the EE's COP2), a VMULQ right after a VDIV reads the
    /// division's result: the EE interlocks.
    #[test]
    fn macro_divisions_land_at_once() {
        let mut vu = Vu::new(0);
        vu.vf[1] = f([1.0; 4]);
        vu.vf[2] = f([4.0; 4]);
        vu.vf[7] = f([2.0; 4]);
        vu.q = 1f32.to_bits();
        // VDIV Q, vf1x, vf2x; VMULQ.xyzw vf6, vf7.
        let div = (2 << 16) | (1 << 11) | ((0x38 >> 2) << 6) | 0x3C;
        vu.special2(0x38, div, None);
        vu.macro_upper((0xF << 21) | (7 << 11) | (6 << 6) | 0x1C);
        assert_eq!(vu.vf[6], f([0.5; 4]));
    }

    /// WAITQ stalls its whole pair: the upper instruction beside it reads
    /// the Q it waited for (VU User's Manual, figure 3-9); so does one
    /// beside a division waiting for the one before.
    #[test]
    fn waitq_pair_reads_new_q() {
        let div = |fs: u32, ft: u32| (0x40 << 25) | (ft << 16) | (fs << 11) | ((0x38 >> 2) << 6) | 0x3C;
        let waitq = (0x40 << 25) | (0x3B & 3) | ((0x3B >> 2) << 6) | 0x3C;
        let addq = |fd: u32| (0xF << 21) | (fd << 6) | 0x20;
        let vu = run(
            &[
                (NOP, div(1, 2)),
                (addq(5), waitq),
                (NOP, div(2, 1)),
                (addq(6), div(1, 1)),
                (NOP | E, LNOP),
                (NOP, LNOP),
            ],
            |vu| {
                vu.vf[1] = f([1.0, 0.0, 0.0, 0.0]);
                vu.vf[2] = f([4.0, 0.0, 0.0, 0.0]);
            },
        );
        assert_eq!(f32::from_bits(vu.vf[5][0]), 0.25);
        assert_eq!(f32::from_bits(vu.vf[6][0]), 4.0);
    }

    #[test]
    fn integer_loop_and_division() {
        // vi1 = 3; loop: vi1 -= 1, vi2 += 2 until vi1 == 0; then DIV Q = 1/4.
        let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
        let isubiu = |it: u32, is: u32, imm: u32| (0x09 << 25) | (it << 16) | (is << 11) | imm;
        let ibne = |it: u32, is: u32, off: i32| (0x29 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
        // DIV Q, vf1x, vf2x.
        // DIV: special op 0x38, as 0x3C with 0x38 >> 2 in bits 6-10.
        let div = (0x40 << 25) | (2 << 16) | (1 << 11) | ((0x38 >> 2) << 6) | 0x3C;
        let waitq = (0x40 << 25) | (0x3B & 3) | ((0x3B >> 2) << 6) | 0x3C;
        let vu = run(
            &[
                (NOP, iaddiu(1, 0, 3)),
                (NOP, isubiu(1, 1, 1)),
                (NOP, iaddiu(2, 2, 2)),
                (NOP, ibne(1, 0, -3)),
                (NOP, LNOP),
                (NOP, div),
                (NOP | E, waitq),
                (NOP, LNOP),
            ],
            |vu| {
                vu.vf[1] = f([1.0, 0.0, 0.0, 0.0]);
                vu.vf[2] = f([4.0, 0.0, 0.0, 0.0]);
            },
        );
        assert_eq!(vu.vi[1], 0);
        assert_eq!(vu.vi[2], 6);
        assert_eq!(f32::from_bits(vu.q), 0.25);
    }

    /// VU0's program waiting for the EE in a loop of branches is left alone
    /// until a register it reads lets it go on, or its code changes.
    #[test]
    fn vu0_waits_for_the_ee() {
        let ibeq = |it: u32, is: u32, off: i32| (0x28 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
        let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
        const NOP: u32 = 0x2FF;
        const LNOP: u32 = 0x8000_033C;
        let prog = [
            // Until VI1 is not 0; then VI2 += 1, and again while VI3 is 0.
            (NOP, ibeq(0, 1, -1)),
            (NOP, LNOP),
            (NOP, iaddiu(2, 2, 1)),
            (NOP, iaddiu(1, 0, 0)),
            (NOP, ibeq(0, 3, -5)),
            (NOP, LNOP),
            (NOP | 1 << 30, LNOP),
            (NOP, LNOP),
        ];
        let (mut gif, mut gs) = (Gif::default(), Gs::default());
        let mut vu = Vu::new(0);
        for (k, (upper, lower)) in prog.into_iter().enumerate() {
            vu.micro[8 * k..8 * k + 4].copy_from_slice(&lower.to_le_bytes());
            vu.micro[8 * k + 4..8 * k + 8].copy_from_slice(&upper.to_le_bytes());
        }
        vu.run(0, &mut gif, &mut gs);
        assert!(vu.busy() && !vu.running());
        assert_eq!(vu.apart & 5, 4);
        let steps = vu.steps;
        vu.resume(256, &mut gif, &mut gs);
        // Registers it does not read, or read as before: still waiting.
        assert_eq!(vu.apart >> 5 & WAKES, 0);
        assert_eq!(vu.apart >> 1 & WAKES, WAKES);
        vu.set_control(5, 1);
        vu.set_control(1, 0);
        assert!(!vu.running());
        assert_eq!(vu.steps, steps);
        // Its flags written: its history has them at the next write.
        vu.set_control(18, 0x123);
        assert_eq!(vu.apart & 8, 8);
        vu.set_control(5, 1);
        assert_eq!((vu.apart & 8, vu.flag_history[0].clip), (0, 0x123));
        // A state loaded: worked out again.
        let mut other = Vu::new(0);
        (other.micro, other.pc, other.vi) = (vu.micro.clone(), vu.pc, vu.vi);
        other.set_paused(vu.paused);
        assert!(other.busy() && !other.running());
        // Let on: one turn, and it waits again.
        vu.set_control(1, 7);
        assert!(vu.running());
        assert_eq!(vu.apart & 5, 1);
        vu.resume(256, &mut gif, &mut gs);
        assert_eq!((vu.vi[1], vu.vi[2]), (0, 1));
        assert!(vu.busy() && !vu.running());
        // To its end.
        vu.set_control(3, 1);
        assert!(!vu.running(), "VI3 is not what it waits for");
        vu.set_control(1, 7);
        vu.resume(256, &mut gif, &mut gs);
        assert!(!vu.busy());
        assert_eq!(vu.vi[2], 2);
    }

    /// A conditional branch right after the instruction setting its
    /// register reads the value before it (the manual's one-instruction
    /// slot); after a flag check or an integer load, the new one. Vice City
    /// Stories' renderer ends its vertex loop on `LQI (vi2++)` then `IBNE
    /// vi1, vi2`; MX vs. ATV Untamed's tests a count on `ILW` then `IBGTZ`.
    #[test]
    fn a_branch_right_after_its_register_is_set_sees_the_old_value() {
        let iaddiu = |it: u32, is: u32, imm: u32| (0x08 << 25) | (it << 16) | (is << 11) | imm;
        let ibne = |it: u32, is: u32, off: i32| (0x29 << 25) | (it << 16) | (is << 11) | (off as u32 & 0x7FF);
        // FCOR vi1, 0xFFFFFF: vi1 = 1 (every clip bit set, with the mask).
        let fcor = (0x13 << 25) | 0xFF_FFFF;
        // vi2 = 7 when the branch to 4 is not taken.
        let prog = |set: u32, gap: bool| {
            let mut p = vec![(NOP, set)];
            if gap {
                p.push((NOP, LNOP));
            }
            p.extend([
                (NOP, ibne(1, 0, 2)),
                (NOP, LNOP),
                (NOP, iaddiu(2, 0, 7)),
                (NOP | E, LNOP),
                (NOP, LNOP),
            ]);
            p.extend([(NOP | E, LNOP), (NOP, LNOP)]);
            p
        };
        // Right after: vi1 still 0, not taken.
        let vu = run(&prog(iaddiu(1, 0, 1), false), |_| {});
        assert_eq!((vu.vi[1], vu.vi[2]), (1, 7));
        // An instruction between: taken.
        let vu = run(&prog(iaddiu(1, 0, 1), true), |_| {});
        assert_eq!((vu.vi[1], vu.vi[2]), (1, 0));
        // Right after a flag check: taken.
        let vu = run(&prog(fcor, false), |_| {});
        assert_eq!((vu.vi[1], vu.vi[2]), (1, 0));
        // Right after ILW.x vi1, 0(vi0) (loading 1): taken.
        let ilw = (0x04 << 25) | (8 << 21) | (1 << 16);
        let vu = run(&prog(ilw, false), |vu| vu.write_q(0, [1, 0, 0, 0], 0xF));
        assert_eq!((vu.vi[1], vu.vi[2]), (1, 0));
    }

    /// A branch stalling for an integer load it reads reads what the
    /// instruction just before it set, landed meanwhile: the Colin McRae
    /// rallies' `ILW vi1; IADDIU vi2, vi0, 3; IBEQ vi2, vi1`.
    #[test]
    fn a_branch_stalling_for_a_load_sees_the_new_value() {
        // ILW.x vi1, 0(vi0), loading 3; vi3 = 7 when the branch is not taken.
        let ilw = (0x04 << 25) | (8 << 21) | (1 << 16);
        let iaddiu = |it: u32, imm: u32| (0x08 << 25) | (it << 16) | imm;
        let ibeq = (0x28 << 25) | (2 << 16) | (1 << 11) | 2;
        for gap in 0..4 {
            let mut p = vec![(NOP, ilw)];
            p.extend(std::iter::repeat_n((NOP, LNOP), gap));
            p.extend([
                (NOP, iaddiu(2, 3)),
                (NOP, ibeq),
                (NOP, LNOP),
                (NOP, iaddiu(3, 7)),
                (NOP | E, LNOP),
                (NOP, LNOP),
            ]);
            let vu = run(&p, |vu| vu.write_q(0, [3, 0, 0, 0], 0xF));
            // Loaded four cycles before, or more: no stall, vi2 still 0.
            let expected = if gap < 2 { 0 } else { 7 };
            assert_eq!((vu.vi[1], vu.vi[2], vu.vi[3]), (3, 3, expected), "{gap} between");
        }
    }
}
