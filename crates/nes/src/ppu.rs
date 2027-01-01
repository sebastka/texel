//! The picture. Run when something looks at it or changes it, up to the dot
//! the processor is at: eight dots at a time when nothing can come between,
//! one by one otherwise, with the same result.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;
use crate::cart::{Cart, Watch};
use crate::{HEIGHT, Region, WIDTH};

const DOTS: u16 = 341;
/// Status bits.
const OVERFLOW: u8 = 0x20;
const HIT: u8 = 0x40;
const BLANK: u8 = 0x80;
/// In a line's sprite pixels, besides the colour: behind the background, and
/// of the first sprite.
const BEHIND: u8 = 0x20;
const FIRST: u8 = 0x40;
/// In `v`: what a line's start restores, and what a frame's start does.
const ACROSS: u16 = 0x041F;
const DOWN: u16 = 0x7BE0;
/// Dots before a second write to the address register shows, and before
/// rendering starts or stops.
const ADDRESS_DELAY: u64 = 3;
const RENDER_DELAY: u64 = 1;
/// Frames the bits of the last access stay on its lines.
const DECAY: u32 = 36;

/// A byte's bits as eight pixels, the leftmost in the highest byte.
static SPREAD: [u64; 256] = {
    let mut all = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut bit = 0;
        while bit < 8 {
            all[i] |= ((i as u64) >> bit & 1) << (8 * bit);
            bit += 1;
        }
        i += 1;
    }
    all
};

/// Eight pixels of two bits and their palette; without one where they are
/// see-through.
fn pixels(low: u8, high: u8, palette: u8) -> u64 {
    let (low, high) = (SPREAD[usize::from(low)], SPREAD[usize::from(high)]);
    low | high << 1 | ((low | high) * u64::from(palette << 2))
}

/// A background tile's row.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Tile {
    pub name: u8,
    pub palette: u8,
    pub low: u8,
    pub high: u8,
}

/// The search for the next line's sprites, from dot 65 to 256.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Search {
    /// The last dot done.
    dot: u16,
    data: u8,
    /// Bytes found.
    found: u8,
    /// Bytes still to copy of the sprite it is at.
    copying: u8,
    /// All sprites were looked at.
    done: bool,
    first: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ppu {
    /// Dots run, ever.
    pub time: u64,
    /// The next dot to run.
    line: u16,
    dot: u16,
    odd: bool,
    frames: u32,
    /// The line before the picture, and that the vertical blank starts on.
    last: u16,
    blank: u16,
    skips: bool,
    /// The current address, the one being written, the fine scroll, and
    /// which of two writes is next.
    v: u16,
    t: u16,
    x: u8,
    second: bool,
    ctrl: u8,
    mask: u8,
    status: u8,
    /// The status was read a dot before the vertical blank shows in it: this
    /// one never does.
    missed: bool,
    buffer: u8,
    /// What was last on the lines to the processor, and when each bit was
    /// set.
    bus: u8,
    bus_at: [u32; 8],
    /// `v` becomes `t` then.
    address_at: Option<u64>,
    /// Rendering becomes what the mask says then.
    render_at: Option<u64>,
    rendering: bool,
    sprites: Bytes<256>,
    sprite_at: u8,
    found: Bytes<32>,
    /// The first sprite is among them.
    found_first: bool,
    search: Search,
    palette: Bytes<32>,
    /// The palette as it shows, with greyscale and emphasis.
    #[serde(skip)]
    colours: [u16; 32],
    tile: Tile,
    /// The pixels being shown and the next eight.
    now: u64,
    next: u64,
    /// The sprites' pixels of this line; `any`: there are some.
    row: Bytes<264>,
    any: bool,
    pub frame: Frame,
    /// A picture is whole.
    #[serde(skip)]
    pub done: bool,
}

/// The picture: for each pixel its colour, and its emphasis from bit 6 on.
#[derive(Clone)]
pub struct Frame(pub Vec<u16>);

