//! Sunsoft's chips: the third, the fourth, and the FME-7 with the sound of
//! its 5B.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens};

/// The third and the fourth.
#[derive(Clone, Serialize, Deserialize)]
pub struct Sunsoft {
    fourth: bool,
    /// With a second ROM that a little chip opens for a while (a baseball
    /// game's yearly players).
    option: bool,
    regs: [u8; 8],
    count: u16,
    on: bool,
    second: bool,
    irq: bool,
    time: u64,
    opened: u64,
}

/// Cycles the second ROM stays open for.
const OPEN: u64 = 107_520;

impl Sunsoft {
    pub fn new(header: &Header) -> Self {
        Self {
            fourth: header.mapper == 68,
            option: header.mapper == 68 && header.submapper == 1,
            regs: [0; 8],
            count: 0,
            on: false,
            second: false,
            irq: false,
            time: 0,
            opened: 0,
        }
    }

    fn is_option(&self) -> bool {
        self.option && self.regs[7] & 8 == 0
    }
}

impl Board for Sunsoft {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        (0..4).for_each(|i| maps.chr2(i, r[i]));
        let bank = r[7] & 15;
        if self.option {
            maps.rom16(0x8000, bank & 7 | if self.is_option() { 8 } else { 0 });
            maps.rom16(0xC000, 7);
        } else {
            maps.rom16(0x8000, bank);
            maps.rom16(0xC000, -1);
        }
        let how = Screens::usual(self.regs[6]);
        if self.fourth && r[6] & 0x10 != 0 {
            for i in 0..4 {
                let second = match how {
                    Screens::Vertical => i & 1,
                    Screens::Horizontal => i >> 1,
                    Screens::First => 0,
                    Screens::Second => 1,
                };
                maps.screen_rom(i, r[4 + second] | 0x80);
            }
        } else {
            maps.screens(how);
        }
        if self.fourth && r[7] & 0x10 == 0 {
            maps.none(0x6000, 2);
        } else {
            maps.ram8(0x6000, 0, true);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64) {
        if at < 0x8000 {
            if self.fourth && at >= 0x6000 && self.regs[7] & 0x10 == 0 {
                self.opened = now;
            }
            return;
        }
        let n = usize::from(at >> 12 & 7);
        if self.fourth {
            self.regs[n] = v;
            return self.sync(maps);
        }
        if at & 0x800 == 0 {
            if n == 0 {
                self.irq = false;
            }
            return;
        }
        match n {
            0..4 => self.regs[n] = v,
            4 => {
                self.count = if self.second {
                    self.count & 0xFF00 | u16::from(v)
                } else {
                    self.count & 0xFF | u16::from(v) << 8
                };
                self.second = !self.second;
                return;
            }
            5 => {
                self.on = v & 0x10 != 0;
                self.second = false;
                return;
            }
            _ => self.regs[n] = v,
        }
        self.sync(maps);
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, now: u64) -> u8 {
        if (0x8000..0xC000).contains(&at) && self.is_option() && now > self.opened + OPEN {
            return (at >> 8) as u8;
        }
        open
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if !self.on {
            return;
        }
        if went > u64::from(self.count) {
            (self.count, self.on, self.irq) = (0xFFFF, false, true);
        } else {
            self.count -= went as u16;
        }
    }

