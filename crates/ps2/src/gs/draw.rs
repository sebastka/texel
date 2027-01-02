//! The GS's rasterizer, in software: points, lines, triangles and sprites,
//! with Gouraud shading, texture mapping (STQ or UV, nearest sampling,
//! palettes, the four wrap modes), fog, the alpha, depth and destination
//! alpha tests, alpha blending and the frame buffer write masks.
//!
//! Pixels are sampled at their top-left corner, with a top-left fill rule.

use super::mem::{bits, psm};
use super::{Gs, Vertex, expand16, field, reg};

/// What a texture lookup needs.
struct Texture {
    tbp: u32,
    tbw: u32,
    psm: u32,
    w: i32,
    h: i32,
    tcc: bool,
    tfx: u32,
    cpsm: u32,
    csa: u32,
    wms: u32,
    wmt: u32,
    minu: i32,
    maxu: i32,
    minv: i32,
    maxv: i32,
    ta0: u32,
    ta1: u32,
    aem: bool,
    /// TEX1: the level of detail from K alone (LCM), or from Q, L and K;
    /// bilinear filtering when magnifying (MMAG) and when minifying (MMIN
    /// 1, 4 or 5); MMIN 2 to 5 draw mipmaps, up to level MXL.
    lcm: bool,
    l: u32,
    k: f64,
    mag_linear: bool,
    min_linear: bool,
    mmin: u32,
    mxl: u32,
    /// Levels 1 to 6: base pointer and buffer width (MIPTBP1, MIPTBP2).
    mips: [(u32, u32); 6],
}

/// MIPTBP1 or MIPTBP2's three levels: base pointer and buffer width.
pub(super) fn mip_levels(r: u64) -> [(u32, u32); 3] {
    std::array::from_fn(|i| (field(r, 20 * i as u32, 14), field(r, 20 * i as u32 + 14, 6)))
}

/// Bilinear filtering's weights are sixteenths of a texel: coordinates
/// within this much under one count as on it (gs.wgsl has the same).
const SIXTEENTH_SLACK: f64 = 1.0 / 64.0;

/// The drawing environment of a primitive.
struct Env {
    iip: bool,
    fge: bool,
    abe: bool,
    fst: bool,
    tex: Option<Texture>,
    ofx: i32,
    ofy: i32,
    sx0: i32,
    sx1: i32,
    sy0: i32,
    sy1: i32,
    fbp: u32,
    fbw: u32,
    fpsm: u32,
    fbmsk: u32,
    zbp: u32,
    zpsm: u32,
    zmsk: bool,
    ate: bool,
    atst: u32,
    aref: u32,
    afail: u32,
    date: bool,
    datm: bool,
    zte: bool,
    ztst: u32,
    alpha: [u32; 4],
    fix: u32,
    fba: bool,
    clamp: bool,
    fogcol: [u32; 3],
}

impl Env {
    /// Whether a primitive drawing rows `y0..y1` may write its texture's
    /// memory: by whole rows of pages, from the texture's start to its end.
    fn may_draw_into(&self, tex: &Texture, y0: i32, y1: i32) -> bool {
        // A page: 8 KiB (32 blocks), 64 × 32 pixels of 32 bits; twice the
        // height at 16 bits, the width too at 8, the height again at 4.
        let pages = |base: u32, format: u32, width: u32, y0: u32, y1: u32| {
            let (w, h) = match format {
                psm::T4 => (128, 128),
                psm::T8 => (128, 64),
                psm::CT16 | psm::CT16S | psm::Z16 | psm::Z16S => (64, 64),
                // (8 and 4 bits at a word's top too.)
                _ => (64, 32),
            };
            let row = (width * 64).div_ceil(w).max(1);
            (base / 32 + y0 / h * row, base.div_ceil(32) + y1.div_ceil(h) * row)
        };
        let (t0, t1) = pages(tex.tbp, tex.psm, tex.tbw, 0, tex.h as u32);
        let meets = |base: u32, psm: u32| {
            let (w0, w1) = pages(base, psm, self.fbw, y0 as u32, y1 as u32);
            // (Memory wraps at its 512 pages.)
            [0, 512]
                .iter()
                .any(|o| w0 < t1 + o && t0 + o < w1 || w0 + o < t1 && t0 < w1 + o)
        };
        meets(self.fbp, self.fpsm) || self.zte && !self.zmsk && meets(self.zbp, self.zpsm)
    }
}

