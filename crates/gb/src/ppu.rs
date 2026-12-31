//! The picture, dot by dot, as the console's own two queues of pixels make
//! it: what a game changes in the middle of a line shows from there on.

use serde::{Deserialize, Serialize};

use crate::{HEIGHT, WIDTH};

const LINE: u16 = 456;
/// Where a line's modes begin, as STAT tells them: its interrupts come a dot
/// before.
const SCAN: u16 = 1;
const DRAW: u16 = 81;
/// From where nothing more happens on the lines after the picture.
const SETTLED: u16 = 9;
/// Where the first line starts once the screen is turned on.
const TURNED_ON: u16 = 5;
/// Pixels from a line's end where the end of its mode is not in sight.
const NEAR: i32 = 12;
/// Dots between the end of the drawing's mode and the last pixel's.
const ENDS: i32 = 5;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Sprite {
    y: u8,
    x: u8,
    index: u8,
}

/// What fetches the background's tiles, a step a dot.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Fetcher {
    step: u8,
    column: u8,
    tile: u8,
    attr: u8,
    lo: u8,
    hi: u8,
}

/// A sprite's pixel, waiting: colour 0 is none.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Dot {
    colour: u8,
    attr: u8,
    index: u8,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    /// Whether the console is a Game Boy Color, and whether it runs as one
    /// (not with a game for the first Game Boy).
    cgb: bool,
    pub colour: bool,
    pub lcdc: u8,
    stat: u8,
    pub scy: u8,
    pub scx: u8,
    ly: u8,
    lyc: u8,
    pub bgp: u8,
    pub obp: [u8; 2],
    pub wy: u8,
    pub wx: u8,
    pub vbk: u8,
    /// The palettes' index registers, and the palettes.
    index: [u8; 2],
    pub palettes: [Vec<u8>; 2],
    /// Sprites are put in order by place, not by number.
    pub by_place: bool,
    pub vram: Vec<u8>,
    pub oam: Vec<u8>,

    line: u8,
    dot: u16,
    /// The first line since the screen was turned on is not like others.
    first: bool,
    mode: u8,
    drawing: bool,
    /// The mode STAT's interrupts see (3: none).
    irq_mode: u8,
    /// The line LYC is compared with.
    compared: Option<u8>,
    /// Whether they are the same: stays as it is with the screen off.
    same: bool,
    irq_line: bool,

    sprites: Vec<Sprite>,
    /// The next pixel's place on the line, from -8.
    x: i16,
    delay: u8,
    skip: u8,
    fetcher: Fetcher,
    bg: (u8, u8, u8, u8),
    dots: [Dot; 8],
    /// The sprite being fetched, and the dots left of it.
    fetching: Option<(Sprite, u8)>,
    window: bool,
    window_line: u8,
    /// The window's line came, in this frame.
    window_reached: bool,

    /// A frame under way: a Game Boy Color's colours (RGB, 5 bits each), or
    /// the first one's shades (0 to 3), and whose palette (4: BGP, 8:
    /// OBP0, 12: OBP1).
    drawn: Vec<u16>,
    pub frame: Vec<u16>,
    /// A frame ended.
    pub done: bool,
    /// A line's drawing ended (for the DMA of the Game Boy Color).
    pub hblank: bool,
}

impl Ppu {
    pub fn new(cgb: bool) -> Self {
        Self {
            cgb,
            colour: cgb,
            lcdc: 0,
            stat: 0,
            scy: 0,
            scx: 0,
            ly: 0,
            lyc: 0,
            bgp: 0,
            obp: [0xFF; 2],
            wy: 0,
            wx: 0,
            vbk: 0,
            index: [0x88, 0x90],
            palettes: [vec![0xFF; 64], vec![0xFF; 64]],
            by_place: !cgb,
            vram: vec![0; 0x4000],
            oam: vec![0; 160],
            line: 0,
            dot: 0,
            first: false,
            mode: 0,
            drawing: false,
            irq_mode: 3,
            compared: Some(0),
            same: false,
            irq_line: false,
            sprites: Vec::with_capacity(10),
            x: 0,
            delay: 0,
            skip: 0,
            fetcher: Fetcher::default(),
            bg: (0, 0, 0, 0),
            dots: [Dot::default(); 8],
            fetching: None,
            window: false,
            window_line: 0,
            window_reached: false,
            drawn: vec![0; WIDTH * HEIGHT],
            frame: vec![if cgb { 0x7FFF } else { 0 }; WIDTH * HEIGHT],
            done: false,
            hblank: false,
        }
    }

