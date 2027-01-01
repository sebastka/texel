//! When a cartridge's memory is sent to be kept, and its clock, which shows
//! the world's time.

use crate::Core;

/// Some games write all the time (they use the cartridge's memory as their
/// own): sent this many calls after the first write at the latest.
const MOST_CALLS: u32 = 5;

#[derive(Default)]
pub struct Saves {
    /// Calls since the first write not sent.
    waiting: Option<u32>,
}

impl Saves {
    /// It was written to, to be sent at a later call.
    pub fn note(&mut self, written: bool) {
        if written {
            self.waiting.get_or_insert(0);
        }
    }

    /// Whether to send it. `written`: since the last call.
    pub fn due(&mut self, written: bool, now: bool) -> bool {
        let calls = match self.waiting {
            None if !written => return false,
            None => 0,
            Some(calls) => calls + 1,
        };
        let due = now || !written || calls >= MOST_CALLS;
        self.waiting = (!due).then_some(calls);
        due
    }
}

/// How far ahead of the world the clock may be before it is held (ms).
const AHEAD: f64 = 100.0;
/// Further than any play goes in one round: the computer's clock was set.
const SET_BACK: f64 = 60_000.0;

/// The cartridge's clock counts the console's time, which stops when the
/// game is paused and runs with fast-forward: kept to the world's, as if it
/// had its battery.
pub struct WorldTime {
    /// The world's time the clock shows (Unix, ms).
    shown: f64,
}

impl WorldTime {
    pub fn new(now: f64) -> Self {
        Self { shown: now }
    }

    pub fn shown(&self) -> f64 {
        self.shown
    }

    pub fn set(&mut self, shown: f64) {
        self.shown = shown;
    }

    pub fn seconds(&self) -> u64 {
        (self.shown / 1000.0) as u64
    }

    /// The world's time is `now`.
    pub fn before_frame(&mut self, core: &mut dyn Core, now: f64) {
        if !core.has_clock() {
            return;
        }
        // (A damaged state's may be no number at all.)
        if !self.shown.is_finite() || self.shown > now + SET_BACK {
            self.shown = now;
        }
        let behind = ((now - self.shown) / 1000.0).floor();
        if behind >= 1.0 {
            core.skip_clock(behind as u64);
            self.shown += behind * 1000.0;
        }
        let held = self.shown > now + AHEAD;
        core.hold_clock(held);
        if !held {
            self.shown += 1000.0 / core.rate();
        }
    }

    /// The same, by frames alone: for several computers to agree.
    pub fn by_frames(&mut self, core: &mut dyn Core) {
        if core.has_clock() {
            core.hold_clock(false);
            self.shown += 1000.0 / core.rate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::clock_rom;
    use crate::{Kind, Start};

    #[test]
    fn sent_once_written() {
        let mut s = Saves::default();
        assert!(!s.due(false, true));
        assert!(!s.due(true, false));
        assert!(!s.due(true, false));
        assert!(s.due(false, false));
        assert!(!s.due(false, false));
        // Written all the time.
        let sent = (0..60).filter(|_| s.due(true, false)).count();
        assert_eq!(sent, 10);
        // Quitting.
        s.due(true, false);
        assert!(s.due(true, true));
        assert!(!s.due(false, true));
    }

    #[test]
    fn the_clock_shows_the_worlds_time() {
        let mut gb = crate::open(Kind::Gb, &clock_rom(), &Start::default()).unwrap();
        let clock = |gb: &mut dyn Core| {
            let all = gb.battery(0, 0);
            let b = &all[0x2000..];
            u32::from(b[0]) + 60 * u32::from(b[4]) + 3600 * u32::from(b[8])
        };
        let start = 1e12;
        let mut time = WorldTime::new(start);
        let mut run = |gb: &mut dyn Core, frames: u32, from: f64, each: f64| {
            for n in 0..frames {
                time.before_frame(gb, from + f64::from(n) * each);
                gb.run_frame();
            }
        };
        // Ten seconds; ten more at twenty times the speed; an hour's pause.
        run(&mut *gb, 600, start, 16.7);
        assert!((9..=10).contains(&clock(&mut *gb)));
        run(&mut *gb, 12_000, start + 10_000.0, 16.7 / 20.0);
        assert!((19..=20).contains(&clock(&mut *gb)), "{}", clock(&mut *gb));
        run(&mut *gb, 60, start + 3_620_000.0, 16.7);
        assert!((3619..=3621).contains(&clock(&mut *gb)), "{}", clock(&mut *gb));
        // The computer's clock set back a day.
        run(&mut *gb, 60, start - 86_400_000.0, 16.7);
        assert!((3620..=3622).contains(&clock(&mut *gb)), "{}", clock(&mut *gb));
    }
}
