//! The picture: four backgrounds, 128 sprites, windows, blending. Each line
//! is drawn as it ends, or up to where it is when something it shows
//! changes before.

use serde::{Deserialize, Serialize};

use crate::memory::Memory;
use crate::{HEIGHT, WIDTH};

/// Cycles of a line, and lines of a picture.
pub const LINE: u64 = 1232;
pub const LINES: u32 = 228;
/// When in a line the processor is told that it was drawn.
pub const HBLANK: u64 = 1007;
/// The first dot of a line goes out this many cycles into it.
const FIRST_DOT: u64 = 46;

const VRAM: usize = 0x1_8000;
const CLEAR: u16 = 0x8000;
/// Of a dot on top: a sprite's that is seen through.
const THROUGH: u32 = 1 << 24;

pub mod register {
    pub const DISPCNT: u32 = 0x00;
    pub const GREEN: u32 = 0x02;
    pub const BG0CNT: u32 = 0x08;
    pub const WININ: u32 = 0x48;
    pub const WINOUT: u32 = 0x4A;
    pub const MOSAIC: u32 = 0x4C;
    pub const BLDCNT: u32 = 0x50;
    pub const BLDALPHA: u32 = 0x52;
    pub const BLDY: u32 = 0x54;
}

/// A background that turns and grows: BG2, BG3.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Affine {
    /// PA, PB, PC, PD.
    by: [i16; 4],
    /// Where the picture starts, as written; and the line being drawn.
    from: [i32; 2],
    now: [i32; 2],
    /// `from` was written: the next line starts there.
    written: [bool; 2],
}

/// What a dot of the sprites' line has, over its colour's 15 bits.
mod sprite {
    pub const PRIORITY: u32 = 16;
    pub const NONE: u32 = 4 << PRIORITY | 0x8000;
    pub const SEEN_THROUGH: u32 = 1 << 20;
    pub const WINDOW: u32 = 1 << 21;
    pub const MOSAIC: u32 = 1 << 22;
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    pub vram: Memory<0x2_0000>,
    pub palette: Memory<0x400>,
    pub oam: Memory<0x400>,
    dispcnt: u16,
    green: u16,
    bgcnt: [u16; 4],
    offsets: [[u16; 2]; 4],
    affine: [Affine; 2],
    /// WIN0H, WIN1H, WIN0V, WIN1V.
    windows: [u16; 4],
    winin: u16,
    winout: u16,
    mosaic: u16,
    bldcnt: u16,
    bldalpha: u16,
    bldy: u16,
    /// The line going out, and how many of its dots are drawn.
    pub line: u32,
    drawn: u32,
    /// When the line started.
    pub started: u64,
    /// The backgrounds that were on as each of the last lines started: one
    /// turned on shows some lines later.
    was_on: [u8; 3],
    /// Whether the line is within each window's height.
    within: [bool; 2],
    /// The lines that the backgrounds' and the sprites' mosaic repeat, and
    /// how many times they have.
    mosaic_line: [u32; 2],
    mosaic_count: [u32; 2],
    sprites: Vec<u32>,
    /// The sprites' line: which priorities there are (bits 0 to 3), dots
    /// seen through (4), of a window (5), with mosaic (6).
    has: u8,
    #[serde(skip)]
    pub frame: Vec<u16>,
}

impl Ppu {
    pub fn new() -> Self {
        Self {
            vram: Memory::default(),
            palette: Memory::default(),
            oam: Memory::default(),
            dispcnt: 0x80,
            green: 0,
            bgcnt: [0; 4],
            offsets: [[0; 2]; 4],
            affine: Default::default(),
            windows: [0; 4],
            winin: 0,
            winout: 0,
            mosaic: 0,
            bldcnt: 0,
            bldalpha: 0,
            bldy: 0,
            line: 0,
            drawn: 0,
            started: 0,
            was_on: [0; 3],
            within: [false; 2],
            mosaic_line: [0; 2],
            mosaic_count: [0; 2],
            sprites: vec![sprite::NONE; WIDTH],
            has: 0,
            frame: vec![0x7FFF; WIDTH * HEIGHT],
        }
    }