    /// Whether a state's memory has the sizes it should.
    pub fn is_whole(&self) -> bool {
        self.vram.len() == 0x4000
            && self.oam.len() == 160
            && self.palettes.iter().all(|p| p.len() == 64)
            && self.drawn.len() == WIDTH * HEIGHT
            && self.frame.len() == WIDTH * HEIGHT
            && self.line < 154
            && self.x <= WIDTH as i16
            && self.skip < 8
    }

    /// As the console's own start leaves it: at the end of a frame.
    pub fn after_boot(&mut self) {
        self.lcdc = 0x91;
        (self.line, self.dot, self.ly) = (153, LINE - 59, 0);
        (self.mode, self.irq_mode, self.compared) = (1, 1, Some(0));
        self.irq_line = false;
    }

    fn on(&self) -> bool {
        self.lcdc & 0x80 != 0
    }

    pub fn is_on(&self) -> bool {
        self.on()
    }

    /// Goes on by `dots`, a few. The interrupts asked for, as `dot`.
    pub fn pass(&mut self, dots: u32) -> u8 {
        if !self.on() {
            return 0;
        }
        // Most of the time, nothing of what the rest of the console sees
        // changes from a dot to the next: looked at once for all.
        let end = self.dot + dots as u16;
        let picture = self.line < 144;
        if picture && self.drawing {
            // (Near its end, the line's mode changes: see `dots_left`.)
            if self.dot <= DRAW || i32::from(self.x) + dots as i32 >= WIDTH as i32 - NEAR {
                return self.each(dots);
            }
            self.reach_window();
            for _ in 0..dots {
                self.pixel();
            }
        } else if picture && self.dot < DRAW {
            if self.dot <= SCAN || end > DRAW {
                return self.each(dots);
            }
            self.reach_window();
            // (Every other dot.)
            if !self.first {
                for dot in (self.dot | 1..end).step_by(2) {
                    self.scan(usize::from((dot - SCAN) / 2));
                }
            }
        } else {
            // From a line's last pixel to its end, and between frames.
            if self.dot <= if picture { DRAW } else { SETTLED } || end >= LINE {
                return self.each(dots);
            }
            if picture {
                self.reach_window();
            }
        }
        self.dot = end;
        self.check_irq()
    }

    fn each(&mut self, dots: u32) -> u8 {
        (0..dots).fold(0, |irq, _| irq | self.dot())
    }

    fn reach_window(&mut self) {
        if self.lcdc & 0x20 != 0 && self.wy == self.line {
            self.window_reached = true;
        }
    }