impl Serialize for Frame {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // The emphasis seldom changes: kept as runs.
        let colours: Vec<u8> = self.0.iter().map(|v| (v & 0x3F) as u8).collect();
        let mut runs: Vec<(u32, u8)> = Vec::new();
        for &v in &self.0 {
            let e = (v >> 6) as u8;
            match runs.last_mut() {
                Some((n, last)) if *last == e => *n += 1,
                _ => runs.push((1, e)),
            }
        }
        (Pixels(colours), runs).serialize(s)
    }
}

struct Pixels(Vec<u8>);

impl Serialize for Pixels {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Frame {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (colours, runs) = <(Bytes<{ WIDTH * HEIGHT }>, Vec<(u32, u8)>)>::deserialize(d)?;
        let mut frame: Vec<u16> = colours.iter().map(|v| u16::from(v & 0x3F)).collect();
        let mut rest = &mut frame[..];
        for (n, e) in runs {
            let (part, after) = rest
                .split_at_mut_checked(n as usize)
                .ok_or_else(|| serde::de::Error::custom("a picture too long"))?;
            part.iter_mut().for_each(|v| *v |= u16::from(e & 7) << 6);
            rest = after;
        }
        Ok(Self(frame))
    }
}

impl Ppu {
    pub fn new(region: Region) -> Self {
        let (last, blank) = match region {
            Region::Ntsc => (261, 241),
            Region::Pal => (311, 241),
            Region::Dendy => (311, 291),
        };
        let mut ppu = Self {
            time: 0,
            line: 0,
            dot: 0,
            odd: false,
            frames: 0,
            last,
            blank,
            skips: region == Region::Ntsc,
            v: 0,
            t: 0,
            x: 0,
            second: false,
            ctrl: 0,
            mask: 0,
            status: 0,
            missed: false,
            buffer: 0,
            bus: 0,
            bus_at: [0; 8],
            address_at: None,
            render_at: None,
            rendering: false,
            sprites: Bytes::default(),
            sprite_at: 0,
            found: Bytes::default(),
            found_first: false,
            search: Search::default(),
            palette: Bytes::default(),
            colours: [0; 32],
            tile: Tile::default(),
            now: 0,
            next: 0,
            row: Bytes::default(),
            any: false,
            frame: Frame(vec![0x0F; WIDTH * HEIGHT]),
            done: false,
        };
        // (Sprites out of sight, as games find them more often than not.)
        ppu.sprites.fill(0xFF);
        ppu.update_colours();
        ppu
    }

    /// Whether a loaded state is one this could have saved.
    pub fn is_whole(&self, region: Region) -> bool {
        let model = Self::new(region);
        (self.last, self.blank, self.skips) == (model.last, model.blank, model.skips)
            && self.line <= self.last
            && self.dot < DOTS
            && self.search.found <= 32
            && self.search.dot <= 256
            && self.time < 1 << 60
    }

    /// The console's reset: the registers are cleared, and nothing drawn.
    pub fn reset(&mut self, cart: &mut Cart) {
        self.write(0, 0, cart);
        self.write(1, 0, cart);
        (self.second, self.x, self.t, self.buffer) = (false, 0, 0, 0);
    }

    /// What is not kept in a state.
    pub fn settle(&mut self) {
        self.update_colours();
    }

    /// The line to the processor that asks for an interrupt.
    pub fn nmi(&self) -> bool {
        self.status & self.ctrl & BLANK != 0
    }

    fn update_colours(&mut self) {
        let keep = if self.mask & 1 != 0 { 0x30 } else { 0x3F };
        let emphasis = u16::from(self.mask >> 5) << 6;
        for (i, c) in self.colours.iter_mut().enumerate() {
            // (The first of each palette: the background's own.)
            let from = if i & 3 == 0 { 0 } else { i };
            *c = u16::from(self.palette[from] & keep) | emphasis;
        }
    }

