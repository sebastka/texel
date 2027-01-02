//! COP1: the R5900's FPU. Single precision only, and not IEEE 754: there
//! are no infinities, NaNs or denormals. Values with the largest exponent
//! are ordinary (huge) numbers, results round toward zero, those that
//! overflow saturate at ±max (0x7FFFFFFF), and denormal results are
//! flushed to zero. Here, f64 arithmetic (exact for one operation's
//! inputs), its result cut to the PS2's (ps2autotests' cpu/ee_fpu).

use super::{Ee, sext32};

/// FCR0: implementation and revision.
const FCR0: u32 = 0x2E30;
/// FCR31: the condition bit.
pub const C: u32 = 1 << 23;
/// FCR31's flags, and their sticky copies: invalid (I), divide by zero
/// (D), overflow (O), underflow (U, never set: ps2autotests' fcr).
pub const I: u32 = 1 << 17;
pub const D: u32 = 1 << 16;
pub const O: u32 = 1 << 15;
pub const U: u32 = 1 << 14;
pub const SI: u32 = 1 << 6;
pub const SD: u32 = 1 << 5;
pub const SO: u32 = 1 << 4;
/// FCR31's bits that always read 1, and those written.
pub const FCR31_ONES: u32 = 0x0100_0001;
pub const FCR31_WRITTEN: u32 = 0x0083_C078;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Fpu {
    pub fpr: [u32; 32],
    pub acc: u32,
    pub fcr31: u32,
}

/// A PS2 float as an f64 (which holds every one exactly): the largest
/// exponent is an ordinary one, denormals are zero.
pub fn to_f64(bits: u32) -> f64 {
    let sign = u64::from(bits >> 31) << 63;
    let exp = (bits >> 23) & 0xFF;
    if exp == 0 {
        return f64::from_bits(sign);
    }
    let mant = u64::from(bits & 0x7F_FFFF);
    f64::from_bits(sign | (u64::from(exp) + 1023 - 127) << 52 | mant << 29)
}

/// An f64 result as the PS2 has it: rounded toward zero (its mantissa cut
/// to 23 bits), beyond the largest exponent ±max (0x7FFFFFFF), below the
/// smallest ±0.
pub fn from_f64(v: f64) -> u32 {
    let bits = v.to_bits();
    let sign = ((bits >> 63) as u32) << 31;
    let exp = ((bits >> 52) & 0x7FF) as i64;
    if exp == 0x7FF {
        // Only from ±max inputs divided or square-rooted strangely: ±max.
        return sign | 0x7FFF_FFFF;
    }
    let e = exp - 1023 + 127;
    if exp == 0 || e < 1 {
        sign
    } else if e > 255 {
        sign | 0x7FFF_FFFF
    } else {
        sign | (e as u32) << 23 | ((bits >> 29) & 0x7F_FFFF) as u32
    }
}

/// `to_f64(from_f64(v))`: an f64 cut to the PS2's precision and range.
/// Within the range only the mantissa's low 29 bits go.
#[inline]
pub fn cut(v: f64) -> f64 {
    let bits = v.to_bits();
    if (897..=1151).contains(&((bits >> 52) & 0x7FF)) {
        f64::from_bits(bits & !0x1FFF_FFFF)
    } else {
        to_f64(from_f64(v))
    }
}

/// An f64 rounded to the PS2's precision, to nearest (ties to even): DIV,
/// SQRT and RSQRT round so, the rest toward zero (`from_f64` then cuts
/// what is left).
pub fn nearest(v: f64) -> f64 {
    let bits = v.to_bits();
    f64::from_bits(bits + 0x0FFF_FFFF + ((bits >> 29) & 1))
}

