//! What the video interface shows: a picture out of memory, smoothed as the
//! console does it.

use crate::Region;
use crate::ram::Ram;
use crate::vi::{CONTROL, H_VIDEO, ORIGIN, V_VIDEO, Vi, WIDTH, X_SCALE, Y_SCALE};

/// Where the picture of a television begins, and its size: across in the
/// video clock's quarters, down in lines.
const ACROSS: i32 = 640;
fn left(region: Region) -> i32 {
    if region == Region::Pal { 128 } else { 108 }
}
fn top(region: Region) -> i32 {
    if region == Region::Pal { 47 } else { 37 }
}
pub fn lines(region: Region) -> i32 {
    if region == Region::Pal { 288 } else { 240 }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue, and 255.
    pub pixels: Vec<u8>,
}

/// How a field is laid out: what the registers come to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: usize,
    pub height: usize,
    /// Only every other line of it is this field's, from this one.
    pub field: Option<usize>,
    /// The part of the picture there is something in: left, top, right,
    /// bottom.
    pub inside: [i32; 4],
    /// In memory: where, and how many pixels a line is.
    pub origin: u32,
    pub stride: u32,
    pub deep: bool,
}

impl Layout {
    /// Where in memory it is read, and what is around it.
    pub fn place(&self) -> (u32, u32) {
        let line = self.stride << if self.deep { 2 } else { 1 };
        let [_, top, _, bottom] = self.inside;
        let lines = (bottom - top).max(0) as u32;
        let wide = (self.width as u32 + 8) * 4;
        let from = self.origin.saturating_sub(line + 32);
        (from, (self.origin + (lines + 2) * line + wide).max(from))
    }
}

pub fn layout(vi: &Vi, region: Region) -> Option<Layout> {
    let control = vi.regs[CONTROL];
    let (h, v) = (vi.regs[H_VIDEO], vi.regs[V_VIDEO]);
    let (x_scale, y_scale) = ((vi.regs[X_SCALE] & 0xFFF) as i32, (vi.regs[Y_SCALE] & 0xFFF) as i32);
    let [from, to] = [16, 0].map(|k| (h >> k & 0x3FF) as i32 - left(region));
    let [first, last] = [16, 0].map(|k| ((v >> k & 0x3FF) as i32 - top(region)) / 2);
    if control & 2 == 0 || x_scale == 0 || y_scale == 0 || to <= from || last <= first {
        return None;
    }
    // (As many pixels as there are in memory: the screen does the rest.)
    let width = ((ACROSS * x_scale + 512) >> 10).clamp(1, 1024);
    let height = ((lines(region) * y_scale + 512) >> 10).clamp(1, 1024);
    let scaled = |v: i32, by: i32| (v * by + 512) >> 10;
    let inside = [
        scaled(from, x_scale),
        scaled(first, y_scale),
        scaled(to, x_scale).min(width),
        scaled(last, y_scale).min(height),
    ];
    let weave = vi.is_interlaced() && height <= 300;
    Some(Layout {
        width: width as usize,
        height: height as usize * if weave { 2 } else { 1 },
        field: weave.then_some(vi.odd.into()),
        inside,
        origin: vi.regs[ORIGIN],
        stride: vi.regs[WIDTH].max(1),
        deep: control & 1 != 0,
    })
}

/// A pixel in memory: its colour, and how much of it is covered (7: all).
type Pixel = [i32; 4];

struct Source<'a> {
    ram: &'a Ram,
    hidden: &'a [u8],
    layout: Layout,
}

impl Source<'_> {
    fn line(&self, y: i32, from: i32, out: &mut Vec<Pixel>, count: usize) {
        out.clear();
        let Layout {
            origin, stride, deep, ..
        } = self.layout;
        let start = (y * stride as i32 + from) as u32;
        for x in 0..count as u32 {
            let p = start.wrapping_add(x);
            out.push(if deep {
                let v = self
                    .ram
                    .read32((origin.wrapping_add(p.wrapping_mul(4)) & 0xFF_FFFC) as usize);
                [v >> 24, v >> 16 & 0xFF, v >> 8 & 0xFF, v >> 5 & 7].map(|v| v as i32)
            } else {
                let at = (origin.wrapping_add(p.wrapping_mul(2)) & 0xFF_FFFE) as usize;
                let v = u32::from(self.ram.read16(at));
                let hidden = u32::from(self.hidden.get(at >> 1).copied().unwrap_or(3));
                [v >> 8 & 0xF8, v >> 3 & 0xF8, v << 2 & 0xF8, (v & 1) << 2 | hidden].map(|v| v as i32)
            });
        }
    }
}

