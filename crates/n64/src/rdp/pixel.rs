//! Pixels, from where they are on a triangle to memory: texture, combiner,
//! blender, depth.
//!
//! Done eight at a time, each step for all eight before the next: a
//! primitive's pixels are different places in memory, so that none needs to
//! wait for another. What a primitive does not use is skipped as a whole.
//! `reference` is the same a pixel at a time, which tests compare this to.

use super::edges::{Edges, S, Span, T, W, Z, steepness};
use super::tables::{BAYER, MAGIC, Z_BASE, Z_SHIFT, tables};
use super::texture::{Sampler, Texel, YUV};
use super::wide::{LANES, Wide};
use super::{COPY, FILL, Modes, Rdp, State, TWO_CYCLE, Tile, bits, signed};
use crate::ram::Ram;

/// Red, green, blue and alpha.
type Colours = [Wide; 4];

const RAMP: Wide = Wide([0, 1, 2, 3, 4, 5, 6, 7]);
const NONE: Colours = [Wide::all(0); 4];

/// Nine bits, of which the topmost quarter is under zero, as eight.
#[inline(always)]
fn held(v: Wide) -> Wide {
    (((v + 0x80) & 0x1FF) - 0x80).max(Wide::all(0)).min(Wide::all(0xFF))
}

/// The combiner's inputs by number, for one of its cycles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Combine {
    pub rgb: [u32; 4],
    pub alpha: [u32; 4],
}

impl Combine {
    pub fn new(v: u64, second: bool) -> Self {
        let n = |k, count| bits(v, k, count);
        if second {
            Self {
                rgb: [n(37, 4), n(24, 4), n(32, 5), n(6, 3)],
                alpha: [n(21, 3), n(3, 3), n(18, 3), n(0, 3)],
            }
        } else {
            Self {
                rgb: [n(52, 4), n(28, 4), n(47, 5), n(15, 3)],
                alpha: [n(44, 3), n(12, 3), n(41, 3), n(9, 3)],
            }
        }
    }

    pub fn reads(&self, colour: u32, alpha: u32) -> bool {
        self.rgb.contains(&colour) || self.rgb[2] == alpha || self.alpha.contains(&colour)
    }

    fn levels(&self) -> bool {
        self.rgb[2] == 13 || self.alpha[2] == 0
    }

    /// Nothing is multiplied: what is added is all there is.
    fn is_sum(&self) -> [bool; 2] {
        let rgb = self.rgb[2] >= 16 || self.rgb[0] == self.rgb[1] && self.rgb[0] < 6;
        let alpha = self.alpha[2] == 7 || self.alpha[0] == self.alpha[1];
        [rgb, alpha]
    }
}

/// Numbers no one could tell from noise, the same for all who draw.
pub fn noise(x: i32, y: i32, n: u32) -> i32 {
    let v = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ n.wrapping_mul(0xC2B2_AE3D);
    let v = (v ^ v >> 15).wrapping_mul(0x2545_F491);
    (v >> 16) as i32
}

/// A whole number brought to S10.5 as texture coordinates are kept.
pub fn limit(v: i32) -> i32 {
    if v & 0x40000 != 0 {
        return 0x7FFF;
    }
    if v & 0x20000 != 0 {
        return 0x8000;
    }
    match v & 0x18000 {
        0x8000 => 0x7FFF,
        0x10000 => 0x8000,
        _ => v & 0xFFFF,
    }
}

/// S and T of a pixel, divided by W when there is perspective: 17 bits, and
/// two that say it went over or under.
#[inline(always)]
pub fn divided([s, t, w]: [i32; 3], perspective: bool) -> [i32; 2] {
    let (s, t) = (s >> 16, t >> 16);
    if !perspective {
        return [s & 0x1FFFF, t & 0x1FFFF];
    }
    let w = w >> 16;
    let none = w <= 0;
    let entry = tables().reciprocal[w as usize & 0x7FFF] as i32;
    let (shift, factor) = (entry & 15, entry >> 4);
    let mask = ((1 << 30) - 1) & -((1 << 29) >> shift);
    [s, t].map(|v| {
        let product = v * factor;
        let beyond = product & mask;
        let v = if shift != 14 {
            product >> (13 - shift)
        } else {
            product << 1
        };
        let flag = if none || beyond != 0 && beyond != mask && product & 1 << 29 == 0 {
            2 << 17
        } else if beyond != 0 && beyond != mask {
            1 << 17
        } else {
            0
        };
        v & 0x1FFFF | flag
    })
}

/// What the modes and the combiner come to: made when they change.
#[derive(Clone, Debug)]
pub struct Plan {
    pub of: (Modes, u64),
    two: bool,
    pub combine: [Combine; 2],
    sums: [[bool; 2]; 2],
    /// The blender's four choices, for its two cycles.
    blend: [[u32; 4]; 2],
    pub textures: [bool; 2],
    pub leveled: bool,
    pub shaded: bool,
    shade_alpha: bool,
    noisy: bool,
    /// Memory's colours, or how much of it is covered, count.
    memory: bool,
    /// The varying values that matter.
    used: [bool; 8],
}

impl Default for Plan {
    fn default() -> Self {
        Self::new(Modes::default(), 0)
    }
}

