//! From three edges to lines of pixels: which of a pixel's samples are
//! inside, and what the colours, texture's place and depth are where a line
//! begins.
//!
//! A line is four lines of samples, two samples a pixel on each, one apart:
//!
//! ```text
//! 7 . 5 .
//! . 6 . 4
//! 3 . 1 .
//! . 2 . 0
//! ```

use super::{COPY, State, bits, signed};

/// What changes over a triangle: red, green, blue, alpha, S, T, W, Z.
pub type Varying = [i32; 8];
pub const S: usize = 4;
pub const T: usize = 5;
pub const W: usize = 6;
pub const Z: usize = 7;

#[derive(Clone, Debug, Default)]
pub struct Edges {
    /// The major edge is on the left.
    pub left: bool,
    pub tile: usize,
    pub levels: i32,
    /// Lower, middle and upper Y in quarters.
    pub y: [i32; 3],
    /// The lower, major and middle edges: X and its change a line.
    pub x: [i32; 3],
    pub slope: [i32; 3],
    pub at: Varying,
    pub dx: Varying,
    pub de: Varying,
    pub dy: Varying,
}

/// One line of pixels to draw.
#[derive(Clone, Copy, Debug, Default)]
pub struct Span {
    pub y: i32,
    /// Its ends, both in it: towards the major edge, and the other.
    pub major: i32,
    pub minor: i32,
    /// The major edge's own pixel, which the varying values are at.
    pub from: i32,
    pub at: Varying,
    /// Of each of its four lines of samples: the edges, in eighths, and
    /// whether there is anything between them.
    pub edges: [[i32; 2]; 4],
    pub empty: [bool; 4],
}

impl Edges {
    pub fn triangle(c: &[u64], _s: &State) -> Self {
        let v = c[0];
        let op = bits(v, 56, 6);
        let mut e = Self {
            left: bits(v, 55, 1) != 0,
            levels: bits(v, 51, 3) as i32,
            tile: bits(v, 48, 3) as usize,
            y: [32, 16, 0].map(|k| signed(bits(v, k, 14) as i32, 14)),
            x: [1, 2, 3].map(|k| signed((c[k] >> 32) as i32, 28)),
            slope: [1, 2, 3].map(|k| signed(c[k] as i32, 30)),
            ..Default::default()
        };
        // Whole parts and fractions come apart, four values to two words.
        let mut rest = &c[4..];
        let mut four = |to: usize, e: &mut Self| {
            let (w, after) = rest.split_at(8);
            rest = after;
            let one = |k: usize, lane: usize| {
                let shift = 48 - 16 * lane;
                let (high, low) = ((w[k] >> shift) as u16, (w[k + 2] >> shift) as u16);
                (u32::from(high) << 16 | u32::from(low)) as i32
            };
            for lane in 0..if to == 0 { 4 } else { 3 } {
                e.at[to + lane] = one(0, lane);
                e.dx[to + lane] = one(1, lane);
                e.de[to + lane] = one(4, lane);
                e.dy[to + lane] = one(5, lane);
            }
        };
        if op & 4 != 0 {
            four(0, &mut e);
        }
        if op & 2 != 0 {
            four(S, &mut e);
        }
        if op & 1 != 0 {
            let w = rest;
            e.at[Z] = (w[0] >> 32) as i32;
            e.dx[Z] = w[0] as i32;
            e.de[Z] = (w[1] >> 32) as i32;
            e.dy[Z] = w[1] as i32;
        }
        e
    }

    pub fn rectangle(v: u64, s: &State) -> Self {
        let [right, mut bottom, left, top] = [44, 32, 12, 0].map(|k| bits(v, k, 12) as i32);
        if s.modes.cycle() >= COPY {
            bottom |= 3;
        }
        Self {
            left: true,
            y: [bottom, bottom, top],
            x: [right << 14, left << 14, right << 14],
            ..Default::default()
        }
    }

    pub fn textured(c: &[u64], s: &State) -> Self {
        let mut e = Self::rectangle(c[0], s);
        e.tile = bits(c[0], 24, 3) as usize;
        let [ds, dt] = [16, 0].map(|k| signed(bits(c[1], k, 16) as i32, 16) << 11);
        e.at[S] = (bits(c[1], 48, 16) << 16) as i32;
        e.at[T] = (bits(c[1], 32, 16) << 16) as i32;
        // (Turned: S goes down and T across.)
        let (s_axis, t_axis) = if bits(c[0], 56, 6) == 0x25 { (T, S) } else { (S, T) };
        let (across, down) = if s_axis == S { (ds, dt) } else { (dt, ds) };
        e.dx[s_axis] = across;
        e.de[t_axis] = down;
        e.dy[t_axis] = down;
        e
    }

