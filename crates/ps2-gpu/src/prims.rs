//! Primitive setup, on the CPU: a recorded draw becomes a record of
//! `PRIM_WORDS` words for the shader (see gs.wgsl): its covered area, edge
//! functions (triangles) or end points (lines), its attributes as planes;
//! and the registers its pixels need, `REG_WORDS` words that consecutive
//! primitives mostly share (stored once, see `GpuGs::submit`). The same
//! setup as the software GS's draw.rs, so that both draw the same pixels.

use texel_ps2::gs::{DrawRegs, Vertex};

pub const PRIM_WORDS: usize = 48;
pub const REG_WORDS: usize = 24;

const KIND_RECT: u32 = 0;
const KIND_TRIANGLE: u32 = 1;
const KIND_LINE: u32 = 2;

fn field(v: u64, lo: u32, n: u32) -> u32 {
    ((v >> lo) & ((1u64 << n) - 1)) as u32
}

/// What batching needs to know of a primitive set up (its record written
/// where `setup` was told).
pub struct Prim {
    /// PRIM as its kind leaves it: its register set is its context's with
    /// this first (`Context::regs`).
    pub prim: u32,
    /// Covered area: x0, y0, x1, y1 (end excluded).
    pub bbox: [i32; 4],
    /// Memory it writes (frame and depth buffers) and reads (its texture).
    pub writes: [Option<Written>; 2],
    pub reads: Option<Read>,
}

/// Memory a primitive's texture is read from: pages, and the bytes of their
/// words (a bit each, byte 0 first).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Read {
    pub pages: Pages,
    pub lanes: u8,
    /// The layout (as `Written::layout`) through which each pixel reads its
    /// own word only: no other thread's.
    pub own: Option<u32>,
}

/// All of a word's bytes.
pub const ALL_LANES: u8 = 0b1111;

/// Words in a page of GS memory.
pub const PAGE_WORDS: u32 = 2048;

/// Pages of GS memory (512, of `PAGE_WORDS` words), a bit each.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Pages([u64; 8]);

impl Pages {
    pub fn add(&mut self, page: u32) {
        let page = page as usize % 512;
        self.0[page / 64] |= 1 << (page % 64);
    }

    pub fn join(&mut self, o: &Self) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a |= b;
        }
    }

    /// Its pages as runs (the first, and how many), those up to `gap` pages
    /// apart joined, with the pages between them.
    pub fn runs(&self, gap: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let has = |page: u32| page < 512 && self.0[page as usize / 64] >> (page % 64) & 1 != 0;
        let mut at = 0;
        std::iter::from_fn(move || {
            let first = (at..512).find(|&p| has(p))?;
            let mut last = first;
            while let Some(next) = (last + 1..=last + 1 + gap).find(|&p| has(p)) {
                last = next;
            }
            at = last + 1;
            Some((first, at - first))
        })
    }

    pub fn overlaps(&self, o: &Self) -> bool {
        self.0.iter().zip(&o.0).any(|(a, b)| a & b != 0)
    }

    /// Those of the pixels from (`x0`, `y0`) to (`x1`, `y1`), end excluded,
    /// of a buffer in format `psm` at `block` (of 64 words), `width` wide (in
    /// 64 pixels).
    fn add_area(&mut self, psm: u32, block: u32, width: u32, [x0, y0, x1, y1]: [u32; 4]) {
        // A page's size, as powers of two, and pages a row (as the shader
        // addresses them: the formats in a word's top bits are 32-bit's).
        let (across, down, row) = match psm {
            0x02 | 0x0A | 0x32 | 0x3A => (6, 6, width),
            0x13 => (7, 6, width >> 1),
            0x14 => (7, 7, width >> 1),
            _ => (6, 5, width),
        };
        // A base within a page: each page's pixels may end in the next.
        let base = block / 32;
        let last = if (x1 - 1) >> across == 0 && (y1 - 1) >> down == 0 {
            last_block(psm, x1 - 1, y1 - 1)
        } else {
            31
        };
        let more = u32::from(block % 32 + last > 31);
        for y in y0 >> down..=(y1 - 1) >> down {
            for x in x0 >> across..=((x1 - 1) >> across) + more {
                self.add(base + y * row.max(1) + x);
            }
        }
    }
}

/// The last block (of a page's 32) the pixels up to (`x`, `y`) can be in: the
/// blocks' numbers interleave the bits of their column and row.
fn last_block(psm: u32, x: u32, y: u32) -> u32 {
    // Blocks of 8×8, 16×8, 16×16 and 32×16 pixels; whose bit goes first.
    let (bx, by, x_first) = match psm {
        0x02 | 0x32 => (x >> 4, y >> 3, false),
        // (CT16S and Z16S order them their own way.)
        0x0A | 0x3A => return 31,
        0x13 => (x >> 4, y >> 4, true),
        0x14 => (x >> 5, y >> 4, false),
        _ => (x >> 3, y >> 3, true),
    };
    // Every bit below the highest: a column before may have them.
    let all = |v: u32| (v + 1).next_power_of_two() - 1;
    let (first, second) = if x_first {
        (all(bx), all(by))
    } else {
        (all(by), all(bx))
    };
    (0..3).fold(0, |n, k| {
        n | (first >> k & 1) << (2 * k) | (second >> k & 1) << (2 * k + 1)
    })
}

/// Memory a primitive draws into, and the layout it addresses it through
/// (base, width, format): two primitives with the same layout put a pixel at
/// the same address, so the same GPU thread handles both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Written {
    pub pages: Pages,
    pub layout: u32,
    /// The bytes of the words it changes (as `Read::lanes`): fewer with a
    /// frame buffer's mask, or 24-bit formats.
    pub lanes: u8,
}