    /// When something next happens that the processor may notice by itself:
    /// its interrupt, or the cartridge's.
    pub fn next_event(&self, cart: &Cart) -> u64 {
        let position = u64::from(self.line) * u64::from(DOTS) + u64::from(self.dot);
        // (The dot itself has to be run.)
        let until = |line: u16, dot: u16| {
            let at = u64::from(line) * u64::from(DOTS) + u64::from(dot);
            if at >= position {
                at - position + 1
            } else {
                let frame = u64::from(self.last + 1) * u64::from(DOTS);
                // (One less when the last line may be a dot shorter.)
                frame - position + at + 1 - u64::from(self.skips)
            }
        };
        let mut next = until(self.blank, 1).min(until(self.last, 1));
        if let Some(watch) = &cart.watch {
            if let Some(at) = self.address_at.into_iter().chain(self.render_at).min() {
                next = next.min(at.saturating_sub(self.time).max(1));
            }
            if self.rendering {
                let tall = self.ctrl & 0x20 != 0;
                let (back, front) = (self.ctrl & 0x10 != 0, self.ctrl & 8 != 0);
                let (line, dot) = if self.line < 240 || self.line == self.last {
                    watch.next_dot(self.dot, back, front, tall).map_or_else(
                        || {
                            let first = watch.next_dot(0, back, front, tall);
                            let line = if self.line == self.last { 0 } else { self.line + 1 };
                            (line, first)
                        },
                        |d| (self.line, Some(d)),
                    )
                } else {
                    (self.last, watch.next_dot(0, back, front, tall))
                };
                if let Some(dot) = dot {
                    next = next.min(until(line, dot));
                }
                if self.line <= 240 {
                    next = next.min(until(240, 0));
                }
            }
        }
        self.time + next
    }

    /// Runs until `to` dots were run in all.
    pub fn run_to(&mut self, to: u64, cart: &mut Cart) {
        while self.time < to {
            let mut limit = to;
            for at in self.address_at.into_iter().chain(self.render_at) {
                limit = limit.min(at);
            }
            if limit > self.time {
                let n = (limit - self.time).min(u64::from(u16::MAX)) as u16;
                self.time += u64::from(self.advance(n, cart));
            }
            self.apply(cart);
        }
    }

    /// The changes that were due.
    fn apply(&mut self, cart: &mut Cart) {
        if self.address_at.is_some_and(|at| at <= self.time) {
            self.address_at = None;
            self.v = self.t;
            self.show_address(cart);
        }
        if self.render_at.is_some_and(|at| at <= self.time) {
            self.render_at = None;
            let on = self.mask & 0x18 != 0;
            if on != self.rendering {
                self.search_to(self.dot.saturating_sub(1));
                self.rendering = on;
                if !on {
                    cart.drawn();
                    self.show_address(cart);
                }
            }
        }
    }

    /// Whether the picture is being made now: the memory is then its own.
    fn is_busy(&self) -> bool {
        self.rendering && (self.line < 240 || self.line == self.last)
    }

    /// Out of the picture, the cartridge sees the processor's address.
    fn show_address(&mut self, cart: &mut Cart) {
        if cart.watch.is_some() && !self.is_busy() {
            cart.see(self.v, self.time);
        }
    }

    /// Runs some dots, `n` at most; says how many.
    fn advance(&mut self, n: u16, cart: &mut Cart) -> u16 {
        let ran = if self.line < 240 || self.line == self.last {
            if self.rendering {
                self.render(n, cart)
            } else {
                self.rest(n)
            }
        } else {
            if self.dot <= 1 {
                if self.line == self.blank && self.dot == 1 {
                    if !self.missed {
                        self.status |= BLANK;
                    }
                    self.missed = false;
                    self.done = true;
                } else if self.line == 240 && self.dot == 0 {
                    cart.drawn();
                    self.show_address(cart);
                }
                1
            } else {
                n.min(DOTS - self.dot)
            }
        };
        self.dot += ran;
        if self.dot >= DOTS {
            self.dot = 0;
            self.search = Search::default();
            self.line += 1;
            if self.line > self.last {
                self.line = 0;
                self.odd = !self.odd;
                self.frames = self.frames.wrapping_add(1);
            }
        }
        ran
    }

    fn start_last_line(&mut self) {
        self.status &= !(BLANK | HIT | OVERFLOW);
    }

