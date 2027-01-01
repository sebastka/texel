//! Cartridges: their memories, and the boards that give the console more of
//! it than it can address, count its lines and add to its sound.

mod bandai;
mod eeprom;
mod fk23;
mod flash;
mod header;
mod japan;
mod konami;
mod latch;
mod lines;
mod maps;
mod mmc1;
mod mmc2;
mod mmc3;
mod mmc5;
mod multi;
mod namco;
mod opll;
mod rambo;
mod simple;
mod sunsoft;
mod vrc5;

use serde::{Deserialize, Serialize};

pub use header::{Header, Mirroring};
pub use maps::{Maps, Screens};

use crate::Error;
use crate::codes::Code;
use crate::ppu::Tile;

/// When the picture's address lines may do what a board waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watch {
    /// The line that tells the two halves of the patterns apart goes up.
    Halves,
    /// A line of the picture starts.
    Lines,
    /// The address itself, while nothing is drawn.
    Names,
}

impl Watch {
    /// The next such dot of a line that is drawn, `dot` included. `back` and
    /// `front`: the background and the sprites use the second half;
    /// `tall`: sprites use either.
    pub fn next_dot(self, dot: u16, back: bool, front: bool, tall: bool) -> Option<u16> {
        match self {
            Self::Lines => (dot <= 4).then_some(4),
            Self::Names => None,
            Self::Halves => {
                let first = (back && dot <= 5).then_some(5);
                let sprites = if tall {
                    (dot <= 317).then(|| 261 + dot.saturating_sub(261).div_ceil(8) * 8)
                } else {
                    (front && dot <= 261).then_some(261)
                };
                let ahead = (back && dot <= 325).then_some(325);
                first.or(sprites).or(ahead)
            }
        }
    }
}

/// What a board does when written, read, or as time goes by. Its state is
/// all in `self`: `sync` makes the maps from it, also after a state is
/// loaded.
pub trait Board {
    fn sync(&self, maps: &mut Maps);

    /// A write from $4020 on; RAM there took it already. `now`: in cycles.
    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64);

    /// A read where there is no memory; `open`: what is on the lines.
    fn read(&mut self, _maps: &mut Maps, _at: u16, open: u8, _now: u64) -> u8 {
        open
    }

    /// Time went by, up to `now`.
    fn run(&mut self, _now: u64) {}

    /// When it next has something to say by itself.
    fn next(&self) -> u64 {
        u64::MAX
    }

    /// It asks for an interrupt.
    fn irq(&self) -> bool {
        false
    }

    fn watch(&self) -> Option<Watch> {
        None
    }

    /// An address of the picture's, at a time in dots.
    fn see(&mut self, _maps: &mut Maps, _at: u16, _time: u64) {}

    fn reset(&mut self) {}

    /// For those that listen: nothing but memory there.
    fn is_quiet(&self, _at: u16) -> bool {
        false
    }

    /// A card with a bar code goes by the reader: its digits. False: there
    /// is no reader, or no such code.
    fn scan(&mut self, _digits: &[u8], _now: u64) -> bool {
        false
    }

    /// It wants to know of writes below $8000 where there is RAM, and of
    /// reads everywhere.
    fn listens(&self) -> (bool, bool) {
        (false, false)
    }

    /// Writes to the picture's registers, which some boards watch.
    fn picture_register(&mut self, _maps: &mut Maps, _at: u16, _v: u8) {}

    /// A line starts to be drawn; the picture ended, or was turned off.
    fn line(&mut self) {}
    fn drawn(&mut self) {}

    /// It makes the background's tiles itself, or has to know of them.
    fn own_tiles(&self) -> bool {
        false
    }

    /// The tile at `v`, the `column`th of its line from the left.
    fn tile(&mut self, maps: &mut Maps, v: u16, second: bool, _column: u8, _line: u16) -> Tile {
        plain_tile(maps, v, second)
    }

    /// A sprite's row was read there.
    fn after_front(&mut self, _maps: &mut Maps, _at: u16) {}

    fn has_sound(&self) -> bool {
        false
    }

    /// Its sound up to `to`: the levels, as they change.
    fn play(&mut self, _to: u64, _out: &mut dyn FnMut(u64, i32)) {}

    /// Memory of its own that is kept with the console off, after (or
    /// without) the RAM's.
    fn kept(&self, _maps: &Maps) -> Vec<u8> {
        Vec::new()
    }

    fn kept_len(&self, maps: &Maps) -> usize {
        self.kept(maps).len()
    }

    fn keep(&mut self, _maps: &mut Maps, _data: &[u8]) {}

    /// Whether it was written since this was last asked.
    fn take_wrote(&mut self) -> bool {
        false
    }

    /// After a state is loaded: what it does not have, from before.
    fn take_fixed(&mut self, _other: &Self)
    where
        Self: Sized,
    {
    }

    /// Whether what is loaded may be used.
    fn is_whole(&self) -> bool {
        true
    }
}

