//! Texture memory: loading it, and the colours read from it.

use super::wide::Wide;
use super::{Rdp, Tile, bits};
use crate::ram::Ram;

pub const RGBA: u32 = 0;
pub const YUV: u32 = 1;
pub const INDEXED: u32 = 2;
pub const GREY_ALPHA: u32 = 3;

impl Rdp {
    fn half(&mut self, at: u32, v: u16) {
        let at = (at as usize * 2) & 0xFFE;
        self.tmem[at..at + 2].copy_from_slice(&v.to_be_bytes());
    }

    /// Eight bytes, to where `word` (of 64 bits) is in a tile's memory. Odd
    /// lines have their halves the other way around.
    fn put(&mut self, tile: &Tile, word: u32, odd: bool, v: u64) {
        let halves = [48, 32, 16, 0].map(|k| (v >> k) as u16);
        let turn = if odd { 2 } else { 0 };
        if tile.size == 3 || tile.format == YUV {
            // Two banks: the first half of each texel in the lower one.
            let base = word * 2;
            for k in 0..2 {
                let (a, b) = (halves[2 * k], halves[2 * k + 1]);
                let (a, b) = if tile.format == YUV && tile.size != 3 {
                    (a & 0xFF00 | b >> 8, a << 8 | b & 0xFF)
                } else {
                    (a, b)
                };
                let at = ((tile.tmem * 4 + base + k as u32) ^ turn) & 0x3FF;
                self.half(at, a);
                self.half(at | 0x400, b);
            }
        } else {
            for (k, h) in halves.into_iter().enumerate() {
                self.half(((tile.tmem + word) * 4 + k as u32) ^ turn, h);
            }
        }
    }

    pub(super) fn load_block(&mut self, ram: &Ram, v: u64) {
        let n = bits(v, 24, 3) as usize;
        let [sl, tl, sh, dxt] = [44, 32, 12, 0].map(|k| bits(v, k, 12));
        self.tiles[n].low = [sl as i32, tl as i32];
        self.tiles[n].high = [sh as i32, dxt as i32];
        let tile = self.tiles[n];
        let [_, size, width, address] = self.state.source;
        let from = address + ((sl + tl * width) << size >> 1);
        let words = (((sh.wrapping_sub(sl) & 0xFFF) + 1) << size >> 1).div_ceil(8);
        for k in 0..words.min(512) {
            let odd = (k * dxt) >> 11 & 1 != 0;
            self.put(&tile, k, odd, unaligned(ram, from + 8 * k));
        }
    }

    pub(super) fn load_tile(&mut self, ram: &Ram, v: u64) {
        let n = bits(v, 24, 3) as usize;
        let [sl, tl, sh, th] = [44, 32, 12, 0].map(|k| bits(v, k, 12));
        self.tiles[n].low = [sl as i32, tl as i32];
        self.tiles[n].high = [sh as i32, th as i32];
        let tile = self.tiles[n];
        let [_, size, width, address] = self.state.source;
        let (left, top) = (sl >> 2, tl >> 2);
        if sh >> 2 < left || th >> 2 < top {
            return;
        }
        let bytes = ((sh >> 2) - left + 1) << size >> 1;
        // (In the two banks, a line's words count for half as many.)
        let split = tile.size == 3 || tile.format == YUV;
        for row in 0..=(th >> 2) - top {
            let from = address + ((left + (top + row) * width) << size >> 1);
            let line = row * tile.line * if split { 2 } else { 1 };
            for k in 0..bytes.div_ceil(8).min(512) {
                self.put(&tile, line + k, row & 1 != 0, unaligned(ram, from + 8 * k));
            }
        }
    }

    pub(super) fn load_palette(&mut self, ram: &Ram, v: u64) {
        let n = bits(v, 24, 3) as usize;
        let [sl, tl, sh, th] = [44, 32, 12, 0].map(|k| bits(v, k, 12));
        self.tiles[n].low = [sl as i32, tl as i32];
        self.tiles[n].high = [sh as i32, th as i32];
        let [_, size, width, address] = self.state.source;
        let from = address + (((sl >> 2) + (tl >> 2) * width) << size >> 1);
        let count = (sh >> 2).wrapping_sub(sl >> 2) & 0x3FF;
        for k in 0..=count.min(255) {
            let c = ram.read16((from + 2 * k) as usize);
            for copy in 0..4 {
                self.half((self.tiles[n].tmem + k) * 4 + copy, c);
            }
        }
    }
}

