//! What `pixel` does, a pixel at a time and as it is described: what tests
//! compare the other to.

use super::edges::{Edges, S, Span, T, W, Z, steepness};
use super::pixel::{Combine, divided, limit, noise, one_texture};
use super::tables::{BAYER, MAGIC, tables, z_expanded, z_packed};
use super::texture::{Sampler, Texel};
use super::{Rdp, TWO_CYCLE, signed};
use crate::ram::Ram;

type Colour = [i32; 4];

/// Nine bits, of which the topmost quarter is under zero.
fn clamp9(v: i32) -> i32 {
    match v >> 7 & 3 {
        0 | 1 => v & 0xFF,
        2 => 0xFF,
        _ => 0,
    }
}

fn extend9(v: i32) -> i32 {
    if v & 0x180 == 0x180 { v | !0x1FF } else { v & 0x1FF }
}

/// What a pixel's combiner takes from.
struct Inputs {
    combined: Colour,
    texels: [Colour; 2],
    primitive: Colour,
    shade: Colour,
    environment: Colour,
    level: i32,
    level_fraction: i32,
    noise: i32,
    convert: [i32; 2],
    key: [[i32; 3]; 3],
}

impl Inputs {
    fn colour(&self, n: u32) -> Option<&Colour> {
        Some(match n {
            0 => &self.combined,
            1 => &self.texels[0],
            2 => &self.texels[1],
            3 => &self.primitive,
            4 => &self.shade,
            5 => &self.environment,
            _ => return None,
        })
    }

    fn run(&self, c: &Combine) -> Colour {
        let mut out = [0; 4];
        for k in 0..3 {
            let a = match self.colour(c.rgb[0]) {
                Some(v) => v[k],
                None => match c.rgb[0] {
                    6 => 0x100,
                    7 => self.noise,
                    _ => 0,
                },
            };
            let b = match self.colour(c.rgb[1]) {
                Some(v) => v[k],
                None => match c.rgb[1] {
                    6 => self.key[k][1],
                    7 => self.convert[0],
                    _ => 0,
                },
            };
            let m = match self.colour(c.rgb[2]) {
                Some(v) => v[k],
                None => match c.rgb[2] {
                    6 => self.key[k][2],
                    n @ 7..=12 => self.colour(n - 7).map_or(0, |v| v[3]),
                    13 => self.level,
                    14 => self.level_fraction,
                    15 => self.convert[1],
                    _ => 0,
                },
            };
            let d = match self.colour(c.rgb[3]) {
                Some(v) => v[k],
                None if c.rgb[3] == 6 => 0x100,
                None => 0,
            };
            out[k] = equation(a, b, m, d);
        }
        let one = |n: u32| match self.colour(n) {
            Some(v) => v[3],
            None if n == 6 => 0x100,
            None => 0,
        };
        let m = match c.alpha[2] {
            0 => self.level,
            6 => self.level_fraction,
            n => self.colour(n).map_or(0, |v| v[3]),
        };
        out[3] = equation(one(c.alpha[0]), one(c.alpha[1]), m, one(c.alpha[3]));
        out
    }
}

fn equation(a: i32, b: i32, c: i32, d: i32) -> i32 {
    ((extend9(a) - extend9(b)) * signed(c, 9) + (extend9(d) << 8) + 0x80) >> 8 & 0x1FF
}

/// What of a drawing stays the same over its pixels.
struct Draw<'a> {
    rdp: &'a mut Rdp,
    ram: &'a mut Ram,
    edges: &'a Edges,
    cycle: u32,
    combine: [Combine; 2],
    /// The blender's four choices, for its two cycles.
    blend: [[u32; 4]; 2],
    textures: [bool; 2],
    number: u32,
    dz: i32,
    dz_code: i32,
    step: [i32; 8],
}