/// The background's tile at `v`, as the picture reads it by itself.
pub fn plain_tile(maps: &Maps, v: u16, second: bool) -> Tile {
    let name = maps.back(0x2000 | v & 0xFFF);
    let attribute = maps.back(0x23C0 | v & 0xC00 | v >> 4 & 0x38 | v >> 2 & 7);
    let at = u16::from(second) << 12 | u16::from(name) << 4 | v >> 12 & 7;
    Tile {
        name,
        palette: attribute >> (v >> 4 & 4 | v & 2) & 3,
        low: maps.back(at),
        high: maps.back(at | 8),
    }
}

/// Whether a loaded state's times are close enough to go on from.
pub fn near(now: u64, times: &[u64]) -> bool {
    now < 1 << 60 && times.iter().all(|t| t.abs_diff(now) < 1 << 24)
}

macro_rules! boards {
    ($($name:ident: $board:ty,)*) => {
        #[derive(Clone, Serialize, Deserialize)]
        enum Any {
            $($name(Box<$board>),)*
        }

        /// The same on whichever board there is.
        macro_rules! each {
            ($on:expr, $b:ident => $what:expr) => {
                match $on {
                    $(Any::$name($b) => $what,)*
                }
            };
        }

        impl Any {
            /// False: they are not of the same kind.
            fn take_fixed(&mut self, other: &Self) -> bool {
                match (self, other) {
                    $((Self::$name(a), Self::$name(b)) => a.take_fixed(b),)*
                    _ => return false,
                }
                true
            }
        }
    };
}