impl Plan {
    pub fn new(modes: Modes, combine: u64) -> Self {
        let two = modes.cycle() == TWO_CYCLE;
        let c = [Combine::new(combine, false), Combine::new(combine, true)];
        let textures = if two {
            // (The second cycle has them the other way around.)
            [
                c[0].reads(1, 8) || c[1].reads(2, 9) || modes.bit(41),
                c[0].reads(2, 9) || c[1].reads(1, 8),
            ]
        } else {
            [c[1].reads(1, 8) || c[1].reads(2, 9), false]
        };
        let blend = [30, 28].map(|k| [k, k - 4, k - 8, k - 12].map(|k| modes.two(k)));
        let cycles = if two { &c[..] } else { &c[1..] };
        let blends = if two { &blend[..] } else { &blend[..1] };
        let leveled = modes.bit(48) || c.iter().any(Combine::levels);
        let shade_alpha = blends.iter().any(|b| b[1] == 2);
        let shaded = shade_alpha || cycles.iter().any(|c| c.reads(4, 11));
        let textured = textures[0] || textures[1] || leveled;
        let mut used = [shaded; 8];
        (used[S], used[T], used[W]) = (textured, textured, textured && modes.bit(51));
        used[Z] = !modes.bit(2) && (modes.bit(4) || modes.bit(5));
        Self {
            of: (modes, combine),
            two,
            combine: c,
            sums: c.map(|c| c.is_sum()),
            blend,
            textures,
            leveled: leveled && textured,
            shaded,
            shade_alpha,
            noisy: modes.two(38) == 2
                || modes.two(36) == 2
                || modes.bit(0) && modes.bit(1)
                || cycles.iter().any(|c| c.rgb[0] == 7),
            memory: modes.bit(6)
                || blends
                    .iter()
                    .any(|b| b.contains(&1) && (b[0] == 1 || b[2] == 1 || b[3] == 1)),
            used,
        }
    }
}

/// Pixels waiting to be drawn.
#[derive(Default)]
struct Group {
    n: usize,
    x: Wide,
    y: Wide,
    samples: [u8; LANES],
    at: [Wide; 8],
}

/// How steep old depth is to new, by its code (4 bits) and how precise it is
/// (2): from what the new one's is.
type Steepness = [(i32, bool); 64];

fn steeper(dz: i32) -> Steepness {
    std::array::from_fn(|k| {
        let (code, precision) = (k >> 2, k & 3);
        let mut old = 1 << code;
        let mut coplanar = false;
        if precision < 3 {
            if old == 0x8000 {
                coplanar = true;
                old = 0xFFFF;
            } else {
                old = (old << 1).max(16 >> precision);
            }
        }
        // (The highest bit of either.)
        let both: i32 = dz | old;
        (1 << both.ilog2() << 3, coplanar)
    })
}

/// What of a drawing stays the same over its pixels.
struct Draw<'a> {
    ram: &'a mut Ram,
    hidden: &'a mut [u8],
    sampler: Sampler<'a>,
    tiles: &'a [Tile; 8],
    state: &'a State,
    plan: &'a Plan,
    edges: &'a Edges,
    number: u32,
    dz_code: i32,
    steeper: Steepness,
    step: [i32; 8],
    /// Pixels that may be drawn at once.
    most: usize,
    group: Group,
}

/// Whether lines, or depth and colours, share memory: pixels are then to be
/// drawn one after the other.
pub fn in_order(state: &State, edges: &Edges) -> bool {
    let [_, size, width, image] = state.image;
    let modes = state.modes;
    let cycle = modes.cycle();
    let depth = cycle < COPY && (modes.bit(4) || modes.bit(5));
    // (As far as it is drawn: each pixel's depth and colour are at the same
    // place when they are one.)
    let lines = (edges.y[0].min(state.scissor[3]).max(0) as u32).div_ceil(4);
    let meet = match state.z_image.checked_sub(image) {
        Some(after) => after < lines * (width << size.max(1) >> 1),
        None => image - state.z_image < lines * 2 * width,
    };
    let shared = depth && meet && !(state.z_image == image && size == 2);
    let right = state.scissor[2];
    let last = if cycle < COPY {
        ((right + 3) >> 2) - 1
    } else if edges.slope == [0; 3] {
        // (Fills and copies draw the scissor's own pixel too.)
        (right >> 2).min(edges.x.iter().max().map_or(0, |x| x >> 16))
    } else {
        right >> 2
    };
    shared || last >= width as i32
}

impl Rdp {
    /// Draws, in software.
    pub fn fill(&mut self, ram: &mut Ram, edges: &Edges) {
        #[cfg(test)]
        if self.slowly && self.state.modes.cycle() < COPY {
            return self.fill_slowly(ram, edges);
        }
        let state = &self.state;
        let modes = state.modes;
        self.drawn = self.drawn.wrapping_add(1);
        if self.plan.of != (modes, state.combine) {
            self.plan = Plan::new(modes, state.combine);
        }
        let dz = if modes.bit(2) {
            state.primitive_dz
        } else {
            steepness(edges.dx[Z], edges.dy[Z])
        };
        let mut draw = Draw {
            ram,
            hidden: &mut self.hidden,
            sampler: Sampler {
                tmem: &self.tmem,
                palette: modes.bit(47),
                grey: modes.bit(46),
            },
            tiles: &self.tiles,
            state,
            plan: &self.plan,
            edges,
            number: self.drawn,
            dz_code: if dz <= 0 { 0 } else { dz.ilog2() as i32 },
            steeper: if modes.bit(4) { steeper(dz) } else { [(0, false); 64] },
            step: edges.dx.map(|d| {
                let d = d & !0x1F;
                if edges.left { d } else { d.wrapping_neg() }
            }),
            most: if in_order(state, edges) { 1 } else { LANES },
            group: Group::default(),
        };
        edges.walk(state, |span| match modes.cycle() {
            FILL => draw.filled(span),
            COPY => draw.copied(span),
            _ => draw.line(span),
        });
        draw.finish();
    }
}

/// Half a texel, in a coordinate's fraction.
const MIDDLE: i32 = 0x10;

