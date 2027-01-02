//! The EE's memory map: RAM, BIOS ROM, scratchpad, VU memory, the IOP's RAM
//! as the EE sees it, and the hardware registers.
//!
//! Addresses here are physical: the CPU translates its virtual addresses
//! first (see `ee::tlb`). The scratchpad, which only the TLB maps, has a
//! physical address of its own here: [`SCRATCHPAD`].

use std::collections::BTreeMap;

use crate::gif::Gif;
use crate::gs::Gs;
use crate::intc::{Intc, Interrupt};
use crate::iop::IopBus;
use crate::sif::SifPort;
use crate::timers::Timers;
use crate::vif::{Direct, Vif};
use crate::vu::Vu;
use crate::vu1q::Why;

/// The scratchpad channels' interleave sizes: skip (bits 0-7) and
/// transfer (bits 16-23), in quadwords.
const D_SQWC: u32 = 0x1000_E030;
/// The memory FIFO's ring buffer: its size, as a mask of quadword
/// addresses (RBSR), and where it is (RBOR).
const D_RBSR: u32 = 0x1000_E040;
const D_RBOR: u32 = 0x1000_E050;

pub const RAM_SIZE: usize = 32 * 1024 * 1024;
/// Writes to compiled code are watched by lines of this many bytes.
pub const CODE_LINE: usize = 64;
pub const BIOS_SIZE: usize = crate::bios::BIOS_SIZE;
pub const SCRATCHPAD_SIZE: usize = 16 * 1024;
/// Where the scratchpad is, for this bus: past the 512 MiB of physical
/// addresses, which nothing else uses.
pub const SCRATCHPAD: u32 = 0x2000_0000;

/// EE cycles per second (294.912 MHz); the bus runs at half that.
pub const EE_CLOCK: u64 = 294_912_000;
/// NTSC: a frame and a scanline, in EE cycles.
pub const FRAME_CYCLES: u64 = EE_CLOCK / 60;
const LINE_CYCLES: u64 = FRAME_CYCLES / 262;

/// Slices (of 512 EE cycles) VU1's work writing an unmasked SIGNAL may run
/// beside the EE before the EE waits for it (`Bus::advance`): 256 is about
/// 0.4 ms of the console's time, well under the frame that broke Tony
/// Hawk's Proving Ground (D179), and less than the console's VU1 takes for
/// Downhill Jam's work between two (D287).
const SIGNAL_LATE: u32 = 256;

/// The same for VU1's programs with their T bits interrupting: 4096 EE
/// cycles, 14 µs, no more than a console takes to move a short list and run
/// its program. With the interrupt there at once, The Sims stopped: it came
/// before the thread that had started the list was done noting it.
const T_LATE: u32 = 8;

/// The vertical blank starts with line 240.
const VBLANK_START: u64 = LINE_CYCLES * 240;
/// PAL: 50 fields a second, of 312.5 lines (15,625 a second); the
/// vertical blank starts after 288.
pub const PAL_FRAME_CYCLES: u64 = EE_CLOCK / 50;
const PAL_LINE_CYCLES: u64 = EE_CLOCK / 15_625;
const PAL_VBLANK_START: u64 = PAL_LINE_CYCLES * 288;

// Hardware registers.
pub const INTC_STAT: u32 = 0x1000_F000;
/// The GS's CSR.
pub const GS_CSR: u32 = 0x1200_1000;
const INTC_MASK: u32 = 0x1000_F010;
const SIO_ISR: u32 = 0x1000_F130;
const SIO_TXFIFO: u32 = 0x1000_F180;
const MCH_RICM: u32 = 0x1000_F430;
const MCH_DRD: u32 = 0x1000_F440;
const MCH_STATUS: u32 = 0x1000_F410;
const D_ENABLER: u32 = 0x1000_F520;
const D_ENABLEW: u32 = 0x1000_F590;
const D_CTRL: u32 = 0x1000_E000;
const D_STAT: u32 = 0x1000_E010;
/// The GIF's mode (path 3's mask, intermittent mode) and status.
const GIF_MODE: u32 = 0x1000_3010;
const GIF_STAT: u32 = 0x1000_3020;
/// The GIF's DMA channel (2).
const GIF_BASE: u32 = 0x1000_A000;
const D_PCR: u32 = 0x1000_E020;
/// RDRAM chips: 2 × 16 MiB.
const RDRAM_DEVICES: u32 = 2;

/// The RDRAM controller, which the BIOS initialises at reset.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Mch {
    ricm: u32,
    drd: u32,
    sdevid: u32,
}

impl Mch {
    fn write_ricm(&mut self, value: u32) {
        // SA = INIT, SOP = 1, SIO repeater cleared: device numbering restarts.
        if (value >> 16) & 0xFFF == 0x21 && (value >> 6) & 0xF == 1 && (self.drd >> 7) & 1 == 0 {
            self.sdevid = 0;
        }
        // Never busy.
        self.ricm = value & !0x8000_0000;
    }

    fn read_drd(&mut self) -> u32 {
        if (self.ricm >> 6) & 0xF != 0 {
            return 0;
        }
        match (self.ricm >> 16) & 0xFFF {
            // INIT: each device answers once.
            0x21 if self.sdevid < RDRAM_DEVICES => {
                self.sdevid += 1;
                0x1F
            }
            // CNFGA, CNFGB: the devices' configuration.
            0x23 => 0x0D0D,
            0x24 => 0x0090,
            // DEVID.
            0x40 => self.ricm & 0x1F,
            _ => 0,
        }
    }
}

/// `Bus::value_watch`: the value, and its stores by EE instruction: PC →
/// (last address, count).
pub type ValueWatch = (u32, BTreeMap<u32, (u32, u64)>);

/// `Bus::addr_watch`: the range, and its stores by EE instruction: PC →
/// (last address, count).
pub type AddrWatch = (u32, u32, BTreeMap<u32, (u32, u64)>);

/// `Bus::tag_watch`: the channel, the range, and the tags read: (TADR, tag).
pub type TagWatch = (u32, u32, u32, Vec<(u32, u64)>);

/// `Bus::ipu_sources`: the log, (quadwords taken, address, kind and
/// values) entries; the quadwords taken so far; the next address.
pub type IpuSources = (Vec<(u64, u32, u64)>, u64, u32);

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bus {
    /// Written through `write` only, once code runs compiled from it (the
    /// writes to compiled code are watched there).
    pub ram: Box<[u8]>,
    /// RAM lines (64 bytes) holding compiled code, a bit each; and the ones
    /// written since.
    #[serde(skip)]
    code_lines: Box<[u64]>,
    #[serde(skip)]
    written_code: Vec<u32>,
    #[serde(skip)]
    pub bios: Box<[u8]>,
    pub scratchpad: Box<[u8]>,
    pub intc: Intc,
    pub timers: Timers,
    pub gs: Gs,
    pub gif: Gif,
    pub vif0: Vif,
    pub vif1: Vif,
    pub vu0: Vu,
    pub vu1: Vu,
    /// The IPU (MPEG decoder), and DMA channels 3 and 4 to and from it.
    pub ipu: Box<crate::ipu::Ipu>,
    /// The IPU that stands in for it while it runs (`take_ipu`).
    #[serde(skip)]
    ipu_spare: Option<Box<crate::ipu::Ipu>>,
    /// VU1's work, queued until something needs what it owns (`vu1q`).
    #[serde(skip)]
    pub vu1q: crate::vu1q::Vu1Queue,
    /// A VIF1 transfer's words, kept for their room (`vif1_run`).
    #[serde(skip)]
    vif1_words: Vec<u32>,
    /// CMSAR0: where VCALLMSR starts VU0.
    pub cmsar0: u32,
    /// VU1's CMSAR1, as CFC2 reads it back (its write starts VU1). Not in
    /// save states.
    #[serde(skip)]
    pub cmsar1: u32,
    /// The IOP's memory and devices, which the EE reaches too: its RAM
    /// at 0x1C000000, and the SIF.
    pub iop: IopBus,
    /// SIF transfers, EE side: the last block of the chain is under way;
    /// the DMA call stack of channel 6.
    sif0_end: bool,
    /// Source chains: the last block is under way. (Their call stacks
    /// are CHCR's ASP and the channel's ASR0 and ASR1, as on the console.)
    chain_end: [bool; 10],
    /// Unused: kept so that states keep their format (the call stacks
    /// were here, empty at each start).
    chain_stack: [Vec<u32>; 10],
    /// EE cycles not yet given to the IOP's timers.
    iop_remainder: u64,
    mch: Mch,
    d_stat: u32,
    d_enable: u32,
    /// Other hardware registers: kept as written.
    regs: HwRegs,
    #[serde(skip)]
    pub(crate) stretch: Stretch,
    /// What the kernel writes to its debug port.
    #[serde(skip)]
    pub sio_out: Vec<u8>,
    /// Accesses to unmapped addresses and unknown registers: address → count.
    #[serde(skip)]
    pub unknown: BTreeMap<u32, u64>,
    /// DMA transfers started (no transfer happens yet): channel address → count.
    #[serde(skip)]
    pub dma_starts: BTreeMap<(u32, u32), u64>,
    /// The EE's side of the SIF, while the machine runs (see `SifPort`).
    #[serde(skip)]
    pub sif: SifPort,
    /// The IOP's side in another thread, when set (see `Ps2::run`): `iop`
    /// is not used then.
    #[serde(skip)]
    pub iop_link: Option<Box<dyn crate::IopLink>>,
    /// EE cycles into the current frame.
    frame_pos: u64,
    /// EE cycles not yet given to the timers (they run at half speed).
    bus_remainder: u64,
    line_pos: u64,
    pub frames: u64,
    /// The frame count, for logs.
    ee_cycles_hint: u32,
    /// The EE's writes to D_STAT, for diagnostics.
    #[serde(skip)]
    pub d_stat_writes: Vec<u32>,
    /// VIF1's MSKPATH3 was last set by a VIF1 DMA list now done (rather
    /// than written to its FIFO by the EE): see `path3_masked`.
    #[serde(skip)]
    path3_mask_by_dma: bool,
    ba6: u32,
    /// Diagnostics, when set: where channel 4 took the IPU's input from,
    /// as (quadwords taken before, address, 0) at each jump, (taken, TADR,
    /// tag) at each tag, (taken, MADR, CHCR | the next address before << 32
    /// | 1 << 63) at each start; and
    /// the quadwords taken so far, the next address.
    #[serde(skip)]
    pub ipu_sources: Option<IpuSources>,
    /// Diagnostics: lines of 64 bytes whose writes go into `ipu_sources`
    /// (taken, address, low 32 bits | 1 << 61).
    #[serde(skip)]
    pub ipu_watch: Vec<u32>,
    /// The EE instruction of the last store (by the interpreter), for
    /// diagnostics.
    #[serde(skip)]
    pub store_pc: u32,
    /// Diagnostics: a 32-bit value whose stores (in any word of the data)
    /// are counted by EE instruction: PC → (last address, count).
    #[serde(skip)]
    pub value_watch: Option<ValueWatch>,
    /// Path 3 moved data in this slice: GIF_STAT shows it under way (OPH,
    /// APATH 3) until the slice ends. Its DMA moves at once here, but
    /// takes time on a console, and games wait to see it under way. Not in
    /// save states but by `carried`.
    #[serde(skip)]
    path3_seen: bool,
    /// Slices VU1's work that interrupts has waited (`advance`). In save
    /// states since format 16 (see `Ps2::save_core`).
    #[serde(skip)]
    pub(crate) signal_late: u32,
    /// Path 3 let go by VIF1's MSKPATH3 (`vif1`): it moves a packet group
    /// (to EOP) at a time, there and at each slice (`advance`), as a
    /// masked path 3 stops at the end of its packet (VIF1 masks it again
    /// soon after on the console). In save states by `carried`.
    #[serde(skip)]
    path3_paced: bool,
    /// Diagnostics: an address range whose stores are counted by EE
    /// instruction (0xDA00000n: DMA channel n), as `value_watch`.
    #[serde(skip)]
    pub addr_watch: Option<AddrWatch>,
    /// Diagnostics: the stores to `addr_watch`'s range in order (frame
    /// and EE cycles into it, PC, address, the low word), the first 4,096.
    #[serde(skip)]
    pub addr_log: Option<Vec<(u64, u32, u32, u32)>>,
    /// Diagnostics: a channel and an address range; the chain tags it reads
    /// there, or pointing there: (TADR, tag), the first 4096.
    #[serde(skip)]
    pub tag_watch: Option<TagWatch>,
    /// With the GS elsewhere: draws what the GIF forwards so far, then
    /// copies the GS memory asked for (false: it could not), waiting for it.
    #[serde(skip)]
    pub fetch_vram: Option<FetchVram>,
    /// The copy the last readback took, and which words of it (see
    /// `readback`).
    #[serde(skip)]
    vram_copy: Option<(crate::gs::mem::Memory, std::ops::Range<u32>)>,
    /// Times to send what there is to draw before the frame's end, and the
    /// cycles since the last (see `draw_ahead`).
    #[serde(skip)]
    ahead: (u32, u64),
}

/// Words of GS memory copied for a few small readbacks, at most, rather than
/// all of it.
const FEW: u32 = 1 << 17;

/// How many times what a game draws is sent early after a readback: a few
/// frames' worth.
const AHEAD: u32 = 100;

/// See `Bus::fetch_vram`: the GIF, the GS (its display registers), the first
/// word asked for, where to copy it and those after (none: only draws, and
/// is not waited for).
pub type FetchVram = Box<dyn FnMut(&mut Gif, &Gs, u32, &mut [u32]) -> bool>;

/// What a save state keeps since format 16 of what may be under way
/// between two frames, which earlier ones left out: a machine given the
/// state went on differently (a room's newcomer in R-Type Final, whose
/// sound driver had half its buffer still to move).
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Carried {
    /// `Bus::signal_late`, `path3_seen`, `path3_paced`, `path3_mask_by_dma`,
    /// and `Intc::fresh`.
    signal_late: u32,
    path3: (bool, bool, bool),
    fresh: u32,
    vifs: [crate::vif::Carried; 2],
    /// The IOP's `Dma::adma_left` and `spu2_reads`.
    adma_left: [u32; 2],
    spu2_reads: [Option<(usize, u32, usize)>; 2],
    spu2: (u32, [bool; 2]),
}

impl Bus {
    pub(crate) fn carried(&self) -> Carried {
        Carried {
            signal_late: self.signal_late,
            path3: (self.path3_seen, self.path3_paced, self.path3_mask_by_dma),
            fresh: self.intc.fresh,
            vifs: [self.vif0.carried(), self.vif1.carried()],
            adma_left: self.iop.dma.adma_left,
            spu2_reads: self.iop.dma.spu2_reads,
            spu2: self.iop.spu2.carried(),
        }
    }

    pub(crate) fn set_carried(&mut self, c: Carried) {
        self.signal_late = c.signal_late;
        (self.path3_seen, self.path3_paced, self.path3_mask_by_dma) = c.path3;
        self.intc.fresh = c.fresh;
        let [vif0, vif1] = c.vifs;
        self.vif0.set_carried(vif0);
        self.vif1.set_carried(vif1);
        self.iop.dma.adma_left = c.adma_left;
        self.iop.dma.spu2_reads = c.spu2_reads;
        self.iop.spu2.set_carried(c.spu2);
    }

    /// After a save state was read into `self`: takes what states leave out
    /// (the ROMs, the disc, memory cards, how the GS renders) from `old`,
    /// the bus it replaces, and starts with no compiled code.
    pub(crate) fn transplant(&mut self, old: &mut Bus) {
        self.bios = std::mem::take(&mut old.bios);
        self.code_lines = vec![0; RAM_SIZE / CODE_LINE / 64].into_boxed_slice();
        self.iop.transplant(&mut old.iop);
        self.gs.rendering = old.gs.rendering;
        self.gif.set_forward(old.gif.forwards());
        self.fetch_vram = old.fetch_vram.take();
        // The disc stays, and with it how the VUs add.
        self.vu0.exact_adds = old.vu0.exact_adds;
        self.vu1.exact_adds = old.vu1.exact_adds;
        self.vu0.exact_divider = old.vu0.exact_divider;
        self.vu1.exact_divider = old.vu1.exact_divider;
        // VU1 (elsewhere, or here) goes on from the new state.
        let backend = old.vu1q.take_backend();
        self.vu1q.set_backend(backend, &self.vu1, &self.gif, &self.vif1);
    }

