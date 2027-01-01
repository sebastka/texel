//! What the processor is connected to, and time: each access is a cycle. The
//! rest of the console is run up to it only when something can be seen of
//! it, or when it has something to say.

use serde::{Deserialize, Serialize};

use crate::Region;
use crate::apu::{Apu, Want};
use crate::bytes::Bytes;
use crate::cart::Cart;
use crate::pads::Pads;
use crate::ppu::Ppu;

/// The picture's time by the processor's.
#[derive(Clone, Copy)]
struct Rates {
    /// Of the crystal, in a cycle and in a dot.
    cycle: u64,
    dot: u64,
    /// Into a cycle: when a register answers, and when interrupts are looked
    /// at.
    access: u64,
    sample: u64,
}

impl Rates {
    fn of(region: Region) -> Self {
        let (cycle, dot, access, sample) = match region {
            Region::Ntsc => (12, 4, 4, 8),
            Region::Pal => (16, 5, 7, 12),
            Region::Dendy => (15, 5, 5, 10),
        };
        Self {
            cycle,
            dot,
            access,
            sample,
        }
    }
}

/// Sprites being copied.
#[derive(Clone, Serialize, Deserialize)]
struct Copy {
    page: u8,
    done: u16,
    halted: bool,
    byte: Option<u8>,
}

/// A byte of sound being fetched.
#[derive(Clone, Serialize, Deserialize)]
struct Fetch {
    want: Want,
    waited: u8,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bus {
    region: Region,
    /// Cycles since the start. The even ones are those copies read in, the
    /// odd ones those they write in.
    pub clock: u64,
    /// Something waits to be looked at then.
    #[serde(skip)]
    next: u64,
    /// The processor has to stand still at its next read.
    pub dma: bool,
    copy: Option<Copy>,
    fetch: Option<Fetch>,
    pub irq: bool,
    /// What was last on the data lines.
    open: u8,
    /// When the picture's memory was last read.
    last_read: u64,
    pub ram: Bytes<0x800>,
    pub ppu: Ppu,
    pub apu: Apu,
    pub cart: Cart,
    pub pads: Pads,
}

impl Bus {
    pub fn new(region: Region, cart: Cart) -> Self {
        Self {
            region,
            clock: 0,
            next: 0,
            dma: false,
            copy: None,
            fetch: None,
            irq: false,
            open: 0,
            last_read: 0,
            ram: Bytes::default(),
            ppu: Ppu::new(region),
            apu: Apu::new(region),
            cart,
            pads: Pads::default(),
        }
    }

    pub fn is_whole(&self, region: Region) -> bool {
        self.region == region
            && self.clock < 1 << 55
            && self.ppu.is_whole(region)
            && self.apu.is_whole(region)
            // (Neither may be far behind, or ahead.)
            && self.ppu.time.abs_diff(self.dots(Rates::of(region).sample)) < 1 << 20
            && self.apu.time() <= self.clock
            && self.apu.time() + (1 << 20) > self.clock
            && self.dma == (self.copy.is_some() || self.fetch.is_some())
            && self.copy.as_ref().is_none_or(|c| c.done < 256)
    }

    /// After a state is loaded, its cartridge being whole already.
    pub fn settle(&mut self) {
        self.ppu.settle();
        self.next = 0;
    }

    /// The reset button.
    pub fn reset(&mut self) {
        self.update();
        (self.copy, self.fetch, self.dma) = (None, None, false);
        self.ppu.reset(&mut self.cart);
        self.apu.reset();
        self.cart.reset();
        self.next = 0;
    }

    fn dots(&self, into: u64) -> u64 {
        let r = Rates::of(self.region);
        (self.clock.saturating_sub(1) * r.cycle + into) / r.dot
    }

    /// The picture up to the access of this cycle.
    fn catch_up(&mut self) {
        let to = self.dots(Rates::of(self.region).access);
        self.ppu.run_to(to, &mut self.cart);
    }

    pub fn nmi(&self) -> bool {
        self.ppu.nmi()
    }

    #[inline]
    pub fn end_cycle(&mut self) {
        if self.clock >= self.next {
            self.update();
        }
    }

    /// Everything up to the end of this cycle, and when to look again.
    pub fn update(&mut self) {
        let r = Rates::of(self.region);
        self.ppu.run_to(self.dots(r.sample), &mut self.cart);
        self.apu.run(self.clock);
        self.cart.run(self.clock);
        self.irq = self.apu.irq(self.clock) || self.cart.irq();
        if let Some(want) = self.apu.want.take() {
            self.fetch = Some(Fetch { want, waited: 0 });
            self.dma = true;
        }
        let dots = self.ppu.next_event(&self.cart);
        let cycle = 1 + (dots * r.dot).saturating_sub(r.sample).div_ceil(r.cycle);
        self.next = cycle
            .min(self.apu.next_event())
            .min(self.cart.next())
            .max(self.clock + 1);
    }

    /// The cartridge's sound up to now.
    pub fn play(&mut self) {
        if self.cart.sounds {
            let apu = &mut self.apu;
            self.cart.play(self.clock, &mut |at, level| apu.add(at, level));
        }
    }

    pub fn end_frame(&mut self) {
        self.update();
        self.play();
        self.apu.end_frame(self.clock);
    }

    /// A code's value, into the memory and nothing else.
    pub fn poke(&mut self, at: u16, v: u8) {
        match at {
            0..0x2000 => self.ram[usize::from(at & 0x7FF)] = v,
            0x6000..0x8000 => self.cart.poke(at, v),
            _ => {}
        }
    }

