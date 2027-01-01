//! Primitive setup, on the CPU: a recorded draw becomes a record for the
//! shader (see gs.wgsl), in two parts: a head of `HEAD_WORDS` words, with its
//! covered area; and a body only as long as it needs, with its colour, the
//! attributes its registers use as planes, and edge functions (triangles) or
//! end points (lines). Most triangles are their vertices instead, which the
//! shader interpolates: those of a strip share them (see `Corners`). And the registers its pixels need, `REG_WORDS` words that consecutive
//! primitives mostly share (stored once, see `GpuGs::submit`). The same
//! setup as the software GS's draw.rs, so that both draw the same pixels.

use texel_ps2::gs::{DrawRegs, StripTriangle, StripVertex, Vertex, Window};

pub const HEAD_WORDS: usize = 4;
/// The longest body.
pub const BODY_WORDS: usize = 37;
/// Words where `shape` writes a body: `BODY_WORDS` at most.
pub type Body = [u32; BODY_WORDS];
pub const REG_WORDS: usize = 24;

const KIND_RECT: u32 = 0;
const KIND_TRIANGLE: u32 = 1;
const KIND_LINE: u32 = 2;
/// A triangle by its vertices (`Corners`), not by planes and edges.
const KIND_CORNERS: u32 = 3;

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

impl Prim {
    /// Whether its texture is in pages it draws into.
    pub fn touches_itself(&self) -> bool {
        self.reads
            .is_some_and(|r| self.writes.iter().flatten().any(|w| w.pages.overlaps(&r.pages)))
    }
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