    /// As after the console's start.
    pub fn after_boot(&mut self) {
        for a in &mut self.affine {
            a.by = [0x100, 0, 0, 0x100];
        }
    }

    /// A save state's parts are of the sizes they should be.
    pub fn is_whole(&self, now: u64) -> bool {
        self.sprites.len() == WIDTH
            && self.sprites.iter().all(|s| s >> sprite::PRIORITY & 7 <= 4)
            && self.line < LINES
            && self.drawn <= WIDTH as u32
            && self.started <= now
            && self.mosaic_line.iter().all(|l| *l < LINES)
    }

    fn mode(&self) -> u16 {
        self.dispcnt & 7
    }

    /// Where in video memory an address is, if anywhere.
    #[inline(always)]
    pub fn place(&self, at: u32) -> Option<u32> {
        let at = at & 0x1_FFFF;
        if at < VRAM as u32 {
            return Some(at);
        }
        // The last quarter shows the sprites' again; when backgrounds have
        // a part of that, not it.
        if self.mode() >= 3 && at < 0x1_C000 {
            return None;
        }
        Some(at - 0x8000)
    }

    /// Whether an address is of the sprites', where no single byte can be
    /// written.
    pub fn is_sprites(&self, at: u32) -> bool {
        at & 0x1_FFFF >= if self.mode() >= 3 { 0x1_4000 } else { 0x1_0000 }
    }

    pub fn read(&self, reg: u32) -> Option<u16> {
        Some(match reg {
            register::DISPCNT => self.dispcnt,
            register::GREEN => self.green,
            0x08..0x10 => self.bgcnt[(reg - register::BG0CNT) as usize >> 1],
            register::WININ => self.winin,
            register::WINOUT => self.winout,
            register::BLDCNT => self.bldcnt,
            register::BLDALPHA => self.bldalpha,
            _ => return None,
        })
    }

    /// Writes the bits of `mask`.
    pub fn write(&mut self, reg: u32, v: u16, mask: u16, now: u64) {
        let i = reg as usize >> 1;
        let put = |old: u16, bits: u16| old & !mask | v & mask & bits;
        // (Most are written in the blank, or with what they had.)
        if self.line < HEIGHT as u32 && self.drawn < WIDTH as u32 {
            self.draw_up_to(now);
        }
        match reg {
            register::DISPCNT => {
                let old = self.dispcnt;
                self.dispcnt = put(old, 0xFFF7) | old & 8;
                // Turned off, it is at once.
                let on = (self.dispcnt >> 8) as u8 | 0x80;
                for was in &mut self.was_on {
                    *was &= on;
                }
            }
            register::GREEN => self.green = put(self.green, 1),
            0x08..0x10 => {
                let n = i - 4;
                let bits = if n < 2 { 0xDFFF } else { 0xFFFF };
                self.bgcnt[n] = put(self.bgcnt[n], bits);
            }
            0x10..0x20 => {
                let n = i - 8;
                let offset = &mut self.offsets[n >> 1][n & 1];
                *offset = put(*offset, 0x1FF);
            }
            0x20..0x40 => {
                let a = &mut self.affine[usize::from(reg >= 0x30)];
                let n = i & 7;
                if n < 4 {
                    a.by[n] = put(a.by[n] as u16, 0xFFFF) as i16;
                } else {
                    let high = n & 1 != 0;
                    let n = (n - 4) >> 1;
                    let old = a.from[n] as u32;
                    let new = if high {
                        old & 0xFFFF | u32::from(put((old >> 16) as u16, 0xFFFF)) << 16
                    } else {
                        old & 0xFFFF_0000 | u32::from(put(old as u16, 0xFFFF))
                    };
                    // (28 bits, signed.)
                    a.from[n] = (new << 4) as i32 >> 4;
                    a.written[n] = true;
                }
            }
            0x40..0x48 => self.windows[i - 0x20] = put(self.windows[i - 0x20], 0xFFFF),
            register::WININ => self.winin = put(self.winin, 0x3F3F),
            register::WINOUT => self.winout = put(self.winout, 0x3F3F),
            register::MOSAIC => self.mosaic = put(self.mosaic, 0xFFFF),
            register::BLDCNT => self.bldcnt = put(self.bldcnt, 0x3FFF),
            register::BLDALPHA => self.bldalpha = put(self.bldalpha, 0x1F1F),
            register::BLDY => self.bldy = put(self.bldy, 0x1F),
            _ => {}
        }
    }

