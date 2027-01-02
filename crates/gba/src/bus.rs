//! What the processor sees: memory, the registers, and the time each access
//! takes, during which everything else goes on.

use serde::{Deserialize, Serialize};

use crate::apu::Apu;
use crate::cart::Cart;
use crate::dma::{Dma, start};
use crate::eye::Eye;
use crate::memory::Memory;
use crate::player::Player;
use crate::ppu::{HBLANK, LINE, LINES, Ppu};
use crate::sio::{Change, Sio};
use crate::timer::Timer;
use crate::wireless::{self, Adapter};

const NEVER: u64 = u64::MAX;
/// The register at 4000800h as the console's start leaves it.
const MEMORY_CONTROL: u32 = 0x0D00_0020;

/// What comes at a time of its own, in the order of those that come together.
#[derive(Clone, Copy)]
enum Event {
    /// The next part of a line.
    Picture,
    Timer0,
    Timer1,
    Timer2,
    Timer3,
    Serial,
    /// A copy that was asked for is ready to start.
    Dma,
    /// The processor is told of a change of its interrupts.
    Interrupts,
}

const EVENTS: usize = 8;

/// Added to where the last instruction came from: a copy used the bus since.
/// (Some games wait in a loop for what one leaves there.)
const COPIED: u32 = 1;

/// Among the copies that are ready: the processor was held up between two of
/// its accesses.
const HELD: u8 = 0x80;

pub mod interrupt {
    pub const VBLANK: u16 = 1;
    pub const HBLANK: u16 = 1 << 1;
    pub const LINE: u16 = 1 << 2;
    pub const TIMER: u16 = 1 << 3;
    pub const SERIAL: u16 = 1 << 7;
    pub const DMA: u16 = 1 << 8;
    pub const KEYS: u16 = 1 << 12;
    pub const CARTRIDGE: u16 = 1 << 13;
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Interrupts {
    enabled: u16,
    waiting: u16,
    master: bool,
    /// Those that come now, and when they can be seen in IF.
    raised: u16,
    raised_at: u64,
    /// What the processor sees of them, and what it will, with when: a little
    /// after IE, IF and IME.
    pub line: bool,
    soon: [Option<(u64, bool)>; 2],
    /// It was told to wait for one.
    pub halted: bool,
    /// (To wait for a key, a cartridge or the cable, all else off.)
    pub stopped: bool,
}

/// The cartridge's ROM read ahead of the processor, while it does not use
/// the cartridge's wires.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Prefetch {
    on: bool,
    /// The address the processor should ask for next.
    head: u32,
    /// Halves there are from `head` on.
    count: u32,
    /// When the one after them comes.
    next: u64,
}

/// Between two of the processor's accesses.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Moment {
    /// A copy used the bus: the processor's next access to the cartridge does
    /// not go on from its last.
    pub cut: bool,
    /// An interrupt there is at this time came too late for the instruction
    /// that starts.
    pub late: u64,
    /// When the processor last saw that there is one.
    irq_since: u64,
    /// The cartridge was read ahead of the processor since it went on
    /// elsewhere, rather than only for it.
    ahead: bool,
    /// Where the cartridge is for a copy, and whether it has to be told anew.
    counter: u32,
    anew: bool,
    /// An interrupt that comes after the one that is about to, and when.
    then: Option<(u16, u64)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bus {
    /// Cycles since the console was turned on.
    pub now: u64,
    /// When the next event comes, and each.
    next: u64,
    events: [u64; EVENTS],
    /// The next two instructions, as they were fetched, and where the last
    /// came from: what an address without anything gives.
    pub pipe: [u32; 2],
    fetched: u32,
    /// Instructions of 32 bits are fetched.
    words: bool,
    /// Cycles of an access by what is there (the address' highest digit):
    /// 16 and 32 bits, alone or after the one before.
    waits: [[u8; 16]; 4],
    prefetch: Prefetch,
    large: Memory<0x4_0000>,
    small: Memory<0x8000>,
    pub ppu: Ppu,
    pub apu: Apu,
    pub sio: Sio,
    pub cart: Cart,
    timers: [Timer; 4],
    dma: Dma,
    pub irq: Interrupts,
    /// DISPSTAT.
    status: u16,
    /// The line has been drawn.
    hblank: bool,
    keys: u16,
    keycnt: u16,
    waitcnt: u16,
    control: u32,
    pub posted: u8,
    /// What the BIOS last gave to the processor: all others can read of it.
    bios_latch: u32,
    /// A picture ended.
    pub done: bool,
    #[serde(skip)]
    pub bios: std::sync::Arc<[u8]>,
    /// Events run, and accesses that change or read more than memory: for
    /// `Cpu::waits` to tell that there were none.
    #[serde(skip)]
    pub events_run: u64,
    #[serde(skip)]
    pub effects: u64,
    /// The serial port was written to: for `link` to look.
    #[serde(skip)]
    pub cable: bool,
    /// (In save states apart: see `Extra`.)
    #[serde(skip)]
    pub player: Player,
    /// Plugged into the port, rather than a cable. (As the player's.)
    #[serde(skip)]
    pub adapter: Option<Adapter>,
    /// (As the player's.)
    #[serde(skip)]
    pub moment: Moment,
}

impl Bus {
    pub fn new(cart: Cart, bios: std::sync::Arc<[u8]>) -> Self {
        let mut bus = Self {
            now: 0,
            next: 0,
            events: [NEVER; EVENTS],
            pipe: [0; 2],
            fetched: 0,
            words: true,
            waits: [[1; 16]; 4],
            prefetch: Prefetch::default(),
            large: Memory::default(),
            small: Memory::default(),
            ppu: Ppu::new(),
            apu: Apu::new(),
            sio: Sio::default(),
            cart,
            timers: Default::default(),
            dma: Dma {
                asked: [NEVER; 4],
                ..Dma::default()
            },
            irq: Interrupts::default(),
            status: 0,
            hblank: false,
            keys: 0x3FF,
            keycnt: 0,
            waitcnt: 0,
            control: MEMORY_CONTROL,
            posted: 0,
            bios_latch: 0,
            done: false,
            bios,
            events_run: 0,
            effects: 0,
            cable: false,
            player: Player::default(),
            adapter: None,
            moment: Moment::default(),
        };
        bus.set_waits();
        bus.at(Event::Picture, HBLANK);
        bus
    }

