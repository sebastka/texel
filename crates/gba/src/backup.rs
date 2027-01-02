//! What a cartridge keeps with the console off: battery-backed RAM, EEPROM,
//! or Flash memory.

use serde::{Deserialize, Serialize};

use crate::memory::bytes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Save {
    None,
    /// 32 KiB.
    Sram,
    /// 512 bytes or 8 KiB: only its use tells.
    Eeprom,
    /// 64 KiB.
    Flash,
    /// 128 KiB, in two halves.
    FlashLarge,
}

const SMALL: usize = 0x200;
const LARGE: usize = 0x2000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Backup {
    kind: Save,
    #[serde(with = "bytes")]
    data: Vec<u8>,
    /// It changed since it was last taken.
    #[serde(skip)]
    pub written: bool,
    /// EEPROM: the bits of the request so far, and how many; then the bits
    /// left to read and where from.
    bits: u128,
    count: u8,
    reading: u8,
    block: u16,
    /// Flash: how far into a command, the command, and the half in use.
    step: u8,
    command: u8,
    half: u8,
}

impl Backup {
    pub fn new(kind: Save) -> Self {
        let size = match kind {
            // (EEPROM: until it is known.)
            Save::None | Save::Eeprom => 0,
            Save::Sram => 0x8000,
            Save::Flash => 0x1_0000,
            Save::FlashLarge => 0x2_0000,
        };
        Self {
            kind,
            data: vec![0xFF; size],
            written: false,
            bits: 0,
            count: 0,
            reading: 0,
            block: 0,
            step: 0,
            command: 0,
            half: 0,
        }
    }

