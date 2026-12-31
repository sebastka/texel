//! When a cartridge's memory is sent to be kept, and its clock, which shows
//! the world's time.

use texel_gb::{CLOCK, FRAME, System};

/// Some games write all the time (they use the cartridge's memory as their
/// own): sent this many calls after the first write at the latest.
const MOST_CALLS: u32 = 5;

#[derive(Default)]
pub struct Saves {
    /// Calls since the first write not sent.
    waiting: Option<u32>,
}

impl Saves {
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

/// A frame (ms).
const FRAME_MS: f64 = FRAME as f64 * 1000.0 / CLOCK as f64;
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

    pub fn before_frame(&mut self, system: &mut System, now: f64) {
        if !system.has_clock() {
            return;
        }
        // (A damaged state's may be no number at all.)
        if !self.shown.is_finite() || self.shown > now + SET_BACK {
            self.shown = now;
        }
        let behind = ((now - self.shown) / 1000.0).floor();
        if behind >= 1.0 {
            system.skip_clock(behind as u64);
            self.shown += behind * 1000.0;
        }
        let held = self.shown > now + AHEAD;
        system.hold_clock(held);
        if !held {
            self.shown += FRAME_MS;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texel_gb::Model;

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
        // A loop, in a cartridge with a clock.
        let mut rom = vec![0; 0x8000];
        rom[0x100..0x104].copy_from_slice(&[0, 0xC3, 0x50, 0x01]);
        rom[0x150..0x152].copy_from_slice(&[0x18, 0xFE]);
        rom[0x147] = 0x10;
        let mut gb = System::new(&rom, Model::Dmg, None).unwrap();
        let clock = |gb: &mut System| {
            let b = gb.battery(0);
            u32::from(b[0]) + 60 * u32::from(b[4]) + 3600 * u32::from(b[8])
        };
        let start = 1e12;
        let mut time = WorldTime::new(start);
        let mut run = |gb: &mut System, frames: u32, from: f64, each: f64| {
            for n in 0..frames {
                time.before_frame(gb, from + f64::from(n) * each);
                gb.run_frame();
            }
        };
        // Ten seconds; ten more at twenty times the speed; an hour's pause.
        run(&mut gb, 600, start, 16.7);
        assert!((9..=10).contains(&clock(&mut gb)));
        run(&mut gb, 12_000, start + 10_000.0, 16.7 / 20.0);
        assert!((19..=20).contains(&clock(&mut gb)), "{}", clock(&mut gb));
        run(&mut gb, 60, start + 3_620_000.0, 16.7);
        assert!((3619..=3621).contains(&clock(&mut gb)), "{}", clock(&mut gb));
        // The computer's clock set back a day.
        run(&mut gb, 60, start - 86_400_000.0, 16.7);
        assert!((3620..=3622).contains(&clock(&mut gb)), "{}", clock(&mut gb));
    }
}