    /// Those a transfer writes, `size` pixels at `at` (all, when it wraps
    /// around at 2048).
    pub fn transfer(&mut self, psm: u32, block: u32, width: u32, at: [u32; 2], size: [u32; 2]) {
        let end = [at[0] + size[0], at[1] + size[1]];
        if end[0] > 2048 || end[1] > 2048 {
            self.0 = [u64::MAX; 8];
        } else if size[0] > 0 && size[1] > 0 {
            self.add_area(psm, block, width, [at[0], at[1], end[0], end[1]]);
        }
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
    /// It goes past the buffer's width, where a pixel's address is another
    /// one's a row of pages down: another thread's.
    pub wide: bool,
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

fn color(v: &Vertex) -> u32 {
    u32::from_le_bytes(v.rgba)
}

fn rgba(v: &Vertex) -> [f64; 4] {
    v.rgba.map(f64::from)
}

fn stq(v: &Vertex) -> [f64; 3] {
    [v.s, v.t, v.q].map(f64::from)
}

fn uv(v: &Vertex) -> [f64; 2] {
    [v.u, v.v].map(f64::from)
}

/// Writes a group's planes, the same everywhere, from word `at`.
fn flat<const N: usize>(body: &mut Body, at: u8, a: [f64; N]) {
    for (k, v) in a.into_iter().enumerate() {
        let at = usize::from(at) + 3 * k;
        put_f(body, at, v);
        body[at + 1] = 0;
        body[at + 2] = 0;
    }
}

/// Where the attributes a context's draws use are in their records' bodies,
/// after the colour (word 0, for flat shading), three words each; 0 for
/// those not used (working them all out was most of a triangle's setup).
#[derive(Clone, Copy, Default)]
struct Layout {
    /// The depth test compares or writes it.
    z: u8,
    /// Gouraud shading.
    rgba: u8,
    /// s, t and q, or u and v.
    stq: u8,
    uv: u8,
    fog: u8,
    /// Past them: a triangle's edges, or a line's ends.
    end: u8,
}

impl Layout {
    fn new(prim: u32, z: bool) -> Self {
        let mut end = 1;
        let mut group = |used: bool, attributes: u8| {
            let at = if used { end } else { 0 };
            end += if used { 3 * attributes } else { 0 };
            at
        };
        let (textured, by_uv) = (prim & 0x10 != 0, prim & 0x100 != 0);
        Self {
            z: group(z, 1),
            rgba: group(prim & 8 != 0, 4),
            stq: group(textured && !by_uv, 3),
            uv: group(textured && by_uv, 2),
            fog: group(prim & 0x20 != 0, 1),
            end,
        }
    }

    /// As the shader reads it, in a register set (`REG_LAYOUT`): six bits
    /// each.
    fn word(&self) -> u32 {
        [self.z, self.rgba, self.stq.max(self.uv), self.fog, self.end]
            .iter()
            .rev()
            .fold(0, |w, &at| w << 6 | u32::from(at))
    }
}

/// Register sets' word with their `Layout`.
const REG_LAYOUT: usize = 22;
/// With XYOFFSET, its x in the low half.
const REG_OFFSET: usize = 23;
/// With the CLUT slot, and `Corners` from bit 16.
const REG_CLUT: usize = 15;

/// Where a triangle's vertices have what its context's draws use, for
/// triangles sent as such: x and y (word 0, as the game gave them), colour
/// (word 1), then these; 0 for those not used.
#[derive(Clone, Copy, Default)]
struct Corners {
    z: u8,
    /// s, t and q; or u and v, in one word.
    tex: u8,
    fog: u8,
    /// A vertex's words.
    size: u8,
    by_uv: bool,
    /// It is the first words of a `StripVertex`.
    whole: bool,
}

/// The longest vertex.
pub const CORNER_WORDS: usize = 7;

/// Triangles are sent as their vertices when these are apart by less, in 1/16
/// pixels: the shader's edges stay within 30 bits.
const NEAR: i32 = StripTriangle::NEAR;

/// Words `Context::write_corner` writes, of which the vertex is the first.
pub const STRIP_WORDS: usize = 8;
/// Room it needs past a strip's triangle.
pub const STRIP_ROOM: usize = 3 * STRIP_WORDS;

impl Corners {
    fn new(prim: u32, z: bool) -> Self {
        let mut size = 2;
        let mut words = |used: bool, words: u8| {
            let at = if used { size } else { 0 };
            size += if used { words } else { 0 };
            at
        };
        let by_uv = prim & 0x100 != 0;
        Self {
            z: words(z, 1),
            tex: words(prim & 0x10 != 0, if by_uv { 1 } else { 3 }),
            fog: words(prim & 0x20 != 0, 1),
            size,
            by_uv,
            whole: z && prim & 0x10 != 0 && !by_uv,
        }
    }

    /// As the shader reads it, four bits each.
    fn word(&self) -> u32 {
        u32::from(self.z) | u32::from(self.tex) << 4 | u32::from(self.fog) << 8 | u32::from(self.size) << 12
    }

    fn write(&self, v: &Vertex, to: &mut [u32; CORNER_WORDS]) {
        to[0] = v.x & 0xFFFF | v.y << 16;
        to[1] = color(v);
        if self.z != 0 {
            to[usize::from(self.z)] = v.z;
        }
        if self.tex != 0 {
            let at = usize::from(self.tex);
            if self.by_uv {
                to[at] = v.u & 0xFFFF | v.v << 16;
            } else {
                to[at..at + 3].copy_from_slice(&[v.s, v.t, v.q].map(f32::to_bits));
            }
        }
        if self.fog != 0 {
            to[usize::from(self.fog)] = v.fog.into();
        }
    }
}

/// What a draw's registers give each primitive drawn with them, worked out
/// once while they stay the same (see `GpuGs::submit`): the drawing
/// environment, the record's registers, and the memory touched.
pub struct Context {
    e: Window,
    regs: [u32; REG_WORDS],
    /// The frame and depth buffers, their width in pages.
    frame: Option<Buffer>,
    depth: Option<Buffer>,
    fbw: u32,
    /// The texture, for primitives that read what they draw (`feedback`).
    tex: Option<Texture>,
    /// Without Gouraud shading (its bit cleared: see `Shape::prim`), and as
    /// PRIM says.
    layouts: [Layout; 2],
    corners: Corners,
    /// Its draws change nothing: the frame buffer masked whole, depth not
    /// written; or a depth test that never passes.
    idle: bool,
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
    fn lanes(&self, s: &Shape) -> u8 {
        match self.psm {
            0x01 | 0x31 => return 0b0111,
            0x1B | 0x24 | 0x2C => return 0b1000,
            0x13 => {}
            _ => return ALL_LANES,
        }
        let exact = self.is_exact(s);
        let texels = |axis: usize| {
            exact.then(|| {
                let pixels = s.bbox[2 + axis] - s.bbox[axis];
                let (first, last) = (s.texel_at(axis, 0), s.texel_at(axis, pixels - 1));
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
            // (Halved with each level.)
            3 if self.levels => return 3,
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
    fn is_exact(&self, s: &Shape) -> bool {
        s.kind == KIND_RECT && s.prim & 0x100 != 0 && !self.linear && !self.levels
    }

    /// Whether each pixel samples only the pixel it draws, of the frame
    /// buffer: a rectangle by UV, one to one. Filtered too, when it samples
    /// at the texels' centres: the others around then weigh nothing.
    fn is_own_pixel(&self, s: &Shape) -> bool {
        if !self.is_frame || self.levels || s.kind != KIND_RECT || s.prim & 0x100 == 0 {
            return false;
        }
        // (Within a sixteenth of a texel, less what the GPU's rounding may
        // add: see the shader's `sample_level`.)
        let within = if self.linear { 0.5..0.55 } else { 0.0625..0.9375 };
        (0..2).all(|axis| {
            let (first, step) = s.uv[axis];
            let (from, end) = (s.bbox[axis], s.bbox[2 + axis]);
            step == 16.0
                && within.contains(&(first / 16.0 - from as f32))
                && self.modes[axis] != 3
                && self.wrap(axis, from) == from
                && self.wrap(axis, end - 1) == end - 1
        })
    }

    /// The same for a triangle, unfiltered: at each vertex the texel is the
    /// pixel there, so it is all over the triangle, in between the three (Q
    /// being the same). Games count a shadow volume's faces so in the frame
    /// buffer's alpha (Jak and Daxter), hundreds of triangles one over the
    /// other.
    fn is_own_triangle(&self, c: &Context, v: &[Vertex], bbox: [i32; 4]) -> bool {
        let prim = c.regs[0];
        if !self.is_frame || self.levels || self.linear || (prim & 0x100 == 0 && v.iter().any(|k| k.q != v[0].q)) {
            return false;
        }
        let Some((texels, _)) = self.texels(prim, v) else {
            return false;
        };
        // (As in `is_own_pixel`.)
        let within = 0.0625..0.9375;
        v.iter().zip(&texels).all(|(k, &(u, t))| {
            let x = (k.x as i32 - c.e.ofx) as f32 / 16.0;
            let y = (k.y as i32 - c.e.ofy) as f32 / 16.0;
            within.contains(&(u - x)) && within.contains(&(t - y))
        }) && (0..2).all(|axis| {
            let (from, end) = (bbox[axis], bbox[2 + axis]);
            self.modes[axis] != 3 && self.wrap(axis, from) == from && self.wrap(axis, end - 1) == end - 1
        })
    }

    /// Whether each pixel samples only the 32-bit word it draws, of a frame
    /// buffer read as 8-bit: a channel changed in place through a CLUT. The
    /// texture may start at any page of the frame (True Crime takes each
    /// page as a texture of its own).
    fn is_own_word(&self, frame: &Buffer, fbw: u32, s: &Shape) -> bool {
        if self.psm != 0x13 || !matches!(frame.psm, 0x00 | 0x01) || !self.is_exact(s) {
            return false;
        }
        let Some(apart) = self.block.checked_sub(frame.block).filter(|b| b % 32 == 0) else {
            return false;
        };
        // The pixels, from the corner of the texture's first page.
        let (left, top) = ((apart / 32 % fbw * 64) as i32, (apart / 32 / fbw * 32) as i32);
        let [x0, y0, x1, y1] = s.bbox;
        let [x0, y0, x1, y1] = [x0 - left, y0 - top, x1 - left, y1 - top];
        // Rows of pages: as many pages in each, or the first only.
        if (self.width >> 1).max(1) != fbw && y1 > 32 {
            return false;
        }
        // The texel at the corner, a texel a pixel from there.
        let corner = |axis: usize| {
            let (low, high) = s.texel_at(axis, 0);
            (low == high && s.uv[axis].1 == 16.0).then_some(low)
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

/// The memory a primitive samples exactly (see `Texture::sampled` and
/// `Texture::lanes`), where its whole texture
/// (`Prim::reads`) is in the way.
pub fn sampled(c: &Context, v: &[Vertex], s: &Shape, whole: &Read) -> Option<Read> {
    c.tex.as_ref().map(|t| Read {
        pages: t.sampled(c.regs[0], v),
        lanes: t.lanes(s),
        own: whole.own,
    })
}

/// PRIM's bit the GPU reads as "textures from the snapshot of GS memory
/// taken before the batch" (PRIM uses bits 0 to 10).
pub const PRIM_SNAPSHOT: u32 = 1 << 31;

impl Context {
    /// The register set's words, for a primitive whose PRIM is `prim`.
    pub fn set(&self, prim: u32) -> [u32; REG_WORDS] {
        let mut set = self.regs;
        set[0] = prim;
        set[REG_LAYOUT] = self.layout(prim).word();
        set
    }

    pub fn idle(&self) -> bool {
        self.idle
    }

    /// The words of a triangle's vertex.
    pub fn corner(&self) -> usize {
        self.corners.size.into()
    }

    /// The shape of a strip's triangle sent by its vertices.
    #[inline]
    pub fn strip(&self, bbox: [i32; 4]) -> Shape {
        Shape {
            prim: self.regs[0],
            kind: KIND_CORNERS,
            bbox,
            len: 3 * self.corner(),
            corner: self.corner(),
            uv: [(0.0, 0.0); 2],
        }
    }

    /// Writes a strip's vertex into `to` from `at` (`STRIP_WORDS` there,
    /// those past the vertex anything).
    #[inline]
    pub fn write_corner(&self, v: &StripVertex, to: &mut [u32], at: usize) {
        let to: &mut [u32; STRIP_WORDS] = (&mut to[at..at + STRIP_WORDS]).try_into().expect("STRIP_WORDS words");
        if self.corners.whole {
            *to = v.0;
        } else {
            let vertex = Vertex::from(v);
            self.corners
                .write(&vertex, to.first_chunk_mut().expect("CORNER_WORDS words"));
        }
    }

    /// Whether a small triangle covers a pixel's centre.
    pub fn meets_pixels(&self, v: &[StripVertex; 3], bbox: [i32; 4]) -> bool {
        let p = v.each_ref().map(|v| {
            (
                (v.0[0] & 0xFFFF) as i32 - self.e.ofx,
                (v.0[0] >> 16) as i32 - self.e.ofy,
            )
        });
        // (Those further apart are `shape`'s to look at.)
        let apart = |a: i32, b: i32, c: i32| a.max(b).max(c) - a.min(b).min(c);
        apart(p[0].0, p[1].0, p[2].0) >= NEAR || apart(p[0].1, p[1].1, p[2].1) >= NEAR || covers_any(p, bbox)
    }

    fn layout(&self, prim: u32) -> &Layout {
        &self.layouts[usize::from(prim & 8 != 0)]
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
        let test = field(r.test, 16, 1) != 0;
        let writes_depth = test && field(r.zbuf, 32, 1) == 0;
        let corners = Corners::new(prim as u32, depth.is_some());
        words[REG_CLUT] = clut | corners.word() << 16;
        let e = r.window();
        words[REG_OFFSET] = e.ofx as u32 & 0xFFFF | (e.ofy as u32) << 16;
        let layouts = [prim as u32 & !8, prim as u32].map(|p| Layout::new(p, depth.is_some()));
        Self {
            e,
            regs: words,
            frame,
            depth,
            fbw,
            tex,
            layouts,
            corners,
            idle: (frame.is_none() && !writes_depth) || (test && field(r.test, 17, 2) == 0),
        }
    }
}

fn put_f(body: &mut Body, at: usize, v: f64) {
    body[at] = (v as f32).to_bits();
}

/// A primitive's shape: what it covers, its record's body written.
pub struct Shape {
    /// PRIM as the kind leaves it: no Gouraud shading for points and
    /// sprites, nor for some lines.
    pub prim: u32,
    kind: u32,
    /// The covered area: x0, y0, x1, y1 (end excluded).
    pub bbox: [i32; 4],
    /// Its body's words.
    pub len: usize,
    /// A vertex's words, when the body is a triangle's vertices (0: it is
    /// not): the next triangle of a strip has the last two first.
    pub corner: usize,
    /// A rectangle's u and v (when it is drawn by them): at its corner, and
    /// a pixel's change along x and y.
    uv: [(f32, f32); 2],
}

impl Shape {
    /// The head of its record: its register set's index above the kind's two
    /// bits, its area, where its body is.
    pub fn head(&self, set: u32, body: u32) -> [u32; HEAD_WORDS] {
        let b = self.bbox.map(|v| v as u32);
        [self.kind | set << 2, b[0] | b[1] << 16, b[2] | b[3] << 16, body]
    }

    /// The texel (before wrapping) a rectangle drawn by UV samples along an
    /// axis, `n` pixels from its corner: the first and last it can be, a
    /// sixteenth of a texel around (far more than the GPU's rounding).
    fn texel_at(&self, axis: usize, n: i32) -> (i32, i32) {
        let (first, step) = self.uv[axis];
        let texel = (first + step * n as f32) / 16.0;
        ((texel - 0.0625).floor() as i32, (texel + 0.0625).floor() as i32)
    }
}

/// Sets up a draw with its registers' context, its record's body into `body`
/// (whatever it holds, for the GPU's list: no copy). `None` when nothing is
/// covered, or changed.
pub fn shape(kind: u32, c: &Context, v: &[Vertex], body: &mut Body) -> Option<Shape> {
    if c.idle {
        return None;
    }
    let mut s = Shape {
        prim: c.regs[0],
        kind: KIND_RECT,
        bbox: [0; 4],
        len: 0,
        corner: 0,
        uv: [(0.0, 0.0); 2],
    };
    match kind {
        0 => {
            let x = (v[0].x as i32 - c.e.ofx + 8) >> 4;
            let y = (v[0].y as i32 - c.e.ofy + 8) >> 4;
            s.bbox = c.e.clipped([x, y, x + 1, y + 1])?;
            point(c, &v[0], body, &mut s);
        }
        1 | 2 => line(c, &v[0], &v[1], body, &mut s)?,
        3..=5 => triangle(c, v, body, &mut s)?,
        _ => sprite(c, &v[0], &v[1], body, &mut s)?,
    }
    Some(s)
}

/// `shape`, and the memory the primitive touches.
pub fn setup(kind: u32, c: &Context, v: &[Vertex], body: &mut Body) -> Option<Prim> {
    let s = shape(kind, c, v, body)?;
    Some(memory(kind, c, v, &s))
}

/// The memory a primitive set up by `shape` touches.
pub fn memory(kind: u32, c: &Context, v: &[Vertex], s: &Shape) -> Prim {
    let (mut prim, bbox) = (s.prim, s.bbox);
    let drawn = |buffer: Option<Buffer>| {
        buffer.map(|b| {
            let mut pages = Pages::default();
            pages.add_area(b.psm, b.block, c.fbw, bbox.map(|v| v as u32));
            Written {
                pages,
                layout: b.layout,
                lanes: b.lanes,
                wide: bbox[2] as u32 > 64 * c.fbw,
            }
        })
    };
    let writes = [drawn(c.frame), drawn(c.depth)];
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
        (r.lanes, r.own) = itself(c, t, s);
        if r.own.is_none() && (3..=5).contains(&kind) && t.is_own_triangle(c, v, bbox) {
            r.own = c.frame.map(|f| f.layout);
        }
        if feedback(c, t, r, kind, v, bbox, &writes) {
            prim |= PRIM_SNAPSHOT;
        }
    }
    Prim {
        prim,
        bbox,
        writes,
        reads,
    }
}

/// Of a primitive whose texture is where it draws: the bytes it samples, and
/// the layout through which each pixel reads its own word only, if any.
fn itself(c: &Context, t: &Texture, s: &Shape) -> (u8, Option<u32>) {
    let lanes = t.lanes(s);
    let own = c
        .frame
        .filter(|f| t.is_own_pixel(s) || (f.lanes & lanes != 0 && t.is_own_word(f, c.fbw, s)))
        .map(|f| f.layout);
    (lanes, own)
}

/// How a primitive that draws into its texture's pages reads them, when it
/// reads nothing that it or another pixel of it writes: other bytes of the
/// words, or each pixel its own word. `None` otherwise (or with a depth
/// buffer, which might be there too).
pub fn harmless(c: &Context, s: &Shape) -> Option<(u8, Option<u32>)> {
    let (Some(t), Some(f), None) = (&c.tex, c.frame, c.depth) else {
        return None;
    };
    let (lanes, own) = itself(c, t, s);
    (lanes & f.lanes == 0 || own == Some(f.layout)).then_some((lanes, own))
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

/// A flat rectangle's record: a vertex's attributes as they are.
fn point(c: &Context, v: &Vertex, body: &mut Body, s: &mut Shape) {
    s.prim &= !8;
    s.kind = KIND_RECT;
    let at = c.layout(s.prim);
    s.len = at.end.into();
    body[0] = color(v);
    if at.z != 0 {
        flat(body, at.z, [f64::from(v.z)]);
    }
    if at.stq != 0 {
        flat(body, at.stq, stq(v));
    }
    if at.uv != 0 {
        flat(body, at.uv, uv(v));
        s.uv = [v.u, v.v].map(|v| (v as f32, 0.0));
    }
    if at.fog != 0 {
        flat(body, at.fog, [f64::from(v.fog)]);
    }
}

fn sprite(c: &Context, a: &Vertex, b: &Vertex, body: &mut Body, s: &mut Shape) -> Option<()> {
    let e = &c.e;
    let (ax, ay) = (a.x as i32 - e.ofx, a.y as i32 - e.ofy);
    let (bx, by) = (b.x as i32 - e.ofx, b.y as i32 - e.ofy);
    let whole = [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)].map(|v| (v + 15) >> 4);
    let bbox = e.clipped(whole)?;
    s.bbox = bbox;
    // Flat but the texture's coordinates.
    point(c, b, body, s);
    // Along each axis, from a to b: s and u with x, t and v with y.
    let mut span = |at: usize, axis: usize, p0: i32, p1: i32, c0: f64, c1: f64| {
        let step = ((c1 - c0) * 16.0 / f64::from(p1 - p0)) as f32;
        let mut base = (c0 + (c1 - c0) * f64::from(whole[axis] * 16 - p0) / f64::from(p1 - p0)) as f32;
        // Planes are relative to the box's corner: the scissor may have
        // moved it.
        let moved = bbox[axis] - whole[axis];
        if moved != 0 {
            base = (f64::from(base) + f64::from(step) * f64::from(moved)) as f32;
        }
        body[at] = base.to_bits();
        body[at + 1 + axis] = step.to_bits();
        (base, step)
    };
    let at = c.layout(s.prim);
    if at.stq != 0 {
        let at = usize::from(at.stq);
        span(at, 0, ax, bx, a.s.into(), b.s.into());
        span(at + 3, 1, ay, by, a.t.into(), b.t.into());
    }
    if at.uv != 0 {
        let at = usize::from(at.uv);
        s.uv = [
            span(at, 0, ax, bx, a.u.into(), b.u.into()),
            span(at + 3, 1, ay, by, a.v.into(), b.v.into()),
        ];
    }
    Some(())
}

fn line(c: &Context, a: &Vertex, b: &Vertex, body: &mut Body, s: &mut Shape) -> Option<()> {
    let e = &c.e;
    // Ends in 1/16 pixels.
    let (a16, b16) = (
        (a.x as i32 - e.ofx, a.y as i32 - e.ofy),
        (b.x as i32 - e.ofx, b.y as i32 - e.ofy),
    );
    let sixteenth = |v: i32| f64::from(v) / 16.0;
    let (x0, y0) = (sixteenth(a16.0), sixteenth(a16.1));
    let (x1, y1) = (sixteenth(b16.0), sixteenth(b16.1));
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).round() as i32;
    if steps == 0 {
        // A single pixel.
        let (x, y) = (x0.floor() as i32, y0.floor() as i32);
        s.bbox = e.clipped([x, y, x + 1, y + 1])?;
        point(c, a, body, s);
        body[0] = color(b);
        return Some(());
    }
    // Pixels move monotonically: the first and last bound them.
    let first = line_pixel(a16, b16, 0, steps);
    let last = line_pixel(a16, b16, steps - 1, steps);
    s.bbox = e.clipped([
        first.0.min(last.0),
        first.1.min(last.1),
        first.0.max(last.0) + 1,
        first.1.max(last.1) + 1,
    ])?;
    s.kind = KIND_LINE;
    let at = c.layout(s.prim);
    body[0] = color(b);
    // Pixel n is floor(a + (b - a) * n / steps), in integers, as the
    // software GS does.
    let end = usize::from(at.end);
    s.len = end + 5;
    body[end..end + 5].copy_from_slice(&[a16.0, a16.1, b16.0, b16.1, steps].map(|v| v as u32));
    // Planes along the line: by its position t in [0, 1).
    fn along<const N: usize>(body: &mut Body, at: u8, a: [f64; N], b: [f64; N]) {
        for k in 0..N {
            let at = usize::from(at) + 3 * k;
            put_f(body, at, a[k]);
            put_f(body, at + 1, b[k] - a[k]);
            body[at + 2] = 0;
        }
    }
    if at.z != 0 {
        along(body, at.z, [a.z.into()], [b.z.into()]);
    }
    if at.rgba != 0 {
        along(body, at.rgba, rgba(a), rgba(b));
    }
    if at.stq != 0 {
        along(body, at.stq, stq(a), stq(b));
    }
    if at.uv != 0 {
        along(body, at.uv, uv(a), uv(b));
    }
    if at.fog != 0 {
        along(body, at.fog, [a.fog.into()], [b.fog.into()]);
    }
    Some(())
}

/// Pixel `n` of a line from `a` to `b` (1/16 pixels) in `steps` pixels.
fn line_pixel(a: (i32, i32), b: (i32, i32), n: i32, steps: i32) -> (i32, i32) {
    let steps = i64::from(steps.max(1));
    let at = |p: i32, q: i32| (i64::from(p) * steps + i64::from(q - p) * i64::from(n)).div_euclid(16 * steps) as i32;
    (at(a.0, b.0), at(a.1, b.1))
}

/// Triangles in a box of at most as many pixels are looked at pixel by
/// pixel: many of a detailed model's cover none.
const TINY: i32 = StripTriangle::TINY;

fn triangle(c: &Context, v: &[Vertex], body: &mut Body, s: &mut Shape) -> Option<()> {
    let e = &c.e;
    let v: &[Vertex; 3] = v.try_into().ok()?;
    let p = [0, 1, 2].map(|i| (v[i].x as i32 - e.ofx, v[i].y as i32 - e.ofy));
    // The corner the edges and planes start from is the scissor's when the
    // triangle reaches beyond it, to keep them small.
    let bbox = e.bounds(v)?;
    let across = p[0].0.max(p[1].0).max(p[2].0) - p[0].0.min(p[1].0).min(p[2].0);
    let down = p[0].1.max(p[1].1).max(p[2].1) - p[0].1.min(p[1].1).min(p[2].1);
    if across < NEAR && down < NEAR {
        return corners(c, v, p, bbox, body, s);
    }
    let p = p.map(|(x, y)| (i64::from(x), i64::from(y)));
    let edge = |a: (i64, i64), b: (i64, i64), c: (i64, i64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    let area = edge(p[0], p[1], p[2]);
    if area == 0 {
        return None;
    }
    let sign = area.signum();
    let edges = [(1, 2), (2, 0), (0, 1)];
    let start = (i64::from(bbox[0]) * 16, i64::from(bbox[1]) * 16);
    let mut w = [0i32; 3];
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
        w[k] = (unbiased[k] + bias).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        sx[k] = -dy * 16;
        sy[k] = dx * 16;
    }
    let (across, down) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
    if across * down <= TINY {
        // (As the shader's `cover`, in its 32 bits.)
        let covered = |x: i32, y: i32| {
            (0..3).all(|k| {
                w[k].wrapping_add((sx[k] as i32).wrapping_mul(x))
                    .wrapping_add((sy[k] as i32).wrapping_mul(y))
                    >= 0
            })
        };
        if !(0..down).any(|y| (0..across).any(|x| covered(x, y))) {
            return None;
        }
    }
    s.kind = KIND_TRIANGLE;
    s.bbox = bbox;
    let at = c.layout(s.prim);
    body[0] = color(&v[2]);
    let end = usize::from(at.end);
    s.len = end + 9;
    for k in 0..3 {
        body[end + k] = w[k] as u32;
        body[end + 3 + k] = sx[k] as i32 as u32;
        body[end + 6 + k] = sy[k] as i32 as u32;
    }
    // Attribute planes, from the barycentric weights' (as draw.rs): each
    // vertex's at the corner, and its change by pixel and by row.
    let inv = 1.0 / (area * sign) as f64;
    let weights: [[f64; 3]; 3] =
        std::array::from_fn(|k| [unbiased[k] as f64 * inv, sx[k] as f64 * inv, sy[k] as f64 * inv]);
    if at.z != 0 {
        planes(body, at.z, &weights, v.each_ref().map(|v| [v.z.into()]));
    }
    if at.rgba != 0 {
        planes(body, at.rgba, &weights, v.each_ref().map(rgba));
    }
    if at.stq != 0 {
        planes(body, at.stq, &weights, v.each_ref().map(stq));
    }
    if at.uv != 0 {
        planes(body, at.uv, &weights, v.each_ref().map(uv));
    }
    if at.fog != 0 {
        planes(body, at.fog, &weights, v.each_ref().map(|v| [v.fog.into()]));
    }
    Some(())
}

/// A triangle as its vertices: `triangle`'s for those not huge, most of them.
#[inline(always)]
fn corners(
    c: &Context,
    v: &[Vertex; 3],
    p: [(i32, i32); 3],
    bbox: [i32; 4],
    body: &mut Body,
    s: &mut Shape,
) -> Option<()> {
    if edge(p[0], p[1], p[2]) == 0 {
        return None;
    }
    if (bbox[2] - bbox[0]) * (bbox[3] - bbox[1]) <= TINY && !covers_any(p, bbox) {
        return None;
    }
    s.kind = KIND_CORNERS;
    s.bbox = bbox;
    s.corner = c.corners.size.into();
    s.len = 3 * s.corner;
    for (k, v) in v.iter().enumerate() {
        let to = &mut body[k * s.corner..k * s.corner + CORNER_WORDS];
        c.corners.write(v, to.try_into().expect("CORNER_WORDS words"));
    }
    Some(())
}

/// Twice the area of a triangle whose vertices are less than `NEAR` apart.
fn edge(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

/// Whether such a triangle covers any pixel of `bbox` (as the shader's
/// `mark`).
fn covers_any(p: [(i32, i32); 3], bbox: [i32; 4]) -> bool {
    let sign = edge(p[0], p[1], p[2]).signum();
    // Each edge at the first pixel, and its change by pixel and by row.
    let edges = [(1, 2), (2, 0), (0, 1)].map(|(i, j)| {
        let (dx, dy): (i32, i32) = ((p[j].0 - p[i].0) * sign, (p[j].1 - p[i].1) * sign);
        let bias = if (dy == 0 && dx > 0) || dy < 0 { 0 } else { -1 };
        let at = dx * (bbox[1] * 16 - p[i].1) - dy * (bbox[0] * 16 - p[i].0) + bias;
        (at, -16 * dy, 16 * dx)
    });
    (0..bbox[3] - bbox[1]).any(|y| {
        (0..bbox[2] - bbox[0]).any(|x| {
            // (No sign bit in any.)
            (edges.iter()).fold(0, |all, (at, across, down)| all | (at + across * x + down * y)) >= 0
        })
    })
}

/// The head of a strip's triangle, as `Shape::head`.
#[inline]
pub fn strip_head(t: &StripTriangle, set: u32, body: u32) -> [u32; HEAD_WORDS] {
    [KIND_CORNERS | set << 2, t.area[0], t.area[1], body]
}

/// A group's planes over a triangle, from its values at the vertices.
#[inline(always)]
fn planes<const N: usize>(body: &mut Body, at: u8, weights: &[[f64; 3]; 3], a: [[f64; N]; 3]) {
    for k in 0..N {
        for step in 0..3 {
            let v = a[0][k] * weights[0][step] + a[1][k] * weights[1][step] + a[2][k] * weights[2][step];
            put_f(body, usize::from(at) + 3 * k + step, v);
        }
    }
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
        let at_page = |page: u64, at: [u16; 2], mask: u64, u: u16, v: u16| {
            let regs = DrawRegs {
                prim: 0x156,
                frame: 8 << 16 | mask << 32,
                zbuf: 0x0A00_0000 | 1 << 32,
                test: 0x30000,
                tex0: (page * 32) | 2 << 14 | 0x13 << 20 | 10 << 26 | 10 << 30,
                tex1: 1,
                clamp: 0xF73,
                scissor: 511 << 16 | 511 << 48,
                ..Default::default()
            };
            let corner = |x: u16, y: u16, u: u16, v: u16| Vertex {
                x: (x * 16).into(),
                y: (y * 16).into(),
                u: (u * 16 + 8).into(),
                v: (v * 16 + 8).into(),
                q: 1.0,
                ..Default::default()
            };
            let c = Context::new(&regs, 0);
            let mut words = [0; BODY_WORDS];
            let [x, y] = at;
            let v = [corner(x, y, u, v), corner(x + 8, y + 2, u + 8, v + 2)];
            setup(6, &c, &v, &mut words).expect("drawn")
        };
        let sprite = |mask, u, v| at_page(0, [24, 10], mask, u, v);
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
        // The texture the frame's page three rows down, two along (8 a row),
        // the sprite there; or a page beside.
        let there = at_page(26, [2 * 64 + 24, 3 * 32 + 10], 0, 52, 20);
        assert_eq!(own(&there), there.writes[0].map(|w| w.layout));
        assert_eq!(there.prim & PRIM_SNAPSHOT, 0);
        for page in [25, 27, 18, 34] {
            assert_eq!(own(&at_page(page, [2 * 64 + 24, 3 * 32 + 10], 0, 52, 20)), None);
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
            let mut words = [0; BODY_WORDS];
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
