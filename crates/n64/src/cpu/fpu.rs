//! Coprocessor 1. The host's arithmetic, which rounds to the nearest as
//! nearly every game does, and what the VR4300 does otherwise: numbers too
//! small for it are flushed or refused, its "not a number" is its own, and
//! many cases are left to software by an exception.
//!
//! Whether a result is inexact is only said where it can be seen to matter:
//! with an unusual rounding, or the exceptions for it let in (`is_usual`).

use super::cp0::{self, Exception, status};
use super::{Cpu, Done, rd, rs, rt, sa};

/// FCSR's bits. Causes, enables and flags each: inexact, underflow,
/// overflow, division by zero, invalid; and cause alone: unimplemented.
const INEXACT: u32 = 1;
const UNDERFLOW: u32 = 2;
const OVERFLOW: u32 = 4;
const BY_ZERO: u32 = 8;
const INVALID: u32 = 16;
const UNIMPLEMENTED: u32 = 32;
const CAUSE_AT: u32 = 12;
const ENABLE_AT: u32 = 7;
const FLAG_AT: u32 = 2;
pub const CAUSES: u32 = 0x3F << CAUSE_AT;
pub const CONDITION: u32 = 1 << 23;
pub const FLUSH: u32 = 1 << 24;
const WRITABLE: u32 = 0x0183_FFFF;

/// Extra time of the long ones.
pub const DIV_S: u64 = 56;
pub const DIV_D: u64 = 114;
pub const MUL_S: u64 = 6;
pub const MUL_D: u64 = 12;
pub const ADD: u64 = 2;

/// Rounding to the nearest, and no exception for what is inexact.
pub fn is_usual(fcsr: u32) -> bool {
    fcsr & 3 == 0 && fcsr >> ENABLE_AT & (INEXACT | UNDERFLOW) == 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rounding {
    Nearest,
    Zero,
    Up,
    Down,
}

impl Rounding {
    fn from_bits(bits: u32) -> Self {
        match bits & 3 {
            0 => Self::Nearest,
            1 => Self::Zero,
            2 => Self::Up,
            _ => Self::Down,
        }
    }
}

trait Float: Copy + PartialOrd + std::ops::Neg<Output = Self> {
    const ZERO: Self;
    /// The VR4300's "not a number".
    const NAN: Self;
    const SMALLEST: Self;
    const LARGEST: Self;
    fn bits(self) -> u64;
    fn from_bits(bits: u64) -> Self;
    fn add(self, o: Self) -> Self;
    fn sub(self, o: Self) -> Self;
    fn mul(self, o: Self) -> Self;
    fn div(self, o: Self) -> Self;
    fn sqrt(self) -> Self;
    fn fma(self, b: Self, c: Self) -> Self;
    fn is_nan(self) -> bool;
    fn is_infinite(self) -> bool;
    fn is_subnormal(self) -> bool;
    /// Of a NaN, its highest bit of fraction: the host's quiet one, which
    /// here makes the operation invalid (the other is unimplemented).
    fn quiet(self) -> bool;
    fn negative(self) -> bool;
}

macro_rules! float {
    ($t:ty, $bits:ty, $nan:expr, $quiet:expr) => {
        impl Float for $t {
            const ZERO: Self = 0.0;
            const NAN: Self = <$t>::from_bits($nan);
            const SMALLEST: Self = <$t>::MIN_POSITIVE;
            const LARGEST: Self = <$t>::MAX;
            fn bits(self) -> u64 {
                self.to_bits().into()
            }
            fn from_bits(bits: u64) -> Self {
                <$t>::from_bits(bits as $bits)
            }
            fn add(self, o: Self) -> Self {
                self + o
            }
            fn sub(self, o: Self) -> Self {
                self - o
            }
            fn mul(self, o: Self) -> Self {
                self * o
            }
            fn div(self, o: Self) -> Self {
                self / o
            }
            fn sqrt(self) -> Self {
                <$t>::sqrt(self)
            }
            fn fma(self, b: Self, c: Self) -> Self {
                self.mul_add(b, c)
            }
            fn is_nan(self) -> bool {
                <$t>::is_nan(self)
            }
            fn is_infinite(self) -> bool {
                <$t>::is_infinite(self)
            }
            fn is_subnormal(self) -> bool {
                <$t>::is_subnormal(self)
            }
            fn quiet(self) -> bool {
                self.to_bits() & $quiet != 0
            }
            fn negative(self) -> bool {
                self.is_sign_negative()
            }
        }
    };
}
float!(f32, u32, 0x7FBF_FFFF, 1 << 22);
float!(f64, u64, 0x7FF7_FFFF_FFFF_FFFF, 1 << 51);

/// The next number away from zero, or towards it.
fn step<T: Float>(v: T, away: bool) -> T {
    T::from_bits(if away { v.bits() + 1 } else { v.bits() - 1 })
}

/// `near`, the nearest to what is exactly `error` further (its sign is what
/// counts), as rounded this way.
fn directed<T: Float>(near: T, error: T, r: Rounding) -> T {
    if r == Rounding::Nearest || error.partial_cmp(&T::ZERO) == Some(std::cmp::Ordering::Equal) || near.is_infinite() {
        return near;
    }
    let up = error > T::ZERO;
    let negative = near.negative();
    match r {
        Rounding::Up if up => step_up(near, negative),
        Rounding::Down if !up => step_down(near, negative),
        Rounding::Zero if up == negative && near.bits() << 1 != 0 => step(near, false),
        _ => near,
    }
}

fn step_up<T: Float>(v: T, negative: bool) -> T {
    if negative { step(v, false) } else { step(v, true) }
}

fn step_down<T: Float>(v: T, negative: bool) -> T {
    if negative { step(v, true) } else { step(v, false) }
}

/// What an operation gave: the nearest number, and (unusual cases only) on
/// which side of it the exact result is.
struct Exactly<T> {
    near: T,
    error: T,
}

#[derive(Clone, Copy)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Sqrt,
}

