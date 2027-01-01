//! The Graphics Synthesizer: 4 MiB of local memory, the general registers
//! that the GIF writes (drawing environment, vertices, transfers), a
//! software rasterizer (draw.rs), and the display circuits that read the
//! frame out. The privileged registers (display setup, CSR) are in
//! privileged.rs.

mod draw;
pub mod mem;
mod privileged;
mod record;

pub use privileged::{CSR_VSINT, Privileged, REG_NAMES, Shown};
pub use record::{
    Command, DrawRegs, Recorded, Recording, Rendering, StripTriangle, StripVertex, Strips, Vertices, Window,
};

use mem::{Memory, bits, psm};
use privileged::{CSR_FINISH, CSR_SIGNAL};
use record::Corner;

/// General register addresses.
pub mod reg {
    pub const PRIM: u8 = 0x00;
    pub const RGBAQ: u8 = 0x01;
    pub const ST: u8 = 0x02;
    pub const UV: u8 = 0x03;
    pub const XYZF2: u8 = 0x04;
    pub const XYZ2: u8 = 0x05;
    pub const TEX0_1: u8 = 0x06;
    pub const TEX0_2: u8 = 0x07;
    pub const CLAMP_1: u8 = 0x08;
    pub const FOG: u8 = 0x0A;
    pub const XYZF3: u8 = 0x0C;
    pub const XYZ3: u8 = 0x0D;
    pub const TEX1_1: u8 = 0x14;
    pub const MIPTBP1_1: u8 = 0x34;
    pub const MIPTBP2_1: u8 = 0x36;
    pub const TEX2_1: u8 = 0x16;
    pub const TEX2_2: u8 = 0x17;
    pub const XYOFFSET_1: u8 = 0x18;
    pub const PRMODECONT: u8 = 0x1A;
    pub const PRMODE: u8 = 0x1B;
    pub const TEXCLUT: u8 = 0x1C;
    pub const TEXA: u8 = 0x3B;
    pub const FOGCOL: u8 = 0x3D;
    pub const SCISSOR_1: u8 = 0x40;
    pub const ALPHA_1: u8 = 0x42;
    pub const DTHE: u8 = 0x45;
    pub const COLCLAMP: u8 = 0x46;
    pub const TEST_1: u8 = 0x47;
    pub const PABE: u8 = 0x49;
    pub const FBA_1: u8 = 0x4A;
    pub const FRAME_1: u8 = 0x4C;
    pub const ZBUF_1: u8 = 0x4E;
    pub const BITBLTBUF: u8 = 0x50;
    pub const TRXPOS: u8 = 0x51;
    pub const TRXREG: u8 = 0x52;
    pub const TRXDIR: u8 = 0x53;
    pub const HWREG: u8 = 0x54;
    pub const SIGNAL: u8 = 0x60;
    pub const FINISH: u8 = 0x61;
    pub const LABEL: u8 = 0x62;
}

/// MIPTBP1 for a texture's levels 1 to 3 laid out after level 0 (TEX1's
/// MTBA): each level's base pointer follows the one before (its size in
/// 256-byte blocks), with half its buffer width (1 at least).
pub(crate) fn auto_mips(tex0: u64) -> u64 {
    let psm = field(tex0, 20, 6);
    // PSMT8H, PSMT4HL and PSMT4HH textures sit in 32-bit pixels.
    let bits = match psm {
        0x02 | 0x0A => 16,
        0x13 => 8,
        0x14 => 4,
        _ => 32,
    };
    let (mut bp, mut bw) = (field(tex0, 0, 14), field(tex0, 14, 6));
    let (mut w, mut h) = (1u32 << field(tex0, 26, 4).min(10), 1u32 << field(tex0, 30, 4).min(10));
    let mut out = 0;
    for level in 0..3 {
        bp += w * h * bits / 8 / 256;
        bw = (bw / 2).max(1);
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        out |= (u64::from(bp & 0x3FFF) | u64::from(bw & 0x3F) << 14) << (20 * level);
    }
    out
}