impl Written {
    /// Whether it changes memory that `read` reads in another thread.
    pub fn meets(&self, read: &Read) -> bool {
        self.lanes & read.lanes != 0 && read.own != Some(self.layout) && self.pages.overlaps(&read.pages)
    }
}

/// A frame or depth buffer: its first block, format, layout and the bytes
/// drawn (see `Written`).
#[derive(Clone, Copy)]
struct Buffer {
    block: u32,
    psm: u32,
    layout: u32,
    lanes: u8,
}

/// The eleven attributes of a vertex: z, r, g, b, a, s, t, q, u, v, fog.
fn attrs(v: &Vertex) -> [f64; 11] {
    [
        f64::from(v.z),
        f64::from(v.rgba[0]),
        f64::from(v.rgba[1]),
        f64::from(v.rgba[2]),
        f64::from(v.rgba[3]),
        f64::from(v.s),
        f64::from(v.t),
        f64::from(v.q),
        f64::from(v.u),
        f64::from(v.v),
        f64::from(v.fog),
    ]
}

fn color(v: &Vertex) -> u32 {
    u32::from_le_bytes(v.rgba)
}

struct Env {
    ofx: i32,
    ofy: i32,
    /// The scissor, end excluded, within the 2048×2048 space.
    clip: [i32; 4],
}

fn env(r: &DrawRegs) -> Env {
    let s = r.scissor;
    Env {
        ofx: field(r.xyoffset, 0, 16) as i32,
        ofy: field(r.xyoffset, 32, 16) as i32,
        clip: [
            field(s, 0, 11) as i32,
            field(s, 32, 11) as i32,
            (field(s, 16, 11) as i32 + 1).min(2048),
            (field(s, 48, 11) as i32 + 1).min(2048),
        ],
    }
}

/// What a draw's registers give each primitive drawn with them, worked out
/// once while they stay the same (see `GpuGs::submit`): the drawing
/// environment, the record's registers, and the memory touched.
pub struct Context {
    e: Env,
    regs: [u32; REG_WORDS],
    /// The frame and depth buffers, their width in pages.
    frame: Option<Buffer>,
    depth: Option<Buffer>,
    fbw: u32,
    /// The texture, for primitives that read what they draw (`feedback`).
    tex: Option<Texture>,
}

/// What `feedback` needs of a context's texture.
struct Texture {
    /// The memory it can be read from (all mipmap levels).
    pages: Pages,
    /// Its format, base and width; the texels it can sample (x0, y0, x1, y1,
    /// end excluded); CLAMP's modes; whether it has mipmaps.
    psm: u32,
    block: u32,
    width: u32,
    area: [u32; 4],
    modes: [u32; 2],
    /// CLAMP's MINU and MAXU, MINV and MAXV; the size along each axis.
    regions: [[i32; 2]; 2],
    size: [i32; 2],
    levels: bool,
    /// The frame buffer's own layout (base, width, format): its texels are
    /// the frame's pixels.
    is_frame: bool,
    w: f32,
    h: f32,
    /// Bilinear filtering (a texel's neighbours read too), and wrapping
    /// (REPEAT, REGION_REPEAT: coordinates past the size read elsewhere).
    linear: bool,
    wraps: bool,
}

impl Texture {
    /// The bytes of GS memory's words a primitive samples (its record in
    /// `words`). An 8-bit texel's byte is chosen by bit 3 of its u and bit 1
    /// of its v, so games copy a channel of a 32-bit frame buffer to another
    /// reading it as 8-bit, in sprites 8 or 16 pixels by 2, thousands a
    /// frame: they read one byte of words they write another of.
    fn lanes(&self, prim: u32, words: &[u32; PRIM_WORDS]) -> u8 {
        match self.psm {
            0x01 | 0x31 => return 0b0111,
            0x1B | 0x24 | 0x2C => return 0b1000,
            0x13 => {}
            _ => return ALL_LANES,
        }
        let exact = self.is_exact(prim, words);
        let texels = |axis: usize| {
            exact.then(|| {
                let pixels = words[3 + axis] as i32 - words[1 + axis] as i32;
                let (first, last) = (texel_at(words, axis, 0), texel_at(words, axis, pixels - 1));
                (first.0.min(last.0), first.1.max(last.1))
            })
        };
        let [u, v] = [(0, 3), (1, 1)].map(|(axis, bit)| self.bit(axis, bit, texels(axis)));
        (0..4)
            .filter(|lane| u >> (lane >> 1) & 1 != 0 && v >> (lane & 1) & 1 != 0)
            .fold(0, |lanes, lane| lanes | 1 << lane)
    }

    /// The values bit `bit` of the coordinates sampled along an axis can
    /// have (a bit each: 1 for 0, 2 for 1), wrapped or clamped, for texels
    /// from the first to the last of `texels` (any, when not known).
    fn bit(&self, axis: usize, bit: u32, texels: Option<(i32, i32)>) -> u8 {
        let [min, max] = self.regions[axis];
        let size = self.size[axis];
        match self.modes[axis] {
            // REGION_REPEAT: (v & MIN) | MAX.
            3 if max >> bit & 1 != 0 => return 2,
            3 if min >> bit & 1 == 0 => return 1,
            0 if size <= 1 << bit => return 1,
            _ => {}
        }
        let Some((first, last)) = texels else { return 3 };
        // (A repeat keeps the bit, from here on.)
        let clamp = |v: i32| if self.modes[axis] == 0 { v } else { self.wrap(axis, v) };
        let (first, last) = if self.modes[axis] == 3 {
            (first >> bit, last >> bit)
        } else {
            (clamp(first) >> bit, clamp(last) >> bit)
        };
        if first == last { 1 << (first & 1) } else { 3 }
    }