    /// The colours are about to change.
    #[inline(always)]
    pub fn before_colours(&mut self, now: u64) {
        if self.line < HEIGHT as u32 && self.drawn < WIDTH as u32 {
            self.draw_up_to(now);
        }
    }

    #[inline(never)]
    fn draw_up_to(&mut self, now: u64) {
        let dots = (now - self.started).saturating_sub(FIRST_DOT) / 4;
        self.draw(dots.min(WIDTH as u64) as u32);
    }

    /// The backgrounds the mode has.
    fn backgrounds(&self) -> u8 {
        match self.mode() {
            0 => 0b1111,
            1 => 0b0111,
            2 => 0b1100,
            3..=5 => 0b0100,
            _ => 0,
        }
    }

    /// A line starts.
    pub fn start_line(&mut self, line: u32, at: u64) {
        self.line = line;
        self.started = at;
        self.drawn = 0;
        for n in 0..2 {
            let v = self.windows[2 + n];
            let (top, bottom) = (u32::from(v >> 8), u32::from(v & 0xFF));
            if line == top {
                self.within[n] = true;
            }
            if line == bottom {
                self.within[n] = false;
            }
        }
        if line == 0 {
            (self.mosaic_line[0], self.mosaic_count[0]) = (0, 0);
        } else if line < HEIGHT as u32 {
            self.next_mosaic(0, line);
        }
        if line < HEIGHT as u32 {
            let on = (self.dispcnt >> 8) as u8;
            let turning = self.mode() != 0;
            for (n, a) in self.affine.iter_mut().enumerate() {
                if turning && on >> (2 + n) & 1 != 0 {
                    a.now[0] = a.now[0].wrapping_add(i32::from(a.by[1]));
                    a.now[1] = a.now[1].wrapping_add(i32::from(a.by[3]));
                }
                for n in 0..2 {
                    if line == 0 || a.written[n] {
                        a.now[n] = a.from[n];
                    }
                    a.written[n] = false;
                }
            }
        }
    }

    fn next_mosaic(&mut self, which: usize, line: u32) {
        let size = u32::from(self.mosaic >> (4 + 8 * which) & 15);
        if self.mosaic_count[which] >= size {
            (self.mosaic_line[which], self.mosaic_count[which]) = (line, 0);
        } else {
            self.mosaic_count[which] += 1;
        }
    }

    /// The line's dots are all out: the rest of it is drawn, and the sprites
    /// of the next.
    pub fn end_line(&mut self) {
        if self.line < HEIGHT as u32 {
            self.draw(WIDTH as u32);
        }
        let on = (self.dispcnt >> 8 & 15 | self.dispcnt & 0x80) as u8;
        self.was_on = [on, self.was_on[0], self.was_on[1]];
        let next = (self.line + 1) % LINES;
        if next < HEIGHT as u32 {
            if next == 0 {
                (self.mosaic_line[1], self.mosaic_count[1]) = (0, 0);
            } else {
                self.next_mosaic(1, next);
            }
            self.draw_sprites(next);
        }
    }

    fn colour(&self, i: u32) -> u16 {
        self.palette.read16(2 * i) as u16 & 0x7FFF
    }