    /// Goes on by a dot. The interrupts asked for: VBlank (1), STAT (2).
    fn dot(&mut self) -> u8 {
        if !self.on() {
            return 0;
        }
        let mut irq = 0;
        if self.line < 144 {
            match self.dot {
                0 => {
                    self.ly = self.line;
                    if self.line > 0 {
                        self.compared = None;
                        self.irq_mode = 2;
                    }
                }
                SCAN => {
                    self.compared = Some(self.line);
                    if !self.first {
                        self.mode = 2;
                        self.irq_mode = 2;
                    }
                    self.sprites.clear();
                }
                DRAW => {
                    self.mode = 3;
                    self.irq_mode = 3;
                    self.drawing = true;
                    // By place; those at the same, by number.
                    self.sprites.sort_by_key(|s| s.x);
                    self.start_line();
                }
                _ => {}
            }
            self.reach_window();
            if (SCAN..DRAW).contains(&self.dot) {
                if self.dot & 1 != 0 && !self.first {
                    self.scan(usize::from((self.dot - SCAN) / 2));
                }
            } else if self.drawing {
                if self.pixel() {
                    self.drawing = false;
                    if self.window {
                        self.window_line = self.window_line.wrapping_add(1);
                    }
                }
                // The mode ends a few dots before the last pixels are out.
                let left = self.dots_left();
                if left <= ENDS + 1 {
                    self.irq_mode = 0;
                }
                if left <= ENDS && self.mode == 3 {
                    self.mode = 0;
                    self.hblank = true;
                }
            }
        } else {
            match (self.line, self.dot) {
                (144, 0) => {
                    self.ly = 144;
                    self.compared = None;
                    // (As if lines went on: with VBlank on the first consoles.)
                    if self.cgb {
                        self.irq_mode = 2;
                    }
                }
                (144, SCAN) => {
                    self.irq_mode = 2;
                    irq |= self.check_irq();
                    self.mode = 1;
                    self.irq_mode = 1;
                    self.compared = Some(144);
                    irq |= 1;
                    self.done = true;
                    std::mem::swap(&mut self.frame, &mut self.drawn);
                }
                (line, 0) => {
                    self.ly = line;
                    self.compared = None;
                }
                (153, SCAN) => {
                    self.compared = Some(153);
                    self.ly = 0;
                }
                (153, 5) => self.compared = None,
                (153, SETTLED) => self.compared = Some(0),
                (line, SCAN) => self.compared = Some(line),
                _ => {}
            }
        }
        irq |= self.check_irq();
        self.dot += 1;
        if self.dot == LINE {
            self.dot = 0;
            self.first = false;
            self.line += 1;
            if self.line == 154 {
                self.line = 0;
                self.mode = 0;
                self.irq_mode = 3;
                self.window_line = 0;
                self.window_reached = false;
            }
        }
        irq
    }

    fn check_irq(&mut self) -> u8 {
        self.same = self.compared == Some(self.lyc);
        let line = match self.irq_mode {
            0 => self.stat & 0x08 != 0,
            1 => self.stat & 0x10 != 0,
            2 => self.stat & 0x20 != 0,
            _ => false,
        } || self.stat & 0x40 != 0 && self.same;
        let rose = line && !self.irq_line;
        self.irq_line = line;
        if rose { 2 } else { 0 }
    }

    fn scan(&mut self, index: usize) {
        if self.sprites.len() == 10 {
            return;
        }
        let [y, x] = [self.oam[4 * index], self.oam[4 * index + 1]];
        let height = if self.lcdc & 4 != 0 { 16 } else { 8 };
        if (y..y.saturating_add(height)).contains(&(self.line + 16)) {
            self.sprites.push(Sprite {
                y,
                x,
                index: index as u8,
            });
        }
    }

    fn start_line(&mut self) {
        self.x = -8;
        self.delay = 10;
        self.skip = 0;
        self.fetcher = Fetcher::default();
        self.bg = (0, 0, 0, 8);
        self.dots = [Dot::default(); 8];
        self.fetching = None;
        self.window = false;
    }

    /// A dot of a line's drawing. True: the line is done.
    fn pixel(&mut self) -> bool {
        if self.delay > 0 {
            self.delay -= 1;
            return false;
        }
        if let Some((sprite, left)) = self.fetching {
            if self.fetcher.step < 6 || self.bg.3 == 0 {
                self.fetch();
                return false;
            }
            self.fetching = Some((sprite, left - 1));
            if left > 1 {
                return false;
            }
            self.fetching = None;
            self.queue_sprite(sprite);
            if self.start_sprite() {
                return false;
            }
        } else if self.start_window() || self.start_sprite() {
            self.fetch();
            return false;
        }
        if self.bg.3 > 0 {
            if self.x == 0 && !self.window && self.skip < self.scx & 7 {
                // The first tile's part left of the screen.
                self.skip += 1;
                self.pop_bg();
            } else {
                self.show();
                if self.x == WIDTH as i16 {
                    return true;
                }
            }
        }
        self.fetch();
        false
    }

