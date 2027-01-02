//! Cartridges' clocks: Sharp's S-RTC, and Epson's RTC-4513. Both show the
//! player's own time, unless the game sets another: that one goes on until
//! the console is turned off.

use serde::{Deserialize, Serialize};

const DAY: i64 = 86_400;

/// A time, in its parts.
struct Date {
    year: i64,
    month: i64,
    day: i64,
    /// From Sunday.
    weekday: i64,
    /// Seconds into the day.
    of_day: i64,
}

impl Date {
    fn new(time: i64) -> Self {
        let days = time.div_euclid(DAY);
        // (Years that start in March, so that a leap day is their last.)
        let n = days + 719_468;
        let era = n.div_euclid(146_097);
        let of_era = n.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        Self {
            year: year + 400 * era + i64::from(month <= 2),
            month,
            day,
            weekday: (days + 4).rem_euclid(7),
            of_day: time.rem_euclid(DAY),
        }
    }
}

fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The time: counted in the console's clocks, from the player's.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Time {
    /// Seconds since 1970 when the count was nothing, where the player is.
    from: i64,
    /// What the game set it ahead by.
    ahead: i64,
}

impl Time {
    /// `passed`: seconds since the console was turned on.
    pub fn set(&mut self, local: i64, passed: i64) {
        self.from = local - passed;
    }

    /// The player's own.
    pub fn local(&self, passed: i64) -> i64 {
        self.from + passed
    }

    fn now(&self, passed: i64) -> i64 {
        self.from + self.ahead + passed
    }

    fn put(&mut self, time: i64, passed: i64) {
        self.ahead = time - self.from - passed;
    }
}

/// Sharp's: digits, one by one, after an answer that it is ready.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Srtc {
    pub time: Time,
    /// What it expects, or gives.
    mode: u8,
    digits: [u8; 13],
    place: u8,
}

mod mode {
    /// Gives the time: F, then its digits.
    pub const READ: u8 = 0;
    /// Takes a command.
    pub const COMMAND: u8 = 1;
    /// Takes the time.
    pub const WRITE: u8 = 2;
    pub const IDLE: u8 = 3;
}

impl Srtc {
    pub fn read(&mut self, passed: i64) -> u8 {
        if self.mode != mode::READ {
            return 0;
        }
        if self.place == 0 {
            self.place = 1;
            self.digits = Self::digits(self.time.now(passed));
            return 0x0F;
        }
        let v = self.digits[usize::from(self.place - 1)];
        self.place = (self.place + 1) % 14;
        v
    }

    fn digits(time: i64) -> [u8; 13] {
        let d = Date::new(time);
        let (s, m, h) = (d.of_day % 60, d.of_day / 60 % 60, d.of_day / 3600);
        let of_century = d.year % 100;
        [
            s % 10,
            s / 10,
            m % 10,
            m / 10,
            h % 10,
            h / 10,
            d.day % 10,
            d.day / 10,
            d.month,
            of_century % 10,
            of_century / 10,
            d.year / 100 - 10,
            d.weekday,
        ]
        .map(|v| v as u8 & 15)
    }

    pub fn write(&mut self, v: u8, passed: i64) {
        match (v & 15, self.mode) {
            (0x0D, _) => {
                self.mode = mode::READ;
                self.place = 0;
            }
            (0x0E, _) => self.mode = mode::COMMAND,
            (0x0F, _) => {}
            (0, mode::COMMAND) => {
                self.mode = mode::WRITE;
                self.place = 0;
            }
            (_, mode::COMMAND) => self.mode = mode::IDLE,
            (v, mode::WRITE) if self.place < 12 => {
                self.digits[usize::from(self.place)] = v;
                self.place += 1;
                if self.place == 12 {
                    let d = self.digits.map(i64::from);
                    let year = 1000 + 100 * d[11] + 10 * d[10] + d[9];
                    let days = days(year, d[8].clamp(1, 12), 10 * d[7] + d[6]);
                    let of_day = (10 * d[5] + d[4]) * 3600 + (10 * d[3] + d[2]) * 60 + 10 * d[1] + d[0];
                    self.time.put(days * DAY + of_day, passed);
                }
            }
            _ => {}
        }
    }
}

/// Epson's: a command, the first register's number, then registers of four
/// bits, one after the other.
#[derive(Clone, Serialize, Deserialize)]
pub struct Epson {
    pub time: Time,
    on: bool,
    /// How many of the command and the number came.
    heard: u8,
    reads: bool,
    place: u8,
    /// As the game last saw or wrote them.
    regs: [u8; 16],
    /// The time's registers were written.
    changed: bool,
    /// The day of the week, from the true one: it is only ever counted on
    /// from the one written.
    week: u8,
}

impl Default for Epson {
    fn default() -> Self {
        let mut regs = [0; 16];
        // (Its calendar on, 24 hours, and running.)
        regs[0xD] = 2;
        regs[0xF] = 6;
        Self {
            time: Time::default(),
            on: false,
            heard: 0,
            reads: false,
            place: 0,
            regs,
            changed: false,
            week: 0,
        }
    }
}

