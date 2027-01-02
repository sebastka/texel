//! Cards with dot codes, as the e-Reader sees them: from files of their
//! bytes, or from a picture of the strip (a `.pgm`: greys of 8 bits).

use serde::{Deserialize, Serialize};

use crate::memory::bytes;

/// A block's bytes, and how many blocks a strip has: a short, a long one.
const BLOCK: usize = 104;
const BLOCKS: [usize; 2] = [18, 28];
/// The fragments of each: 48 bytes, and 16 that mend them.
const FRAGMENTS: [usize; 2] = [28, 44];
const FRAGMENT: usize = 48;
const MENDING: usize = 16;
/// A block's dots from one column of its address to the next, and a strip's
/// from top to bottom.
const ACROSS: usize = 35;
const DOWN: usize = 40;
/// The reader's pixels in 1000 dots: 1000 an inch, of 342.39 dots.
const SCALE: usize = 2921;

/// A strip in the reader's pixels: dark ones are 1.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Card {
    pub width: u16,
    pub height: u16,
    #[serde(with = "bytes")]
    dark: Vec<u8>,
}

impl Card {
    fn drawn(width: usize, height: usize, is_dark: impl Fn(usize, usize) -> bool) -> Self {
        let mut dark = vec![0; (width * height).div_ceil(8)];
        for i in (0..width * height).filter(|i| is_dark(i % width, i / width)) {
            dark[i / 8] |= 1 << (i % 8);
        }
        Self {
            width: width as u16,
            height: height as u16,
            dark,
        }
    }

    pub fn is_dark(&self, x: i32, y: i32) -> bool {
        let inside = (0..i32::from(self.width)).contains(&x) && (0..i32::from(self.height)).contains(&y);
        let i = y.max(0) as usize * usize::from(self.width) + x.max(0) as usize;
        inside && self.dark[i / 8] >> (i % 8) & 1 != 0
    }

    pub fn is_whole(&self) -> bool {
        self.dark.len() == (usize::from(self.width) * usize::from(self.height)).div_ceil(8)
    }

    /// The strips of a file: `.raw` (all bytes of their blocks), `.bin`
    /// (their data alone), or a picture of one.
    pub fn read(file: &[u8]) -> Option<Vec<Self>> {
        if file.starts_with(b"P5") {
            let mut words = file.get(2..file.len().min(40))?.split(u8::is_ascii_whitespace);
            let mut number = || str::from_utf8(words.find(|w| !w.is_empty())?).ok()?.parse().ok();
            let (width, height): (usize, usize) = (number()?, number()?);
            let grey = &file[file.len().checked_sub(width.checked_mul(height)?)?..];
            return Some(vec![Self::picture(width, height, grey)?]);
        }
        for (k, count) in BLOCKS.into_iter().enumerate() {
            let raw = count * BLOCK;
            let is_raw = |strip: &[u8]| strip.chunks(BLOCK).zip(header(k).chunks(2)).all(|(b, h)| b[..2] == *h);
            if !file.is_empty() && file.len().is_multiple_of(raw) && file.chunks(raw).all(is_raw) {
                return Some(file.chunks(raw).map(|s| Self::of_dots(&dots(k, s))).collect());
            }
        }
        for (k, count) in FRAGMENTS.into_iter().enumerate() {
            let data = count * FRAGMENT;
            let is_data = |strip: &[u8]| strip[..3] == [0, 0x30, 1] && strip[0x1A..0x22] == *b"NINTENDO";
            if !file.is_empty() && file.len().is_multiple_of(data) && file.chunks(data).all(is_data) {
                return Some(
                    file.chunks(data)
                        .map(|s| Self::of_dots(&dots(k, &blocks(k, s))))
                        .collect(),
                );
            }
        }
        None
    }

    fn of_dots(rows: &[Vec<bool>]) -> Self {
        let size = |dots: usize| dots * SCALE / 1000;
        let dot = |v: usize| (v * 1000 + 500) / SCALE;
        Self::drawn(size(rows[0].len()), size(rows.len()), |x, y| rows[dot(y)][dot(x)])
    }