/// Bits `lo..lo+n` of `v`.
#[inline]
pub(crate) fn field(v: u64, lo: u32, n: u32) -> u32 {
    ((v >> lo) & ((1u64 << n) - 1)) as u32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Vertex {
    /// Window coordinates, 12.4 fixed point (before XYOFFSET).
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub fog: u8,
    pub rgba: [u8; 4],
    pub s: f32,
    pub t: f32,
    pub q: f32,
    /// Texel coordinates, 12.4 fixed point.
    pub u: u32,
    pub v: u32,
}

/// The vertices waiting for their primitive to be complete: at most three.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(from = "Vec<Vertex>", into = "Vec<Vertex>")]
struct Queue {
    v: [Vertex; 3],
    n: usize,
}

impl From<Vec<Vertex>> for Queue {
    fn from(from: Vec<Vertex>) -> Self {
        let mut q = Self::default();
        // (The last ones, should a damaged state have more.)
        for v in &from[from.len().saturating_sub(2)..] {
            q.v[q.n] = *v;
            q.n += 1;
        }
        q
    }
}

impl From<Queue> for Vec<Vertex> {
    fn from(from: Queue) -> Self {
        from.get().to_vec()
    }
}

impl Queue {
    fn get(&self) -> &[Vertex] {
        &self.v[..self.n.min(3)]
    }

    fn clear(&mut self) {
        self.n = 0;
    }

    /// Adds a vertex: whether there are `needed` now.
    #[inline]
    fn push(&mut self, v: Vertex, needed: usize) -> bool {
        // (PRIM written between vertices empties it: never full here.)
        let at = self.n.min(2);
        self.v[at] = v;
        self.n = at + 1;
        self.n >= needed
    }

    /// Keeps `n` vertices, those at `from`.
    #[inline]
    fn keep(&mut self, from: [usize; 2], n: usize) {
        self.v[0] = self.v[from[0]];
        self.v[1] = self.v[from[1]];
        self.n = n;
    }
}

/// A host to local memory transfer under way.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Transfer {
    active: bool,
    x: u32,
    y: u32,
    /// Bytes waiting for a whole pixel (24-bit transfers).
    pending: Vec<u8>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Gs {
    pub privileged: Privileged,
    #[serde(skip)]
    pub mem: Memory,
    /// The general registers, by address.
    #[serde(with = "serde_big_array::BigArray")]
    pub regs: [u64; 0x63],
    vertices: Queue,
    /// Q from the last ST (packed mode) or RGBAQ.
    q: f32,
    transfer: Transfer,
    /// A local to host transfer's data (a readback), packed as the GS sends
    /// it, for VIF1's FIFO (channel 1 towards memory, or the EE reading
    /// it). Read whole when TRXDIR starts it. Not in save states: a state
    /// is saved between frames, and a game waits on its readback's DMA
    /// within one.
    #[serde(skip)]
    download: std::collections::VecDeque<u128>,
    /// A local to host transfer started whose data is not there: the GS
    /// memory is the GPU's (`serve_download`).
    #[serde(skip)]
    download_wanted: bool,
    /// The CLUT buffer: 256 entries, as stored (32 or 16 bits).
    /// Kept beside the rest in save states (see `Ps2::save_state`).
    #[serde(skip, default = "no_clut")]
    clut: [u32; 256],
    cbp0: u32,
    cbp1: u32,
    /// An event the IMR does not mask happened: the GS interrupt.
    pub irq: bool,
    /// Primitives drawn, for diagnostics.
    pub drawn: u64,
    /// Who renders; what was recorded for another renderer.
    #[serde(skip)]
    pub rendering: Rendering,
    #[serde(skip)]
    commands: Vec<Command>,
    #[serde(skip)]
    strips: Strips,
    /// The register sets recorded draws index (see `Command::Draw`), and
    /// whether the last one is still the registers' state (no register a
    /// draw depends on written since).
    #[serde(skip)]
    draw_sets: Vec<DrawRegs>,
    #[serde(skip)]
    sets_current: bool,
    /// The last register set's.
    #[serde(skip)]
    window: Window,
    /// Diagnostics, when set: the transfers started (direction, then the
    /// destination's base, width, format, position and size, the source's
    /// base, width and format, the 64-bit words of data the transfer
    /// received and how many were not zero, and the EE address its first
    /// data came from, by GIF DMA), the first million.
    #[serde(skip)]
    pub transfer_log: Option<Vec<[u32; 14]>>,
    /// Diagnostics: the EE address of the GIF DMA's current quadword.
    #[serde(skip)]
    pub dma_source: u32,
    /// Diagnostics: a pixel (window coordinates, after XYOFFSET), and the
    /// triangles drawn over it: their vertices (x, y, z before XYOFFSET).
    #[serde(skip)]
    pub probe: Option<Probe>,
    /// Diagnostics: a register, and the values written to it (how many
    /// times each, in the order first seen).
    #[serde(skip)]
    pub reg_log: Option<(u8, Vec<(u64, u64)>)>,
    /// Diagnostics: a TEX0 value, and the texture as the first draw with it
    /// samples it (level 0, CLUT applied: width, height, RGBA8 texels).
    #[serde(skip)]
    pub tex_snap: Option<(u64, Option<TexSnap>)>,
    /// Diagnostics: what reaches the GS, as a PCSX2 GS dump's packets (the
    /// boot example's `GSDUMP`, the `gsdump` example's format).
    #[serde(skip)]
    pub dump: Option<DumpStream>,
}

/// A PCSX2 GS dump's packets: the GIF's quadwords in the order they reach
/// the GS, as transfers on their paths (PCSX2's Path1New, Path2, Path3: 3,
/// 1, 2), and the vsyncs, each after the privileged registers.
#[derive(Default)]
pub struct DumpStream {
    pub bytes: Vec<u8>,
    /// Where the open transfer's size is, if the last packet is one.
    open: Option<usize>,
    path: usize,
}

impl DumpStream {
    /// A quadword on a GIF path; `tag`: a GIF tag, where a transfer may
    /// end (PCSX2's buffers for them are a few megabytes).
    pub fn qword(&mut self, path: usize, q: u128, tag: bool) {
        if let Some(at) = self.open
            && tag
            && (path != self.path || self.bytes.len() - at > 16 * 1024)
        {
            self.open = None;
        }
        self.path = path;
        match self.open {
            Some(at) => {
                let size = u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap()) + 16;
                self.bytes[at..at + 4].copy_from_slice(&size.to_le_bytes());
            }
            None => {
                self.bytes.extend_from_slice(&[0, [3, 1, 2][path]]);
                self.open = Some(self.bytes.len());
                self.bytes.extend_from_slice(&16u32.to_le_bytes());
            }
        }
        self.bytes.extend_from_slice(&q.to_le_bytes());
    }

    /// The privileged registers as PCSX2 keeps them (8 KiB: PMODE to
    /// BGCOLOR every 16 bytes from 0, CSR, IMR, BUSDIR, SIGLBLID every 16
    /// from 0x1000).
    pub fn privileged(gs: &Gs) -> Vec<u8> {
        let mut p = vec![0u8; 8192];
        for off in (0..0xF0).step_by(16).chain((0x1000..0x1090).step_by(16)) {
            p[off..off + 8].copy_from_slice(&gs.read64(off as u32).to_le_bytes());
        }
        p
    }

    fn vsync(&mut self, privileged: &[u8], field: u8) {
        self.open = None;
        self.bytes.push(3);
        self.bytes.extend_from_slice(privileged);
        self.bytes.extend_from_slice(&[1, field]);
    }
}

/// See `Gs::tex_snap`: a texture's width, height and RGBA8 texels.
pub type TexSnap = (u32, u32, Vec<u32>);

/// See `Gs::probe`: the pixel, and the triangles drawn over it: their
/// vertices (x, y, z, RGBA, fog), then PRIM, TEX0_1, TEX0_2, FRAME_1,
/// FRAME_2, ALPHA_1, TEST_1 and FOGCOL.
pub type Probe = ((i32, i32), Vec<([[u32; 5]; 3], [u64; 8])>);

fn no_clut() -> [u32; 256] {
    [0; 256]
}

impl Default for Gs {
    fn default() -> Self {
        Self {
            privileged: Privileged::default(),
            mem: Memory::default(),
            regs: [0; 0x63],
            vertices: Queue::default(),
            q: 1.0,
            transfer: Transfer::default(),
            download: std::collections::VecDeque::new(),
            download_wanted: false,
            clut: [0; 256],
            cbp0: u32::MAX,
            cbp1: u32::MAX,
            irq: false,
            drawn: 0,
            rendering: Rendering::Software,
            commands: Vec::new(),
            strips: Strips::default(),
            draw_sets: Vec::new(),
            sets_current: false,
            window: Window::default(),
            transfer_log: None,
            dma_source: 0,
            probe: None,
            reg_log: None,
            tex_snap: None,
            dump: None,
        }
    }
}

impl Gs {
    /// The CLUT draws use now (for save states).
    pub fn clut(&self) -> &[u32; 256] {
        &self.clut
    }

    /// Sets the CLUT draws use (restoring a save state).
    pub fn set_clut(&mut self, clut: &[u32]) {
        let n = clut.len().min(256);
        self.clut[..n].copy_from_slice(&clut[..n]);
    }

    // --- Privileged registers (0x12000000) -----------------------------------

    pub fn vblank(&mut self) {
        self.privileged.vblank();
        if self.dump.is_some() {
            let p = DumpStream::privileged(self);
            let field = (self.read64(0x1000) >> 13 & 1) as u8;
            if let Some(d) = self.dump.as_mut() {
                d.vsync(&p, field);
            }
        }
        // VSINT, unless masked by IMR bit 11.
        if self.privileged.imr & (1 << 11) == 0 {
            self.irq = true;
        }
    }

    pub fn read64(&self, offset: u32) -> u64 {
        self.privileged.read64(offset)
    }
    pub fn write64(&mut self, offset: u32, value: u64) {
        let imr = self.privileged.imr;
        self.privileged.write64(offset, value);
        self.irq |= self.privileged.unmasked_pending(imr);
    }
    pub fn read32(&self, offset: u32) -> u32 {
        self.privileged.read32(offset)
    }
    pub fn write32(&mut self, offset: u32, value: u32) {
        let imr = self.privileged.imr;
        self.privileged.write32(offset, value);
        self.irq |= self.privileged.unmasked_pending(imr);
    }

    // --- General registers (through the GIF) --------------------------------

    pub fn write_reg(&mut self, addr: u8, data: u64) {
        if self.reg_log.is_some() {
            self.log_reg(addr, data);
        }
        // The per-vertex registers first, most of the writes (games send
        // each vertex's): drawing's other registers stay as they are.
        match addr {
            reg::RGBAQ => {
                self.regs[addr as usize] = data;
                self.q = f32::from_bits((data >> 32) as u32);
            }
            reg::ST | reg::UV => {
                self.regs[addr as usize] = data;
            }
            reg::XYZ2 | reg::XYZF2 | reg::XYZ3 | reg::XYZF3 => {
                self.regs[addr as usize] = data;
                let with_fog = addr == reg::XYZF2 || addr == reg::XYZF3;
                let kick = addr == reg::XYZ2 || addr == reg::XYZF2;
                self.vertex(data, with_fog, kick);
            }
            _ => self.write_other(addr, data),
        }
    }