/// The product of two PS2 floats as the multiplier gives it to be rounded,
/// in an f64 (which holds it exactly): the exact one, but a few in a
/// thousand 2^15 units of its 48-bit mantissa lower (`multiplier_low`),
/// one unit lower once cut, depending on the operands' order
/// (ps2autotests' muldiv: 1.0 × 0x3FFFFFFF is 0x3FFFFFFE, 0x3FFFFFFF ×
/// 1.0 is 0x3FFFFFFF).
pub fn product(a: u32, b: u32) -> f64 {
    let p = to_f64(a) * to_f64(b);
    let (ma, mb) = (a & 0x7F_FFFF | 0x80_0000, b & 0x7F_FFFF | 0x80_0000);
    let exact = u64::from(ma) * u64::from(mb);
    // Only there can 2^15 less change the mantissa kept (bits 23 up).
    if exact & 0x7F_8000 != 0 || p == 0.0 || !multiplier_low(ma, mb, exact) {
        return p;
    }
    // 2^15 units: a unit being 2^-23 of each operand's.
    let exponents = ((a >> 23 & 0xFF) + (b >> 23 & 0xFF)) as i32;
    p - p.signum() * 2f64.powi(exponents - 254 - 46 + 15)
}

/// Whether the multiplier's 48-bit product of the mantissas `a` and `b`
/// (their hidden bits set) is 2^15 below the exact one, `exact`. Its bits
/// from 16 up are exact; its bit 15 comes from a carry-save tree that
/// leaves out some low bits, and may lack a carry. The tree, as the
/// research behind PCSX2's soft-float work has it (its pull request
/// 12001, not merged): radix-4 Booth
/// partial products of `a`, one per digit of `b` (bits 2k+1, 2k, 2k-1),
/// negatives one's-complemented from their weight up with a +1 apart; the
/// first eight (the others lie above bit 15) in four rounds of 3:2 adders,
/// with the low bits of the fifth and sixth partly left out; then the low
/// 15 bits of both halves dropped before they are added.
fn multiplier_low(a: u32, b: u32, exact: u64) -> bool {
    let digit = |k: u32| -> (u32, u32) {
        let window = (b << 1) >> (2 * k) & 7;
        let magnitude = match window {
            1 | 2 | 5 | 6 => a << (2 * k),
            3 | 4 => a << (2 * k + 1),
            _ => return (0, 0),
        };
        if window >= 4 {
            (magnitude ^ (u32::MAX << (2 * k)), 1 << (2 * k))
        } else {
            (magnitude, 0)
        }
    };
    let csa = |x: u32, y: u32, z: u32| (x ^ y ^ z, ((x & y) | (x & z) | (y & z)) << 1);
    let [p0, p1, p2, p3, p4, p5, p6, p7] = std::array::from_fn::<_, 8, _>(|k| digit(k as u32));
    let (s0, c0) = csa(p1.0, p2.0, p3.0);
    let (s1, mut c1) = csa(p4.0 & !0x7FF, p5.0 & !0xFFF, p6.0);
    // The bits the fifth and sixth leave out go in elsewhere.
    c1 |= p6.1 | (p5.0 & 0x800);
    let p7_in = p7.0 | ((p5.0 & 0x400) + p5.1);
    let (s2, c2) = csa(p0.0, s0, c0);
    let (s3, c3) = csa(p7_in, s1, c1);
    let (s4, c4) = csa(c2, s3, c3);
    let (s5, c5) = csa(s2, s4, c4);
    let tree = (s5 & !0x7FFF).wrapping_add(c5.wrapping_add(p7.1) & !0x7FFF);
    (tree ^ exact as u32) & 0x8000 != 0
}

/// The divider's and the square root's next quotient digit (-1, 0 or 1),
/// from an estimate of the remainder held in carry-save form (`sum` and
/// `carry`): their halves added above bit 24 (the binary point between bits
/// 24 and 25), the sum's bits below or'ed in. Digit 1 from a quarter up,
/// -1 below minus a half. Without branches: the digits follow no pattern
/// a processor could predict (a division took 82 ns with them, D186).
#[inline(always)]
fn srt_digit(sum: u32, carry: u32) -> i32 {
    const LOW: u32 = (1 << 24) - 1;
    let estimate = ((sum & !LOW).wrapping_add(carry) | (sum & LOW)) as i32;
    i32::from(estimate >= 1 << 23) - i32::from(estimate < -(1 << 24))
}

