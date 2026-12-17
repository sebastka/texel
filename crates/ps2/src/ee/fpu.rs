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
        let f = &mut self.fpu;
        let (sb, tb) = (f.fpr[fs], f.fpr[ft]);
        let (s, t, acc) = (to_f64(sb), to_f64(tb), to_f64(f.acc));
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
            let p = s * t;
            if overflows(p) {
                *fcr31 = (*fcr31 & !U) | O | SO;
                return from_f64(p) ^ if sub { 0x8000_0000 } else { 0 };
            }
            let p = cut(p);
            arith(fcr31, if sub { acc - p } else { acc + p })
        };
        match funct {
            0x00 => f.fpr[fd] = arith(&mut f.fcr31, s + t),
            0x01 => f.fpr[fd] = arith(&mut f.fcr31, s - t),
            0x02 => f.fpr[fd] = arith(&mut f.fcr31, s * t),
            // DIV: rounded to nearest; by zero, ±max with the operands'
            // signs, and D (I for 0/0).
            0x03 => {
                f.fcr31 &= !(I | D);
                f.fpr[fd] = if t == 0.0 {
                    f.fcr31 |= if s == 0.0 { I | SI } else { D | SD };
                    ((sb ^ tb) & 0x8000_0000) | 0x7FFF_FFFF
                } else {
                    from_f64(nearest(s / t))
                };
            }
            // SQRT: of |ft|, rounded to nearest; I if ft < 0.
            0x04 => {
                f.fcr31 &= !(I | D);
                if t < 0.0 {
                    f.fcr31 |= I | SI;
                }
                f.fpr[fd] = from_f64(nearest(t.abs().sqrt()));
            }
            0x05 => f.fpr[fd] = sb & 0x7FFF_FFFF,
            0x06 => f.fpr[fd] = sb,
            0x07 => f.fpr[fd] = sb ^ 0x8000_0000,
            // RSQRT: fs over sqrt(|ft|) (rounded to nearest), rounded to
            // nearest; by zero, ±max with fs's sign and D; I if ft < 0.
            0x16 => {
                f.fcr31 &= !(I | D);
                if t < 0.0 {
                    f.fcr31 |= I | SI;
                }
                let r = cut(nearest(t.abs().sqrt()));
                f.fpr[fd] = if r == 0.0 {
                    f.fcr31 |= D | SD;
                    (sb & 0x8000_0000) | 0x7FFF_FFFF
                } else {
                    from_f64(nearest(s / r))
                };
            }
            0x18 => f.acc = arith(&mut f.fcr31, s + t),
            0x19 => f.acc = arith(&mut f.fcr31, s - t),
            0x1A => f.acc = arith(&mut f.fcr31, s * t),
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
}