    pub fn new(bios: &[u8]) -> Self {
        let mut rom = vec![0u8; BIOS_SIZE].into_boxed_slice();
        let n = bios.len().min(BIOS_SIZE);
        rom[..n].copy_from_slice(&bios[..n]);
        Self {
            ram: vec![0; RAM_SIZE].into_boxed_slice(),
            code_lines: vec![0; RAM_SIZE / CODE_LINE / 64].into_boxed_slice(),
            written_code: Vec::new(),
            bios: rom,
            scratchpad: vec![0; SCRATCHPAD_SIZE].into_boxed_slice(),
            intc: Intc::default(),
            timers: Timers::default(),
            gs: Gs::default(),
            gif: Gif::default(),
            vif0: Vif::new(0),
            vif1: Vif::new(1),
            vu0: Vu::new(0),
            vu1: Vu::new(1),
            ipu: Default::default(),
            ipu_spare: None,
            vu1q: Default::default(),
            vif1_words: Vec::new(),
            cmsar0: 0,
            cmsar1: 0,
            iop: IopBus::new(bios),
            sif0_end: false,
            chain_end: [false; 10],
            chain_stack: std::array::from_fn(|_| Vec::new()),
            iop_remainder: 0,
            mch: Mch::default(),
            d_stat: 0,
            d_enable: 0x1201,
            regs: HwRegs::default(),
            stretch: Stretch::default(),
            sio_out: Vec::new(),
            unknown: BTreeMap::new(),
            dma_starts: BTreeMap::new(),
            sif: SifPort::default(),
            iop_link: None,
            frame_pos: 0,
            bus_remainder: 0,
            line_pos: 0,
            frames: 0,
            ee_cycles_hint: 0,
            d_stat_writes: Vec::new(),
            path3_mask_by_dma: false,
            ba6: 0,
            ipu_sources: None,
            ipu_watch: Vec::new(),
            store_pc: 0,
            fetch_vram: None,
            vram_copy: None,
            ahead: (0, 0),
            value_watch: None,
            path3_seen: false,
            signal_late: 0,
            path3_paced: false,
            addr_watch: None,
            addr_log: None,
            tag_watch: None,
        }
    }

    /// INT1: the DMA controller's interrupt (a channel's status bit, enabled
    /// by its mask bit).
    pub fn dmac_line(&self) -> bool {
        // The channels, and the stall, MFIFO empty and bus error causes.
        (self.d_stat & 0xE3FF) & ((self.d_stat >> 16) & 0xE3FF) != 0
    }

    /// COP0 condition (BC0F/BC0T): every channel D_PCR names is done.
    pub fn cpcond0(&self) -> bool {
        let pcr = self.regs.get(&D_PCR).copied().unwrap_or(0);
        (!pcr | self.d_stat) & 0x3FF == 0x3FF
    }

    /// Advances the timers and video timing by `cycles` EE cycles.
    pub fn advance(&mut self, cycles: u64) {
        // Only when the IPU may move on: a command under way, room for
        // channel 4's input, output for channel 3 (or channel 3 to end).
        // Games leave channel 4 running with the FIFO full between
        // commands, or output waiting for channel 3: a quarter of a
        // million calls a second for nothing in Ratchet & Clank's levels.
        let to = self.reg(IPU_TO) & CHCR_STR != 0;
        let from = self.reg(IPU_FROM) & CHCR_STR != 0;
        if self.ipu.busy() || (to && (self.ipu.wants_input() || from)) || (from && !self.ipu.output.is_empty()) {
            self.run_ipu();
        }
        // VU1's work writing an unmasked SIGNAL: at the GS within
        // `SIGNAL_LATE` slices, as on the console once VU1 has run the
        // program, not at the next sync (up to a frame later; Tony Hawk's
        // Proving Ground). The worker starts on it at once, and is waited
        // for at the last of those slices: the EE runs on meanwhile, the
        // same number of slices whatever the worker's speed. Not FINISH:
        // games waiting on it each frame (Kya) would wait for VU1's worker
        // each frame, and a late FINISH broke none seen.
        // The same number too where the signal is known without waiting
        // (`Vu1Queue::signal`, drawing on the GPU): a room's members, or a
        // game that changes renderer, see it at the same time.
        // VU1's T bits interrupting: its work is waited for likewise, sooner,
        // so that a program the EE waits on ends. Its interrupt comes then,
        // not with a sync for something else before.
        if let Some(late) = self.late() {
            if self.signal_late >= late {
                self.signal_late = 0;
                if self.t_due() {
                    self.sync_vu1(Why::TBit);
                    if std::mem::take(&mut self.vu1q.t_stopped) {
                        self.intc.raise(Interrupt::Vu1);
                    }
                } else if !self.vu1q.signal(&mut self.gs) {
                    self.sync_vu1(Why::Signal);
                }
            } else {
                self.signal_late += 1;
                self.vu1q.start();
            }
        } else {
            self.signal_late = 0;
        }
        // What the EE's slice raised (GS, VIFs) goes to INT0 at once; the
        // vertical blanks raised below wait a few cycles (`Intc::fresh`).
        self.sync_irqs();
        let raised = self.intc.stat;
        self.path3_seen = false;
        // A paced path 3 moves on (see `path3_paced`).
        if self.path3_paced {
            self.resume_path3();
        }
        self.vu1q.now += cycles;
        self.bus_remainder += cycles;
        let bus_cycles = self.bus_remainder / 2;
        self.bus_remainder %= 2;
        let (frame_cycles, line_cycles, vblank_start) = self.timing();
        self.line_pos += cycles;
        let hblanks = self.line_pos / line_cycles;
        self.line_pos %= line_cycles;
        self.timers.advance(bus_cycles, hblanks, &mut self.intc);
        let before = self.frame_pos;
        self.frame_pos += cycles;
        if before < vblank_start && self.frame_pos >= vblank_start {
            self.intc.raise(Interrupt::VblankStart);
            let hidden = self.vu1q.signal(&mut self.gs) || self.signals_masked();
            if !(hidden && self.vu1q.pass_blank(&mut self.gif)) {
                self.sync_vu1(Why::VBlank);
            }
            self.gs.vblank();
            // A mask a VIF1 DMA list left on holds from the next frame: the
            // list is done on the console too (TOCA Race Driver 3 ends a
            // frame's lists masking path 3, starts the next frame's
            // textures, and lets one go between each batch of draws).
            self.path3_mask_by_dma = false;
        }
        if self.frame_pos >= frame_cycles {
            self.frame_pos -= frame_cycles;
            self.frames += 1;
            self.ee_cycles_hint = self.frames as u32;
            self.intc.raise(Interrupt::VblankEnd);
        }
        // The vertical blanks only: the timers' interrupts come at once.
        let blanks = 1 << Interrupt::VblankStart as u32 | 1 << Interrupt::VblankEnd as u32;
        self.intc.fresh = self.intc.stat & !raised & blanks;
    }

    /// How many slices the EE may run in one stretch (`stretch`), `max` at
    /// most: until the end of the last, nothing happens at a slice's end but
    /// time passing (`advance`, `pump_sif`), unless the EE itself reaches
    /// what is beyond its memory.
    pub(crate) fn quiet(&self, max: u32) -> u32 {
        let to = self.reg(IPU_TO) & CHCR_STR != 0;
        let from = self.reg(IPU_FROM) & CHCR_STR != 0;
        let ipu = self.ipu.busy() || to && (self.ipu.wants_input() || from) || from && !self.ipu.output.is_empty();
        let raised = self.gs.irq || self.vif0.irq || self.vif1.irq || self.vu0.t_stopped || self.intc.fresh != 0;
        if ipu
            || raised
            || self.vu0.running()
            || self.path3_paced && self.reg(GIF_BASE) & CHCR_STR != 0 && !self.path3_masked()
            || self.sif_moves()
        {
            return 1;
        }
        let (frame, line, blank) = self.timing();
        let next = if self.frame_pos < blank { blank } else { frame };
        let blank = next.saturating_sub(self.frame_pos).div_ceil(crate::SLICE);
        // (Until VU1's work is waited for.)
        let signal = self
            .late()
            .map_or(u64::MAX, |late| u64::from(late.saturating_sub(self.signal_late)) + 1);
        let max = u64::from(max).min(blank).min(signal).max(1);
        self.timers
            .quiet(crate::SLICE, self.bus_remainder, self.line_pos, line, max) as u32
    }

    /// Whether VU1's work queued writes a SIGNAL that interrupts (`advance`).
    fn signal_due(&self) -> bool {
        self.gs.privileged.imr & 1 << 8 == 0 && self.vu1q.signal_queued()
    }

    /// Whether VU1 has work whose T bits may interrupt, or one did since.
    fn t_due(&self) -> bool {
        self.vu1.t_enabled && self.vu1q.unseen() || self.vu1q.t_stopped
    }

    /// The slices VU1's work queued may run beside the EE before it is
    /// waited for (`advance`); `None` when it raises no interrupt.
    fn late(&self) -> Option<u32> {
        if self.t_due() {
            Some(T_LATE)
        } else {
            self.signal_due().then_some(SIGNAL_LATE)
        }
    }

    /// VU1's worker starts on work that interrupts (`advance`), at a
    /// stretch's start already, not to be waited for longer.
    pub(crate) fn signal_soon(&mut self) {
        if self.late().is_some() {
            self.vu1q.start();
        }
    }

    /// Whether `pump_sif` has anything to do.
    fn sif_moves(&self) -> bool {
        let out = self.reg(SIF1_BASE) & CHCR_STR != 0 && {
            let chain = (self.reg(SIF1_BASE) >> 2) & 3 == 1;
            let ends = self.reg(SIF1_BASE + QWC) & 0xFFFF == 0 && (!chain || self.chain_end[SIF1 as usize]);
            ends || self.sif.sif1_space() >= 4
        };
        let into = self.reg(SIF0_BASE) & CHCR_STR != 0
            && (self.sif.sif0.len() >= 4 || self.reg(SIF0_BASE + QWC) & 0xFFFF == 0 && self.sif0_end);
        out || into
    }

    /// `slices` slices' ends at which nothing happens (`quiet`): as many
    /// calls of `advance` would do this.
    pub(crate) fn advance_quiet(&mut self, slices: u32) {
        if slices == 0 {
            return;
        }
        let cycles = u64::from(slices) * crate::SLICE;
        if self.late().is_some() {
            self.signal_late += slices;
        } else {
            self.signal_late = 0;
        }
        self.path3_seen = false;
        self.vu1q.now += cycles;
        self.bus_remainder += cycles;
        let bus_cycles = self.bus_remainder / 2;
        self.bus_remainder %= 2;
        let line_cycles = self.timing().1;
        self.line_pos += cycles;
        let hblanks = self.line_pos / line_cycles;
        self.line_pos %= line_cycles;
        let raised = self.intc.stat;
        self.timers.advance(bus_cycles, hblanks, &mut self.intc);
        debug_assert_eq!(raised, self.intc.stat, "nothing happens in a stretch");
        self.frame_pos += cycles;
    }

    /// The EE reaches beyond its memory (or changes when it is interrupted)
    /// in a stretch of slices, at `stretch.now`: the bus's time is brought
    /// up to the slice it is in, where the stretch ends.
    #[cold]
    pub(crate) fn reach(&mut self) {
        let s = &mut self.stretch;
        if !std::mem::take(&mut s.on) {
            return;
        }
        // The slices ended: all those due, but for the last one's when no
        // jump landed since (it ends there, or `EXTRA` later: `Ee::run`).
        let mut ended = (s.now - s.start) / crate::SLICE;
        let due = s.start + ended * crate::SLICE;
        if ended > 0 && s.landed < due && s.now < due + crate::ee::jit::EXTRA {
            ended -= 1;
        }
        s.ended = ended as u32;
        s.end = Some(s.start + (ended + 1) * crate::SLICE);
        self.sif.now = s.first + s.ended;
        self.advance_quiet(ended as u32);
    }

    /// A timer's count after `cycles` more (EE cycles, nothing written to it
    /// until then).
    pub(crate) fn timer_after(&self, timer: usize, cycles: u64) -> u32 {
        let hblanks = (self.line_pos + cycles) / self.timing().1;
        self.timers
            .count_after(timer, (self.bus_remainder + cycles) / 2, hblanks)
    }

    /// Where the video timing and the IOP's clock are: (EE cycles towards
    /// the IOP's next cycle, into the line, into the frame), for the IOP's
    /// own count (`IopClock`).
    pub(crate) fn clock(&self) -> (u64, u64, u64) {
        (self.iop_remainder, self.line_pos, self.frame_pos)
    }

    /// The IOP's clock, counted on its side.
    pub(crate) fn set_iop_remainder(&mut self, r: u64) {
        self.iop_remainder = r;
    }

    /// Whether the video timing is PAL's (as the GS's CRTC is set).
    pub fn pal(&self) -> bool {
        self.gs.privileged.pal()
    }

    /// A frame (a field), in EE cycles, at the video timing now.
    pub fn frame_cycles(&self) -> u64 {
        self.timing().0
    }

    /// A frame, a line and the start of the vertical blank, in EE cycles.
    pub(crate) fn timing(&self) -> (u64, u64, u64) {
        if self.pal() {
            (PAL_FRAME_CYCLES, PAL_LINE_CYCLES, PAL_VBLANK_START)
        } else {
            (FRAME_CYCLES, LINE_CYCLES, VBLANK_START)
        }
    }

    fn note_unknown(&mut self, addr: u32) {
        *self.unknown.entry(addr).or_insert(0) += 1;
    }

    // --- Memory --------------------------------------------------------------

    /// A memory region holding `pa` (physical), and the offset in it.
    fn memory(&mut self, pa: u32) -> Option<(&mut [u8], usize)> {
        let pa = pa as usize;
        match pa {
            0x2000_0000..0x2000_4000 => Some((&mut self.scratchpad, pa - 0x2000_0000)),
            0x0000_0000..0x0200_0000 => Some((&mut self.ram, pa)),
            // VU0's micro and data memory (4 KiB, mirrored), VU1's (16 KiB).
            0x1100_0000..0x1100_4000 => Some((&mut self.vu0.micro, (pa - 0x1100_0000) & 0xFFF)),
            0x1100_4000..0x1100_8000 => Some((&mut self.vu0.data, (pa - 0x1100_4000) & 0xFFF)),
            0x1100_8000..0x1100_C000 => Some((&mut self.vu1.micro, pa - 0x1100_8000)),
            0x1100_C000..0x1101_0000 => Some((&mut self.vu1.data, pa - 0x1100_C000)),
            0x1C00_0000..0x1C20_0000 => Some((&mut self.iop.ram, pa - 0x1C00_0000)),
            0x1FC0_0000..0x2000_0000 => Some((&mut self.bios, pa - 0x1FC0_0000)),
            _ => None,
        }
    }

    /// RAM written at `pa`: compiled code from its line is checked again.
    #[inline]
    fn wrote_ram(&mut self, pa: u32) {
        let line = pa / CODE_LINE as u32;
        let (word, bit) = ((line / 64) as usize, 1u64 << (line % 64));
        if self.code_lines[word] & bit != 0 {
            self.code_lines[word] &= !bit;
            self.written_code.push(line);
        }
    }

    pub fn read<const N: usize>(&mut self, pa: u32) -> [u8; N] {
        let pa = pa & !(N as u32 - 1);
        if self.stretch.on && beyond(pa) {
            self.reach();
        }
        if (0x1100_8000..0x1101_0000).contains(&pa) {
            self.sync_vu1_memory(pa - 0x1100_8000);
        }
        if let Some(link) = &mut self.iop_link
            && (0x1C00_0000..0x1C20_0000).contains(&pa)
        {
            let v = link.access(crate::sif::Access::Read { pa, width: N as u8 });
            let mut out = [0u8; N];
            out.copy_from_slice(&v.to_le_bytes()[..N]);
            return out;
        }
        if let Some((mem, at)) = self.memory(pa) {
            let mut out = [0u8; N];
            if let Some(src) = mem.get(at..at + N) {
                out.copy_from_slice(src);
            }
            return out;
        }
        let v = self.io_read(pa, N);
        let bytes = v.to_le_bytes();
        let mut out = [0u8; N];
        out.copy_from_slice(&bytes[..N]);
        out
    }