    fn draw(&mut self, to: u32) {
        let from = self.drawn;
        if from >= to {
            return;
        }
        self.drawn = to;
        let y = self.line;
        let start = y as usize * WIDTH;
        let (from, to) = (from as usize, to as usize);
        // (The picture comes back two lines after it is let.)
        if (self.dispcnt as u8 | self.was_on[0] | self.was_on[1]) & 0x80 != 0 {
            self.frame[start + from..start + to].fill(0x7FFF);
            return;
        }
        let mut layers = [[CLEAR; WIDTH]; 4];
        let on = (self.dispcnt >> 8) as u8 & self.was_on[1] & self.backgrounds();
        for (n, layer) in layers.iter_mut().enumerate() {
            if on >> n & 1 == 0 {
                continue;
            }
            // (Mosaic repeats dots before these.)
            let size = self.mosaic_size(n);
            let from = from - from % size;
            match (self.mode(), n) {
                (0, _) | (1, 0 | 1) => self.draw_tiles(n, layer, from, to),
                (1 | 2, _) => self.draw_turned(n, layer, from, to),
                _ => self.draw_bitmap(layer, from, to),
            }
            if size > 1 {
                for x in from..to {
                    layer[x] = layer[x - x % size];
                }
            }
        }
        self.mix(&layers, on, from, to);
    }

    /// How many dots a background repeats: 1, without mosaic.
    fn mosaic_size(&self, n: usize) -> usize {
        if self.bgcnt[n] & 0x40 == 0 {
            1
        } else {
            1 + usize::from(self.mosaic & 15)
        }
    }

    /// A background of tiles.
    fn draw_tiles(&self, n: usize, out: &mut [u16; WIDTH], from: usize, to: usize) {
        let cnt = u32::from(self.bgcnt[n]);
        let [left, top] = self.offsets[n].map(u32::from);
        let line = if cnt & 0x40 != 0 {
            self.mosaic_line[0]
        } else {
            self.line
        };
        let y = top + line;
        let (tiles, map) = ((cnt >> 2 & 3) << 14, (cnt >> 8 & 31) << 11);
        let (wide, high, full) = (cnt & 0x4000 != 0, cnt & 0x8000 != 0, cnt & 0x80 != 0);
        let mut map = map + (y >> 3 & 31) * 64;
        if high && y & 0x100 != 0 {
            map += if wide { 0x1000 } else { 0x800 };
        }
        let mut x = from;
        while x < to {
            let at = left + x as u32;
            let mut entry_at = map + (at >> 3 & 31) * 2;
            if wide && at & 0x100 != 0 {
                entry_at += 0x800;
            }
            let skip = at as usize & 7;
            let count = (8 - skip).min(to - x);
            let dots = &mut out[x..x + count];
            x += count;
            // (Backgrounds do not reach the sprites' memory.)
            let entry = self.vram.read16(entry_at & 0xFFFF);
            let row = if entry & 0x800 != 0 { 7 - (y & 7) } else { y & 7 };
            let flip = entry & 0x400 != 0;
            if full {
                let at = tiles + (entry & 0x3FF) * 64 + row * 8;
                if at >= 0x1_0000 {
                    continue;
                }
                let low = self.vram.read32(at);
                let high = self.vram.read32(at + 4);
                let mut bits = u64::from(high) << 32 | u64::from(low);
                if bits == 0 {
                    continue;
                }
                if flip {
                    bits = bits.swap_bytes();
                }
                bits >>= 8 * skip;
                for dot in dots {
                    let c = bits as u32 & 0xFF;
                    if c != 0 {
                        *dot = self.colour(c);
                    }
                    bits >>= 8;
                }
            } else {
                let at = tiles + (entry & 0x3FF) * 32 + row * 4;
                if at >= 0x1_0000 {
                    continue;
                }
                let mut bits = self.vram.read32(at);
                if bits == 0 {
                    continue;
                }
                if flip {
                    bits = bits.swap_bytes();
                    bits = (bits & 0x0F0F_0F0F) << 4 | bits >> 4 & 0x0F0F_0F0F;
                }
                bits >>= 4 * skip;
                let colours = entry >> 12 << 4;
                for dot in dots {
                    let c = bits & 15;
                    if c != 0 {
                        *dot = self.colour(colours | c);
                    }
                    bits >>= 4;
                }
            }
        }
    }