    /// Dots until the line's last pixel is out, once near.
    fn dots_left(&self) -> i32 {
        let mut left = WIDTH as i32 - i32::from(self.x);
        if left > NEAR {
            return left;
        }
        // Of the tile under way: pixels gone, which are the fetcher's steps.
        let mut gone = 8 - i32::from(self.bg.3);
        let mut from = i32::from(self.x);
        if let Some((_, dots)) = self.fetching {
            left += i32::from(dots) - 1 + i32::from(6 - self.fetcher.step);
            gone = 6.max(gone);
        }
        for s in &self.sprites {
            let at = i32::from(s.x) - 8;
            if at >= i32::from(self.x) && at < WIDTH as i32 {
                gone += at - from;
                if gone >= 8 {
                    gone &= 7;
                }
                left += 6 + 5 - gone.min(5);
                gone = 6.max(gone);
                from = at;
            }
        }
        left
    }

    fn start_window(&mut self) -> bool {
        if self.window
            || !self.window_reached
            || self.lcdc & 0x20 == 0
            || !self.colour && self.lcdc & 1 == 0
            || self.x + 7 != i16::from(self.wx)
        {
            return false;
        }
        self.window = true;
        self.fetcher = Fetcher::default();
        self.bg.3 = 0;
        true
    }

    /// Whether a sprite starts at this pixel: its fetch begins.
    fn start_sprite(&mut self) -> bool {
        if self.lcdc & 2 == 0 && !self.cgb {
            return false;
        }
        let Some(k) = self.sprites.iter().position(|s| i16::from(s.x) == self.x + 8) else {
            return false;
        };
        self.fetching = Some((self.sprites.remove(k), 6));
        true
    }

    fn vram(&self, bank: u8, at: u16) -> u8 {
        self.vram[usize::from(bank & 1) << 13 | usize::from(at & 0x1FFF)]
    }

    fn fetch(&mut self) {
        match self.fetcher.step {
            1 => {
                if self.window && self.lcdc & 0x20 == 0 {
                    // Turned off in the middle: the background goes on.
                    self.window = false;
                    self.window_line = self.window_line.wrapping_add(1);
                }
                let (map, row, column) = if self.window {
                    (self.lcdc & 0x40, self.window_line, self.fetcher.column)
                } else {
                    (
                        self.lcdc & 0x08,
                        self.line.wrapping_add(self.scy),
                        (self.scx / 8).wrapping_add(self.column()),
                    )
                };
                let map = if map != 0 { 0x1C00 } else { 0x1800 };
                let at = map + 32 * u16::from(row / 8) + u16::from(column & 31);
                self.fetcher.tile = self.vram(0, at);
                self.fetcher.attr = if self.colour { self.vram(1, at) } else { 0 };
            }
            3 => self.fetcher.lo = self.tile_byte(0),
            5 => self.fetcher.hi = self.tile_byte(1),
            _ => {}
        }
        self.fetcher.step = (self.fetcher.step + 1).min(6);
        if self.fetcher.step == 6 && self.bg.3 == 0 {
            let f = &mut self.fetcher;
            let flip = |v: u8| if f.attr & 0x20 != 0 { v.reverse_bits() } else { v };
            self.bg = (flip(f.lo), flip(f.hi), f.attr, 8);
            f.column = f.column.wrapping_add(1);
            f.step = 0;
        }
    }

    /// The background's tile at the next pixels, from the line's left.
    fn column(&self) -> u8 {
        ((self.x + 8 + i16::from(self.skip)) / 8) as u8
    }

    fn tile_byte(&self, plane: u16) -> u8 {
        let f = &self.fetcher;
        let row = if self.window {
            self.window_line
        } else {
            self.line.wrapping_add(self.scy)
        } & 7;
        let row = if f.attr & 0x40 != 0 { 7 - row } else { row };
        let tile = if self.lcdc & 0x10 != 0 {
            16 * u16::from(f.tile)
        } else {
            0x1000u16.wrapping_add_signed(16 * i16::from(f.tile as i8))
        };
        self.vram(f.attr >> 3, tile + 2 * u16::from(row) + plane)
    }