    /// A line without rendering: the backdrop, or the colour the address is
    /// at.
    fn rest(&mut self, n: u16) -> u16 {
        let dot = self.dot;
        if dot == 0 {
            return 1;
        }
        if self.line == self.last {
            if dot == 1 {
                self.start_last_line();
            }
            return if dot == 1 { 1 } else { n.min(DOTS - dot) };
        }
        if dot > 256 {
            self.any &= dot > 320;
            return n.min(DOTS - dot);
        }
        let n = n.min(257 - dot);
        let colour = if self.v & 0x3F00 == 0x3F00 {
            let keep = if self.mask & 1 != 0 { 0x30 } else { 0x3F };
            u16::from(self.palette[palette_index(self.v)] & keep) | self.colours[0] & 0x1C0
        } else {
            self.colours[0]
        };
        let at = usize::from(self.line) * WIDTH + usize::from(dot) - 1;
        self.frame.0[at..at + usize::from(n)].fill(colour);
        n
    }

    fn render(&mut self, n: u16, cart: &mut Cart) -> u16 {
        let last = self.line == self.last;
        match self.dot {
            0 => 1,
            1..=256 => {
                if last && self.dot == 1 {
                    self.start_last_line();
                }
                let lines = cart.watch == Some(Watch::Lines) && !last;
                if lines && (self.dot == 4 || self.dot == 1 && n >= 8) {
                    cart.line();
                }
                if self.dot & 7 == 1 && n >= 8 {
                    if last {
                        (self.now, self.next) = (self.next, 0);
                    } else {
                        self.draw_eight();
                    }
                    self.fetch_tile(cart);
                    if self.dot == 249 {
                        self.down();
                    }
                    8
                } else {
                    if last {
                        self.shift();
                    } else {
                        self.draw_one();
                    }
                    self.fetch_step(cart);
                    if self.dot == 256 {
                        self.down();
                    }
                    1
                }
            }
            257..=320 => {
                if self.dot == 257 {
                    self.v = self.v & !ACROSS | self.t & ACROSS;
                    self.search_to(256);
                    self.sprite_at = 0;
                    if self.any {
                        self.row.fill(0);
                        self.any = false;
                    }
                }
                // A sprite at a time, or the two halves of its row apart.
                let step = (self.dot - 257) & 7;
                let ran = if step == 0 && n >= 8 {
                    self.fetch_sprite(cart, true, true, true);
                    8
                } else {
                    if matches!(step, 4 | 5 | 7) {
                        self.fetch_sprite(cart, step == 4, step == 5, step == 7);
                    }
                    1
                };
                if last && self.dot + ran > 280 && self.dot <= 304 {
                    self.v = self.v & !DOWN | self.t & DOWN;
                }
                ran
            }
            321..=336 => {
                if self.dot & 7 == 1 && n >= 8 {
                    (self.now, self.next) = (self.next, 0);
                    self.fetch_tile(cart);
                    8
                } else {
                    self.shift();
                    self.fetch_step(cart);
                    1
                }
            }
            dot => {
                if cart.watch.is_some() && dot & 1 == 1 {
                    cart.see(0x2000 | self.v & 0xFFF, self.time + 1);
                }
                // The last line of every other frame is a dot shorter.
                if dot == 339 && last && self.odd && self.skips {
                    self.dot = 340;
                    return 1;
                }
                if cart.watch.is_some() {
                    1
                } else {
                    n.min(339u16.saturating_sub(dot).max(1))
                }
            }
        }
    }

    fn tile_palette(&self, attribute: u8) -> u8 {
        attribute >> (self.v >> 4 & 4 | self.v & 2) & 3
    }

    fn name_address(&self) -> u16 {
        0x2000 | self.v & 0xFFF
    }

    fn attribute_address(&self) -> u16 {
        0x23C0 | self.v & 0xC00 | self.v >> 4 & 0x38 | self.v >> 2 & 7
    }

    fn row_address(&self, name: u8) -> u16 {
        u16::from(self.ctrl & 0x10) << 8 | u16::from(name) << 4 | self.v >> 12 & 7
    }

    /// Which of a line's tiles is being fetched, from the left of the screen.
    fn column(&self) -> u8 {
        if self.dot > 320 {
            ((self.dot - 321) / 8) as u8
        } else {
            ((self.dot - 1) / 8) as u8 + 2
        }
    }

