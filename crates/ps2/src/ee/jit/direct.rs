//! Where compiled code finds memory: for each 4 KiB page of the address
//! space, what to add to an address to get its byte's own address here, for
//! reads and for writes; 0 where the interpreter must do it (not mapped, not
//! writable, not RAM or the scratchpad, or, for writes, a page with compiled
//! code in it). So an access compiles to one table read, a test and the
//! access.
//!
//! The table follows the TLB (`follow`, before a block runs: no block goes on
//! past an instruction that changes the mapping) and the code compiled
//! (`code`). It is the mapping without Status.ERL: with it set, the
//! interpreter runs everything (some games set and clear it thousands of
//! times a second, for a few instructions each time).

use crate::bus::{Bus, RAM_SIZE, SCRATCHPAD, SCRATCHPAD_SIZE};
use crate::ee::cop0::Cop0;

const PAGE: u32 = 4096;
const RAM_PAGES: u32 = RAM_SIZE as u32 / PAGE;
/// kseg0 and kseg1, the fixed windows, in pages.
const FIXED: [u32; 2] = [0x8000_0000 / PAGE, 0xA000_0000 / PAGE];

pub struct Direct {
    /// For each page: reads, writes.
    table: Box<[[u32; 2]]>,
    /// The pages from the TLB: theirs, and their physical ones.
    mapped: Vec<(u32, u32)>,
    /// The mapping it was made for (`Cop0::mapping`, without ERL).
    mapping: Option<u32>,
}

impl Default for Direct {
    fn default() -> Self {
        Self {
            table: vec![[0; 2]; 1 << 20].into_boxed_slice(),
            mapped: Vec::new(),
            mapping: None,
        }
    }
}

impl Direct {
    pub fn address(&self) -> usize {
        self.table.as_ptr() as usize
    }

    /// Whether it is the table of `mapping`.
    #[inline]
    pub fn follows(&self, mapping: u32) -> bool {
        self.mapping == Some(mapping)
    }

    /// Makes the table for the mapping now.
    pub fn follow(&mut self, cop0: &mut Cop0, bus: &Bus) {
        let mapping = cop0.mapping() & !1;
        if self.follows(mapping) {
            return;
        }
        let first = self.mapping.is_none();
        self.mapping = Some(mapping);
        if first {
            for page in 0..RAM_PAGES {
                for base in FIXED {
                    self.table[(base + page) as usize] = entry(bus, base + page, page * PAGE, true);
                }
            }
        }
        for (page, _) in self.mapped.drain(..) {
            self.table[page as usize] = [0; 2];
        }
        for (page, pa, writable) in cop0.mapped() {
            // The fixed windows come before the TLB.
            if page >> 18 == 2 {
                continue;
            }
            let e = entry(bus, page, pa, writable);
            if e[0] != 0 {
                self.table[page as usize] = e;
                self.mapped.push((page, pa));
            }
        }
    }

    /// Physical page `at` (of RAM) got its first compiled code, or lost its
    /// last: writes to it are the interpreter's, or not.
    pub fn code(&mut self, cop0: &mut Cop0, bus: &Bus, at: u32) {
        if !self.follows(cop0.mapping() & !1) {
            // Made again before a block runs: but not the fixed windows.
            self.mapping = None;
            return;
        }
        for base in FIXED {
            self.table[(base + at) as usize] = entry(bus, base + at, at * PAGE, true);
        }
        if self.mapped.iter().any(|m| m.1 == at * PAGE) {
            for (page, pa, writable) in cop0.mapped() {
                if pa == at * PAGE && page >> 18 != 2 {
                    self.table[page as usize] = entry(bus, page, pa, writable);
                }
            }
        }
    }
}

/// Page `page`'s entry, at physical address `pa`.
fn entry(bus: &Bus, page: u32, pa: u32, writable: bool) -> [u32; 2] {
    let (ram, scratchpad) = bus.addresses();
    let (at, code) = if pa < RAM_SIZE as u32 {
        (ram as u32 + pa, bus.has_code(pa / PAGE))
    } else if (SCRATCHPAD..SCRATCHPAD + SCRATCHPAD_SIZE as u32).contains(&pa) {
        (scratchpad as u32 + (pa - SCRATCHPAD), false)
    } else {
        return [0; 2];
    };
    let add = at.wrapping_sub(page.wrapping_mul(PAGE));
    [add, if writable && !code { add } else { 0 }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ee::cop0::{self, TlbEntry};

    /// Every page's entry is what `translate` says, before and after code
    /// comes and goes and the mapping changes.
    #[test]
    fn as_translated() {
        let mut bus = Bus::new(&[]);
        let mut c = Cop0::new();
        for e in &mut c.tlb {
            e.entry_hi = 0xE000_0000;
        }
        // RAM, twice (the second read-only), the scratchpad, registers.
        c.tlb[0] = TlbEntry {
            page_mask: 0x01FF_E000,
            entry_hi: 0,
            entry_lo0: 7,
            entry_lo1: (0x1000 << 6) | 7,
        };
        c.tlb[1] = TlbEntry {
            page_mask: 0x01FF_E000,
            entry_hi: 0x2000_0000,
            entry_lo0: 3,
            entry_lo1: (0x1000 << 6) | 3,
        };
        c.tlb[2] = TlbEntry {
            page_mask: 0,
            entry_hi: 0x7000_0000,
            entry_lo0: 1 << 31 | 7,
            entry_lo1: 1 << 31 | 7,
        };
        c.tlb[3] = TlbEntry {
            page_mask: 0x0001_E000,
            entry_hi: 0x1000_0000,
            entry_lo0: (0x1_0000 << 6) | 7,
            entry_lo1: 1,
        };
        let mut d = Direct::default();
        let check = |d: &mut Direct, c: &mut Cop0, bus: &Bus| {
            d.follow(c, bus);
            // (With ERL set, it is the table without.)
            let status = c.regs[cop0::STATUS];
            c.regs[cop0::STATUS] = status & !cop0::STATUS_ERL;
            let (ram, scratchpad) = bus.addresses();
            for page in 0..1u32 << 20 {
                let va = page * PAGE;
                for write in [false, true] {
                    let want = match c.translate(va, write) {
                        Ok(pa) if pa < RAM_SIZE as u32 && !(write && bus.has_code(pa / PAGE)) => {
                            (ram as u32).wrapping_add(pa).wrapping_sub(va)
                        }
                        Ok(pa) if (SCRATCHPAD..SCRATCHPAD + 0x4000).contains(&pa) => {
                            (scratchpad as u32).wrapping_add(pa - SCRATCHPAD).wrapping_sub(va)
                        }
                        _ => 0,
                    };
                    assert_eq!(
                        d.table[page as usize][usize::from(write)],
                        want,
                        "{va:#x} {write} {status:#x}"
                    );
                }
            }
            c.regs[cop0::STATUS] = status;
        };
        check(&mut d, &mut c, &bus);
        c.regs[cop0::STATUS] = 0;
        check(&mut d, &mut c, &bus);
        bus.watch_code(0x12_3440 / 64);
        d.code(&mut c, &bus, 0x123);
        check(&mut d, &mut c, &bus);
        bus.write32(0x12_3444, 1);
        assert_eq!(bus.take_written_code(), [0x12_3440 / 64]);
        d.code(&mut c, &bus, 0x123);
        check(&mut d, &mut c, &bus);
        // Code while the table is another mapping's.
        bus.watch_code(0x45_6000 / 64);
        c.tlb[1].entry_lo0 = 7;
        c.tlbwr();
        d.code(&mut c, &bus, 0x456);
        check(&mut d, &mut c, &bus);
    }
}