    /// Goes down the edges, giving each line there is something on.
    pub fn walk(&self, s: &State, mut each: impl FnMut(&Span)) {
        let [low, middle, high] = self.y;
        let [clip_left, clip_top, clip_right, clip_bottom] = s.scissor;
        let (clip_left, clip_right) = (clip_left << 1, clip_right << 1);
        let (top, bottom) = (high.max(clip_top), low.min(clip_bottom));
        let even = |v: i32| v & !1;
        let (mut major, major_step) = (even(self.x[1]), even(self.slope[1] >> 2));
        let (mut minor, mut minor_step) = (even(self.x[2]), even(self.slope[2] >> 2));
        // The values are taken on the line of samples the major edge is
        // the furthest in.
        let offset = (self.slope[1] < 0) != self.left;
        let offset = !offset;
        let taken = if offset { 3 } else { 0 };
        let mut at = self.at;
        let coarse = |v: i32| v & !0x1FF;
        let shifted: Varying = std::array::from_fn(|k| {
            if !offset {
                return 0;
            }
            let (e, y) = (coarse(self.de[k]), coarse(self.dy[k]));
            (e - (e >> 2)).wrapping_sub(y).wrapping_add(y >> 2)
        });
        let copy = s.modes.cycle() == COPY;
        let fine: Varying = self.dx.map(|d| if copy { 0 } else { d >> 8 & !1 });
        let mut span = Span::default();
        let (mut most, mut least) = (0, 0xFFF);
        let (mut all_over, mut all_under, mut nothing) = (true, true, true);
        for k in (high & !3)..=(low | 3) {
            if k >= bottom.max(0) | 3 && k & 3 == 0 {
                break;
            }
            if k == middle {
                minor = even(self.x[0]);
                minor_step = even(self.slope[0] >> 2);
            }
            let sub = (k & 3) as usize;
            if (0..0x1000).contains(&k) {
                if sub == 0 {
                    (most, least) = (0, 0xFFF);
                    (all_over, all_under, nothing) = (true, true, true);
                }
                let place = |x: i32| {
                    let sticky = i32::from(x >> 1 & 0x1FFF > 0);
                    let v = x >> 13 & 0x1FFE | sticky;
                    let under = x & 0x800_0000 != 0 || v < clip_left && x & 0x400_0000 == 0;
                    let v = if under { clip_left } else { x >> 13 & 0x3FFE | sticky };
                    let over = v & 0x2000 != 0 || v & 0x1FFF >= clip_right;
                    (if over { clip_right } else { v } & 0x1FFF, under, over)
                };
                let (a, a_under, a_over) = place(major);
                let (b, b_under, b_over) = place(minor);
                all_over &= a_over && b_over;
                all_under &= a_under && b_under;
                let order = |x: i32| (x ^ 1 << 27) & 0x3FFF << 14;
                let crossed = if self.left {
                    order(minor) < order(major)
                } else {
                    order(major) < order(minor)
                };
                let empty = k < top || k >= bottom || crossed;
                span.edges[sub] = [a, b];
                span.empty[sub] = empty;
                nothing &= empty;
                if !empty {
                    let (a, b) = (a >> 3, b >> 3);
                    let (left, right) = if self.left { (a, b) } else { (b, a) };
                    most = most.max(right);
                    least = least.min(left);
                }
                if sub == taken {
                    span.from = signed(major >> 16, 12);
                    let fraction = major >> 8 & 0xFF;
                    span.at = std::array::from_fn(|k| {
                        let v = coarse(at[k]).wrapping_add(shifted[k]);
                        v.wrapping_sub(fraction.wrapping_mul(fine[k])) & !0x3FF
                    });
                }
                let y = k >> 2;
                if sub == 3 && !(nothing || all_over || all_under) && s.field.is_none_or(|odd| (y & 1 != 0) == odd) {
                    span.y = y;
                    (span.major, span.minor) = if self.left { (least, most) } else { (most, least) };
                    each(&span);
                }
            }
            if sub == 3 {
                at = std::array::from_fn(|k| at[k].wrapping_add(self.de[k]));
            }
            minor = minor.wrapping_add(minor_step);
            major = major.wrapping_add(major_step);
        }
    }
}

impl Span {
    /// Which samples of a pixel are covered.
    pub fn samples(&self, x: i32, left: bool) -> u8 {
        let mut all = 0;
        for (sub, (edges, empty)) in self.edges.iter().zip(self.empty).enumerate() {
            if empty {
                continue;
            }
            let (from, to) = if left {
                (edges[0], edges[1])
            } else {
                (edges[1], edges[0])
            };
            // (Samples are at every quarter: an edge counts from the next.)
            let quarter = |e: i32| ((e & 7) + 1) >> 1;
            let mut four = 0xF;
            match x.cmp(&(from >> 3)) {
                std::cmp::Ordering::Less => continue,
                std::cmp::Ordering::Equal => four &= 0xF >> quarter(from),
                std::cmp::Ordering::Greater => {}
            }
            match x.cmp(&(to >> 3)) {
                std::cmp::Ordering::Greater => continue,
                std::cmp::Ordering::Equal => four &= 0xF0 >> quarter(to),
                std::cmp::Ordering::Less => {}
            }
            let here = if sub & 1 == 0 { 0xA } else { 0x5 };
            all |= (four & here) << if sub < 2 { 4 } else { 0 };
        }
        all
    }
}

/// How steep depth is, as it is compared and kept: a power of two.
pub fn steepness(dx: i32, dy: i32) -> i32 {
    let one = |v: i32| {
        let v = v >> 16 & 0xFFFF;
        if v & 0x8000 != 0 { !v & 0x7FFF } else { v }
    };
    match (one(dx) + one(dy)) & 0xFFFF {
        v if v & 0xC000 != 0 => 0x8000,
        0 => 1,
        1 => 3,
        v => 2 << v.ilog2(),
    }
}
