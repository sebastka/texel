//! The cartridges that hold more than memory: a clock behind a small
//! processor (HuC3), another with its own (TAMA5), a tilt sensor (MBC7), a
//! camera, and a memory games are downloaded to (MBC6).

use serde::{Deserialize, Serialize};

use crate::cart::{Chip, Header};

/// Counts seconds of the console's time.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Beat {
    clocks: u32,
    /// Stopped by the emulator (see `System::hold_clock`).
    #[serde(skip)]
    held: bool,
}

impl Beat {
    /// The seconds gone by.
    fn pass(&mut self, clocks: u32) -> u64 {
        if self.held {
            return 0;
        }
        self.clocks += clocks;
        let seconds = self.clocks / crate::CLOCK;
        self.clocks %= crate::CLOCK;
        seconds.into()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum Extra {
    #[default]
    None,
    HuC3(HuC3),
    Tama5(Tama5),
    Tilt(Tilt),
    Camera(Camera),
    Flash(Flash),
}

impl Extra {
    pub fn new(header: &Header) -> Self {
        match header.chip {
            Chip::HuC3 => Self::HuC3(HuC3::default()),
            Chip::Tama5 => Self::Tama5(Tama5::new()),
            Chip::Mbc7 => Self::Tilt(Tilt::new()),
            Chip::Camera => Self::Camera(Camera::new()),
            Chip::Mbc6 => Self::Flash(Flash::new()),
            _ => Self::None,
        }
    }

    /// Of the same kind, with memories as large (a save state's).
    pub fn fits(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) | (Self::Tilt(_), Self::Tilt(_)) => true,
            (Self::HuC3(a), Self::HuC3(_)) => a.memory.len() == 0x100,
            (Self::Tama5(a), Self::Tama5(_)) => a.registers.len() == 8,
            (Self::Camera(a), Self::Camera(_)) => a.registers.len() == 0x36 && a.seen.len() == SEEN,
            (Self::Flash(a), Self::Flash(_)) => a.memory.len() == Flash::SIZE,
            _ => false,
        }
    }

    /// Of a state: what is not in one comes from `here`.
    pub fn settle(&mut self, here: &Self) {
        if let (Self::Camera(c), Self::Camera(h)) = (self, here) {
            c.view.clone_from(&h.view);
        }
    }

    pub fn pass(&mut self, clocks: u32, ram: &mut [u8]) {
        match self {
            Self::HuC3(c) => {
                let seconds = c.beat.pass(clocks);
                if seconds > 0 {
                    c.skip(seconds);
                }
            }
            Self::Tama5(c) => {
                let seconds = c.beat.pass(clocks);
                if seconds > 0 {
                    c.skip(seconds);
                }
            }
            Self::Camera(c) => c.pass(clocks, ram),
            _ => {}
        }
    }

    pub fn hold(&mut self, held: bool) {
        match self {
            Self::HuC3(c) => c.beat.held = held,
            Self::Tama5(c) => c.beat.held = held,
            _ => {}
        }
    }

    pub fn skip(&mut self, seconds: u64) {
        match self {
            Self::HuC3(c) => c.skip(seconds),
            Self::Tama5(c) => c.skip(seconds),
            _ => {}
        }
    }

    /// What follows the RAM in the battery's data.
    pub fn battery(&self, now: u64) -> Vec<u8> {
        let mut out = match self {
            Self::HuC3(c) => nibbles(&c.memory),
            Self::Tama5(c) => c.pages.iter().flat_map(|p| nibbles(p)).collect(),
            Self::Flash(f) => return f.memory.clone(),
            _ => return Vec::new(),
        };
        out.extend(now.to_le_bytes());
        out
    }

    pub fn battery_size(&self) -> usize {
        match self {
            Self::HuC3(_) => 0x80 + 8,
            Self::Tama5(_) => 0x20 + 8,
            Self::Flash(_) => Flash::SIZE,
            _ => 0,
        }
    }

