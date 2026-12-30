//! The EE's four timers: 16-bit counters on the bus clock (or a fraction
//! of it, or horizontal blanks), with compare and overflow interrupts.

use crate::intc::{Intc, Interrupt};

const IRQ: [Interrupt; 4] = [
    Interrupt::Timer0,
    Interrupt::Timer1,
    Interrupt::Timer2,
    Interrupt::Timer3,
];

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Timer {
    pub count: u32,
    pub mode: u32,
    pub compare: u32,
    pub hold: u32,
    /// Bus cycles not yet counted, for divided clocks.
    remainder: u64,
}

impl Timer {
    fn enabled(&self) -> bool {
        self.mode & 0x80 != 0
    }

    /// Bus cycles per count; `None` when counting horizontal blanks.
    fn divider(&self) -> Option<u64> {
        match self.mode & 3 {
            0 => Some(1),
            1 => Some(16),
            2 => Some(256),
            _ => None,
        }
    }

    /// The ticks until it may raise its interrupt, or fewer (`None`: it
    /// cannot): reaching its compare value, or overflowing, with that
    /// interrupt on and not raised already.
    fn until_interrupt(&self) -> Option<u64> {
        let compares = self.mode & 0x500 == 0x100;
        let overflows = self.mode & 0xA00 == 0x200;
        let to_overflow = u64::from(0x1_0000 - self.count.min(0xFFFF));
        let to_compare = if self.compare > self.count {
            u64::from(self.compare - self.count)
        } else {
            to_overflow
        };
        (compares || overflows).then_some(if compares { to_compare } else { to_overflow })
    }