    /// A coordinate wrapped or clamped along an axis (the shader's `wrap`).
    fn wrap(&self, axis: usize, v: i32) -> i32 {
        let [min, max] = self.regions[axis];
        let size = self.size[axis];
        match self.modes[axis] {
            0 => v & (size - 1),
            1 => v.max(0).min(size - 1),
            2 => v.max(min).min(max),
            _ => (v & min) | max,
        }
    }

    /// Whether `texel_at` tells all the texels a primitive samples: a
    /// rectangle's, unfiltered, by UV.
    fn is_exact(&self, prim: u32, words: &[u32; PRIM_WORDS]) -> bool {
        words[0] & 3 == KIND_RECT && prim & 0x100 != 0 && !self.linear && !self.levels
    }

    /// Whether each pixel samples only the pixel it draws, of the frame
    /// buffer: a rectangle by UV, one to one. Filtered too, when it samples
    /// at the texels' centres: the others around then weigh nothing.
    fn is_own_pixel(&self, prim: u32, words: &[u32; PRIM_WORDS]) -> bool {
        if !self.is_frame || self.levels || words[0] & 3 != KIND_RECT || prim & 0x100 == 0 {
            return false;
        }
        // (Within a sixteenth of a texel, less what the GPU's rounding may
        // add: see the shader's `sample_level`.)
        let within = if self.linear { 0.5..0.55 } else { 0.0625..0.9375 };
        (0..2).all(|axis| {
            let at = 14 + 3 * (8 + axis);
            let (first, step) = (f32::from_bits(words[at]), f32::from_bits(words[at + 1 + axis]));
            let (from, end) = (words[1 + axis] as i32, words[3 + axis] as i32);
            step == 16.0
                && within.contains(&(first / 16.0 - from as f32))
                && self.modes[axis] != 3
                && self.wrap(axis, from) == from
                && self.wrap(axis, end - 1) == end - 1
        })
    }

    /// Whether each pixel samples only the 32-bit word it draws, of a frame
    /// buffer read as 8-bit: a channel changed in place through a CLUT.
    fn is_own_word(&self, frame: &Buffer, fbw: u32, prim: u32, words: &[u32; PRIM_WORDS]) -> bool {
        if self.psm != 0x13
            || !matches!(frame.psm, 0x00 | 0x01)
            || self.block != frame.block
            || !self.is_exact(prim, words)
        {
            return false;
        }
        let [x0, y0, x1, y1] = std::array::from_fn(|k| words[1 + k] as i32);
        // Rows of pages: as many pages in each, or the first only.
        if (self.width >> 1).max(1) != fbw && y1 > 32 {
            return false;
        }
        // The texel at the corner, a texel a pixel from there.
        let corner = |axis: usize| {
            let at = 14 + 3 * (8 + axis);
            let (low, high) = texel_at(words, axis, 0);
            (low == high && f32::from_bits(words[at + 1 + axis]) == 16.0).then_some(low)
        };
        let (Some(u0), Some(v0)) = (corner(0), corner(1)) else {
            return false;
        };
        // Texel (u, v) is in the word of pixel (u's bits 0, 1, 4 and up,
        // with u2 ^ v1 ^ v2 as bit 2; v's bits 0, 2 and up). The rows, all
        // with the same v1 ^ v2 (as in a sprite of one channel); then the
        // columns.
        let flip = |v: i32| (v >> 1 ^ v >> 2) & 1;
        let first = flip(self.wrap(1, v0));
        (y0..y1).all(|y| {
            let v = self.wrap(1, v0 + y - y0);
            (v & 1) | (v >> 2) << 1 == y && flip(v) == first
        }) && (x0..x1).all(|x| {
            let u = self.wrap(0, u0 + x - x0);
            (u & 3) | ((u >> 2 ^ first) & 1) << 2 | (u >> 4) << 3 == x
        })
    }

    /// The texels at the vertices (the extremes of those sampled are there,
    /// perspective or not), and the area sampled (u0, v0, u1, v1), before
    /// wrapping or clamping; `None` when they have none.
    #[allow(clippy::type_complexity)]
    fn texels(&self, prim: u32, v: &[Vertex]) -> Option<(Vec<(f32, f32)>, [f32; 4])> {
        let fst = prim & 0x100 != 0;
        let texels = v
            .iter()
            .map(|k| {
                if fst {
                    Some((k.u as f32 / 16.0, k.v as f32 / 16.0))
                } else if k.q != 0.0 {
                    Some((k.s / k.q * self.w, k.t / k.q * self.h))
                } else {
                    None
                }
            })
            .collect::<Option<Vec<_>>>()?;
        let pad = if self.linear { 1.0 } else { 0.0 };
        let mut a = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for &(u, v) in &texels {
            a = [
                a[0].min(u - pad),
                a[1].min(v - pad),
                a[2].max(u + 1.0 + pad),
                a[3].max(v + 1.0 + pad),
            ];
        }
        Some((texels, a))
    }

    /// The memory a primitive samples: less than the texture's, where its
    /// vertices tell.
    fn sampled(&self, prim: u32, v: &[Vertex]) -> Pages {
        // (Past a Q of zero, between vertices of both signs, no limit.)
        let ahead = prim & 0x100 != 0 || v.iter().all(|k| k.q > 0.0) || v.iter().all(|k| k.q < 0.0);
        if self.levels || !ahead {
            return self.pages;
        }
        let Some((_, t)) = self.texels(prim, v) else {
            return self.pages;
        };
        let mut area = self.area;
        for axis in 0..2 {
            // A texel more around, for the GPU's rounding.
            let (from, to) = (t[axis] - 1.0, t[axis + 2] + 1.0);
            let (first, end) = (area[axis], area[axis + 2]);
            if !from.is_finite() || !to.is_finite() {
                return self.pages;
            }
            let within = from >= first as f32 && to <= end as f32;
            let clamped = matches!(self.modes[axis], 1 | 2);
            if clamped || (self.modes[axis] == 0 && within) {
                area[axis] = (from.max(0.0) as u32).clamp(first, end - 1);
                area[axis + 2] = (to.max(0.0).ceil() as u32).clamp(area[axis] + 1, end);
            }
        }
        let mut pages = Pages::default();
        pages.add_area(self.psm, self.block, self.width, area);
        pages
    }
}

