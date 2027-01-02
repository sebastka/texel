//! The picture: two chips (PPU1 and PPU2) drawing up to four backgrounds and
//! 128 sprites onto two screens, which are then mixed.
//!
//! A line is drawn in one go near its end, or in parts when the game writes
//! to a register while it is drawn.

use serde::{Deserialize, Serialize};

use crate::Region;
use crate::bytes::Bytes;

/// Dots before the first one seen.
const LEFT: u32 = 22;
/// The widest and the tallest picture.
pub const WIDE: usize = 512;
pub const ROWS: usize = 239;

/// A bit for each of a line's 256 dots.
type Dots = [u64; 4];

/// A dot of a layer: how far in front it is (from 1 to 13), the three
/// palette bits of a direct colour, and its colour's number. 0: see-through.
/// The greatest of several is the one seen.
type Key = u16;

/// What a dot's place in front says of it: the layer it is of (`BACK`: none),
/// by the mode's table in `LAYERS`.
const SPRITE: usize = 4;
const BACK: usize = 5;

/// How far in front each layer's dots are, without and with priority; then
/// those of the sprites.
struct Order {
    layers: [[u8; 2]; 4],
    sprites: [u8; 4],
}

const fn order(layers: [[u8; 2]; 4]) -> Order {
    Order {
        layers,
        sprites: [3, 6, 9, 12],
    }
}

/// By mode, and at the end mode 1 with the third layer in front of all.
const ORDERS: [Order; 9] = [
    order([[8, 11], [7, 10], [2, 5], [1, 4]]),
    order([[8, 11], [7, 10], [2, 5], [0, 0]]),
    order([[5, 11], [2, 8], [0, 0], [0, 0]]),
    order([[5, 11], [2, 8], [0, 0], [0, 0]]),
    order([[5, 11], [2, 8], [0, 0], [0, 0]]),
    order([[5, 11], [2, 8], [0, 0], [0, 0]]),
    order([[5, 11], [0, 0], [0, 0], [0, 0]]),
    order([[5, 5], [2, 8], [0, 0], [0, 0]]),
    order([[8, 11], [7, 10], [2, 13], [0, 0]]),
];

/// Bits to a dot of each layer, by mode.
const DEPTHS: [[u8; 4]; 8] = [
    [2, 2, 2, 2],
    [4, 4, 2, 0],
    [4, 4, 0, 0],
    [8, 4, 0, 0],
    [8, 2, 0, 0],
    [4, 2, 0, 0],
    [4, 0, 0, 0],
    [0, 0, 0, 0],
];

/// A byte of a tile's plane, its eight dots a byte each (the leftmost in the
/// lowest).
const SPREAD: [u64; 256] = {
    let mut all = [0; 256];
    let mut v = 0;
    while v < 256 {
        let mut k = 0;
        while k < 8 {
            if v >> (7 - k) & 1 != 0 {
                all[v] |= 1 << (8 * k);
            }
            k += 1;
        }
        v += 1;
    }
    all
};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Layer {
    /// The map's place, in words, and whether it is two screens wide, and
    /// tall.
    map: u16,
    wide: bool,
    tall: bool,
    tiles: u16,
    /// Tiles of 16 by 16.
    large: bool,
    mosaic: bool,
    x: u16,
    y: u16,
}

/// Of a layer, the sprites, or the colours.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Window {
    /// For each window: 1 outside instead of inside, 2 used.
    first: u8,
    second: u8,
    /// Both together: or, and, xor, xnor.
    both: u8,
}

/// Two bytes written to one register.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Mode7 {
    a: i16,
    b: i16,
    c: i16,
    d: i16,
    x: u16,
    y: u16,
    h: u16,
    v: u16,
    flip_x: bool,
    flip_y: bool,
    /// Beyond its map: again (0, 1), nothing (2), its first tile (3).
    beyond: u8,
    last: u8,
}

/// What was drawn, for the screen.
#[derive(Clone)]
pub struct Frame {
    /// Each line of both fields, and whether it is 512 dots wide.
    dots: Vec<[u32; WIDE]>,
    wide: Vec<bool>,
    /// The size of the picture: dots across, and lines.
    pub size: (usize, usize),
    any_wide: bool,
    interlaced: bool,
    last_field: usize,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            dots: vec![[0xFF00_0000; WIDE]; 2 * ROWS],
            wide: vec![false; 2 * ROWS],
            size: (256, 224),
            any_wide: false,
            interlaced: false,
            last_field: 0,
        }
    }
}

impl Frame {
    /// RGBA.
    pub fn pixels(&self) -> Vec<u8> {
        let (width, height) = self.size;
        let mut out = Vec::with_capacity(4 * width * height);
        let small = width == 256;
        for y in 0..height {
            let row = if small {
                self.last_field * ROWS + y
            } else if self.interlaced {
                (y & 1) * ROWS + y / 2
            } else {
                self.last_field * ROWS + y / 2
            };
            let dots = &self.dots[row];
            if small {
                dots[..256].iter().for_each(|d| out.extend(d.to_le_bytes()));
            } else if self.wide[row] {
                dots.iter().for_each(|d| out.extend(d.to_le_bytes()));
            } else {
                for d in &dots[..256] {
                    out.extend(d.to_le_bytes());
                    out.extend(d.to_le_bytes());
                }
            }
        }
        out
    }
}

/// What a line is drawn with.
#[derive(Clone)]
struct Scratch {
    /// The sprites' dots, and whether they were found for this line.
    sprites: [Key; 256],
    found: Option<u16>,
    /// Each screen: the sub-screen's has the left halves of narrow dots.
    main: [Key; 256],
    sub: [Key; 256],
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            sprites: [0; 256],
            found: None,
            main: [0; 256],
            sub: [0; 256],
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    vram: Bytes<0x10000>,
    cgram: Vec<u16>,
    oam: Bytes<544>,

    blank: bool,
    brightness: u8,
    mode: u8,
    /// In mode 1, the third layer's priority dots before everything.
    front: bool,
    layers: [Layer; 4],
    mosaic: u8,
    /// The line the mosaic's blocks are counted from.
    mosaic_from: u16,
    m7: Mode7,
    scroll_last: u8,
    scroll_last_x: u8,