    /// Where a turned background's line is, `back` lines before when mosaic
    /// repeats one.
    fn turned_from(&self, n: usize) -> (i32, i32, i32, i32) {
        let a = &self.affine[n - 2];
        let back = if self.bgcnt[n] & 0x40 != 0 {
            self.mosaic_count[0] as i32
        } else {
            0
        };
        (
            a.now[0].wrapping_sub(back.wrapping_mul(i32::from(a.by[1]))),
            a.now[1].wrapping_sub(back.wrapping_mul(i32::from(a.by[3]))),
            i32::from(a.by[0]),
            i32::from(a.by[2]),
        )
    }

    fn draw_turned(&self, n: usize, out: &mut [u16; WIDTH], from: usize, to: usize) {
        let cnt = u32::from(self.bgcnt[n]);
        let (tiles, map) = ((cnt >> 2 & 3) << 14, (cnt >> 8 & 31) << 11);
        let size = 128 << (cnt >> 14);
        let wraps = cnt & 0x2000 != 0;
        let (x, y, dx, dy) = self.turned_from(n);
        let mut x = x.wrapping_add(dx.wrapping_mul(from as i32));
        let mut y = y.wrapping_add(dy.wrapping_mul(from as i32));
        for dot in &mut out[from..to] {
            let (mut u, mut v) = (x >> 8, y >> 8);
            x = x.wrapping_add(dx);
            y = y.wrapping_add(dy);
            if wraps {
                u &= size - 1;
                v &= size - 1;
            } else if u as u32 >= size as u32 || v as u32 >= size as u32 {
                continue;
            }
            let (u, v) = (u as u32, v as u32);
            let tile = self
                .vram
                .read8((map + (v >> 3) * (size as u32 >> 3) + (u >> 3)) & 0xFFFF);
            let at = tiles + tile * 64 + (v & 7) * 8 + (u & 7);
            if at >= 0x1_0000 {
                continue;
            }
            let c = self.vram.read8(at);
            if c != 0 {
                *dot = self.colour(c);
            }
        }
    }

    /// Modes 3 to 5: a picture, by colours or from the palette.
    fn draw_bitmap(&self, out: &mut [u16; WIDTH], from: usize, to: usize) {
        let mode = self.mode();
        let (wide, high) = if mode == 5 { (160, 128) } else { (240, 160) };
        let page = if mode != 3 && self.dispcnt & 0x10 != 0 {
            0xA000
        } else {
            0
        };
        let (x, y, dx, dy) = self.turned_from(2);
        let mut x = x.wrapping_add(dx.wrapping_mul(from as i32));
        let mut y = y.wrapping_add(dy.wrapping_mul(from as i32));
        for dot in &mut out[from..to] {
            let (u, v) = ((x >> 8) as u32, (y >> 8) as u32);
            x = x.wrapping_add(dx);
            y = y.wrapping_add(dy);
            if u >= wide || v >= high {
                continue;
            }
            let i = v * wide + u;
            if mode == 4 {
                let c = self.vram.read8(page + i);
                if c != 0 {
                    *dot = self.colour(c);
                }
            } else {
                *dot = self.vram.read16(page + 2 * i) as u16 & 0x7FFF;
            }
        }
    }

