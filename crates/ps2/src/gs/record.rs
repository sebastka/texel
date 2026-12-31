//! What reaches the GS, recorded in order for another renderer (the GPU's,
//! in `texel-ps2-gpu`): draws with the registers they depend on, transfers
//! into its memory, copies within it, and CLUT loads.

use super::{Gs, Vertex, field, reg};

/// Who renders: the software GS, a recorder, or both (to compare them);
/// or nobody (`Off`: measuring the rest of the console).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Rendering {
    #[default]
    Software,
    Record,
    /// Recorded, for a renderer that takes the commands as they come
    /// (`Gs::recorded`): most strips as `Strips`, their vertices once.
    Stream,
    Both,
    Off,
}

impl Rendering {
    pub fn software(self) -> bool {
        matches!(self, Rendering::Software | Rendering::Both)
    }

    pub fn records(self) -> bool {
        matches!(self, Rendering::Record | Rendering::Stream | Rendering::Both)
    }
}

/// What a GS recorded since `Gs::clear_commands`, where it is.
#[derive(Clone, Copy)]
pub struct Recorded<'a> {
    pub commands: &'a [Command],
    /// The register sets the draws index.
    pub sets: &'a [DrawRegs],
    pub strips: &'a Strips,
}

/// The triangles of the strips recorded (`Rendering::Stream`): what games
/// draw is nearly all strips, each triangle two vertices of the one before
/// and a new one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strips {
    pub vertices: Vec<StripVertex>,
    pub triangles: Vec<StripTriangle>,
}

/// A vertex as the GPU takes it when all of it is used: x and y (16 bits
/// each), colour, z, s, t, q, fog; then u and v (16 bits each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct StripVertex(pub [u32; 8]);

impl From<&Vertex> for StripVertex {
    fn from(v: &Vertex) -> Self {
        Self([
            v.x & 0xFFFF | v.y << 16,
            u32::from_le_bytes(v.rgba),
            v.z,
            v.s.to_bits(),
            v.t.to_bits(),
            v.q.to_bits(),
            v.fog.into(),
            v.u & 0xFFFF | v.v << 16,
        ])
    }
}

impl From<&StripVertex> for Vertex {
    fn from(StripVertex([xy, rgba, z, s, t, q, fog, uv]): &StripVertex) -> Self {
        Self {
            x: xy & 0xFFFF,
            y: xy >> 16,
            z: *z,
            fog: *fog as u8,
            rgba: rgba.to_le_bytes(),
            s: f32::from_bits(*s),
            t: f32::from_bits(*t),
            q: f32::from_bits(*q),
            u: uv & 0xFFFF,
            v: uv >> 16,
        }
    }
}

/// A strip's triangle, with a surface and in the scissor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripTriangle {
    /// Its last vertex, the two before being its others; with `FEW` and
    /// `FAR`.
    pub last: u32,
    /// The pixels it may cover (`Window::bounds`): x0 and y0, then x1 and y1
    /// (excluded), 16 bits each.
    pub area: [u32; 2],
}

impl StripTriangle {
    /// Its area is `TINY` pixels at most: it may cover none.
    pub const FEW: u32 = 1 << 31;
    /// Its vertices may be `NEAR` or more apart, in 1/16 pixels.
    pub const FAR: u32 = 1 << 30;
    pub const TINY: i32 = 4;
    pub const NEAR: i32 = 1 << 14;

    pub fn bbox(&self) -> [i32; 4] {
        let [a, b] = self.area;
        [a & 0xFFFF, a >> 16, b & 0xFFFF, b >> 16].map(|v| v as i32)
    }
}

