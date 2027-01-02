//! The RDP's small tables, each from what it stands for.

use std::sync::OnceLock;

pub struct Tables {
    /// For a W: how far it is shifted (4 bits), and its reciprocal.
    pub reciprocal: Box<[u32; 0x8000]>,
    /// The blender's divider: by the sum of weights (4 bits) and what is
    /// divided (11).
    pub divider: Box<[u8; 0x8000]>,
    /// By the samples of a pixel that are covered (see `edges`): how many,
    /// and the first one's place, across and down.
    pub covered: [[u8; 3]; 256],
}

pub fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| Tables {
        reciprocal: reciprocal(),
        divider: divider(),
        covered: covered(),
    })
}

fn reciprocal() -> Box<[u32; 0x8000]> {
    // 64 points of 2^20/x, lines between.
    let point = |k: i64| ((1i64 << 21) / (64 + k) + 1) >> 1;
    let mut all = Box::new([0; 0x8000]);
    for (w, out) in all.iter_mut().enumerate() {
        let w = w as u32;
        let shift = if w == 0 { 14 } else { (w.leading_zeros() - 17).min(14) };
        let normal = w << shift & 0x3FFF;
        let (k, rest) = (i64::from(normal >> 8), i64::from(normal & 0xFF) << 2);
        let slope = point(k + 1) - point(k) - 1;
        let v = (((slope * rest) >> 10) + point(k)) as u32 & 0x7FFF;
        *out = v << 4 | shift;
    }
    all
}

fn divider() -> Box<[u8; 0x8000]> {
    let mut all = Box::new([0; 0x8000]);
    for (k, out) in all.iter_mut().enumerate() {
        let (d, n) = (k >> 11 & 15, k & 0x7FF);
        // (It has eight bits to give: what is over them is lost.)
        *out = n.checked_div(d).unwrap_or(0xFF) as u8;
    }
    all
}

fn covered() -> [[u8; 3]; 256] {
    std::array::from_fn(|mask| {
        let mask = mask as u8;
        // Four lines: each pair of them shares four bits.
        let line = |y: u32| (mask >> if y < 2 { 4 } else { 0 }) & if y & 1 == 0 { 0xA } else { 0x5 };
        let y = (0..4).find(|y| line(*y) != 0).unwrap_or(0);
        let x = (line(y) as u32).leading_zeros().saturating_sub(28).min(3);
        [mask.count_ones() as u8, if line(y) == 0 { 0 } else { x as u8 }, y as u8]
    })
}

pub const MAGIC: [i32; 16] = [0, 6, 1, 7, 4, 2, 5, 3, 3, 5, 2, 4, 7, 1, 6, 0];
pub const BAYER: [i32; 16] = [0, 4, 1, 5, 4, 0, 5, 1, 3, 7, 2, 6, 7, 3, 6, 2];

/// Depth is kept as a small floating point number: by its exponent, how far
/// the rest is shifted and what is added to it.
pub const Z_SHIFT: [u32; 8] = [6, 5, 4, 3, 2, 1, 0, 0];
pub const Z_BASE: [i32; 8] = [0, 0x2_0000, 0x3_0000, 0x3_8000, 0x3_C000, 0x3_E000, 0x3_F000, 0x3_F800];

#[cfg(test)]
pub fn z_expanded(z: u32) -> i32 {
    let exponent = z as usize >> 11 & 7;
    ((z & 0x7FF) << Z_SHIFT[exponent]) as i32 + Z_BASE[exponent]
}

#[cfg(test)]
pub fn z_packed(z: i32) -> u32 {
    let z = z as u32 & 0x3FFFF;
    let exponent = (!(z << 14)).leading_zeros().min(7);
    let shift = 6u32.saturating_sub(exponent);
    exponent << 11 | z >> shift & 0x7FF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        let t = tables();
        assert_eq!(t.reciprocal[0x4000], 0x4000 << 4);
        assert_eq!(t.reciprocal[0x4100] >> 4, 0x3F04);
        for z in (0..0x40000).step_by(37) {
            let back = z_expanded(z_packed(z));
            assert!(back <= z && z - back < 64, "{z:x} {back:x}");
        }
        // Everything covered, by the first sample; and the last alone.
        assert_eq!(t.covered[0xFF], [8, 0, 0]);
        assert_eq!(t.covered[0x80], [1, 0, 0]);
        assert_eq!(t.covered[0x01], [1, 3, 3]);
        for d in 1..16 {
            for n in (0..0x800).filter(|n| n / d < 256) {
                assert_eq!(usize::from(t.divider[d << 11 | n]), n / d, "{n} / {d}");
            }
        }
        // A sum of weights of 32 (8 here) divides by 32.
        assert_eq!(t.divider[8 << 11 | 0x400], 0x80);
    }
}
