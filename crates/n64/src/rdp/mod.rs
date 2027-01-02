//! The RDP: draws triangles and rectangles into memory from a list of
//! commands. This one draws exactly as the chip does, in software; it is
//! the reference for what else draws (`n64-gpu`).
//!
//! It works on memory given to it and keeps the rest itself: its texture
//! memory, and the ninth bits of memory, which only it and the video
//! interface see (they hold how much of a pixel is covered, and how steep
//! depth is).

pub mod edges;
pub mod pixel;
#[cfg(test)]
mod reference;
pub mod tables;
mod texture;
mod wide;

use crate::ram::Ram;
use serde::{Deserialize, Serialize};

/// Words of each command.
pub fn length(op: u32) -> usize {
    match op {
        0x08..=0x0F => {
            4 + if op & 4 != 0 { 8 } else { 0 } + if op & 2 != 0 { 8 } else { 0 } + if op & 1 != 0 { 2 } else { 0 }
        }
        0x24 | 0x25 => 2,
        _ => 1,
    }
}

pub const fn bits(v: u64, from: u32, count: u32) -> u32 {
    (v >> from) as u32 & ((1u64 << count) - 1) as u32
}

/// `v`'s low `n` bits as a signed number.
pub const fn signed(v: i32, n: u32) -> i32 {
    v << (32 - n) >> (32 - n)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tile {
    pub format: u32,
    pub size: u32,
    /// In words of 64 bits.
    pub line: u32,
    pub tmem: u32,
    pub palette: u32,
    /// By axis (S, T): clamped, mirrored, how many bits are kept, how far
    /// it is shifted.
    pub clamp: [bool; 2],
    pub mirror: [bool; 2],
    pub mask: [u32; 2],
    pub shift: [u32; 2],
    /// Its corners, in quarters.
    pub low: [i32; 2],
    pub high: [i32; 2],
}

/// The modes set at once by one command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modes(pub u64);

pub const ONE_CYCLE: u32 = 0;
pub const TWO_CYCLE: u32 = 1;
pub const COPY: u32 = 2;
pub const FILL: u32 = 3;

impl Modes {
    pub fn bit(self, n: u32) -> bool {
        self.0 >> n & 1 != 0
    }
    pub fn two(self, n: u32) -> u32 {
        bits(self.0, n, 2)
    }
    pub fn cycle(self) -> u32 {
        self.two(52)
    }
}

/// Everything commands set, but the tiles and texture memory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub modes: Modes,
    pub combine: u64,
    /// Left, top, right, bottom in quarters; only odd or even lines.
    pub scissor: [i32; 4],
    pub field: Option<bool>,
    pub fill: u32,
    pub fog: [i32; 4],
    pub blend: [i32; 4],
    pub primitive: [i32; 4],
    pub environment: [i32; 4],
    pub least_level: i32,
    pub level_fraction: i32,
    pub primitive_z: i32,
    pub primitive_dz: i32,
    pub convert: [i32; 6],
    /// Chroma key, by colour: width, centre, scale.
    pub key: [[i32; 3]; 3],
    /// Where it draws: format, size, width, address.
    pub image: [u32; 4],
    pub z_image: u32,
    /// Where textures are loaded from, the same.
    pub source: [u32; 4],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Rdp {
    pub state: State,
    pub tiles: [Tile; 8],
    #[serde(with = "crate::big")]
    pub tmem: Box<[u8]>,
    /// Memory's ninth bits, two by halfword. (In a state, apart.)
    #[serde(skip)]
    pub hidden: Box<[u8]>,
    /// Counts what is drawn: noise goes by it.
    pub drawn: u32,
    /// A command not all there yet.
    pub waiting: Vec<u64>,
    #[serde(skip)]
    plan: pixel::Plan,
    /// Draws as `reference` does.
    #[cfg(test)]
    #[serde(skip)]
    slowly: bool,
}

fn colour(v: u64) -> [i32; 4] {
    [24, 16, 8, 0].map(|k| bits(v, k, 8) as i32)
}

impl Rdp {
    pub fn new(ram: usize) -> Self {
        Self {
            state: State::default(),
            tiles: Default::default(),
            tmem: vec![0; 4096].into(),
            hidden: vec![0; ram / 2].into(),
            drawn: 0,
            waiting: Vec::new(),
            plan: pixel::Plan::default(),
            #[cfg(test)]
            slowly: false,
        }
    }

    /// Runs commands; what is not complete waits for the rest.
    pub fn run(&mut self, ram: &mut Ram, words: &[u64]) {
        let mut all = std::mem::take(&mut self.waiting);
        all.extend_from_slice(words);
        let mut rest = &all[..];
        while let Some(first) = rest.first() {
            let n = length(bits(*first, 56, 6));
            if rest.len() < n {
                break;
            }
            let (command, after) = rest.split_at(n);
            if let Some(edges) = self.command(ram, command) {
                self.fill(ram, &edges);
            }
            rest = after;
        }
        self.waiting = rest.to_vec();
    }

    /// Does a whole command, but for what it draws, which it gives.
    pub fn command(&mut self, ram: &Ram, c: &[u64]) -> Option<edges::Edges> {
        let v = c[0];
        let s = &mut self.state;
        let tile = bits(v, 24, 3) as usize;
        match bits(v, 56, 6) {
            0x08..=0x0F => {
                return Some(edges::Edges::triangle(c, s));
            }
            0x24 | 0x25 => {
                return Some(edges::Edges::textured(c, s));
            }
            0x36 => {
                return Some(edges::Edges::rectangle(v, s));
            }
            0x2A => {
                s.key[1] = [(32 + 12, 12), (24, 8), (16, 8)].map(|(k, n)| bits(v, k, n) as i32);
                s.key[2] = [(32, 12), (8, 8), (0, 8)].map(|(k, n)| bits(v, k, n) as i32);
            }
            0x2B => s.key[0] = [(16, 12), (8, 8), (0, 8)].map(|(k, n)| bits(v, k, n) as i32),
            0x2C => {
                let k = [45, 36, 27, 18, 9, 0].map(|k| bits(v, k, 9) as i32);
                let t = |k| signed(k, 9) * 2 + 1;
                s.convert = [t(k[0]), t(k[1]), t(k[2]), t(k[3]), k[4], k[5]];
            }
            0x2D => {
                s.scissor = [44, 32, 12, 0].map(|k| bits(v, k, 12) as i32);
                s.field = (bits(v, 25, 1) != 0).then_some(bits(v, 24, 1) != 0);
            }
            0x2E => {
                s.primitive_z = (bits(v, 16, 15) << 3) as i32;
                s.primitive_dz = bits(v, 0, 16) as i32;
            }
            0x2F => s.modes = Modes(v),
            0x30 => self.load_palette(ram, v),
            0x32 => {
                self.tiles[tile].low = [bits(v, 44, 12) as i32, bits(v, 32, 12) as i32];
                self.tiles[tile].high = [bits(v, 12, 12) as i32, bits(v, 0, 12) as i32];
            }
            0x33 => self.load_block(ram, v),
            0x34 => self.load_tile(ram, v),
            0x35 => {
                let t = &mut self.tiles[tile];
                t.format = bits(v, 53, 3);
                t.size = bits(v, 51, 2);
                t.line = bits(v, 41, 9);
                t.tmem = bits(v, 32, 9);
                t.palette = bits(v, 20, 4);
                t.clamp = [bits(v, 9, 1) != 0, bits(v, 19, 1) != 0];
                t.mirror = [bits(v, 8, 1) != 0, bits(v, 18, 1) != 0];
                t.mask = [bits(v, 4, 4), bits(v, 14, 4)];
                t.shift = [bits(v, 0, 4), bits(v, 10, 4)];
            }
            0x37 => s.fill = v as u32,
            0x38 => s.fog = colour(v),
            0x39 => s.blend = colour(v),
            0x3A => {
                s.primitive = colour(v);
                s.least_level = bits(v, 40, 5) as i32;
                s.level_fraction = bits(v, 32, 8) as i32;
            }
            0x3B => s.environment = colour(v),
            0x3C => s.combine = v,
            0x3D => s.source = image(v),
            0x3E => s.z_image = bits(v, 0, 24),
            0x3F => s.image = image(v),
            _ => {}
        }
        None
    }
}

/// Where in memory a command loads a texture from, if it does (at least):
/// `source`, the image set for it.
pub fn loaded(v: u64, source: [u32; 4]) -> Option<(u32, u32)> {
    let [_, size, width, base] = source;
    let [left, top, right, bottom] = [44, 32, 12, 0].map(|k| bits(v, k, 12));
    let place = |x: u32, y: u32| base + ((x + y * width) << size >> 1);
    let (from, to) = match bits(v, 56, 6) {
        0x33 => {
            let from = place(left, top);
            (from, from + (((right.wrapping_sub(left) & 0xFFF) + 1) << size >> 1))
        }
        0x30 => {
            let from = place(left >> 2, top >> 2);
            (
                from,
                from + 2 * ((right >> 2).wrapping_sub(left >> 2) & 0x3FF).min(255) + 2,
            )
        }
        0x34 if right >> 2 >= left >> 2 && bottom >> 2 >= top >> 2 => {
            (place(left >> 2, top >> 2), place(right >> 2, bottom >> 2) + 8)
        }
        _ => return None,
    };
    Some((from, to + 8))
}

pub fn image(v: u64) -> [u32; 4] {
    [bits(v, 53, 3), bits(v, 51, 2), bits(v, 32, 10) + 1, bits(v, 0, 24)]
}

/// About how long a command takes, in the RDP's cycles, from the command
/// alone: the same for everyone, whatever draws it. `cycle` is the cycle
/// type set, which this keeps.
pub fn cost(c: &[u64], cycle: &mut u32) -> u64 {
    let v = c[0];
    let op = bits(v, 56, 6);
    let area = |pixels: u64, lines: u64, z: bool| {
        let each = match *cycle {
            ONE_CYCLE => 4 + u64::from(z) * 2,
            TWO_CYCLE => 8,
            _ => 1,
        };
        30 + lines * 6 + pixels * each / 4
    };
    match op {
        0x08..=0x0F => {
            let y = [32, 16, 0].map(|k| i64::from(signed(bits(v, k, 14) as i32, 14)).clamp(0, 1024));
            let [low, middle, high] = y;
            let x = [1, 2, 3].map(|k| (c[k] >> 32) as i32 as i64);
            let slope = [1, 2, 3].map(|k| c[k] as i32 as i64);
            // Its widest line is where the middle corner is.
            let at = (middle - high).max(0);
            let wide = ((x[2] - x[1] + (slope[2] - slope[1]) * at / 4) >> 16).abs().min(1024);
            let first = ((x[2] - x[1]) >> 16).abs().min(1024);
            let pixels = ((wide + first) * at + wide * (low - middle).max(0)) / 8;
            area(pixels as u64, ((low - high).max(0) / 4) as u64, op & 1 != 0)
        }
        0x24 | 0x25 | 0x36 => {
            let w = (i64::from(bits(v, 44, 12)) - i64::from(bits(v, 12, 12))).max(0) / 4 + 1;
            let h = (i64::from(bits(v, 32, 12)) - i64::from(bits(v, 0, 12))).max(0) / 4 + 1;
            area((w * h) as u64, h as u64, false)
        }
        0x2F => {
            *cycle = Modes(v).cycle();
            1
        }
        0x30 | 0x33 => 30 + u64::from(bits(v, 12, 12).saturating_sub(bits(v, 44, 12))) / 2,
        0x34 => {
            let w = bits(v, 12, 12).saturating_sub(bits(v, 44, 12)) / 4 + 1;
            let h = bits(v, 0, 12).saturating_sub(bits(v, 32, 12)) / 4 + 1;
            30 + u64::from(w * h) / 2
        }
        0x27 => 50,
        _ => 1,
    }
}

#[cfg(any(test, feature = "random"))]
pub mod random;
#[cfg(test)]
mod tests;