    sprite_size: u8,
    sprite_tiles: u16,
    sprite_gap: u16,
    oam_start: u16,
    oam_at: u16,
    oam_last: u8,
    /// The sprites' order starts from the one `oam_start` is at.
    turned: bool,

    vram_at: u16,
    vram_step: u16,
    vram_turn: u8,
    /// The address moves after the high byte, not the low one.
    vram_high: bool,
    vram_last: u16,

    cgram_at: u8,
    cgram_half: bool,
    cgram_last: u8,

    /// Left and right of each window.
    edges: [u8; 4],
    windows: [Window; 6],
    shown: [u8; 2],
    windowed: [u8; 2],

    /// CGWSEL, CGADSUB and the fixed colour.
    mix: u8,
    maths: u8,
    fixed: u16,

    /// SETINI's bits.
    interlace: bool,
    tall_sprites: bool,
    overscan: bool,
    narrow: bool,
    extra: bool,
    external: bool,

    /// Latched dot and line, which half is next, and whether they are.
    dot: u16,
    line_seen: u16,
    half: [bool; 2],
    latched: bool,
    /// Too many sprites, and too many of their tiles, on a line.
    over: u8,
    /// What each chip last put on the bus.
    bus: [u8; 2],

    pub field: bool,
    pub line: u16,
    region: Region,
    /// Of this frame, as it began: how many lines are seen.
    pub lines: u16,
    /// Dots of the line drawn so far.
    drawn: u16,
    /// Interlaced as the frame began.
    woven: bool,
    any_wide: bool,

    #[serde(skip)]
    pub frame: Frame,
    #[serde(skip)]
    scratch: Box<Scratch>,
}

fn set_low(v: &mut u16, low: u8) {
    *v = *v & 0xFF00 | u16::from(low);
}

fn set_high(v: &mut u16, high: u8) {
    *v = *v & 0x00FF | u16::from(high) << 8;
}

/// Of 13 bits with a sign.
fn signed13(v: u16) -> i32 {
    i32::from((v << 3) as i16 >> 3)
}

/// The dots from `from` to `to`, both in.
fn between(from: u8, to: u8) -> Dots {
    let mut dots = [0; 4];
    if from > to {
        return dots;
    }
    let (from, to) = (usize::from(from), usize::from(to));
    for (k, d) in dots.iter_mut().enumerate() {
        let (start, end) = (64 * k, 64 * k + 63);
        if from > end || to < start {
            continue;
        }
        let low = u64::MAX << (from.max(start) - start);
        let high = u64::MAX >> (end - to.min(end));
        *d = low & high;
    }
    dots
}

fn has(dots: &Dots, x: usize) -> bool {
    dots[x >> 6 & 3] >> (x & 63) & 1 != 0
}

impl Ppu {
    pub fn new(region: Region) -> Self {
        Self {
            vram: Bytes::default(),
            cgram: vec![0; 256],
            oam: Bytes::default(),
            blank: true,
            brightness: 0,
            mode: 0,
            front: false,
            layers: [Layer::default(); 4],
            mosaic: 0,
            mosaic_from: 1,
            m7: Mode7::default(),
            scroll_last: 0,
            scroll_last_x: 0,
            sprite_size: 0,
            sprite_tiles: 0,
            sprite_gap: 0x1000,
            oam_start: 0,
            oam_at: 0,
            oam_last: 0,
            turned: false,
            vram_at: 0,
            vram_step: 1,
            vram_turn: 0,
            vram_high: false,
            vram_last: 0,
            cgram_at: 0,
            cgram_half: false,
            cgram_last: 0,
            edges: [0; 4],
            windows: [Window::default(); 6],
            shown: [0; 2],
            windowed: [0; 2],
            mix: 0,
            maths: 0,
            fixed: 0,
            interlace: false,
            tall_sprites: false,
            overscan: false,
            narrow: false,
            extra: false,
            external: false,
            dot: 0,
            line_seen: 0,
            half: [false; 2],
            latched: false,
            over: 0,
            bus: [0; 2],
            field: false,
            line: 0,
            region,
            lines: 224,
            drawn: 0,
            woven: false,
            any_wide: false,
            frame: Frame::default(),
            scratch: Box::default(),
        }
    }

    /// Whether a state's sizes are what they must be.
    pub fn is_whole(&self, region: Region) -> bool {
        self.cgram.len() == 256
            && self.region == region
            && self.mode < 8
            && self.vram_turn < 4
            && self.oam_at < 0x400
            && self.brightness < 16
            && self.sprite_size < 8
            && self.drawn <= 256
            && (self.lines == 224 || self.lines == 239)
    }

    pub fn is_interlaced(&self) -> bool {
        self.interlace
    }

    /// Whether a line is one of the picture's now.
    fn in_picture(&self) -> bool {
        self.line >= 1 && self.line <= self.lines
    }

    /// The memories belong to the drawing then.
    fn busy(&self) -> bool {
        !self.blank && self.line <= self.lines
    }

    // The frame.

    /// Line 0: what holds for the whole frame.
    pub fn start_frame(&mut self) {
        self.lines = if self.overscan { 239 } else { 224 };
        self.woven = self.interlace;
        self.any_wide = false;
        self.mosaic_from = 1;
        if !self.blank {
            self.over = 0;
        }
    }

    pub fn start_line(&mut self, line: u16) {
        self.line = line;
        self.drawn = 0;
        if self.overscan && self.lines == 224 && line == 225 {
            self.lines = 239;
        }
        self.scratch.found = None;
    }

    /// The first line after the picture: it is whole.
    pub fn end_picture(&mut self) {
        if !self.blank {
            self.oam_at = self.oam_start;
        }
        let wide = self.any_wide || self.woven;
        let height = usize::from(self.lines);
        self.frame.size = if wide { (512, 2 * height) } else { (256, height) };
        self.frame.any_wide = self.any_wide;
        self.frame.interlaced = self.woven;
        self.frame.last_field = usize::from(self.field);
    }

    /// Draws the line up to where the beam is, `clock` clocks into it.
    pub fn catch_up(&mut self, clock: u32) {
        if self.in_picture() {
            self.draw_to((clock / 4).saturating_sub(LEFT).min(256) as u16);
        }
    }