/// The texel (before wrapping) a rectangle drawn by UV samples along an axis,
/// `n` pixels from its corner: the first and last it can be, a sixteenth of
/// a texel around (far more than the GPU's rounding).
fn texel_at(words: &[u32; PRIM_WORDS], axis: usize, n: i32) -> (i32, i32) {
    let at = 14 + 3 * (8 + axis);
    let texel = (f32::from_bits(words[at]) + f32::from_bits(words[at + 1 + axis]) * n as f32) / 16.0;
    ((texel - 0.0625).floor() as i32, (texel + 0.0625).floor() as i32)
}

/// The memory a primitive samples exactly (see `Texture::sampled` and
/// `Texture::lanes`; its record in `words`), where its whole texture
/// (`Prim::reads`) is in the way.
pub fn sampled(c: &Context, v: &[Vertex], words: &[u32; PRIM_WORDS], whole: &Read) -> Option<Read> {
    c.tex.as_ref().map(|t| Read {
        pages: t.sampled(c.regs[0], v),
        lanes: t.lanes(c.regs[0], words),
        own: whole.own,
    })
}

/// PRIM's bit the GPU reads as "textures from the snapshot of GS memory
/// taken before the batch" (PRIM uses bits 0 to 10).
pub const PRIM_SNAPSHOT: u32 = 1 << 31;

impl Context {
    /// The register set's words (PRIM first, as the context's draws set it).
    pub fn regs(&self) -> &[u32; REG_WORDS] {
        &self.regs
    }

    pub fn new(r: &DrawRegs, clut: u32) -> Self {
        let mut words = [0u32; REG_WORDS];
        let prim = r.prim;
        words[0] = prim as u32;
        words[1] = r.frame as u32;
        words[2] = (r.frame >> 32) as u32;
        // ZMSK (bit 32) moves to bit 31, which ZBUF does not use.
        words[3] = (r.zbuf as u32 & 0x0F00_01FF) | (field(r.zbuf, 32, 1) << 31);
        words[4] = r.test as u32;
        words[5] = r.alpha as u32;
        words[6] = field(r.alpha, 32, 8);
        words[7] = r.tex0 as u32;
        words[8] = (r.tex0 >> 32) as u32;
        words[9] = r.clamp as u32;
        words[10] = (r.clamp >> 32) as u32;
        words[11] = r.texa as u32;
        words[12] = field(r.texa, 32, 8);
        words[13] = r.fogcol as u32;
        // Flags: FBA, COLCLAMP; TEX1's MXL, LCM, L, MMAG, MMIN and K, for
        // filtering and mipmaps.
        words[14] = field(r.fba, 0, 1)
            | (field(r.colclamp, 0, 1) << 1)
            | (field(r.tex1, 2, 3).min(6) << 2)
            | (field(r.tex1, 0, 1) << 8)
            | (field(r.tex1, 19, 2) << 9)
            | (field(r.tex1, 5, 1) << 11)
            | (field(r.tex1, 6, 3) << 12)
            | (field(r.tex1, 32, 12) << 16);
        words[15] = clut;
        // Mipmap levels 1 to 6: base pointer, and buffer width from bit 14.
        for (i, miptbp) in [r.miptbp1, r.miptbp2].into_iter().enumerate() {
            for j in 0..3 {
                words[16 + 3 * i + j] = field(miptbp, 20 * j as u32, 20);
            }
        }
        let fbw = field(r.frame, 16, 6).max(1);
        let mask = field(r.frame, 32, 32);
        let fpsm = field(r.frame, 24, 6);
        let frame = (mask != u32::MAX).then_some(Buffer {
            block: field(r.frame, 0, 9) * 32,
            psm: fpsm,
            layout: field(r.frame, 0, 30),
            lanes: match fpsm {
                0x00 | 0x01 | 0x30 | 0x31 => {
                    let drawn = (0..4)
                        .filter(|k| mask >> (8 * k) & 0xFF != 0xFF)
                        .fold(0, |lanes, k| lanes | 1 << k);
                    if fpsm & 1 != 0 { drawn & 0b0111 } else { drawn }
                }
                _ => ALL_LANES,
            },
        });
        // The depth buffer counts when read (a test of GEQUAL or GREATER)
        // or written.
        let used = field(r.test, 16, 1) != 0 && (field(r.test, 17, 2) >= 2 || field(r.zbuf, 32, 1) == 0);
        let depth = used.then_some(Buffer {
            block: field(r.zbuf, 0, 9) * 32,
            psm: field(r.zbuf, 24, 4) | 0x30,
            layout: (field(r.zbuf, 0, 9) | field(r.zbuf, 24, 4) << 24) | fbw << 16 | 1 << 31,
            lanes: if field(r.zbuf, 24, 4) == 1 { 0b0111 } else { ALL_LANES },
        });
        let tex = (field(prim, 4, 1) != 0).then(|| {
            let psm = field(r.tex0, 20, 6);
            let (w, h) = (
                1u32 << field(r.tex0, 26, 4).min(10),
                1u32 << field(r.tex0, 30, 4).min(10),
            );
            // The texels it can sample along each axis: its size, or with a
            // region's clamp or repeat (CLAMP's modes 2 and 3) the region.
            let reach = |mode: u32, size: u32, min: u32, max: u32| match mode {
                2 => (min.min(max), max + 1),
                3 => (max, (min | max) + 1),
                _ => (0, size),
            };
            let (x0, x1) = reach(field(r.clamp, 0, 2), w, field(r.clamp, 4, 10), field(r.clamp, 14, 10));
            let (y0, y1) = reach(field(r.clamp, 2, 2), h, field(r.clamp, 24, 10), field(r.clamp, 34, 10));
            let mut pages = Pages::default();
            pages.add_area(psm, field(r.tex0, 0, 14), field(r.tex0, 14, 6), [x0, y0, x1, y1]);
            // With mipmaps, the levels drawn from too.
            let mxl = field(r.tex1, 2, 3).min(6);
            let levels = (2..=5).contains(&field(r.tex1, 6, 3)) && mxl > 0;
            if levels {
                for level in 1..=mxl {
                    let miptbp = if level <= 3 { r.miptbp1 } else { r.miptbp2 };
                    let at = 20 * ((level - 1) % 3);
                    let end = |v: u32, from: u32| (v >> level).max((from >> level) + 1);
                    let area = [x0 >> level, y0 >> level, end(x1, x0), end(y1, y0)];
                    pages.add_area(psm, field(miptbp, at, 14), field(miptbp, at + 14, 6), area);
                }
            }
            // TBP in blocks of 64 words, FBP in pages; widths in 64 pixels.
            let is_frame = field(r.tex0, 0, 14) * 64 == field(r.frame, 0, 9) * 2048
                && field(r.tex0, 14, 6) == field(r.frame, 16, 6)
                && field(r.tex0, 20, 6) == field(r.frame, 24, 6);
            Texture {
                pages,
                psm,
                block: field(r.tex0, 0, 14),
                width: field(r.tex0, 14, 6),
                area: [x0, y0, x1, y1],
                modes: [field(r.clamp, 0, 2), field(r.clamp, 2, 2)],
                regions: [[4, 14], [24, 34]].map(|at| at.map(|lo| field(r.clamp, lo, 10) as i32)),
                size: [w as i32, h as i32],
                levels,
                is_frame,
                w: w as f32,
                h: h as f32,
                linear: field(r.tex1, 5, 1) != 0 || matches!(field(r.tex1, 6, 3), 1 | 3 | 5),
                wraps: matches!(field(r.clamp, 0, 2), 0 | 3) || matches!(field(r.clamp, 2, 2), 0 | 3),
            }
        });
        Self {
            e: env(r),
            regs: words,
            frame,
            depth,
            fbw,
            tex,
        }
    }
}