impl Draw<'_> {
    fn place(&self, x: i32, y: i32) -> u32 {
        let [_, _, width, _] = self.state.image;
        (y as u32).wrapping_mul(width).wrapping_add(x as u32)
    }

    fn put16(&mut self, at: u32, v: u32, hidden: u8) {
        let at = at & 0xFF_FFFE;
        self.ram.write16(at as usize, v as u16);
        if let Some(h) = self.hidden.get_mut(at as usize >> 1) {
            *h = hidden;
        }
    }

    fn filled(&mut self, span: &Span) {
        let [_, size, _, base] = self.state.image;
        let c = self.state.fill;
        let (from, to) = if self.edges.left {
            (span.major, span.minor)
        } else {
            (span.minor, span.major)
        };
        if from > to {
            return;
        }
        let ninth = |v: u32| if v & 1 != 0 { 3 } else { 0 };
        let first = base.wrapping_add(self.place(from, span.y) << size >> 1);
        let bytes = (to - from + 1) as u32 * (1 << size >> 1);
        let inside = first & 0xFF_FFFF == first && (first + bytes) as usize <= self.ram.len();
        if size >= 2 && inside && first & 3 == 0 {
            // Whole words, which hold the colour as it is given.
            let (at, n) = (first as usize, bytes as usize);
            for w in self.ram.bytes[at..at + (n & !3)].as_chunks_mut::<4>().0 {
                *w = c.to_le_bytes();
            }
            let both = [ninth(c >> 16), ninth(c)];
            for h in self.hidden[at >> 1..(at + (n & !3)) >> 1].as_chunks_mut::<2>().0 {
                *h = both;
            }
            if n & 2 != 0 {
                self.put16(first + bytes - 2, c >> 16, ninth(c >> 16));
            }
            return;
        }
        for x in from..=to {
            let p = self.place(x, span.y);
            match size {
                1 => {
                    let at = base.wrapping_add(p) & 0xFF_FFFF;
                    self.ram.write8(at as usize, (c >> (8 * (!at & 3))) as u8);
                }
                2 => {
                    let at = base.wrapping_add(2 * p);
                    let v = c >> if at & 2 == 0 { 16 } else { 0 } & 0xFFFF;
                    self.put16(at, v, ninth(v));
                }
                3 => {
                    let at = base.wrapping_add(4 * p);
                    let (high, low) = (c >> 16, c & 0xFFFF);
                    self.put16(at, high, ninth(high));
                    self.put16(at + 2, low, ninth(low));
                }
                _ => {}
            }
        }
    }

    /// Texels as they are, four at a time.
    fn copied(&mut self, span: &Span) {
        let modes = self.state.modes;
        let [_, size, _, base] = self.state.image;
        if size != 1 && size != 2 {
            // (The console hangs.)
            return;
        }
        let tile = self.tiles[self.edges.tile];
        let side = if self.edges.left { 1 } else { -1 };
        let length = (span.minor - span.major) * side;
        let skipped = (span.major - span.from) * side;
        for k in 0..=length {
            let x = span.major + k * side;
            // (A step is four pixels': the ones between are its texels'.)
            let along = k + skipped.max(0);
            let at = [S, T, W].map(|n| span.at[n].wrapping_add(self.step[n].wrapping_mul(along >> 2)));
            let [s, t] = divided(at, modes.bit(51)).map(limit);
            let (mut s, over_s) = shifted(s, &tile, 0);
            let (t, over_t) = shifted(t, &tile, 1);
            s += (along & 3) << 5;
            let s = masked(clamped(s, 0, &tile, over_s).0, &tile, 0).0;
            let t = masked(clamped(t, 1, &tile, over_t).0, &tile, 1).0;
            let raw = self.sampler.raw(&tile, s, t);
            let p = self.place(x, span.y);
            if size == 1 {
                let v = match tile.size {
                    0 => raw * 0x11,
                    1 => raw,
                    _ => raw >> 8,
                };
                if modes.bit(0) && v < self.state.blend[3].max(1) as u32 {
                    continue;
                }
                self.ram.write8((base.wrapping_add(p) & 0xFF_FFFF) as usize, v as u8);
                continue;
            }
            let v = if self.sampler.palette {
                self.sampler.looked_up(match tile.size {
                    0 => tile.palette << 4 | raw,
                    1 => raw,
                    _ => raw >> 8,
                })
            } else {
                match tile.size {
                    0 => raw * 0x1111,
                    1 => raw * 0x101,
                    _ => raw,
                }
            };
            if modes.bit(0) && v & 1 == 0 {
                continue;
            }
            self.put16(base.wrapping_add(2 * p), v, if v & 1 != 0 { 3 } else { 0 });
        }
    }

    fn line(&mut self, span: &Span) {
        let left = self.edges.left;
        let side = if left { 1 } else { -1 };
        let length = (span.minor - span.major) * side;
        let skipped = (span.major - span.from) * side;
        // The pixels all of whose samples are covered, by their places.
        let mut whole = [i32::MIN, i32::MAX];
        for (edges, empty) in span.edges.iter().zip(span.empty) {
            let (from, to) = if left {
                (edges[0], edges[1])
            } else {
                (edges[1], edges[0])
            };
            whole = if empty {
                [i32::MAX, i32::MIN]
            } else {
                [whole[0].max((from + 7) >> 3), whole[1].min((to >> 3) - 1)]
            };
            if empty {
                break;
            }
        }
        let mut k = 0;
        while k <= length {
            let x = span.major + k * side;
            let g = &mut self.group;
            let n = g.n;
            let count;
            if (whole[0]..=whole[1]).contains(&x) {
                let rest = if left { whole[1] - x } else { x - whole[0] }.min(length - k) + 1;
                count = (self.most - n).min(rest as usize);
                g.samples[n..n + count].fill(0xFF);
            } else {
                let samples = span.samples(x, left);
                if samples == 0 {
                    k += 1;
                    continue;
                }
                g.samples[n] = samples;
                count = 1;
            }
            let along = skipped + k;
            if n == 0 && count == LANES {
                g.x = RAMP * side + x;
                g.y = Wide::all(span.y);
                for v in (0..8).filter(|v| self.plan.used[*v]) {
                    let step = self.step[v];
                    g.at[v] = RAMP * step + span.at[v].wrapping_add(step.wrapping_mul(along));
                }
            } else {
                for j in 0..count {
                    g.x.0[n + j] = x + j as i32 * side;
                    g.y.0[n + j] = span.y;
                }
                for v in (0..8).filter(|v| self.plan.used[*v]) {
                    let step = self.step[v];
                    let mut at = span.at[v].wrapping_add(step.wrapping_mul(along));
                    for j in 0..count {
                        g.at[v].0[n + j] = at;
                        at = at.wrapping_add(step);
                    }
                }
            }
            g.n += count;
            k += count as i32;
            if g.n >= self.most {
                self.finish();
            }
        }
    }

    fn finish(&mut self) {
        if self.group.n > 0 {
            let group = std::mem::take(&mut self.group);
            self.pixels(&group);
        }
    }

    /// Which tiles each has, and how far between them, by how fast the
    /// texture's place changes.
    fn level(&self, at: &[Wide; 3], here: &[Wide; 2]) -> ([[usize; LANES]; 2], Wide) {
        let s = self.state;
        let modes = s.modes;
        let (sharpen, detail) = (modes.bit(49), modes.bit(50));
        let perspective = modes.bit(51);
        let across = [S, T, W].map(|k| self.step[k]);
        let down = [S, T, W].map(|k| self.edges.dy[k] & !0x7FFF);
        let mut most = Wide::all(0);
        for d in [across, down] {
            let next = divide_all(&std::array::from_fn(|k| at[k] + d[k]), perspective);
            for k in 0..2 {
                let d = next[k].signed(17) - here[k].signed(17);
                let d = d.has(0x20000).choose(!d & 0x1FFFF, d);
                most = most.max(d);
            }
        }
        let over = (here[0] | here[1]).has(0x60000);
        let lod = (most & 0x7FFF) | (most.has(0x1C000) & 0x4000);
        let lod = (lod.has(0x4000) | over).choose(Wide::all(0x7FFF), lod.max(Wide::all(s.least_level)));
        let first = self.edges.tile;
        let mut tiles = [[first; LANES], [(first + 1) & 7; LANES]];
        let mut fractions = Wide::all(0);
        for k in 0..LANES {
            let lod = lod.0[k];
            let near = lod < 32;
            let level = match lod >> 5 & 0xFF {
                0 => 0,
                v => v.ilog2() as i32,
            };
            let far = lod & 0x6000 != 0 || level >= self.edges.levels;
            let mut fraction = (lod << 3) >> level & 0xFF;
            if !sharpen && !detail {
                if far {
                    fraction = 0xFF;
                } else if near {
                    fraction = 0;
                }
            }
            if sharpen && near {
                fraction |= 0x100;
            }
            fractions.0[k] = fraction;
            if !modes.bit(48) {
                continue;
            }
            let level = if far { self.edges.levels } else { level } as usize;
            let base = first + level;
            let (a, b) = if detail {
                let a = if near { base } else { base + 1 };
                (a, if !far && !near { base + 2 } else { base + 1 })
            } else {
                (base, if far || !sharpen && near { base } else { base + 1 })
            };
            (tiles[0][k], tiles[1][k]) = (a & 7, b & 7);
        }
        (tiles, fractions)
    }

    /// The texels of each pixel's own tile.
    fn textures(
        &self,
        place: &[Wide; 2],
        tiles: &[usize; LANES],
        second: bool,
        previous: &Colours,
        n: usize,
    ) -> Colours {
        let first = tiles[0];
        let mut all = self.texture(place, &self.tiles[first], second, previous);
        let mut done = 1u32 << first;
        for &tile in &tiles[1..n] {
            if done >> tile & 1 == 0 {
                done |= 1 << tile;
                let own = Wide(tiles.map(|t| -i32::from(t == tile)));
                let others = self.texture(place, &self.tiles[tile], second, previous);
                for (all, other) in all.iter_mut().zip(others) {
                    *all = own.choose(other, *all);
                }
            }
        }
        all
    }

    fn texture(&self, place: &[Wide; 2], tile: &Tile, second: bool, previous: &Colours) -> Colours {
        let modes = self.state.modes;
        let filtered = modes.bit(if second { 42 } else { 43 });
        let convert = second && modes.bit(41);
        if tile.format == YUV || !filtered || convert {
            // (Few do: one at a time.)
            let mut all = NONE;
            for k in 0..LANES {
                let before = previous.map(|c| c.0[k]);
                let t = one_texture(
                    self.state,
                    &self.sampler,
                    [place[0].0[k], place[1].0[k]],
                    tile,
                    second,
                    &before,
                );
                (0..4).for_each(|c| all[c].0[k] = t[c]);
            }
            return all;
        }
        let [(x, fx, dx), (y, fy, dy)] = [0, 1].map(|axis| {
            let (v, over) = shift_all(place[axis], tile, axis);
            let (v, fraction) = clamp_all(v, axis, tile, over);
            let (v, next) = mask_all(v, tile, axis);
            (v, fraction, next)
        });
        let apart = |p: Wide| [24, 16, 8, 0].map(|k| p.right(k) & 0xFF);
        if !modes.bit(45) || !(fx | fy).any() {
            return apart(self.sampler.many(tile, &x, &y));
        }
        let upper = (fx + fy).above(0x1F);
        let (x1, y1) = (x + dx, y + dy);
        let corner = apart(self.sampler.many(tile, &upper.choose(x1, x), &upper.choose(y1, y)));
        let a = apart(self.sampler.many(tile, &upper.choose(x, x1), &upper.choose(y1, y)));
        let b = apart(self.sampler.many(tile, &upper.choose(x1, x), &upper.choose(y, y1)));
        let ga = upper.choose(-fx + 0x20, fx);
        let gb = upper.choose(-fy + 0x20, fy);
        let mut all: Colours = std::array::from_fn(|k| {
            (corner[k] + (ga * (a[k] - corner[k]) + gb * (b[k] - corner[k]) + 0x10).right(5)) & 0x1FF
        });
        if modes.bit(44) {
            let middle = fx.is(MIDDLE) & fy.is(MIDDLE);
            if middle.any() {
                // (Upper: the corner is the last, and `a` and `b` the two
                // others.)
                let first = apart(self.sampler.many(tile, &x, &y));
                for k in 0..4 {
                    all[k] = middle.choose((first[k] + a[k] + b[k] + corner[k] + 2).right(2) & 0x1FF, all[k]);
                }
            }
        }
        all
    }

    fn pixels(&mut self, g: &Group) {
        let t = tables();
        let (s, plan, edges) = (self.state, self.plan, self.edges);
        let modes = s.modes;
        let mut live = RAMP.below(g.n as i32);
        let whole = g.samples == [0xFF; LANES];
        let covered = g.samples.map(|m| t.covered[usize::from(m)]);
        let [mut count, over, down] = std::array::from_fn(|k| Wide(covered.map(|c| c[k].into())));
        // Colours and depth, at the first sample covered.
        let corrected = |k: usize, shift: u32| {
            let v = g.at[k].right(shift);
            if whole {
                return v.right(2);
            }
            (v.left(2) + over * (self.step[k] >> shift) + down * (edges.dy[k] >> shift)).right(4)
        };
        let mut shade = NONE;
        if plan.shaded {
            shade = std::array::from_fn(|k| held(corrected(k, 14)));
        }
        let z = if modes.bit(2) {
            Wide::all(s.primitive_z)
        } else if plan.used[Z] {
            let z = if whole {
                g.at[Z].right(13)
            } else {
                let v = g.at[Z].right(10).left(2);
                (v + over * (self.step[Z] >> 10) + down * (edges.dy[Z] >> 10)).right(5)
            };
            (((z + 0x20000) & 0x7_FFFF) - 0x20000)
                .max(Wide::all(0))
                .min(Wide::all(0x3_FFFF))
        } else {
            Wide::all(0)
        };
        let random = if plan.noisy {
            Wide(std::array::from_fn(|k| noise(g.x.0[k], g.y.0[k], self.number)))
        } else {
            Wide::all(0)
        };

        // Texture.
        let mut texels = [NONE; 2];
        let mut level = Wide::all(0);
        if plan.textures[0] || plan.textures[1] || plan.leveled {
            let at = [g.at[S], g.at[T], g.at[W]];
            let place = divide_all(&at, modes.bit(51));
            let first = edges.tile;
            let mut tiles = [[first; LANES], [(first + 1) & 7; LANES]];
            if plan.leveled {
                (tiles, level) = self.level(&at, &place);
            }
            let place = place.map(limit_all);
            if plan.textures[0] {
                texels[0] = self.textures(&place, &tiles[0], false, &NONE, g.n);
            }
            if plan.textures[1] {
                texels[1] = self.textures(&place, &tiles[1], true, &texels[0], g.n);
            }
        }

        // Combiner.
        let mut inputs = Inputs {
            colours: [
                NONE,
                texels[0],
                texels[1],
                s.primitive.map(Wide::all),
                shade,
                s.environment.map(Wide::all),
            ],
            level,
            noise: (random & 7).left(6) | 0x20,
            state: s,
        };
        if plan.two {
            inputs.colours[0] = inputs.run(&plan.combine[0], plan.sums[0]);
            inputs.colours.swap(1, 2);
        } else {
            inputs.colours[2] = texels[0];
        }
        let raw = inputs.run(&plan.combine[1], plan.sums[1]);
        let mut pixel = raw.map(held);
        if modes.bit(40) {
            // Chroma key: how far inside the width the colour is.
            let inside: [Wide; 3] = std::array::from_fn(|k| {
                let v = raw[k].signed(9);
                -v.max(-v) + s.key[k][0]
            });
            let least = inside[0].min(inside[1]).min(inside[2]);
            pixel[3] = least.max(Wide::all(0)).min(Wide::all(0xFF));
        }

        // Dither.
        let (colours, alphas) = (modes.two(38), modes.two(36));
        let pattern = {
            let cells = if colours & 1 == 0 { &MAGIC } else { &BAYER };
            let cell = (g.y & 3).left(2) | g.x & 3;
            cell.map(|c| cells[c as usize & 15])
        };
        let dither = match colours {
            0 | 1 => [pattern; 3],
            2 => [random & 7, random.right(3) & 7, random.right(6) & 7],
            _ => [Wide::all(7); 3],
        };
        let alpha_dither = match alphas {
            0 => pattern,
            1 => !pattern & 7,
            2 => random.right(9) & 7,
            _ => Wide::all(0),
        };
        // (Full is a little over, for it to multiply as one.)
        let full = pixel[3] - pixel[3].is(0xFF);
        let most = Wide::all(0xFF);
        let scaled = (full * count + 4).right(3);
        pixel[3] = if modes.bit(13) {
            if modes.bit(12) { scaled } else { count.left(5) }.min(most)
        } else {
            (full + alpha_dither).min(most)
        };
        if modes.bit(12) {
            count = scaled.right(5) & 15;
        }
        if plan.shade_alpha {
            shade[3] = (shade[3] + alpha_dither).min(most);
        }
        if modes.bit(0) {
            let least = if modes.bit(1) {
                random.right(4) & 0xFF
            } else {
                Wide::all(s.blend[3])
            };
            live = live & !pixel[3].less(least);
        }
        live = live
            & if modes.bit(3) {
                !count.is(0)
            } else {
                Wide(g.samples.map(|m| -i32::from(m >> 7)))
            };
        if !live.any() {
            return;
        }

        // Memory, as it is.
        let [format, size, width, base] = s.image;
        let p = g.y * width as i32 + g.x;
        let places = (p.left(size).right(1) + base as i32) & (0xFF_FFFF & !((1 << size >> 1) - 1));
        let mut memory = NONE;
        let mut there = Wide::all(7);
        if plan.memory {
            let (c, part) = self.read(&places, format, size);
            (memory[0], memory[1], memory[2]) = (c[0], c[1], c[2]);
            if modes.bit(6) {
                there = part;
            }
        }
        memory[3] = there.left(5);

        // Depth.
        let forced = modes.bit(14);
        let total = there + count;
        let overflow = total.has(8);
        let mut blends = if forced {
            Wide::all(-1)
        } else if modes.bit(3) {
            !overflow
        } else {
            Wide::all(0)
        };
        let z_at = (p.left(1) + s.z_image as i32) & 0xFF_FFFE;
        let mut shifts = [Wide::all(0), Wide::all((0xF - self.dz_code).min(4))];
        if modes.bit(4) {
            let (mut old, mut code) = (Wide::all(0), Wide::all(0));
            let (mut steep, mut coplanar) = (Wide::all(0), Wide::all(0));
            for k in 0..g.n {
                let at = z_at.0[k] as usize;
                let word = u32::from(self.ram.read16(at));
                let hidden = u32::from(self.hidden.get(at >> 1).copied().unwrap_or(0));
                let exponent = word as usize >> 13 & 7;
                old.0[k] = ((word >> 2 & 0x7FF) << Z_SHIFT[exponent]) as i32 + Z_BASE[exponent];
                let c = (word & 3) << 2 | hidden;
                code.0[k] = c as i32;
                let (v, flat) = self.steeper[(c as usize & 15) << 2 | exponent.min(3)];
                (steep.0[k], coplanar.0[k]) = (v, -i32::from(flat));
            }
            let held = |v: Wide| v.max(Wide::all(0)).min(Wide::all(4));
            shifts = [held(-code + self.dz_code), held(code - self.dz_code)];
            let farther = coplanar | !(z + steep).less(old);
            let nearer = coplanar | !old.less(z - steep);
            let infront = z.less(old);
            let nothing = old.is(0x3_FFFF);
            if !forced {
                blends = blends & farther;
            }
            let passes = match modes.two(10) {
                n @ (0 | 1) => {
                    let plain = nothing | overflow.choose(infront, nearer);
                    let through = infront & farther & overflow;
                    if n == 1 && through.any() {
                        // Surfaces that cross: how much of it is in front.
                        for k in (0..g.n).filter(|k| through.0[*k] != 0) {
                            let code = ((steep.0[k] & 0xFFFF).max(1) as u32).ilog2();
                            let part = ((old.0[k] >> code) - (z.0[k] >> code)) & 15;
                            count.0[k] = (part * count.0[k]) >> 3 & 15;
                        }
                        plain | through
                    } else {
                        plain
                    }
                }
                2 => infront | nothing,
                _ => farther & nearer & !nothing,
            };
            live = live & passes;
            if !live.any() {
                return;
            }
        }

        // Blender.
        let constants = [s.blend.map(Wide::all), s.fog.map(Wide::all)];
        let blender = Blender {
            memory: &memory,
            constants: &constants,
            pixel: &pixel[3],
            shade: &shade[3],
            fog: s.fog[3],
            shifts: &shifts,
        };
        let mut source = pixel;
        let last = &plan.blend[usize::from(plan.two)];
        if plan.two {
            source = blender.mixed(&plan.blend[0], &pixel, false);
        }
        let opaque = last[1] == 0 && last[3] == 0;
        let plain = if opaque { !blends | pixel[3].is(0xFF) } else { !blends };
        let first = *blender.choose(last[0], &source);
        let mut c = first;
        if !(plain | !live).every() {
            let mixed = blender.mixed(last, &source, !forced);
            c = std::array::from_fn(|k| plain.choose(first[k], mixed[k]));
        }
        if modes.bit(7) && !(overflow | !live).every() {
            let other = blender.choose(last[2], &source);
            c = std::array::from_fn(|k| overflow.choose(c[k], other[k]));
        }
        for k in 0..3 {
            let up = dither[k].less(c[k] & 7);
            let next = ((c[k] & 0xF8) + 8).min(Wide::all(0xFF));
            c[k] = up.choose(next, c[k]);
        }

        // And to memory.
        let total = there + count;
        let all = match modes.two(8) {
            0 => {
                let own = count - 1;
                let alone = own & 7 | own.has(8) & 7;
                let sum = total & 7 | total.has(8) & 7;
                blends.choose(sum, alone)
            }
            1 => total & 7,
            2 => Wide::all(7),
            _ => there,
        };
        self.write(&places, &live, g.n, format, size, &c, &all);
        if modes.bit(5) {
            let code = self.dz_code as u32;
            let (packed, low) = (pack_all(z).left(2) | (code >> 2) as i32, (code & 3) as u8);
            for k in (0..g.n).filter(|k| live.0[*k] != 0) {
                self.put16(z_at.0[k] as u32, packed.0[k] as u32, low);
            }
        }
    }

    /// The colours there are, and how much of each is covered.
    fn read(&self, places: &Wide, format: u32, size: u32) -> ([Wide; 3], Wide) {
        match size {
            2 => {
                let v = places.map(|at| self.ram.read16(at as usize).into());
                let hidden = places.map(|at| self.hidden.get(at as usize >> 1).copied().unwrap_or(0).into());
                if format == 0 {
                    let c = [
                        v.right(8) & 0xF8 | v.right(13),
                        v.right(3) & 0xF8 | v.right(8) & 7,
                        v.left(2) & 0xF8 | v.right(3) & 7,
                    ];
                    (c, (v & 1).left(2) | hidden)
                } else {
                    ([v.right(8); 3], v.right(5) & 7)
                }
            }
            3 => {
                let v = places.map(|at| self.ram.read32(at as usize) as i32);
                (
                    [v.right(24) & 0xFF, v.right(16) & 0xFF, v.right(8) & 0xFF],
                    v.right(5) & 7,
                )
            }
            _ => ([places.map(|at| self.ram.read8(at as usize).into()); 3], Wide::all(7)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write(&mut self, places: &Wide, live: &Wide, n: usize, format: u32, size: u32, c: &Colours, all: &Wide) {
        let lanes = (0..n).filter(|k| live.0[*k] != 0);
        match size {
            2 => {
                let v = if format == 0 {
                    (c[0] & 0xF8).left(8) | (c[1] & 0xF8).left(3) | (c[2] & 0xF8).right(2) | all.right(2)
                } else {
                    c[0].left(8) | all.left(5)
                };
                for k in lanes {
                    self.put16(places.0[k] as u32, v.0[k] as u32, (all.0[k] & 3) as u8);
                }
            }
            3 => {
                let high = c[0].left(8) | c[1];
                let low = c[2].left(8) | all.left(5);
                for k in lanes {
                    let at = places.0[k] as u32;
                    self.put16(at, high.0[k] as u32, if high.0[k] & 1 != 0 { 3 } else { 0 });
                    self.put16(at + 2, low.0[k] as u32, 0);
                }
            }
            1 => lanes.for_each(|k| self.ram.write8(places.0[k] as usize, c[0].0[k] as u8)),
            _ => {}
        }
    }
}

/// What a pixel's combiner takes from.
struct Inputs<'a> {
    /// Combined, the two texels, primitive, shade, environment.
    colours: [Colours; 6],
    level: Wide,
    noise: Wide,
    state: &'a State,
}

impl Inputs<'_> {
    #[inline(always)]
    fn run(&self, c: &Combine, sums: [bool; 2]) -> Colours {
        let s = self.state;
        let one = Wide::all(0x100);
        let mut out = NONE;
        for k in 0..3 {
            let d = match c.rgb[3] {
                n @ 0..=5 => self.colours[n as usize][k],
                6 => one,
                _ => Wide::all(0),
            };
            if sums[0] {
                out[k] = d & 0x1FF;
                continue;
            }
            let a = match c.rgb[0] {
                n @ 0..=5 => self.colours[n as usize][k],
                6 => one,
                7 => self.noise,
                _ => Wide::all(0),
            };
            let b = match c.rgb[1] {
                n @ 0..=5 => self.colours[n as usize][k],
                6 => Wide::all(s.key[k][1]),
                7 => Wide::all(s.convert[4]),
                _ => Wide::all(0),
            };
            let m = match c.rgb[2] {
                n @ 0..=5 => self.colours[n as usize][k],
                6 => Wide::all(s.key[k][2]),
                n @ 7..=12 => self.colours[n as usize - 7][3],
                13 => self.level,
                14 => Wide::all(s.level_fraction),
                15 => Wide::all(s.convert[5]),
                _ => Wide::all(0),
            };
            out[k] = equation(a, b, m, d);
        }
        let alpha = |n: u32| match n {
            0..=5 => self.colours[n as usize][3],
            6 => one,
            _ => Wide::all(0),
        };
        let d = alpha(c.alpha[3]);
        out[3] = if sums[1] {
            d & 0x1FF
        } else {
            let m = match c.alpha[2] {
                0 => self.level,
                6 => Wide::all(s.level_fraction),
                n => alpha(n),
            };
            equation(alpha(c.alpha[0]), alpha(c.alpha[1]), m, d)
        };
        out
    }
}

