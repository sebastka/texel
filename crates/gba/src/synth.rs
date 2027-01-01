//! From the console's sound, a level that changes at 16 MHz, to samples:
//! each change is drawn as the smooth edge a recording at the output's rate
//! would have, so that nothing above what it can hold folds back into it.

use std::sync::OnceLock;

use crate::{AUDIO_RATE, CLOCK};

const TAPS: usize = 16;
const PHASES: usize = 64;

/// The edges' slopes, by where between two samples they fall.
fn kernel() -> &'static [[f32; TAPS]; PHASES] {
    static KERNEL: OnceLock<Box<[[f32; TAPS]; PHASES]>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        let mut all = Box::new([[0.0; TAPS]; PHASES]);
        for (p, taps) in all.iter_mut().enumerate() {
            let centre = TAPS as f64 / 2.0 - 1.0 + p as f64 / PHASES as f64;
            let mut sum = 0.0;
            let values: Vec<f64> = (0..TAPS)
                .map(|k| {
                    let x = k as f64 - centre;
                    let t = std::f64::consts::PI * x * 0.92;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                    let w = std::f64::consts::PI * (x / TAPS as f64);
                    let v = sinc * w.cos().max(0.0).powi(2);
                    sum += v;
                    v
                })
                .collect();
            for (tap, v) in taps.iter_mut().zip(values) {
                *tap = (v / sum) as f32;
            }
        }
        all
    })
}

/// (Not in save states: nothing of the console depends on it.)
#[derive(Clone, Default)]
pub struct Synth {
    /// Changes of level, by sample: left, right.
    steps: Vec<[f32; 2]>,
    /// The time of `steps`' start is this many (sample × clock) units before
    /// the clock's.
    offset: u64,
    level: [f32; 2],
    /// What the console's output capacitors hold back.
    held: [f32; 2],
    /// The level asked for last.
    last: [i32; 2],
    out: Vec<i16>,
}

impl Synth {
    /// The level is this, from `at` clocks after the last `end`.
    #[inline(always)]
    pub fn set(&mut self, at: u32, level: [i32; 2]) {
        if self.last != level {
            self.step(at, level);
        }
    }

    fn step(&mut self, at: u32, level: [i32; 2]) {
        let t = self.offset + u64::from(at) * u64::from(AUDIO_RATE);
        let i = (t / u64::from(CLOCK)) as usize;
        let phase = (t % u64::from(CLOCK)) as usize * PHASES / CLOCK as usize;
        if self.steps.len() < i + TAPS {
            self.steps.resize(i + TAPS, [0.0; 2]);
        }
        let by = [0, 1].map(|c| (level[c] - self.last[c]) as f32);
        self.last = level;
        for (s, k) in self.steps[i..i + TAPS].iter_mut().zip(&kernel()[phase]) {
            s[0] += by[0] * k;
            s[1] += by[1] * k;
        }
    }

    /// `clocks` went by since the last call: their samples are made.
    pub fn end(&mut self, clocks: u32) {
        let t = self.offset + u64::from(clocks) * u64::from(AUDIO_RATE);
        let n = (t / u64::from(CLOCK)) as usize;
        self.offset = t % u64::from(CLOCK);
        if self.steps.len() < n {
            self.steps.resize(n, [0.0; 2]);
        }
        for step in self.steps.drain(..n) {
            for (c, by) in step.into_iter().enumerate() {
                self.level[c] += by;
                let v = self.level[c] - self.held[c];
                self.held[c] = self.level[c] - v * 0.9975;
                // The console's converter has ten bits.
                self.out.push((v * 48.0).clamp(-32_768.0, 32_767.0) as i16);
            }
        }
    }

    pub fn take(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.out)
    }
}
