//! The S-DD1: unpacks pictures as the console's DMA reads them, and chooses
//! which parts of the ROM the upper banks show.

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Sdd1 {
    /// The channels whose DMA unpacks: always, and the next time.
    on: u8,
    next: u8,
    /// The ROM's megabyte each of the four upper parts shows.
    banks: [u8; 4],
    #[serde(skip)]
    pub remap: bool,
    /// What a DMA is reading: none lasts longer than an instruction.
    #[serde(skip)]
    stream: Option<Box<Stream>>,
}

impl Sdd1 {
    pub fn new() -> Self {
        Self {
            banks: [0, 1, 2, 3],
            ..Self::default()
        }
    }

    pub fn read(&self, at: u16, open: u8) -> u8 {
        match at {
            0x4800 => self.on,
            0x4801 => self.next,
            0x4804..=0x4807 => self.banks[usize::from(at & 3)],
            _ => open,
        }
    }

    pub fn write(&mut self, at: u16, v: u8) {
        match at {
            0x4800 => self.on = v,
            0x4801 => self.next = v,
            0x4804..=0x4807 => {
                self.banks[usize::from(at & 3)] = v & 15;
                self.remap = true;
            }
            _ => {}
        }
    }

    /// Where in the ROM an address of the banks C0 to FF falls.
    pub fn place(&self, at: u32) -> usize {
        usize::from(self.banks[at as usize >> 20 & 3]) << 20 | at as usize & 0xF_FFFF
    }

    /// As a channel's DMA starts. True: it reads what is unpacked.
    pub fn start(&mut self, channel: usize, at: u32, rom: &[u8]) -> bool {
        if self.on & self.next & 1 << channel == 0 || at & 0xC0_0000 != 0xC0_0000 {
            return false;
        }
        self.next &= !(1 << channel);
        self.stream = Some(Box::new(Stream::new(self.place(at), rom)));
        true
    }

    pub fn next(&mut self, rom: &[u8]) -> u8 {
        self.stream.as_mut().map_or(0, |s| s.byte(rom))
    }
}

/// How sure the chip is of a context's next bit: the length of the runs it
/// then expects (as a power of two), and where a whole run, or the end of
/// one, leads.
const STATES: [(u8, u8, u8); 33] = [
    (0, 25, 25),
    (0, 2, 1),
    (0, 3, 1),
    (0, 4, 2),
    (0, 5, 3),
    (1, 6, 4),
    (1, 7, 5),
    (1, 8, 6),
    (1, 9, 7),
    (2, 10, 8),
    (2, 11, 9),
    (2, 12, 10),
    (2, 13, 11),
    (3, 14, 12),
    (3, 15, 13),
    (3, 16, 14),
    (3, 17, 15),
    (4, 18, 16),
    (4, 19, 17),
    (5, 20, 18),
    (5, 21, 19),
    (6, 22, 20),
    (6, 23, 21),
    (7, 24, 22),
    (7, 24, 23),
    (0, 26, 1),
    (1, 27, 2),
    (2, 28, 4),
    (3, 29, 8),
    (4, 30, 12),
    (5, 31, 16),
    (6, 32, 18),
    (7, 24, 22),
];

/// A run of the likelier bit, for each length.
#[derive(Clone, Copy, Default)]
struct Run {
    left: u8,
    /// The other bit follows.
    ends: bool,
}

#[derive(Clone)]
struct Stream {
    /// The next bit to read, in bits from the ROM's start.
    at: usize,
    planes: usize,
    /// The bits before it that tell a bit's context, of its plane's.
    high: u16,
    low: u16,
    runs: [Run; 8],
    states: [u8; 32],
    likely: [u8; 32],
    before: [u16; 8],
    plane: usize,
    row: u8,
    /// The second plane's, unpacked with the first's.
    waiting: Option<u8>,
}

impl Stream {
    fn new(from: usize, rom: &[u8]) -> Self {
        let head = rom.get(from).copied().unwrap_or(0);
        let (high, low) = [(0x1C0, 1), (0x180, 1), (0x0C0, 1), (0x180, 3)][usize::from(head >> 4 & 3)];
        Self {
            at: 8 * from + 4,
            planes: [2, 8, 4, 0][usize::from(head >> 6)],
            high,
            low,
            runs: [Run::default(); 8],
            states: [0; 32],
            likely: [0; 32],
            before: [0; 8],
            plane: 0,
            row: 0,
            waiting: None,
        }
    }

    fn input(&mut self, rom: &[u8]) -> u8 {
        let v = rom.get(self.at >> 3).copied().unwrap_or(0) >> (7 - (self.at & 7)) & 1;
        self.at += 1;
        v
    }

    /// A run: whole, or where it ends, its number backwards.
    fn run(&mut self, size: u8, rom: &[u8]) -> Run {
        if self.input(rom) == 0 {
            return Run {
                left: 1 << size,
                ends: false,
            };
        }
        let left = (0..size).fold(0, |v, k| v | (self.input(rom) ^ 1) << k);
        Run { left, ends: true }
    }

    fn bit(&mut self, plane: usize, rom: &[u8]) -> u8 {
        let before = self.before[plane];
        let context = (plane & 1) << 4 | usize::from((before & self.high) >> 5 | before & self.low);
        let (size, whole, broken) = STATES[usize::from(self.states[context])];
        let k = usize::from(size);
        if self.runs[k].left == 0 && !self.runs[k].ends {
            self.runs[k] = self.run(size, rom);
        }
        let likely = self.likely[context];
        let run = &mut self.runs[k];
        let bit = if run.left == 0 {
            run.ends = false;
            if self.states[context] < 2 {
                self.likely[context] ^= 1;
            }
            self.states[context] = broken;
            likely ^ 1
        } else {
            run.left -= 1;
            if run.left == 0 && !run.ends {
                self.states[context] = whole;
            }
            likely
        };
        self.before[plane] = before << 1 | u16::from(bit);
        bit
    }

    fn byte(&mut self, rom: &[u8]) -> u8 {
        if self.planes == 0 {
            return (0..8).fold(0, |v, plane| v | self.bit(plane, rom) << plane);
        }
        if let Some(v) = self.waiting.take() {
            self.row += 1;
            if self.row == 8 {
                self.row = 0;
                self.plane = (self.plane + 2) % self.planes;
            }
            return v;
        }
        for _ in 0..8 {
            self.bit(self.plane, rom);
            self.bit(self.plane + 1, rom);
        }
        self.waiting = Some(self.before[self.plane + 1] as u8);
        self.before[self.plane] as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_for_its_channels_only() {
        // Two planes; then only zeros: whole runs of the likelier bit, 0.
        let rom = vec![0; 0x10_0000];
        let mut s = Sdd1::new();
        s.write(0x4800, 2);
        assert!(!s.start(1, 0xC0_0000, &rom), "not asked this time");
        s.write(0x4801, 2);
        assert!(!s.start(0, 0xC0_0000, &rom));
        assert!(s.start(1, 0xC0_0000, &rom));
        assert!((0..100).all(|_| s.next(&rom) == 0));
        assert!(!s.start(1, 0xC0_0000, &rom), "once");
        s.write(0x4805, 5);
        assert_eq!(s.place(0xD1_2345), 0x51_2345);
    }
}