    fn next(&self) -> u64 {
        if self.on {
            self.time + u64::from(self.count) + 1
        } else {
            u64::MAX
        }
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn listens(&self) -> (bool, bool) {
        (false, self.option)
    }

    fn is_quiet(&self, at: u16) -> bool {
        !(0x8000..0xC000).contains(&at) || !self.is_option()
    }

    fn is_whole(&self) -> bool {
        self.time < 1 << 60 && self.opened < 1 << 60
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Fme7 {
    command: u8,
    regs: [u8; 14],
    count: u16,
    irq: bool,
    time: u64,
    sound: Ssg,
}

impl Fme7 {
    pub fn new(_: &Header) -> Self {
        Self {
            command: 0,
            regs: [0; 14],
            count: 0,
            irq: false,
            time: 0,
            sound: Ssg::default(),
        }
    }
}

impl Board for Fme7 {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        (0..8).for_each(|i| maps.chr1(i, r[i]));
        match r[8] >> 6 {
            3 => maps.ram8(0x6000, r[8] & 0x3F, true),
            1 => maps.none(0x6000, 2),
            _ => maps.rom8(0x6000, r[8] & 0x3F),
        }
        (0..3).for_each(|i| maps.rom8(0x8000 + 0x2000 * i as u16, r[9 + i] & 0x3F));
        maps.rom8(0xE000, -1);
        maps.screens(Screens::usual(self.regs[12]));
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        match at >> 13 {
            4 => self.command = v & 15,
            5 => {
                match self.command {
                    13 => self.irq = false,
                    14 => return self.count = self.count & 0xFF00 | u16::from(v),
                    15 => return self.count = self.count & 0xFF | u16::from(v) << 8,
                    _ => {}
                }
                self.regs[usize::from(self.command)] = v;
                self.sync(maps);
            }
            6 => self.sound.select = v,
            7 => self.sound.write(v),
            _ => {}
        }
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.regs[13] & 0x80 != 0 {
            self.irq |= self.regs[13] & 1 != 0 && went > u64::from(self.count);
            self.count = self.count.wrapping_sub(went as u16);
        }
    }

    fn next(&self) -> u64 {
        if self.regs[13] & 0x81 == 0x81 && !self.irq {
            self.time + u64::from(self.count) + 1
        } else {
            u64::MAX
        }
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn has_sound(&self) -> bool {
        true
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        self.sound.play(to, out);
    }

    fn is_whole(&self) -> bool {
        self.sound.is_whole() && self.time < 1 << 60
    }
}

/// The 5B's sound: three squares, noise, and one envelope for all.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Ssg {
    select: u8,
    regs: [u8; 16],
    squares: [(u64, bool); 3],
    noise: u32,
    noise_at: u64,
    /// Steps of the envelope since it started, and when it goes on.
    step: u8,
    step_at: u64,
}

/// Levels by steps of 1.5 dB.
const LEVELS: [i32; 32] = {
    let mut all = [0; 32];
    let mut i = 31;
    let mut v = 8_000 * 1000;
    while i > 1 {
        all[i] = v / 1000;
        v = v / 10_000 * 8414;
        i -= 1;
    }
    all
};

impl Ssg {
    fn is_whole(&self) -> bool {
        self.step < 64
            && self.noise_at < 1 << 60
            && self.step_at < 1 << 60
            && self.squares.iter().all(|s| s.0 < 1 << 60)
    }

    fn write(&mut self, v: u8) {
        if self.select < 16 {
            self.regs[usize::from(self.select)] = v;
            if self.select == 13 {
                self.step = 0;
            }
        }
    }

    fn two(&self, n: usize, mask: u8) -> u64 {
        (u64::from(self.regs[n + 1] & mask) << 8 | u64::from(self.regs[n])).max(1)
    }

    fn envelope(&self) -> u8 {
        let shape = self.regs[13];
        let (again, up, turns, holds) = (shape & 8 != 0, shape & 4 != 0, shape & 2 != 0, shape & 1 != 0);
        let second = self.step >= 32;
        let i = self.step & 31;
        let up = match (second, again) {
            (true, false) => return 0,
            (true, true) if holds => return if up != turns { 31 } else { 0 },
            (true, true) => up != turns,
            _ => up,
        };
        if up { i } else { 31 - i }
    }

    fn level(&self) -> i32 {
        let off = self.regs[7];
        (0..3)
            .map(|i| {
                let tone = self.squares[i].1 || off >> i & 1 != 0;
                let noise = self.noise & 1 != 0 || off >> (3 + i) & 1 != 0;
                let volume = self.regs[8 + i];
                match (tone && noise, volume & 0x10 != 0) {
                    (false, _) => 0,
                    (_, true) => LEVELS[usize::from(self.envelope())],
                    (_, false) if volume & 15 == 0 => 0,
                    _ => LEVELS[usize::from(2 * (volume & 15) + 1)],
                }
            })
            .sum()
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        if self.regs[8..11].iter().all(|v| v & 0x1F == 0) {
            // Silent: only time goes by.
            for s in &mut self.squares {
                s.0 = s.0.max(to);
            }
            self.noise_at = self.noise_at.max(to);
            self.step_at = self.step_at.max(to);
            out(to, 0);
            return;
        }
        loop {
            let mut at = self.noise_at.min(self.step_at);
            for s in &self.squares {
                at = at.min(s.0);
            }
            if at >= to {
                break;
            }
            for i in 0..3 {
                if self.squares[i].0 == at {
                    self.squares[i].0 += 16 * self.two(2 * i, 15);
                    self.squares[i].1 = !self.squares[i].1;
                }
            }
            if self.noise_at == at {
                self.noise_at += 32 * u64::from(self.regs[6] & 0x1F).max(1);
                let n = self.noise | u32::from(self.noise == 0);
                self.noise = n >> 1 | ((n ^ n >> 3) & 1) << 16;
            }
            if self.step_at == at {
                self.step_at += 16 * self.two(11, 0xFF);
                let goes_on = self.regs[13] & 9 == 8;
                self.step = match self.step {
                    63 if goes_on => 0,
                    63 => 63,
                    s => s + 1,
                };
            }
            out(at, self.level());
        }
        out(to, self.level());
    }
}