    /// Counts `n` ticks; returns whether to interrupt.
    fn count_ticks(&mut self, n: u64) -> bool {
        let mut irq = false;
        let mut left = n;
        while left > 0 {
            // Up to the next event: the compare value, or the overflow.
            let to_compare = if self.compare > self.count {
                u64::from(self.compare - self.count)
            } else {
                u64::MAX
            };
            let to_overflow = u64::from(0x1_0000 - self.count);
            let step = left.min(to_compare).min(to_overflow);
            self.count += step as u32;
            left -= step;
            let overflowed = self.count >= 0x1_0000;
            if overflowed {
                self.count = 0;
            }
            // Wrapping to zero reaches a compare value of zero (the kernel's
            // alarms aim there to know when the count wrapped).
            if self.count == self.compare {
                if self.mode & 0x100 != 0 && self.mode & 0x400 == 0 {
                    self.mode |= 0x400;
                    irq = true;
                }
                // ZRET: back to zero on reaching the compare value.
                if self.mode & 0x40 != 0 {
                    self.count = 0;
                }
            }
            if overflowed && self.mode & 0x200 != 0 && self.mode & 0x800 == 0 {
                self.mode |= 0x800;
                irq = true;
            }
            if step == 0 {
                break;
            }
        }
        irq
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Timers {
    pub t: [Timer; 4],
}

impl Timers {
    /// Advances the timers by `bus_cycles`, and `hblanks` horizontal blanks.
    pub fn advance(&mut self, bus_cycles: u64, hblanks: u64, intc: &mut Intc) {
        for (i, t) in self.t.iter_mut().enumerate() {
            if !t.enabled() {
                continue;
            }
            let ticks = match t.divider() {
                Some(d) => {
                    t.remainder += bus_cycles;
                    let n = t.remainder / d;
                    t.remainder %= d;
                    n
                }
                None => hblanks,
            };
            if ticks > 0 && t.count_ticks(ticks) {
                intc.raise(IRQ[i]);
            }
        }
    }

    /// In how many slices of `slice` EE cycles the next interrupt comes at
    /// the soonest (1: in the next), `bus_remainder` EE cycles into a bus
    /// cycle and `line_pos` into a line of `line` cycles; `max` at most.
    pub fn quiet(&self, slice: u64, bus_remainder: u64, line_pos: u64, line: u64, max: u64) -> u64 {
        self.t.iter().filter(|t| t.enabled()).fold(max, |max, t| {
            let Some(ticks) = t.until_interrupt() else { return max };
            // The EE cycles until that many ticks have gone by.
            let cycles = match t.divider() {
                Some(d) => ((ticks * d).saturating_sub(t.remainder) * 2).saturating_sub(bus_remainder),
                None => (ticks * line).saturating_sub(line_pos),
            };
            max.min(cycles.div_ceil(slice)).max(1)
        })
    }

    pub fn counts(&self) -> [u32; 4] {
        std::array::from_fn(|k| self.t[k].count)
    }

    /// A timer's count after `bus_cycles` and `hblanks` more.
    pub fn count_after(&self, timer: usize, bus_cycles: u64, hblanks: u64) -> u32 {
        let mut t = self.t[timer].clone();
        if t.enabled() {
            t.count_ticks(t.divider().map_or(hblanks, |d| (t.remainder + bus_cycles) / d));
        }
        t.count
    }

    /// `offset`: within the timers' range, 0x10000000-0x10001FFF.
    pub fn read(&self, offset: u32) -> u32 {
        let t = &self.t[(offset >> 11) as usize & 3];
        match offset & 0x7F0 {
            0x00 => t.count,
            0x10 => t.mode,
            0x20 => t.compare,
            0x30 => t.hold,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        let t = &mut self.t[(offset >> 11) as usize & 3];
        match offset & 0x7F0 {
            0x00 => t.count = value & 0xFFFF,
            0x10 => {
                // EQUF and OVFF are cleared by writing 1.
                let flags = t.mode & 0xC00 & !value;
                t.mode = (value & 0x3FF) | flags;
                t.remainder = 0;
            }
            0x20 => t.compare = value & 0xFFFF,
            0x30 => t.hold = value & 0xFFFF,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_interrupt_and_zero_return() {
        let mut timers = Timers::default();
        let mut intc = Intc::default();
        timers.write(0x20, 100);
        // Enabled, bus clock, ZRET, compare interrupt.
        timers.write(0x10, 0x80 | 0x40 | 0x100);
        timers.advance(99, 0, &mut intc);
        assert_eq!(intc.stat, 0);
        timers.advance(1, 0, &mut intc);
        assert_eq!(intc.stat, 1 << 9);
        assert_eq!(timers.read(0x00), 0);
        assert_ne!(timers.read(0x10) & 0x400, 0);
        // Written 1: cleared.
        timers.write(0x10, 0x80 | 0x40 | 0x100 | 0x400);
        assert_eq!(timers.read(0x10) & 0x400, 0);
    }

    /// A compare value of zero is reached when the count wraps: the BIOS's
    /// alarms (on timer 3, counting horizontal blanks) aim there when the
    /// next alarm is past the wrap. Pimp My Ride's memory card check slept
    /// forever without it.
    #[test]
    fn wrapping_reaches_a_compare_value_of_zero() {
        let mut timers = Timers::default();
        let mut intc = Intc::default();
        timers.write(0x1800, 0xFF60);
        timers.write(0x1820, 0);
        // Enabled, horizontal blanks, compare interrupt.
        timers.write(0x1810, 0x80 | 3 | 0x100);
        timers.advance(0, 0x9F, &mut intc);
        assert_eq!(intc.stat, 0);
        timers.advance(0, 1, &mut intc);
        assert_eq!(timers.read(0x1800), 0);
        assert_eq!(intc.stat, 1 << 12);
        assert_ne!(timers.read(0x1810) & 0x400, 0);
    }

    #[test]
    fn divided_clock_and_overflow() {
        let mut timers = Timers::default();
        let mut intc = Intc::default();
        // Timer 3, 1/256 of the bus clock, overflow interrupt.
        timers.write(0x1800, 0xFFFF);
        timers.write(0x1810, 0x80 | 2 | 0x200);
        timers.advance(255, 0, &mut intc);
        assert_eq!(timers.read(0x1800), 0xFFFF);
        timers.advance(1, 0, &mut intc);
        assert_eq!(timers.read(0x1800), 0);
        assert_eq!(intc.stat, 1 << 12);
    }
}