#[inline(always)]
fn equation(a: Wide, b: Wide, c: Wide, d: Wide) -> Wide {
    let extend = |v: Wide| ((v + 0x80) & 0x1FF) - 0x80;
    ((extend(a) - extend(b)) * c.signed(9) + extend(d).left(8) + 0x80).right(8) & 0x1FF
}

/// What the blender takes from.
struct Blender<'a> {
    memory: &'a Colours,
    /// Its own colour and the fog's.
    constants: &'a [Colours; 2],
    pixel: &'a Wide,
    shade: &'a Wide,
    fog: i32,
    shifts: &'a [Wide; 2],
}

impl Blender<'_> {
    fn choose<'a>(&'a self, n: u32, source: &'a Colours) -> &'a Colours {
        match n {
            0 => source,
            1 => self.memory,
            n => &self.constants[n as usize - 2],
        }
    }

    fn mixed(&self, c: &[u32; 4], source: &Colours, divide: bool) -> Colours {
        let (first, second) = (self.choose(c[0], source), self.choose(c[2], source));
        let a = match c[1] {
            0 => *self.pixel,
            1 => Wide::all(self.fog),
            2 => *self.shade,
            _ => Wide::all(0),
        };
        let b = match c[3] {
            0 => !a & 0xFF,
            1 => self.memory[3],
            2 => Wide::all(0xFF),
            _ => Wide::all(0),
        };
        let (mut a, mut b) = (a.right(3), b.right(3));
        if c[3] == 1 {
            let [x, y] = self.shifts;
            a = Wide(std::array::from_fn(|k| a.0[k] >> (x.0[k] & 31))) & 0x3C;
            b = Wide(std::array::from_fn(|k| b.0[k] >> (y.0[k] & 31))) | 3;
        }
        let sum = (a & !3) + (b & !3) + 4;
        let high = (sum.right(2) & 15).left(11);
        let mut out = NONE;
        for k in 0..3 {
            let v = first[k] * a + second[k] * (b + 1);
            out[k] = if divide {
                let divider = &tables().divider;
                (high | v.right(2) & 0x7FF).map(|n| divider[n as usize & 0x7FFF].into())
            } else {
                v.right(5) & 0xFF
            };
        }
        // (The alpha it had: nothing looks at it.)
        out
    }
}