    fn queue_sprite(&mut self, s: Sprite) {
        let at = 4 * usize::from(s.index);
        let (mut tile, attr) = (self.oam[at + 2], self.oam[at + 3]);
        let tall = self.lcdc & 4 != 0;
        let mut row = self.line.wrapping_add(16).wrapping_sub(s.y);
        if attr & 0x40 != 0 {
            row = if tall { 15 } else { 7 } - row.min(if tall { 15 } else { 7 });
        }
        if tall {
            tile = tile & 0xFE | row >> 3 & 1;
        }
        let bank = if self.colour { attr >> 3 } else { 0 };
        let from = 16 * u16::from(tile) + 2 * u16::from(row & 7);
        let [mut lo, mut hi] = [self.vram(bank, from), self.vram(bank, from + 1)];
        if attr & 0x20 != 0 {
            (lo, hi) = (lo.reverse_bits(), hi.reverse_bits());
        }
        for (k, dot) in self.dots.iter_mut().enumerate() {
            let colour = lo >> (7 - k) & 1 | (hi >> (7 - k) & 1) << 1;
            if colour != 0 && (dot.colour == 0 || !self.by_place && s.index < dot.index) {
                *dot = Dot {
                    colour,
                    attr,
                    index: s.index,
                };
            }
        }
    }

    fn pop_bg(&mut self) -> (u8, u8) {
        let (lo, hi, attr, left) = &mut self.bg;
        let colour = *lo >> 7 | (*hi >> 7) << 1;
        (*lo, *hi, *left) = (*lo << 1, *hi << 1, *left - 1);
        (colour, *attr)
    }

    fn show(&mut self) {
        let (mut colour, attr) = self.pop_bg();
        let dot = self.dots[0];
        self.dots.copy_within(1.., 0);
        self.dots[7] = Dot::default();
        let x = self.x;
        self.x += 1;
        if x < 0 {
            return;
        }
        if !self.colour && self.lcdc & 1 == 0 {
            colour = 0;
        }
        // The background goes before a sprite when either says so; on a Game
        // Boy Color, not without LCDC's bit 0.
        let behind = colour != 0 && (dot.attr | attr) & 0x80 != 0 && (self.lcdc & 1 != 0 || !self.colour);
        let sprite = dot.colour != 0 && self.lcdc & 2 != 0 && !behind;
        let value = if self.colour {
            let (which, palette, colour) = if sprite {
                (1, dot.attr & 7, dot.colour)
            } else {
                (0, attr & 7, colour)
            };
            self.palette(which, palette, colour)
        } else {
            let (which, palette) = match (sprite, dot.attr & 0x10 != 0) {
                (false, _) => (0, self.bgp),
                (true, second) => (1 + u8::from(second), self.obp[usize::from(second)]),
            };
            let colour = if sprite { dot.colour } else { colour };
            let shade = palette >> (2 * colour) & 3;
            if self.cgb {
                // A game for the first Game Boy: its shades choose among the
                // palettes the console's start gave it.
                self.palette(usize::from(which > 0), which.saturating_sub(1), shade)
            } else {
                u16::from(shade | (which + 1) << 2)
            }
        };
        self.drawn[usize::from(self.line) * WIDTH + x as usize] = value;
    }

    fn palette(&self, which: usize, palette: u8, colour: u8) -> u16 {
        let at = usize::from(8 * palette + 2 * colour);
        let p = &self.palettes[which];
        u16::from_le_bytes([p[at], p[at + 1]]) & 0x7FFF
    }

    pub fn vram_open(&self) -> bool {
        !self.on() || self.mode != 3
    }

    /// Whether the sprites' memory can be read. (`dot` is the next one's.)
    fn oam_readable(&self) -> bool {
        // Closed from a line's very start, before the mode says so.
        !self.on() || self.mode < 2 && !(self.dot == SCAN && (1..144).contains(&self.line))
    }