fn unaligned(ram: &Ram, at: u32) -> u64 {
    let at = at as usize;
    if at & 7 == 0 {
        return ram.read64(at);
    }
    (0..8).fold(0, |v, k| v << 8 | u64::from(ram.read8(at + k)))
}

/// A texel's colours: 8 bits each, or 9 signed for YUV's.
pub type Texel = [i32; 4];

pub struct Sampler<'a> {
    pub tmem: &'a [u8],
    pub palette: bool,
    /// Palettes of grey and alpha.
    pub grey: bool,
}

fn rgba16(c: u32) -> Texel {
    let five = |v: u32| (v << 3 & 0xF8 | v >> 2 & 7) as i32;
    [
        five(c >> 11),
        five(c >> 6),
        five(c >> 1),
        if c & 1 != 0 { 0xFF } else { 0 },
    ]
}

fn grey16(c: u32) -> Texel {
    let i = (c >> 8) as i32;
    [i, i, i, (c & 0xFF) as i32]
}

impl Sampler<'_> {
    fn byte(&self, at: u32) -> u32 {
        self.tmem[at as usize & 0xFFF].into()
    }

    fn half(&self, at: u32) -> u32 {
        let at = (at as usize * 2) & 0xFFE;
        u32::from(self.tmem[at]) << 8 | u32::from(self.tmem[at + 1])
    }

    /// The raw texel, for copying.
    pub fn raw(&self, tile: &Tile, s: i32, t: i32) -> u32 {
        let (s, odd) = (s as u32, t as u32 & 1);
        let base = (tile.line * t as u32 + tile.tmem) & 0x1FF;
        let limit = if self.palette { 0x7FF } else { 0xFFF };
        match tile.size {
            0 => {
                let b = self.byte(((base * 8 + (s >> 1)) ^ (odd * 4)) & limit);
                if s & 1 != 0 { b & 15 } else { b >> 4 }
            }
            1 => self.byte(((base * 8 + s) ^ (odd * 4)) & limit),
            _ => self.half(((base * 4 + s) ^ (odd * 2)) & limit >> 1),
        }
    }

    pub fn looked_up(&self, index: u32) -> u32 {
        self.half(0x400 + (index & 0xFF) * 4)
    }

    /// Eight texels, each in one number: red, green, blue, alpha. (Not
    /// YUV's.)
    pub fn many(&self, tile: &Tile, s: &Wide, t: &Wide) -> Wide {
        match tile.size {
            0 => self.many_of::<0>(tile, s, t),
            1 => self.many_of::<1>(tile, s, t),
            2 => self.many_of::<2>(tile, s, t),
            _ => self.many_of::<3>(tile, s, t),
        }
    }

    fn many_of<const SIZE: u32>(&self, tile: &Tile, s: &Wide, t: &Wide) -> Wide {
        let limit = if self.palette { 0x7FF } else { 0xFFF };
        let bases = (*t * tile.line as i32 + tile.tmem as i32) & 0x1FF;
        let (by_texel, turn) = [(4, 4), (3, 4), (2, 2), (2, 2)][SIZE as usize];
        let odd = (*t & 1) * turn;
        // Where each is: in bytes, or halves.
        let at = match SIZE {
            0 => (bases.left(3) + s.right(1)) ^ odd,
            _ => (bases.left(by_texel) + *s) ^ odd,
        };
        let tmem: &[u8; 4096] = self.tmem.first_chunk().expect("4 KB");
        let half = |at: i32| {
            let at = (at as usize * 2) & 0xFFE;
            u32::from(tmem[at]) << 8 | u32::from(tmem[at + 1])
        };
        let raw = Wide(std::array::from_fn(|k| match SIZE {
            0 => {
                let b = tmem[(at.0[k] & limit) as usize & 0xFFF];
                i32::from(if s.0[k] & 1 != 0 { b & 15 } else { b >> 4 })
            }
            1 => i32::from(tmem[(at.0[k] & limit) as usize & 0xFFF]),
            2 => half(at.0[k] & limit >> 1) as i32,
            _ => {
                let at = at.0[k] & 0x3FF;
                if self.palette {
                    half(at) as i32
                } else {
                    (half(at) << 16 | half(at | 0x400)) as i32
                }
            }
        }));
        let grey = |i: Wide| i * 0x0101_0100;
        let rgba = |c: Wide| {
            let five = |v: Wide| (v & 0x1F).left(3) | (v & 0x1F).right(2);
            let alpha = -(c & 1) & 0xFF;
            five(c.right(11)).left(24) | five(c.right(6)).left(16) | five(c.right(1)).left(8) | alpha
        };
        if self.palette {
            let index = match SIZE {
                0 => raw | (tile.palette << 4) as i32,
                1 => raw,
                _ => raw.right(8),
            };
            let c = index.map(|i| half(0x400 + (i & 0xFF) * 4) as i32);
            return if self.grey {
                grey(c.right(8)) | c & 0xFF
            } else {
                rgba(c)
            };
        }
        match (SIZE, tile.format) {
            (0, INDEXED) => (raw | (tile.palette << 4) as i32) * 0x0101_0101,
            (0, GREY_ALPHA) => {
                let i = raw & 14;
                grey(i.left(4) | i.left(1) | i.right(2)) | -(raw & 1) & 0xFF
            }
            (0, _) => raw * 0x1111_1111,
            (1, GREY_ALPHA) => grey(raw.right(4) * 0x11) | ((raw & 15) * 0x11),
            (1, _) => raw * 0x0101_0101,
            (2, RGBA) => rgba(raw),
            (2, GREY_ALPHA) => grey(raw.right(8)) | raw & 0xFF,
            (2, _) => raw * 0x1_0001,
            _ => raw,
        }
    }

    pub fn fetch(&self, tile: &Tile, s: i32, t: i32) -> Texel {
        if self.palette {
            let raw = self.raw(tile, s, t);
            let c = self.looked_up(match tile.size {
                0 => tile.palette << 4 | raw,
                1 => raw,
                _ => raw >> 8,
            });
            return if self.grey { grey16(c) } else { rgba16(c) };
        }
        let all = |v: u32| [v as i32; 4];
        match (tile.size, tile.format) {
            (_, YUV) if tile.size >= 2 => {
                let base = (tile.line * t as u32 + tile.tmem) & 0x1FF;
                let at = base * 8 + s as u32;
                let uv = self.half(((at >> 1) ^ ((t as u32 & 1) * 2)) & 0x3FF);
                let y = self.byte(at & 0x7FF ^ ((t as u32 & 1) * 4) | 0x800) as i32;
                [(uv >> 8) as i32 - 0x80, (uv & 0xFF) as i32 - 0x80, y, y]
            }
            (0, INDEXED) => all(tile.palette << 4 | self.raw(tile, s, t)),
            (0, GREY_ALPHA) => {
                let p = self.raw(tile, s, t);
                let i = p & 14;
                let i = (i << 4 | i << 1 | i >> 2) as i32;
                [i, i, i, if p & 1 != 0 { 0xFF } else { 0 }]
            }
            (0, _) => all(self.raw(tile, s, t) * 0x11),
            (1, GREY_ALPHA) => {
                let p = self.raw(tile, s, t);
                let (i, a) = ((p >> 4) as i32 * 0x11, (p & 15) as i32 * 0x11);
                [i, i, i, a]
            }
            (1, _) => all(self.raw(tile, s, t)),
            (2, RGBA) => rgba16(self.raw(tile, s, t)),
            (2, GREY_ALPHA) => grey16(self.raw(tile, s, t)),
            (2, _) => {
                let c = self.raw(tile, s, t);
                let (high, low) = ((c >> 8) as i32, (c & 0xFF) as i32);
                [high, low, high, low]
            }
            _ => {
                let base = (tile.line * t as u32 + tile.tmem) & 0x1FF;
                let at = ((base * 4 + s as u32) ^ ((t as u32 & 1) * 2)) & 0x3FF;
                let (rg, ba) = (self.half(at), self.half(at | 0x400));
                [
                    (rg >> 8) as i32,
                    (rg & 0xFF) as i32,
                    (ba >> 8) as i32,
                    (ba & 0xFF) as i32,
                ]
            }
        }
    }
}
