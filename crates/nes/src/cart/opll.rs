//! The sound of Konami's VRC7: six voices, each a sine wave bent by another
//! (a small Yamaha OPLL), all in whole numbers.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// The instruments in the chip's ROM; the first is the program's own.
const VOICES: [[u8; 8]; 16] = [
    [0; 8],
    [0x03, 0x21, 0x05, 0x06, 0xE8, 0x81, 0x42, 0x27],
    [0x13, 0x41, 0x14, 0x0D, 0xD8, 0xF6, 0x23, 0x12],
    [0x11, 0x11, 0x08, 0x08, 0xFA, 0xB2, 0x20, 0x12],
    [0x31, 0x61, 0x0C, 0x07, 0xA8, 0x64, 0x61, 0x27],
    [0x32, 0x21, 0x1E, 0x06, 0xE1, 0x76, 0x01, 0x28],
    [0x02, 0x01, 0x06, 0x00, 0xA3, 0xE2, 0xF4, 0xF4],
    [0x21, 0x61, 0x1D, 0x07, 0x82, 0x81, 0x11, 0x07],
    [0x23, 0x21, 0x22, 0x17, 0xA2, 0x72, 0x01, 0x17],
    [0x35, 0x11, 0x25, 0x00, 0x40, 0x73, 0x72, 0x01],
    [0xB5, 0x01, 0x0F, 0x0F, 0xA8, 0xA5, 0x51, 0x02],
    [0x17, 0xC1, 0x24, 0x07, 0xF8, 0xF8, 0x22, 0x12],
    [0x71, 0x23, 0x11, 0x06, 0x65, 0x74, 0x18, 0x16],
    [0x01, 0x02, 0xD3, 0x05, 0xC9, 0x95, 0x03, 0x02],
    [0x61, 0x63, 0x0C, 0x00, 0x94, 0xC0, 0x33, 0xF6],
    [0x21, 0x72, 0x0D, 0x00, 0xC1, 0xD5, 0x56, 0x06],
];

/// Cycles of the console's processor for a sample.
const SAMPLE: u64 = 36;

/// Twice the multiplier of a wave's pitch.
const TIMES: [u32; 16] = [1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 20, 24, 24, 30, 30];

/// Higher notes are softer: by the note's high bits, in 3/8 dB, for the
/// highest octave.
const SOFTER: [i32; 16] = [0, 48, 64, 74, 80, 86, 90, 94, 96, 100, 102, 104, 106, 108, 110, 112];

/// The vibrato, by the note's high bits and its own eight steps.
const VIBRATO: [[i8; 8]; 8] = [
    [0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 1, 0, 0, 0, -1, 0],
    [0, 1, 2, 1, 0, -1, -2, -1],
    [0, 1, 3, 1, 0, -1, -3, -1],
    [0, 2, 4, 2, 0, -2, -4, -2],
    [0, 2, 5, 2, 0, -2, -5, -2],
    [0, 3, 6, 3, 0, -3, -6, -3],
    [0, 3, 7, 3, 0, -3, -7, -3],
];

/// How the envelopes' steps are spread over eight, by the rate's low bits.
const SPREAD: [[u8; 8]; 4] = [
    [0, 1, 0, 1, 0, 1, 0, 1],
    [0, 1, 0, 1, 1, 1, 0, 1],
    [0, 1, 1, 1, 0, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1],
];

/// The softest.
const SILENT: u8 = 127;

