//! The IOP's side of the machine: its memory map (2 MiB of RAM, the BIOS,
//! a 1 KiB scratchpad), its interrupt controller, six timers and DMA
//! controller, and the SIF. Its CPU is the PlayStation's, from `texel-ps1`,
//! with the IOP's processor ID.
//!
//! Peripherals the BIOS only configures are kept as registers; the ones it
//! waits on answer as idle.

use std::collections::BTreeMap;

use texel_ps1::cpu::CpuBus;

use crate::cdvd::Cdvd;
use crate::sif::Sif;
use crate::sio2::Sio2;
use crate::spu2::{ADMA_BYTES, Spu2};

/// The IOP's clock, in Hz.
const IOP_CLOCK: u64 = 36_864_000;

pub const IOP_RAM_SIZE: usize = 2 * 1024 * 1024;
/// The IOP runs at an eighth of the EE's clock: 36.864 MHz.
pub const IOP_CLOCK_DIVIDER: u64 = 8;
/// COP0 PRId of the IOP: the BIOS tells the two CPUs apart by it.
pub const IOP_PRID: u32 = 0x1F;

/// IOP interrupt sources, by bit of I_STAT.
pub mod irq {
    pub const VBLANK_START: u32 = 0;
    pub const CDVD: u32 = 2;
    pub const DMA: u32 = 3;
    pub const SPU2: u32 = 9;
    pub const TIMER: [u32; 6] = [4, 5, 6, 14, 15, 16];
    pub const VBLANK_END: u32 = 11;
    pub const SIO2: u32 = 17;
    pub const USB: u32 = crate::usb::IRQ;
    /// The i.LINK controller (FWRE).
    pub const ILINK: u32 = 24;
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Intc {
    pub stat: u32,
    pub mask: u32,
    /// I_CTRL: the global enable; reading it clears it.
    pub ctrl: u32,
    /// Interrupts raised, by source, for diagnostics.
    pub counts: [u64; 32],
}

impl Intc {
    pub fn raise(&mut self, bit: u32) {
        self.stat |= 1 << bit;
        self.counts[bit as usize] += 1;
    }

    fn line(&self) -> bool {
        self.ctrl & 1 != 0 && self.stat & self.mask != 0
    }
}

/// One of the six timers: 16-bit (0-2) or 32-bit (3-5) counters on the IOP
/// clock, or on horizontal blanks.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Timer {
    pub count: u64,
    pub mode: u32,
    pub target: u64,
    remainder: u64,
    /// The interrupt fired, and does not repeat.
    fired: bool,
}

const MODE_ZERO_RETURN: u32 = 1 << 3;
const MODE_IRQ_TARGET: u32 = 1 << 4;
const MODE_IRQ_OVERFLOW: u32 = 1 << 5;
const MODE_REPEAT: u32 = 1 << 6;
const MODE_IRQ_READY: u32 = 1 << 10;
const MODE_TARGET_REACHED: u32 = 1 << 11;
const MODE_OVERFLOW_REACHED: u32 = 1 << 12;

impl Timer {
    fn width(index: usize) -> u64 {
        if index < 3 { 1 << 16 } else { 1 << 32 }
    }

    /// IOP cycles per count; `None` for horizontal blanks.
    fn divider(&self, index: usize) -> Option<u64> {
        let hblank = self.mode & 0x100 != 0;
        match index {
            1 | 3 if hblank => None,
            2 if self.mode & 0x200 != 0 => Some(8),
            4 | 5 => Some(match (self.mode >> 13) & 3 {
                0 => 1,
                1 => 8,
                2 => 16,
                _ => 256,
            }),
            _ => Some(1),
        }
    }