fn exactly<T: Float>(op: Op, a: T, b: T) -> Exactly<T> {
    match op {
        Op::Add | Op::Sub => {
            let b = if matches!(op, Op::Sub) { -b } else { b };
            let near = a.add(b);
            let bb = near.sub(a);
            let error = a.sub(near.sub(bb)).add(b.sub(bb));
            Exactly { near, error }
        }
        Op::Mul => {
            let near = a.mul(b);
            Exactly {
                near,
                error: a.fma(b, -near),
            }
        }
        Op::Div => {
            let near = a.div(b);
            let rest = (-near).fma(b, a);
            let error = if b.negative() { -rest } else { rest };
            Exactly { near, error }
        }
        Op::Sqrt => {
            let near = a.sqrt();
            Exactly {
                near,
                error: (-near).fma(near, a),
            }
        }
    }
}

impl Cpu {
    pub fn cop1_usable(&mut self, pc: u64, delay: bool) -> Done {
        if self.cp0[cp0::STATUS] as u32 & status::CU1 != 0 {
            return Ok(());
        }
        Err(self.unusable(1, pc, delay))
    }

    /// 32 registers of 64 bits each; or 16, whose halves the odd numbers
    /// name.
    fn full(&self) -> bool {
        self.cp0[cp0::STATUS] as u32 & status::FR != 0
    }

    /// A word, for moves and memory.
    pub fn fw(&self, r: usize) -> u32 {
        if self.full() || r & 1 == 0 {
            self.fpr[r] as u32
        } else {
            (self.fpr[r - 1] >> 32) as u32
        }
    }

    pub fn set_fw(&mut self, r: usize, v: u32) {
        if self.full() || r & 1 == 0 {
            self.fpr[r] = self.fpr[r] & !0xFFFF_FFFF | u64::from(v);
        } else {
            self.fpr[r - 1] = self.fpr[r - 1] & 0xFFFF_FFFF | u64::from(v) << 32;
        }
    }

