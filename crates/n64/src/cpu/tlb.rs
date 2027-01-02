//! The processor's address translation.

use super::cp0::{self, Exception, status};
use super::{Cpu, Done};
use crate::bus::Bus;
use crate::map::Range;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    pub mask: u32,
    pub hi: u64,
    pub lo: [u32; 2],
}

const GLOBAL: u32 = 1;
const VALID: u32 = 2;
const DIRTY: u32 = 4;

impl Entry {
    /// One half's size less one.
    fn half(self) -> u64 {
        u64::from(self.mask | 0x1FFF) >> 1
    }

    fn matches(self, at: u64, asid: u8) -> bool {
        let pair = self.half() << 1 | 1;
        // The region, and the 40 bits below.
        const SEEN: u64 = 0xC000_00FF_FFFF_FFFF;
        (at ^ self.hi) & SEEN & !pair == 0 && (self.lo[0] & self.lo[1] & GLOBAL != 0 || self.hi as u8 == asid)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Tlb {
    pub entries: [Entry; 32],
}

/// What an entry keeps of a mask: each pair of its bits is one, by the upper.
fn kept(mask: u32) -> u32 {
    let upper = mask & 0x0155_4000;
    upper | upper >> 1
}

impl Tlb {
    /// Whether its masks are some that `write_tlb` leaves (a save state's may
    /// come from anyone).
    pub fn is_whole(&self) -> bool {
        self.entries.iter().all(|e| e.mask == kept(e.mask))
    }
}

impl Default for Tlb {
    /// For addresses that do not go through it: nothing is mapped.
    fn default() -> Self {
        let entry = Entry {
            hi: 0x8000_0000,
            ..Default::default()
        };
        Self { entries: [entry; 32] }
    }
}

enum Found {
    At(u32),
    Missing,
    Invalid,
    ReadOnly,
}

impl Cpu {
    fn lookup(&self, at: u64, write: bool) -> Found {
        let asid = self.cp0[cp0::ENTRY_HI] as u8;
        let Some(e) = self.tlb.entries.iter().find(|e| e.matches(at, asid)) else {
            return Found::Missing;
        };
        let half = e.half();
        let lo = e.lo[usize::from(at & (half + 1) != 0)];
        if lo & VALID == 0 {
            return Found::Invalid;
        }
        if write && lo & DIRTY == 0 {
            return Found::ReadOnly;
        }
        Found::At((u64::from(lo >> 6) << 12 & !half | at & half) as u32)
    }

    /// Where an address leads, and whether through the caches.
    pub fn translate(&mut self, at: u64, write: bool, pc: u64, delay: bool) -> Done<(u32, bool)> {
        match self.segment(at) {
            Segment::Direct(p, cached) => Ok((p, cached)),
            Segment::None => {
                let e = if write {
                    Exception::StoreAddress
                } else {
                    Exception::LoadAddress
                };
                Err(self.bad_address(at, e, pc, delay))
            }
            Segment::Mapped => {
                let e = if write { Exception::TlbStore } else { Exception::TlbLoad };
                match self.lookup(at, write) {
                    Found::At(p) => Ok((p, true)),
                    Found::Missing => Err(self.bad_page(at, e, true, pc, delay)),
                    Found::Invalid => Err(self.bad_page(at, e, false, pc, delay)),
                    Found::ReadOnly => Err(self.bad_page(at, Exception::TlbModified, false, pc, delay)),
                }
            }
        }
    }

    /// Without raising anything.
    pub fn physical(&self, _bus: &Bus, at: u64) -> Option<u32> {
        match self.segment(at) {
            Segment::Direct(p, _) => Some(p),
            Segment::None => None,
            Segment::Mapped => match self.lookup(at, false) {
                Found::At(p) => Some(p),
                _ => None,
            },
        }
    }

    fn segment(&self, at: u64) -> Segment {
        let status = self.cp0[cp0::STATUS] as u32;
        let (level, wide) = match status & status::KSU {
            _ if status & (status::EXL | status::ERL) != 0 => (0, status & status::KX != 0),
            0 => (0, status & status::KX != 0),
            0x08 => (1, status & status::SX != 0),
            _ => (2, status & status::UX != 0),
        };
        if !wide {
            if at as i32 as u64 != at {
                return Segment::None;
            }
            return match at as u32 {
                0..0x8000_0000 => Segment::Mapped,
                0x8000_0000..0xA000_0000 if level == 0 => Segment::Direct(at as u32 & 0x1FFF_FFFF, true),
                0xA000_0000..0xC000_0000 if level == 0 => Segment::Direct(at as u32 & 0x1FFF_FFFF, false),
                0xC000_0000..0xE000_0000 if level <= 1 => Segment::Mapped,
                0xE000_0000.. if level == 0 => Segment::Mapped,
                _ => Segment::None,
            };
        }
        match at {
            0..0x0000_0100_0000_0000 => Segment::Mapped,
            0x4000_0000_0000_0000..0x4000_0100_0000_0000 if level <= 1 => Segment::Mapped,
            0x8000_0000_0000_0000..0xC000_0000_0000_0000 if level == 0 => {
                if at & 0x07FF_FFFF_0000_0000 != 0 {
                    return Segment::None;
                }
                Segment::Direct(at as u32 & 0x1FFF_FFFF, at >> 59 & 7 != 2)
            }
            0xC000_0000_0000_0000..0xC000_00FF_8000_0000 if level == 0 => Segment::Mapped,
            0xFFFF_FFFF_8000_0000..0xFFFF_FFFF_A000_0000 if level == 0 => {
                Segment::Direct(at as u32 & 0x1FFF_FFFF, true)
            }
            0xFFFF_FFFF_A000_0000..0xFFFF_FFFF_C000_0000 if level == 0 => {
                Segment::Direct(at as u32 & 0x1FFF_FFFF, false)
            }
            0xFFFF_FFFF_C000_0000..0xFFFF_FFFF_E000_0000 if level <= 1 => Segment::Mapped,
            0xFFFF_FFFF_E000_0000.. if level == 0 => Segment::Mapped,
            _ => Segment::None,
        }
    }

    /// The bus's map follows the TLB (and whose addresses these are).
    pub fn remap(&mut self, bus: &mut Bus) {
        let status = self.cp0[cp0::STATUS] as u32;
        let kernel = status & status::KSU == 0 || status & (status::EXL | status::ERL) != 0;
        if kernel != bus.map.is_kernel() {
            bus.map.set_kernel(kernel);
        }
        let asid = self.cp0[cp0::ENTRY_HI] as u8;
        let mut ranges = [Range::default(); 64];
        for (two, e) in ranges.as_chunks_mut::<2>().0.iter_mut().zip(&self.tlb.entries) {
            // (An entry has no bits 40 to 61, which an address of the upper
            // segments has set.)
            let base = (e.hi & !0xFF) as i32 as u64;
            let fits = e.matches(base, asid);
            // (Unmapped segments do not come from here.)
            if !fits || (0x8000_0000..0xC000_0000).contains(&(base as u32)) {
                continue;
            }
            let count = (e.half() >> 12) as u32 + 1;
            let virt = (base as u32 & !((count << 13) - 1)) >> 12;
            for (odd, range) in two.iter_mut().enumerate() {
                let lo = e.lo[odd];
                // (Masks with gaps could reach past the last page.)
                if lo & VALID != 0 && virt + (odd as u32 + 1) * count <= 1 << 20 {
                    *range = Range {
                        virt: virt + odd as u32 * count,
                        phys: lo >> 6 & 0xFFFFF & !(count - 1),
                        count,
                        writable: lo & DIRTY != 0,
                    };
                }
            }
        }
        bus.map.remap(&ranges);
        bus.remapped = true;
    }

    pub fn write_tlb(&mut self, bus: &mut Bus, index: usize) {
        let mask = self.cp0[cp0::PAGE_MASK] as u32;
        let mask = kept(mask);
        let lo = [cp0::ENTRY_LO0, cp0::ENTRY_LO1].map(|r| self.cp0[r] as u32);
        let global = lo[0] & lo[1] & GLOBAL;
        self.tlb.entries[index & 31] = Entry {
            mask,
            hi: self.cp0[cp0::ENTRY_HI] & !u64::from(mask),
            lo: lo.map(|lo| lo & 0x03FF_FFFE | global),
        };
        self.remap(bus);
    }

    pub fn read_tlb(&mut self, bus: &mut Bus, index: usize) {
        let e = self.tlb.entries[index & 31];
        let asid = self.cp0[cp0::ENTRY_HI] as u8;
        self.cp0[cp0::PAGE_MASK] = e.mask.into();
        self.cp0[cp0::ENTRY_HI] = e.hi;
        self.cp0[cp0::ENTRY_LO0] = e.lo[0].into();
        self.cp0[cp0::ENTRY_LO1] = e.lo[1].into();
        if e.hi as u8 != asid {
            self.remap(bus);
        }
    }

    pub fn probe_tlb(&mut self) {
        let hi = self.cp0[cp0::ENTRY_HI];
        let found = self.tlb.entries.iter().position(|e| e.matches(hi & !0xFF, hi as u8));
        self.cp0[cp0::INDEX] = found.map_or(0x8000_0000, |k| k as u64);
    }
}

enum Segment {
    Direct(u32, bool),
    Mapped,
    None,
}
