//! The S-DSP: eight voices of compressed samples, their envelopes, noise and
//! an echo, mixed 32,000 times a second.

use serde::{Deserialize, Serialize};

use crate::bytes::Bytes;

/// The weights of the four samples a voice's output is made of, by how far
/// it is between two: a bell curve, as the chip's table has it.
#[rustfmt::skip]
const GAUSS: [i16; 512] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2,
    2, 2, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 5, 5, 5, 5,
    6, 6, 6, 6, 7, 7, 7, 8, 8, 8, 9, 9, 9, 10, 10, 10,
    11, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 15, 16, 16, 17, 17,
    18, 19, 19, 20, 20, 21, 21, 22, 23, 23, 24, 24, 25, 26, 27, 27,
    28, 29, 29, 30, 31, 32, 32, 33, 34, 35, 36, 36, 37, 38, 39, 40,
    41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56,
    58, 59, 60, 61, 62, 64, 65, 66, 67, 69, 70, 71, 73, 74, 76, 77,
    78, 80, 81, 83, 84, 86, 87, 89, 90, 92, 94, 95, 97, 99, 100, 102,
    104, 106, 107, 109, 111, 113, 115, 117, 118, 120, 122, 124, 126, 128, 130, 132,
    134, 137, 139, 141, 143, 145, 147, 150, 152, 154, 156, 159, 161, 163, 166, 168,
    171, 173, 175, 178, 180, 183, 186, 188, 191, 193, 196, 199, 201, 204, 207, 210,
    212, 215, 218, 221, 224, 227, 230, 233, 236, 239, 242, 245, 248, 251, 254, 257,
    260, 263, 267, 270, 273, 276, 280, 283, 286, 290, 293, 297, 300, 304, 307, 311,
    314, 318, 321, 325, 328, 332, 336, 339, 343, 347, 351, 354, 358, 362, 366, 370,
    374, 378, 381, 385, 389, 393, 397, 401, 405, 410, 414, 418, 422, 426, 430, 434,
    439, 443, 447, 451, 456, 460, 464, 469, 473, 477, 482, 486, 491, 495, 499, 504,
    508, 513, 517, 522, 527, 531, 536, 540, 545, 550, 554, 559, 563, 568, 573, 577,
    582, 587, 592, 596, 601, 606, 611, 615, 620, 625, 630, 635, 640, 644, 649, 654,
    659, 664, 669, 674, 678, 683, 688, 693, 698, 703, 708, 713, 718, 723, 728, 732,
    737, 742, 747, 752, 757, 762, 767, 772, 777, 782, 787, 792, 797, 802, 806, 811,
    816, 821, 826, 831, 836, 841, 846, 851, 855, 860, 865, 870, 875, 880, 884, 889,
    894, 899, 904, 908, 913, 918, 923, 927, 932, 937, 941, 946, 951, 955, 960, 965,
    969, 974, 978, 983, 988, 992, 997, 1001, 1005, 1010, 1014, 1019, 1023, 1027, 1032, 1036,
    1040, 1045, 1049, 1053, 1057, 1061, 1066, 1070, 1074, 1078, 1082, 1086, 1090, 1094, 1098, 1102,
    1106, 1109, 1113, 1117, 1121, 1125, 1128, 1132, 1136, 1139, 1143, 1146, 1150, 1153, 1157, 1160,
    1164, 1167, 1170, 1174, 1177, 1180, 1183, 1186, 1190, 1193, 1196, 1199, 1202, 1205, 1207, 1210,
    1213, 1216, 1219, 1221, 1224, 1227, 1229, 1232, 1234, 1237, 1239, 1241, 1244, 1246, 1248, 1251,
    1253, 1255, 1257, 1259, 1261, 1263, 1265, 1267, 1269, 1270, 1272, 1274, 1275, 1277, 1279, 1280,
    1282, 1283, 1284, 1286, 1287, 1288, 1290, 1291, 1292, 1293, 1294, 1295, 1296, 1297, 1297, 1298,
    1299, 1300, 1300, 1301, 1302, 1302, 1303, 1303, 1303, 1304, 1304, 1304, 1304, 1304, 1305, 1305,
];

