//! The video interface: where in the picture the beam is, and the registers
//! that say what it shows (shown by `scan`).

use crate::Region;
use serde::{Deserialize, Serialize};

pub const CONTROL: usize = 0;
pub const ORIGIN: usize = 1;
pub const WIDTH: usize = 2;
pub const INTERRUPT: usize = 3;
pub const CURRENT: usize = 4;
pub const V_SYNC: usize = 6;
pub const H_SYNC: usize = 7;
pub const H_VIDEO: usize = 9;
pub const V_VIDEO: usize = 10;
pub const X_SCALE: usize = 12;
pub const Y_SCALE: usize = 13;

#[derive(Clone, Serialize, Deserialize)]
pub struct Vi {
    pub regs: [u32; 16],
    /// When this field began, in the processor's cycles.
    pub start: u64,
    /// The field shown, of an interlaced picture.
    pub odd: bool,
    /// Its interrupt was raised this field.
    told: bool,
    clock: u32,
    /// Fields begun.
    pub fields: u64,
}

const CPU: u64 = crate::CPU_CLOCK as u64;

impl Vi {
    pub fn new(region: Region) -> Self {
        let mut regs = [0; 16];
        // (No line asks for its interrupt, as the console's start-up says.)
        regs[INTERRUPT] = 0x3FF;
        Self {
            regs,
            start: 0,
            odd: false,
            told: false,
            clock: region.video_clock(),
            fields: 0,
        }
    }

    pub fn is_whole(&self) -> bool {
        self.clock >= 1_000_000
    }

    /// Halves of lines in a field.
    fn halves(&self) -> u64 {
        match u64::from(self.regs[V_SYNC] & 0x3FF) {
            // Not set up yet.
            n if n < 100 => 526,
            n => n + 1,
        }
    }

    /// `n` halves of lines, in the processor's cycles.
    fn time(&self, n: u64) -> u64 {
        let line = match u64::from(self.regs[H_SYNC] & 0xFFF) {
            n if n < 1000 => 3094,
            n => n + 1,
        };
        n * line * CPU / (2 * u64::from(self.clock))
    }

    pub fn is_interlaced(&self) -> bool {
        self.regs[CONTROL] & 0x40 != 0
    }

    /// Fields a second.
    pub fn rate(&self) -> f64 {
        CPU as f64 / self.time(self.halves()) as f64
    }

    pub fn field_end(&self) -> u64 {
        self.start + self.time(self.halves())
    }

    pub fn next_field(&mut self) {
        self.start = self.field_end();
        self.odd = self.is_interlaced() && !self.odd;
        self.told = false;
        self.fields += 1;
    }

    fn interrupt_at(&self) -> Option<u64> {
        let line = u64::from(self.regs[INTERRUPT] & 0x3FE);
        (line < self.halves()).then(|| self.start + self.time(line))
    }

    /// When its interrupt comes, this field's or the next's.
    pub fn interrupt_due(&self) -> u64 {
        match self.interrupt_at() {
            Some(t) if !self.told => t,
            _ => u64::MAX,
        }
    }

    pub fn tell(&mut self) {
        self.told = true;
    }

    pub fn read(&self, r: usize, now: u64) -> u32 {
        if r == CURRENT {
            if self.regs[V_SYNC] & 0x3FF < 100 {
                return 0;
            }
            let each = self.time(1000).max(1);
            let half = (now.saturating_sub(self.start) * 1000 / each) as u32;
            return half.min(self.halves() as u32 - 1) & !1 | u32::from(self.odd);
        }
        self.regs[r & 15]
    }

    /// True: its interrupt is answered.
    pub fn write(&mut self, r: usize, v: u32, now: u64) -> bool {
        match r {
            CURRENT => return true,
            CONTROL => self.regs[r] = v & 0x1_FFFF,
            ORIGIN => self.regs[r] = v & 0xFF_FFFF,
            WIDTH => self.regs[r] = v & 0xFFF,
            INTERRUPT => {
                self.regs[r] = v & 0x3FF;
                // (Set to a line to come, in this field still.)
                self.told = self.interrupt_at().is_none_or(|t| t <= now);
            }
            V_SYNC | H_SYNC => {
                // (The beam stays about where it is. Where it is when a game
                // first sets it up is not known: three quarters down gives
                // FIFA 64 time before the first interrupt, and it comes in
                // time for Xena.)
                let begins = r == V_SYNC && self.regs[r] & 0x3FF < 100;
                self.regs[r] = v;
                if begins {
                    self.start = now.saturating_sub(self.time(self.halves()) * 3 / 4);
                }
                if self.field_end() <= now {
                    self.start = now;
                }
            }
            _ => self.regs[r & 15] = v,
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_before_it_is_set_up() {
        // (FIFA 64 waits for the beam to be at the top, and is not ready for
        // an interrupt soon after.)
        let mut vi = Vi::new(Region::Ntsc);
        assert_eq!((vi.read(CURRENT, 1_000_000), vi.interrupt_due()), (0, u64::MAX));
        vi.write(V_SYNC, 525, 5_000_000);
        vi.write(H_SYNC, 3093, 5_000_000);
        assert!((390..397).contains(&vi.read(CURRENT, 5_000_000)));
        // (Xena has a third of a field for it to come.)
        vi.write(INTERRUPT, 2, 5_000_000);
        vi.next_field();
        assert!((5_300_000..5_600_000).contains(&vi.interrupt_due()));
    }
}
