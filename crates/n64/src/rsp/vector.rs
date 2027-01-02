//! The RSP's vector unit: eight lanes of 16 bits, an accumulator of 48 bits
//! each, and the flags comparisons leave. Lanes are kept as the host's
//! numbers; flags as whole lanes (all ones or none), which is what compiled
//! code works with too.

use std::sync::OnceLock;

pub type V = [u16; 8];

/// Of a 48-bit accumulator: its parts, for eight lanes.
pub const HIGH: usize = 0;
pub const MIDDLE: usize = 1;
pub const LOW: usize = 2;

/// Flags, by lane.
pub const CARRY: usize = 0;
pub const NOT_EQUAL: usize = 1;
pub const LESS: usize = 2;
pub const GREATER: usize = 3;
pub const EXTENSION: usize = 4;

/// Which lane of the second operand each lane takes, by the instruction's
/// element.
pub const ELEMENTS: [[u8; 8]; 16] = [
    [0, 1, 2, 3, 4, 5, 6, 7],
    [0, 1, 2, 3, 4, 5, 6, 7],
    [0, 0, 2, 2, 4, 4, 6, 6],
    [1, 1, 3, 3, 5, 5, 7, 7],
    [0, 0, 0, 0, 4, 4, 4, 4],
    [1, 1, 1, 1, 5, 5, 5, 5],
    [2, 2, 2, 2, 6, 6, 6, 6],
    [3, 3, 3, 3, 7, 7, 7, 7],
    [0; 8],
    [1; 8],
    [2; 8],
    [3; 8],
    [4; 8],
    [5; 8],
    [6; 8],
    [7; 8],
];

pub fn spread(v: &V, e: usize) -> V {
    ELEMENTS[e & 15].map(|k| v[usize::from(k)])
}

/// The two tables the divider starts from: of reciprocals, and of inverse
/// square roots. Both follow from what they stand for.
pub fn tables() -> &'static [[u16; 512]; 2] {
    static TABLES: OnceLock<[[u16; 512]; 2]> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut all = [[0u16; 512]; 2];
        all[0][0] = 0xFFFF;
        for k in 1..512u64 {
            all[0][k as usize] = (((1u64 << 34) / (k + 512) + 1) >> 8) as u16;
        }
        for k in 0..512u64 {
            let a = (k + 512) >> (k & 1);
            // (The largest whose square times `a` stays under.)
            let mut b = 1u64 << 17;
            while a * (b + 1) * (b + 1) < 1 << 44 {
                b += 1;
            }
            all[1][k as usize] = (b >> 1) as u16;
        }
        all
    })
}