    /// (Shorter: another emulator's, without it.)
    pub fn set_battery(&mut self, data: &[u8], now: u64) {
        if data.len() < self.battery_size() {
            return;
        }
        let gone = |at: usize| {
            let time = data[at..at + 8].try_into().map_or(now, u64::from_le_bytes);
            now.saturating_sub(time)
        };
        match self {
            Self::HuC3(c) => {
                spread(&data[..0x80], &mut c.memory);
                c.skip(gone(0x80));
            }
            Self::Tama5(c) => {
                for (page, from) in c.pages.iter_mut().zip(data.chunks(8)) {
                    spread(from, page);
                }
                c.skip(gone(0x20));
            }
            Self::Flash(f) => f.memory.copy_from_slice(&data[..Flash::SIZE]),
            _ => {}
        }
    }
}

/// Two to a byte, the first one low.
fn nibbles(from: &[u8]) -> Vec<u8> {
    from.chunks(2).map(|n| n[0] & 15 | n[1] << 4).collect()
}

fn spread(from: &[u8], to: &mut [u8]) {
    for (b, n) in from.iter().zip(to.chunks_mut(2)) {
        n[0] = b & 15;
        n[1] = b >> 4;
    }
}

/// Hudson's second: a clock kept by a processor of four bits, whose memory
/// games read and write by commands.
#[derive(Clone, Serialize, Deserialize)]
pub struct HuC3 {
    /// What A000 to BFFF is (`0000` to `1FFF` choose it).
    pub mode: u8,
    /// 256 half bytes.
    memory: Vec<u8>,
    /// Into the minute.
    second: u64,
    at: u8,
    command: u8,
    answer: u8,
    beat: Beat,
}

impl Default for HuC3 {
    fn default() -> Self {
        Self {
            mode: 0,
            memory: vec![0; 0x100],
            second: 0,
            at: 0,
            command: 0,
            answer: 0,
            beat: Beat::default(),
        }
    }
}

impl HuC3 {
    fn number(&self, at: usize) -> u32 {
        (0..3).fold(0, |v, k| v | u32::from(self.memory[at + k] & 15) << (4 * k))
    }

    fn put(&mut self, at: usize, v: u32) {
        for k in 0..3 {
            self.memory[at + k] = (v >> (4 * k)) as u8 & 15;
        }
    }

    /// The minute of the day, and the day.
    fn skip(&mut self, seconds: u64) {
        let total = self.second + seconds;
        let minutes = u64::from(self.number(0x10)) + total / 60;
        let days = u64::from(self.number(0x13)) + minutes / 1440;
        self.second = total % 60;
        self.put(0x10, (minutes % 1440) as u32);
        self.put(0x13, (days & 0xFFF) as u32);
    }

    pub fn read(&self) -> u8 {
        match self.mode {
            0xC => 0x80 | self.command & 0x70 | self.answer,
            // (0xD: always ready.)
            _ => 0xFF,
        }
    }

    /// True: its clock was set.
    pub fn write(&mut self, v: u8) -> bool {
        match self.mode {
            0xB => self.command = v & 0x7F,
            0xD if v & 1 == 0 => return self.run(),
            _ => {}
        }
        false
    }

    fn run(&mut self) -> bool {
        let argument = self.command & 15;
        match self.command >> 4 {
            1 => {
                self.answer = self.memory[usize::from(self.at)] & 15;
                self.at = self.at.wrapping_add(1);
            }
            3 => {
                self.memory[usize::from(self.at)] = argument;
                self.at = self.at.wrapping_add(1);
                return true;
            }
            4 => self.at = self.at & 0xF0 | argument,
            5 => self.at = self.at & 0x0F | argument << 4,
            6 => match argument {
                0 => self.memory.copy_within(0x10..0x16, 0),
                1 => {
                    // The event stays as far away as it was.
                    let time = |c: &Self, at: usize| c.number(at + 3) * 1440 + c.number(at);
                    let left = time(self, 0x58).wrapping_sub(time(self, 0x10));
                    self.memory.copy_within(0..6, 0x10);
                    let event = time(self, 0x10).wrapping_add(left) % (0x1000 * 1440);
                    self.put(0x58, event % 1440);
                    self.put(0x5B, event / 1440);
                    return true;
                }
                2 => self.answer = 1,
                _ => {}
            },
            _ => {}
        }
        false
    }
}

/// Bandai's, of a single Tamagotchi game: everything through two addresses,
/// half a byte at a time.
#[derive(Clone, Serialize, Deserialize)]
pub struct Tama5 {
    chosen: u8,
    /// The bank (two), the value to write (two), the command and its address.
    registers: Vec<u8>,
    /// Its clock's: the time, the alarm, and two without a use.
    pages: [[u8; 16]; 4],
    beat: Beat,
}

