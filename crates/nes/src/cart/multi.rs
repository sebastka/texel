//! Boards that put a simpler one's banks anywhere in a large ROM: new
//! releases of old games, and many games in one.

use serde::{Deserialize, Serialize};

use super::mmc1::Mmc1;
use super::mmc3::Mmc3;
use super::simple::Simple;
use super::{Board, Header, Maps, Screens, Watch};

#[derive(Clone, Serialize, Deserialize)]
enum Inner {
    Simple(Box<Simple>),
    Mmc1(Box<Mmc1>),
    Mmc3(Box<Mmc3>),
}

macro_rules! inner {
    ($on:expr, $b:ident => $what:expr) => {
        match $on {
            Inner::Simple($b) => $what,
            Inner::Mmc1($b) => $what,
            Inner::Mmc3($b) => $what,
        }
    };
}

/// Mapper 446: a programmable chip that becomes one of several boards.
#[derive(Clone, Serialize, Deserialize)]
pub struct Multi {
    sub: u8,
    outer: [u8; 8],
    inner: Inner,
}

/// What the inner board believes the cartridge to be.
fn like(mapper: u16) -> Header {
    Header {
        mapper,
        submapper: 0,
        prg_rom: 0x4_0000,
        chr_rom: 0,
        ram: 0x2000,
        saved: 0,
        chr_ram: 0x2_0000,
        chr_saved: 0,
        battery: false,
        mirroring: super::Mirroring::Horizontal,
        alternative: false,
        side: false,
        region: None,
        nes2: true,
        expansion: 0,
        start: 0,
    }
}

impl Multi {
    pub fn new(header: &Header) -> Self {
        Self {
            sub: header.submapper,
            outer: [0; 8],
            inner: Inner::Simple(Box::new(Simple::new(&like(2)))),
        }
    }

    fn choose(&mut self) {
        let mapper = match (self.sub, self.outer[0] & 0x1F) {
            (0, 1) | (_, 5..=7) => 1,
            (0, _) | (_, 0) => 2,
            (_, 1 | 9 | 0xD) => 4,
            (_, 2) => 34,
            (_, 3) => 3,
            (_, 4) => 7,
            (_, 8) => 66,
            (_, 0xB) => 152,
            (_, 0xE) => 118,
            (_, 0xF) => 189,
            _ => 2,
        };
        let header = like(mapper);
        self.inner = match mapper {
            1 => Inner::Mmc1(Box::new(Mmc1::new(&header))),
            4 | 118 | 189 => Inner::Mmc3(Box::new(Mmc3::new(&header))),
            _ => Inner::Simple(Box::new(Simple::new(&header))),
        };
    }
}

impl Board for Multi {
    fn sync(&self, maps: &mut Maps) {
        let o = self.outer.map(usize::from);
        let inner = if self.sub == 2 { o[3] } else { !o[3] & 0xFF };
        let chr = match o[4] >> 4 & 3 {
            0 | 1 => 0x4_0000,
            2 => 0x2_0000,
            _ => 0x8000,
        };
        maps.window_prg((o[2] << 8 | o[1]) * 0x2000, (inner + 1).next_power_of_two() * 0x2000);
        maps.window_chr((o[6] & 0x1F) * 0x2000, chr);
        if matches!(self.inner, Inner::Simple(_)) {
            maps.screens(if o[4] & 1 != 0 {
                Screens::Vertical
            } else {
                Screens::Horizontal
            });
        }
        inner!(&self.inner, b => b.sync(maps));
        if o[5] & 4 != 0 {
            maps.protect_chr();
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64) {
        if at & 0xF000 == 0x5000 && self.outer[0] & 0x80 == 0 {
            let n = usize::from(at & 7);
            self.outer[n] = v;
            if n == 0 {
                self.choose();
            }
        } else {
            inner!(&mut self.inner, b => b.write(maps, at, v, now));
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        inner!(&mut self.inner, b => b.run(now));
    }

    fn next(&self) -> u64 {
        inner!(&self.inner, b => b.next())
    }

    fn irq(&self) -> bool {
        inner!(&self.inner, b => b.irq())
    }

    fn watch(&self) -> Option<Watch> {
        Some(Watch::Halves)
    }

    fn see(&mut self, maps: &mut Maps, at: u16, time: u64) {
        inner!(&mut self.inner, b => b.see(maps, at, time));
    }

    fn reset(&mut self) {
        self.outer = [0; 8];
        self.choose();
    }

    fn listens(&self) -> (bool, bool) {
        (true, false)
    }
}
