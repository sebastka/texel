//! The processor's compiled code: which blocks there are, and running them.
//!
//! A block is the instructions from where one starts to a branch and its
//! delay slot. Blocks are found by address and by what they assume of the
//! processor (`Cpu::mode`), and go on in one another where they can, through
//! `Slot`s, until the run's deadline. Memory that holds their instructions
//! is watched: once written to, they are only used again if they are found
//! there as they were.

use super::block::{self, MAX_LEN, Places};
use super::emit::{Code, FuncType, I32, module_of};
use super::{Backend, Helper, Map, Stats};
use crate::bus::Bus;
use crate::cpu::Cpu;
use crate::map::{LINE, NONE, PAGE};

/// Times a block is interpreted before it is compiled.
const HOT: u32 = 2;
/// Blocks in a module.
const BATCH: usize = 64;
/// Compiled in a field, at most, those after needing to be `HOTTER`.
const MANY: u32 = 256;
const HOTTER: u32 = 64;
const PER_FIELD: u32 = 1024;
/// What an address was found to hold, one after the other: overlays come and
/// go.
const VERSIONS: usize = 8;

/// A block compiled code finds without coming back: by its address's bits 2
/// and up.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slot {
    /// Its address, and its mode in the two lowest bits.
    pub key: u32,
    pub func: u32,
    /// Its page's entry in the map then.
    pub entry: u32,
    _pad: u32,
}

const _: () = assert!(size_of::<Slot>() == 16);
pub const SLOTS: usize = 1 << 15;
/// No address ends so with this entry.
const NO_SLOT: Slot = Slot {
    key: 0,
    func: 0,
    entry: NONE,
    _pad: 0,
};

fn slot_of(key: u32) -> usize {
    key as usize >> 2 & (SLOTS - 1)
}

struct Version {
    /// None: its module is not ready.
    func: Option<u32>,
    ticket: u32,
    words: Box<[u32]>,
    /// Where in memory it was last found, and whether that was not written
    /// to since.
    at: u32,
    valid: bool,
}

#[derive(Default)]
struct Block {
    ran: u32,
    versions: Vec<Version>,
    /// Nothing can be compiled there while it starts with this.
    refused: Option<u32>,
}

struct Pending {
    key: u32,
    ticket: u32,
    locals: Vec<(u32, u8)>,
    code: Code,
}

pub struct Jit {
    backend: Box<dyn Backend>,
    slots: Box<[Slot]>,
    blocks: Map<Block>,
    /// The blocks found in each page of memory.
    pages: Vec<Vec<u32>>,
    queue: Vec<Pending>,
    compiling: Map<Vec<(u32, u32)>>,
    tickets: u32,
    this_field: u32,
    /// Compiled code stopped here: a block may start, though nothing landed.
    resume: bool,
    /// What the code made so far goes by.
    places: Places,
    pub stats: Stats,
}

/// What compiled code is made for, of the processor's mode: bit 0,
/// arithmetic as usual; bit 1, 32 registers of 64 bits.
pub fn mode_of(cpu: &Cpu) -> u32 {
    (cpu.mode & cpu.mode >> 2 & 1) | cpu.mode & 2
}

impl Jit {
    pub fn new(backend: Box<dyn Backend>) -> Self {
        Self {
            backend,
            slots: vec![NO_SLOT; SLOTS].into(),
            blocks: Map::default(),
            pages: Vec::new(),
            queue: Vec::new(),
            compiling: Map::default(),
            tickets: 0,
            this_field: 0,
            resume: false,
            places: Places::default(),
            stats: Stats::default(),
        }
    }

    /// All of memory may be another: what is found there again as it was is
    /// used again.
    pub fn look_again(&mut self, bus: &mut Bus) {
        bus.map.forget_code();
        bus.code_written.clear();
        self.slots.fill(NO_SLOT);
        self.pages.iter_mut().for_each(Vec::clear);
        self.blocks
            .values_mut()
            .flat_map(|b| &mut b.versions)
            .for_each(|v| v.valid = false);
        self.resume = false;
    }

    /// Forgets everything: memory is elsewhere.
    fn clear(&mut self, bus: &mut Bus) {
        self.queue.clear();
        // (Their functions are released once ready.)
        self.compiling.clear();
        self.slots.fill(NO_SLOT);
        self.resume = false;
        for (_, block) in self.blocks.drain() {
            for func in block.versions.into_iter().filter_map(|v| v.func) {
                self.backend.release(func);
            }
        }
        self.pages.clear();
        bus.map.forget_code();
        bus.code_written.clear();
    }

    /// As `Cpu::run`.
    pub fn run(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let places = self.places_of(bus);
        if places != self.places {
            self.clear(bus);
            self.places = places;
        }
        self.maintain(bus);
        loop {
            match self.find(cpu, bus) {
                Some(func) => {
                    self.stats.runs += 1;
                    self.backend.call_cpu(func, cpu, bus);
                    self.resume = true;
                }
                None => {
                    self.stats.interpreted += 1;
                    self.resume = false;
                    cpu.step(bus);
                }
            }
            self.maintain(bus);
            if cpu.landed && cpu.now >= cpu.deadline {
                return;
            }
        }
    }

