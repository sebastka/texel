//! Drawings onto one image, and the tiles each touches.

use crate::card::Op;
use std::ops::Range;
use texel_n64::map::PAGE;
use texel_n64::rdp::edges::Edges;
use texel_n64::rdp::pixel::{Combine, Plan};
use texel_n64::rdp::{State, TWO_CYCLE, Tile};

/// Words of a primitive, as `rdp.wgsl` has them.
pub const PRIM: usize = 48;
/// Tiles across and down (of 8 pixels).
const TILES: usize = 128;

/// Which tiles something touches: for each row of them, from and to.
pub struct Shape {
    pub lines: Range<u32>,
    rows: Vec<(u32, u32, u32)>,
}

impl Shape {
    /// None: nothing is drawn. (A little more than what is drawn.)
    pub fn new(edges: &Edges, state: &State) -> Option<Self> {
        let [low, middle, high] = edges.y;
        let [left, clip_top, clip_right, clip_bottom] = state.scissor;
        let (top, bottom) = (high.max(clip_top).max(0), low.min(clip_bottom).min(0x1000));
        let (left, right) = (left >> 2, ((clip_right + 3) >> 2).min(8 * TILES as i32));
        if bottom <= top || right < left {
            return None;
        }
        let even = |v: i32| i64::from(v & !1);
        let first = i64::from(high & !3);
        let at = |k: i64, n: usize, from: i64| even(edges.x[n]) + (k - from) * even(edges.slope[n] >> 2);
        let turn = i64::from(middle);
        let mut rows = Vec::with_capacity(((bottom - top) as usize >> 5) + 2);
        for row in top >> 5..=(bottom - 1) >> 5 {
            let from = i64::from(top.max(row << 5));
            let to = i64::from((bottom - 1).min((row << 5) + 31));
            // (Straight lines: the ends are the furthest.)
            let mut ends = [at(from, 1, first), at(to, 1, first), 0, 0, 0, 0];
            let turned = turn >= first;
            let count = if !turned || to < turn {
                (ends[2], ends[3]) = (at(from, 2, first), at(to, 2, first));
                4
            } else if from >= turn {
                (ends[2], ends[3]) = (at(from, 0, turn), at(to, 0, turn));
                4
            } else {
                (ends[2], ends[3]) = (at(from, 2, first), at(turn - 1, 2, first));
                (ends[4], ends[5]) = (at(turn, 0, turn), at(to, 0, turn));
                6
            };
            let (mut least, mut most) = (i64::MAX, i64::MIN);
            for v in &ends[..count] {
                (least, most) = (least.min(*v), most.max(*v));
            }
            // (Beyond what the chip counts to, it goes around: anywhere.)
            let (mut a, mut b) = (left, right);
            if least > -(1 << 27) && most < 1 << 27 {
                // (What is past the scissor draws on its own last pixel.)
                a = a.max((least >> 16) as i32 - 1).min(clip_right >> 2);
                b = b.min((most >> 16) as i32 + 1).max(left);
            }
            if a <= b {
                rows.push((row as u32, a as u32 >> 3, (b as u32 >> 3).min(TILES as u32 - 1)));
            }
        }
        (!rows.is_empty()).then_some(Self {
            lines: top as u32 >> 2..((bottom + 3) >> 2) as u32,
            rows,
        })
    }
}

fn joined(a: &Range<u32>, b: &Range<u32>) -> Range<u32> {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.clone(),
        (_, true) => a.clone(),
        _ => a.start.min(b.start)..a.end.max(b.end),
    }
}

fn meet(a: &Range<u32>, b: &Range<u32>) -> bool {
    !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
}

fn pages(r: &Range<u32>) -> Range<u32> {
    if r.is_empty() {
        0..0
    } else {
        r.start / PAGE..r.end.div_ceil(PAGE)
    }
}

/// Drawings waiting for the card.
#[derive(Default)]
pub struct Batch {
    image: [u32; 4],
    z_image: u32,
    /// Memory it touches: colours, and depth (and whether that is written).
    colours: Range<u32>,
    depth: Range<u32>,
    deepens: bool,
    /// A drawing, a row of tiles, from and to.
    rows: Vec<(u32, u32, u32, u32)>,
    count: usize,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether one more fits: onto the same image, with colours and depth
    /// still apart.
    pub fn takes(&self, state: &State, colours: &Range<u32>, depth: &Range<u32>) -> bool {
        if self.is_empty() {
            return true;
        }
        self.image == state.image
            && (depth.is_empty() || self.depth.is_empty() || self.z_image == state.z_image)
            && !meet(&joined(&self.colours, colours), &joined(&self.depth, depth))
    }

    pub fn add(
        &mut self,
        number: u32,
        shape: &Shape,
        state: &State,
        (colours, depth): (Range<u32>, Range<u32>),
        [_, writes]: [bool; 2],
    ) {
        self.image = state.image;
        if !depth.is_empty() {
            self.z_image = state.z_image;
        }
        self.colours = joined(&self.colours, &colours);
        self.depth = joined(&self.depth, &depth);
        self.deepens |= writes;
        self.rows
            .extend(shape.rows.iter().map(|(row, from, to)| (number, *row, *from, *to)));
        self.count += 1;
    }

    /// The pages it touches, and whether it writes to them.
    pub fn ranges(&self) -> [(Range<u32>, bool); 2] {
        [(pages(&self.colours), true), (pages(&self.depth), self.deepens)]
    }