    /// From a picture of the strip alone, its rows from the top, 0 black:
    /// any size, upright, the card's edge below it.
    fn picture(width: usize, height: usize, grey: &[u8]) -> Option<Self> {
        if width == 0 || grey.len() != width.checked_mul(height)? {
            return None;
        }
        // Between its darkest and its lightest, but for a few.
        let mut many = [0usize; 256];
        grey.iter().for_each(|&v| many[usize::from(v)] += 1);
        let few = grey.len() / 50;
        let past = |turned: bool| {
            let mut sum = 0;
            (0..256).map(|v| if turned { 255 - v } else { v }).find(|&v| {
                sum += many[v];
                sum > few
            })
        };
        let (black, white) = (past(false)?, past(true)?);
        if white < black + 32 {
            return None;
        }
        let middle = (black + white) / 2;
        let is_dark = |x: usize, y: usize| usize::from(grey[y * width + x]) < middle;
        // Where its marks begin and end.
        let row = |&y: &usize| (0..width).filter(|&x| is_dark(x, y)).count() * 50 > width;
        let column = |&x: &usize| (0..height).filter(|&y| is_dark(x, y)).count() * 20 > height;
        let (top, bottom) = ((0..height).find(row)?, (0..height).rev().find(row)?);
        let (left, right) = ((0..width).find(column)?, (0..width).rev().find(column)?);
        let (across, down) = (right + 1 - left, bottom + 1 - top);
        // (A strip is some 16 or 25 times as long as it is high.)
        if down < DOWN * 3 / 4 || across < 10 * down {
            return None;
        }
        let high = DOWN * SCALE / 1000;
        let wide = across * DOWN * SCALE / (1000 * down);
        if wide > 4000 {
            return None;
        }
        Some(Self::drawn(wide, high, |x, y| {
            is_dark(
                left + (2 * x + 1) * across / (2 * wide),
                top + (2 * y + 1) * down / (2 * high),
            )
        }))
    }
}

/// What the first two bytes of a strip's blocks say, one after the other.
fn header(k: usize) -> [u8; 24] {
    let mut all = [0; 24];
    all[..8].copy_from_slice(&[0, 2 + k as u8, 0, [1, 25][k], 0x40, 0x10, 0, FRAGMENTS[k] as u8]);
    let (said, mending) = all.split_at_mut(8);
    mending.copy_from_slice(&mend(said));
    all
}

/// Reed and Solomon's code of these, which the reader mends them with.
fn mend(data: &[u8]) -> [u8; MENDING] {
    let (mut power, mut log) = ([0u8; 255], [0u8; 256]);
    let mut x = 1u32;
    for (i, p) in power.iter_mut().enumerate() {
        *p = x as u8;
        log[x as usize] = i as u8;
        x *= 2;
        if x >= 0x100 {
            x ^= 0x187;
        }
    }
    let times = |a: u8, b: u8| {
        if a == 0 || b == 0 {
            return 0;
        }
        power[(usize::from(log[usize::from(a)]) + usize::from(log[usize::from(b)])) % 255]
    };
    // (x + power 120) and so on, the lowest first.
    let mut by = [0u8; MENDING + 1];
    by[0] = 1;
    for i in 0..MENDING {
        let root = power[(0x78 + i) % 255];
        for j in (0..=i + 1).rev() {
            by[j] = times(by[j], root) ^ if j > 0 { by[j - 1] } else { 0 };
        }
    }
    let mut rest = [0u8; MENDING];
    for &d in data {
        let first = d ^ rest[MENDING - 1];
        for j in (0..MENDING).rev() {
            rest[j] = times(first, by[j]) ^ if j > 0 { rest[j - 1] } else { 0 };
        }
    }
    rest.reverse();
    rest.map(|v| !v)
}

/// A strip's blocks, of its data.
fn blocks(k: usize, data: &[u8]) -> Vec<u8> {
    let step = FRAGMENTS[k];
    let mut all = vec![0; BLOCKS[k] * BLOCK];
    for (block, said) in all.chunks_mut(BLOCK).zip(header(k).chunks(2).cycle()) {
        block[..2].copy_from_slice(said);
    }
    for (i, fragment) in data.chunks(FRAGMENT).enumerate() {
        for (j, v) in fragment.iter().chain(&mend(fragment)).enumerate() {
            let at = i + j * step;
            all[at / (BLOCK - 2) * BLOCK + 2 + at % (BLOCK - 2)] = *v;
        }
    }
    all
}

/// The address printed after the `n`th block.
fn address(n: u32) -> u16 {
    let mut v = 0x3FFu32;
    for i in 1..=n {
        v ^= i.isolate_lowest_one() * 0x769;
        for (every, by) in [(8, 0x769), (16, 0x769 * 2), (32, (0x769 * 4) ^ 0x769)] {
            if i % every == 0 {
                v ^= by;
            }
        }
    }
    v as u16
}