/// 25 steps of the divider's or the square root's radix-2 SRT recurrence
/// from the remainder `start`: each step subtracts `subtrahend(quotient,
/// step, digit)` times the digit chosen at the step before, through a
/// carry-save adder (a subtraction as the operand's complement and a carry
/// in), and doubles the remainder. No final correction: the quotient is
/// the console's to a unit of its 25th bit, which then decides the 24th
/// whichever way (neither rounded to nearest nor cut). Each step picks
/// with masks, not branches (see `srt_digit`).
#[inline(always)]
fn srt(start: u32, mut subtrahend: impl FnMut(u32, u32, i32) -> (u32, u32)) -> u32 {
    let (mut sum, mut carry, mut quotient, mut digit) = (start, 0u32, 0u32, 1);
    for step in 0..25 {
        let (q, operand) = subtrahend(quotient, step, digit);
        quotient = q;
        // All ones when the digit is 1; when it is not 0.
        let one = 0u32.wrapping_sub(u32::from(digit == 1));
        let some = 0u32.wrapping_sub(u32::from(digit != 0));
        let add = (operand ^ one) & some;
        carry = carry.wrapping_add(one & 1);
        let (s, c) = (sum ^ carry ^ add, ((sum & carry) | ((sum ^ carry) & add)) << 1);
        // A digit 0 chose the next from the remainder before this step's add.
        digit = srt_digit((s & some) | (sum & !some), (c & some) | (carry & !some));
        (sum, carry) = (s << 1, c << 1);
    }
    quotient
}

/// `a` / `b` as the divider gives it (ps2autotests' muldiv and sqrt match):
/// ±max dividing by 0 (or a denormal), ±0 below the smallest number or
/// from a dividend 0; ±max beyond the largest.
pub fn divide(a: u32, b: u32) -> u32 {
    let k = slot::<DIVISIONS_CACHED>(a ^ b.rotate_left(7));
    DIVISIONS.with_borrow_mut(|c| {
        let e = &mut c[k];
        if (e.0, e.1) != (a, b) {
            *e = (a, b, srt_divide(a, b));
        }
        e.2
    })
}

/// Results computed before: the recurrence takes about 80 ns, and games
/// divide and take roots of the same values again and again (two thirds
/// of THPS4's divisions are in the last 4,096; Downhill Jam's, half there
/// and 84% in the last 65,536). Each entry: the operands and the result;
/// at first those of 0 / 0 and √0.
const DIVISIONS_CACHED: usize = 1 << 16;
const ROOTS_CACHED: usize = 1 << 12;
const INVERSE_ROOTS_CACHED: usize = 1 << 12;

thread_local! {
    static DIVISIONS: std::cell::RefCell<Box<[(u32, u32, u32)]>> =
        std::cell::RefCell::new(vec![(0, 0, 0x7FFF_FFFF); DIVISIONS_CACHED].into_boxed_slice());
    static ROOTS: std::cell::RefCell<Box<[(u32, u32)]>> =
        std::cell::RefCell::new(vec![(0, 0); ROOTS_CACHED].into_boxed_slice());
    static INVERSE_ROOTS: std::cell::RefCell<Box<[(u32, u32)]>> =
        std::cell::RefCell::new(vec![(0, 0x7FFF_FFFF); INVERSE_ROOTS_CACHED].into_boxed_slice());
}

/// Where `key` goes among `N` (a power of two) entries.
fn slot<const N: usize>(key: u32) -> usize {
    (key.wrapping_mul(0x9E37_79B9) >> (32 - N.trailing_zeros())) as usize
}

fn srt_divide(a: u32, b: u32) -> u32 {
    let sign = (a ^ b) & 0x8000_0000;
    let (ea, eb) = ((a >> 23 & 0xFF) as i32, (b >> 23 & 0xFF) as i32);
    if eb == 0 {
        return sign | 0x7FFF_FFFF;
    }
    if ea == 0 {
        return sign;
    }
    let divisor = (b & 0x7F_FFFF | 0x80_0000) << 2;
    let mut q = srt((a & 0x7F_FFFF | 0x80_0000) << 2, |q, _, d| {
        ((q << 1).wrapping_add(d as u32), divisor)
    });
    let mut e = ea - eb + 126;
    if q >= 1 << 24 {
        q >>= 1;
        e += 1;
    }
    match e {
        256.. => sign | 0x7FFF_FFFF,
        ..=0 => sign,
        _ => sign | (e as u32) << 23 | (q & 0x7F_FFFF),
    }
}

