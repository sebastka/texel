//! The four channels that copy memory while the processor waits.

use serde::{Deserialize, Serialize};

pub mod start {
    pub const AT_ONCE: u16 = 0;
    pub const VBLANK: u16 = 1;
    pub const HBLANK: u16 = 2;
    /// The sound's (1, 2), or lines of video (3).
    pub const SPECIAL: u16 = 3;
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Channel {
    pub source: u32,
    pub target: u32,
    pub length: u16,
    pub control: u16,
    /// As they are while it runs.
    pub from: u32,
    pub to: u32,
    pub left: u32,
    /// The last value read: what it writes when it reads nothing.
    pub latch: u32,
    /// For the sound: four words to the same place.
    pub sound: bool,
    /// The next access to the cartridge does not go on from one before.
    pub first: bool,
}

impl Channel {
    pub fn is_on(&self) -> bool {
        self.control & 0x8000 != 0
    }

    pub fn starts(&self) -> u16 {
        self.control >> 12 & 3
    }

    pub fn words(&self) -> bool {
        self.sound || self.control & 0x400 != 0
    }

    pub fn repeats(&self) -> bool {
        self.control & 0x200 != 0
    }

    fn count(&self, n: usize) -> u32 {
        let most = if n == 3 { 0x1_0000 } else { 0x4000 };
        match u32::from(self.length) & (most - 1) {
            0 => most,
            count => count,
        }
    }

    /// It was turned on: what was written is taken.
    pub fn take(&mut self, n: usize) {
        self.sound = (n == 1 || n == 2) && self.starts() == start::SPECIAL;
        let align = if self.words() { !3 } else { !1 };
        // (Channel 0 cannot read the cartridge, nor the first three write
        // there.)
        let (sources, targets) = match n {
            0 => (0x07FF_FFFF, 0x07FF_FFFF),
            3 => (0x0FFF_FFFF, 0x0FFF_FFFF),
            _ => (0x0FFF_FFFF, 0x07FF_FFFF),
        };
        self.from = self.source & sources & align;
        self.to = self.target & targets & align;
        self.begin(n);
    }

    /// A round starts.
    pub fn begin(&mut self, n: usize) {
        self.left = if self.sound { 4 } else { self.count(n) };
    }

    /// For the next round, after one.
    pub fn renew(&mut self, n: usize) {
        if self.control >> 5 & 3 == 3 && !self.sound {
            let align = if self.words() { !3 } else { !1 };
            self.to = self.target & align & if n == 3 { 0x0FFF_FFFF } else { 0x07FF_FFFF };
        }
        self.begin(n);
    }

    /// After each unit.
    pub fn advance(&mut self) {
        let size = if self.words() { 4 } else { 2 };
        let moved = |at: u32, how: u16| match how {
            0 | 3 => at.wrapping_add(size),
            1 => at.wrapping_sub(size),
            _ => at,
        };
        // (The cartridge only counts up.)
        let how = if (0x0800_0000..0x0E00_0000).contains(&self.from) {
            0
        } else {
            self.control >> 7 & 3
        };
        self.from = moved(self.from, how);
        if !self.sound {
            self.to = moved(self.to, self.control >> 5 & 3);
        }
        self.left -= 1;
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Dma {
    pub channels: [Channel; 4],
    /// Those that run as soon as the bus is free, by number.
    pub ready: u8,
    /// One runs.
    pub busy: bool,
    /// Asked for, with when they become ready.
    pub asked: [u64; 4],
    /// The last value any read.
    pub latch: u32,
}

impl Dma {
    /// A save state's copies end.
    pub fn is_whole(&self) -> bool {
        !self.busy && self.channels.iter().all(|c| c.left <= 0x1_0000) && self.ready < 16
            // (One that is ready has something to copy.)
            && (0..4).all(|n| self.ready >> n & 1 == 0 || self.channels[n].left > 0)
    }
}