    pub fn end_line(&mut self) {
        if self.in_picture() {
            self.draw_to(256);
        }
    }

    fn draw_to(&mut self, to: u16) {
        if to > self.drawn {
            let from = usize::from(std::mem::replace(&mut self.drawn, to));
            self.draw(from, usize::from(to));
        }
    }

    // Registers.

    /// What a write to 21xx would change in the line being drawn.
    pub fn is_seen(at: u8) -> bool {
        matches!(at, 0x00 | 0x01 | 0x05..=0x14 | 0x1A..=0x20 | 0x22..=0x33)
    }

    #[allow(clippy::too_many_lines)]
    pub fn write(&mut self, at: u8, v: u8) {
        let word = u16::from(v);
        match at {
            0x00 => {
                let blank = v & 0x80 != 0;
                if self.blank && !blank && self.line == self.lines + 1 {
                    self.oam_at = self.oam_start;
                }
                self.blank = blank;
                self.brightness = v & 0xF;
            }
            0x01 => {
                self.sprite_size = v >> 5;
                self.sprite_gap = (u16::from(v >> 3 & 3) + 1) << 12;
                self.sprite_tiles = u16::from(v & 7) << 13;
            }
            0x02 => {
                self.oam_start = self.oam_start & 0x200 | word << 1;
                self.oam_at = self.oam_start;
            }
            0x03 => {
                self.oam_start = self.oam_start & 0x1FE | (word & 1) << 9;
                self.turned = v & 0x80 != 0;
                self.oam_at = self.oam_start;
            }
            0x04 => self.write_oam(v),
            0x05 => {
                self.mode = v & 7;
                self.front = v & 8 != 0;
                for (k, l) in self.layers.iter_mut().enumerate() {
                    l.large = v >> (4 + k) & 1 != 0;
                }
            }
            0x06 => {
                if self.mosaic != v >> 4 {
                    self.mosaic_from = self.line.max(1);
                }
                self.mosaic = v >> 4;
                for (k, l) in self.layers.iter_mut().enumerate() {
                    l.mosaic = v >> k & 1 != 0;
                }
            }
            0x07..=0x0A => {
                let l = &mut self.layers[usize::from(at - 0x07)];
                l.map = (word & 0xFC) << 8;
                l.wide = v & 1 != 0;
                l.tall = v & 2 != 0;
            }
            0x0B | 0x0C => {
                let k = 2 * usize::from(at - 0x0B);
                self.layers[k].tiles = (word & 0xF) << 12;
                self.layers[k + 1].tiles = (word & 0xF0) << 8;
            }
            0x0D..=0x14 => {
                if at == 0x0D {
                    self.m7.h = word << 8 | u16::from(self.m7.last);
                    self.m7.last = v;
                } else if at == 0x0E {
                    self.m7.v = word << 8 | u16::from(self.m7.last);
                    self.m7.last = v;
                }
                let l = &mut self.layers[usize::from(at - 0x0D) / 2];
                if at & 1 != 0 {
                    let low = self.scroll_last & !7 | self.scroll_last_x & 7;
                    l.x = word << 8 | u16::from(low);
                    self.scroll_last_x = v;
                } else {
                    l.y = word << 8 | u16::from(self.scroll_last);
                }
                self.scroll_last = v;
            }
            0x15 => {
                self.vram_step = [1, 32, 128, 128][usize::from(v & 3)];
                self.vram_turn = v >> 2 & 3;
                self.vram_high = v & 0x80 != 0;
            }
            0x16 => {
                set_low(&mut self.vram_at, v);
                self.fetch_vram();
            }
            0x17 => {
                set_high(&mut self.vram_at, v);
                self.fetch_vram();
            }
            0x18 | 0x19 => {
                if !self.busy() {
                    let at = usize::from(self.vram_place()) << 1 | usize::from(at & 1);
                    self.vram[at] = v;
                }
                if self.vram_high == (at == 0x19) {
                    self.vram_at = self.vram_at.wrapping_add(self.vram_step);
                }
            }
            0x1A => {
                self.m7.flip_x = v & 1 != 0;
                self.m7.flip_y = v & 2 != 0;
                self.m7.beyond = v >> 6;
            }
            0x1B..=0x20 => {
                let both = word << 8 | u16::from(self.m7.last);
                self.m7.last = v;
                match at {
                    0x1B => self.m7.a = both as i16,
                    0x1C => self.m7.b = both as i16,
                    0x1D => self.m7.c = both as i16,
                    0x1E => self.m7.d = both as i16,
                    0x1F => self.m7.x = both,
                    _ => self.m7.y = both,
                }
            }
            0x21 => {
                self.cgram_at = v;
                self.cgram_half = false;
            }
            0x22 => {
                if self.cgram_half {
                    self.cgram[usize::from(self.cgram_at)] = (word & 0x7F) << 8 | u16::from(self.cgram_last);
                    self.cgram_at = self.cgram_at.wrapping_add(1);
                } else {
                    self.cgram_last = v;
                }
                self.cgram_half = !self.cgram_half;
            }
            0x23..=0x25 => {
                let k = 2 * usize::from(at - 0x23);
                for (w, v) in self.windows[k..k + 2].iter_mut().zip([v & 0xF, v >> 4]) {
                    w.first = v & 3;
                    w.second = v >> 2;
                }
            }
            0x26..=0x29 => self.edges[usize::from(at - 0x26)] = v,
            0x2A => (0..4).for_each(|k| self.windows[k].both = v >> (2 * k) & 3),
            0x2B => (0..2).for_each(|k| self.windows[4 + k].both = v >> (2 * k) & 3),
            0x2C | 0x2D => self.shown[usize::from(at - 0x2C)] = v & 0x1F,
            0x2E | 0x2F => self.windowed[usize::from(at - 0x2E)] = v & 0x1F,
            0x30 => self.mix = v,
            0x31 => self.maths = v,
            0x32 => {
                for k in 0..3 {
                    if v >> (5 + k) & 1 != 0 {
                        self.fixed = self.fixed & !(0x1F << (5 * k)) | (word & 0x1F) << (5 * k);
                    }
                }
            }
            0x33 => {
                self.interlace = v & 0x01 != 0;
                self.tall_sprites = v & 0x02 != 0;
                self.overscan = v & 0x04 != 0;
                self.narrow = v & 0x08 != 0;
                self.extra = v & 0x40 != 0;
                self.external = v & 0x80 != 0;
            }
            _ => {}
        }
    }