    pub fn fd(&self, r: usize) -> u64 {
        self.fpr[if self.full() { r } else { r & !1 }]
    }

    pub fn set_fd(&mut self, r: usize, v: u64) {
        let r = if self.full() { r } else { r & !1 };
        self.fpr[r] = v;
    }

    /// The first operand of arithmetic: an odd number names the even one.
    fn first(&self, i: u32) -> u64 {
        self.fd(rd(i))
    }

    fn second(&self, i: u32, double: bool) -> u64 {
        if double { self.fd(rt(i)) } else { self.fw(rt(i)).into() }
    }

    /// The causes of an operation: raises what is let in, notes the rest.
    fn causes(&mut self, causes: u32, pc: u64, delay: bool) -> Done {
        self.fcsr = self.fcsr & !CAUSES | causes << CAUSE_AT;
        let enabled = self.fcsr >> ENABLE_AT & 0x1F | UNIMPLEMENTED;
        if causes & enabled != 0 {
            return Err(self.raise(Exception::FloatingPoint, pc, delay));
        }
        self.fcsr |= (causes & 0x1F) << FLAG_AT;
        Ok(())
    }

    /// A number given to arithmetic: what is wrong with it.
    fn input<T: Float>(v: T) -> u32 {
        if v.is_subnormal() || v.is_nan() && !v.quiet() {
            UNIMPLEMENTED
        } else if v.is_nan() {
            INVALID
        } else {
            0
        }
    }

    /// What a result too small, too large or inexact becomes, and its
    /// causes.
    fn output<T: Float>(&self, e: Exactly<T>, causes: u32) -> (T, u32) {
        let Exactly { near, error } = e;
        let rounding = Rounding::from_bits(self.fcsr);
        if near.is_nan() {
            return (T::NAN, causes | INVALID);
        }
        if causes & BY_ZERO != 0 {
            return (near, causes);
        }
        let usual = is_usual(self.fcsr);
        let lost = near.is_subnormal()
            || near.bits() << 1 == 0 && !matches!(error.partial_cmp(&T::ZERO), Some(std::cmp::Ordering::Equal));
        if lost {
            let refused = self.fcsr & FLUSH == 0 || self.fcsr >> ENABLE_AT & (UNDERFLOW | INEXACT) != 0;
            if refused {
                return (near, UNIMPLEMENTED);
            }
            let negative = near.negative();
            let v = match rounding {
                Rounding::Up if !negative => T::SMALLEST,
                Rounding::Down if negative => -T::SMALLEST,
                _ if negative => -T::ZERO,
                _ => T::ZERO,
            };
            return (v, causes | UNDERFLOW | INEXACT);
        }
        if usual {
            return (near, causes);
        }
        (directed(near, error, rounding), causes | inexact(error))
    }

    fn arithmetic<T: Float>(&mut self, op: Op, a: T, b: T, pc: u64, delay: bool) -> Done<T> {
        let wrong = Self::input(a) | Self::input(b);
        if wrong & UNIMPLEMENTED != 0 {
            self.causes(UNIMPLEMENTED, pc, delay)?;
        }
        if wrong != 0 {
            self.causes(INVALID, pc, delay)?;
            return Ok(T::NAN);
        }
        let zero = |v: T| v.bits() << 1 == 0 || v.partial_cmp(&T::ZERO) == Some(std::cmp::Ordering::Equal);
        let (v, causes) = match op {
            Op::Div if zero(b) && !zero(a) && !a.is_infinite() => (a.div(b), BY_ZERO),
            // (Infinities are exact; and their errors no numbers.)
            _ => {
                let mut e = exactly(op, a, b);
                let infinite = a.is_infinite() || b.is_infinite();
                if infinite || e.near.is_nan() {
                    e.error = T::ZERO;
                    self.output(e, 0)
                } else if e.near.is_infinite() {
                    let v = match (Rounding::from_bits(self.fcsr), e.near.negative()) {
                        (Rounding::Nearest, _) | (Rounding::Up, false) | (Rounding::Down, true) => e.near,
                        (_, false) => T::LARGEST,
                        (_, true) => -T::LARGEST,
                    };
                    (v, OVERFLOW | INEXACT)
                } else {
                    // (A product's own error can be too small to be told:
                    // it is lost then, which its being zero or subnormal
                    // says.)
                    let fell = e.near.bits() << 1 == 0 && !zero(a) && !zero(b) && matches!(op, Op::Mul | Op::Div);
                    let fell = fell || e.near.bits() << 1 == 0 && matches!(op, Op::Div) && !zero(a);
                    if fell {
                        e.error = T::SMALLEST;
                    } else if matches!(op, Op::Add | Op::Sub) && e.near.bits() << 1 == 0 {
                        e.error = T::ZERO;
                        // Exactly nothing, rounded down: minus zero.
                        if Rounding::from_bits(self.fcsr) == Rounding::Down && !(a.negative() && zero(a)) && !zero(a) {
                            e.near = -T::ZERO;
                        }
                    }
                    self.output(e, 0)
                }
            }
        };
        self.causes(causes, pc, delay)?;
        Ok(v)
    }

