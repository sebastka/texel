//! PlayStation 2 emulation, in progress.
//!
//! So far: the Emotion Engine's CPU, its DMA, the vector units, the VIFs,
//! the GIF and the Graphics Synthesizer (in software); the IOP (the
//! PlayStation's CPU, from `texel-ps1`) with its devices; and the SIF
//! between them. A retail BIOS boots to its browser. See [`Ps2`].

pub mod bios;
pub mod bus;
pub mod cdvd;
pub mod dualshock2;
pub mod ee;
pub mod elf;
pub mod gif;
pub mod gs;
pub mod ilink;
pub mod intc;
pub mod iop;
pub mod iop_printf;
pub mod iop_wait;

/// The PlayStation's core, whose CPU is the IOP (and whose compiler compiles
/// it, see `Ps2::iop_jit`).
pub use texel_ps1 as ps1;
pub mod ipu;
pub mod memcard;
pub mod sif;
pub mod sio2;
pub mod spu2;
pub mod timers;
pub mod usb;
pub mod usbmic;
pub mod vif;
pub mod vu;
pub mod vu1q;
pub mod vu_jit;

use bus::Bus;
use ee::Ee;
use texel_ps1::cpu::{Cpu, CpuBus};

/// Instructions run between updates of the timers and interrupt lines
/// (and the IOP's turn, in its slower cycles). See D50.
const SLICE: u64 = 512;

/// IOP instructions a slice may run past its budget, for its last to be
/// where a jump lands (D207): the next slice starts with a compiled block.
/// What ran too many comes off the next slice's budget.
pub(crate) const IOP_EXTRA: i64 = 16;

/// EE cycles a vertical blank's interrupt waits at most, the EE running
/// meanwhile, for a read of INTC_STAT (`Intc::fresh`).
const INTC_LATENCY: u64 = 32;

/// The machine, as far as it goes.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Ps2 {
    pub ee: Ee,
    pub bus: Bus,
    /// The IOP's CPU: the PlayStation's. Its memory is in `bus.iop`.
    pub iop: Cpu,
    /// IOP cycles owed: the IOP runs an eighth as fast as the EE.
    iop_budget: i64,
    /// Instructions the IOP ran (diagnostics: its idle loop's time passes
    /// without them).
    #[serde(skip)]
    pub iop_ran: u64,
    /// Fast boot: the executable EELOAD is to start instead of the browser,
    /// until it does; and where EELOAD keeps its target.
    boot: Option<String>,
    boot_slot: Option<u32>,
    /// Fast boot could not change EELOAD's target: the browser starts.
    pub boot_failed: bool,
    /// What the IOP's modules print, when set (diagnostics).
    #[serde(skip)]
    pub iop_printf: Option<iop_printf::IopPrintf>,
    /// Compiles the IOP's code to WebAssembly (in browsers), when set: the
    /// PlayStation's compiler, counting an instruction a cycle (see
    /// `iop_exec`). Not with `iop_printf` (which looks at each instruction).
    #[serde(skip)]
    pub iop_jit: Option<Box<texel_ps1::jit::Jit<iop::IopBus>>>,
    slices: u64,
    /// The IOP's waits (see `iop_wait`): none between runs.
    #[serde(skip)]
    pub iop_waits: iop_wait::Waits,
    /// The IOP's count of time (see `IopClock`), when it runs here.
    #[serde(skip)]
    iop_clock: IopClock,
    /// Its last epoch's reply, when it runs here.
    #[serde(skip)]
    iop_reply: Option<sif::ToEe>,
    /// The host's input, for the IOP's side's next epoch.
    #[serde(skip)]
    input: Vec<sif::Input>,
    /// The controllers as the IOP's side last told: analog, and the
    /// motors' speeds (small, large).
    #[serde(skip)]
    pub pads: [(bool, (u8, u8)); 2],
}

/// The system configuration (`GetOsdConfigParam`'s word) of a console of
/// this zone (see `cdvd::ConsoleRegion`), as its browser sets it from a
/// new console's settings: Japanese in Japan, English elsewhere (bits 16
/// to 20, and bit 4, the browser's own language), configuration version 1
/// (bits 13 to 15), 4:3, RGB, SPDIF on, time zone UTC.
fn osd_config(zone: u8) -> u32 {
    let english = u32::from(zone != 0);
    english << 16 | 1 << 13 | english << 4
}

/// Save states: this tag, the format's version, then the rest (`State`).
/// Format 3 adds the controllers' pressure masks after the machine (see
/// `save_core`), format 4 the USB controller and the system configuration
/// after a fast boot (`Ee::osd_config`) after them, format 5 VU0's paused
/// program after those (`Vu::paused`), format 6 SIF0's padding (D130,
/// `iop::Dma::sif0_padding`) after that; older formats load with the masks
/// off, the controller as reset, no configuration, VU0 idle, and no padding
/// under way.
const STATE_MAGIC: &[u8; 8] = b"TEXELPS2";
/// Format 14: the memory cards' sides of the conversation after the
/// rest (`MemoryCard::session`): a machine given the state went on
/// differently from a card's last command (netplay members fell out of
/// step). Format 15: VU0's pace after them (`vu::Pace`): how far it is
/// ahead of the EE, which waits for it, was lost with a state. Format 16:
/// what VU1's work, done for the save, has the EE still to see
/// (`vu1q::Told`), and what may be under way between two frames
/// (`bus::Carried`: sound DMA above all). Format 17: VU1 stopped by a T
/// bit, and what waits for it (`Vu::after_t`).
const STATE_VERSION: u32 = 17;

#[derive(serde::Serialize)]
struct StateRef<'a> {
    bios_hash: u64,
    /// The machine, serialised apart (see `Ps2::save_core`).
    core: &'a [u8],
    gs_memory: &'a [u32],
    clut: &'a [u32],
}

#[derive(serde::Deserialize)]
struct State {
    bios_hash: u64,
    core: Vec<u8>,
    gs_memory: Vec<u32>,
    clut: Vec<u32>,
}

/// FNV-1a, 64 bits.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// Where EELOAD runs, and how much room its boot target has (its own 16
/// bytes, and the test mode's after them).
const EELOAD: std::ops::Range<u32> = 0x0008_2000..0x0010_0000;
const EELOAD_TARGET_ROOM: usize = 32;

impl Ps2 {
    /// A machine at reset, with this BIOS image (4 MiB).
    pub fn new(bios: &[u8]) -> Self {
        let mut iop = Cpu::new();
        iop.prid = iop::IOP_PRID;
        let mut bus = Bus::new(bios);
        // The drive's EEPROM: a console of the BIOS's region.
        if let Some(info) = bios::identify(bios) {
            bus.iop.cdvd = cdvd::Cdvd::new(cdvd::ConsoleRegion::for_bios(info.region));
        }
        Self {
            ee: Ee::new(),
            bus,
            iop,
            iop_budget: 0,
            iop_ran: 0,
            boot: None,
            boot_slot: None,
            boot_failed: false,
            iop_printf: None,
            iop_jit: None,
            slices: 0,
            iop_waits: iop_wait::Waits::default(),
            iop_clock: IopClock::default(),
            iop_reply: None,
            input: Vec::new(),
            pads: Default::default(),
        }
    }

    /// Saves the machine's state (not the BIOS, the disc or the memory
    /// cards), with its GS memory and CLUT.
    /// Runs VU1's queued work (`vu1q`): before saving a state, which does
    /// not keep the queue. The game sees nothing of it before the sync that
    /// would have run that work (`vu1q::Told`, saved too): the machine that
    /// saves goes on as if it had not, as a machine loading the state does.
    pub fn settle(&mut self) {
        self.bus.sync_vu1(crate::vu1q::Why::Save);
    }

    pub fn save_state(&self) -> Vec<u8> {
        Self::pack_state(&self.save_core(), &self.bus.gs.mem.words, self.bus.gs.clut())
    }

    /// The machine's state but its GS memory and CLUT, for `pack_state`:
    /// when the GPU draws, they are on the GPU, read back later.
    pub fn save_core(&self) -> Vec<u8> {
        let mut core = postcard::to_stdvec(self).expect("serialising to memory cannot fail");
        // After the machine: what it leaves out to read format 2's.
        for pad in &self.bus.iop.sio2.pads {
            core.extend_from_slice(&pad.mask.to_le_bytes());
        }
        core = postcard::to_extend(&(&self.bus.iop.usb, self.ee.osd_config), core)
            .expect("serialising to memory cannot fail");
        core = postcard::to_extend(&self.bus.vu0.paused, core).expect("serialising to memory cannot fail");
        core = postcard::to_extend(&self.bus.iop.dma.sif0_padding(), core).expect("serialising to memory cannot fail");
        core = postcard::to_extend(&(self.bus.vif0.qpos, self.bus.vif1.qpos), core)
            .expect("serialising to memory cannot fail");
        let cdvd = &self.bus.iop.cdvd;
        core = postcard::to_extend(&(cdvd.spindle, cdvd.ahead, cdvd.ahead_in, cdvd.rotation), core)
            .expect("serialising to memory cannot fail");
        core = postcard::to_extend(&(self.bus.iop.dma.sif0_held, self.ee.debt), core)
            .expect("serialising to memory cannot fail");
        core = postcard::to_extend(&(self.bus.vu0.t_enabled, self.bus.vu1.t_enabled), core)
            .expect("serialising to memory cannot fail");
        core = postcard::to_extend(&self.bus.iop.usb.hub, core).expect("serialising to memory cannot fail");
        let mic = self.bus.iop.usb.microphones_ref().map(usbmic::Microphones::host_side);
        core = postcard::to_extend(&mic, core).expect("serialising to memory cannot fail");
        let cards = self
            .bus
            .iop
            .sio2
            .cards
            .each_ref()
            .map(|c| c.as_ref().map(|c| c.session()));
        core = postcard::to_extend(&cards, core).expect("serialising to memory cannot fail");
        core = postcard::to_extend(&self.bus.vu0.pace(), core).expect("serialising to memory cannot fail");
        core = postcard::to_extend(&(self.bus.vu1q.told(), self.bus.carried()), core)
            .expect("serialising to memory cannot fail");
        core = postcard::to_extend(&self.bus.vu1.after_t, core).expect("serialising to memory cannot fail");
        core.extend_from_slice(&fnv1a(&self.bus.bios).to_le_bytes());
        core
    }

