//! The colours the console's video signal stands for: computed as a
//! television would from its levels, in whole numbers so that they are the
//! same everywhere.

use std::sync::OnceLock;

/// The signal's levels, in millivolts: the lower and upper of its two in
/// each of the four rows, as they are and with emphasis.
const LOW: [[i32; 4]; 2] = [[228, 312, 552, 880], [192, 256, 448, 712]];
const HIGH: [[i32; 4]; 2] = [[616, 840, 1100, 1100], [500, 676, 896, 896]];
const BLACK: i32 = 312;
const WHITE: i32 = 1100;

/// The sine of each twelfth of a turn, from a hue that suits most games, in
/// 1/4096ths.
const SINES: [i32; 12] = [0, 2048, 3547, 4096, 3547, 2048, 0, -2048, -3547, -4096, -3547, -2048];

fn colour(value: usize, emphasis: usize) -> [u8; 3] {
    let (hue, row) = (value & 15, value >> 4 & 3);
    // (The last two columns are black.)
    let row = if hue >= 14 { 1 } else { row };
    let (mut y, mut i, mut q) = (0, 0, 0);
    for phase in 0..12 {
        let within = |hue: usize| (hue + phase) % 12 < 6;
        let up = match hue {
            0 => true,
            1..=12 => within(hue + 8),
            _ => false,
        };
        let dim = hue < 14
            && (emphasis & 1 != 0 && within(0) || emphasis & 2 != 0 && within(4) || emphasis & 4 != 0 && within(8));
        let level = if up { HIGH } else { LOW }[usize::from(dim)][row] - BLACK;
        y += level;
        i += level * SINES[(phase + 3) % 12];
        q += level * SINES[phase];
    }
    (y, i, q) = (y * 2048, i, q);
    // Everything is now 12 × 2048 times too large (the colour's two parts
    // are twice what their mean is).
    let full = i64::from(WHITE - BLACK) * 12 * 2048;
    let part = |a: i64, b: i64| {
        let v = i64::from(y) * 1000 + i64::from(i) * a / 2 + i64::from(q) * b / 2;
        (v * 255 / (full * 1000)).clamp(0, 255) as u8
    };
    [part(956, 621), part(-272, -647), part(-1107, 1704)]
}

/// By colour, and emphasis from bit 6 on.
pub fn colours() -> &'static [[u8; 3]; 512] {
    static ALL: OnceLock<Box<[[u8; 3]; 512]>> = OnceLock::new();
    ALL.get_or_init(|| Box::new(std::array::from_fn(|i| colour(i & 0x3F, i >> 6))))
}