    pub fn write<const N: usize>(&mut self, pa: u32, data: [u8; N]) {
        let pa = pa & !(N as u32 - 1);
        if self.stretch.on && beyond(pa) {
            self.reach();
        }
        if let Some((value, hits)) = &mut self.value_watch
            && N >= 4
            && data.as_chunks::<4>().0.iter().any(|w| u32::from_le_bytes(*w) == *value)
        {
            let hit = hits.entry(self.store_pc).or_insert((0, 0));
            *hit = (pa, hit.1 + 1);
        }
        // The scratchpad by its own address here (`SCRATCHPAD`), the rest
        // by its physical one.
        let watched = if (SCRATCHPAD..SCRATCHPAD + SCRATCHPAD_SIZE as u32).contains(&pa) {
            pa
        } else {
            pa & 0x1FFF_FFFF
        };
        if let Some((from, to, hits)) = &mut self.addr_watch
            && (*from..*to).contains(&watched)
        {
            let hit = hits.entry(self.store_pc).or_insert((0, 0));
            *hit = (pa, hit.1 + 1);
            if let Some(log) = &mut self.addr_log
                && log.len() < 4096
            {
                let mut low = [0u8; 4];
                let n = N.min(4);
                low[..n].copy_from_slice(&data[..n]);
                // Repeats of the last store left out.
                let entry = (
                    self.frames << 32 | self.frame_pos,
                    self.store_pc,
                    pa,
                    u32::from_le_bytes(low),
                );
                if log
                    .last()
                    .is_none_or(|l| (l.1, l.2, l.3) != (entry.1, entry.2, entry.3))
                {
                    log.push(entry);
                }
            }
        }
        if self.ipu_watch.iter().any(|&w| pa.wrapping_sub(w) < 64)
            && let Some((log, taken, _)) = &mut self.ipu_sources
        {
            let mut low = [0u8; 4];
            let n = N.min(4);
            low[..n].copy_from_slice(&data[..n]);
            log.push((
                *taken,
                pa,
                u64::from(u32::from_le_bytes(low)) | (N as u64) << 32 | 1 << 61,
            ));
        }
        if (pa as usize) < RAM_SIZE {
            self.wrote_ram(pa);
        }
        // The BIOS is read-only.
        if (0x1FC0_0000..0x2000_0000).contains(&pa) {
            return;
        }
        if (0x1100_8000..0x1101_0000).contains(&pa) {
            self.sync_vu1(Why::VuMemory);
            // VU1 elsewhere: its copy too.
            self.vu1q.poke(pa - 0x1100_8000, &data);
        }
        // The VUs' micro memory: compiled programs check theirs again.
        if (0x1100_8000..0x1100_C000).contains(&pa) {
            self.vu1.micro_gen += 1;
        } else if (0x1100_0000..0x1100_4000).contains(&pa) {
            self.vu0.micro_gen += 1;
            self.vu0.look();
        }
        if let Some(link) = &mut self.iop_link
            && (0x1C00_0000..0x1C20_0000).contains(&pa)
        {
            let mut bytes = [0u8; 16];
            bytes[..N].copy_from_slice(&data);
            let value = u128::from_le_bytes(bytes);
            link.access(crate::sif::Access::Write {
                pa,
                width: N as u8,
                value,
            });
            return;
        }
        if let Some((mem, at)) = self.memory(pa) {
            if let Some(dst) = mem.get_mut(at..at + N) {
                dst.copy_from_slice(&data);
            }
            // The IOP's RAM: its compiled blocks check theirs again.
            if (0x1C00_0000..0x1C20_0000).contains(&pa) {
                self.iop.wrote_ram(at, N);
            }
            return;
        }
        let mut bytes = [0u8; 16];
        bytes[..N].copy_from_slice(&data);
        self.io_write(pa, N, u128::from_le_bytes(bytes));
    }

    /// Watches writes to RAM line `line` (`CODE_LINE` bytes): code was
    /// compiled from it.
    pub fn watch_code(&mut self, line: u32) {
        self.code_lines[(line / 64) as usize] |= 1 << (line % 64);
    }

    /// Whether RAM address `pa` is in a watched line.
    pub(crate) fn watched(&self, pa: u32) -> bool {
        let line = pa / CODE_LINE as u32;
        (pa as usize) < RAM_SIZE && self.code_lines[(line / 64) as usize] >> (line % 64) & 1 != 0
    }

    /// Where RAM and the scratchpad are (for compiled code, which reads and
    /// writes them directly).
    pub fn addresses(&self) -> (usize, usize) {
        (self.ram.as_ptr() as usize, self.scratchpad.as_ptr() as usize)
    }

    /// Whether RAM's 4 KiB page `page` has watched lines (64, a word).
    pub fn has_code(&self, page: u32) -> bool {
        self.code_lines[page as usize] != 0
    }

    /// Whether watched lines were written.
    #[inline]
    pub fn code_written(&self) -> bool {
        !self.written_code.is_empty()
    }

    /// The watched lines written since the last call (no longer watched).
    pub fn take_written_code(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.written_code)
    }

    pub fn read8(&mut self, pa: u32) -> u8 {
        self.read::<1>(pa)[0]
    }
    pub fn read16(&mut self, pa: u32) -> u16 {
        u16::from_le_bytes(self.read(pa))
    }
    pub fn read32(&mut self, pa: u32) -> u32 {
        u32::from_le_bytes(self.read(pa))
    }
    pub fn read64(&mut self, pa: u32) -> u64 {
        u64::from_le_bytes(self.read(pa))
    }
    pub fn read128(&mut self, pa: u32) -> u128 {
        u128::from_le_bytes(self.read(pa))
    }
    pub fn write8(&mut self, pa: u32, v: u8) {
        self.write(pa, [v]);
    }
    pub fn write16(&mut self, pa: u32, v: u16) {
        self.write(pa, v.to_le_bytes());
    }
    pub fn write32(&mut self, pa: u32, v: u32) {
        self.write(pa, v.to_le_bytes());
    }
    pub fn write64(&mut self, pa: u32, v: u64) {
        self.write(pa, v.to_le_bytes());
    }
    pub fn write128(&mut self, pa: u32, v: u128) {
        self.write(pa, v.to_le_bytes());
    }

    // --- Hardware registers --------------------------------------------------

    fn io_read(&mut self, pa: u32, width: usize) -> u128 {
        match pa {
            0x1200_0000..0x1200_2000 => {
                let off = pa - 0x1200_0000;
                self.sync_gs(off);
                match width {
                    8 | 16 => u128::from(self.gs.read64(off & !7)),
                    _ => u128::from(self.gs.read32(off & !3) >> ((off & 3) * 8)),
                }
            }
            // VIF1's FIFO towards the EE: a readback's data (`Gs::local_to_host`).
            0x1000_5000..0x1000_5010 if width == 16 => {
                self.readback();
                self.gs.read_download().unwrap_or(0)
            }
            // The IPU's output FIFO.
            0x1000_7000..0x1000_7010 if width == 16 => {
                let q = self.ipu.read_fifo();
                self.run_ipu();
                q
            }
            0x1000_0000..0x1001_0000 => match width {
                16 => (0..4).fold(0u128, |acc, i| {
                    acc | (u128::from(self.hw_read32(pa + i * 4)) << (32 * i))
                }),
                8 => u128::from(self.hw_read32(pa)) | (u128::from(self.hw_read32(pa + 4)) << 32),
                _ => u128::from(self.hw_read32(pa & !3) >> ((pa & 3) * 8)),
            },
            // The CDVD's registers, which the EE reads too (EELOAD checks
            // the disc type there): bytes.
            0x1F40_2000..0x1F40_2040 if let Some(link) = &mut self.iop_link => {
                link.access(crate::sif::Access::Read { pa, width: width as u8 })
            }
            0x1F40_2000..0x1F40_2040 => (0..width.min(4) as u32).fold(0u128, |acc, i| {
                acc | (u128::from(self.iop.cdvd.read(pa - 0x1F40_2000 + i)) << (8 * i))
            }),
            // A register of the development tools' hardware, which the
            // BIOS polls: on retail consoles, it cycles through 1, 2, 0.
            0x1A00_0006 => {
                self.ba6 = (self.ba6 + 1) % 3;
                u128::from(self.ba6)
            }
            _ => {
                self.note_unknown(pa);
                0
            }
        }
    }

    fn io_write(&mut self, pa: u32, width: usize, value: u128) {
        match pa {
            0x1200_0000..0x1200_2000 => {
                let off = pa - 0x1200_0000;
                self.sync_gs(off);
                match width {
                    8 | 16 => self.gs.write64(off & !7, value as u64),
                    _ => self.gs.write32(off & !3, (value as u32) << ((off & 3) * 8)),
                }
            }
            // The FIFOs of VIF0, VIF1 and the GIF (path 3).
            0x1000_4000..0x1000_7000 if width == 16 => {
                let words: [u32; 4] = std::array::from_fn(|k| (value >> (32 * k)) as u32);
                match pa & 0xF000 {
                    0x4000 => self.vif_write(0, &words),
                    0x5000 => {
                        self.vif1(&words);
                        self.path3_mask_by_dma = false;
                        // (A paced path 3 moved at the release already.)
                        if !self.path3_paced {
                            self.resume_path3();
                        }
                    }
                    _ => {
                        self.path3(value);
                    }
                }
            }
            // The IPU's input FIFO.
            0x1000_7010..0x1000_7020 => {
                if width == 16 {
                    self.ipu.write_fifo(value);
                } else {
                    self.ipu.write_fifo_word((pa >> 2) & 3, value as u32);
                }
                self.run_ipu();
            }
            0x1000_0000..0x1001_0000 => match width {
                16 | 8 => {
                    for i in 0..(width / 4) as u32 {
                        self.hw_write32(pa + i * 4, (value >> (32 * i)) as u32);
                    }
                }
                _ if pa & !3 == SIO_TXFIFO => self.sio_out.push(value as u8),
                _ => self.hw_write32(pa & !3, (value as u32) << ((pa & 3) * 8)),
            },
            _ => self.note_unknown(pa),
        }
    }

    fn hw_read32(&mut self, pa: u32) -> u32 {
        // The VIFs' registers they keep (`Vif::read_reg`): STAT's VPS, INT
        // (bit 11) after a code with its IRQ bit, VIS (bit 10) while that
        // stalls the VIF; CODE, the last VIFcode (Batman: Vengeance's
        // interrupt lifts VIF1's stall only after its own marker code);
        // NUM, CYCLE and the like.
        let vif = match pa {
            VIF0_STAT..0x1000_3980 => Some(&self.vif0),
            VIF1_STAT..0x1000_3D80 => Some(&self.vif1),
            _ => None,
        };
        if let Some(v) = vif.and_then(|vif| vif.read_reg(pa & 0x3FF)) {
            // STAT's bits written (FDR, the direction), with the VIF's.
            let written = if pa & 0x3FF == 0 {
                self.regs.get(&pa).copied().unwrap_or(0)
            } else {
                0
            };
            return written | v;
        }
        match pa {
            0x1000_0000..0x1000_2000 => self.timers.read(pa - 0x1000_0000),
            INTC_STAT => self.intc.stat,
            INTC_MASK => self.intc.mask,
            D_STAT => self.d_stat,
            // Path 3 masked by GIF_MODE (M3R) or by VIF1's MSKPATH3 (M3P),
            // the intermittent mode (IMT). Transfers end at once here, but
            // one path 3 holds back while masked: queued (IP3, P3Q), the
            // FIFO full of it (FQC).
            GIF_STAT => {
                let mode = self.reg(GIF_MODE);
                let mut stat = (mode & 1) | u32::from(self.vif1.mask_path3) << 1 | (mode & 4);
                if self.path3_waiting() {
                    let qwc = self.qwc(GIF_BASE);
                    let fifo = if qwc == 0 { 16 } else { qwc.min(16) };
                    stat |= 1 << 5 | 1 << 6 | fifo << 24;
                }
                // Path 3's transfer, until the slice ends: OPH and APATH 3
                // (Spyro: A Hero's Tail waits to see them after starting
                // it, in its VIF1 interrupt).
                if self.path3_seen {
                    stat |= 1 << 9 | 3 << 10;
                }
                stat
            }
            SIO_ISR => 0,
            IPU_CMD => self.ipu.read_cmd().0,
            IPU_CMD_HI => u32::from(self.ipu.read_cmd().1) << 31,
            IPU_CTRL => self.ipu.read_ctrl(),
            IPU_BP => self.ipu.read_bp(),
            IPU_TOP | IPU_TOP_HI => {
                let mut ipu = self.take_ipu();
                let (top, short) = ipu.read_top(&mut || self.ipu_pull());
                self.put_ipu(ipu);
                if pa == IPU_TOP { top } else { u32::from(short) << 31 }
            }
            SBUS_F240 => {
                let v = self.sif.ee_read(0x40) & !0x3000;
                if self.sif0_arriving() { v | 0x2000 } else { v }
            }
            0x1000_F200..0x1000_F270 => self.sif.ee_read(pa - 0x1000_F200),
            // MCH_RICM, and the register next to it: never busy.
            MCH_RICM | MCH_STATUS => 0,
            MCH_DRD => self.mch.read_drd(),
            D_ENABLER => self.d_enable,
            // A channel's QWC: 16 bits (it holds 0x10000 a moment after a
            // start in normal mode with none: 0 to the EE).
            _ if pa & 0xFF == QWC && dma_channel(pa & !0xFF).is_some() => self.reg(pa) & 0xFFFF,
            _ => match self.regs.get(&pa) {
                Some(&v) => v,
                None => {
                    if !is_known_register(pa) {
                        self.note_unknown(pa);
                    }
                    0
                }
            },
        }
    }

    fn hw_write32(&mut self, pa: u32, value: u32) {
        match pa {
            0x1000_0000..0x1000_2000 => self.timers.write(pa - 0x1000_0000, value),
            // The VIFs' MARK, written by the EE: its value, and STAT's MRK
            // cleared. Games read it back to tell their frame's last MARK
            // code (True Crime's VIF1 interrupt flips the frame on 0xFFFF).
            0x1000_3830 | 0x1000_3C30 => {
                let vif = self.vif_mut(u32::from(pa == 0x1000_3C30));
                vif.mark = value & 0xFFFF;
                vif.mrk = false;
            }
            // The scratchpad channels' SADR: a quadword in its 16 KiB; their
            // MADR: no SPR bit (ps2autotests' dma/spr normal).
            0x1000_D080 | 0x1000_D480 => {
                self.regs.insert(pa, value & 0x3FF0);
            }
            0x1000_D010 | 0x1000_D410 => {
                self.regs.insert(pa, value & 0x7FFF_FFFF);
            }
            // FBRST: RST drops what the VIF was doing; STC lifts the stall
            // a code's IRQ bit left (and STAT's INT), the words held
            // meanwhile go on, then the channel's DMA.
            VIF0_FBRST | VIF1_FBRST if value & 0b1001 != 0 => {
                let ch = u32::from(pa == VIF1_FBRST);
                if value & 1 != 0 {
                    self.vif_mut(ch).reset();
                } else {
                    let held = self.vif_mut(ch).resume();
                    self.vif_write(ch, &held);
                }
                if !self.vif_mut(ch).stalled && self.reg(CHANNELS[ch as usize].0) & CHCR_STR != 0 {
                    self.run_dma(ch);
                }
            }
            // ERR's MII: codes' IRQ bits neither interrupt nor stall.
            VIF0_ERR | VIF1_ERR => {
                self.regs.insert(pa, value);
                self.vif_mut(u32::from(pa == VIF1_ERR)).mask_irq = value & 1 != 0;
            }
            IPU_CMD => {
                if let Some((log, taken, _)) = &mut self.ipu_sources {
                    let busy = u64::from(self.ipu.busy());
                    log.push((*taken, value, u64::from(self.store_pc) | busy << 32 | 1 << 59));
                }
                self.ipu.write_cmd(value);
                self.run_ipu();
            }
            IPU_CTRL => {
                self.ipu.write_ctrl(value);
                self.run_ipu();
            }
            INTC_STAT => self.intc.write_stat(value),
            INTC_MASK => self.intc.write_mask(value),
            // Lifting GIF_MODE's mask (M3R) lets a waiting path 3 go.
            GIF_MODE => {
                self.regs.insert(GIF_MODE, value);
                self.resume_path3();
            }
            D_STAT => {
                if self.d_stat_writes.len() < 32 {
                    self.d_stat_writes.push(value);
                }
                let status = self.d_stat & 0xFFFF & !(value & 0xFFFF);
                let mask = (self.d_stat ^ value) & 0xFFFF_0000;
                self.d_stat = status | mask;
            }
            SIO_TXFIFO => self.sio_out.push(value as u8),
            0x1000_F200..0x1000_F270 => self.sif.ee_write(pa - 0x1000_F200, value),
            MCH_RICM => self.mch.write_ricm(value),
            MCH_DRD => self.mch.drd = value,
            D_ENABLEW => self.d_enable = value,
            _ => {
                if !is_known_register(pa) {
                    self.note_unknown(pa);
                }
                // A channel's CHCR, while it runs, takes STR alone: the other
                // fields are written while it is stopped. Movie players stop
                // the IPU's input with CHCR = 1, read CHCR back and later
                // restart with it: the chain goes on (Midnight Club II).
                let value = if dma_channel(pa).is_some() && self.reg(pa) & CHCR_STR != 0 {
                    (self.reg(pa) & !CHCR_STR) | (value & CHCR_STR)
                } else {
                    value
                };
                let started = dma_channel(pa).filter(|_| value & CHCR_STR != 0 && self.reg(pa) & CHCR_STR == 0);
                if pa == IPU_TO
                    && started.is_none()
                    && let Some((log, taken, _)) = &mut self.ipu_sources
                {
                    let qwc = self.regs.get(&(IPU_TO + QWC)).copied().unwrap_or(0) & 0xFFFF;
                    log.push((*taken, value, u64::from(self.store_pc) | u64::from(qwc) << 32 | 1 << 58));
                    let (ifc, fp) = self.ipu.counts();
                    let bp = self.ipu.read_bp();
                    log.push((*taken, bp, u64::from(ifc) << 8 | u64::from(fp) | 1 << 62));
                }
                // QWC is 16 bits.
                let value = if pa & 0xFF == QWC && dma_channel(pa & !0xFF).is_some() {
                    value & 0xFFFF
                } else {
                    value
                };
                self.regs.insert(pa, value);
                match started {
                    Some(SIF0) => self.sif0_end = false,
                    Some(ch) => {
                        // A chain started with data left (QWC) goes on from
                        // the tag CHCR keeps: after an end tag (REFE or END;
                        // a destination chain's END), or one asking for an
                        // interrupt with TIE set, it stops once that data is
                        // through. GTA III's movies restart the IPU's input
                        // so, in the block their last REFE gave.
                        let id = value >> 28 & 7;
                        let end_tag = id == 7 || (id == 0 && ch != 8);
                        let irq = value >> 31 != 0 && value & CHCR_TIE != 0;
                        let chain = value >> 2 & 3 == 1;
                        let qwc = self.reg(pa + QWC) & 0xFFFF;
                        self.chain_end[ch as usize] = chain && qwc > 0 && (end_tag || irq);
                        // A VIF's channel in another mode (2, 3: neither
                        // normal nor chain) reads tags when it starts with
                        // no quadwords, else moves them and stops, as
                        // PCSX2's dmaVIF0/1 (`dma_chain`): Final Fantasy
                        // XII starts VIF1's memory FIFO drain with 0x14D.
                        if ch <= 1 && value >> 2 & 3 >= 2 && qwc > 0 {
                            self.chain_end[ch as usize] = true;
                        }
                        // Started in normal mode with no quadwords, a
                        // channel moves one, then its count wraps round
                        // and it moves 0xFFFF more (PCSX2's notes, from
                        // hardware tests). Kya's movie player starts the
                        // IPU's input so once a movie's data is all sent,
                        // and its last FDEC needs those quadwords.
                        if value >> 2 & 3 == 0 && qwc == 0 && ch != SIF0 && ch != SIF1 {
                            self.regs.insert(pa + QWC, 0x1_0000);
                        }
                        *self.dma_starts.entry((pa, value & 0x4C)).or_insert(0) += 1;
                        match ch {
                            // Moved as the SIF has room (pump_sif).
                            SIF1 => {}
                            0..=2 | 8 | 9 => self.run_dma(ch),
                            // Moved as the IPU takes and gives (run_ipu).
                            3 | 4 => {
                                let madr = self.reg(IPU_TO + MADR);
                                if ch == 4
                                    && let Some((log, taken, next)) = &mut self.ipu_sources
                                {
                                    log.push((*taken, madr, u64::from(value) | u64::from(*next) << 32 | 1 << 63));
                                    let (ifc, fp) = self.ipu.counts();
                                    let bp = self.ipu.read_bp();
                                    let qwc = self.regs.get(&(IPU_TO + QWC)).copied().unwrap_or(0) & 0xFFFF;
                                    log.push((
                                        *taken,
                                        bp,
                                        u64::from(ifc) << 8 | u64::from(fp) | u64::from(qwc) << 16 | 1 << 62,
                                    ));
                                    log.push((*taken, self.store_pc, 1 << 60));
                                }
                                self.run_ipu()
                            }
                            // Not emulated yet: done at once.
                            _ => self.dma_complete(ch),
                        }
                    }
                    None => {}
                }
            }
        }
    }
}