impl Gs {
    fn env(&self) -> Env {
        let r = &self.regs;
        let prim = r[reg::PRIM as usize];
        let attr = if r[reg::PRMODECONT as usize] & 1 != 0 {
            prim
        } else {
            r[reg::PRMODE as usize]
        };
        let c = field(attr, 9, 1) as usize;
        let tme = field(attr, 4, 1) != 0;
        let frame = r[reg::FRAME_1 as usize + c];
        let zbuf = r[reg::ZBUF_1 as usize + c];
        let test = r[reg::TEST_1 as usize + c];
        let alpha = r[reg::ALPHA_1 as usize + c];
        let scissor = r[reg::SCISSOR_1 as usize + c];
        let offset = r[reg::XYOFFSET_1 as usize + c];
        let texa = r[reg::TEXA as usize];
        let fogcol = r[reg::FOGCOL as usize];
        let tex = tme.then(|| {
            let t = r[reg::TEX0_1 as usize + c];
            let t1 = r[reg::TEX1_1 as usize + c];
            let clamp = r[reg::CLAMP_1 as usize + c];
            // K: signed, 4 fractional bits.
            let k = f64::from(((field(t1, 32, 12) << 20) as i32) >> 20) / 16.0;
            Texture {
                tbp: field(t, 0, 14),
                tbw: field(t, 14, 6),
                psm: field(t, 20, 6),
                w: 1 << field(t, 26, 4).min(10),
                h: 1 << field(t, 30, 4).min(10),
                tcc: field(t, 34, 1) != 0,
                tfx: field(t, 35, 2),
                cpsm: field(t, 51, 4),
                csa: field(t, 56, 5),
                wms: field(clamp, 0, 2),
                wmt: field(clamp, 2, 2),
                minu: field(clamp, 4, 10) as i32,
                maxu: field(clamp, 14, 10) as i32,
                minv: field(clamp, 24, 10) as i32,
                maxv: field(clamp, 34, 10) as i32,
                ta0: field(texa, 0, 8),
                ta1: field(texa, 32, 8),
                aem: field(texa, 15, 1) != 0,
                lcm: field(t1, 0, 1) != 0,
                l: field(t1, 19, 2),
                k,
                mag_linear: field(t1, 5, 1) != 0,
                min_linear: matches!(field(t1, 6, 3), 1 | 4 | 5),
                mmin: field(t1, 6, 3),
                mxl: field(t1, 2, 3).min(6),
                mips: {
                    let a = mip_levels(r[reg::MIPTBP1_1 as usize + c]);
                    let b = mip_levels(r[reg::MIPTBP2_1 as usize + c]);
                    [a[0], a[1], a[2], b[0], b[1], b[2]]
                },
            }
        });
        Env {
            iip: field(attr, 3, 1) != 0,
            fge: field(attr, 5, 1) != 0,
            abe: field(attr, 6, 1) != 0,
            fst: field(attr, 8, 1) != 0,
            tex,
            ofx: field(offset, 0, 16) as i32,
            ofy: field(offset, 32, 16) as i32,
            sx0: field(scissor, 0, 11) as i32,
            sx1: field(scissor, 16, 11) as i32,
            sy0: field(scissor, 32, 11) as i32,
            sy1: field(scissor, 48, 11) as i32,
            fbp: field(frame, 0, 9) * 32,
            fbw: field(frame, 16, 6),
            fpsm: field(frame, 24, 6),
            fbmsk: field(frame, 32, 32),
            zbp: field(zbuf, 0, 9) * 32,
            zpsm: field(zbuf, 24, 4) | 0x30,
            zmsk: field(zbuf, 32, 1) != 0,
            ate: field(test, 0, 1) != 0,
            atst: field(test, 1, 3),
            aref: field(test, 4, 8),
            afail: field(test, 12, 2),
            date: field(test, 14, 1) != 0,
            datm: field(test, 15, 1) != 0,
            zte: field(test, 16, 1) != 0,
            ztst: field(test, 17, 2),
            alpha: [
                field(alpha, 0, 2),
                field(alpha, 2, 2),
                field(alpha, 4, 2),
                field(alpha, 6, 2),
            ],
            fix: field(alpha, 32, 8),
            fba: field(r[reg::FBA_1 as usize + c], 0, 1) != 0,
            clamp: field(r[reg::COLCLAMP as usize], 0, 1) != 0,
            fogcol: [field(fogcol, 0, 8), field(fogcol, 8, 8), field(fogcol, 16, 8)],
        }
    }

