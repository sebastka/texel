//! Eight numbers at a time. Plain loops over eight, which the compiler makes
//! the processor's (or WebAssembly's) wide instructions of.

use std::array::from_fn;
use std::ops::{Add, BitAnd, BitOr, BitXor, Mul, Neg, Not, Sub};

pub const LANES: usize = 8;

/// Eight numbers; or, from a comparison, all ones where it is so.
#[repr(C, align(32))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wide(pub [i32; LANES]);

macro_rules! each {
    ($t:ident, $f:ident, |$a:ident, $b:ident| $e:expr) => {
        impl $t for Wide {
            type Output = Wide;
            #[inline(always)]
            fn $f(self, o: Wide) -> Wide {
                Wide(from_fn(|k| {
                    let ($a, $b) = (self.0[k], o.0[k]);
                    $e
                }))
            }
        }
        impl $t<i32> for Wide {
            type Output = Wide;
            #[inline(always)]
            fn $f(self, o: i32) -> Wide {
                $t::$f(self, Wide::all(o))
            }
        }
    };
}
each!(Add, add, |a, b| a.wrapping_add(b));
each!(Sub, sub, |a, b| a.wrapping_sub(b));
each!(Mul, mul, |a, b| a.wrapping_mul(b));
each!(BitAnd, bitand, |a, b| a & b);
each!(BitOr, bitor, |a, b| a | b);
each!(BitXor, bitxor, |a, b| a ^ b);

impl Not for Wide {
    type Output = Wide;
    #[inline(always)]
    fn not(self) -> Wide {
        Wide(self.0.map(|v| !v))
    }
}

impl Neg for Wide {
    type Output = Wide;
    #[inline(always)]
    fn neg(self) -> Wide {
        Wide::all(0) - self
    }
}

impl Wide {
    #[inline(always)]
    pub const fn all(v: i32) -> Self {
        Self([v; LANES])
    }

    #[inline(always)]
    fn with(self, o: Self, f: impl Fn(i32, i32) -> i32) -> Self {
        Self(from_fn(|k| f(self.0[k], o.0[k])))
    }

    #[inline(always)]
    pub fn left(self, by: u32) -> Self {
        Self(self.0.map(|v| v << (by & 31)))
    }

    /// (The sign comes in.)
    #[inline(always)]
    pub fn right(self, by: u32) -> Self {
        Self(self.0.map(|v| v >> (by & 31)))
    }

    #[inline(always)]
    pub fn min(self, o: Self) -> Self {
        self.with(o, |a, b| if a < b { a } else { b })
    }

    #[inline(always)]
    pub fn max(self, o: Self) -> Self {
        self.with(o, |a, b| if a > b { a } else { b })
    }

    #[inline(always)]
    pub fn eq(self, o: Self) -> Self {
        self.with(o, |a, b| -i32::from(a == b))
    }

    #[inline(always)]
    pub fn less(self, o: Self) -> Self {
        self.with(o, |a, b| -i32::from(a < b))
    }

    #[inline(always)]
    pub fn is(self, v: i32) -> Self {
        self.eq(Self::all(v))
    }

    #[inline(always)]
    pub fn below(self, v: i32) -> Self {
        self.less(Self::all(v))
    }

    #[inline(always)]
    pub fn above(self, v: i32) -> Self {
        Self::all(v).less(self)
    }

    /// Where any of these bits is set.
    #[inline(always)]
    pub fn has(self, bits: i32) -> Self {
        !(self & bits).is(0)
    }

    /// As a comparison's: `a` where it is so, `b` elsewhere.
    #[inline(always)]
    pub fn choose(self, a: Self, b: Self) -> Self {
        b ^ ((a ^ b) & self)
    }

    #[inline(always)]
    pub fn any(self) -> bool {
        self.0.iter().fold(0, |a, v| a | v) != 0
    }

    #[inline(always)]
    pub fn every(self) -> bool {
        self.0.iter().fold(-1, |a, v| a & v) == -1
    }

    /// The low `n` bits as signed numbers.
    #[inline(always)]
    pub fn signed(self, n: u32) -> Self {
        self.left(32 - n).right(32 - n)
    }

    #[inline(always)]
    pub fn map(self, f: impl FnMut(i32) -> i32) -> Self {
        Self(self.0.map(f))
    }
}