/// The bits each half byte of the time has: seconds, minutes, hours (ones
/// and tens), day of the week, day, month, year.
const TIME_BITS: [u8; 16] = [15, 7, 15, 7, 15, 3, 7, 15, 3, 15, 1, 15, 15, 0, 0, 0];

impl Tama5 {
    fn new() -> Self {
        let mut pages = [[0; 16]; 4];
        // Saturday, January 1st, and 24 hours a day.
        (pages[0][6], pages[0][7], pages[0][9]) = (6, 1, 1);
        pages[1][0xA] = 1;
        for (k, p) in pages.iter_mut().enumerate() {
            p[0xD] = 8 | k as u8;
        }
        Self {
            chosen: 0,
            registers: vec![0; 8],
            pages,
            beat: Beat::default(),
        }
    }

    pub fn bank(&self) -> u16 {
        u16::from(self.registers[0] | (self.registers[1] & 1) << 4)
    }

    fn address(&self) -> usize {
        usize::from((self.registers[6] & 1) << 4 | self.registers[7])
    }

    /// True: something the battery keeps changed.
    pub fn write(&mut self, at: u16, v: u8, ram: &mut [u8]) -> bool {
        if at & 1 != 0 {
            self.chosen = v & 15;
            return false;
        }
        let Some(r) = self.registers.get_mut(usize::from(self.chosen)) else {
            return false;
        };
        *r = v & 15;
        if self.chosen != 7 {
            return false;
        }
        // The address's low half: the command goes.
        let value = self.registers[5] << 4 | self.registers[4];
        let address = self.address();
        match self.registers[6] >> 1 {
            0 => {
                if let Some(to) = ram.get_mut(address) {
                    *to = value;
                }
                true
            }
            2 => {
                let time = &mut self.pages[0];
                match address {
                    4 => (time[2], time[3]) = (value & 15, value >> 4 & 7),
                    5 => (time[4], time[5]) = (value & 15, value >> 4 & 3),
                    0 | 1 | 0x10 | 0x11 => {
                        let bit = if address < 2 { 8 } else { 4 };
                        if address == 1 {
                            (time[0], time[1]) = (0, 0);
                        }
                        for p in &mut self.pages {
                            p[0xD] = p[0xD] & !bit | if address & 1 != 0 { bit } else { 0 };
                        }
                    }
                    _ => {}
                }
                true
            }
            4 => {
                let (which, v) = (usize::from(self.registers[4]), self.registers[5]);
                if which >= 0xD {
                    return false;
                }
                match address & 15 {
                    0 => self.pages[0][which] = v & TIME_BITS[which],
                    2 => self.pages[1][which] = v,
                    4 => self.pages[2][which] = v,
                    6 => self.pages[3][which] = v,
                    _ => {}
                }
                true
            }
            _ => false,
        }
    }

    pub fn read(&self, at: u16, ram: &[u8]) -> u8 {
        if at & 1 != 0 {
            return 0xFF;
        }
        let high = match self.chosen {
            // Ready.
            0xA => return 0xF1,
            0xC => false,
            0xD => true,
            _ => return 0xF1,
        };
        let address = self.address();
        let time = &self.pages[0];
        let v = match self.registers[6] >> 1 {
            1 => ram.get(address).copied().unwrap_or(0xFF),
            2 => match address {
                6 => time[3] << 4 | time[2],
                7 => time[5] << 4 | time[4],
                other => other as u8,
            },
            4 if !high => time.get(usize::from(self.registers[4])).copied().unwrap_or(0),
            _ => 0xFF,
        };
        0xF0 | if high { v >> 4 } else { v & 15 }
    }