fn put_f(words: &mut [u32; PRIM_WORDS], at: usize, v: f64) {
    words[at] = (v as f32).to_bits();
}

/// Sets up a draw with its registers' context, its record into `words`
/// (zeros, for the GPU's list: no copy). `None` when nothing is covered.
pub fn setup(kind: u32, c: &Context, v: &[Vertex], words: &mut [u32; PRIM_WORDS]) -> Option<Prim> {
    let e = &c.e;
    let mut prim = u64::from(c.regs[0]);
    let bbox = match kind {
        0 => {
            let x = (v[0].x as i32 - e.ofx + 8) >> 4;
            let y = (v[0].y as i32 - e.ofy + 8) >> 4;
            prim &= !8;
            words[0] = KIND_RECT;
            let a = attrs(&v[0]);
            for (k, value) in a.iter().enumerate() {
                put_f(words, 14 + 3 * k, *value);
            }
            words[47] = color(&v[0]);
            [x, y, x + 1, y + 1]
        }
        1 | 2 => line(e, &v[0], &v[1], words, &mut prim)?,
        3..=5 => triangle(e, v, words)?,
        _ => {
            prim &= !8;
            sprite(e, &v[0], &v[1], words)?
        }
    };
    let bbox = [
        bbox[0].max(e.clip[0]).max(0),
        bbox[1].max(e.clip[1]).max(0),
        bbox[2].min(e.clip[2]),
        bbox[3].min(e.clip[3]),
    ];
    if bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
        return None;
    }
    // Planes are relative to the box's corner: the box may have shrunk.
    if words[0] != KIND_LINE {
        let (di, dj) = (bbox[0] - words[1] as i32, bbox[1] - words[2] as i32);
        if di != 0 || dj != 0 {
            for k in 0..11 {
                let at = 14 + 3 * k;
                let base = f64::from(f32::from_bits(words[at]));
                let dx = f64::from(f32::from_bits(words[at + 1]));
                let dy = f64::from(f32::from_bits(words[at + 2]));
                put_f(words, at, base + dx * f64::from(di) + dy * f64::from(dj));
            }
            if words[0] == KIND_TRIANGLE {
                for k in 0..3 {
                    let w = words[5 + k] as i32 as i64
                        + i64::from(words[8 + k] as i32) * i64::from(di)
                        + i64::from(words[11 + k] as i32) * i64::from(dj);
                    words[5 + k] = w.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32;
                }
            }
        }
    }
    for (k, b) in bbox.iter().enumerate() {
        words[1 + k] = *b as u32;
    }
    // PRIM as the kind leaves it (no Gouraud shading for points and
    // sprites, nor for some lines).
    let drawn = |buffer: Option<Buffer>| {
        buffer.map(|b| {
            let mut pages = Pages::default();
            pages.add_area(b.psm, b.block, c.fbw, bbox.map(|v| v as u32));
            Written {
                pages,
                layout: b.layout,
                lanes: b.lanes,
            }
        })
    };
    let writes = [drawn(c.frame), drawn(c.depth)];
    let mut prim = prim as u32;
    // Its whole texture; with one it draws into itself, also the bytes it
    // samples, and whether each pixel's own.
    let mut reads = c.tex.as_ref().map(|t| Read {
        pages: t.pages,
        lanes: ALL_LANES,
        own: None,
    });
    if let (Some(t), Some(r)) = (&c.tex, &mut reads)
        && writes.iter().flatten().any(|w| w.pages.overlaps(&r.pages))
    {
        r.lanes = t.lanes(prim, words);
        r.own = c
            .frame
            .filter(|f| t.is_own_pixel(prim, words) || (f.lanes & r.lanes != 0 && t.is_own_word(f, c.fbw, prim, words)))
            .map(|f| f.layout);
        if feedback(c, t, r, kind, v, bbox, &writes) {
            prim |= PRIM_SNAPSHOT;
        }
    }
    Some(Prim {
        prim,
        bbox,
        writes,
        reads,
    })
}