impl Rdp {
    pub(super) fn fill_slowly(&mut self, ram: &mut Ram, edges: &Edges) {
        let modes = self.state.modes;
        let cycle = modes.cycle();
        self.drawn = self.drawn.wrapping_add(1);
        let combine = [
            Combine::new(self.state.combine, false),
            Combine::new(self.state.combine, true),
        ];
        let last = &combine[1];
        let textures = if cycle == TWO_CYCLE {
            let (first, second) = (&combine[0], last);
            // (The second cycle has them the other way around.)
            [
                first.reads(1, 8) || second.reads(2, 9) || modes.bit(41),
                first.reads(2, 9) || second.reads(1, 8),
            ]
        } else {
            [last.reads(1, 8) || last.reads(2, 9), false]
        };
        let dz = if modes.bit(2) {
            self.state.primitive_dz
        } else {
            steepness(edges.dx[Z], edges.dy[Z])
        };
        let number = self.drawn;
        let state = self.state.clone();
        let mut draw = Draw {
            rdp: self,
            ram,
            edges,
            cycle,
            combine,
            blend: [30, 28].map(|k| [k, k - 4, k - 8, k - 12].map(|k| modes.two(k))),
            textures,
            number,
            dz,
            dz_code: if dz <= 0 { 0 } else { dz.ilog2() as i32 },
            step: edges.dx.map(|d| {
                let d = d & !0x1F;
                if edges.left { d } else { d.wrapping_neg() }
            }),
        };
        edges.walk(&state, |span| draw.line(span));
    }
}

