//! The four timers. They are not run: what one shows is worked out from the
//! time, and its end comes as an event when anything depends on it.

use serde::{Deserialize, Serialize};

const SHIFTS: [u32; 4] = [0, 6, 8, 10];

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Timer {
    pub reload: u16,
    pub control: u8,
    /// What it showed at `since`.
    count: u16,
    since: u64,
}

impl Timer {
    pub fn is_on(&self) -> bool {
        self.control & 0x80 != 0
    }

    pub fn interrupts(&self) -> bool {
        self.control & 0x40 != 0
    }

    /// Counts the ends of the timer before, not the time.
    pub fn follows(&self) -> bool {
        self.control & 4 != 0
    }

    fn shift(&self) -> u32 {
        SHIFTS[usize::from(self.control & 3)]
    }

    /// Steps between `since` and `now`: of a divider that always runs.
    fn steps(&self, now: u64) -> u64 {
        if !self.is_on() || self.follows() || now <= self.since {
            return 0;
        }
        let shift = self.shift();
        (now >> shift) - (self.since >> shift)
    }

    /// What it shows; ends gone by are taken into account.
    pub fn count(&self, now: u64) -> u16 {
        let total = u64::from(self.count) + self.steps(now);
        if total < 0x1_0000 {
            return total as u16;
        }
        let round = 0x1_0000 - u64::from(self.reload);
        (u64::from(self.reload) + (total - 0x1_0000) % round) as u16
    }

    /// Takes the time up to `now` into account, before a change.
    pub fn settle(&mut self, now: u64) {
        if now > self.since {
            self.count = self.count(now);
            self.since = now;
        }
    }

    /// Starts from `reload`, counting from `at`.
    pub fn start(&mut self, at: u64) {
        (self.count, self.since) = (self.reload, at);
    }

    /// When it next ends, if by itself.
    pub fn ends(&self) -> Option<u64> {
        if !self.is_on() || self.follows() {
            return None;
        }
        let shift = self.shift();
        Some(((self.since >> shift) + 0x1_0000 - u64::from(self.count)) << shift)
    }

    /// The timer before ended. True: this one does too.
    pub fn step(&mut self) -> bool {
        self.count = self.count.wrapping_add(1);
        if self.count == 0 {
            self.count = self.reload;
            return true;
        }
        false
    }
}