    pub(super) fn draw(&mut self, kind: u32, v: &[Vertex]) {
        let env = self.env();
        if let Some((want, None)) = &self.tex_snap
            && let Some(tex) = &env.tex
            && [reg::TEX0_1, reg::TEX0_2]
                .iter()
                .any(|&a| self.regs[a as usize] == *want && tex.tbp == field(*want, 0, 14))
        {
            let texels = (0..tex.h)
                .flat_map(|y| (0..tex.w).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let [r, g, b, a] = self.texel(tex, 0, x, y);
                    r | g << 8 | b << 16 | a << 24
                })
                .collect();
            let want = *want;
            self.tex_snap = Some((want, Some((tex.w as u32, tex.h as u32, texels))));
        }
        match kind {
            0 => self.draw_point(&env, &v[0]),
            1 | 2 => self.draw_line(&env, &v[0], &v[1]),
            3..=5 => self.draw_triangle(&env, v),
            _ => self.draw_sprite(&env, &v[0], &v[1]),
        }
    }

    // --- Primitives ---------------------------------------------------------------

    fn draw_point(&mut self, e: &Env, v: &Vertex) {
        let x = (v.x as i32 - e.ofx + 8) >> 4;
        let y = (v.y as i32 - e.ofy + 8) >> 4;
        if let Some((at, hits)) = &mut self.probe
            && *at == (x, y)
            && hits.len() < 4096
        {
            let r = |k: u8| self.regs[usize::from(k)];
            let regs = [
                r(reg::PRIM),
                r(reg::TEX0_1),
                r(reg::TEX0_2),
                r(reg::FRAME_1),
                r(reg::FRAME_1 + 1),
                r(reg::ALPHA_1),
                r(reg::TEST_1),
                r(reg::FOGCOL),
            ];
            let vertex = [v.x, v.y, v.z, u32::from_le_bytes(v.rgba), u32::from(v.fog)];
            // A point: its vertex, three times.
            hits.push(([vertex; 3], regs));
        }
        let tc = self.texcoord(
            e,
            f64::from(v.s),
            f64::from(v.t),
            f64::from(v.q),
            f64::from(v.u),
            f64::from(v.v),
        );
        self.fragment(e, x, y, v.z, v.rgba.map(u32::from), tc, u32::from(v.fog));
    }

    fn draw_line(&mut self, e: &Env, a: &Vertex, b: &Vertex) {
        let (x0, y0) = (
            f64::from(a.x as i32 - e.ofx) / 16.0,
            f64::from(a.y as i32 - e.ofy) / 16.0,
        );
        let (x1, y1) = (
            f64::from(b.x as i32 - e.ofx) / 16.0,
            f64::from(b.y as i32 - e.ofy) / 16.0,
        );
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).round() as i32;
        for i in 0..steps.max(1) {
            let k = if steps == 0 {
                0.0
            } else {
                f64::from(i) / f64::from(steps)
            };
            let lerp = |p: f64, q: f64| p + (q - p) * k;
            // Positions exactly, in 1/16 pixels: floats put some on the
            // wrong side of a pixel boundary.
            let (x, y) = line_pixel(
                (a.x as i32 - e.ofx, a.y as i32 - e.ofy),
                (b.x as i32 - e.ofx, b.y as i32 - e.ofy),
                i,
                steps,
            );
            let z = lerp(f64::from(a.z), f64::from(b.z)) as u32;
            let color = if e.iip {
                std::array::from_fn(|c| lerp(f64::from(a.rgba[c]), f64::from(b.rgba[c])) as u32)
            } else {
                b.rgba.map(u32::from)
            };
            let tc = self.texcoord(
                e,
                lerp(f64::from(a.s), f64::from(b.s)),
                lerp(f64::from(a.t), f64::from(b.t)),
                lerp(f64::from(a.q), f64::from(b.q)),
                lerp(f64::from(a.u), f64::from(b.u)),
                lerp(f64::from(a.v), f64::from(b.v)),
            );
            let fog = lerp(f64::from(a.fog), f64::from(b.fog)) as u32;
            self.fragment(e, x, y, z, color, tc, fog);
        }
    }

    fn draw_sprite(&mut self, e: &Env, a: &Vertex, b: &Vertex) {
        let (ax, ay) = (a.x as i32 - e.ofx, a.y as i32 - e.ofy);
        let (bx, by) = (b.x as i32 - e.ofx, b.y as i32 - e.ofy);
        let (x0, x1) = (ax.min(bx), ax.max(bx));
        let (y0, y1) = (ay.min(by), ay.max(by));
        // Pixels whose corner is in [x0, x1) × [y0, y1), within the scissor.
        let px0 = ((x0 + 15) >> 4).max(e.sx0).max(0);
        let px1 = ((x1 + 15) >> 4).min(e.sx1 + 1);
        let py0 = ((y0 + 15) >> 4).max(e.sy0).max(0);
        let py1 = ((y1 + 15) >> 4).min(e.sy1 + 1);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        if let Some(((x, y), hits)) = &mut self.probe
            && (px0..px1).contains(x)
            && (py0..py1).contains(y)
            && hits.len() < 4096
        {
            let r = |k: u8| self.regs[usize::from(k)];
            let regs = [
                r(reg::PRIM),
                r(reg::TEX0_1),
                r(reg::TEX0_2),
                r(reg::FRAME_1),
                r(reg::FRAME_1 + 1),
                r(reg::ALPHA_1),
                r(reg::TEST_1),
                r(reg::FOGCOL),
            ];
            let vertex = |p: &Vertex| [p.x, p.y, p.z, u32::from_le_bytes(p.rgba), u32::from(p.fog)];
            // A sprite: its two corners, the second again.
            hits.push(([vertex(a), vertex(b), vertex(b)], regs));
        }
        let color = b.rgba.map(u32::from);
        // Texel coordinates along each axis, from a to b: linear in x and y.
        let (mut u0, mut du, mut v0, mut dv) = (0.0, 0.0, 0.0, 0.0);
        let q = if e.fst || b.q == 0.0 { 1.0 } else { f64::from(b.q) };
        if let Some(tex) = &e.tex {
            let (ua, ub, va, vb) = if e.fst {
                (
                    f64::from(a.u) / 16.0,
                    f64::from(b.u) / 16.0,
                    f64::from(a.v) / 16.0,
                    f64::from(b.v) / 16.0,
                )
            } else {
                let q = if b.q == 0.0 { 1.0 } else { f64::from(b.q) };
                let (w, h) = (f64::from(tex.w), f64::from(tex.h));
                (
                    f64::from(a.s) / q * w,
                    f64::from(b.s) / q * w,
                    f64::from(a.t) / q * h,
                    f64::from(b.t) / q * h,
                )
            };
            let span = |p0: i32, p1: i32, c0: f64, c1: f64, start: i32| -> (f64, f64) {
                if p0 == p1 {
                    (c0, 0.0)
                } else {
                    let d = (c1 - c0) * 16.0 / f64::from(p1 - p0);
                    (c0 + (c1 - c0) * f64::from(start * 16 - p0) / f64::from(p1 - p0), d)
                }
            };
            (u0, du) = span(ax, bx, ua, ub, px0);
            (v0, dv) = span(ay, by, va, vb, py0);
        }
        let fog = u32::from(b.fog);
        // A texture the sprite may draw into: its texels are those from
        // before it, as the GS's texture page buffer holds them, and as the
        // GPU's drawing reads them (`feedback`).
        if let Some(tex) = e.tex.as_ref().filter(|t| e.may_draw_into(t, py0, py1)) {
            let mut texels = Vec::with_capacity(((px1 - px0) * (py1 - py0)) as usize);
            for y in py0..py1 {
                let v = v0 + dv * f64::from(y - py0);
                let mut u = u0;
                for _ in px0..px1 {
                    texels.push(self.sample(tex, (u, v, q)));
                    u += du;
                }
            }
            let mut texels = texels.into_iter();
            for y in py0..py1 {
                for x in px0..px1 {
                    self.textured_fragment(e, x, y, b.z, color, texels.next(), fog);
                }
            }
            return;
        }
        let fog = u32::from(b.fog);
        for y in py0..py1 {
            let v = v0 + dv * f64::from(y - py0);
            let mut u = u0;
            for x in px0..px1 {
                self.fragment(e, x, y, b.z, color, (u, v, q), fog);
                u += du;
            }
        }
    }

    fn draw_triangle(&mut self, e: &Env, v: &[Vertex]) {
        let p: [(i64, i64); 3] =
            std::array::from_fn(|i| (i64::from(v[i].x as i32 - e.ofx), i64::from(v[i].y as i32 - e.ofy)));
        let edge = |a: (i64, i64), b: (i64, i64), c: (i64, i64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        let area = edge(p[0], p[1], p[2]);
        if area == 0 {
            return;
        }
        let sign = area.signum();
        if let Some(((x, y), hits)) = &mut self.probe {
            let at = (i64::from(*x) * 16, i64::from(*y) * 16);
            let inside = [(1, 2), (2, 0), (0, 1)]
                .iter()
                .all(|&(i, j)| edge(p[i], p[j], at) * sign >= 0);
            if inside && hits.len() < 4096 {
                let r = |k: u8| self.regs[usize::from(k)];
                let regs = [
                    r(reg::PRIM),
                    r(reg::TEX0_1),
                    r(reg::TEX0_2),
                    r(reg::FRAME_1),
                    r(reg::FRAME_1 + 1),
                    r(reg::ALPHA_1),
                    r(reg::TEST_1),
                    r(reg::FOGCOL),
                ];
                let vertex = |p: &Vertex| [p.x, p.y, p.z, u32::from_le_bytes(p.rgba), u32::from(p.fog)];
                hits.push((std::array::from_fn(|i| vertex(&v[i])), regs));
            }
        }
        let minx = p.iter().map(|q| q.0).min().unwrap_or(0);
        let maxx = p.iter().map(|q| q.0).max().unwrap_or(0);
        let miny = p.iter().map(|q| q.1).min().unwrap_or(0);
        let maxy = p.iter().map(|q| q.1).max().unwrap_or(0);
        let px0 = (((minx + 15) >> 4) as i32).max(e.sx0).max(0);
        let px1 = (((maxx + 15) >> 4) as i32).min(e.sx1 + 1);
        let py0 = (((miny + 15) >> 4) as i32).max(e.sy0).max(0);
        let py1 = (((maxy + 15) >> 4) as i32).min(e.sy1 + 1);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        // Edge functions: w_k = edge(p_i, p_j, sample), positive inside,
        // stepped per pixel (16 units of 1/16 pixel) and per row.
        let edges = [(1, 2), (2, 0), (0, 1)];
        let mut w_row = [0i64; 3];
        let mut step_x = [0i64; 3];
        let mut step_y = [0i64; 3];
        let mut bias = [0i64; 3];
        let start = (i64::from(px0) * 16, i64::from(py0) * 16);
        for (k, &(i, j)) in edges.iter().enumerate() {
            let (dx, dy) = ((p[j].0 - p[i].0) * sign, (p[j].1 - p[i].1) * sign);
            w_row[k] = edge(p[i], p[j], start) * sign;
            step_x[k] = -dy * 16;
            step_y[k] = dx * 16;
            // The top-left rule: pixels exactly on an edge belong to it only
            // if it is a top or a left edge. With the edges oriented so the
            // inside is positive (y down), a left edge goes up (dy < 0) and
            // a top edge right (dy = 0, dx > 0).
            bias[k] = if (dy == 0 && dx > 0) || dy < 0 { 0 } else { -1 };
        }
        // Attributes are planes: their value at the first pixel, and their
        // steps per pixel and per row, from the barycentric weights'.
        let inv = 1.0 / (area * sign) as f64;
        // (Weight k is w_k / area, for the vertex opposite edge k.)
        let weights = |w: [i64; 3]| [w[1] as f64 * inv, w[2] as f64 * inv];
        let (w_first, w_x, w_y) = (weights(w_row), weights(step_x), weights(step_y));
        // z, r, g, b, a, s, t, q, u, v, fog.
        let values = |q: &Vertex| -> [f64; 11] {
            let [r, g, b, a] = q.rgba.map(f64::from);
            let (s, t, q_, u, v) = (q.s, q.t, q.q, q.u, q.v);
            [
                f64::from(q.z),
                r,
                g,
                b,
                a,
                f64::from(s),
                f64::from(t),
                f64::from(q_),
                f64::from(u),
                f64::from(v),
                f64::from(q.fog),
            ]
        };
        let corners = [values(&v[0]), values(&v[1]), values(&v[2])];
        let planes: [(f64, f64, f64); 11] = std::array::from_fn(|k| {
            // From the first vertex's value: what the three share stays
            // exactly that (an alpha of 0x80 summed from its thirds came out
            // 0x7F in places, failing an EQUAL test: holes in Tekken 4's
            // fighters).
            let a = corners[0][k];
            let [b, c] = [corners[1][k] - a, corners[2][k] - a];
            let at = |w: [f64; 2]| b * w[0] + c * w[1];
            (a + at(w_first), at(w_x), at(w_y))
        });
        let flat = v[2].rgba.map(u32::from);
        // Z stays within the vertices' range: interpolated in floats and
        // truncated, a flat 0xFFFFFE came out 0xFFFFFD in places, failing
        // a GEQUAL test against a neighbour's (Liberty City Stories' text,
        // its glyphs' quads overlapping).
        let zmin = v.iter().take(3).map(|q| f64::from(q.z)).fold(f64::MAX, f64::min);
        let zmax = v.iter().take(3).map(|q| f64::from(q.z)).fold(0.0, f64::max);
        let mut row_vals: [f64; 11] = planes.map(|p| p.0);
        for y in py0..py1 {
            let mut w = w_row;
            let mut vals = row_vals;
            let mut inside = false;
            for x in px0..px1 {
                if w[0] + bias[0] >= 0 && w[1] + bias[1] >= 0 && w[2] + bias[2] >= 0 {
                    let z = vals[0].clamp(zmin, zmax) as u32;
                    let color = if e.iip {
                        [1, 2, 3, 4].map(|k| vals[k].clamp(0.0, 255.0) as u32)
                    } else {
                        flat
                    };
                    let tc = self.texcoord(e, vals[5], vals[6], vals[7], vals[8], vals[9]);
                    self.fragment(e, x, y, z, color, tc, vals[10] as u32);
                    inside = true;
                } else if inside {
                    // Out again: the row has no more of it.
                    break;
                }
                for k in 0..3 {
                    w[k] += step_x[k];
                }
                for (val, plane) in vals.iter_mut().zip(&planes) {
                    *val += plane.1;
                }
            }
            for k in 0..3 {
                w_row[k] += step_y[k];
            }
            for (val, plane) in row_vals.iter_mut().zip(&planes) {
                *val += plane.2;
            }
        }
    }

    // --- Textures ------------------------------------------------------------------

    /// Texel coordinates, from STQ or UV (12.4), and Q (1 with UV), for the
    /// level of detail.
    fn texcoord(&self, e: &Env, s: f64, t: f64, q: f64, u: f64, v: f64) -> (f64, f64, f64) {
        match &e.tex {
            None => (0.0, 0.0, 1.0),
            Some(_) if e.fst => (u / 16.0, v / 16.0, 1.0),
            Some(tex) => {
                let q = if q == 0.0 { 1.0 } else { q };
                (s / q * f64::from(tex.w), t / q * f64::from(tex.h), q)
            }
        }
    }

    /// The level of detail at that Q (TEX1's LCM, L and K).
    fn lod(tex: &Texture, q: f64) -> f64 {
        if tex.lcm {
            tex.k
        } else {
            (1.0 / q.abs()).log2() * f64::from(1 << tex.l) + tex.k
        }
    }

    /// The texel at (u, v), filtered or not, as RGBA8. The level of detail
    /// chooses the magnifying filter (0 or less) or the minifying one, and
    /// with MMIN 2 to 5 a mipmap: the nearest level (2, 4), or the two
    /// around it blended in sixteenths (3, 5), up to MXL.
    fn sample(&self, tex: &Texture, (u, v, q): (f64, f64, f64)) -> [u32; 4] {
        let lod = Self::lod(tex, q);
        if lod <= 0.0 || tex.mmin < 2 || tex.mmin > 5 || tex.mxl == 0 {
            let linear = if lod <= 0.0 { tex.mag_linear } else { tex.min_linear };
            return self.sample_level(tex, 0, u, v, linear);
        }
        let linear = tex.mmin >= 4;
        let mxl = tex.mxl as i32;
        if tex.mmin & 1 == 0 {
            let level = ((lod + 0.5).floor() as i32).min(mxl);
            return self.sample_level(tex, level as u32, u, v, linear);
        }
        let m = lod.floor() as i32;
        if m >= mxl {
            return self.sample_level(tex, mxl as u32, u, v, linear);
        }
        let f = ((lod - f64::from(m)) * 16.0).floor() as u32;
        let near = self.sample_level(tex, m as u32, u, v, linear);
        let far = self.sample_level(tex, m as u32 + 1, u, v, linear);
        std::array::from_fn(|c| (near[c] * (16 - f) + far[c] * f) >> 4)
    }

    /// The texel at (u, v) (level 0's texels) in a level, point sampled or
    /// bilinear.
    fn sample_level(&self, tex: &Texture, level: u32, u: f64, v: f64, linear: bool) -> [u32; 4] {
        let scale = f64::from(1u32 << level);
        let (u, v) = (u / scale, v / scale);
        if !linear {
            return self.texel(tex, level, u.floor() as i32, v.floor() as i32);
        }
        // Bilinear: the four texels around (u - 0.5, v - 0.5), weighted
        // with 4 fractional bits; a coordinate a hair under a sixteenth
        // (float rounding) counts as on it, so that the GPU GS, in f32,
        // weighs the same.
        let fu = ((u - 0.5) * 16.0 + SIXTEENTH_SLACK).floor() as i32;
        let fv = ((v - 0.5) * 16.0 + SIXTEENTH_SLACK).floor() as i32;
        let (u0, v0, a, b) = (fu >> 4, fv >> 4, (fu & 15) as u32, (fv & 15) as u32);
        let t00 = self.texel(tex, level, u0, v0);
        let t10 = self.texel(tex, level, u0 + 1, v0);
        let t01 = self.texel(tex, level, u0, v0 + 1);
        let t11 = self.texel(tex, level, u0 + 1, v0 + 1);
        std::array::from_fn(|c| {
            let top = t00[c] * (16 - a) + t10[c] * a;
            let bottom = t01[c] * (16 - a) + t11[c] * a;
            (top * (16 - b) + bottom * b) >> 8
        })
    }

    fn wrap(mode: u32, c: i32, size: i32, min: i32, max: i32) -> i32 {
        match mode {
            // Texture sizes are powers of two.
            0 => c & (size - 1),
            1 => c.clamp(0, size - 1),
            // REGION_CLAMP: with its minimum above its maximum (GTA
            // Liberty City Stories), the maximum wins, as in the GPU's
            // shader (WGSL's clamp) and PCSX2.
            2 => c.max(min).min(max),
            _ => (c & min) | max,
        }
    }

    /// A level's texel as RGBA8 (alpha 0x80 is 1.0). Levels above 0 halve
    /// the size and the region clamp's bounds each.
    fn texel(&self, tex: &Texture, level: u32, u: i32, v: i32) -> [u32; 4] {
        let (tbp, tbw, w, h, minu, maxu, minv, maxv) = if level == 0 {
            (tex.tbp, tex.tbw, tex.w, tex.h, tex.minu, tex.maxu, tex.minv, tex.maxv)
        } else {
            let (tbp, tbw) = tex.mips[level as usize - 1];
            let n = level as i32;
            // A region's bounds are level 0's texels: halved each level, for
            // a clamp as the manual says, for a repeat's mask and offset too
            // (TOCA Race Driver 2's billboards, each a strip of a texture
            // with its mipmaps).
            (
                tbp,
                tbw,
                (tex.w >> n).max(1),
                (tex.h >> n).max(1),
                tex.minu >> n,
                tex.maxu >> n,
                tex.minv >> n,
                tex.maxv >> n,
            )
        };
        let u = Self::wrap(tex.wms, u, w, minu, maxu);
        let v = Self::wrap(tex.wmt, v, h, minv, maxv);
        let raw = self.mem.read(tex.psm, tbp, tbw, u as u32, v as u32);
        // A depth buffer read as a texture reads as the colour format of
        // its size (Kya: Dark Lineage makes its fog's alpha from its depth
        // so).
        let c = match tex.psm {
            psm::CT32 | psm::Z32 => raw,
            psm::CT24 | psm::Z24 => {
                let a = if tex.aem && raw & 0xFF_FFFF == 0 { 0 } else { tex.ta0 };
                (raw & 0xFF_FFFF) | (a << 24)
            }
            psm::CT16 | psm::CT16S | psm::Z16 | psm::Z16S => self.expand16_texa(tex, raw),
            _ => {
                let index = if bits(tex.psm) == 4 {
                    (tex.csa * 16 + raw) & 255
                } else {
                    raw & 255
                };
                let entry = self.clut[index as usize];
                if tex.cpsm == psm::CT32 || tex.cpsm == psm::CT24 {
                    entry
                } else {
                    self.expand16_texa(tex, entry)
                }
            }
        };
        [c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF, c >> 24]
    }

    fn expand16_texa(&self, tex: &Texture, raw: u32) -> u32 {
        let rgb = expand16(raw) & 0xFF_FFFF;
        let a = if raw & 0x8000 != 0 {
            tex.ta1
        } else if tex.aem && raw & 0x7FFF == 0 {
            0
        } else {
            tex.ta0
        };
        rgb | (a << 24)
    }

    // --- The pixel pipeline -----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn fragment(&mut self, e: &Env, x: i32, y: i32, z: u32, color: [u32; 4], tc: (f64, f64, f64), fog: u32) {
        if x < e.sx0 || x > e.sx1 || y < e.sy0 || y > e.sy1 || x < 0 || y < 0 {
            return;
        }
        let texel = e.tex.as_ref().map(|tex| self.sample(tex, tc));
        self.textured_fragment(e, x, y, z, color, texel, fog);
    }

    /// A pixel within the scissor, its texel sampled.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn textured_fragment(
        &mut self,
        e: &Env,
        x: i32,
        y: i32,
        z: u32,
        color: [u32; 4],
        texel: Option<[u32; 4]>,
        fog: u32,
    ) {
        let (x, y) = (x as u32, y as u32);
        let [mut r, mut g, mut b, mut a] = color;
        // Texture function.
        if let (Some(tex), Some([tr, tg, tb, ta])) = (&e.tex, texel) {
            let modulate = |t: u32, f: u32| ((t * f) >> 7).min(255);
            (r, g, b, a) = match tex.tfx {
                0 => (
                    modulate(tr, r),
                    modulate(tg, g),
                    modulate(tb, b),
                    if tex.tcc { modulate(ta, a) } else { a },
                ),
                1 => (tr, tg, tb, if tex.tcc { ta } else { a }),
                2 => (
                    (modulate(tr, r) + a).min(255),
                    (modulate(tg, g) + a).min(255),
                    (modulate(tb, b) + a).min(255),
                    if tex.tcc { (ta + a).min(255) } else { a },
                ),
                _ => (
                    (modulate(tr, r) + a).min(255),
                    (modulate(tg, g) + a).min(255),
                    (modulate(tb, b) + a).min(255),
                    if tex.tcc { ta } else { a },
                ),
            };
        }
        if e.fge {
            let f = fog.min(255);
            let mix = |c: u32, k: u32| (f * c + (255 - f) * k) >> 8;
            (r, g, b) = (mix(r, e.fogcol[0]), mix(g, e.fogcol[1]), mix(b, e.fogcol[2]));
        }
        // Alpha test: what to write when it fails.
        let (mut write_fb, mut write_z, mut write_alpha) = (true, !e.zmsk, true);
        if e.ate {
            let pass = match e.atst {
                0 => false,
                1 => true,
                2 => a < e.aref,
                3 => a <= e.aref,
                4 => a == e.aref,
                5 => a >= e.aref,
                6 => a > e.aref,
                _ => a != e.aref,
            };
            if !pass {
                match e.afail {
                    0 => return,
                    1 => write_z = false,
                    2 => write_fb = false,
                    _ => {
                        write_z = false;
                        write_alpha = false;
                    }
                }
            }
        }
        // Depth test.
        let zmax = match e.zpsm {
            psm::Z24 => 0xFF_FFFF,
            psm::Z16 | psm::Z16S => 0xFFFF,
            _ => u32::MAX,
        };
        let z = z.min(zmax);
        if e.zte {
            let pass = match e.ztst {
                0 => false,
                1 => true,
                _ => {
                    let old = self.mem.read(e.zpsm, e.zbp, e.fbw, x, y);
                    if e.ztst == 2 { z >= old } else { z > old }
                }
            };
            if !pass {
                return;
            }
        }
        // The frame buffer's pixel, as RGBA8, when anything needs it.
        let (old_raw, old) = if e.abe || e.date || e.fbmsk != 0 || !write_alpha {
            let raw = self.mem.read(e.fpsm, e.fbp, e.fbw, x, y);
            let rgba = match e.fpsm {
                psm::CT16 | psm::CT16S => expand16(raw),
                psm::CT24 => raw | 0x8000_0000,
                _ => raw,
            };
            (raw, rgba)
        } else {
            (0, 0)
        };
        // Destination alpha test.
        if e.date {
            let bit = match e.fpsm {
                psm::CT16 | psm::CT16S => old_raw & 0x8000 != 0,
                _ => old_raw & 0x8000_0000 != 0,
            };
            if bit != e.datm {
                return;
            }
        }
        if e.abe {
            let src = [r, g, b];
            let dst = [old & 0xFF, (old >> 8) & 0xFF, (old >> 16) & 0xFF];
            let ad = old >> 24;
            let pick = |sel: u32, k: usize| -> i32 {
                match sel {
                    0 => src[k] as i32,
                    1 => dst[k] as i32,
                    _ => 0,
                }
            };
            let cf = match e.alpha[2] {
                0 => a,
                1 => ad,
                _ => e.fix,
            } as i32;
            let out: [i32; 3] = std::array::from_fn(|k| {
                (((pick(e.alpha[0], k) - pick(e.alpha[1], k)) * cf) >> 7) + pick(e.alpha[3], k)
            });
            let fix = |c: i32| {
                if e.clamp {
                    c.clamp(0, 255) as u32
                } else {
                    (c as u32) & 0xFF
                }
            };
            (r, g, b) = (fix(out[0]), fix(out[1]), fix(out[2]));
        }
        if e.fba {
            a |= 0x80;
        }
        if write_fb {
            let mut new = r | (g << 8) | (b << 16) | (a.min(255) << 24);
            let mut mask = e.fbmsk;
            if !write_alpha {
                mask |= 0xFF00_0000;
            }
            if mask != 0 {
                new = (old & mask) | (new & !mask);
            }
            let raw = match e.fpsm {
                psm::CT16 | psm::CT16S => {
                    ((new & 0xFF) >> 3)
                        | (((new >> 8) & 0xFF) >> 3) << 5
                        | (((new >> 16) & 0xFF) >> 3) << 10
                        | ((new >> 31) << 15)
                }
                _ => new,
            };
            self.mem.write(e.fpsm, e.fbp, e.fbw, x, y, raw);
        }
        if write_z && e.zte {
            self.mem.write(e.zpsm, e.zbp, e.fbw, x, y, z);
        }
    }
}