    fn oam_writable(&self) -> bool {
        // The first consoles leave it open as the mode changes.
        !self.on() || self.mode < 2 || !self.cgb && self.mode == 2 && self.dot == DRAW
    }

    pub fn read_vram(&self, at: u16) -> u8 {
        // (Closed a moment before the mode says so.)
        if self.vram_open() && !(self.on() && self.mode == 2 && self.dot == DRAW) {
            self.vram(self.vbk, at)
        } else {
            0xFF
        }
    }

    pub fn write_vram(&mut self, at: u16, v: u8) {
        if self.vram_open() {
            self.vram[usize::from(self.vbk & 1) << 13 | usize::from(at & 0x1FFF)] = v;
        }
    }

    pub fn read_oam(&self, at: u16) -> u8 {
        if self.oam_readable() {
            self.oam[usize::from(at & 0xFF)]
        } else {
            0xFF
        }
    }

    pub fn write_oam(&mut self, at: u16, v: u8) {
        if self.oam_writable() {
            self.oam[usize::from(at & 0xFF)] = v;
        }
    }

    pub fn read(&self, reg: u8) -> u8 {
        match reg {
            0x40 => self.lcdc,
            0x41 => 0x80 | self.stat | u8::from(self.same) << 2 | if self.on() { self.mode } else { 0 },
            0x42 => self.scy,
            0x43 => self.scx,
            0x44 => self.ly,
            0x45 => self.lyc,
            0x47 => self.bgp,
            0x48 | 0x49 => self.obp[usize::from(reg & 1)],
            0x4A => self.wy,
            0x4B => self.wx,
            0x4F => self.vbk | 0xFE,
            0x68 | 0x6A => self.index[usize::from(reg >> 1 & 1)] | 0x40,
            0x69 | 0x6B if self.vram_open() => {
                let which = usize::from(reg >> 1 & 1);
                self.palettes[which][usize::from(self.index[which] & 63)]
            }
            _ => 0xFF,
        }
    }

    /// The interrupts it causes, as `dot`.
    pub fn write(&mut self, reg: u8, v: u8) -> u8 {
        match reg {
            0x40 => {
                let was = self.on();
                self.lcdc = v;
                if was && !self.on() {
                    (self.line, self.dot, self.ly, self.mode) = (0, 0, 0, 0);
                    self.irq_mode = 3;
                    self.drawing = false;
                    self.irq_line = self.same && self.stat & 0x40 != 0;
                    (self.window_line, self.window_reached) = (0, false);
                    self.frame.fill(if self.cgb { 0x7FFF } else { 0 });
                    self.done = true;
                } else if !was && self.on() {
                    self.first = true;
                    self.dot = TURNED_ON;
                    self.mode = 0;
                    self.compared = Some(0);
                    return self.check_irq();
                }
            }
            0x41 => {
                let mut irq = 0;
                if !self.cgb && self.on() {
                    // For a moment, the first consoles ask for all of them.
                    self.stat = 0x58;
                    irq = self.check_irq();
                }
                self.stat = v & 0x78;
                if self.on() {
                    return irq | self.check_irq();
                }
            }
            0x42 => self.scy = v,
            0x43 => self.scx = v,
            0x45 => {
                self.lyc = v;
                if self.on() {
                    return self.check_irq();
                }
            }
            0x47 => self.bgp = v,
            0x48 | 0x49 => self.obp[usize::from(reg & 1)] = v,
            0x4A => self.wy = v,
            0x4B => self.wx = v,
            0x4F => self.vbk = v & 1,
            0x68 | 0x6A => self.index[usize::from(reg >> 1 & 1)] = v & 0xBF,
            0x69 | 0x6B => {
                let which = usize::from(reg >> 1 & 1);
                let i = self.index[which];
                if self.vram_open() {
                    self.palettes[which][usize::from(i & 63)] = v;
                }
                if i & 0x80 != 0 {
                    self.index[which] = 0x80 | (i + 1) & 63;
                }
            }
            _ => {}
        }
        0
    }
}
