//! From the mixer's 32,040 samples a second to the output's: each sample is
//! spread over the output's around it, by a smooth curve that lets through
//! what the console could play and nothing of its mirror images.

use std::sync::OnceLock;

use crate::AUDIO_RATE;
use crate::apu::CLOCK;

const TAPS: usize = 24;
const PHASES: usize = 128;
/// A sample every 32 of the processor's cycles.
const STEP: u64 = 32 * AUDIO_RATE as u64;

/// How much of a sample goes to each around it, by where between two it
/// falls.
fn kernel() -> &'static [[f32; TAPS]; PHASES] {
    static KERNEL: OnceLock<Box<[[f32; TAPS]; PHASES]>> = OnceLock::new();
    KERNEL.get_or_init(|| {
        let ratio = CLOCK as f64 / STEP as f64;
        let mut all = Box::new([[0.0; TAPS]; PHASES]);
        for (p, taps) in all.iter_mut().enumerate() {
            let centre = TAPS as f64 / 2.0 - 1.0 + p as f64 / PHASES as f64;
            for (k, tap) in taps.iter_mut().enumerate() {
                let x = k as f64 - centre;
                let t = std::f64::consts::PI * x * ratio * 0.96;
                let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                let w = (std::f64::consts::PI * (x / TAPS as f64)).cos().max(0.0);
                *tap = (sinc * w * w * 0.96) as f32;
            }
        }
        all
    })
}

#[derive(Clone, Default)]
pub struct Resampler {
    /// The output's samples, still adding up.
    sums: Vec<[f32; 2]>,
    /// The next sample's time, in 1/`CLOCK` of the output's.
    at: u64,
    out: Vec<i16>,
}

impl Resampler {
    pub fn push(&mut self, v: [i16; 2]) {
        let phase = (self.at * PHASES as u64 / CLOCK) as usize;
        self.sums.resize(self.sums.len().max(TAPS), [0.0; 2]);
        for (sum, k) in self.sums.iter_mut().zip(&kernel()[phase]) {
            sum[0] += k * f32::from(v[0]);
            sum[1] += k * f32::from(v[1]);
        }
        self.at += STEP;
        while self.at >= CLOCK {
            self.at -= CLOCK;
            for v in self.sums.remove(0) {
                self.out.push(v.round().clamp(-32_768.0, 32_767.0) as i16);
            }
            self.sums.push([0.0; 2]);
        }
    }

    pub fn take(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level stays that level, and there are as many samples as time.
    #[test]
    fn steady() {
        let mut r = Resampler::default();
        (0..32_040).for_each(|_| r.push([10_000, -5_000]));
        let out = r.take();
        assert!((out.len() / 2).abs_diff(44_100) <= 1, "{}", out.len());
        for pair in out[200..].chunks(2) {
            assert!(
                pair[0].abs_diff(10_000) < 60 && pair[1].abs_diff(-5_000) < 40,
                "{pair:?}"
            );
        }
    }
}
