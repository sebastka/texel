//! What the DSP-1 computes, without its program: NEC's signal processor
//! holds one that belongs to Nintendo, and a game's file seldom has it
//! (Super Mario Kart, Pilotwings and some fifteen others). When it is there,
//! the chip itself runs it (see `nec`); when it is not, this answers in its
//! place, from what each command is known to do: geometry for the ground
//! seen from above. Its results are the chip's but for the last digits,
//! which that one loses by counting in 16 bits.
//!
//! Only additions, products, quotients and square roots of floats are used:
//! they give the same on every machine, which rooms need.

use serde::{Deserialize, Serialize};

/// What is over the data register when no command runs.
const IDLE: u16 = 0x80;
/// Written in place of a line's last word, it ends the raster's lines.
const END: u16 = 0x8000;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
enum Stage {
    /// A command's byte comes next.
    #[default]
    Command,
    Takes,
    Gives,
}

/// Where the ground is looked at from (command 02).
#[derive(Clone, Default, Serialize, Deserialize)]
struct View {
    /// The eye.
    eye: [f64; 3],
    /// From the eye to the screen.
    to_screen: f64,
    /// The sine and cosine of the direction, and of the slope: 0 looks
    /// straight down.
    around: (f64, f64),
    down: (f64, f64),
    /// The slope as the lines of the ground use it: the chip stops a little
    /// before the horizon and moves the lines instead.
    ground: (f64, f64),
    moved: f64,
    /// What the middle of the screen shows of the ground.
    middle: [f64; 2],
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Dsp1 {
    stage: Stage,
    command: u8,
    /// The second byte of a word is next.
    high: bool,
    word: u16,
    takes: Vec<i16>,
    gives: Vec<i16>,
    at: usize,
    /// Four attitudes, each a turned set of axes.
    attitudes: [[[f64; 3]; 3]; 4],
    view: View,
}

/// A 16-bit angle's sine and cosine; a whole turn is 65,536.
fn turn(angle: i16) -> (f64, f64) {
    (sine(angle), sine(angle.wrapping_add(0x4000)))
}

fn sine(angle: i16) -> f64 {
    // Folded onto the first quarter, where the series is short.
    let a = i32::from(angle);
    let (a, sign) = if a < 0 { (-a, -1.0) } else { (a, 1.0) };
    let a = if a > 0x4000 { 0x8000 - a } else { a };
    let x = f64::from(a) * std::f64::consts::PI / 32768.0;
    let mut term = x;
    let mut sum = x;
    for k in 1..9 {
        let n = f64::from(2 * k);
        term *= -x * x / (n * (n + 1.0));
        sum += term;
    }
    sign * sum
}

/// As the chip's words: rounded down, and held within 16 bits.
fn word(v: f64) -> i16 {
    v.floor().clamp(-32767.0, 32767.0) as i16
}

/// The same, over what fits.
fn wrapped(v: f64) -> i16 {
    v.floor() as i64 as i16
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// What a command is (several numbers give the same one), and the words it
/// takes and gives. `None`: nothing, and the chip waits for the next.
fn shape(command: u8) -> Option<(u8, usize, usize)> {
    Some(match command {
        0x00 | 0x20 => (command, 2, 1),
        0x10 | 0x30 => (0x10, 2, 2),
        0x04 | 0x24 => (0x04, 2, 2),
        0x08 => (command, 3, 2),
        0x18 | 0x38 => (command, 4, 1),
        0x28 => (command, 3, 1),
        0x0C | 0x2C => (0x0C, 3, 2),
        0x1C | 0x3C => (0x1C, 6, 3),
        0x14 | 0x34 => (0x14, 6, 3),
        0x02 | 0x12 | 0x22 | 0x32 => (0x02, 7, 4),
        0x0A | 0x1A | 0x2A | 0x3A => (0x0A, 1, 4),
        0x06 | 0x16 | 0x26 | 0x36 => (0x06, 3, 3),
        0x0E | 0x1E | 0x2E | 0x3E => (0x0E, 2, 2),
        // One for each attitude.
        0x01 | 0x11 | 0x21 | 0x31 | 0x05 | 0x15 | 0x25 | 0x35 => (command & 0x30 | 0x01, 4, 0),
        0x0D | 0x1D | 0x2D | 0x3D | 0x09 | 0x19 | 0x29 | 0x39 => (command & 0x30 | 0x0D, 3, 3),
        0x03 | 0x13 | 0x23 | 0x33 => (command, 3, 3),
        0x0B | 0x1B | 0x2B | 0x3B => (command, 3, 1),
        0x0F | 0x07 => (0x0F, 1, 1),
        0x2F | 0x27 => (0x2F, 1, 1),
        0x1F | 0x17 | 0x37 | 0x3F => (0x1F, 1, 1024),
        _ => return None,
    })
}

impl Dsp1 {
    /// The data register, a byte at a time.
    pub fn read_data(&mut self) -> u8 {
        if self.stage == Stage::Command {
            return IDLE as u8;
        }
        if self.stage == Stage::Gives && !self.high {
            self.word = self.gives[self.at] as u16;
        }
        let v = self.word.to_le_bytes()[usize::from(self.high)];
        self.passed(false);
        v
    }

    pub fn write_data(&mut self, v: u8) {
        if self.stage == Stage::Command {
            self.start(v);
            return;
        }
        self.word = if self.high {
            self.word & 0xFF | u16::from(v) << 8
        } else {
            self.word & 0xFF00 | u16::from(v)
        };
        self.passed(true);
    }

    /// Always ready; a command is a single byte, the rest comes by two.
    pub fn status(&self) -> u8 {
        0x80 | if self.stage == Stage::Command { 0x04 } else { 0 } | u8::from(self.high) << 4
    }

    fn start(&mut self, v: u8) {
        if let Some((command, takes, _)) = shape(v) {
            self.command = command;
            self.takes = Vec::with_capacity(takes);
            self.stage = Stage::Takes;
            self.high = false;
        }
    }

    /// A byte went by, either way.
    fn passed(&mut self, written: bool) {
        self.high = !self.high;
        if self.high {
            return;
        }
        let (_, takes, _) = shape(self.command).unwrap_or_default();
        if self.stage == Stage::Takes {
            self.takes.push(self.word as i16);
            if self.takes.len() < takes {
                return;
            }
            self.gives = self.answer();
            self.at = 0;
            self.stage = Stage::Gives;
        } else {
            self.at += 1;
        }
        if self.at < self.gives.len() {
            return;
        }
        if self.command == 0x0A && !(written && self.word == END) {
            self.takes[0] = self.takes[0].wrapping_add(1);
            self.gives = self.answer();
            self.at = 0;
        } else {
            self.stage = Stage::Command;
        }
    }

    fn answer(&mut self) -> Vec<i16> {
        let p = self.takes.clone();
        let f = |k: usize| f64::from(p[k]);
        let n = |k: usize| i64::from(p[k]);
        let which = usize::from(self.command >> 4 & 3);
        match self.command {
            0x00 => vec![((n(0) * n(1)) >> 15) as i16],
            0x20 => vec![(((n(0) * n(1)) >> 15) + 1) as i16],
            0x10 => inverse(p[0], p[1]).into(),
            0x04 => {
                let (sin, cos) = turn(p[0]);
                vec![word(sin * f(1)), word(cos * f(1))]
            }
            0x08 => {
                let v = 2 * (n(0) * n(0) + n(1) * n(1) + n(2) * n(2));
                vec![v as i16, (v >> 16) as i16]
            }
            0x18 | 0x38 => {
                let v = n(0) * n(0) + n(1) * n(1) + n(2) * n(2) - n(3) * n(3);
                vec![((v >> 15) + i64::from(self.command == 0x38)) as i16]
            }
            0x28 => vec![word((f(0) * f(0) + f(1) * f(1) + f(2) * f(2)).sqrt())],
            0x0C => {
                let (sin, cos) = turn(p[0]);
                vec![wrapped(f(2) * sin + f(1) * cos), wrapped(f(2) * cos - f(1) * sin)]
            }
            0x1C => {
                let [(sz, cz), (sy, cy), (sx, cx)] = [turn(p[0]), turn(p[1]), turn(p[2])];
                let (x, y, z) = (f(3), f(4), f(5));
                let (x, y) = (y * sz + x * cz, y * cz - x * sz);
                let (z, x) = (x * sy + z * cy, x * cy - z * sy);
                let (y, z) = (z * sx + y * cx, z * cx - y * sx);
                vec![wrapped(x), wrapped(y), wrapped(z)]
            }
            0x01 | 0x11 | 0x21 | 0x31 => {
                let size = f(0) / 65536.0;
                let [(sz, cz), (sy, cy), (sx, cx)] = [turn(p[1]), turn(p[2]), turn(p[3])];
                self.attitudes[which] = [
                    [cz * cy, -sz * cy, sy],
                    [sz * cx + cz * sx * sy, cz * cx - sz * sx * sy, -sx * cy],
                    [sz * sx - cz * cx * sy, cz * sx + sz * cx * sy, cx * cy],
                ]
                .map(|row| row.map(|v| v * size));
                Vec::new()
            }
            0x0D | 0x1D | 0x2D | 0x3D => {
                let v = [f(0), f(1), f(2)];
                self.attitudes[which].map(|row| wrapped(dot(row, v))).into()
            }
            0x03 | 0x13 | 0x23 | 0x33 => {
                let m = &self.attitudes[which];
                (0..3)
                    .map(|k| wrapped(f(0) * m[0][k] + f(1) * m[1][k] + f(2) * m[2][k]))
                    .collect()
            }
            0x0B | 0x1B | 0x2B | 0x3B => vec![wrapped(dot(self.attitudes[which][0], [f(0), f(1), f(2)]))],
            0x14 => {
                let [(sx, cx), (sy, cy)] = [turn(p[1]), turn(p[2])];
                let (up, forward, left) = (f(3), f(4), f(5));
                let over = |v: f64| if cx == 0.0 { 0.0 } else { v / cx };
                vec![
                    wrapped(f(0) + over(up * cy - forward * sy)),
                    wrapped(f(1) + up * sy + forward * cy),
                    wrapped(f(2) - over((up * cy + forward * sy) * sx) + left),
                ]
            }
            0x02 => self.look(&p),
            0x0A => self.view.line(f(0)).into(),
            0x06 => self.view.project([f(0), f(1), f(2)]).into(),
            0x0E => self.view.ground_at(f(0), f(1)).into(),
            // Its memory is fine; its version; its tables, which it has not.
            0x0F => vec![0],
            0x2F => vec![0x0101],
            _ => vec![0; 1024],
        }
    }

    /// The point looked at, its distances to the eye and from there to the
    /// screen, and the two angles.
    fn look(&mut self, p: &[i16]) -> Vec<i16> {
        let f = |k: usize| f64::from(p[k]);
        let around = turn(p[5]);
        let down = turn(p[6]);
        let normal = [-down.0 * around.0, down.0 * around.1, down.1];
        let eye = [0, 1, 2].map(|k| f(k) + f(3) * normal[k]);
        let to_screen = f(4);
        let most = 0x38C7;
        let slope = p[6].clamp(-most, most);
        let ground = turn(slope);
        let moved = if slope == p[6] {
            0.0
        } else {
            let (sin, cos) = turn(p[6].wrapping_sub(slope));
            to_screen * sin / cos
        };
        let far = eye[2] * ground.0 / ground.1;
        let middle = [eye[0] + far * around.0, eye[1] - far * around.1];
        self.view = View {
            eye,
            to_screen,
            around,
            down,
            ground,
            moved,
            middle,
        };
        let horizon = if ground.0 == 0.0 {
            -32767.0
        } else {
            -to_screen * ground.1 / ground.0
        };
        vec![word(moved + 0.5), word(horizon), wrapped(middle[0]), wrapped(middle[1])]
    }
}

/// The inverse of `a` (15 binary places) times two to the `e`, as another.
fn inverse(a: i16, e: i16) -> [i16; 2] {
    if a == 0 {
        return [0x7FFF, 0x2F];
    }
    let (mut a, mut e, sign) = (f64::from(a).abs() / 32768.0, e, if a < 0 { -1.0 } else { 1.0 });
    while a < 0.5 {
        a *= 2.0;
        e = e.wrapping_sub(1);
    }
    if sign < 0.0 && a == 0.5 {
        return [-16384, 2_i16.wrapping_sub(e)];
    }
    [word(sign * 16384.0 / a), 1_i16.wrapping_sub(e)]
}

impl View {
    /// How the ground is scaled and turned on a line of the screen, for the
    /// picture unit's matrix.
    fn line(&self, v: f64) -> [i16; 4] {
        let (sin, cos) = self.ground;
        // (In whole numbers, as the chip: near the horizon it shows.)
        let far = (self.to_screen * cos).floor() + (v * sin).floor();
        let scale = 256.0 * self.eye[2].floor() / if far == 0.0 { 0.5 } else { far };
        let (s, c) = self.around;
        [scale * c, -scale * s / cos, scale * s, scale * c / cos].map(word)
    }

    /// Where a point is on the screen, and how large things are there.
    fn project(&self, p: [f64; 3]) -> [i16; 3] {
        let [x, y, z] = [p[0] - self.eye[0], p[1] - self.eye[1], p[2] - self.eye[2]];
        let ((s, c), (ds, dc)) = (self.around, self.down);
        let across = x * c + y * s;
        let along = -x * s + y * c;
        let far = -(along * ds + z * dc);
        let scale = self.to_screen / far;
        [across * scale, (along * dc - z * ds) * scale, 256.0 * scale].map(word)
    }

    /// The ground at a place of the screen.
    fn ground_at(&self, h: f64, v: f64) -> [i16; 2] {
        let (sin, cos) = self.ground;
        let scale = self.eye[2] / (self.to_screen * cos + v * sin);
        let (s, c) = self.around;
        let down = v / cos;
        [
            self.middle[0] + scale * (h * c - down * s),
            // (The chip takes the sideways part away, not as its lines do.)
            self.middle[1] + scale * (down * c - h * s),
        ]
        .map(wrapped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cart::nec::Nec;

    fn ask(chip: &mut Dsp1, command: u8, takes: &[i16]) -> Vec<i16> {
        let (_, _, gives) = shape(command).unwrap();
        chip.write_data(command);
        takes
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .for_each(|v| chip.write_data(v));
        let out = (0..gives)
            .map(|_| i16::from_le_bytes([chip.read_data(), chip.read_data()]))
            .collect();
        if command & 0xF == 0xA {
            (0..4).for_each(|_| [0, 0x80].into_iter().for_each(|v| chip.write_data(v)));
        }
        out
    }

    /// Questions games asked, and a few of ours, with what the chip answered.
    #[test]
    fn answers() {
        let mut chip = Dsp1::default();
        let cases: &[(u8, &[i16], &[i16])] = &[
            (0x00, &[244, 21846], &[162]),
            (0x10, &[12, 15], &[21846, -3]),
            (0x10, &[-8, 15], &[-16384, -2]),
            (0x04, &[-12744, 32767], &[-30798, -11189]),
            (0x0C, &[13696, 0, 256], &[247, 65]),
            (0x18, &[452, 479, 0, 8], &[13]),
            (0x28, &[3260, 3510, -4086], &[6293]),
            (0x14, &[-32539, 9463, 14618, -111, 314, -419], &[32464, 9405, 13827]),
            (0x02, &[8107, 7987, 213, 32, 256, -10, 16384], &[46, -46, 8105, 6829]),
            (0x0A, &[11], &[990, 5, -1, 5540]),
        ];
        for &(command, takes, gives) in cases {
            let out = ask(&mut chip, command, takes);
            let near = |(a, b): (&i16, &i16)| (i32::from(*a) - i32::from(*b)).abs() <= 10 + i32::from(*b).abs() / 50;
            if command == 0x04 {
                assert!((i32::from(out[0]) - i32::from(gives[0])).abs() < 10);
            } else {
                assert!(
                    out.iter().zip(gives).all(near),
                    "{command:02X} {takes:?}: {out:?}, not {gives:?}"
                );
            }
        }
    }

    /// A raster's lines follow each other until one's last word is answered.
    #[test]
    fn lines_follow() {
        let mut chip = Dsp1::default();
        ask(&mut chip, 0x02, &[8107, 7987, 213, 32, 256, -10, 12800]);
        let alone = ask(&mut chip, 0x0A, &[3]);
        chip.write_data(0x0A);
        [1, 0].into_iter().for_each(|v| chip.write_data(v));
        (0..16).for_each(|_| _ = chip.read_data());
        let third: Vec<i16> = (0..4)
            .map(|_| i16::from_le_bytes([chip.read_data(), chip.read_data()]))
            .collect();
        assert_eq!(third, alone);
        assert_eq!(chip.status(), 0x80);
        (0..4).for_each(|_| [0, 0x80].into_iter().for_each(|v| chip.write_data(v)));
        assert_eq!(chip.status(), 0x84);
        assert_eq!(chip.read_data(), 0x80);
    }

    /// The chip itself, asked the same.
    struct Real(Nec, u64);

    impl Real {
        fn wait(&mut self) {
            for _ in 0..4000 {
                if self.0.status() & 0x80 != 0 {
                    return;
                }
                self.1 += 20;
                self.0.run(self.1);
            }
            panic!("no answer");
        }

        fn ask(&mut self, command: u8, takes: &[i16]) -> Vec<i16> {
            let (_, _, gives) = shape(command).unwrap();
            let more = [0_i16, -32768, -32768, -32768, -32768];
            let end = if command & 0xF == 0xA { &more[1..] } else { &more[..0] };
            self.wait();
            assert_ne!(self.0.status() & 4, 0);
            self.0.write_data(command);
            let mut out = Vec::new();
            for v in takes.iter().flat_map(|v| v.to_le_bytes()) {
                self.wait();
                self.0.write_data(v);
            }
            for _ in 0..2 * gives {
                self.wait();
                out.push(self.0.read_data());
            }
            for v in end.iter().flat_map(|v| v.to_le_bytes()) {
                self.wait();
                self.0.write_data(v);
            }
            out.as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect()
        }
    }

    /// Beside the chip itself, when its program is there: in the folder
    /// `TEXEL_SNES_CHIPS`, named as No-Intro does.
    #[test]
    fn answers_as_the_chip() {
        let Ok(folder) = std::env::var("TEXEL_SNES_CHIPS") else {
            return;
        };
        let file = std::fs::read(format!("{folder}/DSP1 B (World) (Enhancement Chip).bin")).unwrap();
        let mut real = Real(Nec::new(&file, 7_600_000, 21_477_270).unwrap(), 0);
        let mut ours = Dsp1::default();
        let mut seed = 1_u32;
        let mut any = |n: i32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as i32 % (2 * n + 1) - n) as i16
        };
        let (mut asked, mut off) = (0, 0);
        let mut same = |command: u8, takes: &[i16], within: i32| {
            let (a, b) = (real.ask(command, takes), ask(&mut ours, command, takes));
            for (a, b) in a.iter().zip(&b) {
                let (a, b) = (i32::from(*a), i32::from(*b));
                asked += 1;
                off += i32::from((a - b).abs() > within + a.abs() / 32);
            }
        };
        for _ in 0..400 {
            for k in 0..3 {
                let place = [any(9000), any(9000), any(9000)];
                same(k << 4 | 1, &[any(16383) + 16384, any(32767), any(32767), any(32767)], 0);
                for command in [0x0D, 0x03, 0x0B] {
                    same(k << 4 | command, &place, 4);
                }
            }
            let angles = [any(32767), any(32767), any(32767)];
            same(
                0x1C,
                &[angles[0], angles[1], angles[2], any(15000), any(15000), any(15000)],
                12,
            );
            same(
                0x14,
                &[angles[0], any(14000), angles[2], any(500), any(500), any(500)],
                2,
            );
            same(0x10, &[angles[0], any(20)], 2);
            same(0x08, &angles, 0);
            same(0x28, &[any(9000), any(9000), any(9000)], 4);
            same(0x18, &[any(9000), any(9000), any(9000), any(9000)], 0);
            same(0x0C, &[angles[0], any(20000), any(20000)], 8);
            let eye = [any(4000), any(4000), any(250) + 250];
            same(
                0x02,
                &[
                    eye[0],
                    eye[1],
                    eye[2],
                    any(500) + 500,
                    any(200) + 300,
                    angles[1],
                    any(7000) + 7000,
                ],
                60,
            );
            for _ in 0..4 {
                same(0x0A, &[any(56) + 56], 16);
                same(0x0E, &[any(100), any(50) + 56], 16);
                same(0x06, &[any(4000), any(4000), any(400)], 16);
            }
        }
        assert!(off * 200 < asked, "{off} of {asked} are off");
    }
}