    #[inline]
    pub fn read(&mut self, at: u16) -> u8 {
        self.clock += 1;
        self.look(at)
    }

    #[inline]
    fn look(&mut self, at: u16) -> u8 {
        let v = match at {
            0..0x2000 => self.ram[usize::from(at & 0x7FF)],
            0x2000..0x4020 => return self.register(at),
            _ => match self.cart.quick(at) {
                Some(v) => v,
                None => {
                    self.catch_up();
                    self.play();
                    self.next = self.clock;
                    self.cart.read(at, self.open, self.clock)
                }
            },
        };
        self.open = v;
        v
    }

    fn register(&mut self, at: u16) -> u8 {
        if at < 0x4000 {
            self.catch_up();
            let again = self.last_read + 1 == self.clock;
            if at & 7 == 7 && !again {
                self.last_read = self.clock;
                self.next = self.clock;
            }
            self.open = self.ppu.read(at & 7, again, &mut self.cart);
            return self.open;
        }
        match at {
            0x4015 => {
                // (Not seen outside of the processor.)
                self.apu.run(self.clock - 1);
                self.next = self.clock;
                return self.apu.read_status() | self.open & 0x20;
            }
            0x4016 | 0x4017 => self.open = self.open & 0xE0 | self.pad(usize::from(at & 1)),
            _ => {}
        }
        self.open
    }

    fn pad(&mut self, i: usize) -> u8 {
        let mut light = false;
        if i == 1
            && let Some(gun) = self.pads.gun
            && let Some((x, y)) = gun.at
        {
            self.catch_up();
            light = self.ppu.sees_light(x, y);
        }
        self.pads.read(i, self.clock, light)
    }

    #[inline]
    pub fn write(&mut self, at: u16, v: u8) {
        self.clock += 1;
        if self.fetch.as_ref().is_some_and(|f| f.want == Want::Nothing) {
            self.fetch = None;
            self.dma = self.copy.is_some();
        }
        self.put(at, v);
    }

    fn put(&mut self, at: u16, v: u8) {
        self.open = v;
        match at {
            0..0x2000 => self.ram[usize::from(at & 0x7FF)] = v,
            0x2000..0x4000 => {
                self.catch_up();
                self.ppu.write(at & 7, v, &mut self.cart);
                self.cart.picture_register(at, v);
                self.next = self.clock;
            }
            0x4014 => {
                self.copy = Some(Copy {
                    page: v,
                    done: 0,
                    halted: false,
                    byte: None,
                });
                self.dma = true;
            }
            0x4016 => self.pads.write(v),
            0x4000..0x4018 => {
                self.apu.run(self.clock);
                self.apu.write(at & 0x1F, v);
                self.next = self.clock;
            }
            0x4018..0x4020 => {}
            _ => {
                if self.cart.quick_put(at, v) {
                    return;
                }
                self.catch_up();
                self.play();
                self.cart.write(at, v, self.clock);
                self.next = self.clock;
            }
        }
    }

    /// A cycle the processor stands still for, at its read of `at`.
    pub fn dma_cycle(&mut self, at: u16) {
        self.clock += 1;
        let reads = self.clock & 1 == 0;
        let mut taken = false;
        if let Some(f) = &mut self.fetch {
            if f.want == Want::Nothing {
                self.fetch = None;
            } else if f.waited == 2 && reads {
                self.fetch = None;
                self.fetch_byte(at);
                taken = true;
            } else {
                f.waited = (f.waited + 1).min(2);
            }
        }
        if !taken {
            taken = self.copy_cycle(reads);
        }
        // (The European processor does not repeat its read.)
        if !taken && self.region != Region::Pal {
            self.look(at);
        }
        self.dma = self.copy.is_some() || self.fetch.is_some();
    }

    fn copy_cycle(&mut self, reads: bool) -> bool {
        let Some(c) = &mut self.copy else { return false };
        if !c.halted {
            c.halted = true;
            return false;
        }
        if reads {
            let from = u16::from(c.page) << 8 | c.done;
            let v = self.look(from);
            if let Some(c) = &mut self.copy {
                c.byte = Some(v);
            }
            return true;
        }
        let Some(v) = c.byte.take() else { return false };
        c.done += 1;
        if c.done == 256 {
            self.copy = None;
        }
        self.put(0x2004, v);
        true
    }

    fn fetch_byte(&mut self, at: u16) {
        self.apu.run(self.clock - 1);
        let from = self.apu.sample_address();
        let v = self.look(from);
        // The registers inside the processor look at five address lines only
        // while it is at one of them.
        if at & 0xFFE0 == 0x4000 && self.region != Region::Pal {
            match from & 0x1F {
                0x15 => _ = self.apu.read_status(),
                i @ (0x16 | 0x17) => _ = self.pad(usize::from(i & 1)),
                _ => {}
            }
        }
        self.apu.run(self.clock);
        self.apu.give_sample(v, self.clock);
        self.next = self.clock;
    }

    /// For tests and tools: memory as it is, without touching anything.
    pub fn peek(&self, at: u16) -> u8 {
        match at {
            0..0x2000 => self.ram[usize::from(at & 0x7FF)],
            0x2000..0x4020 => 0,
            _ => self.cart.maps.get(at).unwrap_or(0),
        }
    }
}