    /// ABS and NEG: arithmetic too, for what they refuse.
    fn sign<T: Float>(&mut self, v: T, to: impl Fn(T) -> T, pc: u64, delay: bool) -> Done<T> {
        match Self::input(v) {
            0 => {
                self.causes(0, pc, delay)?;
                Ok(to(v))
            }
            wrong => {
                self.causes(wrong, pc, delay)?;
                Ok(T::NAN)
            }
        }
    }

    /// To an integer: the double is exact for both kinds.
    fn integer_of(&mut self, v: f64, small: bool, rounding: Rounding, long: bool, pc: u64, delay: bool) -> Done<i64> {
        if small || v.is_nan() || v.is_infinite() {
            self.causes(UNIMPLEMENTED, pc, delay)?;
        }
        let whole = match rounding {
            Rounding::Nearest => v.round_ties_even(),
            Rounding::Zero => v.trunc(),
            Rounding::Up => v.ceil(),
            Rounding::Down => v.floor(),
        };
        const MOST: f64 = 9_007_199_254_740_992.0;
        let fits = if long {
            whole > -MOST && whole < MOST
        } else {
            (-2_147_483_648.0..=2_147_483_647.0).contains(&whole)
        };
        if !fits {
            self.causes(UNIMPLEMENTED, pc, delay)?;
        }
        let inexact = whole != v && !is_usual(self.fcsr);
        self.causes(if inexact { INEXACT } else { 0 }, pc, delay)?;
        Ok(whole as i64)
    }

    fn single_from_double(&mut self, v: f64, pc: u64, delay: bool) -> Done<f32> {
        match Self::input(v) {
            0 => {}
            wrong => {
                self.causes(wrong, pc, delay)?;
                return Ok(f32::NAN);
            }
        }
        let near = v as f32;
        let (v, causes) = if near.is_infinite() && !v.is_infinite() {
            let v = match (Rounding::from_bits(self.fcsr), near < 0.0) {
                (Rounding::Nearest, _) | (Rounding::Up, false) | (Rounding::Down, true) => near,
                (_, false) => f32::MAX,
                (_, true) => f32::MIN,
            };
            (v, OVERFLOW | INEXACT)
        } else {
            let error = if v.is_infinite() {
                0.0
            } else {
                (v - f64::from(near)).signum_or_zero()
            };
            self.output(Exactly { near, error }, 0)
        };
        self.causes(causes, pc, delay)?;
        Ok(v)
    }

    fn compare(&mut self, i: u32, a: f64, b: f64, signals: bool, pc: u64, delay: bool) -> Done {
        let order = a.partial_cmp(&b);
        let invalid = order.is_none() && (signals || i & 8 != 0);
        self.causes(if invalid { INVALID } else { 0 }, pc, delay)?;
        let on = match order {
            None => i & 1 != 0,
            Some(std::cmp::Ordering::Equal) => i & 2 != 0,
            Some(std::cmp::Ordering::Less) => i & 4 != 0,
            Some(_) => false,
        };
        self.fcsr = self.fcsr & !CONDITION | if on { CONDITION } else { 0 };
        Ok(())
    }