/// The square root of |`a`| as the square root unit gives it (+0 for 0 or
/// a denormal): the same recurrence as the divider's, each digit n at
/// step i subtracting n × (2q + n × 2^(24 - i)) from the remainder.
pub fn square_root(a: u32) -> u32 {
    ROOTS.with_borrow_mut(|c| {
        let e = &mut c[slot::<ROOTS_CACHED>(a)];
        if e.0 != a {
            *e = (a, srt_square_root(a));
        }
        e.1
    })
}

/// One over √|a|, each step by the unit, as VU1's EFU has it (From Russia
/// with Love asks for 14,000 a frame).
pub fn inverse_root(a: u32) -> u32 {
    INVERSE_ROOTS.with_borrow_mut(|c| {
        let e = &mut c[slot::<INVERSE_ROOTS_CACHED>(a)];
        if e.0 != a {
            *e = (a, srt_divide(0x3F80_0000, srt_square_root(a)));
        }
        e.1
    })
}

fn srt_square_root(a: u32) -> u32 {
    let e = a >> 23 & 0xFF;
    if e == 0 {
        return 0;
    }
    // The mantissa, doubled when the exponent (less its bias) is odd.
    let m = (a & 0x7F_FFFF | 0x80_0000) << if a & 0x80_0000 == 0 { 2 } else { 1 };
    let q = srt(m, |q, i, d| {
        let adjust = q.wrapping_add((d << (24 - i)) as u32);
        (q.wrapping_add((d << (25 - i)) as u32), adjust)
    });
    ((e + 127) >> 1) << 23 | (q >> 2 & 0x7F_FFFF)
}