    /// The GIF's and the GS's state but the GS's memory and CLUT, for
    /// a GS elsewhere (`Gif::set_forward`): `with_gs_state` and
    /// `read_gs_state` take it.
    pub fn gs_state(gif: &gif::Gif, gs: &gs::Gs) -> Vec<u8> {
        postcard::to_stdvec(&(gif, gs)).expect("serialising to memory cannot fail")
    }

    /// The GIF and GS from `gs_state` (a GS that records, for the GPU).
    pub fn read_gs_state(bytes: &[u8]) -> Result<(gif::Gif, gs::Gs), String> {
        let (gif, mut gs): (gif::Gif, gs::Gs) = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
        gs.rendering = gs::Rendering::Stream;
        Ok((gif, gs))
    }

    /// `save_core`'s state with the GIF and the GS drawing as a GS elsewhere
    /// left them (`gs_state`: the privileged registers, and the interrupt,
    /// are this side's).
    pub fn with_gs_state(core: &[u8], gs_state: &[u8]) -> Result<Vec<u8>, String> {
        let (body, hash) = core.split_at(core.len() - 8);
        let (mut ps2, rest): (Ps2, _) = postcard::take_from_bytes(body).map_err(|e| e.to_string())?;
        let (gif, mut gs) = Self::read_gs_state(gs_state)?;
        gs.privileged = std::mem::take(&mut ps2.bus.gs.privileged);
        gs.irq = ps2.bus.gs.irq;
        ps2.bus.gif = gif;
        ps2.bus.gs = gs;
        let mut out = postcard::to_stdvec(&ps2).map_err(|e| e.to_string())?;
        out.extend_from_slice(rest);
        out.extend_from_slice(hash);
        Ok(out)
    }