/// Whether a primitive reads, as its texture, memory it draws into itself
/// in a way the GPU cannot do in order: its pixels run in parallel, where
/// the GS draws them one after the other, so a pixel would read its
/// neighbours' old or new values by chance. Such a primitive reads a
/// snapshot of GS memory taken before its batch (as PCSX2's hardware
/// renderer draws from a copy of its render target then). Not when it reads
/// other bytes of the words than it writes, or each pixel its own word
/// (`Texture::lanes`, `is_own_word`, `is_own_pixel`), nor when its texture is its own frame buffer and it samples outside the area it
/// draws, or only the pixel it draws (a sprite copying the frame 1:1,
/// unfiltered: each pixel is one thread, reading before writing).
fn feedback(
    c: &Context,
    t: &Texture,
    whole: &Read,
    kind: u32,
    v: &[Vertex],
    bbox: [i32; 4],
    writes: &[Option<Written>; 2],
) -> bool {
    let meets = |read: &Read| writes.iter().flatten().any(|w| w.meets(read));
    if !meets(whole) {
        return false;
    }
    let read = Read {
        pages: t.sampled(c.regs[0], v),
        ..*whole
    };
    if !meets(&read) {
        return false;
    }
    // Through another layout (or the depth buffer): no cheaper test.
    let depth = writes[1].is_some_and(|w| w.meets(&read));
    if !t.is_frame || depth {
        return true;
    }
    // The texels sampled, and the pixels drawn.
    let Some((texels, [u0, v0, u1, v1])) = t.texels(c.regs[0], v) else {
        return true;
    };
    if t.wraps && (u0 < 0.0 || v0 < 0.0 || u1 > t.w || v1 > t.h) {
        return true;
    }
    // Sampled outside the area drawn.
    if u1 <= bbox[0] as f32 || u0 >= bbox[2] as f32 || v1 <= bbox[1] as f32 || v0 >= bbox[3] as f32 {
        return false;
    }
    // A sprite sampling the pixel it draws: each corner's texel within a
    // texel of its pixel.
    if kind == 6 && !t.linear {
        let one_to_one = v.iter().zip(&texels).all(|(k, &(u, vv))| {
            let x = (k.x as i32 - c.e.ofx) as f32 / 16.0;
            let y = (k.y as i32 - c.e.ofy) as f32 / 16.0;
            (u - x).abs() < 1.0 && (vv - y).abs() < 1.0
        });
        if one_to_one {
            return false;
        }
    }
    true
}

fn sprite(e: &Env, a: &Vertex, b: &Vertex, words: &mut [u32; PRIM_WORDS]) -> Option<[i32; 4]> {
    let (ax, ay) = (a.x as i32 - e.ofx, a.y as i32 - e.ofy);
    let (bx, by) = (b.x as i32 - e.ofx, b.y as i32 - e.ofy);
    let (x0, x1) = (ax.min(bx), ax.max(bx));
    let (y0, y1) = (ay.min(by), ay.max(by));
    let bbox = [(x0 + 15) >> 4, (y0 + 15) >> 4, (x1 + 15) >> 4, (y1 + 15) >> 4];
    words[0] = KIND_RECT;
    let (va, vb) = (attrs(a), attrs(b));
    // Along each axis, from a to b: s and u with x, t and v with y.
    let span = |p0: i32, p1: i32, c0: f64, c1: f64, start: i32| -> (f64, f64) {
        if p0 == p1 {
            (c0, 0.0)
        } else {
            let d = (c1 - c0) * 16.0 / f64::from(p1 - p0);
            (c0 + (c1 - c0) * f64::from(start * 16 - p0) / f64::from(p1 - p0), d)
        }
    };
    for k in 0..11 {
        let at = 14 + 3 * k;
        let (base, dx, dy) = match k {
            5 | 8 => {
                let (b0, d) = span(ax, bx, va[k], vb[k], bbox[0]);
                (b0, d, 0.0)
            }
            6 | 9 => {
                let (b0, d) = span(ay, by, va[k], vb[k], bbox[1]);
                (b0, 0.0, d)
            }
            _ => (vb[k], 0.0, 0.0),
        };
        put_f(words, at, base);
        put_f(words, at + 1, dx);
        put_f(words, at + 2, dy);
    }
    words[47] = color(b);
    words[1] = bbox[0] as u32;
    words[2] = bbox[1] as u32;
    Some(bbox)
}