#[inline(always)]
fn divide_all(at: &[Wide; 3], perspective: bool) -> [Wide; 2] {
    let mut out = [Wide::all(0); 2];
    if !perspective {
        return [at[0].right(16) & 0x1_FFFF, at[1].right(16) & 0x1_FFFF];
    }
    for k in 0..LANES {
        let [s, t] = divided([at[0].0[k], at[1].0[k], at[2].0[k]], true);
        (out[0].0[k], out[1].0[k]) = (s, t);
    }
    out
}

/// As `limit`.
#[inline(always)]
fn limit_all(v: Wide) -> Wide {
    let (most, least) = (Wide::all(0x7FFF), Wide::all(0x8000));
    let high = v & 0x1_8000;
    let near = high
        .is(0x8000)
        .choose(most, high.is(0x1_0000).choose(least, v & 0xFFFF));
    v.has(0x4_0000).choose(most, v.has(0x2_0000).choose(least, near))
}

/// Depth as it is kept: see `tables::z_packed`.
#[inline(always)]
fn pack_all(z: Wide) -> Wide {
    // Its ones from the top, up to seven: each counts for one, and for twice
    // as much (the last does not move it).
    let (mut exponent, mut by) = (Wide::all(0), Wide::all(1));
    for k in 1..=7 {
        let on = !z.below(0x4_0000 - (0x4_0000 >> k));
        exponent = exponent - on;
        if k < 7 {
            by = by + (on & (1 << (k - 1)));
        }
    }
    exponent.left(11) | (z * by).right(6) & 0x7FF
}

