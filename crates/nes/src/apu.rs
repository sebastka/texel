//! The sound: two pulses, a triangle, noise and samples. Run when something
//! looks at it or changes it, from one change of level to the next.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::Region;
use crate::synth::Synth;

/// Of the two pulses together, and of all five channels, in the samples'
/// scale: as loud as leaves room for cartridges that add to it.
pub const LOUD: u64 = 20_000;

const DUTY: [u8; 4] = [0b0000_0010, 0b0000_0110, 0b0001_1110, 0b1111_1001];

const LENGTHS: [u8; 32] = [
    10, 254, 20, 2, 40, 4, 80, 6, 160, 8, 60, 10, 14, 12, 26, 14, 12, 16, 24, 18, 48, 20, 96, 22, 192, 24, 72, 26, 16,
    28, 32, 30,
];

const NOISE: [[u16; 16]; 2] = [
    [
        4, 8, 16, 32, 64, 96, 128, 160, 202, 254, 380, 508, 762, 1016, 2034, 4068,
    ],
    [4, 8, 14, 30, 60, 88, 118, 148, 188, 236, 354, 472, 708, 944, 1890, 3778],
];

const RATES: [[u16; 16]; 2] = [
    [
        428, 380, 340, 320, 286, 254, 226, 214, 190, 160, 142, 128, 106, 84, 72, 54,
    ],
    [
        398, 354, 316, 298, 276, 236, 210, 198, 176, 148, 132, 118, 98, 78, 66, 50,
    ],
];

/// The steps of the frame counter, in cycles since its start: with four of
/// them, and with five. The last is its length.
const STEPS: [[[u32; 6]; 2]; 2] = [
    [
        [7457, 14913, 22371, 29828, 29829, 29830],
        [7457, 14913, 22371, 29829, 37281, 37282],
    ],
    [
        [8313, 16627, 24939, 33252, 33253, 33254],
        [8313, 16627, 24939, 33253, 41565, 41566],
    ],
];

/// The converters' levels: the pulses' by their sum; the three others' by
/// triangle, noise and sample. Computed in whole numbers from the formulas
/// measured on the console.
struct Mixer {
    pulses: [i32; 31],
    others: Vec<i32>,
}

fn mixer() -> &'static Mixer {
    static MIXER: OnceLock<Mixer> = OnceLock::new();
    MIXER.get_or_init(|| {
        let pulses = std::array::from_fn(|n| {
            let n = n as u64;
            // 95.88 / (8128 / n + 100)
            (LOUD * 9588 * n / (100 * (8128 + 100 * n))) as i32
        });
        // 159.79 / (1 / (t / 8227 + n / 12241 + d / 22638) + 100)
        let (t1, n1, d1) = (8227u64, 12241u64, 22638u64);
        let all = t1 * n1 * d1;
        let others = (0..16 * 16 * 128u64)
            .map(|i| {
                let (t, n, d) = (i >> 11, i >> 7 & 15, i & 127);
                let sum = t * n1 * d1 + n * t1 * d1 + d * t1 * n1;
                (u128::from(LOUD * 15979) * u128::from(sum) / (100 * (u128::from(all) + 100 * u128::from(sum)))) as i32
            })
            .collect();
        Mixer { pulses, others }
    })
}

/// What the two pulses give together (the MMC5 has two more).
pub fn pulses_level(sum: u8) -> i32 {
    mixer().pulses[usize::from(sum.min(30))]
}

/// A sample of 8 bits, as loud as the console's own of 7.
pub fn samples_level(v: u8) -> i32 {
    let low = usize::from(v & 127);
    mixer().others[low] + if v > 127 { mixer().others[127] } else { 0 }
}

/// How long a note lasts.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Length {
    on: bool,
    left: u8,
    hold: bool,
    /// What it was before it last counted.
    before: u8,
}

