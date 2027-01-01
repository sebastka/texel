//! Namco's 163, with its little wave tables, and its simpler siblings.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens};
use crate::bytes::Bytes;

/// Cycles to go through one of the voices.
const TURN: u64 = 15;

#[derive(Clone, Serialize, Deserialize)]
pub struct Namco {
    /// The 163 itself.
    full: bool,
    /// Of its siblings, the 340, which chooses the screens.
    screens: bool,
    regs: [u8; 16],
    count: u16,
    irq: bool,
    time: u64,
    ram: Bytes<128>,
    at: u8,
    kept: bool,
    wrote: bool,
    /// Of a step of the waves: how loud differs from game to game.
    #[serde(skip)]
    loud: i32,
    voice: u8,
    levels: [i16; 8],
    next_voice: u64,
}

impl Namco {
    pub fn new(header: &Header) -> Self {
        Self {
            full: header.mapper == 19,
            screens: header.mapper == 210 && (header.submapper == 2 || header.submapper == 0 && !header.battery),
            regs: [0; 16],
            count: 0,
            irq: false,
            time: 0,
            ram: Bytes::default(),
            at: 0,
            kept: header.mapper == 19 && header.battery,
            wrote: false,
            loud: if header.mapper == 19 {
                loudness(header.submapper)
            } else {
                0
            },
            voice: 0,
            levels: [0; 8],
            next_voice: TURN,
        }
    }

    fn voices(&self) -> u8 {
        (self.ram[0x7F] >> 4 & 7) + 1
    }

    fn level(&self) -> i32 {
        if self.regs[12] & 0x40 != 0 {
            return 0;
        }
        let n = i32::from(self.voices());
        let sum: i32 = self.levels[8 - n as usize..].iter().map(|l| i32::from(*l)).sum();
        sum * self.loud / n
    }

    /// A step of a voice: its place in the wave moves, and its level.
    fn turn(&mut self) {
        let n = self.voices();
        self.voice = if self.voice >= n - 1 { 0 } else { self.voice + 1 };
        let which = 7 - usize::from(self.voice);
        let base = 0x40 + 8 * which;
        let r: [u8; 8] = *self.ram[base..].first_chunk().unwrap();
        let pitch = u32::from(r[4] & 3) << 16 | u32::from(r[2]) << 8 | u32::from(r[0]);
        let phase = u32::from(r[5]) << 16 | u32::from(r[3]) << 8 | u32::from(r[1]);
        let length = 256 - u32::from(r[4] & 0xFC);
        let phase = (phase + pitch) % (length << 16);
        let [low, middle, high, _] = phase.to_le_bytes();
        (self.ram[base + 1], self.ram[base + 3], self.ram[base + 5]) = (low, middle, high);
        let at = high.wrapping_add(r[6]);
        let sample = self.ram[usize::from(at >> 1)] >> (4 * (at & 1)) & 15;
        self.levels[which] = (i16::from(sample) - 8) * i16::from(r[7] & 15);
    }

    fn step_address(&mut self) {
        if self.at & 0x80 != 0 && self.at != 0xFF {
            self.at += 1;
        }
    }
}

/// By the resistor of the cartridge, as the variants of the board tell.
fn loudness(variant: u8) -> i32 {
    match variant {
        1 | 2 => 0,
        3 => 53,
        4 => 89,
        5 => 116,
        _ => 60,
    }
}

impl Board for Namco {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        for (i, bank) in r[12..15].iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, bank & 0x3F);
        }
        maps.rom8(0xE000, -1);
        if !self.full {
            (0..8).for_each(|i| maps.chr1(i, r[i]));
            if self.screens {
                maps.screens(
                    [Screens::First, Screens::Vertical, Screens::Second, Screens::Horizontal][(r[12] >> 6) as usize],
                );
            }
            // (A memory of 2 KB repeats.)
            maps.ram8(0x6000, 0, self.regs[8] & 1 != 0);
            return;
        }
        for (i, bank) in r[..12].iter().enumerate() {
            let inside = *bank >= 0xE0 && (i >= 8 || r[13] >> (6 + i / 4) & 1 == 0);
            match (i, inside) {
                (0..8, true) => maps.chr_page(i, maps.screen_page(*bank as usize & 1)),
                (0..8, false) => maps.chr1(i, *bank),
                (_, true) => maps.screen(i - 8, *bank as usize & 1),
                _ => maps.screen_rom(i - 8, *bank),
            }
        }
        // (Protected by quarters: pages of 4 KB are fine enough for what
        // the games do.)
        let lock = self.regs[15];
        for i in 0..2 {
            let open = lock & 0xF0 == 0x40 && lock >> (2 * i) & 3 != 3;
            maps.ram4(0x6000 + 0x1000 * i, i32::from(i), open);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        match at >> 11 {
            9 if self.full => {
                let i = usize::from(self.at & 0x7F);
                self.ram[i] = v;
                self.wrote = true;
                self.step_address();
            }
            10 if self.full => {
                self.count = self.count & 0xFF00 | u16::from(v);
                self.irq = false;
            }
            11 if self.full => {
                self.count = self.count & 0xFF | u16::from(v) << 8;
                self.irq = false;
            }
            n @ 16.. => {
                if n == 31 {
                    self.at = v;
                }
                let n = usize::from(n - 16);
                if self.regs[n] != v || n >= 12 {
                    self.regs[n] = v;
                    self.sync(maps);
                }
            }
            _ => {}
        }
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        match at >> 11 {
            9 if self.full => {
                let v = self.ram[usize::from(self.at & 0x7F)];
                self.step_address();
                v
            }
            10 if self.full => self.count as u8,
            11 if self.full => (self.count >> 8) as u8 & 0x7F,
            _ => open,
        }
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.count & 0x8000 != 0 {
            let left = u64::from(0xFFFF - self.count);
            if left > 0 && went >= left {
                self.irq = true;
            }
            self.count += went.min(left) as u16;
        }
    }

    fn next(&self) -> u64 {
        if self.count & 0x8000 != 0 && self.count != 0xFFFF {
            self.time + u64::from(0xFFFF - self.count)
        } else {
            u64::MAX
        }
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn has_sound(&self) -> bool {
        self.loud != 0
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        // (Never far behind, but in a damaged state.)
        self.next_voice = self.next_voice.max(to.saturating_sub(1 << 20));
        while self.next_voice <= to {
            if self.regs[12] & 0x40 == 0 {
                self.turn();
            }
            out(self.next_voice, self.level());
            self.next_voice += TURN;
        }
    }

    fn kept(&self, _maps: &Maps) -> Vec<u8> {
        if self.kept { self.ram.to_vec() } else { Vec::new() }
    }

    fn keep(&mut self, _maps: &mut Maps, data: &[u8]) {
        for (to, v) in self.ram.iter_mut().zip(data) {
            *to = *v;
        }
    }

    fn take_wrote(&mut self) -> bool {
        std::mem::take(&mut self.wrote) && self.kept
    }

    fn is_whole(&self) -> bool {
        // (Without sound, that time stands still.)
        self.next_voice < 1 << 60 && self.time < 1 << 60
    }

    fn take_fixed(&mut self, other: &Self) {
        self.loud = other.loud;
    }
}