/// The games whose FPU must multiply and divide as the console's units do
/// (`Ee::exact_fpu`), by the executable SYSTEM.CNF boots: those PCSX2's
/// database gives another rounding mode for the EE or its FPU multiply or
/// negative divide fixes (its stand-ins for these units), sorted.
const EXACT_UNITS: [&str; 221] = [
    "GUST_000.09",
    "PBPX_955.16",
    "PCPX_963.10",
    "SCAJ_200.15",
    "SCAJ_200.78",
    "SCAJ_200.90",
    "SCAJ_201.29",
    "SCAJ_201.46",
    "SCAJ_201.82",
    "SCAJ_201.93",
    "SCAJ_201.96",
    "SCAJ_250.37",
    "SCAJ_300.05",
    "SCAJ_300.06",
    "SCAJ_300.07",
    "SCAJ_300.08",
    "SCCS_400.16",
    "SCED_505.20",
    "SCED_506.42",
    "SCED_510.75",
    "SCED_514.84",
    "SCED_528.69",
    "SCED_528.80",
    "SCED_529.45",
    "SCED_539.62",
    "SCES_501.39",
    "SCES_504.10",
    "SCES_504.90",
    "SCES_504.91",
    "SCES_504.92",
    "SCES_504.93",
    "SCES_504.94",
    "SCES_511.35",
    "SCES_516.85",
    "SCES_523.89",
    "SCES_533.26",
    "SCKA_200.58",
    "SCKA_200.61",
    "SCKA_201.00",
    "SCKA_201.19",
    "SCPS_150.52",
    "SCPS_150.72",
    "SCPS_150.97",
    "SCPS_170.01",
    "SCPS_193.20",
    "SCPS_193.35",
    "SCUS_971.42",
    "SCUS_972.25",
    "SCUS_972.40",
    "SCUS_973.67",
    "SCUS_974.09",
    "SCUS_974.72",
    "SCUS_975.05",
    "SLAJ_250.37",
    "SLED_520.31",
    "SLES_500.30",
    "SLES_500.44",
    "SLES_500.51",
    "SLES_504.24",
    "SLES_505.45",
    "SLES_506.53",
    "SLES_507.71",
    "SLES_507.72",
    "SLES_508.15",
    "SLES_508.97",
    "SLES_515.79",
    "SLES_519.17",
    "SLES_524.80",
    "SLES_524.86",
    "SLES_525.10",
    "SLES_525.73",
    "SLES_528.72",
    "SLES_529.17",
    "SLES_529.18",
    "SLES_530.37",
    "SLES_530.38",
    "SLES_533.63",
    "SLES_534.02",
    "SLES_534.11",
    "SLES_536.16",
    "SLES_536.17",
    "SLES_536.18",
    "SLES_536.36",
    "SLES_537.47",
    "SLES_541.38",
    "SLES_541.86",
    "SLES_543.08",
    "SLES_543.35",
    "SLES_544.30",
    "SLES_544.31",
    "SLES_547.23",
    "SLES_547.24",
    "SLES_548.92",
    "SLES_554.43",
    "SLES_554.44",
    "SLES_555.79",
    "SLKA_150.18",
    "SLKA_250.76",
    "SLKA_251.59",
    "SLKA_251.60",
    "SLKA_251.65",
    "SLKA_251.71",
    "SLKA_251.89",
    "SLKA_252.14",
    "SLKA_252.16",
    "SLKA_252.27",
    "SLKA_252.65",
    "SLKA_252.90",
    "SLKA_253.14",
    "SLKA_253.85",
    "SLKA_254.02",
    "SLKA_290.17",
    "SLPM_551.08",
    "SLPM_601.49",
    "SLPM_602.51",
    "SLPM_602.55",
    "SLPM_602.66",
    "SLPM_620.62",
    "SLPM_622.56",
    "SLPM_624.83",
    "SLPM_650.12",
    "SLPM_650.50",
    "SLPM_651.04",
    "SLPM_651.15",
    "SLPM_651.60",
    "SLPM_652.22",
    "SLPM_652.41",
    "SLPM_652.42",
    "SLPM_652.59",
    "SLPM_654.62",
    "SLPM_655.51",
    "SLPM_656.47",
    "SLPM_657.52",
    "SLPM_658.80",
    "SLPM_659.09",
    "SLPM_659.72",
    "SLPM_659.75",
    "SLPM_659.90",
    "SLPM_660.31",
    "SLPM_661.24",
    "SLPM_661.60",
    "SLPM_663.34",
    "SLPM_664.73",
    "SLPM_666.63",
    "SLPM_666.77",
    "SLPM_666.81",
    "SLPM_667.48",
    "SLPM_669.94",
    "SLPM_675.04",
    "SLPM_675.08",
    "SLPM_675.13",
    "SLPM_675.19",
    "SLPM_742.05",
    "SLPM_742.42",
    "SLPM_742.43",
    "SLPM_742.44",
    "SLPM_744.06",
    "SLPS_200.25",
    "SLPS_250.01",
    "SLPS_250.29",
    "SLPS_250.50",
    "SLPS_250.52",
    "SLPS_250.78",
    "SLPS_250.88",
    "SLPS_250.99",
    "SLPS_253.29",
    "SLPS_254.57",
    "SLPS_255.69",
    "SLPS_256.83",
    "SLPS_257.15",
    "SLPS_257.18",
    "SLPS_258.19",
    "SLPS_258.23",
    "SLPS_258.41",
    "SLPS_258.42",
    "SLPS_259.61",
    "SLPS_725.01",
    "SLPS_732.05",
    "SLPS_732.63",
    "SLPS_732.69",
    "SLPS_734.10",
    "SLUS_200.15",
    "SLUS_200.24",
    "SLUS_200.95",
    "SLUS_201.38",
    "SLUS_201.52",
    "SLUS_201.97",
    "SLUS_202.94",
    "SLUS_203.12",
    "SLUS_203.26",
    "SLUS_204.19",
    "SLUS_205.15",
    "SLUS_207.48",
    "SLUS_207.63",
    "SLUS_208.67",
    "SLUS_209.11",
    "SLUS_209.18",
    "SLUS_209.57",
    "SLUS_209.61",
    "SLUS_209.64",
    "SLUS_210.07",
    "SLUS_210.96",
    "SLUS_211.06",
    "SLUS_211.42",
    "SLUS_211.72",
    "SLUS_211.83",
    "SLUS_211.94",
    "SLUS_212.53",
    "SLUS_212.60",
    "SLUS_213.44",
    "SLUS_213.61",
    "SLUS_215.52",
    "SLUS_216.17",
    "SLUS_216.31",
    "SLUS_217.35",
    "SLUS_217.88",
    "SLUS_219.02",
    "SLUS_280.45",
    "SLUS_280.61",
    "SLUS_290.82",
    "SLUS_291.88",
];