    /// The line the tiles being fetched are for.
    fn line_ahead(&self) -> u16 {
        if self.dot <= 320 {
            self.line
        } else if self.line == self.last {
            0
        } else {
            self.line + 1
        }
    }

    /// The next tile of the background, and a step across; eight dots.
    fn fetch_tile(&mut self, cart: &mut Cart) {
        self.tile = if cart.own_tiles {
            cart.tile(self.v, self.ctrl & 0x10 != 0, self.column(), self.line_ahead())
        } else {
            let name = cart.back(self.name_address());
            let attribute = cart.back(self.attribute_address());
            let at = self.row_address(name);
            if cart.watch.is_some() {
                cart.see(self.name_address(), self.time + 1);
                cart.see(self.attribute_address(), self.time + 3);
                cart.see(at, self.time + 5);
            }
            Tile {
                name,
                palette: self.tile_palette(attribute),
                low: cart.back(at),
                high: cart.back(at | 8),
            }
        };
        self.take_tile();
    }

    fn take_tile(&mut self) {
        self.next |= pixels(self.tile.low, self.tile.high, self.tile.palette);
        self.v = if self.v & 0x1F == 0x1F {
            self.v & !0x1F ^ 0x400
        } else {
            self.v + 1
        };
    }

    /// The same, a dot at a time.
    fn fetch_step(&mut self, cart: &mut Cart) {
        let step = self.dot & 7;
        if cart.own_tiles {
            if step == 0 {
                self.tile = cart.tile(self.v, self.ctrl & 0x10 != 0, self.column(), self.line_ahead());
                self.take_tile();
            }
            return;
        }
        let seen = match step {
            1 => Some(self.name_address()),
            2 => {
                self.tile.name = cart.back(self.name_address());
                None
            }
            3 => Some(self.attribute_address()),
            4 => {
                self.tile.palette = self.tile_palette(cart.back(self.attribute_address()));
                None
            }
            5 => Some(self.row_address(self.tile.name)),
            6 => {
                self.tile.low = cart.back(self.row_address(self.tile.name));
                None
            }
            7 => None,
            _ => {
                self.tile.high = cart.back(self.row_address(self.tile.name) | 8);
                self.take_tile();
                None
            }
        };
        if let Some(at) = seen
            && cart.watch.is_some()
        {
            cart.see(at, self.time + 1);
        }
    }

    /// `v` a row of pixels lower.
    fn down(&mut self) {
        if self.v & 0x7000 != 0x7000 {
            self.v += 0x1000;
            return;
        }
        self.v &= 0xFFF;
        self.v = match self.v >> 5 & 0x1F {
            29 => self.v & !0x3E0 ^ 0x800,
            31 => self.v & !0x3E0,
            _ => self.v + 0x20,
        };
    }

    fn shift(&mut self) {
        self.now = self.now << 8 | self.next >> 56;
        self.next <<= 8;
    }

    /// Masks of the pixels shown among these eight, `left` the first of the
    /// line.
    fn shown(&self, bit: u8, left: bool) -> bool {
        self.mask & bit << 2 != 0 && (!left || self.mask & bit != 0)
    }

    fn draw_eight(&mut self) {
        let x = usize::from(self.dot) - 1;
        let back = if self.shown(2, x == 0) {
            let by = 8 * u32::from(self.x);
            self.now << by | (self.next >> 1) >> (63 - by)
        } else {
            0
        };
        (self.now, self.next) = (self.next, 0);
        let front = if self.any && self.shown(4, x == 0) {
            u64::from_be_bytes(*self.row[x..].first_chunk().unwrap())
        } else {
            0
        };
        let at = usize::from(self.line) * WIDTH + x;
        let out: &mut [u16; 8] = self.frame.0[at..].first_chunk_mut().unwrap();
        if front == 0 {
            for (o, c) in out.iter_mut().zip(back.to_be_bytes()) {
                *o = self.colours[usize::from(c & 31)];
            }
            return;
        }
        for (i, (o, (b, f))) in out
            .iter_mut()
            .zip(back.to_be_bytes().into_iter().zip(front.to_be_bytes()))
            .enumerate()
        {
            if b != 0 && f & FIRST != 0 && x + i != 255 {
                self.status |= HIT;
            }
            let c = if f == 0 || b != 0 && f & BEHIND != 0 { b } else { f };
            *o = self.colours[usize::from(c & 31)];
        }
    }