    /// As the console's start leaves it, in the middle of a picture.
    pub fn after_boot(&mut self) {
        self.ppu.after_boot();
        self.apu.after_boot();
        self.sio.after_boot();
        self.posted = 1;
        self.bios_latch = 0xE129_F000;
        // (As measured: cycles into line 126, and the timers' divider.)
        self.now = 4096 + 9;
        let line = self.now - 828;
        self.ppu.start_line(126, line);
        self.at(Event::Picture, line + HBLANK);
    }

    /// The parts of a save state fit together.
    pub fn is_whole(&self) -> bool {
        self.now < 1 << 62
            && self.next >= self.now
            && self.next == self.events.iter().copied().fold(NEVER, u64::min)
            && self.events[Event::Picture as usize] <= self.now + LINE
            && self.ppu.is_whole(self.now)
            && self.now - self.ppu.started <= 2 * LINE
            && self.apu.is_whole(self.now)
            && self.dma.is_whole()
            && self.sio.is_whole()
            && self.irq.raised_at <= self.now + 8
            && self.prefetch.count <= 8
            && self.prefetch.next <= self.now + 64
            && self.waits.as_flattened().iter().all(|w| (1..=32).contains(w))
    }

    // Time.

    fn at(&mut self, event: Event, when: u64) {
        self.events[event as usize] = when;
        self.next = self.events.iter().copied().fold(NEVER, u64::min);
    }

    #[inline(always)]
    fn pass(&mut self, cycles: u32) {
        self.now += u64::from(cycles);
        if self.now >= self.next {
            self.run_events();
        }
    }

    /// The processor works without the bus: copies go on beside it.
    #[inline(always)]
    pub fn idle(&mut self, cycles: u32) {
        let end = self.now + u64::from(cycles);
        if end < self.next && self.dma.ready == 0 {
            self.now = end;
        } else {
            self.idle_until(end);
        }
    }

    #[inline(never)]
    fn idle_until(&mut self, end: u64) {
        loop {
            if self.gives_way() {
                self.dma.ready &= !HELD;
                if self.dma.ready != 0 {
                    self.run_copies();
                }
                // (As in `copies_first`, before the next access.)
                if self.now > end && self.moment.irq_since > end {
                    self.moment.late = self.now;
                    if self.moment.irq_since > end + 1 {
                        self.dma.ready |= HELD;
                    }
                }
            }
            if self.now >= end {
                return;
            }
            self.now = end.min(self.next.max(self.now + 1));
            if self.now >= self.next {
                self.run_events();
            }
        }
    }

    pub fn until_event(&self) -> u64 {
        self.next.saturating_sub(self.now)
    }

    /// Lets time go by in which nothing happens.
    pub fn skip(&mut self, cycles: u64) {
        self.now += cycles;
        if self.prefetch.next != 0 {
            self.prefetch.next += cycles;
        }
    }

    /// The processor waits for an interrupt: to the next event, or `limit`
    /// cycles at most.
    pub fn wait(&mut self, limit: u64) {
        self.now = self.now.max(self.next.min(self.now.saturating_add(limit)));
        self.run_events();
        self.dma.ready &= !HELD;
        if self.dma.ready != 0 {
            self.run_copies();
        }
    }

    #[inline(never)]
    fn run_events(&mut self) {
        self.events_run += 1;
        while self.next <= self.now {
            let at = self.next;
            let Some(which) = self.events.iter().position(|e| *e == at) else {
                return;
            };
            self.events[which] = NEVER;
            self.next = self.events.iter().copied().fold(NEVER, u64::min);
            match which {
                0 => self.picture(at),
                1..=4 => self.timer_ends(which - 1, at),
                5 => {
                    if self.hears_player() && self.sio.awaits() {
                        self.player.hears(self.sio.word(), at);
                    }
                    let sent = self.sio.sends_word();
                    if self.sio.finish() {
                        self.interrupt(interrupt::SERIAL, at);
                    }
                    if let (Some(a), Some(word)) = (&mut self.adapter, sent) {
                        // (Answered with the others': see `link`.)
                        self.cable |= a.hears(word);
                        self.follow_adapter();
                    }
                }
                6 => {
                    for n in 0..4 {
                        if self.dma.asked[n] <= at {
                            self.dma.asked[n] = NEVER;
                            if self.dma.channels[n].is_on() {
                                self.dma.ready |= 1 << n;
                            }
                        }
                    }
                    self.at(Event::Dma, self.dma.asked.iter().copied().fold(NEVER, u64::min));
                }
                _ => self.interrupts(at),
            }
        }
    }

    // Interrupts.

    /// What `which` stands for happened.
    pub fn interrupt(&mut self, which: u16, at: u64) {
        let (mut which, mut seen) = (which, at + 1);
        // (Each at its own time: a wait would end too soon.)
        if self.irq.raised != 0 && seen < self.irq.raised_at {
            std::mem::swap(&mut which, &mut self.irq.raised);
            std::mem::swap(&mut seen, &mut self.irq.raised_at);
        }
        if self.irq.raised == 0 || self.irq.raised_at == seen {
            self.irq.raised |= which;
            self.irq.raised_at = seen;
        } else if let Some((more, when)) = &mut self.moment.then {
            *more |= which;
            *when = seen.min(*when);
        } else {
            self.moment.then = Some((which, seen));
        }
        self.plan_interrupts();
    }

    fn raise(&mut self) {
        self.irq.waiting |= std::mem::take(&mut self.irq.raised);
        self.tell(self.irq.raised_at);
        if let Some((which, at)) = self.moment.then.take() {
            self.irq.raised = which;
            self.irq.raised_at = at;
            self.plan_interrupts();
        }
    }