impl Strips {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.triangles.clear();
    }

    /// The triangle of the last three vertices, the last of them at `last`,
    /// if it draws anything (`Window::covers`).
    #[inline(always)]
    pub(super) fn triangle(&mut self, last: usize, [a, b, c]: [Corner; 3], w: &Window) {
        let (x0, x1) = (a.px.min(b.px).min(c.px), a.px.max(b.px).max(c.px));
        let (y0, y1) = (a.py.min(b.py).min(c.py), a.py.max(b.py).max(c.py));
        let Some([ax, ay, bx, by]) = w.clipped([x0, y0, x1, y1]) else {
            return;
        };
        // (In whole pixels, so that a few near ones count as far: the
        // renderer looks at those again.)
        let far = x1 - x0 >= StripTriangle::NEAR / 16 - 1 || y1 - y0 >= StripTriangle::NEAR / 16 - 1;
        let flat = if far {
            let d = |p: i32, q: i32| i64::from(p - q);
            d(b.x, a.x) * d(c.y, a.y) == d(b.y, a.y) * d(c.x, a.x)
        } else {
            (b.x - a.x) * (c.y - a.y) == (b.y - a.y) * (c.x - a.x)
        };
        if flat {
            return;
        }
        let few = (bx - ax) * (by - ay) <= StripTriangle::TINY;
        self.triangles.push(StripTriangle {
            last: last as u32 | if few { StripTriangle::FEW } else { 0 } | if far { StripTriangle::FAR } else { 0 },
            area: [ax as u32 | (ay as u32) << 16, bx as u32 | (by as u32) << 16],
        });
    }
}

/// Where a strip's vertex is: in 1/16 pixels as the game gave it, and the
/// first pixel whose centre is at it or after.
#[derive(Clone, Copy, Default)]
pub(super) struct Corner {
    x: i32,
    y: i32,
    px: i32,
    py: i32,
}

impl Corner {
    #[inline(always)]
    pub fn new(xy: u32, w: &Window) -> Self {
        let (x, y) = ((xy & 0xFFFF) as i32, (xy >> 16) as i32);
        Self {
            x,
            y,
            px: (x - w.ofx + 15) >> 4,
            py: (y - w.ofy + 15) >> 4,
        }
    }
}

/// Commands taken from the GS, and the register sets their draws index.
#[derive(Default)]
pub struct Recording {
    pub commands: Vec<Command>,
    pub sets: Vec<DrawRegs>,
    pub strips: Strips,
}

