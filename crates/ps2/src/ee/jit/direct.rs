//! Where compiled code finds memory: for each 4 KiB page of the address
//! space, what to add to an address to get its byte's own address here, for
//! reads and for writes; 0 where the interpreter must do it (not mapped, not
//! writable, not RAM or the scratchpad, or, for writes, a page with compiled
//! code in it). So an access compiles to one table read, a test and the
//! access. Before a write to a page with code goes to the interpreter,
//! compiled code asks `helper`: the write goes on when its line
//! (`Bus::watched`) has none (`codes` says which pages, `lines` which lines,
//! mirroring the bus's).
//!
//! The table follows the TLB (`follow`, before a block runs: no block goes on
//! past an instruction that changes the mapping) and the code compiled
//! (`code`). It is the mapping without Status.ERL: with it set, the
//! interpreter runs everything (some games set and clear it thousands of
//! times a second, for a few instructions each time).

use super::wasm::{Code, op};
use crate::bus::{Bus, RAM_SIZE, SCRATCHPAD, SCRATCHPAD_SIZE};
use crate::ee::cop0::Cop0;

const PAGE: u32 = 4096;
pub(super) const RAM_PAGES: u32 = RAM_SIZE as u32 / PAGE;
/// kseg0 and kseg1, the fixed windows, in pages.
const FIXED: [u32; 2] = [0x8000_0000 / PAGE, 0xA000_0000 / PAGE];

pub struct Direct {
    /// For each page: reads, writes.
    table: Box<[[u32; 2]]>,
    /// The pages from the TLB: theirs, and their physical ones.
    mapped: Vec<(u32, u32)>,
    /// The mapping it was made for (`Cop0::mapping`, without ERL).
    mapping: Option<u32>,
    /// For each page of RAM, its lines with compiled code, a bit each (as
    /// `Bus::watch_code`), then where RAM is: a line set here at least
    /// whenever it is watched (cleared after, `unwatch`).
    lines: Box<[u64]>,
    /// For each page, a bit: writable RAM with compiled code (its write
    /// entry 0, its read entry the one writes would have).
    codes: Box<[u32]>,
}

impl Default for Direct {
    fn default() -> Self {
        Self {
            table: vec![[0; 2]; 1 << 20].into_boxed_slice(),
            mapped: Vec::new(),
            mapping: None,
            lines: vec![0; RAM_PAGES as usize + 1].into_boxed_slice(),
            codes: vec![0; (1 << 20) / 32].into_boxed_slice(),
        }
    }
}

impl Direct {
    pub fn address(&self) -> usize {
        self.table.as_ptr() as usize
    }

    /// Where `lines` is.
    pub fn lines_address(&self) -> usize {
        self.lines.as_ptr() as usize
    }

    /// Where `codes` is.
    pub fn codes_address(&self) -> usize {
        self.codes.as_ptr() as usize
    }

    /// Page `page`'s entry, and its bit in `codes`.
    fn put(&mut self, page: u32, (e, code): ([u32; 2], bool)) {
        self.table[page as usize] = e;
        let (word, bit) = ((page / 32) as usize, 1 << (page % 32));
        if code {
            self.codes[word] |= bit;
        } else {
            self.codes[word] &= !bit;
        }
    }

    /// RAM line `line` has compiled code (`Bus::watch_code`).
    pub fn watch(&mut self, line: u32) {
        self.lines[(line / 64) as usize] |= 1 << (line % 64);
    }