impl Length {
    fn load(&mut self, v: u8, just: bool) {
        // (Not when it counts at the same time.)
        if self.on && !(just && self.before != 0) {
            self.left = LENGTHS[usize::from(v >> 3)];
        }
    }

    fn clock(&mut self) {
        self.before = self.left;
        if !self.hold {
            self.left = self.left.saturating_sub(1);
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Envelope {
    reg: u8,
    start: bool,
    timer: u8,
    level: u8,
}

impl Envelope {
    fn clock(&mut self) {
        if self.start {
            self.start = false;
            self.level = 15;
            self.timer = self.reg & 15;
        } else if self.timer > 0 {
            self.timer -= 1;
        } else {
            self.timer = self.reg & 15;
            if self.level > 0 {
                self.level -= 1;
            } else if self.reg & 0x20 != 0 {
                self.level = 15;
            }
        }
    }

    fn volume(&self) -> u8 {
        if self.reg & 0x10 != 0 {
            self.reg & 15
        } else {
            self.level
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Pulse {
    length: Length,
    envelope: Envelope,
    period: u16,
    position: u8,
    /// When it next moves.
    at: u64,
    sweep: u8,
    sweep_timer: u8,
    sweep_reload: bool,
    /// The first goes down by one more.
    first: bool,
    /// The MMC5's have no sweep, nor the silence that comes with it.
    plain: bool,
}

impl Pulse {
    pub fn plain() -> Self {
        Self {
            plain: true,
            ..Self::default()
        }
    }

    pub fn is_whole(&self) -> bool {
        self.position < 8 && self.at < 1 << 61 && self.period < 0x800
    }

    fn target(&self) -> u16 {
        let by = self.period >> (self.sweep & 7);
        if self.sweep & 8 == 0 {
            self.period + by
        } else {
            self.period.saturating_sub(by + u16::from(self.first))
        }
    }

    fn volume(&self) -> u8 {
        let muted = !self.plain && (self.period < 8 || self.target() > 0x7FF);
        if self.length.left == 0 || muted {
            0
        } else {
            self.envelope.volume()
        }
    }

    pub fn level(&self) -> u8 {
        if DUTY[usize::from(self.envelope.reg >> 6)] >> (7 - self.position) & 1 != 0 {
            self.volume()
        } else {
            0
        }
    }

    fn step(&self) -> u64 {
        2 * (u64::from(self.period) + 1)
    }

    pub fn write(&mut self, reg: u16, v: u8, just: bool) {
        match reg & 3 {
            0 => {
                self.envelope.reg = v;
                self.length.hold = v & 0x20 != 0;
            }
            1 => {
                self.sweep = v;
                self.sweep_reload = true;
            }
            2 => self.period = self.period & 0x700 | u16::from(v),
            _ => {
                self.period = self.period & 0xFF | u16::from(v & 7) << 8;
                self.length.load(v, just);
                self.position = 0;
                self.envelope.start = true;
            }
        }
    }

    pub fn enable(&mut self, on: bool) {
        self.length.on = on;
        if !on {
            self.length.left = 0;
        }
    }

    pub fn is_on(&self) -> bool {
        self.length.left > 0
    }

    pub fn quarter(&mut self) {
        self.envelope.clock();
    }

    pub fn clock_length(&mut self) {
        self.length.clock();
    }

    fn half(&mut self) {
        self.length.clock();
        let target = self.target();
        if self.sweep_timer == 0 && self.sweep & 0x80 != 0 && self.sweep & 7 != 0 && self.period >= 8 && target <= 0x7FF
        {
            self.period = target;
        }
        if self.sweep_timer == 0 || self.sweep_reload {
            self.sweep_timer = self.sweep >> 4 & 7;
            self.sweep_reload = false;
        } else {
            self.sweep_timer -= 1;
        }
    }

    /// When its level next may change, or moves it there when it is silent.
    pub fn next(&mut self, to: u64) -> u64 {
        if self.at <= to && self.volume() == 0 {
            let step = self.step();
            let n = (to - self.at) / step + 1;
            self.at += n * step;
            self.position = (u64::from(self.position) + n) as u8 & 7;
        }
        self.at
    }

    pub fn advance(&mut self, at: u64) {
        if self.at == at {
            self.at += self.step();
            self.position = (self.position + 1) & 7;
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Triangle {
    length: Length,
    linear: u8,
    reload: bool,
    reg: u8,
    period: u16,
    position: u8,
    at: u64,
}

impl Triangle {
    fn level(&self) -> u8 {
        if self.position < 16 {
            15 - self.position
        } else {
            self.position - 16
        }
    }

    /// Too fast to hear, it would only whine: held in the middle instead.
    fn moves(&self) -> bool {
        self.length.left > 0 && self.linear > 0 && self.period >= 2
    }

    fn step(&self) -> u64 {
        u64::from(self.period) + 1
    }

    fn quarter(&mut self) {
        if self.reload {
            self.linear = self.reg & 0x7F;
        } else {
            self.linear = self.linear.saturating_sub(1);
        }
        if self.reg & 0x80 == 0 {
            self.reload = false;
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Noise {
    length: Length,
    envelope: Envelope,
    reg: u8,
    bits: u16,
    at: u64,
}

impl Noise {
    fn level(&self) -> u8 {
        if self.bits & 1 != 0 || self.length.left == 0 {
            0
        } else {
            self.envelope.volume()
        }
    }
}

/// Samples, a bit at a time, by bytes read from the cartridge behind the
/// processor's back.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Dmc {
    reg: u8,
    level: u8,
    from: u8,
    count: u8,
    address: u16,
    left: u16,
    buffer: Option<u8>,
    bits: u8,
    counter: u8,
    silent: bool,
    at: u64,
    irq: bool,
    /// A byte is wanted from then on, as playing starts.
    start: Option<u64>,
    /// When the sample last ended, or was stopped.
    ended: u64,
}

/// What the sound wants of the memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Want {
    Byte,
    /// It changed its mind at once: the processor is stopped for a cycle.
    Nothing,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Apu {
    region: Region,
    /// Cycles run.
    time: u64,
    pulses: [Pulse; 2],
    triangle: Triangle,
    noise: Noise,
    dmc: Dmc,
    /// The frame counter: when it started, the step it waits for, its
    /// register, and when a write to that one takes effect.
    started: u64,
    step: u8,
    control: u8,
    restart: Option<u64>,
    irq: bool,
    irq_at: u64,
    /// When the lengths last counted.
    half_at: u64,
    pub want: Option<Want>,
    /// The cartridge's own sound, as it last was.
    extra: i32,
    #[serde(skip)]
    output: Output,
}

#[derive(Clone, Default)]
struct Output {
    synth: Option<Synth>,
    /// Time of the last `end`.
    from: u64,
    level: i32,
}

impl Apu {
    pub fn new(region: Region) -> Self {
        let mut apu = Self {
            region,
            time: 0,
            pulses: [
                Pulse {
                    first: true,
                    at: 2,
                    ..Pulse::default()
                },
                Pulse {
                    at: 2,
                    ..Pulse::default()
                },
            ],
            triangle: Triangle {
                at: 1,
                ..Triangle::default()
            },
            noise: Noise {
                bits: 1,
                at: 4,
                ..Noise::default()
            },
            dmc: Dmc {
                bits: 0,
                counter: 8,
                silent: true,
                at: u64::from(RATES[region.tables()][0]),
                ..Dmc::default()
            },
            started: 0,
            step: 0,
            control: 0,
            restart: None,
            irq: false,
            irq_at: 0,
            half_at: u64::MAX,
            want: None,
            extra: 0,
            output: Output::default(),
        };
        apu.settle();
        apu
    }

    /// The console's reset: silence, and the frame counter starts again.
    pub fn reset(&mut self) {
        self.write(0x15, 0);
        self.irq = false;
        self.dmc.start = None;
        self.want = None;
        let control = self.control;
        self.write(0x17, control);
    }

    /// What is not kept in a state.
    pub fn settle(&mut self) {
        let clock = self.region.clock();
        let output = &mut self.output;
        output.synth.get_or_insert_with(|| Synth::new(clock));
        output.from = self.time;
    }

    /// The sound goes on from another's, whose state this one replaces.
    pub fn take_output(&mut self, other: &mut Self) {
        self.output = std::mem::take(&mut other.output);
        self.settle();
    }

    pub fn is_whole(&self, region: Region) -> bool {
        self.region == region
            && self.time < 1 << 60
            && self.step < 6
            && self.started <= self.time
            && self.pulses.iter().all(Pulse::is_whole)
            && self.triangle.position < 32
            && self.triangle.at < 1 << 61
            && self.noise.at < 1 << 61
            && self.noise.bits != 0
            && self.dmc.at < 1 << 61
            && (1..=8).contains(&self.dmc.counter)
            && self.dmc.level < 128
    }

    pub fn time(&self) -> u64 {
        self.time
    }

    /// It asks for an interrupt: a cycle after the reason shows in the
    /// status.
    pub fn irq(&self, now: u64) -> bool {
        self.irq && now > self.irq_at || self.dmc.irq
    }

    /// When it next wants something of the processor, if nothing else
    /// happens.
    pub fn next_event(&self) -> u64 {
        let mut next = self.dmc.start.unwrap_or(u64::MAX);
        if self.dmc.left > 0 || self.dmc.buffer.is_some() {
            let more = u64::from(self.dmc.counter - 1) * u64::from(self.rate());
            next = next.min(self.dmc.at + more);
        }
        if self.control & 0xC0 == 0 {
            next = next.min(self.started + u64::from(self.steps()[3]).max(self.time + 1 - self.started));
        }
        if self.irq && self.irq_at == self.time {
            next = next.min(self.time + 1);
        }
        if let Some(at) = self.restart {
            next = next.min(at);
        }
        next
    }

    fn rate(&self) -> u16 {
        RATES[self.region.tables()][usize::from(self.dmc.reg & 15)]
    }

    fn steps(&self) -> &'static [u32; 6] {
        &STEPS[self.region.tables()][usize::from(self.control >> 7)]
    }

    fn total(&self) -> i32 {
        let mixer = mixer();
        let pulses = self.pulses[0].level() + self.pulses[1].level();
        let others = usize::from(self.triangle.level()) << 11
            | usize::from(self.noise.level()) << 7
            | usize::from(self.dmc.level);
        mixer.pulses[usize::from(pulses)] + mixer.others[others]
    }

    fn mix(&mut self, at: u64) {
        let level = self.total();
        let by = level - self.output.level;
        if by != 0 {
            self.output.level = level;
            self.emit(at, by);
        }
    }

    fn emit(&mut self, at: u64, by: i32) {
        let at = at.saturating_sub(self.output.from).min(1 << 20) as u32;
        if let Some(synth) = &mut self.output.synth {
            synth.step(at, by);
        }
    }

    /// The cartridge's sound has another level.
    pub fn add(&mut self, at: u64, level: i32) {
        let by = level - self.extra;
        if by != 0 {
            self.extra = level;
            self.emit(at, by);
        }
    }

    /// Makes the samples of the time that went by.
    pub fn end_frame(&mut self, now: u64) {
        self.run(now);
        let output = &mut self.output;
        if let Some(synth) = &mut output.synth {
            synth.end((now - output.from).min(1 << 20) as u32);
        }
        output.from = now;
    }

    pub fn take_audio(&mut self) -> Vec<i16> {
        self.output.synth.as_mut().map(Synth::take).unwrap_or_default()
    }

    /// Up to the cycle `now`, included.
    pub fn run(&mut self, now: u64) {
        while self.time < now {
            let step = self.started + u64::from(self.steps()[usize::from(self.step)]);
            let mut to = now.min(step);
            for at in self.restart.into_iter().chain(self.dmc.start) {
                to = to.min(at.max(self.time + 1));
            }
            self.channels(to);
            self.time = to;
            if step == to {
                self.frame_step();
            }
            if self.restart.is_some_and(|at| at <= to) {
                self.restart = None;
                self.started = to;
                self.step = 0;
                if self.control & 0x80 != 0 {
                    self.quarter();
                    self.half();
                }
            }
            if self.dmc.start.is_some_and(|at| at <= to) {
                self.dmc.start = None;
                if self.dmc.buffer.is_none() && self.dmc.left > 0 {
                    self.want = Some(Want::Byte);
                }
            }
            self.mix(to);
        }
    }

    fn frame_step(&mut self) {
        let five = self.control & 0x80 != 0;
        match (self.step, five) {
            (0 | 2, _) => self.quarter(),
            (1, _) | (4, _) => {
                self.quarter();
                self.half();
            }
            _ => {}
        }
        if !five && self.step >= 3 && self.control & 0x40 == 0 {
            if !self.irq {
                self.irq_at = self.time;
            }
            self.irq = true;
        }
        self.step += 1;
        if self.step == 6 {
            self.step = 0;
            self.started = self.time;
        }
    }

    fn quarter(&mut self) {
        self.pulses.iter_mut().for_each(Pulse::quarter);
        self.triangle.quarter();
        self.noise.envelope.clock();
    }

    fn half(&mut self) {
        self.half_at = self.time;
        self.pulses.iter_mut().for_each(Pulse::half);
        self.triangle.length.clock();
        self.noise.length.clock();
    }

    /// The channels alone, up to `to`.
    fn channels(&mut self, to: u64) {
        let noise_step = u64::from(NOISE[self.region.tables()][usize::from(self.noise.reg & 15)]);
        loop {
            let mut next = self.dmc.at.min(self.noise.at);
            for p in &mut self.pulses {
                next = next.min(p.next(to));
            }
            if self.triangle.moves() {
                next = next.min(self.triangle.at);
            } else if self.triangle.at <= to {
                let step = self.triangle.step();
                self.triangle.at += ((to - self.triangle.at) / step + 1) * step;
            }
            if next > to {
                break;
            }
            self.pulses.iter_mut().for_each(|p| p.advance(next));
            if self.triangle.at == next {
                self.triangle.at += self.triangle.step();
                self.triangle.position = (self.triangle.position + 1) & 31;
            }
            if self.noise.at == next {
                self.noise.at += noise_step;
                let bits = self.noise.bits;
                let other = if self.noise.reg & 0x80 != 0 { 6 } else { 1 };
                self.noise.bits = bits >> 1 | ((bits ^ bits >> other) & 1) << 14;
            }
            if self.dmc.at == next {
                self.dmc_step(next);
            }
            self.mix(next);
        }
    }

    fn dmc_step(&mut self, now: u64) {
        let rate = u64::from(self.rate());
        let dmc = &mut self.dmc;
        dmc.at += rate;
        if !dmc.silent {
            if dmc.bits & 1 != 0 {
                if dmc.level <= 125 {
                    dmc.level += 2;
                }
            } else if dmc.level >= 2 {
                dmc.level -= 2;
            }
            dmc.bits >>= 1;
        }
        dmc.counter -= 1;
        if dmc.counter > 0 {
            return;
        }
        dmc.counter = 8;
        dmc.silent = dmc.buffer.is_none();
        if let Some(next) = dmc.buffer.take() {
            dmc.bits = next;
            if dmc.left > 0 || dmc.ended == now {
                self.want = Some(Want::Byte);
            } else if dmc.ended + 2 >= now {
                self.want = Some(Want::Nothing);
            }
        }
    }

    /// Where the wanted byte is.
    pub fn sample_address(&self) -> u16 {
        self.dmc.address
    }

    /// The wanted byte.
    pub fn give_sample(&mut self, v: u8, now: u64) {
        let dmc = &mut self.dmc;
        dmc.buffer = Some(v);
        if dmc.left == 0 {
            return;
        }
        dmc.address = dmc.address.wrapping_add(1) | 0x8000;
        dmc.left -= 1;
        if dmc.left == 0 {
            dmc.ended = now;
            if dmc.reg & 0x40 != 0 {
                dmc.restart();
            } else if dmc.reg & 0x80 != 0 {
                dmc.irq = true;
            }
        }
    }

    /// The status register. It has run up to the cycle before.
    pub fn read_status(&mut self) -> u8 {
        let on = |l: &Length, bit: u8| if l.left > 0 { 1 << bit } else { 0 };
        let v = on(&self.pulses[0].length, 0)
            | on(&self.pulses[1].length, 1)
            | on(&self.triangle.length, 2)
            | on(&self.noise.length, 3)
            | u8::from(self.dmc.left > 0) << 4
            | u8::from(self.irq) << 6
            | u8::from(self.dmc.irq) << 7;
        self.irq = false;
        v
    }

    /// A register written in the cycle it has run up to.
    pub fn write(&mut self, reg: u16, v: u8) {
        let just = self.half_at == self.time;
        let now = self.time;
        match reg {
            0x00..=0x07 => self.pulses[usize::from(reg >> 2)].write(reg, v, just),
            0x08 => {
                self.triangle.reg = v;
                self.triangle.length.hold = v & 0x80 != 0;
            }
            0x0A => self.triangle.period = self.triangle.period & 0x700 | u16::from(v),
            0x0B => {
                self.triangle.period = self.triangle.period & 0xFF | u16::from(v & 7) << 8;
                self.triangle.length.load(v, just);
                self.triangle.reload = true;
            }
            0x0C => {
                self.noise.envelope.reg = v;
                self.noise.length.hold = v & 0x20 != 0;
            }
            0x0E => self.noise.reg = v,
            0x0F => {
                self.noise.length.load(v, just);
                self.noise.envelope.start = true;
            }
            0x10 => {
                self.dmc.reg = v;
                self.dmc.irq &= v & 0x80 != 0;
            }
            0x11 => self.dmc.level = v & 0x7F,
            0x12 => self.dmc.from = v,
            0x13 => self.dmc.count = v,
            0x15 => {
                self.pulses[0].enable(v & 1 != 0);
                self.pulses[1].enable(v & 2 != 0);
                for (length, bit) in [(&mut self.triangle.length, 4), (&mut self.noise.length, 8)] {
                    length.on = v & bit != 0;
                    if !length.on {
                        length.left = 0;
                    }
                }
                let dmc = &mut self.dmc;
                dmc.irq = false;
                if v & 0x10 == 0 {
                    if dmc.left > 0 {
                        dmc.left = 0;
                        dmc.ended = now;
                    }
                } else if dmc.left == 0 {
                    dmc.restart();
                    if dmc.buffer.is_none() {
                        // (The processor is stopped three or four cycles
                        // later, always in the same half of the sound's.)
                        dmc.start = Some(now + 2 + ((now + 1) & 1));
                    }
                }
            }
            0x17 => {
                self.control = v;
                if v & 0x40 != 0 {
                    self.irq = false;
                }
                self.restart = Some(now + 2 + ((now + 1) & 1));
            }
            _ => {}
        }
        self.mix(now);
    }
}

impl Dmc {
    fn restart(&mut self) {
        self.address = 0xC000 | u16::from(self.from) << 6;
        self.left = u16::from(self.count) << 4 | 1;
    }
}
