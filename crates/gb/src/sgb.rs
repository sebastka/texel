//! The Super Game Boy: the game's picture in colours of its choice, a frame
//! around it, and up to four controllers. What games ask of it comes bit by
//! bit through the joypad's register, and what is large as a picture, which
//! the Super Nintendo reads from the screen.

use serde::{Deserialize, Serialize};

use crate::{HEIGHT, WIDTH};

pub const FULL_WIDTH: usize = 256;
pub const FULL_HEIGHT: usize = 224;

const COLUMNS: usize = WIDTH / 8;
const ROWS: usize = HEIGHT / 8;
/// A transfer's: 256 tiles.
const TRANSFER: usize = 0x1000;
/// The game's colours before it chooses any.
const FIRST: [u16; 4] = [0x67BF, 0x265B, 0x10B5, 0x2866];

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Transfer {
    Palettes,
    /// To the first 128 tiles, or the others.
    Tiles(bool),
    Frame,
    Attributes,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Mask {
    None,
    Frozen,
    Black,
    Blank,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Sgb {
    /// A command's bytes so far: up to seven packets of 16.
    command: Vec<u8>,
    /// Bits of the packet under way; None: between two.
    bits: Option<u8>,
    /// The lines were at rest: the next pulse counts.
    rest: bool,
    /// Controllers the game reads, in turn.
    players: u8,
    pub player: u8,
    palettes: [[u16; 4]; 4],
    /// The palette of each square of 8 by 8.
    squares: Vec<u8>,
    /// 512 palettes to choose from, and 45 sets of squares, as sent.
    stored: Vec<u8>,
    sets: Vec<u8>,
    tiles: Vec<u8>,
    /// The frame's map, and its palettes, as sent; empty: none yet.
    frame: Vec<u8>,
    mask: Mask,
    /// To be read from the picture, in so many frames.
    transfer: Option<(Transfer, u8)>,
    /// The game's picture shown, in shades.
    shown: Vec<u8>,
}

fn word(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

impl Sgb {
    pub fn new() -> Self {
        Self {
            command: Vec::new(),
            bits: None,
            rest: false,
            players: 1,
            player: 0,
            palettes: [FIRST; 4],
            squares: vec![0; COLUMNS * ROWS],
            stored: vec![0; TRANSFER],
            sets: vec![0; TRANSFER],
            tiles: vec![0; 2 * TRANSFER],
            frame: Vec::new(),
            mask: Mask::None,
            transfer: None,
            shown: vec![0; WIDTH * HEIGHT],
        }
    }

    pub fn is_whole(&self) -> bool {
        self.command.len() <= 7 * 16
            && self.squares.len() == COLUMNS * ROWS
            && self.squares.iter().all(|p| *p < 4)
            && self.stored.len() == TRANSFER
            && self.sets.len() == TRANSFER
            && self.tiles.len() == 2 * TRANSFER
            && matches!(self.frame.len(), 0 | TRANSFER)
            && self.shown.len() == WIDTH * HEIGHT
            && self.shown.iter().all(|p| *p < 4)
            && self.player < 4
    }

    /// The joypad's register goes from `before` to `select` (its bits 4 and
    /// 5).
    pub fn lines(&mut self, before: u8, select: u8) {
        if self.players > 1 && before & 0x20 == 0 && select & 0x20 != 0 {
            self.player = (self.player + 1) & (self.players - 1);
        }
        match select {
            0 => {
                // (One given up in the middle is forgotten.)
                self.command.truncate(self.command.len() & !15);
                self.bits = Some(0);
                self.rest = false;
            }
            0x30 => self.rest = true,
            _ => {
                if self.rest
                    && let Some(n) = self.bits
                {
                    self.rest = false;
                    self.bit(n, select == 0x10);
                }
            }
        }
    }

    /// What is read with neither half of the buttons chosen.
    pub fn id(&self) -> u8 {
        if self.players > 1 { 15 - self.player } else { 15 }
    }

    fn bit(&mut self, n: u8, one: bool) {
        if n == 128 {
            self.bits = None;
            let length = self.command.first().map_or(1, |c| usize::from(c & 7).max(1));
            if one {
                // (Not a packet's end.)
                self.command.clear();
            } else if self.command.len() >= 16 * length {
                let command = std::mem::take(&mut self.command);
                self.run(&command);
            }
            return;
        }
        if n & 7 == 0 {
            self.command.push(0);
        }
        if one && let Some(b) = self.command.last_mut() {
            *b |= 1 << (n & 7);
        }
        self.bits = Some(n + 1);
    }

    fn run(&mut self, c: &[u8]) {
        match c[0] >> 3 {
            0 => self.colours(c, [0, 1]),
            1 => self.colours(c, [2, 3]),
            2 => self.colours(c, [0, 3]),
            3 => self.colours(c, [1, 2]),
            4 => self.blocks(c),
            5 => self.by_line(c),
            6 => self.divide(c),
            7 => self.one_by_one(c),
            0x0A => {
                for k in 0..4 {
                    let from = usize::from(word(c, 1 + 2 * k) & 0x1FF) * 8;
                    self.palettes[k] = [0, 2, 4, 6].map(|i| word(&self.stored, from + i));
                }
                let first = self.palettes[0][0];
                for p in &mut self.palettes {
                    p[0] = first;
                }
                if c[9] & 0x80 != 0 {
                    self.set(c[9] & 0x3F);
                }
                if c[9] & 0x40 != 0 {
                    self.mask = Mask::None;
                }
            }
            0x0B => self.transfer = Some((Transfer::Palettes, 3)),
            0x11 => {
                self.players = [1, 2, 1, 4][usize::from(c[1] & 3)];
                self.player &= self.players - 1;
            }
            // (Bit 1: for the Super Nintendo's own sprites.)
            0x13 => self.transfer = Some((Transfer::Tiles(c[1] & 1 != 0), 3)),
            0x14 => self.transfer = Some((Transfer::Frame, 3)),
            0x15 => self.transfer = Some((Transfer::Attributes, 3)),
            0x16 => {
                self.set(c[1] & 0x3F);
                if c[1] & 0x40 != 0 {
                    self.mask = Mask::None;
                }
            }
            0x17 => {
                self.mask = [Mask::None, Mask::Frozen, Mask::Black, Mask::Blank][usize::from(c[1] & 3)];
            }
            // Sounds and programs of the Super Nintendo's.
            _ => {}
        }
    }

    fn colours(&mut self, c: &[u8], which: [usize; 2]) {
        for p in &mut self.palettes {
            p[0] = word(c, 1);
        }
        for (k, p) in which.into_iter().enumerate() {
            for i in 0..3 {
                self.palettes[p][i + 1] = word(c, 3 + 6 * k + 2 * i);
            }
        }
    }

    fn square(&mut self, x: usize, y: usize, palette: u8) {
        if x < COLUMNS && y < ROWS {
            self.squares[y * COLUMNS + x] = palette & 3;
        }
    }

    fn blocks(&mut self, c: &[u8]) {
        for b in c[2..].as_chunks::<6>().0.iter().take(c[1].into()) {
            let [x1, y1, x2, y2] = [b[2], b[3], b[4], b[5]].map(|v| usize::from(v & 31));
            let [inside, mut edge, outside] = [b[1] & 3, b[1] >> 2 & 3, b[1] >> 4 & 3];
            let on = b[0] & 7;
            // The edge goes with what alone is given.
            match on {
                1 => edge = inside,
                4 => edge = outside,
                _ => {}
            }
            let edged = on & 2 != 0 || on == 1 || on == 4;
            for y in 0..ROWS {
                for x in 0..COLUMNS {
                    let within = (x1..=x2).contains(&x) && (y1..=y2).contains(&y);
                    let deep = x > x1 && x < x2 && y > y1 && y < y2;
                    let (set, palette) = match (within, deep) {
                        (true, true) => (on & 1 != 0, inside),
                        (true, false) => (edged, edge),
                        _ => (on & 4 != 0, outside),
                    };
                    if set {
                        self.square(x, y, palette);
                    }
                }
            }
        }
    }

    fn by_line(&mut self, c: &[u8]) {
        for &b in c[2..].iter().take(c[1].into()) {
            let (line, palette) = (usize::from(b & 31), b >> 5 & 3);
            if b & 0x80 != 0 {
                (0..COLUMNS).for_each(|x| self.square(x, line, palette));
            } else {
                (0..ROWS).for_each(|y| self.square(line, y, palette));
            }
        }
    }

    fn divide(&mut self, c: &[u8]) {
        let (after, before, on) = (c[1] & 3, c[1] >> 2 & 3, c[1] >> 4 & 3);
        let line = usize::from(c[2] & 31);
        for y in 0..ROWS {
            for x in 0..COLUMNS {
                let at = if c[1] & 0x40 != 0 { y } else { x };
                let palette = match at.cmp(&line) {
                    std::cmp::Ordering::Less => before,
                    std::cmp::Ordering::Equal => on,
                    std::cmp::Ordering::Greater => after,
                };
                self.square(x, y, palette);
            }
        }
    }

    fn one_by_one(&mut self, c: &[u8]) {
        let (mut x, mut y) = (usize::from(c[1]), usize::from(c[2]));
        let down = c[5] & 1 != 0;
        for k in 0..usize::from(word(c, 3)).min(COLUMNS * ROWS) {
            let Some(b) = c.get(6 + k / 4) else { return };
            self.square(x, y, b >> (6 - 2 * (k & 3)));
            if down {
                y += 1;
                if y >= ROWS {
                    (x, y) = (x + 1, 0);
                }
            } else {
                x += 1;
                if x >= COLUMNS {
                    (x, y) = (0, y + 1);
                }
            }
        }
    }

    fn set(&mut self, which: u8) {
        if which > 44 {
            return;
        }
        let from = usize::from(which) * 90;
        for (k, s) in self.squares.iter_mut().enumerate() {
            *s = self.sets[from + k / 4] >> (6 - 2 * (k & 3)) & 3;
        }
    }

    /// A picture was drawn: the values the console's screen gets, two bits of
    /// shade in each.
    pub fn picture(&mut self, drawn: &[u16]) {
        if let Some((what, left)) = self.transfer {
            self.transfer = (left > 1).then_some((what, left - 1));
            if left == 1 {
                self.receive(what, drawn);
            }
        }
        if self.mask == Mask::None {
            for (to, v) in self.shown.iter_mut().zip(drawn) {
                *to = (v & 3) as u8;
            }
        }
    }

    fn receive(&mut self, what: Transfer, drawn: &[u16]) {
        // As the tiles shown were in video memory.
        let mut data = vec![0; TRANSFER];
        for (k, b) in data.iter_mut().enumerate() {
            let (tile, line, plane) = (k >> 4, k >> 1 & 7, k & 1);
            let at = (tile / COLUMNS * 8 + line) * WIDTH + tile % COLUMNS * 8;
            *b = drawn[at..at + 8].iter().fold(0, |b, v| b << 1 | (v >> plane & 1) as u8);
        }
        match what {
            Transfer::Palettes => self.stored = data,
            Transfer::Attributes => self.sets = data,
            Transfer::Frame => self.frame = data,
            Transfer::Tiles(second) => {
                let at = if second { TRANSFER } else { 0 };
                self.tiles[at..at + TRANSFER].copy_from_slice(&data);
            }
        }
    }

    pub fn has_frame(&self) -> bool {
        !self.frame.is_empty()
    }

    fn game(&self, x: usize, y: usize) -> u16 {
        let palette = &self.palettes[usize::from(self.squares[y / 8 * COLUMNS + x / 8])];
        match self.mask {
            Mask::Black => 0,
            Mask::Blank => palette[0],
            _ => palette[usize::from(self.shown[y * WIDTH + x])],
        }
    }

    /// The frame's colour there; None: the game shows, or what is behind.
    fn around(&self, x: usize, y: usize) -> Option<u16> {
        let entry = word(&self.frame, (y / 8 * 32 + x / 8) * 2);
        let (mut px, mut py) = (x & 7, y & 7);
        if entry & 0x4000 != 0 {
            px = 7 - px;
        }
        if entry & 0x8000 != 0 {
            py = 7 - py;
        }
        let tile = &self.tiles[usize::from(entry & 0xFF) * 32..][..32];
        let bit = |at: usize| usize::from(tile[at] >> (7 - px) & 1);
        let colour = bit(2 * py) | bit(2 * py + 1) << 1 | bit(16 + 2 * py) << 2 | bit(17 + 2 * py) << 3;
        // (Palettes 4 to 6.)
        let palette = usize::from(entry >> 10 & 3);
        (colour != 0).then(|| word(&self.frame, 0x800 + (palette * 16 + colour) * 2))
    }

    /// The whole picture, 15-bit colours: with the frame around the game once
    /// it has one.
    pub fn colours_shown(&self) -> Vec<u16> {
        if !self.has_frame() {
            return (0..WIDTH * HEIGHT).map(|k| self.game(k % WIDTH, k / WIDTH)).collect();
        }
        let (left, top) = ((FULL_WIDTH - WIDTH) / 2, (FULL_HEIGHT - HEIGHT) / 2);
        (0..FULL_WIDTH * FULL_HEIGHT)
            .map(|k| {
                let (x, y) = (k % FULL_WIDTH, k / FULL_WIDTH);
                self.around(x, y).unwrap_or_else(|| {
                    if (left..left + WIDTH).contains(&x) && (top..top + HEIGHT).contains(&y) {
                        self.game(x - left, y - top)
                    } else {
                        self.palettes[0][0]
                    }
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(s: &mut Sgb, packet: &[u8]) {
        let mut before = 0x30;
        let mut line = |s: &mut Sgb, v: u8| {
            s.lines(before, v);
            before = v;
        };
        line(s, 0);
        line(s, 0x30);
        for k in 0..129 {
            let one = packet.get(k / 8).is_some_and(|b| b >> (k & 7) & 1 != 0);
            line(s, if one { 0x10 } else { 0x20 });
            line(s, 0x30);
        }
    }

    #[test]
    fn colours_and_squares() {
        let mut s = Sgb::new();
        send(&mut s, &[1, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 0]);
        assert_eq!(s.palettes[..2], [[1, 2, 3, 4], [1, 5, 6, 7]]);
        // The inside of a rectangle alone: its edge too.
        send(&mut s, &[4 << 3 | 1, 1, 1, 1, 2, 3, 4, 5]);
        assert_eq!(s.squares.iter().filter(|p| **p == 1).count(), 9);
        // Two packets.
        let mut long = vec![7 << 3 | 2, 0, 0, 80, 0, 0];
        long.resize(32, 0xFF);
        send(&mut s, &long[..16]);
        send(&mut s, &long[16..]);
        assert_eq!(s.squares.iter().filter(|p| **p == 3).count(), 80);
        let picture = vec![1; WIDTH * HEIGHT];
        s.picture(&picture);
        assert_eq!(s.colours_shown().len(), WIDTH * HEIGHT);
        assert_eq!(s.colours_shown()[WIDTH * HEIGHT - 1], 2);
    }

    #[test]
    fn a_frame_read_from_the_picture() {
        let mut s = Sgb::new();
        // Tiles of colour 15, all over, then a map of the last palette.
        send(&mut s, &[0x13 << 3 | 1]);
        let full = vec![3; WIDTH * HEIGHT];
        for _ in 0..3 {
            s.picture(&full);
        }
        send(&mut s, &[0x14 << 3 | 1]);
        for _ in 0..3 {
            s.picture(&full);
        }
        assert!(s.has_frame());
        let shown = s.colours_shown();
        assert_eq!(shown.len(), FULL_WIDTH * FULL_HEIGHT);
        // (Tile FF is in the second half, which is empty: what is behind.)
        assert_eq!(shown[0], FIRST[0]);
        assert!(s.is_whole());
    }

    #[test]
    fn four_controllers_in_turn() {
        let mut s = Sgb::new();
        send(&mut s, &[0x11 << 3 | 1, 3]);
        let first = s.id();
        for k in 1..=4 {
            s.lines(0x30, 0x10);
            s.lines(0x10, 0x30);
            assert_eq!(s.id(), 12 + (first - 12 + 4 - k) % 4);
        }
    }
}