    /// Something of the interrupts changed at `at`: the processor sees it two
    /// cycles later.
    fn tell(&mut self, at: u64) {
        let line = self.irq.master && self.irq.enabled & self.irq.waiting != 0;
        // (What takes it back does so a cycle after it is written.)
        let at = at + u64::from(!line);
        match self.irq.soon {
            [None, _] if line != self.irq.line => self.irq.soon[0] = Some((at + 2, line)),
            [Some((_, next)), None] if line != next => self.irq.soon[1] = Some((at + 2, line)),
            [Some(_), Some(_)] => self.irq.soon[1] = Some((at + 2, line)),
            _ => {}
        }
        self.plan_interrupts();
    }

    fn plan_interrupts(&mut self) {
        let raised = if self.irq.raised != 0 {
            self.irq.raised_at
        } else {
            NEVER
        };
        let soon = self.irq.soon[0].map_or(NEVER, |(at, _)| at);
        self.at(Event::Interrupts, raised.min(soon));
    }

    fn interrupts(&mut self, at: u64) {
        if let [Some((when, line)), next] = self.irq.soon
            && when <= at
        {
            if line && !self.irq.line {
                self.moment.irq_since = when;
            }
            self.irq.line = line;
            self.irq.soon = [next, None];
        }
        if self.irq.raised != 0 && self.irq.raised_at <= at {
            self.raise();
        }
        self.plan_interrupts();
    }

    /// Whether one came that ends a wait.
    pub fn wakes(&self) -> bool {
        let all = self.irq.enabled & self.irq.waiting;
        // (Stopped, only what does not need the clock.)
        let all = if self.irq.stopped { all & 0x3080 } else { all };
        all != 0
    }

    /// It did: the processor goes on two cycles later (one for the
    /// picture's), with what it has next, unless it knew of the interrupt
    /// already.
    pub fn wake(&mut self) {
        let seen = self.irq.line;
        let picture = self.irq.enabled & self.irq.waiting & 7 != 0;
        self.idle(if picture { 1 } else { 2 });
        if !seen {
            self.moment.late = self.now;
        }
    }

    /// The keys held: bits as KEYINPUT has them, 1 for pressed.
    pub fn press(&mut self, keys: u16) {
        self.keys = !keys & 0x3FF;
        self.effects += 1;
        self.check_keys();
    }

    /// As `press` takes them.
    pub fn held(&self) -> u16 {
        !self.keys & 0x3FF
    }

    fn check_keys(&mut self) {
        if self.keycnt & 0x4000 == 0 {
            return;
        }
        let (chosen, held) = (self.keycnt & 0x3FF, !self.keys & 0x3FF);
        let met = if self.keycnt & 0x8000 != 0 {
            chosen & held == chosen
        } else {
            chosen & held != 0
        };
        if met {
            self.interrupt(interrupt::KEYS, self.now);
        }
    }

    // The picture's time.

    fn picture(&mut self, at: u64) {
        if !self.hblank {
            self.hblank = true;
            self.ppu.end_line();
            if self.status & 0x10 != 0 {
                self.interrupt(interrupt::HBLANK, at + 4);
            }
            if self.ppu.line < 160 {
                self.ask_copies(start::HBLANK, at + 1);
            }
            self.at(Event::Picture, self.ppu.started + LINE);
            return;
        }
        self.hblank = false;
        let line = (self.ppu.line + 1) % LINES;
        self.ppu.start_line(line, at);
        self.at(Event::Picture, at + HBLANK);
        if self.cart.eye.as_mut().is_some_and(Eye::tick) {
            self.interrupt(interrupt::CARTRIDGE, at);
        }
        match line {
            160 => {
                self.done = true;
                if self.status & 8 != 0 {
                    self.interrupt(interrupt::VBLANK, at + 3);
                }
                self.ask_copies(start::VBLANK, at + 3);
            }
            162 if self.dma.channels[3].starts() == start::SPECIAL => {
                self.dma.channels[3].control &= 0x7FFF;
            }
            // (Lines of video are copied a little further down.)
            2..162 if self.dma.channels[3].starts() == start::SPECIAL => self.ask_copy(3, at + 3),
            _ => {}
        }
        if self.is_line_chosen() && self.status & 0x20 != 0 {
            self.interrupt(interrupt::LINE, at + 4);
        }
    }

    fn is_line_chosen(&self) -> bool {
        self.ppu.line == u32::from(self.status >> 8)
    }

    fn read_status(&self) -> u16 {
        self.status & 0xFF38
            | u16::from((160..227).contains(&self.ppu.line))
            | u16::from(self.hblank) << 1
            | u16::from(self.is_line_chosen()) << 2
    }

    // Timers.

    /// Timer `n`'s next end comes as an event if anything depends on it.
    fn plan_timer(&mut self, n: usize) {
        let needed = self.timers[n].interrupts()
            || self.timers.get(n + 1).is_some_and(|t| t.is_on() && t.follows())
            || self.apu.follows(n);
        let when = if needed { self.timers[n].ends() } else { None };
        self.at(
            [Event::Timer0, Event::Timer1, Event::Timer2, Event::Timer3][n],
            when.unwrap_or(NEVER),
        );
    }

    fn timer_ends(&mut self, n: usize, at: u64) {
        self.timers[n].start(at);
        self.timer_ended(n, at);
        self.plan_timer(n);
    }

    fn timer_ended(&mut self, n: usize, at: u64) {
        if self.timers[n].interrupts() {
            self.interrupt(interrupt::TIMER << n, at);
        }
        if n < 2 {
            let wants = self.apu.timer(n, at);
            for i in 0..2 {
                if wants >> i & 1 != 0 {
                    self.feed(i, at);
                }
            }
        }
        if let Some(next) = self.timers.get_mut(n + 1)
            && next.is_on()
            && next.follows()
            && next.step()
        {
            self.timer_ended(n + 1, at);
        }
    }

    /// Takes the time until `to` into account before the timers change.
    fn settle_timers(&mut self, to: u64) {
        for n in 0..4 {
            // (What ends just before the change still does as it was.)
            let event = [Event::Timer0, Event::Timer1, Event::Timer2, Event::Timer3][n] as usize;
            while self.events[event] <= to {
                self.timer_ends(n, self.events[event]);
            }
            self.timers[n].settle(to);
        }
    }