    /// RAM line `line` no longer has (its code written).
    pub fn unwatch(&mut self, line: u32) {
        self.lines[(line / 64) as usize] &= !(1 << (line % 64));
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
        self.lines[RAM_PAGES as usize] = bus.addresses().0 as u64;
        if first {
            for page in 0..RAM_PAGES {
                for base in FIXED {
                    self.put(base + page, entry(bus, base + page, page * PAGE, true));
                }
            }
        }
        for (page, _) in std::mem::take(&mut self.mapped) {
            self.put(page, ([0; 2], false));
        }
        for (page, pa, writable) in cop0.mapped() {
            // The fixed windows come before the TLB.
            if page >> 18 == 2 {
                continue;
            }
            let e = entry(bus, page, pa, writable);
            if e.0[0] != 0 {
                self.put(page, e);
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
            self.put(base + at, entry(bus, base + at, at * PAGE, true));
        }
        if self.mapped.iter().any(|m| m.1 == at * PAGE) {
            for (page, pa, writable) in cop0.mapped() {
                if pa == at * PAGE && page >> 18 != 2 {
                    self.put(page, entry(bus, page, pa, writable));
                }
            }
        }
    }
}

/// Page `page`'s entry, at physical address `pa`; whether it is writable
/// RAM with compiled code.
fn entry(bus: &Bus, page: u32, pa: u32, writable: bool) -> ([u32; 2], bool) {
    let (ram, scratchpad) = bus.addresses();
    let (at, code) = if pa < RAM_SIZE as u32 {
        (ram as u32 + pa, bus.has_code(pa / PAGE))
    } else if (SCRATCHPAD..SCRATCHPAD + SCRATCHPAD_SIZE as u32).contains(&pa) {
        (scratchpad as u32 + (pa - SCRATCHPAD), false)
    } else {
        return ([0; 2], false);
    };
    let add = at.wrapping_sub(page.wrapping_mul(PAGE));
    ([add, if writable && !code { add } else { 0 }], writable && code)
}

/// The helper compiled writes call (`module_helped`, function 0; its type
/// that of blocks, the last three parameters unused): for address VA, in a
/// page with compiled code, what to add to it if its line has none (as the
/// write entry would be), else 0. `codes` and `lines` as `Direct`'s, `direct`
/// its table.
pub fn helper(direct: u32, codes: u32, lines: u32) -> Code {
    const VA: u32 = 0;
    const PAGE_N: u32 = 1;
    const ADD: u32 = 2;
    let ram = lines + 8 * RAM_PAGES;
    let mut c = Code::default();
    // Not in `codes`: 0.
    c.local_get(VA).i32_const(12).op(op::I32_SHR_U).local_tee(PAGE_N);
    c.i32_const(5)
        .op(op::I32_SHR_U)
        .i32_const(2)
        .op(op::I32_SHL)
        .mem(op::I32_LOAD, 2, codes);
    c.local_get(PAGE_N)
        .op(op::I32_SHR_U)
        .i32_const(1)
        .op(op::I32_AND)
        .op(op::I32_EQZ)
        .if_();
    c.i32_const(0).op(op::RETURN).op(op::END);
    // Its line (PAGE_N now its offset in RAM) with code: 0.
    c.local_get(PAGE_N)
        .i32_const(3)
        .op(op::I32_SHL)
        .mem(op::I32_LOAD, 2, direct)
        .local_tee(ADD);
    c.local_get(VA)
        .op(op::I32_ADD)
        .i32_const(0)
        .mem(op::I32_LOAD, 2, ram)
        .op(op::I32_SUB)
        .local_tee(PAGE_N);
    c.i32_const(12)
        .op(op::I32_SHR_U)
        .i32_const(3)
        .op(op::I32_SHL)
        .mem(op::I64_LOAD, 3, lines);
    c.local_get(PAGE_N)
        .i32_const(6)
        .op(op::I32_SHR_U)
        .op(op::I64_EXTEND_I32_U)
        .op(op::I64_SHR_U);
    c.op(op::I32_WRAP_I64).i32_const(1).op(op::I32_AND).if_();
    c.i32_const(0).op(op::RETURN).op(op::END);
    c.local_get(ADD).op(op::END);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ram_at(bus: &Bus) -> u64 {
        bus.addresses().0 as u64
    }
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
                    // Writable RAM with code: in `codes`.
                    let code =
                        matches!(c.translate(va, true), Ok(pa) if pa < RAM_SIZE as u32 && bus.has_code(pa / PAGE));
                    assert_eq!(d.codes[(page / 32) as usize] >> (page % 32) & 1 != 0, code, "{va:#x}");
                }
            }
            c.regs[cop0::STATUS] = status;
        };
        check(&mut d, &mut c, &bus);
        c.regs[cop0::STATUS] = 0;
        check(&mut d, &mut c, &bus);
        assert_eq!(d.lines[RAM_PAGES as usize], ram_at(&bus));
        bus.watch_code(0x12_3440 / 64);
        d.watch(0x12_3440 / 64);
        d.code(&mut c, &bus, 0x123);
        check(&mut d, &mut c, &bus);
        // The line's bit, for compiled writes.
        assert_eq!(d.lines[0x123], 1 << (0x440 / 64));
        bus.write32(0x12_3444, 1);
        assert_eq!(bus.take_written_code(), [0x12_3440 / 64]);
        d.unwatch(0x12_3440 / 64);
        assert_eq!(d.lines[0x123], 0);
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