    fn draw_one(&mut self) {
        let x = usize::from(self.dot) - 1;
        let b = if self.shown(2, x < 8) {
            (self.now >> (56 - 8 * u32::from(self.x))) as u8
        } else {
            0
        };
        self.shift();
        let f = if self.any && self.shown(4, x < 8) {
            self.row[x]
        } else {
            0
        };
        if b != 0 && f & FIRST != 0 && x != 255 {
            self.status |= HIT;
        }
        let c = if f == 0 || b != 0 && f & BEHIND != 0 { b } else { f };
        self.frame.0[usize::from(self.line) * WIDTH + x] = self.colours[usize::from(c & 31)];
    }

    fn height(&self) -> u16 {
        if self.ctrl & 0x20 != 0 { 16 } else { 8 }
    }

    /// The search for the next line's sprites, up to a dot.
    fn search_to(&mut self, dot: u16) {
        let dot = dot.min(256);
        if self.search.dot >= dot {
            return;
        }
        if !self.rendering || self.line >= 240 {
            self.search.dot = dot;
            return;
        }
        if self.search.dot < 64 {
            if dot < 64 {
                self.search.dot = dot;
                return;
            }
            self.search = Search {
                dot: 64,
                ..Search::default()
            };
            self.found.fill(0xFF);
            self.found_first = false;
        }
        if self.search.dot == 64 && dot == 256 && self.sprite_at == 0 {
            self.search_whole();
            self.search.dot = 256;
            return;
        }
        while self.search.dot < dot {
            self.search.dot += 1;
            self.search_step();
        }
    }

    /// Whether a sprite at `y` is on the line after this one.
    fn is_on(&self, y: u8) -> bool {
        self.line.wrapping_sub(u16::from(y)) < self.height()
    }

    /// All of it at once, from the first sprite on.
    fn search_whole(&mut self) {
        let height = self.height();
        let mut found = 0;
        let (sprites, _) = self.sprites.as_chunks::<4>();
        let mut n = 0;
        while n < 64 {
            if self.line.wrapping_sub(u16::from(sprites[n][0])) < height {
                if found == 32 {
                    break;
                }
                self.found[found..found + 4].copy_from_slice(&sprites[n]);
                self.found_first |= n == 0;
                found += 4;
            }
            n += 1;
            if found == 32 {
                break;
            }
        }
        // With eight found, it goes wrong: the byte it looks at moves too.
        let mut m = 0;
        while found == 32 && n < 64 {
            if self.is_on(sprites[n][m]) {
                self.status |= OVERFLOW;
                break;
            }
            n += 1;
            m = (m + 1) & 3;
        }
        self.search.found = found as u8;
    }

    fn search_step(&mut self) {
        if self.search.dot & 1 == 1 {
            self.search.data = self.sprites[usize::from(self.sprite_at)];
            return;
        }
        let Search { data, found, .. } = self.search;
        let s = &mut self.search;
        if s.done {
            self.sprite_at = self.sprite_at.wrapping_add(4);
            return;
        }
        if s.copying > 0 {
            if let Some(to) = self.found.get_mut(usize::from(found)) {
                *to = data;
                s.found += 1;
            }
            s.copying -= 1;
            self.sprite_at = self.sprite_at.wrapping_add(1);
            s.done = self.sprite_at == 0;
            return;
        }
        let first = self.search.dot == 66;
        let on = self.is_on(data);
        let s = &mut self.search;
        if found < 32 {
            self.found[usize::from(found)] = data;
            if on {
                s.found += 1;
                s.copying = 3;
                self.found_first |= first;
                self.sprite_at = self.sprite_at.wrapping_add(1);
            } else {
                self.sprite_at = self.sprite_at.wrapping_add(4);
                s.done = self.sprite_at < 4;
            }
        } else if on {
            self.status |= OVERFLOW;
            s.copying = 3;
            self.sprite_at = self.sprite_at.wrapping_add(1);
        } else {
            let m = self.sprite_at.wrapping_add(1) & 3;
            self.sprite_at = (self.sprite_at & 0xFC).wrapping_add(4) | m;
            s.done = self.sprite_at < 4;
        }
    }