    fn write_timer(&mut self, reg: u32, v: u16, mask: u16) {
        let n = (reg >> 2 & 3) as usize;
        // What is written counts from the next cycle.
        self.settle_timers(self.now + 1);
        if reg & 2 == 0 {
            let t = &mut self.timers[n];
            t.reload = t.reload & !mask | v & mask;
        } else if mask & 0xFF != 0 {
            let was = self.timers[n].is_on();
            let last = !was && self.timers[n].count(self.now) == 0xFFFF;
            self.timers[n].control = v as u8 & if n == 0 { 0xC3 } else { 0xC7 };
            if !was && self.timers[n].is_on() {
                // It takes a moment to start.
                self.timers[n].start(self.now + 2);
                // (Before it takes what to start from, it counts once.)
                if last && v & 7 == 0 {
                    self.timer_ended(n, self.now + 1);
                }
            }
        }
        for n in 0..4 {
            self.plan_timer(n);
        }
    }

    // Copies.

    fn ask_copy(&mut self, n: usize, at: u64) {
        if !self.dma.channels[n].is_on() {
            return;
        }
        let when = at + 2;
        self.dma.asked[n] = self.dma.asked[n].min(when);
        self.at(Event::Dma, self.events[Event::Dma as usize].min(when));
    }

    fn ask_copies(&mut self, when: u16, at: u64) {
        for n in 0..4 {
            if self.dma.channels[n].starts() == when {
                self.ask_copy(n, at);
            }
        }
    }

    /// One of the sound's two channels wants more.
    fn feed(&mut self, i: usize, at: u64) {
        for n in 1..3 {
            let c = &self.dma.channels[n];
            if c.is_on() && c.sound && c.target & 0x07FF_FFFC == 0x0400_00A0 + 4 * i as u32 {
                self.ask_copy(n, at);
            }
        }
    }

    fn write_dma(&mut self, reg: u32, v: u16, mask: u16) {
        let reg = reg - 0xB0;
        let n = (reg / 12) as usize;
        let c = &mut self.dma.channels[n];
        let low = |old: u32| old & !u32::from(mask) | u32::from(v & mask);
        let high = |old: u32| old & !(u32::from(mask) << 16) | u32::from(v & mask) << 16;
        match reg % 12 {
            0 => c.source = low(c.source),
            2 => c.source = high(c.source),
            4 => c.target = low(c.target),
            6 => c.target = high(c.target),
            8 => c.length = c.length & !mask | v & mask,
            _ => {
                let was = c.is_on();
                let bits = if n == 3 { 0xFFE0 } else { 0xF7E0 };
                c.control = c.control & !mask | v & mask & bits;
                if !c.is_on() {
                    self.dma.ready &= !(1 << n);
                    self.dma.asked[n] = NEVER;
                    return;
                }
                if was {
                    c.sound &= c.starts() == start::SPECIAL;
                    return;
                }
                c.take(n);
                if n == 3 && self.cart.is_eeprom(c.to) {
                    self.cart.backup.length(c.left);
                }
                if c.starts() == start::AT_ONCE {
                    self.ask_copy(n, self.now);
                }
            }
        }
    }

    /// Some copies are ready, and the bus is the processor's.
    #[inline(always)]
    fn gives_way(&self) -> bool {
        self.dma.ready != 0 && !self.dma.busy
    }

    /// Runs the copies that are ready, and then the processor's access.
    #[inline(never)]
    fn copies_first<T>(&mut self, access: impl FnOnce(&mut Self) -> T) -> T {
        let (from, held) = (self.now, self.dma.ready & HELD != 0);
        self.dma.ready &= !HELD;
        if self.dma.ready != 0 {
            self.run_copies();
        }
        let v = access(self);
        // An interrupt takes two of the processor's cycles to reach it, and
        // it had none while it was held up: this was the first.
        if held || self.moment.irq_since > from + 1 {
            self.moment.late = self.now;
        }
        v
    }

    #[inline(never)]
    fn run_copies(&mut self) {
        self.dma.busy = true;
        self.effects += 1;
        while self.dma.ready != 0 {
            self.pass(1);
            for c in &mut self.dma.channels {
                c.first = true;
            }
            while self.dma.ready != 0 {
                let n = self.dma.ready.trailing_zeros() as usize;
                self.copy(n);
            }
            self.pass(1);
        }
        self.dma.busy = false;
        self.fetched |= COPIED;
        self.moment.cut = true;
    }

    /// Copies by channel `n` until it is done, or one before it is ready.
    fn copy(&mut self, n: usize) {
        loop {
            let c = &mut self.dma.channels[n];
            let (from, to, words) = (c.from, c.to, c.words());
            let follows = !std::mem::replace(&mut c.first, false);
            // (Nothing is read of the BIOS, nor below: what was last.)
            let reads = from >= 0x0200_0000;
            // (The cartridge counts by itself, up, from where it starts anew:
            // that is what comes, wherever the channel goes.)
            let counted = (0x0800_0000..0x0E00_0000).contains(&from);
            let follows = follows && !(counted && self.moment.anew);
            let source = if counted && follows { self.moment.counter } else { from };
            let size = if words { 4 } else { 2 };
            self.moment.counter = source.wrapping_add(size);
            self.moment.anew = !counted || from.wrapping_add(size) & 0x1_FFFF == 0;
            // The second of two accesses to the cartridge goes on from the
            // first.
            let after = follows || from >> 24 >= 8 && to >> 24 >= 8;
            if words {
                if reads {
                    let v = self.read32(source, follows);
                    self.dma.channels[n].latch = v;
                } else {
                    self.pass(1);
                }
                let v = self.dma.channels[n].latch;
                self.write32(to, v, after);
                self.dma.latch = v;
            } else {
                if reads {
                    let v = self.read16(source, follows);
                    self.dma.channels[n].latch = v | v << 16;
                } else {
                    self.pass(1);
                }
                let v = self.dma.channels[n].latch >> (8 * (to & 2));
                self.write16(to, v as u16, after);
                self.dma.latch = v & 0xFFFF | v << 16;
            }
            let c = &mut self.dma.channels[n];
            // (It may have turned itself off.)
            if c.left > 0 {
                c.advance();
            }
            if c.left == 0 {
                break;
            }
            if self.dma.ready.trailing_zeros() != n as u32 {
                c.first = true;
                return;
            }
        }
        self.dma.ready &= !(1 << n);
        let c = &mut self.dma.channels[n];
        if c.repeats() && c.starts() != start::AT_ONCE && c.is_on() {
            c.renew(n);
        } else {
            c.control &= 0x7FFF;
        }
        if c.control & 0x4000 != 0 {
            self.interrupt(interrupt::DMA << n, self.now);
        }
    }