/// A texture's place on a tile, one at a time.
pub fn one_texture(
    s: &State,
    sampler: &Sampler,
    place: [i32; 2],
    tile: &Tile,
    second: bool,
    previous: &Texel,
) -> Texel {
    let modes = s.modes;
    let filtered = modes.bit(if second { 42 } else { 43 });
    let convert = second && modes.bit(41);
    let (x, over_x) = shifted(place[0], tile, 0);
    let (y, over_y) = shifted(place[1], tile, 1);
    let (x, fx) = clamped(x, 0, tile, over_x);
    let (y, fy) = clamped(y, 1, tile, over_y);
    let (x, dx) = masked(x, tile, 0);
    let (y, dy) = masked(y, tile, 1);
    if !modes.bit(45) {
        let t = sampler.fetch(tile, x, y);
        return if filtered {
            t
        } else {
            converted(s, if convert { previous } else { &t })
        };
    }
    let upper = fx + fy >= 0x20;
    if !filtered {
        let t = if convert { *previous } else { sampler.fetch(tile, x, y) };
        return converted(s, &t);
    }
    let t1 = sampler.fetch(tile, x + dx, y);
    let t2 = sampler.fetch(tile, x, y + dy);
    if modes.bit(44) && fx == MIDDLE && fy == MIDDLE {
        let (t0, t3) = (sampler.fetch(tile, x, y), sampler.fetch(tile, x + dx, y + dy));
        return std::array::from_fn(|k| (t0[k] + t1[k] + t2[k] + t3[k] + 2) >> 2 & 0x1FF);
    }
    let (corner, a, b, ga, gb) = if upper {
        (sampler.fetch(tile, x + dx, y + dy), t2, t1, 0x20 - fx, 0x20 - fy)
    } else {
        (sampler.fetch(tile, x, y), t1, t2, fx, fy)
    };
    if convert {
        let p = previous.map(|v| signed(v, 9));
        return std::array::from_fn(|k| {
            (p[2] + ((p[0] * (a[k] - corner[k]) + p[1] * (b[k] - corner[k]) + 0x80) >> 8)) & 0x1FF
        });
    }
    std::array::from_fn(|k| (corner[k] + ((ga * (a[k] - corner[k]) + gb * (b[k] - corner[k]) + 0x10) >> 5)) & 0x1FF)
}