/// Pixel `i` of a line from `a` to `b` (in 1/16 pixels) drawn in `steps`
/// pixels: floor(a + (b - a) * i / steps), exactly.
fn line_pixel(a: (i32, i32), b: (i32, i32), i: i32, steps: i32) -> (i32, i32) {
    let steps = i64::from(steps.max(1));
    let at = |p: i32, q: i32| (i64::from(p) * steps + i64::from(q - p) * i64::from(i)).div_euclid(16 * steps) as i32;
    (at(a.0, b.0), at(a.1, b.1))
}

#[cfg(test)]
mod tests {
    use super::super::{Gs, reg};

    /// A 64×64 CT32 frame at page 0, no depth, scissor over it all.
    fn gs() -> Gs {
        let mut gs = Gs::default();
        gs.write_reg(reg::FRAME_1, 1 << 16);
        gs.write_reg(reg::SCISSOR_1, (63 << 16) | (63 << 48));
        gs.write_reg(reg::TEST_1, 0);
        gs.write_reg(reg::PRMODECONT, 1);
        gs
    }

    fn xyz(x: u32, y: u32) -> u64 {
        u64::from(x * 16) | (u64::from(y * 16) << 16)
    }

    #[test]
    fn flat_sprite_and_triangle() {
        let mut gs = gs();
        gs.write_reg(reg::PRIM, 6);
        gs.write_reg(reg::RGBAQ, 0x8011_2233);
        gs.write_reg(reg::XYZ2, xyz(2, 2));
        gs.write_reg(reg::XYZ2, xyz(6, 4));
        assert_eq!(gs.mem.read(0, 0, 1, 2, 2), 0x8011_2233);
        assert_eq!(gs.mem.read(0, 0, 1, 5, 3), 0x8011_2233);
        assert_eq!(gs.mem.read(0, 0, 1, 6, 3), 0);
        assert_eq!(gs.mem.read(0, 0, 1, 5, 4), 0);
        // A triangle covering (10..20) × (10..20)'s lower-left half.
        gs.write_reg(reg::PRIM, 3);
        gs.write_reg(reg::RGBAQ, 0x80FF_0000);
        gs.write_reg(reg::XYZ2, xyz(10, 10));
        gs.write_reg(reg::XYZ2, xyz(10, 20));
        gs.write_reg(reg::XYZ2, xyz(20, 20));
        assert_eq!(gs.mem.read(0, 0, 1, 11, 18), 0x80FF_0000);
        assert_eq!(gs.mem.read(0, 0, 1, 18, 11), 0);
    }

