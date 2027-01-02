//! The RSP's compiled code: which blocks there are, and running them.
//!
//! Its memory of code is 4 KB, which games load microcodes and parts of
//! them into many times a field. Blocks are kept by address and contents:
//! what comes back is found again.

use super::emit::{Code, FuncType, I32, module_of};
use super::vector;
use super::{Backend, Helper, Map, Stats};
use crate::bus::Bus;

/// Times a block is interpreted before it is compiled.
const HOT: u32 = 2;
const BATCH: usize = 24;
const VERSIONS: usize = 32;
/// Instructions of a block, at most.
const MAX_LEN: usize = 200;

struct Version {
    /// None: its module is not ready.
    func: Option<u32>,
    ticket: u32,
    words: Box<[u32]>,
}

#[derive(Default)]
struct Place {
    ran: u32,
    versions: Vec<Version>,
}

struct Pending {
    pc: u32,
    ticket: u32,
    locals: Vec<(u32, u8)>,
    code: Code,
}

pub struct Jit {
    backend: Box<dyn Backend>,
    /// The function of each instruction's place, for what is there now (0:
    /// none known).
    slots: Box<[u32]>,
    places: Vec<Place>,
    queue: Vec<Pending>,
    compiling: Map<Vec<(u32, u32)>>,
    tickets: u32,
    resume: bool,
    pub stats: Stats,
}

impl Jit {
    pub fn new(backend: Box<dyn Backend>) -> Self {
        Self {
            backend,
            slots: vec![0; 1024].into(),
            places: (0..1024).map(|_| Place::default()).collect(),
            queue: Vec::new(),
            compiling: Map::default(),
            tickets: 0,
            resume: false,
            stats: Stats::default(),
        }
    }

    /// As `Bus::run_rsp`: to `until`, by the RSP's clock.
    pub fn run(&mut self, bus: &mut Bus, until: u64) {
        bus.sp.until = until;
        while bus.sp.now < until || bus.sp.landed == 0 {
            if std::mem::take(&mut bus.sp.changed) {
                self.slots.fill(0);
            }
            match self.find(bus) {
                Some(func) => {
                    self.stats.runs += 1;
                    self.backend.call_rsp(func, bus);
                    self.resume = true;
                }
                None => {
                    self.stats.interpreted += 1;
                    self.resume = false;
                    let act = bus.sp.step();
                    bus.act(act);
                }
            }
            if !bus.sp.is_running() {
                return;
            }
        }
    }

    /// At the end of a field: what was compiled in it is sent.
    pub fn end_field(&mut self) {
        self.flush();
    }

    fn find(&mut self, bus: &Bus) -> Option<u32> {
        let sp = &bus.sp;
        if sp.delay != 0 {
            return None;
        }
        let pc = sp.pc;
        let k = pc as usize >> 2;
        if self.slots[k] != 0 {
            return Some(self.slots[k]);
        }
        let word = |k: usize| sp.word(0x1000 | ((pc as usize + 4 * k) & 0xFFC));
        let place = &mut self.places[k];
        let same = |v: &&Version| v.words.iter().enumerate().all(|(k, w)| word(k) == *w);
        if let Some(v) = place.versions.iter().find(same) {
            let func = v.func?;
            self.slots[k] = func;
            return Some(func);
        }
        if sp.landed == 0 && !self.resume {
            return None;
        }
        place.ran += 1;
        if place.ran < HOT {
            return None;
        }
        place.ran = 0;
        let words: Vec<u32> = (0..MAX_LEN + 2).map(word).collect();
        if vector::is_odd(&words) {
            return None;
        }
        let places = vector::Places {
            slots: self.backend.tail_calls().then_some(self.slots.as_ptr() as usize as u32),
            exec: self.backend.helper(Helper::Rsp),
        };
        let made = vector::compile(pc, &words, MAX_LEN, &places);
        self.tickets = self.tickets.wrapping_add(1);
        let ticket = self.tickets;
        if place.versions.len() >= VERSIONS
            && let Some(k) = place.versions.iter().position(|v| v.func.is_some())
        {
            self.stats.dropped += 1;
            let old = place.versions.remove(k);
            old.func.into_iter().for_each(|f| self.backend.release(f));
        }
        place.versions.push(Version {
            func: None,
            ticket,
            words: words[..made.len].into(),
        });
        self.queue.push(Pending {
            pc,
            ticket,
            locals: made.locals,
            code: made.code,
        });
        if self.queue.len() >= BATCH {
            self.flush();
        }
        None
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
                params: &[I32, I32, I32, I32],
                results: &[I32],
            },
        ];
        let funcs: Vec<(&[(u32, u8)], &Code)> = queue.iter().map(|p| (&p.locals[..], &p.code)).collect();
        let number = self.backend.submit(&module_of(&types, &funcs, "n64-rsp"), queue.len());
        self.compiling
            .insert(number, queue.iter().map(|p| (p.pc, p.ticket)).collect());
    }

    fn take_ready(&mut self) {
        for (number, funcs) in self.backend.ready() {
            let sent = self.compiling.remove(&number).unwrap_or_default();
            let Some(funcs) = funcs else {
                self.stats.failed += sent.len() as u64;
                continue;
            };
            for (k, func) in funcs.into_iter().enumerate() {
                let version = sent.get(k).and_then(|(pc, ticket)| {
                    let place = &mut self.places[*pc as usize >> 2];
                    place.versions.iter_mut().find(|v| v.ticket == *ticket)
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