/// From YUV.
fn converted(s: &State, t: &Texel) -> Texel {
    let k = &s.convert;
    let [u, v, y, _] = t.map(|v| signed(v, 9));
    [
        (y + ((k[0] * v + 0x80) >> 8)) & 0x1FF,
        (y + ((k[1] * u + k[2] * v + 0x80) >> 8)) & 0x1FF,
        (y + ((k[3] * u + 0x80) >> 8)) & 0x1FF,
        y & 0x1FF,
    ]
}

/// A coordinate at its tile's scale, and whether it is past its end.
pub fn shifted(v: i32, tile: &Tile, axis: usize) -> (i32, bool) {
    let shift = tile.shift[axis];
    let v = if shift < 11 {
        i32::from(v as i16) >> shift
    } else {
        i32::from((v << (16 - shift)) as i16)
    };
    let over = v >> 3 >= tile.high[axis];
    (v - (tile.low[axis] << 3), over)
}

#[inline(always)]
fn shift_all(v: Wide, tile: &Tile, axis: usize) -> (Wide, Wide) {
    let shift = tile.shift[axis];
    let v = if shift < 11 {
        v.signed(16).right(shift)
    } else {
        v.left(16 - shift).signed(16)
    };
    (v - (tile.low[axis] << 3), !v.right(3).below(tile.high[axis]))
}