    /// A sprite copying a strip onto itself, mirrored, reads it as it was
    /// before: Colin McRae Rally 2005 swaps its frame buffer's green and
    /// alpha so, for its shadows.
    #[test]
    fn a_sprite_onto_itself_reads_what_was_there() {
        let mut gs = gs();
        for x in 0..16 {
            gs.mem.write(0, 0, 1, x, 0, 0x8000_0000 | x);
        }
        // The frame as its own texture, 64 × 64, CT32, decal, nearest.
        gs.write_reg(reg::TEX0_1, (1 << 14) | (6 << 26) | (6 << 30) | (1 << 34) | (1 << 35));
        // A sprite, textured, by UV: x 0 to 16, u 16 to 0.
        gs.write_reg(reg::PRIM, 6 | (1 << 4) | (1 << 8));
        gs.write_reg(reg::RGBAQ, 0x8080_8080);
        gs.write_reg(reg::UV, 16 * 16);
        gs.write_reg(reg::XYZ2, 0);
        gs.write_reg(reg::UV, 16 << 16);
        gs.write_reg(reg::XYZ2, xyz(16, 1));
        // Pixel x samples u = 16 - x: texel 16 (black) first, then 15...
        let got: Vec<u32> = (0..16).map(|x| gs.mem.read(0, 0, 1, x, 0) & 0xFF).collect();
        let expected: Vec<u32> = (0..16).map(|x| (16 - x) % 16).collect();
        assert_eq!(got, expected);
    }

