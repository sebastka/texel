//! The sound: two square waves (the first with a sweep), a wave of 32
//! samples, and noise. Run when something looks at it or changes it.

use serde::{Deserialize, Serialize};

use crate::synth::Synth;

const DUTY: [u8; 4] = [0b0000_0001, 0b1000_0001, 0b1000_0111, 0b0111_1110];

#[derive(Clone, Default, Serialize, Deserialize)]
struct Length {
    left: u16,
    on: bool,
}

impl Length {
    /// True: the channel ends.
    fn clock(&mut self) -> bool {
        if !self.on || self.left == 0 {
            return false;
        }
        self.left -= 1;
        self.left == 0
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Envelope {
    reg: u8,
    volume: u8,
    timer: u8,
}

impl Envelope {
    fn dac(&self) -> bool {
        self.reg & 0xF8 != 0
    }

    fn trigger(&mut self) {
        self.volume = self.reg >> 4;
        self.timer = self.reg & 7;
    }

    fn clock(&mut self) {
        if self.reg & 7 == 0 {
            return;
        }
        self.timer = self.timer.saturating_sub(1);
        if self.timer == 0 {
            self.timer = self.reg & 7;
            if self.reg & 8 != 0 {
                self.volume = (self.volume + 1).min(15);
            } else {
                self.volume = self.volume.saturating_sub(1);
            }
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Square {
    on: bool,
    duty: u8,
    pos: u8,
    freq: u16,
    /// Clocks until the next step.
    timer: u32,
    length: Length,
    envelope: Envelope,
}

impl Square {
    fn period(&self) -> u32 {
        (2048 - u32::from(self.freq)) * 4
    }

    fn output(&self) -> u8 {
        if self.on && DUTY[usize::from(self.duty)] >> (7 - self.pos) & 1 != 0 {
            self.envelope.volume
        } else {
            0
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Sweep {
    reg: u8,
    on: bool,
    timer: u8,
    shadow: u16,
    /// It went down since the trigger.
    negated: bool,
}

impl Sweep {
    fn next(&mut self) -> u16 {
        let by = self.shadow >> (self.reg & 7);
        if self.reg & 8 != 0 {
            self.negated = true;
            self.shadow - by
        } else {
            self.shadow + by
        }
    }

    fn reload(&mut self) {
        self.timer = match self.reg >> 4 & 7 {
            0 => 8,
            n => n,
        };
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Wave {
    on: bool,
    dac: bool,
    level: u8,
    freq: u16,
    timer: u32,
    pos: u8,
    sample: u8,
    length: Length,
    ram: [u8; 16],
    /// Clocks since it last read its memory.
    since: u32,
}

impl Wave {
    fn period(&self) -> u32 {
        (2048 - u32::from(self.freq)) * 2
    }

    fn output(&self) -> u8 {
        if !self.on || self.level == 0 {
            return 0;
        }
        let nibble = if self.pos & 1 == 0 {
            self.sample >> 4
        } else {
            self.sample & 0xF
        };
        nibble >> (self.level - 1)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Noise {
    on: bool,
    reg: u8,
    lfsr: u16,
    timer: u32,
    length: Length,
    envelope: Envelope,
}

impl Noise {
    fn period(&self) -> u32 {
        let base = match self.reg & 7 {
            0 => 8,
            n => 16 * u32::from(n),
        };
        base << (self.reg >> 4)
    }

    fn step(&mut self) {
        let bit = (self.lfsr ^ self.lfsr >> 1) & 1;
        self.lfsr = self.lfsr >> 1 | bit << 14;
        if self.reg & 8 != 0 {
            self.lfsr = self.lfsr & !0x40 | bit << 6;
        }
    }

    fn output(&self) -> u8 {
        if self.on && self.lfsr & 1 == 0 {
            self.envelope.volume
        } else {
            0
        }
    }
}

/// Of the channels' 15 levels, in what the synthesiser is given.
pub const STEP: i32 = 16;
/// See `Apu::up`: each part of it takes 2 ms.
const UP: u8 = 8;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Apu {
    cgb: bool,
    power: bool,
    s1: Square,
    sweep: Sweep,
    s2: Square,
    wave: Wave,
    noise: Noise,
    /// NR50, NR51.
    volume: u8,
    pan: u8,
    /// The next of the eight steps of lengths, sweep and envelopes.
    step: u8,
    /// Clocks not run yet.
    behind: u32,
    /// Those run since the last frame's end.
    now: u32,
    /// What each channel gives, left and right.
    levels: [[i32; 2]; 4],
    /// How far each channel's converter is up, of `UP`: on, it gives a level
    /// even for silence, and a change of volume is then heard (the speech in
    /// Chessmaster). It comes and goes over some milliseconds. (Kept apart in
    /// save states: see `charge`.)
    #[serde(skip)]
    up: [u8; 4],
    #[serde(skip)]
    pub synth: Synth,
}

impl Apu {
    pub fn new(cgb: bool) -> Self {
        let mut apu = Self { cgb, ..Self::default() };
        if cgb {
            apu.wave.ram = [0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF];
        }
        apu
    }

    /// As the console's own start leaves it: its sound has died away, its
    /// channel still on.
    /// `chime`: played by this console (the Super Nintendo plays its own).
    pub fn after_boot(&mut self, chime: bool) {
        for (reg, v) in [
            (0x26, 0x80),
            (0x11, 0x80),
            (0x12, 0xF3),
            (0x25, 0xF3),
            (0x24, 0x77),
            (0x13, 0xC1),
            (0x14, if chime { 0x87 } else { 0x07 }),
        ] {
            self.write(reg, v);
        }
        self.s1.envelope.volume = 0;
        self.settle(None);
        self.synth = Synth::default();
    }

    pub fn pass(&mut self, clocks: u32) {
        self.behind += clocks;
        if self.behind >= 4096 {
            self.catch_up();
        }
    }

    fn converters(&self) -> [bool; 4] {
        [
            self.s1.envelope.dac(),
            self.s2.envelope.dac(),
            self.wave.dac,
            self.noise.envelope.dac(),
        ]
    }

    /// The converters' charge, for a save state.
    pub fn charge(&self) -> [u8; 4] {
        self.up
    }

    /// As after a while, or with the charge of a save state; without a sound.
    pub fn settle(&mut self, charge: Option<[u8; 4]>) {
        self.up = match charge {
            Some(c) => c.map(|v| v.min(UP)),
            None => self.converters().map(|on| if on { UP } else { 0 }),
        };
        let synth = std::mem::take(&mut self.synth);
        self.hear_all();
        self.synth = synth;
    }

    /// The levels as they are, `at` clocks after `now`.
    fn hear(&mut self, channel: usize, at: u32) {
        let v = i32::from(match channel {
            0 => self.s1.output(),
            1 => self.s2.output(),
            2 => self.wave.output(),
            _ => self.noise.output(),
        });
        let v = STEP * v - STEP * 15 / 2 * i32::from(self.up[channel]) / i32::from(UP);
        let side = |on: u8, volume: u8| {
            if on >> channel & 1 != 0 {
                v * (i32::from(volume & 7) + 1)
            } else {
                0
            }
        };
        let level = [side(self.pan >> 4, self.volume >> 4), side(self.pan, self.volume)];
        let before = std::mem::replace(&mut self.levels[channel], level);
        if before != level {
            self.synth
                .step(self.now + at, [level[0] - before[0], level[1] - before[1]]);
        }
    }

    fn hear_all(&mut self) {
        for c in 0..4 {
            self.hear(c, 0);
        }
    }

    pub fn catch_up(&mut self) {
        let clocks = std::mem::take(&mut self.behind);
        if clocks == 0 {
            return;
        }
        if self.power {
            for second in [false, true] {
                let mut at = 0;
                loop {
                    let s = if second { &mut self.s2 } else { &mut self.s1 };
                    if !s.on {
                        break;
                    }
                    if s.timer > clocks - at {
                        s.timer -= clocks - at;
                        break;
                    }
                    at += s.timer;
                    s.timer = s.period();
                    s.pos = (s.pos + 1) & 7;
                    self.hear(usize::from(second), at);
                }
            }
            let mut at = 0;
            while self.wave.on {
                if self.wave.timer > clocks - at {
                    self.wave.timer -= clocks - at;
                    self.wave.since += clocks - at;
                    break;
                }
                at += self.wave.timer;
                self.wave.timer = self.wave.period();
                self.wave.pos = (self.wave.pos + 1) & 31;
                self.wave.sample = self.wave.ram[usize::from(self.wave.pos >> 1)];
                self.wave.since = 0;
                self.hear(2, at);
            }
            let mut at = 0;
            // (Its two slowest rates never come.)
            while self.noise.on && self.noise.reg >> 4 < 14 {
                if self.noise.timer > clocks - at {
                    self.noise.timer -= clocks - at;
                    break;
                }
                at += self.noise.timer;
                self.noise.timer = self.noise.period();
                self.noise.step();
                self.hear(3, at);
            }
        }
        self.now += clocks;
    }

    /// A frame's end: its samples.
    pub fn end_frame(&mut self) {
        self.catch_up();
        self.synth.end(std::mem::take(&mut self.now));
    }

    /// The divider's step, 512 times a second.
    pub fn divider(&mut self) {
        self.catch_up();
        let converters = self.converters();
        for (up, on) in self.up.iter_mut().zip(converters) {
            *up = if on { (*up + 1).min(UP) } else { up.saturating_sub(1) };
        }
        if !self.power {
            self.hear_all();
            return;
        }
        let step = self.step;
        self.step = (step + 1) & 7;
        if step & 1 == 0 {
            self.s1.on &= !self.s1.length.clock();
            self.s2.on &= !self.s2.length.clock();
            self.wave.on &= !self.wave.length.clock();
            self.noise.on &= !self.noise.length.clock();
        }
        if step & 3 == 2 && self.sweep.on {
            self.sweep.timer = self.sweep.timer.saturating_sub(1);
            if self.sweep.timer == 0 {
                self.sweep.reload();
                if self.sweep.reg >> 4 & 7 != 0 {
                    let next = self.sweep.next();
                    if next > 2047 {
                        self.s1.on = false;
                    } else if self.sweep.reg & 7 != 0 {
                        (self.sweep.shadow, self.s1.freq) = (next, next);
                        if self.sweep.next() > 2047 {
                            self.s1.on = false;
                        }
                    }
                }
            }
        }
        if step == 7 {
            self.s1.envelope.clock();
            self.s2.envelope.clock();
            self.noise.envelope.clock();
        }
        self.hear_all();
    }

    /// The four channels' present outputs (PCM12, PCM34).
    pub fn digital(&mut self, second: bool) -> u8 {
        self.catch_up();
        if second {
            self.wave.output() | self.noise.output() << 4
        } else {
            self.s1.output() | self.s2.output() << 4
        }
    }

    pub fn read(&mut self, reg: u8) -> u8 {
        self.catch_up();
        let length = |l: &Length| 0xBF | u8::from(l.on) << 6;
        match reg {
            0x10 => self.sweep.reg | 0x80,
            0x11 => self.s1.duty << 6 | 0x3F,
            0x12 => self.s1.envelope.reg,
            0x14 => length(&self.s1.length),
            0x16 => self.s2.duty << 6 | 0x3F,
            0x17 => self.s2.envelope.reg,
            0x19 => length(&self.s2.length),
            0x1A => u8::from(self.wave.dac) << 7 | 0x7F,
            0x1C => self.wave.level << 5 | 0x9F,
            0x1E => length(&self.wave.length),
            0x21 => self.noise.envelope.reg,
            0x22 => self.noise.reg,
            0x23 => length(&self.noise.length),
            0x24 => self.volume,
            0x25 => self.pan,
            0x26 => {
                u8::from(self.power) << 7
                    | 0x70
                    | u8::from(self.s1.on)
                    | u8::from(self.s2.on) << 1
                    | u8::from(self.wave.on) << 2
                    | u8::from(self.noise.on) << 3
            }
            0x30..=0x3F => match self.wave_at(reg) {
                Some(i) => self.wave.ram[i],
                None => 0xFF,
            },
            _ => 0xFF,
        }
    }

    /// Where in the wave's memory an access goes: while it plays, where it
    /// plays (the first consoles: only as it reads there).
    fn wave_at(&self, reg: u8) -> Option<usize> {
        if !self.wave.on {
            return Some(usize::from(reg & 15));
        }
        (self.cgb || self.wave.since < 2).then_some(usize::from(self.wave.pos >> 1))
    }

    pub fn write(&mut self, reg: u8, v: u8) {
        self.catch_up();
        if let 0x30..=0x3F = reg {
            if let Some(i) = self.wave_at(reg) {
                self.wave.ram[i] = v;
            }
            return;
        }
        if reg == 0x26 {
            self.set_power(v & 0x80 != 0);
            return;
        }
        if !self.power && (self.cgb || !matches!(reg, 0x11 | 0x16 | 0x1B | 0x20)) {
            return;
        }
        // Whether the next step leaves the lengths alone: setting one to
        // count then counts at once.
        let early = self.step & 1 != 0;
        match reg {
            0x10 => {
                self.sweep.reg = v & 0x7F;
                if self.sweep.negated && v & 8 == 0 {
                    self.s1.on = false;
                }
            }
            0x11 | 0x16 => {
                let power = self.power;
                let s = if reg == 0x11 { &mut self.s1 } else { &mut self.s2 };
                if power {
                    s.duty = v >> 6;
                }
                s.length.left = 64 - u16::from(v & 63);
            }
            0x12 | 0x17 => {
                let s = if reg == 0x12 { &mut self.s1 } else { &mut self.s2 };
                // Written while it plays, the volume goes up by one (many
                // games set it so).
                if s.on && s.envelope.reg & 7 == 0 && v & 8 != 0 && s.envelope.reg & 8 != 0 {
                    s.envelope.volume = (s.envelope.volume + 1) & 15;
                }
                s.envelope.reg = v;
                s.on &= s.envelope.dac();
            }
            0x13 => self.s1.freq = self.s1.freq & 0x700 | u16::from(v),
            0x18 => self.s2.freq = self.s2.freq & 0x700 | u16::from(v),
            0x14 | 0x19 => {
                let s = if reg == 0x14 { &mut self.s1 } else { &mut self.s2 };
                s.freq = s.freq & 0xFF | u16::from(v & 7) << 8;
                if set_length(&mut s.length, v, early, 64) {
                    s.on = false;
                }
                if v & 0x80 != 0 {
                    // It takes a moment to start, less when it plays.
                    s.timer = s.period() + if s.on { 4 } else { 8 };
                    s.on = s.envelope.dac();
                    s.envelope.trigger();
                    if reg == 0x14 {
                        self.sweep.shadow = self.s1.freq;
                        self.sweep.negated = false;
                        self.sweep.reload();
                        self.sweep.on = self.sweep.reg & 0x77 != 0;
                        if self.sweep.reg & 7 != 0 && self.sweep.next() > 2047 {
                            self.s1.on = false;
                        }
                    }
                }
            }
            0x1A => {
                self.wave.dac = v & 0x80 != 0;
                self.wave.on &= self.wave.dac;
            }
            0x1B => self.wave.length.left = 256 - u16::from(v),
            0x1C => self.wave.level = v >> 5 & 3,
            0x1D => self.wave.freq = self.wave.freq & 0x700 | u16::from(v),
            0x1E => {
                self.wave.freq = self.wave.freq & 0xFF | u16::from(v & 7) << 8;
                if set_length(&mut self.wave.length, v, early, 256) {
                    self.wave.on = false;
                }
                if v & 0x80 != 0 {
                    self.trigger_wave();
                }
            }
            0x20 => self.noise.length.left = 64 - u16::from(v & 63),
            0x21 => {
                self.noise.envelope.reg = v;
                self.noise.on &= self.noise.envelope.dac();
            }
            0x22 => self.noise.reg = v,
            0x23 => {
                if set_length(&mut self.noise.length, v, early, 64) {
                    self.noise.on = false;
                }
                if v & 0x80 != 0 {
                    self.noise.on = self.noise.envelope.dac();
                    self.noise.timer = self.noise.period();
                    self.noise.lfsr = 0x7FFF;
                    self.noise.envelope.trigger();
                }
            }
            0x24 => self.volume = v,
            0x25 => self.pan = v,
            _ => {}
        }
        self.hear_all();
    }

    fn trigger_wave(&mut self) {
        let w = &mut self.wave;
        // The first consoles spoil the wave's start when it is started
        // again just as it reads.
        if !self.cgb && w.on && w.timer == 2 {
            let at = usize::from((w.pos + 1) & 31) >> 1;
            if at < 4 {
                w.ram[0] = w.ram[at];
            } else {
                let from = at & !3;
                w.ram.copy_within(from..from + 4, 0);
            }
        }
        w.on = w.dac;
        w.pos = 0;
        w.timer = w.period() + 6;
        w.since = 2;
    }

    fn set_power(&mut self, on: bool) {
        if on == self.power {
            return;
        }
        let lengths = [
            self.s1.length.left,
            self.s2.length.left,
            self.wave.length.left,
            self.noise.length.left,
        ];
        let ram = self.wave.ram;
        (self.s1, self.s2) = Default::default();
        self.sweep = Sweep::default();
        self.wave = Wave { ram, ..Wave::default() };
        self.noise = Noise::default();
        (self.volume, self.pan, self.step) = (0, 0, 0);
        self.power = on;
        if !self.cgb {
            [
                self.s1.length.left,
                self.s2.length.left,
                self.wave.length.left,
                self.noise.length.left,
            ] = lengths;
        }
        self.hear_all();
    }
}

/// NRx4's part about the length. True: the channel ends.
fn set_length(length: &mut Length, v: u8, early: bool, most: u16) -> bool {
    let mut ends = false;
    let was = std::mem::replace(&mut length.on, v & 0x40 != 0);
    if early && !was && length.clock() {
        ends = v & 0x80 == 0;
    }
    if v & 0x80 != 0 && length.left == 0 {
        length.left = most - u16::from(early && length.on);
    }
    ends
}