    /// `open`: what the bus last carried, for what answers nothing.
    pub fn read(&mut self, at: u8, open: u8) -> u8 {
        match at {
            0x04..=0x06 | 0x08..=0x0A | 0x14..=0x16 | 0x18..=0x1A | 0x24..=0x26 | 0x28..=0x2A => self.bus[0],
            0x34..=0x36 => {
                let product = i32::from(self.m7.a) * i32::from((self.m7.b >> 8) as i8);
                self.bus[0] = (product >> (8 * (at - 0x34))) as u8;
                self.bus[0]
            }
            0x38 => {
                self.bus[0] = self.oam[self.oam_place()];
                self.oam_at = (self.oam_at + 1) & 0x3FF;
                self.bus[0]
            }
            0x39 | 0x3A => {
                self.bus[0] = (self.vram_last >> (8 * (at - 0x39))) as u8;
                if self.vram_high == (at == 0x3A) {
                    self.fetch_vram();
                    self.vram_at = self.vram_at.wrapping_add(self.vram_step);
                }
                self.bus[0]
            }
            0x3B => {
                let v = self.cgram[usize::from(self.cgram_at)];
                if self.cgram_half {
                    self.bus[1] = self.bus[1] & 0x80 | (v >> 8) as u8;
                    self.cgram_at = self.cgram_at.wrapping_add(1);
                } else {
                    self.bus[1] = v as u8;
                }
                self.cgram_half = !self.cgram_half;
                self.bus[1]
            }
            0x3C | 0x3D => {
                let k = usize::from(at - 0x3C);
                let v = [self.dot, self.line_seen][k];
                self.bus[1] = if self.half[k] {
                    self.bus[1] & 0xFE | (v >> 8) as u8 & 1
                } else {
                    v as u8
                };
                self.half[k] = !self.half[k];
                self.bus[1]
            }
            0x3E => {
                self.bus[0] = self.bus[0] & 0x10 | self.over | 1;
                self.bus[0]
            }
            0x3F => {
                self.half = [false; 2];
                let pal = u8::from(self.region == Region::Pal);
                self.bus[1] =
                    self.bus[1] & 0x20 | u8::from(self.field) << 7 | u8::from(self.latched) << 6 | pal << 4 | 3;
                self.latched = false;
                self.bus[1]
            }
            _ => open,
        }
    }

    /// Notes where the beam is, for the game to read.
    pub fn latch(&mut self, clock: u32) {
        self.dot = (clock / 4).min(339) as u16;
        self.line_seen = self.line;
        self.latched = true;
    }

    /// Where the address register points, its bits turned as asked.
    fn vram_place(&self) -> u16 {
        let at = self.vram_at;
        let turned = |bits: u16| {
            let low = (1 << bits) - 1;
            at & !low | (at & low) << 3 & low | (at & low) >> (bits - 3)
        };
        match self.vram_turn {
            0 => at & 0x7FFF,
            k => turned(7 + u16::from(k)) & 0x7FFF,
        }
    }

    fn fetch_vram(&mut self) {
        self.vram_last = if self.busy() { 0 } else { self.word(self.vram_place()) };
    }

    fn oam_place(&self) -> usize {
        let at = usize::from(self.oam_at);
        if at & 0x200 != 0 { 0x200 | at & 0x1F } else { at }
    }

    fn write_oam(&mut self, v: u8) {
        if self.busy() && self.line > 0 {
            // (The picture's own search has the address then. Uniracers
            // writes there at the end of lines, for two players, and finds
            // itself here.)
            self.oam[0x218] = v;
            return;
        }
        let at = self.oam_place();
        if at & 1 == 0 {
            self.oam_last = v;
        }
        if at >= 0x200 {
            self.oam[at] = v;
        } else if at & 1 != 0 {
            self.oam[at - 1] = self.oam_last;
            self.oam[at] = v;
        }
        self.oam_at = (self.oam_at + 1) & 0x3FF;
    }

    #[inline]
    fn word(&self, at: u16) -> u16 {
        let at = usize::from(at & 0x7FFF) << 1;
        u16::from_le_bytes([self.vram[at], self.vram[at + 1]])
    }

    /// For tests and tools.
    pub fn debug_vram(&self, at: u16) -> u8 {
        self.vram[usize::from(at)]
    }

    // Drawing.

    /// The dots a window hides.
    fn hidden(&self, k: usize) -> Dots {
        let w = self.windows[k];
        let one = |bits: u8, left: u8, right: u8| {
            let dots = between(left, right);
            if bits & 1 != 0 { dots.map(|d| !d) } else { dots }
        };
        let first = one(w.first, self.edges[0], self.edges[1]);
        let second = one(w.second, self.edges[2], self.edges[3]);
        match (w.first & 2 != 0, w.second & 2 != 0) {
            (false, false) => [0; 4],
            (true, false) => first,
            (false, true) => second,
            (true, true) => std::array::from_fn(|i| {
                let (a, b) = (first[i], second[i]);
                match w.both {
                    0 => a | b,
                    1 => a & b,
                    2 => a ^ b,
                    _ => !(a ^ b),
                }
            }),
        }
    }