impl Draw<'_> {
    fn place(&self, x: i32, y: i32) -> u32 {
        let [_, _, width, _] = self.rdp.state.image;
        (y as u32).wrapping_mul(width).wrapping_add(x as u32)
    }

    fn put16(&mut self, at: u32, v: u32, hidden: u8) {
        let at = at & 0xFF_FFFE;
        self.ram.write16(at as usize, v as u16);
        if let Some(h) = self.rdp.hidden.get_mut(at as usize >> 1) {
            *h = hidden;
        }
    }

    fn sampler(&self) -> Sampler<'_> {
        let modes = self.rdp.state.modes;
        Sampler {
            tmem: &self.rdp.tmem,
            palette: modes.bit(47),
            grey: modes.bit(46),
        }
    }

    fn line(&mut self, span: &Span) {
        let side = if self.edges.left { 1 } else { -1 };
        let length = (span.minor - span.major) * side;
        let skipped = (span.major - span.from) * side;
        let mut at = span.at;
        if skipped != 0 {
            for (v, d) in at.iter_mut().zip(self.step) {
                *v = v.wrapping_add(d.wrapping_mul(skipped));
            }
        }
        for k in 0..=length {
            let x = span.major + k * side;
            let samples = span.samples(x, self.edges.left);
            if samples != 0 {
                self.pixel(x, span.y, samples, &at);
            }
            for (v, d) in at.iter_mut().zip(self.step) {
                *v = v.wrapping_add(d);
            }
        }
    }

    /// Which tiles, and how far between them, by how fast the texture's
    /// place changes.
    fn level(&self, at: &[i32; 8], here: [i32; 2]) -> ([usize; 2], i32) {
        let s = &self.rdp.state;
        let modes = s.modes;
        let first = self.edges.tile;
        let (sharpen, detail) = (modes.bit(49), modes.bit(50));
        let beside = |d: &[i32; 8]| {
            let next: [i32; 8] = std::array::from_fn(|k| at[k].wrapping_add(d[k]));
            divided([next[S], next[T], next[W]], modes.bit(51))
        };
        let down: [i32; 8] = self.edges.dy.map(|d| d & !0x7FFF);
        let mut most = 0;
        for next in [beside(&self.step), beside(&down)] {
            for k in 0..2 {
                let d = signed(next[k], 17) - signed(here[k], 17);
                let d = if d & 0x20000 != 0 { !d & 0x1FFFF } else { d };
                most = most.max(d);
            }
        }
        let over = here.iter().any(|v| v & 0x60000 != 0);
        let mut lod = most & 0x7FFF;
        if most & 0x1C000 != 0 {
            lod |= 0x4000;
        }
        if lod & 0x4000 != 0 || over {
            lod = 0x7FFF;
        } else {
            lod = lod.max(s.least_level);
        }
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
        if !modes.bit(48) {
            return ([first, (first + 1) & 7], fraction);
        }
        let level = if far { self.edges.levels } else { level } as usize;
        let base = first + level;
        let (a, b) = if detail {
            let a = if near { base } else { base + 1 };
            (a, if !far && !near { base + 2 } else { base + 1 })
        } else {
            (base, if far || !sharpen && near { base } else { base + 1 })
        };
        ([a & 7, b & 7], fraction)
    }

    fn texture(&self, place: [i32; 2], tile: usize, second: bool, previous: &Texel) -> Texel {
        let s = &self.rdp.state;
        one_texture(s, &self.sampler(), place, &self.rdp.tiles[tile], second, previous)
    }

    fn pixel(&mut self, x: i32, y: i32, samples: u8, at: &[i32; 8]) {
        let [count, over, down] = tables().covered[usize::from(samples)];
        let first_covered = samples & 0x80 != 0;
        let mut count = i32::from(count);
        let edges = self.edges;
        let modes = self.rdp.state.modes;
        // Colours and depth, at the first sample covered.
        let corrected = |k: usize, shift: u32| {
            let v = at[k] >> shift;
            if count == 8 {
                return v >> 2;
            }
            let (dx, dy) = (self.step[k] >> shift, edges.dy[k] >> shift);
            ((v << 2) + dx * i32::from(over) + dy * i32::from(down)) >> 4
        };
        let mut shade = [0, 1, 2, 3].map(|k| clamp9(corrected(k, 14) & 0x1FF));
        let z = if modes.bit(2) {
            self.rdp.state.primitive_z
        } else {
            let z = if count == 8 {
                at[Z] >> 13
            } else {
                let (v, dx, dy) = (at[Z] >> 10, self.step[Z] >> 10, edges.dy[Z] >> 10);
                ((v << 2)
                    .wrapping_add(dx * i32::from(over))
                    .wrapping_add(dy * i32::from(down)))
                    >> 5
            };
            match z >> 17 & 3 {
                0 | 1 => z & 0x3FFFF,
                2 => 0x3FFFF,
                _ => 0,
            }
        };
        let random = noise(x, y, self.number);

        // Texture.
        let mut texels = [[0; 4]; 2];
        let mut level = 0;
        let leveled = modes.bit(48) || self.combine.iter().any(|c| c.rgb[2] == 13 || c.alpha[2] == 0);
        if self.textures[0] || self.textures[1] || leveled {
            let place = divided([at[S], at[T], at[W]], modes.bit(51));
            let first = edges.tile;
            let mut tiles = [first, (first + 1) & 7];
            if leveled {
                (tiles, level) = self.level(at, place);
            }
            let place = place.map(limit);
            if self.textures[0] {
                texels[0] = self.texture(place, tiles[0], false, &[0; 4]);
            }
            if self.textures[1] {
                texels[1] = self.texture(place, tiles[1], true, &texels[0]);
            }
        }

        // Combiner.
        let s = &self.rdp.state;
        let mut inputs = Inputs {
            combined: [0; 4],
            texels,
            primitive: s.primitive,
            shade,
            environment: s.environment,
            level,
            level_fraction: s.level_fraction,
            noise: (random & 7) << 6 | 0x20,
            convert: [s.convert[4], s.convert[5]],
            key: s.key,
        };
        if self.cycle == TWO_CYCLE {
            inputs.combined = inputs.run(&self.combine[0]);
            inputs.texels = [texels[1], texels[0]];
        } else {
            inputs.texels[1] = texels[0];
        }
        let raw = inputs.run(&self.combine[1]);
        let mut pixel = raw.map(clamp9);
        if modes.bit(40) {
            // Chroma key: how far inside the width the colour is.
            let inside = (0..3).map(|k| {
                let v = signed(raw[k], 9).abs();
                s.key[k][0] - v
            });
            pixel[3] = inside.min().unwrap_or(0).clamp(0, 0xFF);
        }

        // Dither.
        let cell = ((y & 3) << 2 | x & 3) as usize;
        let (colours, alphas) = (modes.two(38), modes.two(36));
        let pattern = if colours & 1 == 0 { MAGIC[cell] } else { BAYER[cell] };
        let dither = match colours {
            0 | 1 => [pattern; 3],
            2 => [random & 7, random >> 3 & 7, random >> 6 & 7],
            _ => [7; 3],
        };
        let alpha_dither = match alphas {
            0 => pattern,
            1 => !pattern & 7,
            2 => random >> 9 & 7,
            _ => 0,
        };
        // (Full is a little over, for it to multiply as one.)
        let full = if pixel[3] == 0xFF { 0x100 } else { pixel[3] };
        let scaled = (full * count + 4) >> 3;
        pixel[3] = if modes.bit(13) {
            if modes.bit(12) { scaled } else { count << 5 }.min(0xFF)
        } else {
            (full + alpha_dither).min(0xFF)
        };
        if modes.bit(12) {
            count = scaled >> 5 & 15;
        }
        shade[3] = (shade[3] + alpha_dither).min(0xFF);
        if modes.bit(0) {
            let least = if modes.bit(1) { random >> 4 & 0xFF } else { s.blend[3] };
            if pixel[3] < least {
                return;
            }
        }
        if if modes.bit(3) { count == 0 } else { !first_covered } {
            return;
        }

        // Memory, as it is.
        let [format, size, _, base] = s.image;
        let p = self.place(x, y);
        let reads = modes.bit(6);
        let (memory, there) = match size {
            2 => {
                let at = base.wrapping_add(2 * p) & 0xFF_FFFE;
                let v = u32::from(self.ram.read16(at as usize));
                let hidden = u32::from(self.rdp.hidden.get(at as usize >> 1).copied().unwrap_or(0));
                let c = if format == 0 {
                    [
                        v >> 8 & 0xF8 | v >> 13,
                        v >> 3 & 0xF8 | v >> 8 & 7,
                        v << 2 & 0xF8 | v >> 3 & 7,
                    ]
                } else {
                    [v >> 8; 3]
                };
                (c, if format == 0 { (v & 1) << 2 | hidden } else { v >> 5 & 7 })
            }
            3 => {
                let v = self.ram.read32((base.wrapping_add(4 * p) & 0xFF_FFFC) as usize);
                ([v >> 24, v >> 16 & 0xFF, v >> 8 & 0xFF], v >> 5 & 7)
            }
            _ => {
                let v = self.ram.read8((base.wrapping_add(p) & 0xFF_FFFF) as usize);
                ([v.into(); 3], 7)
            }
        };
        let there = if reads { there as i32 } else { 7 };
        let memory = [memory[0] as i32, memory[1] as i32, memory[2] as i32, there << 5];

        // Depth.
        let forced = modes.bit(14);
        let smooth = modes.bit(3);
        let overflow = (there + count) & 8 != 0;
        let z_at = self.rdp.state.z_image.wrapping_add(2 * p) & 0xFF_FFFE;
        let mut blends = forced || !overflow && smooth;
        let mut shifts = [0, (0xF - self.dz_code).min(4)];
        if modes.bit(4) {
            let word = u32::from(self.ram.read16(z_at as usize));
            let hidden = u32::from(self.rdp.hidden.get(z_at as usize >> 1).copied().unwrap_or(0));
            let old = z_expanded(word >> 2);
            let old_code = ((word & 3) << 2 | hidden) as i32;
            shifts = [
                (self.dz_code - old_code).clamp(0, 4),
                (old_code - self.dz_code).clamp(0, 4),
            ];
            let mut old_dz = 1 << old_code;
            let precision = word >> 13 & 7;
            let mut coplanar = false;
            if precision < 3 {
                if old_dz == 0x8000 {
                    coplanar = true;
                    old_dz = 0xFFFF;
                } else {
                    old_dz = (old_dz << 1).max(16 >> precision);
                }
            }
            // (The highest bit of either.)
            let both = self.dz | old_dz;
            let steep = if both == 0 {
                0
            } else {
                (1 << (both as u32).ilog2()) << 3
            };
            let farther = coplanar || z + steep >= old;
            let nearer = coplanar || z - steep <= old;
            let infront = z < old;
            let nothing = old == 0x3FFFF;
            blends = forced || !overflow && smooth && farther;
            let passes = match modes.two(10) {
                1 if infront && farther && overflow => {
                    let code = ((steep & 0xFFFF).max(1) as u32).ilog2();
                    let part = ((old >> code) - (z >> code)) & 15;
                    count = (part * count) >> 3 & 15;
                    true
                }
                0 | 1 => nothing || if overflow { infront } else { nearer },
                2 => infront || nothing,
                _ => farther && nearer && !nothing,
            };
            if !passes {
                return;
            }
        }

        // Blender.
        let s = &self.rdp.state;
        let mut source = pixel;
        let choose = |n: u32, source: &Colour| match n {
            0 => *source,
            1 => memory,
            2 => s.blend,
            _ => s.fog,
        };
        let weights = |c: &[u32; 4]| {
            let a = match c[1] {
                0 => pixel[3],
                1 => s.fog[3],
                2 => shade[3],
                _ => 0,
            };
            let b = match c[3] {
                0 => !a & 0xFF,
                1 => memory[3],
                2 => 0xFF,
                _ => 0,
            };
            (a >> 3, b >> 3)
        };
        let mixed = |c: &[u32; 4], source: &Colour, divide: bool| -> Colour {
            let (first, second) = (choose(c[0], source), choose(c[2], source));
            let (mut a, mut b) = weights(c);
            if c[3] == 1 {
                a = a >> shifts[0] & 0x3C;
                b = b >> shifts[1] | 3;
            }
            let sum = (a & !3) + (b & !3) + 4;
            std::array::from_fn(|k| {
                let v = first[k] * a + second[k] * (b + 1);
                if divide {
                    i32::from(tables().divider[((sum >> 2 & 15) << 11 | v >> 2 & 0x7FF) as usize])
                } else {
                    v >> 5 & 0xFF
                }
            })
        };
        let last = &self.blend[usize::from(self.cycle == TWO_CYCLE)];
        if self.cycle == TWO_CYCLE {
            source = mixed(&self.blend[0], &pixel, false);
        }
        let mut c = if modes.bit(7) && !overflow {
            choose(last[2], &source)
        } else if !blends || last[1] == 0 && last[3] == 0 && pixel[3] >= 0xFF {
            choose(last[0], &source)
        } else {
            mixed(last, &source, !forced)
        };
        for k in 0..3 {
            if c[k] & 7 > dither[k] {
                c[k] = if c[k] > 247 { 255 } else { (c[k] & 0xF8) + 8 };
            }
        }

        // And to memory.
        let all = match modes.two(8) {
            0 if !blends => (count - 1) & 7 | if (count - 1) & 8 != 0 { 7 } else { 0 },
            0 if (count + there) & 8 != 0 => 7,
            0 | 1 => (count + there) & 7,
            2 => 7,
            _ => there,
        } as u32;
        let c = c.map(|v| v as u32);
        match size {
            2 => {
                let v = if format == 0 {
                    (c[0] & 0xF8) << 8 | (c[1] & 0xF8) << 3 | (c[2] & 0xF8) >> 2 | all >> 2
                } else {
                    c[0] << 8 | all << 5
                };
                self.put16(base.wrapping_add(2 * p), v, (all & 3) as u8);
            }
            3 => {
                let at = base.wrapping_add(4 * p);
                self.put16(at, c[0] << 8 | c[1], if c[1] & 1 != 0 { 3 } else { 0 });
                self.put16(at + 2, c[2] << 8 | all << 5, 0);
            }
            1 => self.ram.write8((base.wrapping_add(p) & 0xFF_FFFF) as usize, c[0] as u8),
            _ => {}
        }
        if modes.bit(5) {
            let code = self.dz_code as u32;
            self.put16(z_at, z_packed(z) << 2 | code >> 2, (code & 3) as u8);
        }
    }
}