fn line(e: &Env, a: &Vertex, b: &Vertex, words: &mut [u32; PRIM_WORDS], prim: &mut u64) -> Option<[i32; 4]> {
    let (x0, y0) = (
        f64::from(a.x as i32 - e.ofx) / 16.0,
        f64::from(a.y as i32 - e.ofy) / 16.0,
    );
    let (x1, y1) = (
        f64::from(b.x as i32 - e.ofx) / 16.0,
        f64::from(b.y as i32 - e.ofy) / 16.0,
    );
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).round() as i32;
    let (va, vb) = (attrs(a), attrs(b));
    words[47] = color(b);
    if steps == 0 {
        // A single pixel.
        *prim &= !8;
        words[0] = KIND_RECT;
        for (k, &v) in va.iter().enumerate() {
            put_f(words, 14 + 3 * k, v);
        }
        let (x, y) = (x0.floor() as i32, y0.floor() as i32);
        words[1] = x as u32;
        words[2] = y as u32;
        return Some([x, y, x + 1, y + 1]);
    }
    words[0] = KIND_LINE;
    // Ends in 1/16 pixels: pixel n is floor(a + (b - a) * n / steps), in
    // integers, as the software GS does.
    let (a16, b16) = (
        (a.x as i32 - e.ofx, a.y as i32 - e.ofy),
        (b.x as i32 - e.ofx, b.y as i32 - e.ofy),
    );
    words[5] = a16.0 as u32;
    words[6] = a16.1 as u32;
    words[7] = b16.0 as u32;
    words[8] = b16.1 as u32;
    words[9] = steps as u32;
    // Planes along the line: by its position t in [0, 1).
    for k in 0..11 {
        put_f(words, 14 + 3 * k, va[k]);
        put_f(words, 15 + 3 * k, vb[k] - va[k]);
    }
    // Pixels move monotonically: the first and last bound them.
    let first = line_pixel(a16, b16, 0, steps);
    let last = line_pixel(a16, b16, steps - 1, steps);
    let bbox = [
        first.0.min(last.0),
        first.1.min(last.1),
        first.0.max(last.0) + 1,
        first.1.max(last.1) + 1,
    ];
    words[1] = bbox[0] as u32;
    words[2] = bbox[1] as u32;
    Some(bbox)
}

/// Pixel `n` of a line from `a` to `b` (1/16 pixels) in `steps` pixels.
fn line_pixel(a: (i32, i32), b: (i32, i32), n: i32, steps: i32) -> (i32, i32) {
    let steps = i64::from(steps.max(1));
    let at = |p: i32, q: i32| (i64::from(p) * steps + i64::from(q - p) * i64::from(n)).div_euclid(16 * steps) as i32;
    (at(a.0, b.0), at(a.1, b.1))
}