/// Samples between two changes of an envelope or the noise, by rate.
const RATES: [u16; 32] = [
    0, 2048, 1536, 1280, 1024, 768, 640, 512, 384, 320, 256, 192, 160, 128, 96, 80, 64, 48, 40, 32, 24, 20, 16, 12, 10,
    8, 6, 5, 4, 3, 2, 1,
];

/// What all the rates are multiples of: the counter's period.
const PERIOD: u16 = 30_720;

/// Registers of a voice (the high digit is its number).
mod voice {
    pub const LEFT: usize = 0;
    pub const PITCH: usize = 2;
    pub const SOURCE: usize = 4;
    pub const ADSR: usize = 5;
    pub const GAIN: usize = 7;
    pub const ENVX: usize = 8;
    pub const OUTX: usize = 9;
}

mod reg {
    pub const MVOLL: usize = 0x0C;
    pub const MVOLR: usize = 0x1C;
    pub const EVOLL: usize = 0x2C;
    pub const EVOLR: usize = 0x3C;
    pub const KON: usize = 0x4C;
    pub const KOFF: usize = 0x5C;
    pub const FLG: usize = 0x6C;
    pub const ENDX: usize = 0x7C;
    pub const EFB: usize = 0x0D;
    pub const PMON: usize = 0x2D;
    pub const NON: usize = 0x3D;
    pub const EON: usize = 0x4D;
    pub const DIR: usize = 0x5D;
    pub const ESA: usize = 0x6D;
    pub const EDL: usize = 0x7D;
    pub const FIR: usize = 0x0F;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    #[default]
    Release,
    Attack,
    Decay,
    Sustain,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Voice {
    /// The last twelve samples, in a ring of three blocks' quarters.
    buf: [i16; 12],
    /// Where the next four go.
    at: u8,
    /// Between `buf`'s samples, from `at`: 4096 to a sample.
    phase: u16,
    /// The block of nine bytes being played, and the next bytes in it.
    block: u16,
    byte: u8,
    /// Samples until a note just started is heard.
    delay: u8,
    stage: Stage,
    env: u16,
    /// As it was before its limits (for the bent line).
    full: u16,
    /// Before its volume, for the next one's pitch.
    out: i16,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Dsp {
    pub regs: Bytes<128>,
    voices: [Voice; 8],
    /// Notes asked for since they were last started.
    kon: u8,
    /// Every second sample, notes start and end.
    second: bool,
    counter: u16,
    noise: u16,
    /// The echo's place in its memory, its size when it last came round, and
    /// the last eight samples of it (left and right).
    echo_at: u16,
    echo_size: u16,
    echo: [[i16; 2]; 8],
    newest: u8,
}

fn clamp(v: i32) -> i32 {
    v.clamp(-0x8000, 0x7FFF)
}

/// Memory as the chip reads it: it wraps.
fn word(ram: &[u8; 0x10000], at: u16) -> u16 {
    u16::from_le_bytes([ram[usize::from(at)], ram[usize::from(at.wrapping_add(1))]])
}

impl Default for Dsp {
    fn default() -> Self {
        let mut dsp = Self {
            regs: Bytes::default(),
            voices: std::array::from_fn(|_| Voice::default()),
            kon: 0,
            second: false,
            counter: 0,
            noise: 0x4000,
            echo_at: 0,
            echo_size: 0,
            echo: [[0; 2]; 8],
            newest: 0,
        };
        // (Silent, and the echo's memory left alone.)
        dsp.regs[reg::FLG] = 0xE0;
        dsp
    }
}

impl Dsp {
    pub fn read(&self, at: u8) -> u8 {
        self.regs[usize::from(at & 0x7F)]
    }

    pub fn write(&mut self, at: u8, v: u8) {
        if at >= 0x80 {
            return;
        }
        let at = usize::from(at);
        self.regs[at] = v;
        match at {
            reg::KON => self.kon = v,
            // (Written with anything, it is cleared.)
            reg::ENDX => self.regs[at] = 0,
            _ => {}
        }
    }

    fn signed(&self, at: usize) -> i32 {
        i32::from(self.regs[at] as i8)
    }

    /// Whether what goes at `rate` has its turn.
    fn turn(&self, rate: u8) -> bool {
        // (The three series of rates are not in step with each other.)
        const SHIFTS: [u16; 3] = [536, 0, 1040];
        let period = RATES[usize::from(rate)];
        if period == 0 {
            return false;
        }
        let shift = if rate >= 30 { 0 } else { SHIFTS[usize::from(rate % 3)] };
        (self.counter + shift).is_multiple_of(period)
    }

    /// The next sample, left and right.
    pub fn sample(&mut self, ram: &mut [u8; 0x10000]) -> [i16; 2] {
        self.counter = self.counter.checked_sub(1).unwrap_or(PERIOD - 1);
        self.second = !self.second;
        let kon = if self.second { std::mem::take(&mut self.kon) } else { 0 };
        let koff = if self.second { self.regs[reg::KOFF] } else { 0 };

        let mut main = [0i32; 2];
        let mut echo = [0i32; 2];
        let mut before = 0;
        for k in 0..8 {
            let out = self.voice(k, ram, before, kon >> k & 1 != 0, koff >> k & 1 != 0);
            before = out;
            for side in 0..2 {
                let v = (i32::from(out) * self.signed((k << 4) | (voice::LEFT + side))) >> 7;
                main[side] = clamp(main[side] + v);
                if self.regs[reg::EON] >> k & 1 != 0 {
                    echo[side] = clamp(echo[side] + v);
                }
            }
        }
        let flags = self.regs[reg::FLG];
        if self.turn(flags & 0x1F) {
            let bit = (self.noise ^ self.noise >> 1) & 1;
            self.noise = self.noise >> 1 | bit << 14;
        }

        // The echo: what was put in memory some time ago, through a filter.
        let at = (u16::from(self.regs[reg::ESA]) << 8).wrapping_add(self.echo_at);
        self.newest = (self.newest + 1) & 7;
        self.echo[usize::from(self.newest)] = [0, 2].map(|side| word(ram, at.wrapping_add(side)) as i16 >> 1);
        let mut out = [0i16; 2];
        for side in 0..2 {
            let mut heard = 0i32;
            for tap in 0..8 {
                let old = usize::from((self.newest + 1 + tap) & 7);
                let v = (i32::from(self.echo[old][side]) * self.signed(usize::from(tap) << 4 | reg::FIR)) >> 6;
                // (The sums wrap, but for the last, which is held.)
                heard = if tap == 7 {
                    clamp(heard + v)
                } else {
                    i32::from((heard + v) as i16)
                };
            }
            heard &= !1;
            let [volume, echoed] = [[reg::MVOLL, reg::EVOLL], [reg::MVOLR, reg::EVOLR]][side];
            let dry = i32::from(((main[side] * self.signed(volume)) >> 7) as i16);
            let wet = i32::from(((heard * self.signed(echoed)) >> 7) as i16);
            if flags & 0x40 == 0 {
                out[side] = clamp(dry + wet) as i16;
            }
            if flags & 0x20 == 0 {
                let back = i32::from(((heard * self.signed(reg::EFB)) >> 7) as i16);
                let [low, high] = ((clamp(echo[side] + back) & !1) as i16).to_le_bytes();
                let to = at.wrapping_add(2 * side as u16);
                ram[usize::from(to)] = low;
                ram[usize::from(to.wrapping_add(1))] = high;
            }
        }
        if self.echo_at == 0 {
            self.echo_size = u16::from(self.regs[reg::EDL] & 0xF) << 11;
        }
        self.echo_at += 4;
        if self.echo_at >= self.echo_size {
            self.echo_at = 0;
        }
        out
    }

    /// A voice's sample, before its volumes. `before`: the previous voice's.
    fn voice(&mut self, k: usize, ram: &[u8; 0x10000], before: i16, kon: bool, koff: bool) -> i16 {
        let regs = k << 4;
        let mut pitch = word16(&self.regs[regs | voice::PITCH..]) & 0x3FFF;
        if self.regs[reg::PMON] >> k & 1 != 0 && k > 0 {
            pitch = pitch.wrapping_add(((i32::from(before >> 5) * i32::from(pitch)) >> 10) as u16);
        }
        let mut v = std::mem::take(&mut self.voices[k]);
        if v.delay > 0 {
            if v.delay == 5 {
                v.block = word(ram, self.sample_entry(regs));
                v.byte = 1;
                v.at = 0;
            }
            v.env = 0;
            v.full = 0;
            v.delay -= 1;
            // (The three turns in which the first samples are unpacked.)
            v.phase = if v.delay & 3 != 0 { 0x4000 } else { 0 };
            pitch = 0;
        }
        let out = if self.regs[reg::NON] >> k & 1 != 0 {
            i32::from((self.noise << 1) as i16)
        } else {
            v.between()
        };
        let out = ((out * i32::from(v.env)) >> 11) as i16 & !1;
        v.out = out;
        self.regs[regs | voice::ENVX] = (v.env >> 4) as u8;
        self.regs[regs | voice::OUTX] = (out >> 8) as u8;

        let header = ram[usize::from(v.block)];
        if self.regs[reg::FLG] & 0x80 != 0 || header & 3 == 1 {
            v.stage = Stage::Release;
            v.env = 0;
        }
        if koff {
            v.stage = Stage::Release;
        }
        if kon {
            v.delay = 5;
            v.stage = Stage::Attack;
            self.regs[reg::ENDX] &= !(1 << k);
        }
        if v.delay == 0 {
            self.envelope(&mut v, regs);
        }
        if v.phase >= 0x4000 {
            v.unpack(ram, header);
            v.byte += 2;
            if v.byte >= 9 {
                v.byte = 1;
                v.block = v.block.wrapping_add(9);
                if header & 1 != 0 {
                    v.block = word(ram, self.sample_entry(regs).wrapping_add(2));
                    if v.delay == 0 {
                        self.regs[reg::ENDX] |= 1 << k;
                    }
                }
            }
        }
        v.phase = ((v.phase & 0x3FFF) + pitch).min(0x7FFF);
        self.voices[k] = v;
        out
    }

    /// Where the directory has a voice's sample: its start, then where it
    /// goes on from after its end.
    fn sample_entry(&self, regs: usize) -> u16 {
        (u16::from(self.regs[reg::DIR]) << 8).wrapping_add(u16::from(self.regs[regs | voice::SOURCE]) << 2)
    }

    fn envelope(&self, v: &mut Voice, regs: usize) {
        if v.stage == Stage::Release {
            v.env = v.env.saturating_sub(8);
            return;
        }
        let adsr = self.regs[regs | voice::ADSR];
        let second = self.regs[regs | (voice::ADSR + 1)];
        let gain = self.regs[regs | voice::GAIN];
        let mut env = i32::from(v.env);
        let fall = |env: i32| env - 1 - ((env - 1) >> 8);
        let (rate, limit);
        if adsr & 0x80 != 0 {
            limit = second >> 5;
            match v.stage {
                Stage::Attack => {
                    rate = (adsr & 0xF) * 2 + 1;
                    env += if rate < 31 { 0x20 } else { 0x400 };
                }
                Stage::Decay => {
                    rate = (adsr >> 3 & 0xE) + 0x10;
                    env = fall(env);
                }
                _ => {
                    rate = second & 0x1F;
                    env = fall(env);
                }
            }
        } else {
            limit = gain >> 5;
            if gain & 0x80 == 0 {
                env = i32::from(gain) << 4;
                rate = 31;
            } else {
                rate = gain & 0x1F;
                match gain >> 5 & 3 {
                    0 => env -= 0x20,
                    1 => env = fall(env),
                    2 => env += 0x20,
                    _ => env += if v.full >= 0x600 { 8 } else { 0x20 },
                }
            }
        }
        if v.stage == Stage::Decay && env >> 8 == i32::from(limit) {
            v.stage = Stage::Sustain;
        }
        v.full = env as u16;
        if !(0..0x800).contains(&env) {
            env = env.clamp(0, 0x7FF);
            if v.stage == Stage::Attack {
                v.stage = Stage::Decay;
            }
        }
        if self.turn(rate) {
            v.env = env as u16;
        }
    }
}

fn word16(at: &[u8]) -> u16 {
    u16::from_le_bytes([at[0], at[1]])
}

impl Voice {
    /// Between the samples, from the four around.
    fn between(&self) -> i32 {
        let o = usize::from(self.phase >> 4 & 0xFF);
        let first = usize::from(self.phase >> 12) + usize::from(self.at);
        let tap = |k: usize, weight: usize| (i32::from(GAUSS[weight]) * i32::from(self.buf[(first + k) % 12])) >> 11;
        let sum = tap(0, 255 - o) + tap(1, 511 - o) + tap(2, 256 + o);
        // (Only the last sum is held.)
        clamp(i32::from(sum as i16) + tap(3, o)) & !1
    }

    /// Four samples from two bytes.
    fn unpack(&mut self, ram: &[u8; 0x10000], header: u8) {
        let at = self.block.wrapping_add(u16::from(self.byte));
        let bits = u16::from_be_bytes([ram[usize::from(at)], ram[usize::from(at.wrapping_add(1))]]);
        let shift = header >> 4;
        for n in 0..4 {
            let to = usize::from(self.at) + n;
            let digit = i32::from((bits << (4 * n)) as i16 >> 12);
            let mut s = if shift <= 12 {
                digit << shift >> 1
            } else if digit < 0 {
                -2048
            } else {
                0
            };
            let last = i32::from(self.buf[(to + 11) % 12]);
            let older = i32::from(self.buf[(to + 10) % 12]) >> 1;
            s += match header >> 2 & 3 {
                0 => 0,
                1 => (last >> 1) + (-last >> 5),
                2 => last - older + (older >> 4) + ((last * -3) >> 6),
                _ => last - older + ((last * -13) >> 7) + ((older * 3) >> 4),
            };
            self.buf[to] = (clamp(s) * 2) as i16;
        }
        self.at = (self.at + 4) % 12;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loud square of one looping block, heard through voice 0.
    fn tone(pitch: u16) -> (Dsp, Box<[u8; 0x10000]>) {
        let mut ram = Box::new([0; 0x10000]);
        ram[0x200..0x204].copy_from_slice(&[0, 3, 0, 3]);
        ram[0x300] = 0xB3;
        ram[0x301..0x305].fill(0x77);
        ram[0x305..0x309].fill(0x99);
        let mut dsp = Dsp::default();
        let [low, high] = pitch.to_le_bytes();
        for (at, v) in [(0, 127), (1, 127), (2, low), (3, high), (5, 0x8F), (6, 0xE0)] {
            dsp.write(at, v);
        }
        for (at, v) in [(0x0C, 127), (0x1C, 127), (0x5D, 2), (0x6C, 0x20), (0x4C, 1)] {
            dsp.write(at, v);
        }
        (dsp, ram)
    }

    /// At a pitch of 4096 the block's 16 samples last 16 of the output's.
    #[test]
    fn pitch() {
        for (pitch, samples) in [(0x1000, 16), (0x800, 32), (0x2000, 8)] {
            let (mut dsp, mut ram) = tone(pitch);
            let heard: Vec<i16> = (0..3200).map(|_| dsp.sample(&mut ram)[0]).collect();
            let rises = heard[200..].windows(2).filter(|w| w[0] <= 0 && w[1] > 0).count();
            assert!(rises.abs_diff(3000 / samples) <= 1, "{pitch:X}: {rises}");
            assert!(heard.iter().any(|v| *v > 10_000));
            assert_eq!(dsp.read(0x7C), 1, "it came to its end");
        }
    }

    /// Attack at once, no decay, then release by 8 a sample.
    #[test]
    fn envelope() {
        let (mut dsp, mut ram) = tone(0x1000);
        for _ in 0..20 {
            dsp.sample(&mut ram);
        }
        assert_eq!(dsp.read(8), 0x7F);
        dsp.write(0x5C, 1);
        let gone = (0..).find(|_| {
            dsp.sample(&mut ram);
            dsp.read(8) == 0
        });
        assert!((240..260).contains(&gone.unwrap()));
    }

    /// An echo comes back after its delay, and not where it is turned off.
    #[test]
    fn echo() {
        let (mut dsp, mut ram) = tone(0x1000);
        for (at, v) in [
            (0x6C, 0),
            (0x4D, 1),
            (0x6D, 0x80),
            (0x7D, 1),
            (0x7F, 127),
            (0x2C, 127),
            (0x0C, 0),
        ] {
            dsp.write(at, v);
        }
        let heard: Vec<i16> = (0..1200).map(|_| dsp.sample(&mut ram)[0]).collect();
        let first = heard.iter().position(|v| v.unsigned_abs() > 1000).unwrap();
        assert!((512..530).contains(&first), "{first}");
        assert!(ram[0x8000..0x8800].iter().any(|v| *v != 0));
        assert!(ram[0x8800..].iter().all(|v| *v == 0));
    }
}