impl Recording {
    pub fn recorded(&self) -> Recorded<'_> {
        Recorded {
            commands: &self.commands,
            sets: &self.sets,
            strips: &self.strips,
        }
    }

    /// The commands with the strips' triangles as draws of their own, as
    /// `Rendering::Record` has them.
    pub fn single_draws(&self) -> Vec<Command> {
        let mut out = Vec::new();
        for c in &self.commands {
            let Command::Strip { regs, first, count } = c else {
                out.push(c.clone());
                continue;
            };
            for t in &self.strips.triangles[*first as usize..(first + count) as usize] {
                let last = (t.last & !(StripTriangle::FEW | StripTriangle::FAR)) as usize;
                let vertices: Vec<Vertex> = self.strips.vertices[last - 2..=last].iter().map(Vertex::from).collect();
                out.push(Command::Draw {
                    kind: 4,
                    regs: *regs,
                    vertices: Vertices::new(&vertices),
                });
            }
        }
        out
    }

    /// A draw's registers (`Command::Draw`'s `regs`).
    pub fn regs(&self, index: u32) -> &DrawRegs {
        &self.sets[index as usize]
    }

    /// Appends `commands` and the register sets their draws index to `out`,
    /// for a renderer elsewhere (another worker): `decode` reads them back.
    /// Little-endian: the sets' count and their registers, then each
    /// command, a tag byte first.
    pub fn encode(commands: &[Command], sets: &[DrawRegs], out: &mut Vec<u8>) {
        out.extend_from_slice(&(sets.len() as u32).to_le_bytes());
        for s in sets {
            for v in s.words() {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        let u32s = |out: &mut Vec<u8>, vs: &[u32]| {
            for v in vs {
                out.extend_from_slice(&v.to_le_bytes());
            }
        };
        for c in commands {
            match c {
                Command::Draw { kind, regs, vertices } => {
                    // Made on the stack, appended once (most commands are
                    // draws: a capacity check a field would show).
                    let mut b = [0u8; 7 + 3 * VERTEX_BYTES];
                    b[0] = TAG_DRAW;
                    b[1] = *kind as u8;
                    b[2..6].copy_from_slice(&regs.to_le_bytes());
                    b[6] = vertices.len() as u8;
                    for (v, to) in vertices.iter().zip(b[7..].as_chunks_mut::<VERTEX_BYTES>().0.iter_mut()) {
                        to[0..4].copy_from_slice(&v.x.to_le_bytes());
                        to[4..8].copy_from_slice(&v.y.to_le_bytes());
                        to[8..12].copy_from_slice(&v.z.to_le_bytes());
                        to[12] = v.fog;
                        to[13..17].copy_from_slice(&v.rgba);
                        to[17..21].copy_from_slice(&v.s.to_bits().to_le_bytes());
                        to[21..25].copy_from_slice(&v.t.to_bits().to_le_bytes());
                        to[25..29].copy_from_slice(&v.q.to_bits().to_le_bytes());
                        to[29..33].copy_from_slice(&v.u.to_le_bytes());
                        to[33..37].copy_from_slice(&v.v.to_le_bytes());
                    }
                    out.extend_from_slice(&b[..7 + vertices.len() * VERTEX_BYTES]);
                }
                // (Only of a GS whose commands are taken where they are.)
                Command::Strip { .. } => debug_assert!(false, "a strip in a recording"),
                Command::Pixels {
                    bp,
                    bw,
                    psm,
                    x,
                    y,
                    w,
                    first,
                    count,
                    data,
                } => {
                    out.push(TAG_PIXELS);
                    u32s(out, &[*bp, *bw, *psm, *x, *y, *w, *first, *count, data.len() as u32]);
                    u32s(out, data);
                }
                Command::Copy {
                    sbp,
                    sbw,
                    spsm,
                    sx,
                    sy,
                    dbp,
                    dbw,
                    dpsm,
                    dx,
                    dy,
                    w,
                    h,
                } => {
                    out.push(TAG_COPY);
                    u32s(out, &[*sbp, *sbw, *spsm, *sx, *sy, *dbp, *dbw, *dpsm, *dx, *dy, *w, *h]);
                }
                Command::Clut { tex0 } => {
                    out.push(TAG_CLUT);
                    out.extend_from_slice(&tex0.to_le_bytes());
                }
            }
        }
    }

    /// Reads what `encode` wrote into this recording (its lists keep their
    /// room). `None` when the bytes are not such a recording.
    pub fn decode(&mut self, bytes: &[u8]) -> Option<()> {
        self.commands.clear();
        self.sets.clear();
        let mut r = Reader(bytes);
        let n = r.u32()?;
        for _ in 0..n {
            let mut w = [0u64; 16];
            for v in &mut w {
                *v = r.u64()?;
            }
            self.sets.push(DrawRegs::from_words(w));
        }
        while !r.0.is_empty() {
            let c = match r.u8()? {
                TAG_DRAW => {
                    let kind = u32::from(r.u8()?);
                    let regs = r.u32()?;
                    let n = usize::from(r.u8()?);
                    if n > 3 {
                        return None;
                    }
                    let mut v = [Vertex::default(); 3];
                    for v in &mut v[..n] {
                        v.x = r.u32()?;
                        v.y = r.u32()?;
                        v.z = r.u32()?;
                        v.fog = r.u8()?;
                        v.rgba = r.take::<4>()?;
                        v.s = f32::from_bits(r.u32()?);
                        v.t = f32::from_bits(r.u32()?);
                        v.q = f32::from_bits(r.u32()?);
                        v.u = r.u32()?;
                        v.v = r.u32()?;
                    }
                    Command::Draw {
                        kind,
                        regs,
                        vertices: Vertices::new(&v[..n]),
                    }
                }
                TAG_PIXELS => {
                    let [bp, bw, psm, x, y, w, first, count, len] = r.u32s::<9>()?;
                    let len = len as usize;
                    if r.0.len() < 4 * len {
                        return None;
                    }
                    let data = r.0[..4 * len]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| u32::from_le_bytes(*b))
                        .collect();
                    r.0 = &r.0[4 * len..];
                    Command::Pixels {
                        bp,
                        bw,
                        psm,
                        x,
                        y,
                        w,
                        first,
                        count,
                        data,
                    }
                }
                TAG_COPY => {
                    let [sbp, sbw, spsm, sx, sy, dbp, dbw, dpsm, dx, dy, w, h] = r.u32s::<12>()?;
                    Command::Copy {
                        sbp,
                        sbw,
                        spsm,
                        sx,
                        sy,
                        dbp,
                        dbw,
                        dpsm,
                        dx,
                        dy,
                        w,
                        h,
                    }
                }
                TAG_CLUT => Command::Clut { tex0: r.u64()? },
                _ => return None,
            };
            self.commands.push(c);
        }
        Some(())
    }
}

/// A vertex's bytes in a draw (see `Recording::encode`).
const VERTEX_BYTES: usize = 37;