    /// Diagnostics: the values written to the register `reg_log` watches.
    #[cold]
    fn log_reg(&mut self, addr: u8, data: u64) {
        if let Some((r, seen)) = &mut self.reg_log
            && *r == addr
            && seen.len() < 4096
        {
            match seen.iter_mut().find(|(v, _)| *v == data) {
                Some(e) => e.1 += 1,
                None => seen.push((data, 1)),
            }
        }
    }

    /// The registers other than the per-vertex ones.
    #[inline(never)]
    fn write_other(&mut self, addr: u8, data: u64) {
        let a = addr as usize;
        // Registers drawing depends on: a new register set for the next
        // draw (the per-vertex ones and the others drawing does not read
        // leave it).
        if !matches!(
            addr,
            reg::FOG
                | reg::HWREG
                | reg::BITBLTBUF
                | reg::TRXPOS
                | reg::TRXREG
                | reg::TRXDIR
                | reg::SIGNAL
                | reg::FINISH
                | reg::LABEL
        ) {
            self.sets_current = false;
        }
        match addr {
            reg::PRIM => {
                self.regs[a] = data;
                self.vertices.clear();
            }
            reg::TEX0_1 | reg::TEX0_2 => {
                self.regs[a] = data;
                self.load_clut(data);
                // TEX1's MTBA: levels 1 to 3 follow level 0 in memory, each
                // a quarter of the one before, half its buffer width (the
                // GS User's Manual's automatic base pointers).
                let c = a - reg::TEX0_1 as usize;
                if field(self.regs[reg::TEX1_1 as usize + c], 9, 1) != 0 {
                    self.regs[reg::MIPTBP1_1 as usize + c] = auto_mips(data);
                }
            }
            reg::TEX2_1 | reg::TEX2_2 => {
                // TEX2 changes TEX0's format and CLUT fields only.
                let tex0 = (a - reg::TEX2_1 as usize) + reg::TEX0_1 as usize;
                let keep = !((0x3Fu64 << 20) | (0x7FF_FFFFu64 << 37));
                self.regs[tex0] = (self.regs[tex0] & keep) | (data & !keep);
                self.load_clut(self.regs[tex0]);
            }
            reg::TRXDIR => {
                self.regs[a] = data;
                self.start_transfer(field(data, 0, 2));
            }
            reg::HWREG => self.hwreg(data),
            reg::SIGNAL => {
                // ID and mask into SIGLBLID's low half.
                let p = &mut self.privileged;
                let mask = u64::from(field(data, 32, 32));
                p.siglblid = (p.siglblid & !mask) | (u64::from(field(data, 0, 32)) & mask);
                p.csr |= CSR_SIGNAL;
                if p.imr & (1 << 8) == 0 {
                    self.irq = true;
                }
            }
            reg::FINISH => {
                self.privileged.csr |= CSR_FINISH;
                if self.privileged.imr & (1 << 9) == 0 {
                    self.irq = true;
                }
            }
            reg::LABEL => {
                let p = &mut self.privileged;
                let mask = u64::from(field(data, 32, 32));
                p.siglblid = (p.siglblid & !(mask << 32)) | ((u64::from(field(data, 0, 32)) & mask) << 32);
            }
            _ => {
                if a < self.regs.len() {
                    self.regs[a] = data;
                }
            }
        }
    }

    /// A vertex: queued, and the primitive drawn when complete (`kick`).
    fn vertex(&mut self, data: u64, with_fog: bool, kick: bool) {
        let rgbaq = self.regs[reg::RGBAQ as usize];
        let st = self.regs[reg::ST as usize];
        let uv = self.regs[reg::UV as usize];
        let v = Vertex {
            x: field(data, 0, 16),
            y: field(data, 16, 16),
            z: if with_fog {
                field(data, 32, 24)
            } else {
                field(data, 32, 32)
            },
            fog: if with_fog {
                field(data, 56, 8) as u8
            } else {
                field(self.regs[reg::FOG as usize], 56, 8) as u8
            },
            rgba: [
                field(rgbaq, 0, 8) as u8,
                field(rgbaq, 8, 8) as u8,
                field(rgbaq, 16, 8) as u8,
                field(rgbaq, 24, 8) as u8,
            ],
            s: f32::from_bits(field(st, 0, 32)),
            t: f32::from_bits(field(st, 32, 32)),
            q: self.q,
            u: field(uv, 0, 14),
            v: field(uv, 16, 14),
        };
        self.push_vertex(v, kick);
    }

    /// Vertices of PACKED data, each three quadwords (ST, RGBAQ, then XYZF2
    /// with `with_fog`, else XYZ2), as `Gif::packed` gives them one register
    /// at a time: most of what games draw comes so. `q` is the path's.
    pub(crate) fn packed_vertices(&mut self, quadwords: &[[u8; 16]], with_fog: bool, q: &mut u32) {
        let fog = field(self.regs[reg::FOG as usize], 56, 8) as u8;
        if self.rendering == Rendering::Stream && field(self.regs[reg::PRIM as usize], 0, 3) == 4 {
            self.packed_strip(quadwords, with_fog, q);
            return;
        }
        for [st, rgba, xyz] in quadwords.as_chunks::<3>().0 {
            let st = u128::from_le_bytes(*st);
            let xyz = u128::from_le_bytes(*xyz);
            let w = |k: u32| (xyz >> (32 * k)) as u32;
            *q = (st >> 64) as u32;
            self.q = f32::from_bits(*q);
            let rgba = [rgba[0], rgba[4], rgba[8], rgba[12]];
            self.regs[reg::ST as usize] = st as u64;
            self.regs[reg::RGBAQ as usize] = u64::from(u32::from_le_bytes(rgba)) | u64::from(*q) << 32;
            let (x, y) = (w(0) & 0xFFFF, w(1) & 0xFFFF);
            let kick = w(3) & (1 << 15) == 0;
            let (z, f, r) = if with_fog {
                (w(2) >> 4 & 0xFF_FFFF, (w(3) >> 4) as u8, [reg::XYZF3, reg::XYZF2])
            } else {
                (w(2), fog, [reg::XYZ3, reg::XYZ2])
            };
            self.regs[r[usize::from(kick)] as usize] =
                u64::from(x | y << 16) | u64::from(z) << 32 | if with_fog { u64::from(f) << 56 } else { 0 };
            let uv = self.regs[reg::UV as usize];
            let v = Vertex {
                x,
                y,
                z,
                fog: f,
                rgba,
                s: f32::from_bits(st as u32),
                t: f32::from_bits((st >> 32) as u32),
                q: self.q,
                u: field(uv, 0, 14),
                v: field(uv, 16, 14),
            };
            self.push_vertex(v, kick);
        }
    }