// --- EE DMA ---------------------------------------------------------------------

/// CHCR: start (and busy), the tag interrupt enable, the tag transfer
/// enable.
const CHCR_STR: u32 = 1 << 8;
const CHCR_TIE: u32 = 1 << 7;
const CHCR_TTE: u32 = 1 << 6;
/// Channels: their CHCR, and their number (D_STAT bit).
const CHANNELS: [(u32, u32); 10] = [
    (0x1000_8000, 0),
    (0x1000_9000, 1),
    (0x1000_A000, 2),
    (0x1000_B000, 3),
    (0x1000_B400, 4),
    (0x1000_C000, 5),
    (0x1000_C400, 6),
    (0x1000_C800, 7),
    (0x1000_D000, 8),
    (0x1000_D400, 9),
];
const SIF0: u32 = 5;
/// The scratchpad's channel towards memory (8), the memory FIFO's source.
const SPR_FROM_BASE: u32 = 0x1000_D000;
const SIF1: u32 = 6;
const SIF0_BASE: u32 = 0x1000_C000;
const SIF1_BASE: u32 = 0x1000_C400;
// Register offsets: CHCR, MADR, QWC, TADR.
const MADR: u32 = 0x10;
const QWC: u32 = 0x20;
const TADR: u32 = 0x30;
/// A channel's call stack (VIF0, VIF1 and the GIF): the addresses CALL
/// pushed, ASP (CHCR bits 4-5) of them.
const ASR0: u32 = 0x40;
const ASR1: u32 = 0x50;

/// The SIF's control register.
const SBUS_F240: u32 = 0x1000_F240;
const IPU_FROM: u32 = 0x1000_B000;
const IPU_TO: u32 = 0x1000_B400;
const VIF0_STAT: u32 = 0x1000_3800;
const VIF0_FBRST: u32 = 0x1000_3810;
const VIF1_STAT: u32 = 0x1000_3C00;
const VIF1_FBRST: u32 = 0x1000_3C10;
const VIF0_ERR: u32 = 0x1000_3820;
const VIF1_ERR: u32 = 0x1000_3C20;
#[cfg(test)]
const VIF1_CODE: u32 = 0x1000_3C80;
const IPU_CMD: u32 = 0x1000_2000;
const IPU_CMD_HI: u32 = 0x1000_2004;
const IPU_CTRL: u32 = 0x1000_2010;
const IPU_BP: u32 = 0x1000_2020;
const IPU_TOP: u32 = 0x1000_2030;
const IPU_TOP_HI: u32 = 0x1000_2034;

/// The channel whose CHCR is at `pa`.
fn dma_channel(pa: u32) -> Option<u32> {
    CHANNELS.iter().find(|(base, _)| *base == pa).map(|&(_, ch)| ch)
}

impl Bus {
    /// A hardware register's value, for diagnostics.
    pub fn register(&self, pa: u32) -> u32 {
        match pa {
            D_STAT => self.d_stat,
            _ => self.reg(pa),
        }
    }

    fn reg(&self, pa: u32) -> u32 {
        self.regs.get(&pa).copied().unwrap_or(0)
    }

    /// A channel's quadwords left: 16 bits as the EE writes them, or 0x10000
    /// after a start in normal mode with none (see `hw_write32`).
    fn qwc(&self, base: u32) -> u32 {
        self.reg(base + QWC) & 0x1_FFFF
    }

    /// Whether channel `ch` (VIF0, VIF1, the GIF, the scratchpad's) reads
    /// tags: chain mode (MOD 1); for the VIFs, any mode but normal (0), as
    /// PCSX2 starts them in chain mode whenever QWC is 0 (one started with
    /// quadwords in mode 2 or 3 stops after them: `chain_end`).
    fn dma_chain(ch: u32, chcr: u32) -> bool {
        let mode = (chcr >> 2) & 3;
        mode == 1 || (ch <= 1 && mode >= 2)
    }

    fn dma_complete(&mut self, ch: u32) {
        let base = CHANNELS[ch as usize].0;
        let chcr = self.reg(base);
        self.regs.insert(base, chcr & !CHCR_STR);
        self.d_stat |= 1 << ch;
    }

    /// A DMA address: RAM, or the scratchpad (bit 31).
    fn dma_address(addr: u32) -> u32 {
        if addr & 0x8000_0000 != 0 {
            SCRATCHPAD + (addr & 0x3FF0)
        } else {
            addr & 0x01FF_FFF0
        }
    }

    /// Moves data through the SIF, both ways, as far as it goes.
    pub fn pump_sif(&mut self) {
        while self.pump_ee_sif1() | self.pump_ee_sif0() {}
    }

    /// Whether SIF0 has data that channel 5 is taking: bits 12 and 13 of
    /// the SIF's control register, for the EE. No document has them; the
    /// BIOS's EELOAD, starting a program with SIF0's interrupt pending,
    /// restarts channel 5 and waits until they are 0. Never up for data
    /// that cannot move, so that such a wait ends.
    fn sif0_arriving(&self) -> bool {
        self.reg(SIF0_BASE) & CHCR_STR != 0 && !self.sif.sif0.is_empty()
    }

    /// Channel 5: from the SIF0 FIFO into EE memory, by destination chain:
    /// each block starts with a DMA tag (count, ID, address).
    fn pump_ee_sif0(&mut self) -> bool {
        let mut moved = false;
        while self.reg(SIF0_BASE) & CHCR_STR != 0 {
            let qwc = self.reg(SIF0_BASE + QWC) & 0xFFFF;
            if qwc == 0 && self.sif0_end {
                self.dma_complete(SIF0);
                return true;
            }
            if self.sif.sif0.len() < 4 {
                break;
            }
            let w: Vec<u32> = self.sif.sif0.drain(..4).collect();
            if qwc == 0 {
                let chcr = self.reg(SIF0_BASE);
                self.regs.insert(SIF0_BASE, (chcr & 0xFFFF) | (w[0] & 0xFFFF_0000));
                self.regs.insert(SIF0_BASE + MADR, w[1]);
                self.regs.insert(SIF0_BASE + QWC, w[0] & 0xFFFF);
                let id = (w[0] >> 28) & 7;
                self.sif0_end = id == 7 || (w[0] >> 31 != 0 && chcr & CHCR_TIE != 0);
            } else {
                let madr = self.reg(SIF0_BASE + MADR);
                let v =
                    u128::from(w[0]) | (u128::from(w[1]) << 32) | (u128::from(w[2]) << 64) | (u128::from(w[3]) << 96);
                let pc = std::mem::replace(&mut self.store_pc, 0xDA00_0005);
                self.write128(Self::dma_address(madr), v);
                self.store_pc = pc;
                self.regs.insert(SIF0_BASE + MADR, madr.wrapping_add(16));
                self.regs.insert(SIF0_BASE + QWC, qwc - 1);
            }
            moved = true;
        }
        moved
    }

    /// Channel 6: from EE memory into the SIF1 FIFO, in normal mode or by
    /// source chain (DMA tags in memory).
    fn pump_ee_sif1(&mut self) -> bool {
        let mut moved = false;
        while self.reg(SIF1_BASE) & CHCR_STR != 0 {
            let chcr = self.reg(SIF1_BASE);
            let chain = (chcr >> 2) & 3 == 1;
            let qwc = self.reg(SIF1_BASE + QWC) & 0xFFFF;
            // Done once its last word is in the FIFO, room or not.
            if qwc == 0 && (!chain || self.chain_end[SIF1 as usize]) {
                self.dma_complete(SIF1);
                return true;
            }
            if self.sif.sif1_space() < 4 {
                break;
            }
            if qwc == 0 {
                let tag = self.chain_tag(SIF1);
                if chcr & CHCR_TTE != 0 {
                    // The tag's upper half goes first.
                    self.sif.sif1_out.push((tag >> 64) as u32);
                    self.sif.sif1_out.push((tag >> 96) as u32);
                }
                moved = true;
                continue;
            }
            let madr = self.reg(SIF1_BASE + MADR);
            let v = self.read128(Self::dma_address(madr));
            for k in 0..4 {
                self.sif.sif1_out.push((v >> (32 * k)) as u32);
            }
            self.regs.insert(SIF1_BASE + MADR, madr.wrapping_add(16));
            self.regs.insert(SIF1_BASE + QWC, qwc - 1);
            moved = true;
        }
        moved
    }

    /// The IPU, taken out to run with the bus at hand (`ipu_pull`), another
    /// in its place: only the boxes move (tens of thousands of times a frame
    /// where a game decodes a movie's codes with VDEC).
    fn take_ipu(&mut self) -> Box<crate::ipu::Ipu> {
        let other = self
            .ipu_spare
            .take()
            .unwrap_or_else(|| Box::new(crate::ipu::Ipu::bare()));
        std::mem::replace(&mut self.ipu, other)
    }

    fn put_ipu(&mut self, ipu: Box<crate::ipu::Ipu>) {
        self.ipu_spare = Some(std::mem::replace(&mut self.ipu, ipu));
    }

    /// Runs the IPU's command as far as its input goes, feeds its input FIFO
    /// from DMA channel 4, drains its output to channel 3; its interrupt.
    fn run_ipu(&mut self) {
        let mut ipu = self.take_ipu();
        if let Some(t) = ipu.trace.as_mut() {
            t.frame = self.frames;
        }
        ipu.run(&mut || self.ipu_pull());
        while ipu.wants_input() {
            match self.ipu_pull() {
                Some(q) => ipu.write_fifo(q),
                None => break,
            }
        }
        self.put_ipu(ipu);
        // Channel 3: the output into memory, in normal mode.
        while self.reg(IPU_FROM) & CHCR_STR != 0 {
            let qwc = self.qwc(IPU_FROM);
            if qwc == 0 {
                self.dma_complete(3);
                break;
            }
            let Some(q) = self.ipu.output.pop_front() else { break };
            let madr = self.reg(IPU_FROM + MADR);
            let pc = std::mem::replace(&mut self.store_pc, 0xDA00_0003);
            self.write128(Self::dma_address(madr), q);
            self.store_pc = pc;
            self.regs.insert(IPU_FROM + MADR, madr.wrapping_add(16));
            self.regs.insert(IPU_FROM + QWC, qwc - 1);
        }
        if std::mem::take(&mut self.ipu.irq) {
            self.intc.raise(Interrupt::Ipu);
        }
    }

    /// Channel 4's next quadword for the IPU (normal or source chain mode),
    /// if it runs and has one.
    fn ipu_pull(&mut self) -> Option<u128> {
        loop {
            let chcr = self.reg(IPU_TO);
            if chcr & CHCR_STR == 0 {
                return None;
            }
            let chain = (chcr >> 2) & 3 == 1;
            let qwc = self.qwc(IPU_TO);
            if qwc == 0 {
                if !chain || self.chain_end[4] {
                    self.dma_complete(4);
                    return None;
                }
                self.chain_tag(4);
                continue;
            }
            let madr = self.reg(IPU_TO + MADR);
            let q = self.read128(Self::dma_address(madr));
            if let Some((log, taken, next)) = &mut self.ipu_sources {
                if madr != *next {
                    log.push((*taken, madr, 0));
                }
                *taken += 1;
                *next = madr.wrapping_add(16);
            }
            self.regs.insert(IPU_TO + MADR, madr.wrapping_add(16));
            self.regs.insert(IPU_TO + QWC, qwc - 1);
            if qwc == 1 && (!chain || self.chain_end[4]) {
                self.dma_complete(4);
            }
            return Some(q);
        }
    }

    /// Reads a channel's next source chain tag: sets MADR, QWC and TADR
    /// for the block it describes, and returns it.
    fn chain_tag(&mut self, ch: u32) -> u128 {
        let base = CHANNELS[ch as usize].0;
        let chcr = self.reg(base);
        let tadr = self.mfifo_addr(ch, self.reg(base + TADR));
        let tag = self.read128(Self::dma_address(tadr));
        let lo = tag as u64;
        if ch == 4
            && let Some((log, taken, _)) = &mut self.ipu_sources
        {
            log.push((*taken, tadr, lo));
        }
        if let Some((wch, from, to, log)) = &mut self.tag_watch {
            let addr = (lo >> 32) as u32 & 0x7FFF_FFFF;
            if ch == *wch && ((*from..*to).contains(&tadr) || (*from..*to).contains(&addr)) && log.len() < 4096 {
                log.push((tadr, lo));
            }
        }
        let qwc = (lo & 0xFFFF) as u32;
        let id = ((lo >> 28) & 7) as u32;
        let addr = ((lo >> 32) & 0xFFFF_FFF0) as u32;
        self.regs.insert(base, (chcr & 0xFFFF) | ((lo as u32) & 0xFFFF_0000));
        // The memory FIFO's drain: addresses that follow the tag (its data,
        // the next tag) wrap in the ring buffer, however far past its end.
        let in_ring = self.mfifo_drain() == Some(ch);
        let follow = |a: u32| {
            if in_ring {
                (a & self.reg(D_RBSR)) | self.reg(D_RBOR)
            } else {
                a
            }
        };
        let after = follow(tadr.wrapping_add(16));
        let past_data = follow(after.wrapping_add(qwc * 16));
        // TADR moves past every tag, REFE included: the kernel turns its
        // last REFE into a REF to append, and restarts without setting TADR.
        // The call stack: CHCR's ASP counts the addresses in ASR0 and
        // ASR1 (two at most). It outlives the transfer: a game may stop
        // its chain at a CALL (IRQ bit, TIE) and restart it at a RET,
        // which goes on after the CALL (Midnight Club's frames).
        let mut asp = (chcr >> 4) & 3;
        let (madr, next, mut end) = match id {
            // REFE, CNT, NEXT, REF, REFS, CALL, RET, END.
            0 => (addr, after, true),
            1 => (after, past_data, false),
            2 => (after, addr, false),
            3 | 4 => (addr, after, false),
            5 if asp < 2 => {
                self.regs.insert(base + if asp == 0 { ASR0 } else { ASR1 }, past_data);
                asp += 1;
                (after, addr, false)
            }
            6 if asp > 0 => {
                asp -= 1;
                (after, self.reg(base + if asp == 0 { ASR0 } else { ASR1 }), false)
            }
            // A RET with nothing to return to ends the chain, as END does;
            // a third CALL too (the stack holds two).
            _ => (after, tadr, true),
        };
        let chcr = self.reg(base);
        self.regs.insert(base, (chcr & !0x30) | (asp << 4));
        if lo >> 31 & 1 != 0 && chcr & CHCR_TIE != 0 {
            end = true;
        }
        self.chain_end[ch as usize] = end;
        let (madr, next) = (self.mfifo_addr(ch, madr), self.mfifo_addr(ch, next));
        self.regs.insert(base + MADR, madr);
        self.regs.insert(base + QWC, qwc);
        self.regs.insert(base + TADR, next);
        tag
    }