    fn draw(&mut self, x0: usize, x1: usize) {
        let row = usize::from(self.line - 1) + usize::from(self.field) * ROWS;
        let halves = self.narrow || matches!(self.mode, 5 | 6);
        if x0 == 0 {
            self.frame.wide[row] = false;
        }
        if self.blank {
            let black = 0xFF00_0000;
            if self.frame.wide[row] {
                self.frame.dots[row][2 * x0..2 * x1].fill(black);
            } else {
                self.frame.dots[row][x0..x1].fill(black);
            }
            return;
        }
        let mut s = std::mem::take(&mut self.scratch);
        if s.found != Some(self.line) {
            self.find_sprites(&mut s.sprites);
            s.found = Some(self.line);
        }
        s.main[x0..x1].fill(0);
        s.sub[x0..x1].fill(0);
        let order = &ORDERS[if self.mode == 1 && self.front {
            8
        } else {
            usize::from(self.mode)
        }];
        // The sub-screen is only looked at for colour maths, or halves.
        let sub = halves || self.mix & 2 != 0 && self.maths & 0x3F != 0;
        let screens = if sub { 2 } else { 1 };
        let wanted = self.shown[0] | if sub { self.shown[1] } else { 0 };
        let mut line = [[0; 256]; 2];
        // (The sprites, last, have their own.)
        let layers = order.layers.into_iter().chain([[0; 2]]);
        for (k, layer) in layers.enumerate() {
            if wanted >> k & 1 == 0 {
                continue;
            }
            let split = k < 4 && matches!(self.mode, 5 | 6);
            if k == SPRITE {
                line[0] = s.sprites;
            } else if !self.layer(k, layer, &mut line, x0, x1) {
                continue;
            }
            for screen in 0..screens {
                if self.shown[screen] >> k & 1 == 0 {
                    continue;
                }
                let from = &line[usize::from(split && screen == 1)];
                let to = if screen == 0 { &mut s.main } else { &mut s.sub };
                let hidden = if self.windowed[screen] >> k & 1 != 0 {
                    self.hidden(k)
                } else {
                    [0; 4]
                };
                if hidden == [0; 4] {
                    for (to, from) in to[x0..x1].iter_mut().zip(&from[x0..x1]) {
                        *to = (*to).max(*from);
                    }
                } else {
                    for x in x0..x1 {
                        if !has(&hidden, x) {
                            to[x] = to[x].max(from[x]);
                        }
                    }
                }
            }
        }
        self.mix_line(&s, order, row, x0, x1, halves);
        self.scratch = s;
    }

    /// Mixes the two screens, for the frame.
    fn mix_line(&mut self, s: &Scratch, order: &Order, row: usize, x0: usize, x1: usize, halves: bool) {
        // By how far in front a dot is: its layer.
        let mut of = [BACK; 16];
        for (k, l) in order.layers.iter().enumerate() {
            l.iter().filter(|z| **z > 0).for_each(|z| of[usize::from(*z)] = k);
        }
        order.sprites.iter().for_each(|z| of[usize::from(*z)] = SPRITE);
        let direct = self.mix & 1 != 0 && matches!(self.mode, 3 | 4 | 7);
        let colour = |key: Key| -> u16 {
            if direct && key != 0 && of[usize::from(key >> 12)] == 0 {
                let c = key & 0xFF;
                let p = key >> 8 & 7;
                return (c & 7) << 2
                    | (p & 1) << 1
                    | (c >> 3 & 7) << 7
                    | (p >> 1 & 1) << 6
                    | (c >> 6) << 13
                    | (p >> 2) << 12;
            }
            self.cgram[usize::from(key & 0xFF)]
        };
        // Which dots take part in the maths, by how far in front they are.
        let mut takes = [false; 16];
        for (z, on) in takes.iter_mut().enumerate() {
            *on = self.maths >> of[z] & 1 != 0;
        }
        let taking = |key: Key| {
            let z = usize::from(key >> 12);
            // (Sprites of the first four palettes never do.)
            takes[z] && (of[z] != SPRITE || key & 0x40 != 0)
        };
        let light: [u32; 32] = {
            let of = u32::from(self.brightness);
            std::array::from_fn(|v| {
                let v = v as u32;
                let v = if of == 0 { 0 } else { v * (of + 1) / 16 };
                v << 3 | v >> 2
            })
        };
        let rgba = |c: u16| {
            let c = usize::from(c);
            0xFF00_0000 | light[c >> 10 & 31] << 16 | light[c >> 5 & 31] << 8 | light[c & 31]
        };
        let window = if self.mix & 0xF0 == 0 { [0; 4] } else { self.hidden(5) };
        // Where the main screen is black, and where there are no maths.
        let region = |how: u8| match how & 3 {
            0 => [0; 4],
            1 => window.map(|d| !d),
            2 => window,
            _ => [u64::MAX; 4],
        };
        let black = region(self.mix >> 6);
        let without = region(self.mix >> 4);
        let minus = self.maths & 0x80 != 0;
        let halve = self.maths & 0x40 != 0;
        let blend = self.mix & 2 != 0;
        let plain = self.maths & 0x3F == 0 && black == [0; 4];

        if halves && !self.frame.wide[row] {
            // (What was drawn of it before was not.)
            let dots = &mut self.frame.dots[row];
            for x in (0..x0).rev() {
                dots[2 * x + 1] = dots[x];
                dots[2 * x] = dots[x];
            }
            self.frame.wide[row] = true;
            self.any_wide = true;
        }
        let wide = self.frame.wide[row];
        let out = &mut self.frame.dots[row];
        if plain && !wide {
            for (to, key) in out[x0..x1].iter_mut().zip(&s.main[x0..x1]) {
                *to = rgba(colour(*key));
            }
            return;
        }
        let mut before = if x0 > 0 { colour(s.main[x0 - 1]) } else { 0 };
        for x in x0..x1 {
            let (main, sub) = (s.main[x], s.sub[x]);
            let own = if has(&black, x) { 0 } else { colour(main) };
            let maths = !has(&without, x);
            let mut c = own;
            if maths && taking(main) {
                let other = if blend && sub != 0 { colour(sub) } else { self.fixed };
                let halve = halve && !has(&black, x) && !(blend && sub == 0);
                c = mixed(own, other, minus, halve);
            }
            if !wide {
                out[x] = rgba(c);
                continue;
            }
            let left = if halves {
                let own = if has(&black, x) { 0 } else { colour(sub) };
                if maths && taking(sub) {
                    let other = if blend { before } else { self.fixed };
                    mixed(own, other, minus, halve && !has(&black, x))
                } else {
                    own
                }
            } else {
                c
            };
            out[2 * x] = rgba(left);
            out[2 * x + 1] = rgba(c);
            before = own;
        }
    }