    /// One of the eight sprites of the next line: the halves of its row.
    fn fetch_sprite(&mut self, cart: &mut Cart, seen: bool, low: bool, high: bool) {
        let i = usize::from((self.dot - 257) / 8);
        let [y, name, attribute, x] = *self.found[4 * i..].first_chunk().unwrap();
        let tall = self.ctrl & 0x20 != 0;
        let mut row = self.line.wrapping_sub(u16::from(y)) & 15;
        if attribute & 0x80 != 0 {
            row ^= 15;
        }
        let at = if tall {
            u16::from(name & 1) << 12 | u16::from(name & 0xFE) << 4 | (row & 8) << 1 | row & 7
        } else {
            u16::from(self.ctrl & 8) << 9 | u16::from(name) << 4 | row & 7
        };
        if seen && cart.watch.is_some() {
            let start = self.time - u64::from((self.dot - 257) & 7);
            cart.see(self.name_address(), start + 1);
            cart.see(at, start + 5);
        }
        if low {
            self.tile.low = cart.front(at);
        }
        if !high {
            return;
        }
        self.tile.high = cart.front(at | 8);
        if cart.own_tiles {
            cart.after_front(at);
        }
        // (None was looked for before the first line.)
        if self.line == self.last || 4 * i >= usize::from(self.search.found) {
            return;
        }
        let (mut a, mut b) = (self.tile.low, self.tile.high);
        if attribute & 0x40 != 0 {
            (a, b) = (a.reverse_bits(), b.reverse_bits());
        }
        let eight = pixels(a, b, attribute & 3);
        if eight == 0 {
            return;
        }
        let more = 0x10 | (attribute & 0x20) | if i == 0 && self.found_first { FIRST } else { 0 };
        self.any = true;
        for (to, p) in self.row[usize::from(x)..].iter_mut().zip(eight.to_be_bytes()) {
            if *to == 0 && p != 0 {
                *to = p | more;
            }
        }
    }

    /// Whether a bright spot of the picture was drawn around there in the
    /// last lines: what a light gun sees.
    pub fn sees_light(&self, x: u8, y: u8) -> bool {
        let (x, y) = (i32::from(x), i32::from(y));
        let beam = i32::from(self.line);
        // (Its sensor holds for some twenty lines.)
        if y >= 240 || beam < y || beam > y + 20 {
            return false;
        }
        let mut light = 0;
        for dy in -3..=3 {
            for dx in -3..=3 {
                let (px, py) = (x + dx, y + dy);
                if !(0..256).contains(&px) || !(0..240).contains(&py) {
                    continue;
                }
                if py > beam || py == beam && px >= i32::from(self.dot) - 1 {
                    continue;
                }
                let c = self.frame.0[py as usize * WIDTH + px as usize];
                light += match c & 0x3F {
                    0x20 | 0x30 => 4,
                    c if c & 0xF >= 0xD => 0,
                    c => i32::from(c >> 4),
                };
            }
        }
        light >= 80
    }

    fn charge(&mut self, v: u8, bits: u8) {
        self.bus = self.bus & !bits | v & bits;
        for (i, at) in self.bus_at.iter_mut().enumerate() {
            if bits >> i & 1 != 0 {
                *at = self.frames;
            }
        }
    }

    fn held(&mut self) -> u8 {
        for (i, at) in self.bus_at.iter().enumerate() {
            if self.frames.wrapping_sub(*at) > DECAY {
                self.bus &= !(1 << i);
            }
        }
        self.bus
    }