    fn skip(&mut self, seconds: u64) {
        let [time, alarm, ..] = &mut self.pages;
        if time[0xD] & 8 == 0 {
            return;
        }
        let two = |t: &[u8; 16], at: usize| u64::from(t[at]) + u64::from(t[at + 1]) * 10;
        let put = |t: &mut [u8; 16], at: usize, v: u64| (t[at], t[at + 1]) = ((v % 10) as u8, (v / 10) as u8);
        let day = alarm[0xA] & 1 != 0;
        let hour = if day {
            two(time, 4)
        } else {
            u64::from(time[4]) + u64::from(time[5] & 1) * 10 + u64::from(time[5] >> 1) * 12
        };
        let s = two(time, 0) + seconds;
        let m = two(time, 2) + s / 60;
        let h = hour + m / 60;
        put(time, 0, s % 60);
        put(time, 2, m % 60);
        if day {
            put(time, 4, h % 24);
        } else {
            let (half, h) = (h % 24 / 12, h % 12);
            (time[4], time[5]) = ((h % 10) as u8, ((h / 10) | (half << 1)) as u8);
        }
        // (Four years are 1,461 days: a game not played for centuries.)
        for _ in 0..(h / 24).min(150_000) {
            time[6] = (time[6] + 1) % 7;
            let (d, month) = (two(time, 7), two(time, 9));
            let days = match month {
                4 | 6 | 9 | 11 => 30,
                2 => 28 + u64::from(alarm[0xB] & 3 == 0),
                _ => 31,
            };
            if d < days {
                put(time, 7, d + 1);
                continue;
            }
            put(time, 7, 1);
            if month < 12 {
                put(time, 9, month + 1);
                continue;
            }
            put(time, 9, 1);
            let year = (two(time, 0xB) + 1) % 100;
            put(time, 0xB, year);
            alarm[0xB] = (alarm[0xB] + 1) & 3;
        }
    }
}

/// An accelerometer, and a memory of 256 bytes read and written bit by bit.
#[derive(Clone, Serialize, Deserialize)]
pub struct Tilt {
    /// The console held so: in 1/256ths of the earth's pull, to the left
    /// and up.
    #[serde(skip)]
    pub held: [i16; 2],
    latched: [u16; 2],
    erased: bool,
    /// The pins: chip select, clock, data in, data out.
    pins: u8,
    /// The bits that came, from the first 1.
    shift: u32,
    bits: u8,
    /// To shift out.
    out: u32,
    left: u8,
    writable: bool,
}

impl Tilt {
    const LEVEL: u16 = 0x81D0;

    fn new() -> Self {
        Self {
            held: [0; 2],
            latched: [0x8000; 2],
            erased: true,
            pins: 0,
            shift: 0,
            bits: 0,
            out: 0,
            left: 0,
            writable: false,
        }
    }

    pub fn read(&self, at: u16) -> u8 {
        let [x, y] = self.latched.map(u16::to_le_bytes);
        match at >> 4 & 15 {
            2 => x[0],
            3 => x[1],
            4 => y[0],
            5 => y[1],
            6 => 0,
            8 => self.pins,
            _ => 0xFF,
        }
    }

    /// True: the memory was written.
    pub fn write(&mut self, at: u16, v: u8, ram: &mut [u8]) -> bool {
        match at >> 4 & 15 {
            0 if v == 0x55 => {
                self.latched = [0x8000; 2];
                self.erased = true;
            }
            1 if v == 0xAA && self.erased => {
                self.erased = false;
                // (0x70 for the earth's pull.)
                self.latched = self
                    .held
                    .map(|h| Self::LEVEL.wrapping_add_signed((i32::from(h) * 0x70 / 256) as i16));
            }
            8 => return self.pin(v, ram),
            _ => {}
        }
        false
    }

    fn pin(&mut self, v: u8, ram: &mut [u8]) -> bool {
        let rises = v & !self.pins;
        let out = self.pins & 1;
        self.pins = v & 0xC2 | out;
        if v & 0x80 == 0 {
            // Over: the next begins anew.
            (self.shift, self.bits, self.left) = (0, 0, 0);
            self.pins |= 1;
            return false;
        }
        if rises & 0x40 == 0 {
            return false;
        }
        if self.left > 0 {
            self.left -= 1;
            self.pins = self.pins & !1 | (self.out >> self.left & 1) as u8;
            return false;
        }
        let bit = u32::from(v >> 1 & 1);
        if self.bits == 0 && bit == 0 {
            return false;
        }
        self.shift = self.shift << 1 | bit;
        self.bits += 1;
        // The first 1, two bits of command, eight of address.
        if self.bits != 11 && self.bits != 27 {
            return false;
        }
        let long = self.bits == 27;
        let command = if long { self.shift >> 16 } else { self.shift };
        let at = usize::from(command as u8 & 0x7F) * 2;
        let all = |v: u16| vec![v.to_le_bytes(); 128].concat();
        let ready = |t: &mut Self| {
            (t.shift, t.bits) = (0, 0);
            t.pins |= 1;
        };
        match (command >> 8 & 3, command >> 6 & 3) {
            (2, _) => {
                self.out = u32::from(ram[at]) | u32::from(ram[at + 1]) << 8;
                self.left = 16;
                ready(self);
                self.pins &= !1;
            }
            (3, _) => {
                ready(self);
                if self.writable {
                    ram[at..at + 2].fill(0xFF);
                    return true;
                }
            }
            (0, 3) => {
                self.writable = true;
                ready(self);
            }
            (0, 0) => {
                self.writable = false;
                ready(self);
            }
            (0, 2) => {
                ready(self);
                if self.writable {
                    ram.copy_from_slice(&all(0xFFFF));
                    return true;
                }
            }
            // Written: one place, or all.
            (which, _) if long => {
                let value = self.shift as u16;
                ready(self);
                if self.writable {
                    if which == 1 {
                        ram[at..at + 2].copy_from_slice(&value.to_le_bytes());
                    } else {
                        ram.copy_from_slice(&all(value));
                    }
                    return true;
                }
            }
            _ => {}
        }
        false
    }
}