    fn places_of(&self, bus: &Bus) -> Places {
        Places {
            read: bus.map.read.as_ptr() as usize as u32,
            write: bus.map.write.as_ptr() as usize as u32,
            ram: bus.ram.bytes.as_ptr() as usize as u32,
            slots: self.backend.tail_calls().then_some(self.slots.as_ptr() as usize as u32),
            exec: self.backend.helper(Helper::Exec),
        }
    }

    /// At the end of a field: what was compiled in it is sent.
    pub fn end_field(&mut self) {
        self.flush();
        self.this_field = 0;
    }

    fn maintain(&mut self, bus: &mut Bus) {
        bus.remapped = false;
        if !bus.code_written.is_empty() {
            self.written(bus);
        }
    }

    /// The blocks of the pages written to are to be looked at again.
    fn written(&mut self, bus: &mut Bus) {
        for page in std::mem::take(&mut bus.code_written) {
            bus.map.set_lines(page, 0);
            let Some(keys) = self.pages.get_mut(page as usize) else {
                continue;
            };
            for key in std::mem::take(keys) {
                let Some(block) = self.blocks.get_mut(&key) else {
                    continue;
                };
                block.versions.iter_mut().for_each(|v| v.valid = false);
                let slot = &mut self.slots[slot_of(key)];
                if slot.key == key {
                    *slot = NO_SLOT;
                }
            }
        }
    }

    #[inline]
    fn find(&mut self, cpu: &Cpu, bus: &mut Bus) -> Option<u32> {
        let pc = cpu.pc as u32;
        if cpu.delay || pc as i32 as u64 != cpu.pc || pc & 3 != 0 {
            return None;
        }
        let key = pc | mode_of(cpu);
        let entry = bus.map.read[pc as usize >> 12];
        if entry == NONE {
            return None;
        }
        let slot = self.slots[slot_of(key)];
        if slot.key == key && slot.entry == entry {
            return Some(slot.func);
        }
        self.look(key, entry, cpu.landed, bus)
    }

    fn look(&mut self, key: u32, entry: u32, landed: bool, bus: &mut Bus) -> Option<u32> {
        let pc = key & !3;
        let at = pc.wrapping_add(entry);
        let block = self.blocks.entry(key).or_default();
        let found = block.versions.iter_mut().find(|v| {
            v.valid && v.at == at || {
                let word = |k: usize| bus.ram.read32(at as usize + 4 * k);
                v.words.iter().enumerate().all(|(k, w)| word(k) == *w)
            }
        });
        if let Some(v) = found {
            if !v.valid || v.at != at {
                (v.valid, v.at) = (true, at);
                self.stats.revived += 1;
                let len = 4 * v.words.len() as u32;
                let func = v.func;
                self.watch(key, at, len, bus);
                return self.enter(key, entry, func);
            }
            let func = v.func;
            return self.enter(key, entry, func);
        }
        if !landed && !self.resume {
            return None;
        }
        let first = bus.ram.read32(at as usize);
        if block.refused == Some(first) {
            return None;
        }
        block.ran += 1;
        let hot = if self.this_field < MANY { HOT } else { HOTTER };
        if block.ran < hot || self.this_field >= PER_FIELD {
            return None;
        }
        block.ran = 0;
        self.this_field += 1;
        // (A page that is mapped may have any other after it.)
        let most = if pc >> 30 == 2 {
            u32::MAX
        } else {
            (PAGE - pc % PAGE) / 4
        };
        let count = most.min(MAX_LEN as u32 + 2).min((bus.ram.len() as u32 - at) / 4);
        let words: Vec<u32> = (0..count).map(|k| bus.ram.read32((at + 4 * k) as usize)).collect();
        let Some(made) = block::compile(key, &words, &self.places) else {
            block.refused = Some(first);
            return None;
        };
        self.tickets = self.tickets.wrapping_add(1);
        let ticket = self.tickets;
        if block.versions.len() >= VERSIONS
            && let Some(k) = block.versions.iter().position(|v| v.func.is_some())
        {
            self.stats.dropped += 1;
            let old = block.versions.remove(k);
            // (Its page may be mapped back to where the slot knows it.)
            let slot = &mut self.slots[slot_of(key)];
            if slot.key == key && Some(slot.func) == old.func {
                *slot = NO_SLOT;
            }
            old.func.into_iter().for_each(|f| self.backend.release(f));
        }
        block.versions.push(Version {
            func: None,
            ticket,
            words: words[..made.len].into(),
            at,
            valid: true,
        });
        self.queue.push(Pending {
            key,
            ticket,
            locals: made.locals,
            code: made.code,
        });
        self.watch(key, at, 4 * made.len as u32, bus);
        if self.queue.len() >= BATCH {
            self.flush();
        }
        None
    }

