//! Konami's chips: the VRC1 to VRC7, with the sound of two of them.

use serde::{Deserialize, Serialize};

use super::opll::Opll;
use super::{Board, Header, Maps, Screens};

/// The interrupt of the later ones: counts cycles, or what a line takes.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Irq {
    latch: u8,
    control: u8,
    count: u8,
    /// Thirds of a cycle left of this line.
    left: u16,
    irq: bool,
    time: u64,
}

const LINE: u64 = 341;

impl Irq {
    fn on(&self) -> bool {
        self.control & 2 != 0
    }

    fn run(&mut self, now: u64) {
        let mut went = now.saturating_sub(self.time);
        self.time = now;
        if !self.on() || went == 0 {
            return;
        }
        if self.control & 4 == 0 {
            let left = u64::from(self.left);
            let units = 3 * went;
            if units < left {
                self.left -= units as u16;
                return;
            }
            let over = units - left;
            self.left = (LINE - over % LINE) as u16;
            went = 1 + over / LINE;
        }
        let first = 256 - u64::from(self.count);
        if went < first {
            self.count += went as u8;
            return;
        }
        self.irq = true;
        let around = 256 - u64::from(self.latch);
        self.count = self.latch + ((went - first) % around) as u8;
    }

    fn next(&self) -> u64 {
        if !self.on() || self.irq {
            return u64::MAX;
        }
        let counts = 256 - u64::from(self.count);
        self.time
            + if self.control & 4 == 0 {
                (u64::from(self.left) + (counts - 1) * LINE).div_ceil(3)
            } else {
                counts
            }
    }

    fn control(&mut self, v: u8) {
        self.control = v;
        self.irq = false;
        self.left = LINE as u16;
        if self.on() {
            self.count = self.latch;
        }
    }

    fn acknowledge(&mut self) {
        self.irq = false;
        self.control = self.control & !2 | (self.control & 1) << 1;
    }
}

/// VRC1, and VRC3 with its counter of cycles.
#[derive(Clone, Serialize, Deserialize)]
pub struct Early {
    third: bool,
    regs: [u8; 8],
    latch: u16,
    count: u16,
    control: u8,
    irq: bool,
    time: u64,
}

impl Early {
    pub fn new(header: &Header) -> Self {
        Self {
            third: header.mapper == 73,
            regs: [0; 8],
            latch: 0,
            count: 0,
            control: 0,
            irq: false,
            time: 0,
        }
    }

    fn mask(&self) -> u16 {
        if self.control & 4 != 0 { 0xFF } else { 0xFFFF }
    }
}

impl Board for Early {
    fn sync(&self, maps: &mut Maps) {
        let r = self.regs.map(i32::from);
        if self.third {
            maps.ram8(0x6000, 0, true);
            maps.rom16(0x8000, r[7] & 7);
            maps.rom16(0xC000, -1);
            maps.chr8(0);
            return;
        }
        maps.none(0x6000, 2);
        // (The chip has four bits; a later release, twice the ROM.)
        maps.rom8(0x8000, r[0] & 0x1F);
        maps.rom8(0xA000, r[2] & 0x1F);
        maps.rom8(0xC000, r[4] & 0x1F);
        maps.rom8(0xE000, -1);
        maps.chr4(0, r[6] & 15 | (r[1] & 2) << 3);
        maps.chr4(1, r[7] & 15 | (r[1] & 4) << 2);
        maps.screens(if r[1] & 1 != 0 {
            Screens::Horizontal
        } else {
            Screens::Vertical
        });
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at < 0x8000 {
            return;
        }
        let n = usize::from(at >> 12 & 7);
        if self.third {
            match n {
                0..4 => {
                    let by = 4 * n;
                    self.latch = self.latch & !(15 << by) | u16::from(v & 15) << by;
                }
                4 => {
                    self.control = v;
                    self.irq = false;
                    if v & 2 != 0 {
                        self.count = self.latch;
                    }
                }
                5 => {
                    self.irq = false;
                    self.control = self.control & !2 | (self.control & 1) << 1;
                }
                _ => {}
            }
        }
        self.regs[n] = v;
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        let went = now.saturating_sub(self.time);
        self.time = now;
        if self.control & 2 == 0 {
            return;
        }
        let mask = self.mask();
        let (count, latch, size) = (
            u64::from(self.count & mask),
            u64::from(self.latch & mask),
            u64::from(mask) + 1,
        );
        let mut count = count + went;
        if count >= size {
            self.irq = true;
            count = latch + (count - size) % (size - latch);
        }
        self.count = self.count & !mask | count as u16;
    }

