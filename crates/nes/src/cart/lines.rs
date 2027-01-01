//! A counter of the picture's lines, by the address line that tells the
//! sprites' half of the patterns from the background's: the MMC3's, and
//! that of the many boards that do the same.

use serde::{Deserialize, Serialize};

/// Dots the picture's line must have been down before it counts.
const DOWN: u64 = 10;

#[derive(Clone, Serialize, Deserialize)]
pub struct Lines {
    pub latch: u8,
    count: u8,
    reload: bool,
    pub enabled: bool,
    pub irq: bool,
    /// It asks only when it gets to 0, not as long as it stays there.
    once: bool,
    /// Since when the line is down.
    down: Option<u64>,
}

impl Lines {
    pub fn new(once: bool) -> Self {
        Self {
            latch: 0,
            count: 0,
            reload: false,
            enabled: false,
            irq: false,
            once,
            down: Some(0),
        }
    }

    /// Register `n` of four, in the MMC3's order.
    pub fn write(&mut self, n: u16, v: u8) {
        match n & 3 {
            0 => self.latch = v,
            1 => {
                self.count = 0;
                self.reload = true;
            }
            2 => {
                self.enabled = false;
                self.irq = false;
            }
            _ => self.enabled = true,
        }
    }

    pub fn clock(&mut self) {
        let before = self.count;
        if self.count == 0 || self.reload {
            self.count = self.latch;
        } else {
            self.count -= 1;
        }
        if self.count == 0 && self.enabled && (!self.once || before > 0 || self.reload) {
            self.irq = true;
        }
        self.reload = false;
    }

    /// True: it counted.
    pub fn see(&mut self, at: u16, time: u64) -> bool {
        if at & 0x1000 == 0 {
            self.down = self.down.or(Some(time));
        } else if let Some(since) = self.down.take()
            && time.saturating_sub(since) >= DOWN
        {
            self.clock();
            return true;
        }
        false
    }
}