    /// `packed_vertices` of a strip, recorded as `Strips`.
    fn packed_strip(&mut self, quadwords: &[[u8; 16]], with_fog: bool, q: &mut u32) {
        let vertices = quadwords.as_chunks::<3>().0;
        let Some([st, rgba, _]) = vertices.last() else { return };
        let fog = field(self.regs[reg::FOG as usize], 56, 8);
        let uv = field(self.regs[reg::UV as usize], 0, 14) | field(self.regs[reg::UV as usize], 16, 14) << 16;
        let mut queued = self.vertices.get().len().min(2);
        // (The registers of a strip that draws nothing are not recorded.)
        let draws = (vertices.iter().skip(2 - queued)).any(|[_, _, xyz]| xyz[13] & 0x80 == 0);
        let regs = if draws { self.draw_set() } else { 0 };
        let w = self.window;
        let strips = &mut self.strips;
        let first = strips.triangles.len();
        strips.vertices.reserve(vertices.len() + 2);
        strips
            .vertices
            .extend(self.vertices.get().iter().map(StripVertex::from));
        let mut corners = [Corner::default(); 2];
        for (to, v) in corners[2 - queued..].iter_mut().zip(self.vertices.get()) {
            *to = Corner::new(v.x & 0xFFFF | v.y << 16, &w);
        }
        // XYZ2's and XYZ3's last values (or XYZF2's and XYZF3's).
        let mut last = [None; 2];
        for [st, rgba, xyz] in vertices {
            let (st, xyz) = (st.as_chunks::<4>().0, xyz.as_chunks::<4>().0);
            let of = |b: &[[u8; 4]], k: usize| u32::from_le_bytes(b[k]);
            let xy = of(xyz, 0) & 0xFFFF | of(xyz, 1) << 16;
            let (z, w3) = (of(xyz, 2), of(xyz, 3));
            let (z, f) = if with_fog {
                (z >> 4 & 0xFF_FFFF, w3 >> 4 & 0xFF)
            } else {
                (z, fog)
            };
            strips.vertices.push(StripVertex([
                xy,
                u32::from_le_bytes([rgba[0], rgba[4], rgba[8], rgba[12]]),
                z,
                of(st, 0),
                of(st, 1),
                of(st, 2),
                f,
                uv,
            ]));
            let kick = w3 & 1 << 15 == 0;
            last[usize::from(kick)] =
                Some(u64::from(xy) | u64::from(z) << 32 | u64::from(if with_fog { f } else { 0 }) << 56);
            let corner = Corner::new(xy, &w);
            if queued < 2 {
                queued += 1;
            } else if kick {
                self.drawn += 1;
                strips.triangle(strips.vertices.len() - 1, [corners[0], corners[1], corner], &w);
            }
            corners = [corners[1], corner];
        }
        // The registers, the path's Q and the vertices queued, as one at a
        // time leaves them.
        let mut queue = Queue::default();
        let n = strips.vertices.len();
        for v in &strips.vertices[n - queued..] {
            queue.push(Vertex::from(v), 3);
        }
        let count = (strips.triangles.len() - first) as u32;
        self.vertices = queue;
        let st = u128::from_le_bytes(*st);
        *q = (st >> 64) as u32;
        self.q = f32::from_bits(*q);
        self.regs[reg::ST as usize] = st as u64;
        self.regs[reg::RGBAQ as usize] =
            u64::from(u32::from_le_bytes([rgba[0], rgba[4], rgba[8], rgba[12]])) | u64::from(*q) << 32;
        let to = if with_fog {
            [reg::XYZF3, reg::XYZF2]
        } else {
            [reg::XYZ3, reg::XYZ2]
        };
        for (r, v) in to.into_iter().zip(last) {
            if let Some(v) = v {
                self.regs[r as usize] = v;
            }
        }
        if count == 0 {
            return;
        }
        if let Some(Command::Strip { regs: r, count: c, .. }) = self.commands.last_mut()
            && *r == regs
        {
            *c += count;
            return;
        }
        self.commands.push(Command::Strip {
            regs,
            first: first as u32,
            count,
        });
    }

    /// Vertices of a register list of UV and XYZ2 pairs, a pair a quadword.
    pub(crate) fn listed_vertices(&mut self, quadwords: &[[u8; 16]]) {
        for q in quadwords {
            let q = u128::from_le_bytes(*q);
            self.regs[reg::UV as usize] = q as u64;
            self.regs[reg::XYZ2 as usize] = (q >> 64) as u64;
            self.vertex((q >> 64) as u64, false, true);
        }
    }

    /// Whether writes to registers are watched (diagnostics): then they go
    /// one at a time.
    pub(crate) fn watched(&self) -> bool {
        self.reg_log.is_some()
    }

    /// A vertex queued, and the primitive drawn when complete (`kick`).
    #[inline]
    fn push_vertex(&mut self, v: Vertex, kick: bool) {
        let kind = field(self.regs[reg::PRIM as usize], 0, 3);
        let needed = match kind {
            0 => 1,
            1 | 2 | 6 => 2,
            3..=5 => 3,
            _ => {
                self.vertices.clear();
                return;
            }
        };
        if !self.vertices.push(v, needed) {
            return;
        }
        if kick {
            if self.rendering.software() {
                let verts = Vertices::new(self.vertices.get());
                self.draw(kind, &verts);
            }
            if self.rendering.records() {
                let regs = self.draw_set();
                // Those off the screen, or between its pixels, are left out:
                // half of the triangles in some games.
                if kind < 3 || self.window.covers(self.vertices.get()) {
                    self.commands.push(Command::Draw {
                        kind,
                        regs,
                        vertices: Vertices::new(self.vertices.get()),
                    });
                }
            }
            self.drawn += 1;
        }
        // What stays queued for the next primitive.
        match kind {
            // The last.
            2 => self.vertices.keep([1, 1], 1),
            4 => self.vertices.keep([1, 2], 2),
            5 => self.vertices.keep([0, 2], 2),
            _ => self.vertices.clear(),
        }
    }

    // --- The CLUT buffer -------------------------------------------------------

    /// Loads the CLUT buffer as TEX0's CLD field asks, for a format with a
    /// CLUT. Others load nothing and leave CBP0 and CBP1 alone, whatever CLD
    /// says: 007: Agent Under Fire sets it for its 32-bit light maps too,
    /// whose pixels then replaced 16 colours of the walls' CLUT.
    fn load_clut(&mut self, tex0: u64) {
        if !matches!(bits(field(tex0, 20, 6)), 4 | 8) {
            return;
        }
        let cbp = field(tex0, 37, 14);
        let cld = field(tex0, 61, 3);
        let load = match cld {
            1 => true,
            2 => {
                self.cbp0 = cbp;
                true
            }
            3 => {
                self.cbp1 = cbp;
                true
            }
            4 => {
                let changed = self.cbp0 != cbp;
                self.cbp0 = cbp;
                changed
            }
            5 => {
                let changed = self.cbp1 != cbp;
                self.cbp1 = cbp;
                changed
            }
            _ => false,
        };
        if !load {
            return;
        }
        if self.rendering.records() {
            self.commands.push(Command::Clut { tex0 });
        }
        if !self.rendering.software() {
            return;
        }
        let format = field(tex0, 20, 6);
        let cpsm = field(tex0, 51, 4);
        let csa = field(tex0, 56, 5) as usize;
        let read = |m: &Memory, x: u32, y: u32| {
            if cpsm == psm::CT32 || cpsm == psm::CT24 {
                m.read(psm::CT32, cbp, 1, x, y)
            } else {
                m.read(cpsm, cbp, 1, x, y)
            }
        };
        if bits(format) == 8 {
            // 16×16 entries; bits 3 and 4 of the index are swapped.
            for i in 0..256u32 {
                let j = (i & 0xE7) | ((i & 0x08) << 1) | ((i & 0x10) >> 1);
                self.clut[i as usize] = read(&self.mem, j & 15, j >> 4);
            }
        } else {
            // 8×2 entries, at the CSA offset.
            for i in 0..16u32 {
                self.clut[(csa * 16 + i as usize) & 255] = read(&self.mem, i & 7, i >> 3);
            }
        }
    }

    // --- Transfers -------------------------------------------------------------