    fn next(&self) -> u64 {
        if self.control & 2 == 0 || self.irq {
            return u64::MAX;
        }
        let mask = self.mask();
        self.time + u64::from(mask) + 1 - u64::from(self.count & mask)
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn is_whole(&self) -> bool {
        self.time < 1 << 60
    }
}

/// VRC2 and VRC4.
#[derive(Clone, Serialize, Deserialize)]
pub struct Vrc4 {
    /// The second: no counter, no modes.
    second: bool,
    /// The patterns' banks count by twos.
    halved: bool,
    /// Lines of the address that choose among four registers; several when
    /// the board is not known, as games use one way only.
    lines: [u16; 2],
    prg: [u8; 2],
    chr: [u16; 8],
    screens: u8,
    mode: u8,
    irq: Irq,
    /// What was last written to it where others have RAM.
    bit: u8,
}

impl Vrc4 {
    pub fn new(header: &Header) -> Self {
        let lines = match (header.mapper, header.submapper) {
            (21, 1) => [0x02, 0x04],
            (21, 2) => [0x40, 0x80],
            (21, _) => [0x42, 0x84],
            (22, _) => [0x02, 0x01],
            (23, 1 | 3) => [0x01, 0x02],
            (23, 2) => [0x04, 0x08],
            (23, _) => [0x05, 0x0A],
            (_, 1 | 3) => [0x02, 0x01],
            (_, 2) => [0x08, 0x04],
            _ => [0x0A, 0x05],
        };
        Self {
            second: header.mapper == 22 || header.submapper == 3,
            halved: header.mapper == 22,
            lines,
            prg: [0, 1],
            chr: [0; 8],
            screens: 0,
            mode: 0,
            irq: Irq::default(),
            bit: 0,
        }
    }
}

impl Board for Vrc4 {
    fn sync(&self, maps: &mut Maps) {
        let [a, b] = self.prg.map(i32::from);
        let swap = !self.second && self.mode & 2 != 0;
        maps.rom8(0x8000, if swap { -2 } else { a });
        maps.rom8(0xA000, b);
        maps.rom8(0xC000, if swap { a } else { -2 });
        maps.rom8(0xE000, -1);
        for (i, bank) in self.chr.into_iter().enumerate() {
            maps.chr1(i, i32::from(if self.halved { bank >> 1 } else { bank }));
        }
        maps.screens(Screens::usual(if self.second {
            self.screens & 1
        } else {
            self.screens
        }));
        // (A game with 2 KB has them behind the chip's own switch.)
        if self.second || maps.ram_len() > 0x1000 || self.mode & 1 != 0 {
            maps.ram8(0x6000, 0, true);
        } else {
            maps.none(0x6000, 2);
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at < 0x8000 {
            self.bit = v & 1;
            return;
        }
        let low = at & 0xFF;
        let n = u16::from(low & self.lines[0] != 0) | u16::from(low & self.lines[1] != 0) << 1;
        match at >> 12 {
            8 => self.prg[0] = v & 0x1F,
            0xA => self.prg[1] = v & 0x1F,
            9 if n < 2 || self.second => self.screens = v & 3,
            9 if n == 2 => self.mode = v,
            9 => {}
            0xF => {
                if self.second {
                    return;
                }
                return match n {
                    0 => self.irq.latch = self.irq.latch & 0xF0 | v & 15,
                    1 => self.irq.latch = self.irq.latch & 15 | v << 4,
                    2 => self.irq.control(v),
                    _ => self.irq.acknowledge(),
                };
            }
            bank => {
                let to = &mut self.chr[usize::from((bank - 0xB) * 2 + (n >> 1))];
                *to = if n & 1 == 0 {
                    *to & 0x1F0 | u16::from(v & 15)
                } else {
                    *to & 15 | u16::from(v & 0x1F) << 4
                };
            }
        }
        self.sync(maps);
    }

    fn read(&mut self, _maps: &mut Maps, at: u16, open: u8, _now: u64) -> u8 {
        // The second's single bit, which some games check for.
        if self.second && at & 0xF000 == 0x6000 {
            open & 0xFE | self.bit
        } else {
            open
        }
    }

    fn run(&mut self, now: u64) {
        self.irq.run(now);
    }

    fn next(&self) -> u64 {
        self.irq.next()
    }

    fn irq(&self) -> bool {
        self.irq.irq
    }
}

/// A pulse of the VRC6.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Pulse {
    reg: u8,
    period: u16,
    on: bool,
    step: u8,
    at: u64,
}

impl Pulse {
    fn level(&self) -> i32 {
        if self.on && (self.reg & 0x80 != 0 || self.step <= self.reg >> 4 & 7) {
            i32::from(self.reg & 15)
        } else {
            0
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Saw {
    rate: u8,
    period: u16,
    on: bool,
    step: u8,
    sum: u8,
    at: u64,
}

/// VRC6.
#[derive(Clone, Serialize, Deserialize)]
pub struct Vrc6 {
    swapped: bool,
    prg: [u8; 2],
    chr: [u8; 8],
    mode: u8,
    irq: Irq,
    pulses: [Pulse; 2],
    saw: Saw,
    /// The notes stop, or go 4 or 8 octaves up.
    speed: u8,
    time: u64,
}

/// Of one of 61 steps, as loud as the console's own pulses.
const STEP6: i32 = 200;

impl Vrc6 {
    pub fn new(header: &Header) -> Self {
        Self {
            swapped: header.mapper == 26,
            prg: [0; 2],
            chr: [0; 8],
            mode: 0x20,
            irq: Irq::default(),
            pulses: Default::default(),
            saw: Saw::default(),
            speed: 0,
            time: 0,
        }
    }

    fn wait(&self, period: u16) -> u64 {
        let by = if self.speed & 4 != 0 {
            8
        } else if self.speed & 2 != 0 {
            4
        } else {
            0
        };
        u64::from(period >> by) + 1
    }

    fn level(&self) -> i32 {
        let saw = if self.saw.on { i32::from(self.saw.sum >> 3) } else { 0 };
        -STEP6 * (self.pulses[0].level() + self.pulses[1].level() + saw)
    }

    fn sync_chr(&self, maps: &mut Maps) {
        let r = self.chr.map(i32::from);
        let apart = self.mode & 0x20 == 0;
        for i in 0..8 {
            let (reg, two) = match self.mode & 3 {
                0 => (i, false),
                1 => (i / 2, true),
                _ if i < 4 => (i, false),
                _ => (4 + (i - 4) / 2, true),
            };
            let bank = if two && !apart {
                r[reg] & !1 | (i as i32 & 1)
            } else {
                r[reg]
            };
            maps.chr1(i, bank);
        }
        // The screens' registers, and which half of a pair each is.
        let m = self.mode & 15;
        let (regs, halves): ([usize; 4], Option<[i32; 4]>) = match m {
            0 | 7 => ([6, 6, 7, 7], Some([0, 1, 0, 1])),
            4 | 3 => ([6, 7, 6, 7], Some([0, 0, 1, 1])),
            8 | 0xF => ([6, 6, 7, 7], Some([0; 4])),
            0xC | 0xB => ([6, 7, 6, 7], Some([1; 4])),
            1 | 5 | 9 | 0xD => ([4, 5, 6, 7], None),
            2 | 0xA => ([6, 7, 6, 7], None),
            _ => ([6, 6, 7, 7], None),
        };
        for i in 0..4 {
            let bank = match halves {
                Some(h) if !apart => r[regs[i]] & !1 | h[i],
                _ => r[regs[i]],
            };
            if self.mode & 0x10 != 0 {
                maps.screen_rom(i, bank);
            } else {
                maps.screen(i, bank as usize & 1);
            }
        }
    }
}

impl Board for Vrc6 {
    fn sync(&self, maps: &mut Maps) {
        maps.rom16(0x8000, i32::from(self.prg[0] & 15));
        maps.rom8(0xC000, i32::from(self.prg[1] & 0x1F));
        maps.rom8(0xE000, -1);
        if self.mode & 0x80 != 0 {
            maps.ram8(0x6000, 0, true);
        } else {
            maps.none(0x6000, 2);
        }
        self.sync_chr(maps);
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at < 0x8000 {
            return;
        }
        let n = if self.swapped {
            at >> 1 & 1 | at << 1 & 2
        } else {
            at & 3
        };
        let high = u16::from(v & 15) << 8;
        match (at >> 12, n) {
            (8, _) => self.prg[0] = v,
            (0xC, _) => self.prg[1] = v,
            (9, 3) => return self.speed = v,
            (bank @ (9 | 0xA), 0..3) => {
                let p = &mut self.pulses[usize::from(bank - 9)];
                match n {
                    0 => p.reg = v,
                    1 => p.period = p.period & 0xF00 | u16::from(v),
                    _ => {
                        p.period = p.period & 0xFF | high;
                        p.on = v & 0x80 != 0;
                        if !p.on {
                            p.step = 15;
                        }
                    }
                }
                return;
            }
            (0xB, 0) => return self.saw.rate = v & 0x3F,
            (0xB, 1) => return self.saw.period = self.saw.period & 0xF00 | u16::from(v),
            (0xB, 2) => {
                self.saw.period = self.saw.period & 0xFF | high;
                self.saw.on = v & 0x80 != 0;
                if !self.saw.on {
                    (self.saw.sum, self.saw.step) = (0, 0);
                }
                return;
            }
            (0xB, _) => self.mode = v,
            (bank @ (0xD | 0xE), _) => self.chr[usize::from((bank - 0xD) * 4 + n)] = v,
            (0xF, 0) => return self.irq.latch = v,
            (0xF, 1) => return self.irq.control(v),
            (0xF, 2) => return self.irq.acknowledge(),
            _ => return,
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        self.irq.run(now);
    }

    fn next(&self) -> u64 {
        self.irq.next()
    }

    fn irq(&self) -> bool {
        self.irq.irq
    }

    fn has_sound(&self) -> bool {
        true
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        out(self.time, self.level());
        if self.speed & 1 != 0 {
            let went = to - self.time;
            self.pulses.iter_mut().for_each(|p| p.at += went);
            self.saw.at += went;
        }
        self.time = to;
        loop {
            let at = self.pulses[0].at.min(self.pulses[1].at).min(self.saw.at);
            if at >= to {
                break;
            }
            for i in 0..2 {
                let wait = self.wait(self.pulses[i].period);
                let p = &mut self.pulses[i];
                if p.at == at {
                    p.at += wait;
                    p.step = if p.on { p.step.wrapping_sub(1) & 15 } else { 15 };
                }
            }
            if self.saw.at == at {
                self.saw.at += self.wait(self.saw.period);
                if self.saw.on {
                    self.saw.step += 1;
                    if self.saw.step >= 14 {
                        (self.saw.step, self.saw.sum) = (0, 0);
                    } else if self.saw.step & 1 == 0 {
                        self.saw.sum = self.saw.sum.wrapping_add(self.saw.rate);
                    }
                }
            }
            out(at, self.level());
        }
    }

    fn is_whole(&self) -> bool {
        super::near(self.time, &[self.pulses[0].at, self.pulses[1].at, self.saw.at])
    }
}

/// VRC7.
#[derive(Clone, Serialize, Deserialize)]
pub struct Vrc7 {
    /// The line of the address between two registers.
    line: u16,
    prg: [u8; 3],
    chr: [u8; 8],
    mode: u8,
    irq: Irq,
    sound: Opll,
}

impl Vrc7 {
    pub fn new(header: &Header) -> Self {
        Self {
            line: match header.submapper {
                1 => 8,
                2 => 0x10,
                _ => 0x18,
            },
            prg: [0, 1, 2],
            chr: [0; 8],
            mode: 0,
            irq: Irq::default(),
            sound: Opll::default(),
        }
    }
}

impl Board for Vrc7 {
    fn sync(&self, maps: &mut Maps) {
        for (i, bank) in self.prg.into_iter().enumerate() {
            maps.rom8(0x8000 + 0x2000 * i as u16, i32::from(bank & 0x3F));
        }
        maps.rom8(0xE000, -1);
        for (i, bank) in self.chr.into_iter().enumerate() {
            maps.chr1(i, i32::from(bank));
        }
        maps.screens(Screens::usual(self.mode));
        maps.ram8(0x6000, 0, self.mode & 0x80 != 0);
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, _now: u64) {
        if at < 0x8000 {
            return;
        }
        let second = at & self.line != 0;
        match (at >> 12, second) {
            (8, _) => self.prg[usize::from(second)] = v,
            (9, false) => self.prg[2] = v,
            (9, true) => {
                if self.mode & 0x40 == 0 {
                    if at & 0x20 == 0 {
                        self.sound.select(v);
                    } else {
                        self.sound.write(v);
                    }
                }
                return;
            }
            (bank @ 0xA..=0xD, _) => self.chr[usize::from((bank - 0xA) * 2) + usize::from(second)] = v,
            (0xE, false) => {
                self.mode = v;
                if v & 0x40 != 0 {
                    self.sound.silence();
                }
            }
            (0xE, true) => return self.irq.latch = v,
            (_, false) => return self.irq.control(v),
            (_, true) => return self.irq.acknowledge(),
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        self.irq.run(now);
    }

    fn next(&self) -> u64 {
        self.irq.next()
    }

    fn irq(&self) -> bool {
        self.irq.irq
    }

    fn has_sound(&self) -> bool {
        self.line != 8
    }

    fn play(&mut self, to: u64, out: &mut dyn FnMut(u64, i32)) {
        self.sound.play(to, out);
    }

    fn is_whole(&self) -> bool {
        self.sound.is_whole()
    }
}
