//! Random drawings, to compare what draws them (tests only).

use super::length;

pub struct Random(u64);

impl Random {
    pub fn new(case: u64) -> Self {
        Self(case.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub fn any(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        (self.any() >> 8) % n
    }

    fn of(&mut self, all: &[u64]) -> u64 {
        all[self.below(all.len() as u64) as usize]
    }
}

const IMAGE: u64 = 0x1_0000;
const DEPTH: u64 = 0x4_0000;

/// A command that sets something, or loads a texture.
pub fn setting(r: &mut Random) -> u64 {
    let any = r.any();
    let op = r.of(&[
        0x2A, 0x2B, 0x2C, 0x2E, 0x30, 0x32, 0x33, 0x34, 0x35, 0x35, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3C, 0x2F, 0x2F,
        0x2F, 0x37, 0x3F, 0x2D, 0x3E,
    ]);
    let v = any & 0xFF_FFFF_FFFF_FFFF;
    op << 56
        | match op {
            // Modes: one or two cycles, more often with some of the usual.
            0x2F => {
                let usual = r.of(&[0, 0x0070, 0x2078, 0x4850, 0x1F78, 0x0C48]);
                let cycle = r.of(&[0, 0, 0, 1, 1, 1, 2, 3]) << 52;
                let low = if r.below(3) == 0 {
                    v & 0xFFFF_FFFF
                } else {
                    v & 0xFFFF_0000 | usual
                };
                v & 0x000F_FFF0_0000_0000 & !(3 << 52) | cycle | low
            }
            0x3F => {
                let (format, size) = [(0, 2), (0, 2), (0, 3), (4, 1), (3, 2)][r.below(5) as usize];
                format << 53 | size << 51 | 63 << 32 | IMAGE
            }
            // Usually apart; or a few lines after the image or before it, so
            // that some drawings reach from one into the other.
            0x3E => match r.below(4) {
                0 => IMAGE + 64 * r.below(400),
                1 => IMAGE - 64 * r.below(400),
                _ => DEPTH,
            },
            0x2D => {
                let (left, top) = (r.below(40), r.below(40));
                let (right, bottom) = (left + r.below(260), top + r.below(200));
                left << 44 | top << 32 | r.of(&[0, 0, 0, 2, 3]) << 24 | right.min(256) << 12 | bottom
            }
            0x35 => v & !(0x1FF << 41) | r.below(20) << 41,
            0x34 => {
                let (s, t) = (r.below(64), r.below(64));
                v & 0x0700_0000 | s << 44 | t << 32 | (s + r.below(100)) << 12 | (t + r.below(60))
            }
            0x30 => v & 0x0700_0000 | r.below(200) << 14,
            0x33 => v & 0x0700_0FFF | r.below(1024) << 12,
            _ => v,
        }
}

/// A triangle about the image's size, or a rectangle.
pub fn drawing(r: &mut Random) -> Vec<u64> {
    if r.below(4) == 0 {
        let (x, y) = (r.below(200), r.below(200));
        let op = r.of(&[0x24, 0x25, 0x36]);
        let place = (x + r.below(100)) << 44 | (y + r.below(100)) << 32 | r.below(8) << 24 | x << 12 | y;
        let mut c = vec![op << 56 | place];
        if op != 0x36 {
            c.push(r.any() & 0x7FF_07FF_0FFF_0FFF);
        }
        return c;
    }
    let op = 8 + r.below(8);
    let high = r.below(200);
    let middle = high + r.below(120);
    let low = middle + r.below(120);
    let flip = r.below(2);
    let first = op << 56 | flip << 55 | r.below(8) << 51 | r.below(8) << 48 | low << 32 | middle << 16 | high;
    let slope = |r: &mut Random| (r.any() as i32 >> r.below(20).max(11)) as u32 as u64;
    let x = r.below(64) << 16;
    let mut c = vec![first];
    for side in 0..3 {
        // (The major edge is on one side of the others, mostly.)
        let apart = if side == 1 { 0 } else { r.below(40) << 16 };
        let x = if flip == 1 { x + apart } else { x.wrapping_sub(apart) };
        c.push((x & 0xFFF_FFFF) << 32 | slope(r));
    }
    let count = length(op as u32);
    while c.len() < count {
        let spread = r.below(48);
        // (Small changes: the upper parts alike, the lower any.)
        let small = |v: u64, k: u64| (v as i16 >> (spread / 4).min(15)) as u16 as u64 * u64::from(k != 9);
        let v = r.any();
        c.push((0..4).fold(0, |all, k| all | small(v >> (16 * k), k) << (16 * k)));
    }
    c
}

/// An image to draw on, its depth, a texture's, and all of it drawn on.
pub fn start() -> Vec<u64> {
    let image = 2 << 51 | 63 << 32;
    vec![
        0x3F << 56 | image | IMAGE,
        0x3E << 56 | DEPTH,
        0x3D << 56 | image,
        0x2D << 56 | 256 << 12 | 240,
    ]
}