/// What the sensor sees: 128 by 112, a byte each.
pub const SEEN: usize = 128 * 112;

#[derive(Clone, Serialize, Deserialize)]
pub struct Camera {
    registers: Vec<u8>,
    /// What is in front of it: given by the player's own camera.
    #[serde(skip)]
    view: Vec<u8>,
    /// What it took, while it works on it.
    seen: Vec<u8>,
    /// Clocks left of the picture being taken; 0: none.
    left: u32,
}

impl Camera {
    fn new() -> Self {
        // Without a camera: a light in a dark room.
        let view = (0..SEEN)
            .map(|k| {
                let (x, y) = ((k % 128) as i32 - 64, (k / 128) as i32 - 56);
                (230 - (x * x + y * y) / 28).max(20) as u8
            })
            .collect();
        Self {
            registers: vec![0; 0x36],
            view,
            seen: vec![0; SEEN],
            left: 0,
        }
    }

    pub fn look(&mut self, view: &[u8]) {
        if view.len() == SEEN {
            self.view.copy_from_slice(view);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.left > 0
    }

    pub fn read(&self, at: u16) -> u8 {
        if at & 0x7F == 0 {
            self.registers[0] & 6 | u8::from(self.is_busy())
        } else {
            0
        }
    }

    pub fn write(&mut self, at: u16, v: u8) {
        let at = usize::from(at & 0x7F);
        if let Some(r) = self.registers.get_mut(at) {
            *r = v;
        }
        if at != 0 {
            return;
        }
        if v & 1 == 0 {
            self.left = 0;
        } else if self.left == 0 {
            self.seen.clone_from(&self.view);
            self.left = 4 * (32_446 + if self.registers[1] & 0x80 != 0 { 0 } else { 512 } + 16 * self.exposure());
        }
    }

    fn exposure(&self) -> u32 {
        u32::from(self.registers[2]) << 8 | u32::from(self.registers[3])
    }

    fn pass(&mut self, clocks: u32, ram: &mut [u8]) {
        if self.left == 0 {
            return;
        }
        self.left = self.left.saturating_sub(clocks);
        if self.left == 0 {
            self.develop(ram);
        }
    }

    /// The sensor's picture, its edges made sharper, in four shades by the
    /// cartridge's table of thresholds: tiles, in its first bank.
    fn develop(&self, ram: &mut [u8]) {
        let r = &self.registers;
        let exposure = self.exposure() as i32;
        // (Around the middle: the sensor gives 128 for nothing.)
        let light: Vec<i32> = self
            .seen
            .iter()
            .map(|&v| (i32::from(v) * exposure / 0x300).min(255) - 128)
            .collect();
        let at = |x: i32, y: i32| light[(y.clamp(0, 111) * 128 + x.clamp(0, 127)) as usize];
        // In eighths.
        let ratio = [4, 6, 8, 10, 16, 24, 32, 40][usize::from(r[4] >> 4 & 7)];
        let (vertical, both) = (r[1] & 0x80 != 0, r[1] >> 5 & 3);
        let invert = r[4] & 8 != 0;
        for y in 0..112_i32 {
            for x in 0..128_i32 {
                let c = at(x, y);
                let more = match (vertical, both) {
                    (false, 2) => 2 * c - at(x - 1, y) - at(x + 1, y),
                    (true, 2 | 3) => 4 * c - at(x - 1, y) - at(x + 1, y) - at(x, y - 1) - at(x, y + 1),
                    (true, 1) => 2 * c - at(x, y - 1) - at(x, y + 1),
                    _ => 0,
                };
                let mut v = (c + more * ratio / 8).clamp(-128, 127);
                if invert {
                    v = -1 - v;
                }
                let v = (v + 128) as u8;
                let table = 6 + usize::from((y & 3) as u8 * 4 + (x & 3) as u8) * 3;
                let shade = 3 - r[table..table + 3].iter().filter(|&&t| v >= t).count() as u8;
                let tile = 0x100 + ((y >> 3) * 16 + (x >> 3)) as usize * 16 + (y & 7) as usize * 2;
                let bit = 0x80 >> (x & 7);
                for (k, b) in ram[tile..tile + 2].iter_mut().enumerate() {
                    *b = *b & !bit | if shade >> k & 1 != 0 { bit } else { 0 };
                }
            }
        }
    }
}

/// What the Mobile Adapter's games were downloaded to, a chip of 1 MiB, and
/// the two halves the cartridge shows its memories in.
#[derive(Clone, Serialize, Deserialize)]
pub struct Flash {
    memory: Vec<u8>,
    /// Of 4000 and 6000: the bank, and whether of the flash.
    pub banks: [(u8, bool); 2],
    /// Of A000 and B000.
    pub ram_banks: [u8; 2],
    enabled: bool,
    writable: bool,
    step: u8,
    mode: FlashMode,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum FlashMode {
    Read,
    Id,
    /// An erasing's first half came.
    Erase,
    Program,
    /// Done: says so until told to read again.
    Status,
}

impl Flash {
    const SIZE: usize = 1 << 20;
    const SECTOR: usize = 1 << 17;

