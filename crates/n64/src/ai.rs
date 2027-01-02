//! The audio interface: plays samples out of memory, from one piece while
//! the next waits; and the change to the rate Texel plays at.

use crate::ram::Ram;
use crate::{AUDIO_RATE, Region};
use serde::{Deserialize, Serialize};

const CPU: u64 = crate::CPU_CLOCK as u64;

#[derive(Clone, Serialize, Deserialize)]
pub struct Ai {
    address: u32,
    /// The pieces: where, and how many bytes. The first plays.
    queue: [(u32, u32); 2],
    queued: u8,
    on: bool,
    /// The rate's divider, of the video clock.
    divider: u32,
    bits: u32,
    clock: u32,
    /// When the next sample goes out.
    next: u64,
    /// What of a cycle is over, in 1/`clock`.
    rest: u64,
    /// Bytes of the first piece played.
    played: u32,
    last: [i16; 2],
    #[serde(skip)]
    pub out: Resampler,
}

impl Ai {
    pub fn new(region: Region) -> Self {
        Self {
            address: 0,
            queue: [(0, 0); 2],
            queued: 0,
            on: false,
            divider: 0,
            bits: 0,
            clock: region.video_clock(),
            next: 0,
            rest: 0,
            played: 0,
            last: [0; 2],
            out: Resampler::default(),
        }
    }

    pub fn is_whole(&self) -> bool {
        self.clock >= 1_000_000 && self.queued <= 2
    }

    /// (Nothing set yet: silence at about the output's rate.)
    fn divided(&self) -> u32 {
        if self.divider < 100 {
            self.clock / AUDIO_RATE
        } else {
            self.divider + 1
        }
    }

    fn period(&self) -> (u64, u64) {
        let all = u64::from(self.divided()) * CPU;
        (all / u64::from(self.clock), all % u64::from(self.clock))
    }

    /// When the piece playing ends.
    pub fn due(&self) -> u64 {
        if self.queued == 0 {
            return u64::MAX;
        }
        let left = u64::from(self.queue[0].1.saturating_sub(self.played) / 4);
        let clock = u64::from(self.clock);
        let (whole, part) = self.period();
        self.next + left * whole + (self.rest + left * part) / clock
    }

    /// Plays up to `now`. True: another piece began.
    /// What is being played of memory: where, and how long it is.
    pub fn playing(&self) -> impl Iterator<Item = (u32, u32)> {
        self.queue.into_iter().take(self.queued as usize)
    }

    pub fn run(&mut self, ram: &Ram, now: u64) -> bool {
        let mut began = false;
        let clock = u64::from(self.clock);
        let (whole, part) = self.period();
        while self.next <= now {
            if self.queued > 0 && self.played >= self.queue[0].1 {
                self.queue[0] = self.queue[1];
                self.queued -= 1;
                self.played = 0;
                began |= self.queued > 0;
            }
            if self.queued > 0 && self.on {
                let v = ram.read32((self.queue[0].0 + self.played) as usize & 0xFF_FFFC);
                self.last = [(v >> 16) as i16, v as i16];
                self.played += 4;
            } else if self.queued == 0 {
                // (The level it ended on fades.)
                self.last = self.last.map(|v| (i32::from(v) * 255 / 256) as i16);
            }
            self.out.push(self.last, self.clock / self.divided());
            self.next += whole;
            self.rest += part;
            if self.rest >= clock {
                self.rest -= clock;
                self.next += 1;
            }
        }
        began
    }

    pub fn read(&self, r: usize) -> u32 {
        if r == 3 {
            let full = u32::from(self.queued > 1);
            let busy = u32::from(self.queued > 0);
            return full << 31 | busy << 30 | u32::from(self.on) << 25 | 0x0110_0000 | full;
        }
        // (Every other one reads as the length left.)
        if self.queued > 0 {
            (self.queue[0].1 - self.played.min(self.queue[0].1)) & 0x3FFF8
        } else {
            0
        }
    }

    /// True: a piece began.
    pub fn write(&mut self, r: usize, v: u32, now: u64) -> bool {
        match r {
            0 => self.address = v & 0xFF_FFF8,
            1 => {
                let len = v & 0x3FFF8;
                if self.queued < 2 && len > 0 {
                    self.queue[usize::from(self.queued)] = (self.address, len);
                    self.queued += 1;
                    if self.queued == 1 {
                        self.played = 0;
                        self.next = self.next.max(now);
                        return true;
                    }
                }
            }
            2 => self.on = v & 1 != 0,
            4 => self.divider = v & 0x3FFF,
            5 => self.bits = v & 15,
            _ => {}
        }
        false
    }
}

const TAPS: usize = 16;
const PHASES: usize = 256;

/// From any rate to the output's: samples around each of its own, by a
/// smooth curve.
#[derive(Clone, Default)]
pub struct Resampler {
    rate: u32,
    kernel: Vec<[f32; TAPS]>,
    /// The last samples, twice over for a run of them to be in one piece.
    past: Vec<[f32; 2]>,
    at: usize,
    /// How far past the last sample the output is, in 1/`AUDIO_RATE` of one.
    ahead: u64,
    pub out: Vec<i16>,
}

impl Resampler {
    fn retune(&mut self, rate: u32) {
        self.rate = rate;
        self.past.resize(2 * TAPS, [0.0; 2]);
        // What the lower of the two rates can have.
        let band = (f64::from(AUDIO_RATE) / f64::from(rate)).min(1.0) * 0.95;
        let pi = std::f64::consts::PI;
        self.kernel = (0..PHASES)
            .map(|p| {
                let centre = TAPS as f64 / 2.0 - 1.0 + p as f64 / PHASES as f64;
                let mut taps = [0.0f64; TAPS];
                for (k, tap) in taps.iter_mut().enumerate() {
                    let x = k as f64 - centre;
                    let t = pi * x * band;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                    let w = (pi * x / TAPS as f64).cos().max(0.0);
                    *tap = sinc * w * w;
                }
                let sum: f64 = taps.iter().sum();
                taps.map(|t| (t / sum) as f32)
            })
            .collect();
    }

    pub fn push(&mut self, v: [i16; 2], rate: u32) {
        if self.rate != rate {
            self.retune(rate);
        }
        let v = v.map(f32::from);
        self.past[self.at] = v;
        self.past[self.at + TAPS] = v;
        self.at = (self.at + 1) % TAPS;
        while self.ahead < u64::from(AUDIO_RATE) {
            let phase = (self.ahead * PHASES as u64 / u64::from(AUDIO_RATE)) as usize;
            let mut sum = [0.0f32; 2];
            for (v, k) in self.past[self.at..self.at + TAPS].iter().zip(&self.kernel[phase]) {
                sum[0] += v[0] * k;
                sum[1] += v[1] * k;
            }
            self.out
                .extend(sum.map(|s| s.round().clamp(-32_768.0, 32_767.0) as i16));
            self.ahead += u64::from(rate);
        }
        self.ahead -= u64::from(AUDIO_RATE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_at_any_rate() {
        for rate in [22_047, 32_006, 44_100, 48_000] {
            let mut r = Resampler::default();
            (0..rate).for_each(|_| r.push([10_000, -5_000], rate));
            assert!((r.out.len() / 2).abs_diff(44_100) <= 2, "{rate}: {}", r.out.len());
            for pair in r.out[200..].chunks(2) {
                assert!(
                    pair[0].abs_diff(10_000) < 60 && pair[1].abs_diff(-5_000) < 40,
                    "{pair:?}"
                );
            }
        }
    }
}