/// All the dots of a strip, by rows.
fn dots(k: usize, blocks: &[u8]) -> Vec<Vec<bool>> {
    const FIVE: [u8; 16] = [0, 1, 2, 0x12, 4, 5, 6, 0x16, 8, 9, 10, 0x14, 12, 13, 0x11, 0x10];
    /// Left of the first address: half a mark.
    const SIDE: usize = 2;
    let count = BLOCKS[k];
    let mut all = vec![vec![false; 2 * SIDE + 1 + count * ACROSS]; DOWN];
    for n in 0..=count {
        let middle = SIDE + n * ACROSS;
        // The marks above and below.
        for (y, half) in [1, 2, 2, 2, 1].into_iter().enumerate() {
            for x in middle - half..=middle + half {
                (all[y][x], all[DOWN - 5 + y][x]) = (true, true);
            }
        }
        all[7][middle] = true;
        let first = [1, 25][k];
        let v = address(first + n as u32);
        for bit in 0..16 {
            all[16 + bit][middle] = v >> (15 - bit) & 1 != 0;
        }
    }
    for (n, block) in blocks.chunks(BLOCK).enumerate() {
        let left = SIDE + n * ACROSS;
        // (Small marks, in two rows.)
        for y in [2, DOWN - 3] {
            for i in 0..6 {
                (all[y][left + 6 + 2 * i], all[y][left + 19 + 2 * i]) = (true, true);
            }
        }
        // Three short lines, 26 long ones, three short ones.
        let places = (0..32).flat_map(|line| {
            let (from, dots) = if (3..29).contains(&line) { (1, 34) } else { (5, 26) };
            (from..from + dots).map(move |x| (4 + line, left + x))
        });
        let bits = block.iter().flat_map(|v| {
            let ten = u16::from(FIVE[usize::from(v >> 4)]) << 5 | u16::from(FIVE[usize::from(v & 15)]);
            (0..10).rev().map(move |bit| ten >> bit & 1 != 0)
        });
        for ((y, x), bit) in places.zip(bits) {
            all[y][x] = bit;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the strips that were printed have them.
    #[test]
    fn printed() {
        let short = [
            0x10, 0x6F, 0x40, 0xDA, 0x39, 0x25, 0x8E, 0xE0, 0x7B, 0xB5, 0x98, 0xB6, 0x5B, 0xCF, 0x7F, 0x72,
        ];
        assert_eq!(header(0)[8..], short);
        let long = [
            0x0E, 0x88, 0xED, 0x82, 0x50, 0x67, 0xFB, 0xD1, 0x43, 0xEE, 0x03, 0xC6, 0xC6, 0x2B, 0x2C, 0x93,
        ];
        assert_eq!(header(1)[8..], long);
    }

    fn data(k: usize) -> Vec<u8> {
        let mut data: Vec<u8> = (0..FRAGMENTS[k] * FRAGMENT).map(|i| (i * i / 7) as u8).collect();
        data[..3].copy_from_slice(&[0, 0x30, 1]);
        data[0x1A..0x22].copy_from_slice(b"NINTENDO");
        data
    }

    #[test]
    fn files() {
        let both = [data(1), data(1)].concat();
        assert_eq!(Card::read(&both).unwrap().len(), 2);
        let (bin, raw) = (Card::read(&data(0)).unwrap(), Card::read(&blocks(0, &data(0))).unwrap());
        assert_eq!(bin[0].dark, raw[0].dark);
        assert!(Card::read(b"no card").is_none() && Card::read(&[]).is_none());
        assert!(Card::read(&data(0)[1..]).is_none());
    }

    /// Scanned at 300 dots an inch or so, a little grey, with a border.
    #[test]
    fn pictures() {
        let rows = dots(0, &blocks(0, &data(0)));
        let card = Card::of_dots(&rows);
        for (size, border) in [(1, 2), (2, 0), (5, 31)] {
            let (width, height) = (rows[0].len() * size + 2 * border, rows.len() * size + 2 * border);
            let dark = |x: usize, y: usize| {
                let dot = |v: usize| v.checked_sub(border).map_or(usize::MAX, |v| v / size);
                rows.get(dot(y)).and_then(|r| r.get(dot(x))).is_some_and(|d| *d)
            };
            let grey: Vec<u8> = (0..width * height)
                .map(|i| if dark(i % width, i / width) { 40 } else { 200 } + (i % 23) as u8)
                .collect();
            let seen = Card::picture(width, height, &grey).unwrap();
            assert!(seen.width.abs_diff(card.width) < 3 && seen.height.abs_diff(card.height) < 3);
            // Each dot's middle is as it was.
            let wrong = (0..rows.len() * rows[0].len()).filter(|i| {
                let (x, y) = (i % rows[0].len(), i / rows[0].len());
                let at = |dot: usize, dots: usize, all: u16| ((2 * dot + 1) * usize::from(all) / (2 * dots)) as i32;
                seen.is_dark(at(x, rows[0].len(), seen.width), at(y, rows.len(), seen.height)) != rows[y][x]
            });
            assert_eq!(wrong.count(), 0, "at {size}");
        }
        assert!(Card::picture(100, 100, &[7; 10_000]).is_none());
        assert!(Card::picture(3, 3, &[7; 10]).is_none());
    }
}