impl Epson {
    pub fn select(&mut self, on: bool, passed: i64) {
        if on && !self.on {
            self.heard = 0;
            self.show(passed);
        }
        if !on && std::mem::take(&mut self.changed) {
            self.settle(passed);
        }
        self.on = on;
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The time, in its registers.
    fn show(&mut self, passed: i64) {
        let d = Date::new(self.time.now(passed));
        let (s, m, h) = (d.of_day % 60, d.of_day / 60 % 60, d.of_day / 3600);
        // (In 12 hours: 12, 1 to 11, and a bit for the afternoon.)
        let h = if self.regs[0xF] & 4 != 0 {
            h
        } else {
            (h + 11) % 12 + 1 + if h >= 12 { 40 } else { 0 }
        };
        for (k, v) in [s, m, h, d.day, d.month, d.year % 100].into_iter().enumerate() {
            self.regs[2 * k] = (v % 10) as u8;
            self.regs[2 * k + 1] = (v / 10) as u8;
        }
        self.regs[0xC] = ((d.weekday + i64::from(self.week)) % 7) as u8;
    }

    /// The registers, as the time.
    fn settle(&mut self, passed: i64) {
        let of = |k: usize, mask: u8| i64::from(self.regs[2 * k + 1] & mask) * 10 + i64::from(self.regs[2 * k]);
        let year = of(5, 15);
        let year = if year < 90 { 2000 + year } else { 1900 + year };
        let hours = if self.regs[0xF] & 4 != 0 {
            of(2, 3)
        } else {
            of(2, 1) % 12 + if self.regs[5] & 4 != 0 { 12 } else { 0 }
        };
        let days = days(year, of(4, 1).clamp(1, 12), of(3, 3).max(1));
        let of_day = hours * 3600 + of(1, 7) * 60 + of(0, 7);
        let time = days * DAY + of_day;
        self.time.put(time, passed);
        self.week = (i64::from(self.regs[0xC] & 7) + 7 - Date::new(time).weekday).rem_euclid(7) as u8;
    }

    pub fn read(&mut self) -> u8 {
        if !self.on || self.heard < 2 || !self.reads {
            return 0;
        }
        let v = self.regs[usize::from(self.place)];
        self.place = (self.place + 1) & 15;
        v
    }

    pub fn write(&mut self, v: u8) {
        let v = v & 15;
        if !self.on {
            return;
        }
        match self.heard {
            0 => {
                if matches!(v, 0x03 | 0x0C) {
                    self.reads = v == 0x0C;
                    self.heard = 1;
                }
            }
            1 => {
                self.place = v;
                self.heard = 2;
            }
            _ if !self.reads => {
                let at = usize::from(self.place);
                self.regs[at] = v;
                self.changed |= at < 13;
                if at == 0xF && v & 1 != 0 {
                    // (Its seconds back to none.)
                    (self.regs[0], self.regs[1]) = (0, 0);
                    self.changed = true;
                }
                self.place = (self.place + 1) & 15;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2027-01-01 22:45:07, a Friday.
    const NEW_YEAR: i64 = 1_798_843_507;

    #[test]
    fn dates() {
        let d = Date::new(NEW_YEAR);
        assert_eq!((d.year, d.month, d.day, d.weekday), (2027, 1, 1, 5));
        assert_eq!(days(2027, 1, 1) * DAY, NEW_YEAR - d.of_day);
        let leap = Date::new(days(2024, 2, 29) * DAY);
        assert_eq!((leap.year, leap.month, leap.day), (2024, 2, 29));
    }

    #[test]
    fn sharps_tells_and_takes_the_time() {
        let mut c = Srtc::default();
        c.time.set(NEW_YEAR, 0);
        c.write(0x0D, 0);
        let all: Vec<u8> = (0..14).map(|_| c.read(60)).collect();
        assert_eq!(all, [15, 7, 0, 6, 4, 2, 2, 1, 0, 1, 7, 2, 10, 5]);
        for v in [0x0E, 0x04, 0x0D, 0x0E, 0x00, 0, 0, 0, 3, 2, 1, 4, 2, 12, 5, 9, 9, 0x0D] {
            c.write(v, 0);
        }
        let all: Vec<u8> = (0..14).map(|_| c.read(5)).collect();
        assert_eq!(all, [15, 5, 0, 0, 3, 2, 1, 4, 2, 12, 5, 9, 9, 0], "a Sunday in 1995");
    }

    #[test]
    fn epsons_tells_and_takes_the_time() {
        let mut c = Epson::default();
        c.time.set(NEW_YEAR, 0);
        let read = |c: &mut Epson, passed| {
            c.select(true, passed);
            c.write(0x0C);
            c.write(0);
            let all: Vec<u8> = (0..13).map(|_| c.read()).collect();
            c.select(false, passed);
            all
        };
        assert_eq!(read(&mut c, 0), [7, 0, 5, 4, 2, 2, 1, 0, 1, 0, 7, 2, 5]);
        c.select(true, 0);
        for v in [3, 2, 0, 3] {
            c.write(v);
        }
        c.select(false, 0);
        assert_eq!(read(&mut c, 1)[..6], [8, 0, 0, 3, 2, 2]);
        // As the chip's maker's own check: a last second of 1999, on what it
        // calls the sixth day.
        c.select(true, 1);
        for v in [3, 0, 9, 5, 9, 5, 3, 2, 1, 3, 2, 1, 9, 9, 6] {
            c.write(v);
        }
        c.select(false, 1);
        assert_eq!(read(&mut c, 2), [0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0]);
    }
}