    fn new() -> Self {
        Self {
            memory: vec![0xFF; Self::SIZE],
            banks: [(2, false), (3, false)],
            ram_banks: [0, 1],
            enabled: false,
            writable: false,
            step: 0,
            mode: FlashMode::Read,
        }
    }

    pub fn register(&mut self, at: u16, v: u8) {
        match at >> 10 {
            1 => self.ram_banks[0] = v & 7,
            2 => self.ram_banks[1] = v & 7,
            3 => self.enabled = v & 1 != 0,
            4 if at == 0x1000 => self.writable = v & 1 != 0,
            8 | 9 => self.banks[0].0 = v & 0x7F,
            10 | 11 => self.banks[0].1 = v & 8 != 0,
            12 | 13 => self.banks[1].0 = v & 0x7F,
            14 | 15 => self.banks[1].1 = v & 8 != 0,
            _ => {}
        }
    }

    fn place(&self, at: u16) -> usize {
        let half = usize::from(at >> 13 & 1);
        usize::from(self.banks[half].0) << 13 | usize::from(at & 0x1FFF)
    }

    pub fn read(&self, at: u16) -> u8 {
        let at = self.place(at);
        if !self.enabled {
            return 0xFF;
        }
        match self.mode {
            FlashMode::Id => [0xC2, 0x81][at & 1],
            FlashMode::Status => 0x80,
            _ => self.memory[at],
        }
    }

