//! Nintendo's MMC1, whose registers are written a bit at a time.

use serde::{Deserialize, Serialize};

use super::{Board, Header, Maps, Screens};

#[derive(Clone, Serialize, Deserialize)]
pub struct Mmc1 {
    /// The contest's cartridge (mapper 105): its own timer, and banks by 32 KB.
    event: bool,
    /// The first revision: no protection of the RAM.
    first: bool,
    /// 32 KB of ROM, which it does not switch.
    fixed: bool,
    large: bool,
    /// KB of RAM, and of pattern memory.
    ram: u8,
    small_chr: bool,
    bits: u8,
    count: u8,
    /// When it was last written: a write right after another is not seen.
    last: u64,
    regs: [u8; 4],
    /// The contest's: unlocked, and since when it counts.
    open: u8,
    since: Option<u64>,
    irq: bool,
}

/// Some six minutes, as the contest had it.
const CONTEST: u64 = 0x2800_0000;

impl Mmc1 {
    pub fn new(header: &Header) -> Self {
        Self {
            event: header.mapper == 105,
            first: header.mapper == 155,
            fixed: header.submapper == 5,
            large: header.prg_rom > 0x4_0000,
            ram: ((header.ram + header.saved) / 0x400) as u8,
            small_chr: header.chr_rom + header.chr_ram <= 0x2000,
            bits: 0,
            count: 0,
            last: 0,
            regs: [0x0C, 0, 0, 0],
            open: 0,
            since: None,
            irq: false,
        }
    }
}

impl Board for Mmc1 {
    fn sync(&self, maps: &mut Maps) {
        let [control, chr0, chr1, prg] = self.regs.map(i32::from);
        maps.screens([Screens::First, Screens::Second, Screens::Vertical, Screens::Horizontal][control as usize & 3]);
        // The pattern banks' high bits are used for the other memories when
        // they are not needed.
        let extra = if control & 0x10 != 0 && !self.small_chr {
            0
        } else {
            chr0
        };
        let ram_bank = match self.ram {
            32 => extra >> 2 & 3,
            16 => extra >> 3 & 1,
            _ => 0,
        };
        let on = self.first || prg & 0x10 == 0;
        if on {
            maps.ram8(0x6000, ram_bank, true);
        } else {
            maps.none(0x6000, 2);
        }
        let outer = if self.large { chr0 & 0x10 } else { 0 };
        if self.event {
            maps.chr8(0);
            if self.open < 2 || chr0 & 8 == 0 {
                maps.rom32(if self.open < 2 { 0 } else { chr0 >> 1 & 3 });
                return;
            }
        } else if control & 0x10 != 0 {
            maps.chr4(0, chr0);
            maps.chr4(1, chr1);
        } else {
            maps.chr8(chr0 >> 1);
        }
        if self.fixed {
            maps.rom32(0);
            return;
        }
        let outer = if self.event { 8 } else { outer };
        let bank = prg & if self.event { 7 } else { 15 };
        let last = if self.event { 7 } else { 15 };
        match control >> 2 & 3 {
            2 => {
                maps.rom16(0x8000, outer);
                maps.rom16(0xC000, outer | bank);
            }
            3 => {
                maps.rom16(0x8000, outer | bank);
                maps.rom16(0xC000, outer | last);
            }
            _ => maps.rom32((outer | bank) >> 1),
        }
    }

    fn write(&mut self, maps: &mut Maps, at: u16, v: u8, now: u64) {
        if at < 0x8000 {
            return;
        }
        let again = now == self.last + 1;
        self.last = now;
        if v & 0x80 != 0 {
            (self.bits, self.count) = (0, 0);
            self.regs[0] |= 0x0C;
            self.sync(maps);
            return;
        }
        if again {
            return;
        }
        self.bits |= (v & 1) << self.count;
        self.count += 1;
        if self.count < 5 {
            return;
        }
        let reg = usize::from(at >> 13 & 3);
        self.regs[reg] = self.bits;
        (self.bits, self.count) = (0, 0);
        if self.event && reg == 1 {
            if self.regs[1] & 0x10 == 0 {
                self.open = self.open.max(1);
                self.since = self.since.or(Some(now));
            } else {
                if self.open == 1 {
                    self.open = 2;
                }
                self.since = None;
                self.irq = false;
            }
        }
        self.sync(maps);
    }

    fn run(&mut self, now: u64) {
        if self.since.is_some_and(|s| now.saturating_sub(s) >= CONTEST) {
            self.irq = true;
            self.since = None;
        }
    }

    fn next(&self) -> u64 {
        self.since.map_or(u64::MAX, |s| s.saturating_add(CONTEST))
    }

    fn irq(&self) -> bool {
        self.irq
    }

    fn reset(&mut self) {
        self.regs[0] |= 0x0C;
        self.regs[3] &= 0xF;
        (self.bits, self.count, self.open, self.since, self.irq) = (0, 0, 0, None, false);
    }

    fn is_whole(&self) -> bool {
        self.last < 1 << 60
    }
}
