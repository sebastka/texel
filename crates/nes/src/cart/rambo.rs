//! Tengen's RAMBO-1 (mapper 64, and 158 with its own screens): the MMC3
//! with more banks, and a counter that can go by cycles.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens, Watch};

/// Dots the address line must have been down before it counts.
const DOWN: u64 = 10;

#[derive(Clone, Serialize, Deserialize)]
pub struct Rambo {
    own_screens: bool,
    select: u8,
    regs: [u8; 16],
    horizontal: bool,
    latch: u8,
    count: u8,
    reload: bool,
    cycles: bool,
    enabled: bool,
    /// When it asks, a little after it counted.
    due: Option<u64>,
    down: Option<u64>,
    time: u64,
    /// The next count of every fourth cycle.
    fourth: u64,
}

impl Rambo {
    pub fn new(header: &Header) -> Self {
        Self {
            own_screens: header.mapper == 158,
            select: 0,
            regs: [0; 16],
            horizontal: false,
            latch: 0,
            count: 0,
            reload: false,
            cycles: false,
            enabled: false,
            due: None,
            down: Some(0),
            time: 0,
            fourth: 4,
        }
    }

    fn clock(&mut self, now: u64, late: u64) {
        if self.reload {
            self.count = if self.latch == 0 { 0 } else { self.latch | 1 };
            self.reload = false;
        } else if self.count == 0 {
            self.count = self.latch;
        } else {
            self.count -= 1;
        }
        if self.count == 0 && self.enabled && self.due.is_none() {
            self.due = Some(now + late);
        }
    }
}

impl Board for Rambo {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        let (first, third) = if self.select & 0x40 != 0 {
            (r[15], r[6])
        } else {
            (r[6], r[15])
        };
        for (i, bank) in [first, r[7], third, -1].into_iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, bank);
        }
        let pairs = if self.select & 0x20 != 0 {
            [r[0], r[8], r[1], r[9]]
        } else {
            [r[0] & !1, r[0] | 1, r[1] & !1, r[1] | 1]
        };
        let swap = if self.select & 0x80 != 0 { 4 } else { 0 };
        for (i, bank) in pairs.into_iter().chain([r[2], r[3], r[4], r[5]]).enumerate() {
            maps.chr1(i ^ swap, bank);
            if self.own_screens && i ^ swap < 4 {
                maps.screen(i ^ swap, usize::from(bank & 0x80 != 0));
            }
        }
        if !self.own_screens {
            maps.screens(if self.horizontal {
                Screens::Horizontal
            } else {
                Screens::Vertical
            });
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64) {
        match at & 0xE001 {
            0x8000 => self.select = v,
            0x8001 => self.regs[usize::from(self.select & 15)] = v,
            0xA000 => self.horizontal = v & 1 != 0,
            0xC000 => return self.latch = v,
            0xC001 => {
                self.cycles = v & 1 != 0;
                self.reload = true;
                self.fourth = now + 4;
                return;
            }
            0xE000 => {
                (self.enabled, self.due) = (false, None);
                return;
            }
            0xE001 => return self.enabled = true,
            _ => return,
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        self.time = now;
        if !self.cycles {
            self.fourth = now + 4;
            return;
        }
        // (Never far behind, but in a damaged state.)
        self.fourth = self.fourth.max(now.saturating_sub(1 << 16));
        while self.fourth <= now {
            self.clock(self.fourth, 1);
            self.fourth += 4;
        }
    }

    fn next(&self) -> u64 {
        let counts = if self.cycles && self.enabled && self.due.is_none() {
            self.fourth
        } else {
            u64::MAX
        };
        self.due.filter(|d| *d > self.time).unwrap_or(u64::MAX).min(counts)
    }

    fn irq(&self) -> bool {
        self.due.is_some_and(|d| d <= self.time)
    }

    fn watch(&self) -> Option<Watch> {
        Some(Watch::Halves)
    }

    fn see(&mut self, _maps: &mut Maps, at: u16, time: u64) {
        if at & 0x1000 == 0 {
            self.down = self.down.or(Some(time));
        } else if let Some(since) = self.down.take()
            && time.saturating_sub(since) >= DOWN
            && !self.cycles
        {
            self.clock(self.time, 4);
        }
    }

    fn is_whole(&self) -> bool {
        super::near(self.time, &[self.fourth])
    }
}