/// The second greatest and second least of what is around an edge, and
/// the pixel itself.
fn second(values: impl Iterator<Item = i32>, own: i32) -> (i32, i32) {
    let (mut high, mut low) = ([own; 2], [own; 2]);
    for v in values {
        if v > high[0] {
            high = [v, high[0]];
        } else if v > high[1] || high[1] == own && high[0] != own {
            high[1] = v.max(high[1]);
        }
        if v < low[0] {
            low = [v, low[0]];
        } else if v < low[1] {
            low[1] = v;
        }
    }
    (high[1], low[1])
}

/// Draws the field the registers describe into `picture`.
pub fn scan(vi: &Vi, region: Region, ram: &Ram, hidden: &[u8], picture: &mut Picture) {
    let Some(layout) = layout(vi, region) else {
        if picture.pixels.is_empty() {
            (picture.width, picture.height) = (320, lines(region) as usize);
            picture.pixels = [0, 0, 0, 255].repeat(picture.width * picture.height);
        }
        picture.pixels.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
        return;
    };
    let (width, height) = (layout.width, layout.height);
    if (picture.width, picture.height) != (width, height) {
        *picture = Picture {
            width,
            height,
            pixels: [0, 0, 0, 255].repeat(width * height),
        };
    }
    let control = vi.regs[CONTROL];
    let smooth = control >> 8 & 3 < 2;
    let divot = control & 0x10 != 0;
    let restore = control & 0x1_0000 != 0 && !layout.deep;
    let source = Source { ram, hidden, layout };
    let [left, top, right, bottom] = layout.inside;
    // A margin of two pixels, for what looks around.
    let from = left.max(0);
    let count = (right - from).max(0) as usize;
    let mut three: [Vec<Pixel>; 3] = Default::default();
    let mut line: Vec<[i32; 4]> = Vec::with_capacity(count + 2);
    let field_lines = height / if layout.field.is_some() { 2 } else { 1 };
    for y in 0..field_lines as i32 {
        let row = match layout.field {
            Some(odd) => 2 * y as usize + odd,
            None => y as usize,
        };
        let out = &mut picture.pixels[row * width * 4..][..width * 4];
        if y < top || y >= bottom || count == 0 {
            out.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
            continue;
        }
        let at = y - top;
        let start = from - left - 3;
        if three[1].is_empty() {
            for (k, l) in three.iter_mut().enumerate() {
                source.line((at + k as i32 - 1).max(0), start, l, count + 6);
            }
        } else {
            three.rotate_left(1);
            source.line(at + 1, start, &mut three[2], count + 6);
        }
        line.clear();
        for x in 2..count + 4 {
            let p = three[1][x];
            let mut c = p;
            if smooth && p[3] != 7 {
                // An edge: towards what is behind, by what is not covered.
                let around = [(0, x - 1), (0, x + 1), (1, x - 2), (1, x + 2), (2, x - 1), (2, x + 1)];
                let around = around.map(|(l, x)| three[l][x]);
                for k in 0..3 {
                    let (high, low) = second(around.iter().filter(|p| p[3] == 7).map(|p| p[k]), p[k]);
                    c[k] = (p[k] + (((high + low - 2 * p[k]) * (7 - p[3]) + 4) >> 3)) & 0xFF;
                }
            } else if restore && p[3] == 7 {
                // Undoes dithering: a little towards each pixel around.
                let around = (0..3).flat_map(|l| (x - 1..=x + 1).map(move |x| (l, x)));
                for (l, x) in around {
                    for k in 0..3 {
                        c[k] +=
                            ((three[l][x][k] >> 3) - (p[k] >> 3)) >> 31 | i32::from(three[l][x][k] >> 3 > p[k] >> 3);
                    }
                }
            }
            line.push(c);
        }
        for (k, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let k = k as i32;
            if k < from || k >= right {
                *out = [0, 0, 0, 255];
                continue;
            }
            let x = (k - from) as usize + 1;
            let mut c = line[x];
            if divot && [line[x - 1], line[x], line[x + 1]].iter().any(|p| p[3] != 7) {
                for k in 0..3 {
                    let (a, b) = (line[x - 1][k], line[x + 1][k]);
                    c[k] = c[k].clamp(a.min(b), a.max(b));
                }
            }
            *out = [c[0], c[1], c[2], 255].map(|v| v.clamp(0, 255) as u8);
        }
        if control & 8 != 0 {
            for p in out.as_chunks_mut::<4>().0 {
                for v in &mut p[..3] {
                    *v = gamma(*v);
                }
            }
        }
    }
}

/// The square root the console takes of each colour.
fn gamma(v: u8) -> u8 {
    static TABLE: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|v| (u32::from(v as u8) << 6).isqrt().saturating_mul(2).min(255) as u8))
        [usize::from(v)]
}