    fn draw_sprites(&mut self, line: u32) {
        self.has = 0;
        self.sprites.fill(sprite::NONE);
        if self.dispcnt & 0x1000 == 0 {
            return;
        }
        // What can be read from memory in the time there is.
        let mut cycles: i32 = if self.dispcnt & 0x20 != 0 { 954 } else { 1210 };
        for n in 0..128 {
            let first = self.oam.read32(8 * n);
            let turned = first & 0x100 != 0;
            if !turned && first & 0x200 != 0 {
                continue;
            }
            let (shape, kind) = (first >> 14 & 3, first >> 10 & 3);
            let (wide, high) = match (shape, first >> 30) {
                (0, size) => (8 << size, 8 << size),
                (1, size) => [(16, 8), (32, 8), (32, 16), (64, 32)][size as usize],
                (2, size) => [(8, 16), (8, 32), (16, 32), (32, 64)][size as usize],
                _ => continue,
            };
            let double = turned && first & 0x200 != 0;
            let (shown_wide, shown_high) = if double { (2 * wide, 2 * high) } else { (wide, high) };
            let top = first & 0xFF;
            // (256 lines around; one of 128 that starts late is not at the
            // top as well, if it ends within.)
            let mut row = line.wrapping_sub(top) & 0xFF;
            if row >= shown_high {
                continue;
            }
            cycles -= if turned {
                10 + 2 * shown_wide as i32
            } else {
                wide as i32
            };
            if cycles < 0 {
                break;
            }
            let left = (first >> 16 & 0x1FF) as i32;
            let left = if left >= 240 { left - 512 } else { left };
            if left + shown_wide as i32 <= 0 {
                continue;
            }
            let mosaic = first & 0x1000 != 0;
            if mosaic {
                // The line repeated may be before the sprite's first.
                row = row.saturating_sub(line - self.mosaic_line[1]);
            }
            let third = self.oam.read16(8 * n + 4);
            let tile = third & 0x3FF;
            // The pictures' modes have half of the sprites' memory.
            if self.mode() >= 3 && tile < 512 {
                continue;
            }
            let full = first & 0x2000 != 0;
            let bytes = if full { 64 } else { 32 };
            // From a row of tiles to the next.
            let pitch = if self.dispcnt & 0x40 != 0 {
                wide / 8 * bytes
            } else {
                1024
            };
            let tile = if full && self.dispcnt & 0x40 == 0 {
                tile & !1
            } else {
                tile
            } * 32;
            let colours = 256 + if full { 0 } else { third >> 12 << 4 };
            let priority = third >> 10 & 3;
            let mut set = priority << sprite::PRIORITY;
            if mosaic {
                set |= sprite::MOSAIC;
                self.has |= 0x40;
            }
            if kind == 1 {
                set |= sprite::SEEN_THROUGH;
            }
            let mut put = |line: &mut [u32], x: usize, c: u32| {
                let dot = &mut line[x];
                if kind == 2 {
                    if c != 0 {
                        *dot |= sprite::WINDOW;
                        self.has |= 0x20;
                    }
                    return;
                }
                // (A clear dot of a sprite in front gives what is there its
                // priority: sprites are told apart by their number first.)
                if priority < *dot >> sprite::PRIORITY & 7 || *dot & 0x8000 != 0 {
                    let window = *dot & sprite::WINDOW;
                    if c != 0 {
                        *dot = set | window | self.palette.read16(2 * (colours + c)) & 0x7FFF;
                    } else {
                        let keep = *dot & (0xFFFF | sprite::SEEN_THROUGH);
                        *dot = set & !sprite::SEEN_THROUGH | window | keep;
                    }
                    self.has |= 1 << priority | if kind == 1 { 0x10 } else { 0 };
                }
            };
            let vram = &self.vram;
            let read = |u: u32, v: u32| {
                let at = tile + (v >> 3) * pitch + (u >> 3) * bytes;
                if full {
                    vram.read8(0x1_0000 + ((at + (v & 7) * 8 + (u & 7)) & 0x7FFF))
                } else {
                    vram.read8(0x1_0000 + ((at + (v & 7) * 4 + (u >> 1 & 3)) & 0x7FFF)) >> (4 * (u & 1)) & 15
                }
            };
            let start = (-left).max(0) as u32;
            let end = (WIDTH as i32 - left).min(shown_wide as i32).max(0) as u32;
            if turned {
                let at = (first >> 25 & 31) * 32 + 6;
                let [a, b, c, d] = [0, 8, 16, 24].map(|k| self.oam.read16(at + k) as i16 as i32);
                let (half_wide, half_high) = (shown_wide as i32 / 2, shown_high as i32 / 2);
                let (dx, dy) = (start as i32 - half_wide, row as i32 - half_high);
                let mut u = a * dx + b * dy + ((wide as i32) << 7);
                let mut v = c * dx + d * dy + ((high as i32) << 7);
                for x in start..end {
                    let (s, t) = ((u >> 8) as u32, (v >> 8) as u32);
                    if s < wide && t < high {
                        put(&mut self.sprites, (left + x as i32) as usize, read(s, t));
                    }
                    u += a;
                    v += c;
                }
            } else {
                let v = if first >> 29 & 1 != 0 { high - 1 - row } else { row };
                let flip = first >> 28 & 1 != 0;
                for x in start..end {
                    let u = if flip { wide - 1 - x } else { x };
                    put(&mut self.sprites, (left + x as i32) as usize, read(u, v));
                }
            }
        }
    }