/// Whether the game booting `boot` gets the exact units (`EXACT_UNITS`).
pub fn exact_units_for(boot: &str) -> bool {
    EXACT_UNITS
        .binary_search(&crate::vu::boot_serial(boot).as_str())
        .is_ok()
}

/// Whether a result is beyond the largest exponent (FCR31's O).
pub fn overflows(v: f64) -> bool {
    v.abs() >= 2f64.powi(129)
}

/// A PS2 float's place in MAX's and MIN's order: by its bits, as a sign
/// and a magnitude, -0 below +0.
fn signed(bits: u32) -> i64 {
    if bits >> 31 == 1 {
        -i64::from(bits & 0x7FFF_FFFF) - 1
    } else {
        i64::from(bits)
    }
}

/// A PS2 float's place in its order: denormals and both zeros are zero,
/// the largest exponent ordinary.
fn order(bits: u32) -> i64 {
    if bits & 0x7F80_0000 == 0 {
        0
    } else if bits >> 31 == 1 {
        -i64::from(bits & 0x7FFF_FFFF)
    } else {
        i64::from(bits)
    }
}

impl Ee {
    pub(super) fn fpu_op(&mut self, i: u32, rs: u32, rt: u32, rd: u32, sa: u32) {
        let (ft, fs, fd) = (rt as usize, rd as usize, sa as usize);
        match rs {
            0x00 => self.set64(rt, sext32(self.fpu.fpr[fs])),
            0x02 => {
                // FCR0 for the first 16, FCR31 for the rest.
                let v = if rd < 16 { FCR0 } else { self.fpu.fcr31 | FCR31_ONES };
                self.set64(rt, sext32(v));
            }
            0x04 => self.fpu.fpr[fs] = self.r32(rt),
            0x06 => {
                if rd >= 16 {
                    self.fpu.fcr31 = self.r32(rt) & FCR31_WRITTEN;
                }
            }
            0x08 => {
                let cond = self.fpu.fcr31 & C != 0;
                let taken = if rt & 1 == 0 { !cond } else { cond };
                let likely = rt & 2 != 0;
                self.cond_branch(taken, super::sext16(i as u16) as u32, likely);
                // BC1F and BC1T (not their likely forms) taken in a branch's
                // delay slot: their own delay slot is the next instruction
                // in memory, not the first branch's target (ps2autotests'
                // cpu/ee_fpu branchdelay).
                if taken && !likely && self.in_delay {
                    self.pc = self.after();
                }
            }
            0x10 => self.fpu_single(i & 0x3F, ft, fs, fd),
            0x14 => {
                if i & 0x3F == 0x20 {
                    // CVT.S.W: rounded toward zero too.
                    self.fpu.fpr[fd] = from_f64(f64::from(self.fpu.fpr[fs] as i32));
                } else {
                    self.unimplemented("COP1.W ?");
                }
            }
            _ => self.unimplemented("COP1 ?"),
        }
    }