/// The texel, kept in its tile if it should be, and how far past it.
pub fn clamped(v: i32, axis: usize, tile: &Tile, over: bool) -> (i32, i32) {
    if tile.clamp[axis] || tile.mask[axis] == 0 {
        if over {
            return (((tile.high[axis] >> 2) - (tile.low[axis] >> 2)) & 0x3FF, 0);
        }
        if v & 0x10000 != 0 {
            return (0, 0);
        }
    }
    (v >> 5, v & 0x1F)
}

#[inline(always)]
fn clamp_all(v: Wide, axis: usize, tile: &Tile, over: Wide) -> (Wide, Wide) {
    let (at, rest) = (v.right(5), v & 0x1F);
    if !tile.clamp[axis] && tile.mask[axis] != 0 {
        return (at, rest);
    }
    let last = Wide::all(((tile.high[axis] >> 2) - (tile.low[axis] >> 2)) & 0x3FF);
    let under = v.has(0x1_0000);
    (over.choose(last, at & !under), rest & !(over | under))
}

/// Repeated or mirrored; and how far the next one is.
pub fn masked(v: i32, tile: &Tile, axis: usize) -> (i32, i32) {
    let mask = tile.mask[axis];
    if mask == 0 {
        return (v & 0x1FFF, 1);
    }
    let count = mask.min(10);
    let kept = (1 << count) - 1;
    if tile.mirror[axis] {
        let back = v >> count & 1;
        let at = (v ^ -back) & kept;
        let step = if (at - back) & kept == kept { 0 } else { 1 - 2 * back };
        return (at, step);
    }
    let at = v & kept;
    (at, if at == kept { -kept } else { 1 })
}

#[inline(always)]
fn mask_all(v: Wide, tile: &Tile, axis: usize) -> (Wide, Wide) {
    let mask = tile.mask[axis];
    if mask == 0 {
        return (v & 0x1FFF, Wide::all(1));
    }
    let count = mask.min(10);
    let kept = (1 << count) - 1;
    if tile.mirror[axis] {
        let back = v.right(count) & 1;
        let at = (v ^ -back) & kept;
        let last = ((at - back) & kept).is(kept);
        return (at, (-back.left(1) + 1) & !last);
    }
    let at = v & kept;
    (at, at.is(kept).choose(Wide::all(-kept), Wide::all(1)))
}