    pub fn cop1(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        self.cop1_usable(pc, delay)?;
        let (t, s) = (rt(i), rd(i));
        match rs(i) {
            0x00 => self.set32(t, self.fw(s)),
            0x01 => self.set(t, self.fd(s)),
            0x02 => match s {
                0 => self.set32(t, 0xA00),
                31 => self.set32(t, self.fcsr),
                _ => self.set32(t, 0),
            },
            0x04 => self.set_fw(s, self.gpr[t] as u32),
            0x05 => self.set_fd(s, self.gpr[t]),
            0x06 => {
                if s == 31 {
                    self.fcsr = self.gpr[t] as u32 & WRITABLE;
                    self.remode();
                    let causes = self.fcsr >> CAUSE_AT & 0x3F;
                    if causes & (self.fcsr >> ENABLE_AT & 0x1F | UNIMPLEMENTED) != 0 {
                        return Err(self.raise(Exception::FloatingPoint, pc, delay));
                    }
                }
            }
            0x03 | 0x07 => self.causes(UNIMPLEMENTED, pc, delay)?,
            0x08 => {
                let on = self.fcsr & CONDITION != 0;
                match t & 3 {
                    0 => self.branch(i, pc, !on),
                    1 => self.branch(i, pc, on),
                    2 => self.likely(i, pc, !on),
                    _ => self.likely(i, pc, on),
                }
            }
            0x10 => return self.single(i, pc, delay),
            0x11 => return self.double(i, pc, delay),
            0x14 | 0x15 => return self.float_of(i, pc, delay),
            _ => return Err(self.raise(Exception::Reserved, pc, delay)),
        }
        Ok(())
    }

    /// (A single's upper half is cleared.)
    fn put<T: Float>(&mut self, i: u32, v: T) {
        self.set_result(i, v.bits());
    }

    fn set_result(&mut self, i: u32, v: u64) {
        self.set_fd(sa(i) as usize, v);
    }

    fn single(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        let a = f32::from_bits(self.first(i) as u32);
        let b = f32::from_bits(self.second(i, false) as u32);
        let op = i & 0x3F;
        match op {
            0..=3 => {
                let (op, time) = [(Op::Add, ADD), (Op::Sub, ADD), (Op::Mul, MUL_S), (Op::Div, DIV_S)][op as usize];
                self.now += time;
                let v = self.arithmetic(op, a, b, pc, delay)?;
                self.put(i, v);
            }
            4 => {
                self.now += DIV_S;
                let v = self.arithmetic(Op::Sqrt, a, 0.0, pc, delay)?;
                self.put(i, v);
            }
            5 => {
                let v = self.sign(a, |v: f32| v.abs(), pc, delay)?;
                self.put(i, v);
            }
            // (The whole register.)
            6 => self.set_result(i, self.first(i)),
            7 => {
                let v = self.sign(a, |v: f32| -v, pc, delay)?;
                self.put(i, v);
            }
            0x08..=0x0F | 0x24 | 0x25 => self.fixed_of(i, f64::from(a), a.is_subnormal(), pc, delay)?,
            0x21 => {
                let v = match Self::input(a) {
                    0 => {
                        self.causes(0, pc, delay)?;
                        f64::from(a)
                    }
                    wrong => {
                        self.causes(wrong, pc, delay)?;
                        <f64 as Float>::NAN
                    }
                };
                self.put(i, v);
            }
            0x30.. => {
                let b = f32::from_bits(self.fw(t_of(i)));
                let signals = signals(a) || signals(b);
                return self.compare(i, a.into(), b.into(), signals, pc, delay);
            }
            _ => self.causes(UNIMPLEMENTED, pc, delay)?,
        }
        Ok(())
    }