    fn start_transfer(&mut self, dir: u32) {
        if self.transfer_log.as_ref().is_some_and(|l| l.len() < 1_000_000) {
            let (dbp, dbw, dpsm, dx, dy, w, h) = self.transfer_target();
            let b = self.regs[reg::BITBLTBUF as usize];
            let entry = [
                dir,
                dbp,
                dbw,
                dpsm,
                dx,
                dy,
                w,
                h,
                field(b, 0, 14),
                field(b, 16, 6),
                field(b, 24, 6),
                0,
                0,
                0,
            ];
            if let Some(l) = self.transfer_log.as_mut() {
                l.push(entry);
            }
        }
        self.transfer = Transfer::default();
        match dir {
            0 => self.transfer.active = true,
            1 => self.local_to_host(),
            2 => self.local_to_local(),
            _ => {}
        }
    }

    /// The source rectangle of a local to host transfer, packed into
    /// quadwords: pixels in rows, 32-bit formats a word each, 24-bit ones
    /// 3 bytes, 16-bit ones a halfword, 8-bit a byte and 4-bit a nibble
    /// (the low first); the last quadword padded with zeros. In software
    /// rendering at once; else the GS memory is the GPU's, and the data
    /// comes when it is read (`serve_download`).
    fn local_to_host(&mut self) {
        self.download.clear();
        self.download_wanted = !self.rendering.software();
        if !self.download_wanted {
            self.download = self.pack_download(&self.mem);
        }
    }

    /// Whether a local to host transfer waits for the GPU's memory.
    pub fn download_wanted(&self) -> bool {
        self.download_wanted
    }

    /// The words of memory the transfer waiting reads: whole pages around a
    /// small rectangle, all of it for others.
    pub fn download_words(&self) -> std::ops::Range<u32> {
        /// Pixels, at most, in a small one.
        const SMALL: u32 = 4096;
        const PAGE: u32 = 2048;
        let b = self.regs[reg::BITBLTBUF as usize];
        let p = self.regs[reg::TRXPOS as usize];
        let r = self.regs[reg::TRXREG as usize];
        let (w, h) = (field(r, 0, 12), field(r, 32, 12));
        if w * h == 0 || w * h > SMALL {
            return 0..mem::WORDS;
        }
        let (mut first, mut last) = (mem::WORDS, 0);
        for k in 0..w * h {
            let (x, y) = ((field(p, 0, 11) + k % w) % 2048, (field(p, 16, 11) + k / w) % 2048);
            let word = mem::word_of(field(b, 24, 6), field(b, 0, 14), field(b, 16, 6), x, y);
            first = first.min(word);
            last = last.max(word);
        }
        first / PAGE * PAGE..(last / PAGE + 1) * PAGE
    }

    /// The data of the transfer waiting, from a copy of the GPU's memory
    /// (`None`: there is no copy to be had, the transfer gives nothing).
    pub fn serve_download(&mut self, mem: Option<&Memory>) {
        if std::mem::take(&mut self.download_wanted)
            && let Some(mem) = mem
        {
            self.download = self.pack_download(mem);
        }
    }

    fn pack_download(&self, mem: &Memory) -> std::collections::VecDeque<u128> {
        let b = self.regs[reg::BITBLTBUF as usize];
        let p = self.regs[reg::TRXPOS as usize];
        let r = self.regs[reg::TRXREG as usize];
        let (sbp, sbw, spsm) = (field(b, 0, 14), field(b, 16, 6), field(b, 24, 6));
        let (sx, sy) = (field(p, 0, 11), field(p, 16, 11));
        let (w, h) = (field(r, 0, 12), field(r, 32, 12));
        let bpp = bits(spsm);
        let packed24 = bpp == 32 && (spsm == psm::CT24 || spsm == psm::Z24);
        let mut bytes: Vec<u8> = Vec::with_capacity((w * h * bpp / 8) as usize + 16);
        let mut nibble = None;
        for y in 0..h {
            for x in 0..w {
                let v = mem.read(spsm, sbp, sbw, (sx + x) % 2048, (sy + y) % 2048);
                match bpp {
                    32 if packed24 => bytes.extend_from_slice(&v.to_le_bytes()[..3]),
                    32 => bytes.extend_from_slice(&v.to_le_bytes()),
                    16 => bytes.extend_from_slice(&(v as u16).to_le_bytes()),
                    8 => bytes.push(v as u8),
                    _ => match nibble.take() {
                        None => nibble = Some(v as u8 & 0xF),
                        Some(lo) => bytes.push(lo | (v as u8 & 0xF) << 4),
                    },
                }
            }
        }
        if let Some(lo) = nibble {
            bytes.push(lo);
        }
        let quadword = |q: &[u8]| {
            let mut b = [0u8; 16];
            b[..q.len()].copy_from_slice(q);
            u128::from_le_bytes(b)
        };
        bytes.chunks(16).map(quadword).collect()
    }

    /// The next quadword of a local to host transfer, if any is left.
    pub fn read_download(&mut self) -> Option<u128> {
        self.download.pop_front()
    }

    /// The quadwords of a local to host transfer left to read.
    pub fn download_left(&self) -> usize {
        self.download.len()
    }

    /// The destination of host to local transfers: base, width, format,
    /// position and size.
    fn transfer_target(&self) -> (u32, u32, u32, u32, u32, u32, u32) {
        let b = self.regs[reg::BITBLTBUF as usize];
        let p = self.regs[reg::TRXPOS as usize];
        let r = self.regs[reg::TRXREG as usize];
        (
            field(b, 32, 14),
            field(b, 48, 6),
            field(b, 56, 6),
            field(p, 32, 11),
            field(p, 48, 11),
            field(r, 0, 12),
            field(r, 32, 12),
        )
    }

    /// 64 bits of a host to local transfer.
    /// An IMAGE quadword from the GIF: its two halves to HWREG. Recording
    /// only (the GPU draws), with all its pixels within the transfer: in one
    /// go, the transfer's registers read once and the pixels appended to
    /// the recorded upload together.
    pub fn write_image(&mut self, q: u128) {
        if self.transfer.active
            && self.transfer_log.is_none()
            && self.reg_log.is_none()
            && !self.rendering.software()
            && self.rendering.records()
        {
            let (dbp, dbw, dpsm, dx, dy, w, h) = self.transfer_target();
            let bpp = bits(dpsm);
            let n = 128 / bpp;
            let t = &self.transfer;
            if w > 0
                && h > 0
                && matches!(bpp, 4 | 8 | 16 | 32)
                && !(bpp == 32 && (dpsm == psm::CT24 || dpsm == psm::Z24))
                && (h - t.y) * w - t.x >= n
            {
                let index = t.y * w + t.x;
                let words = (0..4).map(|k| (q >> (32 * k)) as u32);
                self.record_words((dbp, dbw, dpsm, dx, dy, w), index, words);
                let t = &mut self.transfer;
                t.x += n;
                while t.x >= w {
                    t.x -= w;
                    t.y += 1;
                }
                if t.y >= h {
                    t.active = false;
                }
                return;
            }
        }
        self.write_reg(reg::HWREG, q as u64);
        self.write_reg(reg::HWREG, (q >> 64) as u64);
    }

