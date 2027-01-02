//! What the DSP-2 computes, without its program, as for the DSP-1 (see
//! there): Dungeon Master draws its walls with it, in bytes of two pixels.
//! The chip's answers are these to the bit.

use serde::{Deserialize, Serialize};

/// What is read when no command answers.
const IDLE: u8 = 0xFF;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Dsp2 {
    command: u8,
    /// Bytes taken, and how many the command is known to want so far; 0: it
    /// waits for a command.
    takes: Vec<u8>,
    wants: usize,
    gives: Vec<u8>,
    at: usize,
    clear: u8,
}

/// A byte's two pixels, the left one first.
fn pixels(v: u8) -> [u8; 2] {
    [v >> 4, v & 0xF]
}

impl Dsp2 {
    pub fn read_data(&mut self) -> u8 {
        let v = self.gives.get(self.at).copied().unwrap_or(IDLE);
        self.at += 1;
        v
    }

    pub fn write_data(&mut self, v: u8) {
        if self.wants == 0 {
            self.command = v & 0xF;
            self.takes.clear();
            self.gives.clear();
            self.at = 0;
            self.wants = match self.command {
                0x1 => 32,
                0x3 | 0x5 | 0x6 => 1,
                0x7..=0x9 => 4,
                0xD => 2,
                _ => 0,
            };
            return;
        }
        self.takes.push(v);
        if self.takes.len() < self.wants {
            return;
        }
        // The first bytes of some are how many follow.
        let size = usize::from(self.takes[0]);
        let all = match self.command {
            0x5 => 1 + 2 * size,
            0x6 => 1 + size,
            0xD => 2 + size.div_ceil(2),
            _ => self.wants,
        };
        if self.takes.len() < all {
            self.wants = all;
            return;
        }
        self.wants = 0;
        self.gives = self.answer();
    }

    /// Always ready, by single bytes.
    pub fn status(&self) -> u8 {
        0x84
    }

    fn answer(&mut self) -> Vec<u8> {
        let t = &self.takes;
        let word = |at: usize| i32::from(i16::from_le_bytes([t[at], t[at + 1]]));
        match self.command {
            0x1 => tile(t),
            0x3 => {
                self.clear = t[0] & 0xF;
                Vec::new()
            }
            // One picture over another, but for a colour.
            0x5 => {
                let (under, over) = t[1..].split_at(usize::from(t[0]));
                let mix = |(u, o): (&u8, &u8)| {
                    let [left, right] = [0, 1].map(|k| match pixels(*o)[k] {
                        v if v == self.clear => pixels(*u)[k],
                        v => v,
                    });
                    left << 4 | right
                };
                under.iter().zip(over).map(mix).collect()
            }
            // Seen in a mirror.
            0x6 => t[1..].iter().rev().map(|v| v.rotate_left(4)).collect(),
            // (A bug of the chip's: the top bit gets lost, the sixteenth
            // becomes as the one below.)
            0x9 => {
                let v = word(0) * word(2);
                (v & 0x7FFF_7FFF | v << 1 & 0x8000).to_le_bytes().into()
            }
            // A line made shorter (never longer), of as many pixels.
            0xD => {
                let (from, to) = (usize::from(t[0]), usize::from(t[1]));
                let pixel = |k: usize| {
                    let at = if from <= to {
                        k
                    } else {
                        (k * ((from << 10) / (to + 1))) >> 10
                    };
                    t.get(2 + at / 2).map_or(0, |v| pixels(*v)[at & 1])
                };
                (0..to.div_ceil(2))
                    .map(|k| pixel(2 * k) << 4 | pixel(2 * k + 1))
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

/// Eight lines of eight pixels, as the picture unit wants them: by planes.
fn tile(t: &[u8]) -> Vec<u8> {
    let mut out = vec![0; 32];
    for (k, v) in t.iter().enumerate() {
        let (line, column) = (k / 4, k % 4);
        for (x, p) in pixels(*v).into_iter().enumerate() {
            for plane in 0..4 {
                let at = plane / 2 * 16 + 2 * line + plane % 2;
                out[at] |= (p >> plane & 1) << (7 - 2 * column - x);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::nec::Nec;

    fn ask(chip: &mut Dsp2, takes: &[u8], gives: usize) -> Vec<u8> {
        takes.iter().for_each(|v| chip.write_data(*v));
        (0..gives).map(|_| chip.read_data()).collect()
    }

    #[test]
    fn draws() {
        let mut chip = Dsp2::default();
        ask(&mut chip, &[0x03, 0x0C], 0);
        assert_eq!(
            ask(&mut chip, &[0x05, 2, 0x12, 0x34, 0xC5, 0x6C], 3),
            [0x15, 0x64, IDLE]
        );
        assert_eq!(ask(&mut chip, &[0x06, 2, 0x12, 0x34], 2), [0x43, 0x21]);
        let mut lines = vec![0x01, 0x12, 0x48, 0x00, 0x0F];
        lines.resize(33, 0);
        let tile = ask(&mut chip, &lines, 32);
        assert_eq!((tile[0], tile[1], tile[16], tile[17]), (0x81, 0x41, 0x21, 0x11));
    }

    /// As the DSP-1's: with the chip's program in `TEXEL_SNES_CHIPS`.
    #[test]
    fn answers_as_the_chip() {
        let Ok(folder) = std::env::var("TEXEL_SNES_CHIPS") else {
            return;
        };
        let file = std::fs::read(format!("{folder}/DSP2 (World) (Enhancement Chip).bin")).unwrap();
        let mut real = Nec::new(&file, 7_600_000, 21_477_270).unwrap();
        let mut clock = 0;
        // (It says it is ready as soon as it has a byte: games know to wait.)
        let mut wait = |real: &mut Nec| {
            clock += 200_000;
            real.run(clock);
            assert_ne!(real.status() & 0x80, 0);
        };
        let mut ours = Dsp2::default();
        let mut seed = 1_u32;
        let mut any = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as u8
        };
        for k in 0..600 {
            let size = any() % 60 + 1;
            let (takes, gives) = match k % 6 {
                0 => (vec![1; 33], 32),
                1 => (vec![3, any()], 0),
                2 => (
                    [vec![5, size], vec![0; 2 * usize::from(size)]].concat(),
                    usize::from(size),
                ),
                3 => ([vec![6, size], vec![0; usize::from(size)]].concat(), usize::from(size)),
                4 => (vec![9; 5], 4),
                _ => {
                    let size = (size & !1).max(4);
                    let to = any() % (size / 2) * 2 + 2;
                    let line = vec![0; usize::from(size / 2)];
                    ([vec![0xD, size, to], line].concat(), usize::from(to / 2))
                }
            };
            let from = [1, 1, 2, 2, 1, 3][k % 6];
            let mut takes = takes;
            takes.iter_mut().skip(from).for_each(|v| *v = any());
            let mut a = Vec::new();
            for v in &takes {
                wait(&mut real);
                real.write_data(*v);
            }
            for _ in 0..gives {
                wait(&mut real);
                a.push(real.read_data());
            }
            assert_eq!(ask(&mut ours, &takes, gives), a, "{takes:02X?}");
        }
    }
}