/// 1/x, or 1/sqrt(x), as the divider has it.
pub fn divide(input: u32, root: bool) -> u32 {
    let input = input as i32;
    let sign = input >> 31;
    let mut data = input ^ sign;
    if input > -32_768 {
        data = data.wrapping_sub(sign);
    }
    if data == 0 {
        return 0x7FFF_FFFF;
    }
    if input == -32_768 {
        return 0xFFFF_0000;
    }
    let shift = (data as u32).leading_zeros();
    let index = ((data as u32) << shift & 0x7FC0_0000) >> 22;
    let [reciprocals, roots] = tables();
    let v = if root {
        let v = roots[(index & 0x1FE | shift & 1) as usize];
        (0x1_0000 | u32::from(v)) << 14 >> ((31 - shift) >> 1)
    } else {
        (0x1_0000 | u32::from(reciprocals[index as usize])) << 14 >> (31 - shift)
    };
    v ^ sign as u32
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Unit {
    pub r: [V; 32],
    pub acc: [V; 3],
    pub flags: [V; 5],
    /// The divider's: what is left to give, the upper half given, and
    /// whether it was.
    pub div_out: u32,
    pub div_in: u32,
    pub div_double: u32,
}

fn mask(on: bool) -> u16 {
    if on { 0xFFFF } else { 0 }
}

fn clamp(v: i64) -> u16 {
    v.clamp(-0x8000, 0x7FFF) as u16
}

impl Unit {
    fn acc(&self, k: usize) -> i64 {
        i64::from(self.acc[HIGH][k] as i16) << 32 | i64::from(self.acc[MIDDLE][k]) << 16 | i64::from(self.acc[LOW][k])
    }

    fn set_acc(&mut self, k: usize, v: i64) {
        self.acc[HIGH][k] = (v >> 32) as u16;
        self.acc[MIDDLE][k] = (v >> 16) as u16;
        self.acc[LOW][k] = v as u16;
    }

    pub fn byte(&self, r: usize, k: usize) -> u8 {
        (self.r[r][k >> 1 & 7] >> (8 * (k & 1 ^ 1))) as u8
    }

    pub fn set_byte(&mut self, r: usize, k: usize, v: u8) {
        let lane = &mut self.r[r][k >> 1 & 7];
        *lane = if k & 1 == 0 {
            *lane & 0xFF | u16::from(v) << 8
        } else {
            *lane & 0xFF00 | u16::from(v)
        };
    }

    /// A control register's bits: the lanes of two flags.
    pub fn control(&self, r: usize) -> u32 {
        let bits = |f: usize| (0..8).fold(0, |b, k| b | u32::from(self.flags[f][k] & 1) << k);
        let v = match r & 3 {
            0 => bits(CARRY) | bits(NOT_EQUAL) << 8,
            1 => bits(LESS) | bits(GREATER) << 8,
            _ => bits(EXTENSION),
        };
        v as i16 as u32
    }

    pub fn set_control(&mut self, r: usize, v: u32) {
        let lanes = |from: u32| std::array::from_fn(|k| mask(v >> (from as usize + k) & 1 != 0));
        match r & 3 {
            0 => (self.flags[CARRY], self.flags[NOT_EQUAL]) = (lanes(0), lanes(8)),
            1 => (self.flags[LESS], self.flags[GREATER]) = (lanes(0), lanes(8)),
            _ => self.flags[EXTENSION] = lanes(0),
        }
    }

    /// A multiplication: sets the accumulator or adds to it, by lane.
    fn multiply(&mut self, s: &V, t: &V, d: usize, op: u32) {
        let add = op & 8 != 0;
        let mut out = [0; 8];
        for k in 0..8 {
            let (su, tu) = (i64::from(s[k]), i64::from(t[k]));
            let (si, ti) = (i64::from(s[k] as i16), i64::from(t[k] as i16));
            let v = match op & 7 {
                0 | 1 => si * ti * 2 + if add { 0 } else { 0x8000 },
                4 => (su * tu) >> 16,
                5 => si * tu,
                6 => su * ti,
                _ => (si * ti) << 16,
            };
            let v = if add { self.acc(k) + v } else { v };
            self.set_acc(k, v);
            // (48 bits of it.)
            let v = self.acc(k);
            out[k] = match op {
                1 | 9 if v < 0 => 0,
                1 | 9 if v >> 16 > 0x7FFF => 0xFFFF,
                1 | 9 => (v >> 16) as u16,
                4 | 6 => v as u16,
                0xC | 0xE => match v >> 16 {
                    -0x8000..=0x7FFF => v as u16,
                    high if high < 0 => 0,
                    _ => 0xFFFF,
                },
                5 => (v >> 16) as u16,
                _ => clamp(v >> 16),
            };
        }
        self.r[d] = out;
    }

    /// What is simple by lane: the low accumulator and the result alike.
    fn lanes(&mut self, d: usize, f: impl Fn(usize) -> u16) {
        let v: V = std::array::from_fn(f);
        self.acc[LOW] = v;
        self.r[d] = v;
    }

    fn clear(&mut self, flags: &[usize]) {
        flags.iter().for_each(|f| self.flags[*f] = [0; 8]);
    }

    pub fn execute(&mut self, i: u32) {
        let e = (i >> 21 & 15) as usize;
        let (ti, si, d) = ((i >> 16 & 31) as usize, (i >> 11 & 31) as usize, (i >> 6 & 31) as usize);
        let s = self.r[si];
        let t = spread(&self.r[ti], e);
        let op = i & 0x3F;
        match op {
            0x00 | 0x01 | 0x04..=0x09 | 0x0C..=0x0F => self.multiply(&s, &t, d, op),
            0x02 | 0x0A => {
                for k in 0..8 {
                    let v = i64::from(t[k] as i16) << if si & 1 != 0 { 16 } else { 0 };
                    let acc = self.acc(k);
                    if (acc < 0) == (op == 0x0A) {
                        self.set_acc(k, acc + v);
                    }
                    self.r[d][k] = clamp(self.acc(k) >> 16);
                }
            }
            0x03 => {
                for k in 0..8 {
                    let v = i64::from(s[k] as i16) * i64::from(t[k] as i16);
                    let v = if v < 0 { v + 31 } else { v };
                    self.set_acc(k, v << 16);
                    self.r[d][k] = clamp(v >> 1) & !15;
                }
            }
            0x0B => {
                for k in 0..8 {
                    let low = self.acc[LOW][k];
                    let v = self.acc(k) >> 16;
                    let v = match v {
                        _ if v & 32 != 0 => v,
                        ..0 => v + 32,
                        32.. => v - 32,
                        _ => v,
                    };
                    self.set_acc(k, v << 16 | i64::from(low));
                    self.r[d][k] = clamp(v >> 1) & !15;
                }
            }
            0x10 | 0x11 => {
                for k in 0..8 {
                    let (a, b) = (i32::from(s[k] as i16), i32::from(t[k] as i16));
                    let carry = i32::from(self.flags[CARRY][k] & 1);
                    let v = if op == 0x10 { a + b + carry } else { a - b - carry };
                    self.acc[LOW][k] = v as u16;
                    self.r[d][k] = v.clamp(-0x8000, 0x7FFF) as u16;
                }
                self.clear(&[CARRY, NOT_EQUAL]);
            }
            0x13 => {
                for k in 0..8 {
                    let b = t[k];
                    let (low, v) = match (s[k] as i16).signum() {
                        -1 => (b.wrapping_neg(), if b == 0x8000 { 0x7FFF } else { b.wrapping_neg() }),
                        0 => (0, 0),
                        _ => (b, b),
                    };
                    self.acc[LOW][k] = low;
                    self.r[d][k] = v;
                }
            }
            0x14 => {
                let carry = std::array::from_fn(|k| mask(s[k].checked_add(t[k]).is_none()));
                self.lanes(d, |k| s[k].wrapping_add(t[k]));
                self.flags[CARRY] = carry;
                self.clear(&[NOT_EQUAL]);
            }
            0x15 => {
                self.lanes(d, |k| s[k].wrapping_sub(t[k]));
                self.flags[CARRY] = std::array::from_fn(|k| mask(s[k] < t[k]));
                self.flags[NOT_EQUAL] = std::array::from_fn(|k| mask(s[k] != t[k]));
            }
            0x1D => {
                self.r[d] = match e {
                    8..=10 => self.acc[e - 8],
                    _ => [0; 8],
                };
            }
            0x20..=0x23 => {
                let f = &self.flags;
                let on: V = std::array::from_fn(|k| {
                    let (a, b) = (s[k] as i16, t[k] as i16);
                    let (carry, differ) = (f[CARRY][k] != 0, f[NOT_EQUAL][k] != 0);
                    mask(match op {
                        0x20 => a < b || a == b && carry && differ,
                        0x21 => a == b && !differ,
                        0x22 => a != b || differ,
                        _ => a > b || a == b && !(carry && differ),
                    })
                });
                self.lanes(d, |k| if on[k] != 0 { s[k] } else { t[k] });
                self.flags[LESS] = on;
                self.clear(&[GREATER, CARRY, NOT_EQUAL]);
            }
            0x24 => {
                let f = &mut self.flags;
                let mut out = [0; 8];
                for k in 0..8 {
                    let kept = f[NOT_EQUAL][k] != 0;
                    out[k] = if f[CARRY][k] != 0 {
                        if !kept {
                            let (sum, over) = s[k].overflowing_add(t[k]);
                            f[LESS][k] = mask(if f[EXTENSION][k] != 0 {
                                sum == 0 || !over
                            } else {
                                sum == 0 && !over
                            });
                        }
                        if f[LESS][k] != 0 { t[k].wrapping_neg() } else { s[k] }
                    } else {
                        if !kept {
                            f[GREATER][k] = mask(s[k] >= t[k]);
                        }
                        if f[GREATER][k] != 0 { t[k] } else { s[k] }
                    };
                }
                self.lanes(d, |k| out[k]);
                self.clear(&[CARRY, NOT_EQUAL, EXTENSION]);
            }
            0x25 => {
                let f = &mut self.flags;
                let mut out = [0; 8];
                for k in 0..8 {
                    let (a, b) = (i32::from(s[k] as i16), i32::from(t[k] as i16));
                    let apart = (a ^ b) < 0;
                    let v = if apart { a + b } else { a - b };
                    let (less, greater) = if apart { (v <= 0, b < 0) } else { (b < 0, v >= 0) };
                    out[k] = match (apart, less, greater) {
                        (true, true, _) => t[k].wrapping_neg(),
                        (false, _, true) => t[k],
                        _ => s[k],
                    };
                    f[LESS][k] = mask(less);
                    f[GREATER][k] = mask(greater);
                    f[CARRY][k] = mask(apart);
                    f[NOT_EQUAL][k] = mask(v != 0 && s[k] != !t[k]);
                    f[EXTENSION][k] = mask(apart && v == -1);
                }
                self.lanes(d, |k| out[k]);
            }
            0x26 => {
                let f = &mut self.flags;
                let mut out = [0; 8];
                for k in 0..8 {
                    let (a, b) = (i32::from(s[k] as i16), i32::from(t[k] as i16));
                    let apart = (a ^ b) < 0;
                    let (less, greater) = if apart { (a + b < 0, b < 0) } else { (b < 0, a >= b) };
                    out[k] = match (apart, less, greater) {
                        (true, true, _) => !t[k],
                        (false, _, true) => t[k],
                        _ => s[k],
                    };
                    f[LESS][k] = mask(less);
                    f[GREATER][k] = mask(greater);
                }
                self.lanes(d, |k| out[k]);
                self.clear(&[CARRY, NOT_EQUAL, EXTENSION]);
            }
            0x27 => {
                let less = self.flags[LESS];
                self.lanes(d, |k| if less[k] != 0 { s[k] } else { t[k] });
                self.clear(&[CARRY, NOT_EQUAL]);
            }
            0x28 => self.lanes(d, |k| s[k] & t[k]),
            0x29 => self.lanes(d, |k| !(s[k] & t[k])),
            0x2A => self.lanes(d, |k| s[k] | t[k]),
            0x2B => self.lanes(d, |k| !(s[k] | t[k])),
            0x2C => self.lanes(d, |k| s[k] ^ t[k]),
            0x2D => self.lanes(d, |k| !(s[k] ^ t[k])),
            0x30..=0x36 => {
                // One lane: its place is the first operand's number.
                let one = self.r[ti][e & 7];
                self.acc[LOW] = t;
                let to = si & 7;
                self.r[d][to] = self.scalar(op, one, t[to]);
            }
            0x37 | 0x3F => {}
            // What the others leave.
            _ => {
                self.acc[LOW] = std::array::from_fn(|k| s[k].wrapping_add(t[k]));
                self.r[d] = [0; 8];
            }
        }
    }

    pub fn scalar(&mut self, op: u32, one: u16, same: u16) -> u16 {
        match op {
            0x33 => same,
            0x32 | 0x36 => {
                self.div_double = 1;
                self.div_in = one.into();
                self.div_out as u16
            }
            _ => {
                let low = op & 1 != 0 && self.div_double != 0;
                let input = if low {
                    self.div_in << 16 | u32::from(one)
                } else {
                    one as i16 as u32
                };
                let v = divide(input, op >= 0x34);
                self.div_double = 0;
                self.div_out = v >> 16;
                v as u16
            }
        }
    }
}