    /// A layer's dots from `x0` to `x1`, its left halves in the second line
    /// when dots have halves. False: it has none.
    fn layer(&self, k: usize, order: [u8; 2], line: &mut [[Key; 256]; 2], x0: usize, x1: usize) -> bool {
        let depth = DEPTHS[usize::from(self.mode)][k];
        let size = usize::from(self.mosaic) + 1;
        let mosaic = self.layers[k].mosaic && size > 1;
        // (A block of the mosaic may begin before.)
        let from = if mosaic { x0 - x0 % size } else { x0 };
        if self.mode == 7 {
            if k > 1 || k == 1 && !self.extra {
                return false;
            }
            self.mode7(k, order, &mut line[0], from, x1);
        } else if depth == 0 {
            return false;
        } else {
            self.tiles(k, depth, order, line, from, x1);
        }
        if mosaic {
            for half in line.iter_mut() {
                for block in half[from..x1].chunks_mut(size) {
                    block.fill(block[0]);
                }
            }
        }
        true
    }

    /// The entry of a layer's map for a dot of its plane.
    #[inline]
    fn entry(&self, l: &Layer, x: u32, y: u32, wide_shift: u32, tall_shift: u32) -> u16 {
        let (tx, ty) = (x >> wide_shift, y >> tall_shift);
        let mut at = l.map + ((ty & 31) << 5 | tx & 31) as u16;
        if l.wide && tx & 32 != 0 {
            at = at.wrapping_add(0x400);
        }
        if l.tall && ty & 32 != 0 {
            at = at.wrapping_add(if l.wide { 0x800 } else { 0x400 });
        }
        self.word(at)
    }

    fn tiles(&self, k: usize, depth: u8, order: [u8; 2], line: &mut [[Key; 256]; 2], x0: usize, x1: usize) {
        let l = &self.layers[k];
        let halves = matches!(self.mode, 5 | 6);
        let mut row = u32::from(self.line);
        if l.mosaic {
            row -= (row - u32::from(self.mosaic_from.min(self.line))) % (u32::from(self.mosaic) + 1);
        }
        if halves && self.interlace {
            row = row << 1 | u32::from(self.field);
        }
        let tall_shift = if l.large { 4 } else { 3 };
        // (Dots with halves: a tile's 16 halves are 8 dots.)
        let wide_shift = if l.large && !halves { 4 } else { 3 };
        let mut across = u32::from(l.x & 0x3FF);
        let mut down = u32::from(l.y & 0x3FF) + row;
        let fine = across & 7;
        let by_tile = matches!(self.mode, 2 | 4 | 6);
        let offsets = by_tile.then(|| &self.layers[2]);
        let valid = 0x2000 << k;
        let base = match (self.mode, depth) {
            (0, _) => 32 * k as u16,
            _ => 0,
        };
        let words = u16::from(depth) * 4;
        let front = order.map(|z| u16::from(z) << 12);
        let direct = depth == 8;
        // Columns of eight dots, the first one `fine` dots off the left.
        let first = (x0 as u32 + fine) / 8;
        let last = (x1 as u32 - 1 + fine) / 8;
        for column in first..=last {
            if let Some(o) = offsets
                && column > 0
            {
                across = u32::from(l.x & 0x3FF);
                down = u32::from(l.y & 0x3FF) + row;
                let (ox, oy) = (u32::from(o.x & 0x3F8) + 8 * (column - 1), u32::from(o.y & 0x3FF));
                let large = if o.large { 4 } else { 3 };
                let wide = if halves { 3 } else { large };
                let first = self.entry(o, ox, oy, wide, large);
                if self.mode == 4 {
                    if first & valid != 0 {
                        if first & 0x8000 != 0 {
                            down = u32::from(first & 0x3FF) + row;
                        } else {
                            across = u32::from(first & 0x3F8) | fine;
                        }
                    }
                } else {
                    let second = self.entry(o, ox, oy + 8, wide, large);
                    if first & valid != 0 {
                        across = u32::from(first & 0x3F8) | fine;
                    }
                    if second & valid != 0 {
                        down = u32::from(second & 0x3FF) + row;
                    }
                }
            }
            let x = (across & !7) + 8 * column;
            let entry = self.entry(l, x, down, wide_shift, tall_shift);
            let (flip_x, flip_y) = (entry & 0x4000 != 0, entry & 0x8000 != 0);
            let mut tile = entry & 0x3FF;
            let mut y = (down & 7) as u16;
            if l.large {
                if (down & 8 != 0) != flip_y {
                    tile += 16;
                }
                if !halves && (x & 8 != 0) != flip_x {
                    tile += 1;
                }
            }
            if flip_y {
                y = 7 - y;
            }
            let front = front[usize::from(entry >> 13 & 1)];
            let palette = entry >> 10 & 7;
            let hue = if direct {
                front | palette << 8
            } else {
                front | (base + (palette << depth)) & 0xFF
            };
            let fetch = |tile: u16| {
                let at = l.tiles.wrapping_add((tile & 0x3FF).wrapping_mul(words)).wrapping_add(y);
                let mut dots = 0u64;
                for pair in 0..u16::from(depth) / 2 {
                    let [low, high] = self.word(at.wrapping_add(8 * pair)).to_le_bytes();
                    dots |= (SPREAD[usize::from(low)] | SPREAD[usize::from(high)] << 1) << (2 * pair);
                }
                if flip_x { dots.swap_bytes() } else { dots }
            };
            let start = 8 * column as i32 - fine as i32;
            let mut put = |half: usize, x: i32, v: u8| {
                if (x0 as i32..x1 as i32).contains(&x) {
                    line[half][x as usize] = if v == 0 { 0 } else { hue + u16::from(v) };
                }
            };
            if halves {
                let (left, right) = (fetch(tile), fetch(tile + 1));
                let (left, right) = if flip_x { (right, left) } else { (left, right) };
                // The left halves are the sub-screen's.
                for (k, v) in left.to_le_bytes().into_iter().chain(right.to_le_bytes()).enumerate() {
                    put(1 - (k & 1), start + k as i32 / 2, v);
                }
                continue;
            }
            let dots = fetch(tile).to_le_bytes();
            if start >= x0 as i32 && start + 8 <= x1 as i32 {
                let to = &mut line[0][start as usize..start as usize + 8];
                for (to, v) in to.iter_mut().zip(dots) {
                    *to = if v == 0 { 0 } else { hue + u16::from(v) };
                }
            } else {
                dots.into_iter()
                    .enumerate()
                    .for_each(|(k, v)| put(0, start + k as i32, v));
            }
        }
    }