const TAG_DRAW: u8 = 0;
const TAG_PIXELS: u8 = 1;
const TAG_COPY: u8 = 2;
const TAG_CLUT: u8 = 3;

/// Reads `Recording::encode`'s bytes.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take::<1>()?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take()?))
    }

    fn u32s<const N: usize>(&mut self) -> Option<[u32; N]> {
        let mut out = [0; N];
        for v in &mut out {
            *v = self.u32()?;
        }
        Some(out)
    }
}

/// The registers a draw depends on, for its context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawRegs {
    /// PRIM, or PRMODE (with PRIM's type) when PRMODECONT says so.
    pub prim: u64,
    pub frame: u64,
    pub zbuf: u64,
    pub test: u64,
    pub alpha: u64,
    pub scissor: u64,
    pub xyoffset: u64,
    pub tex0: u64,
    pub tex1: u64,
    /// Mipmap levels 1 to 3, and 4 to 6.
    pub miptbp1: u64,
    pub miptbp2: u64,
    pub clamp: u64,
    pub fba: u64,
    pub texa: u64,
    pub fogcol: u64,
    pub colclamp: u64,
}

impl DrawRegs {
    /// The registers in field order (for `Recording::encode`).
    fn words(&self) -> [u64; 16] {
        [
            self.prim,
            self.frame,
            self.zbuf,
            self.test,
            self.alpha,
            self.scissor,
            self.xyoffset,
            self.tex0,
            self.tex1,
            self.miptbp1,
            self.miptbp2,
            self.clamp,
            self.fba,
            self.texa,
            self.fogcol,
            self.colclamp,
        ]
    }

    fn from_words(w: [u64; 16]) -> Self {
        let [
            prim,
            frame,
            zbuf,
            test,
            alpha,
            scissor,
            xyoffset,
            tex0,
            tex1,
            miptbp1,
            miptbp2,
            clamp,
            fba,
            texa,
            fogcol,
            colclamp,
        ] = w;
        Self {
            prim,
            frame,
            zbuf,
            test,
            alpha,
            scissor,
            xyoffset,
            tex0,
            tex1,
            miptbp1,
            miptbp2,
            clamp,
            fba,
            texa,
            fogcol,
            colclamp,
        }
    }
}

/// Where a draw's vertices land on the screen: XYOFFSET, and the scissor
/// (in pixels, end excluded, within the 2048×2048 space).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Window {
    pub ofx: i32,
    pub ofy: i32,
    pub clip: [i32; 4],
}

impl DrawRegs {
    pub fn window(&self) -> Window {
        let s = self.scissor;
        Window {
            ofx: field(self.xyoffset, 0, 16) as i32,
            ofy: field(self.xyoffset, 32, 16) as i32,
            clip: [
                field(s, 0, 11) as i32,
                field(s, 32, 11) as i32,
                (field(s, 16, 11) as i32 + 1).min(2048),
                (field(s, 48, 11) as i32 + 1).min(2048),
            ],
        }
    }
}

impl Window {
    /// The pixels whose centres are within the box around `v` (a triangle's
    /// or a sprite's vertices) and the scissor; `None` when there are none.
    #[inline]
    pub fn bounds(&self, v: &[Vertex]) -> Option<[i32; 4]> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for v in v {
            (x0, y0) = (x0.min(v.x), y0.min(v.y));
            (x1, y1) = (x1.max(v.x), y1.max(v.y));
        }
        let pixel = |p: u32, offset: i32| (p as i32 - offset + 15) >> 4;
        self.clipped([
            pixel(x0, self.ofx),
            pixel(y0, self.ofy),
            pixel(x1, self.ofx),
            pixel(y1, self.ofy),
        ])
    }

    /// What of an area the scissor leaves, if anything.
    #[inline]
    pub fn clipped(&self, area: [i32; 4]) -> Option<[i32; 4]> {
        let c = &self.clip;
        let b = [
            area[0].max(c[0]),
            area[1].max(c[1]),
            area[2].min(c[2]),
            area[3].min(c[3]),
        ];
        (b[0] < b[2] && b[1] < b[3]).then_some(b)
    }

    #[inline]
    pub(super) fn covers(&self, v: &[Vertex]) -> bool {
        // (Triangles without a surface too: strips are joined by them.)
        let flat = |[a, b, c]: &[Vertex; 3]| {
            let d = |p: u32, q: u32| i64::from(p) - i64::from(q);
            d(b.x, a.x) * d(c.y, a.y) == d(b.y, a.y) * d(c.x, a.x)
        };
        self.bounds(v).is_some() && !v.try_into().is_ok_and(flat)
    }
}