fn triangle(e: &Env, v: &[Vertex], words: &mut [u32; PRIM_WORDS]) -> Option<[i32; 4]> {
    let p: [(i64, i64); 3] =
        std::array::from_fn(|i| (i64::from(v[i].x as i32 - e.ofx), i64::from(v[i].y as i32 - e.ofy)));
    let edge = |a: (i64, i64), b: (i64, i64), c: (i64, i64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let area = edge(p[0], p[1], p[2]);
    if area == 0 {
        return None;
    }
    let sign = area.signum();
    let minx = p.iter().map(|q| q.0).min().unwrap_or(0);
    let maxx = p.iter().map(|q| q.0).max().unwrap_or(0);
    let miny = p.iter().map(|q| q.1).min().unwrap_or(0);
    let maxy = p.iter().map(|q| q.1).max().unwrap_or(0);
    // The box is clipped later; the corner the edges start from is the
    // scissor's when the triangle reaches beyond it, to keep them small.
    let bx0 = (((minx + 15) >> 4) as i32).max(e.clip[0]);
    let by0 = (((miny + 15) >> 4) as i32).max(e.clip[1]);
    let bbox = [bx0, by0, ((maxx + 15) >> 4) as i32, ((maxy + 15) >> 4) as i32];
    let edges = [(1, 2), (2, 0), (0, 1)];
    let start = (i64::from(bx0) * 16, i64::from(by0) * 16);
    let mut w = [0i64; 3];
    let mut unbiased = [0i64; 3];
    let mut sx = [0i64; 3];
    let mut sy = [0i64; 3];
    for (k, &(i, j)) in edges.iter().enumerate() {
        let (dx, dy) = ((p[j].0 - p[i].0) * sign, (p[j].1 - p[i].1) * sign);
        // The top-left rule, folded into the value: with the edges oriented
        // so the inside is positive (y down), a left edge goes up (dy < 0)
        // and a top edge right (dy = 0, dx > 0).
        let bias = if (dy == 0 && dx > 0) || dy < 0 { 0 } else { -1 };
        unbiased[k] = edge(p[i], p[j], start) * sign;
        w[k] = unbiased[k] + bias;
        sx[k] = -dy * 16;
        sy[k] = dx * 16;
    }
    // Attribute planes, from the barycentric weights' (as draw.rs).
    let inv = 1.0 / (area * sign) as f64;
    let base_w: [f64; 3] = unbiased.map(|u| u as f64 * inv);
    let step_x: [f64; 3] = sx.map(|s| s as f64 * inv);
    let step_y: [f64; 3] = sy.map(|s| s as f64 * inv);
    let a = [attrs(&v[0]), attrs(&v[1]), attrs(&v[2])];
    for k in 0..11 {
        let at = |weights: [f64; 3]| a[0][k] * weights[0] + a[1][k] * weights[1] + a[2][k] * weights[2];
        put_f(words, 14 + 3 * k, at(base_w));
        put_f(words, 15 + 3 * k, at(step_x));
        put_f(words, 16 + 3 * k, at(step_y));
    }
    words[0] = KIND_TRIANGLE;
    words[47] = color(&v[2]);
    for k in 0..3 {
        words[5 + k] = w[k].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32 as u32;
        words[8 + k] = sx[k] as i32 as u32;
        words[11 + k] = sy[k] as i32 as u32;
    }
    words[1] = bx0 as u32;
    words[2] = by0 as u32;
    Some(bbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_of_pages() {
        let mut p = Pages::default();
        assert_eq!(p.runs(0).count(), 0);
        for page in [0, 1, 63, 64, 65, 200, 511] {
            p.add(page);
        }
        assert_eq!(p.runs(0).collect::<Vec<_>>(), [(0, 2), (63, 3), (200, 1), (511, 1)]);
        assert_eq!(p.runs(61).collect::<Vec<_>>(), [(0, 66), (200, 1), (511, 1)]);
    }

    /// A texture within its page reaches the next one only when its blocks
    /// do.
    #[test]
    fn pages_of_small_textures() {
        let pages = |psm, block, w, h| {
            let mut p = Pages::default();
            p.add_area(psm, block, 1, [0, 0, w, h]);
            (0..512)
                .filter(|&k| p.0[k / 64] >> (k % 64) & 1 != 0)
                .collect::<Vec<_>>()
        };
        // 32 bits, 16×16: blocks 0 to 3.
        assert_eq!(pages(0x00, 28, 16, 16), [0]);
        assert_eq!(pages(0x00, 29, 16, 16), [0, 1]);
        // 4 bits, 64×32: blocks 0 to 3; 128×128: all.
        assert_eq!(pages(0x14, 32 + 28, 64, 32), [1]);
        assert_eq!(pages(0x14, 33, 128, 128), [1, 2]);
        // 8 bits, 32×16: blocks 0 and 1; the last page wraps.
        assert_eq!(pages(0x13, 16382, 32, 16), [511]);
        assert_eq!(pages(0x13, 16383, 32, 16), [0, 511]);
    }

    /// A frame buffer's red copied to its alpha, read as 8 bits (Need for
    /// Speed Underground 2's demo, in Burnout 3): no snapshot, and sprite
    /// after sprite in a batch.
    #[test]
    fn channels_of_a_frame_buffer() {
        let sprite = |mask: u64, u: u16, v: u16| {
            let regs = DrawRegs {
                prim: 0x156,
                frame: 8 << 16 | mask << 32,
                zbuf: 0x0A00_0000 | 1 << 32,
                test: 0x30000,
                tex0: 2 << 14 | 0x13 << 20 | 10 << 26 | 10 << 30,
                tex1: 1,
                clamp: 0xF73,
                scissor: 511 << 16 | 511 << 48,
                ..Default::default()
            };
            let at = |x: u16, y: u16, u: u16, v: u16| Vertex {
                x: (x * 16).into(),
                y: (y * 16).into(),
                u: (u * 16 + 8).into(),
                v: (v * 16 + 8).into(),
                q: 1.0,
                ..Default::default()
            };
            let c = Context::new(&regs, 0);
            let mut words = [0; PRIM_WORDS];
            let v = [at(24, 10, u, v), at(32, 12, u + 8, v + 2)];
            setup(6, &c, &v, &mut words).expect("drawn")
        };
        let lanes = |p: &Prim| (p.reads.expect("textured").lanes, p.prim & PRIM_SNAPSHOT != 0);
        // Red (bit 3 of u always 0) and green, into alpha.
        let red = sprite(0x00FF_FFFF, 52, 20);
        assert_eq!(lanes(&red), (0b0001, false));
        assert_eq!(red.writes[0].map(|w| w.lanes), Some(0b1000));
        assert!(red.writes[1].is_none());
        assert_eq!(lanes(&sprite(0x00FF_FFFF, 52, 22)), (0b0010, false));
        // Rows of both; into red itself.
        assert_eq!(lanes(&sprite(0x00FF_FFFF, 52, 21)), (0b0011, false));
        let own = |p: &Prim| p.reads.and_then(|r| r.own);
        assert_eq!(own(&red), None);
        // Red into red: each pixel its own, through the frame's layout.
        let same = sprite(0xFFFF_FF00, 52, 20);
        assert_eq!(lanes(&same), (0b0001, false));
        assert_eq!(own(&same), same.writes[0].map(|w| w.layout));
        // Another pixel's, four to the right or two rows down.
        for other in [sprite(0xFFFF_FF00, 48, 20), sprite(0xFFFF_FF00, 52, 24)] {
            assert_eq!((lanes(&other), own(&other)), ((0b0001, true), None));
        }
    }

    /// The frame buffer drawn onto itself one to one, filtered (the same
    /// demo, by tiles of 32 pixels): each pixel its own at texels' centres
    /// only.
    #[test]
    fn a_frame_buffer_onto_itself() {
        let own = |offset: u32| {
            let regs = DrawRegs {
                prim: 0x15E,
                frame: 8 << 16,
                test: 0x30000,
                zbuf: 1 << 32,
                tex0: 8 << 14 | 9 << 26 | 9 << 30,
                tex1: 0xA0,
                clamp: 5,
                scissor: 511 << 16 | 511 << 48,
                ..Default::default()
            };
            let at = |x: u32, y: u32| Vertex {
                x: x * 16,
                y: y * 16,
                u: x * 16 + offset,
                v: y * 16 + 8,
                q: 1.0,
                ..Default::default()
            };
            let mut words = [0; PRIM_WORDS];
            let c = Context::new(&regs, 0);
            let p = setup(6, &c, &[at(480, 32), at(512, 64)], &mut words).expect("drawn");
            (p.reads.expect("textured").own.is_some(), p.prim & PRIM_SNAPSHOT != 0)
        };
        assert_eq!(own(8), (true, false));
        assert_eq!(own(9), (false, true));
        assert_eq!(own(7), (false, true));
        assert_eq!(own(24), (false, true));
    }

    /// `is_own_word`'s bits against the layouts themselves.
    #[test]
    fn the_word_of_an_8_bit_texel() {
        use texel_ps2::gs::mem;
        for v in 0..64u32 {
            for u in 0..128u32 {
                let bit = (u >> 2 ^ v >> 1 ^ v >> 2) & 1;
                let (x, y) = ((u & 3) | bit << 2 | (u >> 4) << 3, (v & 1) | (v >> 2) << 1);
                let byte = mem::addr8(0, 2, u, v);
                assert_eq!(byte >> 2, mem::addr32(0, 1, x, y, false));
                assert_eq!(byte & 3, (v >> 1 & 1) | (u >> 3 & 1) << 1);
            }
        }
    }
}