    /// A register read. `again`: also read a cycle before.
    pub fn read(&mut self, reg: u16, again: bool, cart: &mut Cart) -> u8 {
        match reg & 7 {
            2 => {
                self.search_to(self.dot.saturating_sub(1));
                let v = self.status & 0xE0 | self.held() & 0x1F;
                self.status &= !BLANK;
                self.second = false;
                // Read just before the blank starts, it misses it.
                self.missed = self.line == self.blank && self.dot == 1;
                self.charge(v, 0xE0);
                v
            }
            4 => {
                let v = self.read_sprite();
                self.charge(v, 0xFF);
                v
            }
            7 => {
                if again {
                    return self.held();
                }
                let at = self.v & 0x3FFF;
                let held = self.held();
                let fresh = cart.picture_read(at);
                let v = if at >= 0x3F00 {
                    let keep = if self.mask & 1 != 0 { 0x30 } else { 0x3F };
                    held & 0xC0 | self.palette[palette_index(at)] & keep
                } else {
                    self.buffer
                };
                self.buffer = fresh;
                self.charge(v, if at >= 0x3F00 { 0x3F } else { 0xFF });
                self.step_address(cart);
                v
            }
            _ => self.held(),
        }
    }

    fn read_sprite(&mut self) -> u8 {
        if !self.is_busy() || self.line == self.last {
            return self.sprites[usize::from(self.sprite_at)];
        }
        let dot = self.dot.saturating_sub(1);
        self.search_to(dot);
        match dot {
            1..=64 => 0xFF,
            65..=256 => self.search.data,
            257..=320 => {
                let (n, m) = ((dot - 257) / 8, ((dot - 257) & 7).min(3));
                self.found[usize::from(4 * n + m)]
            }
            _ => self.found[0],
        }
    }

    /// After an access to its memory: on, or, during the picture, across and
    /// down at once.
    fn step_address(&mut self, cart: &mut Cart) {
        if self.is_busy() {
            self.v = if self.v & 0x1F == 0x1F {
                self.v & !0x1F ^ 0x400
            } else {
                self.v + 1
            };
            self.down();
        } else {
            self.v = self.v.wrapping_add(if self.ctrl & 4 != 0 { 32 } else { 1 }) & 0x7FFF;
            self.show_address(cart);
        }
    }

    pub fn write(&mut self, reg: u16, v: u8, cart: &mut Cart) {
        self.charge(v, 0xFF);
        match reg & 7 {
            0 => {
                self.search_to(self.dot.saturating_sub(1));
                self.ctrl = v;
                self.t = self.t & !0xC00 | u16::from(v & 3) << 10;
            }
            1 => {
                self.mask = v;
                self.update_colours();
                if (v & 0x18 != 0) != self.rendering {
                    self.render_at = Some(self.time + RENDER_DELAY);
                } else {
                    self.render_at = None;
                }
            }
            3 => {
                self.search_to(self.dot.saturating_sub(1));
                self.sprite_at = v;
            }
            4 => {
                self.search_to(self.dot.saturating_sub(1));
                if self.is_busy() {
                    // (Not written, and only the sprite's number moves.)
                    self.sprite_at = self.sprite_at.wrapping_add(4);
                    return;
                }
                let v = if self.sprite_at & 3 == 2 { v & 0xE3 } else { v };
                self.sprites[usize::from(self.sprite_at)] = v;
                self.sprite_at = self.sprite_at.wrapping_add(1);
            }
            5 if self.second => {
                self.second = false;
                self.t = self.t & 0x0C1F | u16::from(v & 7) << 12 | u16::from(v & 0xF8) << 2;
            }
            5 => {
                self.second = true;
                self.x = v & 7;
                self.t = self.t & !0x1F | u16::from(v >> 3);
            }
            6 if self.second => {
                self.second = false;
                self.t = self.t & 0x7F00 | u16::from(v);
                self.address_at = Some(self.time + ADDRESS_DELAY);
            }
            6 => {
                self.second = true;
                self.t = self.t & 0xFF | u16::from(v & 0x3F) << 8;
            }
            7 => {
                let at = self.v & 0x3FFF;
                if at >= 0x3F00 {
                    let i = palette_index(at);
                    self.palette[i] = v & 0x3F;
                    self.update_colours();
                } else {
                    cart.picture_write(at, v);
                }
                self.step_address(cart);
            }
            _ => {}
        }
    }
}

/// The first colours of the sprites' palettes are the background's.
fn palette_index(at: u16) -> usize {
    let i = usize::from(at & 31);
    if i & 0x13 == 0x10 { i & 15 } else { i }
}