    /// `write_image` for each quadword, the whole ones that fit recorded
    /// in one go (the same commands: megabytes a second of path 3's
    /// textures in Kya).
    pub(crate) fn write_images(&mut self, qwords: &[[u8; 16]]) {
        let mut k = 0;
        while k < qwords.len() {
            let fast = self.transfer.active
                && self.transfer_log.is_none()
                && self.reg_log.is_none()
                && !self.rendering.software()
                && self.rendering.records();
            let (dbp, dbw, dpsm, dx, dy, w, h) = self.transfer_target();
            let bpp = bits(dpsm);
            let t = &self.transfer;
            let fits = if fast
                && w > 0
                && h > 0
                && matches!(bpp, 4 | 8 | 16 | 32)
                && !(bpp == 32 && (dpsm == psm::CT24 || dpsm == psm::Z24))
            {
                (((h - t.y) * w - t.x) / (128 / bpp)) as usize
            } else {
                0
            };
            let m = fits.min(qwords.len() - k);
            if m == 0 {
                self.write_image(u128::from_le_bytes(qwords[k]));
                k += 1;
                continue;
            }
            let n = 128 / bpp;
            let index = t.y * w + t.x;
            let words = qwords[k..k + m]
                .as_flattened()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b));
            self.record_words((dbp, dbw, dpsm, dx, dy, w), index, words);
            // Where `write_image` leaves it after each: still under way
            // (`fits` counted whole quadwords left).
            let t = &mut self.transfer;
            let x = t.x + m as u32 * n;
            t.y += x / w;
            t.x = x % w;
            if t.y >= h {
                t.active = false;
            }
            k += m;
        }
    }

    fn hwreg(&mut self, data: u64) {
        if !self.transfer.active {
            return;
        }
        let source = self.dma_source;
        if let Some(last) = self.transfer_log.as_mut().and_then(|l| l.last_mut()) {
            if last[11] == 0 {
                last[13] = source;
            }
            last[11] += 1;
            last[12] += u32::from(data != 0);
        }
        let (dbp, dbw, dpsm, dx, dy, w, h) = self.transfer_target();
        if w == 0 || h == 0 {
            self.transfer.active = false;
            return;
        }
        let bpp = bits(dpsm);
        // Recording only (the GPU draws), the word's pixels all within the
        // transfer: in one go, onto the recorded upload.
        let n = 64 / bpp;
        let t = &self.transfer;
        if !self.rendering.software()
            && self.rendering.records()
            && matches!(bpp, 4 | 8 | 16 | 32)
            && !(bpp == 32 && (dpsm == psm::CT24 || dpsm == psm::Z24))
            && (h - t.y) * w - t.x >= n
        {
            let index = t.y * w + t.x;
            let words = [data as u32, (data >> 32) as u32].into_iter();
            self.record_words((dbp, dbw, dpsm, dx, dy, w), index, words);
            let t = &mut self.transfer;
            t.x += n;
            while t.x >= w {
                t.x -= w;
                t.y += 1;
            }
            if t.y >= h {
                t.active = false;
            }
            return;
        }
        let put = |gs: &mut Gs, value: u32| {
            let t = &mut gs.transfer;
            if !t.active {
                return;
            }
            let index = t.y * w + t.x;
            let (x, y) = ((dx + t.x) % 2048, (dy + t.y) % 2048);
            t.x += 1;
            if t.x >= w {
                t.x = 0;
                t.y += 1;
                if t.y >= h {
                    t.active = false;
                }
            }
            if gs.rendering.records() {
                gs.record_pixel((dbp, dbw, dpsm, dx, dy, w), index, value);
            }
            if gs.rendering.software() {
                gs.mem.write(dpsm, dbp, dbw, x, y, value);
            }
        };
        match bpp {
            32 if dpsm == psm::CT24 || dpsm == psm::Z24 => {
                // Packed: 3 bytes per pixel.
                let mut bytes = std::mem::take(&mut self.transfer.pending);
                bytes.extend_from_slice(&data.to_le_bytes());
                let whole = bytes.len() / 3 * 3;
                for c in bytes[..whole].as_chunks::<3>().0 {
                    put(self, u32::from(c[0]) | u32::from(c[1]) << 8 | u32::from(c[2]) << 16);
                }
                self.transfer.pending = bytes[whole..].to_vec();
            }
            32 => {
                put(self, data as u32);
                put(self, (data >> 32) as u32);
            }
            16 => (0..4).for_each(|k| put(self, ((data >> (16 * k)) & 0xFFFF) as u32)),
            8 => (0..8).for_each(|k| put(self, ((data >> (8 * k)) & 0xFF) as u32)),
            _ => (0..16).for_each(|k| put(self, ((data >> (4 * k)) & 0xF) as u32)),
        }
    }

    fn local_to_local(&mut self) {
        let b = self.regs[reg::BITBLTBUF as usize];
        let p = self.regs[reg::TRXPOS as usize];
        let (sbp, sbw, spsm) = (field(b, 0, 14), field(b, 16, 6), field(b, 24, 6));
        let (sx, sy) = (field(p, 0, 11), field(p, 16, 11));
        let (dbp, dbw, dpsm, dx, dy, w, h) = self.transfer_target();
        if self.rendering.records() {
            self.commands.push(Command::Copy {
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
            });
        }
        if !self.rendering.software() {
            return;
        }
        for y in 0..h {
            for x in 0..w {
                let v = self.mem.read(spsm, sbp, sbw, (sx + x) % 2048, (sy + y) % 2048);
                self.mem.write(dpsm, dbp, dbw, (dx + x) % 2048, (dy + y) % 2048, v);
            }
        }
    }

    // --- Display ----------------------------------------------------------------

    /// The displayed picture, as RGBA8888: its size, or (0, 0) when the
    /// display is off. See `Privileged::shown`.
    pub fn display(&self, out: &mut Vec<u8>) -> (usize, usize) {
        let p = &self.privileged;
        let Some(shown) = p.shown() else {
            return (0, 0);
        };
        let Shown { dispfb, display, .. } = shown;
        let fbp = field(dispfb, 0, 9) * 32;
        let fbw = field(dispfb, 9, 6);
        let format = field(dispfb, 15, 5);
        let (dbx, dby) = (field(dispfb, 32, 11), field(dispfb, 43, 11));
        let magh = field(display, 23, 4) + 1;
        let w = ((field(display, 32, 12) + 1) / magh).clamp(1, 1024) as usize;
        let h = p.display_height(display) as usize;
        out.clear();
        out.reserve(w * h * 4);
        for y in 0..h as u32 {
            for x in 0..w as u32 {
                let c = self.mem.read(format, fbp, fbw, dbx + x, dby + y);
                let rgba = match format {
                    psm::CT16 | psm::CT16S => expand16(c),
                    psm::CT24 => c | 0x8000_0000,
                    _ => c,
                };
                let rgba = shown.blend(rgba);
                out.extend_from_slice(&[rgba as u8, (rgba >> 8) as u8, (rgba >> 16) as u8, 255]);
            }
        }
        (w, h)
    }
}