    fn double(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        let a = f64::from_bits(self.first(i));
        let b = f64::from_bits(self.second(i, true));
        let op = i & 0x3F;
        match op {
            0..=3 => {
                let (op, time) = [(Op::Add, ADD), (Op::Sub, ADD), (Op::Mul, MUL_D), (Op::Div, DIV_D)][op as usize];
                self.now += time;
                let v = self.arithmetic(op, a, b, pc, delay)?;
                self.put(i, v);
            }
            4 => {
                self.now += DIV_D;
                let v = self.arithmetic(Op::Sqrt, a, 0.0, pc, delay)?;
                self.put(i, v);
            }
            5 => {
                let v = self.sign(a, |v: f64| v.abs(), pc, delay)?;
                self.put(i, v);
            }
            6 => self.set_result(i, self.first(i)),
            7 => {
                let v = self.sign(a, |v: f64| -v, pc, delay)?;
                self.put(i, v);
            }
            0x08..=0x0F | 0x24 | 0x25 => self.fixed_of(i, a, a.is_subnormal(), pc, delay)?,
            0x20 => {
                let v = self.single_from_double(a, pc, delay)?;
                self.put(i, v);
            }
            0x30.. => {
                let signals = signals(a) || signals(b);
                return self.compare(i, a, b, signals, pc, delay);
            }
            _ => self.causes(UNIMPLEMENTED, pc, delay)?,
        }
        Ok(())
    }

    fn fixed_of(&mut self, i: u32, v: f64, small: bool, pc: u64, delay: bool) -> Done {
        let op = i & 0x3F;
        let (rounding, long) = match op {
            0x24 => (Rounding::from_bits(self.fcsr), false),
            0x25 => (Rounding::from_bits(self.fcsr), true),
            _ => (Rounding::from_bits(op), op < 0x0C),
        };
        let v = self.integer_of(v, small, rounding, long, pc, delay)?;
        self.set_result(i, if long { v as u64 } else { u64::from(v as u32) });
        Ok(())
    }

    fn float_of(&mut self, i: u32, pc: u64, delay: bool) -> Done {
        let long = rs(i) == 0x15;
        let raw = self.first(i);
        let v = if long { raw as i64 } else { i64::from(raw as i32) };
        // (Too long a number for its adder.)
        if long && !(-(1i64 << 55)..1 << 55).contains(&v) {
            self.causes(UNIMPLEMENTED, pc, delay)?;
        }
        match i & 0x3F {
            0x20 => {
                let near = v as f32;
                let error = ((i128::from(v) - near as i128).signum() as f32) * 1.0;
                let usual = is_usual(self.fcsr);
                let rounding = Rounding::from_bits(self.fcsr);
                self.causes(if usual { 0 } else { inexact(error) }, pc, delay)?;
                self.put(i, directed(near, error, rounding));
            }
            0x21 => {
                let near = v as f64;
                let error = (i128::from(v) - near as i128).signum() as f64;
                let usual = is_usual(self.fcsr);
                let rounding = Rounding::from_bits(self.fcsr);
                self.causes(if usual { 0 } else { inexact(error) }, pc, delay)?;
                self.put(i, directed(near, error, rounding));
            }
            _ => self.causes(UNIMPLEMENTED, pc, delay)?,
        }
        Ok(())
    }
}

fn t_of(i: u32) -> usize {
    rt(i)
}

/// The NaN that makes a comparison invalid whatever it asks: the quiet one
/// of other machines.
fn signals<T: Float>(v: T) -> bool {
    v.is_nan() && v.quiet()
}

fn inexact<T: Float>(error: T) -> u32 {
    if error.bits() << 1 == 0 || error.partial_cmp(&T::ZERO) == Some(std::cmp::Ordering::Equal) {
        0
    } else {
        INEXACT
    }
}

trait SignumOrZero {
    fn signum_or_zero(self) -> f32;
}

impl SignumOrZero for f64 {
    fn signum_or_zero(self) -> f32 {
        if self > 0.0 {
            1.0
        } else if self < 0.0 {
            -1.0
        } else {
            0.0
        }
    }
}
