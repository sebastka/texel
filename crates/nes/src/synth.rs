//! From steps at the processor's rate to samples: each step is drawn as the
//! smooth edge a recording at the output's rate would have, so that nothing
//! above what it can hold folds back into it.

use std::sync::OnceLock;

use crate::AUDIO_RATE;

const TAPS: usize = 16;
const PHASES: usize = 64;

/// The edges' slopes, by where between two samples they fall.
fn kernel() -> &'static [[f32; TAPS]; PHASES] {
    static KERNEL: OnceLock<Box<[[f32; TAPS]; PHASES]>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        let mut all = Box::new([[0.0; TAPS]; PHASES]);
        for (p, taps) in all.iter_mut().enumerate() {
            let centre = TAPS as f64 / 2.0 - 1.0 + p as f64 / PHASES as f64;
            let values: [f64; TAPS] = std::array::from_fn(|k| {
                let x = k as f64 - centre;
                let t = std::f64::consts::PI * x * 0.92;
                let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                let w = std::f64::consts::PI * (x / TAPS as f64);
                sinc * w.cos().max(0.0).powi(2)
            });
            let sum: f64 = values.iter().sum();
            for (tap, v) in taps.iter_mut().zip(values) {
                *tap = (v / sum) as f32;
            }
        }
        all
    })
}

#[derive(Clone)]
pub struct Synth {
    /// Of the clock that steps are timed by.
    clock: u64,
    /// Changes of level, by sample.
    steps: Vec<f32>,
    /// The time of `steps`' start is this many (sample × clock) units before
    /// the last `end`.
    offset: u64,
    level: f32,
    /// What the console's output capacitors hold back.
    held: f32,
    out: Vec<i16>,
}

impl Synth {
    pub fn new(clock: u32) -> Self {
        Self {
            clock: u64::from(clock),
            steps: Vec::new(),
            offset: 0,
            level: 0.0,
            held: 0.0,
            out: Vec::new(),
        }
    }

    /// The level changes, `at` clocks after the last `end`.
    pub fn step(&mut self, at: u32, by: i32) {
        let t = self.offset + u64::from(at) * u64::from(AUDIO_RATE);
        let i = (t / self.clock) as usize;
        let phase = (t % self.clock * PHASES as u64 / self.clock) as usize;
        if self.steps.len() < i + TAPS {
            self.steps.resize(i + TAPS, 0.0);
        }
        let by = by as f32;
        for (s, k) in self.steps[i..i + TAPS].iter_mut().zip(&kernel()[phase]) {
            *s += by * k;
        }
    }

    /// `clocks` went by since the last call: their samples are made.
    pub fn end(&mut self, clocks: u32) {
        let t = self.offset + u64::from(clocks) * u64::from(AUDIO_RATE);
        let n = (t / self.clock) as usize;
        self.offset = t % self.clock;
        if self.steps.len() < n {
            self.steps.resize(n, 0.0);
        }
        for step in self.steps.drain(..n) {
            self.level += step;
            let v = self.level - self.held;
            self.held = self.level - v * 0.996;
            let v = v.clamp(-32_768.0, 32_767.0) as i16;
            self.out.extend([v, v]);
        }
    }

    pub fn take(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.out)
    }
}