    fn mode7(&self, k: usize, order: [u8; 2], line: &mut [Key; 256], x0: usize, x1: usize) {
        let m = &self.m7;
        let mut row = i32::from(self.line);
        // (Of the first layer, which the second is a part of.)
        if self.layers[0].mosaic {
            row -= (row - i32::from(self.mosaic_from.min(self.line))) % (i32::from(self.mosaic) + 1);
        }
        if m.flip_y {
            row = 255 - row;
        }
        let (cx, cy) = (signed13(m.x), signed13(m.y));
        let clip = |v: i32| if v & 0x2000 != 0 { v | !1023 } else { v & 1023 };
        let (h, v) = (clip(signed13(m.h) - cx), clip(signed13(m.v) - cy));
        let [a, b, c, d] = [m.a, m.b, m.c, m.d].map(i32::from);
        let from_x = ((a * h) & !63) + ((b * v) & !63) + ((b * row) & !63) + (cx << 8);
        let from_y = ((c * h) & !63) + ((d * v) & !63) + ((d * row) & !63) + (cy << 8);
        let front = order.map(|z| u16::from(z) << 12);
        for (x, to) in (x0..x1).zip(&mut line[x0..x1]) {
            let x = if m.flip_x { 255 - x as i32 } else { x as i32 };
            let px = (from_x + a * x) >> 8;
            let py = (from_y + c * x) >> 8;
            let outside = (px | py) & !1023 != 0;
            let tile = if outside && m.beyond >= 2 {
                if m.beyond == 2 {
                    *to = 0;
                    continue;
                }
                0
            } else {
                let at = (py >> 3 & 127) << 7 | px >> 3 & 127;
                usize::from(self.vram[2 * at as usize])
            };
            let dot = self.vram[(tile << 6 | ((py & 7) << 3 | px & 7) as usize) << 1 | 1];
            *to = if k == 1 {
                let v = u16::from(dot & 0x7F);
                if v == 0 { 0 } else { front[usize::from(dot >> 7)] | v }
            } else if dot == 0 {
                0
            } else {
                front[0] | u16::from(dot)
            };
        }
    }

    /// The sprites' dots on this line: of the first 32 there, their first 34
    /// tiles.
    fn find_sprites(&mut self, line: &mut [Key; 256]) {
        const SIZES: [[(u8, u8); 2]; 8] = [
            [(8, 8), (16, 16)],
            [(8, 8), (32, 32)],
            [(8, 8), (64, 64)],
            [(16, 16), (32, 32)],
            [(16, 16), (64, 64)],
            [(32, 32), (64, 64)],
            [(16, 32), (32, 64)],
            [(16, 32), (32, 32)],
        ];
        line.fill(0);
        let sizes = SIZES[usize::from(self.sprite_size)];
        let first = if self.turned {
            usize::from(self.oam_start >> 2)
        } else {
            0
        };
        let row = self.line - 1;
        let mut there = [0u8; 32];
        let mut count = 0;
        for n in 0..128 {
            let k = (first + n) & 127;
            let [x, y] = [self.oam[4 * k], self.oam[4 * k + 1]];
            let more = self.oam[0x200 + k / 4] >> (2 * (k & 3));
            let (width, height) = sizes[usize::from(more >> 1 & 1)];
            let height = if self.tall_sprites { height / 2 } else { height };
            if (row as u8).wrapping_sub(y) >= height {
                continue;
            }
            let x = u16::from(x) | u16::from(more & 1) << 8;
            // (One just off the left, at -256, still counts.)
            if x > 256 && x + u16::from(width) <= 512 {
                continue;
            }
            if count == 32 {
                self.over |= 0x40;
                break;
            }
            there[count] = k as u8;
            count += 1;
        }
        let fronts = ORDERS[0].sprites.map(|z| u16::from(z) << 12);
        let mut tiles = 0;
        // From the last: those before are drawn over it, and are the ones
        // left out when there are too many.
        for &k in there[..count].iter().rev() {
            let k = usize::from(k);
            let [x, y, tile, look] = [0, 1, 2, 3].map(|i| self.oam[4 * k + i]);
            let more = self.oam[0x200 + k / 4] >> (2 * (k & 3));
            let (width, height) = sizes[usize::from(more >> 1 & 1)];
            let x = (i32::from(x) | i32::from(more & 1) << 8) << 23 >> 23;
            let mut row = (row as u8).wrapping_sub(y);
            if self.tall_sprites {
                row = row << 1 | u8::from(self.field);
            }
            if look & 0x80 != 0 {
                // (A tall one turns over in two squares.)
                row = if width == height || row < width {
                    width - 1 - row
                } else {
                    3 * width - 1 - row
                };
            }
            let down = (tile & 0xF0).wrapping_add(row / 8 * 16);
            let base = self
                .sprite_tiles
                .wrapping_add(if look & 1 != 0 { self.sprite_gap } else { 0 });
            let hue = fronts[usize::from(look >> 4 & 3)] | 0x80 | u16::from(look >> 1 & 7) << 4;
            let columns = width / 8;
            for c in 0..columns {
                let at = x + 8 * i32::from(c);
                if (at <= -8 || at >= 256) && x != -256 {
                    continue;
                }
                if tiles == 34 {
                    self.over |= 0x80;
                    return;
                }
                tiles += 1;
                let from = if look & 0x40 != 0 { columns - 1 - c } else { c };
                let number = down | tile.wrapping_add(from) & 0xF;
                let place = base
                    .wrapping_add(u16::from(number) << 4)
                    .wrapping_add(u16::from(row & 7));
                let [p0, p1] = self.word(place).to_le_bytes();
                let [p2, p3] = self.word(place.wrapping_add(8)).to_le_bytes();
                let mut dots = [p0, p1, p2, p3]
                    .iter()
                    .enumerate()
                    .fold(0, |dots, (n, p)| dots | SPREAD[usize::from(*p)] << n);
                if look & 0x40 != 0 {
                    dots = dots.swap_bytes();
                }
                if dots == 0 {
                    continue;
                }
                for (k, v) in dots.to_le_bytes().into_iter().enumerate() {
                    let x = at + k as i32;
                    if v != 0 && (0..256).contains(&x) {
                        line[x as usize] = hue | u16::from(v);
                    }
                }
            }
        }
    }
}