/// A primitive's vertices (one to three), kept inline: a draw allocates
/// nothing. Reads as a slice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertices {
    v: [Vertex; 3],
    n: u8,
}

impl Vertices {
    pub fn new(from: &[Vertex]) -> Self {
        let n = from.len().min(3);
        if n == 0 {
            return Self {
                v: [Vertex::default(); 3],
                n: 0,
            };
        }
        // The unused ones repeat the first (not filled, then overwritten).
        let v = std::array::from_fn(|k| from[if k < n { k } else { 0 }]);
        Self { v, n: n as u8 }
    }
}

impl std::ops::Deref for Vertices {
    type Target = [Vertex];
    fn deref(&self) -> &[Vertex] {
        &self.v[..usize::from(self.n)]
    }
}

impl<'a> IntoIterator for &'a Vertices {
    type Item = &'a Vertex;
    type IntoIter = std::slice::Iter<'a, Vertex>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

// Draws are most commands, and keep their vertices inline (no allocation
// each): the other variants are the smaller ones.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A primitive: its kind (0 point, 1 line, 2 line strip, 3 triangle,
    /// 4 strip, 5 fan, 6 sprite) and vertices.
    Draw {
        kind: u32,
        /// Its registers: an index into the recording's register sets
        /// (`Gs::draw_sets`), shared by consecutive draws.
        regs: u32,
        vertices: Vertices,
    },
    /// Triangles of strips (`Strips::triangles`), `count` from `first` on,
    /// with the same registers.
    Strip { regs: u32, first: u32, count: u32 },
    /// Pixels written by a host to local transfer, in raster order over a
    /// rectangle, from pixel `first` of it: `count` of them, packed as they
    /// came, `bits(psm)` bits each from the words' low bits up (a 4-bit
    /// texture an eighth of the words one a pixel would take).
    Pixels {
        bp: u32,
        bw: u32,
        psm: u32,
        x: u32,
        y: u32,
        w: u32,
        first: u32,
        count: u32,
        data: Vec<u32>,
    },
    /// A local to local transfer.
    Copy {
        sbp: u32,
        sbw: u32,
        spsm: u32,
        sx: u32,
        sy: u32,
        dbp: u32,
        dbw: u32,
        dpsm: u32,
        dx: u32,
        dy: u32,
        w: u32,
        h: u32,
    },
    /// A CLUT load, as TEX0 asks (its CLD said to load).
    Clut { tex0: u64 },
}

impl Gs {
    /// The registers the next draw depends on.
    pub(super) fn draw_regs(&self) -> DrawRegs {
        let r = &self.regs;
        let prim = r[reg::PRIM as usize];
        let prim = if r[reg::PRMODECONT as usize] & 1 != 0 {
            prim
        } else {
            (r[reg::PRMODE as usize] & !7) | (prim & 7)
        };
        let c = field(prim, 9, 1) as usize;
        DrawRegs {
            prim,
            frame: r[reg::FRAME_1 as usize + c],
            zbuf: r[reg::ZBUF_1 as usize + c],
            test: r[reg::TEST_1 as usize + c],
            alpha: r[reg::ALPHA_1 as usize + c],
            scissor: r[reg::SCISSOR_1 as usize + c],
            xyoffset: r[reg::XYOFFSET_1 as usize + c],
            tex0: r[reg::TEX0_1 as usize + c],
            tex1: r[reg::TEX1_1 as usize + c],
            miptbp1: r[reg::MIPTBP1_1 as usize + c],
            miptbp2: r[reg::MIPTBP2_1 as usize + c],
            clamp: r[reg::CLAMP_1 as usize + c],
            fba: r[reg::FBA_1 as usize + c],
            texa: r[reg::TEXA as usize],
            fogcol: r[reg::FOGCOL as usize],
            colclamp: r[reg::COLCLAMP as usize],
        }
    }

    /// Records a transferred pixel: appended to the last command when it
    /// continues it.
    pub(super) fn record_pixel(&mut self, target: (u32, u32, u32, u32, u32, u32), index: u32, value: u32) {
        self.record_pixels(target, index, std::iter::once(value));
    }