    fn enter(&mut self, key: u32, entry: u32, func: Option<u32>) -> Option<u32> {
        let func = func?;
        self.slots[slot_of(key)] = Slot {
            key,
            func,
            entry,
            _pad: 0,
        };
        Some(func)
    }

    fn watch(&mut self, key: u32, at: u32, len: u32, bus: &mut Bus) {
        if self.pages.is_empty() {
            self.pages.resize(bus.ram.len() / PAGE as usize, Vec::new());
        }
        for line in at / LINE..=(at + len - 1) / LINE {
            let (page, line) = (line / (PAGE / LINE), line % (PAGE / LINE));
            bus.map.set_lines(page, bus.map.lines(page) | 1 << line);
        }
        for page in at / PAGE..=(at + len - 1) / PAGE {
            let keys = &mut self.pages[page as usize];
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }

    fn flush(&mut self) {
        self.take_ready();
        if self.queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut self.queue);
        let types = [
            FuncType {
                params: &[I32, I32],
                results: &[I32],
            },
            FuncType {
                params: &[I32, I32, I32, I32, I32],
                results: &[I32],
            },
        ];
        let funcs: Vec<(&[(u32, u8)], &Code)> = queue.iter().map(|p| (&p.locals[..], &p.code)).collect();
        let number = self.backend.submit(&module_of(&types, &funcs, "n64-cpu"), queue.len());
        self.compiling
            .insert(number, queue.iter().map(|p| (p.key, p.ticket)).collect());
    }

    fn take_ready(&mut self) {
        for (number, funcs) in self.backend.ready() {
            let sent = self.compiling.remove(&number).unwrap_or_default();
            let Some(funcs) = funcs else {
                self.stats.failed += sent.len() as u64;
                continue;
            };
            for (k, func) in funcs.into_iter().enumerate() {
                let version = sent.get(k).and_then(|(key, ticket)| {
                    let block = self.blocks.get_mut(key)?;
                    block.versions.iter_mut().find(|v| v.ticket == *ticket)
                });
                match version {
                    Some(v) => {
                        v.func = Some(func);
                        self.stats.compiled += 1;
                    }
                    None => self.backend.release(func),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Options, System};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Compiles nothing: gives numbers, and keeps those given back.
    #[derive(Default)]
    struct Numbers {
        sent: Vec<(u32, usize)>,
        next: u32,
        released: Rc<RefCell<Vec<u32>>>,
    }

    impl Backend for Numbers {
        fn submit(&mut self, _module: &[u8], count: usize) -> u32 {
            self.next += 1;
            self.sent.push((self.next, count));
            self.next
        }

        fn ready(&mut self) -> Vec<(u32, Option<Vec<u32>>)> {
            let sent = std::mem::take(&mut self.sent);
            let funcs = |(n, count): (u32, usize)| (n, Some((0..count as u32).map(|k| 1000 * n + k).collect()));
            sent.into_iter().map(funcs).collect()
        }

        fn call_cpu(&mut self, _func: u32, _cpu: &mut Cpu, _bus: &mut Bus) {}

        fn call_rsp(&mut self, _func: u32, _bus: &mut Bus) {}

        fn release(&mut self, func: u32) {
            self.released.borrow_mut().push(func);
        }

        fn helper(&self, _which: Helper) -> u32 {
            0
        }

        fn tail_calls(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_dropped_version_is_not_found_again() {
        // (A game maps one overlay after another at the same address: what
        // ran there went by when its code was compiled.)
        let mut rom = vec![0u8; 0x10_0000];
        rom[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        let mut s = System::new(&rom, Options::default()).expect("a cartridge");
        let numbers = Numbers::default();
        let released = numbers.released.clone();
        let mut jit = Jit::new(Box::new(numbers));
        const PC: u32 = 0x0F00_0000;
        let place = |n: u32| 0x10_0000 + n * PAGE;
        for n in 0..=VERSIONS as u32 {
            for (k, word) in [0x2401_0000 | n, 0x03E0_0008, 0].into_iter().enumerate() {
                s.bus.ram.write32(place(n) as usize + 4 * k, word);
            }
        }
        let mut look = |jit: &mut Jit, n: u32| jit.look(PC, place(n).wrapping_sub(PC), true, &mut s.bus);
        for n in 0..VERSIONS as u32 {
            (0..HOT).for_each(|_| assert_eq!(look(&mut jit, n), None));
            jit.flush();
            jit.take_ready();
            assert!(look(&mut jit, n).is_some());
        }
        // The first is the one there, and the one to go for one more.
        let first = look(&mut jit, 0).expect("compiled");
        assert_eq!(jit.slots[slot_of(PC)].func, first);
        (0..HOT).for_each(|_| assert_eq!(look(&mut jit, VERSIONS as u32), None));
        assert_eq!(*released.borrow(), [first]);
        assert_ne!(jit.slots[slot_of(PC)].func, first);
    }
}
