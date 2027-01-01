//! Nintendo's MMC5: memory of its own for larger pictures, a screen split
//! down the middle, lines counted by what the picture reads, two more
//! pulses, samples, and a multiplier.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Watch, plain_tile};
use crate::apu::{Pulse, pulses_level, samples_level};
use crate::ppu::Tile;

#[derive(Clone, Serialize, Deserialize)]
pub struct Mmc5 {
    prg_mode: u8,
    chr_mode: u8,
    protect: [u8; 2],
    inside: u8,
    screens: u8,
    fill: [u8; 2],
    prg: [u8; 5],
    /// The sprites' eight banks, and the background's four.
    chr: [u16; 12],
    high: u8,
    split: [u8; 3],
    compare: u8,
    enabled: bool,
    pending: bool,
    drawing: bool,
    line: u8,
    factors: [u8; 2],
    /// What it knows of the picture's registers.
    tall: bool,
    shown: bool,
    /// The memory is one chip of 32 KB or more, and not two small ones.
    small_ram: bool,
    pulses: [Pulse; 2],
    sample: u8,
    beat: u64,
    time: u64,
}

/// Cycles between two steps of its notes.
const BEAT: u64 = 7457;

impl Mmc5 {
    pub fn new(header: &Header) -> Self {
        Self {
            prg_mode: 3,
            chr_mode: 3,
            protect: [0; 2],
            inside: 0,
            screens: 0,
            fill: [0; 2],
            prg: [0, 0, 0, 0, 0xFF],
            chr: [0; 12],
            high: 0,
            split: [0; 3],
            compare: 0,
            enabled: false,
            pending: false,
            drawing: false,
            line: 0,
            factors: [0xFF; 2],
            tall: false,
            shown: false,
            small_ram: header.ram + header.saved == 0x4000,
            pulses: [Pulse::plain(), Pulse::plain()],
            sample: 0,
            beat: BEAT,
            time: 0,
        }
    }

    fn sync_prg(&self, maps: &mut Maps) {
        let write = self.protect == [2, 1];
        let ram = |bank: u8| {
            let bank = i32::from(bank & 15);
            if self.small_ram { bank >> 2 & 1 } else { bank }
        };
        maps.ram8(0x6000, ram(self.prg[0]), write);
        // Each 8 KB: its register, and how many of its low bits the address
        // takes the place of.
        let slots: [(usize, i32); 4] = match self.prg_mode {
            0 => [(4, 3); 4],
            1 => [(2, 1), (2, 1), (4, 1), (4, 1)],
            2 => [(2, 1), (2, 1), (3, 0), (4, 0)],
            _ => [(1, 0), (2, 0), (3, 0), (4, 0)],
        };
        for (i, (reg, low)) in slots.into_iter().enumerate() {
            let at = 0x8000 + 0x2000 * i as u16;
            let v = self.prg[reg];
            let bank = v & !(low as u8) | (i as u8 & low as u8);
            if reg == 4 || v & 0x80 != 0 {
                maps.rom8(at, i32::from(bank & 0x7F));
            } else {
                maps.ram8(at, ram(bank), write);
            }
        }
    }

    /// The pattern page of 1 KB in a slot, for sprites or the background.
    fn page(&self, slot: usize, back: bool) -> i32 {
        let size = 8 >> self.chr_mode;
        let reg = slot | (size - 1);
        let bank = self.chr[if back { 8 + (reg & 3) } else { reg }];
        i32::from(bank) * size as i32 + (slot & (size - 1)) as i32
    }

    fn sync_chr(&self, maps: &mut Maps) {
        for i in 0..8 {
            maps.back1(i, self.page(i, self.tall));
            maps.front1(i, self.page(i, false));
        }
    }

    fn sync_screens(&self, maps: &mut Maps) {
        for i in 0..4 {
            let page = match self.screens >> (2 * i) & 3 {
                2 if self.inside < 2 => maps.inside_page(0, true),
                2 => maps.inside_page(2, false),
                3 => maps.inside_page(1, false),
                n => maps.screen_page(usize::from(n)),
            };
            maps.screen_to(i, page);
        }
    }

    fn paint(&self, maps: &mut Maps) {
        let at = maps.inside_at() + 0x400;
        maps.chr.data[at..at + 0x3C0].fill(self.fill[0]);
        maps.chr.data[at + 0x3C0..at + 0x400].fill((self.fill[1] & 3) * 0x55);
    }

    fn is_split(&self, column: u8) -> bool {
        let edge = self.split[0] & 0x1F;
        self.split[0] & 0x80 != 0 && self.inside < 2 && self.shown && (column >= edge) == (self.split[0] & 0x40 != 0)
    }

    fn sound_level(&self) -> i32 {
        -pulses_level(self.pulses[0].level() + self.pulses[1].level()) - samples_level(self.sample)
    }
}

