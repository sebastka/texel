//! Bandai's chips, with the little memories and the bar codes around them.

use serde::{Deserialize, Serialize};

use super::eeprom::Eeprom;
use super::{Board, Header, Maps, Screens};

#[derive(Clone, Serialize, Deserialize)]
pub struct Bandai {
    mapper: u16,
    /// The first chip (registers from $6000 on), the later one (from $8000
    /// on), or either when it is not known.
    first: bool,
    later: bool,
    chr: [u8; 8],
    prg: u8,
    screens: u8,
    control: u8,
    latch: u16,
    count: u16,
    on: bool,
    irq: bool,
    time: u64,
    /// The console side's memory (or the only one), and the cartridge's.
    memory: Option<Eeprom>,
    small: Option<Eeprom>,
    /// A bar code going by: its light and dark parts, and since when.
    bars: Vec<bool>,
    since: u64,
    wrote: bool,
}

/// Cycles a bar of a bar code takes.
const BAR: u64 = 1000;

impl Bandai {
    pub fn new(header: &Header) -> Self {
        let (mapper, sub) = (header.mapper, header.submapper);
        let kept = header.saved.max(header.ram);
        Self {
            mapper,
            first: mapper == 16 && sub != 5,
            later: mapper != 16 || sub != 4,
            chr: [0; 8],
            prg: 0,
            screens: 0,
            control: 0,
            latch: 0,
            count: 0,
            on: false,
            irq: false,
            time: 0,
            memory: (mapper == 157 || mapper == 16 && sub != 4 && kept > 0).then(|| Eeprom::new(256)),
            small: (mapper == 159 || mapper == 157 && kept > 0).then(|| Eeprom::new(128)),
            bars: Vec::new(),
            since: 0,
            wrote: false,
        }
    }
}

impl Board for Bandai {
    /// A card with a bar code goes by the reader.
    fn scan(&mut self, digits: &[u8], now: u64) -> bool {
        const LEFT: [u8; 10] = [0x0D, 0x19, 0x13, 0x3D, 0x23, 0x31, 0x2F, 0x3B, 0x37, 0x0B];
        /// Which of the left digits are drawn the other way, by the first.
        const ODD: [u8; 10] = [0x00, 0x0B, 0x0D, 0x0E, 0x13, 0x19, 0x1C, 0x15, 0x16, 0x1A];
        if self.mapper != 157 || !matches!(digits.len(), 8 | 13) {
            return false;
        }
        let mut bars = vec![false; 33];
        let mut draw = |bits: u8, n: u8| bars.extend((0..n).rev().map(|i| bits >> i & 1 != 0));
        let long = digits.len() == 13;
        let parity = if long { ODD[usize::from(digits[0] % 10)] } else { 0 };
        let rest = if long { &digits[1..] } else { digits };
        let half = rest.len() / 2;
        draw(0b101, 3);
        for (i, d) in rest.iter().enumerate() {
            if i == half {
                draw(0b01010, 5);
            }
            let left = LEFT[usize::from(d % 10)];
            let bits = if i >= half {
                !left & 0x7F
            } else if long && parity >> (half - 1 - i) & 1 != 0 {
                (!left & 0x7F).reverse_bits() >> 1
            } else {
                left
            };
            draw(bits, 7);
        }
        draw(0b101, 3);
        bars.extend([false; 33]);
        self.bars = bars;
        self.since = now;
        true
    }

    fn sync(&self, maps: &mut Maps) {
        let outer = if self.mapper == 153 {
            i32::from(self.chr[0] & 1) << 4
        } else {
            0
        };
        maps.rom16(0x8000, outer | i32::from(self.prg & 15));
        maps.rom16(0xC000, outer | 15);
        maps.screens(Screens::usual(self.screens));
        if maps.has_pattern_rom() {
            (0..8).for_each(|i| maps.chr1(i, i32::from(self.chr[i])));
        } else {
            maps.chr8(0);
        }
        if self.mapper == 153 && self.control & 0x20 != 0 {
            maps.ram8(0x6000, 0, true);
        } else {
            maps.none(0x6000, 2);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        let low = at & 0xE000 == 0x6000;
        if !(low && self.first || at >= 0x8000 && self.later) {
            return;
        }
        match at & 15 {
            n @ 0..8 => {
                self.chr[usize::from(n)] = v;
                if self.mapper == 157
                    && n < 4
                    && let Some(m) = &mut self.small
                {
                    self.wrote |= m.set(v & 8 != 0, self.control & 0x40 != 0);
                }
            }
            8 => self.prg = v,
            9 => self.screens = v & 3,
            0xA => {
                self.on = v & 1 != 0;
                self.irq = false;
                if !low {
                    self.count = self.latch;
                }
                if self.on && self.count == 0 {
                    self.irq = true;
                }
                return;
            }
            n @ (0xB | 0xC) => {
                let to = if low { &mut self.count } else { &mut self.latch };
                *to = if n == 0xB {
                    *to & 0xFF00 | u16::from(v)
                } else {
                    *to & 0xFF | u16::from(v) << 8
                };
                return;
            }
            0xD => {
                self.control = v;
                let (clock, wire) = (v & 0x20 != 0, v & 0x40 != 0);
                if let Some(m) = &mut self.memory {
                    self.wrote |= m.set(clock, wire);
                }
                if let Some(m) = &mut self.small {
                    let clock = if self.mapper == 157 {
                        self.chr[0] & 8 != 0
                    } else {
                        clock
                    };
                    self.wrote |= m.set(clock, wire);
                }
            }
            _ => return,
        }
        self.sync(maps);
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, now: u64) -> u8 {
        if at & 0xE000 != 0x6000 || self.mapper == 153 {
            return open;
        }
        let out = |m: &Option<Eeprom>| m.as_ref().is_none_or(|m| m.out);
        let mut v = open & 0xEF | u8::from(out(&self.memory) && out(&self.small)) << 4;
        if self.mapper == 157 {
            let bar = now.saturating_sub(self.since) / BAR;
            // (Without a card it is as dark as a bar.)
            let light = self.bars.get(bar as usize).is_some_and(|dark| !dark);
            v = v & 0xF7 | u8::from(light) << 3;
        }
        v
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.on {
            self.irq |= went > 0 && went >= u64::from(self.count) && self.count > 0;
            self.count = self.count.wrapping_sub(went as u16);
        }
    }

    fn next(&self) -> u64 {
        if self.on && self.count > 0 && !self.irq {
            self.time + u64::from(self.count)
        } else {
            u64::MAX
        }
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn kept(&self, _maps: &Maps) -> Vec<u8> {
        [&self.memory, &self.small]
            .into_iter()
            .flatten()
            .flat_map(|m| m.data.iter().copied())
            .collect()
    }

    fn keep(&mut self, _maps: &mut Maps, mut data: &[u8]) {
        for m in [&mut self.memory, &mut self.small].into_iter().flatten() {
            let (mine, rest) = data.split_at(m.data.len().min(data.len()));
            m.data[..mine.len()].copy_from_slice(mine);
            data = rest;
        }
    }

    fn take_wrote(&mut self) -> bool {
        std::mem::take(&mut self.wrote)
    }

    fn is_whole(&self) -> bool {
        self.memory.as_ref().is_none_or(|m| m.is_whole(256))
            && self.small.as_ref().is_none_or(|m| m.is_whole(128))
            && self.bars.len() < 1000
            && self.time < 1 << 60
    }
}