    /// The top-left rule: abutting quads (two triangles each, both
    /// windings) tile exactly: a pixel on an edge goes to the triangle it
    /// is the left or top edge of.
    #[test]
    fn triangles_follow_the_top_left_rule() {
        let mut gs = gs();
        gs.write_reg(reg::PRIM, 3);
        let quad = |gs: &mut Gs, x: u32, color: u64| {
            gs.write_reg(reg::RGBAQ, color);
            for (a, b) in [((x, 0), (x + 4, 0)), ((x + 4, 4), (x + 4, 0))] {
                gs.write_reg(reg::XYZ2, xyz(a.0, a.1));
                gs.write_reg(reg::XYZ2, xyz(b.0, b.1));
                gs.write_reg(reg::XYZ2, xyz(x, 4));
            }
        };
        // The right one first: the left one must not draw over its column.
        quad(&mut gs, 4, 0x8000_00BB);
        quad(&mut gs, 0, 0x8000_00AA);
        for y in 0..4 {
            for x in 0..8 {
                let want = if x < 4 { 0x8000_00AA } else { 0x8000_00BB };
                assert_eq!(gs.mem.read(0, 0, 1, x, y), want, "({x}, {y})");
            }
            assert_eq!(gs.mem.read(0, 0, 1, 8, y), 0, "(8, {y})");
        }
        for x in 0..9 {
            assert_eq!(gs.mem.read(0, 0, 1, x, 4), 0, "({x}, 4)");
        }
    }

    #[test]
    fn alpha_blending() {
        let mut gs = gs();
        gs.write_reg(reg::PRIM, 6);
        gs.write_reg(reg::RGBAQ, 0x8000_00C8);
        gs.write_reg(reg::XYZ2, xyz(0, 0));
        gs.write_reg(reg::XYZ2, xyz(1, 1));
        // (Cs - Cd) * As + Cd with As = 0x40 (half): halfway.
        gs.write_reg(reg::ALPHA_1, 0b01_00_01_00);
        gs.write_reg(reg::PRIM, 6 | (1 << 6));
        gs.write_reg(reg::RGBAQ, 0x4000_0000);
        gs.write_reg(reg::XYZ2, xyz(0, 0));
        gs.write_reg(reg::XYZ2, xyz(1, 1));
        assert_eq!(gs.mem.read(0, 0, 1, 0, 0) & 0xFF, 100);
    }
}