    /// Counts `n`; returns whether to interrupt.
    fn count_ticks(&mut self, index: usize, n: u64) -> bool {
        if n == 0 {
            return false;
        }
        let width = Self::width(index);
        let before = self.count;
        let mut after = before + n;
        let mut irq = false;
        if self.target > before && self.target <= after {
            self.mode |= MODE_TARGET_REACHED;
            irq |= self.mode & MODE_IRQ_TARGET != 0;
            if self.mode & MODE_ZERO_RETURN != 0 && self.target > 0 {
                after = (after - self.target) % self.target;
            }
        }
        if after >= width {
            self.mode |= MODE_OVERFLOW_REACHED;
            irq |= self.mode & MODE_IRQ_OVERFLOW != 0;
            after %= width;
        }
        self.count = after;
        if irq && (!self.fired || self.mode & MODE_REPEAT != 0) {
            self.fired = true;
            self.mode &= !MODE_IRQ_READY;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Timers {
    pub t: [Timer; 6],
    /// Diagnostics, when on: the registers written (timer, register,
    /// value, count then), the last ones.
    #[serde(skip)]
    pub log: Option<Vec<(u8, u8, u32, u64)>>,
    /// IOP cycles already counted in this slice (`early`), which its end
    /// (`advance`) leaves out.
    #[serde(skip)]
    ahead: u64,
    /// IOP cycles counted (from any start), and the count at which a timer
    /// next interrupts (`cycles_to_irq`): `None` when to be found again
    /// (after a write, a timer's interrupt, return or wrap).
    #[serde(skip)]
    clock: u64,
    #[serde(skip)]
    due: std::cell::Cell<Option<Option<u64>>>,
}

impl Timers {
    fn advance(&mut self, cycles: u64, hblanks: u64, intc: &mut Intc) {
        let cycles = cycles.saturating_sub(std::mem::take(&mut self.ahead));
        self.count(cycles, hblanks, intc);
    }

    /// Counts `cycles` IOP cycles now, within the slice, as PCSX2 counts its
    /// IOP timers to the cycle their interrupts come at; the slice's end
    /// counts the rest.
    pub(crate) fn early(&mut self, cycles: u64, intc: &mut Intc) {
        let ahead = self.ahead + cycles;
        self.count(cycles, 0, intc);
        self.ahead = ahead;
    }

    /// IOP cycles until a timer counting them interrupts (its target or its
    /// end reached, its interrupt on and not spent), if one will.
    pub(crate) fn cycles_to_irq(&self) -> Option<u64> {
        let due = self.due.get().unwrap_or_else(|| {
            let due = self.find_irq().map(|k| self.clock + k);
            self.due.set(Some(due));
            due
        });
        due.map(|at| at.saturating_sub(self.clock))
    }

    fn find_irq(&self) -> Option<u64> {
        let mut first = None::<u64>;
        for (i, t) in self.t.iter().enumerate() {
            let Some(d) = t.divider(i) else { continue };
            if t.fired && t.mode & MODE_REPEAT == 0 {
                continue;
            }
            let mut ticks = None::<u64>;
            if t.mode & MODE_IRQ_TARGET != 0 && t.target > t.count {
                ticks = Some(t.target - t.count);
            }
            if t.mode & MODE_IRQ_OVERFLOW != 0 {
                let end = Timer::width(i) - t.count;
                ticks = Some(ticks.map_or(end, |k| k.min(end)));
            }
            if let Some(k) = ticks {
                let cycles = (k * d).saturating_sub(t.remainder);
                first = Some(first.map_or(cycles, |f| f.min(cycles)));
            }
        }
        first
    }

    fn count(&mut self, cycles: u64, hblanks: u64, intc: &mut Intc) {
        self.clock += cycles;
        for (i, t) in self.t.iter_mut().enumerate() {
            let ticks = match t.divider(i) {
                Some(d) => {
                    t.remainder += cycles;
                    let n = t.remainder / d;
                    t.remainder %= d;
                    n
                }
                None => hblanks,
            };
            let before = t.count;
            let irq = t.count_ticks(i, ticks);
            if irq || t.count != before + ticks {
                self.due.set(None);
            }
            if irq {
                intc.raise(irq::TIMER[i]);
                if let Some(log) = &mut self.log
                    && i != 4
                {
                    log.push((i as u8, 0xFF, intc.mask, t.count));
                }
            }
        }
    }

    /// The counts, as read now.
    pub(crate) fn counts(&self) -> [u32; 6] {
        std::array::from_fn(|i| self.t[i].count as u32)
    }

    /// Timer `index`'s count after `cycles` more IOP cycles and `hblanks`
    /// more lines, when it reaches neither its target nor its end meanwhile
    /// (then the same in any steps `advance` takes there); else `None`.
    pub(crate) fn count_after(&self, index: usize, cycles: u64, hblanks: u64) -> Option<u32> {
        let t = &self.t[index];
        let ticks = match t.divider(index) {
            Some(d) => (t.remainder + cycles) / d,
            None => hblanks,
        };
        let after = t.count + ticks;
        let reached = t.target > t.count && t.target <= after;
        (!reached && after < Timer::width(index)).then_some(after as u32)
    }

    /// The timer at an address, and the register (0: count, 4: mode, 8: target).
    pub(crate) fn select(pa: u32) -> Option<(usize, u32)> {
        match pa {
            0x1F80_1100..0x1F80_1130 => Some((((pa - 0x1F80_1100) >> 4) as usize, pa & 0xC)),
            0x1F80_1480..0x1F80_14B0 => Some((3 + ((pa - 0x1F80_1480) >> 4) as usize, pa & 0xC)),
            _ => None,
        }
    }

    fn read(&mut self, index: usize, reg: u32) -> u32 {
        let t = &mut self.t[index];
        match reg {
            0 => t.count as u32,
            4 => {
                let v = t.mode;
                // Reading clears the reached flags.
                t.mode &= !(MODE_TARGET_REACHED | MODE_OVERFLOW_REACHED);
                v
            }
            8 => t.target as u32,
            _ => 0,
        }
    }

    fn write(&mut self, index: usize, reg: u32, v: u32) {
        if let Some(log) = &mut self.log {
            if log.len() >= 8000 {
                log.drain(..4000);
            }
            log.push((index as u8, reg as u8, v, self.t[index].count));
        }
        self.due.set(None);
        let t = &mut self.t[index];
        match reg {
            0 => t.count = u64::from(v) % Timer::width(index),
            4 => {
                t.mode = (v & 0x63FF) | MODE_IRQ_READY;
                t.count = 0;
                t.remainder = 0;
                t.fired = false;
            }
            8 => {
                t.target = u64::from(v) % Timer::width(index);
                if t.mode & MODE_REPEAT == 0 {
                    t.fired = false;
                }
            }
            _ => {}
        }
    }
}

/// The DMA controller's registers. Channels 9 (SIF0) and 10 (SIF1) move
/// data through the SIF (see `Bus::pump_sif`); the others complete at once.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Dma {
    /// MADR, BCR, CHCR, TADR of channels 0-13.
    pub ch: [[u32; 4]; 14],
    pub dpcr: u32,
    pub dicr: u32,
    pub dpcr2: u32,
    pub dicr2: u32,
    pub dmacen: u32,
    pub dmacinten: u32,
    /// SIF0 and SIF1: words left in the current block, and whether it is
    /// the last one.
    pub sif0_words: u32,
    pub sif0_end: bool,
    /// SIF0: words of padding after the block's data, to make up its last
    /// quadword; the last whole quadword into the FIFO, which the padding
    /// repeats; the quadword being filled, and how many words it has.
    /// Saved after the machine (state format 6, see `Dma::sif0_padding`).
    #[serde(skip)]
    pub sif0_pad: u32,
    #[serde(skip)]
    pub sif0_last: [u32; 4],
    #[serde(skip)]
    pub sif0_part: [u32; 4],
    #[serde(skip)]
    pub sif0_fill: u32,
    /// SIF0's end, held while the IOP holds its interrupts off: for how
    /// many slices so far (see `IopBus::interruptible`). Saved after the
    /// machine (state format 9).
    #[serde(skip)]
    pub sif0_held: u32,
    pub sif1_words: u32,
    pub sif1_end: bool,
    /// Transfers under way: channel, IOP cycles left.
    pub pending: Vec<(usize, u64)>,
    /// CDVD (channel 3): bytes left to move.
    pub cdvd_bytes: u64,
    /// SIO2's replies (channel 12) wait for its transfer to run.
    pub sio2_out_waiting: bool,
    /// Auto-DMA under way to the SPU2's cores (channels 4 and 7).
    pub adma: [bool; 2],
    /// Its bytes left to move (a block at a time). Saved since format 16
    /// (`bus::Carried`): older states end the transfer.
    #[serde(skip)]
    pub adma_left: [u32; 2],
    /// Reads from sound memory under way (channels 4 and 7): IOP address,
    /// sound memory halfword, bytes. Their data moves when they finish, as
    /// PCSX2 has it (GTA: Vice City's sound driver reads the cores' output
    /// over and over, waiting for its first two samples to change).
    /// Saved since format 16: one under way in older states moves nothing.
    #[serde(skip)]
    pub spu2_reads: [Option<(usize, u32, usize)>; 2],
    /// The last CDVD transfers, for diagnostics: (MADR, bytes, BCR at the
    /// start).
    #[serde(skip)]
    pub cdvd_log: std::collections::VecDeque<(u32, usize, u32)>,
}

/// SIF0's padding state, as save states keep it (format 6).
pub type Sif0Padding = (u32, [u32; 4], [u32; 4], u32);

impl Dma {
    pub fn sif0_padding(&self) -> Sif0Padding {
        (self.sif0_pad, self.sif0_last, self.sif0_part, self.sif0_fill)
    }

    pub fn set_sif0_padding(&mut self, (pad, last, part, fill): Sif0Padding) {
        (self.sif0_pad, self.sif0_last, self.sif0_part, self.sif0_fill) = (pad, last, part, fill & 3);
    }
}

/// IOP cycles per word of SPU2 DMA (PCSX2 has 24 per halfword).
const SPU2_DMA_CYCLES_PER_WORD: u64 = 48;

/// Slices SIF0's end may be held (see `IopBus::interruptible`): sifman's
/// critical sections last a few hundred instructions.
const SIF0_HOLD: u32 = 4;

/// DPCR2: the USB controller's DMA enabled.
const USB_DMA: u32 = 1 << 27;

/// A SIF chain's tag: the last of its chain; interrupt after its block.
/// sifman's `sceSifSetDma` sets the second on any tag asked to, and the
/// first on the chain's last only.
const TAG_END: u32 = 1 << 31;
const TAG_IRQ: u32 = 1 << 30;

/// CHCR: the channel is busy.
pub const CHCR_BUSY: u32 = 1 << 24;

impl Dma {
    fn select(pa: u32) -> Option<(usize, usize)> {
        match pa {
            0x1F80_1080..0x1F80_10F0 => Some((((pa - 0x1F80_1080) >> 4) as usize, ((pa >> 2) & 3) as usize)),
            0x1F80_1500..0x1F80_1570 => Some((7 + ((pa - 0x1F80_1500) >> 4) as usize, ((pa >> 2) & 3) as usize)),
            _ => None,
        }
    }

    /// Whether the channel is switched on: bit 3 of its four in DPCR or
    /// DPCR2. Channel 13's is in DPCR3, which is only kept as written: on.
    /// DMACEN, over all of them, is not applied: whether every version of
    /// the kernel's modules sets it is not known.
    fn enabled(&self, ch: usize) -> bool {
        match ch {
            0..7 => self.dpcr & (8 << (4 * ch)) != 0,
            7..13 => self.dpcr2 & (8 << (4 * (ch - 7))) != 0,
            _ => true,
        }
    }

    /// Whether the channel's transfer has begun: busy without it, the
    /// channel was started while off.
    fn under_way(&self, ch: usize) -> bool {
        match ch {
            3 => self.cdvd_bytes > 0,
            4 | 7 => self.adma[usize::from(ch == 7)] || self.pending.iter().any(|&(c, _)| c == ch),
            12 => self.sio2_out_waiting,
            _ => false,
        }
    }

    /// A channel finished: its flag, and the DMA interrupt if enabled.
    pub fn complete(&mut self, ch: usize, intc: &mut Intc) {
        self.ch[ch][2] &= !CHCR_BUSY;
        self.interrupt(ch, intc);
    }

    /// A channel's flag, and the DMA interrupt, if enabled.
    fn interrupt(&mut self, ch: usize, intc: &mut Intc) {
        let (dicr, bit) = if ch < 7 {
            (&mut self.dicr, ch)
        } else {
            (&mut self.dicr2, ch - 7)
        };
        if *dicr & (1 << (16 + bit)) != 0 {
            *dicr |= 1 << (24 + bit);
            // The master enable is in DICR, for both registers.
            if self.dicr & (1 << 23) != 0 {
                intc.raise(irq::DMA);
            }
        }
    }

    /// Whether the channel interrupts at its tags too, not only at its end:
    /// DICR2's low bits, one per channel.
    fn tag_interrupts(&self, ch: usize) -> bool {
        self.dicr2 & (1 << ch) != 0
    }

    fn write_dicr(old: u32, v: u32) -> u32 {
        // Flags (24-30) are cleared by writing 1; bit 31 is read-only.
        let flags = old & 0x7F00_0000 & !(v & 0x7F00_0000);
        (v & 0x00FF_FFFF) | flags
    }

    /// DICR's bit 31, the DMA interrupt's line: forced (bit 15), or
    /// enabled (bit 23) with a channel's flag up (in either register).
    fn master(&self) -> bool {
        let pending = (self.dicr | self.dicr2) & 0x7F00_0000 != 0;
        self.dicr & (1 << 15) != 0 || (self.dicr & (1 << 23) != 0 && pending)
    }

    fn read_dicr(&self, second: bool) -> u32 {
        let dicr = if second { self.dicr2 } else { self.dicr };
        dicr | if self.master() { 1 << 31 } else { 0 }
    }

    /// Writes DICR (or DICR2): the interrupt is raised when bit 31 rises
    /// (the IOP's kernel turning the master enable back on, a flag still
    /// up, gets its interrupt).
    fn write(&mut self, second: bool, v: u32, intc: &mut Intc) {
        let before = self.master();
        if second {
            self.dicr2 = Self::write_dicr(self.dicr2, v);
        } else {
            self.dicr = Self::write_dicr(self.dicr, v);
        }
        if !before && self.master() {
            intc.raise(irq::DMA);
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct IopBus {
    pub ram: Box<[u8]>,
    #[serde(skip)]
    bios: Box<[u8]>,
    scratchpad: Box<[u8]>,
    pub intc: Intc,
    pub timers: Timers,
    pub dma: Dma,
    pub sif: Sif,
    pub cdvd: Cdvd,
    pub sio2: Sio2,
    pub spu2: Spu2,
    /// The USB host controller. Saved after the machine (see
    /// `Ps2::save_core`): older states have none.
    #[serde(skip)]
    pub usb: crate::usb::Ohci,
    /// IOP cycles into the current second, for the CDVD's clock.
    second_cycles: u64,
    pub cache_ctrl: u32,
    /// Other registers: kept as written.
    regs: BTreeMap<u32, u32>,
    /// The IOP's PC when this instruction started, for diagnostics.
    pub pc: u32,
    /// What the IOP writes to its debug port (its kernel's printf).
    #[serde(skip)]
    pub out: Vec<u8>,
    /// Accesses to addresses not emulated: address → count.
    #[serde(skip)]
    pub unknown: BTreeMap<u32, u64>,
    /// For compiled code (`texel_ps1::jit`): the instructions run in this
    /// slice, and how many it may run (see `Ps2::run`).
    #[serde(skip)]
    pub pending: u32,
    #[serde(skip)]
    pub deadline: u32,
    /// Past it, the run ends where a jump lands (the slice's end; `deadline`
    /// is how far it may go on looking for one).
    #[serde(skip)]
    pub soft: u32,
    /// RAM's pages' write counts, which compiled stores keep (the IOP's
    /// blocks are checked against RAM before each run instead).
    #[serde(skip, default = "ram_pages")]
    ram_writes: Box<[u32]>,
}

fn ram_pages() -> Box<[u32]> {
    vec![0; IOP_RAM_SIZE >> texel_ps1::bus::RAM_PAGE_BITS].into_boxed_slice()
}

impl texel_ps1::jit::JitBus for IopBus {
    const FLAT: bool = true;
    fn places(&self) -> texel_ps1::jit::BusPlaces {
        texel_ps1::jit::BusPlaces {
            pending: &self.pending as *const u32 as usize,
            deadline: &self.deadline as *const u32 as usize,
            soft: &self.soft as *const u32 as usize,
            scratchpad: self.scratchpad.as_ptr() as usize,
            ram: self.ram.as_ptr() as usize,
            ram_mask: IOP_RAM_SIZE as u32 - 1,
            ram_writes: self.ram_writes.as_ptr() as usize,
        }
    }
    fn pending(&self) -> u32 {
        self.pending
    }
    fn deadline(&self) -> u32 {
        self.deadline
    }
    fn soft(&self) -> u32 {
        self.soft
    }
    fn ram(&self) -> &[u8] {
        &self.ram
    }
    fn ram_writes(&self) -> &[u32] {
        &self.ram_writes
    }
}

impl IopBus {
    /// Counts a write of `len` bytes at `at` in RAM (see `ram_writes`):
    /// compiled blocks compare their code with RAM again only when the
    /// counts of their pages changed. Every writer of RAM calls it (the
    /// IOP, its DMA, the EE through its window); compiled stores count
    /// their own.
    pub fn wrote_ram(&mut self, at: usize, len: usize) {
        use texel_ps1::bus::RAM_PAGE_BITS;
        if len == 0 {
            return;
        }
        let pages = self.ram_writes.len();
        let first = (at & (IOP_RAM_SIZE - 1)) >> RAM_PAGE_BITS;
        let n = (((at & ((1 << RAM_PAGE_BITS) - 1)) + len - 1) >> RAM_PAGE_BITS) + 1;
        for k in 0..n.min(pages) {
            let c = &mut self.ram_writes[(first + k) % pages];
            *c = c.wrapping_add(1);
        }
    }

    /// See `Bus::transplant`.
    pub(crate) fn transplant(&mut self, old: &mut IopBus) {
        self.bios = std::mem::take(&mut old.bios);
        self.cdvd.disc = old.cdvd.disc.take();
        self.sio2.cards = std::mem::take(&mut old.sio2.cards);
    }

    pub fn new(bios: &[u8]) -> Self {
        let mut rom = vec![0u8; crate::bios::BIOS_SIZE].into_boxed_slice();
        let n = bios.len().min(rom.len());
        rom[..n].copy_from_slice(&bios[..n]);
        Self {
            ram: vec![0; IOP_RAM_SIZE].into_boxed_slice(),
            bios: rom,
            scratchpad: vec![0; 1024].into_boxed_slice(),
            intc: Intc::default(),
            timers: Timers::default(),
            dma: Dma::default(),
            sif: Sif::default(),
            cdvd: Cdvd::default(),
            sio2: Sio2::default(),
            spu2: Spu2::default(),
            usb: crate::usb::Ohci::default(),
            second_cycles: 0,
            cache_ctrl: 0,
            regs: BTreeMap::new(),
            pc: 0,
            out: Vec::new(),
            unknown: BTreeMap::new(),
            pending: 0,
            deadline: 0,
            soft: 0,
            ram_writes: ram_pages(),
        }
    }

    /// The cycles that may pass (`advance`) with nothing happening, once they
    /// have for a slice, the IOP doing nothing: `advance` once for all of
    /// them is then as by slices. (The timers apart: `quiet_timers`.)
    pub(crate) fn quiet(&self) -> u64 {
        let dma = &self.dma;
        // A block is moved at each; SIF0's end is held, counted by slices.
        let moving = (0..2).any(|core| dma.adma[core] && self.spu2.adma_wants(core))
            || dma.enabled(9) && dma.ch[9][2] & CHCR_BUSY != 0 && dma.sif0_end
            || dma.sio2_out_waiting && self.sio2.has_replies();
        if moving {
            return 0;
        }
        let pending = dma.pending.iter().map(|p| p.1.saturating_sub(1)).min();
        self.spu2
            .quiet()
            .min(self.usb.quiet())
            .min(self.cdvd.quiet())
            .min(pending.unwrap_or(u64::MAX))
    }

    /// Whether no timer reaches its target or its end within `cycles` and
    /// `hblanks` lines.
    pub(crate) fn quiet_timers(&self, cycles: u64, hblanks: u64) -> bool {
        (0..self.timers.t.len()).all(|t| self.timers.count_after(t, cycles, hblanks).is_some())
    }

    /// Advances the timers by `cycles` IOP cycles and `hblanks` lines.
    pub fn advance(&mut self, cycles: u64, hblanks: u64) {
        self.timers.advance(cycles, hblanks, &mut self.intc);
        self.pump_sio2();
        if std::mem::take(&mut self.sio2.irq) {
            self.intc.raise(irq::SIO2);
        }
        if self.spu2.tick(cycles) {
            self.intc.raise(irq::SPU2);
        }
        for core in 0..2 {
            if self.dma.adma[core] && self.spu2.adma_wants(core) {
                self.adma_block(core);
            }
        }
        let mut k = 0;
        while k < self.dma.pending.len() {
            let (ch, left) = self.dma.pending[k];
            if left > cycles {
                self.dma.pending[k].1 = left - cycles;
                k += 1;
                continue;
            }
            self.dma.pending.swap_remove(k);
            if ch == 4 || ch == 7 {
                let core = usize::from(ch == 7);
                if let Some((madr, start, len)) = self.dma.spu2_reads[core].take() {
                    let data = self.spu2.dma_read_data(start, len);
                    for (k, b) in data.into_iter().enumerate() {
                        self.ram[(madr + k) & (IOP_RAM_SIZE - 1)] = b;
                    }
                    self.wrote_ram(madr, len);
                }
                self.spu2.dma_done(core);
            }
            self.dma.complete(ch, &mut self.intc);
        }
        if self.cdvd.advance(cycles) {
            self.intc.raise(irq::CDVD);
        }
        let usb_dma = self.dma.dpcr2 & USB_DMA != 0;
        self.usb.advance(cycles, usb_dma, &mut self.ram, &mut self.intc);
        for (at, len) in std::mem::take(&mut self.usb.written) {
            self.wrote_ram(at, len);
        }
        self.pump_cdvd();
        self.second_cycles += cycles;
        if self.second_cycles >= IOP_CLOCK {
            self.second_cycles -= IOP_CLOCK;
            self.cdvd.rtc_seconds += 1;
        }
    }

    /// The registers kept as written, for diagnostics.
    pub fn registers(&self) -> &BTreeMap<u32, u32> {
        &self.regs
    }

    fn note_unknown(&mut self, pa: u32) {
        *self.unknown.entry(pa).or_insert(0) += 1;
    }

    /// Memory holding `pa`, and the offset in it.
    fn memory(&mut self, pa: u32) -> Option<(&mut [u8], usize)> {
        match pa {
            // 2 MiB, mirrored over the first 8.
            0x0000_0000..0x0080_0000 => Some((&mut self.ram, (pa as usize) & (IOP_RAM_SIZE - 1))),
            0x1F80_0000..0x1F80_0400 => Some((&mut self.scratchpad, (pa & 0x3FF) as usize)),
            0x1FC0_0000..0x2000_0000 => Some((&mut self.bios, (pa - 0x1FC0_0000) as usize)),
            _ => None,
        }
    }

    fn read<const N: usize>(&mut self, addr: u32) -> [u8; N] {
        let pa = physical(addr) & !(N as u32 - 1);
        // The CDVD's registers are bytes, the SPU2's halfwords.
        if (0x1F40_2000..0x1F40_2040).contains(&pa) {
            return std::array::from_fn(|i| self.cdvd.read(pa - 0x1F40_2000 + i as u32));
        }
        if (0x1F90_0000..0x1F90_0800).contains(&pa) {
            let off = pa - 0x1F90_0000;
            let lo = self.spu2.read16(off & !1);
            let hi = if N == 4 { self.spu2.read16((off & !1) + 2) } else { 0 };
            let v = (u32::from(hi) << 16 | u32::from(lo)) >> ((off & 1) * 8);
            let bytes = v.to_le_bytes();
            return std::array::from_fn(|i| bytes[i]);
        }
        if let Some((mem, at)) = self.memory(pa) {
            let mut out = [0u8; N];
            if let Some(src) = mem.get(at..at + N) {
                out.copy_from_slice(src);
            }
            return out;
        }
        let shift = (pa & 3) * 8;
        let v = self.io_read(pa & !3) >> shift;
        let bytes = v.to_le_bytes();
        let mut out = [0u8; N];
        out.copy_from_slice(&bytes[..N]);
        out
    }

    fn write<const N: usize>(&mut self, addr: u32, data: [u8; N]) {
        let pa = physical(addr) & !(N as u32 - 1);
        if (0x1FC0_0000..0x2000_0000).contains(&pa) {
            return;
        }
        if (0x1F90_0000..0x1F90_0800).contains(&pa) {
            let off = pa - 0x1F90_0000;
            let mut bytes = [0u8; 4];
            bytes[..N].copy_from_slice(&data);
            let v = u32::from_le_bytes(bytes);
            if (off & 0x3FF) == 0x1B0
                && let Some(log) = &mut self.cdvd.read_log
            {
                // Diagnostics: a core's ADMAS, among the reads and DMAs.
                log.push((0xFB, off, v, 0, 0));
            }
            match N {
                1 => {}
                2 => self.spu2.write16(off, v as u16),
                _ => {
                    self.spu2.write16(off, v as u16);
                    self.spu2.write16(off + 2, (v >> 16) as u16);
                }
            }
            return;
        }
        if (0x1F40_2000..0x1F40_2040).contains(&pa) {
            if pa == 0x1F40_2016 {
                *self.cdvd.s_callers.entry(self.pc).or_insert(0) += 1;
            }
            for (i, b) in data.into_iter().enumerate() {
                if self.cdvd.write(pa - 0x1F40_2000 + i as u32, b) {
                    self.intc.raise(irq::CDVD);
                }
            }
            return;
        }
        if let Some((mem, at)) = self.memory(pa) {
            if let Some(dst) = mem.get_mut(at..at + N) {
                dst.copy_from_slice(&data);
            }
            if pa < 0x0080_0000 {
                self.wrote_ram(at, N);
            }
            return;
        }
        let mut bytes = [0u8; 4];
        bytes[..N].copy_from_slice(&data);
        let v = u32::from_le_bytes(bytes);
        // The debug port takes bytes.
        if pa == 0x1F80_380C {
            self.out.push(v as u8);
            return;
        }
        let shift = (pa & 3) * 8;
        let mask = if N >= 4 {
            u32::MAX
        } else {
            ((1u32 << (8 * N)) - 1) << shift
        };
        self.io_write(pa & !3, v << shift, mask);
    }

    fn io_read(&mut self, pa: u32) -> u32 {
        if let Some((t, reg)) = Timers::select(pa) {
            return self.timers.read(t, reg);
        }
        if let Some((ch, reg)) = Dma::select(pa) {
            return self.dma.ch[ch][reg];
        }
        match pa {
            0x1D00_0000..0x1D00_0070 => self.sif.iop_read(pa - 0x1D00_0000),
            0x1F80_8200..0x1F80_8300 => self.sio2.read(pa - 0x1F80_8200),
            0x1F80_1600..0x1F80_1700 => self.usb.read(pa - 0x1F80_1600),
            crate::ilink::BASE..crate::ilink::END => crate::ilink::read(&self.regs, pa),
            // The expansion bay (DEV9): its revision (the halfword at
            // 0x146E) says a bay, 0x3x, as on every model but the first
            // Japanese ones (PCMCIA, 0x2x); its device's registers (the
            // network adapter's SPEED chip, at 0x10000000) read 0: nothing
            // plugged in. Games load the bay's driver for their online
            // modes, and wait for its answer.
            0x1F80_146C => (self.regs.get(&pa).copied().unwrap_or(0) & 0xFFFF) | 0x30 << 16,
            0x1F80_1070 => self.intc.stat,
            0x1F80_1074 => self.intc.mask,
            0x1F80_1078 => std::mem::take(&mut self.intc.ctrl),
            0x1F80_10F0 => self.dma.dpcr,
            0x1F80_10F4 => self.dma.read_dicr(false),
            0x1F80_1570 => self.dma.dpcr2,
            0x1F80_1574 => self.dma.read_dicr(true),
            0x1F80_1578 => self.dma.dmacen,
            0x1F80_157C => self.dma.dmacinten,
            0xFFFE_0130 => self.cache_ctrl,
            // ROM1 (the DVD player's ROM, on later models) and ROM2: not
            // dumped, so absent.
            0x1E00_0000..0x1E40_0000 => 0,
            _ => match self.regs.get(&pa) {
                Some(&v) => v,
                None => {
                    self.note_unknown(pa);
                    0
                }
            },
        }
    }

    /// A write to an I/O register at `pa` (word-aligned): of the bytes in
    /// `mask`, with `v` in their lanes.
    fn io_write(&mut self, pa: u32, v: u32, mask: u32) {
        if let Some((t, reg)) = Timers::select(pa) {
            return self.timers.write(t, reg, v);
        }
        if let Some((ch, reg)) = Dma::select(pa) {
            // Halfword writes keep the other half: the sound library writes
            // BCR's block size and count apart.
            let v = (self.dma.ch[ch][reg] & !mask) | (v & mask);
            self.dma.ch[ch][reg] = v;
            // A channel starts on a write of its start bit.
            let start = reg == 2 && mask & CHCR_BUSY != 0 && v & CHCR_BUSY != 0;
            // And stops on a write clearing it: an SPU2 transfer stopped so
            // (the sound library's sceSdBlockTrans stop) never completes,
            // and raises no interrupt (Sitting Ducks: its interrupt handler
            // took one for the end of a half of its looping transfer, and
            // started the next, keeping the channel busy for good). The
            // core is no longer busy with it (GTA III: its sound driver
            // stops an auto-DMA, resets the core and waits for it idle).
            if reg == 2 && mask & CHCR_BUSY != 0 && v & CHCR_BUSY == 0 && (ch == 4 || ch == 7) {
                self.dma.pending.retain(|&(c, _)| c != ch);
                self.dma.adma[usize::from(ch == 7)] = false;
                self.dma.adma_left[usize::from(ch == 7)] = 0;
                self.dma.spu2_reads[usize::from(ch == 7)] = None;
                self.spu2.dma_stopped(usize::from(ch == 7));
            }
            if reg == 2 && mask & CHCR_BUSY != 0 && v & CHCR_BUSY == 0 {
                self.channel_stopped(ch);
            }
            if start && (ch == 9 || ch == 10) {
                self.sif.log_tag(
                    if ch == 9 { "IOP start ch9" } else { "IOP start ch10" },
                    v,
                    self.dma.ch[ch][3],
                );
            }
            if start && ch != 9 && ch != 10 {
                self.note_unknown(pa);
            }
            if start && self.dma.enabled(ch) {
                self.start_channel(ch);
            }
            return;
        }
        match pa {
            0x1D00_0000..0x1D00_0070 => self.sif.iop_write(pa - 0x1D00_0000, v),
            0x1F80_8200..0x1F80_8300 => {
                self.sio2.write(pa - 0x1F80_8200, v);
                self.pump_sio2();
            }
            0x1F80_1600..0x1F80_1700 => self.usb.write(pa - 0x1F80_1600, v, &mut self.intc),
            crate::ilink::BASE..crate::ilink::END => crate::ilink::write(&mut self.regs, pa, v, &mut self.intc),
            // Written 0 to acknowledge.
            0x1F80_1070 => self.intc.stat &= v,
            0x1F80_1074 => {
                if let Some(log) = &mut self.timers.log
                    && (self.intc.mask ^ v) & (1 << irq::TIMER[5]) != 0
                {
                    log.push((5, 0xFE, v, self.timers.t[5].count));
                }
                self.intc.mask = v;
            }
            0x1F80_1078 => self.intc.ctrl = v & 1,
            0x1F80_10F0 => self.switch_channels(v, self.dma.dpcr2),
            0x1F80_10F4 => self.dma.write(false, v, &mut self.intc),
            0x1F80_1570 => self.switch_channels(self.dma.dpcr, v),
            0x1F80_1574 => self.dma.write(true, v, &mut self.intc),
            0x1F80_1578 => self.dma.dmacen = v,
            0x1F80_157C => self.dma.dmacinten = v,
            0xFFFE_0130 => self.cache_ctrl = v,
            _ => {
                if !self.regs.contains_key(&pa) && mask == u32::MAX {
                    self.note_unknown(pa);
                }
                self.regs.insert(pa, v);
            }
        }
    }

    /// A channel's start bit set, and the channel on.
    fn start_channel(&mut self, ch: usize) {
        // The SIF's move with their FIFOs (`pump_sif0`, `pump_sif1`).
        if ch == 9 || ch == 10 {
            return;
        }
        // Channels 4 and 7 (the SPU2's two cores) take time, as the sound
        // libraries expect to see them under way, and the CDVD's its
        // drive's; the others are done at once.
        if ch == 12 && !self.sio2.has_replies() {
            // SIO2's replies: once its transfer has run.
            self.dma.sio2_out_waiting = true;
        } else if ch == 11 || ch == 12 {
            self.sio2_dma(ch);
        } else if ch == 3 {
            // CDVD: blocks as the drive reads them.
            let bcr = self.dma.ch[3][1];
            self.dma.cdvd_bytes = 4 * u64::from((bcr & 0xFFFF).max(1)) * u64::from((bcr >> 16).max(1));
            self.pump_cdvd();
        } else if ch == 4 || ch == 7 {
            self.spu2_dma(ch);
        } else {
            self.dma.complete(ch, &mut self.intc);
        }
    }

    /// A channel's start bit cleared: the next transfer begins afresh, a
    /// SIF chain by reading a tag. (Left as it was, a chain cut off by an
    /// IOP restart would take the next one's first words for the rest of
    /// its packet.)
    fn channel_stopped(&mut self, ch: usize) {
        match ch {
            3 => self.dma.cdvd_bytes = 0,
            9 => {
                // The FIFO holds whole quadwords.
                while self.dma.sif0_fill != 0 {
                    self.push_sif0(0);
                }
                self.dma.sif0_words = 0;
                self.dma.sif0_pad = 0;
                self.dma.sif0_end = false;
                self.dma.sif0_held = 0;
            }
            10 => {
                // What has come of the packet goes with it.
                let n = (self.dma.sif1_words as usize).min(self.sif.sif1.len());
                self.sif.sif1.drain(..n);
                self.dma.sif1_words = 0;
                self.dma.sif1_end = false;
            }
            12 => self.dma.sio2_out_waiting = false,
            _ => {}
        }
    }

    /// Writes DPCR and DPCR2: a channel started while off begins once on.
    fn switch_channels(&mut self, dpcr: u32, dpcr2: u32) {
        let before: [bool; 14] = std::array::from_fn(|ch| self.dma.enabled(ch));
        (self.dma.dpcr, self.dma.dpcr2) = (dpcr, dpcr2);
        for (ch, was) in before.into_iter().enumerate() {
            if !was && self.dma.enabled(ch) && self.dma.ch[ch][2] & CHCR_BUSY != 0 && !self.dma.under_way(ch) {
                self.start_channel(ch);
            }
        }
    }

    /// SIO2's DMA: channel 11 brings the bytes to send, channel 12 takes
    /// the replies (once the transfer has run); a block per command.
    fn sio2_dma(&mut self, ch: usize) {
        let bcr = self.dma.ch[ch][1];
        let size = 4 * (bcr & 0xFFFF).max(1);
        let blocks = (bcr >> 16).max(1);
        let madr = self.dma.ch[ch][0];
        for b in 0..blocks {
            let start = madr.wrapping_add(b * size);
            let at = |k: u32| (start.wrapping_add(k) as usize) & (IOP_RAM_SIZE - 1);
            if ch == 11 {
                let block: Vec<u8> = (0..size).map(|k| self.ram[at(k)]).collect();
                self.sio2.push_block(&block);
            } else {
                let block = self.sio2.pop_block(size as usize);
                for (k, v) in block.into_iter().enumerate() {
                    self.ram[at(k as u32)] = v;
                }
                self.wrote_ram(at(0), size as usize);
            }
        }
        self.dma.ch[ch][0] = madr.wrapping_add(blocks * size);
        self.dma.complete(ch, &mut self.intc);
    }

    /// The SPU2's DMA (channel 4: core 0, 7: core 1): into sound memory (it
    /// takes time), out of it, or to the core's sound data input
    /// (auto-DMA: done once the core is ready for more).
    fn spu2_dma(&mut self, ch: usize) {
        let core = usize::from(ch == 7);
        self.spu2.dma_started(core);
        let bcr = self.dma.ch[ch][1];
        let words = u64::from((bcr >> 16).max(1)) * u64::from((bcr & 0xFFFF).max(1));
        let madr = self.dma.ch[ch][0] as usize;
        let len = 4 * words as usize;
        let at = |k: usize| (madr + k) & (IOP_RAM_SIZE - 1);
        if let Some(log) = &mut self.cdvd.read_log {
            let kind = u32::from(self.spu2.auto_dma(core)) | u32::from(self.spu2.dma_reads(core)) << 1;
            log.push((0xFD, madr as u32, bcr, ch as u32, kind));
        }
        if self.spu2.dma_reads(core) {
            let start = self.spu2.dma_read(core, len);
            self.dma.spu2_reads[core] = Some((madr, start, len));
        } else if self.spu2.auto_dma(core) {
            self.dma.adma[core] = true;
            self.dma.adma_left[core] = len as u32;
            if self.spu2.adma_wants(core) {
                self.adma_block(core);
            }
            return;
        } else {
            let data: Vec<u8> = (0..len).map(|k| self.ram[at(k)]).collect();
            self.spu2.dma_write(core, &data);
        }
        self.dma.pending.push((ch, (words * SPU2_DMA_CYCLES_PER_WORD).max(64)));
    }

    /// Auto-DMA: the core wants more, the next block of its transfer
    /// (256 samples a side), MADR past it, as the console moves it; the
    /// transfer is done with its last block. Sound drivers time the SPU2
    /// by where MADR is (GTA: Vice City's waits for core 1's output to
    /// change, a few times, and looks where its transfer to core 0 is: on
    /// a half's edge, it looks again).
    fn adma_block(&mut self, core: usize) {
        let ch = if core == 0 { 4 } else { 7 };
        let n = (self.dma.adma_left[core] as usize).min(ADMA_BYTES);
        if n > 0 {
            let madr = self.dma.ch[ch][0] as usize;
            let data: Vec<u8> = (0..n).map(|k| self.ram[(madr + k) & (IOP_RAM_SIZE - 1)]).collect();
            self.spu2.adma_write(core, &data);
            self.dma.ch[ch][0] = (madr + n) as u32;
            self.dma.adma_left[core] -= n as u32;
        }
        if self.dma.adma_left[core] == 0 {
            self.dma.adma[core] = false;
            self.spu2.dma_done(core);
            self.dma.complete(ch, &mut self.intc);
        }
    }

    /// Channel 12, waiting for SIO2's transfer: done once it has run.
    fn pump_sio2(&mut self) {
        if self.dma.sio2_out_waiting && self.sio2.has_replies() {
            self.dma.sio2_out_waiting = false;
            self.sio2_dma(12);
        }
    }

    /// Moves the blocks the CDVD has read into memory, through channel 3
    /// when it is under way; completes it once it has moved all it was
    /// set for.
    fn pump_cdvd(&mut self) {
        while self.dma.enabled(3) && self.dma.ch[3][2] & CHCR_BUSY != 0 && self.dma.cdvd_bytes > 0 {
            let Some(block) = self.cdvd.blocks.pop_front() else {
                return;
            };
            let n = (block.len() as u64).min(self.dma.cdvd_bytes) as usize;
            let madr = self.dma.ch[3][0];
            for (k, &b) in block[..n].iter().enumerate() {
                self.ram[(madr as usize + k) & (IOP_RAM_SIZE - 1)] = b;
            }
            self.wrote_ram(madr as usize, n);
            self.dma.ch[3][0] = madr.wrapping_add(n as u32);
            self.dma.cdvd_bytes -= n as u64;
            if self.dma.cdvd_log.len() == 64 {
                self.dma.cdvd_log.pop_front();
            }
            self.dma.cdvd_log.push_back((madr, block.len(), self.dma.ch[3][1]));
            if let Some(log) = &mut self.cdvd.read_log {
                log.push((0xFF, madr, n as u32, self.dma.ch[3][1], self.cdvd.blocks.len() as u32));
            }
            if self.dma.cdvd_bytes == 0 {
                self.dma.complete(3, &mut self.intc);
            }
        }
    }

    // --- SIF transfers, IOP side ----------------------------------------------

    fn ram_word(&self, addr: u32) -> u32 {
        let at = (addr as usize) & (IOP_RAM_SIZE - 1) & !3;
        u32::from_le_bytes(self.ram[at..at + 4].try_into().unwrap_or_default())
    }

    fn set_ram_word(&mut self, addr: u32, v: u32) {
        let at = (addr as usize) & (IOP_RAM_SIZE - 1) & !3;
        self.ram[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self.wrote_ram(at, 4);
    }

    /// SIF0 (channel 9): IOP memory into the FIFO, by chain of tags in IOP
    /// memory. Each tag is 16 bytes: the IOP tag (address and flags, word
    /// count), then the EE's DMA tag, which goes into the FIFO first, as a
    /// whole quadword with the next IOP tag. The EE takes whole quadwords:
    /// a block whose words don't make some up repeats, after its data, the
    /// words in the same places of the last whole quadword (a PS2 test that
    /// PCSX2 records: after one word, the EE tag's address and the next IOP
    /// tag). Some games keep variables next to a one-word reply buffer and
    /// need those (True Crime: Streets of LA's stream flag, D130).
    /// Returns whether anything moved.
    pub fn pump_sif0(&mut self) -> bool {
        let mut moved = false;
        while self.dma.enabled(9) && self.dma.ch[9][2] & CHCR_BUSY != 0 {
            // The channel is done once its last word is in the FIFO, room
            // or not; when the IOP can take the interrupt (see
            // `interruptible`).
            if self.dma.sif0_words == 0 && self.dma.sif0_pad == 0 && self.dma.sif0_end {
                if !self.interruptible() && self.dma.sif0_held < SIF0_HOLD {
                    self.dma.sif0_held += 1;
                    break;
                }
                self.dma.sif0_held = 0;
                self.dma.sif0_end = false;
                self.dma.complete(9, &mut self.intc);
                return true;
            }
            if self.sif.sif0_space() == 0 {
                break;
            }
            if self.dma.sif0_words == 0 && self.dma.sif0_pad > 0 {
                let w = self.dma.sif0_last[self.dma.sif0_fill as usize & 3];
                self.dma.sif0_pad -= 1;
                self.push_sif0(w);
                moved = true;
                continue;
            }
            if self.dma.sif0_words == 0 {
                if self.sif.sif0_space() < 4 {
                    break;
                }
                let tadr = self.dma.ch[9][3];
                let tag = self.ram_word(tadr);
                let words = self.ram_word(tadr + 4);
                self.sif.log_tag("IOP sif0", tag, words);
                let ee = [self.ram_word(tadr + 8), self.ram_word(tadr + 12)];
                let first: [u32; 4] = std::array::from_fn(|k| self.ram_word((tag & 0xFF_FFFF) + 4 * k as u32));
                let more: [u32; 4] = std::array::from_fn(|k| self.ram_word((tag & 0xFF_FFFF) + 16 + 4 * k as u32));
                if let Some(log) = &mut self.cdvd.read_log {
                    log.push((0xFE, tag, words, ee[1], ee[0]));
                    if words <= 16 {
                        log.push((0xFC, first[0], first[1], first[2], first[3]));
                        log.push((0xFC, more[0], more[1], more[2], more[3]));
                    }
                }
                for k in 0..4 {
                    let w = self.ram_word(tadr + 8 + 4 * k);
                    self.sif.sif0_out.push(w);
                    self.dma.sif0_last[k as usize] = w;
                }
                self.dma.sif0_fill = 0;
                if words <= 16 {
                    let p: Vec<u32> = (0..words).map(|k| self.ram_word((tag & 0xFF_FFFF) + 4 * k)).collect();
                    self.sif.log_packet("IOP->EE", p);
                }
                self.dma.ch[9][3] = tadr.wrapping_add(16);
                self.dma.ch[9][0] = tag & 0x00FF_FFFF;
                self.dma.sif0_words = words & 0xF_FFFF;
                self.dma.sif0_pad = self.dma.sif0_words.wrapping_neg() & 3;
                self.dma.sif0_end = tag & TAG_END != 0;
                moved = true;
                continue;
            }
            let madr = self.dma.ch[9][0];
            let w = self.ram_word(madr);
            self.push_sif0(w);
            self.dma.ch[9][0] = madr.wrapping_add(4);
            self.dma.sif0_words -= 1;
            // A block done inside the chain: its interrupt, if it and the
            // channel ask for one. The tag is behind TADR.
            if self.dma.sif0_words == 0
                && !self.dma.sif0_end
                && self.dma.tag_interrupts(9)
                && self.ram_word(self.dma.ch[9][3].wrapping_sub(16)) & TAG_IRQ != 0
            {
                self.dma.interrupt(9, &mut self.intc);
            }
            moved = true;
        }
        moved
    }

    /// Whether the IOP would take an interrupt now: I_CTRL is not held
    /// (`CpuSuspendIntr` reads it, which clears it). sifman's
    /// `sceSifSetDma` runs so, and takes channel 9 idle for its interrupt
    /// handled: it starts the next chain itself, and the finished chain's
    /// callbacks are never run. A SIF0 transfer finishing in that window
    /// is rare on the console; with the IOP's FIFO room counted per epoch,
    /// a long transfer ends at a slice's end, anywhere (Jak II: OVERLORD's
    /// 0x990-byte reply, then waiting for its callback for good). Held a
    /// few slices at most (`SIF0_HOLD`): code may wait for the end with its
    /// interrupts off (Yetisports Arctic Adventures, after its camera's
    /// driver starts).
    fn interruptible(&self) -> bool {
        self.intc.ctrl != 0
    }

    /// A word of a SIF0 block into the FIFO (see `pump_sif0`).
    fn push_sif0(&mut self, w: u32) {
        self.sif.push_sif0(w);
        let d = &mut self.dma;
        d.sif0_part[d.sif0_fill as usize & 3] = w;
        d.sif0_fill += 1;
        if d.sif0_fill == 4 {
            d.sif0_last = d.sif0_part;
            d.sif0_fill = 0;
        }
    }

    /// SIF1 (channel 10): the FIFO into IOP memory. Each block starts with
    /// a 4-word IOP tag: address and flags, word count.
    pub fn pump_sif1(&mut self) -> bool {
        let mut moved = false;
        while self.dma.enabled(10) && self.dma.ch[10][2] & CHCR_BUSY != 0 {
            if self.dma.sif1_words == 0 {
                if self.dma.sif1_end {
                    self.dma.sif1_end = false;
                    self.dma.complete(10, &mut self.intc);
                    return true;
                }
                if self.sif.sif1.len() < 4 {
                    break;
                }
                let tag = self.sif.sif1.pop_front().unwrap_or(0);
                let words = self.sif.sif1.pop_front().unwrap_or(0);
                self.sif.sif1.pop_front();
                self.sif.sif1.pop_front();
                self.sif.log_tag("IOP sif1", tag, words);
                self.dma.ch[10][0] = tag & 0x00FF_FFFF;
                self.dma.sif1_words = (words + 3) & !3;
                // The console likely goes on past an interrupt; sifcmd's
                // handler restarts the channel at each, whatever it is
                // doing, so ours waits for it there.
                self.dma.sif1_end = tag & TAG_END != 0 || (tag & TAG_IRQ != 0 && self.dma.tag_interrupts(10));
                moved = true;
                continue;
            }
            let Some(w) = self.sif.sif1.pop_front() else { break };
            let madr = self.dma.ch[10][0];
            self.set_ram_word(madr, w);
            self.sif.sif1_words += 1;
            self.dma.ch[10][0] = madr.wrapping_add(4);
            self.dma.sif1_words -= 1;
            if self.dma.sif1_words == 0 {
                let start = madr.wrapping_sub(60);
                let p: Vec<u32> = (0..16).map(|k| self.ram_word(start + 4 * k)).collect();
                self.sif.log_packet("EE->IOP", p);
            }
            moved = true;
        }
        moved
    }
}

fn physical(addr: u32) -> u32 {
    if addr == 0xFFFE_0130 { addr } else { addr & 0x1FFF_FFFF }
}

impl CpuBus for IopBus {
    const TIMED: bool = false;
    fn fetch(&mut self, addr: u32) -> u32 {
        u32::from_le_bytes(self.read(addr))
    }
    fn load8(&mut self, addr: u32) -> u8 {
        self.read::<1>(addr)[0]
    }
    fn load16(&mut self, addr: u32) -> u16 {
        u16::from_le_bytes(self.read(addr))
    }
    fn load32(&mut self, addr: u32) -> u32 {
        u32::from_le_bytes(self.read(addr))
    }
    fn store8(&mut self, addr: u32, v: u8) {
        self.write(addr, [v]);
    }
    fn store16(&mut self, addr: u32, v: u16) {
        self.write(addr, v.to_le_bytes());
    }
    fn store32(&mut self, addr: u32, v: u32) {
        self.write(addr, v.to_le_bytes());
    }
    fn icache_enabled(&self) -> bool {
        self.cache_ctrl & 0x800 != 0
    }
    fn irq_active(&self) -> bool {
        self.intc.line()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A channel finishing while the master enable is off sets its flag
    /// only; turning the enable back on raises the interrupt (DICR bit 31
    /// rises), as the IOP's kernel needs when it toggles the enable (Jak 3
    /// waited forever for an EE reply otherwise).
    #[test]
    fn dma_interrupt_when_the_master_enable_returns() {
        let mut dma = Dma::default();
        let mut intc = Intc::default();
        // SIF1 (channel 10) enabled in DICR2; the master enable off.
        dma.write(true, 1 << (16 + 3), &mut intc);
        dma.complete(10, &mut intc);
        assert_eq!(dma.dicr2 & (1 << 27), 1 << 27);
        assert_eq!(intc.stat, 0);
        dma.write(false, 1 << 23, &mut intc);
        assert_eq!(intc.stat, 1 << irq::DMA);
        assert_ne!(dma.read_dicr(false) & (1 << 31), 0);
        // Written again with the flag still up: no new interrupt.
        intc.stat = 0;
        dma.write(false, 1 << 23, &mut intc);
        assert_eq!(intc.stat, 0);
        // The flag cleared (written 1): bit 31 falls.
        dma.write(true, (1 << (16 + 3)) | (1 << 27), &mut intc);
        assert_eq!(dma.read_dicr(false) & (1 << 31), 0);
    }

    #[test]
    fn timers_interrupt_once_or_repeatedly() {
        let mut timers = Timers::default();
        let mut intc = Intc::default();
        // Timer 5: target 100, interrupt on target, zero return, repeat.
        timers.write(5, 8, 100);
        timers.write(5, 4, MODE_IRQ_TARGET | MODE_ZERO_RETURN | MODE_REPEAT);
        timers.advance(100, 0, &mut intc);
        assert_eq!(intc.stat, 1 << 16);
        assert_eq!(timers.read(5, 0), 0);
        intc.stat = 0;
        timers.advance(100, 0, &mut intc);
        assert_eq!(intc.stat, 1 << 16);
        // Timer 0, one-shot: only once.
        timers.write(0, 8, 10);
        timers.write(0, 4, MODE_IRQ_TARGET | MODE_ZERO_RETURN);
        intc.stat = 0;
        timers.advance(10, 0, &mut intc);
        timers.advance(10, 0, &mut intc);
        assert_eq!(intc.stat & (1 << 4), 1 << 4);
        assert_ne!(timers.read(0, 4) & MODE_TARGET_REACHED, 0);
        assert_eq!(timers.read(0, 4) & MODE_TARGET_REACHED, 0);
    }

    /// Every channel on, as the modules that use them set them.
    fn channels_on(bus: &mut IopBus) {
        bus.store32(0xBF80_10F0, 0x0888_8888);
        bus.store32(0xBF80_1570, 0x0088_8888);
    }

    /// A tag at `at` for SIF0: `words` at `from`, all of value `v`.
    fn sif0_tag(bus: &mut IopBus, at: u32, flags: u32, from: u32, words: u32, v: u32) {
        for (k, w) in [flags | from, words, v, 0].into_iter().enumerate() {
            bus.store32(at + 4 * k as u32, w);
        }
        for k in 0..words {
            bus.store32(from + 4 * k, v);
        }
    }

    /// Bit 30 in the middle of a chain interrupts when DICR2 asks for it,
    /// and the chain goes on to its end tag either way.
    #[test]
    fn sif0_goes_on_past_an_interrupt_tag() {
        for asked in [false, true] {
            let mut bus = IopBus::new(&[]);
            channels_on(&mut bus);
            sif0_tag(&mut bus, 0x1000, TAG_IRQ, 0x2000, 8, 0x11);
            sif0_tag(&mut bus, 0x1010, TAG_END, 0x3000, 4, 0x22);
            bus.store32(0xBF80_10F4, 1 << 23);
            bus.store32(0xBF80_1574, 1 << (16 + 2) | u32::from(asked) << 9);
            bus.store32(0xBF80_1078, 1);
            bus.store32(0xBF80_152C, 0x1000);
            bus.store32(0xBF80_1528, CHCR_BUSY | 0x701);
            // Room for the first block, not the second.
            bus.sif.sif0_room = 12;
            bus.pump_sif0();
            assert_ne!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
            assert_eq!(bus.intc.stat != 0, asked);
            bus.sif.sif0_room = 64;
            bus.pump_sif0();
            assert_eq!(bus.sif.sif0_out.len(), 4 + 8 + 4 + 4);
            assert_eq!(bus.sif.sif0_out[16..], [0x22; 4]);
            assert_eq!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
            assert_eq!(bus.intc.stat, 1 << irq::DMA);
        }
    }

    /// SIF1 stops at an interrupt tag for sifcmd to restart it, if DICR2
    /// asks for the interrupt; otherwise it goes on.
    #[test]
    fn sif1_waits_at_an_interrupt_tag_if_asked() {
        for asked in [false, true] {
            let mut bus = IopBus::new(&[]);
            channels_on(&mut bus);
            bus.store32(0xBF80_1574, 1 << (16 + 3) | u32::from(asked) << 10);
            bus.sif.sif1.extend([TAG_IRQ | 0x3000, 4, 0, 0, 1, 2, 3, 4]);
            bus.sif.sif1.extend([TAG_END | 0x4000, 4, 0, 0, 5, 6, 7, 8]);
            bus.store32(0xBF80_1538, CHCR_BUSY | 0x300);
            bus.pump_sif1();
            assert_eq!(bus.load32(0x300C), 4);
            assert_eq!(bus.load32(0x400C), if asked { 0 } else { 8 });
            assert_eq!(bus.dma.ch[10][2] & CHCR_BUSY, 0);
            bus.store32(0xBF80_1538, CHCR_BUSY | 0x300);
            bus.pump_sif1();
            assert_eq!(bus.load32(0x400C), 8);
        }
    }

    /// A SIF chain stopped inside a packet (an IOP restart) leaves nothing
    /// of it to the next one.
    #[test]
    fn a_stopped_sif_chain_starts_afresh() {
        let mut bus = IopBus::new(&[]);
        channels_on(&mut bus);
        bus.store32(0xBF80_1078, 1);
        sif0_tag(&mut bus, 0x1000, TAG_END, 0x2000, 64, 0x11);
        sif0_tag(&mut bus, 0x1100, TAG_END, 0x3000, 4, 0x22);
        bus.store32(0xBF80_152C, 0x1000);
        bus.store32(0xBF80_1528, CHCR_BUSY | 0x701);
        bus.sif.sif0_room = 16;
        bus.pump_sif0();
        assert_eq!(bus.dma.sif0_words, 64 - 12);
        bus.store32(0xBF80_1528, 0);
        bus.sif.sif0_out.clear();
        bus.store32(0xBF80_152C, 0x1100);
        bus.store32(0xBF80_1528, CHCR_BUSY | 0x701);
        bus.pump_sif0();
        assert_eq!(bus.sif.sif0_out.len(), 8);
        assert_eq!(bus.sif.sif0_out[0], 0x22);
        assert_eq!(bus.sif.sif0_out[4..], [0x22; 4]);
        assert_eq!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
        // SIF1: a packet of 8 words, 4 of them come.
        bus.sif.sif1.extend([TAG_END | 0x4000, 8, 0, 0, 1, 1, 1, 1]);
        bus.store32(0xBF80_1538, CHCR_BUSY | 0x300);
        bus.pump_sif1();
        assert_eq!(bus.dma.sif1_words, 4);
        bus.store32(0xBF80_1538, 0);
        bus.sif.sif1.extend([TAG_END | 0x5000, 4, 0, 0, 2, 2, 2, 2]);
        bus.store32(0xBF80_1538, CHCR_BUSY | 0x300);
        bus.pump_sif1();
        assert_eq!(bus.load32(0x500C), 2);
        assert_eq!(bus.load32(0x4010), 0);
        assert_eq!(bus.dma.ch[10][2] & CHCR_BUSY, 0);
    }

    /// A channel started while off in DPCR or DPCR2 moves nothing until it
    /// is switched on, and then begins once.
    #[test]
    fn a_channel_started_while_off_waits() {
        let mut bus = IopBus::new(&[]);
        bus.store32(0xBF80_10F4, 1 << 20 | 1 << 23);
        bus.store32(0xBF80_10C4, 0x0001_0010);
        bus.store32(0xBF80_10C8, CHCR_BUSY | 0x0201);
        bus.sif.sif1.extend([TAG_END | 0x3000, 4, 0, 0, 1, 2, 3, 4]);
        bus.store32(0xBF80_1538, CHCR_BUSY | 0x300);
        bus.advance(1_000_000, 0);
        assert!(!bus.pump_sif1());
        assert_ne!(bus.dma.ch[4][2] & CHCR_BUSY, 0);
        assert_eq!(bus.dma.dicr & (1 << 28), 0);
        channels_on(&mut bus);
        assert_eq!(bus.dma.pending.len(), 1);
        // Off and on again: not begun twice.
        bus.store32(0xBF80_10F0, 0);
        channels_on(&mut bus);
        assert_eq!(bus.dma.pending.len(), 1);
        bus.advance(1_000_000, 0);
        assert_eq!(bus.dma.ch[4][2] & CHCR_BUSY, 0);
        assert_ne!(bus.dma.dicr & (1 << 28), 0);
        assert!(bus.pump_sif1());
        assert_eq!(bus.load32(0x300C), 4);
    }

    /// The sound library writes an SPU2 channel's BCR as two halfwords,
    /// block size then count: both stay (GTA III's movie sound took a
    /// sixteenth of its data per transfer, and the movie skipped ahead to
    /// keep up). A halfword write to CHCR's low half starts nothing.
    #[test]
    fn dma_registers_take_halfwords() {
        let mut bus = IopBus::new(&[]);
        channels_on(&mut bus);
        bus.store16(0xBF80_10C4, 16);
        bus.store16(0xBF80_10C6, 0xC0);
        assert_eq!(bus.dma.ch[4][1], 0x00C0_0010);
        bus.store16(0xBF80_10C8, 0x0201);
        assert_eq!(bus.dma.ch[4][2], 0x0201);
        bus.store32(0xBF80_10C0, 0x1000);
        bus.store16(0xBF80_10CA, (CHCR_BUSY >> 16) as u16);
        assert_eq!(bus.dma.ch[4][2], CHCR_BUSY | 0x0201);
    }

    /// Auto-DMA moves a block (1024 bytes) at a time, MADR going past
    /// each: the first at once into a core that has nothing, then one each
    /// time the core's output crosses 256 samples; the transfer completes
    /// with its last.
    #[test]
    fn auto_dma_moves_a_block_at_a_time() {
        let mut bus = IopBus::new(&[]);
        channels_on(&mut bus);
        bus.store32(0xBF80_10F4, 1 << 20 | 1 << 23);
        // Core 0's ADMAS: auto-DMA to its sound data input.
        bus.store16(0xBF90_01B0, 1);
        // 2048 bytes (16 words, 32 blocks).
        let start = |bus: &mut IopBus, madr: u32| {
            bus.store32(0xBF80_10C0, madr);
            bus.store32(0xBF80_10C4, 0x0020_0010);
            bus.store32(0xBF80_10C8, CHCR_BUSY | 0x0201);
        };
        start(&mut bus, 0x1000);
        assert_eq!(bus.dma.ch[4][0], 0x1400);
        bus.advance(255 * 768, 0);
        assert_eq!(bus.dma.ch[4][0], 0x1400);
        assert_ne!(bus.dma.ch[4][2] & CHCR_BUSY, 0);
        bus.advance(768, 0);
        assert_eq!(bus.dma.ch[4][0], 0x1800);
        assert_eq!(bus.dma.ch[4][2] & CHCR_BUSY, 0);
        assert_ne!(bus.dma.dicr & (1 << 28), 0);
        // The next half, the core still playing the last block: it waits
        // for the next boundary.
        start(&mut bus, 0x1800);
        assert_eq!(bus.dma.ch[4][0], 0x1800);
        bus.advance(255 * 768, 0);
        assert_eq!(bus.dma.ch[4][0], 0x1800);
        bus.advance(768, 0);
        assert_eq!(bus.dma.ch[4][0], 0x1C00);
        // Stopped, ADMAS off and on, started again: the core's samples
        // went, the first block moves at once.
        bus.store32(0xBF80_10C8, 0x0201);
        bus.store16(0xBF90_01B0, 0);
        bus.store16(0xBF90_01B0, 1);
        start(&mut bus, 0x1800);
        assert_eq!(bus.dma.ch[4][0], 0x1C00);
    }

    /// An SPU2 transfer stopped by clearing its start bit never completes:
    /// no interrupt flag, nothing left pending, the core not left busy.
    #[test]
    fn a_stopped_spu2_transfer_raises_nothing() {
        let mut bus = IopBus::new(&[]);
        channels_on(&mut bus);
        // Channel 4's interrupt, and the master enable.
        bus.store32(0xBF80_10F4, 1 << 20 | 1 << 23);
        bus.store32(0xBF80_10C0, 0x1000);
        bus.store32(0xBF80_10C4, 0x00C0_0010);
        bus.store32(0xBF80_10C8, CHCR_BUSY | 0x0201);
        assert_eq!(bus.dma.pending.len(), 1);
        assert_ne!(bus.spu2.read16(0x344) & 0x400, 0);
        bus.store32(0xBF80_10C8, 0x0201);
        assert!(bus.dma.pending.is_empty());
        assert_eq!(bus.spu2.read16(0x344) & 0x7FF, 0);
        bus.advance(1_000_000, 0);
        assert_eq!(bus.dma.dicr & (1 << 28), 0);
        assert_eq!(bus.dma.ch[4][2] & CHCR_BUSY, 0);
    }

    #[test]
    fn interrupt_control_clears_on_read() {
        let mut bus = IopBus::new(&[]);
        bus.store32(0xBF80_1074, 1);
        bus.store32(0xBF80_1078, 1);
        bus.intc.raise(0);
        assert!(bus.irq_active());
        assert_eq!(bus.load32(0xBF80_1078), 1);
        assert!(!bus.irq_active());
    }

    #[test]
    fn sif0_chain_and_sif1_blocks() {
        let mut bus = IopBus::new(&[]);
        channels_on(&mut bus);
        // SIF0: one tag at 0x1000, ending, with 2 words at 0x2000; the
        // quadword's last two come from the tag's (the next IOP tag's).
        bus.store32(0x1000, 0x8000_2000);
        bus.store32(0x1004, 2);
        bus.store32(0x1008, 0xAAAA_0001);
        bus.store32(0x100C, 0x0050_0000);
        bus.store32(0x1010, 0x3333);
        bus.store32(0x1014, 0x4444);
        bus.store32(0x2000, 0x11);
        bus.store32(0x2004, 0x22);
        bus.store32(0x2008, 0x99);
        bus.dma.dicr = (1 << 23) | (1 << 16);
        bus.dma.dicr2 = 1 << (16 + 2);
        bus.store32(0xBF80_152C, 0x1000);
        bus.store32(0xBF80_1528, CHCR_BUSY);
        bus.sif.sif0_room = 32;
        assert!(bus.pump_sif0());
        let words = std::mem::take(&mut bus.sif.sif0_out);
        assert_eq!(
            words,
            [0xAAAA_0001, 0x0050_0000, 0x3333, 0x4444, 0x11, 0x22, 0x3333, 0x4444]
        );
        // Not while the IOP holds its interrupts off (`interruptible`), for
        // a few slices (the first one above).
        for _ in 1..SIF0_HOLD {
            bus.pump_sif0();
            assert_ne!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
        }
        bus.pump_sif0();
        assert_eq!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
        assert_eq!(bus.intc.stat, 1 << irq::DMA);
        // Ended at once when the IOP would take the interrupt.
        bus.intc.stat = 0;
        bus.store32(0xBF80_1078, 1);
        bus.store32(0xBF80_152C, 0x1000);
        bus.store32(0xBF80_1528, CHCR_BUSY);
        bus.sif.sif0_room = 32;
        bus.sif.sif0_out.clear();
        bus.pump_sif0();
        assert_eq!(bus.dma.ch[9][2] & CHCR_BUSY, 0);
        assert_eq!(bus.intc.stat, 1 << irq::DMA);
        // SIF1: a block of 4 words to 0x3000.
        bus.sif.sif1.extend([0x8000_3000, 4, 0, 0, 1, 2, 3, 4]);
        bus.store32(0xBF80_1538, CHCR_BUSY);
        bus.pump_sif1();
        assert_eq!(bus.load32(0x300C), 4);
        assert_eq!(bus.dma.ch[10][2] & CHCR_BUSY, 0);
    }
}