    /// The scratchpad's outgoing channel (8) in chain mode: a destination
    /// chain, its tags read from the scratchpad (at SADR, which moves past
    /// them), each giving the memory address (MADR) and count of the data
    /// after it. CNTS and CNT go on, END (or any other ID) ends, as does
    /// a tag asking for an interrupt with TIE set. Vice City's animations
    /// come back from the scratchpad so: their tags went in ahead of their
    /// data (TTE), REF ones the game turns into CNT ones there.
    fn spr_dest_tag(&mut self) -> u128 {
        let base = CHANNELS[8].0;
        let chcr = self.reg(base);
        let sadr = self.reg(base + 0x80);
        let tag = self.read128(SCRATCHPAD + (sadr & 0x3FF0));
        self.regs.insert(base + 0x80, sadr.wrapping_add(16) & 0x3FF0);
        let lo = tag as u64;
        let id = (lo >> 28) & 7;
        self.regs.insert(base, (chcr & 0xFFFF) | ((lo as u32) & 0xFFFF_0000));
        self.chain_end[8] = !matches!(id, 0 | 1) || (lo >> 31 & 1 != 0 && chcr & CHCR_TIE != 0);
        self.regs.insert(base + MADR, ((lo >> 32) & 0xFFFF_FFF0) as u32);
        self.regs.insert(base + QWC, (lo & 0xFFFF) as u32);
        tag
    }

    /// The memory FIFO's drain, when on (D_CTRL's MFD: VIF1 or the GIF):
    /// the scratchpad's channel (8) fills a ring buffer in memory, which
    /// the drain's source chain reads, its tags and their data wrapping in
    /// the ring.
    fn mfifo_drain(&self) -> Option<u32> {
        match (self.reg(D_CTRL) >> 2) & 3 {
            2 => Some(1),
            3 => Some(2),
            _ => None,
        }
    }

    /// An address in the ring buffer, wrapped.
    fn ring(&self, addr: u32) -> u32 {
        (addr & self.reg(D_RBSR)) | self.reg(D_RBOR)
    }

    /// Channel `ch`'s address, wrapped when it is the drain's in the ring
    /// (or just past its end); others (a REF tag's data) as they are.
    fn mfifo_addr(&self, ch: u32, addr: u32) -> u32 {
        if self.mfifo_drain() != Some(ch) {
            return addr;
        }
        let (rbor, rbsr) = (self.reg(D_RBOR), self.reg(D_RBSR));
        if (rbor..=rbor.wrapping_add(rbsr).wrapping_add(16)).contains(&addr) {
            self.ring(addr)
        } else {
            addr
        }
    }

    /// Path 3 is masked, by GIF_MODE or VIF1's MSKPATH3. A mask a VIF1
    /// DMA list left on does not hold transfers started after the list in
    /// the same frame: VIF1 runs its lists at once here, where on the
    /// console the list would still be running, the transfer going before
    /// it reaches the mask (games end a list masking path 3, start an
    /// upload, and wait for it before the next list, which unmasks it).
    /// From the next vertical blank it holds (see `advance`), and at once
    /// a transfer started before the list's end, which waits for the next
    /// list (TOCA Race Driver 3's textures for a damaged car: let go early,
    /// its shadow was drawn over them). One the EE writes to VIF1's FIFO
    /// holds, as on the console.
    fn path3_masked(&self) -> bool {
        self.reg(GIF_MODE) & 1 != 0 || (self.vif1.mask_path3 && !self.path3_mask_by_dma)
    }

    /// A path 3 transfer started, held back by the mask.
    fn path3_waiting(&self) -> bool {
        self.reg(GIF_BASE) & CHCR_STR != 0 && self.path3_masked()
    }

    /// Runs path 3's transfer if it waited for the mask, now lifted.
    fn resume_path3(&mut self) {
        if self.reg(GIF_BASE) & CHCR_STR != 0 && !self.path3_masked() {
            self.run_dma(2);
        }
    }

    /// Runs a transfer to VIF0, VIF1, the GIF or the scratchpad at once,
    /// in normal or source chain mode.
    fn run_dma(&mut self, ch: u32) {
        let base = CHANNELS[ch as usize].0;
        // Path 3 masked: it waits (started, its data in the FIFO for
        // GIF_STAT) until the mask is lifted (`resume_path3`).
        if ch == 2 && self.path3_masked() {
            return;
        }
        // VIF1 towards memory: a readback's data from the GS
        // (`Gs::local_to_host`), in normal mode. Past its end (or with none:
        // the GPU's rendering without `fetch_vram`) memory stays as it was:
        // the console's transfer would wait for data that never comes.
        if ch == 1 && self.reg(base) & 1 == 0 {
            self.readback();
            let (mut madr, qwc) = (self.reg(base + MADR), self.qwc(base));
            let pc = std::mem::replace(&mut self.store_pc, 0xDA00_0001);
            for _ in 0..qwc {
                if let Some(q) = self.gs.read_download() {
                    self.write128(Self::dma_address(madr), q);
                }
                madr = madr.wrapping_add(16);
            }
            self.store_pc = pc;
            self.regs.insert(base + MADR, madr);
            self.regs.insert(base + QWC, 0);
            self.dma_complete(ch);
            return;
        }
        // Interleave mode (the scratchpad's channels): after every TQWC
        // quadwords, memory skips SQWC (D_SQWC); the scratchpad's side is
        // contiguous.
        let interleave = (ch == 8 || ch == 9) && (self.reg(base) >> 2) & 3 == 2;
        let sqwc = self.reg(D_SQWC);
        let (skip, run) = (sqwc & 0xFF, (sqwc >> 16) & 0xFF);
        let mut in_run = 0;
        // A paced path 3 stops at the end of its packet group, when more
        // data follows: the chain's tags go on to it, or to its end (TOCA
        // Race Driver 3 ends a frame's textures with an empty tag, and lets
        // none go for it).
        let mut held = false;
        for _ in 0..0x40_0000 {
            // A VIF stalled by a code's IRQ bit takes no more: the channel
            // fills its FIFO (`Vif::held`), then waits until STC (see
            // `hw_write32`). A short transfer ends so, its rest in the FIFO.
            if ch <= 1 && self.vif_mut(ch).stalled && self.vif_mut(ch).held.len() + 4 > self.vif_mut(ch).fifo_words() {
                return;
            }
            let chcr = self.reg(base);
            let chain = Self::dma_chain(ch, chcr);
            let qwc = self.qwc(base);
            if qwc == 0 {
                if !chain || self.chain_end[ch as usize] {
                    break;
                }
                // The memory FIFO's drain, caught up with what the
                // scratchpad's channel wrote: it waits (MFIFO empty).
                if self.mfifo_drain() == Some(ch)
                    && self.mfifo_addr(ch, self.reg(base + TADR)) == self.reg(SPR_FROM_BASE + MADR)
                {
                    self.d_stat |= 1 << 14;
                    return;
                }
                if ch == 1 && self.vif1_tags(base, chcr) {
                    continue;
                }
                let tadr = self.reg(base + TADR);
                let tag = if ch == 8 {
                    self.spr_dest_tag()
                } else {
                    self.chain_tag(ch)
                };
                // VIF1's words in the tag, and its data right behind.
                if ch == 1 && chcr & CHCR_TTE != 0 {
                    let (madr, qwc) = (self.reg(base + MADR), self.qwc(base));
                    if qwc != 0
                        && madr == tadr.wrapping_add(16)
                        && self.vif1_takes_runs()
                        && self.vif1_in_ram(tadr, qwc + 1).is_some()
                    {
                        self.vu1q.vif1_tag(&mut self.vif1);
                        self.vif1_run(base, qwc, true);
                        continue;
                    }
                }
                if chcr & CHCR_TTE != 0 && ch <= 1 {
                    // The tag's second half (`Vif::qpos`).
                    if ch == 1 {
                        self.vu1q.vif1_tag(&mut self.vif1);
                    } else if self.vif0.held.is_empty() {
                        self.vif0.qpos = 2;
                    }
                    let words = [(tag >> 64) as u32, (tag >> 96) as u32];
                    self.dma_sink(ch, &words, 0);
                } else if chcr & CHCR_TTE != 0 && ch == 9 {
                    // To the scratchpad: the whole tag, before its data.
                    self.dma_sink(ch, &[], tag);
                }
                continue;
            }
            if held {
                return;
            }
            // VIF1's quadwords in one go (not with a diagnostic watching
            // each one's address).
            if ch == 1 && self.vif1_takes_runs() {
                self.vif1_run(base, qwc, false);
                continue;
            }
            // The scratchpad's, to or from memory, in a loop of their own
            // (not with a diagnostic watching writes).
            if (ch == 8 || ch == 9)
                && self.value_watch.is_none()
                && self.addr_watch.is_none()
                && self.ipu_watch.is_empty()
            {
                let stride = if interleave { (skip, run) } else { (0, 0) };
                if self.spr_run(ch, base, qwc, stride, &mut in_run) > 0 {
                    continue;
                }
            }
            // Path 3's from memory (not the memory FIFO's ring), in a
            // loop of its own.
            if ch == 2 && self.mfifo_drain().is_none() {
                let madr = self.reg(base + MADR);
                if madr & 0x8000_0000 == 0 && Self::dma_address(madr) as usize + 16 * qwc as usize <= RAM_SIZE {
                    held = self.gif_run(base, madr, qwc);
                    continue;
                }
            }
            let madr = self.mfifo_addr(ch, self.reg(base + MADR));
            let mfifo_fill = ch == 8 && self.mfifo_drain().is_some();
            let q = if ch == 8 {
                // From the scratchpad (SADR) to memory: into the ring
                // buffer when the memory FIFO is on.
                let sadr = self.reg(base + 0x80);
                self.regs.insert(base + 0x80, sadr.wrapping_add(16) & 0x3FF0);
                let v = self.read128(SCRATCHPAD + (sadr & 0x3FF0));
                let to = if mfifo_fill { self.ring(madr) } else { madr };
                let pc = std::mem::replace(&mut self.store_pc, 0xDA00_0008);
                self.write128(Self::dma_address(to), v);
                self.store_pc = pc;
                None
            } else {
                Some(self.read128(Self::dma_address(madr)))
            };
            let mut next = madr.wrapping_add(16);
            if mfifo_fill {
                next = self.ring(next);
            }
            if interleave && run > 0 {
                in_run += 1;
                if in_run == run {
                    in_run = 0;
                    next = next.wrapping_add(16 * skip);
                }
            }
            self.regs.insert(base + MADR, next);
            self.regs.insert(base + QWC, qwc - 1);
            if let Some(q) = q {
                if ch == 2 {
                    self.gs.dma_source = madr;
                    self.path3_seen = true;
                }
                if ch == 1 {
                    self.vif1.dma_source = madr;
                }
                let words: [u32; 4] = std::array::from_fn(|k| (q >> (32 * k)) as u32);
                self.dma_sink(ch, &words, q);
                held = ch == 2 && self.path3_paced && self.gif.at_eop(2);
            }
        }
        if ch == 2 {
            self.path3_paced = false;
        }
        self.dma_complete(ch);
        // VIF1's data may have lifted path 3's mask; one it left on is a
        // list's (see `path3_masked`), but holds a transfer under way
        // already: what is left of it is for the next list to let go.
        if ch == 1 {
            self.path3_mask_by_dma = self.vif1.mask_path3 && self.reg(GIF_BASE) & CHCR_STR == 0;
            self.resume_path3();
        }
        // The memory FIFO filled: its drain goes on.
        if ch == 8
            && let Some(drain) = self.mfifo_drain()
            && self.reg(CHANNELS[drain as usize].0) & CHCR_STR != 0
        {
            self.run_dma(drain);
        }
    }

    /// The scratchpad's channel `ch` (8: from it, 9: to it): `qwc`
    /// quadwords between SADR and memory at MADR, as `run_dma`'s loop takes
    /// them one at a time (megabytes a second in Jak and Daxter), without
    /// its checks for each. `stride`: interleave mode's (skip, run), and
    /// `in_run` its count. With the memory FIFO on, channel 8 fills its
    /// ring. Stops before a quadword out of RAM (the scratchpad's own
    /// address): how many it moved.
    fn spr_run(&mut self, ch: u32, base: u32, qwc: u32, stride: (u32, u32), in_run: &mut u32) -> u32 {
        let (skip, run) = stride;
        let ring = ch == 8 && self.mfifo_drain().is_some();
        let (rbor, rbsr) = (self.reg(D_RBOR), self.reg(D_RBSR));
        let in_ring = |a: u32| if ring { (a & rbsr) | rbor } else { a };
        let mut madr = self.reg(base + MADR);
        let mut sadr = self.reg(base + 0x80);
        let mut done = 0;
        // In one piece as far as memory and the scratchpad go: Jak and
        // Daxter moves some megabytes a frame so.
        while run == 0 && !ring && done < qwc && madr & 0x8000_0000 == 0 {
            let at = Self::dma_address(madr) as usize;
            let s = (sadr & 0x3FF0) as usize;
            // (The address's top bit is the scratchpad's: not past it.)
            let n = (16 * (qwc - done) as usize)
                .min(RAM_SIZE - at)
                .min(self.scratchpad.len() - s)
                .min((0x8000_0000 - (madr & !15)) as usize);
            if ch == 8 {
                self.ram[at..at + n].copy_from_slice(&self.scratchpad[s..s + n]);
                for line in at / CODE_LINE..(at + n).div_ceil(CODE_LINE) {
                    self.wrote_ram((line * CODE_LINE) as u32);
                }
            } else {
                self.scratchpad[s..s + n].copy_from_slice(&self.ram[at..at + n]);
            }
            sadr = sadr.wrapping_add(n as u32) & 0x3FF0;
            madr = madr.wrapping_add(n as u32);
            done += n as u32 / 16;
        }
        while done < qwc && in_ring(madr) & 0x8000_0000 == 0 {
            let at = Self::dma_address(in_ring(madr)) as usize;
            let s = (sadr & 0x3FF0) as usize;
            if ch == 8 {
                let (ram, spr) = (&mut self.ram, &self.scratchpad);
                ram[at..at + 16].copy_from_slice(&spr[s..s + 16]);
                self.wrote_ram(at as u32);
            } else {
                self.scratchpad[s..s + 16].copy_from_slice(&self.ram[at..at + 16]);
            }
            sadr = sadr.wrapping_add(16) & 0x3FF0;
            madr = in_ring(madr.wrapping_add(16));
            if run > 0 {
                *in_run += 1;
                if *in_run == run {
                    *in_run = 0;
                    madr = madr.wrapping_add(16 * skip);
                }
            }
            done += 1;
        }
        if done > 0 {
            self.regs.insert(base + MADR, madr);
            self.regs.insert(base + QWC, qwc - done);
            self.regs.insert(base + 0x80, sadr);
        }
        done
    }

    /// Path 3's `qwc` quadwords at `madr` in memory, as `run_dma`'s loop
    /// takes them one at a time (megabytes a second in Kya), without its
    /// checks for each: whether a paced path 3 stopped at the end of its
    /// packet group.
    fn gif_run(&mut self, base: u32, madr: u32, qwc: u32) -> bool {
        let start = Self::dma_address(madr) as usize;
        let mut k = 0;
        while k < qwc {
            let at = start + 16 * k as usize;
            let q = u128::from_le_bytes(self.ram[at..at + 16].try_into().expect("16 bytes"));
            self.gs.dma_source = madr.wrapping_add(16 * k);
            self.path3_seen = true;
            self.path3(q);
            k += 1;
            // The packet's data after it that the GIF takes whole, in one
            // go: `path3` placed the path after VU1's work, and none comes
            // while the DMA runs (megabytes of textures a frame, THPS4).
            let n = self.gif.plain_run(2).min(qwc - k);
            if n > 1 {
                let at = start + 16 * k as usize;
                self.gs.dma_source = madr.wrapping_add(16 * k);
                self.gif
                    .write_bytes(2, &self.ram[at..at + 16 * n as usize], &mut self.gs);
                k += n;
            }
            let left = qwc - k;
            self.regs.insert(base + MADR, madr.wrapping_add(16 * k));
            self.regs.insert(base + QWC, left);
            if self.path3_paced && self.gif.at_eop(2) {
                return true;
            }
        }
        false
    }