    /// A state from `save_core`'s and the GS memory and CLUT.
    pub fn pack_state(core: &[u8], gs_memory: &[u32], clut: &[u32]) -> Vec<u8> {
        let (core, hash) = core.split_at(core.len() - 8);
        let mut out = Vec::with_capacity(core.len() + gs_memory.len() * 4 + 64);
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&STATE_VERSION.to_le_bytes());
        let state = StateRef {
            bios_hash: u64::from_le_bytes(hash.try_into().expect("8 bytes")),
            core,
            gs_memory,
            clut,
        };
        postcard::to_extend(&state, out).expect("serialising to memory cannot fail")
    }

    /// Restores a state from `save_state`. It must come from the same BIOS;
    /// the disc in the drive should be the one it was saved with. Compiled
    /// code is dropped: set up a compiler again (`ee.jit`) if one was on.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        let body = data
            .strip_prefix(STATE_MAGIC.as_slice())
            .ok_or("not a Texel PlayStation 2 save state")?;
        let (version, body) = body.split_at_checked(4).ok_or("truncated")?;
        let version = u32::from_le_bytes(version.try_into().expect("4 bytes"));
        if !(2..=STATE_VERSION).contains(&version) {
            return Err(format!(
                "made by another version of the emulator (format {version}, this one reads 2 to {STATE_VERSION})"
            ));
        }
        let state: State = postcard::from_bytes(body).map_err(|e| e.to_string())?;
        if state.bios_hash != fnv1a(&self.bus.bios) {
            return Err("saved with another BIOS".into());
        }
        let (mut new, rest): (Ps2, _) = postcard::take_from_bytes(&state.core).map_err(|e| e.to_string())?;
        // Not saved (the PlayStation's CPU's default): the IOP's BIOS reads
        // it when it starts, and an IOP reset after the load would take the
        // IOP for a PlayStation.
        new.iop.prid = iop::IOP_PRID;
        let mut format8 = false;
        let mut cards: [Option<(u8, u64, u64)>; 2] = [None, None];
        let mut told = vu1q::Told::default();
        // Format 3: the controllers' pressure masks.
        for (k, pad) in new.bus.iop.sio2.pads.iter_mut().enumerate() {
            let mask = rest.get(4 * k..4 * k + 4).map_or(dualshock2::ANALOG_MASK, |b| {
                u32::from_le_bytes(b.try_into().expect("4 bytes"))
            });
            pad.restore_mask(mask);
        }
        // Format 4: the USB controller.
        if let Some(extra) = rest.get(8..).filter(|r| !r.is_empty()) {
            let ((usb, osd), more): ((usb::Ohci, Option<u32>), _) =
                postcard::take_from_bytes(extra).map_err(|e| e.to_string())?;
            new.bus.iop.usb = usb;
            new.ee.osd_config = osd;
            // Format 5: VU0's paused program.
            if !more.is_empty() {
                let (paused, more) = postcard::take_from_bytes(more).map_err(|e| e.to_string())?;
                new.bus.vu0.set_paused(paused);
                // Format 6: SIF0's padding.
                if !more.is_empty() {
                    let (padding, more) = postcard::take_from_bytes(more).map_err(|e| e.to_string())?;
                    new.bus.iop.dma.set_sif0_padding(padding);
                    // Format 7: the VIFs' places in their quadwords.
                    if !more.is_empty() {
                        let ((vif0, vif1), more) = postcard::take_from_bytes(more).map_err(|e| e.to_string())?;
                        new.bus.vif0.qpos = vif0;
                        new.bus.vif1.qpos = vif1;
                        // Format 8: the drive's spindle control and
                        // read-ahead.
                        if !more.is_empty() {
                            let cdvd = &mut new.bus.iop.cdvd;
                            let rest;
                            ((cdvd.spindle, cdvd.ahead, cdvd.ahead_in, cdvd.rotation), rest) =
                                postcard::take_from_bytes(more).map_err(|e| e.to_string())?;
                            let more = rest;
                            format8 = true;
                            // Format 9: SIF0's end held (`IopBus::pump_sif0`).
                            if !more.is_empty() {
                                let more;
                                (new.bus.iop.dma.sif0_held, more) =
                                    postcard::take_from_bytes(rest).map_err(|e| e.to_string())?;
                                // Format 10: the EE's slice's end.
                                if !more.is_empty() {
                                    let after;
                                    (new.ee.debt, after) =
                                        postcard::take_from_bytes(more).map_err(|e| e.to_string())?;
                                    // Format 11: FBRST's TE0 and TE1 (D177).
                                    if !after.is_empty() {
                                        let hub;
                                        ((new.bus.vu0.t_enabled, new.bus.vu1.t_enabled), hub) =
                                            postcard::take_from_bytes(after).map_err(|e| e.to_string())?;
                                        // Format 12: the USB ports and
                                        // what is plugged in.
                                        if version >= 12 {
                                            let mic;
                                            (new.bus.iop.usb.hub, mic) =
                                                postcard::take_from_bytes(hub).map_err(|e| e.to_string())?;
                                            // Format 13: the microphones'
                                            // samples not taken yet.
                                            if version >= 13 {
                                                let (side, rest_of_mic): (Option<usbmic::HostSide>, _) =
                                                    postcard::take_from_bytes(mic).map_err(|e| e.to_string())?;
                                                if let (Some(side), Some(m)) = (side, new.bus.iop.usb.microphones()) {
                                                    m.set_host_side(side);
                                                }
                                                // Format 14: the cards' conversations.
                                                if version >= 14 {
                                                    let more;
                                                    (cards, more) = postcard::take_from_bytes(rest_of_mic)
                                                        .map_err(|e| e.to_string())?;
                                                    // Format 15: VU0's pace.
                                                    if version >= 15 {
                                                        let (pace, more) = postcard::take_from_bytes(more)
                                                            .map_err(|e| e.to_string())?;
                                                        new.bus.vu0.set_pace(pace);
                                                        // Format 16: what VU1's work has the
                                                        // EE still to see, and what is under
                                                        // way.
                                                        if version >= 16 {
                                                            let (carried, after);
                                                            ((told, carried), after) = postcard::take_from_bytes(more)
                                                                .map_err(|e| e.to_string())?;
                                                            new.bus.set_carried(carried);
                                                            // Format 17: what waits for VU1.
                                                            if version >= 17 {
                                                                new.bus.vu1.after_t = postcard::from_bytes(after)
                                                                    .map_err(|e| e.to_string())?;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if state.gs_memory.len() != new.bus.gs.mem.words.len() {
            return Err("the GS memory has the wrong size".into());
        }
        new.bus.gs.mem.words.copy_from_slice(&state.gs_memory);
        new.bus.gs.set_clut(&state.clut);
        if !format8 {
            new.bus.iop.cdvd.after_old_state();
        }
        new.bus.transplant(&mut self.bus);
        new.bus.vu1q.set_told(told);
        // The cards in the slots now (the same, or copies) pick up the
        // conversation where the state left it.
        for (card, session) in new.bus.iop.sio2.cards.iter_mut().zip(cards) {
            if let (Some(c), Some(s)) = (card.as_mut(), session) {
                c.set_session(s);
            }
        }
        // The disc stays, and with it how the FPU computes.
        new.ee.exact_fpu = self.ee.exact_fpu;
        new.ee.abreast_of_vu0();
        new.iop_printf = self.iop_printf.take();
        *self = new;
        Ok(())
    }

    /// Puts a disc in the drive (an image of 2048-byte sectors is taken
    /// for a DVD, others for a CD), and returns its SYSTEM.CNF. With
    /// `fast_boot`, the console starts the disc's executable itself: the
    /// BIOS's kernel starts EELOAD, as always, and EELOAD starts the game
    /// rather than the browser (no logo, no browser).
    pub fn insert_disc(&mut self, mut medium: cdvd::Medium, fast_boot: bool) -> Result<texel_disc::SystemCnf, String> {
        let cnf = texel_disc::read_system_cnf(&mut medium).map_err(|e| e.to_string())?;
        if !cnf.ps2 {
            return Err(format!("not a PlayStation 2 disc (it boots {})", cnf.boot));
        }
        self.bus.iop.cdvd.insert(Some(inserted(medium)));
        let (exact, divider) = (vu::exact_adds_for(&cnf.boot), vu::exact_divider_for(&cnf.boot));
        (self.bus.vu0.exact_adds, self.bus.vu0.exact_divider) = (exact, divider);
        self.bus.vu1q.feed(&mut self.bus.vu1).exact(exact, divider);
        self.ee.exact_fpu = ee::fpu::exact_units_for(&cnf.boot);
        self.boot = fast_boot.then(|| cnf.boot.clone());
        Ok(cnf)
    }

    /// Fast boot, between slices: while the EE runs EELOAD, its target is
    /// the disc's executable (EELOAD is loaded again when the IOP restarts,
    /// so this is done each time); once the EE runs above EELOAD, the game
    /// has started.
    fn fast_boot(&mut self) {
        let pc = self.ee.pc & 0x1FFF_FFFF;
        if (EELOAD.end..0x0200_0000).contains(&pc) {
            self.boot = None;
            // The game runs, without the browser's system configuration.
            self.ee.osd_config = Some(osd_config(self.bus.iop.cdvd.region.zone));
            return;
        }
        if !EELOAD.contains(&pc) {
            return;
        }
        let slot = match self.boot_slot {
            Some(at) => at,
            None => {
                let area = &self.bus.ram[EELOAD.start as usize..EELOAD.end as usize];
                let Some(at) = area.windows(12).position(|w| w == b"rom0:OSDSYS\0") else {
                    return;
                };
                let room = &area[at..(at + EELOAD_TARGET_ROOM).min(area.len())];
                // Only the browser's target, then the test mode's (or
                // nothing): room for the disc's.
                let free = room.len() == EELOAD_TARGET_ROOM
                    && room[11..16].iter().all(|&b| b == 0)
                    && (room[16..].iter().all(|&b| b == 0) || room[16..].starts_with(b"rom0:TESTMODE\0"));
                if !free {
                    self.boot = None;
                    self.boot_failed = true;
                    return;
                }
                let at = EELOAD.start + at as u32;
                self.boot_slot = Some(at);
                at
            }
        };
        let at = slot as usize;
        if &self.bus.ram[at..at + 12] != b"rom0:OSDSYS\0" {
            return;
        }
        let path = self.boot.clone().unwrap_or_default();
        if path.len() >= EELOAD_TARGET_ROOM {
            self.boot = None;
            self.boot_failed = true;
            return;
        }
        for k in 0..EELOAD_TARGET_ROOM {
            self.bus
                .write8(slot + k as u32, path.as_bytes().get(k).copied().unwrap_or(0));
        }
    }

    /// A checksum of the machine, for netplay's members to compare: the
    /// EE's registers and memory, the vector units' state; not the GS's
    /// memory (drawn elsewhere on some members, and only output). A few
    /// milliseconds: words, not bytes.
    pub fn checksum(&mut self) -> u32 {
        // VU1's work done, wherever it runs.
        self.settle();
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut eat = |w: u64| h = (h.rotate_left(5) ^ w).wrapping_mul(0x5851_F42D_4C95_7F2D);
        let ee = &self.ee;
        for r in ee.gpr {
            eat(r as u64);
            eat((r >> 64) as u64);
        }
        eat(u64::from(ee.pc));
        eat(ee.cycles);
        for w in self.bus.ram.as_chunks::<8>().0 {
            eat(u64::from_le_bytes(*w));
        }
        for vu in [&self.bus.vu0, &self.bus.vu1] {
            for r in vu.vf.iter().flatten() {
                eat(u64::from(*r));
            }
            for r in vu.vi {
                eat(u64::from(r));
            }
            for w in vu.data.as_chunks::<8>().0 {
                eat(u64::from_le_bytes(*w));
            }
        }
        (h ^ (h >> 32)) as u32
    }

    /// SingStar's microphones plugged into the first USB port, or out.
    pub fn plug_microphones(&mut self, on: bool) {
        self.input(sif::Input::Microphones(on));
    }

    /// The microphones' samples (left: the first player's, right: the
    /// second's) taken at `rate`, queued for the game (at most a tenth of
    /// a second is kept).
    pub fn microphone_samples(&mut self, rate: u32, samples: Vec<[i16; 2]>) {
        if !samples.is_empty() {
            self.input(sif::Input::Sound(rate, samples));
        }
    }

    /// The state of the controller in `port` (0 or 1): buttons pressed
    /// (`texel_ps1::button`), and the sticks (left X, left Y, right X,
    /// right Y).
    pub fn set_pad(&mut self, port: usize, buttons: u16, axes: [u8; 4]) {
        let port = port as u8;
        self.input(sif::Input::Buttons(port, buttons));
        self.input(sif::Input::Axes(port, axes));
    }

    /// Runs one instruction of a compiled IOP block through the interpreter
    /// (see `texel_ps1::jit::helpers::exec`), counting it a cycle, as the
    /// stepping loop does (`run`); bit 31 set when the block must stop.
    pub fn iop_exec(cpu: &mut texel_ps1::cpu::Cpu, bus: &mut iop::IopBus, instr: u32, pc: u32, flags: u32) -> u32 {
        bus.pc = pc;
        let (_, plain) = cpu.step_compiled(bus, instr, pc, flags & 1 != 0, flags >> 1);
        let stop = !plain || !texel_ps1::jit::helpers::pure(instr);
        1 | (u32::from(stop) << 31)
    }

    /// The EE, for `cycles` (only time passes in its idle loop).
    fn run_ee(&mut self, cycles: u64) {
        if self.ee.idling() {
            self.ee.skip(cycles);
        } else {
            self.ee.run(&mut self.bus, cycles);
        }
    }

    /// Runs about `cycles` EE cycles: by epochs of up to `sif::EPOCH`
    /// slices, the IOP's then the EE's (or both at once, the IOP's side in
    /// another thread: `iop_link`), which see each other's side of the SIF
    /// only between epochs (`sif::ToIop`, `sif::ToEe`). Their only other
    /// link is time, which each counts.
    pub fn run(&mut self, cycles: u64) {
        // (By slices: the EE may be a few instructions ahead of them.)
        let end = self.ee.cycles - self.ee.debt + cycles;
        if self.bus.iop_link.is_none() {
            self.bus.sif.resume(&mut self.bus.iop.sif);
            self.iop_clock = IopClock::from(&self.bus);
        }
        while self.ee.cycles - self.ee.debt < end {
            let slices = (end + self.ee.debt - self.ee.cycles)
                .div_ceil(SLICE)
                .min(sif::EPOCH as u64) as u32;
            let input = std::mem::take(&mut self.input);
            let msg = self.bus.sif.give(slices, self.bus.timing(), input);
            self.iop_send(&msg);
            let mut k = 0;
            while k < slices {
                k += self.ee_slices(k, slices - k);
            }
            let reply = self.iop_receive();
            self.bus.sif.take(reply);
            self.bus.draw_ahead(u64::from(slices) * SLICE);
        }
        self.ee.settle(&mut self.bus);
        // The last epoch's exchange, for the IOP's side.
        let input = std::mem::take(&mut self.input);
        let msg = self.bus.sif.give(0, self.bus.timing(), input);
        self.iop_send(&msg);
        self.iop_receive();
        if self.bus.iop_link.is_none() {
            self.bus.set_iop_remainder(self.iop_clock.remainder);
            self.bus.sif.settle(&mut self.bus.iop.sif);
        }
    }

    /// The host's input for a controller, from the next epoch on.
    pub fn input(&mut self, input: sif::Input) {
        self.input.push(input);
    }

    /// The IOP's side's epoch: run now, here, or started in its thread.
    fn iop_send(&mut self, msg: &sif::ToIop) {
        if let Some(link) = &mut self.bus.iop_link {
            link.send(msg);
            return;
        }
        let mut side = IopSide {
            cpu: &mut self.iop,
            bus: &mut self.bus.iop,
            budget: &mut self.iop_budget,
            clock: &mut self.iop_clock,
            jit: &mut self.iop_jit,
            printf: &mut self.iop_printf,
            ran: &mut self.iop_ran,
            slices: &mut self.slices,
            waits: &mut self.iop_waits,
        };
        self.iop_reply = Some(side.epoch(msg));
    }

    /// What the IOP's side's epoch sends back (waiting for it).
    fn iop_receive(&mut self) -> sif::ToEe {
        let reply = match &mut self.bus.iop_link {
            Some(link) => link.receive(),
            None => self.iop_reply.take().unwrap_or_default(),
        };
        self.pads = reply.pads;
        reply
    }

    /// Slices of the EE's, from the epoch's number `first`, `max` at most: in
    /// one stretch as far as nothing happens in between (`Bus::quiet`), and
    /// just as one by one. How many.
    fn ee_slices(&mut self, first: u32, max: u32) -> u32 {
        let slices = self.quiet(max);
        self.bus.sif.now = first;
        if slices <= 1 {
            self.ee_slice();
            return 1;
        }
        self.bus.signal_soon();
        self.ee.waits.slice(self.ee.cycles, self.ee.debt, &self.bus);
        let start = self.ee.cycles - self.ee.debt;
        self.bus.stretch = bus::Stretch {
            on: true,
            start,
            first,
            now: start,
            landed: start,
            looked: false,
            idle: if self.ee.idling() { start } else { u64::MAX },
            ended: 0,
            end: None,
        };
        self.run_ee(u64::from(slices) * SLICE);
        let cut = self.bus.stretch.end.take().is_some();
        self.bus.stretch.on = false;
        let ended = if cut {
            self.bus.stretch.ended
        } else {
            self.bus.advance_quiet(slices - 1);
            slices - 1
        };
        if !self.bus.stretch.looked {
            let awake = (self.bus.stretch.idle - start) / SLICE;
            self.ee
                .waits
                .stretched(ended.min(awake.min(u64::from(u32::MAX)) as u32));
        }
        self.bus.sif.now = first + ended;
        self.end_slice();
        ended + 1
    }

    /// How many slices the EE may run in one stretch, `max` at most.
    fn quiet(&self, max: u32) -> u32 {
        let cop0 = &self.ee.cop0;
        let apart = self.ee.intc_watch || self.ee.debt >= SLICE;
        if max <= 1 || self.ee.waits.one_by_one || apart || self.boot.is_some() || cop0.lines_up() || cop0.times() {
            return 1;
        }
        // Count's interrupt, a slice's end being late by `EXTRA` and an
        // instruction at most.
        let compare = 1 + cop0.until_compare(self.ee.owed_ticks()).saturating_sub(128) / SLICE;
        let max = max
            .min(self.ee.waits.stretch())
            .min(compare.min(u64::from(u32::MAX)) as u32);
        if max <= 1 { 1 } else { self.bus.quiet(max) }
    }

    /// A slice of the EE's (with VU0, the DMA, the timers and the video
    /// timing).
    fn ee_slice(&mut self) {
        self.ee.waits.slice(self.ee.cycles, self.ee.debt, &self.bus);
        let mut left = SLICE;
        if self.bus.intc.fresh != 0 {
            // A vertical blank's interrupt, taken right after the next
            // read of INTC_STAT (or a few cycles): code polling it sees
            // the source, then the interrupt is taken, before the code
            // can do anything else (acknowledge it itself, say).
            self.ee.intc_watch = true;
            self.run_ee(INTC_LATENCY);
            self.ee.intc_watch = false;
            left -= INTC_LATENCY;
            self.bus.intc.fresh = 0;
            self.ee.check_interrupts(&mut self.bus);
        }
        self.run_ee(left);
        self.end_slice();
    }

    /// What goes on at the end of an EE's slice.
    fn end_slice(&mut self) {
        self.ee.beside_vu0(&mut self.bus);
        // VU0 running (a paused program) goes on beside the EE.
        if self.bus.vu0.running() {
            let bus = &mut self.bus;
            bus.vu0.resume(ee::VU0_SLICE, &mut bus.gif, &mut bus.gs);
        }
        self.bus.pump_sif();
        self.bus.advance(SLICE);
        if self.boot.is_some() {
            self.fast_boot();
        }
        self.ee.check_interrupts(&mut self.bus);
    }
}

/// The other end of `Bus::iop_link`: the IOP's side (`IopSide`) in
/// another thread, sent each epoch's message and sending one back.
pub trait IopLink {
    fn send(&mut self, msg: &sif::ToIop);
    /// The reply to the last message sent, waiting for it.
    fn receive(&mut self) -> sif::ToEe;
    /// The EE reaching into the IOP's side (`IopSide::access`), once the
    /// epoch under way there is done (the reply kept for `receive`).
    fn access(&mut self, access: sif::Access) -> u128;
}

/// The IOP's side, owned: to run apart from the machine (`Ps2::split_iop`).
pub struct IopMachine {
    pub cpu: Cpu,
    pub bus: iop::IopBus,
    pub budget: i64,
    pub clock: IopClock,
    pub jit: Option<Box<texel_ps1::jit::Jit<iop::IopBus>>>,
    pub ran: u64,
    printf: Option<iop_printf::IopPrintf>,
    slices: u64,
    pub waits: iop_wait::Waits,
}

/// The IOP's side apart, run in turn (each epoch as its message comes,
/// before the EE's), its messages serialised as between threads: for
/// checking that the machine runs so as it does in one piece.
pub struct Loopback {
    pub machine: std::rc::Rc<std::cell::RefCell<IopMachine>>,
    reply: Vec<u8>,
}

impl Loopback {
    pub fn new(machine: std::rc::Rc<std::cell::RefCell<IopMachine>>) -> Self {
        Self {
            machine,
            reply: Vec::new(),
        }
    }
}

impl IopLink for Loopback {
    fn send(&mut self, msg: &sif::ToIop) {
        let msg: sif::ToIop = postcard::from_bytes(&postcard::to_stdvec(msg).unwrap()).unwrap();
        let reply = self.machine.borrow_mut().side().epoch(&msg);
        self.reply = postcard::to_stdvec(&reply).unwrap();
    }

    fn receive(&mut self) -> sif::ToEe {
        postcard::from_bytes(&self.reply).unwrap()
    }

    fn access(&mut self, access: sif::Access) -> u128 {
        self.machine.borrow_mut().side().access(access)
    }
}

/// A disc for the drive: an image of 2048-byte sectors is taken for a DVD,
/// others for a CD.
fn inserted(medium: cdvd::Medium) -> cdvd::Inserted {
    let dvd = medium
        .layout
        .tracks
        .first()
        .is_some_and(|t| t.mode == texel_disc::TrackMode::Mode1Cooked);
    let kind = if dvd { cdvd::DiscKind::Dvd } else { cdvd::DiscKind::Cd };
    cdvd::Inserted::new(medium, kind)
}

/// `IopMachine::to_bytes`'s: its clock and count of instructions, beside the
/// save state of a machine around it.
#[derive(serde::Serialize, serde::Deserialize)]
struct IopEnvelope {
    clock: IopClock,
    ran: u64,
    state: Vec<u8>,
}

impl IopMachine {
    /// The IOP's side as bytes, to take up in another thread or worker
    /// (`from_bytes`): a save state of a machine around it (so all a save
    /// state keeps of the IOP, in its format), with its clock. Its disc,
    /// memory cards, compiler and console output stay here.
    pub fn to_bytes(self, bios: &[u8]) -> (Vec<u8>, IopMachine) {
        let (clock, ran) = (self.clock, self.ran);
        let mut carrier = Ps2::new(bios);
        carrier.join_iop(self);
        let state = carrier.save_state();
        let mut machine = carrier.split_iop();
        machine.clock = clock;
        let bytes = postcard::to_stdvec(&IopEnvelope { clock, ran, state }).expect("serialisable");
        (bytes, machine)
    }

    /// The IOP's side from `to_bytes`; `host` puts what stays with the
    /// host (the disc, memory cards) on its bus first.
    pub fn from_bytes(bios: &[u8], bytes: &[u8], host: impl FnOnce(&mut iop::IopBus)) -> Result<IopMachine, String> {
        let envelope: IopEnvelope = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
        let mut carrier = Ps2::new(bios);
        host(&mut carrier.bus.iop);
        carrier.load_state(&envelope.state)?;
        let mut machine = carrier.split_iop();
        machine.clock = envelope.clock;
        machine.ran = envelope.ran;
        Ok(machine)
    }

    /// The disc the machine was split with, in the drive again (where it
    /// runs: `to_bytes` leaves it with the host), as it was: no change
    /// the drive would see.
    pub fn put_disc(&mut self, medium: cdvd::Medium) {
        self.bus.cdvd.disc = Some(inserted(medium));
    }

    pub fn side(&mut self) -> IopSide<'_> {
        IopSide {
            cpu: &mut self.cpu,
            bus: &mut self.bus,
            budget: &mut self.budget,
            clock: &mut self.clock,
            jit: &mut self.jit,
            printf: &mut self.printf,
            ran: &mut self.ran,
            slices: &mut self.slices,
            waits: &mut self.waits,
        }
    }
}

impl Ps2 {
    /// The IOP's side, taken out to run apart (reached through
    /// `Bus::iop_link`, to set), between runs.
    pub fn split_iop(&mut self) -> IopMachine {
        self.bus.sif.resume(&mut self.bus.iop.sif);
        let machine = IopMachine {
            cpu: std::mem::replace(&mut self.iop, Cpu::new()),
            bus: std::mem::replace(&mut self.bus.iop, iop::IopBus::new(&[])),
            budget: self.iop_budget,
            clock: IopClock::from(&self.bus),
            jit: self.iop_jit.take(),
            ran: self.iop_ran,
            printf: self.iop_printf.take(),
            slices: self.slices,
            waits: std::mem::take(&mut self.iop_waits),
        };
        // What the EE's side still reads there: the console's region.
        self.bus.iop.cdvd.region = machine.bus.cdvd.region.clone();
        machine
    }

    /// The IOP's side back (as `split_iop` took it), between runs.
    pub fn join_iop(&mut self, machine: IopMachine) {
        self.bus.iop_link = None;
        self.iop = machine.cpu;
        self.bus.iop = machine.bus;
        self.iop_budget = machine.budget;
        self.bus.set_iop_remainder(machine.clock.remainder);
        self.iop_jit = machine.jit;
        self.iop_ran = machine.ran;
        self.iop_printf = machine.printf;
        self.slices = machine.slices;
        self.iop_waits = machine.waits;
        self.bus.sif.settle(&mut self.bus.iop.sif);
    }
}

/// The IOP's side of the machine: its CPU, its bus (with the SIF's IOP
/// side, the CDVD, the SPU2, the controllers and memory cards), the time
/// it is owed and its own count of time. Runs an epoch at a time
/// (`epoch`): in the machine's loop, or in a thread of its own.
pub struct IopSide<'a> {
    pub cpu: &'a mut Cpu,
    pub bus: &'a mut iop::IopBus,
    /// IOP cycles owed: the IOP runs an eighth as fast as the EE.
    pub budget: &'a mut i64,
    pub clock: &'a mut IopClock,
    pub jit: &'a mut Option<Box<texel_ps1::jit::Jit<iop::IopBus>>>,
    pub printf: &'a mut Option<iop_printf::IopPrintf>,
    pub ran: &'a mut u64,
    pub slices: &'a mut u64,
    pub waits: &'a mut iop_wait::Waits,
}

impl IopSide<'_> {
    /// The EE's side's message, then the epoch it asks for: the reply.
    pub fn epoch(&mut self, msg: &sif::ToIop) -> sif::ToEe {
        self.bus.sif.take(msg);
        for input in &msg.input {
            let p = match input {
                sif::Input::Buttons(p, _) | sif::Input::Axes(p, _) | sif::Input::AnalogButton(p) => *p,
                sif::Input::Microphones(on) => {
                    let device = on.then(|| usb::Device::Microphones(Box::default()));
                    if device.is_some() != self.bus.usb.microphones().is_some() {
                        self.bus.usb.plug(0, device);
                    }
                    continue;
                }
                sif::Input::Sound(rate, samples) => {
                    if let Some(m) = self.bus.usb.microphones() {
                        m.push(samples, *rate);
                    }
                    continue;
                }
            };
            let Some(pad) = self.bus.sio2.pads.get_mut(usize::from(p)) else {
                continue;
            };
            match *input {
                sif::Input::Buttons(_, b) => pad.buttons = b,
                sif::Input::Axes(_, a) => pad.axes = a,
                sif::Input::AnalogButton(_) => pad.press_analog_button(),
                _ => {}
            }
        }
        let mut k = 0;
        while k < msg.slices {
            self.bus.sif.now = k;
            self.slice(msg.timing);
            // (What the EE sent is there from the first's end on.)
            k += 1 + self.idle_slices(msg.slices - k - 1, msg.timing);
        }
        // The run's last exchange: out of any wait (none between runs).
        if msg.slices == 0 {
            self.settle(*self.slices + 1);
        }
        let mut reply = self.bus.sif.give();
        for (k, pad) in self.bus.sio2.pads.iter().enumerate().take(2) {
            reply.pads[k] = (pad.analog, pad.rumble);
        }
        reply
    }

    /// After a slice, the IOP in its kernel's idle loop: the next ones, `max`
    /// at most, in one go, as far as nothing happens meanwhile. How many;
    /// the machine is as if they had run one by one.
    fn idle_slices(&mut self, max: u32, timing: (u64, u64, u64)) -> u32 {
        // Each runs one instruction (`run_budget`), the loop has two: an
        // even number leave it where it was, once a load before it landed.
        if self.waits.idle < 2 || max < 2 || self.waits.one_by_one {
            return 0;
        }
        if self.bus.irq_active() || *self.budget != 0 || self.printf.is_some() {
            return 0;
        }
        let step = SLICE / iop::IOP_CLOCK_DIVIDER;
        let slices = (self.bus.quiet() / step)
            .min(self.clock.until_blank(timing).saturating_sub(1) / SLICE)
            .min(u64::from(max)) as u32
            & !1;
        let mut clock = *self.clock;
        let (cycles, hblanks, blank) = clock.advance(u64::from(slices) * SLICE, timing);
        if slices == 0 || !self.bus.quiet_timers(cycles, hblanks) || !self.waits.idle_for(slices) {
            return 0;
        }
        debug_assert_eq!(blank, 0);
        *self.clock = clock;
        *self.slices += u64::from(slices);
        *self.ran += u64::from(slices);
        self.bus.advance(cycles, hblanks);
        slices
    }

    /// A slice of the IOP's (an eighth of the EE's cycles), with its DMA
    /// through the SIF, its timers and the video timing's interrupts;
    /// `timing`: the frame's, as `Bus::timing` gives it.
    fn slice(&mut self, timing: (u64, u64, u64)) {
        // Counted with diagnostics off too: it is saved.
        *self.slices += 1;
        let now = *self.slices;
        if let Some(p) = self.printf {
            if self.slices.is_multiple_of(20_000) {
                p.scan(&self.bus.ram);
            }
            p.now = *self.slices;
        }
        // In a wait, its passes not run; or looking for one, one by one.
        let (held, looking, watch) = if self.waits.on {
            self.wait_slice(now, timing)
        } else {
            self.waits.idled = false;
            (false, false, false)
        };
        if !held {
            *self.budget += (SLICE / iop::IOP_CLOCK_DIVIDER) as i64;
        }
        // A timer interrupting within the slice: its cycles run up to it,
        // the timers counted there, then the rest (PCSX2 raises its IOP
        // timers' interrupts at their cycle; at the slice's end, Jak and
        // Daxter's OVERLORD lost a race with its own stack, see D175).
        let split = if held {
            None
        } else {
            self.bus.timers.cycles_to_irq().filter(|&k| (k as i64) < *self.budget)
        };
        // Up to the timer's interrupt exactly; in a wait, nothing.
        if let Some(k) = split {
            let rest = *self.budget - k as i64;
            *self.budget = k as i64;
            self.run_part(now, timing, watch, looking, 0);
            *self.budget += rest;
            self.bus.timers.early(k, &mut self.bus.intc);
        }
        self.run_part(now, timing, watch, looking, if held { 0 } else { IOP_EXTRA });
        let idle = if self.waits.idled { self.waits.idle + 1 } else { 0 };
        self.waits.idle = idle.min(2);
        while self.bus.pump_sif1() | self.bus.pump_sif0() {}
        let (cycles, hblanks, blank) = self.clock.advance(SLICE, timing);
        self.bus.advance(cycles, hblanks);
        if blank & 1 != 0 {
            self.bus.intc.raise(iop::irq::VBLANK_START);
        }
        if blank & 2 != 0 {
            self.bus.intc.raise(iop::irq::VBLANK_END);
        }
    }

    /// Runs the slice's budget, or part of it, and up to `extra` more.
    #[inline(always)]
    fn run_part(&mut self, now: u64, timing: (u64, u64, u64), watch: bool, looking: bool, extra: i64) {
        // Looking for a wait, or one found before: the IOP watched where
        // it goes (apart: the usual way is as it was without waits).
        if watch {
            self.run_watched(now, timing, looking, extra);
        } else {
            self.run_budget::<false>(now, timing, false, extra);
        }
    }

    /// The slice's budget run, wait looked for (`run_budget`).
    #[inline(never)]
    fn run_watched(&mut self, now: u64, timing: (u64, u64, u64), looking: bool, extra: i64) {
        self.run_budget::<true>(now, timing, looking, extra);
    }

    /// Runs the IOP for the slice's budget, then until a jump lands, `extra`
    /// more at most (D207); `WATCH`: where it goes looked at for a wait
    /// (`looking`: its instructions run one by one). Compiled or not, it
    /// stops at the same places.
    #[inline(always)]
    fn run_budget<const WATCH: bool>(&mut self, now: u64, timing: (u64, u64, u64), looking: bool, extra: i64) {
        let mut first = true;
        loop {
            let budget = *self.budget;
            if budget <= -extra || (budget <= 0 && self.cpu.landed()) {
                break;
            }
            // Compiled blocks, after the slice's first step (which may
            // take an interrupt and find the idle loop), or from the
            // first when that step could do neither (the same then): the
            // budget, and to where a jump lands, as the steps below would
            // run it (one after the other: nothing else runs between
            // steps). Not while looking for a wait (stopped at the last
            // one's anchor).
            if (!first || (!WATCH && self.plain_first()))
                && !(WATCH && looking)
                && self.printf.is_none()
                && let Some(jit) = self.jit
            {
                self.bus.pending = 0;
                self.bus.deadline = (budget + extra).min(i64::from(u32::MAX)) as u32;
                self.bus.soft = budget.clamp(0, i64::from(u32::MAX)) as u32;
                let ran = if WATCH {
                    chained_apart(jit, self.cpu, self.bus)
                } else {
                    jit.run_chained(self.cpu, self.bus, |_| true)
                };
                if ran {
                    let n = self.bus.pending;
                    *self.ran += u64::from(n);
                    *self.budget -= i64::from(n);
                    // (Its first instruction among them: see `Jit::enter`.)
                    first = false;
                    continue;
                }
            }
            if WATCH && self.at_known(now, timing) {
                break;
            }
            self.bus.pc = self.cpu.pc;
            if let Some(p) = self.printf {
                p.check(self.cpu, &self.bus.ram);
            }
            // A cycle an instruction: the PlayStation's memory waits
            // (`Cpu::step`'s count) would make the IOP about four times
            // slower in its kernel's interrupt paths, and starve its
            // low-priority threads under heavy RPC traffic (Jak X's
            // ISO thread behind DBCMAN's pad server; see D103).
            let next = self.cpu.pc.wrapping_add(4);
            if WATCH {
                step_apart(self.cpu, self.bus);
            } else {
                self.cpu.step(self.bus);
            }
            if let Some(jit) = self.jit {
                jit.natural = self.cpu.pc != next;
            }
            *self.ran += 1;
            *self.budget -= 1;
            // After a first step (which takes a pending interrupt), the
            // idle loop's time passes without running it.
            if first && self.idle() {
                *self.budget = (*self.budget).min(0);
                self.waits.idled = true;
                break;
            }
            first = false;
            // Where a jump took it: a wait's anchor, maybe.
            if WATCH && self.cpu.pc != next && self.looked(now, timing) {
                break;
            }
        }
    }

    /// The EE reaching into the IOP's side: its RAM (at 0x1C000000), the
    /// CDVD's registers (bytes).
    pub fn access(&mut self, access: sif::Access) -> u128 {
        self.settle(*self.slices + 1);
        match access {
            sif::Access::Read { pa, width } if (0x1F40_2000..0x1F40_2040).contains(&pa) => (0..u32::from(width).min(4))
                .fold(0u128, |acc, i| {
                    acc | (u128::from(self.bus.cdvd.read(pa - 0x1F40_2000 + i)) << (8 * i))
                }),
            sif::Access::Read { pa, width } => {
                let at = (pa - 0x1C00_0000) as usize;
                let mut bytes = [0u8; 16];
                if let Some(src) = self.bus.ram.get(at..at + usize::from(width)) {
                    bytes[..src.len()].copy_from_slice(src);
                }
                u128::from_le_bytes(bytes)
            }
            sif::Access::Write { pa, width, value } => {
                let at = (pa - 0x1C00_0000) as usize;
                let n = usize::from(width);
                if let Some(dst) = self.bus.ram.get_mut(at..at + n) {
                    dst.copy_from_slice(&value.to_le_bytes()[..n]);
                    self.bus.wrote_ram(at, n);
                }
                0
            }
        }
    }

    /// Whether the IOP spins in an idle loop: a jump to itself, with a NOP
    /// in its delay slot (the IOP kernel's idle thread), which only an
    /// interrupt leaves.
    /// Whether the slice's first step would neither take an interrupt nor
    /// find the idle loop after it (`idle`), whatever it runs: compiled code
    /// may run it then.
    fn plain_first(&mut self) -> bool {
        let idle_at = |bus: &mut iop::IopBus, at: u32| {
            bus.fetch(at) == 0x0800_0000 | ((at & 0x0FFF_FFFF) >> 2) && bus.fetch(at.wrapping_add(4)) == 0
        };
        let pc = self.cpu.pc;
        self.cpu.plain_start(self.bus.irq_active()).is_some()
            && !idle_at(self.bus, pc)
            && !idle_at(self.bus, pc.wrapping_add(4))
            && !idle_at(self.bus, 0x8000_0080)
    }

    fn idle(&mut self) -> bool {
        let pc = self.cpu.pc;
        let jump = if self.cpu.in_delay_slot() {
            pc.wrapping_sub(4)
        } else {
            pc
        };
        let to_itself = 0x0800_0000 | ((jump & 0x0FFF_FFFF) >> 2);
        self.bus.fetch(jump) == to_itself && self.bus.fetch(jump.wrapping_add(4)) == 0
    }
}

/// The IOP's step and compiled run, for `IopSide::run_watched`: apart, so
/// that the usual way has them inlined as it had (the step through another
/// bus type: compiled apart).
#[inline(never)]
fn step_apart(cpu: &mut Cpu, bus: &mut iop::IopBus) {
    cpu.step(&mut iop_wait::Watched(bus));
}

#[inline(never)]
fn chained_apart(jit: &mut texel_ps1::jit::Jit<iop::IopBus>, cpu: &mut Cpu, bus: &mut iop::IopBus) -> bool {
    jit.run_chained(cpu, bus, |_| true)
}

/// The IOP's count of time, apart from the EE's (`Bus::advance`) and kept
/// the same: from the same start, by the same slices.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct IopClock {
    /// EE cycles towards the IOP's next cycle.
    remainder: u64,
    /// EE cycles into the line, and into the frame.
    line_pos: u64,
    frame_pos: u64,
}

impl IopClock {
    pub fn from(bus: &Bus) -> Self {
        let (remainder, line_pos, frame_pos) = bus.clock();
        Self {
            remainder,
            line_pos,
            frame_pos,
        }
    }

    /// The EE cycles to the vertical blank's next start or end.
    fn until_blank(&self, (frame_cycles, _, vblank_start): (u64, u64, u64)) -> u64 {
        let next = if self.frame_pos < vblank_start {
            vblank_start
        } else {
            frame_cycles
        };
        next.saturating_sub(self.frame_pos)
    }

    /// `cycles` EE cycles on: the IOP's cycles, the lines ended, and the
    /// vertical blank's start (bit 0) and end (bit 1) reached.
    fn advance(&mut self, cycles: u64, (frame_cycles, line_cycles, vblank_start): (u64, u64, u64)) -> (u64, u64, u32) {
        self.remainder += cycles;
        let iop_cycles = self.remainder / iop::IOP_CLOCK_DIVIDER;
        self.remainder %= iop::IOP_CLOCK_DIVIDER;
        self.line_pos += cycles;
        let hblanks = self.line_pos / line_cycles;
        self.line_pos %= line_cycles;
        let before = self.frame_pos;
        self.frame_pos += cycles;
        let mut blank = 0;
        if before < vblank_start && self.frame_pos >= vblank_start {
            blank |= 1;
        }
        if self.frame_pos >= frame_cycles {
            self.frame_pos -= frame_cycles;
            blank |= 2;
        }
        (iop_cycles, hblanks, blank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BIOS counting in a loop, storing the count in RAM.
    fn counting_bios() -> Vec<u8> {
        [
            0x3C08_8000u32, // lui t0, 0x8000
            0x2529_0001,    // addiu t1, t1, 1
            0xAD09_0100,    // sw t1, 0x100(t0)
            0x0BF0_0001,    // j 0xBFC00004
            0x0000_0000,    // nop
        ]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect()
    }

    #[test]
    fn a_state_runs_on_as_the_machine_did() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.run(100_000);
        let state = ps2.save_state();
        ps2.run(300_000);
        let after = ps2.save_state();
        assert_ne!(state, after);
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&state).unwrap();
        assert_eq!(other.save_state(), state);
        other.run(300_000);
        assert_eq!(other.save_state(), after);
        assert!(Ps2::new(&[1]).load_state(&state).is_err());
    }

    /// A memory card's conversation comes back with the state, onto the
    /// card in the slot then (a copy just inserted, in a netplay room).
    #[test]
    fn states_keep_the_cards_conversations() {
        let mut ps2 = Ps2::new(&counting_bios());
        let mut card = memcard::MemoryCard::new(None);
        card.set_session((0x2B, 1234, 56));
        ps2.bus.iop.sio2.cards[0] = Some(Box::new(card));
        let state = ps2.save_state();
        let mut other = Ps2::new(&counting_bios());
        other.bus.iop.sio2.cards[0] = Some(Box::new(memcard::MemoryCard::new(None)));
        other.load_state(&state).unwrap();
        assert_eq!(
            other.bus.iop.sio2.cards[0].as_ref().unwrap().session(),
            (0x2B, 1234, 56)
        );
        assert_eq!(other.save_state(), state);

        // Format 13: the card as it is.
        let core = core_before_format_14(&ps2);
        let mut v13 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v13[8..12].copy_from_slice(&13u32.to_le_bytes());
        let mut third = Ps2::new(&counting_bios());
        third.bus.iop.sio2.cards[0] = Some(Box::new(memcard::MemoryCard::new(None)));
        third.load_state(&v13).unwrap();
        assert_eq!(third.bus.iop.sio2.cards[0].as_ref().unwrap().session(), (0x55, 0, 0));
    }

    /// The controllers' pressure masks come back with the state; a state
    /// of format 2 (without them) loads with the pressures off.
    #[test]
    fn states_keep_the_pressure_masks() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.bus.iop.sio2.pads[0].press_analog_button();
        ps2.bus.iop.sio2.pads[0].restore_mask(0x3_FFFF);
        let state = ps2.save_state();
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&state).unwrap();
        assert_eq!(other.bus.iop.sio2.pads[0].mask, 0x3_FFFF);
        assert_eq!(other.bus.iop.sio2.pads[1].mask, dualshock2::ANALOG_MASK);

        // Format 2: the machine alone.
        let core = postcard::to_stdvec(&ps2).unwrap();
        let mut old = core.clone();
        old.extend_from_slice(&fnv1a(&ps2.bus.bios).to_le_bytes());
        let mut v2 = Ps2::pack_state(&old, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v2[8..12].copy_from_slice(&2u32.to_le_bytes());
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&v2).unwrap();
        assert_eq!(other.bus.iop.sio2.pads[0].mask, dualshock2::ANALOG_MASK);
        assert!(other.bus.iop.sio2.pads[0].analog);
    }

    /// VU0's paused program comes back with the state (format 5); a state
    /// of format 4 (without it) loads with VU0 idle.
    #[test]
    fn states_keep_vu0_paused() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.bus.vu0.set_paused(Some((4_000_000, true)));
        let state = ps2.save_state();
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&state).unwrap();
        assert_eq!(other.bus.vu0.paused, Some((4_000_000, true)));
        assert!(other.bus.vu0.busy());

        // Format 4: up to the system configuration.
        let mut core = postcard::to_stdvec(&ps2).unwrap();
        for pad in &ps2.bus.iop.sio2.pads {
            core.extend_from_slice(&pad.mask.to_le_bytes());
        }
        core = postcard::to_extend(&(&ps2.bus.iop.usb, ps2.ee.osd_config), core).unwrap();
        core.extend_from_slice(&fnv1a(&ps2.bus.bios).to_le_bytes());
        let mut v4 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v4[8..12].copy_from_slice(&4u32.to_le_bytes());
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&v4).unwrap();
        assert!(!other.bus.vu0.busy());
    }

    /// SIF0's padding under way comes back with the state (format 6); a
    /// state of format 5 (without it) loads with none.
    #[test]
    fn states_keep_sif0_padding() {
        let mut ps2 = Ps2::new(&counting_bios());
        let padding = (3, [1, 2, 3, 4], [5, 0, 0, 0], 1);
        ps2.bus.iop.dma.set_sif0_padding(padding);
        let state = ps2.save_state();
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&state).unwrap();
        assert_eq!(other.bus.iop.dma.sif0_padding(), padding);

        // Format 5: up to VU0's paused program.
        let mut core = postcard::to_stdvec(&ps2).unwrap();
        for pad in &ps2.bus.iop.sio2.pads {
            core.extend_from_slice(&pad.mask.to_le_bytes());
        }
        core = postcard::to_extend(&(&ps2.bus.iop.usb, ps2.ee.osd_config), core).unwrap();
        core = postcard::to_extend(&ps2.bus.vu0.paused, core).unwrap();
        core.extend_from_slice(&fnv1a(&ps2.bus.bios).to_le_bytes());
        let mut v5 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v5[8..12].copy_from_slice(&5u32.to_le_bytes());
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&v5).unwrap();
        assert_eq!(other.bus.iop.dma.sif0_padding(), (0, [0; 4], [0; 4], 0));
    }

    /// The machine as format 15 saved it: without what the EE is still to
    /// see of VU1's work (before the BIOS's hash).
    fn core_before_format_16(ps2: &Ps2) -> Vec<u8> {
        let mut core = ps2.save_core();
        let told = (ps2.bus.vu1q.told(), ps2.bus.carried());
        let n = postcard::to_stdvec(&told).unwrap().len() + postcard::to_stdvec(&ps2.bus.vu1.after_t).unwrap().len();
        core.drain(core.len() - 8 - n..core.len() - 8);
        core
    }

    /// The machine as format 14 saved it: without VU0's pace either.
    fn core_before_format_15(ps2: &Ps2) -> Vec<u8> {
        let mut core = core_before_format_16(ps2);
        let n = postcard::to_stdvec(&ps2.bus.vu0.pace()).unwrap().len();
        core.drain(core.len() - 8 - n..core.len() - 8);
        core
    }

    /// What the EE is still to see of VU1's work, and what is under way,
    /// come back with the state (format 16); a state of format 15 loads
    /// with neither.
    #[test]
    fn states_keep_what_vu1s_work_tells() {
        let mut ps2 = Ps2::new(&counting_bios());
        // DIRECT: a tag (A+D), then FINISH.
        let words = [0x5000_0002, 0x8001, 0x1000_0000, 0xE, 0, 0, 0, 0x61, 0];
        let bus = &mut ps2.bus;
        bus.vu1q.vif1(&mut bus.vif1, &mut bus.vu1, &words);
        bus.signal_late = 5;
        bus.iop.dma.adma_left = [2048, 0];
        bus.iop.dma.spu2_reads[1] = Some((4, 5, 6));
        bus.vif0.held = vec![7];
        bus.iop.spu2.set_carried((300, [false, true]));
        bus.vif1.mask_path3 = true;
        ps2.settle();
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert_eq!(other.bus.signal_late, 5);
        assert_eq!(other.bus.iop.dma.adma_left, [2048, 0]);
        assert_eq!(other.bus.iop.dma.spu2_reads, [None, Some((4, 5, 6))]);
        assert_eq!(other.bus.iop.spu2.carried(), (300, [false, true]));
        assert!(other.bus.vif0.held == [7] && other.bus.vif1.mask_path3);
        for p in [&mut ps2, &mut other] {
            assert_eq!(p.bus.gs.privileged.read64(0x1000) & 2, 0);
            p.bus.sync_vu1(vu1q::Why::VBlank);
            assert_eq!(p.bus.gs.privileged.read64(0x1000) & 2, 2);
        }

        ps2.bus.vu1q.vif1(&mut ps2.bus.vif1, &mut ps2.bus.vu1, &words);
        ps2.settle();
        let core = core_before_format_16(&ps2);
        let mut v15 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v15[8..12].copy_from_slice(&15u32.to_le_bytes());
        other.load_state(&v15).unwrap();
        assert!(!other.bus.vu1q.pending() && other.bus.iop.dma.adma_left == [0, 0]);
    }

    /// VU0's pace comes back with the state (format 15); a state of format
    /// 14 loads with VU0 abreast of the EE.
    #[test]
    fn states_keep_vu0s_pace() {
        let mut ps2 = Ps2::new(&counting_bios());
        // A program of 21 instructions, the EE not having caught up.
        for k in 0..21 {
            let e = if k == 19 { 1u32 << 30 } else { 0 };
            ps2.bus.vu0.micro[8 * k + 4..8 * k + 8].copy_from_slice(&(e | 0x2FF).to_le_bytes());
            ps2.bus.vu0.micro[8 * k..8 * k + 4].copy_from_slice(&0x8000_033Cu32.to_le_bytes());
        }
        let bus = &mut ps2.bus;
        bus.vu0.run(0, &mut bus.gif, &mut bus.gs);
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert_eq!(other.bus.vu0.pace(), ps2.bus.vu0.pace());
        assert_eq!(other.bus.vu0.apart, 2);
        assert_eq!(other.bus.vu0.take_lag(), 21);

        let core = core_before_format_15(&ps2);
        let mut v14 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v14[8..12].copy_from_slice(&14u32.to_le_bytes());
        other.load_state(&v14).unwrap();
        assert_eq!(other.bus.vu0.take_lag(), 0);
    }

    /// The machine as format 13 saved it: without the cards' conversations.
    fn core_before_format_14(ps2: &Ps2) -> Vec<u8> {
        let mut core = core_before_format_15(ps2);
        let cards = ps2
            .bus
            .iop
            .sio2
            .cards
            .each_ref()
            .map(|c| c.as_ref().map(|c| c.session()));
        let n = postcard::to_stdvec(&cards).unwrap().len();
        core.drain(core.len() - 8 - n..core.len() - 8);
        core
    }

    /// The machine as format 12 saved it: without the microphones' host
    /// side (format 13) either.
    fn core_before_format_13(ps2: &Ps2) -> Vec<u8> {
        let mut core = core_before_format_14(ps2);
        let mic = ps2.bus.iop.usb.microphones_ref().map(usbmic::Microphones::host_side);
        let n = postcard::to_stdvec(&mic).unwrap().len();
        core.drain(core.len() - 8 - n..core.len() - 8);
        core
    }

    /// The machine as format 11 saved it: without the USB ports (format
    /// 12) either.
    fn core_before_format_12(ps2: &Ps2) -> Vec<u8> {
        let mut core = core_before_format_13(ps2);
        let hub = postcard::to_stdvec(&ps2.bus.iop.usb.hub).unwrap().len();
        core.drain(core.len() - 8 - hub..core.len() - 8);
        core
    }

    /// The USB ports come back with the state, the microphones plugged in
    /// with their address (format 12); a state of format 11 loads with
    /// nothing plugged in.
    #[test]
    fn states_keep_the_microphones() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.bus.iop.usb.plug(0, Some(usb::Device::Microphones(Box::default())));
        let mic = ps2.bus.iop.usb.microphones().unwrap();
        mic.setup([0, 5, 3, 0, 0, 0, 0, 0]);
        mic.input(0, &mut []);
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert_eq!(other.bus.iop.usb.microphones().map(|m| m.address()), Some(3));

        let core = core_before_format_12(&ps2);
        let mut v11 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v11[8..12].copy_from_slice(&11u32.to_le_bytes());
        other.load_state(&v11).unwrap();
        assert!(other.bus.iop.usb.microphones().is_none());
    }

    /// The host's samples the game did not take yet come back with the
    /// state (format 13), so that netplay's members go on singing the
    /// same; a state of format 12 loads with none queued.
    #[test]
    fn states_keep_the_samples_queued() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.bus.iop.usb.plug(0, Some(usb::Device::Microphones(Box::default())));
        ps2.bus
            .iop
            .usb
            .microphones()
            .unwrap()
            .push(&[[1, 2], [3, 4], [5, 6]], 16_000);
        let side = ps2.bus.iop.usb.microphones_ref().unwrap().host_side();
        assert_eq!(side.0.len(), 3);
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert_eq!(
            other.bus.iop.usb.microphones_ref().map(usbmic::Microphones::host_side),
            Some(side)
        );

        let core = core_before_format_13(&ps2);
        let mut v12 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v12[8..12].copy_from_slice(&12u32.to_le_bytes());
        let mut third = Ps2::new(&counting_bios());
        third.load_state(&v12).unwrap();
        assert!(third.bus.iop.usb.microphones_ref().unwrap().host_side().0.is_empty());
    }

    /// What the EE ran past its last slice comes back with the state (format
    /// 10); a state of format 9 (without it) loads with nothing owed.
    #[test]
    fn states_keep_the_slices_debt() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.ee.debt = 7;
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert_eq!(other.ee.debt, 7);

        // Format 9: up to SIF0's end held. (The debt is a byte, then
        // format 11's two, before the BIOS's hash.)
        let mut core = core_before_format_12(&ps2);
        core.drain(core.len() - 10..core.len() - 8);
        assert_eq!(core.remove(core.len() - 9), 7);
        let mut v9 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v9[8..12].copy_from_slice(&9u32.to_le_bytes());
        other.load_state(&v9).unwrap();
        assert_eq!(other.ee.debt, 0);
    }

    /// VU1 stopped by a T bit, and what waits for it, come back with the
    /// state (format 17); a state of format 16 loads with it not stopped.
    #[test]
    fn states_keep_what_waits_for_vu1() {
        let mut ps2 = Ps2::new(&counting_bios());
        let late = Some(vec![
            vif::Late::Start(Some(8), 1, None),
            vif::Late::Direct(vec![1, 2, 3, 4]),
        ]);
        ps2.bus.vu1.after_t = late.clone();
        let mut other = Ps2::new(&counting_bios());
        let state = ps2.save_state();
        other.load_state(&state).unwrap();
        assert_eq!(other.bus.vu1.after_t, late);
        assert!(other.save_state() == state);

        let mut core = ps2.save_core();
        let n = postcard::to_stdvec(&late).unwrap().len();
        core.drain(core.len() - 8 - n..core.len() - 8);
        let mut v16 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v16[8..12].copy_from_slice(&16u32.to_le_bytes());
        other.load_state(&v16).unwrap();
        assert_eq!(other.bus.vu1.after_t, None);
    }

    /// FBRST's TE bits come back with the state (format 11); a state of
    /// format 10 (without them) loads with VU0's and VU1's T bits off.
    #[test]
    fn states_keep_the_t_bits_on() {
        let mut ps2 = Ps2::new(&counting_bios());
        ps2.bus.vu1.t_enabled = true;
        let mut other = Ps2::new(&counting_bios());
        other.load_state(&ps2.save_state()).unwrap();
        assert!(!other.bus.vu0.t_enabled && other.bus.vu1.t_enabled);

        // Format 10: up to the debt (TE0 and TE1 are a byte each, before the
        // BIOS's hash).
        let mut core = core_before_format_12(&ps2);
        assert_eq!(core.drain(core.len() - 10..core.len() - 8).collect::<Vec<_>>(), [0, 1]);
        let mut v10 = Ps2::pack_state(&core, &ps2.bus.gs.mem.words, ps2.bus.gs.clut());
        v10[8..12].copy_from_slice(&10u32.to_le_bytes());
        other.load_state(&v10).unwrap();
        assert!(!other.bus.vu1.t_enabled);
    }

    /// A console whose EE runs EELOAD, with its boot target and the test
    /// mode's in memory.
    fn in_eeload() -> Ps2 {
        let mut ps2 = Ps2::new(&[]);
        let at = 0x0009_0700;
        ps2.bus.ram[at..at + 12].copy_from_slice(b"rom0:OSDSYS\0");
        ps2.bus.ram[at + 16..at + 30].copy_from_slice(b"rom0:TESTMODE\0");
        ps2.ee.pc = 0x0008_2000;
        ps2.boot = Some("cdrom0:\\SLUS_123.45;1".into());
        ps2
    }

    /// Slices run in one go leave the machine as one by one does: a program
    /// that computes for uneven lengths, then reads a timer (which reaches
    /// its compare value now and then) and keeps what it read.
    #[test]
    fn slices_in_one_go_run_as_one_by_one() {
        let bios: Vec<u8> = [
            0x3C08_B000u32, // lui t0, 0xB000 (timer 0)
            0x3C0C_8000,    // lui t4, 0x8000
            0x2409_0381,    // addiu t1, zero, 0x381 (counts, both interrupts, 1/16)
            0xAD09_0010,    // sw t1, 0x10(t0)
            0x2409_1234,    // addiu t1, zero, 0x1234
            0xAD09_0020,    // sw t1, 0x20(t0)
            0x2610_0001,    // again: addiu s0, s0, 1
            0x320A_03FF,    // andi t2, s0, 0x3FF
            0x1540_FFFF,    // bne t2, zero, itself
            0x254A_FFFF,    // addiu t2, t2, -1
            0x8D0B_0000,    // lw t3, 0(t0)
            0x320D_00FF,    // andi t5, s0, 0xFF
            0x000D_6880,    // sll t5, t5, 2
            0x018D_6821,    // addu t5, t4, t5
            0xADAB_0100,    // sw t3, 0x100(t5)
            0x0BF0_0006,    // j again
            0x0000_0000,    // nop
        ]
        .iter()
        .flat_map(|i| i.to_le_bytes())
        .collect();
        for waits in [false, true] {
            let states = [false, true].map(|one_by_one| {
                let mut ps2 = Ps2::new(&bios);
                (ps2.ee.waits.on, ps2.iop_waits.on) = (waits, waits);
                (ps2.ee.waits.one_by_one, ps2.iop_waits.one_by_one) = (one_by_one, one_by_one);
                (0..40)
                    .map(|_| {
                        ps2.run(100_003);
                        ps2.save_state()
                    })
                    .collect::<Vec<_>>()
            });
            assert!(states[0] == states[1], "waits {waits}");
            assert!(states[0][38] != states[0][39]);
        }
    }

    #[test]
    fn fast_boot_changes_eeloads_target() {
        let mut ps2 = in_eeload();
        ps2.fast_boot();
        assert_eq!(&ps2.bus.ram[0x90700..0x90717], b"cdrom0:\\SLUS_123.45;1\0\0");
        assert!(!ps2.boot_failed);
        // Loaded again (the IOP restarts): changed again.
        ps2.bus.ram[0x90700..0x9070C].copy_from_slice(b"rom0:OSDSYS\0");
        ps2.fast_boot();
        assert_eq!(&ps2.bus.ram[0x90700..0x90706], b"cdrom0");
        // The game runs: done, in English (a console of the default region).
        ps2.ee.pc = 0x0010_0008;
        ps2.fast_boot();
        assert!(ps2.boot.is_none());
        assert_eq!(ps2.ee.osd_config.map(|c| c >> 16 & 0x1F), Some(1));
    }

    #[test]
    fn fast_boot_needs_room() {
        let mut ps2 = in_eeload();
        // Something else right after the target: left alone.
        ps2.bus.ram[0x90710..0x90718].copy_from_slice(b"Another\0");
        ps2.fast_boot();
        assert!(ps2.boot_failed);
        assert_eq!(&ps2.bus.ram[0x90700..0x9070C], b"rom0:OSDSYS\0");
    }
}