struct Tables {
    /// A quarter of a sine, as how much softer than the loudest: 256 for a
    /// half.
    sine: [u16; 256],
    /// Back from that.
    linear: [u16; 256],
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Box<Tables>> = OnceLock::new();
    TABLES.get_or_init(|| {
        // (Rounded to whole numbers, far from where machines could differ.)
        Box::new(Tables {
            sine: std::array::from_fn(|i| {
                let x = ((i as f64 + 0.5) * std::f64::consts::PI / 512.0).sin();
                (-x.log2() * 256.0).round() as u16
            }),
            linear: std::array::from_fn(|i| (((255 - i) as f64 / 256.0).exp2() * 1024.0).round() as u16),
        })
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    /// The note before is hushed.
    Hush,
    Attack,
    Decay,
    Sustain,
    #[default]
    Release,
}

/// One of the two waves of a voice.
#[derive(Clone, Serialize, Deserialize)]
struct Wave {
    phase: u32,
    stage: Stage,
    /// How much softer, in 3/8 dB.
    soft: u8,
    out: [i16; 2],
}

impl Default for Wave {
    fn default() -> Self {
        Self {
            phase: 0,
            stage: Stage::Release,
            soft: SILENT,
            out: [0; 2],
        }
    }
}

/// What an instrument says of one wave.
struct Shape {
    flags: u8,
    attack: u8,
    decay: u8,
    sustain: u8,
    release: u8,
    /// Of the level, by the height of the note.
    scale: u8,
    half: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Opll {
    select: u8,
    custom: [u8; 8],
    notes: [[u8; 3]; 6],
    waves: [[Wave; 2]; 6],
    /// Samples made.
    count: u32,
    /// When the next is due.
    at: u64,
    level: i32,
}

impl Default for Opll {
    fn default() -> Self {
        Self {
            select: 0,
            custom: [0; 8],
            notes: [[0; 3]; 6],
            waves: Default::default(),
            count: 0,
            at: SAMPLE,
            level: 0,
        }
    }
}

impl Opll {
    pub fn is_whole(&self) -> bool {
        self.at < 1 << 60 && self.waves.iter().flatten().all(|w| w.soft <= SILENT)
    }

    pub fn select(&mut self, v: u8) {
        self.select = v;
    }

    pub fn silence(&mut self) {
        *self = Self {
            at: self.at,
            level: self.level,
            ..Self::default()
        };
    }

    pub fn write(&mut self, v: u8) {
        let n = usize::from(self.select & 15);
        match self.select {
            0..8 => self.custom[n] = v,
            0x10..0x40 if n < 6 => {
                let which = usize::from(self.select >> 4) - 1;
                let before = std::mem::replace(&mut self.notes[n][which], v);
                if which == 1 && (v ^ before) & 0x10 != 0 {
                    let stage = if v & 0x10 != 0 { Stage::Hush } else { Stage::Release };
                    let held = self.voice(n)[0] & 0x20 != 0;
                    for (i, w) in self.waves[n].iter_mut().enumerate() {
                        // (The first wave of a held sound goes on.)
                        if stage == Stage::Hush || i == 1 || !held {
                            w.stage = stage;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn voice(&self, n: usize) -> [u8; 8] {
        match self.notes[n][2] >> 4 {
            0 => self.custom,
            i => VOICES[usize::from(i)],
        }
    }

    pub fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        while self.at <= to {
            self.level = self.sample();
            out(self.at, self.level);
            self.at += SAMPLE;
        }
    }

    fn sample(&mut self) -> i32 {
        self.count = self.count.wrapping_add(1);
        // The slow waves all voices share: softer and louder, up and down.
        let t = self.count / 64 % 210;
        let tremolo = (if t < 105 { t } else { 209 - t } / 8) as i32;
        let step = (self.count / 1024 % 8) as usize;
        let mut sum = 0;
        for n in 0..6 {
            if self.waves[n][1].soft >= SILENT && self.waves[n][1].stage != Stage::Hush {
                // (Silent, but for where its waves are.)
                self.waves[n][1].out = [0; 2];
            }
            sum += self.voice_sample(n, tremolo, step);
        }
        sum * 5 / 8
    }

    fn voice_sample(&mut self, n: usize, tremolo: i32, step: usize) -> i32 {
        let voice = self.voice(n);
        let [low, high, volume] = self.notes[n];
        let note = u32::from(high & 1) << 8 | u32::from(low);
        let octave = u32::from(high >> 1 & 7);
        let count = self.count;
        let mut bend = 0;
        for i in 0..2 {
            let shape = Shape {
                flags: voice[i],
                attack: voice[4 + i] >> 4,
                decay: voice[4 + i] & 15,
                sustain: voice[6 + i] >> 4,
                release: voice[6 + i] & 15,
                scale: voice[2 + i] >> 6,
                half: voice[3] >> (3 + i) & 1 != 0,
            };
            let w = &mut self.waves[n][i];
            let by = if shape.flags & 0x40 != 0 {
                VIBRATO[(note >> 6) as usize][step]
            } else {
                0
            };
            let pitch = (2 * note).wrapping_add_signed(i32::from(by));
            let times = TIMES[usize::from(shape.flags & 15)];
            w.phase = w.phase.wrapping_add((pitch.wrapping_mul(times) << octave) >> 2) & 0x7_FFFF;
            let keys = (octave << 1 | note >> 8) as u8;
            w.envelope(&shape, keys, high & 0x20 != 0, count);
            let level = if i == 0 {
                i32::from(voice[2] & 0x3F)
            } else {
                i32::from(volume & 15) * 4
            };
            let mut soft = i32::from(w.soft) + 2 * level;
            if shape.scale > 0 {
                let high = SOFTER[(note >> 5) as usize] - 16 * (7 - octave as i32);
                soft += high.max(0) >> (3 - shape.scale);
            }
            if shape.flags & 0x80 != 0 {
                soft += tremolo;
            }
            let shift = if i == 0 {
                match voice[3] & 7 {
                    0 => 0,
                    f => (i32::from(w.out[0]) + i32::from(w.out[1])) >> (9 - f),
                }
            } else {
                bend
            };
            let v = if w.soft >= SILENT {
                0
            } else {
                wave((w.phase >> 9) as i32 + shift, soft, shape.half)
            };
            w.out = [w.out[1], v as i16];
            bend = v;
        }
        // (The mean of two: what its converter's filter does.)
        bend
    }
}

/// The sine at a phase of 1024 steps, that much softer (in 3/8 dB).
fn wave(phase: i32, soft: i32, half: bool) -> i32 {
    let phase = phase & 1023;
    let down = phase & 512 != 0;
    if down && half {
        return 0;
    }
    let i = phase & 255;
    let i = if phase & 256 != 0 { 255 - i } else { i };
    let t = tables();
    let log = i32::from(t.sine[i as usize]) + (soft << 4);
    if log >= 13 << 8 {
        return 0;
    }
    let v = i32::from(t.linear[(log & 255) as usize]) >> (log >> 8) << 1;
    if down { -v } else { v }
}

impl Wave {
    fn envelope(&mut self, s: &Shape, keys: u8, long: bool, count: u32) {
        let held = s.flags & 0x20 != 0;
        let rate = match self.stage {
            Stage::Hush => 12,
            Stage::Attack => s.attack,
            Stage::Decay => s.decay,
            Stage::Sustain if held => 0,
            Stage::Sustain => s.release,
            Stage::Release if long => 5,
            Stage::Release if held => s.release,
            Stage::Release => 7,
        };
        let by_key = if s.flags & 0x10 != 0 { keys } else { keys >> 2 };
        let rate = if rate == 0 { 0 } else { (4 * rate + by_key).min(63) };
        let (high, spread) = (rate >> 2, &SPREAD[usize::from(rate & 3)]);
        let slow = if high < 12 { 13 - u32::from(high) } else { 0 };
        let due = high > 0 && count & ((1 << slow) - 1) == 0;
        let step = spread[(count >> slow & 7) as usize];
        let fine = ((count & 0xC) >> 1) as usize;
        if self.stage == Stage::Attack {
            let by = match high {
                12 => 4 - spread[fine],
                13 => 3 - spread[fine],
                14 => 2 - spread[fine],
                _ => 4 * step,
            };
            if due && by > 0 && high < 15 {
                self.soft = self.soft.saturating_sub((self.soft >> by) + 1);
            }
            if high == 15 {
                self.soft = 0;
            }
            if self.soft == 0 {
                self.stage = Stage::Decay;
            }
            return;
        }
        if due {
            let by = match high {
                13 => spread[fine | (count & 1) as usize],
                14 => 1 + spread[fine],
                15 => 2,
                _ => step,
            };
            self.soft = (self.soft + by).min(SILENT);
        }
        match self.stage {
            Stage::Decay if self.soft >> 3 >= s.sustain => self.stage = Stage::Sustain,
            Stage::Hush if self.soft >= 124 => {
                self.stage = Stage::Attack;
                self.soft = SILENT;
                self.phase = 0;
            }
            _ => {}
        }
    }
}
