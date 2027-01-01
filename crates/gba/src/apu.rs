//! The sound: the Game Boy's four channels, and two that play what is
//! written to them. All are mixed at the rate the console's converter asks
//! for. Run when something looks at it or changes it.

use serde::{Deserialize, Serialize};

use crate::synth::Synth;

const DUTY: [u8; 4] = [0b0000_0001, 0b1000_0001, 0b1000_0111, 0b0111_1110];
/// Cycles between two steps of the lengths, sweep and envelopes.
const STEP: u32 = 32_768;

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
    fn is_heard(&self) -> bool {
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

/// Cycles until a channel's next step, and the steps taken in `cycles`.
fn steps(timer: &mut u32, period: u32, cycles: u32) -> u32 {
    if cycles < *timer {
        *timer -= cycles;
        return 0;
    }
    let past = cycles - *timer;
    *timer = period - past % period;
    1 + past / period
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Square {
    on: bool,
    duty: u8,
    pos: u8,
    freq: u16,
    /// Cycles until the next step.
    timer: u32,
    length: Length,
    envelope: Envelope,
}

impl Square {
    fn period(&self) -> u32 {
        (2048 - u32::from(self.freq & 0x7FF)) * 16
    }

    fn run(&mut self, cycles: u32) {
        if self.on {
            let period = self.period();
            let n = steps(&mut self.timer, period, cycles);
            self.pos = (self.pos as u32 + n) as u8 & 7;
        }
    }

    fn output(&self) -> i32 {
        let v = 8 * i32::from(self.envelope.volume);
        if !self.on {
            0
        } else if DUTY[usize::from(self.duty & 3)] >> (7 - (self.pos & 7)) & 1 != 0 {
            v
        } else {
            -v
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
            self.shadow.wrapping_sub(by)
        } else {
            self.shadow.wrapping_add(by)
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
    /// Bit 5: both banks are played; 6: which is, or is first; 7: on.
    select: u8,
    /// Bits 5 and 6: how loud; 7: three quarters.
    level: u8,
    freq: u16,
    timer: u32,
    pos: u8,
    length: Length,
    ram: [[u8; 16]; 2],
}

impl Wave {
    fn period(&self) -> u32 {
        (2048 - u32::from(self.freq & 0x7FF)) * 8
    }

    fn run(&mut self, cycles: u32) {
        if self.on {
            let period = self.period();
            let n = steps(&mut self.timer, period, cycles);
            self.pos = (u32::from(self.pos) + n) as u8 & 63;
        }
    }

    fn output(&self) -> i32 {
        if !self.on {
            return 0;
        }
        let both = self.select & 0x20 != 0;
        let bank = usize::from(self.select >> 6 & 1) ^ usize::from(both && self.pos & 32 != 0);
        let byte = self.ram[bank][usize::from(self.pos >> 1 & 15)];
        let digit = if self.pos & 1 == 0 { byte >> 4 } else { byte & 15 };
        let quarters = if self.level & 0x80 != 0 {
            3
        } else {
            [0, 4, 2, 1][usize::from(self.level >> 5 & 3)]
        };
        (i32::from(digit) - 8) * 4 * quarters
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
            0 => 32,
            n => 64 * u32::from(n),
        };
        base << (self.reg >> 4)
    }

    fn run(&mut self, cycles: u32) {
        // (Its two slowest rates never come.)
        if !self.on || self.reg >> 4 >= 14 {
            return;
        }
        let period = self.period();
        for _ in 0..steps(&mut self.timer, period, cycles) {
            let bit = (self.lfsr ^ self.lfsr >> 1) & 1;
            self.lfsr = self.lfsr >> 1 | bit << 14;
            if self.reg & 8 != 0 {
                self.lfsr = self.lfsr & !0x40 | bit << 6;
            }
        }
    }

    fn output(&self) -> i32 {
        let v = 8 * i32::from(self.envelope.volume);
        if !self.on {
            0
        } else if self.lfsr & 1 == 0 {
            v
        } else {
            -v
        }
    }
}

/// A channel that plays bytes as they are written, in time with a timer.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Fifo {
    words: [u32; 7],
    first: u8,
    count: u8,
    /// The word being played.
    word: u32,
    left: u8,
    sample: i8,
}

impl Fifo {
    fn push(&mut self, v: u32, mask: u32) {
        // (One word too many starts all over.)
        if self.count >= 7 {
            self.count = 0;
        }
        let i = (usize::from(self.first) + usize::from(self.count)) % 7;
        self.words[i] = self.words[i] & !mask | v & mask;
        self.count += 1;
    }

    /// The timer ended. True: it needs more.
    fn next(&mut self) -> bool {
        let wants = self.count <= 3;
        if self.left == 0 && self.count > 0 {
            self.word = self.words[usize::from(self.first) % 7];
            self.first = (self.first + 1) % 7;
            self.count -= 1;
            self.left = 4;
        }
        if self.left > 0 {
            self.sample = self.word as i8;
            self.word >>= 8;
            self.left -= 1;
        }
        wants
    }

    fn clear(&mut self) {
        *self = Self {
            sample: self.sample,
            ..Self::default()
        };
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Apu {
    power: bool,
    s1: Square,
    sweep: Sweep,
    s2: Square,
    wave: Wave,
    noise: Noise,
    fifos: [Fifo; 2],
    /// SOUNDCNT_L, SOUNDCNT_H, SOUNDBIAS.
    volumes: u16,
    mixing: u16,
    bias: u16,
    /// The next of the eight steps of lengths, sweep and envelopes, and the
    /// cycles until then.
    step: u8,
    until_step: u32,
    /// How far it has run.
    now: u64,
    /// When the sound's present frame started.
    #[serde(skip)]
    frame: u64,
    #[serde(skip)]
    pub synth: Synth,
}

impl Apu {
    pub fn new() -> Self {
        Self {
            power: false,
            s1: Square::default(),
            sweep: Sweep::default(),
            s2: Square::default(),
            wave: Wave::default(),
            noise: Noise::default(),
            fifos: Default::default(),
            volumes: 0,
            mixing: 0,
            bias: 0x200,
            step: 0,
            until_step: STEP,
            now: 0,
            frame: 0,
            synth: Synth::default(),
        }
    }

    /// As the console's start leaves it.
    pub fn after_boot(&mut self) {
        self.mixing = 0x880E;
    }

    /// A save state is of `now`.
    pub fn is_whole(&self, now: u64) -> bool {
        self.now <= now
            && now - self.now < 1 << 24
            && (1..=STEP).contains(&self.until_step)
            && self.fifos.iter().all(|f| f.count <= 7 && f.first < 7 && f.left <= 4)
    }

    /// Goes on making samples, for a state just loaded.
    pub fn resume(&mut self, synth: Synth) {
        self.synth = synth;
        self.frame = self.now;
    }

    /// Cycles between two samples of the converter.
    fn rate(&self) -> u32 {
        512 >> (self.bias >> 14)
    }

    /// Runs up to `now`: what is heard until then is as things were.
    pub fn catch_up(&mut self, now: u64) {
        if now <= self.now {
            return;
        }
        let rate = u64::from(self.rate());
        if !self.power || !(self.s1.on || self.s2.on || self.wave.on || self.noise.on) {
            // Only the two that are written to: one level until now.
            let next = (self.now / rate + 1) * rate;
            if next <= now {
                self.synth.set((next - self.frame) as u32, self.level());
            }
            self.run((now - self.now) as u32);
            self.now = now;
            return;
        }
        while self.now < now {
            let next = (self.now / rate + 1) * rate;
            let to = next.min(now);
            self.run((to - self.now) as u32);
            self.now = to;
            if to == next {
                self.synth.set((to - self.frame) as u32, self.level());
            }
        }
    }

    /// The Game Boy's channels.
    fn run(&mut self, mut cycles: u32) {
        if !self.power {
            return;
        }
        while cycles > 0 {
            let n = cycles.min(self.until_step);
            self.s1.run(n);
            self.s2.run(n);
            self.wave.run(n);
            self.noise.run(n);
            cycles -= n;
            self.until_step -= n;
            if self.until_step == 0 {
                self.until_step = STEP;
                self.clock();
            }
        }
    }

    /// What goes out, left and right, around 0.
    fn level(&self) -> [i32; 2] {
        if !self.power {
            return [0; 2];
        }
        let channels = [
            self.s1.output(),
            self.s2.output(),
            self.wave.output(),
            self.noise.output(),
        ];
        let quarters = [1, 2, 4, 0][usize::from(self.mixing & 3)];
        [0, 1].map(|side| {
            // (Right comes first in the registers.)
            let high = side == 0;
            let on = self.volumes >> if high { 12 } else { 8 };
            let volume = i32::from(self.volumes >> if high { 4 } else { 0 } & 7) + 1;
            let mut sum = 0;
            for (n, v) in channels.iter().enumerate() {
                if on >> n & 1 != 0 {
                    sum += v;
                }
            }
            let mut sum = sum * volume * quarters / 32;
            for (n, fifo) in self.fifos.iter().enumerate() {
                let on = self.mixing >> (8 + 4 * n + usize::from(high)) & 1 != 0;
                if on {
                    sum += i32::from(fifo.sample) << if self.mixing >> (2 + n) & 1 != 0 { 2 } else { 1 };
                }
            }
            // The converter holds 0 to 3FFh.
            let bias = i32::from(self.bias & 0x3FE);
            (sum + bias).clamp(0, 0x3FF) - bias
        })
    }

    /// The samples up to `now`.
    pub fn end_frame(&mut self, now: u64) {
        self.catch_up(now);
        self.synth.end((now - self.frame) as u32);
        self.frame = now;
    }

    /// Timer `n` ended at `at`. Which of the two channels need more, by bits.
    pub fn timer(&mut self, n: usize, at: u64) -> u8 {
        let follow = [self.mixing >> 10 & 1, self.mixing >> 14 & 1];
        if !self.power || follow.iter().all(|f| usize::from(*f) != n) {
            return 0;
        }
        self.catch_up(at);
        let mut wants = 0;
        for (i, fifo) in self.fifos.iter_mut().enumerate() {
            if usize::from(follow[i]) == n && fifo.next() {
                wants |= 1 << i;
            }
        }
        wants
    }

    /// Whether anything is heard of timer `n`'s ends.
    pub fn follows(&self, n: usize) -> bool {
        // (Also when neither side has it: it still empties.)
        self.power && n < 2 && [10, 14].iter().any(|bit| usize::from(self.mixing >> bit & 1) == n)
    }

    /// What is written to one of the two, in one go.
    pub fn push(&mut self, n: usize, v: u32, mask: u32) {
        self.fifos[n].push(v, mask);
    }

    fn clock(&mut self) {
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
    }

    /// By halves, from SOUND1CNT_L at 60h.
    pub fn read(&mut self, reg: u32, now: u64) -> Option<u16> {
        self.catch_up(now);
        let length = |l: &Length| u16::from(l.on) << 14;
        let envelope = |e: &Envelope| u16::from(e.reg) << 8;
        Some(match reg {
            0x60 => u16::from(self.sweep.reg),
            0x62 => u16::from(self.s1.duty) << 6 | envelope(&self.s1.envelope),
            0x64 => length(&self.s1.length),
            0x68 => u16::from(self.s2.duty) << 6 | envelope(&self.s2.envelope),
            0x6C => length(&self.s2.length),
            0x70 => u16::from(self.wave.select),
            0x72 => u16::from(self.wave.level) << 8,
            0x74 => length(&self.wave.length),
            0x78 => envelope(&self.noise.envelope),
            0x7C => length(&self.noise.length) | u16::from(self.noise.reg),
            0x80 => self.volumes,
            0x82 => self.mixing & 0x770F,
            0x84 => {
                u16::from(self.power) << 7
                    | u16::from(self.s1.on)
                    | u16::from(self.s2.on) << 1
                    | u16::from(self.wave.on) << 2
                    | u16::from(self.noise.on) << 3
            }
            0x88 => self.bias,
            0x90..0xA0 => {
                let i = (reg & 15) as usize;
                let bank = &self.wave.ram[self.free_bank()];
                u16::from_le_bytes([bank[i], bank[i + 1]])
            }
            0x66 | 0x6A | 0x6E | 0x76 | 0x7A | 0x7E | 0x86 | 0x8A => 0,
            _ => return None,
        })
    }

    /// The part of the wave's memory that is not played.
    fn free_bank(&self) -> usize {
        usize::from(self.wave.select >> 6 & 1 ^ 1)
    }

    pub fn write(&mut self, reg: u32, v: u16, mask: u16, now: u64) {
        self.catch_up(now);
        let [low, high] = v.to_le_bytes();
        let [has_low, has_high] = mask.to_le_bytes().map(|m| m != 0);
        match reg {
            0x82 => {
                self.mixing = self.mixing & !(mask & 0x770F) | v & mask & 0x770F;
                for (n, fifo) in self.fifos.iter_mut().enumerate() {
                    if v & mask & 0x800 << (4 * n) != 0 {
                        fifo.clear();
                    }
                }
                return;
            }
            0x84 => {
                if has_low {
                    self.set_power(low & 0x80 != 0);
                }
                return;
            }
            0x88 => {
                self.bias = self.bias & !(mask & 0xC3FE) | v & mask & 0xC3FE;
                return;
            }
            0x90..0xA0 => {
                let bank = self.free_bank();
                let i = (reg & 15) as usize;
                if has_low {
                    self.wave.ram[bank][i] = low;
                }
                if has_high {
                    self.wave.ram[bank][i + 1] = high;
                }
                return;
            }
            _ => {}
        }
        if !self.power {
            return;
        }
        // Whether the next step leaves the lengths alone: setting one to
        // count then counts at once.
        let early = self.step & 1 != 0;
        match reg {
            0x60 if has_low => {
                self.sweep.reg = low & 0x7F;
                if self.sweep.negated && low & 8 == 0 {
                    self.s1.on = false;
                }
            }
            0x62 | 0x68 => {
                let s = if reg == 0x62 { &mut self.s1 } else { &mut self.s2 };
                if has_low {
                    s.duty = low >> 6;
                    s.length.left = 64 - u16::from(low & 63);
                }
                if has_high {
                    // Written while it plays, the volume goes up by one.
                    if s.on && s.envelope.reg & 7 == 0 && high & 8 != 0 && s.envelope.reg & 8 != 0 {
                        s.envelope.volume = (s.envelope.volume + 1) & 15;
                    }
                    s.envelope.reg = high;
                    s.on &= s.envelope.is_heard();
                }
            }
            0x64 | 0x6C => {
                let first = reg == 0x64;
                let s = if first { &mut self.s1 } else { &mut self.s2 };
                if has_low {
                    s.freq = s.freq & 0x700 | u16::from(low);
                }
                if !has_high {
                    return;
                }
                s.freq = s.freq & 0xFF | u16::from(high & 7) << 8;
                if set_length(&mut s.length, high, early, 64) {
                    s.on = false;
                }
                if high & 0x80 != 0 {
                    s.timer = s.period();
                    s.on = s.envelope.is_heard();
                    s.envelope.trigger();
                    if first {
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
            0x70 if has_low => {
                self.wave.select = low & 0xE0;
                self.wave.on &= low & 0x80 != 0;
            }
            0x72 => {
                if has_low {
                    self.wave.length.left = 256 - u16::from(low);
                }
                if has_high {
                    self.wave.level = high & 0xE0;
                }
            }
            0x74 => {
                if has_low {
                    self.wave.freq = self.wave.freq & 0x700 | u16::from(low);
                }
                if !has_high {
                    return;
                }
                self.wave.freq = self.wave.freq & 0xFF | u16::from(high & 7) << 8;
                if set_length(&mut self.wave.length, high, early, 256) {
                    self.wave.on = false;
                }
                if high & 0x80 != 0 {
                    self.wave.on = self.wave.select & 0x80 != 0;
                    self.wave.pos = 0;
                    self.wave.timer = self.wave.period();
                }
            }
            0x78 => {
                if has_low {
                    self.noise.length.left = 64 - u16::from(low & 63);
                }
                if has_high {
                    self.noise.envelope.reg = high;
                    self.noise.on &= self.noise.envelope.is_heard();
                }
            }
            0x7C => {
                if has_low {
                    self.noise.reg = low;
                }
                if !has_high {
                    return;
                }
                if set_length(&mut self.noise.length, high, early, 64) {
                    self.noise.on = false;
                }
                if high & 0x80 != 0 {
                    self.noise.on = self.noise.envelope.is_heard();
                    self.noise.timer = self.noise.period();
                    self.noise.lfsr = 0x7FFF;
                    self.noise.envelope.trigger();
                }
            }
            0x80 => self.volumes = self.volumes & !(mask & 0xFF77) | v & mask & 0xFF77,
            _ => {}
        }
    }

    fn set_power(&mut self, on: bool) {
        if on == self.power {
            return;
        }
        self.power = on;
        let ram = self.wave.ram;
        (self.s1, self.s2) = Default::default();
        self.sweep = Sweep::default();
        self.wave = Wave { ram, ..Wave::default() };
        self.noise = Noise::default();
        self.volumes = 0;
        (self.step, self.until_step) = (0, STEP);
        if !on {
            self.fifos = Default::default();
        }
    }
}

/// The part of a channel's last register about its length. True: it ends.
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