    /// What may be seen at each dot, by the windows: the backgrounds (bits 0
    /// to 3), the sprites (4), the effects (5).
    fn windowed(&self, from: usize, to: usize) -> [u8; WIDTH] {
        let mut seen = [self.winout as u8 & 0x3F; WIDTH];
        if self.dispcnt & 0x8000 != 0 && self.has & 0x20 != 0 {
            for x in from..to {
                if self.sprites[x] & sprite::WINDOW != 0 {
                    seen[x] = (self.winout >> 8) as u8 & 0x3F;
                }
            }
        }
        for n in [1, 0] {
            if self.dispcnt >> (13 + n) & 1 == 0 || !self.within[n] {
                continue;
            }
            let v = self.windows[n];
            let (left, right) = (usize::from(v >> 8), usize::from(v & 0xFF));
            let inside = (self.winin >> (8 * n)) as u8 & 0x3F;
            if left <= right {
                seen[left.min(WIDTH)..right.min(WIDTH)].fill(inside);
            } else {
                // From the left edge to where it ends, then from where it
                // starts.
                seen[..right.min(WIDTH)].fill(inside);
                seen[left.min(WIDTH)..].fill(inside);
            }
        }
        seen
    }

    /// Puts the layers over each other, and blends the two on top.
    fn mix(&mut self, layers: &[[u16; WIDTH]; 4], on: u8, from: usize, to: usize) {
        let windows = self.dispcnt & 0xE000 != 0;
        let seen = if windows {
            self.windowed(from, to)
        } else {
            [0x3F; WIDTH]
        };
        let sprites_on = self.dispcnt & 0x1000 != 0 && self.has & 15 != 0;
        let effect = self.bldcnt >> 6 & 3;
        let through = sprites_on && self.has & 0x10 != 0;
        let blends = effect != 0 || through;

        // The dots on top and the next below: the colour, and the layer's bit
        // at 16 (the last is the backdrop).
        let back = u32::from(self.colour(0)) | 0x20 << 16;
        let mut top = [back; WIDTH];
        let mut under = [back; WIDTH];
        let sprites = &self.sprites;
        let size = 1 + usize::from(self.mosaic >> 8 & 15);
        let blocks = self.has & 0x40 != 0 && size > 1;
        for priority in (0..4u16).rev() {
            for n in (0..4).rev() {
                if on >> n & 1 == 0 || self.bgcnt[n] & 3 != priority {
                    continue;
                }
                let bit = 1 << n;
                let layer = &layers[n][from..to];
                let (top, under) = (&mut top[from..to], &mut under[from..to]);
                if windows {
                    for (((t, u), c), s) in top.iter_mut().zip(under).zip(layer).zip(&seen[from..to]) {
                        if c & CLEAR == 0 && s & bit != 0 {
                            *u = *t;
                            *t = u32::from(*c) | u32::from(bit) << 16;
                        }
                    }
                } else if blends {
                    for ((t, u), c) in top.iter_mut().zip(under).zip(layer) {
                        let keep = c & CLEAR != 0;
                        *u = if keep { *u } else { *t };
                        *t = if keep { *t } else { u32::from(*c) | u32::from(bit) << 16 };
                    }
                } else {
                    for (t, c) in top.iter_mut().zip(layer) {
                        *t = if c & CLEAR != 0 { *t } else { u32::from(*c) };
                    }
                }
            }
            if sprites_on && self.has >> priority & 1 != 0 {
                for x in from..to {
                    let mut dot = sprites[x];
                    if blocks && dot & sprite::MOSAIC != 0 {
                        dot = sprites[x - x % size];
                    }
                    if dot >> sprite::PRIORITY & 7 == u32::from(priority) && dot & 0x8000 == 0 && seen[x] & 0x10 != 0 {
                        under[x] = top[x];
                        top[x] = dot & 0x7FFF | 0x10 << 16 | if dot & sprite::SEEN_THROUGH != 0 { THROUGH } else { 0 };
                    }
                }
            }
        }

        let out = &mut self.frame[self.line as usize * WIDTH..][from..to];
        if !blends {
            for (o, t) in out.iter_mut().zip(&top[from..to]) {
                *o = *t as u16 & 0x7FFF;
            }
        } else {
            let (first, second) = (
                u32::from(self.bldcnt & 0x3F) << 16,
                u32::from(self.bldcnt >> 8 & 0x3F) << 16,
            );
            let a = u32::from(self.bldalpha & 31).min(16);
            let b = u32::from(self.bldalpha >> 8 & 31).min(16);
            let y = u32::from(self.bldy & 31).min(16);
            for (((o, t), u), s) in out
                .iter_mut()
                .zip(&top[from..to])
                .zip(&under[from..to])
                .zip(&seen[from..to])
            {
                let (t, u) = (*t, *u);
                *o = if t & THROUGH != 0 && u & second != 0 {
                    blend(t, u, a, b)
                } else if s & 0x20 == 0 || t & first == 0 {
                    t as u16 & 0x7FFF
                } else {
                    match effect {
                        1 if u & second != 0 => blend(t, u, a, b),
                        2 => blend(t, 0x7FFF, 16 - y, y),
                        3 => darken(t, y),
                        _ => t as u16 & 0x7FFF,
                    }
                };
            }
        }
        if self.green != 0 {
            // Each pair of dots has its greens exchanged (undocumented).
            let (from, to) = (from.next_multiple_of(2), to & !1);
            let line = &mut self.frame[self.line as usize * WIDTH..][from..to.max(from)];
            for pair in line.as_chunks_mut::<2>().0 {
                let [l, r] = *pair;
                *pair = [l & !0x3E0 | r & 0x3E0, r & !0x3E0 | l & 0x3E0];
            }
        }
    }
}

/// Sixteenths of two colours.
fn blend(t: u32, u: u32, a: u32, b: u32) -> u16 {
    // Each colour with room above it.
    let spread = |c: u32| (c | c << 16) & 0x03E0_7C1F;
    let (t, u) = (spread(t & 0x7FFF), spread(u & 0x7FFF));
    let channel = |shift: u32| {
        let v = ((t >> shift & 31) * a + (u >> shift & 31) * b) >> 4;
        v.min(31)
    };
    (channel(0) | channel(21) << 5 | channel(10) << 10) as u16
}

fn darken(t: u32, y: u32) -> u16 {
    let channel = |shift: u32| {
        let v = t >> shift & 31;
        (v - ((v * y) >> 4)) << shift
    };
    (channel(0) | channel(5) | channel(10)) as u16
}