    /// `qwc` quadwords from VIF1's MADR, to VIF1 in one call rather than one
    /// a quadword. A code's IRQ bit stalling it leaves in its FIFO what the
    /// quadwords one by one would (the rest of the quadword it stopped in,
    /// then whole ones while they fit), the rest still to transfer.
    /// `tagged`: after the tag's second half, just before them (in RAM:
    /// `vif1_in_ram`).
    fn vif1_run(&mut self, base: u32, qwc: u32, tagged: bool) {
        let madr = self.reg(base + MADR);
        self.vif1.dma_source = madr;
        // From memory as it is, the usual case (megabytes a frame).
        let ram = self
            .vif1_in_ram(madr, qwc)
            .and_then(|at| self.ram.get(at.start - if tagged { 8 } else { 0 }..at.end));
        if let Some(words) = ram.and_then(|b| bytemuck::try_cast_slice(b).ok()) {
            self.vu1q.vif1(&mut self.vif1, &mut self.vu1, words);
            self.regs.insert(base + MADR, madr.wrapping_add(16 * qwc));
            self.regs.insert(base + QWC, 0);
            self.vif1_released();
        } else {
            let mut words = std::mem::take(&mut self.vif1_words);
            words.clear();
            if tagged {
                let half = self.read64(Self::dma_address(madr) - 8);
                words.extend([half as u32, (half >> 32) as u32]);
            }
            let next = self.vif1_words_from(madr, qwc, Some(&mut words));
            self.regs.insert(base + MADR, next);
            self.regs.insert(base + QWC, 0);
            self.vif1(&words);
            self.vif1_words = words;
        }
        self.vif1_stall(base, madr, qwc);
    }

    /// After `qwc` quadwords from `madr` were given to VIF1: if it stalled,
    /// what its FIFO cannot hold is still to transfer.
    fn vif1_stall(&mut self, base: u32, madr: u32, qwc: u32) {
        if self.vif1.stalled {
            // (Its FIFO was empty: what it holds is what it did not take.)
            let untaken = self.vif1.held.len();
            let (rest, extra) = (untaken % 4, (untaken / 4) as u32);
            let fit = (self.vif1.fifo_words().saturating_sub(rest) / 4) as u32;
            let back = extra - extra.min(fit);
            if back > 0 {
                let keep = self.vif1.held.len() - 4 * back as usize;
                self.vif1.held.truncate(keep);
                let next = self.vif1_words_from(madr, qwc - back, None);
                self.regs.insert(base + MADR, next);
                self.regs.insert(base + QWC, back);
            }
        }
    }

    /// VIF1's chain, from its next tag on: the tags with little data (CNT,
    /// NEXT, REF, REFS), one after the other, as `chain_tag` and `vif1_run`
    /// would take each, their words queued for VU1 in one go. Games send
    /// thousands of them a frame (007: Nightfire 11,000, a matrix or a few
    /// registers each). False: the next is not one of them.
    fn vif1_tags(&mut self, base: u32, chcr: u32) -> bool {
        const MOST: u32 = 32;
        if chcr & CHCR_TTE == 0
            || !self.vif1_takes_runs()
            || !self.vif1.at_start()
            || self.tag_watch.is_some()
            || self.mfifo_drain() == Some(1)
        {
            return false;
        }
        let mut words = std::mem::take(&mut self.vif1_words);
        words.clear();
        let mut tadr = self.reg(base + TADR);
        // The last tag taken, its data's place and size, and the next one's.
        let mut last = None;
        while words.len() < 2048 && self.vif1.at_start() {
            let ram = |at: u32, qwc: u32| {
                let from = Self::dma_address(at) as usize;
                (at & 0x8000_0000 == 0)
                    .then(|| self.ram.get(from..from + 16 * qwc as usize))
                    .flatten()
            };
            let Some(tag) = ram(tadr, 1) else { break };
            let [lo, addr, a, b] = std::array::from_fn(|k| {
                u32::from_le_bytes([tag[4 * k], tag[4 * k + 1], tag[4 * k + 2], tag[4 * k + 3]])
            });
            let (qwc, addr) = (lo & 0xFFFF, addr & 0xFFFF_FFF0);
            // (Not with its IRQ bit, which may end the chain.)
            if !(1..=MOST).contains(&qwc) || lo >> 31 != 0 {
                break;
            }
            let after = tadr.wrapping_add(16);
            let (madr, next) = match (lo >> 28) & 7 {
                1 => (after, after.wrapping_add(16 * qwc)),
                2 => (after, addr),
                3 | 4 => (addr, after),
                _ => break,
            };
            let Some(data) = ram(madr, qwc) else { break };
            // The tag's first half, which VIF1 does not get, as NOPs: its
            // words' places in their quadwords stay right (`Vif::qpos`).
            let start = words.len() + 2;
            words.extend([0, 0, a, b]);
            for q in data.as_chunks::<16>().0 {
                words.extend(bytemuck::cast::<[u8; 16], [u32; 4]>(*q));
            }
            self.vif1.qpos = 2;
            self.vif1.dma_source = madr;
            let took = self.vu1q.vif1_part(&mut self.vif1, &mut self.vu1, &words[start..]);
            last = Some((lo, madr, qwc));
            tadr = next;
            if self.vif1.stalled || self.vif1.path3_released {
                self.vif1.held.extend_from_slice(&words[start + took..]);
                words.truncate(start + took);
                break;
            }
        }
        self.vu1q.vif1_taken(&words);
        self.vif1_words = words;
        let Some((lo, madr, qwc)) = last else { return false };
        self.regs.insert(base, (chcr & 0xFFFF) | (lo & 0xFFFF_0000));
        self.chain_end[1] = false;
        self.regs.insert(base + MADR, madr.wrapping_add(16 * qwc));
        self.regs.insert(base + QWC, 0);
        self.regs.insert(base + TADR, tadr);
        self.vif1_released();
        self.vif1_stall(base, madr, qwc);
        true
    }

    /// Whether VIF1 takes its quadwords in one go (`vif1_run`): not
    /// stalled, nor with a diagnostic watching each one's address.
    fn vif1_takes_runs(&self) -> bool {
        !self.vif1.stalled && self.vif1.held.is_empty() && self.vif1.watch.is_none()
    }

    /// Where the `qwc` quadwords from `madr` for VIF1 are in memory, when
    /// they are there in one piece: not in the scratchpad, nor in the memory
    /// FIFO's ring.
    fn vif1_in_ram(&self, madr: u32, qwc: u32) -> Option<std::ops::Range<usize>> {
        let at = Self::dma_address(madr) as usize;
        let end = at + 16 * qwc as usize;
        (madr & 0x8000_0000 == 0 && end <= RAM_SIZE && self.mfifo_drain() != Some(1)).then_some(at..end)
    }

    /// The `qwc` quadwords from `madr` for VIF1, added to `words` if given,
    /// and where MADR is after them. In the memory FIFO's ring, the address
    /// wraps before each (`mfifo_addr`).
    fn vif1_words_from(&self, madr: u32, qwc: u32, mut words: Option<&mut Vec<u32>>) -> u32 {
        let mut copy = |at: u32, len: usize| {
            let Some(words) = words.as_mut() else { return };
            let at = Self::dma_address(at);
            let bytes = if at >= SCRATCHPAD {
                let at = (at - SCRATCHPAD) as usize;
                &self.scratchpad[at..at + len]
            } else {
                &self.ram[at as usize..at as usize + len]
            };
            words.extend(bytes.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)));
        };
        let ring = self.mfifo_drain() == Some(1);
        if self.vif1_in_ram(madr, qwc).is_some() {
            copy(madr, 16 * qwc as usize);
            return madr.wrapping_add(16 * qwc);
        }
        let (rbor, rbsr) = (self.reg(D_RBOR), self.reg(D_RBSR));
        let mut at = madr;
        for _ in 0..qwc {
            if ring && (rbor..=rbor.wrapping_add(rbsr).wrapping_add(16)).contains(&at) {
                at = (at & rbsr) | rbor;
            }
            copy(at, 16);
            at = at.wrapping_add(16);
        }
        at
    }

    /// Where a channel's data goes.
    fn dma_sink(&mut self, ch: u32, words: &[u32], q: u128) {
        match ch {
            0 => self.vif_write(0, words),
            1 => self.vif1(words),
            2 => {
                self.path3(q);
            }
            _ => {
                // To the scratchpad, at SADR.
                let sadr_reg = CHANNELS[ch as usize].0 + 0x80;
                let sadr = self.reg(sadr_reg);
                self.regs.insert(sadr_reg, sadr.wrapping_add(16) & 0x3FF0);
                let pc = std::mem::replace(&mut self.store_pc, 0xDA00_0009);
                self.write128(SCRATCHPAD + (sadr & 0x3FF0), q);
                self.store_pc = pc;
            }
        }
    }

    /// Words for VIF0 or VIF1 (`ch`), from DMA or its FIFO: those a stall
    /// leaves are held (`Vif::held`).
    fn vif_write(&mut self, ch: u32, words: &[u32]) {
        if ch == 1 {
            self.vu1q.vif1(&mut self.vif1, &mut self.vu1, words);
            return;
        }
        let took = if self.vif0.stalled {
            0
        } else {
            self.vif0.write(
                words,
                &mut Direct {
                    vu: &mut self.vu0,
                    gif: &mut self.gif,
                    gs: &mut self.gs,
                },
            )
        };
        self.vif0.held.extend_from_slice(&words[took..]);
    }

    fn vif_mut(&mut self, ch: u32) -> &mut Vif {
        if ch == 0 { &mut self.vif0 } else { &mut self.vif1 }
    }

    /// VIF1's words, to VU1's queue. Where an MSKPATH3 lifts path 3's
    /// mask, VIF1 stops: path 3's transfer waiting goes there, after the
    /// work queued before it (its sync runs that), then the rest. (Games
    /// mask path 3 around each batch's draws and let the next texture in
    /// between: Kya: Dark Lineage streams its textures so.)
    fn vif1(&mut self, words: &[u32]) {
        self.vu1q.vif1(&mut self.vif1, &mut self.vu1, words);
        self.vif1_released();
    }

    /// Goes on where VIF1 stopped for path 3, if it did.
    fn vif1_released(&mut self) {
        while std::mem::take(&mut self.vif1.path3_released) {
            self.path3_paced = true;
            self.resume_path3();
            if self.vif1.stalled {
                break;
            }
            let rest = std::mem::take(&mut self.vif1.held);
            self.vu1q.vif1(&mut self.vif1, &mut self.vu1, &rest);
        }
    }

    /// A quadword on the GIF's path 3, after VU1's queued work: run first, or
    /// only placed before it (`Vu1Queue::place`) when the EE cannot tell.
    /// It could from the GS's SIGNAL and FINISH in VU1's data, late: they must
    /// be known already (`Vu1Queue::signal`), or their interrupts be masked
    /// (what reads them otherwise syncs first) and path 3 not write them too.
    fn path3(&mut self, q: u128) {
        let hidden = self.vu1q.signal(&mut self.gs)
            || (self.signals_masked() && !self.gif.signals(2, q) && !self.vu1q.transfer_queued());
        if !(hidden && self.vu1q.place(&mut self.gif)) {
            self.sync_vu1(Why::Gif);
        }
        self.gif.write(2, q, &mut self.gs);
    }

    /// Before the EE reads or writes the GS's privileged register at `offset`.
    /// Of them, VU1's data changes CSR and SIGLBLID alone (SIGNAL, FINISH,
    /// LABEL), and IMR decides of their interrupts: the display's registers
    /// wait for nothing, unless an interrupt may come.
    fn sync_gs(&mut self, offset: u32) {
        let display = offset < 0x100 && self.signals_masked();
        if !display && !self.vu1q.signal(&mut self.gs) {
            self.sync_vu1(Why::Gs);
        }
    }

    /// CSR, for an EE that ignores its SIGNAL and FINISH (read as 0): the rest
    /// does not depend on VU1's data, which is then not waited for. None when
    /// their interrupts are not masked: the EE could tell.
    pub(crate) fn csr_without_signals(&self) -> Option<u64> {
        self.signals_masked().then(|| self.gs.read64(GS_CSR & 0x1FFF) & !3)
    }

    /// Whether the GS's SIGNAL and FINISH raise no interrupt: the EE cannot
    /// tell then when VU1's data wrote them, unless it looks (which syncs
    /// first, as unmasking them does).
    fn signals_masked(&self) -> bool {
        const MASKED: u64 = 1 << 8 | 1 << 9;
        self.gs.privileged.imr & MASKED == MASKED
    }

    /// In a game that reads GS memory back, what it draws is sent as the frame
    /// goes, not when it asks for the memory: VU1, the GS's worker and the
    /// GPU then work beside the EE, and are nearly done by then (they took
    /// half of SSX's frames after it asked). Changes nothing the EE sees.
    pub(crate) fn draw_ahead(&mut self, cycles: u64) {
        /// About a twentieth of a frame.
        const EVERY: u64 = 1 << 18;
        if self.ahead.0 == 0 {
            return;
        }
        self.ahead.1 += cycles;
        if self.ahead.1 < EVERY {
            return;
        }
        self.ahead = (self.ahead.0 - 1, 0);
        self.draw_now();
    }

    /// What VU1 and the GIF got so far goes to the GS's worker, if any.
    fn draw_now(&mut self) {
        if let Some(fetch) = self.fetch_vram.as_mut()
            && self.vu1q.place(&mut self.gif)
        {
            fetch(&mut self.gif, &self.gs, 0, &mut []);
        }
    }

    /// The data of a local to host transfer, before it is read, when the GS
    /// memory is the GPU's: from the copy the last readback took, or a new
    /// one when something may have written GS memory since (a game reads
    /// its picture back in strips, a transfer each). First only the pages
    /// the transfer reads, if it is small (SSX looks each frame whether the
    /// sun shows, 16×8 pixels of the depth buffer,
    /// or two places), and those between it and the ones before; all of the
    /// memory once that is much.
    fn readback(&mut self) {
        // The GS's worker draws what VU1 makes while VU1 is waited for.
        if self.vu1q.pending() {
            self.draw_now();
        }
        self.sync_vu1(Why::Gs);
        if !self.gs.download_wanted() {
            return;
        }
        if let Some(fetch) = self.fetch_vram.as_mut() {
            let mut wanted = self.gs.download_words();
            let (copy, held) = self.vram_copy.get_or_insert_with(Default::default);
            if !self.gif.memory_unchanged {
                *held = 0..0;
            }
            if wanted.start < held.start || wanted.end > held.end {
                if held.end > 0 {
                    let both = wanted.start.min(held.start)..wanted.end.max(held.end);
                    // The second or third small one, or strips of a picture.
                    wanted = if both.end - both.start <= FEW {
                        both
                    } else {
                        0..crate::gs::mem::WORDS
                    };
                }
                let to = &mut copy.words[wanted.start as usize..wanted.end as usize];
                self.ahead.0 = AHEAD;
                if fetch(&mut self.gif, &self.gs, wanted.start, to) {
                    self.gif.memory_unchanged = true;
                    *held = wanted;
                } else {
                    self.vram_copy = None;
                }
            }
        }
        self.gs.serve_download(self.vram_copy.as_ref().map(|c| &c.0));
    }

    /// Runs VU1's queued work (see `vu1q`): before anything reads or
    /// changes what VU1, the GIF or the GS own.
    pub fn sync_vu1(&mut self, why: Why) {
        self.sync_vu1_with(|b| b.vu1q.run(&mut b.vu1, &mut b.gif, &mut b.gs, why));
    }

    /// Before the EE or a DMA reads VU1's memory, at `at` in its window.
    fn sync_vu1_memory(&mut self, at: u32) {
        self.sync_vu1_with(|b| b.vu1q.read_memory(at, &mut b.vu1, &mut b.gif, &mut b.gs));
    }

    fn sync_vu1_with(&mut self, run: impl FnOnce(&mut Self)) {
        let foreseen = self.vu1q.signal_queued();
        let csr = self.gs.privileged.csr;
        run(self);
        // SIGNAL set by VU1's work, none in what came for it: its programs
        // make them (`Vu1Queue::signal_queued`).
        if !foreseen && !csr & self.gs.privileged.csr & 1 != 0 {
            self.vu1q.vu_signals = true;
        }
    }

    /// Interrupts from the GS and the VIFs, to the INTC.
    pub fn sync_irqs(&mut self) {
        if std::mem::take(&mut self.gs.irq) {
            self.intc.raise(Interrupt::Gs);
        }
        if std::mem::take(&mut self.vif0.irq) {
            self.intc.raise(Interrupt::Vif0);
        }
        if std::mem::take(&mut self.vif1.irq) {
            self.intc.raise(Interrupt::Vif1);
        }
        if std::mem::take(&mut self.vu0.t_stopped) {
            self.intc.raise(Interrupt::Vu0);
        }
    }
}

/// Whether physical address `pa` is anything but the EE's memory: RAM, the
/// scratchpad, the BIOS.
fn beyond(pa: u32) -> bool {
    pa as usize >= RAM_SIZE && !(0x1FC0_0000..0x2000_4000).contains(&pa)
}

/// Slices the EE runs in one stretch, their ends skipped as nothing happens
/// there (`Bus::quiet`): most of a frame's 11,000. Exactly as if they were
/// not: when the EE reaches beyond its memory (`Bus::reach`), or for how the
/// slices end (`Ee::run`), time is where it would be.
#[derive(Default)]
pub(crate) struct Stretch {
    /// Under way, and not cut yet.
    pub on: bool,
    /// The cycle the first slice was due at, and its number in the epoch.
    pub start: u64,
    pub first: u32,
    /// The cycle of the instruction running, and that of the last jump that
    /// landed before it.
    pub now: u64,
    pub landed: u64,
    /// A wait was looked into: it counted the slices ended (`Ee::looked`).
    pub looked: bool,
    /// The cycle from which only time passes, in the idle loop: no wait is
    /// looked for in the slices after.
    pub idle: u64,
    /// Once cut: the slices that ended, and the cycle the one it was cut in
    /// ends at (the stretch's last).
    pub ended: u32,
    pub end: Option<u64>,
}