    // The cartridge's time.

    fn set_waits(&mut self) {
        let w = u32::from(self.waitcnt);
        let first = [4, 3, 2, 8];
        let sram = first[w as usize & 3];
        let roms = [
            (first[w as usize >> 2 & 3], if w & 0x10 != 0 { 1 } else { 2 }),
            (first[w as usize >> 5 & 3], if w & 0x80 != 0 { 1 } else { 4 }),
            (first[w as usize >> 8 & 3], if w & 0x400 != 0 { 1 } else { 8 }),
        ];
        let large = 15 - (self.control >> 24 & 15) as u8;
        for (i, waits) in self.waits.iter_mut().enumerate() {
            let (long, follows) = (i & 1 != 0, i & 2 != 0);
            *waits = [1; 16];
            waits[2] = if long { 2 * (1 + large) } else { 1 + large };
            if long {
                // (16 bits at a time.)
                (waits[5], waits[6]) = (2, 2);
            }
            for (k, (first, next)) in roms.iter().enumerate() {
                let one = 1 + if follows { *next } else { *first };
                let all = if long { one + 1 + next } else { one };
                (waits[8 + 2 * k], waits[9 + 2 * k]) = (all, all);
            }
            (waits[14], waits[15]) = (1 + sram, 1 + sram);
        }
    }

    #[inline(always)]
    fn cycles(&self, at: u32, long: bool, follows: bool) -> u32 {
        u32::from(self.waits[usize::from(follows) << 1 | usize::from(long)][at as usize >> 24 & 15])
    }

    /// Another use of the cartridge's wires: reading ahead stops. What was on
    /// its way has to come first if it almost did.
    #[inline(always)]
    fn stop_prefetch(&mut self) {
        if self.prefetch.on {
            self.advance_prefetch();
            if self.prefetch.next == self.now + 1 {
                self.pass(1);
            }
            self.prefetch.on = false;
        }
    }

    /// What was read ahead until now. With eight there it stops until all are
    /// used: `next` is 0 then.
    #[inline(always)]
    fn advance_prefetch(&mut self) {
        if self.prefetch.next > self.now || self.prefetch.next == 0 {
            return;
        }
        let one = u64::from(self.cycles(self.prefetch.head, false, true));
        while self.prefetch.next <= self.now {
            if self.prefetch.head.wrapping_add(2 * self.prefetch.count) & 0x1_FFFF == 0 {
                // Nor does it go on past 128 KiB by itself: it keeps asking.
                self.prefetch.next = self.now + one - (self.now - self.prefetch.next) % one;
                return;
            }
            self.prefetch.count = (self.prefetch.count + 1).min(8);
            self.prefetch.next += one;
            if self.prefetch.count == 8 {
                self.prefetch.next = 0;
                return;
            }
        }
    }

    /// Before the processor goes on elsewhere. If that is what would be read
    /// next, it still starts anew if that has not begun to come.
    #[inline(always)]
    pub fn leave(&mut self) {
        if self.prefetch.on {
            self.advance_prefetch();
            let one = u64::from(self.cycles(self.prefetch.head, false, true));
            self.prefetch.on = self.moment.ahead || self.prefetch.next != self.now + one;
        }
    }

    /// For `Cpu::waits`: all that tells what it will do.
    pub fn prefetch_state(&mut self) -> (u32, u32, u64) {
        if !self.prefetch.on {
            return (0, 0, 0);
        }
        self.advance_prefetch();
        let wait = self.prefetch.next.saturating_sub(self.now);
        (self.prefetch.head, self.prefetch.count, wait)
    }

    /// The time an instruction in the cartridge takes to come.
    #[inline(always)]
    fn fetch_rom(&mut self, at: u32, long: bool, follows: bool) {
        let halves = 1 + u32::from(long);
        if self.prefetch.on && self.prefetch.head == at {
            self.advance_prefetch();
            let one = u64::from(self.cycles(at, false, true));
            self.moment.ahead |= self.prefetch.next != self.now + one;
            if self.prefetch.count >= halves {
                self.prefetch.count -= halves;
                self.prefetch.head = at.wrapping_add(2 * halves);
                self.pass(1);
                return;
            }
            if self.prefetch.next != 0 && at & 0x1_FFFF != 0 {
                // The rest as it comes.
                let missing = halves - self.prefetch.count;
                let end = self.prefetch.next + u64::from(missing - 1) * one;
                self.prefetch.count = 0;
                self.prefetch.next = end + one;
                self.prefetch.head = at.wrapping_add(2 * halves);
                self.pass((end - self.now) as u32);
                return;
            }
        }
        let stopped = self.prefetch.on;
        self.stop_prefetch();
        // (Each 128 KiB start anew.)
        let follows = follows && !stopped && at & 0x1_FFFF != 0 && !std::mem::take(&mut self.moment.cut);
        self.pass(self.cycles(at, long, follows));
        if self.waitcnt & 0x4000 != 0 {
            self.moment.ahead = false;
            let one = self.cycles(at, false, true);
            self.prefetch = Prefetch {
                on: true,
                head: at.wrapping_add(2 * halves),
                count: 0,
                next: self.now + u64::from(one),
            };
        }
    }

    // The processor's instructions.