    pub fn touches(&self, range: &Range<u32>) -> bool {
        !self.is_empty() && self.ranges().iter().any(|(r, _)| meet(r, range))
    }

    pub fn writes(&self, range: &Range<u32>) -> bool {
        !self.is_empty() && self.ranges().iter().any(|(r, written)| *written && meet(r, range))
    }

    /// Lists each tile's drawings, in their order.
    pub fn close(self, bins: &mut Vec<u32>, memory: u32) -> Op {
        let mut counts = vec![0u32; TILES * TILES];
        for (_, row, from, to) in &self.rows {
            let row = *row as usize * TILES;
            counts[row + *from as usize..=row + *to as usize]
                .iter_mut()
                .for_each(|c| *c += 1);
        }
        let first = bins.len();
        let tiles = counts.iter().filter(|c| **c != 0).count();
        let mut place = (first + 2 * tiles) as u32;
        for (k, count) in counts.iter_mut().enumerate().filter(|c| *c.1 != 0) {
            let (x, y) = ((k % TILES) as u32, (k / TILES) as u32);
            bins.extend([x | y << 8 | *count << 16, place]);
            place += std::mem::replace(count, place);
        }
        bins.resize(place as usize, 0);
        for (number, row, from, to) in &self.rows {
            let row = *row as usize * TILES;
            for place in &mut counts[row + *from as usize..=row + *to as usize] {
                bins[*place as usize] = *number;
                *place += 1;
            }
        }
        let [format, size, width, image] = self.image;
        let deep = u32::from(!self.depth.is_empty());
        Op::Draw {
            job: [first as u32, format, size, width, image, self.z_image, deep, memory],
            groups: tiles as u32,
        }
    }
}

pub fn put_prim(out: &mut Vec<u32>, e: &Edges, state: u32, texture: u32, number: u32, dz: i32) {
    let mut p = [0u32; PRIM];
    p[0] = u32::from(e.left) | (e.tile as u32) << 1 | (e.levels as u32) << 4;
    for k in 0..3 {
        p[1 + k] = e.y[k] as u32;
        p[4 + k] = e.x[k] as u32;
        p[7 + k] = e.slope[k] as u32;
    }
    p[10] = state;
    p[11] = number;
    p[12] = dz as u32;
    p[13] = if dz <= 0 { 0 } else { dz.ilog2() };
    p[14] = texture;
    for (k, all) in [&e.at, &e.dx, &e.de, &e.dy].into_iter().enumerate() {
        for (to, v) in p[16 + 8 * k..].iter_mut().zip(all) {
            *to = *v as u32;
        }
    }
    out.extend(p);
}

fn packed(c: &Combine) -> u32 {
    let ([a, b, _, d], alpha) = (c.rgb, c.alpha);
    a | b << 4 | d << 12 | (0..4).fold(0, |v, k| v | alpha[k] << (16 + 4 * k))
}

fn colour(c: [i32; 4]) -> u32 {
    c.iter().fold(0, |all, v| all << 8 | *v as u32 & 0xFF)
}

pub fn put_state(out: &mut Vec<u32>, s: &State, tiles: &[Tile; 8], plan: &Plan) {
    let mut w = [0u32; 88];
    (w[0], w[1]) = ((s.modes.0 >> 32) as u32, s.modes.0 as u32);
    for k in 0..4 {
        w[4 + k] = s.scissor[k] as u32;
    }
    w[8] = s.field.map_or(0, |odd| 2 | u32::from(odd));
    w[9] = s.fill;
    (w[10], w[11]) = (colour(s.fog), colour(s.blend));
    (w[12], w[13]) = (colour(s.primitive), colour(s.environment));
    (w[14], w[15]) = (s.least_level as u32, s.level_fraction as u32);
    w[16] = s.primitive_z as u32;
    for k in 0..6 {
        w[18 + k] = s.convert[k] as u32;
    }
    for (colour, of) in s.key.iter().enumerate() {
        for (kind, v) in of.iter().enumerate() {
            w[24 + kind + 3 * colour] = *v as u32;
        }
    }
    let [a, b] = plan.textures;
    w[33] = [a, b, plan.leveled, plan.shaded]
        .iter()
        .enumerate()
        .fold(0, |all, (k, v)| all | u32::from(*v) << k);
    (w[34], w[35]) = (packed(&plan.combine[0]), packed(&plan.combine[1]));
    w[36] = plan.combine[0].rgb[2] | plan.combine[1].rgb[2] << 8;
    debug_assert!(s.modes.cycle() != TWO_CYCLE || plan.of.0 == s.modes);
    for (t, w) in tiles.iter().zip(w[40..].as_chunks_mut::<6>().0) {
        w[0] = t.format | t.size << 3 | t.line << 5 | t.tmem << 14 | t.palette << 23;
        let flags = [t.clamp[0], t.clamp[1], t.mirror[0], t.mirror[1]];
        w[1] = flags.iter().enumerate().fold(0, |all, (k, v)| all | u32::from(*v) << k)
            | t.mask[0] << 4
            | t.mask[1] << 8
            | t.shift[0] << 12
            | t.shift[1] << 16;
        for k in 0..2 {
            (w[2 + k], w[4 + k]) = (t.low[k] as u32, t.high[k] as u32);
        }
    }
    out.extend(w);
}