    pub fn kind(&self) -> Save {
        self.kind
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether this one, from a save state, can take the place of `other`.
    pub fn is_whole(&self, other: &Self) -> bool {
        let sizes: &[usize] = match self.kind {
            Save::Eeprom => &[0, SMALL, LARGE],
            _ => &[other.data.len()],
        };
        self.kind == other.kind && sizes.contains(&self.data.len()) && self.half < 2
    }

    pub fn is_size(&self, len: usize) -> bool {
        match self.kind {
            Save::None => false,
            // (A game that has not used it yet does not tell which.)
            Save::Eeprom if self.data.is_empty() => [SMALL, LARGE].contains(&len),
            // Some emulators keep all of them in 8 KiB, RAM in 64.
            Save::Eeprom => len == self.data.len() || len == LARGE,
            Save::Sram => len == 0x8000 || len == 0x1_0000,
            Save::Flash | Save::FlashLarge => len == self.data.len(),
        }
    }

    /// The longest `set` takes.
    pub fn largest(&self) -> usize {
        match self.kind {
            Save::Eeprom => LARGE,
            Save::Sram => 0x1_0000,
            _ => self.data.len(),
        }
    }

    pub fn set(&mut self, data: &[u8]) -> bool {
        if !self.is_size(data.len()) {
            return false;
        }
        let size = match self.kind {
            Save::Eeprom if self.data.is_empty() => data.len(),
            _ => self.data.len(),
        };
        self.data = data[..size].to_vec();
        self.written = false;
        true
    }

    /// Puts `data` in each place that does not start as it does already.
    pub fn fill(&mut self, places: [usize; 2], starts: usize, data: &[u8]) {
        for at in places {
            if let Some(there) = self.data.get_mut(at..at + data.len())
                && there[..starts] != data[..starts]
            {
                there.copy_from_slice(data);
            }
        }
    }

    /// The console was turned off and on: a command under way is forgotten.
    pub fn rest(&mut self) {
        (self.bits, self.count, self.reading, self.block) = (0, 0, 0, 0);
        (self.step, self.command, self.half) = (0, 0, 0);
    }

    fn put(&mut self, at: usize, v: u8) {
        if let Some(b) = self.data.get_mut(at)
            && *b != v
        {
            *b = v;
            self.written = true;
        }
    }

    /// The bus' 8 bits at E000000h.
    pub fn read(&self, at: u32) -> u8 {
        let at = at as usize & 0xFFFF;
        match self.kind {
            Save::Sram => self.data[at & 0x7FFF],
            Save::Flash | Save::FlashLarge => {
                if self.command == 0x90 && at < 2 {
                    // Panasonic's of 64 KiB, Sanyo's of 128: which, and whose.
                    return if self.kind == Save::Flash {
                        [0x32, 0x1B]
                    } else {
                        [0x62, 0x13]
                    }[at];
                }
                self.data[usize::from(self.half) << 16 | at]
            }
            Save::None | Save::Eeprom => 0xFF,
        }
    }

    pub fn write(&mut self, at: u32, v: u8) {
        let at = at as usize & 0xFFFF;
        match self.kind {
            Save::Sram => self.put(at & 0x7FFF, v),
            Save::Flash | Save::FlashLarge => self.command(at, v),
            Save::None | Save::Eeprom => {}
        }
    }

    fn command(&mut self, at: usize, v: u8) {
        let base = usize::from(self.half) << 16;
        // A byte, or the half to use, after its command.
        match self.command {
            0xA0 => {
                self.put(base | at, self.data[base | at] & v);
                self.command = 0;
                return;
            }
            0xB0 if at == 0 => {
                if self.kind == Save::FlashLarge {
                    self.half = v & 1;
                }
                self.command = 0;
                return;
            }
            _ => {}
        }
        match (self.step, at, v) {
            (0, 0x5555, 0xAA) => self.step = 1,
            (1, 0x2AAA, 0x55) => self.step = 2,
            (2, _, 0x30) if self.command == 0x80 => {
                // A sector of 4 KiB.
                let from = base | at & 0xF000;
                (from..from + 0x1000).for_each(|i| self.put(i, 0xFF));
                (self.step, self.command) = (0, 0);
            }
            (2, 0x5555, 0x10) if self.command == 0x80 => {
                (0..self.data.len()).for_each(|i| self.put(i, 0xFF));
                (self.step, self.command) = (0, 0);
            }
            (2, 0x5555, _) => (self.step, self.command) = (0, v),
            (_, _, 0xF0) => (self.step, self.command) = (0, 0),
            _ => self.step = 0,
        }
    }

    /// The length of a copy to an EEPROM tells its size: 6 bits of address
    /// for the small one, 14 for the large.
    pub fn length(&mut self, units: u32) {
        let size = match units {
            9 | 73 => SMALL,
            17 | 81 => LARGE,
            _ => return,
        };
        self.fit(size);
    }

    fn fit(&mut self, size: usize) {
        if self.kind == Save::Eeprom && self.data.len() != size {
            self.data.resize(size, 0xFF);
        }
    }

    pub fn eeprom_write(&mut self, v: u16) {
        if self.reading > 0 {
            self.reading = 0;
        }
        if self.count == 0 && v & 1 == 0 || self.count > 81 {
            // (Requests start with 1, and none is so long.)
            (self.bits, self.count) = (0, 0);
            return;
        }
        self.bits = self.bits << 1 | u128::from(v & 1);
        self.count += 1;
        if self.count <= 2 {
            return;
        }
        if self.data.is_empty() {
            // Not by a copy whose length tells: the larger.
            self.fit(LARGE);
        }
        // (Of the 14 bits, 10 count.)
        let (address, blocks) = if self.data.len() == SMALL {
            (6, 0x3F)
        } else {
            (14, 0x3FF)
        };
        let request = (self.bits >> (self.count - 2)) as u8 & 3;
        if request == 3 && self.count == 2 + address + 1 {
            self.block = (self.bits >> 1) as u16 & blocks;
            self.reading = 68;
            (self.bits, self.count) = (0, 0);
        } else if request == 2 && self.count == 2 + address + 64 + 1 {
            let data = (self.bits >> 1) as u64;
            let at = usize::from((self.bits >> 65) as u16 & blocks) * 8;
            for (k, v) in data.to_be_bytes().into_iter().enumerate() {
                self.put(at + k, v);
            }
            (self.bits, self.count) = (0, 0);
        }
    }

    pub fn eeprom_read(&mut self) -> u16 {
        if self.reading == 0 {
            // Done writing.
            return 1;
        }
        self.reading -= 1;
        if self.reading >= 64 {
            return 0;
        }
        let bit = 63 - usize::from(self.reading);
        let at = usize::from(self.block) * 8 + bit / 8;
        u16::from(self.data.get(at).copied().unwrap_or(0xFF) >> (7 - bit % 8) & 1)
    }
}