    #[inline(always)]
    pub fn fetch16(&mut self, at: u32, follows: bool) -> u32 {
        if self.gives_way() {
            return self.copies_first(|bus| bus.fetch16(at, follows));
        }
        (self.fetched, self.words) = (at, false);
        match at >> 24 {
            8..=0xD => {
                self.fetch_rom(at, false, follows);
                self.cart.read16(at)
            }
            3 => {
                self.pass(1);
                self.small.read16(at)
            }
            2 => {
                self.pass(self.cycles(at, false, follows));
                self.large.read16(at)
            }
            0 => {
                self.pass(1);
                self.fetch_bios(at) >> (8 * (at & 2)) & 0xFFFF
            }
            _ => self.read16(at, follows) & 0xFFFF,
        }
    }

    #[inline(always)]
    pub fn fetch32(&mut self, at: u32, follows: bool) -> u32 {
        if self.gives_way() {
            return self.copies_first(|bus| bus.fetch32(at, follows));
        }
        (self.fetched, self.words) = (at, true);
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.read32(at)
            }
            8..=0xD => {
                self.fetch_rom(at, true, follows);
                self.cart.read32(at)
            }
            2 => {
                self.pass(self.cycles(at, true, follows));
                self.large.read32(at)
            }
            0 => {
                self.pass(1);
                self.fetch_bios(at)
            }
            _ => self.read32(at, follows),
        }
    }

    fn bios_word(&self, at: u32) -> u32 {
        let i = at as usize & !3;
        self.bios
            .get(i..i + 4)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn fetch_bios(&mut self, at: u32) -> u32 {
        if at >= 0x4000 {
            return self.nothing();
        }
        self.bios_latch = self.bios_word(at);
        self.bios_latch
    }

    /// What is read where nothing is: what was last on the bus.
    #[inline(never)]
    fn nothing(&self) -> u32 {
        // (A copy finds there what the processor left.)
        if self.fetched & COPIED != 0 {
            return self.dma.latch;
        }
        let [before, last] = self.pipe;
        // (Instructions of 16 bits: the last two, by where they are.)
        if self.words {
            return last;
        }
        match self.fetched >> 24 {
            0 | 7 if self.fetched & 2 == 0 => last & 0xFFFF | last << 16,
            0 | 7 => before & 0xFFFF | last << 16,
            3 if self.fetched & 2 == 0 => last & 0xFFFF | before << 16,
            3 => before & 0xFFFF | last << 16,
            _ => last & 0xFFFF | last << 16,
        }
    }

    // Data.

    /// A word, whatever the address' last bits.
    #[inline(always)]
    pub fn read32(&mut self, at: u32, follows: bool) -> u32 {
        if self.gives_way() {
            return self.copies_first(|bus| bus.read32(at, follows));
        }
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.read32(at)
            }
            2 => {
                self.pass(self.cycles(at, true, follows));
                self.large.read32(at)
            }
            8..=0xF => self.read_cart(at, 2, follows),
            _ => self.read_other(at, 2),
        }
    }

    /// Half a word, whatever the address' last bit.
    #[inline(always)]
    pub fn read16(&mut self, at: u32, follows: bool) -> u32 {
        if self.gives_way() {
            return self.copies_first(|bus| bus.read16(at, follows));
        }
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.read16(at)
            }
            2 => {
                self.pass(self.cycles(at, false, follows));
                self.large.read16(at)
            }
            8..=0xF => self.read_cart(at, 1, follows),
            _ => self.read_other(at, 1),
        }
    }

    #[inline(always)]
    pub fn read8(&mut self, at: u32, follows: bool) -> u32 {
        if self.gives_way() {
            return self.copies_first(|bus| bus.read8(at, follows));
        }
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.read8(at)
            }
            2 => {
                self.pass(self.cycles(at, false, follows));
                self.large.read8(at)
            }
            8..=0xF => self.read_cart(at, 0, follows),
            _ => self.read_other(at, 0),
        }
    }

    /// `size`: 0 for 8 bits, 1 for 16, 2 for 32.
    fn read_cart(&mut self, at: u32, size: u32, follows: bool) -> u32 {
        self.stop_prefetch();
        let follows = follows && (self.dma.busy || at & 0x1_FFFF != 0 && !std::mem::take(&mut self.moment.cut));
        self.pass(self.cycles(at, size == 2, follows));
        if at >= 0x0E00_0000 {
            let v = u32::from(self.cart.read_save(at));
            self.effects += 1;
            return match size {
                0 => v,
                1 => v * 0x101,
                _ => v * 0x0101_0101,
            };
        }
        if self.cart.is_eeprom(at) {
            self.effects += 1;
            return u32::from(self.cart.backup.eeprom_read());
        }
        if self.cart.is_wired(at) {
            self.effects += 1;
            let low = self.cart.read_wires(at);
            return match size {
                0 => low >> (8 * (at & 1)) & 0xFF,
                1 => low,
                _ => self.cart.read_wires(at & !2) | self.cart.read_wires(at | 2) << 16,
            };
        }
        match size {
            0 => self.cart.read16(at) >> (8 * (at & 1)) & 0xFF,
            1 => self.cart.read16(at),
            _ => self.cart.read32(at),
        }
    }

    #[inline(never)]
    fn read_other(&mut self, at: u32, size: u32) -> u32 {
        self.pass(if at >> 28 == 0 {
            self.cycles(at, size == 2, false)
        } else {
            1
        });
        let word = match at >> 24 {
            0 if at < 0x4000 => {
                if self.fetched < 0x4000 && !self.dma.busy {
                    self.bios_word(at)
                } else {
                    self.bios_latch
                }
            }
            4 => return self.read_registers(at, size),
            5 => self.ppu.palette.read32(at),
            6 => self.ppu.place(at).map_or(0, |at| self.ppu.vram.read32(at)),
            7 => self.ppu.oam.read32(at),
            _ => {
                self.effects += 1;
                self.nothing()
            }
        };
        match size {
            0 => word >> (8 * (at & 3)) & 0xFF,
            1 => word >> (8 * (at & 2)) & 0xFFFF,
            _ => word,
        }
    }

    #[inline(always)]
    pub fn write32(&mut self, at: u32, v: u32, follows: bool) {
        if self.gives_way() {
            return self.copies_first(|bus| bus.write32(at, v, follows));
        }
        self.effects += 1;
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.write32(at, v);
            }
            2 => {
                self.pass(self.cycles(at, true, follows));
                self.large.write32(at, v);
            }
            _ => self.write_other(at, v, 2, follows),
        }
    }

    #[inline(always)]
    pub fn write16(&mut self, at: u32, v: u16, follows: bool) {
        if self.gives_way() {
            return self.copies_first(|bus| bus.write16(at, v, follows));
        }
        self.effects += 1;
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.write16(at, v);
            }
            2 => {
                self.pass(self.cycles(at, false, follows));
                self.large.write16(at, v);
            }
            _ => self.write_other(at, u32::from(v), 1, follows),
        }
    }

    #[inline(always)]
    pub fn write8(&mut self, at: u32, v: u8, follows: bool) {
        if self.gives_way() {
            return self.copies_first(|bus| bus.write8(at, v, follows));
        }
        self.effects += 1;
        match at >> 24 {
            3 => {
                self.pass(1);
                self.small.write8(at, v);
            }
            2 => {
                self.pass(self.cycles(at, false, follows));
                self.large.write8(at, v);
            }
            _ => self.write_other(at, u32::from(v), 0, follows),
        }
    }

    #[inline(never)]
    fn write_other(&mut self, at: u32, v: u32, size: u32, follows: bool) {
        let space = at >> 24;
        if space >= 0x10 {
            self.pass(1);
            return;
        }
        if space >= 8 {
            self.stop_prefetch();
        }
        let follows = follows && at & 0x1_FFFF != 0;
        self.pass(self.cycles(at, size == 2, follows));
        match space {
            4 => self.write_registers(at, v, size),
            5 => {
                self.ppu.before_colours(self.now);
                match size {
                    // (Both halves of 16 bits get a byte.)
                    0 => self.ppu.palette.write16(at, v as u16 * 0x101),
                    1 => self.ppu.palette.write16(at, v as u16),
                    _ => self.ppu.palette.write32(at, v),
                }
            }
            6 => {
                let Some(to) = self.ppu.place(at) else { return };
                match size {
                    0 if self.ppu.is_sprites(at) => {}
                    0 => self.ppu.vram.write16(to, v as u16 * 0x101),
                    1 => self.ppu.vram.write16(to, v as u16),
                    _ => self.ppu.vram.write32(to, v),
                }
            }
            7 => match size {
                0 => {}
                1 => self.ppu.oam.write16(at, v as u16),
                _ => self.ppu.oam.write32(at, v),
            },
            8..=0xD => {
                if self.cart.is_eeprom(at) {
                    self.cart.backup.eeprom_write(v as u16);
                } else if self.cart.takes_writes() && size > 0 {
                    self.cart.write_rom(at & !1, v as u16, self.now);
                    if size == 2 {
                        self.cart.write_rom(at | 2, (v >> 16) as u16, self.now);
                    }
                }
            }
            0xE | 0xF => {
                // (Eight wires: the byte the address is of.)
                let shift = match size {
                    0 => 0,
                    1 => 8 * (at & 1),
                    _ => 8 * (at & 3),
                };
                self.cart.write_save(at, (v >> shift) as u8);
            }
            _ => {}
        }
    }

    /// A transfer over the cable ends after `cycles`.
    pub fn transfer(&mut self, cycles: u64) {
        self.at(Event::Serial, self.now + cycles);
    }

    pub fn until_transfer(&self) -> u64 {
        self.events[Event::Serial as usize].saturating_sub(self.now)
    }

    /// The game knows of the Game Boy Player, and has nothing else plugged in.
    fn hears_player(&self) -> bool {
        self.player.is_known() && !self.sio.is_plugged() && self.adapter.is_none()
    }

    /// The adapter may have something to tell, with the clock its own.
    pub fn follow_adapter(&mut self) {
        self.sio.has_adapter = self.adapter.is_some();
        if let Some(a) = &self.adapter
            && a.is_ready()
            && self.sio.awaits()
            && self.events[Event::Serial as usize] == NEVER
        {
            self.sio.bring_word(a.sends());
            self.transfer(wireless::PAUSE);
        }
    }

    /// Writes one of the two memories from outside, `size` as for reads.
    pub fn poke(&mut self, at: u32, v: u32, size: u32) {
        self.effects += 1;
        match (at >> 24, size) {
            (2, 0) => self.large.write8(at, v as u8),
            (2, 1) => self.large.write16(at, v as u16),
            (2, _) => self.large.write32(at, v),
            (3, 0) => self.small.write8(at, v as u8),
            (3, 1) => self.small.write16(at, v as u16),
            (3, _) => self.small.write32(at, v),
            (4, _) if at & 0x00FF_FFFF < 0x400 => self.write_registers(at, v, size),
            _ => {}
        }
    }

    // Registers.

    fn read_registers(&mut self, at: u32, size: u32) -> u32 {
        let reg = at & 0x00FF_FFFF;
        if size == 2 {
            return self.read_register(reg & !3) | self.read_register(reg & !3 | 2) << 16;
        }
        let v = self.read_register(reg & !1);
        if size == 1 { v } else { v >> (8 * (reg & 1)) & 0xFF }
    }

    fn read_register(&mut self, reg: u32) -> u32 {
        // Those that only events change, for loops that wait for one.
        let waited = matches!(reg, 0x04 | 0x06 | 0x130 | 0x200 | 0x202 | 0x208);
        if !waited {
            self.effects += 1;
        }
        let v = match reg {
            0x04 => Some(self.read_status()),
            0x06 => Some(self.ppu.line as u16),
            0x00..0x60 => self.ppu.read(reg),
            0x60..0xB0 => self.apu.read(reg, self.now),
            0xB0..0xE0 => match (reg - 0xB0) % 12 {
                8 => Some(0),
                10 => Some(self.dma.channels[(reg as usize - 0xB0) / 12].control),
                _ => None,
            },
            0x100..0x110 => {
                let t = &self.timers[(reg as usize >> 2) & 3];
                Some(if reg & 2 == 0 {
                    t.count(self.now)
                } else {
                    u16::from(t.control)
                })
            }
            0x120..0x130 | 0x134..0x160 => self.sio.read(reg),
            0x130 => Some(self.keys & !self.player.keys()),
            0x132 => Some(self.keycnt),
            0x200 => Some(self.irq.enabled),
            0x202 => Some(self.irq.waiting),
            0x204 => Some(self.waitcnt),
            0x208 => Some(u16::from(self.irq.master)),
            0x300 => Some(u16::from(self.posted)),
            0x206 | 0x20A | 0x302 => Some(0),
            _ if reg & 0xFFFF == 0x800 => Some(self.control as u16),
            _ if reg & 0xFFFF == 0x802 => Some((self.control >> 16) as u16),
            _ => None,
        };
        match v {
            Some(v) => u32::from(v),
            None => {
                self.effects += 1;
                self.nothing() >> (8 * (reg & 2)) & 0xFFFF
            }
        }
    }

    fn write_registers(&mut self, at: u32, v: u32, size: u32) {
        let reg = at & 0x00FF_FFFF;
        match size {
            2 => {
                let reg = reg & !3;
                if reg == 0xA0 || reg == 0xA4 {
                    self.apu.push((reg as usize >> 2) & 1, v, !0);
                    return;
                }
                self.write_register(reg, v as u16, 0xFFFF);
                self.write_register(reg | 2, (v >> 16) as u16, 0xFFFF);
            }
            1 => self.write_register(reg & !1, v as u16, 0xFFFF),
            _ => {
                let shift = 8 * (reg & 1);
                self.write_register(reg & !1, (v as u16) << shift, 0xFF << shift);
            }
        }
    }

    /// Writes the bits of `mask`.
    fn write_register(&mut self, reg: u32, v: u16, mask: u16) {
        match reg {
            0x04 => {
                let chosen = self.is_line_chosen();
                self.status = self.status & !(mask & 0xFF38) | v & mask & 0xFF38;
                if !chosen && self.is_line_chosen() && self.status & 0x20 != 0 {
                    // (The lines are compared a little later.)
                    self.interrupt(interrupt::LINE, self.now + 3);
                }
            }
            0x06 => {}
            0x00..0x60 => self.ppu.write(reg, v, mask, self.now),
            0x60..0xA0 => {
                self.apu.write(reg, v, mask, self.now);
                if matches!(reg, 0x82 | 0x84) {
                    self.settle_timers(self.now);
                    self.plan_timer(0);
                    self.plan_timer(1);
                }
            }
            0xA0..0xA8 => {
                let shift = 8 * (reg & 2);
                self.apu
                    .push((reg as usize >> 2) & 1, u32::from(v) << shift, u32::from(mask) << shift);
            }
            0xB0..0xE0 => self.write_dma(reg, v, mask),
            0x100..0x110 => self.write_timer(reg, v, mask),
            0x120..0x130 | 0x134..0x160 => {
                self.cable = true;
                let waited = self.sio.awaits();
                match self.sio.write(reg, v, mask) {
                    // (The player's, a frame later.)
                    Change::Nothing if !waited && self.sio.awaits() && self.hears_player() => {
                        let word = self.player.sends();
                        self.sio.bring_word(word);
                        self.transfer(u64::from(crate::FRAME));
                    }
                    Change::Nothing => {
                        if let Some(a) = &mut self.adapter {
                            if self.sio.resets() {
                                a.reset();
                            }
                            self.follow_adapter();
                        }
                    }
                    Change::Start(cycles) => {
                        if let Some(a) = &self.adapter {
                            self.sio.bring_word(a.sends());
                        }
                        self.transfer(cycles);
                    }
                    Change::Stop => self.at(Event::Serial, NEVER),
                }
            }
            0x132 => {
                self.keycnt = self.keycnt & !(mask & 0xC3FF) | v & mask & 0xC3FF;
                self.check_keys();
            }
            0x200 => {
                self.irq.enabled = self.irq.enabled & !(mask & 0x3FFF) | v & mask & 0x3FFF;
                self.tell(self.now);
            }
            0x202 => {
                // (What comes as it is written is taken back as well.)
                while self.irq.raised != 0 && self.irq.raised_at <= self.now + 1 {
                    self.raise();
                }
                self.irq.waiting &= !(v & mask);
                self.tell(self.now);
            }
            0x204 => {
                self.waitcnt = self.waitcnt & !(mask & 0x5FFF) | v & mask & 0x5FFF;
                self.set_waits();
            }
            0x208 => {
                if mask & 1 != 0 {
                    self.irq.master = v & 1 != 0;
                    self.tell(self.now);
                }
            }
            0x300 => {
                if mask & 0xFF != 0 {
                    self.posted |= v as u8 & 1;
                }
                // (Only the BIOS makes the processor wait.)
                if mask & 0xFF00 != 0 && self.fetched < 0x4000 {
                    self.irq.halted = true;
                    self.irq.stopped = v & 0x8000 != 0;
                }
            }
            _ if reg & 0xFFFF == 0x800 => {
                self.control = self.control & !u32::from(mask) | u32::from(v & mask);
                self.set_waits();
            }
            _ if reg & 0xFFFF == 0x802 => {
                self.control = self.control & !(u32::from(mask) << 16) | u32::from(v & mask) << 16;
                self.set_waits();
            }
            _ => {}
        }
    }

    /// Memory as it is, for tests: no time goes by.
    pub fn look(&self, at: u32) -> u8 {
        let v = match at >> 24 {
            2 => self.large.read8(at),
            3 => self.small.read8(at),
            5 => self.ppu.palette.read8(at),
            6 => self.ppu.place(at).map_or(0, |at| self.ppu.vram.read8(at)),
            7 => self.ppu.oam.read8(at),
            8..=0xD => self.cart.read16(at) >> (8 * (at & 1)) & 0xFF,
            _ => 0,
        };
        v as u8
    }
}