    /// Records transferred pixels from pixel `index` on: appended to the
    /// last command when they continue it.
    pub(super) fn record_pixels(
        &mut self,
        target: (u32, u32, u32, u32, u32, u32),
        index: u32,
        values: impl Iterator<Item = u32>,
    ) {
        let bits = super::mem::bits(target.2);
        let mask = if bits == 32 { u32::MAX } else { (1 << bits) - 1 };
        let (count, data) = self.pixels_at(target, index);
        for v in values {
            let at = *count * bits;
            if at.is_multiple_of(32) {
                data.push(v & mask);
            } else {
                *data.last_mut().expect("a word begun") |= (v & mask) << (at % 32);
            }
            *count += 1;
        }
    }

    /// Records transferred words, packed as they came (`bits(psm)` bits a
    /// pixel), from pixel `index` on: copied as they are while the pixels
    /// before them filled whole words, as they do but after a transfer's
    /// odd pixel (in 24 bits, or a lone one).
    pub(super) fn record_words(
        &mut self,
        target: (u32, u32, u32, u32, u32, u32),
        index: u32,
        words: impl Iterator<Item = u32> + Clone,
    ) {
        let bits = super::mem::bits(target.2);
        let (count, data) = self.pixels_at(target, index);
        if (*count * bits).is_multiple_of(32) {
            let before = data.len();
            data.extend(words.clone());
            *count += (data.len() - before) as u32 * (32 / bits);
            return;
        }
        let mask = if bits == 32 { u32::MAX } else { (1 << bits) - 1 };
        let values = words.flat_map(move |w| (0..32 / bits).map(move |k| (w >> (bits * k)) & mask));
        self.record_pixels(target, index, values);
    }

    /// The last command's pixel count and words when pixel `index` of
    /// `target` continues it, else a new command's.
    fn pixels_at(&mut self, target: (u32, u32, u32, u32, u32, u32), index: u32) -> (&mut u32, &mut Vec<u32>) {
        let (bp, bw, psm, x, y, w) = target;
        let continues = matches!(
            self.commands.last(),
            Some(Command::Pixels { bp: b, bw: bwl, psm: p, x: xl, y: yl, w: wl, first, count, .. })
                if (*b, *bwl, *p, *xl, *yl, *wl) == (bp, bw, psm, x, y, w) && *first + *count == index
        );
        if !continues {
            self.commands.push(Command::Pixels {
                bp,
                bw,
                psm,
                x,
                y,
                w,
                first: index,
                count: 0,
                data: Vec::new(),
            });
        }
        match self.commands.last_mut() {
            Some(Command::Pixels { count, data, .. }) => (count, data),
            _ => unreachable!("pixels just found or pushed"),
        }
    }

    /// The commands recorded since the last call, and the register sets
    /// their draws index.
    pub fn take_commands(&mut self) -> Recording {
        self.sets_current = false;
        Recording {
            commands: std::mem::take(&mut self.commands),
            sets: std::mem::take(&mut self.draw_sets),
            strips: std::mem::take(&mut self.strips),
        }
    }

    /// The register sets the recorded draws index.
    pub fn draw_sets(&self) -> &[DrawRegs] {
        &self.draw_sets
    }

    /// The index of the registers the next draw depends on: a new set
    /// only after a write to one of them (`sets_current` cleared).
    pub(super) fn draw_set(&mut self) -> u32 {
        if !self.sets_current {
            let regs = self.draw_regs();
            self.window = regs.window();
            if self.draw_sets.last() != Some(&regs) {
                self.draw_sets.push(regs);
            }
            self.sets_current = true;
        }
        (self.draw_sets.len() - 1) as u32
    }

