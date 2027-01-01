//! A cartridge's clock: a chip that answers by one wire, in time with
//! another. The time is given to it, and then goes on with the console's.

use serde::{Deserialize, Serialize};

const CLOCK: u64 = crate::CLOCK as u64;
const DAY: u64 = 86_400;

#[derive(Clone, Serialize, Deserialize)]
pub struct Clock {
    /// Seconds since 2000 began, at the console's time `since`.
    seconds: u64,
    since: u64,
    /// Stopped by the emulator (see `System::hold_clock`).
    #[serde(skip)]
    held: bool,
    control: u8,
    /// The wires as they were: time, data, chosen.
    wires: u8,
    /// Bits of the byte on its way, and how many.
    byte: u8,
    bits: u8,
    /// The command, once it came, and the bytes that follow it.
    command: u8,
    data: [u8; 7],
    at: u8,
    /// What it answers on the data wire.
    out: bool,
}

fn two_digits(v: u64) -> u8 {
    (((v / 10 % 10) << 4) | (v % 10)) as u8
}

fn number(v: u8) -> u64 {
    u64::from(v >> 4) * 10 + u64::from(v & 15)
}

fn days_of(year: u64, month: u64) -> u64 {
    match month {
        2 if year.is_multiple_of(4) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Default for Clock {
    /// It ran before, and counts 24 hours: some games take one that does not
    /// for broken.
    fn default() -> Self {
        Self {
            seconds: 0,
            since: 0,
            held: false,
            control: 0x40,
            wires: 0,
            byte: 0,
            bits: 0,
            command: 0,
            data: [0; 7],
            at: 0,
            out: false,
        }
    }
}

impl Clock {
    fn now(&self, now: u64) -> u64 {
        if self.held {
            return self.seconds;
        }
        self.seconds + now.saturating_sub(self.since) / CLOCK
    }

    /// Takes the time gone by into account, keeping the part of a second.
    fn settle(&mut self, now: u64) {
        let passed = now.saturating_sub(self.since);
        if !self.held {
            self.seconds = self.seconds.saturating_add(passed / CLOCK);
            self.since = now - passed % CLOCK;
        }
    }

    pub fn hold(&mut self, held: bool, now: u64) {
        if held != self.held {
            self.settle(now);
            self.held = held;
            self.since = now;
        }
    }

    pub fn skip(&mut self, seconds: u64, now: u64) {
        self.settle(now);
        self.seconds = self.seconds.saturating_add(seconds) % (36_525 * DAY);
    }

    /// `seconds` since 2000 began, in the player's own time.
    pub fn set(&mut self, seconds: u64, now: u64) {
        self.seconds = seconds % (36_525 * DAY);
        self.since = now;
    }

    /// Another console goes on with the clock, at its own start.
    pub fn take_over(&mut self, from: &Self, now: u64) {
        (self.seconds, self.control, self.held) = (from.now(now), from.control, from.held);
    }

    pub fn is_whole(&self, now: u64) -> bool {
        self.since <= now && self.at <= 7 && self.bits < 8 && self.seconds < u64::MAX / 2
    }

    /// Year, month, day, weekday, hour, minute, second, as the chip has them.
    fn digits(&self, now: u64) -> [u8; 7] {
        let t = self.now(now);
        let (mut days, rest) = (t / DAY % 36_525, t % DAY);
        // (1 January 2000 was a Saturday.)
        let weekday = (days + 6) % 7;
        let mut year = days / 1461 * 4;
        days %= 1461;
        while days >= if year.is_multiple_of(4) { 366 } else { 365 } {
            days -= if year.is_multiple_of(4) { 366 } else { 365 };
            year += 1;
        }
        let mut month = 1;
        while days >= days_of(year, month) {
            days -= days_of(year, month);
            month += 1;
        }
        let hour = rest / 3600;
        let half = self.control & 0x40 == 0;
        let hour = if half {
            two_digits(hour % 12) | if hour >= 12 { 0x80 } else { 0 }
        } else {
            two_digits(hour)
        };
        [
            two_digits(year),
            two_digits(month),
            two_digits(days + 1),
            weekday as u8,
            hour,
            two_digits(rest / 60 % 60),
            two_digits(rest % 60),
        ]
    }

    /// The game sets the clock: all of it, or from the hour.
    fn take(&mut self, from: usize, now: u64) {
        let mut d = self.digits(now);
        let count = 7 - from;
        d[from..].copy_from_slice(&self.data[..count]);
        let (year, month) = (number(d[0]) % 100, number(d[1]).clamp(1, 12));
        let mut days = year * 365 + year.div_ceil(4);
        days += (1..month).map(|m| days_of(year, m)).sum::<u64>();
        days += number(d[2]).clamp(1, 31) - 1;
        let mut hour = number(d[4] & 0x3F);
        if self.control & 0x40 == 0 && d[4] & 0x80 != 0 {
            hour += 12;
        }
        let time = (hour % 24) * 3600 + number(d[5] & 0x7F) % 60 * 60 + number(d[6] & 0x7F) % 60;
        self.set(days * DAY + time, now);
    }

    /// How many bytes follow a register's command.
    fn length(&self) -> u8 {
        match self.command >> 1 & 7 {
            1 => 1,
            2 => 7,
            3 => 3,
            _ => 0,
        }
    }

    /// The wires change: time (bit 0), data (1), chosen (2).
    pub fn write(&mut self, wires: u8, now: u64) {
        let before = std::mem::replace(&mut self.wires, wires);
        if wires & 4 == 0 || before & 4 == 0 {
            // (Chosen anew: a command comes first.)
            (self.bits, self.command, self.at, self.byte, self.out) = (0, 0, 0, 0, true);
            return;
        }
        let (rises, falls) = (!before & wires & 1 != 0, before & !wires & 1 != 0);
        let reads = self.command & 1 != 0;
        if self.command != 0 && reads {
            // The next bit is there as the time wire falls.
            if falls && self.at < self.length() {
                self.out = self.data[usize::from(self.at) % 7] >> self.bits & 1 != 0;
                self.bits += 1;
                if self.bits == 8 {
                    self.bits = 0;
                    self.at += 1;
                }
            }
            return;
        }
        if !rises {
            return;
        }
        // The lowest bit comes first.
        self.byte |= (wires >> 1 & 1) << self.bits;
        self.bits += 1;
        if self.bits < 8 {
            return;
        }
        let byte = std::mem::take(&mut self.byte);
        self.bits = 0;
        if self.command == 0 {
            // (Commands come from the highest, or from the other end: 0110
            // tells which.)
            let byte = if byte & 15 == 6 { byte.reverse_bits() } else { byte };
            if byte >> 4 == 6 {
                self.begin(byte, now);
            }
            return;
        }
        if self.at < self.length() {
            self.data[usize::from(self.at) % 7] = byte;
            self.at += 1;
            if self.at == self.length() {
                match self.command >> 1 & 7 {
                    1 => self.control = byte & 0x6A,
                    2 => self.take(0, now),
                    _ => self.take(4, now),
                }
            }
        }
    }

    fn begin(&mut self, command: u8, now: u64) {
        self.command = command;
        self.at = 0;
        match command >> 1 & 7 {
            0 => {
                self.control = 0;
                self.set(0, now);
            }
            1 => self.data[0] = self.control,
            2 => self.data = self.digits(now),
            3 => {
                let d = self.digits(now);
                self.data[..3].copy_from_slice(&d[4..]);
            }
            _ => {}
        }
    }

    pub fn read(&self) -> bool {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::Clock;

    #[test]
    fn dates() {
        let mut c = Clock::default();
        assert_eq!(c.digits(0), [0, 1, 1, 6, 0, 0, 0]);
        // 29 February 2004, 23:59:58, a Sunday.
        c.set(1_520 * 86_400 - 2, 0);
        assert_eq!(c.digits(0), [0x04, 0x02, 0x28, 6, 0x23, 0x59, 0x58]);
        assert_eq!(c.digits(2 * super::CLOCK), [0x04, 0x02, 0x29, 0, 0, 0, 0]);
        c.data = [0x31, 0x12, 0x31, 3, 0x23, 0x59, 0x59];
        c.take(0, 0);
        assert_eq!(c.digits(0), [0x31, 0x12, 0x31, 3, 0x23, 0x59, 0x59]);
        assert_eq!(c.digits(super::CLOCK), [0x32, 1, 1, 4, 0, 0, 0]);
    }
}