    /// True: its memory changed.
    pub fn write(&mut self, at: u16, v: u8) -> bool {
        if !self.enabled {
            return false;
        }
        let at = self.place(at);
        let may = |at: usize| at >= Self::SECTOR || self.writable;
        if self.mode == FlashMode::Program {
            if v == 0xF0 {
                self.mode = FlashMode::Read;
            } else if may(at) && self.memory[at] & v != self.memory[at] {
                self.memory[at] &= v;
                return true;
            }
            return false;
        }
        if v == 0xF0 {
            (self.mode, self.step) = (FlashMode::Read, 0);
            return false;
        }
        match (self.step, at & 0x7FFF, v) {
            (0, 0x5555, 0xAA) => self.step = 1,
            (1, 0x2AAA, 0x55) => self.step = 2,
            (2, _, command) => {
                self.step = 0;
                let erasing = self.mode == FlashMode::Erase;
                self.mode = match command {
                    0x80 => FlashMode::Erase,
                    0x90 => FlashMode::Id,
                    0xA0 => FlashMode::Program,
                    _ => FlashMode::Status,
                };
                if erasing && command == 0x30 {
                    let sector = at / Self::SECTOR * Self::SECTOR;
                    if sector > 0 || self.writable {
                        self.memory[sector..sector + Self::SECTOR].fill(0xFF);
                        return true;
                    }
                }
                if erasing && command == 0x10 {
                    let from = if self.writable { 0 } else { Self::SECTOR };
                    self.memory[from..].fill(0xFF);
                    return true;
                }
            }
            _ => self.step = 0,
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(c: &mut HuC3, command: u8) -> u8 {
        c.mode = 0xB;
        c.write(command);
        c.mode = 0xD;
        c.write(0xFE);
        c.mode = 0xC;
        c.read() & 15
    }

    #[test]
    fn hudsons_clock() {
        let mut c = HuC3::default();
        assert_eq!(ask(&mut c, 0x62), 1);
        // 23:59 of day 5, then the event half an hour later.
        for (at, v) in [(0x40, 0), (0x50, 0)] {
            ask(&mut c, at | v);
        }
        for v in [1439 & 15, 1439 >> 4 & 15, 1439 >> 8, 5, 0, 0] {
            ask(&mut c, 0x30 | v as u8);
        }
        ask(&mut c, 0x61);
        c.skip(61);
        assert_eq!((c.number(0x10), c.number(0x13)), (0, 6));
        ask(&mut c, 0x60);
        for at in [0x40, 0x50] {
            ask(&mut c, at);
        }
        assert_eq!(
            (0..6).map(|_| ask(&mut c, 0x10)).collect::<Vec<_>>(),
            [0, 0, 0, 6, 0, 0]
        );
    }

    #[test]
    fn tamagotchis_calendar() {
        let (mut c, mut ram) = (Tama5::new(), vec![0; 32]);
        let set = |c: &mut Tama5, ram: &mut [u8], r: u8, v: u8| {
            c.write(1, r, ram);
            c.write(0, v, ram);
        };
        // A byte of its memory, and back.
        for (r, v) in [(4, 0xB), (5, 0xA), (6, 1), (7, 3)] {
            set(&mut c, &mut ram, r, v);
        }
        assert_eq!(ram[0x13], 0xAB);
        set(&mut c, &mut ram, 6, 3);
        c.write(1, 0xC, &mut ram);
        assert_eq!(c.read(0, &ram), 0xFB);
        c.write(1, 0xD, &mut ram);
        assert_eq!(c.read(0, &ram), 0xFA);
        // A year, of 366 days as the count of leap years starts at one.
        c.skip(366 * 86_400 + 3600 + 62);
        assert_eq!(&c.pages[0][..13], &[2, 0, 1, 0, 1, 0, 1, 1, 0, 1, 0, 1, 0]);
    }

    #[test]
    fn the_tilt_cartridges_memory() {
        let (mut t, mut ram) = (Tilt::new(), vec![0xFF; 256]);
        let send = |t: &mut Tilt, ram: &mut [u8], bits: &str| {
            for b in bits.bytes() {
                let d = if b == b'1' { 2 } else { 0 };
                t.write(0xA080, 0x80 | d, ram);
                t.write(0xA080, 0xC0 | d, ram);
            }
        };
        let end = |t: &mut Tilt, ram: &mut [u8]| t.write(0xA080, 0, ram);
        send(&mut t, &mut ram, "0100110000000000"[..12].trim_end());
        end(&mut t, &mut ram);
        assert!(t.writable);
        send(&mut t, &mut ram, "101000000111010101111001101");
        end(&mut t, &mut ram);
        assert_eq!(u16::from_le_bytes([ram[6], ram[7]]), 0b1010_1011_1100_1101);
        send(&mut t, &mut ram, "11000000011");
        let mut v = 0_u16;
        for _ in 0..16 {
            send(&mut t, &mut ram, "0");
            v = v << 1 | u16::from(t.read(0xA080) & 1);
        }
        assert_eq!(v, 0b1010_1011_1100_1101);
        t.held = [256, -128];
        t.write(0xA000, 0x55, &mut ram);
        t.write(0xA010, 0xAA, &mut ram);
        assert_eq!(t.latched, [0x81D0 + 0x70, 0x81D0 - 0x38]);
    }
}