boards! {
    Simple: simple::Simple,
    Mmc1: mmc1::Mmc1,
    Mmc2: mmc2::Mmc2,
    Mmc3: mmc3::Mmc3,
    Mmc5: mmc5::Mmc5,
    Early: konami::Early,
    Vrc4: konami::Vrc4,
    Vrc6: konami::Vrc6,
    Vrc7: konami::Vrc7,
    Bandai: bandai::Bandai,
    Namco: namco::Namco,
    Sunsoft: sunsoft::Sunsoft,
    Fme7: sunsoft::Fme7,
    Counter: japan::Counter,
    Taito: japan::Taito,
    X1: japan::X1,
    Multi: multi::Multi,
    Latch: latch::Latch,
    Flash: flash::Flash,
    Vrc5: vrc5::Vrc5,
    Rambo: rambo::Rambo,
    Fk23: fk23::Fk23,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Cart {
    pub maps: Maps,
    board: Any,
    /// The battery's memory changed.
    #[serde(skip)]
    pub written: bool,
    #[serde(skip)]
    pub watch: Option<Watch>,
    /// It makes the background's tiles itself.
    #[serde(skip)]
    pub own_tiles: bool,
    /// Some reads do something where there is memory too.
    #[serde(skip)]
    listens_low: bool,
    #[serde(skip)]
    listens: bool,
    /// Reads need more than the memory: the board listens, or there are codes.
    #[serde(skip)]
    slow: bool,
    /// What codes change: where, to what, and in place of what.
    #[serde(skip)]
    codes: Vec<(u16, u8, Option<u8>)>,
    #[serde(skip)]
    pub sounds: bool,
    /// Bytes of its RAM kept by a battery, and where they start.
    #[serde(skip)]
    saved: usize,
    #[serde(skip)]
    saved_at: usize,
}

impl Cart {
    pub fn new(file: &[u8], header: &Header) -> Result<Self, Error> {
        // (A file cut short: what is missing is empty.)
        let part = |from: usize, len: usize| {
            let from = from.min(file.len());
            let mut rom = file[from..file.len().min(from + len)].to_vec();
            rom.resize(len, 0xFF);
            rom
        };
        let prg = part(header.start, header.prg_rom);
        let chr = part(header.start + header.prg_rom, header.chr_rom);
        let mut maps = Maps::new(header, &prg, &chr);
        let board = Self::board(header).ok_or(Error::Board(header.mapper))?;
        each!(&board, b => b.sync(&mut maps));
        let ram_len = maps.ram_len();
        let mut cart = Self {
            maps,
            board,
            written: false,
            watch: None,
            own_tiles: false,
            listens_low: false,
            listens: false,
            slow: false,
            codes: Vec::new(),
            sounds: false,
            saved: if header.battery && !matches!(header.mapper, 30 | 111) {
                header.saved.min(ram_len)
            } else {
                0
            },
            // (With both kinds, the one without a battery comes last.)
            saved_at: 0,
        };
        cart.settle();
        Ok(cart)
    }

    fn board(header: &Header) -> Option<Any> {
        macro_rules! make {
            ($name:ident, $board:ty) => {
                Any::$name(Box::new(<$board>::new(header)))
            };
        }
        Some(match header.mapper {
            1 | 105 | 155 => make!(Mmc1, mmc1::Mmc1),
            5 => make!(Mmc5, mmc5::Mmc5),
            9 | 10 => make!(Mmc2, mmc2::Mmc2),
            16 | 153 | 157 | 159 => make!(Bandai, bandai::Bandai),
            18 | 32 | 65 => make!(Counter, japan::Counter),
            19 | 210 => make!(Namco, namco::Namco),
            21 | 22 | 23 | 25 => make!(Vrc4, konami::Vrc4),
            24 | 26 => make!(Vrc6, konami::Vrc6),
            33 | 48 => make!(Taito, japan::Taito),
            67 | 68 => make!(Sunsoft, sunsoft::Sunsoft),
            69 => make!(Fme7, sunsoft::Fme7),
            446 => make!(Multi, multi::Multi),
            30 => make!(Flash, flash::Flash),
            111 if header.chr_rom == 0 => make!(Flash, flash::Flash),
            64 | 158 => make!(Rambo, rambo::Rambo),
            176 => make!(Fk23, fk23::Fk23),
            547 => make!(Vrc5, vrc5::Vrc5),
            218 => Any::Latch(Box::new(latch::Latch::wired(header))),
            _ if latch::Latch::knows(header) => make!(Latch, latch::Latch),
            73 | 75 => make!(Early, konami::Early),
            80 | 82 | 207 | 552 => make!(X1, japan::X1),
            85 => make!(Vrc7, konami::Vrc7),
            m if mmc3::Mmc3::knows(m) => make!(Mmc3, mmc3::Mmc3),
            m if simple::Simple::knows(m) => make!(Simple, simple::Simple),
            _ => return None,
        })
    }

    /// What follows from the board and is not kept in a state.
    fn settle(&mut self) {
        self.watch = each!(&self.board, b => b.watch());
        self.own_tiles = each!(&self.board, b => b.own_tiles());
        (self.listens_low, self.listens) = each!(&self.board, b => b.listens());
        self.slow = self.listens || !self.codes.is_empty();
        self.sounds = each!(&self.board, b => b.has_sound());
    }

    /// Takes the ROMs of `other`, the same cartridge. False: this is not it.
    pub fn take_roms(&mut self, other: &mut Self) -> bool {
        // (Nothing of the other's is taken before all is checked.)
        let kept = |board: &Any| each!(board, b => b.kept_len(&other.maps));
        if !self.board.take_fixed(&other.board)
            || !each!(&self.board, b => b.is_whole())
            || kept(&self.board) != kept(&other.board)
            || !self.maps.take_roms(&mut other.maps)
        {
            return false;
        }
        (self.saved, self.saved_at) = (other.saved, other.saved_at);
        each!(&self.board, b => b.sync(&mut self.maps));
        self.settle();
        true
    }

    pub fn reset(&mut self) {
        each!(&mut self.board, b => {
            b.reset();
            b.sync(&mut self.maps);
        });
    }

    /// The byte there when it is memory and nothing else.
    #[inline]
    pub fn quick(&self, at: u16) -> Option<u8> {
        if self.slow {
            self.slow_quick(at)
        } else {
            self.maps.get(at)
        }
    }

    #[cold]
    fn slow_quick(&self, at: u16) -> Option<u8> {
        if self.listens && !each!(&self.board, b => b.is_quiet(at)) {
            return None;
        }
        self.maps.get(at).map(|v| self.patched(at, v))
    }

    /// With what codes change.
    fn patched(&self, at: u16, v: u8) -> u8 {
        let code = self.codes.iter().find(|c| c.0 == at && c.2.is_none_or(|old| old == v));
        code.map_or(v, |c| c.1)
    }

    pub fn set_codes(&mut self, codes: &[Code]) {
        self.codes = codes
            .iter()
            .filter_map(|c| match *c {
                Code::Rom { at, value, old } => Some((at, value, old)),
                Code::Ram { .. } => None,
            })
            .collect();
        self.slow = self.listens || !self.codes.is_empty();
    }

    pub fn scan(&mut self, digits: &[u8], now: u64) -> bool {
        each!(&mut self.board, b => b.scan(digits, now))
    }

    /// A code's, straight into the RAM.
    pub fn poke(&mut self, at: u16, v: u8) {
        self.maps.put(at, v);
    }

    pub fn read(&mut self, at: u16, open: u8, now: u64) -> u8 {
        let open = self.maps.get(at).unwrap_or(open);
        self.run(now);
        let v = each!(&mut self.board, b => b.read(&mut self.maps, at, open, now));
        if self.codes.is_empty() { v } else { self.patched(at, v) }
    }

    /// Writes RAM when that is all there is to it.
    pub fn quick_put(&mut self, at: u16, v: u8) -> bool {
        if at < 0x8000 && !self.listens_low && self.maps.put(at, v) {
            self.written |= self.saved > 0;
            return true;
        }
        false
    }

    pub fn write(&mut self, at: u16, v: u8, now: u64) {
        self.run(now);
        self.maps.put(at, v);
        // (Some have their RAM behind a board's own doors.)
        self.written |= self.saved > 0 && (0x6000..0x8000).contains(&at);
        each!(&mut self.board, b => {
            b.write(&mut self.maps, at, v, now);
            self.written |= b.take_wrote();
        });
    }

    pub fn run(&mut self, now: u64) {
        each!(&mut self.board, b => b.run(now));
    }

    pub fn next(&self) -> u64 {
        each!(&self.board, b => b.next())
    }

    pub fn irq(&self) -> bool {
        each!(&self.board, b => b.irq())
    }

    /// The picture's memory, for the background and the processor.
    pub fn back(&self, at: u16) -> u8 {
        self.maps.back(at)
    }

    pub fn front(&self, at: u16) -> u8 {
        self.maps.front(at)
    }

    pub fn picture_read(&mut self, at: u16) -> u8 {
        self.maps.back(at)
    }

    pub fn picture_write(&mut self, at: u16, v: u8) {
        self.maps.picture_put(at, v);
    }

    pub fn see(&mut self, at: u16, time: u64) {
        each!(&mut self.board, b => b.see(&mut self.maps, at, time));
    }

    pub fn tile(&mut self, v: u16, second: bool, column: u8, line: u16) -> Tile {
        each!(&mut self.board, b => b.tile(&mut self.maps, v, second, column, line))
    }

    pub fn after_front(&mut self, at: u16) {
        each!(&mut self.board, b => b.after_front(&mut self.maps, at));
    }

    pub fn line(&mut self) {
        each!(&mut self.board, b => b.line());
    }

    pub fn drawn(&mut self) {
        each!(&mut self.board, b => b.drawn());
    }

    pub fn picture_register(&mut self, at: u16, v: u8) {
        each!(&mut self.board, b => b.picture_register(&mut self.maps, at, v));
    }

    pub fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        each!(&mut self.board, b => b.play(to, out));
    }

    fn kept(&self) -> Vec<u8> {
        each!(&self.board, b => b.kept(&self.maps))
    }

    fn kept_len(&self) -> usize {
        each!(&self.board, b => b.kept_len(&self.maps))
    }

    pub fn battery_size(&self) -> usize {
        self.saved + self.kept_len()
    }

    pub fn battery(&self) -> Vec<u8> {
        let ram = &self.maps.prg.ram()[self.saved_at..][..self.saved];
        [ram, &self.kept()].concat()
    }

    pub fn is_battery_size(&self, len: usize) -> bool {
        let size = self.battery_size();
        // (Some emulators write 8 KB at least, or what the whole RAM is.)
        size > 0 && (len == size || self.saved > 0 && (len == 0x2000 && size < len || len == self.maps.ram_len()))
    }

    pub fn set_battery(&mut self, data: &[u8]) -> bool {
        if !self.is_battery_size(data.len()) {
            return false;
        }
        let (ram, own) = data.split_at(self.saved.min(data.len()));
        self.maps.restore(self.saved_at, ram);
        if !own.is_empty() && own.len() == self.kept_len() {
            each!(&mut self.board, b => b.keep(&mut self.maps, own));
        }
        true
    }
}