impl Board for Mmc5 {
    fn sync(&self, maps: &mut Maps) {
        self.sync_prg(maps);
        self.sync_chr(maps);
        self.sync_screens(maps);
        self.paint(maps);
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        match at {
            0x5000..0x5008 => {
                if at & 3 != 1 {
                    self.pulses[usize::from(at >> 2 & 1)].write(at & 3, v, false);
                }
            }
            0x5011 if v != 0 => self.sample = v,
            0x5015 => {
                self.pulses[0].enable(v & 1 != 0);
                self.pulses[1].enable(v & 2 != 0);
            }
            0x5100 => {
                self.prg_mode = v & 3;
                self.sync_prg(maps);
            }
            0x5101 => {
                self.chr_mode = v & 3;
                self.sync_chr(maps);
            }
            0x5102 | 0x5103 => {
                self.protect[usize::from(at & 1)] = v & 3;
                self.sync_prg(maps);
            }
            0x5104 => {
                self.inside = v & 3;
                self.sync_screens(maps);
            }
            0x5105 => {
                self.screens = v;
                self.sync_screens(maps);
            }
            0x5106 | 0x5107 => {
                self.fill[usize::from(at & 1)] = v;
                self.paint(maps);
            }
            0x5113..0x5118 => {
                self.prg[usize::from(at - 0x5113)] = v;
                self.sync_prg(maps);
            }
            0x5120..0x512C => {
                self.chr[usize::from(at & 15)] = u16::from(self.high & 3) << 8 | u16::from(v);
                self.sync_chr(maps);
            }
            0x5130 => self.high = v,
            0x5200..0x5203 => self.split[usize::from(at & 3)] = v,
            0x5203 => self.compare = v,
            0x5204 => self.enabled = v & 0x80 != 0,
            0x5205 | 0x5206 => self.factors[usize::from(at - 0x5205)] = v,
            0x5C00..0x6000 if self.inside != 3 => {
                // (The first two modes take writes while drawing only, and
                // put zeros otherwise.)
                let v = if self.inside < 2 && !self.drawing { 0 } else { v };
                let i = maps.inside_at() + usize::from(at & 0x3FF);
                maps.chr.data[i] = v;
            }
            _ => {}
        }
    }

    fn read(&mut self, maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        match at {
            0x5010 => 0,
            0x5015 => u8::from(self.pulses[0].is_on()) | u8::from(self.pulses[1].is_on()) << 1,
            0x5204 => {
                let v = u8::from(self.pending) << 7 | u8::from(self.drawing) << 6;
                self.pending = false;
                v
            }
            0x5205 | 0x5206 => {
                let product = u16::from(self.factors[0]) * u16::from(self.factors[1]);
                product.to_le_bytes()[usize::from(at - 0x5205)]
            }
            0x5C00..0x6000 if self.inside >= 2 => maps.chr.data[maps.inside_at() + usize::from(at & 0x3FF)],
            _ => open,
        }
    }

    fn irq(&self) -> bool {
        self.pending && self.enabled
    }

    fn watch(&self) -> Option<Watch> {
        Some(Watch::Lines)
    }

    fn line(&mut self) {
        if !self.drawing {
            self.drawing = true;
            self.line = 0;
            self.pending = false;
        } else {
            self.line = self.line.wrapping_add(1);
            self.pending |= self.line == self.compare && self.compare != 0;
        }
    }

    fn drawn(&mut self) {
        self.drawing = false;
        self.pending = false;
    }

    fn picture_register(&mut self, maps: &mut Maps, at: u16, v: u8) {
        match at {
            0x2000 => {
                let tall = v & 0x20 != 0;
                if tall != self.tall {
                    self.tall = tall;
                    self.sync_chr(maps);
                }
            }
            0x2001 => self.shown = v & 0x18 != 0,
            _ => {}
        }
    }

    fn own_tiles(&self) -> bool {
        true
    }

    fn tile(&mut self, maps: &mut Maps, v: u16, second: bool, column: u8, line: u16) -> Tile {
        let inside = maps.inside_at();
        if self.is_split(column) {
            let mut y = line + u16::from(self.split[1]);
            if y >= 240 && self.split[1] < 240 {
                y -= 240;
            }
            let y = y & 0xFF;
            let x = u16::from(column) & 31;
            let name = maps.chr.data[inside + usize::from((y >> 3) * 32 + x)];
            let attribute = maps.chr.data[inside + usize::from(0x3C0 + (y >> 5) * 8 + (x >> 2))];
            let palette = attribute >> (y >> 2 & 4 | x & 2) & 3;
            return wide_tile(maps, name, palette, i32::from(self.split[2]), y & 7);
        }
        if self.inside != 1 || !self.shown {
            return plain_tile(maps, v, second);
        }
        let more = maps.chr.data[inside + usize::from(v & 0x3FF)];
        let name = maps.back(0x2000 | v & 0xFFF);
        let bank = i32::from(self.high & 3) << 6 | i32::from(more & 0x3F);
        wide_tile(maps, name, more >> 6, bank, v >> 12 & 7)
    }

    fn has_sound(&self) -> bool {
        true
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        out(self.time, self.sound_level());
        while self.time < to {
            let part = to.min(self.beat);
            loop {
                let next = self.pulses[0].next(part).min(self.pulses[1].next(part));
                if next > part {
                    break;
                }
                self.pulses.iter_mut().for_each(|p| p.advance(next));
                out(next, self.sound_level());
            }
            self.time = part;
            if part == self.beat {
                self.beat += BEAT;
                for p in &mut self.pulses {
                    p.quarter();
                    p.clock_length();
                }
                out(part, self.sound_level());
            }
        }
    }

    fn is_whole(&self) -> bool {
        self.pulses.iter().all(|p| p.is_whole())
            && self.time < 1 << 60
            && super::near(self.time, &[self.beat])
            && self.beat >= self.time
    }
}

/// A tile from a bank of 4 KB of its own.
fn wide_tile(maps: &Maps, name: u8, palette: u8, bank: i32, row: u16) -> Tile {
    let at = u16::from(name) << 4 | row;
    let page = maps.pattern_page(bank * 4 + i32::from(at >> 10));
    Tile {
        name,
        palette,
        low: maps.on_page(page, at),
        high: maps.on_page(page, at | 8),
    }
}