/// Registers kept as written: those from 0x10000000 (DMA, VIFs, GIF, IPU:
/// written per quadword moved) in an array, the others in a map.
#[derive(serde::Serialize, serde::Deserialize)]
struct HwRegs {
    hw: Box<[Option<u32>]>,
    other: BTreeMap<u32, u32>,
}

const HW_REGS: std::ops::Range<u32> = 0x1000_0000..0x1001_0000;

impl Default for HwRegs {
    fn default() -> Self {
        Self {
            hw: vec![None; HW_REGS.len() / 4].into_boxed_slice(),
            other: BTreeMap::new(),
        }
    }
}

impl HwRegs {
    #[inline]
    fn get(&self, pa: &u32) -> Option<&u32> {
        if HW_REGS.contains(pa) {
            self.hw[((pa - HW_REGS.start) / 4) as usize].as_ref()
        } else {
            self.other.get(pa)
        }
    }

    #[inline]
    fn insert(&mut self, pa: u32, v: u32) {
        if HW_REGS.contains(&pa) {
            self.hw[((pa - HW_REGS.start) / 4) as usize] = Some(v);
        } else {
            self.other.insert(pa, v);
        }
    }
}

/// Registers kept as written without being reported: those of the DMA
/// controller, the VIFs, GIF and IPU, which hold no state of their own here.
fn is_known_register(pa: u32) -> bool {
    matches!(pa, 0x1000_2000..0x1000_4000 | 0x1000_8000..0x1000_F000) || pa == D_CTRL || pa == D_PCR
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A VIF1 code with its IRQ bit sets STAT's INT, which FBRST's STC
    /// clears (Tekken 5's VIF1 handler checks it before resuming the GIF).
    #[test]
    fn vif_stat_int_until_stc() {
        let mut bus = Bus::new(&[]);
        assert_eq!(bus.read32(VIF1_STAT) & (1 << 11), 0);
        // NOP with the IRQ bit, through VIF1's FIFO.
        bus.write128(0x1000_5000, 0x8000_0000);
        assert_ne!(bus.read32(VIF1_STAT) & (1 << 11), 0);
        bus.write32(VIF1_FBRST, 1 << 3);
        assert_eq!(bus.read32(VIF1_STAT) & (1 << 11), 0);
    }

    /// The SIF's control register tells the EE of SIF0's data only while
    /// channel 5 is taking it: EELOAD waits for that to end (it waited for
    /// good, bit 13 staying up from the IOP's first transfer on).
    #[test]
    fn sif_control_tells_of_arriving_data() {
        let mut bus = Bus::new(&[]);
        bus.sif.regs.iop_write(0x40, 0x20);
        assert_eq!(bus.read32(SBUS_F240) & 0x3020, 0x20);
        // A quadword of data, channel 5 stopped: nothing is moving.
        bus.sif.sif0.extend([0; 4]);
        assert_eq!(bus.read32(SBUS_F240) & 0x3000, 0);
        bus.write32(SIF0_BASE, CHCR_STR | 0x84);
        assert_eq!(bus.read32(SBUS_F240) & 0x3000, 0x2000);
        bus.pump_sif();
        assert_eq!(bus.read32(SBUS_F240) & 0x3000, 0);
    }

    /// A readback with the GS elsewhere (`fetch_vram`): the data comes from
    /// a copy of its memory, taken again only once something else was sent
    /// there (Going Commando's menu reads its picture back in 52 strips), or
    /// for what a small one left out.
    #[test]
    fn readback_from_the_gs_elsewhere() {
        use crate::gs::{mem::psm, reg};
        use std::{cell::RefCell, rc::Rc};
        let mut bus = Bus::new(&[]);
        bus.gs.rendering = crate::gs::Rendering::Record;
        bus.gif.set_forward(true);
        let fetches = Rc::new(RefCell::new(Vec::new()));
        let count = fetches.clone();
        let mut there = (Gif::default(), Gs::default());
        bus.fetch_vram = Some(Box::new(move |gif, _, first, to| {
            let mut stream = Vec::new();
            gif.forward_to(&mut stream);
            crate::vu1q::replay_forwarded(
                &stream,
                &mut there.0,
                &mut there.1,
                &mut |_, _| Err("no VU1".into()),
                &mut |_| {},
            )
            .expect("a stream");
            to.copy_from_slice(&there.1.mem.words[first as usize..][..to.len()]);
            count.borrow_mut().push((first, to.len()));
            true
        }));
        let registers = |bus: &mut Bus, regs: &[(u8, u64)]| {
            // A PACKED tag, A+D each.
            bus.gif
                .write(2, 0xE << 64 | 1 << 60 | 1 << 15 | regs.len() as u128, &mut bus.gs);
            for &(r, v) in regs {
                bus.gif.write(2, u128::from(r) << 64 | u128::from(v), &mut bus.gs);
            }
        };
        let data = 0x4444_4444_3333_3333_2222_2222_1111_1111u128;
        let upload = |bus: &mut Bus, data: u128| {
            registers(
                bus,
                &[
                    (reg::BITBLTBUF, 1 << 48 | u64::from(psm::CT32) << 56),
                    (reg::TRXPOS, 2 << 32 | 3 << 48),
                    (reg::TRXREG, 4 | 1 << 32),
                    (reg::TRXDIR, 0),
                ],
            );
            // An IMAGE tag, one quadword.
            bus.gif.write(2, 2 << 58 | 1 << 15 | 1, &mut bus.gs);
            bus.gif.write(2, data, &mut bus.gs);
        };
        let back = |bus: &mut Bus, x: u64, y: u64| {
            registers(
                bus,
                &[
                    (reg::BITBLTBUF, 1 << 16 | u64::from(psm::CT32) << 24),
                    (reg::TRXPOS, x | y << 16),
                    (reg::TRXREG, 4 | 1 << 32),
                    (reg::TRXDIR, 1),
                ],
            );
            // VIF1's channel, towards memory.
            bus.write32(0x1000_9010, 0x1000);
            bus.write32(0x1000_9020, 1);
            bus.write32(0x1000_9000, 0x100);
            bus.read128(0x1000)
        };
        upload(&mut bus, data);
        assert_eq!(back(&mut bus, 2, 3), data);
        assert_eq!(back(&mut bus, 4, 3), data >> 64);
        assert_eq!(*fetches.borrow(), [(0, 2048)]);
        upload(&mut bus, !data);
        assert_eq!(back(&mut bus, 2, 3), !data);
        assert_eq!(*fetches.borrow(), [(0, 2048); 2]);
        // The next page: both then; far from there, all of the memory.
        let all = crate::gs::mem::WORDS as usize;
        assert_eq!(back(&mut bus, 2, 35), 0);
        assert_eq!(back(&mut bus, 2, 3), !data);
        assert_eq!(back(&mut bus, 1002, 2000), 0);
        assert_eq!(back(&mut bus, 2, 67), 0);
        assert_eq!(back(&mut bus, 2, 3), !data);
        assert_eq!(*fetches.borrow(), [(0, 2048), (0, 2048), (0, 4096), (0, all)]);
    }

    /// PAL timing once the game sets the CRTC's SYNCV for it (625
    /// half-lines a field): 50 frames a second, rather than 60 (GTA III's
    /// movies dropped pictures, their clock ahead of the vertical blanks).
    #[test]
    fn syncv_sets_pal_timing() {
        let mut bus = Bus::new(&[]);
        assert!(!bus.pal());
        assert_eq!(bus.frame_cycles(), EE_CLOCK / 60);
        bus.write64(0x1200_0060, 0x00A9_0005_0210_1401);
        assert!(bus.pal());
        assert_eq!(bus.frame_cycles(), EE_CLOCK / 50);
        let frames = bus.frames;
        for _ in 0..50 {
            bus.advance(EE_CLOCK / 50);
        }
        assert_eq!(bus.frames - frames, 50);
        // NTSC's values: 525 half-lines.
        bus.write64(0x1200_0060, 0x00C7_8006_01A0_1801);
        assert!(!bus.pal());
    }

    /// The scratchpad's channels move their quadwords as if one at a time:
    /// round the scratchpad's end and memory's, the low bits of addresses
    /// left out; and memory they write that holds compiled code is known.
    #[test]
    fn the_scratchpads_dma_wraps_where_quadwords_would() {
        for (ch, madr, sadr, qwc) in [
            (8, 0x0010_0000, 0x0000, 64),
            (8, 0x0010_0040, 0x3FC0, 16),
            (8, 0x01FF_FFE8, 0x3FF0, 5),
            (9, 0x01FF_FFD0, 0x0010, 0x500),
            (9, 0x0010_0008, 0x3F00, 0x440),
        ] {
            let base = CHANNELS[ch].0;
            let mut bus = Bus::new(&[]);
            for (k, b) in bus.scratchpad.iter_mut().enumerate() {
                *b = (k / 16 * 7 + k) as u8;
            }
            for k in 0..0x6000 {
                bus.ram[(0x01FF_FF00 + k) % RAM_SIZE] = (k / 16 * 5 + k) as u8;
                bus.ram[0x000F_FF00 + k] = (k / 16 * 3 + k) as u8;
            }
            let watched = [0x0010_0000, 0x0010_0040, 0x0010_0080, 0x0010_0140, 0x01FF_FFC0, 0];
            for line in watched {
                bus.watch_code(line / CODE_LINE as u32);
            }
            let (mut ram, mut spr) = (bus.ram.clone(), bus.scratchpad.clone());
            let mut lines = Vec::new();
            for k in 0..qwc {
                let at = ((madr & 0x01FF_FFF0) + 16 * k as usize) % RAM_SIZE;
                let s = (sadr + 16 * k as usize) % 0x4000;
                if ch == 8 {
                    ram[at..at + 16].copy_from_slice(&spr[s..s + 16]);
                    let line = at as u32 & !(CODE_LINE as u32 - 1);
                    if watched.contains(&line) && !lines.contains(&(line / CODE_LINE as u32)) {
                        lines.push(line / CODE_LINE as u32);
                    }
                } else {
                    spr[s..s + 16].copy_from_slice(&ram[at..at + 16]);
                }
            }
            bus.write32(base + MADR, madr as u32);
            bus.write32(base + 0x80, sadr as u32);
            bus.write32(base + QWC, qwc);
            bus.write32(base, CHCR_STR);
            assert!(bus.ram == ram, "channel {ch} from {madr:#x}: memory");
            assert!(bus.scratchpad == spr, "channel {ch} from {madr:#x}: the scratchpad");
            assert_eq!(bus.reg(base + QWC), 0);
            assert_eq!(bus.reg(base + MADR), madr as u32 + 16 * qwc);
            assert_eq!(bus.reg(base + 0x80), (sadr as u32 + 16 * qwc) & 0x3FF0);
            assert_eq!(bus.written_code, lines, "channel {ch} from {madr:#x}: code");
        }
    }

    /// A channel started in normal mode with no quadwords moves 0x10000:
    /// one, then its count wraps round (the IPU's input, here, which takes
    /// what its FIFO holds).
    #[test]
    fn a_normal_start_without_quadwords_moves_0x10000() {
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1);
        bus.write32(IPU_TO + MADR, 0x2000);
        bus.write32(IPU_TO + QWC, 0);
        bus.write32(IPU_TO, 0x101);
        assert_ne!(bus.read32(IPU_TO) & CHCR_STR, 0);
        let (fifo, fp) = bus.ipu.counts();
        let taken = fifo + fp;
        assert!(taken > 0);
        assert_eq!(bus.read32(IPU_TO + QWC), 0x1_0000 - taken);
        assert_eq!(bus.read32(IPU_TO + MADR), 0x2000 + 16 * taken);
    }

    /// Stopping a running channel by writing CHCR leaves its other fields:
    /// the chain mode and the last tag, which a restart goes on from.
    #[test]
    fn stopping_a_channel_keeps_its_mode_and_tag() {
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1);
        // The IPU's input: a REF of 64 quadwords; the IPU takes 10 at most.
        bus.write64(0x2000, 0x3000 << 32 | 3 << 28 | 64);
        bus.write32(IPU_TO + QWC, 0);
        bus.write32(IPU_TO + TADR, 0x2000);
        bus.write32(IPU_TO, 0x105);
        let running = bus.read32(IPU_TO);
        assert_eq!(running & 0x7000_010C, 0x3000_0104 | CHCR_STR);
        bus.write32(IPU_TO, 1);
        assert_eq!(bus.read32(IPU_TO), running & !CHCR_STR);
        // Stopped, the whole value is taken.
        bus.write32(IPU_TO, 1);
        assert_eq!(bus.read32(IPU_TO), 1);
    }

    /// A source chain restarted with data left stops after it when CHCR's
    /// tag is an end tag (REFE), and goes on to the next tag otherwise.
    #[test]
    fn a_restarted_chain_ends_as_its_tag_says() {
        let to_spr = CHANNELS[9].0;
        for (chcr, quadwords) in [(0x0000_0105, 2u32), (0x3000_0105, 3)] {
            let mut bus = Bus::new(&[]);
            bus.write32(D_CTRL, 1);
            // Two quadwords left at 0x1000; the next tag: a REFE of one at 0x3000.
            for k in 0..3 {
                bus.write128(0x1000 + 16 * k, u128::from(k) + 1);
            }
            bus.write128(0x3000, 3);
            bus.write64(0x2000, 0x3000 << 32 | 1);
            bus.write32(to_spr + MADR, 0x1000);
            bus.write32(to_spr + QWC, 2);
            bus.write32(to_spr + TADR, 0x2000);
            bus.write32(to_spr + 0x80, 0);
            bus.write32(to_spr, chcr);
            let got: Vec<u128> = (0..4).map(|k| bus.read128(SCRATCHPAD + 16 * k)).collect();
            let want: Vec<u128> = [1, 2, 3, 0]
                .iter()
                .enumerate()
                .map(|(k, &v)| if k < quadwords as usize { v } else { 0 })
                .collect();
            assert_eq!(got, want, "CHCR {chcr:08X}");
            assert_eq!(bus.read32(to_spr) & CHCR_STR, 0);
        }
    }

    /// A chain stopped at a CALL (its IRQ bit, TIE) and restarted at a RET
    /// returns after the CALL: the call stack (CHCR's ASP, ASR0) outlives
    /// the restart (Midnight Club's frames).
    #[test]
    fn a_ret_after_a_restart_returns_from_the_call() {
        let to_spr = CHANNELS[9].0;
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1);
        // A CALL of one quadword with its IRQ bit, to 0x3000; after its data, an END of one.
        bus.write64(0x2000, 1 << 31 | 5 << 28 | 0x3000 << 32 | 1);
        bus.write128(0x2010, 1);
        bus.write64(0x2020, 7 << 28 | 1);
        bus.write128(0x2030, 2);
        // The handler's RET, with nothing to move.
        bus.write64(0x4000, 6 << 28);
        bus.write32(to_spr + TADR, 0x2000);
        bus.write32(to_spr + 0x80, 0);
        bus.write32(to_spr, 0x185);
        assert_eq!(
            bus.read32(to_spr) & (CHCR_STR | 0x30),
            0x10,
            "stopped at the CALL, one address pushed"
        );
        bus.write32(to_spr + TADR, 0x4000);
        let chcr = bus.read32(to_spr);
        bus.write32(to_spr, chcr | CHCR_STR);
        assert_eq!([bus.read128(SCRATCHPAD), bus.read128(SCRATCHPAD + 16)], [1, 2]);
        assert_eq!(bus.read32(to_spr) & (CHCR_STR | 0x30), 0);
    }

    /// The scratchpad's outgoing channel in chain mode follows the tags
    /// in the scratchpad: CNT ones go on with the tag after their data,
    /// and END stops (Vice City's cutscene animations).
    #[test]
    fn a_destination_chain_follows_the_scratchpads_tags() {
        let from_spr = CHANNELS[8].0;
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1);
        // CNT of two to 0x1000, CNT of one to 0x3000, END.
        bus.write128(SCRATCHPAD, 0x1000 << 32 | 1 << 28 | 2);
        bus.write128(SCRATCHPAD + 0x10, 0xA);
        bus.write128(SCRATCHPAD + 0x20, 0xB);
        bus.write128(SCRATCHPAD + 0x30, 0x3000 << 32 | 1 << 28 | 1);
        bus.write128(SCRATCHPAD + 0x40, 0xC);
        bus.write128(SCRATCHPAD + 0x50, 7 << 28);
        bus.write128(SCRATCHPAD + 0x60, 0xD);
        bus.write32(from_spr + QWC, 0);
        bus.write32(from_spr + 0x80, 0);
        bus.write32(from_spr, 0x104);
        assert_eq!(
            [bus.read128(0x1000), bus.read128(0x1010), bus.read128(0x3000)],
            [0xA, 0xB, 0xC]
        );
        assert_eq!(bus.read128(0x3010), 0);
        assert_eq!(bus.read32(from_spr) & CHCR_STR, 0);
        assert_eq!(bus.read32(from_spr + 0x80), 0x60);
    }

    /// VIF1's MSKPATH3 shows in GIF_STAT (M3P), as games wait for it;
    /// GIF_MODE's mask too (M3R).
    #[test]
    fn path3_masks_show_in_gif_stat() {
        let mut bus = Bus::new(&[]);
        assert_eq!(bus.read32(GIF_STAT) & 3, 0);
        bus.write128(0x1000_5000, 0x0600_8000);
        assert_eq!(bus.read32(GIF_STAT) & 3, 2);
        bus.write128(0x1000_5000, 0x0600_0000);
        assert_eq!(bus.read32(GIF_STAT) & 3, 0);
        bus.write32(GIF_MODE, 1);
        assert_eq!(bus.read32(GIF_STAT) & 3, 1);
    }

    /// The memory FIFO: the scratchpad's channel fills the ring buffer,
    /// VIF1 drains it (a CNT tag and its quadword), then waits (MFIFO
    /// empty), still started, its TADR where the next tag will be.
    #[test]
    fn the_memory_fifo_drains_what_is_written() {
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1 | 2 << 2);
        bus.write32(D_RBOR, 0x10_0000);
        bus.write32(D_RBSR, 0xFF0);
        // The scratchpad channel's write pointer at the ring's start, then
        // VIF1's source chain, from the ring, started first: empty.
        bus.write32(SPR_FROM_BASE + MADR, 0x10_0000);
        bus.write32(0x1000_9000 + TADR, 0x10_0000);
        bus.write32(0x1000_9000, CHCR_STR | 1 << 2 | 1);
        assert_ne!(bus.read32(D_STAT) & 1 << 14, 0);
        // A CNT tag of one quadword (VIF NOPs), then the quadword, from the
        // scratchpad into the ring.
        bus.write128(SCRATCHPAD, 1 | 1 << 28);
        bus.write128(SCRATCHPAD + 16, 0);
        bus.write32(D_STAT, 1 << 14);
        bus.write32(SPR_FROM_BASE + 0x80, 0);
        bus.write32(SPR_FROM_BASE + QWC, 2);
        bus.write32(SPR_FROM_BASE, CHCR_STR);
        assert_eq!(bus.read32(SPR_FROM_BASE + MADR), 0x10_0020);
        assert_eq!(bus.read32(0x1000_9000 + TADR), 0x10_0020);
        assert_ne!(bus.read32(0x1000_9000) & CHCR_STR, 0);
        assert_ne!(bus.read32(D_STAT) & 1 << 14, 0);
    }

    /// A tag at the ring's end: its data and the next tag wrap to its
    /// start, however far past the end they would be.
    #[test]
    fn the_memory_fifo_wraps() {
        let mut bus = Bus::new(&[]);
        bus.write32(D_CTRL, 1 | 2 << 2);
        bus.write32(D_RBOR, 0x10_0000);
        // Four quadwords.
        bus.write32(D_RBSR, 0x30);
        bus.write32(SPR_FROM_BASE + MADR, 0x10_0030);
        bus.write32(0x1000_9000 + TADR, 0x10_0030);
        bus.write32(0x1000_9000, CHCR_STR | 1 << 2 | 1);
        // A CNT tag of two quadwords, in the last slot: its data in the
        // first two, the next tag in the third.
        bus.write128(SCRATCHPAD, 2 | 1 << 28);
        bus.write128(SCRATCHPAD + 16, 0);
        bus.write128(SCRATCHPAD + 32, 0);
        bus.write32(SPR_FROM_BASE + 0x80, 0);
        bus.write32(SPR_FROM_BASE + QWC, 3);
        bus.write32(SPR_FROM_BASE, CHCR_STR);
        assert_eq!(bus.read32(SPR_FROM_BASE + MADR), 0x10_0020);
        assert_eq!(bus.read32(0x1000_9000 + TADR), 0x10_0020);
        assert_ne!(bus.read32(0x1000_9000) & CHCR_STR, 0);
    }

    /// A mask a VIF1 DMA list leaves on does not hold an upload started
    /// after it (it went before the mask, on the console).
    #[test]
    fn a_mask_left_by_a_vif1_list_does_not_hold_later_uploads() {
        let mut bus = Bus::new(&[]);
        // VIF1's list: MSKPATH3 on, by DMA.
        bus.write128(0x2000, 0x0600_8000);
        bus.write32(0x1000_9000 + MADR, 0x2000);
        bus.write32(0x1000_9000 + QWC, 1);
        bus.write32(0x1000_9000, CHCR_STR | 1);
        assert_eq!(bus.read32(GIF_STAT) & 2, 2);
        // Then an upload: it runs.
        bus.write128(0x1000, 1 << 15);
        bus.write32(GIF_BASE + MADR, 0x1000);
        bus.write32(GIF_BASE + QWC, 1);
        bus.write32(GIF_BASE, CHCR_STR);
        assert_eq!(bus.read32(GIF_BASE) & CHCR_STR, 0);
    }

    /// Path 3 waits while masked: its DMA stays started, GIF_STAT shows
    /// its data queued in the FIFO; it runs when the mask is lifted.
    #[test]
    fn path3_waits_while_masked() {
        let mut bus = Bus::new(&[]);
        bus.write128(0x1000_5000, 0x0600_8000);
        // A normal transfer of one quadword: an empty GIF tag (EOP).
        bus.write128(0x1000, 1 << 15);
        bus.write32(GIF_BASE + MADR, 0x1000);
        bus.write32(GIF_BASE + QWC, 1);
        bus.write32(GIF_BASE, CHCR_STR);
        assert_ne!(bus.read32(GIF_BASE) & CHCR_STR, 0);
        assert_eq!(bus.read32(GIF_STAT) >> 24 & 0x1F, 1);
        bus.write128(0x1000_5000, 0x0600_0000);
        assert_eq!(bus.read32(GIF_BASE) & CHCR_STR, 0);
        assert_eq!(bus.read32(GIF_STAT) >> 24 & 0x1F, 0);
    }

    /// Let go by VIF1's MSKPATH3, path 3 moves a packet group (to EOP) at
    /// a time: one there, then one each slice; the channel ends with its
    /// last.
    #[test]
    fn path3_let_go_by_vif1_moves_a_packet_at_a_time() {
        let mut bus = Bus::new(&[]);
        bus.write128(0x1000_5000, 0x0600_8000);
        // Three empty GIF tags, each the last of its packet (EOP).
        for k in 0..3 {
            bus.write128(0x1000 + 16 * k, 1 << 15);
        }
        bus.write32(GIF_BASE + MADR, 0x1000);
        bus.write32(GIF_BASE + QWC, 3);
        bus.write32(GIF_BASE, CHCR_STR);
        bus.write128(0x1000_5000, 0x0600_0000);
        assert_eq!(bus.read32(GIF_BASE + MADR), 0x1010);
        bus.advance(1);
        assert_eq!(bus.read32(GIF_BASE + MADR), 0x1020);
        assert_ne!(bus.read32(GIF_BASE) & CHCR_STR, 0);
        bus.advance(1);
        assert_eq!(bus.read32(GIF_BASE + MADR), 0x1030);
        assert_eq!(bus.read32(GIF_BASE) & CHCR_STR, 0);
    }

    /// What a VIF1 list masking path 3 at its end left of a transfer waits
    /// for the next list, which lets the next packet go; the chain's empty
    /// end tag waits for none (TOCA Race Driver 3).
    #[test]
    fn path3_keeps_to_the_lists_that_let_it_go() {
        let mut bus = Bus::new(&[]);
        bus.write128(0x1000_5000, 0x0600_8000);
        // Two tags (CNT) of one quadword, an empty GIF tag (EOP), then END.
        for k in 0..2 {
            bus.write128(0x1000 + 32 * k, 1 << 28 | 1);
            bus.write128(0x1010 + 32 * k, 1 << 15);
        }
        bus.write128(0x1040, 7 << 28);
        bus.write32(GIF_BASE + QWC, 0);
        bus.write32(GIF_BASE + TADR, 0x1000);
        bus.write32(GIF_BASE, CHCR_STR | 1 << 2);
        // A list: path 3 let go, then masked.
        bus.write128(0x2000, 0x0600_8000 << 32 | 0x0600_0000);
        let list = |bus: &mut Bus| {
            bus.write32(0x1000_9000 + MADR, 0x2000);
            bus.write32(0x1000_9000 + QWC, 1);
            bus.write32(0x1000_9000, CHCR_STR | 1);
        };
        list(&mut bus);
        bus.advance(1);
        bus.advance(1);
        assert_eq!(bus.read32(GIF_BASE + MADR), 0x1030, "the second packet next");
        assert_ne!(bus.read32(GIF_BASE) & CHCR_STR, 0);
        list(&mut bus);
        assert_eq!(bus.read32(GIF_BASE) & CHCR_STR, 0);
    }

    /// VU1's interrupt for a T bit comes `T_LATE` slices after VIF1 started
    /// the program, not before when something else waits for VU1 meanwhile;
    /// a quiet stretch ends there (The Sims).
    #[test]
    fn a_t_bit_interrupts_a_little_later() {
        for synced in [false, true] {
            let mut bus = Bus::new(&[]);
            bus.vu1q.feed(&mut bus.vu1).t_enable(true);
            // MPG: a T bit on NOPs; MSCAL 0.
            bus.vif1(&[0x4A01_0000, 0x8000_033C, 0x2FF | 1 << 27, 0x1400_0000]);
            for k in 0..T_LATE {
                assert_eq!(bus.quiet(100), T_LATE - k + 1, "synced {synced}");
                bus.advance(512);
                if synced {
                    bus.sync_vu1(Why::VuMemory);
                }
                assert_eq!(bus.intc.stat & 1 << 7, 0, "synced {synced}, slice {k}");
            }
            bus.advance(512);
            assert_ne!(bus.intc.stat & 1 << 7, 0, "synced {synced}");
        }
    }

    /// Path 3's DMA moves at once, but GIF_STAT shows it under way (OPH,
    /// APATH 3) until the slice ends, for a game that waits to see it.
    #[test]
    fn path3_shows_under_way_until_the_slice_ends() {
        let mut bus = Bus::new(&[]);
        // A normal transfer of one quadword: an empty GIF tag (EOP).
        bus.write128(0x1000, 1 << 15);
        bus.write32(GIF_BASE + MADR, 0x1000);
        bus.write32(GIF_BASE + QWC, 1);
        assert_eq!(bus.read32(GIF_STAT) & 0xE00, 0);
        bus.write32(GIF_BASE, CHCR_STR);
        assert_eq!(bus.read32(GIF_BASE) & CHCR_STR, 0);
        assert_eq!(bus.read32(GIF_STAT) & 0xE00, 0xE00);
        bus.advance(1);
        assert_eq!(bus.read32(GIF_STAT) & 0xE00, 0);
    }

    /// A chain's tags and their data given to VIF1 in one go do what they do
    /// a quadword at a time (as with a diagnostic watching), at each stall:
    /// VIF1, VU1's memory, the GIF, and the channels' registers.
    #[test]
    fn tagged_runs_are_quadwords() {
        const VIF1: u32 = 0x1000_9000;
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rand = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % u64::from(n)) as u32
        };
        let mut stalls = 0;
        for round in 0..300 {
            // VIF codes, their data random; IRQ bits and MSKPATH3s among them.
            let mut stream = Vec::new();
            while stream.len() < 300 {
                let irq = u32::from(rand(12) == 0) << 31;
                let n = rand(9) + 1;
                let (code, data) = match rand(8) {
                    0..=2 => (0, 0),
                    3 => (0x0600_0000 | rand(2) << 15, 0),
                    4 => (0x3000_0000, 4),
                    5 => (0x0100_0000 | (rand(3) + 1) << 8 | (rand(3) + 3), 0),
                    6 => (0x6C00_0000 | rand(2) << 28 | n << 16 | rand(0x400), 4 * n),
                    _ => (0x6D00_0000 | n << 16 | rand(0x400), 2 * n),
                };
                stream.push(code | irq);
                stream.extend((0..data).map(|_| rand(u32::MAX)));
            }
            // CNT tags, and REF ones whose data is elsewhere; END last.
            let mut words = stream.into_iter();
            let mut half = || {
                let mut w = || u128::from(words.next().unwrap_or(0));
                w() | w() << 32
            };
            let mut writes = Vec::new();
            let mut tadr = 0x1_0000;
            for k in 0..30 {
                let qwc = rand(20);
                let id = if k == 29 { 7 } else { [1, 1, 1, 3][rand(4) as usize] };
                let from = if id == 3 { 0x4_0000 + 0x400 * k } else { tadr + 16 };
                writes.push((tadr, u128::from(qwc | id << 28) | u128::from(from) << 32 | half() << 64));
                writes.extend((0..qwc).map(|q| (from + 16 * q, half() | half() << 64)));
                tadr += if id == 1 { 16 * (qwc + 1) } else { 16 };
            }
            let [mut one, mut bulk] = [true, false].map(|watched| {
                let mut bus = Bus::new(&[]);
                // Out of VU1's memory: it sees nothing.
                bus.vif1.watch = watched.then_some((0x1_0000, 0x1_0000));
                // An upload waits on path 3, masked: empty tags.
                bus.write128(0x1000_5000, 0x0600_8000);
                for q in 0..20 {
                    bus.write128(0x1000 + 16 * q, 1 << 15);
                }
                bus.write32(GIF_BASE + MADR, 0x1000);
                bus.write32(GIF_BASE + QWC, 20);
                bus.write32(GIF_BASE, CHCR_STR);
                for &(at, q) in &writes {
                    bus.write128(at, q);
                }
                bus.write32(VIF1 + TADR, 0x1_0000);
                bus.write32(VIF1, CHCR_STR | CHCR_TTE | 1 << 2 | 1);
                bus
            });
            for step in 0..200 {
                let state = |bus: &mut Bus| {
                    let regs = [VIF1, GIF_BASE].map(|c| [0, MADR, QWC, TADR].map(|r| bus.reg(c + r)));
                    let vif = postcard::to_stdvec(&(&bus.vif1, bus.vif1.carried())).expect("to memory");
                    (
                        regs,
                        vif,
                        postcard::to_stdvec(&bus.gif).expect("to memory"),
                        bus.vu1.data.clone(),
                    )
                };
                assert!(
                    state(&mut one) == state(&mut bulk),
                    "round {round}, step {step}: differs"
                );
                if !one.vif1.stalled {
                    break;
                }
                stalls += 1;
                one.write32(VIF1_FBRST, 8);
                bulk.write32(VIF1_FBRST, 8);
            }
            assert_eq!(one.reg(VIF1) & CHCR_STR, 0, "round {round}: not ended");
        }
        assert!(stalls > 1000, "{stalls} stalls");
    }

    /// VIF1_CODE is the last VIFcode: here a NOP with its IRQ bit, which
    /// stalls VIF1 (STAT's VIS) until STC.
    #[test]
    fn vif_code_is_the_last_vifcode() {
        let mut bus = Bus::new(&[]);
        bus.write128(0x1000_5000, 0x8080_0001);
        assert_eq!(bus.read32(VIF1_CODE), 0x8080_0001);
        assert_ne!(bus.read32(VIF1_STAT) & 1 << 10, 0);
        bus.write32(VIF1_FBRST, 8);
        assert_eq!(bus.read32(VIF1_STAT) & 1 << 10, 0);
    }

    #[test]
    fn regions_and_widths() {
        let mut bus = Bus::new(&[0x11, 0x22, 0x33, 0x44]);
        assert_eq!(bus.read32(0x1FC0_0000), 0x4433_2211);
        assert_eq!(bus.read16(0x1FC0_0002), 0x4433);
        bus.write32(0x1FC0_0000, 0);
        assert_eq!(bus.read32(0x1FC0_0000), 0x4433_2211);
        bus.write32(0x0000_1000, 0xDEAD_BEEF);
        assert_eq!(bus.read8(0x0000_1003), 0xDE);
        bus.write128(SCRATCHPAD + 0x10, 0x1234);
        assert_eq!(bus.read128(SCRATCHPAD + 0x10), 0x1234);
        assert_eq!(bus.read32(0x0000_0010), 0);
    }

    #[test]
    fn rdram_initialisation() {
        let mut bus = Bus::new(&[]);
        // INIT with SOP = 1, then each device answers once.
        bus.write32(0x1000_F430, (0x21 << 16) | (1 << 6));
        bus.write32(0x1000_F430, 0x21 << 16);
        assert_eq!(bus.read32(0x1000_F440), 0x1F);
        assert_eq!(bus.read32(0x1000_F440), 0x1F);
        assert_eq!(bus.read32(0x1000_F440), 0);
    }

    #[test]
    fn debug_port() {
        let mut bus = Bus::new(&[]);
        for b in b"# Init" {
            bus.write8(0x1000_F180, *b);
        }
        assert_eq!(bus.sio_out, b"# Init");
    }
}