/// A 16-bit 5551 color as 8888 (alpha 0 or 0x80).
pub(crate) fn expand16(c: u32) -> u32 {
    let r = (c & 0x1F) << 3;
    let g = ((c >> 5) & 0x1F) << 3;
    let b = ((c >> 10) & 0x1F) << 3;
    let a = if c & 0x8000 != 0 { 0x80 } else { 0 };
    r | (g << 8) | (b << 16) | (a << 24)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MTBA's base pointers: the GS User's Manual's example, a 512×512
    /// PSMCT16 texture at 7200 (buffer width 8).
    #[test]
    fn mtba_lays_out_levels_after_level_0() {
        let tex0 = 7200 | (8 << 14) | (u64::from(psm::CT16) << 20) | (9 << 26) | (9 << 30);
        let levels = draw::mip_levels(auto_mips(tex0));
        assert_eq!(levels, [(9248, 4), (9760, 2), (9888, 1)]);
    }

    /// A depth buffer read as a texture reads as the colour format of its
    /// size: Z32 as CT32, Z16 as CT16 (not as CLUT indices).
    #[test]
    fn depth_buffers_read_as_colour_textures() {
        for (zpsm, raw, want) in [(psm::Z32, 0x0012_3456, 0x12_3456), (psm::Z16, 0x7C1F, 0xF8_00F8)] {
            let mut gs = Gs::default();
            gs.write_reg(reg::FRAME_1, 1 << 16);
            gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
            gs.write_reg(reg::TEST_1, 0);
            gs.write_reg(reg::PRMODECONT, 1);
            for y in 0..4 {
                for x in 0..4 {
                    gs.mem.write(zpsm, 64, 1, x, y, raw);
                }
            }
            // TEX0: block 64, width 64, the Z format, 4×4, RGBA, decal.
            gs.write_reg(
                reg::TEX0_1,
                64 | (1 << 14) | (u64::from(zpsm) << 20) | (2 << 26) | (2 << 30) | (1 << 34) | (1 << 35),
            );
            gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
            gs.write_reg(reg::UV, 0);
            gs.write_reg(reg::XYZ2, 0);
            gs.write_reg(reg::UV, (4 * 16) | ((4 * 16) << 16));
            gs.write_reg(reg::XYZ2, (4 * 16) | ((4 * 16) << 16));
            assert_eq!(gs.mem.read(psm::CT32, 0, 1, 1, 1) & 0xFF_FFFF, want, "format {zpsm:#x}");
        }
    }

    /// A region's repeat on level 1 is half level 0's: of a 4×8 texture,
    /// VMSK 1 and VFIX 4 take level 0's rows 4 and 5, so level 1's row 2
    /// (TOCA Race Driver 2's billboards, each a strip of a texture).
    #[test]
    fn a_region_repeats_in_mipmaps_too() {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        gs.write_reg(reg::PRMODECONT, 1);
        // Level 1, at block 96: 2×4 CT32, each row its number.
        gs.write_reg(reg::BITBLTBUF, (96 << 32) | (1 << 48) | (u64::from(psm::CT32) << 56));
        gs.write_reg(reg::TRXPOS, 0);
        gs.write_reg(reg::TRXREG, 2 | (4 << 32));
        gs.write_reg(reg::TRXDIR, 0);
        for row in 0..4 {
            gs.write_reg(reg::HWREG, 0x8000_0000_8000_0000 | row << 32 | row);
        }
        gs.write_reg(reg::MIPTBP1_1, 96 | (1 << 14));
        // As below: level 1, point sampled.
        gs.write_reg(reg::TEX1_1, 1 | (1 << 2) | (2 << 6) | (16 << 32));
        gs.write_reg(reg::CLAMP_1, 3 | 3 << 2 | 3 << 4 | 1 << 24 | 4 << 34);
        gs.write_reg(
            reg::TEX0_1,
            64 | (1 << 14) | (2 << 26) | (3 << 30) | (1 << 34) | (1 << 35),
        );
        gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
        gs.write_reg(reg::UV, 0);
        gs.write_reg(reg::XYZ2, 0);
        gs.write_reg(reg::UV, (4 * 16) | ((8 * 16) << 16));
        gs.write_reg(reg::XYZ2, (8 * 16) | ((16 * 16) << 16));
        for y in 0..16 {
            assert_eq!(gs.mem.read(psm::CT32, 0, 1, 3, y) & 0xFF_FFFF, 2, "row {y}");
        }
    }

    /// An alpha the three vertices share stays exactly that over the
    /// triangle: with an alpha test EQUAL to it, every pixel writes its
    /// depth (Tekken 4's fighters had holes, the floor drawn over them).
    #[test]
    fn a_flat_alpha_passes_equal_everywhere() {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        gs.write_reg(reg::PRMODECONT, 1);
        // ATE, EQUAL to 0x80, AFAIL KEEP.
        gs.write_reg(reg::TEST_1, 1 | 4 << 1 | 0x80 << 4);
        gs.write_reg(reg::PRIM, 3 | 1 << 3);
        gs.write_reg(reg::RGBAQ, 0x80FF_FFFF);
        // (Many shapes: which ones rounding took below depends on them.)
        for k in 0..16u64 {
            gs.write_reg(reg::XYZ2, (k * 7) | (k * 5) << 16);
            gs.write_reg(reg::XYZ2, (1000 - k * 11) | (k * 13) << 16);
            gs.write_reg(reg::XYZ2, (k * 3) | (1000 - k * 9) << 16);
            for (x, y) in (1..40)
                .flat_map(|x| (1..40).map(move |y| (x, y)))
                .filter(|(x, y)| x + y < 40)
            {
                if x * 16 > k as u32 * 7 && y * 16 > k as u32 * 13 {
                    assert_eq!(
                        gs.mem.read(psm::CT32, 0, 1, x, y),
                        0x80FF_FFFF,
                        "shape {k}, pixel {x},{y}"
                    );
                    gs.mem.write(psm::CT32, 0, 1, x, y, 0);
                }
            }
        }
    }

    /// A level of detail fixed at 1 (LCM, K = 1), MMIN nearest-mipmap
    /// (point), MXL 1: a sprite takes level 1's texels, not level 0's.
    #[test]
    fn mipmaps_take_the_level_of_detail() {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        gs.write_reg(reg::TEST_1, 0);
        gs.write_reg(reg::PRMODECONT, 1);
        // Level 0: 4×4 CT32 of 0x11, at block 64; level 1: 2×2 of 0x22, at 96.
        for (bp, w, v) in [(64u64, 4u64, 0x8011_1111u64), (96, 2, 0x8022_2222)] {
            gs.write_reg(reg::BITBLTBUF, (bp << 32) | (1 << 48) | (u64::from(psm::CT32) << 56));
            gs.write_reg(reg::TRXPOS, 0);
            gs.write_reg(reg::TRXREG, w | (w << 32));
            gs.write_reg(reg::TRXDIR, 0);
            for _ in 0..w * w / 2 {
                gs.write_reg(reg::HWREG, v | (v << 32));
            }
        }
        gs.write_reg(reg::MIPTBP1_1, 96 | (1 << 14));
        // TEX1: LCM, MXL 1, MMIN 2, K = 1 (4 fractional bits).
        gs.write_reg(reg::TEX1_1, 1 | (1 << 2) | (2 << 6) | (16 << 32));
        // TEX0: block 64, width 64, CT32, 4×4, RGBA, decal.
        gs.write_reg(
            reg::TEX0_1,
            64 | (1 << 14) | (2 << 26) | (2 << 30) | (1 << 34) | (1 << 35),
        );
        gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
        gs.write_reg(reg::UV, 0);
        gs.write_reg(reg::XYZ2, 0);
        gs.write_reg(reg::UV, (4 * 16) | ((4 * 16) << 16));
        gs.write_reg(reg::XYZ2, (8 * 16) | ((8 * 16) << 16));
        assert_eq!(gs.mem.read(psm::CT32, 0, 1, 3, 3) & 0xFF_FFFF, 0x22_2222);
        // MMIN 1 (no mipmaps): level 0.
        gs.write_reg(reg::TEX1_1, 1 | (1 << 2) | (16 << 32));
        gs.write_reg(reg::XYZ2, (8 * 16) | ((8 * 16) << 16));
        gs.write_reg(reg::UV, 0);
        gs.write_reg(reg::XYZ2, 0);
        gs.write_reg(reg::UV, (4 * 16) | ((4 * 16) << 16));
        gs.write_reg(reg::XYZ2, (8 * 16) | ((8 * 16) << 16));
        assert_eq!(gs.mem.read(psm::CT32, 0, 1, 3, 3) & 0xFF_FFFF, 0x11_1111);
    }

    #[test]
    fn host_to_local_transfer() {
        let mut gs = Gs::default();
        // 4×1 pixels of CT32 at (2, 3) of a buffer at block 0, 64 wide.
        gs.write_reg(reg::BITBLTBUF, (1 << 48) | (u64::from(psm::CT32) << 56));
        gs.write_reg(reg::TRXPOS, (2 << 32) | (3 << 48));
        gs.write_reg(reg::TRXREG, 4 | (1 << 32));
        gs.write_reg(reg::TRXDIR, 0);
        gs.write_reg(reg::HWREG, 0x2222_2222_1111_1111);
        gs.write_reg(reg::HWREG, 0x4444_4444_3333_3333);
        assert_eq!(gs.mem.read(psm::CT32, 0, 1, 2, 3), 0x1111_1111);
        assert_eq!(gs.mem.read(psm::CT32, 0, 1, 5, 3), 0x4444_4444);
        assert!(!gs.transfer.active);
    }

    /// A local to host transfer (a readback) packs the pixels into
    /// quadwords for VIF1's FIFO: 32-bit ones a word each, 24-bit ones 3
    /// bytes, the last quadword padded with zeros.
    #[test]
    fn local_to_host_transfer() {
        let mut gs = Gs::default();
        gs.write_reg(reg::BITBLTBUF, (1 << 48) | (u64::from(psm::CT32) << 56));
        gs.write_reg(reg::TRXPOS, (2 << 32) | (3 << 48));
        gs.write_reg(reg::TRXREG, 4 | (1 << 32));
        gs.write_reg(reg::TRXDIR, 0);
        gs.write_reg(reg::HWREG, 0x2222_2222_1111_1111);
        gs.write_reg(reg::HWREG, 0x4444_4444_3333_3333);
        // The same 4×1 back, from (2, 3) as source.
        gs.write_reg(reg::BITBLTBUF, (1 << 16) | (u64::from(psm::CT32) << 24));
        gs.write_reg(reg::TRXPOS, 2 | (3 << 16));
        gs.write_reg(reg::TRXDIR, 1);
        assert_eq!(gs.download_left(), 1);
        assert_eq!(gs.read_download(), Some(0x4444_4444_3333_3333_2222_2222_1111_1111));
        assert_eq!(gs.read_download(), None);
        // As CT24: 3 bytes a pixel, 12 bytes in one quadword.
        gs.write_reg(reg::BITBLTBUF, (1 << 16) | (u64::from(psm::CT24) << 24));
        gs.write_reg(reg::TRXDIR, 1);
        assert_eq!(gs.read_download(), Some(0x0000_0000_4444_4433_3333_2222_2211_1111));
    }

    /// Two quads at the same Z overlapping, the depth test GEQUAL: the
    /// second draws over the first everywhere, its Z (flat) staying exactly
    /// the vertices' (Liberty City Stories' glyphs lost their overlap).
    #[test]
    fn flat_z_passes_gequal_over_a_neighbour() {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        // Z24 at block 64; ZTE, GEQUAL.
        gs.write_reg(reg::ZBUF_1, 2 | (1 << 24));
        gs.write_reg(reg::TEST_1, (1 << 16) | (2 << 17));
        gs.write_reg(reg::PRMODECONT, 1);
        gs.write_reg(reg::PRIM, 3);
        let xyz = |x: f64, y: f64| (x * 16.0) as u64 | ((y * 16.0) as u64) << 16 | 0xFF_FFFE << 32;
        for (x0, color) in [(4.5, 0x8000_00FFu64), (16.5, 0x8000_FF00)] {
            let (x1, y0, y1) = (x0 + 15.0, 2.5, 28.5);
            gs.write_reg(reg::RGBAQ, color);
            for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0), (x1, y1)] {
                gs.write_reg(reg::XYZ2, xyz(x, y));
            }
        }
        for y in 3..28 {
            for x in 17..20 {
                assert_eq!(gs.mem.read(psm::CT32, 0, 1, x, y) & 0xFF_FFFF, 0xFF00, "pixel {x},{y}");
            }
        }
    }

    /// TEX1's MMAG = linear: a 2×1 texture (black, white) stretched over 4
    /// pixels blends the two between their centers; nearest, it does not.
    #[test]
    fn a_texture_without_a_clut_loads_none() {
        let mut gs = Gs::default();
        for i in 0..256 {
            gs.mem.write(psm::CT32, 64, 1, i & 15, i >> 4, 0x8000_0000 | i);
            gs.mem.write(psm::CT32, 128, 1, i & 15, i >> 4, 0xDEAD_BEEF);
        }
        let tex0 = |format: u32, cbp: u64, cld: u64| u64::from(format) << 20 | cbp << 37 | cld << 61;
        gs.write_reg(reg::TEX0_1, tex0(psm::T8, 64, 2));
        let loaded = gs.clut;
        assert_eq!(loaded[1], 0x8000_0001);
        for cld in 1..=5 {
            gs.write_reg(reg::TEX0_2, tex0(psm::CT32, 128, cld));
            gs.write_reg(reg::TEX0_2, tex0(psm::CT16, 128, cld));
        }
        assert_eq!(gs.clut, loaded);
        // CBP0 is the first's still: the same again is not loaded.
        gs.mem.write(psm::CT32, 64, 1, 1, 0, 5);
        gs.write_reg(reg::TEX0_1, tex0(psm::T8, 64, 4));
        assert_eq!(gs.clut, loaded);
        gs.write_reg(reg::TEX0_1, tex0(psm::T4, 128, 4));
        assert_eq!(gs.clut[1], 0xDEAD_BEEF);
    }

    #[test]
    fn bilinear_filtering_when_magnifying() {
        for (tex1, third) in [(1 | 1 << 5, 0x7F_7F7F), (1, 0xFF_FFFF)] {
            let mut gs = Gs::default();
            gs.write_reg(reg::FRAME_1, 1 << 16);
            gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
            gs.write_reg(reg::TEST_1, 0);
            gs.write_reg(reg::PRMODECONT, 1);
            // The texture at block 32, 64 wide: black then white.
            gs.write_reg(reg::BITBLTBUF, (32 << 32) | (1 << 48));
            gs.write_reg(reg::TRXPOS, 0);
            gs.write_reg(reg::TRXREG, 2 | (1 << 32));
            gs.write_reg(reg::TRXDIR, 0);
            gs.write_reg(reg::HWREG, 0x80FF_FFFF_8000_0000);
            // 2×1 (TW 1, TH 0), CT32, TCC, decal; TEX1: LCM (LOD = K = 0).
            gs.write_reg(reg::TEX0_1, 32 | (1 << 14) | (1 << 26) | (1 << 34) | (1 << 35));
            gs.write_reg(reg::TEX1_1, tex1);
            gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
            gs.write_reg(reg::UV, 0);
            gs.write_reg(reg::XYZ2, 0);
            gs.write_reg(reg::UV, (2 * 16) | (16 << 16));
            gs.write_reg(reg::XYZ2, (4 * 16) | (16 << 16));
            let row: Vec<u32> = (0..4).map(|x| gs.mem.read(psm::CT32, 0, 1, x, 0) & 0xFF_FFFF).collect();
            assert_eq!(row[1], 0, "TEX1 {tex1:#x}: {row:x?}");
            assert_eq!(row[2], third, "TEX1 {tex1:#x}: {row:x?}");
        }
    }
}