    /// The commands recorded since `clear_commands`: for a renderer run
    /// every frame, the list keeping its room (`take_commands` would leave
    /// it to grow again from nothing).
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    /// The same, with the strips (`Rendering::Stream`).
    pub fn recorded(&self) -> Recorded<'_> {
        Recorded {
            commands: &self.commands,
            sets: &self.draw_sets,
            strips: &self.strips,
        }
    }

    /// How much was recorded: commands, a strip's triangles each as one.
    pub fn pending(&self) -> usize {
        self.commands.len() + self.strips.triangles.len()
    }

    pub fn clear_commands(&mut self) {
        self.commands.clear();
        self.strips.clear();
        self.draw_sets.clear();
        self.sets_current = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pixels recorded one at a time, a run at a time or as packed words,
    /// at any pixel of a word: packed back as they would be one at a time,
    /// in every size (a new command where they do not continue the last).
    #[test]
    fn pixels_packed_as_they_came() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % u64::from(n)) as u32
        };
        for psm in [0x00, 0x01, 0x02, 0x13, 0x14, 0x1B, 0x24, 0x2C, 0x31] {
            let bits = super::super::mem::bits(psm);
            let mask = if bits == 32 { u32::MAX } else { (1 << bits) - 1 };
            for _ in 0..200 {
                let mut gs = Gs::default();
                let target = (5, 2, psm, 3, 4, 64);
                let mut expected = Vec::new();
                let first = next(100);
                let mut index = first;
                for _ in 0..next(12) + 1 {
                    let before = expected.len();
                    match next(3) {
                        0 => {
                            let v = next(u32::MAX);
                            gs.record_pixel(target, index, v);
                            expected.push(v & mask);
                        }
                        1 => {
                            let vs: Vec<u32> = (0..next(9)).map(|_| next(u32::MAX)).collect();
                            gs.record_pixels(target, index, vs.iter().copied());
                            expected.extend(vs.iter().map(|v| v & mask));
                        }
                        _ => {
                            let ws: Vec<u32> = (0..next(6)).map(|_| next(u32::MAX) ^ next(4) << 30).collect();
                            gs.record_words(target, index, ws.iter().copied());
                            for w in &ws {
                                expected.extend((0..32 / bits).map(|k| (w >> (bits * k)) & mask));
                            }
                        }
                    }
                    index += (expected.len() - before) as u32;
                }
                // Elsewhere: a command of its own.
                gs.record_pixel(target, index + 1, 1);
                let commands = gs.take_commands().commands;
                let Some(Command::Pixels {
                    first: f, count, data, ..
                }) = commands.first()
                else {
                    panic!("pixels recorded");
                };
                assert_eq!((*f, *count as usize), (first, expected.len()), "{psm:#x}");
                let back: Vec<u32> = (0..*count)
                    .map(|n| (data[(n * bits / 32) as usize] >> (n * bits % 32)) & mask)
                    .collect();
                assert_eq!(back, expected, "{psm:#x}");
                assert_eq!(data.len(), (expected.len() * bits as usize).div_ceil(32), "{psm:#x}");
                assert_eq!(commands.len(), 2, "{psm:#x}");
            }
        }
    }

    /// What `encode` writes, `decode` reads back the same: every kind of
    /// command, and the register sets.
    #[test]
    fn recordings_round_trip() {
        let v = |k: u32| Vertex {
            x: k,
            y: k + 1,
            z: 0xFFFF_FF00 + k,
            fog: k as u8,
            rgba: [1, 2, 3, k as u8],
            s: 0.5 * k as f32,
            t: -1.25,
            q: f32::from_bits(0x7F7F_FFFF),
            u: 16 * k,
            v: 0x3FFF,
        };
        let sets = vec![
            DrawRegs::default(),
            DrawRegs::from_words(std::array::from_fn(|k| 0x0123_4567_89AB_CDEF ^ k as u64)),
        ];
        let commands = vec![
            Command::Clut { tex0: u64::MAX - 5 },
            Command::Draw {
                kind: 4,
                regs: 1,
                vertices: Vertices::new(&[v(1), v(2), v(3)]),
            },
            Command::Draw {
                kind: 0,
                regs: 0,
                vertices: Vertices::new(&[v(9)]),
            },
            Command::Pixels {
                bp: 1,
                bw: 2,
                psm: 0x13,
                x: 4,
                y: 5,
                w: 6,
                first: 7,
                count: 24,
                data: vec![8, 9, u32::MAX],
            },
            Command::Copy {
                sbp: 1,
                sbw: 2,
                spsm: 3,
                sx: 4,
                sy: 5,
                dbp: 6,
                dbw: 7,
                dpsm: 8,
                dx: 9,
                dy: 10,
                w: 11,
                h: 12,
            },
        ];
        let mut bytes = Vec::new();
        Recording::encode(&commands, &sets, &mut bytes);
        let mut back = Recording::default();
        back.decode(&bytes).expect("a recording");
        assert_eq!(back.commands, commands);
        assert_eq!(back.sets, sets);
        // Cut short: refused, not misread.
        assert!(back.decode(&bytes[..bytes.len() - 1]).is_none());
    }
}