    fn fpu_single(&mut self, funct: u32, ft: usize, fs: usize, fd: usize) {
        let exact = self.exact_fpu;
        let f = &mut self.fpu;
        let (sb, tb) = (f.fpr[fs], f.fpr[ft]);
        // Products as the multiplier gives them, or the exact ones.
        let product = |a: u32, b: u32| if exact { product(a, b) } else { to_f64(a) * to_f64(b) };
        let (s, t, accb) = (to_f64(sb), to_f64(tb), f.acc);
        // Addends as the adder takes them: one guard bit below the larger's
        // last, the rest of the smaller's dropped, as the VUs' (D181).
        let aligned = |a: u32, b: u32| {
            let (a, b) = crate::vu::align_bits(a, b);
            (to_f64(a), to_f64(b))
        };
        // Adds and multiplies: rounded toward zero, O (and SO) on
        // overflow, O and U cleared first.
        let arith = |fcr31: &mut u32, v: f64| {
            *fcr31 &= !(O | U);
            if overflows(v) {
                *fcr31 |= O | SO;
            }
            from_f64(v)
        };
        // MADD and the like: ACC ± the product (as the multiplier gives it
        // to the adder); a product beyond ±max is the result (negated for
        // MSUB).
        let madd = |fcr31: &mut u32, sub: bool| {
            let p = product(sb, tb);
            if overflows(p) {
                *fcr31 = (*fcr31 & !U) | O | SO;
                return from_f64(p) ^ if sub { 0x8000_0000 } else { 0 };
            }
            let (acc, p) = aligned(accb, from_f64(p));
            arith(fcr31, if sub { acc - p } else { acc + p })
        };
        let (sa, ta) = aligned(sb, tb);
        match funct {
            0x00 => f.fpr[fd] = arith(&mut f.fcr31, sa + ta),
            0x01 => f.fpr[fd] = arith(&mut f.fcr31, sa - ta),
            0x02 => f.fpr[fd] = arith(&mut f.fcr31, product(sb, tb)),
            // DIV (`divide`, else rounded to nearest); by zero, ±max with
            // the operands' signs, and D (I for 0/0).
            0x03 => {
                f.fcr31 &= !(I | D);
                if t == 0.0 {
                    f.fcr31 |= if s == 0.0 { I | SI } else { D | SD };
                }
                f.fpr[fd] = if exact || t == 0.0 {
                    divide(sb, tb)
                } else {
                    from_f64(nearest(s / t))
                };
            }
            // SQRT: of |ft| (`square_root`, else rounded to nearest); I if
            // ft < 0.
            0x04 => {
                f.fcr31 &= !(I | D);
                if t < 0.0 {
                    f.fcr31 |= I | SI;
                }
                f.fpr[fd] = if exact {
                    square_root(tb)
                } else {
                    from_f64(nearest(t.abs().sqrt()))
                };
            }
            0x05 => f.fpr[fd] = sb & 0x7FFF_FFFF,
            0x06 => f.fpr[fd] = sb,
            0x07 => f.fpr[fd] = sb ^ 0x8000_0000,
            // RSQRT: fs over sqrt(|ft|), both as SQRT and DIV compute them
            // (else the root rounded to nearest, the quotient toward zero:
            // closer to the console's than to nearest); by zero, ±max with
            // fs's sign and D; I if ft < 0.
            0x16 => {
                f.fcr31 &= !(I | D);
                if t < 0.0 {
                    f.fcr31 |= I | SI;
                }
                let r = if exact {
                    square_root(tb)
                } else {
                    from_f64(nearest(t.abs().sqrt()))
                };
                if r == 0 {
                    f.fcr31 |= D | SD;
                }
                f.fpr[fd] = if exact || r == 0 {
                    divide(sb, r)
                } else {
                    from_f64(s / to_f64(r))
                };
            }
            0x18 => f.acc = arith(&mut f.fcr31, sa + ta),
            0x19 => f.acc = arith(&mut f.fcr31, sa - ta),
            0x1A => f.acc = arith(&mut f.fcr31, product(sb, tb)),
            0x1C => f.fpr[fd] = madd(&mut f.fcr31, false),
            0x1D => f.fpr[fd] = madd(&mut f.fcr31, true),
            0x1E => f.acc = madd(&mut f.fcr31, false),
            0x1F => f.acc = madd(&mut f.fcr31, true),
            0x24 => {
                // CVT.W.S: truncates, saturating.
                let v = s.trunc();
                f.fpr[fd] = if v >= 2_147_483_648.0 {
                    i32::MAX as u32
                } else if v < -2_147_483_648.0 {
                    i32::MIN as u32
                } else {
                    v as i32 as u32
                };
            }
            // MAX, MIN: as signed numbers, -0 below +0.
            0x28 => f.fpr[fd] = if signed(sb) >= signed(tb) { sb } else { tb },
            0x29 => f.fpr[fd] = if signed(sb) <= signed(tb) { sb } else { tb },
            0x30 => f.fcr31 &= !C,
            0x32 | 0x34 | 0x36 => {
                let (a, b) = (order(sb), order(tb));
                let cond = match funct {
                    0x32 => a == b,
                    0x34 => a < b,
                    _ => a <= b,
                };
                f.fcr31 = (f.fcr31 & !C) | if cond { C } else { 0 };
            }
            _ => self.unimplemented("COP1.S ?"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_is_the_round_trip() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..200_000 {
            let r = next();
            // Every exponent, the edges of the PS2's range most of all.
            let exp = match r % 4 {
                0 => (r >> 8) & 0x7FF,
                _ => 894 + (r >> 8) % 8 + 254 * ((r >> 16) & 1),
            };
            let v = f64::from_bits((r & (1 << 63)) | exp << 52 | (next() & 0xF_FFFF_FFFF_FFFF));
            assert_eq!(cut(v).to_bits(), to_f64(from_f64(v)).to_bits(), "{:#x}", v.to_bits());
        }
    }

    /// The multiplier's products, as ps2autotests' muldiv has the console's:
    /// a unit low for some operands in one order only.
    #[test]
    fn products_as_the_multiplier_gives_them() {
        let (one, most, max) = (0x3F80_0000, 0x3FFF_FFFF, 0x7FFF_FFFF);
        for (a, b, ps2) in [
            (most, one, 0x3FFF_FFFF),
            (one, most, 0x3FFF_FFFE),
            (most, most, 0x407F_FFFE),
            (one, max, 0x7FFF_FFFE),
            (max, one, 0x7FFF_FFFF),
            (one, 0xFFFF_FFFF, 0xFFFF_FFFE),
            (0x4040_0000, 0x4040_0000, 0x4110_0000),
            (0x0000_1337, one, 0),
        ] {
            assert_eq!(from_f64(product(a, b)), ps2, "{a:#x} × {b:#x}");
        }
    }

    /// The multiplier gives the exact product of 0 and of an `ft` whose
    /// mantissa ends with 16 zeros: compiled code counts on it.
    #[test]
    fn round_products_are_exact() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for k in 0..2_000_000u32 {
            seed = seed
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            let (a, b) = ((seed >> 32) as u32, seed as u32 & 0xFFFF_0000);
            // Products with the bits that matter zero, too.
            let a = if k % 2 == 0 { a } else { a & 0xFF80_FFFF };
            assert_eq!(
                product(a, b).to_bits(),
                (to_f64(a) * to_f64(b)).to_bits(),
                "{a:#x} × {b:#x}"
            );
            let zero = a & 0x807F_FFFF;
            assert_eq!(product(zero, a), 0.0);
        }
    }

    /// DIV, SQRT and RSQRT as the console's divider and square root unit
    /// give them (ps2autotests' sqrt), neither rounded to nearest nor cut:
    /// 3 / sqrt(3) below the nearest, 1 / sqrt(25) above the cut.
    #[test]
    fn divider_and_square_root() {
        let mut ee = crate::ee::Ee::new();
        // RSQRT.S f3, f1, f2
        let rsqrt = (0x11 << 26) | (0x10 << 21) | (2 << 16) | (1 << 11) | (3 << 6) | 0x16;
        // Without the exact units, the quotient is cut.
        (ee.fpu.fpr[1], ee.fpu.fpr[2]) = (0x3F80_0000, 0x41C8_0000);
        ee.fpu_op(rsqrt, 0x10, 2, 1, 3);
        assert_eq!(ee.fpu.fpr[3], 0x3E4C_CCCC);
        ee.exact_fpu = true;
        for (s, t, ps2) in [
            (0x4040_0000, 0x4040_0000, 0x3FDD_B3D7),
            (0x7FFF_FFFF, 0x7FFF_FFFF, 0x5FB5_04F2),
            (0x3F80_0000, 0x41C8_0000, 0x3E4C_CCCD),
        ] {
            (ee.fpu.fpr[1], ee.fpu.fpr[2]) = (s, t);
            ee.fpu_op(rsqrt, 0x10, 2, 1, 3);
            assert_eq!(ee.fpu.fpr[3], ps2, "{s:#x} / sqrt({t:#x})");
        }
        assert_eq!(divide(0x3F80_0000, 0x4040_0000), 0x3EAA_AAAB);
        assert_eq!(divide(0x4040_0000, 0x3F80_0000), 0x4040_0000);
        assert_eq!(divide(0xBF80_0000, 0x0000_0000), 0xFFFF_FFFF);
        assert_eq!(square_root(0x4080_0000), 0x4000_0000);
        assert_eq!(square_root(0xC080_0000), 0x4000_0000);
    }
}
