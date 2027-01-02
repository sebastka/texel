//! Where the processor's addresses lead when they lead to memory: a table of
//! its 32-bit space by pages of 4 KB, for both the interpreter and compiled
//! code to go by. What it does not have goes the long way (`Cpu::translate`,
//! then `Bus`): devices, pages mapped nowhere, and pages something watches.

/// An entry is what to add to an address in the page for its place in
/// memory; this one, where there is no such place (the others are multiples
/// of 4096).
pub const NONE: u32 = 1;
pub const PAGE: u32 = 4096;
/// Code in a page is told by lines of this.
pub const LINE: u32 = 64;

/// Watched pages: writes go the long way.
pub const CODE: u8 = 1;
/// Reads and writes do: the drawing may not have brought it here yet.
pub const DRAWN: u8 = 2;
/// Writes do: what draws elsewhere has the same there (see `away`).
pub const SHARED: u8 = 4;

/// Pages the TLB maps: the first address's, memory's, and how many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub virt: u32,
    pub phys: u32,
    pub count: u32,
    pub writable: bool,
}

impl Range {
    fn overlaps(&self, o: &Self) -> bool {
        self.virt < o.virt + o.count && o.virt < self.virt + self.count
    }
}

pub struct Map {
    pub read: Box<[u32]>,
    pub write: Box<[u32]>,
    /// Of each page of memory.
    flags: Vec<u8>,
    /// Its lines with code in them.
    lines: Vec<u64>,
    /// What the TLB maps, by its entries' halves: the first that has a page
    /// counts.
    mapped: [Range; 64],
    /// The processor is in kernel mode: it reaches the unmapped segments.
    kernel: bool,
}

impl Map {
    pub fn new(ram: usize) -> Self {
        let mut map = Self {
            read: vec![NONE; 1 << 20].into(),
            write: vec![NONE; 1 << 20].into(),
            flags: vec![0; ram / PAGE as usize],
            lines: vec![0; ram / PAGE as usize],
            mapped: [Range::default(); 64],
            kernel: true,
        };
        map.set_kernel(true);
        map
    }

    #[inline(always)]
    fn plain(table: &[u32], at: u64) -> Option<usize> {
        let low = at as u32;
        let entry = table[low as usize >> 12];
        (entry != NONE && low as i32 as u64 == at).then(|| low.wrapping_add(entry) as usize)
    }

    /// Where in memory, for a read.
    #[inline(always)]
    pub fn plain_read(&self, at: u64) -> Option<usize> {
        Self::plain(&self.read, at)
    }

    #[inline(always)]
    pub fn plain_write(&self, at: u64) -> Option<usize> {
        Self::plain(&self.write, at)
    }

    pub fn is_kernel(&self) -> bool {
        self.kernel
    }

    pub fn set_kernel(&mut self, on: bool) {
        self.kernel = on;
        for page in 0..self.flags.len() as u32 {
            self.direct(page);
        }
    }

    fn entries(&self, virt: u32, phys: u32, writable: bool) -> (u32, u32) {
        let flags = self.flags[phys as usize];
        let to = phys.wrapping_sub(virt) << 12;
        let read = if flags & DRAWN == 0 { to } else { NONE };
        let write = if flags == 0 && writable { to } else { NONE };
        (read, write)
    }

    fn put(&mut self, virt: u32, phys: u32, writable: bool) {
        let (r, w) = self.entries(virt, phys, writable);
        self.read[virt as usize] = r;
        self.write[virt as usize] = w;
    }

    /// The two segments that lead straight to memory.
    fn direct(&mut self, page: u32) {
        for segment in [0x80000, 0xA0000] {
            if self.kernel {
                self.put(segment + page, page, true);
            } else {
                self.read[(segment + page) as usize] = NONE;
                self.write[(segment + page) as usize] = NONE;
            }
        }
    }

    pub fn flags(&self, page: u32) -> u8 {
        self.flags.get(page as usize).copied().unwrap_or(0)
    }

    pub fn lines(&self, page: u32) -> u64 {
        self.lines.get(page as usize).copied().unwrap_or(0)
    }

    pub fn set_lines(&mut self, page: u32, lines: u64) {
        if let Some(l) = self.lines.get_mut(page as usize) {
            *l = lines;
            self.flag(page, CODE, lines != 0);
        }
    }

    pub fn forget_code(&mut self) {
        (0..self.lines.len() as u32).for_each(|page| self.set_lines(page, 0));
    }

    pub fn flag(&mut self, page: u32, flag: u8, on: bool) {
        let Some(f) = self.flags.get_mut(page as usize) else {
            return;
        };
        let new = if on { *f | flag } else { *f & !flag };
        if new == *f {
            return;
        }
        *f = new;
        self.direct(page);
        for r in self.mapped {
            if (r.phys..r.phys + r.count).contains(&page) {
                self.put(r.virt + (page - r.phys), page, r.writable);
            }
        }
    }

    /// The TLB's pages from now on.
    pub fn remap(&mut self, ranges: &[Range; 64]) {
        let was = std::mem::replace(&mut self.mapped, *ranges);
        let changed = (0..64).filter(|k| was[*k] != ranges[*k]);
        // (Games change an entry at a time, whose pages no other has.)
        let alone = |all: &[Range; 64], k: usize| (0..64).all(|o| o == k || !all[o].overlaps(&all[k]));
        if changed.clone().all(|k| alone(&was, k) && alone(ranges, k)) {
            changed.clone().for_each(|k| self.unmap(&was[k]));
            changed.for_each(|k| self.map(&ranges[k]));
            return;
        }
        was.iter().for_each(|r| self.unmap(r));
        ranges.iter().rev().for_each(|r| self.map(r));
    }

    fn unmap(&mut self, r: &Range) {
        let pages = r.virt as usize..(r.virt + r.count) as usize;
        self.read[pages.clone()].fill(NONE);
        self.write[pages].fill(NONE);
    }

    fn map(&mut self, r: &Range) {
        for k in 0..r.count {
            if ((r.phys + k) as usize) < self.flags.len() {
                self.put(r.virt + k, r.phys + k, r.writable);
            }
        }
    }
}