/// Two colours added, or the second taken from the first.
#[inline]
fn mixed(a: u16, b: u16, minus: bool, halve: bool) -> u16 {
    let (a, b) = (u32::from(a), u32::from(b));
    // Each part with a free bit above it.
    let spread = |c: u32| c & 0x1F | (c & 0x3E0) << 5 | (c & 0x7C00) << 10;
    let joined = |c: u32| (c & 0x1F | c >> 5 & 0x3E0 | c >> 10 & 0x7C00) as u16;
    const OVER: u32 = 0x20 | 0x20 << 10 | 0x20 << 20;
    let (a, b) = (spread(a), spread(b));
    if minus {
        let r = (a | OVER) - b;
        let kept = r & OVER;
        let r = r & (kept - (kept >> 5));
        joined(if halve { r >> 1 } else { r })
    } else {
        let r = a + b;
        if halve {
            return joined(r >> 1);
        }
        let over = r & OVER;
        joined(r | (over - (over >> 5)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes() {
        let one = |r: i32, g: i32, b: i32| (r | g << 5 | b << 10) as u16;
        for (a, b) in [
            ([31, 0, 7], [1, 0, 30]),
            ([3, 9, 31], [4, 8, 31]),
            ([16, 17, 18], [31, 1, 18]),
        ] {
            for (minus, halve) in [(false, false), (false, true), (true, false), (true, true)] {
                let want: Vec<i32> = (0..3)
                    .map(|k| {
                        let v: i32 = if minus { (a[k] - b[k]).max(0) } else { a[k] + b[k] };
                        if halve { v / 2 } else { v.min(31) }
                    })
                    .collect();
                let got = mixed(one(a[0], a[1], a[2]), one(b[0], b[1], b[2]), minus, halve);
                assert_eq!(got, one(want[0], want[1], want[2]), "{a:?} {b:?} {minus} {halve}");
            }
        }
    }

    #[test]
    fn windows() {
        for (from, to) in [(0, 255), (3, 3), (60, 70), (200, 100), (64, 127)] {
            let dots = between(from, to);
            for x in 0..=255u8 {
                assert_eq!(has(&dots, usize::from(x)), (from..=to).contains(&x), "{from} {to} {x}");
            }
        }
    }

    fn lit() -> Ppu {
        let mut ppu = Ppu::new(Region::Ntsc);
        // Tile 1 of four bits: its left half of colour 1, its right of 2.
        ppu.write(0x15, 0x80);
        ppu.write(0x16, 0x10);
        ppu.write(0x17, 0x10);
        for _ in 0..8 {
            ppu.write(0x18, 0xF0);
            ppu.write(0x19, 0x0F);
        }
        for (k, c) in [(1u8, 0x001Fu16), (2, 0x03E0), (0x81, 0x7C00), (0x82, 0x7FFF)] {
            ppu.write(0x21, k);
            let [low, high] = c.to_le_bytes();
            ppu.write(0x22, low);
            ppu.write(0x22, high);
        }
        ppu.write(0x00, 0x0F);
        ppu.start_frame();
        ppu
    }

    fn dots(ppu: &mut Ppu, line: u16) -> Vec<u32> {
        ppu.start_line(line);
        ppu.end_line();
        ppu.frame.dots[usize::from(line) - 1][..256].to_vec()
    }

    const RED: u32 = 0xFF00_00FF;
    const GREEN: u32 = 0xFF00_FF00;
    const BLUE: u32 = 0xFFFF_0000;
    const BLACK: u32 = 0xFF00_0000;

    #[test]
    fn a_background() {
        let mut ppu = lit();
        ppu.blank = true;
        ppu.write(0x16, 0);
        ppu.write(0x17, 0);
        // The map: the tile, then the tile turned over.
        for entry in [0x01u8, 0x40] {
            ppu.write(0x18, 1);
            ppu.write(0x19, if entry == 0x40 { 0x40 } else { 0 });
        }
        ppu.blank = false;
        for (at, v) in [(0x05, 1), (0x07, 0), (0x0B, 1), (0x2C, 1)] {
            ppu.write(at, v);
        }
        let line = dots(&mut ppu, 1);
        assert_eq!(line[..4], [RED; 4]);
        assert_eq!(line[4..12], [GREEN; 8]);
        assert_eq!(line[12..17], [RED, RED, RED, RED, BLACK]);
        // Moved by 3, and hidden in a window.
        ppu.write(0x0D, 3);
        ppu.write(0x0D, 0);
        for (at, v) in [(0x23, 2), (0x26, 2), (0x27, 3), (0x2E, 1)] {
            ppu.write(at, v);
        }
        let line = dots(&mut ppu, 2);
        assert_eq!(line[..5], [RED, GREEN, BLACK, BLACK, GREEN]);
    }

    #[test]
    fn sprites_in_order() {
        let mut ppu = lit();
        // (Tiles from word 0: the tile is number 0x101, in the second half.)
        for (at, v) in [(0x01, 0), (0x02, 0), (0x03, 0)] {
            ppu.write(at, v);
        }
        for k in 0..128u32 {
            let (x, y) = if k < 2 { (4 * k as u8, 0) } else { (0, 0xF0) };
            for v in [x, y, 1, 0x31] {
                ppu.write(0x04, v);
            }
        }
        ppu.write(0x2C, 0x10);
        let line = dots(&mut ppu, 1);
        assert_eq!(line[..4], [BLUE; 4]);
        // The first is before the second.
        assert_eq!(line[4..8], [0xFFFF_FFFF; 4]);
        assert_eq!(line[8..13], [0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, BLACK]);
    }
}
